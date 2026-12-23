//! Moteur commun des jeux N64 recompilés : mémoire, fils (coroutines), exceptions, E/S, RSP, affichage.
//! Le code de chaque jeu est recompilé au lancement (n64recomp, Cranelift) : voir `charge`.
//! Aucun interpréteur : une adresse sans code recompilé est notée (image mémoire + graine), le jeu est
//! recompilé avec elle et continue.

pub mod audio;
pub mod charge;
pub mod cop0;
pub mod correctif;
pub mod etat;
pub mod etat_ui;
pub mod gfx;
pub mod io;
pub mod jpeg;
pub mod re2;
pub mod large;
pub mod plantage;
pub mod mem;
pub mod mods;
pub mod pack;
pub mod pause;
pub mod pif;
pub mod render;
pub mod retouches;
pub mod rsp;
pub mod save;
pub mod sortie;
pub mod video;
pub mod window;

use corosensei::stack::DefaultStack;
use corosensei::{Coroutine, CoroutineResult, Yielder};
use n64rt::{Cpu, Frame, Region, Slow};
use std::path::PathBuf;

pub struct Fiber {
    co: Option<Coroutine<(), usize, (), DefaultStack>>,
    yielder: *const Yielder<(), usize>,
    ss: Box<[Frame]>,
    ssn: usize,
    unwind: usize,
    /// Adresse rendue par `eret` quand ce fil reprend.
    resume: u32,
    /// Adresse sous laquelle la pile native est presque pleine.
    pile_min: usize,
}

pub struct Config {
    pub rom: PathBuf,
    /// Dossier du jeu : images et graines des adresses manquantes, sauvegardes.
    pub dir: PathBuf,
    /// Arrêt après ce nombre d'images (0 : jamais).
    pub frames: u64,
    pub headless: bool,
    pub log: bool,
    /// Dossier des mods du jeu (mods.rs), et correctifs choisis par le lanceur ; sans eux, ceux qui sont actifs.
    pub mods: Option<PathBuf>,
    pub correctifs: Option<String>,
}

pub struct Host {
    pub cfg: Config,
    /// Codes GameShark actifs, appliqués à chaque image.
    pub codes: Vec<mods::Code>,
    pub mem: mem::Mem,
    /// Adresses manquantes déjà traitées par une recompilation.
    recompiled: std::collections::HashSet<(u32, u64)>,
    /// Dernière adresse passée par `unhandled`, à quelle image, et combien de fois de suite.
    impasse: (u32, u32, u32),
    /// Programme découvert et tables de code (complétés en cours de partie).
    pub jeu: Option<charge::Jeu>,
    pub cpu: Box<Cpu>,
    fibers: Vec<Box<Fiber>>,
    cur: usize,
    /// État instantané repris (etat.rs) : adresse d'où le jeu repart, sur un fil neuf.
    pub reprise: Option<u32>,
    /// Toute la cache I est à invalider (osInvalICache par index) : appliqué au prochain aiguillage.
    pub inval_all: bool,

    /// Temps en cycles : `base` au dernier recalage, `budget` donné au code depuis.
    pub base: u64,
    pub budget: i64,
    pub cop0: cop0::Cop0,

    pub mi_mode: u32,
    pub mi_intr: u32,
    pub mi_mask: u32,
    pub io: io::Io,
    pub pif: pif::Pif,
    pub save: save::Save,
    pub rsp: rsp::Rsp,
    pub pal: bool,
    pub gfx: gfx::Gfx,
    pub renderer: Option<render::Renderer>,
    pub no_gpu: bool,
    pub audio: audio::Audio,
    pub live: Option<video::Live>,
    pub frame: u64,
    /// Cycles passés (bilan de fin) : tâches graphiques, son, envoi au GPU (compris dans la première).
    pub temps: [u64; 3],
    pub debut: u64,
}

static mut HOST: *mut Host = std::ptr::null_mut();

#[inline(always)]
#[allow(static_mut_refs)]
pub fn h() -> &'static mut Host {
    unsafe { &mut *HOST }
}
/// L'hôte s'il existe déjà (rapport de plantage).
#[allow(static_mut_refs)]
pub fn hote() -> Option<&'static Host> {
    unsafe { HOST.as_ref() }
}

pub const MI_SP: u32 = 1;
pub const MI_SI: u32 = 2;
pub const MI_AI: u32 = 4;
pub const MI_VI: u32 = 8;
pub const MI_PI: u32 = 16;
pub const MI_DP: u32 = 32;

