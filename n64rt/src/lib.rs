//! Interface entre le code MIPS recompilé et l'hôte : registres, mémoire, appels, interruptions.
//! Le code généré n'appelle que ce qui est ici ; l'hôte (n64native) remplit les tables et `Slow`.
#![allow(clippy::missing_safety_doc)]

/// Pages de 4 Ko sur tout l'espace virtuel 32 bits.
pub const PAGE_SHIFT: u32 = 12;
pub const PAGE_MASK: u32 = (1 << PAGE_SHIFT) - 1;
pub const PAGES: usize = 1 << (32 - PAGE_SHIFT);
/// Bancs de 64 Ko : chacun a une génération, avancée quand du code peut y avoir changé (DMA, cache I).
pub const BANK_SHIFT: u32 = 16;
pub const BANKS: usize = 1 << (32 - BANK_SHIFT);

/// La mémoire est rangée par mots de 32 bits dans l'ordre de l'hôte : un mot se lit tel quel,
/// un octet est à l'adresse ^ 3, un demi-mot à l'adresse ^ 2.
pub const B: usize = 3;
pub const H: usize = 2;

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Frame {
    /// Adresse de retour attendue et pile au moment de l'appel.
    pub ret: u32,
    pub sp: u32,
    /// Région qui appelle (`SANS_REGION` : l'hôte).
    pub region: u32,
}
pub const SANS_REGION: u32 = u32::MAX;
/// Adresse de retour d'un cadre dont le code a changé pendant l'appel : aucune vraie adresse n'est impaire.
pub const PERIME: u32 = 1;
/// `Cpu::unwind` : du code vient d'être invalidé, l'hôte doit revoir les cadres en cours.
pub const RELIRE: usize = usize::MAX;

#[repr(C)]
pub struct Cpu {
    pub r: [u64; 32],
    pub hi: u64,
    pub lo: u64,
    /// FPR en 64 bits. FR = 0 : le simple n° 2k+1 est la moitié haute de f[2k].
    pub f: [u64; 32],
    pub fcr31: u32,
    pub fr: bool,
    /// Status.CU1 : sinon toute instruction du FPU lève « coprocesseur inutilisable » (libultra ne sauve
    /// les FPR d'un fil qu'après cette exception).
    pub cu1: bool,
    pub ll: bool,
    /// Budget de cycles avant le prochain événement ; le code appelle `Slow::event` quand il est épuisé.
    pub cycles: i64,
    /// Page virtuelle → adresse hôte du début de page (0 : accès lent).
    pub rpages: *const usize,
    pub wpages: *const usize,
    /// Génération de chaque banc de 64 Ko (adresses virtuelles).
    pub gens: *const u32,
    /// Pile des appels natifs en cours (pour reprendre un fil sur l'un d'eux après un `eret`).
    pub ss: *mut Frame,
    pub ssn: usize,
    pub sscap: usize,
    /// Adresse de pile native sous laquelle on aplatit.
    pub pile_min: usize,
    /// Déroulement en cours vers le cadre `unwind - 1` (0 : aucun).
    pub unwind: usize,
    pub host: *mut (),
    pub slow: &'static Slow,
    /// Fonctions des régions et leur dernière génération validée, par numéro de région (appels directs).
    pub fns: *const RegionFn,
    pub vals: *const std::sync::atomic::AtomicU32,
    /// Fonctions d'aide appelées par le code traduit (voir `aide`).
    pub help: *const usize,
    /// Cycles rendus par `Slow::defaut` pour que l'accès lent qui suit ait lieu à l'heure exacte ; il les reprend.
    pub avance: i64,
}

/// Fonction d'une région (interface C : le code du jeu est dans une DLL chargée par le moteur).
pub type RegionFn = extern "C" fn(&mut Cpu, u32) -> u32;

