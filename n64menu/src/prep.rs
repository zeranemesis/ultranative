//! Préparation des jeux en arrière-plan, à basse priorité : une partie sans fenêtre récolte le code que
//! l'analyse de la ROM n'a pas vu (le jeu est recompilé au lancement par le moteur, rien d'autre n'est stocké).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, PartialEq)]
pub enum Etat {
    AFaire,
    Prep { avance: f32 },
    Pret,
    /// Code préparé effacé par le joueur pour la place : refait seulement pour jouer, pas d'avance.
    Efface,
    Echec(String),
}

#[derive(Clone)]
pub struct Tache {
    pub code: String,
    pub rom: PathBuf,
    pub dir: PathBuf,
    pub mods: PathBuf,
    pub correctifs: String,
}

impl From<&crate::bib::Jeu> for Tache {
    fn from(j: &crate::bib::Jeu) -> Tache {
        Tache { code: j.code.clone(), rom: j.rom.clone(), dir: j.dir.clone(), mods: j.mods.clone(), correctifs: j.correctifs.clone() }
    }
}

#[derive(Default)]
pub struct Partage {
    pub etats: Mutex<HashMap<String, Etat>>,
    /// Jeux demandés en premier (lancement d'un jeu pas encore prêt, code manquant trouvé en jouant).
    pub urgent: Mutex<VecDeque<Tache>>,
    /// Tous les jeux connus, préparés dans l'ordre quand rien n'est urgent.
    pub tous: Mutex<Vec<Tache>>,
    /// Un jeu tourne : aucune préparation, celles en cours sont arrêtées (reprises après).
    pub en_jeu: AtomicBool,
    /// Jeu que le joueur attend (son code) : les autres préparations d'arrière-plan lui laissent la place.
    pub attendu: Mutex<Option<String>>,
    pub auto: AtomicBool,
}

impl Partage {
    pub fn etat(&self, code: &str) -> Etat {
        self.etats.lock().unwrap().get(code).cloned().unwrap_or(Etat::AFaire)
    }
    fn set(&self, code: &str, e: Etat) {
        self.etats.lock().unwrap().insert(code.to_string(), e);
    }
}

pub fn outils() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default()
}

/// Le moteur est dans ce même exécutable, lancé à part : un jeu qui s'arrête n'emporte pas le menu.
pub fn moteur() -> Command {
    let mut c = Command::new(std::env::current_exe().unwrap_or_default());
    c.arg("--moteur");
    c
}

/// Pas de console ; en arrière-plan, priorité la plus basse : la préparation ne prend que le temps libre du PC.
fn discret(c: &mut Command, urgent: bool) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 | if urgent { 0x20 } else { 0x40 });
    }
    c
}

/// Préparations menées de front : une partie occupe surtout un cœur.
fn paralleles() -> usize {
    (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2) / 4).clamp(1, 4)
}

/// Marque d'un jeu prêt ; son numéro change quand la préparation produit autre chose (2 : vignette).
const PRET: &str = "pret 2";
pub const EFFACE: &str = "efface";

/// État enregistré d'un jeu (fichier etat.txt de son dossier).
pub fn etat_disque(dir: &Path) -> Etat {
    match std::fs::read_to_string(dir.join("etat.txt")) {
        Ok(s) if s.starts_with(PRET) => Etat::Pret,
        Ok(s) if s.starts_with(EFFACE) => Etat::Efface,
        Ok(s) if s.starts_with("echec") => Etat::Echec(s.trim_start_matches("echec").trim().to_string()),
        _ => Etat::AFaire,
    }
}

/// Entrées d'exploration : START et A en alternance, puis le stick dans quatre directions, pour passer les
/// écrans titres et entrer dans le jeu.
fn exploration() -> String {
    let mut v = Vec::new();
    for (i, f) in (150..2400).step_by(45).enumerate() {
        v.push(format!("{f}+4:{}", if i % 3 == 0 { "START" } else { "A" }));
    }
    for (i, f) in (2400..3600).step_by(120).enumerate() {
        let d = ["Y80", "X80", "Y-80", "X-80"][i % 4];
        v.push(format!("{f}+100:{d}"));
        v.push(format!("{}+4:A", f + 50));
    }
    v.join(";")
}

