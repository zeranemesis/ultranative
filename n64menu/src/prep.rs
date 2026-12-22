//! Préparation des jeux en arrière-plan, à basse priorité : une partie sans fenêtre récolte le code que
//! l'analyse de la ROM n'a pas vu (le jeu est recompilé au lancement par le moteur, rien d'autre n'est stocké).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, PartialEq)]
pub enum Etat {
    AFaire,
    Prep { etape: String, avance: f32 },
    Pret,
    Echec(String),
}

pub struct Tache {
    pub code: String,
    pub rom: PathBuf,
    pub dir: PathBuf,
}

#[derive(Default)]
pub struct Partage {
    pub etats: Mutex<HashMap<String, Etat>>,
    /// Jeux demandés en premier (lancement d'un jeu pas encore prêt, code manquant trouvé en jouant).
    pub urgent: Mutex<VecDeque<Tache>>,
    /// Tous les jeux connus, préparés dans l'ordre quand rien n'est urgent.
    pub tous: Mutex<Vec<Tache>>,
    /// Un jeu tourne : on ne commence pas de nouvelle préparation.
    pub en_jeu: AtomicBool,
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

/// Basse priorité et pas de console : la préparation ne gêne ni le jeu ni le menu.
fn discret(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0000_4000 | 0x0800_0000);
    }
    c
}

/// État enregistré d'un jeu (fichier etat.txt de son dossier).
pub fn etat_disque(dir: &Path) -> Etat {
    match std::fs::read_to_string(dir.join("etat.txt")) {
        Ok(s) if s.starts_with("pret") => Etat::Pret,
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
    std::thread::Builder::new()
        .name("preparation".into())
        .spawn(move || loop {
            let t = if p.en_jeu.load(Ordering::Relaxed) {
                None
            } else if let Some(t) = p.urgent.lock().unwrap().pop_front() {
                Some(t)
            } else if p.auto.load(Ordering::Relaxed) {
                let tous = p.tous.lock().unwrap();
                tous.iter().find(|t| p.etat(&t.code) == Etat::AFaire).map(|t| Tache { code: t.code.clone(), rom: t.rom.clone(), dir: t.dir.clone() })
            } else {
                None
            };
            match t {
                Some(t) => {
                    let e = preparer(&p, &t);
                    if let Etat::Echec(m) = &e {
                        let _ = std::fs::write(t.dir.join("etat.txt"), format!("echec {m}\n"));
                    }
                    p.set(&t.code, e);
                }
                None => std::thread::sleep(std::time::Duration::from_millis(500)),
            }
        })
        .expect("fil de préparation");
}

pub fn preparer(p: &Partage, t: &Tache) -> Etat {
    let _ = std::fs::create_dir_all(&t.dir);
    // Le moteur recompile le jeu à chaque lancement (une à deux secondes) et, s'il tombe sur du code inconnu,
    // le récolte et se recompile sans s'arrêter : une seule partie d'exploration suffit.
    p.set(&t.code, Etat::Prep { etape: "Exploration du jeu".into(), avance: 0.1 });
    let o = discret(moteur().arg(&t.rom).arg("--dir").arg(&t.dir).args(["--frames", "3600", "--headless"]).env("N64_INPUT", exploration()).env("N64_EXPLORATION", "1").env("N64_SANS_GPU", "1")).output();
    match o {
        Ok(o) if o.status.code() == Some(0) => {
            let _ = std::fs::write(t.dir.join("etat.txt"), "pret\n");
            Etat::Pret
        }
        Ok(o) => Etat::Echec(dernieres(&String::from_utf8_lossy(&o.stderr))),
        Err(e) => Etat::Echec(format!("moteur : {e}")),
    }
}

fn dernieres(s: &str) -> String {
    let l: Vec<&str> = s.lines().filter(|l| !l.starts_with("[pi]") && !l.starts_with("[fil]")).collect();
    l[l.len().saturating_sub(3)..].join(" | ")
}
