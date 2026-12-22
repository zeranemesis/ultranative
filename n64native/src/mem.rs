//! Mémoire : RDRAM, ROM, DMEM/IMEM du RSP, tables de pages du code recompilé, accès lents (E/S).
//! Tout est rangé par mots de 32 bits dans l'ordre de l'hôte (voir n64rt).

use crate::{h, Host};
use n64rt::{Cpu, PAGES, PAGE_SHIFT};

pub const RDRAM_SIZE: usize = 8 << 20;

pub struct Mem {
    pub rdram: Box<[u32]>,
    pub rom: Box<[u32]>,
    /// DMEM (0x000–0xFFF) puis IMEM (0x1000–0x1FFF).
    pub spmem: Box<[u32]>,
    pub rpages: Box<[usize]>,
    pub wpages: Box<[usize]>,
    pub gens: Box<[u32]>,
    /// Mot écrit par le processeur vers la cartouche, encore présent sur le bus jusqu'à cette date.
    bus: Option<(u32, u64)>,
}

impl Mem {
    pub fn new(rom_be: &[u8]) -> Mem {
        let rom: Box<[u32]> = rom_be.chunks(4).map(|c| {
            let mut w = [0u8; 4];
            w[..c.len()].copy_from_slice(c);
            u32::from_be_bytes(w)
        }).collect();
        let mut m = Mem {
            rdram: vec![0u32; RDRAM_SIZE / 4].into_boxed_slice(),
            rom,
            spmem: vec![0u32; 0x2000 / 4].into_boxed_slice(),
            rpages: vec![0usize; PAGES].into_boxed_slice(),
            wpages: vec![0usize; PAGES].into_boxed_slice(),
            gens: vec![1u32; n64rt::BANKS].into_boxed_slice(),
            bus: None,
        };
        m.map_fixed();
        m.map_rom(true);
        // N64_GUET=adresse : la page passe par l'accès lent pour journaliser les écritures (diagnostic).
        if let Some(g) = guet() {
            for seg in [0x8000_0000u32, 0xA000_0000] {
                m.wpages[((seg | g) >> PAGE_SHIFT) as usize] = 0;
            }
        }
        m
    }

    /// KSEG0/KSEG1 : RDRAM, DMEM/IMEM, ROM en lecture.
    fn map_fixed(&mut self) {
        let rd = self.rdram.as_mut_ptr() as usize;
        let sp = self.spmem.as_mut_ptr() as usize;
        for seg in [0x8000_0000u32, 0xA000_0000] {
            for p in 0..(RDRAM_SIZE >> PAGE_SHIFT) {
                let i = ((seg >> PAGE_SHIFT) as usize) + p;
                self.rpages[i] = rd + (p << PAGE_SHIFT);
                self.wpages[i] = rd + (p << PAGE_SHIFT);
            }
            for p in 0..2 {
                let i = (((seg | 0x0400_0000) >> PAGE_SHIFT) as usize) + p;
                self.rpages[i] = sp + (p << PAGE_SHIFT);
                self.wpages[i] = sp + (p << PAGE_SHIFT);
            }
        }
    }

    /// Lecture directe de la cartouche par le processeur : accès rapide, ou lent quand le bus garde une écriture.
    fn map_rom(&mut self, rapide: bool) {
        let rom = self.rom.as_ptr() as usize;
        let pages = (self.rom.len() * 4) >> PAGE_SHIFT;
        for seg in [0x8000_0000u32, 0xA000_0000] {
            for p in 0..pages.min(0x0FC0_0000 >> PAGE_SHIFT) {
                self.rpages[(((seg | 0x1000_0000) >> PAGE_SHIFT) as usize) + p] = if rapide { rom + (p << PAGE_SHIFT) } else { 0 };
            }
        }
    }

