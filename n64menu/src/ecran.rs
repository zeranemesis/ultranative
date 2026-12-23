//! Le lanceur dessiné hors écran, sans fenêtre : `cargo test -p n64menu ecran -- --ignored`, avec N64_DONNEES (son
//! menu.txt a `auto=0`), N64_IMAGES (dossier des captures), N64_ESSAIS (dossier des fichiers à déposer) et N64_GAMEBANANA (faux
//! serveur). Voir scripts/essais/lanceur.py.

use crate::{vue, Menu};
use eframe::egui::{self, Event, Key, Modifiers};
use eframe::egui_wgpu::{self, wgpu};
use std::path::PathBuf;

const TAILLE: (u32, u32) = (1280, 760);

struct Ecran {
    m: Menu,
    ctx: egui::Context,
    c: n64native::window::Carte,
    r: egui_wgpu::Renderer,
    temps: f64,
    touches: Vec<Event>,
    depose: Vec<PathBuf>,
}

impl Ecran {
    fn new() -> Ecran {
        let c = n64native::window::carte(None, true).expect("carte graphique");
        let r = egui_wgpu::Renderer::new(&c.device, wgpu::TextureFormat::Rgba8Unorm, Default::default());
        let ctx = egui::Context::default();
        vue::theme(&ctx);
        let mut m = Menu::new(ctx.clone());
        m.gilrs = None;
        assert!(!m.p.auto.load(std::sync::atomic::Ordering::Relaxed), "auto=0 dans menu.txt : pas de préparation pendant l'essai");
        Ecran { m, ctx, c, r, temps: 0.0, touches: Vec::new(), depose: Vec::new() }
    }

    fn image(&mut self) -> (Vec<egui::ClippedPrimitive>, f32) {
        self.temps += 1.0 / 60.0;
        for d in std::mem::take(&mut self.depose) {
            self.m.deposer(d);
        }
        let entree = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(TAILLE.0 as f32, TAILLE.1 as f32))), time: Some(self.temps), events: std::mem::take(&mut self.touches), focused: true, ..Default::default() };
        let m = &mut self.m;
        let s = self.ctx.run_ui(entree, |ui| m.image(ui));
        for (id, d) in &s.textures_delta.set {
            d.iter().for_each(|d| self.r.update_texture(&self.c.device, &self.c.queue, *id, d));
        }
        (self.ctx.tessellate(s.shapes, s.pixels_per_point), s.pixels_per_point)
    }

    /// Laisse passer des images jusqu'à ce que `f` soit vraie.
    fn attendre(&mut self, quoi: &str, f: impl Fn(&Menu) -> bool) {
        for _ in 0..3000 {
            self.image();
            if f(&self.m) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("{quoi} n'arrive pas");
    }

    fn touche(&mut self, k: Key) {
        for pressed in [true, false] {
            self.touches.push(Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE });
        }
        self.image();
    }

    fn capture(&mut self, nom: &str) {
        for _ in 0..20 {
            self.image();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        let (formes, ppp) = self.image();
        self.peindre(nom, &formes, ppp);
    }

    fn peindre(&mut self, nom: &str, formes: &[egui::ClippedPrimitive], ppp: f32) {
        let d = &self.c.device;
        let desc = egui_wgpu::ScreenDescriptor { size_in_pixels: [TAILLE.0, TAILLE.1], pixels_per_point: ppp };
        let taille = wgpu::Extent3d { width: TAILLE.0, height: TAILLE.1, depth_or_array_layers: 1 };
        let t = d.create_texture(&wgpu::TextureDescriptor { label: None, size: taille, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba8Unorm, usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC, view_formats: &[] });
        let vue = t.create_view(&Default::default());
        let b = d.create_buffer(&wgpu::BufferDescriptor { label: None, size: (TAILLE.0 * TAILLE.1 * 4) as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut e = d.create_command_encoder(&Default::default());
        self.r.update_buffers(d, &self.c.queue, &mut e, formes, &desc);
        {
            let a = wgpu::RenderPassColorAttachment { view: &vue, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store } };
            let mut p = e.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[Some(a)], ..Default::default() }).forget_lifetime();
            self.r.render(&mut p, formes, &desc);
        }
        // 1280 x 4 octets : une rangée est déjà un multiple de 256.
        e.copy_texture_to_buffer(t.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &b, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(TAILLE.0 * 4), rows_per_image: None } }, taille);
        self.c.queue.submit([e.finish()]);
        b.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        d.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let mut px = b.slice(..).get_mapped_range().unwrap().to_vec();
        px.chunks_exact_mut(4).for_each(|p| p[3] = 255);
        let f = PathBuf::from(std::env::var_os("N64_IMAGES").expect("N64_IMAGES")).join(format!("{nom}.png"));
        n64native::pack::ecrire_png(&f, TAILLE.0, TAILLE.1, &px).unwrap();
    }
}

