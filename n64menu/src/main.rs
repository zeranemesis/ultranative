#![cfg_attr(windows, windows_subsystem = "windows")]
//! Lanceur Nintendo 64 : un seul menu pour tous les jeux. Les ROM déposées dans les dossiers choisis sont
//! préparées en arrière-plan (code natif compilé une fois par jeu), puis lancées par le moteur, contenu dans ce programme (`--moteur <rom>…`).
//! Souris, clavier (flèches, Entrée) ou manette (croix ou stick, L/R pour défiler par page, A pour jouer).

mod bib;
mod catalogue;
mod disque;
mod page;
mod prep;
mod vue;
#[cfg(test)]
mod ecran;

use bib::{Jeu, Reglages};
use eframe::egui;
use prep::{Etat, Partage, Tache};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

/// Résultat d'un travail fait à côté, appliqué au menu dans le fil d'affichage.
type Fait = Box<dyn FnOnce(&mut Menu) + Send>;

struct Menu {
    jeux: Vec<Jeu>,
    p: Arc<Partage>,
    sel: usize,
    cols: usize,
    filtre: String,
    reglages: Option<Reglages>,
    dossiers: String,
    voir_options: bool,
    /// Manette et clavier dans les réglages du jeu (sinon dans la grille), et ligne choisie.
    regle: bool,
    ligne: usize,
    images: std::collections::HashMap<String, Option<vue::Images>>,
    /// Numéro de l'image dessinée et vignettes lues pendant celle-ci.
    vue: u64,
    lectures: usize,
    /// Titre et dossier du jeu en cours.
    partie: Option<(String, PathBuf, Child)>,
    /// Jeu à lancer dès qu'il est prêt.
    attente: Option<usize>,
    message: String,
    gilrs: Option<gilrs::Gilrs>,
    /// Direction tenue sur la manette et date du prochain pas (répétition).
    tenu: ((i32, i32), std::time::Instant),
    ctx: egui::Context,
    faits: (Sender<Fait>, Receiver<Fait>),
    /// Numéro de la dernière lecture des dossiers demandée ; vrai quand une a abouti.
    lecture: u64,
    lu: bool,
    /// Numéro de la dernière mesure de l'espace disque demandée.
    mesure: u64,
    /// Dossier des mods, si le joueur l'a déplacé.
    dossier_mods: Option<PathBuf>,
    mods: Option<page::Mods>,
    disque: Option<page::Disque>,
}

fn config() -> PathBuf {
    bib::racine().join("menu.txt")
}

impl Menu {
    fn new(ctx: egui::Context) -> Menu {
        let kv = bib::lire_kv(&config());
        let dossiers = kv.get("roms").cloned().unwrap_or_else(|| prep::outils().join("jeux").to_string_lossy().into_owned());
        let p = Arc::new(Partage::default());
        p.auto.store(kv.get("auto").map(|v| v != "0").unwrap_or(true), Ordering::Relaxed);
        prep::demarrer(p.clone());
        // Une installation coupée par la fermeture du lanceur ne laisse rien.
        std::thread::spawn(|| std::fs::read_dir(bib::dossier_mods()).into_iter().flatten().flatten().for_each(|d| n64native::mods::balayer(&d.path())));
        let mut m = Menu { ctx, faits: channel(), lecture: 0, lu: false, mesure: 0, dossier_mods: kv.get("mods").map(PathBuf::from), mods: None, disque: None, jeux: Vec::new(), p, sel: 0, cols: 4, filtre: String::new(), reglages: None, voir_options: false, regle: false, ligne: 1, images: Default::default(), vue: 0, lectures: 0, dossiers, partie: None, attente: None, message: String::new(), gilrs: gilrs::Gilrs::new().ok(), tenu: ((0, 0), std::time::Instant::now()) };
        m.rescanner();
        m
    }

