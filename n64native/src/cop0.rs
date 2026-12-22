//! COP0 : registres système, TLB, exceptions et interruptions, temps (Count/Compare).

use crate::{h, Host};
use n64rt::{Cpu, PAGE_SHIFT};

pub const INDEX: usize = 0;
pub const RANDOM: usize = 1;
pub const ENTRYLO0: usize = 2;
pub const ENTRYLO1: usize = 3;
pub const PAGEMASK: usize = 5;
pub const WIRED: usize = 6;
pub const BADVADDR: usize = 8;
pub const COUNT: usize = 9;
pub const ENTRYHI: usize = 10;
pub const COMPARE: usize = 11;
pub const STATUS: usize = 12;
pub const CAUSE: usize = 13;
pub const EPC: usize = 14;
pub const ERROREPC: usize = 30;

#[derive(Clone, Copy, Default)]
pub struct Tlb {
    pub mask: u64,
    pub hi: u64,
    pub lo0: u64,
    pub lo1: u64,
}

pub struct Cop0 {
    pub reg: [u64; 32],
    pub tlb: [Tlb; 32],
    /// Instant (cycles) où Count valait 0.
    pub count_base: u64,
    /// Prochaine égalité Count == Compare.
    pub timer_at: u64,
}

impl Cop0 {
    pub fn new() -> Cop0 {
        let mut c = Cop0 { reg: [0; 32], tlb: [Tlb::default(); 32], count_base: 0u64.wrapping_sub(2 * DEMARRAGE as u64), timer_at: u64::MAX };
        c.reg[RANDOM] = 31;
        c.reg[STATUS] = 0x3400_0000; // laissé par l'IPL3 : CU1, CU0, FR
        c
    }
}

impl Default for Cop0 {
    fn default() -> Self {
        Self::new()
    }
}

/// Count au début du jeu : le démarrage de la console (IPL3 qui vérifie 1 Mo depuis la mémoire du RSP) dure
/// environ 0,7 s, que notre démarrage reconstruit ne passe pas. Sans ce temps, `osContInit` croit la console
/// allumée depuis moins de 500 ms et attend sur une minuterie, avant que le jeu ait préparé la liste (BattleTanx).
const DEMARRAGE: u32 = 0x0200_0000;

fn count(h: &Host) -> u32 {
    (h.now().wrapping_sub(h.cop0.count_base) / 2) as u32
}

fn schedule_timer(h: &mut Host) {
    let now = h.now();
    let delta = (h.cop0.reg[COMPARE] as u32).wrapping_sub(count(h));
    let delta = if delta == 0 { 1u64 << 32 } else { delta as u64 };
    h.cop0.timer_at = now + delta * 2;
    h.force_event();
}

pub extern "C" fn mfc0(_c: &mut Cpu, r: u32) -> u64 {
    let h = h();
    if h.cfg.log && r as usize == CAUSE && h.cop0.reg[CAUSE] & 0x7C != 0 {
        eprintln!("[cause] {:08x} epc {:08x}", h.cop0.reg[CAUSE] as u32, h.cop0.reg[EPC] as u32);
    }
    match r as usize {
        COUNT => count(h) as u64,
        RANDOM => {
            let w = h.cop0.reg[WIRED] as u64 & 31;
            let span = 32 - w;
            w + (h.now() / 2) % span.max(1)
        }
        CAUSE => {
            let mut v = h.cop0.reg[CAUSE];
            if h.mi_intr & h.mi_mask != 0 {
                v |= 0x400;
            }
            v
        }
        r => h.cop0.reg[r],
    }
}

pub extern "C" fn mtc0(c: &mut Cpu, r: u32, v: u64) {
    let h = h();
    match r as usize {
        COUNT => {
            h.cop0.count_base = h.now().wrapping_sub((v as u32 as u64) * 2);
            schedule_timer(h);
        }
        COMPARE => {
            h.cop0.reg[COMPARE] = v & 0xFFFF_FFFF;
            h.cop0.reg[CAUSE] &= !0x8000;
            schedule_timer(h);
        }
        STATUS => {
            h.cop0.reg[STATUS] = v & 0xFFFF_FFFF;
            c.fr = v & (1 << 26) != 0;
            static SANS_CU1: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            c.cu1 = v & (1 << 29) != 0 || *SANS_CU1.get_or_init(|| std::env::var_os("N64_SANS_CU1").is_some());
            // Les jeux masquent et démasquent les interruptions sans arrêt : on ne s'arrête que s'il y en a une à servir.
            if pending(h) {
                h.force_event();
            }
        }
        CAUSE => {
            h.cop0.reg[CAUSE] = (h.cop0.reg[CAUSE] & !0x300) | (v & 0x300);
            if pending(h) {
                h.force_event();
            }
        }
        RANDOM | 15 => {}
        r => h.cop0.reg[r] = v,
    }
}