/// Un correctif activé puis « Jouer » aussitôt, ou la page fermée pendant la vérification : jamais le dossier d'origine.
#[test]
#[ignore = "à lancer par scripts/essais/lanceur.py"]
fn attentes() {
    let avant = PathBuf::from(std::env::var_os("N64_DONNEES").expect("N64_DONNEES"));
    let r = avant.with_file_name("attentes");
    let (roms, origine, mods) = (r.join("roms"), r.join("jeux/ntse00"), r.join("mods/ntse00"));
    [&roms, &origine, &mods].iter().for_each(|d| std::fs::create_dir_all(d).unwrap());
    let mut d = vec![0u8; 64 << 20];
    d[..4].copy_from_slice(&[0x80, 0x37, 0x12, 0x40]);
    d[0x3B..0x40].copy_from_slice(b"NTSE\0");
    std::fs::write(roms.join("Essai (USA).z64"), &d).unwrap();
    std::fs::write(origine.join("etat.txt"), "pret 2").unwrap();
    std::fs::write(mods.join("m.ips"), b"PATCH\0\x60\0\0\x01\x09EOF").unwrap();
    std::fs::write(r.join("menu.txt"), format!("auto=0\nroms={}\n", roms.display())).unwrap();
    std::env::set_var("N64_DONNEES", &r);
    for retour in [false, true] {
        let mut e = Ecran::new();
        e.attendre("la bibliothèque", |m| m.lu);
        assert_eq!(e.m.jeux[0].dir, origine);
        e.touche(Key::F3);
        e.attendre("la liste", |m| !m.mods.as_ref().unwrap().noms().is_empty());
        e.touche(Key::Enter);
        if retour {
            assert!(!e.m.mods.as_ref().unwrap().libre());
            e.m.fermer_mods();
            e.m.ouvrir_disque();
            assert!(e.m.mods.is_some() && e.m.disque.is_none());
        }
        e.attendre("la vérification", |m| m.mods.as_ref().unwrap().libre());
        e.touche(Key::Escape);
        assert!(!e.m.lu && e.m.mods.is_none());
        e.touche(Key::Enter);
        // Le jeu modifié n'est pas préparé (pas de moteur dans ce programme d'essai) : rien ne démarre.
        e.attendre("la bibliothèque", |m| m.lu);
        assert!(e.m.jeux[0].dir != origine && e.m.jeux[0].correctifs == "m.ips" && !origine.join("journal.txt").exists());
        std::fs::write(mods.join("mods.txt"), "0 m.ips\n").unwrap();
    }
    std::env::set_var("N64_DONNEES", avant);
}

