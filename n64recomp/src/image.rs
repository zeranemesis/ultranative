//! Une image : ce qu'il y avait en mémoire (adresses virtuelles) quand du code y a été vu.
//! L'image de démarrage vient de la ROM ; les autres sont écrites par le runtime quand il rencontre
//! une adresse sans code recompilé (overlays, code décompressé, pages du TLB).
//! Format de fichier : suite de [base u32 BE][longueur u32 BE][octets gros-boutistes].

pub struct Image {
    pub name: String,
    pub chunks: Vec<(u32, Vec<u8>)>,
    /// Suivi des pages de 4 Ko lues par l'analyse (pour ne garder qu'elles sur le disque).
    suivi: AtomicBool,
    lu: Mutex<BTreeSet<u32>>,
}

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

impl Image {
    pub fn new(name: String, chunks: Vec<(u32, Vec<u8>)>) -> Image {
        Image { name, chunks, suivi: AtomicBool::new(false), lu: Mutex::new(BTreeSet::new()) }
    }

    /// Commence ou arrête de noter les pages lues.
    pub fn suivre(&self, on: bool) {
        self.suivi.store(on, Ordering::Relaxed);
    }

    /// Pages lues par l'analyse : (adresse, contenu).
    pub fn pages_lues(&self) -> Vec<(u32, &[u8])> {
        let lu = self.lu.lock().unwrap();
        lu.iter()
            .filter_map(|&pg| {
                let (base, d) = self.chunks.iter().find(|(b, d)| pg.wrapping_sub(*b) < d.len() as u32)?;
                let o = (pg - base) as usize;
                Some((pg, &d[o..(o + 4096).min(d.len())]))
            })
            .collect()
    }

    pub fn word(&self, a: u32) -> Option<u32> {
        if a & 3 != 0 {
            return None;
        }
        if self.suivi.load(Ordering::Relaxed) {
            self.lu.lock().unwrap().insert(a & !0xFFF);
        }
        for (base, d) in &self.chunks {
            let o = a.wrapping_sub(*base) as usize;
            if o + 4 <= d.len() {
                return Some(u32::from_be_bytes(d[o..o + 4].try_into().unwrap()));
            }
        }
        None
    }

    /// Index : [adresse u32][empreinte u64] vers le magasin de pages partagé.
    fn depuis_index(d: &[u8], name: String, pages: &Pages) -> std::io::Result<Image> {
        let mut chunks: Vec<(u32, Vec<u8>)> = Vec::new();
        for e in d.chunks_exact(12) {
            let a = u32::from_be_bytes(e[..4].try_into().unwrap());
            let k = u64::from_be_bytes(e[4..].try_into().unwrap());
            let pg = pages.map.get(&k).ok_or_else(|| std::io::Error::other(format!("{name} : page {k:016x} absente")))?;
            match chunks.last_mut() {
                Some((b, c)) if *b + c.len() as u32 == a && c.len() % 4096 == 0 => c.extend_from_slice(pg),
                _ => chunks.push((a, pg.clone())),
            }
        }
        Ok(Image::new(name, chunks))
    }

    /// Image depuis le contenu d'un fichier .img.
    pub fn parse(d: &[u8], name: String) -> Image {
        let mut chunks = Vec::new();
        let mut o = 0;
        while o + 8 <= d.len() {
            let base = u32::from_be_bytes(d[o..o + 4].try_into().unwrap());
            let len = u32::from_be_bytes(d[o + 4..o + 8].try_into().unwrap()) as usize;
            o += 8;
            chunks.push((base, d[o..o + len].to_vec()));
            o += len;
        }
        Image::new(name, chunks)
    }
}


/// Magasin de pages partagé par les images récoltées (`pages.bin`) : une page présente dans plusieurs
/// images (code chargé à chaque niveau) n'est écrite qu'une fois.
/// Format : [empreinte u64][longueur u32][octets]. Avec `ECART` dans la longueur, les octets sont les seules
/// différences avec une page déjà écrite (même code, données voisines changées) : voir `ecart`.
#[derive(Default)]
pub struct Pages {
    pub map: std::collections::HashMap<u64, Vec<u8>>,
    /// Pages déjà vues à chaque adresse, dans l'ordre.
    vues: std::collections::HashMap<u32, Vec<u64>>,
}

const ECART: u32 = 1 << 31;