/// Tout ce qui sort du chemin rapide.
#[repr(C)]
pub struct Slow {
    pub r8: extern "C" fn(&mut Cpu, u32) -> u8,
    pub r16: extern "C" fn(&mut Cpu, u32) -> u16,
    pub r32: extern "C" fn(&mut Cpu, u32) -> u32,
    pub r64: extern "C" fn(&mut Cpu, u32) -> u64,
    pub w8: extern "C" fn(&mut Cpu, u32, u8),
    pub w16: extern "C" fn(&mut Cpu, u32, u16),
    pub w32: extern "C" fn(&mut Cpu, u32, u32),
    pub w64: extern "C" fn(&mut Cpu, u32, u64),
    /// Budget épuisé au point `pc` (une étiquette) : événements, interruptions. Rend l'adresse où continuer.
    pub event: extern "C" fn(&mut Cpu, u32) -> u32,
    /// Exécute ce qui est à `pc` (recherche de la région) et rend l'adresse suivante.
    pub dispatch: extern "C" fn(&mut Cpu, u32) -> u32,
    pub mfc0: extern "C" fn(&mut Cpu, u32) -> u64,
    pub mtc0: extern "C" fn(&mut Cpu, u32, u64),
    /// tlbr, tlbwi, tlbwr, tlbp.
    pub tlb: extern "C" fn(&mut Cpu, u32),
    /// Rend l'adresse de reprise (change de fil au besoin).
    pub eret: extern "C" fn(&mut Cpu) -> u32,
    /// syscall / break / trap à l'adresse donnée : rend l'adresse suivante (gestionnaire d'exception).
    pub exception: extern "C" fn(&mut Cpu, u32, u32) -> u32,
    /// Instruction CACHE (op, adresse).
    pub cache: extern "C" fn(&mut Cpu, u32, u32),
    /// Instruction non traduite : erreur de construction signalée par l'hôte.
    pub unhandled: extern "C" fn(&mut Cpu, u32) -> u32,
    /// Marque `PERIME` les cadres dont le code a changé.
    pub relire: extern "C" fn(&mut Cpu),
    /// Donnée hors de KSEG0/1 dont la page n'est pas directe : (instruction, adresse, code d'exception, +0x100 dans une
    /// case de délai, cycles comptés d'avance dans les 16 bits hauts : voir `Cpu::avance`). Lève le défaut du TLB s'il y a lieu.
    pub defaut: extern "C" fn(&mut Cpu, u32, u32, u32),
}

// ---------------------------------------------------------------- mémoire

#[inline(always)]
fn rp(c: &Cpu, a: u32) -> usize {
    unsafe { *c.rpages.add((a >> PAGE_SHIFT) as usize) }
}
#[inline(always)]
fn wp(c: &Cpu, a: u32) -> usize {
    unsafe { *c.wpages.add((a >> PAGE_SHIFT) as usize) }
}

/// La page de `a` se lit directement (sinon : E/S, ou page que le TLB ne traduit pas).
#[inline(always)]
pub fn directe(c: &Cpu, a: u32) -> bool {
    rp(c, a) != 0
}