#[test]
#[ignore = "à lancer par scripts/essais/lanceur.py"]
fn pages() {
    let essais = PathBuf::from(std::env::var_os("N64_ESSAIS").expect("N64_ESSAIS"));
    let mut e = Ecran::new();
    e.attendre("la bibliothèque", |m| m.lu);
    e.m.sel = e.m.jeux.iter().position(|j| j.titre == "Super Mario 64" && !j.code.contains('-')).unwrap();
    let origine = e.m.jeux[e.m.sel].dir.clone();
    e.capture("01-jeux");
    e.touche(Key::F3);
    e.capture("02-mods-vide");

    // Tout ce qu'on peut déposer, dans l'ordre des noms ; puis un fichier abîmé et un correctif d'un autre jeu.
    let mut l: Vec<PathBuf> = std::fs::read_dir(&essais).unwrap().flatten().map(|x| x.path()).collect();
    l.sort();
    for f in l {
        let nom = f.file_stem().unwrap().to_string_lossy().into_owned();
        e.depose.push(f);
        e.image();
        e.attendre("l'installation", |m| m.mods.as_ref().unwrap().libre());
        let m = e.m.mods.as_ref().unwrap();
        println!("{nom} -> « {} »", m.message());
    }
    e.capture("03-mods");
    let n = e.m.mods.as_ref().unwrap().noms();
    println!("{n:?}");
    for (k, (nom, ..)) in n.iter().enumerate() {
        println!("{k} {nom}");
    }
    // Choisir au clavier : chaque mod a sa fiche.
    (0..40).for_each(|_| e.touche(Key::ArrowUp));
    for k in 0..n.len().min(5) {
        e.capture(&format!("04-fiche-{k}"));
        e.touche(Key::ArrowDown);
    }
    // Ordre, suppression refusée, suppression.
    (0..40).for_each(|_| e.touche(Key::ArrowUp));
    e.touche(Key::ArrowRight);
    let apres = e.m.mods.as_ref().unwrap().noms();
    assert_eq!((&apres[0].0, &apres[1].0), (&n[1].0, &n[0].0));
    e.touche(Key::ArrowLeft);
    assert_eq!(e.m.mods.as_ref().unwrap().noms()[0].0, n[0].0);
    e.touche(Key::Delete);
    e.capture("05-supprimer");
    e.touche(Key::Escape);
    assert_eq!(e.m.mods.as_ref().unwrap().noms().len(), n.len());

    // Le correctif actif donne un jeu à part ; le couper rend le dossier d'origine.
    let k = n.iter().position(|x| x.1 == "Correctif" && x.2).expect("un correctif actif");
    e.touche(Key::Escape);
    e.attendre("la bibliothèque", |m| m.lu && m.jeux[m.sel].dir != origine);
    e.capture("06-jeu-modifie");
    println!("dossier du jeu modifié : {}", e.m.jeux[e.m.sel].dir.display());
    e.touche(Key::F3);
    e.attendre("la liste", |m| !m.mods.as_ref().unwrap().noms().is_empty());
    (0..k).for_each(|_| e.touche(Key::ArrowDown));
    e.touche(Key::Enter);
    e.attendre("la vérification", |m| m.mods.as_ref().unwrap().libre());
    e.capture("07-coupe");
    assert!(!e.m.mods.as_ref().unwrap().noms()[k].2);

    // Catalogue (faux serveur) : liste, fiche, installation, erreurs.
    e.touche(Key::PageDown);
    e.attendre("le catalogue", |m| m.mods.as_ref().unwrap().catalogue_lu());
    e.capture("08-catalogue");
    for k in 1..=7 {
        e.touche(Key::ArrowDown);
        e.attendre("la fiche", |m| m.mods.as_ref().unwrap().catalogue_lu());
        e.capture(&format!("09-catalogue-{k}"));
        e.touche(Key::Enter);
        if k == 6 {
            e.capture("10-en-cours");
            assert!(!e.m.mods.as_ref().unwrap().libre());
            e.touche(Key::Escape);
        }
        e.attendre("l'installation", |m| m.mods.as_ref().unwrap().libre());
        println!("catalogue {k} -> « {} »", e.m.mods.as_ref().unwrap().message());
        e.capture(&format!("10-apres-{k}"));
    }
    e.touche(Key::PageUp);
    e.capture("11-installes");
    e.touche(Key::Escape);
    e.attendre("la bibliothèque", |m| m.titre_page().is_none());

    // Sans Internet : un message, les mods installés restent là.
    std::env::set_var("N64_GAMEBANANA", "http://127.0.0.1:9/");
    e.touche(Key::F3);
    e.touche(Key::PageDown);
    e.attendre("le refus", |m| m.mods.as_ref().unwrap().catalogue_lu());
    e.capture("11-hors-ligne");
    e.touche(Key::PageUp);
    e.attendre("la liste", |m| m.mods.as_ref().unwrap().noms().len() == n.len() + 2);
    e.touche(Key::Escape);

    // Espace disque.
    e.attendre("la bibliothèque", |m| m.lu);
    e.touche(Key::F3);
    e.touche(Key::F3);
    e.capture("12-disque");
    e.touche(Key::Enter);
    e.capture("13-disque-code");
    e.touche(Key::Escape);
    e.touche(Key::Delete);
    e.capture("14-disque-sauvegardes");
    e.touche(Key::Escape);

    // Dossier des mods : un refus reste affiché après la relecture ; le nouveau dossier garde les mods du jeu.
    for (vers, dit) in [(essais.join("absent"), "n'existe pas"), (essais.clone(), "")] {
        e.m.disque.as_mut().unwrap().vers = vers.to_string_lossy().into_owned();
        e.m.deplacer_mods();
        assert!(!e.m.lu);
        e.attendre("le déplacement", |m| m.lu && m.disque.as_ref().unwrap().restes().is_some());
        assert_eq!(e.m.disque.as_ref().unwrap().restes(), Some(0));
        e.capture(if dit.is_empty() { "16-deplace" } else { "15-refus" });
        let d = e.m.disque.as_ref().unwrap();
        assert!(d.message.contains(dit) && d.message.is_empty() == dit.is_empty(), "{}", d.message);
    }
    assert!(e.m.jeux[e.m.sel].mods.starts_with(essais.join("ultranative-mods")) && !n64native::mods::lister(&e.m.jeux[e.m.sel].mods).is_empty());
}