impl Host {
    /// Temps courant en cycles.
    pub fn now(&self) -> u64 {
        self.base + (self.budget - self.cpu.cycles).max(0) as u64
    }
    pub fn raise(&mut self, bits: u32) {
        self.mi_intr |= bits;
        self.force_event();
    }
    /// Fait passer le code par `event` au prochain point de contrôle, sans avancer l'horloge.
    pub fn force_event(&mut self) {
        if self.cpu.cycles > 0 {
            self.budget -= self.cpu.cycles;
            self.cpu.cycles = 0;
        }
    }
    /// Un événement vient d'être daté : le prochain arrêt du jeu est avancé s'il devait passer après.
    pub fn avancer(&mut self, date: u64) {
        let trop = self.cpu.cycles - date.saturating_sub(self.now()).min(i64::MAX as u64) as i64;
        if self.cpu.cycles > 0 && trop > 0 {
            self.budget -= trop;
            self.cpu.cycles -= trop;
        }
    }
    pub fn lower(&mut self, bits: u32) {
        self.mi_intr &= !bits;
    }
}

static SLOW: Slow = Slow {
    r8: mem::r8,
    r16: mem::r16,
    r32: mem::r32,
    r64: mem::r64,
    w8: mem::w8,
    w16: mem::w16,
    w32: mem::w32,
    w64: mem::w64,
    event: cop0::event,
    dispatch,
    mfc0: cop0::mfc0,
    mtc0: cop0::mtc0,
    tlb: cop0::tlb_op,
    eret,
    exception: cop0::exception,
    cache: cop0::cache,
    unhandled,
    relire,
    defaut: cop0::defaut,
};

// ---------------------------------------------------------------- aiguillage

fn posee(c: &Cpu, r: &Region) -> bool {
    r.spans.iter().all(|&(s, l)| s >> 30 == 2 || (s >> 12..=(s + l - 4) >> 12).all(|p| n64rt::directe(c, p << 12)))
}

/// Le jeu a vidé du cache d'instructions : les appels en cours dont la région n'a plus le même contenu reprendront
/// dans le nouveau code, comme sur la console, au lieu de finir dans l'ancien.
/// shortcut: les cadres posés par l'hôte (interruptions) ne sont pas revus, à faire si un jeu modifie une fonction interrompue.
extern "C" fn relire(c: &mut Cpu) {
    let h = h();
    if h.inval_all {
        h.inval_all = false;
        h.mem.touch_all();
    }
    h.fibers[h.cur].ssn = c.ssn;
    let j = h.jeu.as_mut().unwrap();
    for f in &mut h.fibers {
        let n = f.ssn;
        for cadre in &mut f.ss[..n] {
            let k = cadre.region as usize;
            let Some(Some(r)) = j.regions.get(k) else { continue };
            if cadre.ret != n64rt::PERIME && !valid(c, r, &mut j.faux[k]) && posee(c, r) {
                cadre.ret = n64rt::PERIME;
            }
        }
    }
}

fn valid(c: &mut Cpu, r: &Region, faux: &mut u32) -> bool {
    let g = r.banks.iter().fold(0u32, |s, &b| s.wrapping_add(n64rt::gen(c, b)));
    if r.valid.load(std::sync::atomic::Ordering::Relaxed) == g {
        return true;
    }
    if *faux == g {
        return false;
    }
    let mut hsh = n64rt::HASH0;
    // Une page du TLB pas posée (GoldenEye charge son code à la demande) : inutile de lire le reste.
    let posee = posee(c, r);
    if posee {
        for &(s, l) in r.spans {
            hsh = n64rt::hash_words((s..s + l).step_by(4).map(|a| n64rt::lw(c, a)), hsh);
        }
    }
    if posee && hsh == r.hash {
        r.valid.store(g, std::sync::atomic::Ordering::Relaxed);
        let h = h();
        for &(s, l) in r.spans {
            h.mem.proteger(s, l, h.frame as u64);
        }
        true
    } else {
        *faux = g;
        false
    }
}

pub extern "C" fn dispatch(c: &mut Cpu, pc: u32) -> u32 {
    let h = h();
    if h.inval_all {
        h.inval_all = false;
        h.mem.touch_all();
    }
    match trouver(h, c, pc, false) {
        Some(f) => f(c, pc),
        None => missing(c, pc),
    }
}

