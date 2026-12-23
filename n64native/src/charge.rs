//! Code du jeu : découvert et compilé au lancement (n64recomp + Cranelift, une à trois secondes), puis copié
//! en mémoire exécutable. Rien n'est stocké : seules les pages de code récoltées restent dans le dossier.
//! En cours de partie, le code qui manque est ajouté sur le moment (`ajouter`, la fonction demandée et ce
//! qu'elle appelle) ; le reste de sa mémoire est découvert par tranches et compilé en arrière-plan.
//! (Un préchargement des copies depuis la cartouche a été essayé : il n'évitait pas les manques et ses
//! compilations en parallèle ralentissaient fortement le jeu.)

use n64recomp::discover::Program;
use n64recomp::image::{Image, Pages};
use n64rt::{Region, RegionFn};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::sync::mpsc::{channel, Receiver, Sender};

/// Programme, régions, génération, et mode rapide (code que le jeu n'a encore jamais exécuté).
type Travail = (Program, Vec<usize>, u64, bool);

/// Places réservées dans les tables d'appel (bien au-delà des ~7 000 régions des plus gros jeux).
const CAP: usize = 1 << 18;

/// Code compilé en arrière-plan : module et génération des régions compilées.
type Pret = (n64recomp::Module, u64);

pub struct Jeu {
    pub prog: Program,
    /// Table indexée par numéro de région : lue par le code compilé (appels directs), jamais déplacée.
    fns: &'static mut [usize],
    pub vals: &'static [AtomicU32],
    /// Dernière génération où la région ne correspondait pas à la mémoire (évite de relire son contenu à chaque appel).
    pub faux: Vec<u32>,
    /// Régions en service, par numéro, et pour chaque adresse les régions qui y entrent (tenues à jour
    /// région par région : une mise en service ne coûte que ce qu'elle ajoute).
    pub regions: Vec<Option<Region>>,
    pub labels: n64rt::Table<u32, Vec<u32>>,
    /// Dernières adresses cherchées et leur première région (`labels`), une case par adresse : évite la table.
    pub proches: Box<[(u32, u32); 1024]>,
    pages: Option<Pages>,
    dir: PathBuf,
    rx: Receiver<Pret>,
    /// Compilations à faire en arrière-plan, prises par des fils permanents.
    travaux: Sender<Travail>,
    /// Régions compilées en mode rapide et pas encore exécutées : optimisées dès leur premier passage.
    rapides: Vec<usize>,
    /// Régions du programme principal en compilation en arrière-plan → génération attendue.
    attente: std::collections::HashMap<usize, u64>,
    generation: u64,
    /// Images récoltées dont les pages lues restent à écrire (quand leur découverte sera finie).
    a_garder: Vec<usize>,
}

/// Cœurs pour la compilation en arrière-plan : un quart, pour laisser le jeu, le son et le pilote graphique
/// tourner sans attente. Le code attendu tout de suite prend les mêmes : le jeu, lui, est arrêté.
fn arriere_plan() -> usize {
    (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) / 4).max(1)
}

impl Jeu {
    pub fn fns(&self) -> *const RegionFn {
        self.fns.as_ptr() as *const RegionFn
    }

    fn installer(&mut self, m: n64recomp::Module, base: usize) -> Result<(), String> {
        let mut map = memmap2::MmapMut::map_anon(m.code.len().max(1)).map_err(|e| e.to_string())?;
        map[..m.code.len()].copy_from_slice(&m.code);
        // Le code reste en mémoire jusqu'à la fin : des appels peuvent y être en cours.
        let tm = std::time::Instant::now();
        let map: &'static memmap2::Mmap = Box::leak(Box::new(map.make_exec().map_err(|e| e.to_string())?));
        if std::env::var_os("N64_PROFIL").is_some() && tm.elapsed() > std::time::Duration::from_millis(2) {
            eprintln!("[installer] exécutable en {:.1} ms ({} Ko)", tm.elapsed().as_secs_f32() * 1e3, m.code.len() >> 10);
        }
        let code = map.as_ptr();
        self.proches.fill((u32::MAX, 0));
        for (i, x) in m.regions {
            let i = i + base;
            if i >= CAP {
                return Err(format!("plus de {CAP} régions"));
            }
            let f = unsafe { std::mem::transmute::<*const u8, RegionFn>(code.add(x.off)) };
            self.fns[i] = f as usize;
            if self.regions.len() <= i {
                self.regions.resize(i + 1, None);
                self.faux.resize(i + 1, 0);
            }
            self.faux[i] = 0;
            if let Some(old) = &self.regions[i] {
                for l in old.labels {
                    if let Some(v) = self.labels.get_mut(l) {
                        v.retain(|&x| x != i as u32);
                    }
                }
            }
            for &l in &x.labels {
                self.labels.entry(l).or_default().push(i as u32);
            }
            self.regions[i] = Some(Region { f, spans: Box::leak(x.spans.into_boxed_slice()), hash: x.hash, labels: Box::leak(x.labels.into_boxed_slice()), banks: Box::leak(x.banks.into_boxed_slice()), valid: &self.vals[i] });
        }
        Ok(())
    }

