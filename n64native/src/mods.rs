//! Mods d'un jeu, rangés dans un dossier à lui (`mods/<jeu>/`) : correctifs de ROM, dossiers de textures, et codes
//! GameShark nommés dans `codes.txt`. `mods.txt` garde l'ordre et ce qui est actif, une ligne « 1 nom » ou « 0 nom » ;
//! `.fiches/<mod>/` ce qu'on sait d'un mod (auteur, version, description, image).
//! Tout ce qui vient d'un mod est une donnée non fiable : tailles bornées, chemins contrôlés, aucun programme lancé.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Genre {
    Correctif,
    Textures,
    /// Archive déposée à la main dans le dossier : l'activer l'installe.
    Archive,
    Code,
}

impl Genre {
    pub fn nom(self) -> &'static str {
        match self {
            Genre::Correctif => "Correctif",
            Genre::Textures => "Textures",
            Genre::Archive => "Archive",
            Genre::Code => "Code",
        }
    }
}

pub type Code = Vec<(u32, u16)>;

#[derive(Clone)]
pub struct Mod {
    /// Nom du fichier ou du dossier, ou `codes.txt/nom du code` : une barre ne peut pas être dans un nom de fichier.
    pub cle: String,
    pub genre: Genre,
    pub actif: bool,
    pub chemin: PathBuf,
    pub code: Code,
    /// Pourquoi ce code ne peut pas servir.
    pub defaut: Option<String>,
}

impl Mod {
    pub fn nom(&self) -> &str {
        match self.genre {
            Genre::Code => &self.cle[CODES.len() + 1..],
            Genre::Textures => &self.cle,
            _ => self.cle.rsplit_once('.').map_or(&self.cle, |x| x.0),
        }
    }
}

pub const CODES: &str = "codes.txt";
const ETAT: &str = "mods.txt";
pub const CORRECTIFS: [&str; 6] = ["bps", "ips", "ups", "xdelta", "xdelta3", "vcdiff"];

fn extension(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Mods du dossier, dans l'ordre choisi ; ceux que le joueur vient d'y mettre à la main viennent à la fin, inactifs.
pub fn lister(dir: &Path) -> Vec<Mod> {
    let mut v = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return v };
    for e in rd.flatten() {
        let (chemin, Ok(cle)) = (e.path(), e.file_name().into_string()) else { continue };
        let genre = match extension(&chemin).as_str() {
            _ if cle.starts_with('.') => continue,
            _ if chemin.is_dir() => Genre::Textures,
            "zip" => Genre::Archive,
            x if CORRECTIFS.contains(&x) => Genre::Correctif,
            _ => continue,
        };
        v.push(Mod { cle, genre, actif: false, chemin, code: Vec::new(), defaut: None });
    }
    v.sort_by_key(|m| m.cle.to_lowercase());
    let f = dir.join(CODES);
    for b in lire_codes(&texte(&f).unwrap_or_default()) {
        v.push(Mod { cle: format!("{CODES}/{}", b.nom), genre: Genre::Code, actif: false, chemin: f.clone(), code: b.code, defaut: b.defaut });
    }
    let etat = std::fs::read_to_string(dir.join(ETAT)).unwrap_or_default();
    let rangs: std::collections::HashMap<&str, (usize, bool)> = etat.lines().enumerate().filter_map(|(k, l)| l.split_once(' ').map(|(a, n)| (n, (k, a == "1")))).collect();
    for m in &mut v {
        m.actif = rangs.get(&m.cle[..]).is_some_and(|r| r.1) && m.defaut.is_none() && m.genre != Genre::Archive;
    }
    v.sort_by_key(|m| rangs.get(&m.cle[..]).map_or(usize::MAX, |r| r.0));
    v
}

pub fn ecrire(dir: &Path, mods: &[Mod]) -> Result<(), String> {
    let s: String = mods.iter().map(|m| format!("{} {}\n", m.actif as u32, m.cle)).collect();
    std::fs::write(dir.join(ETAT), s).map_err(|e| format!("{ETAT} : {e}"))
}

// ---------------------------------------------------------------- codes GameShark

/// Un code du fichier : son nom, ses lignes, et les lignes de texte qu'il occupe.
struct Bloc {
    nom: String,
    code: Code,
    defaut: Option<String>,
    lignes: std::ops::Range<usize>,
}

/// Fichier texte de 1 Mo au plus, en UTF-8 ou dans l'ancien codage de Windows.
fn texte(p: &Path) -> Result<String, String> {
    if std::fs::metadata(p).map_err(|e| e.to_string())?.len() > 1 << 20 {
        return Err("fichier de codes trop gros".into());
    }
    let b = std::fs::read(p).map_err(|e| e.to_string())?;
    let s = String::from_utf8(b).unwrap_or_else(|e| e.into_bytes().iter().map(|&c| c as char).collect());
    Ok(s.trim_start_matches('\u{FEFF}').to_string())
}