/// Région en service qui entre en `pc` et correspond à la mémoire (`relire` : sans croire les refus déjà notés).
fn trouver(h: &mut Host, c: &mut Cpu, pc: u32, relire: bool) -> Option<n64rt::RegionFn> {
    let j = h.jeu.as_mut().unwrap();
    let case = &mut j.proches[(pc >> 2) as usize & 1023];
    if case.0 == pc && !relire {
        let k = case.1 as usize;
        if let Some(r) = j.regions[k].as_ref().filter(|r| valid(c, r, &mut j.faux[k])) {
            return Some(r.f);
        }
    }
    let regions = j.labels.get(&pc)?;
    for &ri in regions {
        let Some(r) = &j.regions[ri as usize] else { continue };
        let faux = &mut j.faux[ri as usize];
        if relire {
            *faux = 0;
        }
        if valid(c, r, faux) {
            if ri == regions[0] {
                *case = (pc, ri);
            }
            return Some(r.f);
        }
    }
    None
}

/// Cycles du processeur consommés par ce fil : la mesure ne dépend pas des autres programmes en cours.
pub fn cycles() -> u64 {
    #[cfg(windows)]
    {
        extern "system" {
            fn GetCurrentThread() -> isize;
            fn QueryThreadCycleTime(fil: isize, cycles: *mut u64) -> i32;
        }
        let mut c = 0;
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut c) };
        c
    }
    #[cfg(not(windows))]
    {
        static T: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        T.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
}