/// Différences de `d` avec `b` (même taille), par mots : suite de [rang u16][nombre u16][mots].
fn ecart(b: &[u8], d: &[u8]) -> Vec<u8> {
    let (b, d) = (b.as_chunks::<4>().0, d.as_chunks::<4>().0);
    let mut v = Vec::new();
    let mut i = 0;
    while i < d.len() {
        let n = (i..d.len()).take_while(|&k| b[k] != d[k]).count();
        if n > 0 {
            v.extend_from_slice(&(i as u16).to_be_bytes());
            v.extend_from_slice(&(n as u16).to_be_bytes());
            v.extend_from_slice(d[i..i + n].as_flattened());
        }
        i += n + 1;
    }
    v
}

/// Page refaite depuis sa voisine `b` ; `None` si le fichier est abîmé.
fn refaire(b: &[u8], mut e: &[u8]) -> Option<Vec<u8>> {
    let mut d = b.to_vec();
    while let Some((t, reste)) = e.split_first_chunk::<4>() {
        let (o, n) = (u16::from_be_bytes([t[0], t[1]]) as usize * 4, u16::from_be_bytes([t[2], t[3]]) as usize * 4);
        d.get_mut(o..o + n)?.copy_from_slice(reste.get(..n)?);
        e = &reste[n..];
    }
    Some(d)
}

/// Images de `index.bin` : (nom, [adresse u32][empreinte u64]…), et la longueur lisible.
fn lire_index(d: &[u8]) -> (Vec<(String, &[u8])>, usize) {
    let (mut v, mut o) = (Vec::new(), 0);
    while o < d.len() {
        let nl = d[o] as usize;
        if o + 1 + nl + 4 > d.len() {
            break;
        }
        let n = u32::from_be_bytes(d[o + 1 + nl..o + 5 + nl].try_into().unwrap()) as usize;
        let (debut, fin) = (o + 5 + nl, o + 5 + nl + 12 * n);
        if fin > d.len() {
            break; // fin tronquée
        }
        v.push((String::from_utf8_lossy(&d[o + 1..o + 1 + nl]).into_owned(), &d[debut..fin]));
        o = fin;
    }
    (v, o)
}

