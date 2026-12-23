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
    /// Pages de RDRAM dont le code validé est protégé en écriture (voir `proteger`).
    codes: Box<[PageCode]>,
    /// Pages de RDRAM dont l'image est restée sur la carte graphique (voir `veiller`).
    pub veille: Box<[u8]>,
    /// Octets dessinés de chaque page veillée (premier, dernier + 1).
    pub dessin: Box<[(u16, u16)]>,
    /// Empreinte de la partie dessinée des pages à accès direct (états 3 et 4), voir `verifier`.
    temoin: Box<[u64]>,
    /// Traduction de chaque page virtuelle vue par le TLB : (page de RDRAM + 1) << 1 | écriture permise ; 0 : aucune.
    virt: Box<[u32]>,
    /// Pages virtuelles par lesquelles le TLB montre chaque page de RDRAM.
    alias: Box<[Vec<u32>]>,
    /// Mot écrit par le processeur vers la cartouche, encore présent sur le bus jusqu'à cette date.
    bus: Option<(u32, u64)>,
}

#[derive(Clone, Copy, Default)]
struct PageCode {
    protegee: bool,
    /// Image de la dernière écriture reçue, et nombre d'écritures rapprochées.
    image: u64,
    serie: u32,
}

/// Images sans écriture après lesquelles une page qui mêle code et données est de nouveau protégée.
const CALME: u64 = 60;

