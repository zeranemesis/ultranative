//! Bibliothèque : ROM trouvées dans les dossiers choisis, réglages par jeu, état de préparation.

use n64native::mods;
pub use n64native::mods::lire_kv;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Jeu {
    pub rom: PathBuf,
    pub titre: String,
    pub tags: String,
    /// Nom du dossier du jeu : code de la cartouche et version, en minuscules (ex. « nsmp00 »), suivis de l'empreinte de la ROM
    /// quand elle est modifiée (« nsmp00-0123456789abcdef »).
    pub code: String,
    pub dir: PathBuf,
    /// Dossier de ses mods : le même, qu'un correctif soit actif ou non.
    pub mods: PathBuf,
    /// Correctifs qui font le jeu de `dir` (`mods::imposer`).
    pub correctifs: String,
}

/// Dossier des données : jeux préparés, sauvegardes, réglages.
pub fn racine() -> PathBuf {
    if let Some(d) = std::env::var_os("N64_DONNEES") {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("n64native")
}

pub fn ecrire_kv(p: &Path, kv: &BTreeMap<String, String>) {
    let s: String = kv.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, s);
}

/// Code de la cartouche lu dans l'en-tête, quel que soit l'ordre des octets du fichier (.z64, .v64, .n64).
fn code(rom: &Path) -> Option<String> {
    use std::io::Read;
    let mut h = [0u8; 0x40];
    std::fs::File::open(rom).ok()?.read_exact(&mut h).ok()?;
    match u32::from_be_bytes(h[0..4].try_into().unwrap()) {
        0x8037_1240 => {}
        0x3780_4012 => h.chunks_exact_mut(2).for_each(|c| c.swap(0, 1)),
        0x4012_3780 => h.chunks_exact_mut(4).for_each(|c| c.reverse()),
        _ => return None,
    }
    let c: String = h[0x3B..0x3F].iter().map(|&b| if b.is_ascii_alphanumeric() { b as char } else { '_' }).collect();
    Some(format!("{c}{:02X}", h[0x3F]).to_lowercase())
}

/// « Super Mario 64 (Europe) (En,Fr,De) [!].n64 » → (« Super Mario 64 », « Europe · En,Fr,De »).
pub fn nom(rom: &Path) -> (String, String) {
    let stem = rom.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let (t, rest) = match stem.find(" (").or_else(|| stem.find(" [")) {
        Some(i) => (stem[..i].to_string(), &stem[i..]),
        None => (stem.clone(), ""),
    };
    let tags: Vec<&str> = rest.split(['(', ')', '[', ']']).map(str::trim).filter(|s| !s.is_empty() && *s != "!").collect();
    (t, tags.join(" · "))
}

/// Dossier des mods de tous les jeux ; le joueur peut le mettre sur un autre disque.
pub fn dossier_mods() -> PathBuf {
    lire_kv(&racine().join("menu.txt")).remove("mods").map(PathBuf::from).unwrap_or_else(|| racine().join("mods"))
}

pub fn scanner_un(p: &Path, mods: &Path) -> Option<Jeu> {
    let code = code(p)?;
    let (titre, tags) = nom(p);
    let (dir, mods) = (racine().join("jeux").join(&code), mods.join(&code));
    Some(Jeu { rom: p.to_path_buf(), titre, tags, code, dir, mods, correctifs: String::new() })
}

/// Le dossier de cette ROM d'après rom.txt, sans la lire en entier : mêmes fichiers qu'une autre fois.
fn connu(jeux: &Path, code: &str, fichiers: &str) -> Option<String> {
    std::iter::once(code.to_string()).chain(variantes(jeux, code)).find(|n| lire_kv(&jeux.join(n).join(mods::ROM)).get("fichiers").is_some_and(|f| f.split('|').any(|f| f == fichiers)))
}

/// Dossiers « code-empreinte » d'un jeu.
fn variantes(jeux: &Path, code: &str) -> Vec<String> {
    let l = std::fs::read_dir(jeux).into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok());
    l.filter(|n| n.strip_prefix(code).is_some_and(|r| r.starts_with('-'))).collect()
}

