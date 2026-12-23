//! Menu pause en jeu, aux couleurs de la Nintendo 64 : réglages appliqués sans relancer le jeu.
//! Ouvert par Échap (clavier) ou Select/Back (manette) ; le jeu est arrêté tant qu'il est affiché.

use crate::window::OPTS;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

// Couleurs du logo et des boutons de la manette N64.
pub const ROUGE: egui::Color32 = egui::Color32::from_rgb(0xE3, 0x1B, 0x23);
pub const JAUNE: egui::Color32 = egui::Color32::from_rgb(0xFF, 0xC7, 0x2C);
pub const VERT: egui::Color32 = egui::Color32::from_rgb(0x2E, 0xA0, 0x43);
pub const BLEU: egui::Color32 = egui::Color32::from_rgb(0x1E, 0x5A, 0xC8);
pub const FOND: egui::Color32 = egui::Color32::from_rgb(0x1C, 0x1C, 0x22);
pub const CARTE: egui::Color32 = egui::Color32::from_rgb(0x2A, 0x2A, 0x33);

/// Commandes du menu, venues du clavier ou de la manette (fronts montants).
#[derive(Default, Clone, Copy)]
pub struct Cmd {
    pub haut: bool,
    pub bas: bool,
    pub gauche: bool,
    pub droite: bool,
    pub a: bool,
    pub b: bool,
}

pub enum Action {
    Rien,
    Reprendre,
    Quitter,
    PleinEcran(bool),
}

pub struct Pause {
    pub ouvert: bool,
    sel: usize,
    titre: String,
    dir: PathBuf,
    pub etats: crate::etat_ui::Etats,
    /// Heure d'ouverture du menu, qui arrive en douceur.
    ouverte: Option<f64>,
}

/// Une seule police (la même pour le lanceur et la pause) : celles d'egui pèsent 1 Mo de plus, surtout en émojis.
pub fn polices(ctx: &egui::Context) {
    let mut f = egui::FontDefinitions::empty();
    f.font_data.insert("texte".into(), std::sync::Arc::new(egui::FontData::from_static(epaint_default_fonts::UBUNTU_LIGHT)));
    // Polices de Windows quand elles sont là (plus nettes, et un vrai gras pour les titres), sans rien ajouter au programme.
    let win = std::env::var_os("WINDIR").map(|d| PathBuf::from(d).join("Fonts")).unwrap_or_default();
    for (nom, fam) in [("segoeui.ttf", egui::FontFamily::Proportional), ("segoeuib.ttf", titre()), ("segoeui.ttf", egui::FontFamily::Monospace)] {
        let mut l = vec!["texte".to_string()];
        if let Ok(d) = std::fs::read(win.join(nom)) {
            f.font_data.insert(nom.into(), std::sync::Arc::new(egui::FontData::from_owned(d)));
            l.insert(0, nom.into());
        }
        f.families.insert(fam, l);
    }
    ctx.set_fonts(f);
}

/// Famille des titres (grasse).
pub fn titre() -> egui::FontFamily {
    egui::FontFamily::Name("titre".into())
}

/// Le lanceur montre les lignes 1 à 6 avec les mêmes numéros.
pub const LIGNES: [(&str, &str); 10] = [
    ("Reprendre", "Retour au jeu."),
    ("Définition", "Résolution interne du rendu, en multiple de celle de la console (320×240). 1× donne les pixels d'origine."),
    ("Format d'image", "4:3 : l'image de la console. 16:9 : le monde 3D s'étend sur les côtés, l'interface reste à sa place en 4:3."),
    ("Textures", "Console : la N64 lisse ses textures avec 3 points au lieu de 4 (repris de GLideN64), rendu fidèle. Lissées : filtrage PC classique, plus doux. Nettes : texels visibles, sans lissage."),
    ("Mise à l'échelle", "Comment l'image est agrandie jusqu'à la fenêtre. Lissée : douce, comme un téléviseur. Nette : pixels carrés."),
    ("Accessoire", "Ce qui est branché sous la manette. Controller Pak : sauvegardes (fantômes, équipes…). Rumble Pak : la manette vibre dans les jeux compatibles."),
    ("Plein écran", "Affiche le jeu sur tout l'écran (F11 aussi)."),
    ("Quitter le jeu", "La sauvegarde de la cartouche et du Controller Pak est écrite avant de quitter."),
    ("Sauver un état", "Garde la partie exactement où elle en est, dans l'une des six places (F5 : tout de suite, dans la dernière place choisie)."),
    ("Charger un état", "Reprend la partie où elle a été gardée (F7 : dernière place choisie). La sauvegarde du jeu lui-même n'est pas changée."),
];
/// Ordre des lignes à l'écran.
const ORDRE: [usize; 10] = [0, 8, 9, 1, 2, 3, 4, 5, 6, 7];

impl Pause {
    pub fn new(titre: String, dir: PathBuf) -> Pause {
        Pause { ouvert: false, sel: 0, titre, etats: crate::etat_ui::Etats::new(dir.clone()), dir, ouverte: None }
    }