/// Un nom par ligne, puis ses lignes « 8033B21D 0064 ». Un nom sans code (titre) et ce qui suit « ; », « # » ou « // » sont ignorés.
fn lire_codes(s: &str) -> Vec<Bloc> {
    let mut v: Vec<Bloc> = Vec::new();
    let mut nom: Option<(String, usize)> = None;
    let hexa = |s: &str, n: usize| s.len() == n && s.bytes().all(|c| c.is_ascii_hexdigit() || matches!(c, b'?' | b'x' | b'X'));
    for (k, l) in s.lines().enumerate() {
        let l = l.trim();
        if l.is_empty() || [";", "#", "//"].iter().any(|c| l.starts_with(c)) {
            continue;
        }
        let mots: Vec<&str> = l.split_whitespace().collect();
        let (a, x) = match mots[..] {
            [a, x] if hexa(a, 8) && hexa(x, 4) => (a, x),
            [t] if hexa(t, 12) => t.split_at(8),
            _ => {
                let n = l.trim_matches(|c| "[]\"".contains(c)).trim().trim_end_matches([':', '=']).trim();
                nom = Some((if n.is_empty() { "Code" } else { n }.into(), k));
                continue;
            }
        };
        if nom.is_some() || v.is_empty() {
            let (n, debut) = nom.take().unwrap_or(("Code".into(), k));
            let mut unique = n.clone();
            for i in 2.. {
                if !v.iter().any(|b| b.nom == unique) {
                    break;
                }
                unique = format!("{n} ({i})");
            }
            v.push(Bloc { nom: unique, code: Vec::new(), defaut: None, lignes: debut..k });
        }
        let b = v.last_mut().unwrap();
        b.lignes.end = k + 1;
        match (u32::from_str_radix(a, 16), u16::from_str_radix(x, 16)) {
            (Ok(a), Ok(x)) if matches!(a >> 24, 0x50 | 0x80 | 0x81 | 0xA0 | 0xA1 | 0xD0..=0xD3) => b.code.push((a, x)),
            (Ok(a), Ok(_)) => b.defaut = Some(format!("lignes {:02X}… non prises en charge", a >> 24)),
            _ => b.defaut = Some("valeur à choisir : remplace les « ? » dans codes.txt".into()),
        }
    }
    for b in &mut v {
        b.code = derouler(&b.code);
    }
    v
}

/// Répétitions (5000NNPP VVVV : la ligne suivante NN fois, tous les PP octets, valeur + VVVV) écrites en entier ; une
/// condition placée juste avant vaut pour chaque ligne.
fn derouler(c: &[(u32, u16)]) -> Code {
    let mut v = Vec::new();
    let mut k = 0;
    while k < c.len() {
        let (a, x) = c[k];
        k += 1;
        if a >> 24 != 0x50 {
            v.push((a, x));
            continue;
        }
        let Some(&(b, y)) = c.get(k) else { break };
        k += 1;
        let condition = v.last().copied().filter(|l: &(u32, u16)| l.0 >> 28 == 0xD);
        for n in 0..a >> 8 & 0xFF {
            if let (Some(l), true) = (condition, n > 0) {
                v.push(l);
            }
            v.push((b.wrapping_add(n * (a & 0xFF)), y.wrapping_add(x.wrapping_mul(n as u16))));
        }
    }
    v
}

// ---------------------------------------------------------------- ROM modifiée

/// ROM remise dans l'ordre .z64, correctifs actifs appliqués dans l'ordre de la liste.
pub fn contenu(rom: &Path, mods: &[Mod]) -> Result<Vec<u8>, String> {
    let lire = |p: &Path| match std::fs::metadata(p) {
        Ok(m) if m.len() > 2 * crate::correctif::TAILLE_MAX as u64 => Err("fichier trop gros".to_string()),
        _ => std::fs::read(p).map_err(|e| e.to_string()),
    };
    let origine = || n64recomp::rom::normalize(lire(rom)?);
    let un = |d: Vec<u8>, m: &Mod| lire(&m.chemin).and_then(|c| crate::correctif::appliquer(d, &c)).and_then(n64recomp::rom::normalize);
    let mut d = origine()?;
    for m in correctifs(mods) {
        d = un(std::mem::take(&mut d), m).map_err(|e| {
            // L'ordre n'est en cause que si ce correctif s'applique seul, ou après les autres.
            let mut r = origine().unwrap_or_default();
            let mut va = un(r.clone(), m).is_ok();
            for a in correctifs(mods).filter(|a| a.cle != m.cle) {
                if let (false, Ok(x)) = (va, un(r.clone(), a)) {
                    r = x;
                    va = un(r.clone(), m).is_ok();
                }
            }
            let ordre = if va && correctifs(mods).nth(1).is_some() { " Plusieurs correctifs sont actifs : leur ordre compte." } else { "" };
            format!("« {} » : {e}.{ordre}", m.nom())
        })?;
    }
    Ok(d)
}

/// Les correctifs d'une partie sont ceux pour lesquels le lanceur a choisi le dossier du jeu (« a.bps|b.ips »), même si le joueur
/// en a changé depuis.
pub fn imposer(mods: Vec<Mod>, cles: &str) -> Result<Vec<Mod>, String> {
    let (correctifs, autres): (Vec<Mod>, Vec<Mod>) = mods.into_iter().partition(|m| m.genre == Genre::Correctif);
    let un = |c: &str| correctifs.iter().find(|m| m.cle == c).map(|m| Mod { actif: true, ..m.clone() }).ok_or(format!("le correctif « {c} » n'est plus dans le dossier des mods"));
    let mut v = cles.split('|').filter(|c| !c.is_empty()).map(un).collect::<Result<Vec<_>, _>>()?;
    v.extend(autres);
    Ok(v)
}