fn octets(p: &Path) -> u64 {
    std::fs::metadata(p).map_or(0, |m| m.len())
}

/// Une seule lecture ou écriture des rom.txt à la fois.
static UNE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Dossiers d'une version qui ne notait pas leur ROM : c'est fait ici, tant que le jeu est seul de son code, pour qu'une ROM
/// modifiée ajoutée plus tard ne les prenne pas. Lit chaque ROM une fois : après l'affichage, et jamais pendant une partie.
pub fn noter(jeux: &[(PathBuf, PathBuf)], en_jeu: &std::sync::atomic::AtomicBool) {
    for (rom, dir) in jeux {
        if en_jeu.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let _une = UNE.lock();
        if dir.is_dir() && !dir.join(mods::ROM).exists() {
            let _ = mods::contenu(rom, &[]).and_then(|d| mods::reserver(dir, &d, &mods::fichiers(rom, &[]), &[]));
        }
    }
}

/// Deux ROM au même code : une copie du jeu est écartée, une ROM modifiée devient un jeu à part, avec son dossier. Les ROM ne
/// sont lues en entier que la première fois.
fn separer(v: &mut Vec<Jeu>) {
    let jeux = racine().join("jeux");
    let mut vus = std::collections::HashSet::new();
    let mut garde = vec![true; v.len()];
    let mut codes: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (k, j) in v.iter().enumerate() {
        codes.entry(j.code.clone()).or_default().push(k);
    }
    for (code, mut l) in codes {
        let marque = |n: &str| lire_kv(&jeux.join(n).join(mods::ROM));
        // Le dossier « code » est au jeu d'origine : celui qui s'en sert déjà. À défaut (dossier d'une version qui ne notait rien), la
        // première des ROM qui étaient là avant lui, comme elle la choisissait ; sinon la plus petite (un mod l'agrandit).
        let ne = |p: &Path| std::fs::metadata(p).and_then(|m| m.created()).ok();
        let dossier = ne(&jeux.join(&code));
        l.sort_by_key(|&k| if dossier.is_some() && ne(&v[k].rom) < dossier { 0 } else { 1 + octets(&v[k].rom) });
        l.sort_by_key(|&k| connu(&jeux, &code, &mods::fichiers(&v[k].rom, &[])) != Some(code.clone()));
        for &k in &l {
            let f = mods::fichiers(&v[k].rom, &[]);
            let nom = connu(&jeux, &code, &f).or_else(|| {
                if l.len() == 1 && marque(&code).is_empty() {
                    return Some(code.clone());
                }
                let e = mods::empreinte(&mods::contenu(&v[k].rom, &[]).ok()?);
                let noms = std::iter::once(code.clone()).chain(variantes(&jeux, &code));
                let deja = noms.map(|n| (marque(&n), n)).find(|(m, _)| m.get("empreinte") == Some(&e));
                let (nom, avant) = match deja {
                    // Le même contenu dans un autre fichier.
                    Some((m, n)) => (n, m.get("fichiers").map(|a| format!("{a}|"))),
                    None if marque(&code).is_empty() => (code.clone(), None),
                    None => (format!("{code}-{e}"), None),
                };
                mods::marquer(&jeux.join(&nom), &e, &(avant.unwrap_or_default() + &f), &[]);
                Some(nom)
            });
            let j = &mut v[k];
            match nom {
                Some(n) if vus.insert(n.clone()) => {
                    (j.dir, j.mods) = (jeux.join(&n), j.mods.with_file_name(&n));
                    j.code = n;
                }
                _ => garde[k] = false,
            }
        }
        l.retain(|&k| garde[k]);
        let petite = l.iter().map(|&k| octets(&v[k].rom)).min();
        for k in l {
            let plus = if Some(octets(&v[k].rom)) > petite { "ROM modifiée" } else { "autre version" };
            if v[k].code != code || plus == "ROM modifiée" {
                v[k].tags = [&v[k].tags[..], plus].join(if v[k].tags.is_empty() { "" } else { " · " });
            }
        }
    }
    let mut g = garde.into_iter();
    v.retain(|_| g.next().unwrap());
}