    pub fn ouvrir(&mut self, v: bool) {
        self.ouvert = v;
        self.sel = 0;
        self.ouverte = None;
        self.etats.page = None;
        OPTS.pause.store(v, Ordering::Relaxed);
    }

    fn valeur(&self, i: usize, plein: bool) -> String {
        match i {
            1 => format!("{}×", OPTS.echelle.load(Ordering::Relaxed)),
            2 => if OPTS.large.load(Ordering::Relaxed) { "16:9" } else { "4:3" }.into(),
            3 => ["Console", "Lissées", "Nettes"][OPTS.textures.load(Ordering::Relaxed).min(2) as usize].into(),
            4 => if OPTS.lisse.load(Ordering::Relaxed) { "Lissée" } else { "Nette" }.into(),
            5 => if OPTS.rumble.load(Ordering::Relaxed) { "Rumble Pak" } else { "Controller Pak" }.into(),
            6 => if plein { "Oui" } else { "Non" }.into(),
            _ => String::new(),
        }
    }

    /// Change la valeur de la ligne `i` d'un cran (`d` = ±1) ; renvoie l'action à faire par la fenêtre.
    fn changer(&mut self, i: usize, d: i32, plein: bool) -> Action {
        let cyc = |v: u32, n: u32| ((v as i32 + d).rem_euclid(n as i32)) as u32;
        match i {
            1 => {
                let v = (OPTS.echelle.load(Ordering::Relaxed) as i32 + d).clamp(1, 8);
                OPTS.echelle.store(v as u32, Ordering::Relaxed);
            }
            2 => {
                OPTS.large.fetch_xor(true, Ordering::Relaxed);
            }
            3 => {
                OPTS.textures.store(cyc(OPTS.textures.load(Ordering::Relaxed), 3), Ordering::Relaxed);
            }
            4 => {
                OPTS.lisse.fetch_xor(true, Ordering::Relaxed);
            }
            5 => {
                OPTS.rumble.fetch_xor(true, Ordering::Relaxed);
                OPTS.vibre.store(false, Ordering::Relaxed);
            }
            6 => return Action::PleinEcran(!plein),
            _ => return Action::Rien,
        }
        self.sauver(plein);
        Action::Rien
    }

    /// Les réglages changés ici restent ceux du jeu (même fichier que le lanceur).
    fn sauver(&self, plein: bool) {
        let p = self.dir.join("reglages.txt");
        let mut kv: Vec<(String, String)> = std::fs::read_to_string(&p)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
            .collect();
        let b = |v: bool| (v as u32).to_string();
        for (k, v) in [
            ("echelle", OPTS.echelle.load(Ordering::Relaxed).to_string()),
            ("large", b(OPTS.large.load(Ordering::Relaxed))),
            ("textures", OPTS.textures.load(Ordering::Relaxed).to_string()),
            ("lisse", b(OPTS.lisse.load(Ordering::Relaxed))),
            ("rumble", b(OPTS.rumble.load(Ordering::Relaxed))),
            ("plein", b(plein)),
        ] {
            match kv.iter_mut().find(|(a, _)| a == k) {
                Some(e) => e.1 = v,
                None => kv.push((k.into(), v)),
            }
        }
        let s: String = kv.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
        let _ = std::fs::write(p, s);
    }