/// Correctifs actifs, dans la forme qu'attend `imposer`.
pub fn cles(mods: &[Mod]) -> String {
    correctifs(mods).map(|m| &m.cle[..]).collect::<Vec<_>>().join("|")
}

fn correctifs(mods: &[Mod]) -> impl Iterator<Item = &Mod> {
    mods.iter().filter(|m| m.actif && m.genre == Genre::Correctif)
}

pub fn modifie(mods: &[Mod]) -> bool {
    correctifs(mods).next().is_some()
}

/// Empreinte du contenu d'une ROM : elle nomme le dossier d'un jeu modifié.
pub fn empreinte(rom: &[u8]) -> String {
    format!("{:016x}", n64rt::hash_words(rom.chunks(4).map(|c| c.iter().fold(0, |a, &b| a << 8 | b as u32)), n64rt::HASH0))
}

/// Ce qui distingue ces fichiers sans les relire en entier : noms, tailles, dates, et sommes de l'en-tête de la ROM.
pub fn fichiers(rom: &Path, mods: &[Mod]) -> String {
    use std::io::Read;
    let mut h = [0u8; 0x18];
    let _ = std::fs::File::open(rom).and_then(|mut f| f.read_exact(&mut h));
    let un = |p: &Path| {
        let m = std::fs::metadata(p).ok();
        let date = m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        format!("{}/{}/{date}", p.file_name().unwrap_or_default().to_string_lossy(), m.map_or(0, |m| m.len()))
    };
    let h: String = h[0x10..].iter().map(|b| format!("{b:02x}")).collect();
    [un(rom), h].into_iter().chain(correctifs(mods).map(|m| un(&m.chemin))).collect::<Vec<_>>().join("/")
}

/// Dans le dossier d'un jeu : de quelle ROM il est (empreinte du contenu, fichiers d'où elle vient, correctifs appliqués).
pub const ROM: &str = "rom.txt";

pub fn marquer(dir: &Path, empreinte: &str, fichiers: &str, mods: &[Mod]) {
    let noms: Vec<&str> = correctifs(mods).map(Mod::nom).collect();
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(dir.join(ROM), format!("empreinte={empreinte}\nfichiers={fichiers}\ncorrectifs={}\n", noms.join(", ")));
}

/// Fichier « clé=valeur » par ligne.
pub fn lire_kv(p: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
        .collect()
}

/// Un dossier (sauvegarde, code préparé) n'est qu'à une ROM : la première qui s'en sert y est notée, une autre est refusée.
pub fn reserver(dir: &Path, rom: &[u8], fichiers: &str, mods: &[Mod]) -> Result<(), String> {
    let kv = lire_kv(&dir.join(ROM));
    if kv.get("fichiers").is_some_and(|f| f.split('|').any(|f| f == fichiers)) {
        return Ok(());
    }
    let e = empreinte(rom);
    match kv.get("empreinte") {
        None => marquer(dir, &e, fichiers, mods),
        Some(x) if *x != e => return Err("la ROM ou ses correctifs ont changé, et ce dossier garde la sauvegarde d'une autre version du jeu : relance-le depuis le menu".into()),
        _ => {}
    }
    Ok(())
}

// ---------------------------------------------------------------- fiches, disque

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Fiche {
    pub nom: String,
    pub auteur: String,
    pub version: String,
    pub description: String,
    /// Image encore dans son fichier : PNG ou JPEG, à décoder hors du fil d'affichage.
    pub image: Option<PathBuf>,
}

fn dossier_fiche(m: &Mod) -> PathBuf {
    m.chemin.parent().unwrap_or(Path::new("")).join(FICHES).join(&m.cle)
}

const FICHES: &str = ".fiches";

pub fn fiche(m: &Mod) -> Fiche {
    let mut f = Fiche { nom: m.nom().into(), ..Default::default() };
    if m.genre == Genre::Code {
        f.description = m.defaut.clone().map(|d| d + "\n\n").unwrap_or_default() + &m.code.iter().map(|(a, v)| format!("{a:08X} {v:04X}")).collect::<Vec<_>>().join("\n");
        return f;
    }
    let d = dossier_fiche(m);
    for l in std::fs::read_to_string(d.join("fiche.txt")).unwrap_or_default().lines() {
        match l.split_once('=') {
            Some(("nom", v)) if !v.is_empty() => f.nom = v.into(),
            Some(("auteur", v)) => f.auteur = v.into(),
            Some(("version", v)) => f.version = v.into(),
            _ => {}
        }
    }
    f.description = texte(&d.join("description.txt")).map(|t| propre(&t, 6000)).unwrap_or_default();
    f.image = Some(d.join("image")).filter(|i| i.exists());
    f
}

