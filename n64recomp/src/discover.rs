//! Découverte des régions : à partir de points d'entrée (graines), tout le code joignable sans appel.
//! Une région = une fonction Rust ; ses étiquettes sont les adresses où l'on peut y entrer.

use crate::image::Image;
use crate::isa::{flow, Flow, I};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone)]
pub struct Region {
    pub image: usize,
    pub entries: BTreeSet<u32>,
    pub labels: BTreeSet<u32>,
    pub insns: BTreeSet<u32>,
    /// Adresses où le code s'arrête faute d'instruction connue (ou hors image).
    pub bad: BTreeSet<u32>,
    /// Mots invalides présents dans l'image, inclus dans le contrôle de contenu.
    pub checked: BTreeSet<u32>,
    pub hash: u64,
}

impl Region {
    /// Plages contrôlées avant d'exécuter la région : ses instructions et les mots invalides où elle
    /// s'arrête (si la mémoire y contient autre chose, c'est un autre code : la région ne vaut plus).
    pub fn spans(&self) -> Vec<(u32, u32)> {
        let mut v: Vec<(u32, u32)> = Vec::new();
        for &a in self.insns.union(&self.checked) {
            match v.last_mut() {
                Some((s, l)) if *s + *l == a => *l += 4,
                _ => v.push((a, 4)),
            }
        }
        v
    }
    pub fn first(&self) -> u32 {
        *self.entries.iter().next().unwrap()
    }
}

pub fn hash_spans(img: &Image, spans: &[(u32, u32)]) -> Option<u64> {
    let mut h = n64rt_hash::HASH0;
    for &(s, l) in spans {
        let mut ws = Vec::with_capacity(l as usize / 4);
        for a in (s..s + l).step_by(4) {
            ws.push(img.word(a)?);
        }
        h = n64rt_hash::hash_words(ws.into_iter(), h);
    }
    Some(h)
}

/// Même empreinte que n64rt (copiée pour ne pas lier le recompilateur au runtime).
pub mod n64rt_hash {
    pub const HASH0: u64 = 0xcbf2_9ce4_8422_2325;
    pub fn hash_words(words: impl Iterator<Item = u32>, mut h: u64) -> u64 {
        for w in words {
            h ^= w as u64;
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        h
    }
}

pub struct Program {
    /// Partagées (Arc) : une copie du programme pour compiler en arrière-plan ne recopie pas la mémoire.
    pub images: Vec<std::sync::Arc<Image>>,
    /// Partagées (Arc) comme les images : copier le programme reste peu coûteux.
    pub regions: Vec<std::sync::Arc<Region>>,
    /// Graines à traiter plus tard (`travailler`), et celles déjà traitées.
    pub file: std::collections::VecDeque<(u32, usize)>,
    vu: HashSet<(u32, usize)>,
    /// Débuts de fonction connus par image (cibles de `jal`, prologues, graines) : une région s'arrête
    /// au début de fonction suivant ; ce qui en sort passe par l'aiguillage.
    starts: Vec<BTreeSet<u32>>,
    /// (adresse, image) → région qui l'exécute.
    pub seedmap: HashMap<(u32, usize), usize>,
    /// Adresse → régions qui la contiennent (tenu à jour d'un appel à l'autre).
    by_addr: HashMap<u32, Vec<usize>>,
}

const MAX_INSNS: usize = 200_000;

impl Program {
    pub fn new(images: Vec<Image>, seeds: &[(u32, usize)]) -> Program {
        let mut starts: Vec<BTreeSet<u32>> = images.iter().map(|_| BTreeSet::new()).collect();
        for &(a, i) in seeds {
            starts[i].insert(a);
        }
        let images = images.into_iter().map(std::sync::Arc::new).collect();
        Program { images, regions: Vec::new(), starts, seedmap: HashMap::new(), by_addr: HashMap::new(), file: Default::default(), vu: HashSet::new() }
    }

    /// Copie suffisante pour compiler (sans l'index de découverte).
    pub fn instantane(&self) -> Program {
        Program { images: self.images.clone(), regions: self.regions.clone(), starts: Vec::new(), seedmap: self.seedmap.clone(), by_addr: HashMap::new(), file: Default::default(), vu: HashSet::new() }
    }

