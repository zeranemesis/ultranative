//! Image du VI : affichage dans la fenêtre (avec le son et la manette), captures de contrôle (BMP, WAV).

use crate::window::{Image, SHARED};
use crate::*;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// État du mode fenêtré, propre au fil du jeu.
pub struct Live {
    audio: Option<crate::sortie::AudioOut>,
    next: Instant,
}

pub fn frame(h: &mut Host) {
    if h.frame % 60 == 0 {
        h.save.flush();
    }
    vignette(h);
    if !h.cfg.headless {
        live(h);
    }
    let codes = std::mem::take(&mut h.codes);
    codes.iter().for_each(|c| gameshark(h, c));
    h.codes = codes;
    script(h);
    // N64_ETAT="S1@600,C1@900" (essais) : sauver ou charger une place à ces images, une seule fois chacune.
    static ETATS: std::sync::OnceLock<std::sync::Mutex<Vec<(bool, usize, u64)>>> = std::sync::OnceLock::new();
    let etats = ETATS.get_or_init(|| {
        let v = std::env::var("N64_ETAT").unwrap_or_default();
        v.split(',').filter_map(|e| e.split_once('@').and_then(|(p, i)| Some((p.starts_with('C'), p.get(1..)?.parse().ok()?, i.parse().ok()?)))).collect::<Vec<_>>().into()
    });
    etats.lock().unwrap().retain(|&(charge, place, image)| {
        if image == h.frame {
            crate::etat::demander(place, charge);
        }
        image != h.frame
    });
    crate::retouches::suivre(h, false);
    crate::large::mots(h);
    suivi(h);
    if crate::cop0::detail_empreinte().is_some() {
        let m = n64rt::hash_words(h.mem.rdram.iter().copied(), n64rt::HASH0);
        eprintln!("[empreinte] {} {} {:016x} {m:016x}", h.frame, h.now(), crate::cop0::SUITE.load(Ordering::Relaxed));
    }
    // N64_SHOT=n : une capture toutes les n images ; N64_SHOT=a,b,c : captures à ces images.
    static SHOT: std::sync::OnceLock<Vec<u64>> = std::sync::OnceLock::new();
    let v = SHOT.get_or_init(|| std::env::var("N64_SHOT").unwrap_or_default().split(',').filter_map(|n| n.trim().parse().ok()).collect());
    if match v.as_slice() {
        [n] => *n > 0 && h.frame % n == 0,
        l => l.contains(&h.frame),
    } {
        shot(h);
    }
}

/// Après un arrêt voulu : la cadence repart de maintenant, sans rattraper le retard.
pub fn a_l_heure(h: &mut Host) {
    if let Some(l) = h.live.as_mut() {
        l.next = Instant::now();
    }
}