/// Garde la fiche d'un mod qu'on vient d'installer. Sans elle, il marche quand même.
fn garder_fiche(dir: &Path, cle: &str, f: &Fiche) {
    let d = dir.join(FICHES).join(cle);
    let _ = std::fs::remove_dir_all(&d);
    if *f == Fiche::default() {
        return;
    }
    let une = |s: &str| propre(s, 200).replace('\n', " ");
    let _ = std::fs::create_dir_all(&d);
    let _ = std::fs::write(d.join("fiche.txt"), format!("nom={}\nauteur={}\nversion={}\n", une(&f.nom), une(&f.auteur), une(&f.version)));
    let _ = std::fs::write(d.join("description.txt"), propre(&f.description, 6000));
    if let Some(i) = f.image.as_ref().filter(|i| taille(i) <= IMAGE_MAX) {
        let _ = std::fs::copy(i, d.join("image"));
    }
}

/// Plus grosse image de présentation acceptée.
pub const IMAGE_MAX: u64 = 8 << 20;

/// Texte reçu : ni caractère de commande, ni longueur sans fin.
pub fn propre(s: &str, max: usize) -> String {
    s.replace("\r\n", "\n").chars().map(|c| if c == '\t' { ' ' } else { c }).filter(|&c| c == '\n' || !c.is_control()).take(max).collect::<String>().trim().to_string()
}

/// Octets d'un fichier, ou d'un dossier et de ce qu'il contient.
pub fn taille(p: &Path) -> u64 {
    if p.is_dir() { parcourir(p).iter().map(|f| std::fs::metadata(f).map_or(0, |m| m.len())).sum() } else { std::fs::metadata(p).map_or(0, |m| m.len()) }
}

/// Place d'un mod sur le disque, fiche comprise (un code : celle de ses lignes).
pub fn taille_mod(m: &Mod) -> u64 {
    if m.genre == Genre::Code { m.code.len() as u64 * 14 } else { taille(&m.chemin) + taille(&dossier_fiche(m)) }
}

/// Place libre du disque où est (ou sera) ce dossier.
#[cfg(windows)]
pub fn libre(p: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    extern "system" {
        fn GetDiskFreeSpaceExW(dossier: *const u16, pour_moi: *mut u64, total: *mut u64, libre: *mut u64) -> i32;
    }
    let p = p.ancestors().find(|p| p.is_dir())?;
    let w: Vec<u16> = p.as_os_str().encode_wide().chain([0]).collect();
    let mut n = 0;
    (unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut n, std::ptr::null_mut(), std::ptr::null_mut()) } != 0).then_some(n)
}

#[cfg(not(windows))]
pub fn libre(_: &Path) -> Option<u64> {
    None
}

/// « 12,3 Mo ».
pub fn octets(n: u64) -> String {
    if n >> 40 != 0 {
        return "plus de 1 To".into();
    }
    let (v, u) = if n < 1 << 20 { (n as f64 / 1024.0, "Ko") } else if n < 1 << 30 { (n as f64 / 1048576.0, "Mo") } else { (n as f64 / 1073741824.0, "Go") };
    if v < 100.0 && u != "Ko" { format!("{v:.1} {u}").replace('.', ",") } else { format!("{} {u}", v.ceil()) }
}

/// Ce que prend un jeu préparé et ses sauvegardes, largement compté.
const JEU_PREPARE: u64 = 4 << 20;

/// Refuse une installation pour laquelle la place manque.
pub fn place(dir: &Path, besoin: u64) -> Result<(), String> {
    let besoin = besoin.saturating_add(JEU_PREPARE);
    match libre(dir) {
        // Une adresse ou une archive peut annoncer n'importe quoi : au-delà de 1 To, ce n'est plus une taille.
        Some(l) if l < besoin && besoin >> 40 != 0 => Err("taille annoncée invraisemblable : ce fichier n'est pas installé".into()),
        Some(l) if l < besoin => Err(format!("pas assez de place : il faut {}, le disque n'a plus que {}", octets(besoin), octets(l))),
        _ => Ok(()),
    }
}

/// Dossier de travail d'une installation, effacé avec tout ce qu'il contient quand elle finit, échec compris.
pub struct Travail(pub PathBuf);

const TRAVAIL: &str = ".travail";

impl Travail {
    pub fn new(dir: &Path) -> Result<Travail, String> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = dir.join(TRAVAIL).join(format!("{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).map_err(|e| format!("{} : {e}", d.display()))?;
        Ok(Travail(d))
    }
}

impl Drop for Travail {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
        let _ = self.0.parent().map(std::fs::remove_dir);
    }
}

/// Reste d'une installation interrompue par l'arrêt du programme.
/// shortcut: deux lanceurs ouverts ensemble, le second efface l'installation en cours du premier (elle échoue sans dégât).
pub fn balayer(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir.join(TRAVAIL));
}

// ---------------------------------------------------------------- installation, suppression

/// Avance d'une installation (fichiers écrits), et demande d'arrêt du joueur.
#[derive(Clone, Default)]
pub struct Avance {
    pub fichiers: Arc<AtomicU64>,
    pub arret: Arc<AtomicBool>,
}