    /// Copie réduite pour compiler les régions `ids` : seules les entrées de `seedmap` de leurs appels
    /// directs sont reprises (la table entière se compte en centaines de milliers d'entrées).
    pub fn instantane_pour(&self, ids: &[usize]) -> Program {
        let mut seedmap = HashMap::new();
        for &ri in ids {
            let r = &self.regions[ri];
            let im = &self.images[r.image];
            for &a in &r.insns {
                let Some(w) = im.word(a) else { continue };
                let t = match w >> 26 {
                    0x03 => ((a + 4) & 0xF000_0000) | ((w & 0x3FF_FFFF) << 2),
                    0x01 if (w >> 16) & 0x10 != 0 => a.wrapping_add(4).wrapping_add(((w & 0xFFFF) as i16 as i32 as u32) << 2),
                    _ => continue,
                };
                if let Some(&x) = self.seedmap.get(&(t, r.image)) {
                    seedmap.insert((t, r.image), x);
                }
            }
        }
        Program { images: self.images.clone(), regions: self.regions.clone(), starts: Vec::new(), seedmap, by_addr: HashMap::new(), file: Default::default(), vu: HashSet::new() }
    }

    /// Nouvelle image (récoltée en jeu) avec ses débuts de fonction ; rend son numéro.
    pub fn push_image(&mut self, img: Image, starts: &[u32]) -> usize {
        self.images.push(std::sync::Arc::new(img));
        self.starts.push(starts.iter().copied().collect());
        self.images.len() - 1
    }

    /// Ajoute une graine et tout ce qu'elle appelle.
    pub fn add_seeds(&mut self, seeds: &[(u32, usize)]) {
        let mut by_addr = std::mem::take(&mut self.by_addr);
        let mut seen: HashSet<(u32, usize)> = HashSet::new();
        let mut work: Vec<(u32, usize)> = seeds.to_vec();
        while let Some((a, im)) = work.pop() {
            if !seen.insert((a, im)) {
                continue;
            }
            let (_, calls) = self.une(&mut by_addr, a, im);
            work.extend(calls.into_iter().map(|c| (c, im)));
        }
        self.by_addr = by_addr;
    }

    /// Une seule graine, sans suivre ses appels (mis dans la file). Rend la région qu'elle a touchée.
    pub fn graine(&mut self, a: u32, im: usize) -> Option<usize> {
        let mut by_addr = std::mem::take(&mut self.by_addr);
        let (r, calls) = self.une(&mut by_addr, a, im);
        self.file.extend(calls.into_iter().map(|c| (c, im)));
        self.by_addr = by_addr;
        r
    }

    /// Comme `graine`, plus les fonctions appelées directement, sur `profondeur` niveaux et au plus `max`
    /// régions : elles seront exécutées dans la foulée, autant les compiler ensemble (en parallèle) plutôt
    /// qu'une à une à chaque manque. La première région rendue est celle de `a`.
    pub fn graine_appels(&mut self, a: u32, im: usize, profondeur: usize, max: usize) -> Vec<usize> {
        let mut by_addr = std::mem::take(&mut self.by_addr);
        let mut faits: Vec<usize> = Vec::new();
        let mut niveau = vec![a];
        for p in 0..=profondeur {
            let mut suivant = Vec::new();
            for x in niveau {
                if p > 0 && faits.len() >= max {
                    self.file.push_back((x, im));
                    continue;
                }
                if p > 0 && !self.vu.insert((x, im)) {
                    // Déjà découverte (peut-être pas encore compilée) : prise telle quelle.
                    if let Some(&r) = self.seedmap.get(&(x, im)) {
                        if !faits.contains(&r) {
                            faits.push(r);
                        }
                    }
                    continue;
                }
                let (r, calls) = self.une(&mut by_addr, x, im);
                if let Some(r) = r {
                    if !faits.contains(&r) {
                        faits.push(r);
                    }
                }
                if p < profondeur {
                    suivant.extend(calls);
                } else {
                    self.file.extend(calls.into_iter().map(|c| (c, im)));
                }
            }
            niveau = suivant;
        }
        self.by_addr = by_addr;
        faits
    }