pub fn eret_target(h: &mut Host) -> u32 {
    let s = &mut h.cop0.reg[STATUS];
    if *s & 4 != 0 {
        *s &= !4;
        h.cop0.reg[ERROREPC] as u32
    } else {
        *s &= !2;
        h.cop0.reg[EPC] as u32
    }
}

fn pending(h: &Host) -> bool {
    let s = h.cop0.reg[STATUS];
    if s & 1 == 0 || s & 6 != 0 {
        return false;
    }
    let mut ip = h.cop0.reg[CAUSE] & 0xFF00;
    if h.mi_intr & h.mi_mask != 0 {
        ip |= 0x400;
    }
    ip & s & 0xFF00 != 0
}

/// Entrée dans le gestionnaire du jeu (0x80000180) ; rend l'adresse où reprendre (`resume` si le gestionnaire y revient).
fn enter(c: &mut Cpu, epc: u32, code: u32, resume: u32) -> u32 {
    enter_at(c, epc, code, resume, 0x8000_0180)
}

fn enter_at(c: &mut Cpu, epc: u32, code: u32, resume: u32, vector: u32) -> u32 {
    let h = h();
    h.cop0.reg[EPC] = n64rt::sx(epc);
    h.cop0.reg[CAUSE] = (h.cop0.reg[CAUSE] & !0x8000_007C) | (code << 2) as u64;
    h.cop0.reg[STATUS] |= 2;
    match n64rt::run_until(c, vector, resume) {
        None => resume,
        Some(x) => x,
    }
}

/// Budget épuisé : événements datés, puis interruption si le jeu les accepte.
pub extern "C" fn event(c: &mut Cpu, pc: u32) -> u32 {
    let h = h();
    if h.cfg.log && h.frame < 3 {
        eprintln!("[évén] {pc:08x} ra {:08x}", c.r[31] as u32);
    }
    // N64_ECHANT : une adresse par image (où le jeu passe son temps).
    // Lu une seule fois : event() est un chemin chaud.
    static ECHANT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    static FILS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let echant = *ECHANT.get_or_init(|| std::env::var("N64_ECHANT").ok().map(|v| v.parse().unwrap_or(40)));
    if let Some(echant) = echant {
        static DER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        static CIBLE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if DER.swap(h.frame, std::sync::atomic::Ordering::Relaxed) != h.frame {
            let n = N.swap(0, std::sync::atomic::Ordering::Relaxed).max(1);
            // N64_ECHANT=0 : un événement au hasard dans l'image.
            CIBLE.store(if echant == 0 { h.frame.wrapping_mul(0x9E37_79B9) % n } else { echant }, std::sync::atomic::Ordering::Relaxed);
        }
        let echant = CIBLE.load(std::sync::atomic::Ordering::Relaxed);
        if N.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == echant {
            let (sp, ra, s0) = (c.r[29] as u32, c.r[31] as u32, c.r[16]);
            let pile: Vec<u32> = (0..12).map(|k| n64rt::lw(c, sp + 4 * k)).collect();
            eprintln!("[échant] image {} : {pc:08x} ra {ra:08x} s0 {s0:x} sp {sp:08x} pile {pile:08x?}", h.frame);
        }
    }
    let now = h.now();
    crate::io::events(h, now);
    if now >= h.cop0.timer_at {
        h.cop0.reg[CAUSE] |= 0x8000;
        h.cop0.timer_at = now + (1u64 << 33);
    }
    let next = crate::io::next_event(h).min(h.cop0.timer_at).min(now + 200_000);
    h.base = now;
    h.budget = (next - now).max(1) as i64;
    c.cycles = h.budget;
    if pending(h) {
        if *FILS.get_or_init(|| std::env::var_os("N64_FILS").is_some()) && h.frame < 400 {
            eprintln!("[irq] image {} mi {:02x} cause {:04x} pc {pc:08x}", h.frame, h.mi_intr & h.mi_mask, h.cop0.reg[CAUSE] as u32 & 0xFF00);
        }
        return enter(c, pc, 0, pc);
    }
    pc
}