impl Avance {
    fn pas(&self, n: u64) -> Result<(), String> {
        self.fichiers.fetch_add(n, Ordering::Relaxed);
        if self.arret.load(Ordering::Relaxed) { Err(INTERROMPUE.into()) } else { Ok(()) }
    }
}

pub const INTERROMPUE: &str = "installation interrompue";

const EXTRAITS: [&str; 6] = ["png", "jpg", "jpeg", "txt", "md", "nfo"];

/// Installe un fichier ou un dossier pour un jeu ; rend les clés à activer (les codes, souvent nombreux, restent inactifs).
/// `f` : la fiche du catalogue ; ce qui y manque vient des fichiers de l'archive. Un échec ne laisse rien.
pub fn installer(dir: &Path, src: &Path, f: &Fiche, avance: &Avance) -> Result<Vec<String>, String> {
    let nom = src.file_name().and_then(|n| n.to_str()).ok_or("nom de fichier illisible")?;
    let base = nom.rsplit_once('.').map_or(nom, |n| n.0);
    let travail = Travail::new(dir)?;
    match extension(src).as_str() {
        _ if src.is_dir() => {
            let v = parcourir(src);
            let k = ranger(&v, dir, nom, &travail.0, false, avance)?;
            garder_fiche(dir, &k, &completer(f, &v));
            Ok(vec![k])
        }
        x if CORRECTIFS.contains(&x) => {
            let k = copier(src, dir, &travail.0)?;
            garder_fiche(dir, &k, f);
            Ok(vec![k])
        }
        "txt" | "cht" => {
            let ajout = texte(src)?;
            if lire_codes(&ajout).is_empty() {
                return Err(format!("« {nom} » ne contient aucun code GameShark"));
            }
            let c = dir.join(CODES);
            let avant = if c.exists() { texte(&c)? + "\n" } else { String::new() };
            let neuf = travail.0.join(CODES);
            std::fs::write(&neuf, avant + &ajout).and_then(|_| std::fs::rename(neuf, c)).map_err(|e| e.to_string())?;
            Ok(Vec::new())
        }
        "zip" | "7z" => {
            let ouvert = travail.0.join("archive");
            let roms = extraire(src, &ouvert, avance)?;
            let v = parcourir(&ouvert);
            let f = completer(f, &v);
            let correctifs: Vec<&PathBuf> = v.iter().filter(|p| CORRECTIFS.contains(&extension(p).as_str())).collect();
            let r = if correctifs.is_empty() {
                ranger(&v, dir, if f.nom.is_empty() { base } else { &f.nom }, &travail.0, true, avance).map(|k| vec![k])
            } else {
                // Souvent un correctif par version du jeu : au joueur de choisir. Un échec retire ceux déjà copiés.
                let mut faits = Vec::new();
                correctifs.iter().try_for_each(|p| copier(p, dir, &travail.0).map(|k| faits.push(k))).map(|_| std::mem::take(&mut faits)).inspect_err(|_| faits.iter().for_each(|k| drop(std::fs::remove_file(dir.join(k)))))
            };
            let r = r.map_err(|e| if roms { format!("« {nom} » contient une ROM complète : mets-la dans ton dossier de ROM, elle apparaîtra comme un jeu à part") } else { e })?;
            for k in &r {
                // Plusieurs correctifs : chacun garde son nom de fichier.
                garder_fiche(dir, k, &Fiche { nom: if r.len() > 1 { String::new() } else { f.nom.clone() }, ..f.clone() });
            }
            Ok(if r.len() == 1 { r } else { Vec::new() })
        }
        _ => Err(format!("« {nom} » n'est ni un correctif, ni un zip, ni un fichier de codes")),
    }
}

/// Image et texte trouvés dans l'archive, les moins enfouis d'abord, pour ce que la fiche n'a pas.
fn completer(f: &Fiche, fichiers: &[PathBuf]) -> Fiche {
    let mut f = f.clone();
    let mut v: Vec<&PathBuf> = fichiers.iter().collect();
    v.sort_by_key(|p| p.components().count());
    let trouve = |ext: &[&str]| v.iter().find(|p| ext.contains(&extension(p).as_str()) && !rice(p)).map(|p| p.to_path_buf());
    f.image = f.image.or_else(|| trouve(&["png", "jpg", "jpeg"]));
    if f.description.is_empty() {
        f.description = trouve(&["txt", "md", "nfo"]).and_then(|p| texte(&p).ok()).unwrap_or_default();
    }
    f
}

fn rice(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| crate::pack::Nom::lire(n).is_some())
}

fn cle(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// Chemin encore libre dans `dir` : « nom.ext », sinon « nom (2).ext »…
fn nouveau(dir: &Path, nom: &str, ext: &str) -> PathBuf {
    let nom: String = nom.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).take(100).collect();
    let nom = nom.trim_matches([' ', '.']);
    let nom = if nom.is_empty() { "mod" } else { nom };
    (1..).map(|k| dir.join(if k == 1 { format!("{nom}{ext}") } else { format!("{nom} ({k}){ext}") })).find(|p| !p.exists()).unwrap()
}

