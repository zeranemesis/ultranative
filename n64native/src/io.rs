//! Interfaces vidéo (VI), audio (AI), cartouche (PI), série (SI) et MI.

use crate::*;
use std::collections::VecDeque;

/// Horloge du processeur (cycles par seconde, une instruction comptée pour un cycle).
pub const CPU_HZ: u64 = 93_750_000;

pub struct Io {
    pub vi: [u32; 14],
    pub vi_period: u64,
    pub vi_next: u64,
    pub vi_lines: u32,
    pub vi_clock: u64,

    pub ai_dram: u32,
    pub ai_dacrate: u32,
    pub ai_bitrate: u32,
    pub ai_control: u32,
    /// Tampons en cours : (adresse, longueur).
    pub ai_fifo: VecDeque<(u32, u32)>,
    pub ai_next: u64,
    /// Fin du dessin RDP de la dernière tâche graphique (interruption DP).
    pub dp_next: u64,
    /// Fin de la tâche graphique côté RSP.
    pub sp_next: u64,
    /// Fin de dessin en attente d'un RDP gelé (DP_STATUS freeze) : signalée au dégel.
    pub dp_gele: bool,
    /// Échantillons stéréo 16 bits produits (le frontal les consomme).
    pub audio: Vec<i16>,
    pub audio_rate: u32,

    pub pi_dram: u32,
    pub pi_cart: u32,
    pub pi_status: u32,
    /// Domaines 1 et 2 : latence, impulsion, taille de page, relâche.
    pub pi_dom: [u32; 8],
    /// Fin du transfert PI, SI en cours.
    pub pi_next: u64,
    pub si_next: u64,

    pub si_dram: u32,
    pub si_status: u32,
}

impl Io {
    pub fn new(pal: bool) -> Io {
        let hz = if pal { 50 } else { 60 };
        Io {
            // Ligne de l'interruption : 0x3FF au démarrage, donc hors de l'image.
            vi: { let mut v = [0; 14]; v[3] = 0x3FF; v },
            vi_period: CPU_HZ / hz,
            vi_next: 0,
            vi_lines: if pal { 625 } else { 525 },
            vi_clock: if pal { 49_656_530 } else { 48_681_812 },
            ai_dram: 0,
            ai_dacrate: 0,
            ai_bitrate: 0,
            ai_control: 0,
            ai_fifo: VecDeque::new(),
            ai_next: u64::MAX,
            dp_next: u64::MAX,
            sp_next: u64::MAX,
            dp_gele: false,
            audio: Vec::new(),
            audio_rate: 32000,
            pi_dram: 0,
            pi_cart: 0,
            pi_status: 0,
            pi_dom: [0; 8],
            pi_next: u64::MAX,
            si_next: u64::MAX,
            si_dram: 0,
            si_status: 0,
        }
    }
}

impl crate::etat::Etat for Io {
    fn passer(&mut self, f: &mut crate::etat::Flux) {
        crate::champs!(f, self.vi, self.vi_next, self.ai_dram, self.ai_dacrate, self.ai_bitrate, self.ai_control, self.ai_next, self.dp_next, self.sp_next, self.dp_gele);
        let mut fifo = Vec::from(std::mem::take(&mut self.ai_fifo));
        crate::champs!(f, fifo, self.audio_rate, self.pi_dram, self.pi_cart, self.pi_status, self.pi_dom, self.pi_next, self.si_next, self.si_dram, self.si_status);
        self.ai_fifo = fifo.into();
    }
}

pub fn schedule_first(h: &mut Host) {
    h.io.vi_next = h.io.vi_period;
    h.base = 0;
    h.budget = 1000;
    h.cpu.cycles = 1000;
}

pub fn next_event(h: &Host) -> u64 {
    h.io.vi_next.min(h.io.ai_next).min(h.io.dp_next).min(h.io.sp_next).min(h.io.pi_next).min(h.io.si_next)
}

pub fn events(h: &mut Host, now: u64) {
    while now >= h.io.vi_next {
        h.io.vi_next += h.io.vi_period;
        vi_frame(h);
    }
    while now >= h.io.ai_next {
        ai_done(h, now);
    }
    if now >= h.io.sp_next {
        h.io.sp_next = u64::MAX;
        crate::rsp::suite(h);
    }
    if now >= h.io.pi_next {
        h.io.pi_next = u64::MAX;
        pi_done(h);
    }
    if now >= h.io.si_next {
        h.io.si_next = u64::MAX;
        si_done(h);
    }
    if now >= h.io.dp_next {
        h.io.dp_next = u64::MAX;
        h.raise(MI_DP);
    }
}

