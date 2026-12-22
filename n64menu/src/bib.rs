//! Bibliothèque : ROM trouvées dans les dossiers choisis, réglages par jeu, état de préparation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct Jeu {
    pub rom: PathBuf,
    pub titre: String,
    pub tags: String,
    /// Code de la cartouche et version, en minuscules (ex. « nsmp00 ») : nom du dossier du jeu.
    pub code: String,
    pub dir: PathBuf,
}

/// Dossier des données : jeux préparés, sauvegardes, réglages.
pub fn racine() -> PathBuf {
    if let Some(d) = std::env::var_os("N64_DONNEES") {
        return PathBuf::from(d);
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join("n64native")
}

/// Fichier « clé=valeur » par ligne.
pub fn lire_kv(p: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
        .collect()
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

pub fn scanner_un(p: &Path) -> Option<Jeu> {
    let code = code(p)?;
    let (titre, tags) = nom(p);
    let dir = racine().join("jeux").join(&code);
    Some(Jeu { rom: p.to_path_buf(), titre, tags, code, dir })
}

pub fn scanner(dossiers: &[PathBuf]) -> Vec<Jeu> {
    let mut v = Vec::new();
    for d in dossiers {
        let Ok(rd) = std::fs::read_dir(d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if !matches!(ext.as_str(), "z64" | "n64" | "v64") {
                continue;
            }
            v.extend(scanner_un(&p));
        }
    }
    v.sort_by(|a, b| a.titre.to_lowercase().cmp(&b.titre.to_lowercase()).then(a.tags.cmp(&b.tags)));
    // Deux ROM au même code (copies) : on garde la première.
    v.dedup_by(|a, b| a.code == b.code);
    v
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
}

impl Reglages {
    pub fn lire(dir: &Path) -> Reglages {
        let kv = lire_kv(&dir.join("reglages.txt"));
        let n = |k: &str, d: u32| kv.get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        Reglages { echelle: n("echelle", 2).clamp(1, 8), large: n("large", 0) != 0, textures: n("textures", 0).min(2), lisse: n("lisse", 1) != 0, rumble: n("rumble", 0) != 0, plein: n("plein", 0) != 0 }
    }

    pub fn ecrire(&self, dir: &Path) {
        let mut kv = BTreeMap::new();
        kv.insert("echelle".into(), self.echelle.to_string());
        kv.insert("large".into(), (self.large as u32).to_string());
        kv.insert("textures".into(), self.textures.to_string());
        kv.insert("lisse".into(), (self.lisse as u32).to_string());
        kv.insert("rumble".into(), (self.rumble as u32).to_string());
        kv.insert("plein".into(), (self.plein as u32).to_string());
        ecrire_kv(&dir.join("reglages.txt"), &kv);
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
    #[test]
    fn nom() {
        let (t, g) = super::nom(std::path::Path::new("Super Mario 64 (Europe) (En,Fr,De) [!].n64"));
        assert_eq!(t, "Super Mario 64");
        assert_eq!(g, "Europe · En,Fr,De");
    }
}