    fn rescanner(&mut self) {
        let ds: Vec<PathBuf> = self.dossiers.split(';').map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from).collect();
        (self.lecture, self.lu) = (self.lecture + 1, false);
        let n = self.lecture;
        self.fond(move || {
            let (jeux, erreurs) = bib::scanner(&ds);
            let etats = jeux.iter().map(|j| prep::etat_disque(&j.dir)).collect();
            Box::new(move |m| if m.lecture == n { m.recevoir(jeux, etats, erreurs) })
        });
    }

    /// Nouvelle bibliothèque : le jeu choisi et celui qui attend restent les mêmes.
    fn recevoir(&mut self, jeux: Vec<Jeu>, etats: Vec<Etat>, erreurs: Vec<String>) {
        let attente = self.attente.take();
        let place = |i: usize| jeux.iter().position(|j| self.jeux.get(i).is_some_and(|a| a.rom == j.rom));
        let (sel, attente) = (place(self.sel), attente.and_then(place));
        (self.jeux, self.sel, self.lu) = (jeux, sel.unwrap_or(self.sel), true);
        *self.p.attendu.lock().unwrap() = None;
        if !erreurs.is_empty() {
            self.message = erreurs.join(" ");
        }
        {
            let mut e = self.p.etats.lock().unwrap();
            for (j, d) in self.jeux.iter().zip(etats) {
                if !matches!(e.get(&j.code), Some(Etat::Prep { .. })) {
                    e.insert(j.code.clone(), d);
                }
            }
        }
        *self.p.tous.lock().unwrap() = self.jeux.iter().map(Tache::from).collect();
        self.sel = self.sel.min(self.jeux.len().saturating_sub(1));
        self.reglages = self.jeux.get(self.sel).map(|j| Reglages::lire(&j.dir));
        if let Some(d) = &self.disque {
            self.mesurer(d.message.clone());
        }
        let (l, p) = (self.jeux.iter().map(|j| (j.rom.clone(), j.dir.clone())).collect::<Vec<_>>(), self.p.clone());
        std::thread::spawn(move || bib::noter(&l, &p.en_jeu));
        if let Some(i) = attente {
            self.jouer(i);
        }
    }

    /// Faux tant que la bibliothèque ne dit pas encore à quel dossier mènent les mods choisis.
    fn a_jour(&self) -> bool {
        self.lu && self.mods.as_ref().is_none_or(|m| !m.change)
    }

    fn sauver_config(&self) {
        let mut kv = BTreeMap::new();
        kv.insert("roms".into(), self.dossiers.clone());
        kv.insert("auto".into(), if self.p.auto.load(Ordering::Relaxed) { "1" } else { "0" }.into());
        if let Some(d) = &self.dossier_mods {
            kv.insert("mods".into(), d.to_string_lossy().into_owned());
        }
        bib::ecrire_kv(&config(), &kv);
    }

    fn choisir(&mut self, i: usize) {
        if i < self.jeux.len() && i != self.sel {
            self.sel = i;
            self.reglages = Some(Reglages::lire(&self.jeux[i].dir));
        }
    }

    fn urgent(&self, i: usize) {
        let j = &self.jeux[i];
        let mut u = self.p.urgent.lock().unwrap();
        if !u.iter().any(|t| t.code == j.code) {
            u.push_front(Tache::from(j));
        }
    }

    fn jouer(&mut self, i: usize) {
        if self.partie.is_some() || i >= self.jeux.len() {
            return;
        }
        if !self.a_jour() {
            self.attente = Some(i);
            return;
        }
        match self.p.etat(&self.jeux[i].code) {
            Etat::Pret => {}
            Etat::Echec(_) => {}
            e => {
                *self.p.attendu.lock().unwrap() = Some(self.jeux[i].code.clone());
                if matches!(e, Etat::AFaire | Etat::Efface) {
                    self.urgent(i);
                }
                self.attente = Some(i);
                return;
            }
        }
        let j = &self.jeux[i];
        let r = Reglages::lire(&j.dir);
        let mut c = prep::moteur();
        c.arg(&j.rom).arg("--dir").arg(&j.dir).arg("--mods").arg(&j.mods).arg("--correctifs").arg(&j.correctifs);
        if r.extraire {
            c.env("N64_EXTRAIRE", j.mods.join("Textures extraites"));
        }
        for (k, v) in r.env() {
            c.env(k, v);
        }
        // Le journal du moteur dit ce qui s'est passé si le jeu s'arrête tout seul.
        if let Ok(f) = std::fs::File::create(j.dir.join("journal.txt")) {
            c.stderr(f);
        }
        match c.spawn() {
            Ok(ch) => {
                self.p.en_jeu.store(true, Ordering::Relaxed);
                self.partie = Some((j.titre.clone(), j.dir.clone(), ch));
                self.message = format!("En jeu : {}", j.titre);
            }
            Err(e) => self.message = format!("Lancement impossible : {e}"),
        }
    }

    fn suivre_partie(&mut self) {
        let Some((titre, dir, ch)) = &mut self.partie else {
            if let Some(i) = self.attente.filter(|_| self.a_jour()) {
                let e = self.p.etat(&self.jeux[i].code);
                if matches!(e, Etat::Pret | Etat::Echec(_)) {
                    self.attente = None;
                    *self.p.attendu.lock().unwrap() = None;
                    match e {
                        Etat::Echec(m) => self.message = format!("{} : préparation en échec ({m}). « Jouer » le lance quand même.", self.jeux[i].titre),
                        _ => self.jouer(i),
                    }
                }
            }
            return;
        };
        let Ok(Some(st)) = ch.try_wait() else { return };
        let (titre, journal) = (std::mem::take(titre), dir.join("journal.txt"));
        self.partie = None;
        self.p.en_jeu.store(false, Ordering::Relaxed);
        self.message = match st.code() {
            Some(0) => String::new(),
            Some(2) => {
                // Souvent un fichier changé hors du lanceur : la bibliothèque le retrouve.
                self.rescanner();
                format!("{titre} ne peut pas démarrer. {}", prep::dernieres(&prep::lire(&journal)))
            }
            Some(6) => "Aucune carte graphique utilisable : mets à jour son pilote.".into(),
            c => format!("{titre} s'est arrêté tout seul (code {:x}). Détails : {}", c.unwrap_or(-1), journal.display()),
        };
        // Réglages peut-être changés dans le menu pause.
        self.reglages = self.jeux.get(self.sel).map(|j| Reglages::lire(&j.dir));
    }

    /// Fichiers déposés : pour le jeu choisi, sauf une ROM ou un dossier (de ROM) hors de la page des mods.
    fn deposer(&mut self, d: PathBuf) {
        let ext = d.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if let (Some(p), true) = (&mut self.disque, d.is_dir()) {
            p.vers = d.to_string_lossy().into_owned();
        } else if matches!(&ext[..], "z64" | "n64" | "v64") || (self.mods.is_none() && d.is_dir()) || self.jeux.is_empty() {
            let d = if d.is_dir() { d.as_path() } else { d.parent().unwrap_or(&d) }.to_string_lossy().into_owned();
            if !self.dossiers.split(';').any(|x| x.trim() == d) {
                self.dossiers = [self.dossiers.trim_matches(';'), &d].join(";");
            }
            self.sauver_config();
            self.rescanner();
        } else {
            if self.mods.is_none() {
                self.ouvrir_mods();
            }
            self.installer(d, None);
        }
    }

    fn regler(&mut self, ligne: usize, d: i32) {
        if let Some(r) = &mut self.reglages {
            r.changer(ligne, d);
            r.ecrire(&self.jeux[self.sel].dir);
        }
    }

    /// Oublie la préparation d'un jeu et la recommence.
    fn refaire(&mut self, i: usize) {
        let j = &self.jeux[i];
        let _ = std::fs::remove_file(j.dir.join("etat.txt"));
        self.p.etats.lock().unwrap().insert(j.code.clone(), Etat::AFaire);
        self.images.remove(&j.code);
        self.urgent(i);
    }

    /// Commandes de la manette : direction (répétée tant qu'elle est tenue) et boutons.
    fn manette(&mut self) -> Cmd {
        use gilrs::{Axis, Button};
        let mut c = Cmd::default();
        let Some(g) = &mut self.gilrs else { return c };
        while let Some(ev) = g.next_event() {
            if let gilrs::EventType::ButtonPressed(b, _) = ev.event {
                match b {
                    Button::South | Button::Start => c.a = true,
                    Button::East | Button::West => c.b = true,
                    Button::North => c.y = true,
                    Button::LeftTrigger2 => c.z = true,
                    _ => {}
                }
            }
        }
        // En jeu, la manette est au jeu.
        if self.partie.is_some() {
            return Cmd::default();
        }
        let d = g.gamepads().next().map_or((0, 0), |(_, m)| {
            let (x, y) = (m.value(Axis::LeftStickX), m.value(Axis::LeftStickY));
            let t = |b| m.is_pressed(b) as i32;
            let h = t(Button::DPadRight) - t(Button::DPadLeft) + (x > 0.5) as i32 - (x < -0.5) as i32;
            let v = t(Button::DPadDown) - t(Button::DPadUp) + (y < -0.5) as i32 - (y > 0.5) as i32;
            (h.signum(), v.signum() + PAGE * (t(Button::RightTrigger) - t(Button::LeftTrigger)))
        });
        let t = std::time::Instant::now();
        let nouveau = d != self.tenu.0;
        if d == (0, 0) || (!nouveau && t < self.tenu.1) {
            self.tenu.0 = d;
            return c;
        }
        self.tenu = (d, t + std::time::Duration::from_millis(if nouveau { 400 } else { 90 }));
        (c.dx, c.dy) = d;
        c
    }

    fn clavier(&self, ctx: &egui::Context, c: &mut Cmd) {
        // Pendant la saisie d'un dossier, le clavier est au texte.
        if self.voir_options || self.disque.is_some() && ctx.memory(|m| m.focused().is_some()) {
            return;
        }
        ctx.input(|i| {
            let t = |k| i.key_pressed(k) as i32;
            c.dx += t(egui::Key::ArrowRight) - t(egui::Key::ArrowLeft);
            c.dy += t(egui::Key::ArrowDown) - t(egui::Key::ArrowUp) + PAGE * (t(egui::Key::PageDown) - t(egui::Key::PageUp));
            c.a |= i.key_pressed(egui::Key::Enter);
            c.b |= i.key_pressed(egui::Key::Escape);
            c.y |= i.key_pressed(egui::Key::F2) || (self.titre_page().is_some() && i.key_pressed(egui::Key::Delete));
            c.z |= i.key_pressed(egui::Key::F3);
        });
    }
}