#[inline(always)]
pub fn lb(c: &mut Cpu, a: u32) -> u8 {
    let p = rp(c, a);
    if p != 0 {
        unsafe { *((p + ((a & PAGE_MASK) as usize ^ B)) as *const u8) }
    } else {
        (c.slow.r8)(c, a)
    }
}
#[inline(always)]
pub fn lh(c: &mut Cpu, a: u32) -> u16 {
    let p = rp(c, a);
    if p != 0 {
        unsafe { ((p + ((a & PAGE_MASK) as usize ^ H)) as *const u16).read_unaligned() }
    } else {
        (c.slow.r16)(c, a & !1)
    }
}
#[inline(always)]
pub fn lw(c: &mut Cpu, a: u32) -> u32 {
    let p = rp(c, a);
    if p != 0 {
        unsafe { ((p + (a & PAGE_MASK & !3) as usize) as *const u32).read_unaligned() }
    } else {
        (c.slow.r32)(c, a & !3)
    }
}
#[inline(always)]
pub fn ld(c: &mut Cpu, a: u32) -> u64 {
    let p = rp(c, a);
    if p != 0 {
        unsafe {
            let q = (p + (a & PAGE_MASK & !7) as usize) as *const u32;
            ((q.read_unaligned() as u64) << 32) | q.add(1).read_unaligned() as u64
        }
    } else {
        (c.slow.r64)(c, a & !7)
    }
}
#[inline(always)]
pub fn sb(c: &mut Cpu, a: u32, v: u8) {
    let p = wp(c, a);
    if p != 0 {
        unsafe { *((p + ((a & PAGE_MASK) as usize ^ B)) as *mut u8) = v }
    } else {
        (c.slow.w8)(c, a, v)
    }
}
#[inline(always)]
pub fn sh(c: &mut Cpu, a: u32, v: u16) {
    let p = wp(c, a);
    if p != 0 {
        unsafe { ((p + ((a & PAGE_MASK & !1) as usize ^ H)) as *mut u16).write_unaligned(v) }
    } else {
        (c.slow.w16)(c, a & !1, v)
    }
}
#[inline(always)]
pub fn sw(c: &mut Cpu, a: u32, v: u32) {
    let p = wp(c, a);
    if p != 0 {
        unsafe { ((p + (a & PAGE_MASK & !3) as usize) as *mut u32).write_unaligned(v) }
    } else {
        (c.slow.w32)(c, a & !3, v)
    }
}
#[inline(always)]
pub fn sd(c: &mut Cpu, a: u32, v: u64) {
    let p = wp(c, a);
    if p != 0 {
        unsafe {
            let q = (p + (a & PAGE_MASK & !7) as usize) as *mut u32;
            q.write_unaligned((v >> 32) as u32);
            q.add(1).write_unaligned(v as u32);
        }
    } else {
        (c.slow.w64)(c, a & !7, v)
    }
}

// Accès non alignés (gros-boutiste) : LWL/LWR/LDL/LDR/SWL/SWR/SDL/SDR.
pub fn lwl(c: &mut Cpu, a: u32, rt: u64) -> u64 {
    let w = lw(c, a);
    let s = (a & 3) * 8;
    let m = u32::MAX << s;
    ((rt as u32 & !m) | (w << s)) as i32 as i64 as u64
}
pub fn lwr(c: &mut Cpu, a: u32, rt: u64) -> u64 {
    let w = lw(c, a);
    let s = (3 - (a & 3)) * 8;
    let m = u32::MAX >> s;
    ((rt as u32 & !m) | (w >> s)) as i32 as i64 as u64
}
pub fn ldl(c: &mut Cpu, a: u32, rt: u64) -> u64 {
    let d = ld(c, a);
    let s = (a & 7) * 8;
    let m = u64::MAX << s;
    (rt & !m) | (d << s)
}
pub fn ldr(c: &mut Cpu, a: u32, rt: u64) -> u64 {
    let d = ld(c, a);
    let s = (7 - (a & 7)) * 8;
    let m = u64::MAX >> s;
    (rt & !m) | (d >> s)
}
pub fn swl(c: &mut Cpu, a: u32, rt: u64) {
    let w = lw(c, a);
    let s = (a & 3) * 8;
    let m = u32::MAX >> s;
    sw(c, a, (w & !m) | ((rt as u32) >> s));
}
pub fn swr(c: &mut Cpu, a: u32, rt: u64) {
    let w = lw(c, a);
    let s = (3 - (a & 3)) * 8;
    let m = u32::MAX << s;
    sw(c, a, (w & !m) | ((rt as u32) << s));
}
pub fn sdl(c: &mut Cpu, a: u32, rt: u64) {
    let d = ld(c, a);
    let s = (a & 7) * 8;
    let m = u64::MAX >> s;
    sd(c, a, (d & !m) | (rt >> s));
}
pub fn sdr(c: &mut Cpu, a: u32, rt: u64) {
    let d = ld(c, a);
    let s = (7 - (a & 7)) * 8;
    let m = u64::MAX << s;
    sd(c, a, (d & !m) | (rt << s));
}

// ---------------------------------------------------------------- entiers