fn live(h: &mut Host) {
    if SHARED.quit.load(Ordering::Relaxed) {
        h.save.flush();
        // Pages de code lues jusqu'ici (la découverte en cours n'est pas attendue : la fenêtre se ferme).
        if let Some(j) = h.jeu.as_mut() {
            j.travailler_fin();
        }
        std::process::exit(0);
    }
    // Menu pause : le jeu s'arrête ; ce temps sert à la découverte du code récolté.
    if crate::window::OPTS.pause.load(Ordering::Relaxed) {
        while crate::window::OPTS.pause.load(Ordering::Relaxed) && !SHARED.quit.load(Ordering::Relaxed) {
            match h.jeu.as_mut() {
                Some(j) => j.travailler(Duration::from_millis(10)),
                None => std::thread::sleep(Duration::from_millis(10)),
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        a_l_heure(h);
        if SHARED.quit.load(Ordering::Relaxed) {
            return live(h);
        }
    }
    let v = SHARED.pad.load(Ordering::Relaxed);
    let p = &mut h.pif.pads[0];
    p.buttons = v as u16;
    p.x = (v >> 16) as i8;
    p.y = (v >> 24) as i8;
    let img = image(h);
    if let Some(img) = img {
        *SHARED.image.lock().unwrap() = Some((img, gamma(h)));
        if let Some(f) = SHARED.fenetre.get() {
            f.request_redraw();
        }
    }
    let l = h.live.get_or_insert_with(|| Live { audio: crate::sortie::AudioOut::open(), next: Instant::now() });
    if let Some(a) = &mut l.audio {
        a.push(&h.io.audio, h.io.audio_rate);
    }
    h.io.audio.clear();
    // Cadence de la console : une image du VI toutes les 1/50 s (PAL) ou 1/60 s (NTSC).
    let period = Duration::from_nanos(if h.pal { 20_000_000 } else { 16_683_350 });
    l.next += period;
    let next = l.next;
    // Temps libre avant l'image suivante : la découverte du code récolté avance (la compilation part en
    // arrière-plan), en gardant 2 ms de marge pour ne jamais retarder l'image.
    let now = Instant::now();
    if let Some(j) = h.jeu.as_mut() {
        if next > now + Duration::from_millis(3) {
            j.travailler(next - now - Duration::from_millis(2));
        }
    }
    let l = h.live.as_mut().unwrap();
    let now = Instant::now();
    if l.next > now {
        std::thread::sleep(l.next - now);
    } else if now - l.next > period * 4 {
        l.next = now;
    }
}

/// N64_INPUT="image+durée:BOUTONS…;…" : entrées scriptées pour les essais (ex. "300+5:START;500+60:Y80,A").
/// Boutons : A B Z START L R CU CD CL CR DU DD DL DR, stick : X<n> Y<n> ; P2 à P4 (ou J2 à J4) : manette visée (1 sinon, voir N64_MANETTES).
/// Codes GameShark appliqués à chaque image de la plage : GS=8033B2490004 (80/A0 : 8 bits, 81/A1 : 16 bits,
/// D0/D1 : la suite seulement si l'octet/le mot vaut…, D2/D3 : si différent). Sert au tour des zones.
fn script(h: &mut Host) {
    static S: std::sync::OnceLock<Vec<(u64, u64, u16, i8, i8, Vec<(u32, u16)>, usize)>> = std::sync::OnceLock::new();
    let s = S.get_or_init(|| {
        let mut v = Vec::new();
        for e in std::env::var("N64_INPUT").unwrap_or_default().split(';') {
            let Some((when, keys)) = e.split_once(':') else { continue };
            let (f, d) = when.split_once('+').unwrap_or((when, "1"));
            let (Ok(f), Ok(d)) = (f.trim().parse::<u64>(), d.trim().parse::<u64>()) else { continue };
            let (mut b, mut x, mut y) = (0u16, 0i8, 0i8);
            let mut gs = Vec::new();
            let mut m = 0;
            for k in keys.split(',').map(str::trim) {
                if let Some(c) = k.strip_prefix("GS=") {
                    let c: String = c.chars().filter(|c| c.is_ascii_hexdigit()).collect();
                    if let (Some(a), Some(v)) = (c.get(..8).and_then(|a| u32::from_str_radix(a, 16).ok()), c.get(8..12).and_then(|v| u16::from_str_radix(v, 16).ok())) {
                        gs.push((a, v));
                    }
                    continue;
                }
                b |= match k {
                    "P2" | "P3" | "P4" | "J2" | "J3" | "J4" => {
                        m = (k.as_bytes()[1] - b'1') as usize;
                        0
                    }
                    "A" => pif::A,
                    "B" => pif::B,
                    "Z" => pif::Z,
                    "START" => pif::START,
                    "L" => pif::L,
                    "R" => pif::R,
                    "CU" => pif::CU,
                    "CD" => pif::CD,
                    "CL" => pif::CL,
                    "CR" => pif::CR,
                    "DU" => pif::DU,
                    "DD" => pif::DD,
                    "DL" => pif::DL,
                    "DR" => pif::DR,
                    _ => {
                        if let Some(n) = k.strip_prefix('X').and_then(|n| n.parse().ok()) {
                            x = n;
                        } else if let Some(n) = k.strip_prefix('Y').and_then(|n| n.parse().ok()) {
                            y = n;
                        }
                        0
                    }
                };
            }
            v.push((f, d, b, x, y, gs, m));
        }
        v
    });
    if s.is_empty() {
        return;
    }
    if h.cfg.headless {
        for (i, p) in h.pif.pads.iter_mut().enumerate() {
            *p = crate::pif::Pad { connected: i == 0 || p.connected, ..Default::default() };
        }
    }
    for (f, d, b, x, y, gs, m) in s {
        let (f, d, b, x, y) = (*f, *d, *b, *x, *y);
        if (f..f + d).contains(&h.frame) {
            gameshark(h, gs);
        }
        let p = &mut h.pif.pads[*m];
        if (f..f + d).contains(&h.frame) {
            p.buttons |= b;
            if x != 0 {
                p.x = x;
            }
            if y != 0 {
                p.y = y;
            }
        }
    }
}

/// N64_SUIVI=adresse,adresse>décalage>décalage… : ces mots à chaque image (chaque > suit le pointeur), pour les essais.
fn suivi(h: &Host) {
    static S: std::sync::OnceLock<Vec<Vec<u32>>> = std::sync::OnceLock::new();
    let s = S.get_or_init(|| {
        let v = std::env::var("N64_SUIVI").unwrap_or_default();
        v.split(',').map(|e| e.split('>').filter_map(|n| u32::from_str_radix(n, 16).ok()).collect()).filter(|e: &Vec<u32>| !e.is_empty()).collect()
    });
    if !s.is_empty() {
        let lire = |a: u32| if a & 0x1FFF_FFFF < 0x80_0000 { h.mem.r32(a & 0x1FFF_FFFC) } else { 0 };
        let v: Vec<_> = s.iter().map(|e| format!("{:08x}", lire(e[1..].iter().fold(e[0], |a, o| lire(a).wrapping_add(*o))))).collect();
        eprintln!("[suivi] {} {}", h.frame, v.join(" "));
    }
}

/// Lignes GameShark d'un code. Une condition fausse saute la ligne suivante, et celles des conditions qui la suivent.
fn gameshark(h: &mut Host, codes: &[(u32, u16)]) {
    let mut sauter = false;
    // Un code peut changer des instructions du jeu : celles de ce banc sont alors reconnues à nouveau.
    let ecrire = |h: &mut Host, p: u32, v: u8| {
        if h.mem.r8(p) != v {
            h.mem.w8(p, v);
            crate::cop0::touche(h, p, 1);
        }
    };
    for &(a, v) in codes {
        if if a >> 28 == 0xD { sauter } else { std::mem::take(&mut sauter) } {
            continue;
        }
        let p = a & 0x00FF_FFFF;
        let lit16 = |h: &Host| h.mem.r16(p & !1);
        match a >> 24 {
            0x80 | 0xA0 => ecrire(h, p, v as u8),
            0x81 | 0xA1 => {
                ecrire(h, p & !1, (v >> 8) as u8);
                ecrire(h, (p & !1) + 1, v as u8);
            }
            0xD0 => sauter = h.mem.r8(p) != v as u8,
            0xD1 => sauter = lit16(h) != v,
            0xD2 => sauter = h.mem.r8(p) == v as u8,
            0xD3 => sauter = lit16(h) == v,
            _ => {}
        }
    }
}

/// Adresse, largeur, hauteur et profondeur (2 : 16 bits, 3 : 32 bits) de l'image lue par le VI.
fn vi_geom(h: &Host) -> Option<(u32, u32, u32, u32)> {
    let bpp = h.io.vi[0] & 3;
    let origin = h.io.vi[1] & 0xFF_FFFF;
    let width = (h.io.vi[2] & 0xFFF).max(1);
    if bpp < 2 || origin == 0 {
        return None;
    }
    let yscale = h.io.vi[13] & 0xFFF;
    let vstart = h.io.vi[10];
    let lines = (((vstart & 0x3FF) as i32 - ((vstart >> 16) & 0x3FF) as i32).unsigned_abs() / 2).max(1);
    let height = (lines * yscale) >> 10;
    // Entrelacé (bit 6) avec un pas de deux lignes : chaque trame montre une ligne sur deux d'une image deux fois plus
    // haute (menus de Rogue Squadron, 512 x 448).
    let vus = ((h.io.vi[9] & 0x3FF).saturating_sub(h.io.vi[9] >> 16 & 0x3FF) * (h.io.vi[12] & 0xFFF)) >> 10;
    let (width, height) = if h.io.vi[0] & 0x40 != 0 && vus != 0 && width >= 2 * vus { (width / 2, height * 2) } else { (width, height) };
    Some((origin, width, height.clamp(1, 576), bpp))
}

/// Points visibles d'une ligne de `width` : l'échelle du VI peut n'en montrer que le début (résolution « High » de Vigilante 8,
/// 480 points sur 640). Les écarts de quelques points, réglages de centrage, sont ignorés.
/// shortcut: une telle image reste en 4:3 en écran large, à étendre si d'autres jeux que Vigilante 8 s'en servent.
fn visible(h: &Host, width: u32) -> u32 {
    let n = 640 * (h.io.vi[12] & 0xFFF) >> 10;
    if n > 0 && n * 10 < width * 9 { n } else { width }
}

/// Largeur affichée nulle (osViBlack) : l'écran reste noir, quoi que contienne l'image.
fn eteint(h: &Host) -> bool {
    h.io.vi[9] == 0
}

/// Correction gamma du VI (VI_STATUS, bit 3) : la sortie vaut 2·√(64·c) pour chaque composante.
fn gamma(h: &Host) -> bool {
    h.io.vi[0] & 8 != 0
}

fn rdram_rgb(h: &Host, origin: u32, width: u32, height: u32, bpp: u32) -> Vec<[u8; 3]> {
    let mut v = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        for x in 0..width {
            v.push(if bpp == 2 {
                let w = h.mem.r16(origin + (y * width + x) * 2);
                [(((w >> 11) & 31) << 3) as u8, (((w >> 6) & 31) << 3) as u8, (((w >> 1) & 31) << 3) as u8]
            } else {
                let w = h.mem.r32(origin + (y * width + x) * 4);
                [(w >> 24) as u8, (w >> 16) as u8, (w >> 8) as u8]
            });
        }
    }
    v
}

/// L'image à afficher : la cible du rendu GPU qui contient l'adresse du VI, sinon la RDRAM.
fn image(h: &Host) -> Option<Image> {
    let (origin, width, height, bpp) = vi_geom(h)?;
    if eteint(h) {
        return Some(Image::Cpu([0, 0, 0, 255].repeat((width * height) as usize), width, height));
    }
    if let Some(r) = &h.renderer {
        if let Some((a, w)) = r.target_for(origin, width, bpp) {
            let t = &r.targets[&(a, w)];
            let s = t.s;
            let y0 = (origin - a) / (w * if bpp == 2 { 2 } else { 4 });
            let large = t.w > w * s;
            let vus = visible(h, width);
            if vus < width {
                return Some(Image::Gpu(t.color.clone(), [t.w.saturating_sub(w * s) / 2, y0 * s], vus * s, height * s, false));
            }
            let iw = if large { t.w } else { width * s };
            return Some(Image::Gpu(t.color.clone(), [0, y0 * s], iw, height * s, large));
        }
    }
    let rgb = rdram_rgb(h, origin, width, height, bpp);
    let vus = visible(h, width);
    let rgb: Vec<_> = rgb.chunks(width as usize).flat_map(|l| &l[..vus as usize]).collect();
    Some(Image::Cpu(rgb.iter().flat_map(|p| [p[0], p[1], p[2], 255]).collect(), vus, height))
}

/// N64_VIDAGE=fichier : copie de la RDRAM à la fin ou à un arrêt (diagnostic : désassembler le code chargé).
pub fn vidage(h: &Host) {
    if let Ok(p) = std::env::var("N64_VIDAGE") {
        let _ = std::fs::write(p, (0..h.mem.rdram.len() as u32).flat_map(|k| h.mem.r32(k * 4).to_be_bytes()).collect::<Vec<u8>>());
    }
}

pub fn finish(h: &mut Host) {
    h.save.flush();
    // N64_FILS=adresse de __osActiveQueue : état des fils libultra à la fin (diagnostic des blocages).
    if std::env::var_os("N64_FILS").is_some() {
        eprintln!("[mi] intr {:02x} masque {:02x} status {:08x} cause {:08x} compare {:08x}", h.mi_intr, h.mi_mask, h.cop0.reg[12] as u32, h.cop0.reg[13] as u32, h.cop0.reg[11] as u32);
    }
    // N64_FILS=auto : __osActiveQueue retrouvé par le gestionnaire d'exceptions du jeu (0x80000180 →
    // « lui k0 ; addiu k0 ; jr k0 », puis la première lecture « lui k0 ; lw k0 » = __osRunningThread).
    let auto = || {
        let r = |a: u32| h.mem.r32(a & 0x1FFF_FFFF);
        let (a, b) = (r(0x8000_0180), r(0x8000_0184));
        if a >> 16 != 0x3c1a || b >> 16 != 0x275a {
            return None;
        }
        let t = (a << 16).wrapping_add(b as i16 as i32 as u32);
        (0..60).map(|k| t + 4 * k).find(|&p| r(p) >> 16 == 0x3c1a && r(p + 4) >> 16 == 0x8f5a).map(|p| (r(p) << 16).wrapping_add(r(p + 4) as i16 as i32 as u32) - 4)
    };
    let fils = match std::env::var("N64_FILS").ok() {
        Some(v) if v == "auto" => auto(),
        Some(v) => u32::from_str_radix(&v, 16).ok(),
        None => None,
    };
    if let Some(q) = fils {
        eprintln!("[fil] __osActiveQueue {q:08x}");
        let r = |a: u32| h.mem.r32(a & 0x1FFF_FFFF);
        let mut t = r(q);
        for _ in 0..16 {
            if t == 0 || t == 0xFFFF_FFFF || t & 0x8000_0000 == 0 {
                break;
            }
            let file = r(t + 8);
            eprintln!(
                "[fil] {t:08x} id {} prio {} état {} file {file:08x} [{:08x} {:08x} {:08x} {:08x} {:08x} {:08x}] pc {:08x} ra {:08x} sp {:08x}",
                r(t + 0x14), r(t + 4) as i32, r(t + 0x10) >> 16, r(file.wrapping_sub(4)), r(file), r(file + 4), r(file + 8), r(file + 0xC), r(file + 0x10),
                r(t + 0x11C), r(t + 0x104), r(t + 0xF4)
            );
            let sp = r(t + 0xF4);
            eprintln!("      pile {:08x?}", (0..24).map(|k| r(sp + 4 * k)).collect::<Vec<_>>());
            t = r(t + 0xC);
        }
    }
    vidage(h);
    // N64_LISTE=adresse d'un pointeur de liste chaînée (ex. __osTimerList) : ses 12 premiers maillons (8 mots).
    if let Some(q) = std::env::var("N64_LISTE").ok().and_then(|v| u32::from_str_radix(&v, 16).ok()) {
        let r = |a: u32| h.mem.r32(a & 0x1FFF_FFFF);
        let mut t = r(q);
        for _ in 0..12 {
            eprintln!("[liste] {t:08x} : {:08x?}", (0..8).map(|k| r(t + 4 * k)).collect::<Vec<_>>());
            t = r(t);
            if t & 0x8000_0000 == 0 {
                break;
            }
        }
    }
    if let Some(j) = h.jeu.as_mut() {
        j.terminer();
    }
    eprintln!("[gfx] microcode {:?}, {} tâches RSP, {} graphiques, {} triangles, {} rectangles", h.gfx.ucode, h.rsp.tasks, h.gfx.tasks, h.gfx.tris, h.gfx.rects);
    let m = |t: u64| t as f64 / 1e6 / h.frame.max(1) as f64;
    let tot = m(crate::cycles() - h.debut);
    let [g, a, e] = h.temps.map(m);
    eprintln!("[temps] millions de cycles par image : {tot:.2}, dont code du jeu {:.2}, listes graphiques {:.2}, envoi GPU {e:.2}, son {a:.2}", tot - g - a, g - e);
    if std::env::var_os("N64_EXPLORATION").is_none() {
        shot(h);
        wav(h);
    }
}

/// Son produit par l'AI pendant la partie (contrôle sans fenêtre).
fn wav(h: &Host) {
    let s = &h.io.audio;
    if s.is_empty() {
        return;
    }
    let rate = h.io.audio_rate.max(1);
    let n = (s.len() * 2) as u32;
    let mut f = Vec::with_capacity(44 + n as usize);
    f.extend_from_slice(b"RIFF");
    f.extend_from_slice(&(36 + n).to_le_bytes());
    f.extend_from_slice(b"WAVEfmt ");
    for v in [16u32, 0x0002_0001, rate, rate * 4, 0x0010_0004] {
        f.extend_from_slice(&v.to_le_bytes());
    }
    f.extend_from_slice(b"data");
    f.extend_from_slice(&n.to_le_bytes());
    for v in s {
        f.extend_from_slice(&v.to_le_bytes());
    }
    let d = h.cfg.dir.join("captures");
    let _ = std::fs::create_dir_all(&d);
    let _ = std::fs::write(d.join("son.wav"), f);
    eprintln!("[audio] {} tâches, {:.1} s de son à {} Hz", h.audio.tasks, s.len() as f64 / 2.0 / rate as f64, rate);
}

/// Vignette du lanceur : 320×240 en RGB 5-6-5 (petit-boutiste), sans en-tête.
pub const VIGNETTE: (usize, usize) = (320, 240);

/// Exploration (N64_VIGNETTE=1) : le rendu n'est allumé que quelques images avant chaque prise, et la plus riche
/// des prises (couleurs différentes, peu de noir) devient l'image du jeu dans le lanceur.
fn vignette(h: &mut Host) {
    static ACTIF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ACTIF.get_or_init(|| std::env::var_os("N64_VIGNETTE").is_some()) {
        return;
    }
    static MIEUX: AtomicU64 = AtomicU64::new(0);
    const AVANT: u64 = 24;
    const PAS: u64 = 300;
    let k = h.frame % PAS;
    if h.frame < PAS {
        return;
    }
    if k == PAS - AVANT {
        h.no_gpu = false;
    }
    if k != 0 || h.no_gpu {
        return;
    }
    h.no_gpu = true;
    // Seulement une image dessinée par le jeu : la mémoire seule peut ne contenir que du bruit.
    if !vi_geom(h).is_some_and(|(o, w, _, b)| h.renderer.as_ref().is_some_and(|r| r.target_for(o, w, b).is_some())) {
        return;
    }
    let Some((w, hh, rgb)) = image_rgb(h) else { return };
    let (vw, vh) = VIGNETTE;
    let (l, hh) = (w as usize, hh as usize);
    // Bords noirs (cachés par le cadre d'un téléviseur) : enlevés s'ils sont fins.
    let clair = |p: &[u8; 3]| p.iter().any(|&c| c > 24);
    let cols = (0..l).filter(|&x| (0..hh).any(|y| clair(&rgb[y * l + x])));
    let rangs = (0..hh).filter(|&y| rgb[y * l..(y + 1) * l].iter().any(clair));
    let bornes = |mut i: Box<dyn Iterator<Item = usize> + '_>, n: usize| {
        let a = i.next().unwrap_or(0);
        let b = i.last().unwrap_or(n - 1) + 1;
        if (b - a) * 4 >= n * 3 { (a, b - a) } else { (0, n) }
    };
    let ((ox, w), (oy, hh)) = (bornes(Box::new(cols), l), bornes(Box::new(rangs), hh));
    if w < vw / 2 || hh < vh / 2 {
        return;
    }
    let mut couleurs = std::collections::HashSet::new();
    let (mut clairs, mut out) = (0u64, Vec::with_capacity(vw * vh * 2));
    for y in 0..vh {
        for x in 0..vw {
            // Moyenne des pixels rendus que couvre celui de la vignette.
            let (x0, y0) = (ox + x * w / vw, oy + y * hh / vh);
            let (x1, y1) = ((ox + (x + 1) * w / vw).max(x0 + 1), (oy + (y + 1) * hh / vh).max(y0 + 1));
            let mut s = [0usize; 3];
            for p in (y0..y1).flat_map(|b| rgb[b * l + x0..b * l + x1].iter()) {
                (0..3).for_each(|c| s[c] += p[c] as usize);
            }
            let [r, g, b] = s.map(|v| v / ((x1 - x0) * (y1 - y0)));
            clairs += (r + g + b > 60) as u64;
            couleurs.insert((r >> 4, g >> 4, b >> 4));
            out.extend_from_slice(&((r >> 3 << 11 | g >> 2 << 5 | b >> 3) as u16).to_le_bytes());
        }
    }
    let note = couleurs.len() as u64 * clairs;
    if note > MIEUX.fetch_max(note, Ordering::Relaxed) {
        let _ = std::fs::write(h.cfg.dir.join("vignette.bin"), out);
    }
}