/// Page dessinée que la RDRAM ne contient pas encore.
pub fn a_relire(etat: u8) -> bool {
    matches!(etat, 1 | 3)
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
            codes: vec![PageCode::default(); RDRAM_SIZE >> PAGE_SHIFT].into_boxed_slice(),
            veille: vec![0u8; RDRAM_SIZE >> PAGE_SHIFT].into_boxed_slice(),
            dessin: vec![(0, 0); RDRAM_SIZE >> PAGE_SHIFT].into_boxed_slice(),
            temoin: vec![0; RDRAM_SIZE >> PAGE_SHIFT].into_boxed_slice(),
            virt: vec![0u32; PAGES].into_boxed_slice(),
            alias: vec![Vec::new(); RDRAM_SIZE >> PAGE_SHIFT].into_boxed_slice(),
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
        self.oublier(phys);
        self.rdram[(phys as usize & (RDRAM_SIZE - 1)) >> 2] = v;
    }
    /// Écriture en `phys` : ce qui était dessiné dans la page n'y est plus, sauf si elle tombe à côté (tampon des manettes
    /// d'Ocarina of Time, dans la page où commence l'image gardée par la pause).
    #[inline]
    pub fn oublier(&mut self, phys: u32) {
        let p = (phys as usize & (RDRAM_SIZE - 1)) >> PAGE_SHIFT;
        let (o, (a, b)) = ((phys & 0xFFF) as u16, self.dessin[p]);
        match self.veille[p] {
            0 => {}
            _ if a <= o && o < b => self.veiller(p, 0),
            e @ (1 | 2) => self.veiller(p, e + 2),
            _ => {}
        }
    }

    /// Sur la console, l'image et la profondeur vivent en RDRAM ; ici, sur la carte graphique. Une page dessinée passe donc par
    /// l'accès lent : relue de la carte à la première lecture du processeur, oubliée à la première écriture.
    /// 0 : page ordinaire ; 1 : à relire ; 2 : relue, l'image de la carte vaut toujours ; 3 et 4 : de même, mais le jeu se sert
    /// aussi de la partie de la page qui n'est pas dessinée (piles de fils de Toy Story 2) : accès directs.
    pub fn veiller(&mut self, page: usize, etat: u8) {
        self.veille[page] = etat;
        if etat > 2 {
            self.temoin[page] = self.empreinte(page);
        }
        self.acces(page);
    }

    fn empreinte(&self, page: usize) -> u64 {
        let (a, b) = self.dessin[page];
        let d = page << (PAGE_SHIFT - 2);
        let mots = self.rdram.get(d + a.div_ceil(4) as usize..d + b as usize / 4).unwrap_or(&[]);
        n64rt::hash_words(mots.iter().copied(), n64rt::HASH0)
    }

    /// Page à accès direct : les écritures n'y sont pas vues. Si la partie dessinée a changé, le jeu s'en sert pour autre
    /// chose et l'image de la carte n'y est plus (décor de Vigilante 8, décodé sur une ancienne image).
    pub fn verifier(&mut self, page: usize) {
        if self.veille[page] > 2 && self.temoin[page] != self.empreinte(page) {
            self.veiller(page, 0);
        }
    }

    /// Accès du processeur à la page : direct, ou lent si une image dessinée ou du code validé la surveille.
    fn acces(&mut self, page: usize) {
        let a = self.rdram.as_mut_ptr() as usize + (page << PAGE_SHIFT);
        let etat = self.veille[page];
        let lente = matches!(etat, 1 | 2) || self.codes[page].protegee || guet().is_some_and(|g| (g >> PAGE_SHIFT) as usize == page);
        for seg in [0x8000_0000u32, 0xA000_0000] {
            let i = (seg >> PAGE_SHIFT) as usize + page;
            self.rpages[i] = if etat == 1 { 0 } else { a };
            self.wpages[i] = if lente { 0 } else { a };
        }
        // NBA Jam 2000 reprend le tampon Z comme mémoire ordinaire à travers le TLB.
        for &v in &self.alias[page] {
            self.rpages[v as usize] = if etat == 1 { 0 } else { a };
            self.wpages[v as usize] = if lente || self.virt[v as usize] & 1 == 0 { 0 } else { a };
        }
    }

    /// Le TLB montre désormais la page de RDRAM `vers` (et l'écriture est permise ou non) à la page virtuelle `v`. Vrai si
    /// elle y voit une autre page qu'avant.
    pub fn relier(&mut self, v: usize, vers: Option<(usize, bool)>) -> bool {
        let neuf = vers.map_or(0, |(p, w)| (p as u32 + 1) << 1 | w as u32);
        let avant = std::mem::replace(&mut self.virt[v], neuf);
        if avant == neuf {
            return false;
        }
        if avant >> 1 != neuf >> 1 {
            if avant != 0 {
                self.alias[(avant >> 1) as usize - 1].retain(|&x| x != v as u32);
            }
            match vers {
                Some((p, _)) => self.alias[p].push(v as u32),
                None => (self.rpages[v], self.wpages[v]) = (0, 0),
            }
        }
        if let Some((p, _)) = vers {
            self.acces(p);
        }
        avant >> 1 != neuf >> 1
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
    /// Le code [s, s + l) vient d'être validé : la prochaine écriture du processeur sur ses pages le fera revérifier.
    /// Goemon décompresse son code par-dessus l'ancien sans vider le cache d'instructions (sur la console, l'ancien
    /// en sort tout seul). Une page qui mêle code et données est laissée libre tant qu'elle est écrite sans arrêt.
    /// shortcut: le code exécuté à travers le TLB n'est pas protégé, à faire si un jeu le remplace ainsi.
    pub fn proteger(&mut self, s: u32, l: u32, image: u64) {
        if s >> 30 != 2 {
            return;
        }
        let (a, b) = ((s & 0x1FFF_FFFF) >> PAGE_SHIFT, ((s & 0x1FFF_FFFF) + l - 1) >> PAGE_SHIFT);
        for p in a..=b.min((RDRAM_SIZE >> PAGE_SHIFT) as u32 - 1) {
            let c = &mut self.codes[p as usize];
            if !c.protegee && (c.serie < 8 || image - c.image >= CALME) {
                c.protegee = true;
                self.acces(p as usize);
            }
        }
    }

    /// Écriture sur une page protégée : elle redevient libre. Faux si elle ne l'était pas.
    fn liberer(&mut self, phys: u32, image: u64) -> bool {
        let p = phys >> PAGE_SHIFT;
        let c = &mut self.codes[p as usize];
        if !c.protegee {
            return false;
        }
        *c = PageCode { protegee: false, image, serie: if image - c.image < CALME { c.serie + 1 } else { 0 } };
        self.acces(p as usize);
        true
    }

    /// Le TLB ne montre plus rien (il va être refait).
    pub fn delier(&mut self) {
        for v in 0..self.virt.len() {
            if self.virt[v] != 0 {
                self.relier(v, None);
            }
        }
    }

    /// La RDRAM vient d'être remplacée en entier (état instantané) : rien n'y est encore dessiné ni validé.
    pub fn reprendre(&mut self) {
        self.bus = None;
        self.map_rom(true);
        for p in 0..self.veille.len() {
            self.codes[p] = PageCode { protegee: self.codes[p].protegee, ..Default::default() };
            self.dessin[p] = (0, 0);
            self.veiller(p, 0);
        }
        self.touch_all();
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

/// Fin d'un accès lent : reprend les cycles que `Slow::defaut` avait rendus pour lui.
fn reprendre(c: &mut Cpu) {
    c.cycles -= std::mem::take(&mut c.avance);
}

pub extern "C" fn r32(c: &mut Cpu, a: u32) -> u32 {
    let h = h();
    let v = match phys(h, c, a) {
        Some(p) => read_phys(h, c, p),
        None => 0,
    };
    reprendre(c);
    v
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
    reprendre(c);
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
    reprendre(c);
}
pub extern "C" fn w8(c: &mut Cpu, a: u32, v: u8) {
    let s = 24 - 8 * (a & 3);
    let h = h();
    if let Some(p) = phys(h, c, a) {
        write_phys(h, c, p & !3, (v as u32) << s, 0xFF << s);
    }
    reprendre(c);
}

pub fn read_phys(h: &mut Host, c: &mut Cpu, p: u32) -> u32 {
    match p {
        0..=0x007F_FFFF => {
            let page = (p >> PAGE_SHIFT) as usize;
            if h.mem.veille[page] == 1 {
                match h.renderer.as_mut() {
                    Some(r) if r.dessine(p) => r.relire(&mut h.mem, page),
                    _ => h.mem.veiller(page, 3),
                }
            }
            h.mem.r32(p)
        }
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
            h.mem.rom.get(o).copied().unwrap_or(crate::save::bus_vide(p))
        }
        0x1FC0_07C0..=0x1FC0_07FF => {
            let o = (p - 0x1FC0_07C0) as usize;
            u32::from_be_bytes(h.pif.ram[o..o + 4].try_into().unwrap())
        }
        _ => 0,
    }
}

#[cfg(test)]
#[test]
fn page_dessinee_reprise() {
    let mut m = Mem::new(&[0; 64]);
    m.dessin[1] = (0x800, 0x1000);
    m.veiller(1, 1);
    m.w32(0x1000, 5);
    assert_eq!(m.veille[1], 3, "écrite à côté du dessin : accès direct");
    m.rdram[0x1004 >> 2] = 6;
    m.verifier(1);
    assert_eq!(m.veille[1], 3);
    m.rdram[0x1800 >> 2] = 7;
    m.verifier(1);
    assert_eq!(m.veille[1], 0, "écrite dans le dessin sans être vue");
}

#[cfg(test)]
#[test]
fn protection_du_code() {
    let mut m = Mem::new(&[0; 64]);
    let libre = |m: &Mem| m.wpages[0x8000_1000usize >> PAGE_SHIFT] != 0 && m.wpages[0xA000_1000usize >> PAGE_SHIFT] != 0;
    m.proteger(0x8000_1000, 8, 0);
    assert!(!libre(&m) && m.liberer(0x1004, 0) && libre(&m) && !m.liberer(0x1004, 0));
    for i in 1..20 {
        m.proteger(0x8000_1000, 8, i);
        m.liberer(0x1004, i);
    }
    m.proteger(0x8000_1000, 8, 20);
    assert!(libre(&m), "écrite sans arrêt : laissée libre");
    m.proteger(0x8000_1000, 8, 20 + CALME);
    assert!(!libre(&m), "calme : de nouveau protégée");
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
            let page = (p >> PAGE_SHIFT) as usize;
            if h.mem.veille[page] != 0 {
                let dessine = h.renderer.as_ref().is_none_or(|r| r.dessine(p));
                let e = h.mem.veille[page];
                h.mem.veiller(page, if dessine { 0 } else if e < 3 { e + 2 } else { e });
            }
            let o = h.mem.r32(p);
            h.mem.rdram[(p >> 2) as usize] = merge(o);
            if h.mem.liberer(p, h.frame as u64) {
                crate::cop0::touche(h, p, 4);
            }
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