#[inline(always)]
pub fn sx(v: u32) -> u64 {
    v as i32 as i64 as u64
}
pub fn div(c: &mut Cpu, a: u64, b: u64) {
    let (a, b) = (a as i32, b as i32);
    let (q, r) = if b == 0 {
        (if a < 0 { 1 } else { -1 }, a)
    } else {
        (a.wrapping_div(b), a.wrapping_rem(b))
    };
    c.lo = sx(q as u32);
    c.hi = sx(r as u32);
}
pub fn divu(c: &mut Cpu, a: u64, b: u64) {
    let (a, b) = (a as u32, b as u32);
    let (q, r) = if b == 0 { (u32::MAX, a) } else { (a / b, a % b) };
    c.lo = sx(q);
    c.hi = sx(r);
}
pub fn ddiv(c: &mut Cpu, a: u64, b: u64) {
    let (a, b) = (a as i64, b as i64);
    let (q, r) = if b == 0 { (if a < 0 { 1 } else { -1 }, a) } else { (a.wrapping_div(b), a.wrapping_rem(b)) };
    c.lo = q as u64;
    c.hi = r as u64;
}
pub fn ddivu(c: &mut Cpu, a: u64, b: u64) {
    let (q, r) = if b == 0 { (u64::MAX, a) } else { (a / b, a % b) };
    c.lo = q;
    c.hi = r;
}
#[inline(always)]
pub fn mult(c: &mut Cpu, a: u64, b: u64) {
    let p = (a as i32 as i64).wrapping_mul(b as i32 as i64);
    c.lo = sx(p as u32);
    c.hi = sx((p >> 32) as u32);
}
#[inline(always)]
pub fn multu(c: &mut Cpu, a: u64, b: u64) {
    let p = (a as u32 as u64) * (b as u32 as u64);
    c.lo = sx(p as u32);
    c.hi = sx((p >> 32) as u32);
}
#[inline(always)]
pub fn dmult(c: &mut Cpu, a: u64, b: u64) {
    let p = (a as i64 as i128) * (b as i64 as i128);
    c.lo = p as u64;
    c.hi = (p >> 64) as u64;
}
#[inline(always)]
pub fn dmultu(c: &mut Cpu, a: u64, b: u64) {
    let p = (a as u128) * (b as u128);
    c.lo = p as u64;
    c.hi = (p >> 64) as u64;
}

// ---------------------------------------------------------------- flottants

#[inline(always)]
pub fn fs(c: &Cpu, i: usize) -> f32 {
    f32::from_bits(fsw(c, i))
}
#[inline(always)]
pub fn fsw(c: &Cpu, i: usize) -> u32 {
    if c.fr || i & 1 == 0 {
        c.f[i] as u32
    } else {
        (c.f[i & !1] >> 32) as u32
    }
}
#[inline(always)]
pub fn set_fsw(c: &mut Cpu, i: usize, v: u32) {
    if c.fr || i & 1 == 0 {
        c.f[i] = (c.f[i] & !0xFFFF_FFFF) | v as u64;
    } else {
        let j = i & !1;
        c.f[j] = (c.f[j] & 0xFFFF_FFFF) | ((v as u64) << 32);
    }
}
#[inline(always)]
pub fn set_fs(c: &mut Cpu, i: usize, v: f32) {
    set_fsw(c, i, v.to_bits())
}
#[inline(always)]
pub fn fdw(c: &Cpu, i: usize) -> u64 {
    c.f[if c.fr { i } else { i & !1 }]
}
#[inline(always)]
pub fn fd(c: &Cpu, i: usize) -> f64 {
    f64::from_bits(fdw(c, i))
}
#[inline(always)]
pub fn set_fdw(c: &mut Cpu, i: usize, v: u64) {
    let j = if c.fr { i } else { i & !1 };
    c.f[j] = v;
}
#[inline(always)]
pub fn set_fd(c: &mut Cpu, i: usize, v: f64) {
    set_fdw(c, i, v.to_bits())
}
/// Arrondi selon FCR31 (bits RM) vers un entier.
#[inline(always)]
pub fn round_rm(c: &Cpu, v: f64) -> f64 {
    match c.fcr31 & 3 {
        0 => v.round_ties_even(),
        1 => v.trunc(),
        2 => v.ceil(),
        _ => v.floor(),
    }
}
/// Conversion vers un entier 32 bits ; hors bornes, la valeur que donne le R4300 sans exception.
#[inline(always)]
pub fn to_w(v: f64) -> u32 {
    if v.is_nan() || v >= 2147483648.0 || v < -2147483648.0 {
        0x7FFF_FFFF
    } else {
        v as i32 as u32
    }
}
#[inline(always)]
pub fn to_l(v: f64) -> u64 {
    if v.is_nan() || v >= 9.223372036854776e18 || v < -9.223372036854776e18 {
        0x7FFF_FFFF_FFFF_FFFF
    } else {
        v as i64 as u64
    }
}
#[inline(always)]
pub fn set_cc(c: &mut Cpu, b: bool) {
    if b {
        c.fcr31 |= 1 << 23
    } else {
        c.fcr31 &= !(1 << 23)
    }
}
#[inline(always)]
pub fn cc(c: &Cpu) -> bool {
    c.fcr31 & (1 << 23) != 0
}
/// Comparaison C.cond.fmt : bits de cond (0..15) appliqués à (a, b).
#[inline(always)]
pub fn fcmp(cond: u32, a: f64, b: f64) -> bool {
    let un = a.is_nan() || b.is_nan();
    let r = (cond & 1 != 0 && un) || (cond & 2 != 0 && !un && a == b) || (cond & 4 != 0 && !un && a < b);
    r
}