/// Correctifs actifs : le jeu prend le dossier du contenu final de sa ROM. Rend l'erreur d'un correctif qui ne va pas.
pub fn corriger(j: &mut Jeu) -> Result<(), String> {
    let l = mods::lister(&j.mods);
    if !mods::modifie(&l) {
        return Ok(());
    }
    let jeux = racine().join("jeux");
    let code = j.code.split('-').next().unwrap_or_default().to_string();
    let f = mods::fichiers(&j.rom, &l);
    let nom = match connu(&jeux, &code, &f) {
        Some(n) => n,
        None => {
            let e = mods::empreinte(&mods::contenu(&j.rom, &l)?);
            let nom = format!("{code}-{e}");
            // Mêmes réglages que le jeu d'origine pour commencer ; ni sa sauvegarde, ni son code préparé.
            let neuf = !jeux.join(&nom).exists();
            mods::marquer(&jeux.join(&nom), &e, &f, &l);
            if neuf {
                let _ = std::fs::copy(j.dir.join("reglages.txt"), jeux.join(&nom).join("reglages.txt"));
            }
            nom
        }
    };
    j.tags = [&j.tags[..], "modifié"].join(if j.tags.is_empty() { "" } else { " · " });
    (j.dir, j.correctifs) = (jeux.join(&nom), mods::cles(&l));
    j.code = nom;
    Ok(())
}

/// Bibliothèque complète, et les correctifs qui ont dû être coupés. Lit les disques : jamais dans le fil d'affichage.
pub fn scanner(dossiers: &[PathBuf]) -> (Vec<Jeu>, Vec<String>) {
    let _une = UNE.lock();
    let mut v = Vec::new();
    let dossier_mods = dossier_mods();
    for d in dossiers {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !matches!(ext.as_str(), "z64" | "n64" | "v64") {
                continue;
            }
            v.extend(scanner_un(&p, &dossier_mods));
        }
    }
    v.sort_by(|a, b| a.titre.to_lowercase().cmp(&b.titre.to_lowercase()).then(a.tags.cmp(&b.tags)));
    separer(&mut v);
    let mut erreurs = Vec::new();
    for j in &mut v {
        if let Err(e) = corriger(j) {
            erreurs.push(format!("{} : {} Ses correctifs sont désactivés.", j.titre, e.trim_end_matches('.').to_string() + "."));
            let mut l = mods::lister(&j.mods);
            l.iter_mut().filter(|m| m.genre == mods::Genre::Correctif).for_each(|m| m.actif = false);
            let _ = mods::ecrire(&j.mods, &l);
        }
    }
    crate::disque::alleger(&racine().join("jeux"), &v.iter().map(|j| &j.code[..]).collect::<Vec<_>>());
    (v, erreurs)
}

#[derive(Clone)]
pub struct Reglages {
    pub echelle: u32,
    pub large: bool,
    /// Filtrage des textures : 0 console (3 points), 1 lissées, 2 nettes.
    pub textures: u32,
    pub lisse: bool,
    /// Rumble Pak branché au lieu du Controller Pak.
    pub rumble: bool,
    pub plein: bool,
    /// Écrire les textures du jeu en jouant, pour en faire un pack.
    pub extraire: bool,
}

impl Reglages {
    pub fn lire(dir: &Path) -> Reglages {
        let kv = lire_kv(&dir.join("reglages.txt"));
        let n = |k: &str, d: u32| kv.get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        Reglages { echelle: n("echelle", 2).clamp(1, 8), large: n("large", 0) != 0, textures: n("textures", 0).min(2), lisse: n("lisse", 1) != 0, rumble: n("rumble", 0) != 0, plein: n("plein", 0) != 0, extraire: n("extraire", 0) != 0 }
    }

