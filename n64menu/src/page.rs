//! Pages « Mods » d'un jeu et « Espace disque » : tout ce qui lit un disque ou le réseau se fait à côté du fil d'affichage.

use crate::catalogue::{self, Details, EnLigne};
use crate::disque::{self, Ligne};
use crate::vue::{aide, cartouche, ligne, GRIS, TOUT};
use crate::{bib, Cmd, Fait, Menu, PAGE};
use eframe::egui::{self, pos2, vec2, Color32, FontId, Rect, RichText, Sense, Stroke};
use n64native::mods::{self, octets, Avance, Fiche, Genre, Mod};
use n64native::pause::{self, titre, BLEU, CARTE, JAUNE, ROUGE, VERT};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// Travail en cours : ce qu'il fait, son avance (octets reçus, total ; fichiers écrits) et de quoi l'arrêter.
#[derive(Clone)]
struct Occupe {
    quoi: String,
    recu: Arc<AtomicU64>,
    total: u64,
    avance: Avance,
}

#[derive(Default)]
struct Catalogue {
    /// Nom du jeu sur GameBanana, mods reçus, nombre annoncé, pages lues.
    nom: String,
    v: Vec<EnLigne>,
    total: u64,
    page: u32,
    en_cours: bool,
    erreur: String,
    sel: usize,
}

#[derive(Default)]
pub struct Mods {
    titre: String,
    rom: PathBuf,
    dir: PathBuf,
    liste: Vec<(Mod, u64, Fiche)>,
    total: u64,
    libre: Option<u64>,
    sel: usize,
    en_ligne: bool,
    catalogue: Catalogue,
    details: HashMap<u64, Option<Result<Details, String>>>,
    images: HashMap<String, Option<egui::TextureHandle>>,
    /// Suppression à confirmer (clé du mod).
    confirmer: Option<String>,
    message: String,
    occupe: Option<Occupe>,
    pub change: bool,
    bouge: bool,
}

/// Lignes d'action après la liste des mods installés.
const ACTIONS: usize = 2;

impl Mods {
    fn n(&self) -> usize {
        self.liste.len()
    }
    pub fn libre(&self) -> bool {
        self.occupe.is_none()
    }
}

#[cfg(test)]
impl Mods {
    pub fn message(&self) -> &str {
        &self.message
    }
    /// Nom, genre et état de chaque mod.
    pub fn noms(&self) -> Vec<(String, &'static str, bool)> {
        self.liste.iter().map(|x| (x.2.nom.clone(), x.0.genre.nom(), x.0.actif)).collect()
    }
    /// Catalogue lu, et la fiche du mod choisi.
    pub fn catalogue_lu(&self) -> bool {
        let c = &self.catalogue;
        !c.erreur.is_empty() || c.v.get(c.sel).is_some_and(|l| matches!(self.details.get(&l.id), Some(Some(_))))
    }
}

#[cfg(test)]
impl Disque {
    /// Nombre de restes, une fois les dossiers mesurés.
    pub fn restes(&self) -> Option<usize> {
        (self.lu && !self.occupe).then(|| self.lignes.iter().filter(|l| l.reste).count())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Menage {
    Prepare,
    Sauvegardes,
}

#[derive(Default)]
pub struct Disque {
    lignes: Vec<Ligne>,
    lu: bool,
    libre: Option<u64>,
    sel: usize,
    confirmer: Option<Menage>,
    pub vers: String,
    mods: PathBuf,
    libre_mods: Option<u64>,
    pub message: String,
    occupe: bool,
    bouge: bool,
}

/// Image d'une fiche, réduite à la place qu'elle prend à l'écran. Une image abîmée ou démesurée est refusée.
fn decoder(b: &[u8]) -> Option<egui::ColorImage> {
    let (l, h, px) = if b.starts_with(b"\x89PNG") {
        n64native::pack::lire_png(std::io::Cursor::new(b)).ok()?
    } else {
        use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
        let o = DecoderOptions::default().set_max_width(4096).set_max_height(4096).jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(b), o);
        let px = d.decode().ok()?;
        let i = d.info()?;
        (i.width as u32, i.height as u32, px)
    };
    let (l, h) = (l as usize, h as usize);
    if l == 0 || h == 0 || px.len() != l * h * 4 {
        return None;
    }
    let k = l.max(h).div_ceil(800);
    let (l2, h2) = ((l / k).max(1), (h / k).max(1));
    let point = |i: usize| {
        let (x, y) = (i % l2 * k, i / l2 * k);
        let mut s = [0u32; 4];
        let mut n = 0;
        for (a, b) in (y..(y + k).min(h)).flat_map(|b| (x..(x + k).min(l)).map(move |a| (a, b))) {
            n += 1;
            (0..4).for_each(|c| s[c] += px[(b * l + a) * 4 + c] as u32);
        }
        let [r, g, b, a] = s.map(|v| (v / n) as u8);
        Color32::from_rgba_unmultiplied(r, g, b, a)
    };
    Some(egui::ColorImage::new([l2, h2], (0..l2 * h2).map(point).collect()))
}

fn bouton(ui: &mut egui::Ui, t: &str, c: Color32, actif: bool) -> bool {
    ui.add_space(6.0);
    let b = egui::Button::new(RichText::new(t).size(16.0).family(titre()).color(Color32::WHITE)).fill(c).corner_radius(18);
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 36.0), egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| ui.add_enabled(actif, b)).inner.clicked()
}