// ---------------------------------------------------------------- VI

fn vi_frame(h: &mut Host) {
    h.frame += 1;
    if vi_en_marche(h) {
        h.raise(MI_VI);
    }
    crate::video::frame(h);
    crate::prechauffe(h);
    // Mesure des arrêts : temps réel de chaque image (sans fenêtre, le jeu tourne sans attente).
    if std::env::var_os("N64_SACCADES").is_some() {
        thread_local!(static AV: std::cell::Cell<Option<(std::time::Instant, u64)>> = const { std::cell::Cell::new(None) });
        let (t, cy) = (std::time::Instant::now(), crate::cycles());
        if let Some((p, avant)) = AV.with(|c| c.replace(Some((t, cy)))) {
            // Temps réel, puis millions de cycles du seul fil du jeu (ne dépend presque pas de la charge de la machine).
            eprintln!("[img] {} {:.2} {:.2}", h.frame, (t - p).as_secs_f64() * 1000.0, (cy - avant) as f64 / 1e6);
        }
    }
    if h.frame % 120 == 0 && std::env::var_os("N64_EXPLORATION").is_some() {
        eprintln!("[avance] {}", h.frame);
    }
    if h.cfg.frames != 0 && h.frame >= h.cfg.frames {
        crate::video::finish(h);
        eprintln!("FIN {} images", h.frame);
        // Exploration : un jeu qui n'a rien dessiné n'est pas prêt (microcode inconnu, démarrage bloqué), ni
        // un jeu figé après quelques images (moins d'une liste d'affichage pour 20 images).
        if std::env::var_os("N64_EXPLORATION").is_some() && ((h.gfx.tris == 0 && h.gfx.rects == 0) || h.gfx.tasks * 20 < h.frame) {
            eprintln!("rien dessiné ou figé (microcode {:?}, {} tâches RSP, {} listes en {} images)", h.gfx.ucode, h.rsp.tasks, h.gfx.tasks, h.frame);
            std::process::exit(5);
        }
        std::process::exit(0);
    }
}

pub fn vi_read(h: &mut Host, _c: &mut Cpu, p: u32) -> u32 {
    let i = ((p & 0x3F) >> 2) as usize;
    if i == 4 {
        // Ligne courante (demi-lignes), comptée depuis l'interruption, qui tombe à la ligne VI_INTR (2 chez libultra) et
        // non à 0 : Pokémon Puzzle League attend la ligne 0, passée juste avant.
        n64rt::heure_lue();
        if !vi_en_marche(h) {
            return 0;
        }
        let start = h.io.vi_next - h.io.vi_period;
        let pos = h.now().saturating_sub(start) * h.io.vi_lines as u64 / h.io.vi_period;
        return (h.io.vi[3] + pos as u32) % h.io.vi_lines & !1;
    }
    h.io.vi.get(i).copied().unwrap_or(0)
}

/// Balayage lancé : le jeu a donné la hauteur de l'image (VI_V_SYNC) et une ligne d'interruption qu'elle contient.
fn vi_en_marche(h: &Host) -> bool {
    h.io.vi[6] != 0 && h.io.vi[3] < h.io.vi_lines
}

pub fn vi_write(h: &mut Host, _c: &mut Cpu, p: u32, v: u32) {
    let i = ((p & 0x3F) >> 2) as usize;
    if i == 4 {
        h.lower(MI_VI);
    } else if i < 14 {
        let marche = vi_en_marche(h);
        h.io.vi[i] = v;
        // Le balayage part de là. shortcut: sa position de départ sur la console est inconnue ; un quart d'image laisse aux jeux le
        // temps de créer leurs fils (FIFA 64 : plus de 6000 cycles) et arrive avant leur premier dessin (Xena : moins de 650000).
        if !marche && vi_en_marche(h) {
            h.io.vi_next = h.now() + h.io.vi_period / 4;
            h.avancer(h.io.vi_next);
        }
    }
}

// ---------------------------------------------------------------- AI

fn ai_cycles(h: &Host, len: u32) -> u64 {
    let freq = (h.io.vi_clock / (h.io.ai_dacrate as u64 + 1)).max(4000);
    (len as u64 / 4) * CPU_HZ / freq
}