/// Image du VI en RVB (rendu GPU à l'échelle s'il existe) : largeur, hauteur, pixels.
fn image_rgb(h: &Host) -> Option<(u32, u32, Vec<[u8; 3]>)> {
    let (origin, width, height, bpp) = vi_geom(h)?;
    let l = width;
    let gpu = h.renderer.as_ref().and_then(|r| r.target_for(origin, width, bpp).and_then(|(a, w)| r.read(a, w, height + 1)));
    let (width, height, rgb): (u32, u32, Vec<[u8; 3]>) = match gpu {
        Some((w, hh, rgba)) => (w, hh, rgba.chunks(4).map(|p| [p[0], p[1], p[2]]).collect()),
        None => (width, height, rdram_rgb(h, origin, width, height, bpp)),
    };
    let vus = visible(h, l);
    let (width, rgb) = if vus < l {
        // L'image de la carte est à l'échelle du rendu, et centrée dans une cible élargie en 16:9.
        let k = if crate::retouches::large() { crate::render::LARGE } else { 1.0 };
        let s = (width as f32 / (l as f32 * k)).round().max(1.0) as u32;
        let (x0, n) = ((width.saturating_sub(l * s) / 2) as usize, (vus * s) as usize);
        (n as u32, rgb.chunks(width as usize).flat_map(|r| &r[x0..x0 + n]).copied().collect())
    } else {
        (width, rgb)
    };
    let rgb = match () {
        _ if eteint(h) => vec![[0; 3]; rgb.len()],
        _ if gamma(h) => rgb.iter().map(|p| p.map(|c| (c as u32 * 64).isqrt() as u8 * 2)).collect(),
        _ => rgb,
    };
    Some((width, height, rgb))
}