/// Ligne de liste : cadre du choix, titre, détail dessous, texte à droite. Rend la réponse (clic, double clic).
fn rangee(ui: &mut egui::Ui, id: usize, choisi: bool, bouge: bool, voyant: Option<Color32>, haut: &str, bas: &str, droite: (&str, Color32)) -> egui::Response {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width() - 12.0, 50.0), Sense::hover());
    let rep = ui.interact(r, ui.scope_id().with(id), Sense::click());
    if choisi && bouge {
        ui.scroll_to_rect(r.expand(40.0), None);
    }
    let p = ui.painter();
    let c = r.shrink2(vec2(2.0, 2.0));
    p.rect_filled(c, 7, if choisi { CARTE } else if rep.hovered() { Color32::from_white_alpha(16) } else { Color32::from_black_alpha(70) });
    if choisi {
        p.rect_stroke(c, 7, Stroke::new(2.0, JAUNE), egui::StrokeKind::Inside);
    }
    if let Some(v) = voyant {
        p.circle(pos2(c.left() + 20.0, c.center().y), 6.0, v, Stroke::new(1.0, Color32::from_gray(120)));
    }
    let x = c.left() + if voyant.is_some() { 38.0 } else { 14.0 };
    let g = p.layout_no_wrap(droite.0.into(), FontId::new(14.0, titre()), droite.1);
    let l = c.right() - 14.0 - g.size().x - x - 10.0;
    p.galley(pos2(c.right() - 14.0 - g.size().x, c.center().y - g.size().y / 2.0), g, droite.1);
    let y = if bas.is_empty() { c.center().y - 10.0 } else { c.top() + 5.0 };
    ligne(p, pos2(x, y), haut, FontId::new(15.0, titre()), Color32::WHITE, l);
    ligne(p, pos2(x, c.top() + 25.0), bas, FontId::proportional(13.0), GRIS, l);
    rep
}

impl Menu {
    // ---------------------------------------------------------------- page Mods

    pub fn ouvrir_mods(&mut self) {
        let Some(j) = self.jeux.get(self.sel) else { return };
        self.disque = None;
        self.regle = false;
        self.mods = Some(Mods { titre: j.titre.clone(), rom: j.rom.clone(), dir: j.mods.clone(), ..Default::default() });
        self.relire_mods(None);
    }

    /// Ferme la page ; si des mods ont changé, la bibliothèque est relue et le jeu préparé comme il sera joué.
    /// Pas pendant un travail : il change les mods à sa fin, après cette lecture.
    pub fn fermer_mods(&mut self) {
        if self.mods.as_ref().is_some_and(|m| !m.libre()) {
            return;
        }
        if self.mods.take().is_some_and(|m| m.change) {
            self.rescanner();
        }
    }

    /// Liste des mods, leurs fiches, leurs tailles et la place libre ; `voir` : mod à choisir ensuite.
    fn relire_mods(&mut self, voir: Option<String>) {
        let Some(m) = &self.mods else { return };
        let dir = m.dir.clone();
        self.fond(move || {
            let v: Vec<_> = mods::lister(&dir).into_iter().map(|m| (mods::taille_mod(&m), mods::fiche(&m), m)).map(|(t, f, m)| (m, t, f)).collect();
            let (total, libre) = (mods::taille(&dir), mods::libre(&dir));
            Box::new(move |m| {
                let Some(p) = m.mods.as_mut().filter(|p| p.dir == dir) else { return };
                (p.liste, p.total, p.libre) = (v, total, libre);
                if let Some(k) = voir.and_then(|c| p.liste.iter().position(|x| x.0.cle == c)) {
                    (p.sel, p.bouge) = (k, true);
                }
                p.sel = p.sel.min(p.n() + ACTIONS - 1);
            })
        });
    }

    /// Lance un travail qui change les mods du jeu : un seul à la fois. Il rend un message et le mod à montrer.
    fn travail(&mut self, quoi: String, total: u64, f: impl FnOnce(&AtomicU64, &Avance) -> (String, Option<String>) + Send + 'static) {
        let Some(p) = self.mods.as_mut().filter(|p| p.occupe.is_none()) else { return };
        let o = Occupe { quoi, recu: Default::default(), total, avance: Default::default() };
        (p.occupe, p.change, p.message) = (Some(o.clone()), true, String::new());
        let dir = p.dir.clone();
        self.fond(move || {
            let (message, voir) = f(&o.recu, &o.avance);
            Box::new(move |m| {
                if let Some(p) = m.mods.as_mut().filter(|p| p.dir == dir) {
                    (p.occupe, p.message) = (None, message);
                    p.images.clear();
                    m.relire_mods(voir);
                }
            })
        });
    }

    fn basculer(&mut self, k: usize) {
        let Some(p) = &mut self.mods else { return };
        let Some((m, ..)) = p.liste.get(k) else { return };
        if let Some(d) = &m.defaut {
            p.message = format!("« {} » ne peut pas servir : {d}", m.nom());
            return;
        }
        let (cle, chemin) = (m.cle.clone(), m.chemin.clone());
        if m.genre == Genre::Archive {
            return self.installer(chemin.clone(), Some(chemin));
        }
        let (dir, rom) = (p.dir.clone(), p.rom.clone());
        self.travail("Vérification".into(), 0, move |_, _| (activer(&dir, &rom, &[cle], None), None));
    }