/// Adresse sans code : on garde une image de la mémoire et l'adresse, on recompile tout le jeu avec elle
/// (environ une seconde) et on continue. Le code reste entièrement natif : rien n'est interprété.
fn missing(c: &mut Cpu, pc: u32) -> u32 {
    let h = h();
    if !matches!(pc >> 29, 4 | 5) && cop0::tlb_translate(h, c, pc).is_none() {
        // La boucle d'appel reprend à l'adresse rendue (`pc` une fois la page posée).
        return cop0::tlb_fetch_miss(c, pc);
    }
    let t_dump = std::time::Instant::now();
    // Code écrit par le processeur sans vider le cache d'instructions : aucune génération n'a changé.
    if let Some(f) = trouver(h, c, pc, true) {
        return f(c, pc);
    }
    // D'abord dans les images déjà connues (souvent le cas : code découvert mais pas encore compilé).
    // N64_LIRE=adresse[:mots] : mémoire vue par le jeu à chaque code manquant (diagnostic).
    if let Ok(v) = std::env::var("N64_LIRE") {
        let (a, n) = v.split_once(':').unwrap_or((&v, "8"));
        if let (Ok(a), Ok(n)) = (u32::from_str_radix(a, 16), n.parse::<u32>()) {
            eprintln!("[lire] {a:08x} : {:08x?}", (0..n).map(|k| n64rt::lw(c, a + 4 * k)).collect::<Vec<_>>());
        }
    }
    let cle = (pc, n64rt::hash_words((0..16).map(|k| n64rt::lw(c, pc.wrapping_add(4 * k))), 0x6b6e_6f77));
    if h.recompiled.insert(cle) {
        eprintln!("MANQUANT {pc:08x} (connu) à l'image {}", h.frame);
        match h.jeu.as_mut().unwrap().depuis_connu(pc, &mut |a| n64rt::lw(c, a)) {
            Ok(Some(nom)) => {
                use std::io::Write;
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(h.cfg.dir.join("seeds.txt")) {
                    let _ = writeln!(f, "{pc:08x} {nom}");
                }
                install(h, c);
                return dispatch(c, pc);
            }
            Ok(None) => {}
            Err(e) => eprintln!("recompilation : {e}"),
        }
    }
    // Dernier mot d'une page dont la suivante n'est pas posée : la case de délai d'un saut y est lue d'abord.
    if !matches!(pc >> 29, 4 | 5) && pc & 0xFFF == 0xFFC && cop0::tlb_translate(h, c, pc + 4).is_none() {
        return cop0::tlb_fetch_miss_a(c, pc, pc + 4);
    }
    let mut img: Vec<u8> = Vec::new();
    // Morceaux [base][longueur][mots] ; les pages de 4 Ko entièrement nulles sont omises (fichiers plus petits).
    let mut chunk = |base: u32, words: &mut dyn Iterator<Item = u32>| {
        let words: Vec<u32> = words.collect();
        let mut open: Option<usize> = None;
        for (k, page) in words.chunks(1024).enumerate() {
            if page.iter().all(|&w| w == 0) {
                open = None;
                continue;
            }
            let start = *open.get_or_insert_with(|| {
                let st = img.len();
                img.extend_from_slice(&(base + k as u32 * 4096).to_be_bytes());
                img.extend_from_slice(&0u32.to_be_bytes());
                st
            });
            for w in page {
                img.extend_from_slice(&w.to_be_bytes());
            }
            let n = (img.len() - start - 8) as u32;
            img[start + 4..start + 8].copy_from_slice(&n.to_be_bytes());
        }
    };
    // Seulement la mémoire autour de l'adresse (±256 Ko) : l'arrêt reste de l'ordre de la milliseconde,
    // absorbé par la marge de l'image. Ce qui est appelé plus loin sera récolté à son tour s'il manque.
    const FEN: u32 = 0x4_0000;
    match pc >> 29 {
        4 | 5 => {
            let p = pc & 0x1FFF_FFFF;
            let taille = (h.mem.rdram.len() * 4) as u32;
            if p >= taille {
                eprintln!("MANQUANT {pc:08x} : saut hors de la mémoire (ra {:08x})", c.r[31] as u32);
                video::vidage(h);
                std::process::exit(3);
            }
            let lo = p.saturating_sub(FEN) & !0xFFF;
            let hi = (p + FEN).min(taille) & !0xFFF;
            let seg = pc & 0xE000_0000;
            chunk(seg | lo, &mut h.mem.rdram[(lo / 4) as usize..(hi / 4) as usize].iter().copied());
        }
        _ => {
            // Code vu par le TLB.
            let base = pc.wrapping_sub(FEN) & !0xFFF;
            let words: Vec<u32> = (0..(2 * FEN / 4)).map(|k| base.wrapping_add(k * 4)).map(|a| if n64rt::directe(c, a) { n64rt::lw(c, a) } else { 0 }).collect();
            chunk(base, &mut words.into_iter());
        }
    }
    let hash = n64rt::hash_words(img.chunks(4).map(|w| u32::from_be_bytes(w.try_into().unwrap())), n64rt::HASH0);
    let name = format!("{hash:016x}");
    let idir = h.cfg.dir.join("images");
    let _ = std::fs::create_dir_all(&idir);
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(h.cfg.dir.join("seeds.txt")) {
        let _ = writeln!(f, "{pc:08x} {name}");
    }
    eprintln!("MANQUANT {pc:08x} (image {name}) à l'image {} ra {:08x} sp {:08x}", h.frame, c.r[31] as u32, c.r[29] as u32);
    // Même adresse avec la même mémoire après recompilation : non couverte, on s'arrête plutôt que de boucler.
    // (La même adresse avec un autre contenu est normale : un autre overlay chargé au même endroit.)
    if !h.recompiled.insert((pc, hash)) {
        eprintln!("MANQUANT {pc:08x} : toujours sans code après recompilation");
        eprintln!("  r {:08x?}", c.r.iter().map(|&r| r as u32).collect::<Vec<_>>());
        video::vidage(h);
        if h.cfg.log {
            eprintln!("  phys {:x?} mots {:08x?}", cop0::tlb_translate(h, c, pc), (0..8).map(|k| n64rt::lw(c, pc.wrapping_sub(16).wrapping_add(4 * k))).collect::<Vec<_>>());
            for (i, e) in h.cop0.tlb.iter().enumerate() { eprintln!("  tlb {i} {:x} {:x} {:x} {:x}", e.mask, e.hi, e.lo0, e.lo1); }
        }
        std::process::exit(3);
    }
    if std::env::var_os("N64_PROFIL").is_some() {
        eprintln!("[ajout] image {} Ko prise en {:.0} ms", img.len() >> 10, t_dump.elapsed().as_secs_f32() * 1000.0);
    }
    match h.jeu.as_mut().unwrap().ajouter(&img, name.clone(), pc) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("recompilation : {e}");
            std::process::exit(3);
        }
    }
    install(h, c);
    dispatch(c, pc)
}

/// Une fois par image : une tranche de découverte, et le code compilé en arrière-plan mis en service.
pub fn prechauffe(h: &mut Host) {
    let Some(j) = h.jeu.as_mut() else { return };
    // Découverte étalée : 2 ms par image au plus, dans la marge de l'image (le jeu en prend bien moins).
    j.travailler(std::time::Duration::from_millis(2));
    j.recevoir();
}