    pub fn ecrire(&self, dir: &Path) {
        let mut kv = BTreeMap::new();
        kv.insert("echelle".into(), self.echelle.to_string());
        kv.insert("large".into(), (self.large as u32).to_string());
        kv.insert("textures".into(), self.textures.to_string());
        kv.insert("lisse".into(), (self.lisse as u32).to_string());
        kv.insert("rumble".into(), (self.rumble as u32).to_string());
        kv.insert("plein".into(), (self.plein as u32).to_string());
        kv.insert("extraire".into(), (self.extraire as u32).to_string());
        ecrire_kv(&dir.join("reglages.txt"), &kv);
    }

    /// Valeur affichée d'une ligne du menu pause (`n64native::pause::LIGNES`, mêmes numéros).
    pub fn valeur(&self, ligne: usize) -> String {
        match ligne {
            1 => format!("{}×", self.echelle),
            2 => if self.large { "16:9" } else { "4:3" }.into(),
            3 => ["Console", "Lissées", "Nettes"][self.textures as usize].into(),
            4 => if self.lisse { "Lissée" } else { "Nette" }.into(),
            5 => if self.rumble { "Rumble Pak" } else { "Controller Pak" }.into(),
            _ => if self.plein { "Oui" } else { "Non" }.into(),
        }
    }

    /// Change une ligne d'un cran (`d` = ±1).
    pub fn changer(&mut self, ligne: usize, d: i32) {
        match ligne {
            1 => self.echelle = (self.echelle as i32 + d).clamp(1, 8) as u32,
            2 => self.large = !self.large,
            3 => self.textures = (self.textures as i32 + d).rem_euclid(3) as u32,
            4 => self.lisse = !self.lisse,
            5 => self.rumble = !self.rumble,
            _ => self.plein = !self.plein,
        }
    }