    /// Installe un fichier ou un dossier du joueur pour le jeu de la page ; `apres` : archive à jeter une fois installée.
    pub fn installer(&mut self, src: PathBuf, apres: Option<PathBuf>) {
        let Some(p) = &self.mods else { return };
        let (dir, rom) = (p.dir.clone(), p.rom.clone());
        let nom = src.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.travail(format!("Installation de {nom}"), 0, move |_, avance| {
            let r = mods::installer(&dir, &src, &Fiche::default(), avance);
            if let (Ok(_), Some(a)) = (&r, &apres) {
                let _ = mods::jeter(a);
            }
            installe(&dir, &rom, &nom, r)
        });
    }

    fn installer_en_ligne(&mut self) {
        let Some(p) = &mut self.mods else { return };
        let Some(id) = p.catalogue.v.get(p.catalogue.sel).map(|l| l.id) else { return };
        let d = match p.details.get(&id) {
            Some(Some(Ok(d))) if d.fichier.is_some() => d.clone(),
            Some(Some(_)) => {
                p.message = "Ce mod n'a pas de fichier à installer ici.".into();
                return;
            }
            _ => return,
        };
        let (dir, rom, n) = (p.dir.clone(), p.rom.clone(), d.fichier.as_ref().map_or(0, |f| f.1));
        self.travail(format!("Téléchargement de {}", d.fiche.nom), n, move |recu, avance| {
            let r = catalogue::installer(&dir, &d, recu, avance);
            installe(&dir, &rom, &d.fiche.nom, r)
        });
    }

    fn deplacer(&mut self, d: i32) {
        let Some(p) = &mut self.mods else { return };
        let k = p.sel as i32 + d;
        if p.occupe.is_some() || p.sel >= p.n() || !(0..p.n() as i32).contains(&k) {
            return;
        }
        p.liste.swap(p.sel, k as usize);
        (p.sel, p.change, p.bouge) = (k as usize, true, true);
        let l: Vec<Mod> = p.liste.iter().map(|x| x.0.clone()).collect();
        if let Err(e) = mods::ecrire(&p.dir, &l) {
            p.message = e;
        }
    }

    fn supprimer(&mut self, cle: String) {
        let Some(p) = &mut self.mods else { return };
        p.confirmer = None;
        let Some(m) = p.liste.iter().find(|x| x.0.cle == cle).map(|x| x.0.clone()) else { return };
        self.travail(format!("Suppression de {}", m.nom()), 0, move |_, _| (mods::supprimer(&m).map_or_else(|e| format!("« {} » n'a pas pu être supprimé : {e}", m.nom()), |_| String::new()), None));
    }

    fn ouvrir_dossier(&mut self) {
        let Some(p) = &mut self.mods else { return };
        let _ = std::fs::create_dir_all(&p.dir);
        // Un fichier posé à la main dans ce dossier compte à la fermeture de la page.
        p.change = true;
        if let Err(e) = std::process::Command::new("explorer").arg(&p.dir).spawn() {
            p.message = format!("{} : {e}", p.dir.display());
        }
    }

    fn basculer_extraction(&mut self) {
        if let Some(r) = &mut self.reglages {
            r.extraire = !r.extraire;
            r.ecrire(&self.jeux[self.sel].dir);
        }
    }

    /// Page suivante du catalogue, seulement quand le joueur l'ouvre ou en atteint la fin.
    fn charger_catalogue(&mut self) {
        let Some(p) = &mut self.mods else { return };
        let c = &mut p.catalogue;
        if c.en_cours || !c.erreur.is_empty() || (c.page > 0 && c.page as u64 * 30 >= c.total) {
            return;
        }
        c.en_cours = true;
        let (page, t, dir) = (c.page + 1, p.titre.clone(), p.dir.clone());
        self.fond(move || {
            let r = catalogue::liste(&t, page);
            Box::new(move |m| {
                let Some(p) = m.mods.as_mut().filter(|p| p.dir == dir) else { return };
                let c = &mut p.catalogue;
                c.en_cours = false;
                match r {
                    Ok((nom, v, total)) => {
                        (c.nom, c.total, c.page) = (nom, total, page);
                        c.v.extend(v);
                    }
                    Err(e) => c.erreur = e,
                }
            })
        });
    }

    /// Fiche en ligne du mod choisi, demandée une fois.
    fn charger_details(&mut self, id: u64) {
        let Some(p) = &mut self.mods else { return };
        if p.details.contains_key(&id) {
            return;
        }
        p.details.insert(id, None);
        let dir = p.dir.clone();
        self.fond(move || {
            let r = catalogue::details(id);
            Box::new(move |m| {
                if let Some(p) = m.mods.as_mut().filter(|p| p.dir == dir) {
                    p.details.insert(id, Some(r));
                }
            })
        });
    }

    /// Image d'une fiche, décodée à côté ; `None` tant qu'elle n'est pas là, ou si elle est illisible.
    fn apercu(&mut self, cle: String, lire: impl FnOnce() -> Vec<u8> + Send + 'static) -> Option<egui::TextureHandle> {
        let p = self.mods.as_mut()?;
        if let Some(i) = p.images.get(&cle) {
            return i.clone();
        }
        p.images.insert(cle.clone(), None);
        let (dir, ctx) = (p.dir.clone(), self.ctx.clone());
        self.fond(move || {
            let i = decoder(&lire());
            Box::new(move |m| {
                if let (Some(p), Some(i)) = (m.mods.as_mut().filter(|p| p.dir == dir), i) {
                    p.images.insert(cle, Some(ctx.load_texture("mod", i, egui::TextureOptions::LINEAR)));
                }
            })
        });
        None
    }

