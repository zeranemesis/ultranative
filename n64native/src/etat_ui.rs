//! États instantanés à l'écran : les six places du menu pause, avec leur image, et les animations. L'image du jeu rentre dans la
//! place qu'on sauve ; celle de la place chargée grandit jusqu'à remplir l'écran, puis laisse voir le jeu qui repart.

use crate::etat::{self, Suivi, Vignette, PLACES};
use crate::pause::{titre, Cmd, BLEU, CARTE, FOND, JAUNE, ROUGE, VERT};
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, Stroke, StrokeKind};
use std::path::PathBuf;

const COLONNES: usize = 3;
/// Agrandissement de l'image d'un état chargé, en secondes : le jeu attend la fin pour repartir.
pub const GRANDIR: f64 = 0.35;

type Carte = Option<(Result<Vignette, String>, Option<egui::TextureHandle>)>;

pub struct Etats {
    dir: PathBuf,
    /// Place choisie, de 1 à PLACES : celle de F5 et F7 aussi.
    pub place: usize,
    /// Page des places ouverte : pour charger (vrai) ou pour sauver.
    pub page: Option<bool>,
    ouverte: Option<f64>,
    cartes: Vec<Carte>,
    /// Refus de charger une place vide : la carte secoue la tête.
    refus: f64,
    vu: u32,
    anim: Option<Anim>,
    /// Où la place choisie était dessinée : départ de l'image qui grandit.
    carte: Option<Rect>,
}

struct Anim {
    s: Suivi,
    tex: Option<egui::TextureHandle>,
    debut: f64,
    carte: Option<Rect>,
}

fn doux(t: f64) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0) as f32).powi(3)
}

fn entre(a: Rect, b: Rect, t: f32) -> Rect {
    Rect::from_min_max(a.min + (b.min - a.min) * t, a.max + (b.max - a.max) * t)
}

fn texture(ctx: &egui::Context, v: &Vignette) -> egui::TextureHandle {
    ctx.load_texture("état", egui::ColorImage::from_rgb([v.l, v.h], &v.rvb), egui::TextureOptions::LINEAR)
}

/// « il y a 5 min » : pas besoin du fuseau horaire.
fn age(date: u64) -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()).saturating_sub(date);
    match s {
        0..60 => "à l'instant".into(),
        60..3600 => format!("il y a {} min", s / 60),
        3600..86400 => format!("il y a {} h", s / 3600),
        86400..172800 => "hier".into(),
        _ => format!("il y a {} jours", s / 86400),
    }
}

const TOUT: Rect = Rect { min: egui::Pos2::ZERO, max: pos2(1.0, 1.0) };

/// Bande aux quatre couleurs du logo, remplie jusqu'à `t`.
fn bande(p: &egui::Painter, r: Rect, t: f32, a: f32) {
    let q = r.width() / 4.0;
    for (k, c) in [ROUGE, JAUNE, VERT, BLEU].into_iter().enumerate() {
        let x = r.left() + q * k as f32;
        let l = (r.width() * t - q * k as f32).clamp(0.0, q);
        p.rect_filled(Rect::from_min_size(pos2(x, r.top()), vec2(l, r.height())), 0.0, c.gamma_multiply(a));
    }
}

impl Etats {
    pub fn new(dir: PathBuf) -> Etats {
        Etats { dir, place: 1, page: None, ouverte: None, cartes: Vec::new(), refus: -1.0, vu: 0, anim: None, carte: None }
    }

    pub fn ouvrir(&mut self, charge: bool) {
        self.page = Some(charge);
        self.ouverte = None;
        self.cartes.clear();
    }

    /// Quelque chose à dessiner par-dessus le jeu ?
    pub fn anime(&self) -> bool {
        self.anim.is_some() || etat::SUIVI.lock().unwrap().as_ref().is_some_and(|s| s.numero != self.vu)
    }