    #[inline]
    pub fn r32(&self, phys: u32) -> u32 {
        self.rdram.get((phys as usize & (RDRAM_SIZE - 1)) >> 2).copied().unwrap_or(0)
    }
    #[inline]
    pub fn w32(&mut self, phys: u32, v: u32) {
        self.rdram[(phys as usize & (RDRAM_SIZE - 1)) >> 2] = v;
    }
    pub fn r8(&self, phys: u32) -> u8 {
        (self.r32(phys & !3) >> (24 - 8 * (phys & 3))) as u8
    }
    pub fn r16(&self, phys: u32) -> u16 {
        (self.r32(phys & !3) >> (16 - 8 * (phys & 2))) as u16
    }
    pub fn w8(&mut self, phys: u32, v: u8) {
        let s = 24 - 8 * (phys & 3);
        let w = self.r32(phys & !3);
        self.w32(phys & !3, (w & !(0xFF << s)) | ((v as u32) << s));
    }
    pub fn rom8(&self, o: u32) -> u8 {
        self.rom.get(o as usize >> 2).map_or(0, |w| (w >> (24 - 8 * (o & 3))) as u8)
    }

    /// Du code a pu changer dans [phys, phys + len) : avance la génération des bancs concernés.
    pub fn touch(&mut self, phys: u32, len: u32) {
        if len == 0 {
            return;
        }
        let (a, b) = (phys >> 16, (phys + len - 1) >> 16);
        for bank in a..=b.min(a + 0x200) {
            for seg in [0x8000u32, 0xA000] {
                let i = (seg | bank) as usize;
                self.gens[i] = self.gens[i].wrapping_add(1);
            }
        }
    }
    pub fn touch_all(&mut self) {
        for g in self.gens.iter_mut() {
            *g = g.wrapping_add(1);
        }
    }
}

// ---------------------------------------------------------------- accès lents

/// Adresse physique d'une adresse virtuelle (KSEG0/1 directs, le reste par le TLB).
pub fn phys(h: &mut Host, c: &mut Cpu, a: u32) -> Option<u32> {
    match a >> 29 {
        4 | 5 => Some(a & 0x1FFF_FFFF),
        _ => crate::cop0::tlb_translate(h, c, a),
    }
}

pub extern "C" fn r32(c: &mut Cpu, a: u32) -> u32 {
    let h = h();
    match phys(h, c, a) {
        Some(p) => read_phys(h, c, p),
        None => 0,
    }
}
pub extern "C" fn r64(c: &mut Cpu, a: u32) -> u64 {
    ((r32(c, a) as u64) << 32) | r32(c, a + 4) as u64
}
pub extern "C" fn r16(c: &mut Cpu, a: u32) -> u16 {
    (r32(c, a & !3) >> (16 - 8 * (a & 2))) as u16
}
pub extern "C" fn r8(c: &mut Cpu, a: u32) -> u8 {
    (r32(c, a & !3) >> (24 - 8 * (a & 3))) as u8
}
pub extern "C" fn w32(c: &mut Cpu, a: u32, v: u32) {
    let h = h();
    if let Some(p) = phys(h, c, a) {
        write_phys(h, c, p, v, 0xFFFF_FFFF);
    }
}
pub extern "C" fn w64(c: &mut Cpu, a: u32, v: u64) {
    w32(c, a, (v >> 32) as u32);
    w32(c, a + 4, v as u32);
}
pub extern "C" fn w16(c: &mut Cpu, a: u32, v: u16) {
    let s = 16 - 8 * (a & 2);
    let h = h();
    if let Some(p) = phys(h, c, a) {
        write_phys(h, c, p & !3, (v as u32) << s, 0xFFFF << s);
    }
}
pub extern "C" fn w8(c: &mut Cpu, a: u32, v: u8) {
    let s = 24 - 8 * (a & 3);
    let h = h();
    if let Some(p) = phys(h, c, a) {
        write_phys(h, c, p & !3, (v as u32) << s, 0xFF << s);
    }
}

