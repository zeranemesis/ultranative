//! Dessin du lanceur : grille de vignettes prises dans les jeux, jeu choisi en grand, réglages façon menu pause.

use crate::prep::Etat;
use crate::Menu;
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, Sense, Stroke, StrokeKind};
use n64native::pause::{self, titre, BLEU, CARTE, FOND, JAUNE, ROUGE, VERT};
use n64native::video::VIGNETTE;
use std::sync::atomic::Ordering;

/// Images d'un jeu sur la carte graphique : la vignette, et sa version minuscule (fond d'ambiance flou).
pub struct Images {
    nette: egui::TextureHandle,
    floue: egui::TextureHandle,
    vue: u64,
}

pub const GRIS: Color32 = Color32::from_gray(165);
pub const TOUT: Rect = Rect { min: pos2(0.0, 0.0), max: pos2(1.0, 1.0) };

pub fn theme(ctx: &egui::Context) {
    pause::polices(ctx);
    let mut v = egui::Visuals::dark();
    v.panel_fill = FOND;
    v.window_fill = FOND;
    v.window_stroke = Stroke::new(1.0, Color32::from_gray(60));
    v.extreme_bg_color = Color32::from_rgb(0x12, 0x12, 0x17);
    v.selection.bg_fill = BLEU;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.inactive.weak_bg_fill = CARTE;
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x3A, 0x3A, 0x48);
    v.widgets.active.weak_bg_fill = BLEU;
    // Toujours sombre, quel que soit le thème du système.
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.set_visuals_of(egui::Theme::Dark, v);
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(15.0));
        s.text_styles.insert(egui::TextStyle::Small, FontId::proportional(13.0));
        s.interaction.selectable_labels = false;
    });
}

fn charger(ctx: &egui::Context, dir: &std::path::Path, vue: u64) -> Option<Images> {
    let (w, h) = VIGNETTE;
    let d = std::fs::read(dir.join("vignette.bin")).ok().filter(|d| d.len() == w * h * 2)?;
    let px: Vec<Color32> = d.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32).map(|p| Color32::from_rgb(((p >> 11) * 255 / 31) as u8, ((p >> 5 & 63) * 255 / 63) as u8, ((p & 31) * 255 / 31) as u8)).collect();
    const P: (usize, usize) = (8, 6);
    let (bw, bh) = (w / P.0, h / P.1);
    let petit = (0..P.0 * P.1)
        .map(|i| {
            let (x, y) = (i % P.0 * bw, i / P.0 * bh);
            let s = (0..bw * bh).fold([0usize; 3], |s, k| {
                let c = px[(y + k / bw) * w + x + k % bw];
                [s[0] + c.r() as usize, s[1] + c.g() as usize, s[2] + c.b() as usize]
            });
            let [r, g, b] = s.map(|v| (v / (bw * bh)) as u8);
            Color32::from_rgb(r, g, b)
        })
        .collect();
    let t = |n: &str, s: [usize; 2], px| ctx.load_texture(n, egui::ColorImage::new(s, px), egui::TextureOptions::LINEAR);
    Some(Images { nette: t("vignette", [w, h], px), floue: t("fond", [P.0, P.1], petit), vue })
}

/// Cartouche grise de la N64, étiquette à la couleur du jeu : tant qu'il n'y a pas d'image.
pub fn cartouche(p: &egui::Painter, r: Rect, nom: &str) {
    p.rect_filled(r, 8, Color32::from_rgb(0x22, 0x22, 0x2B));
    let h = r.height() * 0.78;
    let c = Rect::from_center_size(r.center(), vec2(h * 1.28, h));
    let (gris, ombre) = (Color32::from_gray(0x86), Color32::from_gray(0x66));
    let haut = (h * 0.17) as u8;
    p.rect_filled(c, egui::CornerRadius { nw: haut, ne: haut, sw: 4, se: 4 }, gris);
    for x in [c.left() + h * 0.1, c.right() - h * 0.1] {
        p.line_segment([pos2(x, c.top() + h * 0.3), pos2(x, c.bottom() - 3.0)], Stroke::new(2.0, ombre));
    }
    let teinte = nom.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32)) % 360;
    let e = Rect::from_center_size(c.center() + vec2(0.0, h * 0.02), vec2(h * 0.92, h * 0.7));
    p.rect_filled(e, 5, egui::ecolor::Hsva::new(teinte as f32 / 360.0, 0.75, 0.13, 1.0));
    let t = p.layout(nom.to_string(), FontId::new((h * 0.105).max(10.0), titre()), Color32::WHITE, e.width() - 12.0);
    let o = e.center() - t.size() / 2.0;
    p.with_clip_rect(e.intersect(p.clip_rect())).galley(pos2(o.x, o.y.max(e.top() + 4.0)), t, Color32::WHITE);
}

