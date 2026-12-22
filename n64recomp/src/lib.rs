//! Recompilateur statique N64 : code MIPS R4300 → code machine de l'hôte (Cranelift), sans outil externe.
//! `analyse` découvre les régions de code (ROM + images récoltées en jeu), `compile` produit leur code machine
//! en parallèle sur tous les cœurs. Le moteur appelle les deux au lancement du jeu : rien n'est stocké.

pub mod cl;
pub mod discover;
pub mod image;
pub mod isa;
pub mod rom;

use std::path::Path;

/// Une région compilée : sa fonction est à `off` dans `Module::code`.
pub struct Meta {
    pub off: usize,
    /// Taille du code de la région.
    pub taille: usize,
    pub hash: u64,
    pub spans: Vec<(u32, u32)>,
    pub labels: Vec<u32>,
    pub banks: Vec<u32>,
}

pub struct Module {
    pub code: Vec<u8>,
    /// (numéro de région, emplacement dans `code`).
    pub regions: Vec<(usize, Meta)>,
    pub instructions: usize,
}

/// Découverte du code : ROM, préambule d'exception, images et adresses récoltées dans `dir`.
pub fn analyse(rom: &rom::Rom, dir: &Path) -> Result<discover::Program, String> {
    let boot = image::Image::new("boot".into(), vec![(rom.entry, rom.data[0x1000..0x10_1000].to_vec())]);
    // Préambule d'exception de la libultra (`lui k0 ; addiu k0 ; jr k0 ; nop`), recopié en 0x80000180 au démarrage :
    // traduit d'avance, il évite à chaque jeu un tour de récolte.
    let w = |o: usize| u32::from_be_bytes(boot.chunks[0].1[o..o + 4].try_into().unwrap());
    let vecteur = (0..boot.chunks[0].1.len().saturating_sub(16)).step_by(4).find(|&o| w(o) >> 16 == 0x3C1A && w(o + 4) >> 16 == 0x275A && w(o + 8) == 0x0340_0008 && w(o + 12) == 0);
    let mut images = vec![boot];
    let mut seeds = vec![(rom.entry, 0usize)];
    if let Some(o) = vecteur {
        let code = images[0].chunks[0].1[o..o + 16].to_vec();
        images.push(image::Image::new("vecteur".into(), vec![(0x8000_0180, code)]));
        seeds.push((0x8000_0180, 1));
    }
    // Code chargé plus tard mais rangé tel quel dans la cartouche : traduit dès le premier lancement.
    if std::env::var_os("N64_SANS_BLOCS").is_none() {
        for (a, l, v) in rom::blocs(&rom.data) {
            images.push(image::Image::new(format!("rom{a:07x}"), vec![(v, rom.data[a as usize..(a + l) as usize].to_vec())]));
        }
    }
    let mut recoltes: Vec<(u32, usize)> = Vec::new();
    let idir = dir.join("images");
    images.extend(image::Pages::load(&idir).images(&idir));
    if let Ok(s) = std::fs::read_to_string(dir.join("seeds.txt")) {
        for l in s.lines() {
            let mut it = l.split_whitespace();
            let (Some(a), Some(im)) = (it.next(), it.next()) else { continue };
            let Ok(a) = u32::from_str_radix(a.trim_start_matches("0x"), 16) else { continue };
            if let Some(i) = images.iter().position(|x| x.name == im) {
                recoltes.push((a, i));
            }
        }
    }
    // Code rangé dans la cartouche et pas encore exécuté : découvert après le démarrage, par tranches
    // (`Program::travailler`), pour ne pas retarder le lancement ; ce qu'il en faut est pris au premier appel.
    // Les blocs déjà exécutés lors d'une partie précédente sont découverts tout de suite.
    let servis: std::collections::HashSet<usize> = recoltes.iter().map(|&(_, i)| i).collect();
    let noms: Vec<bool> = images.iter().enumerate().map(|(i, im)| im.name.starts_with("rom") && !servis.contains(&i)).collect();
    let tard_i = |i: usize| noms[i];
    // Fonctions repérées par leur prologue dans chaque image (appelées par pointeur : fils, tables).
    for (i, im) in images.iter().enumerate().filter(|&(i, _)| !tard_i(i)) {
        seeds.extend(discover::prologues(im).into_iter().map(|a| (a, i)));
    }
    // Les adresses récoltées en jeu sont souvent au milieu d'une fonction (cas d'un switch) : elles ne bornent
    // pas les régions, seuls le point d'entrée et les prologues le font.
    let mut p = discover::Program::new(images, &seeds);
    p.add_seeds(&seeds);
    p.add_seeds(&recoltes);
    let soft: Vec<(u32, usize)> = p.images.iter().enumerate().filter(|&(i, _)| !tard_i(i)).flat_map(|(i, im)| discover::leaves(im).into_iter().map(move |a| (a, i))).collect();
    p.add_seeds(&soft);
    let plus_tard: Vec<(u32, usize)> = p.images.iter().enumerate().filter(|&(i, _)| tard_i(i)).flat_map(|(i, im)| discover::prologues(im).into_iter().chain(discover::leaves(im)).map(move |a| (a, i))).collect();
    p.file.extend(plus_tard);
    Ok(p)
}