    /// Les places, dans la fenêtre du menu pause. Vrai : une place vient d'être choisie, le jeu reprend.
    pub fn page(&mut self, ui: &mut egui::Ui, cmd: Cmd, charge: bool) -> bool {
        let ctx = ui.ctx().clone();
        let t = ctx.input(|i| i.time);
        if self.cartes.is_empty() {
            self.cartes = (1..=PLACES)
                .map(|p| etat::vignette(&self.dir, p).map(|v| {
                    let tex = v.as_ref().ok().map(|v| texture(&ctx, v));
                    (v, tex)
                }))
                .collect();
        }
        let ouverte = *self.ouverte.get_or_insert(t);
        let mut k = self.place - 1;
        k = match cmd {
            Cmd { gauche: true, .. } => (k + PLACES - 1) % PLACES,
            Cmd { droite: true, .. } => (k + 1) % PLACES,
            Cmd { haut: true, .. } | Cmd { bas: true, .. } => (k + COLONNES) % PLACES,
            _ => k,
        };
        let mut choix = cmd.a;
        let large = ui.available_width();
        let (l, pas) = ((large - 24.0) / COLONNES as f32 - 4.0, 12.0);
        let h = l * 9.0 / 16.0;
        let rangs = PLACES.div_ceil(COLONNES) as f32;
        let (zone, _) = ui.allocate_exact_size(vec2(large, rangs * (h + 34.0) + 6.0), egui::Sense::hover());
        let mut dessus = None;
        for (i, c) in self.cartes.iter().enumerate() {
            // Les cartes arrivent l'une après l'autre.
            let e = doux((t - ouverte - 0.035 * i as f64) / 0.22);
            let coin = zone.min + vec2(6.0 + (i % COLONNES) as f32 * (l + pas), 6.0 + (i / COLONNES) as f32 * (h + 34.0) + 14.0 * (1.0 - e));
            let fixe = Rect::from_min_size(coin, vec2(l, h));
            let rep = ui.interact(Rect::from_min_size(coin, vec2(l, h + 24.0)), ui.scope_id().with(("place", i)), egui::Sense::click());
            if rep.hovered() && ctx.input(|i| i.pointer.velocity() != egui::Vec2::ZERO) {
                k = i;
            }
            if rep.clicked() {
                k = i;
                choix = true;
            }
            let g = ctx.animate_bool_with_time(ui.scope_id().with(("choisie", i)), k == i, 0.12);
            let secoue = if k == i && t - self.refus < 0.35 { ((t - self.refus) * 50.0).sin() as f32 * 6.0 * (1.0 - (t - self.refus) as f32 / 0.35) } else { 0.0 };
            let r = fixe.expand(4.0 * g).translate(vec2(secoue, 0.0));
            dessus = if k == i { Some(r) } else { dessus };
            let p = ui.painter();
            p.rect_filled(r, 6.0, CARTE.gamma_multiply(e));
            let gris = Color32::from_gray(150).gamma_multiply(e);
            let sous = match c {
                Some((Ok(v), Some(tex))) => {
                    // Une image en 4:3 garde ses proportions dans la carte en 16:9.
                    let w = r.height() * v.l as f32 / v.h as f32;
                    p.image(tex.id(), Rect::from_center_size(r.center(), vec2(w.min(r.width()), r.height())), TOUT, Color32::WHITE.gamma_multiply(e * (0.75 + 0.25 * g)));
                    age(v.date)
                }
                Some((Err(m), _)) => {
                    p.text(r.center(), Align2::CENTER_CENTER, "illisible", FontId::proportional(15.0), gris);
                    m.clone()
                }
                _ => {
                    p.text(r.center(), Align2::CENTER_CENTER, "vide", FontId::proportional(15.0), gris);
                    String::new()
                }
            };
            p.rect_stroke(r, 6.0, Stroke::new(1.0 + 2.0 * g, if g > 0.0 { if charge { JAUNE } else { BLEU } } else { Color32::from_gray(70) }.gamma_multiply(e)), StrokeKind::Outside);
            p.text(pos2(fixe.left(), fixe.bottom() + 7.0), Align2::LEFT_TOP, format!("Place {}", i + 1), FontId::new(13.0, titre()), Color32::WHITE.gamma_multiply(e));
            p.with_clip_rect(Rect::from_min_size(coin, vec2(l, h + 30.0))).text(pos2(fixe.right(), fixe.bottom() + 7.0), Align2::RIGHT_TOP, sous, FontId::proportional(13.0), gris);
        }
        self.place = k + 1;
        self.carte = dessus;
        if !choix {
            return false;
        }
        if charge && !matches!(self.cartes[k], Some((Ok(_), _))) {
            self.refus = t;
            return false;
        }
        etat::demander(self.place, charge);
        true
    }