pub fn demarrer(p: Arc<Partage>) {
    for _ in 0..paralleles() {
        let p = p.clone();
        std::thread::Builder::new()
            .name("preparation".into())
            .spawn(move || loop {
                let Some((t, urgent)) = p.prendre() else {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                    continue;
                };
                let e = preparer(&p, &t, urgent);
                if let Etat::Echec(m) = &e {
                    let _ = std::fs::write(t.dir.join("etat.txt"), format!("echec {m}\n"));
                }
                p.set(&t.code, e);
            })
            .expect("fil de préparation");
    }
}

impl Partage {
    /// Prochain jeu à préparer, marqué aussitôt pour qu'un autre fil ne le prenne pas.
    fn prendre(&self) -> Option<(Tache, bool)> {
        if self.en_jeu.load(Ordering::Relaxed) {
            return None;
        }
        let mut e = self.etats.lock().unwrap();
        let libre = |e: &HashMap<String, Etat>, c: &str| !matches!(e.get(c), Some(Etat::Prep { .. }));
        let (t, urgent) = {
            let mut u = self.urgent.lock().unwrap();
            match u.iter().position(|t| libre(&e, &t.code)) {
                Some(i) => (u.remove(i)?, true),
                None if self.auto.load(Ordering::Relaxed) && self.attendu.lock().unwrap().is_none() => {
                    let tous = self.tous.lock().unwrap();
                    (tous.iter().find(|t| matches!(e.get(&t.code), None | Some(Etat::AFaire)))?.clone(), false)
                }
                None => return None,
            }
        };
        e.insert(t.code.clone(), Etat::Prep { avance: 0.0 });
        Some((t, urgent))
    }
}

/// Images de la partie d'exploration.
const IMAGES: u32 = 3600;

/// Le moteur recompile le jeu à chaque lancement (une à deux secondes) et, s'il tombe sur du code inconnu,
/// le récolte et se recompile sans s'arrêter : une seule partie d'exploration suffit.
pub fn preparer(p: &Partage, t: &Tache, urgent: bool) -> Etat {
    let _ = std::fs::create_dir_all(&t.dir);
    let journal = t.dir.join("preparation.txt");
    let lancer = || -> std::io::Result<std::process::Child> {
        let mut c = moteur();
        c.arg(&t.rom).arg("--dir").arg(&t.dir).arg("--mods").arg(&t.mods).arg("--correctifs").arg(&t.correctifs).args(["--frames", &IMAGES.to_string(), "--headless"]);
        c.env("N64_INPUT", exploration()).env("N64_EXPLORATION", "1").env("N64_SANS_GPU", "1").env("N64_VIGNETTE", "1");
        discret(&mut c, urgent).stdin(Stdio::null()).stdout(Stdio::null()).stderr(std::fs::File::create(&journal)?).spawn()
    };
    let mut ch = match lancer() {
        Ok(c) => c,
        Err(e) => return Etat::Echec(format!("moteur : {e}")),
    };
    let code = loop {
        match ch.try_wait() {
            Ok(Some(s)) => break s.code(),
            Ok(None) => {}
            Err(e) => return Etat::Echec(format!("moteur : {e}")),
        }
        // Le jeu ou une demande du joueur passe avant : on reprendra ce jeu plus tard, avec ce qu'il a déjà récolté.
        if p.en_jeu.load(Ordering::Relaxed) || (!urgent && p.attendu.lock().unwrap().as_ref().is_some_and(|c| *c != t.code)) {
            let _ = ch.kill();
            let _ = ch.wait();
            return Etat::AFaire;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        p.set(&t.code, Etat::Prep { avance: avancement(&journal) });
    };
    if code == Some(0) {
        let _ = std::fs::write(t.dir.join("etat.txt"), PRET);
        let _ = std::fs::remove_file(&journal);
        return Etat::Pret;
    }
    Etat::Echec(dernieres(&lire(&journal)))
}

/// Part de l'exploration déjà faite : le moteur note dans son journal l'image où il en est.
fn avancement(journal: &Path) -> f32 {
    let s = lire(journal);
    s.lines().rev().find_map(|l| l.strip_prefix("[avance] ")?.parse::<f32>().ok()).unwrap_or(0.0) / IMAGES as f32
}

/// Journal du moteur (texte abîmé par un arrêt : lu quand même).
pub fn lire(journal: &Path) -> String {
    std::fs::read(journal).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// Dernières lignes utiles d'un journal du moteur.
pub fn dernieres(s: &str) -> String {
    let l: Vec<&str> = s.lines().filter(|l| !l.starts_with('[') || l.starts_with("[plantage]")).collect();
    l[l.len().saturating_sub(3)..].join(" | ")
}
