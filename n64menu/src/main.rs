#![cfg_attr(windows, windows_subsystem = "windows")]
//! Lanceur Nintendo 64 : un seul menu pour tous les jeux. Les ROM déposées dans les dossiers choisis sont
//! préparées en arrière-plan (code natif compilé une fois par jeu), puis lancées par le moteur, contenu dans ce programme (`--moteur <rom>…`).
//! Souris, clavier (flèches, Entrée) ou manette (croix, A, Y pour les réglages).

mod bib;
mod prep;

use bib::{Jeu, Reglages};
use eframe::egui;
use prep::{Etat, Partage, Tache};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::Ordering;
use std::sync::Arc;

struct Menu {
    jeux: Vec<Jeu>,
    p: Arc<Partage>,
    sel: usize,
    cols: usize,
    filtre: String,
    reglages: Option<Reglages>,
    dossiers: String,
    voir_dossiers: bool,
    partie: Option<(usize, Child)>,
    /// Jeu à lancer dès qu'il est prêt.
    attente: Option<usize>,
    message: String,
    gilrs: Option<gilrs::Gilrs>,
}

// Couleurs du logo et des boutons de la manette N64.
const ROUGE: egui::Color32 = egui::Color32::from_rgb(0xE3, 0x1B, 0x23);
const JAUNE: egui::Color32 = egui::Color32::from_rgb(0xFF, 0xC7, 0x2C);
const VERT: egui::Color32 = egui::Color32::from_rgb(0x2E, 0xA0, 0x43);
const BLEU: egui::Color32 = egui::Color32::from_rgb(0x1E, 0x5A, 0xC8);
const FOND: egui::Color32 = egui::Color32::from_rgb(0x1C, 0x1C, 0x22);
const CARTE: egui::Color32 = egui::Color32::from_rgb(0x2A, 0x2A, 0x33);

fn theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = FOND;
    v.window_fill = FOND;
    v.extreme_bg_color = egui::Color32::from_rgb(0x14, 0x14, 0x19);
    v.selection.bg_fill = BLEU;
    v.selection.stroke = egui::Stroke::new(1.0, egui::Color32::WHITE);
    v.widgets.inactive.weak_bg_fill = CARTE;
    v.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(0x36, 0x36, 0x42);
    v.widgets.active.weak_bg_fill = BLEU;
    v.hyperlink_color = JAUNE;
    // Toujours sombre, quel que soit le thème du système.
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, v);
}

/// Bande aux quatre couleurs du logo N64.
fn bande(ui: &mut egui::Ui, h: f32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), egui::Sense::hover());
    let q = r.width() / 4.0;
    for (k, c) in [ROUGE, JAUNE, VERT, BLEU].into_iter().enumerate() {
        ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(r.left() + q * k as f32, r.top()), egui::vec2(q, h)), 0.0, c);
    }
}

/// Couleur de l'état d'un jeu (bord de sa vignette).
fn etat_couleur(e: &Etat) -> egui::Color32 {
    match e {
        Etat::Pret => VERT,
        Etat::Prep { .. } => JAUNE,
        Etat::Echec(_) => ROUGE,
        Etat::AFaire => egui::Color32::from_gray(90),
    }
}

fn config() -> PathBuf {
    bib::racine().join("menu.txt")
}

impl Menu {
    fn new() -> Menu {
        let kv = bib::lire_kv(&config());
        let dossiers = kv.get("roms").cloned().unwrap_or_else(|| prep::outils().join("jeux").to_string_lossy().into_owned());
        let p = Arc::new(Partage::default());
        p.auto.store(kv.get("auto").map(|v| v != "0").unwrap_or(true), Ordering::Relaxed);
        prep::demarrer(p.clone());
        let mut m = Menu { jeux: Vec::new(), p, sel: 0, cols: 4, filtre: String::new(), reglages: None, voir_dossiers: false, dossiers, partie: None, attente: None, message: String::new(), gilrs: gilrs::Gilrs::new().ok() };
        m.rescanner();
        m
    }

    fn rescanner(&mut self) {
        let ds: Vec<PathBuf> = self.dossiers.split(';').map(str::trim).filter(|s| !s.is_empty()).map(PathBuf::from).collect();
        self.jeux = bib::scanner(&ds);
        {
            let mut e = self.p.etats.lock().unwrap();
            for j in &self.jeux {
                if !matches!(e.get(&j.code), Some(Etat::Prep { .. })) {
                    e.insert(j.code.clone(), prep::etat_disque(&j.dir));
                }
            }
        }
        *self.p.tous.lock().unwrap() = self.jeux.iter().map(|j| Tache { code: j.code.clone(), rom: j.rom.clone(), dir: j.dir.clone() }).collect();
        self.sel = self.sel.min(self.jeux.len().saturating_sub(1));
        self.reglages = self.jeux.get(self.sel).map(|j| Reglages::lire(&j.dir));
    }