/// Met en service une nouvelle table de code (l'ancienne reste en mémoire : des appels y sont peut-être en cours).
fn install(h: &mut Host, c: &mut Cpu) {
    let j = h.jeu.as_ref().unwrap();
    c.fns = j.fns();
    c.vals = j.vals.as_ptr();
}

extern "C" fn unhandled(c: &mut Cpu, pc: u32) -> u32 {
    let w = n64rt::lw(c, pc);
    // Suite d'une région arrêtée là (code recopié par le jeu, autre contenu qu'à la découverte) : on passe
    // par la recherche normale, qui recompile au besoin. La même adresse sans fin dans une image : vraie impasse.
    let h = h();
    h.impasse = if (h.impasse.0, h.impasse.1) == (pc, h.frame as u32) { (pc, h.impasse.1, h.impasse.2 + 1) } else { (pc, h.frame as u32, 0) };
    if h.impasse.2 < 1000 {
        return dispatch(c, pc);
    }
    eprintln!("INSTRUCTION NON TRADUITE {pc:08x} : {w:08x} (ra {:08x})", c.r[31] as u32);
    std::process::exit(4);
}

// ---------------------------------------------------------------- fils

/// Cadres d'appels natifs par fil : au-delà, ou quand il reste moins de `PILE_RESTE` de pile native (une grosse
/// fonction traduite en prend beaucoup), la pile est aplatie (`aplatir`). Une pile qui déborde arrête le programme sans un mot.
const SS: usize = 8192;
const PILE_RESTE: usize = 2 << 20;

/// `evenement` : les interruptions dues sont servies d'abord (reprise d'un état instantané, pris juste avant elles).
fn new_fiber(h: &mut Host, pc: u32, evenement: bool) -> usize {
    let idx = h.fibers.len();
    let stack = DefaultStack::new(8 << 20).expect("pile de fil");
    let pile_min = corosensei::stack::Stack::limit(&stack).get() + PILE_RESTE;
    let co = Coroutine::with_stack(stack, move |y: &Yielder<(), usize>, ()| {
        let h = crate::h();
        h.fibers[idx].yielder = y;
        let c: *mut Cpu = &mut *h.cpu;
        let c = unsafe { &mut *c };
        let mut pc = if evenement { cop0::event(c, pc) } else { pc };
        loop {
            pc = dispatch(c, pc);
            n64rt::revoir(c);
            if c.unwind != 0 {
                panic!("déroulement vers un cadre absent ({pc:08x})");
            }
        }
    });
    h.fibers.push(Box::new(Fiber { co: Some(co), yielder: std::ptr::null(), ss: vec![Frame::default(); SS].into_boxed_slice(), ssn: 0, unwind: 0, resume: pc, pile_min }));
    idx
}

/// Quitte le fil courant pour `to` ; rend la main quand quelqu'un reprend ce fil.
fn switch_to(h: &mut Host, to: usize) {
    let me = h.cur;
    let f = &mut h.fibers[me];
    f.ssn = h.cpu.ssn;
    f.unwind = h.cpu.unwind;
    let y = f.yielder;
    unsafe { (*y).suspend(to) };
}

/// L'état d'une autre partie vient d'être repris : le fil courant s'arrête là pour toujours.
pub fn recommencer(h: &mut Host) {
    switch_to(h, usize::MAX);
}

fn find(ss: &[Frame], n: usize, ret: u32, sp: u32) -> Option<usize> {
    (0..n).rev().find(|&i| ss[i].ret == ret && ss[i].sp == sp)
}

/// `eret` : reprend le fil dont un cadre attend (adresse, pile) ; sinon c'est un fil qui démarre.
pub extern "C" fn eret(c: &mut Cpu) -> u32 {
    n64rt::revoir(c);
    let h = h();
    let target = cop0::eret_target(h);
    c.ll = false;
    let sp = c.r[29] as u32;
    let me = h.cur;
    if let Some(d) = find(&h.fibers[me].ss, c.ssn, target, sp) {
        c.unwind = d + 1;
        return target;
    }
    let other = (0..h.fibers.len()).find(|&i| i != me && find(&h.fibers[i].ss, h.fibers[i].ssn, target, sp).is_some());
    let to = match other {
        Some(i) => {
            let f = &mut h.fibers[i];
            let d = find(&f.ss, f.ssn, target, sp).unwrap();
            f.unwind = d + 1;
            f.resume = target;
            i
        }
        None => {
            if h.cfg.log {
                eprintln!("[fil] nouveau fil à {target:08x} sp {sp:08x} ({} fils)", h.fibers.len() + 1);
            }
            new_fiber(h, target, false)
        }
    };
    switch_to(h, to);
    let h = crate::h();
    h.fibers[h.cur].resume
}

