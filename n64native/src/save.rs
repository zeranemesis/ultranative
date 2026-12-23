//! Sauvegardes de la cartouche (EEPROM, SRAM, FlashRAM) et Controller Pak, gardées dans le dossier du jeu.

use crate::{Config, Host};
use std::path::PathBuf;

#[derive(PartialEq, Clone, Copy)]
enum Flash {
    Read,
    Status,
    Erase,
    Write,
}

pub struct Save {
    dir: PathBuf,
    pub eeprom: Vec<u8>,
    /// SRAM ou FlashRAM (selon ce que le jeu utilise), 128 Ko.
    pub cart: Vec<u8>,
    pub is_flash: bool,
    flash_mode: Flash,
    flash_status: u64,
    flash_erase: usize,
    flash_page: [u8; 128],
    paks: Vec<Vec<u8>>,
    pub dirty: bool,
}

/// Jeux à EEPROM 16 Kbits (code de jeu de l'en-tête, sans la région).
const EEPROM_16K: &[&str] = &[
    "NYS", "NDO", "NB7", "NFU", "NPD", "NMX", "NNB", "NM8", "NPP", "NR7", "NUB", "NGT",
    // Mario Party 3, Cruis'n World, Custom Robo V2, Densha de Go! 64, Doraemon 2 et 3, City Tour GP, Mahjong Juku,
    // Evangelion, Ridge Racer 64, Star Wars Episode I Racer.
    "NMV", "NCW", "NCZ", "ND6", "ND2", "N3D", "NGC", "NIM", "NEV", "NRZ", "NEP",
];

impl Save {
    /// État instantané : la conversation en cours avec la FlashRAM, pas le contenu des sauvegardes (voir etat.rs).
    pub fn etat(&mut self, f: &mut crate::etat::Flux) {
        let mut mode = self.flash_mode as u8;
        crate::champs!(f, self.is_flash, mode, self.flash_status, self.flash_erase, self.flash_page);
        self.flash_mode = [Flash::Read, Flash::Status, Flash::Erase, Flash::Write][mode as usize & 3];
    }

    pub fn new(cfg: &Config, rom: &[u8]) -> Save {
        let code = String::from_utf8_lossy(&rom[0x3B..0x3E]).to_string();
        let ee = if EEPROM_16K.contains(&code.as_str()) { 2048 } else { 512 };
        let dir = cfg.dir.clone();
        let load = |name: &str, size: usize, fill: u8| {
            let mut v = std::fs::read(dir.join(name)).unwrap_or_default();
            v.resize(size, fill);
            v
        };
        let paks = (0..4).map(|k| {
            let v = load(&format!("pak{k}.mpk"), 0x8000, 0);
            if v.iter().all(|&b| b == 0) { blank_pak() } else { v }
        }).collect();
        let flash = dir.join("save.fla").exists();
        Save {
            eeprom: load("save.eep", ee, 0xFF),
            cart: load(if flash { "save.fla" } else { "save.sra" }, 0x20000, if flash { 0xFF } else { 0 }),
            is_flash: flash,
            flash_mode: Flash::Read,
            flash_status: 0,
            flash_erase: 0,
            flash_page: [0; 128],
            paks,
            dirty: false,
            dir,
        }
    }

    pub fn pak(&mut self, ch: usize) -> &mut [u8] {
        &mut self.paks[ch]
    }

    /// Fichier écrit à côté puis renommé : un arrêt en pleine écriture laisse l'ancienne sauvegarde entière.
    fn ecrire(&self, nom: &str, d: &[u8]) -> bool {
        let (f, tmp) = (self.dir.join(nom), self.dir.join(format!("{nom}.tmp")));
        let r = std::fs::write(&tmp, d).and_then(|_| std::fs::rename(&tmp, &f));
        if let Err(e) = &r {
            eprintln!("[sauvegarde] {nom} : {e}");
        }
        r.is_ok()
    }

    pub fn flush(&mut self) {
        // Exploration de préparation : elle ne touche jamais aux sauvegardes du joueur.
        if !self.dirty || std::env::var_os("N64_EXPLORATION").is_some() {
            return;
        }
        let _ = std::fs::create_dir_all(&self.dir);
        let mut ok = self.ecrire("save.eep", &self.eeprom) & self.ecrire(if self.is_flash { "save.fla" } else { "save.sra" }, &self.cart);
        for (k, p) in self.paks.iter().enumerate() {
            ok &= self.ecrire(&format!("pak{k}.mpk"), p);
        }
        // Écriture refusée (disque plein…) : nouvel essai à la prochaine seconde.
        self.dirty = !ok;
    }
}

/// Controller Pak formaté vide (en-tête, table d'index, notes vides).
fn blank_pak() -> Vec<u8> {
    let mut p = vec![0u8; 0x8000];
    // Bloc d'identification (copies en 0x20, 0x60, 0x80, 0xC0).
    let mut id = [0u8; 32];
    id[0x18..0x1A].copy_from_slice(&[0x00, 0x01]); // ID du pak : 1 banque
    id[0x1A] = 0x01;
    id[0x1B] = 0x00;
    let sum: u32 = id[..0x1C].chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as u32).sum();
    let s = sum as u16;
    id[0x1C..0x1E].copy_from_slice(&s.to_be_bytes());
    id[0x1E..0x20].copy_from_slice(&(0xFFF2u16.wrapping_sub(s)).to_be_bytes());
    for o in [0x20, 0x60, 0x80, 0xC0] {
        p[o..o + 32].copy_from_slice(&id);
    }
    // Tables d'index (pages 1 et 2) : pages 5..127 libres (0x0003).
    for t in [0x100, 0x200] {
        for k in 5..128 {
            p[t + k * 2] = 0x00;
            p[t + k * 2 + 1] = 0x03;
        }
        let sum: u32 = (5..128).map(|k| p[t + k * 2 + 1] as u32).sum();
        p[t + 1] = sum as u8;
    }
    p
}