/// Copie un correctif : d'abord dans le dossier de travail, puis d'un coup à sa place.
fn copier(src: &Path, dir: &Path, travail: &Path) -> Result<String, String> {
    place(dir, taille(src))?;
    let nom = cle(src);
    let (base, ext) = nom.rsplit_once('.').unwrap_or((&nom, ""));
    let cible = nouveau(dir, base, &format!(".{ext}"));
    let tmp = travail.join("copie");
    std::fs::copy(src, &tmp).and_then(|_| std::fs::rename(&tmp, &cible)).map_err(|e| e.to_string())?;
    Ok(cle(&cible))
}

/// Textures aux noms « Rice » de cette liste, réunies dans un nouveau dossier de `dir`.
fn ranger(fichiers: &[PathBuf], dir: &Path, nom: &str, travail: &Path, deplacer: bool, avance: &Avance) -> Result<String, String> {
    let png: Vec<&PathBuf> = fichiers.iter().filter(|p| rice(p)).collect();
    if png.is_empty() {
        return Err(format!("« {nom} » ne contient ni correctif ni texture au nom « Rice » (JEU#CRC#format#taille_all.png)"));
    }
    if !deplacer {
        place(dir, png.iter().map(|p| taille(p)).sum())?;
    }
    let (cible, tmp) = (nouveau(dir, nom, ""), travail.join("textures"));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    for p in png {
        avance.pas(!deplacer as u64)?;
        // Le même nom dans deux sous-dossiers (variantes) : le premier est gardé.
        let c = tmp.join(p.file_name().unwrap());
        if !c.exists() {
            if deplacer { std::fs::rename(p, c) } else { std::fs::copy(p, c).map(|_| ()) }.map_err(|e| e.to_string())?;
        }
    }
    std::fs::rename(&tmp, &cible).map_err(|e| e.to_string())?;
    Ok(cle(&cible))
}

/// Archive ouverte par le `tar` de Windows, après lecture de sa liste : ni lien, ni chemin qui sort du dossier, 8 Go au plus ;
/// seuls les fichiers utiles sont écrits. Vrai si elle contient une ROM.
fn extraire(archive: &Path, dir: &Path, avance: &Avance) -> Result<bool, String> {
    let tar = std::env::var_os("SystemRoot").map(|r| PathBuf::from(r).join("System32").join("tar.exe")).filter(|t| t.is_file()).unwrap_or("tar".into());
    let lancer = |args: &[&std::ffi::OsStr]| {
        let o = muet(std::process::Command::new(&tar).args(args)).output().map_err(|e| format!("tar : {e}"))?;
        if o.status.success() { Ok(String::from_utf8_lossy(&o.stdout).into_owned()) } else { Err("archive illisible ou abîmée".to_string()) }
    };
    let (noms, details) = (lancer(&["-tf".as_ref(), archive.as_ref()])?, lancer(&["-tvvf".as_ref(), archive.as_ref()])?);
    // `tar` ouvre bien d'autres formats que le nom du fichier ne le dit, avec des listes que la suite lirait mal. Il nomme le vrai à la fin.
    let (details, format) = details.trim_end().rsplit_once('\n').unwrap_or(("", &details));
    if !["ZIP", "7-Zip"].iter().any(|f| format.strip_prefix("Archive Format: ").is_some_and(|s| s.starts_with(f))) {
        return Err("ce fichier n'est pas une archive zip ou 7z".into());
    }
    if let Some(n) = noms.lines().find(|n| n.starts_with(['/', '\\']) || n.contains(':') || n.split(['/', '\\']).any(|p| p == "..")) {
        return Err(format!("archive refusée : « {n} » sort de son dossier"));
    }
    // Droits, liens, propriétaire, groupe, taille…
    let octets = details.lines().try_fold(0u64, |s, l| Some(s + l.split_whitespace().nth(4)?.parse::<u64>().ok().filter(|_| l.starts_with(['-', 'd']))?)).ok_or("archive refusée : elle contient des liens")?;
    if octets > 8 << 30 || noms.lines().count() > 200_000 {
        return Err("archive refusée : trop grosse une fois ouverte".into());
    }
    place(dir, octets)?;
    let ext: std::collections::BTreeSet<&str> = noms.lines().filter_map(|n| Some(n.rsplit_once('.')?.1)).collect();
    let utiles: Vec<String> = ext.iter().filter(|e| CORRECTIFS.iter().chain(&EXTRAITS).any(|u| e.eq_ignore_ascii_case(u))).map(|e| format!("--include=*.{e}")).collect();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    if !utiles.is_empty() {
        // `-v` : une ligne par fichier écrit.
        let mut p = muet(std::process::Command::new(&tar).arg("-xvf").arg(archive).arg("-C").arg(dir).args(&utiles)).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped()).spawn().map_err(|e| format!("tar : {e}"))?;
        let lignes = std::io::BufRead::split(std::io::BufReader::new(p.stderr.take().unwrap()), b'\n');
        let fini = lignes.map_while(Result::ok).try_for_each(|_| avance.pas(1));
        if fini.is_err() {
            let _ = p.kill();
        }
        let ok = p.wait().is_ok_and(|s| s.success());
        fini?;
        if !ok {
            return Err("archive illisible ou abîmée".into());
        }
    }
    Ok(ext.iter().any(|e| ["z64", "n64", "v64"].iter().any(|r| e.eq_ignore_ascii_case(r))))
}