fn etiquette(p: &egui::Painter, r: Rect, t: &str, c: Color32) {
    let g = p.layout_no_wrap(t.into(), FontId::new(12.0, titre()), Color32::WHITE);
    let b = Rect::from_min_size(r.left_top() + vec2(8.0, 8.0), g.size() + vec2(14.0, 6.0));
    p.rect_filled(b, 9, c);
    p.galley(b.min + vec2(7.0, 3.0), g, Color32::WHITE);
}

/// Texte sur une ligne, coupé par « … » s'il dépasse.
pub fn ligne(p: &egui::Painter, o: egui::Pos2, t: &str, f: FontId, c: Color32, l: f32) {
    let mut j = egui::text::LayoutJob::simple_singleline(t.into(), f, c);
    j.wrap = egui::text::TextWrapping::truncate_at_width(l);
    p.galley(o, p.layout_job(j), c);
}

fn bande(p: &egui::Painter, r: Rect) {
    let q = r.width() / 4.0;
    for (k, c) in [ROUGE, JAUNE, VERT, BLEU].into_iter().enumerate() {
        p.rect_filled(Rect::from_min_size(pos2(r.left() + q * k as f32, r.top()), vec2(q, r.height())), 0, c);
    }
}

impl Menu {
    /// Images du jeu `i`, lues au premier affichage (quelques-unes par image, pour rester fluide).
    fn images(&mut self, ctx: &egui::Context, i: usize) -> Option<(egui::TextureId, egui::TextureId)> {
        let j = &self.jeux[i];
        // Lue une fois le jeu prêt : pendant la préparation, elle change encore.
        if !self.images.contains_key(&j.code) && self.lectures < 6 && matches!(self.p.etat(&j.code), Etat::Pret | Etat::Echec(_)) {
            self.lectures += 1;
            self.images.insert(j.code.clone(), charger(ctx, &j.dir, self.vue));
        }
        let im = self.images.get_mut(&j.code)?.as_mut()?;
        im.vue = self.vue;
        Some((im.nette.id(), im.floue.id()))
    }