    pub fn commandes_mods(&mut self, c: &Cmd) {
        let Some(p) = &mut self.mods else { return };
        if let Some(cle) = p.confirmer.clone() {
            if c.a {
                self.supprimer(cle);
            } else if c.b {
                p.confirmer = None;
            }
            return;
        }
        if let Some(o) = &p.occupe {
            if c.b {
                o.avance.arret.store(true, Ordering::Relaxed);
            }
            return;
        }
        if c.b {
            return self.fermer_mods();
        }
        if c.z {
            return self.ouvrir_disque();
        }
        if c.dy != 0 {
            p.message.clear();
        }
        if c.dy.abs() == PAGE {
            p.en_ligne = c.dy > 0;
        } else if p.en_ligne {
            let n = p.catalogue.v.len() as i32;
            if c.dy != 0 && n > 0 {
                (p.catalogue.sel, p.bouge) = ((p.catalogue.sel as i32 + c.dy).clamp(0, n - 1) as usize, true);
            }
            if c.a {
                self.installer_en_ligne();
            }
        } else {
            if c.dy != 0 {
                (p.sel, p.bouge) = ((p.sel as i32 + c.dy).clamp(0, (p.n() + ACTIONS) as i32 - 1) as usize, true);
            }
            let (k, n) = (p.sel, p.n());
            if c.y && k < n {
                p.confirmer = Some(p.liste[k].0.cle.clone());
            } else if c.dx != 0 && k < n {
                self.deplacer(c.dx);
            } else if c.a || (c.dx != 0 && k == n) {
                match k.checked_sub(n) {
                    None => self.basculer(k),
                    Some(0) => self.basculer_extraction(),
                    _ => self.ouvrir_dossier(),
                }
            }
        }
    }