fn run_fibers() -> ! {
    loop {
        let h = crate::h();
        let i = h.cur;
        let f: *mut Fiber = &mut *h.fibers[i];
        let f = unsafe { &mut *f };
        h.cpu.ss = f.ss.as_mut_ptr();
        h.cpu.ssn = f.ssn;
        h.cpu.sscap = f.ss.len();
        h.cpu.pile_min = f.pile_min;
        h.cpu.unwind = f.unwind;
        match f.co.as_mut().unwrap().resume(()) {
            CoroutineResult::Yield(usize::MAX) => {
                // Tous les fils sont abandonnés où ils sont : leurs piles ne tiennent rien d'autre que du code du jeu.
                h.fibers.iter_mut().filter_map(|f| f.co.as_mut()).for_each(|co| unsafe { co.force_reset() });
                h.fibers.clear();
                h.cpu.unwind = 0;
                let pc = h.reprise.take().unwrap();
                h.cur = new_fiber(h, pc, true);
            }
            CoroutineResult::Yield(next) => crate::h().cur = next,
            CoroutineResult::Return(()) => panic!("fil terminé"),
        }
    }
}

// ---------------------------------------------------------------- démarrage

/// Lance un jeu (ROM remise en gros-boutiste, mods de son dossier) : ne rend pas la main.
pub fn run(cfg: Config, rom: Vec<u8>, mods: Vec<mods::Mod>, jeu: charge::Jeu) -> ! {
    let pal = matches!(rom[0x3E], b'D' | b'F' | b'I' | b'P' | b'S' | b'U' | b'X' | b'Y' | b'H' | b'W');
    let ipl = n64recomp::rom::crc32(&rom[0x40..0x1000]);
    let (cic, seed) = match ipl {
        0x6170_A4A1 => (6101, 0x3F),
        0x0B05_0EE0 => (6103, 0x78),
        0x98BC_2C86 => (6105, 0x91),
        0xACC8_580A => (6106, 0x85),
        0x009E_9EA3 => (7102, 0x3F),
        _ => (6102, 0x3F),
    };
    let mem = mem::Mem::new(&rom);
    let cpu = Box::new(Cpu {
        r: [0; 32],
        hi: 0,
        lo: 0,
        f: [0; 32],
        fcr31: 0,
        fr: true,
        cu1: true,
        ll: false,
        cycles: 0,
        rpages: mem.rpages.as_ptr(),
        wpages: mem.wpages.as_ptr(),
        gens: mem.gens.as_ptr(),
        ss: std::ptr::null_mut(),
        ssn: 0,
        sscap: 0,
        pile_min: 0,
        unwind: 0,
        host: std::ptr::null_mut(),
        slow: &SLOW,
        fns: jeu.fns(),
        vals: jeu.vals.as_ptr(),
        help: n64rt::aides().as_ptr(),
        avance: 0,
    });
    let save = save::Save::new(&cfg, &rom);
    let no_gpu = std::env::var("N64_SANS_GPU").is_ok();
    // La préparation parcourt le jeu tel quel : ni codes ni textures.
    let actifs = |g| mods.iter().filter(move |m| m.actif && m.genre == g);
    let codes = if std::env::var_os("N64_EXPLORATION").is_some() { Vec::new() } else { actifs(mods::Genre::Code).map(|m| m.code.clone()).collect() };
    let packs: Vec<PathBuf> = actifs(mods::Genre::Textures).map(|m| m.chemin.clone()).collect();
    let host = Box::new(Host {
        cfg,
        codes,
        mem,
        recompiled: Default::default(),
        impasse: (1, 0, 0),
        jeu: Some(jeu),
        cpu,
        fibers: Vec::new(),
        cur: 0,
        reprise: None,
        inval_all: false,
        base: 0,
        budget: 0,
        cop0: cop0::Cop0::new(),
        mi_mode: 0,
        mi_intr: 0,
        mi_mask: 0,
        io: {
            let mut io = io::Io::new(pal);
            // Réglages du bus de la cartouche posés par l'IPL depuis l'en-tête (80 37 12 40).
            io.pi_dom[..4].copy_from_slice(&[rom[3] as u32, rom[2] as u32, (rom[1] & 15) as u32, (rom[1] >> 4) as u32]);
            io
        },
        pif: pif::Pif::new(cic, seed),
        save,
        rsp: rsp::Rsp { status: 1, ..Default::default() },
        pal,
        frame: 0,
        temps: Default::default(),
        debut: cycles(),
        gfx: Default::default(),
        renderer: None,
        no_gpu,
        audio: Default::default(),
        live: None,
    });
    unsafe { HOST = Box::into_raw(host) };
    let h = h();
    if !no_gpu {
        h.gfx.suivi = pack::Suivi::ouvrir(&rom, &packs);
    }
    eprintln!("CIC {cic} (IPL3 {ipl:08x}), {}, {} régions", if pal { "PAL" } else { "NTSC" }, h.jeu.as_ref().unwrap().regions.iter().flatten().count());
    boot(h, &rom, seed);
    io::schedule_first(h);
    run_fibers();
}