/// Menu pause d'un jeu et animations des états instantanés, image par image : N64_JEU est un dossier de jeu qui a des états.
#[test]
#[ignore = "à lancer à la main"]
fn etats() {
    use n64native::etat::{self, Suivi};
    use n64native::pause::{Cmd, Pause};
    let dir = PathBuf::from(std::env::var_os("N64_JEU").expect("N64_JEU"));
    let mut e = Ecran::new();
    let ctx = egui::Context::default();
    n64native::pause::polices(&ctx);
    let mut p = Pause::new("Le jeu".into(), dir.clone());
    let fond = etat::vignette(&dir, 1).expect("un état en place 1").unwrap();
    let mut tex = None;
    let t0 = e.temps;
    // Une image à `t` secondes ; `nom` : gardée.
    let mut voir = |p: &mut Pause, t: f64, cmd: Cmd, nom: Option<&str>| {
        let zone = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(TAILLE.0 as f32, TAILLE.1 as f32));
        let image = egui::Rect::from_center_size(zone.center(), egui::vec2(TAILLE.1 as f32 * 4.0 / 3.0, TAILLE.1 as f32));
        let s = ctx.run_ui(egui::RawInput { screen_rect: Some(zone), time: Some(t0 + t), focused: true, ..Default::default() }, |ui| {
            let c = ui.ctx().clone();
            let tex = tex.get_or_insert_with(|| c.load_texture("fond", egui::ColorImage::from_rgb([fond.l, fond.h], &fond.rvb), Default::default()));
            c.layer_painter(egui::LayerId::background()).image(tex.id(), image, egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)), egui::Color32::WHITE);
            if p.ouvert {
                p.ui(&c, cmd, false);
            }
            p.etats.animer(&c, image);
        });
        for (id, d) in &s.textures_delta.set {
            d.iter().for_each(|d| e.r.update_texture(&e.c.device, &e.c.queue, *id, d));
        }
        let formes = ctx.tessellate(s.shapes, s.pixels_per_point);
        if let Some(nom) = nom {
            e.peindre(nom, &formes, s.pixels_per_point);
        }
    };
    let rien = Cmd::default();
    let mut suite = |p: &mut Pause, nom: &str, debut: f64, cmd: Cmd, instants: &[f64]| {
        voir(p, debut, cmd, None);
        for (k, i) in instants.iter().enumerate() {
            voir(p, debut + i, rien, Some(&format!("{nom}-{k}")));
        }
    };
    p.ouvrir(true);
    suite(&mut p, "a-pause", 1.0, rien, &[0.04, 0.5]);
    suite(&mut p, "a-ligne", 2.0, Cmd { bas: true, ..rien }, &[0.3]);
    suite(&mut p, "b-sauver", 3.0, Cmd { a: true, ..rien }, &[0.1, 0.2, 0.8]);
    suite(&mut p, "b-droite", 4.0, Cmd { droite: true, ..rien }, &[0.05, 0.4]);
    suite(&mut p, "b-retour", 5.0, Cmd { b: true, ..rien }, &[0.3]);
    suite(&mut p, "c-ligne", 6.0, Cmd { bas: true, ..rien }, &[0.3]);
    suite(&mut p, "c-charger", 7.0, Cmd { a: true, ..rien }, &[0.6]);
    p.ouvrir(false);
    let image = etat::vignette(&dir, 1).unwrap();
    for (n, (nom, charge, resultat)) in [("d-sauve", false, image.clone()), ("e-charge", true, image), ("f-erreur", true, Err("État fait avec d'autres mods.".into()))].into_iter().enumerate() {
        *etat::SUIVI.lock().unwrap() = Some(Suivi { numero: n as u32 + 1, place: 1, charge, resultat });
        assert!(p.etats.anime());
        suite(&mut p, nom, 10.0 + 5.0 * n as f64, rien, &[0.02, 0.1, 0.2, 0.34, 0.45, 0.6, 1.2, 2.3]);
        suite(&mut p, nom, 14.0 + 5.0 * n as f64, rien, &[]);
        assert!(!p.etats.anime());
    }
}