    pub fn page_mods(&mut self, ui: &mut egui::Ui) {
        let Some(p) = &mut self.mods else { return };
        let bouge = std::mem::take(&mut p.bouge);
        let libre = p.occupe.is_none() && p.confirmer.is_none();
        let mut onglet = p.en_ligne;
        ui.horizontal(|ui| {
            for (v, t) in [(false, "Installés"), (true, "Catalogue GameBanana")] {
                let b = egui::Button::new(RichText::new(t).family(titre()).color(Color32::WHITE)).fill(if p.en_ligne == v { BLEU } else { CARTE }).corner_radius(14).min_size(vec2(0.0, 30.0));
                if ui.add(b).clicked() {
                    onglet = v;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(12.0);
                let l = p.libre.map_or(String::new(), |l| format!("   ·   place libre : {}", octets(l)));
                ui.label(RichText::new(format!("Mods de ce jeu : {}{l}", octets(p.total))).color(GRIS));
            });
        });
        ui.add_space(8.0);
        if onglet != p.en_ligne {
            p.en_ligne = onglet;
            p.message.clear();
        }
        if p.en_ligne {
            return self.liste_en_ligne(ui, bouge, libre);
        }
        let (mut choix, mut agir) = (None, false);
        let (sel, n) = (p.sel, p.n());
        let extraire = self.reglages.as_ref().is_some_and(|r| r.extraire);
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if n == 0 {
                ui.add_space(10.0);
                ui.label(RichText::new("Aucun mod pour ce jeu.").size(19.0).color(Color32::WHITE));
                aide(ui, "Dépose ici un correctif (.bps, .ips, .ups, .xdelta), un pack de textures (dossier ou zip) ou un fichier de codes GameShark, ou ouvre le catalogue.");
                ui.add_space(14.0);
            }
            for (k, (m, t, f)) in p.liste.iter().enumerate() {
                let (etat, c) = match (m.genre, m.actif, &m.defaut) {
                    (Genre::Archive, ..) => ("À installer", JAUNE),
                    (_, _, Some(_)) => ("Inutilisable", ROUGE),
                    (_, true, _) => ("Actif", Color32::WHITE),
                    _ => ("Inactif", GRIS),
                };
                let bas = if m.genre == Genre::Code { "Code".into() } else { format!("{} · {}", m.genre.nom(), octets(*t)) };
                let r = rangee(ui, k, k == sel, bouge, Some(if m.actif { VERT } else { Color32::from_gray(45) }), &f.nom, &bas, (etat, c));
                if r.clicked() {
                    choix = Some(k);
                }
                agir |= r.double_clicked();
            }
            ui.add_space(6.0);
            for (k, t, b, d) in [(n, "Extraire les textures en jouant", "Écrites en PNG, sous les noms des packs, dans « Textures extraites »", if extraire { "Oui" } else { "Non" }), (n + 1, "Ouvrir le dossier des mods", "", "›")] {
                if rangee(ui, k, k == sel, bouge, None, t, b, (d, if k == n && !extraire { GRIS } else { JAUNE })).clicked() {
                    (choix, agir) = (Some(k), true);
                }
            }
            ui.add_space(10.0);
            aide(ui, "Un correctif donne un jeu à part : sa sauvegarde est séparée de celle du jeu d'origine, qui reste intact. Les codes et les textures gardent la sauvegarde.");
            aide(ui, "Beaucoup de mods de Super Mario 64 (plus de 32 Mo, Expansion Pak, code écrit pour un émulateur) ne marchent que sur émulateur : ils peuvent s'arrêter ici.");
        });
        if let (true, Some(k)) = (libre, choix) {
            p.sel = k;
            p.message.clear();
        }
        if libre && agir {
            self.commandes_mods(&Cmd { a: true, ..Default::default() });
        }
    }

    fn liste_en_ligne(&mut self, ui: &mut egui::Ui, bouge: bool, libre: bool) {
        let Some(p) = &mut self.mods else { return };
        let c = &mut p.catalogue;
        let (mut choix, mut fin, mut encore) = (None, c.page == 0, false);
        if !c.nom.is_empty() {
            aide(ui, &format!("{} : {} mods sur GameBanana, les plus téléchargés d'abord", c.nom, c.total));
        }
        egui::ScrollArea::vertical().auto_shrink(false).id_salt("en ligne").show(ui, |ui| {
            for (k, l) in c.v.iter().enumerate() {
                let installe = p.liste.iter().any(|x| x.2.nom == l.nom);
                let r = rangee(ui, k, k == c.sel, bouge, None, &l.nom, &l.detail, (if installe { "Installé" } else { "" }, VERT));
                if r.clicked() {
                    choix = Some(k);
                }
                fin |= k + 5 >= c.v.len() && ui.is_rect_visible(r.rect);
            }
            if !c.erreur.is_empty() {
                ui.label(RichText::new(&c.erreur).color(JAUNE));
                aide(ui, "Les mods déjà installés marchent sans connexion.");
                encore = ui.button("Réessayer").clicked();
            } else if c.en_cours {
                ui.label(RichText::new("Recherche des mods sur GameBanana…").color(GRIS));
            }
        });
        if encore {
            c.erreur.clear();
        }
        if let (true, Some(k)) = (libre, choix) {
            c.sel = k;
            p.message.clear();
        }
        let id = c.v.get(c.sel).map(|l| l.id);
        if fin {
            self.charger_catalogue();
        }
        if let Some(id) = id {
            self.charger_details(id);
        }
    }

    /// Mod choisi : image, nom, auteur, version, taille, état, description, et ce qu'on peut en faire.
    pub fn fiche_mod(&mut self, ui: &mut egui::Ui) {
        let Some(p) = &self.mods else { return };
        let l = ui.available_width();
        let (mut a, mut b, mut y, mut dx) = (false, false, false, 0);
        // Ce qui se décide est en bas, toujours visible ; la description défile au-dessus.
        egui::Panel::bottom("agir").frame(egui::Frame::new()).show_separator_line(false).show(ui, |ui| {
            if let Some(cle) = p.confirmer.clone() {
                let (nom, t) = p.liste.iter().find(|x| x.0.cle == cle).map(|x| (x.2.nom.clone(), x.1)).unwrap_or_default();
                let suite = if cle.starts_with(mods::CODES) { "Ses lignes sont retirées de codes.txt.".into() } else { format!("Il va à la corbeille : {} rendus quand tu la vides.", octets(t)) };
                ui.label(RichText::new(format!("Supprimer « {nom} » ?")).color(Color32::WHITE));
                aide(ui, &suite);
                a = bouton(ui, "Supprimer", ROUGE, true);
                b = bouton(ui, "Garder", CARTE, true);
                return;
            }
            if let Some(o) = &p.occupe {
                let (n, fichiers, arret) = (o.recu.load(Ordering::Relaxed), o.avance.fichiers.load(Ordering::Relaxed), &o.avance.arret);
                let suite = if fichiers > 0 { format!(" : {fichiers} fichiers écrits") } else if o.total > 0 { format!(" : {} sur {}", octets(n), octets(o.total)) } else { "…".into() };
                ui.label(RichText::new(o.quoi.clone() + &suite).color(JAUNE));
                if o.total + fichiers > 0 && bouton(ui, "Interrompre", CARTE, !arret.load(Ordering::Relaxed)) {
                    arret.store(true, Ordering::Relaxed);
                }
                return;
            }
            if !p.message.is_empty() {
                ui.add_space(6.0);
                ui.label(RichText::new(&p.message).color(JAUNE));
            }
            if p.en_ligne {
                let d = p.catalogue.v.get(p.catalogue.sel).and_then(|l| p.details.get(&l.id));
                if let Some(Some(Ok(d))) = d {
                    let t = d.fichier.as_ref().map_or("Aucun fichier installable".into(), |f| format!("Installer ({})", octets(f.1)));
                    a = bouton(ui, &t, BLEU, d.fichier.is_some());
                }
            } else if let Some((m, ..)) = p.liste.get(p.sel) {
                let t = if m.genre == Genre::Archive { "Installer" } else if m.actif { "Désactiver" } else { "Activer" };
                a = bouton(ui, t, BLEU, m.defaut.is_none());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let petit = |t: &str, c| egui::Button::new(RichText::new(t).color(Color32::WHITE)).fill(c).corner_radius(16).min_size(vec2((l - 16.0) / 3.0, 32.0));
                    dx = ui.add_enabled(p.sel + 1 < p.n(), petit("Descendre", CARTE)).clicked() as i32 - ui.add_enabled(p.sel > 0, petit("Monter", CARTE)).clicked() as i32;
                    y = ui.add(petit("Supprimer", ROUGE)).clicked();
                });
            }
        });
        let (f, image, taille, etat): (Fiche, _, _, _) = if p.en_ligne {
            let Some(l) = p.catalogue.v.get(p.catalogue.sel) else { return };
            match p.details.get(&l.id) {
                Some(Some(Ok(d))) => {
                    let (id, o) = (l.id, d.image.clone());
                    let (nom, t) = d.fichier.as_ref().map(|f| (f.0.clone(), format!("Téléchargement : {}", octets(f.1)))).unwrap_or_default();
                    (d.fiche.clone(), (!o.is_empty()).then(|| self.apercu(format!("en ligne {id}"), move || o)), t, nom)
                }
                Some(Some(Err(e))) => (Fiche { nom: l.nom.clone(), description: e.clone(), ..Default::default() }, None, String::new(), String::new()),
                _ => (Fiche { nom: l.nom.clone(), description: "Lecture de la fiche…".into(), ..Default::default() }, None, String::new(), String::new()),
            }
        } else if let Some((m, t, f)) = p.liste.get(p.sel).cloned() {
            let i = f.image.clone().map(|i| self.apercu(m.cle.clone(), move || std::fs::read(i).unwrap_or_default()));
            let genre = if m.genre == Genre::Code { "Code GameShark".into() } else { format!("{} · {}", m.genre.nom(), octets(t)) };
            (f, i, genre, if m.actif { "Actif" } else { "Inactif" }.into())
        } else {
            (Fiche { nom: p.titre.clone(), ..Default::default() }, None, String::new(), String::new())
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(&f.nom).show(ui, |ui| {
            let l = ui.available_width();
            let (r, _) = ui.allocate_exact_size(vec2(l, l * 0.56), Sense::hover());
            match image.flatten() {
                Some(t) => {
                    // L'image entière, sans la déformer, sur le fond du cadre.
                    ui.painter().rect_filled(r, 10, Color32::from_rgb(0x12, 0x12, 0x17));
                    let s = t.resolution_vec2();
                    let s = s * (r.width() / s.x).min(r.height() / s.y);
                    egui::Image::new((t.id(), s)).corner_radius(10).uv(TOUT).paint_at(ui, Rect::from_center_size(r.center(), s));
                }
                None => cartouche(ui.painter(), r, &f.nom),
            }
            ui.add_space(8.0);
            ui.label(RichText::new(&f.nom).size(20.0).family(titre()).color(Color32::WHITE));
            let par = [&f.auteur, &f.version].into_iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
            for t in [par, taille, etat].iter().filter(|t| !t.is_empty()) {
                ui.label(RichText::new(t).color(GRIS));
            }
            ui.add_space(8.0);
            ui.label(RichText::new(&f.description).color(Color32::from_gray(210)));
        });
        if a || b || y || dx != 0 {
            self.commandes_mods(&Cmd { a, b, y, dx, ..Default::default() });
        }
    }

    // ---------------------------------------------------------------- page Espace disque

    pub fn ouvrir_disque(&mut self) {
        self.fermer_mods();
        if self.mods.is_some() {
            return;
        }
        self.voir_options = false;
        self.disque = Some(Disque::default());
        self.mesurer(String::new());
    }

    /// Une mesure faite avec une bibliothèque dépassée prendrait un jeu présent pour un reste : elle attend la relecture en cours
    /// (`recevoir` la refait), et seule la dernière demandée s'affiche.
    pub fn mesurer(&mut self, message: String) {
        if let Some(d) = &mut self.disque {
            d.message = message;
        }
        self.mesure += 1;
        if !self.lu {
            return;
        }
        let n = self.mesure;
        let jeux: Vec<_> = self.jeux.iter().map(|j| (j.dir.clone(), j.mods.clone(), j.titre.clone(), j.tags.clone())).collect();
        self.fond(move || {
            let (racine, m) = (bib::racine(), bib::dossier_mods());
            let lignes = disque::mesurer(&racine, &m, &jeux);
            let (libre, libre_mods) = (mods::libre(&racine), mods::libre(&m));
            Box::new(move |menu| {
                if let (true, Some(d)) = (menu.mesure == n, &mut menu.disque) {
                    d.sel = d.sel.min(lignes.len().saturating_sub(1));
                    (d.lignes, d.lu, d.libre, d.mods, d.libre_mods, d.occupe) = (lignes, true, libre, m, libre_mods, false);
                }
            })
        });
    }

    fn menage(&mut self, quoi: Menage) {
        let Some(d) = &mut self.disque else { return };
        let Some(l) = d.lignes.get(d.sel).cloned() else { return };
        (d.confirmer, d.occupe) = (None, true);
        let code = l.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.fond(move || {
            let r = match quoi {
                Menage::Sauvegardes => disque::effacer_sauvegardes(&l.dir),
                Menage::Prepare if l.reste => disque::effacer_prepare(&l.dir, true).and_then(|_| if l.mods.exists() { mods::jeter(&l.mods) } else { Ok(()) }),
                Menage::Prepare => disque::effacer_prepare(&l.dir, false),
            };
            let e = crate::prep::etat_disque(&l.dir);
            Box::new(move |m| {
                m.images.remove(&code);
                if let Some(x) = m.p.etats.lock().unwrap().get_mut(&code) {
                    *x = e;
                }
                m.mesurer(r.err().unwrap_or_default());
            })
        });
    }

    pub fn deplacer_mods(&mut self) {
        let Some(d) = self.disque.as_mut().filter(|d| !d.occupe) else { return };
        d.occupe = true;
        let vers = PathBuf::from(d.vers.trim());
        // Aucun jeu ne démarre avant que la bibliothèque connaisse le nouveau dossier.
        (self.lecture, self.lu) = (self.lecture + 1, false);
        self.fond(move || {
            let r = disque::deplacer(&bib::dossier_mods(), &vers);
            Box::new(move |m| {
                let message = match r {
                    Ok((c, reste)) => {
                        m.dossier_mods = Some(c);
                        m.sauver_config();
                        if let Some(d) = &mut m.disque {
                            d.vers.clear();
                        }
                        reste.map_or(String::new(), |r| format!("Les mods sont dans leur nouveau dossier. Des fichiers ouverts ou des raccourcis sont restés dans {}", r.display()))
                    }
                    Err(e) => format!("Les mods n'ont pas bougé : {e}"),
                };
                m.rescanner();
                m.mesurer(message);
            })
        });
    }

    pub fn commandes_disque(&mut self, c: &Cmd) {
        let Some(d) = &mut self.disque else { return };
        if let Some(m) = d.confirmer {
            if c.a {
                self.menage(m);
            } else if c.b {
                d.confirmer = None;
            }
        } else if c.b {
            self.disque = None;
        } else if !d.occupe {
            if c.dy != 0 {
                (d.sel, d.bouge) = ((d.sel as i32 + c.dy).clamp(0, (d.lignes.len() as i32 - 1).max(0)) as usize, true);
            }
            let Some(l) = d.lignes.get(d.sel) else { return };
            if c.a && l.total() > l.sauvegardes {
                d.confirmer = Some(Menage::Prepare);
            } else if c.y && l.sauvegardes > 0 {
                d.confirmer = Some(Menage::Sauvegardes);
            } else if let (true, Some(i)) = (c.dx > 0, self.jeux.iter().position(|j| j.mods == l.mods || j.dir == l.dir)) {
                self.choisir(i);
                self.ouvrir_mods();
            }
        }
    }

    pub fn page_disque(&mut self, ui: &mut egui::Ui) {
        let Some(d) = &mut self.disque else { return };
        let bouge = std::mem::take(&mut d.bouge);
        ui.horizontal(|ui| {
            let t: u64 = d.lignes.iter().map(Ligne::total).sum();
            ui.label(RichText::new(if d.lu { format!("ultranative occupe {}", octets(t)) } else { "Mesure des dossiers…".into() }).size(17.0).family(titre()).color(Color32::WHITE));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(12.0);
                ui.label(RichText::new(d.libre.map_or(String::new(), |l| format!("place libre : {}", octets(l)))).color(GRIS));
            });
        });
        ui.add_space(8.0);
        let mut deplacer = false;
        egui::Panel::bottom("dossier").frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 12, top: 8, bottom: 12 })).show_separator_line(false).show(ui, |ui| {
            ui.label(RichText::new(format!("Dossier des mods : {}{}", d.mods.display(), d.libre_mods.map_or(String::new(), |l| format!("   ·   libre : {}", octets(l))))).color(Color32::WHITE));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let l = ui.available_width() - 130.0;
                ui.add(egui::TextEdit::singleline(&mut d.vers).hint_text("Autre dossier, sur ce disque ou un autre (tu peux le déposer ici)").desired_width(l).margin(egui::Margin::symmetric(10, 7)));
                deplacer = ui.add_enabled(!d.occupe && !d.vers.trim().is_empty(), egui::Button::new("Déplacer").fill(BLEU).corner_radius(14).min_size(vec2(100.0, 30.0))).clicked();
            });
        });
        let mut choix = None;
        egui::ScrollArea::vertical().auto_shrink(false).id_salt("disque").show(ui, |ui| {
            for (k, l) in d.lignes.iter().enumerate() {
                let parts = [("code préparé", l.prepare), ("mods", l.place_mods), ("sauvegardes", l.sauvegardes), ("vignette", l.vignette)];
                let bas = parts.iter().filter(|p| p.1 > 0).map(|p| format!("{} {}", p.0, octets(p.1))).collect::<Vec<_>>().join(" · ");
                let haut = if l.detail.is_empty() { l.titre.clone() } else { format!("{} ({})", l.titre, l.detail) };
                if rangee(ui, k, k == d.sel, bouge, l.reste.then_some(ROUGE), &haut, &bas, (&octets(l.total()), Color32::WHITE)).clicked() {
                    choix = Some(k);
                }
            }
        });
        if let (Some(k), None) = (choix, d.confirmer) {
            d.sel = k;
        }
        if deplacer {
            self.deplacer_mods();
        }
    }

    pub fn fiche_disque(&mut self, ui: &mut egui::Ui) {
        let Some(d) = &self.disque else { return };
        let mut c = Cmd::default();
        if !d.message.is_empty() {
            ui.label(RichText::new(&d.message).color(JAUNE));
            ui.add_space(8.0);
        }
        let Some(l) = d.lignes.get(d.sel) else { return };
        ui.label(RichText::new(&l.titre).size(21.0).family(titre()).color(Color32::WHITE));
        ui.label(RichText::new(&l.detail).color(GRIS));
        ui.add_space(8.0);
        for (t, n) in [("Code préparé", l.prepare), ("Mods", l.place_mods), ("Sauvegardes", l.sauvegardes), ("Vignette", l.vignette)] {
            ui.horizontal(|ui| {
                ui.label(RichText::new(t).color(Color32::WHITE));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(octets(n)).family(titre()).color(if n > 0 { Color32::WHITE } else { GRIS })));
            });
        }
        if l.reste {
            aide(ui, "Reste : sa ROM n'est plus dans tes dossiers, ou ses correctifs ne sont plus actifs.");
        }
        ui.add_space(8.0);
        let rendu = l.total() - l.sauvegardes - if l.reste { 0 } else { l.place_mods + l.vignette };
        match d.confirmer {
            Some(m) => {
                let (q, t, s) = match m {
                    Menage::Prepare if l.reste => ("Effacer ces restes ?", format!("{} rendus{}. Les sauvegardes sont gardées.", octets(rendu), if l.place_mods > 0 { " (les mods quand tu vides la corbeille)" } else { "" }), "Effacer"),
                    Menage::Prepare => ("Effacer le code préparé ?", format!("{} rendus. Il se refait tout seul la prochaine fois que tu joues. Les sauvegardes et les mods sont gardés.", octets(rendu)), "Effacer"),
                    Menage::Sauvegardes => ("Effacer les SAUVEGARDES de ce jeu ?", format!("Ta progression ({}) va à la corbeille. Rien d'autre n'est effacé.", octets(l.sauvegardes)), "Effacer mes sauvegardes"),
                };
                ui.label(RichText::new(q).size(17.0).family(titre()).color(if m == Menage::Sauvegardes { ROUGE } else { Color32::WHITE }));
                aide(ui, &t);
                c.a = bouton(ui, s, ROUGE, true);
                c.b = bouton(ui, "Garder", CARTE, true);
            }
            None => {
                c.a = bouton(ui, &format!("{} ({})", if l.reste { "Effacer les restes" } else { "Effacer le code préparé" }, octets(rendu)), BLEU, !d.occupe && l.total() > l.sauvegardes && self.partie.is_none());
                if !l.reste {
                    c.dx = bouton(ui, "Voir ses mods", CARTE, !d.occupe) as i32;
                }
                c.y = bouton(ui, "Effacer les sauvegardes…", CARTE, !d.occupe && l.sauvegardes > 0 && self.partie.is_none());
            }
        }
        if c.a || c.b || c.y || c.dx != 0 {
            self.commandes_disque(&c);
        }
    }

    /// Aide aux boutons de la manette, en bas de l'écran.
    pub fn aides_page(&self, ui: &mut egui::Ui) {
        let g = Color32::from_gray(90);
        let confirme = self.mods.as_ref().is_some_and(|m| m.confirmer.is_some()) || self.disque.as_ref().is_some_and(|d| d.confirmer.is_some());
        let v: &[(&str, Color32, &str)] = if confirme {
            &[("A", BLEU, "effacer"), ("B", VERT, "garder")]
        } else if self.disque.is_some() {
            &[("A", BLEU, "effacer le code"), ("Y", JAUNE, "sauvegardes"), ("›", g, "ses mods"), ("B", VERT, "retour")]
        } else if self.mods.as_ref().is_some_and(|m| m.en_ligne) {
            &[("A", BLEU, "installer"), ("L", g, "installés"), ("Z", g, "espace disque"), ("B", VERT, "retour")]
        } else {
            &[("A", BLEU, "activer"), ("+", g, "‹ › ordre"), ("Y", JAUNE, "supprimer"), ("R", g, "catalogue"), ("Z", g, "espace disque"), ("B", VERT, "retour")]
        };
        for (b, c, t) in v {
            pause::aide(ui, b, *c, t);
        }
    }

    pub fn titre_page(&self) -> Option<String> {
        self.disque.as_ref().map(|_| "Espace disque".into()).or_else(|| self.mods.as_ref().map(|m| format!("Mods : {}", m.titre)))
    }

    /// Fait faire `f` à côté du fil d'affichage ; ce qu'elle rend s'applique au menu à l'image suivante.
    pub fn fond(&self, f: impl FnOnce() -> Fait + Send + 'static) {
        let (tx, ctx) = (self.faits.0.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }
}