    /// Par-dessus le jeu ; `image` : la place de l'image du jeu dans la fenêtre.
    pub fn animer(&mut self, ctx: &egui::Context, image: Rect) {
        let t = ctx.input(|i| i.time);
        if let Some(s) = etat::SUIVI.lock().unwrap().as_ref().filter(|s| s.numero != self.vu) {
            self.vu = s.numero;
            let tex = s.resultat.as_ref().ok().map(|v| texture(ctx, v));
            self.anim = Some(Anim { s: s.clone(), tex, debut: t, carte: self.carte.take() });
        }
        let Some(a) = &self.anim else { return };
        let t = t - a.debut;
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("état")));
        let ecran = ctx.content_rect();
        // Carte du résultat, en bas à droite de l'image.
        let l = (image.width() * 0.24).clamp(150.0, 300.0);
        let (lv, hv) = a.s.resultat.as_ref().map_or((16.0, 0.0), |v| (v.l as f32, v.h as f32));
        let h = l * hv / lv;
        let coin = Rect::from_min_size(image.max - vec2(l + 24.0, h + 64.0), vec2(l, h));
        if a.s.charge && a.tex.is_some() {
            // L'image grandit depuis sa place, puis s'efface sur le jeu reparti.
            let depart = a.carte.unwrap_or(coin);
            let r = entre(depart, image, doux(t / GRANDIR));
            let voile = 1.0 - ((t - GRANDIR) / 0.3).clamp(0.0, 1.0) as f32;
            let arrivee = (t / 0.12).min(1.0) as f32;
            p.image(a.tex.as_ref().unwrap().id(), r, TOUT, Color32::WHITE.gamma_multiply(voile * arrivee));
            let b = Rect::from_min_size(pos2(image.left(), image.bottom() - 6.0), vec2(image.width(), 6.0));
            bande(&p, b, doux(t / GRANDIR), voile);
            if t > GRANDIR + 0.3 {
                self.anim = None;
            }
            return;
        }
        const RENTRER: f64 = 0.4;
        const FIN: f64 = 2.2;
        // Sortie vers la droite.
        let sortie = ((t - FIN) / 0.25).clamp(0.0, 1.0) as f32;
        let dx = sortie * sortie * (ecran.right() - coin.left() + 8.0);
        if let Some(tex) = &a.tex {
            // Éclair d'appareil photo, puis l'image du jeu rentre dans sa carte.
            p.rect_filled(image, 0.0, Color32::WHITE.gamma_multiply(0.45 * (1.0 - doux(t / 0.18))));
            let e = doux(t / RENTRER);
            let r = entre(image, coin, e).translate(vec2(dx, 0.0));
            p.rect_filled(r.expand(3.0), 6.0, FOND.gamma_multiply(e));
            p.image(tex.id(), r, TOUT, Color32::WHITE);
        }
        let e = if a.tex.is_some() { doux((t - RENTRER * 0.6) / 0.25) } else { doux(t / 0.2) };
        let socle = Rect::from_min_size(pos2(coin.left() - 3.0, coin.bottom() + 3.0 + 10.0 * (1.0 - e)), vec2(l + 6.0, 40.0)).translate(vec2(dx, 0.0));
        let (texte, ok) = match &a.s.resultat {
            Ok(_) => (format!("Place {} sauvée", a.s.place), true),
            Err(m) => (m.clone(), false),
        };
        let police = FontId::new(15.0, titre());
        let g = p.layout(texte, police, Color32::WHITE.gamma_multiply(e), l - 14.0);
        let socle = Rect::from_min_max(pos2(socle.left(), socle.bottom() - (g.size().y + 20.0).max(40.0)), socle.max);
        p.rect_filled(socle, 6.0, FOND.gamma_multiply(e));
        p.galley(pos2(socle.left() + 10.0, socle.top() + 7.0), g, Color32::WHITE);
        let b = Rect::from_min_max(pos2(socle.left(), socle.bottom() - 5.0), socle.max);
        if ok {
            bande(&p, b, doux((t - RENTRER) / 0.5), e);
        } else {
            p.rect_filled(b, 0.0, ROUGE.gamma_multiply(e));
        }
        if t > FIN + 0.25 {
            self.anim = None;
        }
    }
}
