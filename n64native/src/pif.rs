//! PIF : commandes joybus (manettes, Controller Pak, EEPROM de la cartouche).

use crate::Host;

pub const A: u16 = 0x8000;
pub const B: u16 = 0x4000;
pub const Z: u16 = 0x2000;
pub const START: u16 = 0x1000;
pub const DU: u16 = 0x0800;
pub const DD: u16 = 0x0400;
pub const DL: u16 = 0x0200;
pub const DR: u16 = 0x0100;
pub const L: u16 = 0x0020;
pub const R: u16 = 0x0010;
pub const CU: u16 = 0x0008;
pub const CD: u16 = 0x0004;
pub const CL: u16 = 0x0002;
pub const CR: u16 = 0x0001;

#[derive(Clone, Copy, Default)]
pub struct Pad {
    pub connected: bool,
    pub buttons: u16,
    pub x: i8,
    pub y: i8,
}

pub struct Pif {
    pub ram: [u8; 64],
    pub cic: u32,
    pub seed: u32,
    pub pads: [Pad; 4],
    pub armed: bool,
}

impl Pif {
    pub fn new(cic: u32, seed: u32) -> Pif {
        let mut pads = [Pad::default(); 4];
        // N64_MANETTES=n : manettes branchées (essais des modes à plusieurs, sans fenêtre).
        let n = std::env::var("N64_MANETTES").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        pads.iter_mut().take(n).for_each(|p| p.connected = true);
        Pif { ram: [0; 64], cic, seed, pads, armed: false }
    }
}

/// CRC des données du Controller Pak (polynôme 0x85).
fn pak_crc(d: &[u8]) -> u8 {
    let mut c: u8 = 0;
    for i in 0..=d.len() {
        let mut b = if i < d.len() { d[i] } else { 0 };
        for _ in 0..8 {
            let x = c & 0x80 != 0;
            c = (c << 1) | (b >> 7);
            b <<= 1;
            if x {
                c ^= 0x85;
            }
        }
    }
    c
}

/// Écriture du processeur dans la RAM du PIF : le bit 0 de l'octet 63 arme le format des commandes.
pub fn written(h: &mut Host) {
    if h.cfg.log && h.pif.ram[63] & !1 != 0 {
        eprintln!("[pif] commande {:02x}", h.pif.ram[63]);
    }
    // Défi de la puce CIC 6105 (Banjo-Tooie, DK64…) : 15 octets en 0x30, la réponse les remplace.
    if h.pif.ram[63] == 0x02 {
        let mut d = [0u8; 30];
        for i in 0..15 {
            d[2 * i] = h.pif.ram[48 + i] >> 4;
            d[2 * i + 1] = h.pif.ram[48 + i] & 15;
        }
        let r = cic_6105(&d);
        h.pif.ram[46] = 0;
        h.pif.ram[47] = 0;
        for i in 0..15 {
            h.pif.ram[48 + i] = (r[2 * i] << 4) | r[2 * i + 1];
        }
        h.pif.ram[63] = 0;
        return;
    }
    if h.pif.ram[63] & 1 != 0 {
        h.pif.armed = true;
        h.pif.ram[63] &= !1;
    }
}

/// Lecture de la RAM du PIF : comme le vrai PIF, il rejoue à chaque lecture les commandes du format armé
/// (libultra n'écrit le format qu'une fois puis relit la manette à chaque image).
pub fn run(h: &mut Host) {
    if !h.pif.armed {
        return;
    }
    let mut ch = 0usize;
    let mut i = 0usize;
    while i < 63 {
        let t = h.pif.ram[i];
        match t {
            0x00 => {
                ch += 1;
                i += 1;
                continue;
            }
            0xFE => break,
            0xFD | 0xFF => {
                i += 1;
                continue;
            }
            _ => {}
        }
        let tx = (t & 0x3F) as usize;
        if i + 1 >= 63 {
            break;
        }
        let rx = (h.pif.ram[i + 1] & 0x3F) as usize;
        let (cmd_at, res_at) = (i + 2, i + 2 + tx);
        if res_at + rx > 64 {
            break;
        }
        let cmd: Vec<u8> = h.pif.ram[cmd_at..res_at].to_vec();
        let mut res = vec![0u8; rx];
        let ok = command(h, ch, &cmd, &mut res);
        h.pif.ram[res_at..res_at + rx].copy_from_slice(&res);
        if !ok {
            h.pif.ram[i + 1] |= 0x80;
        }
        i = res_at + rx;
        ch += 1;
    }
}