    fn sauver_config(&self) {
        let mut kv = BTreeMap::new();
        kv.insert("roms".into(), self.dossiers.clone());
        kv.insert("auto".into(), if self.p.auto.load(Ordering::Relaxed) { "1" } else { "0" }.into());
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
            u.push_front(Tache { code: j.code.clone(), rom: j.rom.clone(), dir: j.dir.clone() });
        }
    }

    fn jouer(&mut self, i: usize) {
        if self.partie.is_some() || i >= self.jeux.len() {
            return;
        }
        match self.p.etat(&self.jeux[i].code) {
            Etat::Pret => {}
            Etat::Echec(_) => {}
            Etat::Prep { .. } => {
                self.attente = Some(i);
                return;
            }
            _ => {
                self.urgent(i);
                self.attente = Some(i);
                return;
            }
        }
        let j = &self.jeux[i];
        let r = Reglages::lire(&j.dir);
        let mut c = prep::moteur();
        c.arg(&j.rom).arg("--dir").arg(&j.dir);
        for (k, v) in r.env() {
            c.env(k, v);
        }
        match c.spawn() {
            Ok(ch) => {
                self.p.en_jeu.store(true, Ordering::Relaxed);
                self.partie = Some((i, ch));
                self.message = format!("En jeu : {}", j.titre);
            }
            Err(e) => self.message = format!("Lancement impossible : {e}"),
        }
    }

    fn suivre_partie(&mut self) {
        let Some((i, ch)) = &mut self.partie else {
            if let Some(i) = self.attente {
                if self.p.etat(&self.jeux[i].code) == Etat::Pret {
                    self.attente = None;
                    self.jouer(i);
                } else if matches!(self.p.etat(&self.jeux[i].code), Etat::Echec(_)) {
                    self.attente = None;
                }
            }
            return;
        };
        let Ok(Some(st)) = ch.try_wait() else { return };
        let i = *i;
        self.partie = None;
        self.p.en_jeu.store(false, Ordering::Relaxed);
        // Code 3 : le jeu a atteint du code pas encore traduit ; il est noté, on complète puis on relance.
        if st.code() == Some(3) {
            let j = &self.jeux[i];
            let _ = std::fs::remove_file(j.dir.join("etat.txt"));
            self.p.etats.lock().unwrap().insert(j.code.clone(), Etat::AFaire);
            self.urgent(i);
            self.attente = Some(i);
            self.message = format!("{} : nouveau code trouvé, complément de préparation puis relance", j.titre);
        } else {
            self.message.clear();
        }
    }

    fn manette(&mut self) -> (i32, bool, bool) {
        let (mut d, mut a, mut y) = (0, false, false);
        if let Some(g) = &mut self.gilrs {
            while let Some(ev) = g.next_event() {
                if let gilrs::EventType::ButtonPressed(b, _) = ev.event {
                    match b {
                        gilrs::Button::DPadLeft => d = -1,
                        gilrs::Button::DPadRight => d = 1,
                        gilrs::Button::DPadUp => d = -(self.cols as i32),
                        gilrs::Button::DPadDown => d = self.cols as i32,
                        gilrs::Button::South | gilrs::Button::Start => a = true,
                        gilrs::Button::North => y = true,
                        _ => {}
                    }
                }
            }
        }
        (d, a, y)
    }
}

fn etat_texte(e: &Etat) -> (String, Option<f32>) {
    match e {
        Etat::AFaire => ("À préparer".into(), None),
        Etat::Prep { etape, avance } => (format!("{etape} {:.0} %", avance * 100.0), Some(*avance)),
        Etat::Pret => ("Prêt".into(), None),
        Etat::Echec(m) => (format!("Échec : {m}"), None),
    }
}

