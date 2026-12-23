//! États instantanés : toute la machine dans un fichier, repris au même point, même après avoir relancé le jeu.
//! Rien ne vient des piles natives : l'état est pris entre deux instructions du jeu, dont tous les registres sont alors dans
//! `Cpu`. À la reprise, un fil neuf part de cette adresse et les autres fils du jeu se recréent à leur prochain `eret`.
//! La sauvegarde de la cartouche et le Controller Pak n'en font pas partie : charger un vieil état n'efface pas une sauvegarde.

use crate::Host;
use n64rt::Cpu;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

const MAGIE: &[u8; 8] = b"ULTRAETA";
/// À changer dès que la liste des champs change : un état d'une autre version est refusé au lieu d'être mal lu.
const VERSION: u32 = 1;
pub const PLACES: usize = 6;

/// Demande en attente : n pour sauver la place n, -n pour la charger.
static DEMANDE: AtomicI32 = AtomicI32::new(0);
/// Dernier résultat pour l'affichage : numéro de la demande (en changeant), et ce qui s'est passé.
pub static SUIVI: std::sync::Mutex<Option<Suivi>> = std::sync::Mutex::new(None);
static NUMERO: AtomicU32 = AtomicU32::new(0);

#[derive(Clone)]
pub struct Suivi {
    pub numero: u32,
    pub place: usize,
    pub charge: bool,
    /// Erreur à montrer, sinon l'image de l'état.
    pub resultat: Result<Vignette, String>,
}

#[derive(Clone)]
pub struct Vignette {
    pub l: usize,
    pub h: usize,
    pub rvb: Vec<u8>,
    /// Secondes depuis 1970.
    pub date: u64,
}

pub fn demander(place: usize, charge: bool) {
    DEMANDE.store(if charge { -(place as i32) } else { place as i32 }, Ordering::Relaxed);
}

pub fn chemin(dir: &Path, place: usize) -> PathBuf {
    dir.join("etats").join(format!("etat-{place}.bin"))
}

// ---------------------------------------------------------------- lecture et écriture par le même chemin

/// Un seul parcours des champs sert à écrire et à relire : les deux ne peuvent pas diverger.
pub struct Flux {
    pub lire: bool,
    o: Vec<u8>,
    p: usize,
    pub court: bool,
}

impl Flux {
    pub fn octets(&mut self, v: &mut [u8]) {
        if !self.lire {
            self.o.extend_from_slice(v);
            return;
        }
        match self.o.get(self.p..self.p + v.len()) {
            Some(s) => v.copy_from_slice(s),
            None => self.court = true,
        }
        self.p += v.len();
    }
}

impl Flux {
    /// Grands blocs, d'un seul tenant.
    pub fn mots(&mut self, v: &mut [u32]) {
        self.octets(unsafe { std::slice::from_raw_parts_mut(v.as_mut_ptr() as *mut u8, v.len() * 4) });
    }
    pub fn bloc(&mut self, v: &mut Vec<u8>) {
        let mut n = v.len();
        n.passer(self);
        if self.lire {
            v.resize(n.min(self.o.len()), 0);
        }
        self.octets(v);
    }
}

pub trait Etat {
    fn passer(&mut self, f: &mut Flux);
}

macro_rules! nombres { ($($t:ty)*) => { $(impl Etat for $t {
    fn passer(&mut self, f: &mut Flux) {
        let mut b = self.to_le_bytes();
        f.octets(&mut b);
        *self = <$t>::from_le_bytes(b);
    }
})* } }
nombres!(u8 i8 u16 i16 u32 i32 u64 i64 f32);

impl Etat for usize {
    fn passer(&mut self, f: &mut Flux) {
        let mut v = *self as u64;
        v.passer(f);
        *self = v as usize;
    }
}
impl Etat for bool {
    fn passer(&mut self, f: &mut Flux) {
        let mut v = *self as u8;
        v.passer(f);
        *self = v != 0;
    }
}
impl<T: Etat> Etat for [T] {
    fn passer(&mut self, f: &mut Flux) {
        self.iter_mut().for_each(|v| v.passer(f));
    }
}
impl<T: Etat, const N: usize> Etat for [T; N] {
    fn passer(&mut self, f: &mut Flux) {
        self.as_mut_slice().passer(f);
    }
}
impl<T: Etat + Default> Etat for Vec<T> {
    fn passer(&mut self, f: &mut Flux) {
        let mut n = self.len();
        n.passer(f);
        if f.lire {
            self.clear();
            // Chaque élément prend au moins un octet : une longueur fausse ne peut pas réserver plus que le fichier.
            self.resize_with(n.min(f.o.len()), T::default);
        }
        self.as_mut_slice().passer(f);
    }
}
impl<T: Etat + Default> Etat for Option<T> {
    fn passer(&mut self, f: &mut Flux) {
        let mut la = self.is_some();
        la.passer(f);
        if f.lire {
            *self = la.then(T::default);
        }
        if let Some(v) = self {
            v.passer(f);
        }
    }
}
macro_rules! tuples { ($([$($n:tt $t:ident)+])*) => { $(impl<$($t: Etat),+> Etat for ($($t,)+) {
    fn passer(&mut self, f: &mut Flux) { $(self.$n.passer(f);)+ }
})* } }
tuples!([0 A 1 B] [0 A 1 B 2 C] [0 A 1 B 2 C 3 D]);