    pub fn ui(&mut self, ctx: &egui::Context, cmd: Cmd, plein: bool) -> Action {
        let mut act = Action::Rien;
        // Dans la page des états, les commandes sont pour elle ; B revient au menu.
        let page = self.etats.page;
        let (cmd, places) = if page.is_some() { (Cmd::default(), cmd) } else { (cmd, Cmd::default()) };
        if places.b {
            self.etats.page = None;
        }
        let rang = ORDRE.iter().position(|&i| i == self.sel).unwrap_or(0);
        if cmd.haut {
            self.sel = ORDRE[(rang + ORDRE.len() - 1) % ORDRE.len()];
        }
        if cmd.bas {
            self.sel = ORDRE[(rang + 1) % ORDRE.len()];
        }
        if cmd.gauche || cmd.droite {
            act = self.changer(self.sel, if cmd.gauche { -1 } else { 1 }, plein);
        }
        if cmd.a {
            act = match self.sel {
                0 => Action::Reprendre,
                7 => Action::Quitter,
                i @ (8 | 9) => {
                    self.etats.ouvrir(i == 9);
                    Action::Rien
                }
                i => self.changer(i, 1, plein),
            };
        }
        if cmd.b {
            act = Action::Reprendre;
        }

        let t = ctx.input(|i| i.time);
        let e = 1.0 - (1.0 - ((t - *self.ouverte.get_or_insert(t)) / 0.18).clamp(0.0, 1.0) as f32).powi(3);
        egui::Area::new(egui::Id::unique("voile")).fixed_pos(egui::Pos2::ZERO).order(egui::Order::Background).show(ctx, |ui| {
            ui.painter().rect_filled(ctx.content_rect(), 0.0, egui::Color32::from_black_alpha((170.0 * e) as u8));
        });
        let largeur = (ctx.content_rect().width() - 40.0).clamp(320.0, 620.0);
        egui::Window::new("pause")
            .title_bar(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 24.0 * (1.0 - e)))
            .fixed_size([largeur, 0.0])
            .frame(egui::Frame::new().fill(FOND).corner_radius(10).inner_margin(0))
            .show(ctx, |ui| {
                ui.multiply_opacity(e);
                // Bande aux quatre couleurs du logo.
                let (r, _) = ui.allocate_exact_size(egui::vec2(largeur, 8.0), egui::Sense::hover());
                let q = r.width() / 4.0;
                for (k, c) in [ROUGE, JAUNE, VERT, BLEU].into_iter().enumerate() {
                    let x = r.left() + q * k as f32;
                    ui.painter().rect_filled(egui::Rect::from_min_size(egui::pos2(x, r.top()), egui::vec2(q, r.height())), 0.0, c);
                }
                egui::Frame::new().inner_margin(18).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(match page {
                            None => "PAUSE",
                            Some(false) => "SAUVER UN ÉTAT",
                            Some(true) => "CHARGER UN ÉTAT",
                        }).size(30.0).family(titre()).color(egui::Color32::WHITE));
                        ui.add_space(10.0);
                        ui.label(egui::RichText::new(&self.titre).size(15.0).color(egui::Color32::from_gray(170)));
                    });
                    ui.add_space(10.0);
                    if let Some(charge) = page {
                        if self.etats.page(ui, places, charge) {
                            act = Action::Reprendre;
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            aide(ui, "+", egui::Color32::from_gray(90), "choisir");
                            aide(ui, "A", BLEU, if charge { "charger" } else { "sauver ici" });
                            aide(ui, "B", VERT, "retour au menu");
                        });
                        return;
                    }
                    for i in ORDRE {
                        let nom = LIGNES[i].0;
                        let actif = i == self.sel;
                        let r = egui::Frame::new()
                            .fill(if actif { CARTE } else { FOND })
                            .stroke(if actif { egui::Stroke::new(2.0, BLEU) } else { egui::Stroke::NONE })
                            .corner_radius(6)
                            .inner_margin(egui::Margin::symmetric(12, 7))
                            .show(ui, |ui| {
                                ui.set_width(largeur - 60.0);
                                ui.horizontal(|ui| {
                                    let c = if i == 7 { ROUGE } else { egui::Color32::WHITE };
                                    ui.label(egui::RichText::new(nom).size(18.0).color(c));
                                    let v = self.valeur(i, plein);
                                    if !v.is_empty() {
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            let fl = |s| egui::RichText::new(s).size(18.0).color(JAUNE);
                                            if ui.add(egui::Button::new(fl("›")).frame(false)).clicked() {
                                                act = self.changer(i, 1, plein);
                                            }
                                            ui.label(egui::RichText::new(v).size(18.0).color(egui::Color32::WHITE));
                                            if ui.add(egui::Button::new(fl("‹")).frame(false)).clicked() {
                                                act = self.changer(i, -1, plein);
                                            }
                                        });
                                    }
                                });
                            })
                            .response
                            .interact(egui::Sense::click());
                        if r.hovered() {
                            self.sel = i;
                        }
                        if r.clicked() {
                            act = match i {
                                0 => Action::Reprendre,
                                7 => Action::Quitter,
                                8 | 9 => {
                                    self.etats.ouvrir(i == 9);
                                    Action::Rien
                                }
                                _ => Action::Rien,
                            };
                        }
                        ui.add_space(3.0);
                    }
                    ui.add_space(8.0);
                    egui::Frame::new().fill(CARTE).corner_radius(6).inner_margin(12).show(ui, |ui| {
                        ui.set_width(largeur - 60.0);
                        ui.set_min_height(48.0);
                        ui.label(egui::RichText::new(LIGNES[self.sel].1).size(14.0).color(egui::Color32::from_gray(210)));
                    });
                    ui.add_space(10.0);
                    // Aide aux couleurs des boutons de la manette N64 : A bleu, B vert, C jaune, Start rouge.
                    ui.horizontal(|ui| {
                        aide(ui, "+", egui::Color32::from_gray(90), "croix / stick : choisir, changer");
                        aide(ui, "A", BLEU, "valider");
                        aide(ui, "B", VERT, "retour");
                        aide(ui, "S", ROUGE, "Échap / Select : reprendre");
                    });
                });
            });
        act
    }
}

/// Bouton rond de la manette N64 (lettre blanche sur sa couleur), suivi de son rôle.
pub fn aide(ui: &mut egui::Ui, t: &str, c: egui::Color32, s: &str) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), 11.0, c);
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, t, egui::FontId::new(14.0, titre()), egui::Color32::WHITE);
    ui.label(egui::RichText::new(s).size(14.0).color(egui::Color32::from_gray(190)));
    ui.add_space(8.0);
}