/// Ce que fait l'IPL3 : copie du premier Mo, variables système, registres de départ.
fn boot(h: &mut Host, rom: &[u8], seed: u32) {
    let entry = entry_point(rom);
    let phys = entry & 0x1FFF_FFFF;
    for k in 0..0x10_0000 / 4 {
        let o = 0x1000 + k * 4;
        h.mem.w32(phys + k as u32 * 4, u32::from_be_bytes(rom[o..o + 4].try_into().unwrap()));
    }
    for k in 0..0x1000 / 4 {
        h.mem.spmem[k] = u32::from_be_bytes(rom[k * 4..k * 4 + 4].try_into().unwrap());
    }
    // CIC 6101, 6102, 6103 et 7102 : la fin de l'IPL3 est recopiée en RDRAM 0 et exécutée de là ; ses limites sont dans
    // deux `addiu` (t0 début, t3 fin). Excitebike 64 en relit un mot (0xA0000284) et, s'il manque, écrase son propre code.
    let mot = |o: usize| u32::from_be_bytes(rom[o..o + 4].try_into().unwrap());
    if let Some(p) = [0x46C, 0x478].into_iter().find(|&p| mot(p) >> 16 == 0x2508 && mot(p + 4) >> 16 == 0x256B) {
        let (debut, fin) = (mot(p) as usize & 0xFFC, mot(p + 4) as usize & 0xFFC);
        for o in (debut..fin).step_by(4) {
            h.mem.w32((o - debut) as u32, mot(o));
        }
    }
    // CIC 6105 : après le vrai démarrage, la RDRAM contient en 0x2FE1C0 un mot du code de l'IPL3
    // (`sw s7,0x14(t0)`, ROM 0x750) ; Donkey Kong 64 le vérifie et se bloque s'il manque. Le démarrage étant
    // reproduit sans exécuter l'IPL3, ce mot est posé ici.
    if seed == 0x91 {
        h.mem.w32(0x2F_E1C0, u32::from_be_bytes(rom[0x750..0x754].try_into().unwrap()));
        // Le second (`sw t1,0x10(t0)`) : sans lui, Banjo-Tooie abîme ses propres données et son introduction ne part pas.
        h.mem.w32(0x2F_B1F4, 0xAD09_0010);
        // La fin de l'IPL3 6105 (ROM 0x554..0x888) est recopiée en RDRAM 4 et exécutée de là ; Perfect Dark
        // relit un de ses mots (0xA00002E8) et se bloque s'il manque.
        for o in (0x554..0x888).step_by(4) {
            h.mem.w32(o as u32 - 0x550, u32::from_be_bytes(rom[o..o + 4].try_into().unwrap()));
        }
        // Le démarrage 6105 laisse aussi ce petit programme dans l'IMEM du RSP (relu par Banjo-Tooie).
        let imem = [0x3c0d_bfc0, 0x8da8_07fc, 0x25ad_07c0, 0x3108_0080, 0x5500_fffc, 0x3c0d_bfc0, 0x8da8_0024, 0x3c0b_b000];
        for (k, w) in imem.into_iter().enumerate() {
            h.mem.spmem[0x1004 / 4 + k] = w;
        }
    }
    // CIC 6106 : la 2e partie de l'IPL3 (ROM 0x4F0..0x7AC) est chiffrée ; le démarrage la déchiffre en RDRAM 0
    // et l'y laisse. Yoshi's Story y relit un mot (0xA0000164) et se bloque s'il manque.
    if seed == 0x85 {
        let mut k = 0x85u32.wrapping_mul(0x260B_CD5).wrapping_add(1);
        for o in (0x4F0..0x7AC).step_by(4) {
            h.mem.w32(o as u32 - 0x4F0, u32::from_be_bytes(rom[o..o + 4].try_into().unwrap()) ^ k);
            k = k.wrapping_mul(0x260B_CD5);
        }
    }
    // osCicId (0x80000310) tel que l'IPL3 de chaque CIC l'écrit ; 6103 et 6106 remplissent aussi DMEM/IMEM de
    // 0xFFFFFFFF avec l'identifiant en IMEM[0]. Conker et Perfect Dark (6105) ne lancent leur fil principal
    // que si l'identifiant vaut 0x17D9. Le 6102 ne l'écrit pas.
    let cic_id = match seed {
        0x78 => Some(0x17D7),
        0x91 => Some(0x17D9),
        0x85 => Some(0x17D8),
        _ => None,
    };
    if let (Some(id), 0x78 | 0x85) = (cic_id, seed) {
        h.mem.spmem.fill(u32::MAX);
        h.mem.spmem[0x1000 / 4] = id;
    }
    let taille = if std::env::var_os("N64_RAM4").is_some() { 4 << 20 } else { mem::RDRAM_SIZE as u32 };
    let tv = if h.pal { 0 } else { 1 };
    for (a, v) in [(0x300, tv), (0x304, 0), (0x308, 0xB000_0000), (0x30C, 0), (0x310, cic_id.unwrap_or(seed)), (0x314, 0), (0x318, taille), (0x3F0, taille)] {
        h.mem.w32(a, v);
    }
    let c = &mut h.cpu;
    c.r[20] = tv as u64;
    c.r[22] = seed as u64;
    c.r[29] = n64rt::sx(0xA400_1FF0);
    c.r[31] = n64rt::sx(0xA400_1550);
    h.cop0.reg[12] = 0x3400_0000;
    h.cop0.reg[16] = 0x7006_E463;
    h.cop0.reg[15] = 0x0B22;
    let c: *mut Cpu = &mut *h.cpu;
    h.cpu.host = c as *mut ();
    let f = new_fiber(h, entry, false);
    h.cur = f;
}