    fn garder(&mut self, im: &Image) -> Result<(), String> {
        let dir = self.dir.join("images");
        let pages = self.pages.get_or_insert_with(|| Pages::load(&dir));
        pages.save(&dir, &im.name, &im.pages_lues()).map_err(|e| e.to_string())
    }

    /// Mémoire prise quand il manquait du code en `pc` : seule la région qui contient `pc` est découverte et
    /// compilée sur le moment (l'arrêt reste de l'ordre de la milliseconde) ; le reste de l'image est traité
    /// par tranches à chaque image (`travailler`) et compilé en arrière-plan.
    pub fn ajouter(&mut self, img: &[u8], name: String, pc: u32) -> Result<(), String> {
        let t0 = std::time::Instant::now();
        let im = Image::parse(img, name);
        let t1 = t0.elapsed();
        let mut ids = n64recomp::ajouter(&mut self.prog, im, pc);
        let t2 = t0.elapsed();
        self.a_garder.push(self.prog.images.len() - 1);
        // Toute région qui accepte `pc`, plus ce qu'elle appelle, si le code en service n'est pas à jour.
        ids.extend((0..self.prog.regions.len()).filter(|&i| self.prog.regions[i].labels.contains(&pc)));
        let urgent = self.a_compiler(ids);
        let t3 = t0.elapsed();
        let m = n64recomp::assemble(&self.prog, n64recomp::compile_some(&self.prog, &urgent, 0, arriere_plan(), true)?);
        let t4 = t0.elapsed();
        if std::env::var_os("N64_PROFIL").is_some() {
            eprintln!("[détail] lecture {:.1} découverte {:.1} choix {:.1} compilation {:.1}", t1.as_secs_f32() * 1e3, (t2 - t1).as_secs_f32() * 1e3, (t3 - t2).as_secs_f32() * 1e3, (t4 - t3).as_secs_f32() * 1e3);
        }
        for &i in &urgent {
            self.attente.remove(&i);
        }
        let n = m.instructions;
        self.installer(m, 0)?;
        // Version optimisée en arrière-plan, mise en service dès qu'elle est prête.
        self.envoyer(urgent.clone(), false);
        eprintln!("[code] +{} régions ({n} instructions) en {:.1} ms", urgent.len(), t0.elapsed().as_secs_f32() * 1000.0);
        Ok(())
    }

    /// Code manquant en `pc` mais présent, identique, dans une image déjà connue : la région y est prise
    /// (ou créée) et compilée sur le moment, sans nouvelle image. Rend le nom de l'image (à noter avec `pc`
    /// pour le prochain lancement), ou `None` si aucune image ne convient.
    pub fn depuis_connu(&mut self, pc: u32, lire: &mut dyn FnMut(u32) -> u32) -> Result<Option<String>, String> {
        let t0 = std::time::Instant::now();
        let w = lire(pc);
        for i in (0..self.prog.images.len()).rev() {
            let im = self.prog.images[i].clone();
            if im.word(pc) != Some(w) || !(1..32).all(|k| im.word(pc + 4 * k).is_none_or(|x| x == lire(pc + 4 * k))) {
                continue;
            }
            let tg = std::time::Instant::now();
            let ids = self.prog.graine_appels(pc, i, n64recomp::APPELS.0, n64recomp::APPELS.1);
            let tg = tg.elapsed();
            let Some(&ri) = ids.first().or_else(|| self.prog.seedmap.get(&(pc, i))) else { continue };
            let r = &self.prog.regions[ri];
            let mut h = n64rt::HASH0;
            for (s, l) in r.spans() {
                h = n64rt::hash_words((s..s + l).step_by(4).map(&mut *lire), h);
            }
            if h != r.hash {
                continue;
            }
            let mut urgent = self.a_compiler(ids);
            if !urgent.contains(&ri) {
                urgent.push(ri);
            }
            let tc = std::time::Instant::now();
            let m = n64recomp::assemble(&self.prog, n64recomp::compile_some(&self.prog, &urgent, 0, arriere_plan(), true)?);
            let tc = tc.elapsed();
            for &i in &urgent {
                self.attente.remove(&i);
            }
            let n = m.instructions;
            self.installer(m, 0)?;
            self.envoyer(urgent.clone(), false);
            if std::env::var_os("N64_PROFIL").is_some() {
                eprintln!("[détail] découverte {:.1} compilation {:.1}", tg.as_secs_f32() * 1e3, tc.as_secs_f32() * 1e3);
            }
            eprintln!("[code] +{} régions ({n} instructions) en {:.1} ms (image connue)", urgent.len(), t0.elapsed().as_secs_f32() * 1000.0);
            return Ok(Some(im.name.clone()));
        }
        Ok(None)
    }