    /// Variables d'environnement lues par le moteur.
    pub fn env(&self) -> Vec<(&'static str, String)> {
        vec![
            ("N64_SCALE", self.echelle.to_string()),
            ("N64_LARGE", (self.large as u32).to_string()),
            ("N64_TEXTURES", self.textures.to_string()),
            ("N64_FILTRE", (self.lisse as u32).to_string()),
            ("N64_RUMBLE", (self.rumble as u32).to_string()),
            ("N64_PLEIN", (self.plein as u32).to_string()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Même code de cartouche : la copie est écartée, la ROM modifiée est un jeu à part ; un correctif actif aussi, et le couper
    /// rend le jeu d'origine et sa sauvegarde.
    #[test]
    fn jeux_modifies() {
        let r = std::env::current_exe().unwrap().with_file_name(format!("essai-jeux-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::env::set_var("N64_DONNEES", r.join("donnees"));
        let roms = r.join("roms é");
        std::fs::create_dir_all(&roms).unwrap();
        let mut d = vec![0u8; 0x10_1000];
        d[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
        d[0x3B..0x40].copy_from_slice(b"NTSE\0");
        std::fs::write(roms.join("Essai (USA).z64"), &d).unwrap();
        let lire = || scanner(&[roms.clone()]);
        let noms = |v: &[Jeu]| v.iter().map(|j| (j.titre.clone(), j.code.clone())).collect::<Vec<_>>();
        // Seul de son code : son dossier sans même lire la ROM.
        assert_eq!(noms(&lire().0), [("Essai".to_string(), "ntse00".to_string())]);

        std::fs::write(roms.join("Copie (USA).v64"), d.chunks(2).flat_map(|c| [c[1], c[0]]).collect::<Vec<u8>>()).unwrap();
        d[0x5000] = 1;
        d.extend([7; 4096]);
        std::fs::write(roms.join("Autre aventure.z64"), &d).unwrap();
        for _ in 0..2 {
            let v = lire().0;
            assert_eq!(v.len(), 2);
            assert!(v[0].titre == "Autre aventure" && v[0].code.starts_with("ntse00-") && v[0].tags == "ROM modifiée");
            assert!(v[1].code == "ntse00" && v[1].mods.ends_with("mods/ntse00") && v[0].mods != v[1].mods);
        }

        let j = lire().0.remove(1);
        std::fs::create_dir_all(&j.mods).unwrap();
        std::fs::write(j.mods.join("m.ips"), b"PATCH\0\x60\0\0\x01\x09EOF").unwrap();
        std::fs::write(j.dir.join("save.eep"), b"partie").unwrap();
        std::fs::write(j.dir.join("reglages.txt"), "echelle=3\n").unwrap();
        std::fs::write(j.mods.join("mods.txt"), "1 m.ips\n").unwrap();
        let m = lire().0.remove(1);
        assert!(m.code != j.code && m.mods == j.mods && m.tags == "USA · modifié" && !m.dir.join("save.eep").exists() && Reglages::lire(&m.dir).echelle == 3);
        std::fs::write(m.dir.join("save.eep"), b"mod").unwrap();
        std::fs::write(m.dir.join("utiles.bin"), b"code").unwrap();
        std::fs::write(j.mods.join("mods.txt"), "0 m.ips\n").unwrap();
        let o = lire().0.remove(1);
        assert!(o.dir == j.dir && std::fs::read(o.dir.join("save.eep")).unwrap() == b"partie");
        // Son code préparé ne s'accumule pas, sa sauvegarde l'attend.
        assert!(!m.dir.join("utiles.bin").exists() && std::fs::read(m.dir.join("save.eep")).unwrap() == b"mod");

        // Correctif abîmé : coupé, avec un message, et le jeu d'origine reste jouable.
        std::fs::write(j.mods.join("m.ips"), b"PATCH\0").unwrap();
        std::fs::write(j.mods.join("mods.txt"), "1 m.ips\n").unwrap();
        let (v, e) = lire();
        assert!(v[1].dir == j.dir && e.len() == 1 && e[0].contains("abîmé") && lire().1.is_empty());

        // Dossier d'une version qui ne notait rien : il reste à la ROM qui était là avant lui, quel que soit le nom de celle ajoutée
        // ensuite, et le moteur refuse d'y jouer autre chose.
        let ecrire = |f: &str, n: usize| {
            d[0x3B] = b'O';
            d.resize(n, 0);
            std::fs::write(roms.join(f), &d).unwrap();
        };
        let (mut ecrire, attendre) = (ecrire, || std::thread::sleep(std::time::Duration::from_millis(50)));
        ecrire("Vieux jeu.z64", 0x10_3000);
        attendre();
        let vieux = r.join("donnees/jeux/otse00");
        std::fs::create_dir_all(&vieux).unwrap();
        std::fs::write(vieux.join("save.eep"), b"partie").unwrap();
        attendre();
        ecrire("Ajout.z64", 0x10_2000);
        let codes = |v: &[Jeu]| v.iter().filter(|j| j.code.starts_with('o')).map(|j| (j.titre.clone(), j.code.len(), j.tags.clone())).collect::<Vec<_>>();
        let voulu = [("Ajout".to_string(), 23, "autre version".to_string()), ("Vieux jeu".to_string(), 6, "ROM modifiée".to_string())];
        assert_eq!(codes(&lire().0), voulu);
        std::fs::remove_file(vieux.join(mods::ROM)).unwrap();
        let non = std::sync::atomic::AtomicBool::new(false);
        noter(&[(roms.join("Vieux jeu.z64"), vieux.clone()), (roms.join("Ajout.z64"), r.join("absent"))], &non);
        assert!(!r.join("absent").exists() && codes(&lire().0) == voulu);
        assert!(mods::reserver(&vieux, b"autre", "autre/1", &[]).is_err() && mods::reserver(&vieux, &std::fs::read(roms.join("Vieux jeu.z64")).unwrap(), "copie/1", &[]).is_ok());
        std::fs::remove_dir_all(&r).unwrap();
    }

    #[test]
    fn nom() {
        let (t, g) = super::nom(std::path::Path::new("Super Mario 64 (Europe) (En,Fr,De) [!].n64"));
        assert_eq!(t, "Super Mario 64");
        assert_eq!(g, "Europe · En,Fr,De");
    }
}