/// Programme de Windows lancé sans console.
pub fn muet(c: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(c, 0x0800_0000);
    c.stdin(std::process::Stdio::null())
}

/// Tous les fichiers d'un dossier et de ses sous-dossiers, dans l'ordre des noms, ceux d'un dossier avant ses sous-dossiers. Les
/// liens ne sont pas suivis.
pub fn parcourir(dir: &Path) -> Vec<PathBuf> {
    let (mut v, mut reste) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(d) = reste.pop() {
        let mut l: Vec<_> = std::fs::read_dir(d).into_iter().flatten().flatten().collect();
        l.sort_by_key(|e| e.file_name());
        let est = |e: &std::fs::DirEntry, dossier: bool| e.file_type().is_ok_and(|t| if dossier { t.is_dir() } else { t.is_file() });
        v.extend(l.iter().filter(|e| est(e, false)).map(|e| e.path()));
        reste.extend(l.iter().rev().filter(|e| est(e, true)).map(|e| e.path()));
    }
    v
}

/// Un fichier ou un dossier va à la corbeille si possible ; un code est retiré de `codes.txt`.
pub fn supprimer(m: &Mod) -> Result<(), String> {
    if m.genre == Genre::Code {
        let s = texte(&m.chemin)?;
        let b = lire_codes(&s).into_iter().find(|b| b.nom == m.nom()).ok_or("ce code n'est plus dans codes.txt")?;
        let reste: String = s.lines().enumerate().filter(|(k, _)| !b.lignes.contains(k)).map(|(_, l)| format!("{l}\n")).collect();
        return std::fs::write(&m.chemin, reste).map_err(|e| e.to_string());
    }
    jeter(&m.chemin)?;
    let _ = std::fs::remove_dir_all(dossier_fiche(m));
    Ok(())
}

/// À la corbeille si possible, sinon effacé.
pub fn jeter(p: &Path) -> Result<(), String> {
    // FOF_ALLOWUNDO, sans question ni fenêtre (la confirmation est dans le lanceur).
    if effacer(p, 0x40 | 0x10 | 0x4 | 0x400) {
        return Ok(());
    }
    if p.is_dir() { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) }.map_err(|e| e.to_string())
}

#[cfg(windows)]
fn effacer(p: &Path, options: u16) -> bool {
    use std::os::windows::ffi::OsStrExt;
    /// SHFILEOPSTRUCTW.
    #[repr(C)]
    struct Operation {
        fenetre: usize,
        quoi: u32,
        de: *const u16,
        vers: *const u16,
        options: u16,
        annule: i32,
        noms: usize,
        titre: *const u16,
    }
    #[link(name = "shell32")]
    extern "system" {
        fn SHFileOperationW(o: *mut Operation) -> i32;
    }
    let de: Vec<u16> = p.as_os_str().encode_wide().chain([0, 0]).collect();
    // FO_DELETE
    let mut o = Operation { fenetre: 0, quoi: 3, de: de.as_ptr(), vers: std::ptr::null(), options, annule: 0, noms: 0, titre: std::ptr::null() };
    unsafe { SHFileOperationW(&mut o) == 0 && o.annule == 0 && !p.exists() }
}