    pub fn dessiner(&mut self, racine: &mut egui::Ui, visibles: &[usize], bouge: bool) {
        let ctx = racine.ctx().clone();
        self.vue += 1;
        self.lectures = 0;
        // Fond : la vignette du jeu choisi, très floue et très sombre.
        let plein = ctx.content_rect();
        let fond = racine.painter().clone();
        fond.rect_filled(plein, 0, FOND);
        if self.sel < self.jeux.len() {
            if let Some((_, f)) = self.images(&ctx, self.sel) {
                fond.image(f, plein, TOUT, Color32::from_gray(70));
            }
        }
        let vide = egui::Frame::new();
        egui::Panel::top("haut").frame(vide.inner_margin(egui::Margin { left: 22, right: 22, top: 14, bottom: 10 })).show_separator_line(false).show(racine, |ui| self.haut(ui));
        egui::Panel::bottom("bas").frame(egui::Frame::new().fill(Color32::from_black_alpha(110)).inner_margin(egui::Margin::symmetric(22, 9))).show_separator_line(false).show(racine, |ui| self.bas(ui));
        let page = self.titre_page().is_some();
        if page || !self.jeux.is_empty() {
            egui::Panel::right("droite").exact_size(372.0).resizable(false).frame(egui::Frame::new().fill(Color32::from_black_alpha(90)).inner_margin(18)).show_separator_line(false).show(racine, |ui| {
                if self.mods.is_some() {
                    return self.fiche_mod(ui);
                }
                egui::ScrollArea::vertical().show(ui, |ui| if page { self.fiche_disque(ui) } else { self.fiche(ui) });
            });
        }
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin { left: 22, right: 8, top: 0, bottom: 0 })).show(racine, |ui| {
            if self.disque.is_some() {
                self.page_disque(ui)
            } else if self.mods.is_some() {
                self.page_mods(ui)
            } else {
                self.grille(ui, visibles, bouge)
            }
        });
        if self.voir_options {
            self.options(&ctx);
        }
        // Images plus affichées depuis un moment : la mémoire de la carte est rendue.
        let vue = self.vue;
        self.images.retain(|_, i| i.as_ref().is_none_or(|i| vue - i.vue < 300));
        if self.lectures >= 6 {
            ctx.request_repaint();
        }
    }

    fn haut(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let g = ui.painter().layout_no_wrap("ultranative".into(), FontId::new(30.0, titre()), Color32::WHITE);
            let (r, _) = ui.allocate_exact_size(g.size() + vec2(0.0, 6.0), Sense::hover());
            let l = g.size().x;
            ui.painter().galley(r.min, g, Color32::WHITE);
            bande(ui.painter(), Rect::from_min_size(pos2(r.left(), r.bottom() - 4.0), vec2(l, 4.0)));
            if let Some(t) = self.titre_page() {
                ui.add_space(18.0);
                ui.label(egui::RichText::new(t).size(21.0).family(titre()).color(Color32::WHITE));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let b = |t: &str| egui::Button::new(t).corner_radius(14).min_size(vec2(90.0, 30.0));
                    let libre = self.mods.as_ref().is_none_or(|m| m.libre());
                    if ui.add_enabled(libre, b("Retour")).clicked() {
                        self.disque = None;
                        self.fermer_mods();
                    }
                    if self.disque.is_none() && ui.add_enabled(libre, b("Espace disque")).clicked() {
                        self.ouvrir_disque();
                    }
                });
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(egui::Button::new("Options").corner_radius(14).min_size(vec2(90.0, 30.0))).clicked() {
                    self.voir_options = !self.voir_options;
                }
                ui.add_space(6.0);
                ui.add(egui::TextEdit::singleline(&mut self.filtre).hint_text("Rechercher un jeu").desired_width(240.0).margin(egui::Margin::symmetric(12, 7)));
                ui.add_space(6.0);
                let prets = self.jeux.iter().filter(|j| self.p.etat(&j.code) == Etat::Pret).count();
                let n = self.jeux.len();
                let mut t = format!("{n} jeu{}", if n > 1 { "x" } else { "" });
                if prets < n {
                    t += &format!(", {prets} prêt{}", if prets > 1 { "s" } else { "" });
                }
                ui.label(egui::RichText::new(t).color(GRIS));
            });
        });
    }

    fn bas(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.set_min_height(24.0);
            if self.titre_page().is_some() {
                self.aides_page(ui);
            } else if self.regle {
                pause::aide(ui, "+", Color32::from_gray(90), "choisir, changer");
                pause::aide(ui, "B", VERT, "retour aux jeux");
            } else {
                pause::aide(ui, "A", BLEU, "jouer");
                pause::aide(ui, "Y", JAUNE, "réglages");
                pause::aide(ui, "Z", Color32::from_gray(90), "mods");
                pause::aide(ui, "L", Color32::from_gray(90), "/ R : page");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let en_cours: Vec<&str> = self.jeux.iter().filter(|j| matches!(self.p.etat(&j.code), Etat::Prep { .. })).map(|j| j.titre.as_str()).collect();
                let (t, c) = if !self.message.is_empty() {
                    (self.message.clone(), JAUNE)
                } else if let Some(i) = self.attente {
                    (format!("{} se lance dès qu'il est prêt", self.jeux[i].titre), JAUNE)
                } else if !en_cours.is_empty() {
                    (format!("Préparation : {}", en_cours.join(", ")), GRIS)
                } else {
                    return;
                };
                ui.add(egui::Label::new(egui::RichText::new(t).color(c)).truncate());
            });
        });
    }

    fn grille(&mut self, ui: &mut egui::Ui, visibles: &[usize], bouge: bool) {
        if visibles.is_empty() {
            let t = if self.jeux.is_empty() && !self.lu {
                "Recherche des jeux…"
            } else if self.jeux.is_empty() { "Dépose ici le dossier de tes ROM\n(.z64, .n64, .v64)" } else { "Aucun jeu ne correspond à la recherche" };
            ui.centered_and_justified(|ui| ui.label(egui::RichText::new(t).size(24.0).color(GRIS)));
            return;
        }
        const E: f32 = 18.0;
        let ctx = ui.ctx().clone();
        let largeur = ui.available_width() - 14.0;
        self.cols = (((largeur + E) / (190.0 + E)) as usize).max(1);
        let w = (largeur - E * (self.cols - 1) as f32) / self.cols as f32;
        let (hi, pas) = (w * 0.75, w * 0.75 + 62.0);
        let rangs = visibles.len().div_ceil(self.cols);
        egui::ScrollArea::vertical().auto_shrink(false).show_viewport(ui, |ui, vp| {
            let (r0, _) = ui.allocate_exact_size(vec2(largeur, rangs as f32 * pas + 8.0), Sense::hover());
            let case = |k: usize| Rect::from_min_size(r0.min + vec2((k % self.cols) as f32 * (w + E) + 5.0, (k / self.cols) as f32 * pas + 7.0), vec2(w - 5.0, hi));
            // Seules les rangées à l'écran sont dessinées.
            let (a, b) = ((vp.top() / pas) as usize * self.cols, (vp.bottom() / pas).ceil() as usize * self.cols);
            let cases: Vec<(usize, Rect)> = (a..b.min(visibles.len())).map(|k| (visibles[k], case(k))).collect();
            if bouge {
                if let Some(k) = visibles.iter().position(|&i| i == self.sel) {
                    ui.scroll_to_rect(case(k).expand2(vec2(0.0, 62.0)), None);
                }
            }
            for (i, r) in cases {
                let zone = Rect::from_min_max(r.min, r.max + vec2(0.0, 46.0));
                let rep = ui.interact(zone, ui.scope_id().with(i), Sense::click());
                let choisi = i == self.sel;
                let img = self.images(&ctx, i);
                let e = self.p.etat(&self.jeux[i].code);
                let j = &self.jeux[i];
                let p = ui.painter();
                match img {
                    Some((t, _)) => {
                        let c = if rep.hovered() || choisi { Color32::WHITE } else { Color32::from_gray(205) };
                        egui::Image::new((t, r.size())).corner_radius(8).tint(c).paint_at(ui, r);
                    }
                    None => cartouche(p, r, &j.titre),
                }
                match &e {
                    Etat::Prep { avance } => {
                        let b = Rect::from_min_max(pos2(r.left() + 8.0, r.bottom() - 13.0), pos2(r.right() - 8.0, r.bottom() - 7.0));
                        p.rect_filled(b, 3, Color32::from_black_alpha(190));
                        p.rect_filled(Rect::from_min_size(b.min, vec2(b.width() * avance.max(0.03), b.height())), 3, JAUNE);
                    }
                    Etat::Echec(_) => etiquette(p, r, "Défaut connu", ROUGE),
                    _ => {}
                }
                if choisi {
                    p.rect_stroke(r.expand(4.0), 11, Stroke::new(3.0, if self.regle { GRIS } else { JAUNE }), StrokeKind::Middle);
                } else if rep.hovered() {
                    p.rect_stroke(r.expand(2.0), 9, Stroke::new(1.5, Color32::from_gray(150)), StrokeKind::Middle);
                }
                ligne(p, r.left_bottom() + vec2(2.0, 9.0), &j.titre, FontId::new(15.0, titre()), Color32::WHITE, r.width() - 4.0);
                ligne(p, r.left_bottom() + vec2(2.0, 29.0), &j.tags, FontId::proportional(13.0), GRIS, r.width() - 4.0);
                if rep.clicked() {
                    self.regle = false;
                    self.choisir(i);
                }
                if rep.double_clicked() {
                    self.jouer(i);
                }
            }
        });
    }

    /// Jeu choisi : image, titre, bouton Jouer, réglages.
    fn fiche(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let i = self.sel;
        let l = ui.available_width();
        let img = self.images(&ctx, i);
        let (r, _) = ui.allocate_exact_size(vec2(l, l * 0.52), Sense::hover());
        // Bandeau : le milieu de l'image 4:3, sans la déformer.
        match img {
            Some((t, _)) => egui::Image::new((t, r.size())).corner_radius(10).uv(Rect::from_min_max(pos2(0.0, 0.153), pos2(1.0, 0.847))).paint_at(ui, r),
            None => cartouche(ui.painter(), r, &self.jeux[i].titre),
        }
        ui.add_space(8.0);
        ui.label(egui::RichText::new(&self.jeux[i].titre).size(21.0).family(titre()).color(Color32::WHITE));
        ui.label(egui::RichText::new(&self.jeux[i].tags).color(GRIS));
        ui.add_space(8.0);
        let e = self.p.etat(&self.jeux[i].code);
        let texte = match &e {
            _ if self.partie.is_some() => "Partie en cours".to_string(),
            Etat::Prep { avance } if self.attente == Some(i) => format!("Préparation {:.0} %", avance * 100.0),
            _ if self.attente == Some(i) => "En attente…".into(),
            _ => "Jouer".into(),
        };
        let b = egui::Button::new(egui::RichText::new(texte).size(18.0).family(titre()).color(Color32::WHITE)).fill(BLEU).corner_radius(22).min_size(vec2(l, 44.0));
        let libre = self.partie.is_none() && self.attente.is_none();
        if ui.allocate_ui_with_layout(vec2(l, 44.0), egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| ui.add_enabled(libre, b)).inner.clicked() {
            self.jouer(i);
        }
        match &e {
            Etat::AFaire | Etat::Efface => aide(ui, "Première partie : le jeu est d'abord préparé, quelques secondes."),
            Etat::Echec(_) => aide(ui, "La préparation a trouvé un défaut : le jeu peut s'arrêter ou mal s'afficher."),
            _ => {}
        }
        ui.add_space(8.0);
        let b = egui::Button::new(egui::RichText::new("Mods et codes").family(titre()).color(Color32::WHITE)).fill(CARTE).corner_radius(16);
        if ui.allocate_ui_with_layout(vec2(l, 32.0), egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| ui.add(b)).inner.clicked() {
            self.ouvrir_mods();
            return;
        }
        ui.add_space(8.0);
        for n in 1..=REGLAGES {
            let Some(r) = &self.reglages else { break };
            let actif = self.regle && n == self.ligne;
            let valeur = r.valeur(n);
            let mut d = 0;
            let rep = egui::Frame::new().fill(if actif { CARTE } else { Color32::TRANSPARENT }).stroke(if actif { Stroke::new(2.0, JAUNE) } else { Stroke::NONE }).corner_radius(6).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
                ui.set_width(l - 16.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(pause::LIGNES[n].0).color(Color32::WHITE));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let f = |s| egui::Button::new(egui::RichText::new(s).size(19.0).color(JAUNE)).frame(false);
                        d += ui.add(f("›")).clicked() as i32;
                        ui.label(egui::RichText::new(valeur).family(titre()).color(Color32::WHITE));
                        d -= ui.add(f("‹")).clicked() as i32;
                    });
                });
            });
            if actif {
                rep.response.scroll_to_me(None);
            }
            if rep.response.contains_pointer() {
                self.ligne = n;
            }
            if d != 0 {
                self.regler(n, d);
            }
        }
        aide(ui, pause::LIGNES[self.ligne].1);
    }

    fn options(&mut self, ctx: &egui::Context) {
        let mut ouvert = true;
        let mut fini = false;
        egui::Window::new("Options").open(&mut ouvert).collapsible(false).resizable(false).anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO).fixed_size([560.0, 0.0]).show(ctx, |ui| {
            ui.add_space(6.0);
            ui.label("Dossiers des ROM, séparés par ;");
            ui.add(egui::TextEdit::singleline(&mut self.dossiers).desired_width(f32::INFINITY).margin(egui::Margin::symmetric(10, 7)));
            aide(ui, "Tu peux aussi déposer un dossier sur la fenêtre.");
            ui.add_space(8.0);
            let mut auto = self.p.auto.load(Ordering::Relaxed);
            if ui.checkbox(&mut auto, "Préparer les jeux d'avance").changed() {
                self.p.auto.store(auto, Ordering::Relaxed);
                self.sauver_config();
            }
            aide(ui, "Ne prend que le temps libre du PC, et s'arrête pendant une partie.");
            ui.add_space(8.0);
            ui.label("Clavier en jeu");
            aide(ui, "Flèches : stick. X : A. C : B. Z : Z. Entrée : Start. A et S : L et R. IJKL : boutons C. TFGH : croix. Échap : menu pause. F11 : plein écran.");
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new("Espace disque").corner_radius(14).min_size(vec2(0.0, 32.0))).clicked() {
                    self.ouvrir_disque();
                }
                fini = ui.add(egui::Button::new("Appliquer").fill(BLEU).corner_radius(14).min_size(vec2(110.0, 32.0))).clicked();
                if self.sel < self.jeux.len() && ui.add(egui::Button::new("Préparer à nouveau le jeu choisi").corner_radius(14).min_size(vec2(0.0, 32.0))).clicked() {
                    self.refaire(self.sel);
                    self.voir_options = false;
                }
            });
        });
        if fini {
            self.sauver_config();
            self.rescanner();
        }
        if !ouvert || fini {
            self.voir_options = false;
        }
    }
}

/// Nombre de réglages : les lignes 1 à 6 du menu pause.
pub const REGLAGES: usize = 6;

pub fn aide(ui: &mut egui::Ui, t: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(t).small().color(GRIS));
}