fn sram_off(cart: u32) -> usize {
    (cart & 0x1_FFFF) as usize
}

pub fn dma_read(h: &mut Host, cart: u32, len: u32) -> Vec<u8> {
    let s = &mut h.save;
    if (0x0800_0000..0x1000_0000).contains(&cart) {
        if s.is_flash {
            return match s.flash_mode {
                Flash::Status => s.flash_status.to_be_bytes().iter().copied().cycle().take(len as usize).collect(),
                _ => {
                    let o = ((cart & 0x1_FFFF) as usize) * 2;
                    (0..len as usize).map(|k| s.cart.get(o + k).copied().unwrap_or(0xFF)).collect()
                }
            };
        }
        let o = sram_off(cart);
        return (0..len as usize).map(|k| s.cart.get(o + k).copied().unwrap_or(0)).collect();
    }
    vec![0; len as usize]
}

pub fn dma_write(h: &mut Host, cart: u32, data: &[u8]) {
    let s = &mut h.save;
    if (0x0800_0000..0x1000_0000).contains(&cart) {
        if s.is_flash {
            if s.flash_mode == Flash::Write {
                let n = data.len().min(128);
                s.flash_page[..n].copy_from_slice(&data[..n]);
            }
            return;
        }
        let o = sram_off(cart);
        for (k, &b) in data.iter().enumerate() {
            if let Some(x) = s.cart.get_mut(o + k) {
                *x = b;
            }
        }
        s.dirty = true;
    }
}

pub fn cart_read(h: &mut Host, p: u32) -> u32 {
    let s = &h.save;
    if (0x0800_0000..0x1000_0000).contains(&p) {
        // Une lecture directe de la FlashRAM rend toujours son registre d'état (attente de fin d'effacement/écriture).
        if s.is_flash {
            return if p & 4 == 0 { (s.flash_status >> 32) as u32 } else { s.flash_status as u32 };
        }
        let o = sram_off(p);
        return u32::from_be_bytes([0, 1, 2, 3].map(|k| s.cart.get(o + k).copied().unwrap_or(0)));
    }
    bus_vide(p)
}

/// Personne ne répond (pas de lecteur 64DD) : le bus garde le bas de l'adresse. F-Zero X y reconnaît une console seule.
pub fn bus_vide(p: u32) -> u32 {
    (p & 0xFFFF) * 0x1_0001
}

pub fn cart_write(h: &mut Host, p: u32, v: u32) {
    if !(0x0800_0000..0x1000_0000).contains(&p) {
        return;
    }
    if h.cfg.log {
        eprintln!("[flash] {p:08x} ← {v:08x}");
    }
    let s = &mut h.save;
    if p & 0x1_FFFF == 0x1_0000 {
        // Registre de commande de la FlashRAM : le jeu utilise une FlashRAM.
        if !s.is_flash {
            s.is_flash = true;
            s.cart.fill(0xFF);
            if let Ok(d) = std::fs::read(s.dir.join("save.fla")) {
                s.cart[..d.len().min(0x20000)].copy_from_slice(&d[..d.len().min(0x20000)]);
            }
        }
        match v >> 24 {
            0x4B => s.flash_erase = (v & 0xFFFF) as usize * 128,
            0x78 => {
                s.flash_mode = Flash::Erase;
                s.flash_status = 0x1111_8008_00C2_001E;
            }
            0xA5 => {
                s.flash_erase = (v & 0xFFFF) as usize * 128;
                s.flash_status = 0x1111_8004_00C2_001E;
            }
            0xB4 => s.flash_mode = Flash::Write,
            0xD2 => {
                let o = s.flash_erase;
                match s.flash_mode {
                    Flash::Erase => {
                        if o + 128 <= s.cart.len() {
                            s.cart[o..o + 128].fill(0xFF);
                        }
                    }
                    Flash::Write => {
                        if o + 128 <= s.cart.len() {
                            let page = s.flash_page;
                            s.cart[o..o + 128].copy_from_slice(&page);
                        }
                    }
                    _ => {}
                }
                s.dirty = true;
            }
            0xE1 => {
                s.flash_mode = Flash::Status;
                s.flash_status = 0x1111_8001_00C2_001E;
            }
            0xF0 => {
                s.flash_mode = Flash::Read;
                s.flash_status = 0x1111_8004_00C2_001E;
            }
            0x3C => {
                s.cart.fill(0xFF);
                s.dirty = true;
            }
            _ => {}
        }
        return;
    }
    if !s.is_flash {
        let o = sram_off(p);
        for (k, b) in v.to_be_bytes().into_iter().enumerate() {
            if let Some(x) = s.cart.get_mut(o + k) {
                *x = b;
            }
        }
        s.dirty = true;
    }
}