// ---------------------------------------------------------------- appels et retours

#[inline(always)]
/// Adresses de retour des derniers appels en cours (rapport de plantage).
pub fn derniers_appels(c: &Cpu) -> String {
    (c.ssn.saturating_sub(8)..c.ssn).rev().map(|i| unsafe { format!("{:08x} ", (*c.ss.add(i)).ret) }).collect()
}

fn push(c: &mut Cpu, ret: u32, region: u32) {
    if c.ssn == c.sscap {
        panic!("pile d'appels natifs pleine ({} cadres)", c.sscap);
    }
    unsafe { *c.ss.add(c.ssn) = Frame { ret, sp: c.r[29] as u32, region } };
    c.ssn += 1;
}

#[inline(always)]
fn pleine(c: &Cpu) -> bool {
    let ici = 0u8;
    c.ssn == c.sscap || (&ici as *const u8 as usize) < c.pile_min
}

/// Pile native pleine (appels qui ne reviennent jamais) : on redescend au cadre de base, qui reprend à `target`.
/// Les retours vers les cadres abandonnés passent ensuite par la table, comme un saut ordinaire.
#[cold]
fn aplatir(c: &mut Cpu, target: u32) -> Option<u32> {
    revoir(c);
    c.unwind = 1;
    Some(target)
}

/// Cherche un cadre (sous le cadre courant) qui attend `r` avec la pile actuelle.
#[cold]
fn find(c: &Cpu, r: u32, below: usize) -> Option<usize> {
    let sp = c.r[29] as u32;
    (0..below).rev().find(|&i| {
        let f = unsafe { *c.ss.add(i) };
        f.ret == r && f.sp == sp
    })
}

/// Sert une demande de relecture des cadres (cache d'instructions vidé pendant l'appel).
pub fn revoir(c: &mut Cpu) {
    if c.unwind == RELIRE {
        c.unwind = 0;
        (c.slow.relire)(c);
    }
}