/// Fonctions appelées compilées avec celle qui manque : niveaux d'appel et nombre de régions au plus.
pub const APPELS: (usize, usize) = (2, 48);

/// Ajoute au programme une image récoltée en jeu et l'adresse qui y manquait. Seule la région de `pc` est
/// découverte tout de suite (rendue) ; le reste de l'image (ses fonctions, ce que `pc` appelle) est mis dans
/// la file de `Program::travailler`, traitée par petites tranches. L'image note les pages lues jusque-là.
pub fn ajouter(p: &mut discover::Program, img: image::Image, pc: u32) -> Vec<usize> {
    let pro = discover::prologues(&img);
    img.suivre(true);
    let i = p.push_image(img, &pro);
    let r = p.graine_appels(pc, i, APPELS.0, APPELS.1);
    p.file.extend(pro.iter().map(|&a| (a, i)));
    let soft = discover::leaves(&p.images[i]);
    p.file.extend(soft.into_iter().map(|a| (a, i)));
    r
}

/// Code machine des régions `ids` compilé au plus vite sur le fil appelant (code qui manque en partie).
pub fn compile_rapide(p: &discover::Program, ids: &[usize]) -> Result<Vec<(usize, Vec<u8>)>, String> {
    // Le mode rapide garde chaque valeur sur la pile : une fonction de 8 000 instructions y prendrait plusieurs Mo.
    const GRANDE: usize = 1500;
    let (vite, bien) = (cl::isa_rapide()?, cl::isa()?);
    let mut ctx = cranelift_codegen::Context::new();
    let mut fctx = cranelift_frontend::FunctionBuilderContext::new();
    ids.iter()
        .map(|&i| {
            let grande = p.regions[i].insns.len() > GRANDE;
            Ok((i, cl::compile(p, i, 0, if grande { bien } else { vite }, &mut ctx, &mut fctx, grande)?))
        })
        .collect()
}

/// Code machine des régions `ids`, compilé en parallèle sur tous les cœurs.
/// `fils` : nombre de cœurs utilisés (0 : tous). Avec un seul, la compilation se fait sur le fil appelant.
pub fn compile_some(p: &discover::Program, ids: &[usize], base: usize, fils: usize) -> Result<Vec<(usize, Vec<u8>)>, String> {
    let isa = cl::isa()?;
    let n = ids.len();
    let cœurs = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let threads = if fils == 0 { cœurs } else { fils.min(cœurs) }.min(n.max(1));
    if threads <= 1 {
        let mut ctx = cranelift_codegen::Context::new();
        let mut fctx = cranelift_frontend::FunctionBuilderContext::new();
        return ids.iter().map(|&i| Ok((i, cl::compile(p, i, base, isa, &mut ctx, &mut fctx, true)?))).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let parts: Vec<Result<Vec<(usize, Vec<u8>)>, String>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut ctx = cranelift_codegen::Context::new();
                    let mut fctx = cranelift_frontend::FunctionBuilderContext::new();
                    let mut out = Vec::new();
                    loop {
                        let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if k >= n {
                            return Ok(out);
                        }
                        out.push((ids[k], cl::compile(p, ids[k], base, isa, &mut ctx, &mut fctx, true)?));
                    }
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("fil de compilation".into()))).collect()
    });
    let mut out = Vec::with_capacity(n);
    for part in parts {
        out.extend(part?);
    }
    Ok(out)
}

/// Assemble des fonctions compilées en un seul bloc de code (alignées sur 16 octets).
pub fn assemble(p: &discover::Program, codes: Vec<(usize, Vec<u8>)>) -> Module {
    let mut code = Vec::with_capacity(codes.iter().map(|c| c.1.len() + 16).sum());
    let mut regions = Vec::with_capacity(codes.len());
    let mut instructions = 0;
    for (i, c) in codes {
        while code.len() % 16 != 0 {
            code.push(0xCC);
        }
        let r = &p.regions[i];
        instructions += r.insns.len();
        regions.push((i, Meta { off: code.len(), taille: c.len(), hash: r.hash, spans: r.spans(), labels: r.labels.iter().copied().collect(), banks: cl::banks(r).iter().map(|b| b << 16).collect() }));
        code.extend_from_slice(&c);
    }
    Module { code, regions, instructions }
}

/// Code machine de toutes les régions.
pub fn compile(p: &discover::Program) -> Result<Module, String> {
    let ids: Vec<usize> = (0..p.regions.len()).collect();
    Ok(assemble(p, compile_some(p, &ids, 0, 0)?))
}

/// Code copié depuis la cartouche (overlay) : analysé seul, pour être compilé en arrière-plan avant que
/// le jeu y saute. `None` s'il n'y a pas de fonction dedans (données).
pub fn programme_seul(img: image::Image) -> Option<discover::Program> {
    let pro = discover::prologues(&img);
    if pro.is_empty() {
        return None;
    }
    img.suivre(true);
    let seeds: Vec<(u32, usize)> = pro.iter().map(|&a| (a, 0)).collect();
    let mut p = discover::Program::new(vec![img], &seeds);
    p.add_seeds(&seeds);
    let soft: Vec<(u32, usize)> = discover::leaves(&p.images[0]).into_iter().map(|a| (a, 0)).collect();
    p.add_seeds(&soft);
    p.images[0].suivre(false);
    (!p.regions.is_empty()).then_some(p)
}