fn command(h: &mut Host, ch: usize, cmd: &[u8], res: &mut [u8]) -> bool {
    let Some(&c) = cmd.first() else { return false };
    if ch < 4 {
        let pad = h.pif.pads[ch];
        if !pad.connected {
            return false;
        }
        match c {
            0x00 | 0xFF if res.len() >= 3 => {
                res[..3].copy_from_slice(&[0x05, 0x00, 0x01]);
            }
            0x01 if res.len() >= 4 => {
                if h.cfg.log && pad.buttons != 0 {
                    eprintln!("[pad] image {} boutons {:04x}", h.frame, pad.buttons);
                }
                res[0] = (pad.buttons >> 8) as u8;
                res[1] = pad.buttons as u8;
                res[2] = pad.x as u8;
                res[3] = pad.y as u8;
            }
            0x02 if cmd.len() >= 3 && res.len() >= 33 => {
                let addr = (((cmd[1] as u16) << 8 | cmd[2] as u16) & !0x1F) as usize;
                // Rumble Pak : 0x80 dans 0x8000-0x8FFF (identification), rien ailleurs ; pas de mémoire.
                if crate::window::OPTS.rumble.load(std::sync::atomic::Ordering::Relaxed) {
                    res[..32].fill(if (0x8000..0x9000).contains(&addr) { 0x80 } else { 0 });
                } else {
                    let pak = h.save.pak(ch);
                    for k in 0..32 {
                        res[k] = if addr < 0x8000 { pak[addr + k] } else { 0 };
                    }
                }
                res[32] = pak_crc(&res[..32]);
            }
            0x03 if cmd.len() >= 35 && !res.is_empty() => {
                let addr = (((cmd[1] as u16) << 8 | cmd[2] as u16) & !0x1F) as usize;
                if crate::window::OPTS.rumble.load(std::sync::atomic::Ordering::Relaxed) {
                    // Moteur : écriture en 0xC000 (1 allumé, 0 éteint), manette 1 seulement.
                    if addr >= 0xC000 && ch == 0 {
                        crate::window::OPTS.vibre.store(cmd[3] != 0, std::sync::atomic::Ordering::Relaxed);
                        if h.cfg.log {
                            eprintln!("[rumble] image {} moteur {}", h.frame, cmd[3] != 0);
                        }
                    }
                } else if addr < 0x8000 {
                    h.save.pak(ch)[addr..addr + 32].copy_from_slice(&cmd[3..35]);
                    h.save.dirty = true;
                }
                res[0] = pak_crc(&cmd[3..35]);
            }
            _ => return false,
        }
        return true;
    }
    if ch == 4 {
        let size = h.save.eeprom.len();
        if size == 0 {
            return false;
        }
        match c {
            0x00 | 0xFF if res.len() >= 3 => {
                res[..3].copy_from_slice(&[0x00, if size > 512 { 0xC0 } else { 0x80 }, 0x00]);
            }
            0x04 if cmd.len() >= 2 && res.len() >= 8 => {
                let o = cmd[1] as usize * 8;
                for k in 0..8 {
                    res[k] = h.save.eeprom.get(o + k).copied().unwrap_or(0);
                }
            }
            0x05 if cmd.len() >= 10 => {
                let o = cmd[1] as usize * 8;
                if o + 8 <= size {
                    h.save.eeprom[o..o + 8].copy_from_slice(&cmd[2..10]);
                    h.save.dirty = true;
                }
                if let Some(r) = res.first_mut() {
                    *r = 0;
                }
            }
            _ => return false,
        }
        return true;
    }
    false
}

/// Réponse de la CIC 6105 à un défi de 30 quartets.
fn cic_6105(chl: &[u8; 30]) -> [u8; 30] {
    const LUT0: [u8; 16] = [4, 7, 10, 7, 14, 5, 14, 1, 12, 15, 8, 15, 6, 3, 6, 9];
    const LUT1: [u8; 16] = [4, 1, 10, 7, 14, 5, 14, 1, 12, 9, 8, 5, 6, 3, 12, 9];
    let mut rsp = [0u8; 30];
    let (mut key, mut lut) = (0xBu8, &LUT0);
    for i in 0..30 {
        let r = key.wrapping_add(5u8.wrapping_mul(chl[i])) & 15;
        rsp[i] = r;
        key = lut[r as usize];
        let sgn = (r >> 3) & 1;
        let mag = (if sgn == 1 { !r } else { r }) & 7;
        let mut m = if mag % 3 == 1 { sgn } else { 1 - sgn };
        if std::ptr::eq(lut, &LUT1) && (r == 1 || r == 9) {
            m = 1;
        }
        if std::ptr::eq(lut, &LUT1) && (r == 0xB || r == 0xE) {
            m = 0;
        }
        lut = if m == 1 { &LUT1 } else { &LUT0 };
    }
    rsp
}