/// Image du VI réduite à 320 points de large au plus, pour un état instantané.
pub fn miniature(h: &Host) -> Option<(usize, usize, Vec<u8>)> {
    let (w, hh, rgb) = image_rgb(h)?;
    let (w, hh) = (w as usize, hh as usize);
    // Toujours vue en 4:3 ou en 16:9, quelle que soit la définition du jeu.
    let vh = 180;
    let vw = if crate::retouches::large() && w * 3 > hh * 4 + hh / 2 { 320 } else { 240 };
    let mut o = Vec::with_capacity(vw * vh * 3);
    for y in 0..vh {
        for x in 0..vw {
            let (x0, y0) = (x * w / vw, y * hh / vh);
            let (x1, y1) = (((x + 1) * w / vw).max(x0 + 1), ((y + 1) * hh / vh).max(y0 + 1));
            let n = (x1 - x0) * (y1 - y0);
            let s = (y0..y1).flat_map(|y| &rgb[y * w + x0..y * w + x1]).fold([0usize; 3], |s, p| [0, 1, 2].map(|k| s[k] + p[k] as usize));
            o.extend(s.map(|v| (v / n) as u8));
        }
    }
    Some((vw, vh, o))
}

/// Écrit l'image du VI en BMP dans le dossier du jeu.
pub fn shot(h: &mut Host) {
    let Some((origin, width, height, _)) = vi_geom(h) else { return };
    if h.cfg.log {
        let t: Vec<_> = h.renderer.as_ref().map(|r| r.targets.keys().map(|(a, w)| format!("{a:x}/{w}")).collect()).unwrap_or_default();
        eprintln!("[vi] origine {origin:x} largeur {width} hauteur {height} état {:x} ; cibles {t:?}", h.io.vi[0]);
    }
    let Some((width, height, rgb)) = image_rgb(h) else { return };
    let mut px = Vec::with_capacity((width * height * 3 + height * 3) as usize);
    for y in (0..height).rev() {
        for p in &rgb[(y * width) as usize..((y + 1) * width) as usize] {
            px.extend_from_slice(&[p[2], p[1], p[0]]);
        }
        while px.len() % 4 != 0 {
            px.push(0);
        }
    }
    let mut f = Vec::new();
    let size = 54 + px.len() as u32;
    f.extend_from_slice(b"BM");
    f.extend_from_slice(&size.to_le_bytes());
    f.extend_from_slice(&[0; 4]);
    f.extend_from_slice(&54u32.to_le_bytes());
    f.extend_from_slice(&40u32.to_le_bytes());
    f.extend_from_slice(&(width as i32).to_le_bytes());
    f.extend_from_slice(&(height as i32).to_le_bytes());
    f.extend_from_slice(&1u16.to_le_bytes());
    f.extend_from_slice(&24u16.to_le_bytes());
    f.extend_from_slice(&[0; 24]);
    f.extend_from_slice(&px);
    let d = h.cfg.dir.join("captures");
    let _ = std::fs::create_dir_all(&d);
    let _ = std::fs::write(d.join(format!("{:06}.bmp", h.frame)), f);
}