/// `champs!(f, a.b, c)` : passe chaque champ, dans cet ordre.
#[macro_export]
macro_rules! champs { ($f:expr, $($($c:tt).+),+ $(,)?) => { $($crate::etat::Etat::passer(&mut $($c).+, $f);)+ } }

// ---------------------------------------------------------------- la machine

fn machine(h: &mut Host, c: &mut Cpu, pc: &mut u32, f: &mut Flux) {
    champs!(f, h.frame, h.base, h.mi_mode, h.mi_intr, h.mi_mask, h.inval_all);
    pc.passer(f);
    champs!(f, c.r, c.hi, c.lo, c.f, c.fcr31, c.fr, c.cu1, c.ll);
    h.cop0.passer(f);
    h.io.passer(f);
    h.rsp.passer(f);
    champs!(f, h.pif.ram, h.pif.armed);
    h.save.etat(f);
    h.audio.etat(f);
    h.gfx.etat(f);
    // Une image restée sur la carte graphique est d'abord recopiée en RDRAM, comme sur la console.
    if !f.lire {
        if let Some(r) = &mut h.renderer {
            r.tout_relire(&mut h.mem);
        }
    }
    f.mots(&mut h.mem.rdram);
    f.mots(&mut h.mem.spmem);
    let mut large = crate::retouches::large();
    large.passer(f);
    if f.lire {
        crate::retouches::reprendre(large);
        crate::cop0::refaire_tlb(h);
        h.mem.reprendre();
        // Le jeu vient peut-être d'être lancé : les images de l'état ont besoin de la carte graphique.
        if h.renderer.is_none() && !h.no_gpu {
            { h.renderer = crate::render::Renderer::new() };
        }
    }
    // Les images viennent en dernier : sans carte graphique, d'un côté ou de l'autre, elles manquent ou sont sautées.
    let mut images = h.renderer.is_some();
    images.passer(f);
    match &mut h.renderer {
        Some(r) if images => r.etat(f, &mut h.mem),
        Some(r) => r.oublier(),
        None => f.p = f.o.len(),
    }
}

/// Appelé par `event` entre deux instructions, avant de servir les interruptions. Vrai : l'état d'une place vient d'être
/// repris, le fil courant ne doit plus rien exécuter et le jeu repart de `h.reprise`.
#[inline(always)]
pub fn servir(h: &mut Host, c: &mut Cpu, pc: u32) -> bool {
    match DEMANDE.load(Ordering::Relaxed) {
        0 => false,
        d => executer(h, c, pc, d),
    }
}

#[cold]
fn executer(h: &mut Host, c: &mut Cpu, pc: u32, d: i32) -> bool {
    // Pas au milieu d'une exception, ni d'une tâche graphique qui attend le processeur : quelques instants plus tard.
    if d > 0 && (h.cop0.reg[12] & 6 != 0 || h.gfx.attente.is_some()) {
        return false;
    }
    DEMANDE.store(0, Ordering::Relaxed);
    let (place, charge) = (d.unsigned_abs() as usize, d < 0);
    let fichier = chemin(&h.cfg.dir, place);
    let t = std::time::Instant::now();
    if charge {
        let r = charger(h, c, &fichier);
        eprintln!("[état] place {place} : {} ({:.0} ms)", r.as_ref().map_or_else(|e| e.clone(), |_| "chargée".into()), t.elapsed().as_secs_f64() * 1e3);
        let ok = r.is_ok();
        signaler(place, true, r);
        // Le jeu attend que l'image chargée ait rempli l'écran.
        if ok && !h.cfg.headless {
            std::thread::sleep(std::time::Duration::from_secs_f64(crate::etat_ui::GRANDIR));
            crate::video::a_l_heure(h);
        }
        return ok;
    }
    let (vignette, tete, corps) = prendre(h, c, pc);
    eprintln!("[état] place {place} : prise en {:.0} ms, {} Ko", t.elapsed().as_secs_f64() * 1e3, corps.len() >> 10);
    // L'écriture sur le disque ne retient pas le jeu. Sans fenêtre (essais), elle est attendue.
    let fil = std::thread::spawn(move || {
        let mut tete = tete;
        tete.extend((corps.len() as u64).to_le_bytes());
        tete.extend(empreinte(&corps).to_le_bytes());
        let r = ecrire(&fichier, &tete, &corps).map_err(|e| format!("État non sauvé : {e}")).map(|_| vignette);
        signaler(place, false, r);
    });
    if h.cfg.headless {
        let _ = fil.join();
    }
    false
}