    /// Avance dans la file des graines pendant au plus `budget` (découverte étalée sur plusieurs images,
    /// pour ne jamais arrêter le jeu). Rend les régions créées ou modifiées.
    pub fn travailler(&mut self, budget: std::time::Duration) -> Vec<usize> {
        let t0 = std::time::Instant::now();
        let mut by_addr = std::mem::take(&mut self.by_addr);
        let mut faits = Vec::new();
        while t0.elapsed() < budget {
            let Some((a, im)) = self.file.pop_front() else { break };
            if !self.vu.insert((a, im)) {
                continue;
            }
            let (r, calls) = self.une(&mut by_addr, a, im);
            faits.extend(r);
            self.file.extend(calls.into_iter().map(|c| (c, im)));
        }
        self.by_addr = by_addr;
        faits.sort_unstable();
        faits.dedup();
        faits
    }

    fn une(&mut self, by_addr: &mut HashMap<u32, Vec<usize>>, a: u32, im: usize) -> (Option<usize>, Vec<u32>) {
        if self.images[im].word(a).is_none() {
            return (None, Vec::new());
        }
        // Déjà couvert par une région au même contenu : simple étiquette en plus.
        if let Some(rs) = by_addr.get(&a) {
            let img = &self.images[im];
            if let Some(&ri) = rs.iter().find(|&&ri| {
                let r = &self.regions[ri];
                (a >> 30 == 2 || r.first() >> 12 == a >> 12) && (r.image == im || hash_spans(img, &r.spans()) == Some(r.hash))
            }) {
                self.seedmap.insert((a, im), ri);
                if self.regions[ri].labels.contains(&a) {
                    return (None, Vec::new());
                }
                let r = std::sync::Arc::make_mut(&mut self.regions[ri]);
                r.entries.insert(a);
                r.labels.insert(a);
                suites(img, &r.insns, &mut r.labels);
                return (Some(ri), Vec::new());
            }
        }
        let (r, calls) = self.traverse(a, im);
        if r.insns.is_empty() {
            return (None, Vec::new());
        }
        let i = self.regions.len();
        self.seedmap.insert((a, im), i);
        for &x in &r.insns {
            by_addr.entry(x).or_default().push(i);
        }
        self.regions.push(std::sync::Arc::new(r));
        (Some(i), calls)
    }