/// Fin d'un appel : `r` est ce qu'a rendu l'appelé. Rend `None` pour continuer après l'appel,
/// `Some(x)` pour rendre `x` plus haut (déroulement vers un cadre plus ancien).
#[inline(always)]
fn finish(c: &mut Cpu, mut r: u32, ret: u32) -> Option<u32> {
    let me = c.ssn - 1;
    loop {
        if c.unwind != 0 {
            if c.unwind == RELIRE {
                revoir(c);
                continue;
            }
            if c.unwind - 1 == me {
                c.unwind = 0;
                break;
            }
            c.ssn = me;
            return Some(r);
        }
        if r == ret {
            break;
        }
        match find(c, r, me) {
            Some(d) => {
                c.unwind = d + 1;
                c.ssn = me;
                return Some(r);
            }
            // Saut sortant de l'appelé (appel terminal, longjmp vers ce cadre…) : on l'exécute ici.
            None => r = (c.slow.dispatch)(c, r),
        }
    }
    c.ssn = me;
    // Cadre périmé (1080 Snowboarding relie ses modules pendant l'appel) : la suite est prise dans le nouveau code.
    // Page du TLB retirée pendant l'appel (GoldenEye) : l'aiguillage lève le défaut, comme la console au retour.
    if r == ret && unsafe { (*c.ss.add(me)).ret } == ret && (ret >> 30 == 2 || directe(c, ret)) {
        None
    } else {
        Some(r)
    }
}

/// `jal` vers une fonction connue.
#[inline(always)]
pub fn call(c: &mut Cpu, f: RegionFn, target: u32, ret: u32, region: u32) -> Option<u32> {
    if pleine(c) {
        return aplatir(c, target);
    }
    push(c, ret, region);
    let r = if c.cycles > 0 {
        f(c, target)
    } else {
        // L'événement a pu retirer ou changer le code appelé : repris par l'aiguillage.
        evenement(c, target).unwrap_or_else(|| (c.slow.dispatch)(c, target))
    };
    finish(c, r, ret)
}

/// Chaque appel sert les événements dus, à l'adresse appelée. `Some` : l'hôte veut aller ailleurs.
#[inline(always)]
fn evenement(c: &mut Cpu, pc: u32) -> Option<u32> {
    if c.cycles > 0 {
        return None;
    }
    let r = (c.slow.event)(c, pc);
    (r != pc).then_some(r)
}

#[inline(never)]
pub fn call_dyn(c: &mut Cpu, target: u32, ret: u32, region: u32) -> Option<u32> {
    if pleine(c) && c.ssn > 1 {
        return aplatir(c, target);
    }
    push(c, ret, region);
    let r = match evenement(c, target) {
        None => (c.slow.dispatch)(c, target),
        Some(r) => r,
    };
    finish(c, r, ret)
}
/// Pour l'hôte : exécute depuis `pc` jusqu'au retour vers `ret` (interruption, démarrage).
pub fn run_until(c: &mut Cpu, pc: u32, ret: u32) -> Option<u32> {
    call_dyn(c, pc, ret, SANS_REGION)
}

/// Table à clés entières déjà bien réparties (adresses de code, empreintes) : une multiplication suffit, là où le hachage
/// de la bibliothèque standard coûte plus que la recherche (900 recherches de code par image dans Super Mario 64).
pub type Table<K, V> = std::collections::HashMap<K, V, std::hash::BuildHasherDefault<Hache>>;
#[derive(Default)]
pub struct Hache(u64);
impl std::hash::Hasher for Hache {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, octets: &[u8]) {
        octets.iter().for_each(|&o| self.write_u64(o as u64));
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        let p = (self.0 ^ v) as u128 * 0x9E37_79B9_7F4A_7C15;
        self.0 = p as u64 ^ (p >> 64) as u64;
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}

/// Génération d'un banc (garde des appels directs vers du code qui peut avoir été remplacé).
#[inline(always)]
pub fn gen(c: &Cpu, a: u32) -> u32 {
    unsafe { *c.gens.add((a >> BANK_SHIFT) as usize) }
}

/// Budget épuisé à l'étiquette `pc`.
#[inline(always)]
pub fn tick(c: &mut Cpu, n: i64, pc: u32) -> Option<u32> {
    c.cycles -= n;
    if c.cycles <= 0 {
        let r = (c.slow.event)(c, pc);
        if r != pc {
            return Some(r);
        }
    }
    None
}

/// Boucle sur elle-même (`b .`) : on passe directement au prochain événement.
#[inline(always)]
pub fn idle(c: &mut Cpu, pc: u32) -> Option<u32> {
    c.cycles = 0;
    let r = (c.slow.event)(c, pc);
    if r != pc {
        return Some(r);
    }
    None
}