fn ai_done(h: &mut Host, now: u64) {
    if let Some((addr, len)) = h.io.ai_fifo.pop_front() {
        // Les échantillons sont envoyés au moment où le tampon est joué.
        h.io.audio_rate = (h.io.vi_clock / (h.io.ai_dacrate as u64 + 1)) as u32;
        for k in 0..len / 4 {
            let w = h.mem.r32(addr + k * 4);
            h.io.audio.push((w >> 16) as i16);
            h.io.audio.push(w as i16);
        }
        h.raise(MI_AI);
    }
    h.io.ai_next = match h.io.ai_fifo.front() {
        Some(&(_, len)) => now + ai_cycles(h, len),
        None => u64::MAX,
    };
}

pub fn ai_read(h: &mut Host, _c: &mut Cpu, p: u32) -> u32 {
    match p & 0x1F {
        0x04 => {
            // Reste à jouer du tampon courant.
            n64rt::heure_lue();
            match h.io.ai_fifo.front() {
                Some(&(_, len)) => {
                    let total = ai_cycles(h, len).max(1);
                    let left = h.io.ai_next.saturating_sub(h.now()).min(total);
                    ((len as u64 * left / total) as u32) & !7
                }
                None => 0,
            }
        }
        0x0C => {
            let n = h.io.ai_fifo.len();
            ((n >= 2) as u32) << 31 | ((n >= 1) as u32) << 30 | 0x0110_0000
        }
        _ => 0,
    }
}

pub fn ai_write(h: &mut Host, _c: &mut Cpu, p: u32, v: u32) {
    match p & 0x1F {
        0x00 => h.io.ai_dram = v & 0xFF_FFF8,
        0x04 => {
            let len = v & 0x3_FFF8;
            if len != 0 && h.io.ai_fifo.len() < 2 {
                h.io.ai_fifo.push_back((h.io.ai_dram, len));
                if h.io.ai_fifo.len() == 1 {
                    h.io.ai_next = h.now() + ai_cycles(h, len);
                    h.avancer(h.io.ai_next);
                    h.force_event();
                }
            }
        }
        0x08 => h.io.ai_control = v & 1,
        0x0C => h.lower(MI_AI),
        0x10 => h.io.ai_dacrate = v & 0x3FFF,
        0x14 => h.io.ai_bitrate = v & 0xF,
        _ => {}
    }
}

// ---------------------------------------------------------------- PI

pub fn pi_read(h: &mut Host, p: u32) -> u32 {
    match p & 0x3F {
        0x00 => h.io.pi_dram,
        0x04 => h.io.pi_cart,
        0x10 => h.io.pi_status,
        o @ 0x14..=0x30 => h.io.pi_dom[((o - 0x14) >> 2) as usize & 7],
        _ => 0,
    }
}

pub fn pi_write(h: &mut Host, _c: &mut Cpu, p: u32, v: u32) {
    match p & 0x3F {
        0x00 => h.io.pi_dram = v & 0xFF_FFFE,
        0x04 => h.io.pi_cart = v & !1,
        0x08 => {
            // RDRAM → cartouche (sauvegardes).
            let len = (v & 0xFF_FFFF) + 1;
            let (dram, cart) = (h.io.pi_dram, h.io.pi_cart);
            let data: Vec<u8> = (0..len).map(|k| h.mem.r8(dram + k)).collect();
            crate::save::dma_write(h, cart, &data);
            pi_transfert(h, cart, len);
        }
        0x0C => {
            // Cartouche → RDRAM.
            let len = (v & 0xFF_FFFF) + 1;
            let (dram, cart) = (h.io.pi_dram, h.io.pi_cart);
            if (0x1000_0000..0x1FC0_0000).contains(&cart) {
                let o = cart - 0x1000_0000;
                if dram & 3 == 0 && o & 3 == 0 {
                    for k in 0..(len + 3) / 4 {
                        let w = h.mem.rom.get(((o >> 2) + k) as usize).copied().unwrap_or(0);
                        if k * 4 + 4 <= len {
                            h.mem.w32(dram + k * 4, w);
                        } else {
                            for b in k * 4..len {
                                let x = h.mem.rom8(o + b);
                                h.mem.w8(dram + b, x);
                            }
                        }
                    }
                } else {
                    for k in 0..len {
                        let x = h.mem.rom8(o + k);
                        h.mem.w8(dram + k, x);
                    }
                }
            } else {
                let data = crate::save::dma_read(h, cart, len);
                for (k, x) in data.into_iter().enumerate() {
                    h.mem.w8(dram + k as u32, x);
                }
            }
            crate::cop0::touche(h, dram, len);
            if h.cfg.log {
                eprintln!("[pi] {cart:08x} → {dram:08x} ({len:#x}) @{}", h.now());
            }
            h.io.pi_dram = dram + len;
            h.io.pi_cart = cart + len;
            pi_transfert(h, cart, len);
        }
        0x10 => {
            // Bit 0 : remise à zéro du contrôleur, le transfert en cours est abandonné.
            if v & 1 != 0 {
                h.io.pi_next = u64::MAX;
                h.io.pi_status &= !3;
            }
            if v & 2 != 0 {
                h.lower(MI_PI);
                h.io.pi_status &= !8;
            }
        }
        o @ 0x14..=0x30 => h.io.pi_dom[((o - 0x14) >> 2) as usize & 7] = v & 0xFF,
        _ => {}
    }
}