#[cfg(not(windows))]
fn effacer(_: &Path, _: u16) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes() {
        let s = "; mes codes\r\n[Vies infinies]\r\n8033B21D 0064\r\n\r\nÉtoiles, noms longs et accentués :\n81207708 FFFF\nD033AFA1 0020\n50000302 0001\n80100000 0005\n\nTitre sans code\nChoix\n8033B21D 00??\nDémarrage\nDE000400 0000\nVies infinies\n8033B21E0001\n";
        let v = lire_codes(s);
        assert_eq!(v.iter().map(|b| &b.nom[..]).collect::<Vec<_>>(), ["Vies infinies", "Étoiles, noms longs et accentués", "Choix", "Démarrage", "Vies infinies (2)"]);
        assert_eq!(v[0].code, [(0x8033_B21D, 0x64)]);
        let d = (0xD033_AFA1, 0x20);
        assert_eq!(v[1].code, [(0x8120_7708, 0xFFFF), d, (0x8010_0000, 5), d, (0x8010_0002, 6), d, (0x8010_0004, 7)]);
        assert!(v[2].defaut.is_some() && v[3].defaut.is_some() && v[4].defaut.is_none());
        assert_eq!(v[1].lignes, 4..9);
    }

    /// Liste, ordre, installation, zip hostile et suppression d'un code, dans un dossier vide.
    #[test]
    fn dossier() {
        let base = std::env::current_exe().unwrap().with_file_name(format!("essai-mods-{}", std::process::id()));
        let (dir, src) = (base.join("mods"), base.join("source"));
        let (rien, va) = (Fiche::default(), Avance::default());
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&src).unwrap();
        let long = "Été très long ".repeat(12);
        let ips = src.join(format!("{long}.ips"));
        std::fs::write(&ips, b"PATCHEOF").unwrap();
        let a = installer(&dir, &ips, &rien, &va).unwrap();
        let b = installer(&dir, &ips, &rien, &va).unwrap();
        assert!(a != b && b[0].ends_with(" (2).ips"));
        std::fs::write(src.join("c.txt"), "Un\n80000000 0001\nDeux\n80000001 0002\n").unwrap();
        assert!(installer(&dir, &src.join("c.txt"), &rien, &va).unwrap().is_empty());
        std::fs::write(src.join("rien.txt"), "bonjour").unwrap();
        assert!(installer(&dir, &src.join("rien.txt"), &rien, &va).is_err() && installer(&dir, &src, &rien, &va).is_err());
        let mut v = lister(&dir);
        assert_eq!(v.len(), 4);
        v.rotate_left(1);
        v[0].actif = true;
        let ordre: Vec<String> = v.iter().map(|m| m.cle.clone()).collect();
        ecrire(&dir, &v).unwrap();
        let v = lister(&dir);
        assert_eq!(v.iter().map(|m| m.cle.clone()).collect::<Vec<_>>(), ordre);
        assert!(v[0].actif && v.iter().filter(|m| m.actif).count() == 1);
        supprimer(v.iter().find(|m| m.nom() == "Un").unwrap()).unwrap();
        assert!(lister(&dir).iter().filter(|m| m.genre == Genre::Code).map(|m| m.nom()).eq(["Deux"]));

        // Zip écrits par scripts/essais/correctifs.py : un pack, un qui sort de son dossier, un abîmé.
        for (nom, zip) in [("Pack élu.zip", &include_bytes!("essais_correctifs/pack.zip")[..]), ("mechant.zip", include_bytes!("essais_correctifs/mechant.zip")), ("abime.zip", b"PK\x03\x04rien")] {
            std::fs::write(src.join(nom), zip).unwrap();
        }
        assert_eq!(installer(&dir, &src.join("Pack élu.zip"), &Fiche { auteur: "Zoé\n".into(), ..rien.clone() }, &va).unwrap(), ["Pack élu"]);
        assert_eq!(parcourir(&dir.join("Pack élu")).len(), 1);
        let v = lister(&dir);
        let m = v.iter().find(|m| m.genre == Genre::Textures).unwrap();
        let f = fiche(m);
        assert_eq!((&f.nom[..], &f.auteur[..], &f.description[..]), ("Pack élu", "Zoé", "essai"));
        assert!(std::fs::read(f.image.unwrap()).unwrap() == b"essai" && taille_mod(m) > 15);
        assert!(installer(&dir, &src.join("mechant.zip"), &rien, &va).unwrap_err().contains("sort de son dossier"));
        assert!(installer(&dir, &src.join("abime.zip"), &rien, &va).is_err());
        if cfg!(windows) {
            // Un tar qui se dit zip, et une installation arrêtée par le joueur.
            assert!(muet(std::process::Command::new("C:/Windows/System32/tar.exe").arg("-cf").arg(src.join("tar.zip")).arg("-C").arg(&src).arg("c.txt")).status().unwrap().success());
            assert!(installer(&dir, &src.join("tar.zip"), &rien, &va).unwrap_err().contains("n'est pas une archive zip"));
        }
        let fini = va.fichiers.swap(0, Ordering::Relaxed);
        va.arret.store(true, Ordering::Relaxed);
        assert!(fini > 0 && installer(&dir, &src.join("Pack élu.zip"), &rien, &va).unwrap_err() == INTERROMPUE);
        assert!(!dir.join(TRAVAIL).exists() && lister(&dir).len() == 4);

        // Deux correctifs actifs dont un abîmé : l'ordre n'y est pour rien. Le lanceur impose les siens.
        let (d2, rom) = (base.join("deux"), base.join("jeu.z64"));
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::write(&rom, [&[0x80, 0x37, 0x12, 0x40][..], &[0; 60]].concat()).unwrap();
        std::fs::write(d2.join("a.ips"), b"PATCH\0\x60\0\0\x01\x09EOF").unwrap();
        std::fs::write(d2.join("b.ips"), b"PATCH\0").unwrap();
        std::fs::write(d2.join(ETAT), "1 a.ips\n1 b.ips\n").unwrap();
        let e = contenu(&rom, &lister(&d2)).unwrap_err();
        assert!(e.contains("« b »") && !e.contains("ordre"));
        assert_eq!(contenu(&rom, &imposer(lister(&d2), "a.ips").unwrap()).unwrap()[0x6000], 9);
        assert!(contenu(&rom, &imposer(lister(&d2), "").unwrap()).unwrap()[0x6000] == 0 && imposer(lister(&d2), "c.ips").is_err());
        // Effacement par Windows, sans passer par la corbeille de la machine d'essai.
        assert!(!cfg!(windows) || effacer(&dir.join("Pack élu"), 0x10 | 0x4 | 0x400) && !dir.join("Pack élu").exists());
        assert!(libre(&dir.join("pas/encore/là")).is_none_or(|l| l > 0) && place(&dir, 1 << 60).is_err() == cfg!(windows));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