/// Change l'état de ces mods (`Some(true)` : les active). Un correctif n'est activé que s'il s'applique au jeu ; rend le message.
fn activer(dir: &std::path::Path, rom: &std::path::Path, cles: &[String], etat: Option<bool>) -> String {
    let mut l = mods::lister(dir);
    let avant: Vec<bool> = l.iter().map(|m| m.actif).collect();
    let mut correctif = false;
    for m in l.iter_mut().filter(|m| cles.contains(&m.cle)) {
        m.actif = etat.unwrap_or(!m.actif);
        correctif |= m.genre == Genre::Correctif;
    }
    let mut message = String::new();
    if let (true, Err(e)) = (correctif, mods::contenu(rom, &l)) {
        l.iter_mut().zip(avant).for_each(|(m, a)| m.actif = a);
        message = e;
    }
    mods::ecrire(dir, &l).err().unwrap_or(message)
}

fn installe(dir: &std::path::Path, rom: &std::path::Path, nom: &str, r: Result<Vec<String>, String>) -> (String, Option<String>) {
    match r {
        Err(e) => (e, None),
        Ok(v) if v.is_empty() => (format!("« {nom} » est installé : choisis ce que tu veux activer."), None),
        Ok(v) => match activer(dir, rom, &v, Some(true)) {
            e if e.is_empty() => (String::new(), v.first().cloned()),
            e => (format!("Installé, mais inactif. {e}"), v.first().cloned()),
        },
    }
}