fn signaler(place: usize, charge: bool, resultat: Result<Vignette, String>) {
    let numero = NUMERO.fetch_add(1, Ordering::Relaxed) + 1;
    *SUIVI.lock().unwrap() = Some(Suivi { numero, place, charge, resultat });
    if let Some(f) = crate::window::SHARED.fenetre.get() {
        f.request_redraw();
    }
}

fn empreinte(o: &[u8]) -> u64 {
    n64rt::hash_words(o.chunks(4).map(|c| c.iter().fold(0, |v, b| v << 8 | *b as u32)), n64rt::HASH0)
}

/// Le jeu et ses correctifs : l'état d'une autre version du jeu ne veut rien dire ici.
fn jeu(h: &Host) -> u64 {
    static J: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *J.get_or_init(|| n64rt::hash_words(h.mem.rom.iter().copied(), n64rt::HASH0))
}

fn prendre(h: &mut Host, c: &mut Cpu, pc: u32) -> (Vignette, Vec<u8>, Vec<u8>) {
    let (l, hh, rvb) = crate::video::miniature(h).unwrap_or((4, 3, vec![0; 36]));
    let date = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let mut f = Flux { lire: false, o: Vec::with_capacity(16 << 20), p: 0, court: false };
    let mut pc = pc;
    machine(h, c, &mut pc, &mut f);
    let mut tete = MAGIE.to_vec();
    tete.extend(VERSION.to_le_bytes());
    tete.extend(jeu(h).to_le_bytes());
    tete.extend(date.to_le_bytes());
    tete.extend((l as u16).to_le_bytes());
    tete.extend((hh as u16).to_le_bytes());
    tete.extend_from_slice(&rvb);
    (Vignette { l, h: hh, rvb, date }, tete, f.o)
}

/// Écrit à côté puis renomme : une coupure ne laisse jamais un état à moitié écrit à la place de l'ancien.
fn ecrire(p: &Path, tete: &[u8], corps: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(tete)?;
    f.write_all(corps)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(tmp, p)
}

/// En-tête d'un état : jeu, image, et longueur et empreinte du corps qui suit.
fn entete(f: &mut impl std::io::Read) -> Result<(u64, Vignette, u64, u64), String> {
    let mut lire = |n: usize| {
        let mut v = vec![0; n];
        f.read_exact(&mut v).map(|_| v).map_err(|_| "État illisible.".to_string())
    };
    let t = lire(32)?;
    let n = |o: usize, l: usize| t[o..o + l].iter().rev().fold(0u64, |v, b| v << 8 | *b as u64);
    if &t[..8] != MAGIE {
        return Err("État illisible.".into());
    }
    if n(8, 4) != VERSION as u64 {
        return Err("État fait avec une autre version d'ultranative.".into());
    }
    let (l, h) = (n(28, 2) as usize, n(30, 2) as usize);
    if l == 0 || h == 0 || l > 640 || h > 640 {
        return Err("État illisible.".into());
    }
    let rvb = lire(l * h * 3)?;
    let q = lire(16)?;
    let m = |o: usize| u64::from_le_bytes(q[o..o + 8].try_into().unwrap());
    Ok((n(12, 8), Vignette { l, h, rvb, date: n(20, 8) }, m(0), m(8)))
}

/// Image et date d'une place, pour le menu ; None si elle est vide.
pub fn vignette(dir: &Path, place: usize) -> Option<Result<Vignette, String>> {
    let mut f = std::fs::File::open(chemin(dir, place)).ok()?;
    Some(entete(&mut f).map(|e| e.1))
}

fn charger(h: &mut Host, c: &mut Cpu, p: &Path) -> Result<Vignette, String> {
    let o = std::fs::read(p).map_err(|_| "Cette place est vide.".to_string())?;
    let mut r = &o[..];
    let (rom, v, n, hash) = entete(&mut r)?;
    // Tout est vérifié avant de toucher à la partie en cours.
    if r.len() as u64 != n || empreinte(r) != hash {
        return Err("État abîmé.".into());
    }
    if rom != jeu(h) {
        return Err("État fait avec d'autres mods.".into());
    }
    let mut f = Flux { lire: true, o: r.to_vec(), p: 0, court: false };
    let mut pc = 0;
    machine(h, c, &mut pc, &mut f);
    // Même version et empreinte juste : le compte y est toujours. Sinon la machine est inutilisable, autant le dire net.
    assert!(!f.court && f.p == f.o.len(), "état mal relu ({} octets sur {})", f.p, f.o.len());
    h.reprise = Some(pc);
    h.budget = 0;
    c.cycles = 0;
    if !h.cfg.headless {
        h.io.audio.clear();
    }
    Ok(v)
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn aller_retour() {
        let mut a = (vec![1u32, 2, 3], Some(-5i16), [true, false], 7usize);
        let mut f = Flux { lire: false, o: Vec::new(), p: 0, court: false };
        a.passer(&mut f);
        let mut b = (Vec::new(), None, [false; 2], 0usize);
        f.lire = true;
        b.passer(&mut f);
        assert_eq!(a, b);
        assert!(!f.court && f.p == f.o.len());
        b.passer(&mut f);
        assert!(f.court);
    }
}