pub extern "C" fn exception(c: &mut Cpu, pc: u32, code: u32) -> u32 {
    if h().cfg.log {
        eprintln!("[exception] {code} à {pc:08x}");
    }
    if code & 0xFF == 11 {
        // Coprocesseur 1 inutilisable : reprise sur l'instruction même (ou le saut, bit 0x100 = case de délai).
        let h = h();
        h.cop0.reg[EPC] = n64rt::sx(pc);
        h.cop0.reg[CAUSE] = (h.cop0.reg[CAUSE] & !0xB000_007C) | (11 << 2) | (1 << 28) | if code & 0x100 != 0 { 0x8000_0000 } else { 0 };
        h.cop0.reg[STATUS] |= 2;
        return match n64rt::run_until(c, 0x8000_0180, pc) {
            None => pc,
            Some(x) => x,
        };
    }
    enter(c, pc, code, pc + 4)
}

/// Lecture d'instruction à une adresse que le TLB ne traduit pas : exception TLBL (le jeu pose la page,
/// comme GoldenEye qui charge son code à la demande), puis reprise à `pc`.
pub fn tlb_fetch_miss(c: &mut Cpu, pc: u32) -> u32 {
    tlb_fetch_miss_a(c, pc, pc)
}

/// Défaut TLB en lisant l'instruction `bad` ; `pc` est l'instruction qui reprendra (le saut dont `bad` est
/// la case de délai quand ils diffèrent : bit BD de Cause, comme la console).
pub fn tlb_fetch_miss_a(c: &mut Cpu, pc: u32, bad: u32) -> u32 {
    let h = h();
    if h.cfg.log {
        eprintln!("[tlb] défaut d'instruction à {bad:08x}");
    }
    let exl = h.cop0.reg[STATUS] & 2 != 0;
    h.cop0.reg[BADVADDR] = n64rt::sx(bad);
    h.cop0.reg[4] = (h.cop0.reg[4] & !0x7F_FFF0) | (((bad >> 13) << 4) & 0x7F_FFF0) as u64;
    h.cop0.reg[ENTRYHI] = (h.cop0.reg[ENTRYHI] & 0xFF) | n64rt::sx(bad & !0x1FFF);
    // Entrée présente mais invalide : exception « TLB invalide », vecteur général 0x80000180 (GoldenEye y
    // charge la page depuis la cartouche). Aucune entrée : remplissage, vecteur 0x80000000, sauf si une
    // exception est déjà en cours.
    let present = h.cop0.tlb.iter().any(|e| {
        let half = (((e.mask as u32) >> 1) | 0xFFF) + 1;
        entry_pages(e).iter().any(|&(base, _)| bad.wrapping_sub(base) < half)
    });
    let vector = if exl || present { 0x8000_0180 } else { 0x8000_0000 };
    if bad != pc {
        h.cop0.reg[EPC] = n64rt::sx(pc);
        h.cop0.reg[CAUSE] = (h.cop0.reg[CAUSE] & !0x8000_007C) | 0x8000_0000 | (2 << 2);
        h.cop0.reg[STATUS] |= 2;
        return match n64rt::run_until(c, vector, pc) {
            None => pc,
            Some(x) => x,
        };
    }
    enter_at(c, pc, 2, pc, vector)
}