fn empreinte(d: &[u8]) -> u64 {
    // FNV-1a 64 bits : stable d'une version à l'autre.
    d.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// Fin tronquée (arrêt pendant une écriture) : enlevée, sinon tout ce qui serait ajouté derrière serait illisible.
fn couper(f: &std::path::Path, bon: usize, taille: usize) {
    if bon < taille {
        let _ = std::fs::OpenOptions::new().write(true).open(f).and_then(|f| f.set_len(bon as u64));
    }
}

impl Pages {
    pub fn load(dir: &std::path::Path) -> Pages {
        let mut map = std::collections::HashMap::<u64, Vec<u8>>::new();
        if let Ok(d) = std::fs::read(dir.join("pages.bin")) {
            let mut o = 0;
            while o + 12 <= d.len() {
                let k = u64::from_be_bytes(d[o..o + 8].try_into().unwrap());
                let l = u32::from_be_bytes(d[o + 8..o + 12].try_into().unwrap());
                let n = (l & !ECART) as usize;
                if o + 12 + n > d.len() {
                    break;
                }
                let pg = &d[o + 12..o + 12 + n];
                // Page abîmée ou d'un autre format : ignorée (l'image qui la cite sera récoltée de nouveau).
                let pg = match pg.split_first_chunk::<8>() {
                    Some((b, e)) if l & ECART != 0 => map.get(&u64::from_be_bytes(*b)).and_then(|b| refaire(b, e)),
                    _ => Some(pg.to_vec()),
                };
                if let Some(pg) = pg.filter(|pg| empreinte(pg) == k) {
                    map.insert(k, pg);
                }
                o += 12 + n;
            }
            couper(&dir.join("pages.bin"), o, d.len());
        }
        let mut p = Pages { map, vues: Default::default() };
        for (_, im) in lire_index(&std::fs::read(dir.join("index.bin")).unwrap_or_default()).0 {
            for e in im.chunks_exact(12) {
                p.voir(u32::from_be_bytes(e[..4].try_into().unwrap()), u64::from_be_bytes(e[4..].try_into().unwrap()));
            }
        }
        p
    }

    fn voir(&mut self, a: u32, k: u64) {
        let v = self.vues.entry(a).or_default();
        if !v.contains(&k) {
            v.push(k);
        }
    }

    /// La plus petite écriture de `pg` à partir d'une page vue à la même adresse, si elle fait gagner de la place.
    fn voisine(&self, a: u32, pg: &[u8]) -> Option<Vec<u8>> {
        self.vues.get(&a)?.iter().rev().take(32).filter_map(|k| {
            let b = self.map.get(k).filter(|b| b.len() == pg.len() && pg.len() % 4 == 0)?;
            Some([&k.to_be_bytes()[..], &ecart(b, pg)].concat())
        }).min_by_key(|v| v.len()).filter(|v| v.len() < pg.len())
    }

    /// Images enregistrées dans `index.bin`, dans l'ordre de leur récolte. Une image qui cite une page
    /// absente (fichier abîmé) est ignorée : son code sera récolté de nouveau en jeu.
    pub fn images(&self, dir: &std::path::Path) -> Vec<Image> {
        let mut v = Vec::new();
        let Ok(d) = std::fs::read(dir.join("index.bin")) else { return v };
        let (l, o) = lire_index(&d);
        for (name, e) in l {
            if let Ok(im) = Image::depuis_index(e, name, self) {
                v.push(im);
            }
        }
        couper(&dir.join("index.bin"), o, d.len());
        v
    }

    /// Enregistre une image : ses pages nouvelles dans `pages.bin`, son index à la suite de `index.bin`
    /// (deux fichiers en tout, quel que soit le nombre d'images : pas de place perdue par le disque).
    pub fn save(&mut self, dir: &std::path::Path, name: &str, pages: &[(u32, &[u8])]) -> std::io::Result<()> {
        use std::io::Write;
        std::fs::create_dir_all(dir)?;
        let nom = &name.as_bytes()[..name.len().min(255)];
        let mut idx = vec![nom.len() as u8];
        idx.extend_from_slice(nom);
        idx.extend_from_slice(&(pages.len() as u32).to_be_bytes());
        let mut neuves = Vec::new();
        for &(a, pg) in pages {
            let k = empreinte(pg);
            idx.extend_from_slice(&a.to_be_bytes());
            idx.extend_from_slice(&k.to_be_bytes());
            if !self.map.contains_key(&k) {
                neuves.extend_from_slice(&k.to_be_bytes());
                let e = self.voisine(a, pg);
                let (d, m) = e.as_deref().map_or((pg, 0), |e| (e, ECART));
                neuves.extend_from_slice(&(d.len() as u32 | m).to_be_bytes());
                neuves.extend_from_slice(d);
                self.map.insert(k, pg.to_vec());
            }
            self.voir(a, k);
        }
        // Pages d'abord, index ensuite : un index écrit ne désigne jamais une page absente.
        std::fs::OpenOptions::new().create(true).append(true).open(dir.join("pages.bin"))?.write_all(&neuves)?;
        std::fs::OpenOptions::new().create(true).append(true).open(dir.join("index.bin"))?.write_all(&idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_aller_retour() {
        let dir = std::env::temp_dir().join(format!("n64pages{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a: Vec<u8> = (0..4096u32).map(|i| (i * 7 % 13) as u8).collect();
        let b = vec![0x27u8; 4096];
        let mut p = Pages::default();
        p.save(&dir, "x", &[(0x8010_0000, &a), (0x8010_1000, &b), (0x8020_0000, &a)]).unwrap();
        p.save(&dir, "y", &[(0x8030_0000, &b)]).unwrap();
        let q = Pages::load(&dir);
        let ims = q.images(&dir);
        assert_eq!(ims.len(), 2);
        let x = &ims[0];
        assert_eq!(x.name, "x");
        assert_eq!(x.chunks.len(), 2);
        assert_eq!(x.chunks[0].1.len(), 8192);
        assert_eq!(x.word(0x8010_1000), Some(0x2727_2727));
        assert_eq!(&x.chunks[1].1, &a);
        assert_eq!(q.map.len(), 2);
        // Même page avec trois mots changés (dont le premier et le dernier) : seules les différences sont écrites.
        let mut c = a.clone();
        for o in [0, 2000, 4092] {
            c[o] ^= 0xFF;
        }
        let avant = std::fs::metadata(dir.join("pages.bin")).unwrap().len();
        let mut q = q;
        q.save(&dir, "z", &[(0x8010_0000, &c)]).unwrap();
        assert_eq!(std::fs::metadata(dir.join("pages.bin")).unwrap().len() - avant, 12 + 8 + 3 * 8);
        assert_eq!(Pages::load(&dir).images(&dir)[2].chunks, vec![(0x8010_0000, c)]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