    /// Parmi `ids`, les régions dont le code en service est absent ou ancien (sans doublon).
    fn a_compiler(&self, mut ids: Vec<usize>) -> Vec<usize> {
        ids.sort_unstable();
        ids.dedup();
        ids.retain(|&i| {
            let p = &self.prog.regions[i];
            !self.regions.get(i).and_then(|r| r.as_ref()).is_some_and(|r| r.hash == p.hash && r.labels.len() == p.labels.len())
        });
        ids
    }

    /// Compilation en arrière-plan de régions du programme principal.
    fn envoyer(&mut self, ids: Vec<usize>, rapide: bool) {
        if ids.is_empty() {
            return;
        }
        self.generation += 1;
        for &i in &ids {
            self.attente.insert(i, self.generation);
        }
        let p = self.prog.instantane_pour(&ids);
        let _ = self.travaux.send((p, ids, self.generation, rapide));
    }

    /// Une tranche de découverte (au plus `budget`), compilée en arrière-plan. Une fois la file vide, les pages
    /// lues des images récoltées sont gardées sur le disque pour le prochain lancement.
    pub fn travailler(&mut self, budget: std::time::Duration) {
        if self.prog.file.is_empty() {
            return;
        }
        let t0 = std::time::Instant::now();
        let ids = self.prog.travailler(budget);
        let t1 = t0.elapsed();
        let n = ids.len();
        self.envoyer(ids, false);
        if std::env::var_os("N64_PROFIL").is_some() && t0.elapsed() > budget + std::time::Duration::from_millis(2) {
            eprintln!("[tranche] découverte {:.1} ms, envoi {:.1} ms ({n} régions)", t1.as_secs_f32() * 1e3, (t0.elapsed() - t1).as_secs_f32() * 1e3);
        }
        if self.prog.file.is_empty() {
            self.travailler_fin();
        }
    }

    /// Fin de partie : la découverte en cours est menée au bout pour que les pages soient gardées.
    pub fn terminer(&mut self) {
        while !self.prog.file.is_empty() {
            self.prog.travailler(std::time::Duration::from_secs(60));
        }
        self.travailler_fin();
    }

    pub fn travailler_fin(&mut self) {
        self.ecrire_utiles();
        for i in std::mem::take(&mut self.a_garder) {
            let im = self.prog.images[i].clone();
            im.suivre(false);
            let _ = self.garder(&im);
        }
    }

    /// Note les régions exécutées au moins une fois (contenu validé), en plus de celles des parties précédentes.
    fn ecrire_utiles(&self) {
        let mut u = lire_utiles(&self.dir);
        let avant = u.len();
        u.extend(self.prog.regions.iter().enumerate().filter(|(i, _)| self.vals[*i].load(std::sync::atomic::Ordering::Relaxed) != 0).map(|(_, r)| cle(r)));
        if u.len() != avant {
            let _ = std::fs::write(self.dir.join(UTILES), u.iter().flat_map(|k| k.to_le_bytes()).collect::<Vec<u8>>());
        }
    }

    /// Met en place le code préparé en arrière-plan. Vrai s'il y en avait.
    pub fn recevoir(&mut self) -> bool {
        let t0 = std::time::Instant::now();
        let eu = self.recevoir_();
        if std::env::var_os("N64_PROFIL").is_some() && t0.elapsed() > std::time::Duration::from_millis(3) {
            eprintln!("[réception] {:.1} ms", t0.elapsed().as_secs_f32() * 1e3);
        }
        eu
    }

    /// Régions rapides exécutées depuis la dernière image : leur version optimisée est demandée.
    fn promouvoir(&mut self) {
        let vals = self.vals;
        let mut servies = Vec::new();
        self.rapides.retain(|&i| {
            let sert = vals[i].load(std::sync::atomic::Ordering::Relaxed) != 0;
            if sert {
                servies.push(i);
            }
            !sert
        });
        self.envoyer(servies, false);
    }