pub extern "C" fn cache(c: &mut Cpu, op: u32, a: u32) {
    if op & 3 != 0 {
        return; // cache D : rien à faire, la mémoire est toujours à jour
    }
    let h = h();
    match op >> 2 {
        0 => h.inval_all = true,
        4 => {
            if let Some(p) = crate::mem::phys(h, c, a) {
                touche(h, p & !31, 32);
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------- TLB

fn entry_pages(e: &Tlb) -> [(u32, u64); 2] {
    let half = (((e.mask as u32) >> 1) | 0xFFF) + 1;
    let base = (e.hi as u32) & !((e.mask as u32) | 0x1FFF);
    [(base, e.lo0), (base + half, e.lo1)]
}

pub fn tlb_translate(h: &mut Host, _c: &mut Cpu, a: u32) -> Option<u32> {
    for e in &h.cop0.tlb {
        let half = (((e.mask as u32) >> 1) | 0xFFF) + 1;
        for (base, lo) in entry_pages(e) {
            if lo & 2 != 0 && a.wrapping_sub(base) < half {
                return Some((((lo >> 6) as u32 & 0xF_FFFF) << 12) + (a - base));
            }
        }
    }
    if h.cfg.log {
        eprintln!("[tlb] défaut à {a:08x} ra {:08x} a0 {:08x} a1 {:08x} s0 {:08x} image {}", _c.r[31] as u32, _c.r[4] as u32, _c.r[5] as u32, _c.r[16] as u32, h.frame);
    }
    None
}

/// Écrit une entrée du TLB et ne refait que ses pages : GoldenEye en change des centaines de fois par image, et
/// chaque page dont la traduction change oblige à revérifier le code de son banc.
fn poser(h: &mut Host, k: usize, e: Tlb) {
    let avant = std::mem::replace(&mut h.cop0.tlb[k], e);
    let rd = h.mem.rdram.as_mut_ptr() as usize;
    for t in [avant, e] {
        let half = (((t.mask as u32) >> 1) | 0xFFF) + 1;
        for (base, _) in entry_pages(&t) {
            if (0x8000_0000..0xC000_0000).contains(&base) {
                continue;
            }
            for a in (0..half).step_by(1 << PAGE_SHIFT).map(|off| base.wrapping_add(off)) {
                // Si plusieurs entrées couvrent la page, la dernière compte.
                let lo = h.cop0.tlb.iter().rev().find_map(|e| {
                    let half = (((e.mask as u32) >> 1) | 0xFFF) + 1;
                    entry_pages(e).into_iter().rev().find(|&(b, lo)| lo & 2 != 0 && a.wrapping_sub(b) < half).map(|(b, lo)| ((((lo >> 6) as u32 & 0xF_FFFF) << 12) + (a - b), lo))
                });
                let (r, w) = match lo {
                    Some((p, lo)) if (p as usize) < crate::mem::RDRAM_SIZE => (rd + p as usize, if lo & 4 != 0 { rd + p as usize } else { 0 }),
                    _ => (0, 0),
                };
                let i = (a >> PAGE_SHIFT) as usize;
                if h.mem.rpages[i] != r {
                    h.mem.rpages[i] = r;
                    let b = (a >> 16) as usize;
                    h.mem.gens[b] = h.mem.gens[b].wrapping_add(1);
                }
                h.mem.wpages[i] = w;
            }
        }
    }
}

/// Du code a pu changer dans [phys, phys + len), vu directement ou par le TLB.
pub fn touche(h: &mut Host, phys: u32, len: u32) {
    h.mem.touch(phys, len);
    for e in &h.cop0.tlb {
        let half = (((e.mask as u32) >> 1) | 0xFFF) + 1;
        for (base, lo) in entry_pages(e) {
            let p = ((lo >> 6) as u32 & 0xF_FFFF) << 12;
            let (a, b) = (phys.max(p), (phys + len).min(p.saturating_add(half)));
            if lo & 2 != 0 && a < b {
                for bank in (base + (a - p)) >> 16..=(base + (b - 1 - p)) >> 16 {
                    let g = &mut h.mem.gens[bank as usize];
                    *g = g.wrapping_add(1);
                }
            }
        }
    }
}

pub extern "C" fn tlb_op(_c: &mut Cpu, f: u32) {
    let h = h();
    let r = &mut h.cop0.reg;
    match f {
        0x01 => {
            let e = h.cop0.tlb[(r[INDEX] & 31) as usize];
            r[PAGEMASK] = e.mask;
            r[ENTRYHI] = e.hi;
            r[ENTRYLO0] = e.lo0;
            r[ENTRYLO1] = e.lo1;
        }
        0x02 | 0x06 => {
            let i = if f == 0x02 { (r[INDEX] & 31) as usize } else { mfc0(_c, RANDOM as u32) as usize & 31 };
            let g = r[ENTRYLO0] & r[ENTRYLO1] & 1;
            if h.cfg.log {
                eprintln!("[tlb] écrit {i} : masque {:x} hi {:x} lo0 {:x} lo1 {:x}", r[PAGEMASK], r[ENTRYHI], r[ENTRYLO0], r[ENTRYLO1]);
            }
            let e = Tlb { mask: r[PAGEMASK] & 0x01FF_E000, hi: r[ENTRYHI] & !0x1FFF | (r[ENTRYHI] & 0xFF), lo0: r[ENTRYLO0] & !1 | g, lo1: r[ENTRYLO1] & !1 | g };
            poser(h, i, e);
        }
        0x08 => {
            let hi = r[ENTRYHI] as u32;
            let found = h.cop0.tlb.iter().position(|e| {
                let m = !((e.mask as u32) | 0x1FFF);
                (e.hi as u32 & m) == (hi & m) && (e.lo0 & 1 != 0 || (e.hi & 0xFF) == (hi as u64 & 0xFF))
            });
            r[INDEX] = match found {
                Some(i) => i as u64,
                None => 0x8000_0000,
            };
        }
        _ => {}
    }
}