/// Durée d'un transfert avec la cartouche, d'après les réglages de son domaine : par page de 2^(PGS+2) octets, l'envoi
/// de l'adresse et la latence ; par mot de 16 bits, impulsion et relâche. En cycles du processeur (1,5 par cycle du RCP).
fn pi_transfert(h: &mut Host, cart: u32, len: u32) {
    let dom2 = matches!(cart >> 24, 0x05 | 0x08..=0x0F);
    let [lat, pwd, pgs, rls] = [0, 1, 2, 3].map(|k| h.io.pi_dom[k + if dom2 { 4 } else { 0 }] as u64);
    let len = len as u64;
    let pages = len.div_ceil(1 << (pgs.min(15) + 2));
    let rcp = pages * (14 + lat + 1) + len.div_ceil(2) * (pwd + 1 + rls + 1);
    h.io.pi_status = 1;
    h.io.pi_next = h.now() + rcp * 3 / 2;
    h.avancer(h.io.pi_next);
}

fn pi_done(h: &mut Host) {
    h.io.pi_status = 8;
    h.raise(MI_PI);
}

// ---------------------------------------------------------------- SI

pub fn si_read(h: &mut Host, p: u32) -> u32 {
    match p & 0x1F {
        0x00 => h.io.si_dram,
        0x18 => h.io.si_status,
        _ => 0,
    }
}

pub fn si_write(h: &mut Host, _c: &mut Cpu, p: u32, v: u32) {
    match p & 0x1F {
        0x00 => h.io.si_dram = v & 0xFF_FFFF,
        0x04 => {
            // PIF → RDRAM.
            crate::pif::run(h);
            let d = h.io.si_dram;
            for k in 0..64 {
                let x = h.pif.ram[k];
                h.mem.w8(d + k as u32, x);
            }
            h.io.si_status |= 1;
            h.io.si_next = h.now() + DUREE_SI;
            h.avancer(h.io.si_next);
        }
        0x10 => {
            // RDRAM → PIF.
            let d = h.io.si_dram;
            for k in 0..64 {
                h.pif.ram[k] = h.mem.r8(d + k as u32);
            }
            crate::pif::written(h);
            h.io.si_status |= 1;
            h.io.si_next = h.now() + DUREE_SI;
            h.avancer(h.io.si_next);
        }
        0x18 => {
            h.lower(MI_SI);
            h.io.si_status &= !0x1000;
        }
        _ => {}
    }
}

/// Échange de 64 octets avec la puce des manettes, en cycles.
const DUREE_SI: u64 = 4608;

fn si_done(h: &mut Host) {
    h.io.si_status = h.io.si_status & !1 | 0x1000;
    h.raise(MI_SI);
}

// ---------------------------------------------------------------- MI

pub fn mi_write(h: &mut Host, _c: &mut Cpu, p: u32, v: u32) {
    match p & 0xF {
        0x0 => {
            h.mi_mode = (h.mi_mode & !0x7F) | (v & 0x7F);
            let mut bit = |clr: u32, set: u32, b: u32| {
                if v & clr != 0 {
                    h.mi_mode &= !b;
                }
                if v & set != 0 {
                    h.mi_mode |= b;
                }
            };
            bit(0x80, 0x100, 0x80);
            bit(0x200, 0x400, 0x100);
            bit(0x1000, 0x2000, 0x200);
            if v & 0x800 != 0 {
                h.lower(MI_DP);
            }
        }
        0xC => {
            for k in 0..6 {
                if v & (1 << (2 * k)) != 0 {
                    h.mi_mask &= !(1 << k);
                }
                if v & (2 << (2 * k)) != 0 {
                    h.mi_mask |= 1 << k;
                }
            }
            h.force_event();
        }
        _ => {}
    }
}