/// Rangées sautées par L et R (Page précédente et suivante).
const PAGE: i32 = 3;

#[derive(Default)]
struct Cmd {
    dx: i32,
    dy: i32,
    a: bool,
    b: bool,
    y: bool,
    z: bool,
}

/// État en clair, pour la préparation en ligne de commande.
fn etat_texte(e: &Etat) -> String {
    match e {
        Etat::AFaire | Etat::Efface => "à préparer".into(),
        Etat::Prep { avance } => format!("préparation {:.0} %", avance * 100.0),
        Etat::Pret => "prêt".into(),
        Etat::Echec(m) => format!("échec : {m}"),
    }
}

impl eframe::App for Menu {
    /// Fermeture : les préparations en cours sont arrêtées, elles reprendront la prochaine fois.
    fn on_exit(&mut self) {
        self.p.en_jeu.store(true, Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    fn ui(&mut self, racine: &mut egui::Ui, _: &mut eframe::Frame) {
        self.image(racine);
    }
}

impl Menu {
    /// Une image du lanceur : travaux finis, commandes, dessin.
    fn image(&mut self, racine: &mut egui::Ui) {
        let ctx = racine.ctx().clone();
        // Fluide à la manette, au repos sinon ; pendant une partie, presque rien.
        let manette = self.gilrs.as_ref().is_some_and(|g| g.gamepads().next().is_some());
        ctx.request_repaint_after(std::time::Duration::from_millis(if self.partie.is_some() { 500 } else if manette { 33 } else { 200 }));
        self.suivre_partie();
        while let Ok(f) = self.faits.1.try_recv() {
            f(self);
        }
        let deposes: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        for d in deposes {
            self.deposer(d);
        }
        let visibles: Vec<usize> = (0..self.jeux.len()).filter(|&i| self.filtre.is_empty() || self.jeux[i].titre.to_lowercase().contains(&self.filtre.to_lowercase())).collect();
        let mut c = self.manette();
        self.clavier(&ctx, &mut c);
        // Le jeu choisi reste visible quand la recherche change.
        let mut bouge = false;
        if let (false, Some(&i)) = (visibles.contains(&self.sel), visibles.first()) {
            self.choisir(i);
            bouge = true;
        }
        if self.partie.is_some() && self.titre_page().is_some() {
            // Un jeu tourne : ses mods ne changent pas sous lui.
        } else if self.disque.is_some() {
            self.commandes_disque(&c);
        } else if self.mods.is_some() {
            self.commandes_mods(&c);
        } else if c.z {
            self.ouvrir_mods();
        } else if c.y && !self.jeux.is_empty() {
            self.regle = !self.regle;
        } else if self.regle {
            self.ligne = (self.ligne as i32 + c.dy.signum()).clamp(1, vue::REGLAGES as i32) as usize;
            if c.dx != 0 || c.a {
                self.regler(self.ligne, if c.dx < 0 { -1 } else { 1 });
            }
            self.regle &= !c.b;
        } else if !visibles.is_empty() {
            if (c.dx, c.dy) != (0, 0) {
                let pos = visibles.iter().position(|&i| i == self.sel).unwrap_or(0) as i32;
                self.choisir(visibles[(pos + c.dx + c.dy * self.cols as i32).clamp(0, visibles.len() as i32 - 1) as usize]);
                bouge = true;
            }
            if c.a {
                self.jouer(self.sel);
            }
            if c.b && self.attente.take().is_some() {
                *self.p.attendu.lock().unwrap() = None;
            }
        }
        self.dessiner(racine, &visibles, bouge);
    }
}

fn main() -> eframe::Result {
    // n64 --preparer <rom>... : prépare des jeux sans interface (lots, essais), un code de sortie par échec.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--moteur") {
        n64native::principal(&args);
        return Ok(());
    }
    if args.first().map(String::as_str) == Some("--preparer") {
        let p = Partage::default();
        let mut echecs = 0;
        for r in &args[1..] {
            let Some(mut j) = bib::scanner_un(std::path::Path::new(r), &bib::dossier_mods()) else { continue };
            let e = match bib::corriger(&mut j) {
                Ok(()) => prep::preparer(&p, &Tache::from(&j), true),
                Err(e) => Etat::Echec(e),
            };
            if let Etat::Echec(m) = &e {
                echecs += 1;
                let _ = std::fs::write(j.dir.join("etat.txt"), format!("echec {m}\n"));
            }
            println!("{} [{}] : {}", j.titre, j.code, etat_texte(&e));
        }
        std::process::exit(echecs.min(100));
    }
    let Some(c) = n64native::window::carte(None, true) else {
        n64native::window::alerte(n64native::window::SANS_CARTE);
        std::process::exit(6);
    };
    let setup = eframe::egui_wgpu::WgpuSetup::Existing(eframe::egui_wgpu::WgpuSetupExisting { instance: c.instance, adapter: c.adapter, device: c.device, queue: c.queue });
    let opts = eframe::NativeOptions {
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration { wgpu_setup: setup, ..Default::default() }, viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 760.0]).with_title("ultranative"), ..Default::default() };
    let r = eframe::run_native("ultranative", opts, Box::new(|cc| {
        vue::theme(&cc.egui_ctx);
        Ok(Box::new(Menu::new(cc.egui_ctx.clone())))
    }));
    if let Err(e) = &r {
        n64native::window::alerte(&format!("{}\n\n({e})", n64native::window::SANS_CARTE));
    }
    r
}