/// Table d'une image recompilée : points d'entrée et ce qu'ils attendent en mémoire.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Region {
    pub f: RegionFn,
    /// Plages d'instructions couvertes et empreinte de leur contenu.
    pub spans: &'static [(u32, u32)],
    pub hash: u64,
    /// Étiquettes (points d'entrée acceptés).
    pub labels: &'static [u32],
    /// Bancs de 64 Ko couverts (adresse de début de banc).
    pub banks: &'static [u32],
    /// Dernière génération validée (somme des générations des bancs couverts).
    pub valid: &'static std::sync::atomic::AtomicU32,
}

/// Empreinte FNV-1a 64 des mots d'instruction (en valeur).
pub fn hash_words(words: impl Iterator<Item = u32>, mut h: u64) -> u64 {
    for w in words {
        h ^= w as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}
pub const HASH0: u64 = 0xcbf2_9ce4_8422_2325;

/// Ce qu'exporte la DLL d'un jeu (`n64_jeu`).
#[repr(C)]
pub struct Game {
    /// Version de cette interface : le moteur refuse une DLL d'une autre version.
    pub abi: u32,
    pub regions: *const Region,
    pub count: usize,
}
pub const ABI: u32 = 2;

// ---------------------------------------------------------------- aides du code traduit (Cranelift)

/// Numéros des aides dans `Cpu::help`. Une aide qui rend une adresse encodée rend `AUCUNE` pour « continuer ».
pub mod aide {
    pub const CALL_REGION: usize = 0;
    pub const CALL_DYN: usize = 1;
    pub const LWL: usize = 2;
    pub const LWR: usize = 3;
    pub const LDL: usize = 4;
    pub const LDR: usize = 5;
    pub const SWL: usize = 6;
    pub const SWR: usize = 7;
    pub const SDL: usize = 8;
    pub const SDR: usize = 9;
    pub const DIV: usize = 10;
    pub const DIVU: usize = 11;
    pub const DDIV: usize = 12;
    pub const DDIVU: usize = 13;
    pub const ROUND_RM: usize = 14;
    /// Arrondis : par des aides, car sans SSE4.1 Cranelift appellerait une fonction externe.
    pub const NEAREST: usize = 15;
    pub const CEIL: usize = 16;
    pub const FLOOR: usize = 17;
    /// Boucle d'attente « jal ; nop ; b » (Doom, Pokémon Stadium) : voir `h_repos`.
    pub const REPOS: usize = 18;
    pub const N: usize = 19;
}
pub const AUCUNE: u64 = u64::MAX;

fn enc(r: Option<u32>) -> u64 {
    r.map_or(AUCUNE, |x| x as u64)
}
extern "C" fn h_call_region(c: &mut Cpu, ri: u32, g: u32, target: u32, ret: u32, region: u32) -> u64 {
    let v = unsafe { &*c.vals.add(ri as usize) };
    enc(if v.load(std::sync::atomic::Ordering::Relaxed) == g { call(c, unsafe { *c.fns.add(ri as usize) }, target, ret, region) } else { call_dyn(c, target, ret, region) })
}
extern "C" fn h_call_dyn(c: &mut Cpu, target: u32, ret: u32, region: u32) -> u64 {
    enc(call_dyn(c, target, ret, region))
}
macro_rules! charge {
    ($n:ident, $f:ident) => {
        extern "C" fn $n(c: &mut Cpu, a: u32, rt: u64) -> u64 {
            $f(c, a, rt)
        }
    };
}
macro_rules! range {
    ($n:ident, $f:ident) => {
        extern "C" fn $n(c: &mut Cpu, a: u32, rt: u64) {
            $f(c, a, rt)
        }
    };
}
macro_rules! division {
    ($n:ident, $f:ident) => {
        extern "C" fn $n(c: &mut Cpu, a: u64, b: u64) {
            $f(c, a, b)
        }
    };
}
charge!(h_lwl, lwl);
charge!(h_lwr, lwr);
charge!(h_ldl, ldl);
charge!(h_ldr, ldr);
range!(h_swl, swl);
range!(h_swr, swr);
range!(h_sdl, sdl);
range!(h_sdr, sdr);
division!(h_div, div);
division!(h_divu, divu);
division!(h_ddiv, ddiv);
division!(h_ddivu, ddivu);
extern "C" fn h_round_rm(c: &mut Cpu, v: f64) -> f64 {
    round_rm(c, v)
}

extern "C" fn h_nearest(_: &mut Cpu, v: f64) -> f64 {
    v.round_ties_even()
}
extern "C" fn h_ceil(_: &mut Cpu, v: f64) -> f64 {
    v.ceil()
}
extern "C" fn h_floor(_: &mut Cpu, v: f64) -> f64 {
    v.floor()
}

/// Tours de suite au même coût d'une boucle d'attente (voir `h_repos`).
static TOURS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Le jeu vient de lire une valeur qui avance avec le temps (ligne du VI, Count, reste du son) : la boucle en cours
/// l'attend peut-être, sans événement à la clé.
pub fn heure_lue() {
    TOURS.store(0, std::sync::atomic::Ordering::Relaxed);
}

/// Tour d'une boucle qui ne fait qu'appeler une fonction (le fil inactif qui rend la main). Quatre tours
/// de suite au même coût, sans événement entre eux ni lecture de l'heure : rien ne bouge plus, on passe au prochain événement.
extern "C" fn h_repos(c: &mut Cpu) {
    use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
    static AVANT: AtomicI64 = AtomicI64::new(0);
    static COUT: AtomicI64 = AtomicI64::new(0);
    if repos_atteint(c.cycles, AVANT.swap(c.cycles, Relaxed), &COUT, &TOURS) {
        c.cycles = 0;
    }
}

fn repos_atteint(cy: i64, avant: i64, cout: &std::sync::atomic::AtomicI64, tours: &std::sync::atomic::AtomicU32) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let k = avant - cy;
    if k != cout.swap(k, Relaxed) || !(1..3000).contains(&k) {
        tours.store(0, Relaxed);
        return false;
    }
    if tours.fetch_add(1, Relaxed) < 3 {
        return false;
    }
    tours.store(0, Relaxed);
    true
}