    fn recevoir_(&mut self) -> bool {
        self.promouvoir();
        // Tout ce qui est prêt est réuni en un seul module : une seule mise en mémoire exécutable (appel
        // système parfois lent) par image.
        let mut tout = n64recomp::Module { code: Vec::new(), regions: Vec::new(), instructions: 0 };
        while let Ok((m, g)) = self.rx.try_recv() {
            for (i, mut x) in m.regions {
                // Seules les régions encore attendues dans cette génération (pas recompilées entre-temps).
                if self.attente.get(&i) != Some(&g) {
                    continue;
                }
                self.attente.remove(&i);
                let fin = m.code[x.off..].len().min(x.taille);
                while tout.code.len() % 16 != 0 {
                    tout.code.push(0xCC);
                }
                let off = tout.code.len();
                tout.code.extend_from_slice(&m.code[x.off..x.off + fin]);
                x.off = off;
                tout.regions.push((i, x));
            }
        }
        if tout.regions.is_empty() {
            return false;
        }
        let n = tout.regions.len();
        if std::env::var_os("N64_PROFIL").is_some() {
            eprintln!("[code] {n} régions préparées en arrière-plan");
        }
        self.installer(tout, 0).is_ok()
    }
}

const UTILES: &str = "utiles.bin";

/// Une région se reconnaît d'un lancement à l'autre à son adresse et à son contenu.
fn cle(r: &n64recomp::discover::Region) -> u64 {
    r.hash ^ (r.first() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

fn lire_utiles(dir: &Path) -> std::collections::BTreeSet<u64> {
    let v = std::fs::read(dir.join(UTILES)).unwrap_or_default();
    v.chunks_exact(8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).collect()
}

pub fn charger(r: &n64recomp::rom::Rom, dir: &Path) -> Result<Jeu, String> {
    let t0 = std::time::Instant::now();
    let prog = n64recomp::analyse(r, dir)?;
    let t_analyse = t0.elapsed();
    // Le code qui a servi aux parties précédentes d'abord ; le reste se compile derrière, pendant les logos.
    let deja = lire_utiles(dir);
    let (tot, reste): (Vec<usize>, Vec<usize>) = (0..prog.regions.len()).partition(|&i| deja.is_empty() || deja.contains(&cle(&prog.regions[i])));
    // Premier lancement (la préparation) : on ne sait pas encore ce qui sert, tout est compilé vite, puis optimisé au premier passage.
    let premiere = deja.is_empty();
    let m = n64recomp::assemble(&prog, n64recomp::compile_some(&prog, &tot, 0, 0, premiere)?);
    let (n, ins, taille) = (m.regions.len(), m.instructions, m.code.len());
    let fns: &'static mut [usize] = Box::leak(vec![0usize; CAP].into_boxed_slice());
    let vals: &'static [AtomicU32] = Box::leak((0..CAP).map(|_| AtomicU32::new(0)).collect());
    let (tx, rx) = channel::<Pret>();
    let (travaux, file) = channel::<Travail>();
    let file = std::sync::Arc::new(std::sync::Mutex::new(file));
    for _ in 0..arriere_plan() {
        let (file, tx) = (file.clone(), tx.clone());
        std::thread::spawn(move || loop {
            let Ok((p, ids, g, rapide)) = file.lock().unwrap().recv() else { return };
            if let Ok(c) = n64recomp::compile_some(&p, &ids, 0, 1, rapide) {
                let _ = tx.send((n64recomp::assemble(&p, c), g));
            }
        });
    }
    let mut j = Jeu { prog, fns, vals, faux: Vec::new(), regions: Vec::new(), labels: Default::default(), proches: Box::new([(u32::MAX, 0); 1024]), pages: None, dir: dir.to_path_buf(), rx, travaux, attente: Default::default(), generation: 0, a_garder: Vec::new(), rapides: Vec::new() };
    j.installer(m, 0)?;
    for lot in reste.chunks(64) {
        j.envoyer(lot.to_vec(), true);
    }
    j.rapides = if premiere { tot } else { reste.clone() };
    eprintln!("[code] {n} régions, {ins} instructions, {:.1} Mo, compilé en {:.2} s (analyse {:.2} s, {} régions ensuite)", taille as f32 / 1048576.0, t0.elapsed().as_secs_f32(), t_analyse.as_secs_f32(), reste.len());
    Ok(j)
}