impl eframe::App for Menu {
    fn ui(&mut self, racine: &mut egui::Ui, _: &mut eframe::Frame) {
        let ctx = racine.ctx().clone();
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        self.suivre_partie();
        let visibles: Vec<usize> = (0..self.jeux.len()).filter(|&i| self.filtre.is_empty() || self.jeux[i].titre.to_lowercase().contains(&self.filtre.to_lowercase())).collect();
        // Navigation clavier et manette dans la grille.
        let (mut d, mut a, _y) = self.manette();
        ctx.input(|i| {
            if i.key_pressed(egui::Key::ArrowRight) {
                d = 1;
            }
            if i.key_pressed(egui::Key::ArrowLeft) {
                d = -1;
            }
            if i.key_pressed(egui::Key::ArrowDown) {
                d = self.cols as i32;
            }
            if i.key_pressed(egui::Key::ArrowUp) {
                d = -(self.cols as i32);
            }
            if i.key_pressed(egui::Key::Enter) {
                a = true;
            }
        });
        if d != 0 && !visibles.is_empty() {
            let pos = visibles.iter().position(|&i| i == self.sel).unwrap_or(0) as i32;
            let n = (pos + d).clamp(0, visibles.len() as i32 - 1) as usize;
            self.choisir(visibles[n]);
        }
        if a {
            self.jouer(self.sel);
        }

        egui::Panel::top("haut").show(racine, |ui| {
            bande(ui, 6.0);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("NINTENDO").size(24.0).strong().italics().color(egui::Color32::WHITE));
                for (c, col) in [("6", ROUGE), ("4", VERT)] {
                    ui.add_space(-6.0);
                    ui.label(egui::RichText::new(c).size(28.0).strong().color(col));
                }
                ui.add_space(16.0);
                ui.label("Rechercher");
                ui.text_edit_singleline(&mut self.filtre);
                let prets = self.jeux.iter().filter(|j| self.p.etat(&j.code) == Etat::Pret).count();
                ui.label(format!("{prets} / {} prêts", self.jeux.len()));
                if ui.button("Dossiers des ROM").clicked() {
                    self.voir_dossiers = !self.voir_dossiers;
                }
                let mut auto = self.p.auto.load(Ordering::Relaxed);
                if ui.checkbox(&mut auto, "Préparer tous les jeux en arrière-plan").changed() {
                    self.p.auto.store(auto, Ordering::Relaxed);
                    self.sauver_config();
                }
            });
            if self.voir_dossiers {
                ui.horizontal(|ui| {
                    ui.label("Dossiers (séparés par ;)");
                    ui.add(egui::TextEdit::singleline(&mut self.dossiers).desired_width(600.0));
                    if ui.button("Appliquer").clicked() {
                        self.sauver_config();
                        self.rescanner();
                        self.voir_dossiers = false;
                    }
                });
            }
        });

        egui::Panel::bottom("bas").show(racine, |ui| {
            let en_cours: Vec<String> = self.p.etats.lock().unwrap().iter().filter_map(|(c, e)| if let Etat::Prep { etape, avance } = e { Some(format!("{c} : {etape} {:.0} %", avance * 100.0)) } else { None }).collect();
            ui.horizontal(|ui| {
                if let Some(i) = self.attente {
                    ui.label(format!("Lancement de {} dès qu'il est prêt…", self.jeux[i].titre));
                }
                ui.label(if en_cours.is_empty() { "Aucune préparation en cours".to_string() } else { format!("Préparation — {}", en_cours.join(", ")) });
                if !self.message.is_empty() {
                    ui.label(&self.message);
                }
            });
        });

        egui::Panel::right("droite").min_size(300.0).show(racine, |ui| {
            let Some(j) = self.jeux.get(self.sel) else {
                ui.label("Aucun jeu trouvé. Indiquez le dossier de vos ROM (.z64, .n64, .v64) avec « Dossiers des ROM ».");
                return;
            };
            ui.heading(&j.titre);
            ui.label(&j.tags);
            ui.label(format!("Code {}", j.code.to_uppercase()));
            let (t, av) = etat_texte(&self.p.etat(&j.code));
            ui.label(t);
            if let Some(a) = av {
                ui.add(egui::ProgressBar::new(a));
            }
            ui.add_space(8.0);
            let i = self.sel;
            ui.horizontal(|ui| {
                if ui.add_enabled(self.partie.is_none(), egui::Button::new("▶ Jouer")).clicked() {
                    self.jouer(i);
                }
                if ui.button("Reconstruire").clicked() {
                    let j = &self.jeux[i];
                    let _ = std::fs::remove_file(j.dir.join("etat.txt"));
                    self.p.etats.lock().unwrap().insert(j.code.clone(), Etat::AFaire);
                    self.urgent(i);
                }
            });
            ui.separator();
            ui.label("Réglages du jeu");
            let dir = self.jeux[i].dir.clone();
            if let Some(r) = &mut self.reglages {
                let mut ch = false;
                let aide = |ui: &mut egui::Ui, t: &str| {
                    ui.label(egui::RichText::new(t).small().color(egui::Color32::from_gray(160)));
                    ui.add_space(4.0);
                };
                ch |= ui.add(egui::Slider::new(&mut r.echelle, 1..=8).text("Définition")).changed();
                aide(ui, "Multiple de la résolution de la console (320×240). 1× : pixels d'origine.");
                ch |= ui.checkbox(&mut r.large, "Écran large 16:9").changed();
                aide(ui, "Le monde 3D s'étend sur les côtés ; l'interface du jeu reste en 4:3, rien de caché n'apparaît.");
                egui::ComboBox::from_label("Textures")
                    .selected_text(["Console (3 points)", "Lissées", "Nettes"][r.textures as usize])
                    .show_ui(ui, |ui| {
                        for (v, t) in ["Console (3 points)", "Lissées", "Nettes"].into_iter().enumerate() {
                            ch |= ui.selectable_value(&mut r.textures, v as u32, t).changed();
                        }
                    });
                aide(ui, "Console : le lissage à 3 points de la N64, fidèle. Lissées : filtrage PC. Nettes : sans lissage.");
                ch |= ui.checkbox(&mut r.lisse, "Mise à l'échelle lissée").changed();
                aide(ui, "Décoché : pixels carrés à l'agrandissement jusqu'à la fenêtre.");
                ch |= ui.checkbox(&mut r.rumble, "Rumble Pak (vibrations)").changed();
                aide(ui, "Branche le Rumble Pak à la place du Controller Pak : la manette vibre dans les jeux compatibles.");
                ch |= ui.checkbox(&mut r.plein, "Plein écran").changed();
                aide(ui, "Tout se change aussi en jeu : Échap ou Select ouvre le menu pause.");
                if ch {
                    r.ecrire(&dir);
                }
            }
            ui.separator();
            ui.small("Clavier en jeu : flèches = stick, X = A, C = B, Z = Z, Entrée = Start, A/S = L/R, IJKL = boutons C, TFGH = croix, Échap = menu pause.");
        });

        egui::CentralPanel::default().show(racine, |ui| {
            let w = 230.0;
            self.cols = ((ui.available_width() / (w + 8.0)) as usize).max(1);
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Grid::new("jeux").spacing([8.0, 8.0]).show(ui, |ui| {
                    for (k, &i) in visibles.iter().enumerate() {
                        let j = &self.jeux[i];
                        let e = self.p.etat(&j.code);
                        let (t, _) = etat_texte(&e);
                        let choisi = i == self.sel;
                        let r = egui::Frame::new()
                            .fill(if choisi { egui::Color32::from_rgb(0x33, 0x33, 0x40) } else { CARTE })
                            .stroke(egui::Stroke::new(if choisi { 2.5 } else { 1.0 }, if choisi { BLEU } else { egui::Color32::from_gray(60) }))
                            .corner_radius(8)
                            .inner_margin(egui::Margin { left: 14, right: 8, top: 8, bottom: 8 })
                            .show(ui, |ui| {
                                ui.set_width(w - 24.0);
                                ui.set_height(66.0);
                                ui.vertical(|ui| {
                                    ui.add(egui::Label::new(egui::RichText::new(&j.titre).strong().size(15.0).color(egui::Color32::WHITE)).truncate());
                                    ui.add(egui::Label::new(egui::RichText::new(&j.tags).small().color(egui::Color32::from_gray(150))).truncate());
                                    ui.add(egui::Label::new(egui::RichText::new(t).small().color(etat_couleur(&e))).truncate());
                                });
                            });
                        // Bord gauche à la couleur de l'état (vert prêt, jaune en préparation, rouge échec).
                        let b = r.response.rect;
                        ui.painter().rect_filled(egui::Rect::from_min_size(b.min + egui::vec2(1.0, 6.0), egui::vec2(5.0, b.height() - 12.0)), 2, etat_couleur(&e));
                        let r = r.response.interact(egui::Sense::click());
                        if r.clicked() {
                            self.choisir(i);
                        }
                        if r.double_clicked() {
                            self.jouer(i);
                        }
                        if i == self.sel && d != 0 {
                            r.scroll_to_me(None);
                        }
                        if (k + 1) % self.cols == 0 {
                            ui.end_row();
                        }
                    }
                });
            });
        });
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
            let Some(j) = bib::scanner_un(std::path::Path::new(r)) else { continue };
            let t = Tache { code: j.code.clone(), rom: j.rom.clone(), dir: j.dir.clone() };
            let e = prep::preparer(&p, &t);
            if let Etat::Echec(m) = &e {
                echecs += 1;
                let _ = std::fs::write(j.dir.join("etat.txt"), format!("echec {m}\n"));
            }
            println!("{} [{}] : {}", j.titre, j.code, etat_texte(&e).0);
        }
        std::process::exit(echecs.min(100));
    }
    let opts = eframe::NativeOptions { viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 760.0]).with_title("ultranative"), ..Default::default() };
    eframe::run_native("Nintendo 64 natif", opts, Box::new(|cc| {
        theme(&cc.egui_ctx);
        Ok(Box::new(Menu::new()))
    }))
}