#[cfg(test)]
mod tests_repos {
    use std::sync::atomic::{AtomicI64, AtomicU32};
    fn joue(couts: &[i64]) -> Vec<bool> {
        let (c, t) = (AtomicI64::new(0), AtomicU32::new(0));
        let mut cy = 100_000;
        couts.iter().map(|k| { let a = cy; cy -= k; super::repos_atteint(cy, a, &c, &t) }).collect()
    }
    #[test]
    fn seulement_a_cout_constant() {
        assert_eq!(joue(&[200; 5]), [false, false, false, false, true]);
        assert!(joue(&[200, 210, 200, 210, 200, 210, 200]).iter().all(|x| !x));
        assert!(joue(&[-5000; 9]).iter().all(|x| !x));
        assert!(joue(&[50_000; 9]).iter().all(|x| !x));
    }
}

/// Table des aides, dans l'ordre de `aide`.
pub fn aides() -> &'static [usize; aide::N] {
    static T: std::sync::OnceLock<[usize; aide::N]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        [
            h_call_region as *const () as usize,
            h_call_dyn as *const () as usize,
            h_lwl as *const () as usize,
            h_lwr as *const () as usize,
            h_ldl as *const () as usize,
            h_ldr as *const () as usize,
            h_swl as *const () as usize,
            h_swr as *const () as usize,
            h_sdl as *const () as usize,
            h_sdr as *const () as usize,
            h_div as *const () as usize,
            h_divu as *const () as usize,
            h_ddiv as *const () as usize,
            h_ddivu as *const () as usize,
            h_round_rm as *const () as usize,
            h_nearest as *const () as usize,
            h_ceil as *const () as usize,
            h_floor as *const () as usize,
            h_repos as *const () as usize,
        ]
    })
}