pub fn read_phys(h: &mut Host, c: &mut Cpu, p: u32) -> u32 {
    match p {
        0..=0x007F_FFFF => h.mem.r32(p),
        0x0400_0000..=0x0400_1FFF => h.mem.spmem[((p & 0x1FFF) >> 2) as usize],
        0x0404_0000..=0x040F_FFFF => crate::rsp::read_reg(h, p),
        0x0410_0000..=0x041F_FFFF => crate::rsp::read_dp(h, p),
        0x0430_0000..=0x043F_FFFF => match p & 0xF {
            0x0 => h.mi_mode,
            0x4 => 0x0202_0102,
            0x8 => h.mi_intr,
            _ => h.mi_mask,
        },
        0x0440_0000..=0x044F_FFFF => crate::io::vi_read(h, c, p),
        0x0450_0000..=0x045F_FFFF => crate::io::ai_read(h, c, p),
        0x0460_0000..=0x046F_FFFF => crate::io::pi_read(h, p),
        0x0470_0000..=0x047F_FFFF => match p & 0x1F {
            0x0C => 0x14, // RI_SELECT : initialisé
            _ => 0,
        },
        0x0480_0000..=0x048F_FFFF => crate::io::si_read(h, p),
        0x0500_0000..=0x0FFF_FFFF => crate::save::cart_read(h, p),
        0x1000_0000..=0x1FBF_FFFF => {
            // Juste après une écriture (sans effet sur la ROM), la lecture rend le mot resté sur le bus : la boucle de
            // chargement du son de A Bug's Life et Toy Story 2 ne s'arrête que grâce à lui.
            if let Some((v, fin)) = h.mem.bus.take() {
                h.mem.map_rom(true);
                if h.now() < fin {
                    return v;
                }
            }
            let o = (p - 0x1000_0000) as usize >> 2;
            h.mem.rom.get(o).copied().unwrap_or(0)
        }
        0x1FC0_07C0..=0x1FC0_07FF => {
            let o = (p - 0x1FC0_07C0) as usize;
            u32::from_be_bytes(h.pif.ram[o..o + 4].try_into().unwrap())
        }
        _ => 0,
    }
}

/// Durée d'une écriture du processeur vers la cartouche (environ 2 µs), en cycles.
const DUREE_BUS: u64 = 200;

fn guet() -> Option<u32> {
    static G: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *G.get_or_init(|| std::env::var("N64_GUET").ok().and_then(|v| u32::from_str_radix(&v, 16).ok()).map(|a| a & 0x1FFF_FFFF))
}

pub fn write_phys(h: &mut Host, c: &mut Cpu, p: u32, v: u32, mask: u32) {
    if let Some(g) = guet() {
        if p.wrapping_sub(g) < 0x20 {
            eprintln!("[guet] {p:08x} ← {v:08x}/{mask:08x} ra {:08x} image {}", c.r[31] as u32, h.frame);
        }
    }
    let merge = |old: u32| (old & !mask) | (v & mask);
    match p {
        0..=0x007F_FFFF => {
            let o = h.mem.r32(p);
            h.mem.w32(p, merge(o));
        }
        0x0400_0000..=0x0400_1FFF => {
            let i = ((p & 0x1FFF) >> 2) as usize;
            h.mem.spmem[i] = merge(h.mem.spmem[i]);
        }
        0x0404_0000..=0x040F_FFFF => crate::rsp::write_reg(h, c, p, v),
        0x0410_0000..=0x041F_FFFF => crate::rsp::write_dp(h, c, p, v),
        0x0430_0000..=0x043F_FFFF => crate::io::mi_write(h, c, p, v),
        0x0440_0000..=0x044F_FFFF => crate::io::vi_write(h, c, p, v),
        0x0450_0000..=0x045F_FFFF => crate::io::ai_write(h, c, p, v),
        0x0460_0000..=0x046F_FFFF => crate::io::pi_write(h, c, p, v),
        0x0480_0000..=0x048F_FFFF => crate::io::si_write(h, c, p, v),
        0x0500_0000..=0x0FFF_FFFF => crate::save::cart_write(h, p, v),
        0x1000_0000..=0x1FBF_FFFF => {
            if h.mem.bus.replace((v, h.now() + DUREE_BUS)).is_none() {
                h.mem.map_rom(false);
            }
        }
        0x1FC0_07C0..=0x1FC0_07FF => {
            let o = (p - 0x1FC0_07C0) as usize;
            let old = u32::from_be_bytes(h.pif.ram[o..o + 4].try_into().unwrap());
            h.pif.ram[o..o + 4].copy_from_slice(&merge(old).to_be_bytes());
            if o == 0x3C {
                crate::pif::written(h);
                crate::pif::run(h);
            }
        }
        _ => {}
    }
}