    fn traverse(&self, seed: u32, im: usize) -> (Region, Vec<u32>) {
        let img = &self.images[im];
        let starts = &self.starts[im];
        let mut insns = BTreeSet::new();
        let mut labels = BTreeSet::from([seed]);
        let mut bad = BTreeSet::new();
        let mut calls = Vec::new();
        let mut work = vec![seed];
        let bound = starts.range(seed + 1..).next().copied().unwrap_or(u32::MAX);
        // Code vu par le TLB : une région ne dépasse pas sa page. Chaque passage à une autre page revient donc à l'aiguillage,
        // qui lève le défaut de page au moment où la console le lèverait, quelles que soient les régions déjà découvertes.
        let tlb = seed >> 30 != 2;
        let bound = if tlb { bound.min((seed | 0xFFF) + 1) } else { bound };
        let inside = |t: u32| t >= seed && t < bound && img.word(t).is_some();
        while let Some(mut a) = work.pop() {
            loop {
                if insns.contains(&a) || insns.len() > MAX_INSNS {
                    break;
                }
                if !(seed..bound).contains(&a) {
                    if tlb {
                        calls.push(a);
                    }
                    break;
                }
                // Hors de l'image : la région s'arrête et rend la main à l'aiguillage (ce n'est pas une
                // instruction invalide, seulement de la mémoire que cette image ne contient pas).
                let Some(w) = img.word(a) else {
                    break;
                };
                // Mémoire vide (suite de nop) : ce n'est plus du code. Boss Game Studios met 8 nop autour de ses divisions.
                if w == 0 && (1..16).all(|k| img.word(a + 4 * k) == Some(0)) {
                    bad.insert(a);
                    break;
                }
                let i = I(w);
                let f = flow(a, i);
                let saut = !matches!(f, Flow::Next | Flow::Invalid | Flow::Eret);
                // Saut au dernier mot de la page, sa case de délai dans la suivante : une région à lui seul.
                if tlb && saut && a != seed && a & 0xFFF == 0xFFC {
                    labels.remove(&a);
                    calls.push(a);
                    break;
                }
                // Branchement dont la case de délai est hors de l'image (bord d'une copie de code) : il n'est pas
                // traduit ici, l'aiguillage le trouvera dans une image plus complète.
                if saut && img.word(a + 4).is_none() {
                    if a != seed {
                        labels.remove(&a);
                    }
                    break;
                }
                insns.insert(a);
                let delay = |insns: &mut BTreeSet<u32>, bad: &mut BTreeSet<u32>| match img.word(a + 4) {
                    Some(d) if matches!(flow(a + 4, I(d)), Flow::Next) => {
                        insns.insert(a + 4);
                        true
                    }
                    _ => {
                        // Case de délai qui n'est pas une instruction simple : ce n'est pas du code entier (overlay à
                        // moitié recouvert). La région s'arrête avant le saut, et les deux mots sont contrôlés : le vrai
                        // code au même endroit ne lui ressemble plus.
                        insns.remove(&a);
                        bad.extend([a, a + 4]);
                        false
                    }
                };
                match f {
                    Flow::Next => a += 4,
                    Flow::Invalid => {
                        insns.remove(&a);
                        bad.insert(a);
                        break;
                    }
                    Flow::Branch { target, always, link, .. } => {
                        if !delay(&mut insns, &mut bad) {
                            break;
                        }
                        if link {
                            calls.push(target);
                        } else if inside(target) {
                            labels.insert(target);
                            work.push(target);
                        } else if tlb {
                            calls.push(target);
                        }
                        if always && !link {
                            break;
                        }
                        a += 8;
                    }
                    Flow::Jump(t) => {
                        if delay(&mut insns, &mut bad) {
                            if inside(t) {
                                labels.insert(t);
                                work.push(t);
                            } else if tlb {
                                calls.push(t);
                            }
                        }
                        break;
                    }
                    Flow::Call(t) => {
                        if !delay(&mut insns, &mut bad) {
                            break;
                        }
                        calls.push(t);
                        a += 8;
                    }
                    Flow::CallReg => {
                        if !delay(&mut insns, &mut bad) {
                            break;
                        }
                        a += 8;
                    }
                    Flow::Return => {
                        delay(&mut insns, &mut bad);
                        break;
                    }
                    Flow::JumpReg(r) => {
                        if delay(&mut insns, &mut bad) {
                            if let Some(t) = const_reg(img, a, r) {
                                // Cible lointaine (point d'entrée lu en mémoire, ex. après une décompression) :
                                // l'aiguillage la prend et vérifie le contenu ; proche, c'est une table de cas.
                                if inside(t) && t.abs_diff(a) < 0x1_0000 {
                                    labels.insert(t);
                                    work.push(t);
                                }
                                break;
                            }
                            // La table peut n'exister qu'à l'exécution (données chargées ensuite) : on la cherche aussi
                            // dans les autres images où le même saut est présent.
                            // dans les autres images où le même saut est présent ; on garde la plus longue lecture.
                            let jw = img.word(a);
                            let ts = self.images.iter().filter(|o| o.word(a) == jw).map(|o| jump_table(o, a, r)).max_by_key(|v| v.len()).unwrap_or_default();
                            for t in ts.into_iter().filter(|t| t.abs_diff(a) < 0x1_0000) {
                                if inside(t) {
                                    labels.insert(t);
                                    work.push(t);
                                } else if tlb {
                                    calls.push(t);
                                }
                            }
                        }
                        break;
                    }
                    Flow::Eret => break,
                }
            }
        }
        // Page retirée pendant un appel : le retour repasse par l'aiguillage, à cette adresse.
        if tlb {
            labels.extend(insns.iter().filter(|&&x| matches!(img.word(x).map(|w| flow(x, I(w))), Some(Flow::Call(_) | Flow::CallReg | Flow::Branch { link: true, .. }))).map(|x| x + 8));
        }
        // Une étiquette sur une case de délai seule n'a pas de sens si l'instruction n'existe pas.
        labels.retain(|l| insns.contains(l));
        suites(img, &insns, &mut labels);
        let checked = bad.iter().copied().filter(|&b| img.word(b).is_some()).collect();
        let mut r = Region { image: im, entries: BTreeSet::from([seed]), labels, insns, bad, checked, hash: 0 };
        r.hash = hash_spans(img, &r.spans()).unwrap_or(0);
        (r, calls)
    }
}

/// Étiquette sur une case de délai : la suite du branchement doit aussi être une étiquette, sinon le branchement non pris
/// continuerait dans l'étiquette et la case de délai serait exécutée deux fois (NFL Quarterback Club 2000).
fn suites(img: &Image, insns: &BTreeSet<u32>, labels: &mut BTreeSet<u32>) {
    let extra: Vec<u32> = labels
        .iter()
        .filter(|&&l| img.word(l.wrapping_sub(4)).is_some_and(|w| insns.contains(&l.wrapping_sub(4)) && flow(l - 4, I(w)) != Flow::Next))
        .map(|&l| l + 4)
        .filter(|n| insns.contains(n))
        .collect();
    labels.extend(extra);
}

/// `lui b, hi ; addu b, b, idx ; lw r, lo(b) ; jr r` (dans un ordre quelconque, à quelques instructions près).
fn jump_table(img: &Image, jr: u32, r: usize) -> Vec<u32> {
    let back = |n: u32| img.word(jr.wrapping_sub(4 * n)).map(I);
    let mut base_reg = None;
    let mut lo = 0i32;
    let mut k = 1;
    while k <= 16 {
        let Some(i) = back(k) else { return vec![] };
        if i.op() == 0x23 && i.rt() == r {
            base_reg = Some(i.rs());
            lo = i.simm();
            k += 1;
            break;
        }
        k += 1;
    }
    let Some(mut b) = base_reg else { return vec![] };
    let mut hi = None;
    let mut bound = None;
    while k <= 32 {
        let Some(i) = back(k) else { break };
        match i.op() {
            0x0F if i.rt() == b && hi.is_none() => hi = Some(i.imm() << 16),
            0x00 if i.funct() == 0x21 && i.rd() == b && hi.is_none() => {
                // addu b, x, y : la partie haute vient de l'un des deux.
                b = if find_lui(img, jr, k, i.rs()).is_some() { i.rs() } else { i.rt() };
            }
            // `sltiu` le plus proche du saut : la taille de cette table (plus haut, c'est celle d'un autre switch).
            0x0B if i.rs() != 0 && bound.is_none() => bound = Some(i.imm()),
            _ => {}
        }
        k += 1;
    }
    let Some(hi) = hi.or_else(|| find_lui(img, jr, 1, b)) else { return vec![] };
    let table = hi.wrapping_add(lo as u32);
    let lo_lim = jr.saturating_sub(0x10_0000);
    let hi_lim = jr.saturating_add(0x10_0000);
    let mut out = Vec::new();
    for n in 0..bound.unwrap_or(1024) {
        let Some(t) = img.word(table + n * 4) else { break };
        if t & 3 != 0 || t < lo_lim || t > hi_lim || img.word(t).map(|w| flow(t, I(w)) == Flow::Invalid).unwrap_or(true) {
            break;
        }
        out.push(t);
    }
    out
}

fn find_lui(img: &Image, jr: u32, from: u32, reg: usize) -> Option<u32> {
    (from..from + 24).find_map(|k| {
        let i = I(img.word(jr.wrapping_sub(4 * k))?);
        (i.op() == 0x0F && i.rt() == reg).then(|| i.imm() << 16)
    })
}

/// Valeur constante d'un registre juste avant `at` (`lui` puis `addiu`/`ori`), dans les 8 instructions qui précèdent.
pub fn const_reg(img: &Image, at: u32, reg: usize) -> Option<u32> {
    let mut lo: Option<(u32, bool)> = None;
    for k in 1..=8u32 {
        let i = I(img.word(at.wrapping_sub(4 * k))?);
        if matches!(flow(at.wrapping_sub(4 * k), i), Flow::Branch { .. } | Flow::Jump(_) | Flow::Call(_) | Flow::Return | Flow::JumpReg(_) | Flow::CallReg) {
            return None;
        }
        match i.op() {
            0x09 | 0x0D if i.rt() == reg && lo.is_none() => {
                if i.rs() != reg {
                    // addiu reg, autre, lo : on suit l'autre registre.
                    let base = const_lui(img, at.wrapping_sub(4 * k), i.rs())?;
                    return Some(if i.op() == 0x09 { base.wrapping_add(i.simm() as u32) } else { base | i.imm() });
                }
                lo = Some((if i.op() == 0x09 { i.simm() as u32 } else { i.imm() }, i.op() == 0x0D));
            }
            0x0F if i.rt() == reg => {
                let hi = i.imm() << 16;
                return Some(match lo {
                    Some((v, true)) => hi | v,
                    Some((v, false)) => hi.wrapping_add(v),
                    None => hi,
                });
            }
            _ if crate::isa::writes(i) == Some(reg) => return None,
            _ => {}
        }
    }
    None
}

fn const_lui(img: &Image, at: u32, reg: usize) -> Option<u32> {
    (1..=8u32).find_map(|k| {
        let i = I(img.word(at.wrapping_sub(4 * k))?);
        (i.op() == 0x0F && i.rt() == reg).then(|| i.imm() << 16)
    })
}

/// Débuts de fonction probables : `addiu sp, sp, -n` après un `jr ra` (et sa case de délai, plus les nop d'alignement).
pub fn prologues(img: &Image) -> Vec<u32> {
    let mut v = Vec::new();
    for (base, d) in &img.chunks {
        let w = |k: usize| u32::from_be_bytes(d[k * 4..k * 4 + 4].try_into().unwrap());
        let n = d.len() / 4;
        let mut k = 0;
        while k + 2 < n {
            if w(k) == 0x03E0_0008 {
                let mut j = k + 2;
                while j < n && j < k + 8 && w(j) == 0 {
                    j += 1;
                }
                if j < n && w(j) >> 16 == 0x27BD && (w(j) & 0x8000) != 0 {
                    v.push(base + j as u32 * 4);
                }
            }
            k += 1;
        }
    }
    v
}

/// Fonctions feuilles probables (appelées par pointeur, sans prologue) : ce qui suit un `jr ra` et sa case
/// de délai, si l'on atteint un autre `jr ra` en moins de 1024 instructions valides. Graines « douces » : elles
/// ne bornent pas les régions, une adresse déjà couverte devient une simple entrée.
pub fn leaves(img: &Image) -> Vec<u32> {
    let mut v = Vec::new();
    for (base, d) in &img.chunks {
        let w = |k: usize| u32::from_be_bytes(d[k * 4..k * 4 + 4].try_into().unwrap());
        let n = d.len() / 4;
        for k in 0..n.saturating_sub(2) {
            if w(k) != 0x03E0_0008 {
                continue;
            }
            let mut j = k + 2;
            while j < n && j < k + 8 && w(j) == 0 {
                j += 1;
            }
            if j >= n || w(j) == 0 || w(j) >> 16 == 0x27BD {
                continue;
            }
            let ok = (j..n.min(j + 1024)).try_fold((), |_, m| match flow(base + m as u32 * 4, I(w(m))) {
                Flow::Invalid => Err(false),
                Flow::Return => Err(true),
                _ => Ok(()),
            });
            if ok == Err(true) {
                v.push(base + j as u32 * 4);
            }
        }
    }
    v
}

#[cfg(test)]
mod tests_etiquettes {
    use super::*;
    /// Une graine posée après coup sur une case de délai doit aussi étiqueter la suite du branchement.
    #[test]
    fn graine_sur_une_case_de_delai() {
        // bnez v0,-1 ; addiu s0,s0,4 ; jr ra ; nop
        let code: Vec<u8> = [0x1440_FFFFu32, 0x2610_0004, 0x03E0_0008, 0].iter().flat_map(|w| w.to_be_bytes()).collect();
        let a = 0x8000_1000;
        let mut p = Program::new(vec![Image::new("t".into(), vec![(a, code)])], &[(a, 0)]);
        p.add_seeds(&[(a, 0)]);
        assert!(!p.regions[0].labels.contains(&(a + 8)));
        p.add_seeds(&[(a + 4, 0)]);
        assert!(p.regions[0].labels.contains(&(a + 4)) && p.regions[0].labels.contains(&(a + 8)));
    }

    /// Un saut dont la case de délai a été recouverte par des données ne doit pas valoir pour le vrai code.
    #[test]
    fn case_de_delai_recouverte() {
        let code = |delai: u32| {
            let v = [0x27BD_FFE8u32, 0x0C00_4000, delai, 0x03E0_0008, 0x27BD_0018];
            Image::new("x".into(), vec![(0x8001_0000, v.iter().flat_map(|w| w.to_be_bytes()).collect())])
        };
        let (abime, bon) = (code(0x1000_0004), code(0xE4CA_0018));
        let p = Program::new(vec![abime], &[(0x8001_0000, 0)]);
        let (r, _) = p.traverse(0x8001_0000, 0);
        assert_eq!(r.insns.iter().copied().collect::<Vec<_>>(), [0x8001_0000]);
        assert_eq!(r.spans(), [(0x8001_0000, 12)]);
        assert_ne!(hash_spans(&bon, &r.spans()), Some(r.hash));
    }
}