/// Même règle que le recompilateur : le décalage CIC pour lequel le code d'entrée saute dans la zone copiée.
pub fn entry_point(rom: &[u8]) -> u32 {
    n64recomp::rom::find_entry(rom)
}

/// Joue une partie ; `args` comme en ligne de commande (le premier est le nom du programme).
pub fn principal(args: &[String]) {
    plantage::surveiller();
    let cfg = parse_args(args);
    let mods = cfg.mods.as_deref().map(mods::lister).unwrap_or_default();
    let jeu = (|| {
        let mods = if let Some(c) = &cfg.correctifs { mods::imposer(mods, c)? } else { mods };
        let r = n64recomp::rom::Rom::depuis(mods::contenu(&cfg.rom, &mods)?);
        mods::reserver(&cfg.dir, &r.data, &mods::fichiers(&cfg.rom, &mods), &mods)?;
        Ok::<_, String>((charge::charger(&r, &cfg.dir)?, r.data, mods))
    })();
    let (code, rom, mods) = match jeu {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{} : {e}", cfg.rom.display());
            std::process::exit(2);
        }
    };
    window::init_opts();
    if cfg.headless {
        run(cfg, rom, mods, code);
    }
    let title = format!("N64 natif — {}", cfg.rom.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    let dir = cfg.dir.clone();
    window::run(title, dir, Box::new(move || run(cfg, rom, mods, code)));
}

pub fn parse_args(a: &[String]) -> Config {
    let mut cfg = Config { rom: PathBuf::new(), dir: PathBuf::from("."), frames: 0, headless: false, log: false, mods: None, correctifs: None };
    let mut i = 1;
    while i < a.len() {
        match a[i].as_str() {
            "--dir" if i + 1 < a.len() => {
                i += 1;
                cfg.dir = PathBuf::from(&a[i]);
            }
            "--frames" if i + 1 < a.len() => {
                i += 1;
                cfg.frames = a[i].parse().unwrap_or(0);
            }
            "--mods" if i + 1 < a.len() => {
                i += 1;
                cfg.mods = Some(PathBuf::from(&a[i]));
            }
            "--correctifs" if i + 1 < a.len() => {
                i += 1;
                cfg.correctifs = Some(a[i].clone());
            }
            "--headless" => cfg.headless = true,
            "--log" => cfg.log = true,
            s => cfg.rom = PathBuf::from(s),
        }
        i += 1;
    }
    cfg
}
