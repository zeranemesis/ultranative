//! Packs de textures : des PNG aux noms « Rice » (JEU#CRC#format#taille[#CRC de palette]_all.png…), ceux de GLideN64 et
//! de Project64. Les images sont lues et envoyées à la carte graphique par des fils à part : en attendant, le jeu garde
//! sa texture. N64_EXTRAIRE=dossier : écrit les textures du jeu sous ces mêmes noms.

use crate::gfx::{Tex, Tile};
use crate::Host;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------- noms de fichiers

/// Nom « Rice » (GLideN64, TxHiResLoader.cpp, checkFileName) ; `$` remplace une des deux sommes.
#[derive(PartialEq, Debug)]
pub struct Nom {
    /// Palette dans la moitié haute, texture dans la basse (TxHiResCache.cpp).
    crc: u64,
    fmt: u32,
    siz: u32,
    genre: Partie,
}

#[derive(PartialEq, Debug, Clone, Copy)]
enum Partie {
    Tout,
    Rvb,
    Alpha,
}

impl Nom {
    pub fn lire(fichier: &str) -> Option<Nom> {
        let n = fichier.to_lowercase();
        let (n, suffixe) = n.strip_suffix(".png")?.rsplit_once('_')?;
        let genre = match suffixe {
            "all" | "allcibyrgba" | "cibyrgba" => Partie::Tout,
            "rgb" => Partie::Rvb,
            "a" => Partie::Alpha,
            _ => return None,
        };
        let hexa = |s: &str, n: usize| u32::from_str_radix(s, 16).ok().filter(|_| s.len() == n);
        let mut m = n.split('#').skip(1);
        let (c, f, s, p) = (m.next()?, m.next()?, m.next()?, m.next());
        let (fmt, siz) = (hexa(f, 1)?, hexa(s, 1)?);
        let crc = match (c, p) {
            ("$", Some(p)) => hexa(p, 8)? as u64,
            (c, None | Some("$")) => hexa(c, 8).filter(|&c| c != 0)? as u64,
            (c, Some(p)) => (hexa(p, 8)? as u64) << 32 | hexa(c, 8).filter(|&c| c != 0)? as u64,
        };
        Some(Nom { crc, fmt, siz, genre })
    }
}

struct Fichiers {
    image: PathBuf,
    alpha: Option<PathBuf>,
    /// Format et taille des texels de la texture remplacée.
    fmt: u32,
    siz: u32,
}

/// Textures des packs actifs et, par somme, format et taille, leur numéro (à partir de 1).
struct Pack {
    fichiers: Vec<Fichiers>,
    index: HashMap<(u64, u32, u32), u32>,
}

static PACK: OnceLock<Pack> = OnceLock::new();

/// Les textures de deux packs actifs : celles du plus haut dans la liste l'emportent.
fn indexer(dossiers: &[PathBuf]) -> Pack {
    let mut p = Pack { fichiers: Vec::new(), index: HashMap::new() };
    for d in dossiers {
        let mut alphas = HashMap::new();
        let mut vus = Vec::new();
        for f in crate::mods::parcourir(d) {
            let Some(n) = f.file_name().and_then(|n| n.to_str()).and_then(Nom::lire) else { continue };
            let cle = (n.crc, n.fmt, n.siz);
            if n.genre == Partie::Alpha {
                alphas.entry(cle).or_insert(f);
            } else if !p.index.contains_key(&cle) {
                p.fichiers.push(Fichiers { image: f, alpha: None, fmt: n.fmt, siz: n.siz });
                p.index.insert(cle, p.fichiers.len() as u32);
                vus.push((cle, n.genre));
            }
        }
        for (cle, genre) in vus {
            if genre == Partie::Rvb {
                p.fichiers[p.index[&cle] as usize - 1].alpha = alphas.remove(&cle);
            }
        }
    }
    p
}

// ---------------------------------------------------------------- sommes « Rice »

/// Chargement en TMEM : ce que GLideN64 garde dans gDP.loadInfo (gDP.cpp, gDPLoadBlock et gDPLoadTile).
#[derive(Clone, Copy, Default, Hash)]
struct Charge {
    adresse: u32,
    uls: u32,
    ult: u32,
    largeur: u32,
    hauteur: u32,
    /// Largeur de l'image d'où vient la tuile.
    image: u32,
    siz: u32,
    dxt: u32,
    tuile: bool,
}

/// Suivi des chargements, sur le fil du jeu.
pub struct Suivi {
    charges: Box<[Charge; 512]>,
    /// Plus grande taille chargée par chaque tile depuis le dernier dessin (loadWidth, loadHeight), et dernier tile chargé.
    cumul: [(u32, u32); 8],
    dernier: usize,
    /// Palettes telles qu'elles sont en RDRAM, octets dans l'ordre d'un PC (gDP.TexFilterPalette).
    palettes: [u8; 1024],
    /// hack_MK64 de GLideN64 : hauteurs chargées ramenées à un nombre pair.
    mk64: bool,
    extraire: Option<(String, Sender<(String, Tex)>)>,
    ecrites: std::collections::HashSet<(u64, u32, u32)>,
}

/// Octet de la RDRAM tel que GLideN64 le lit : ses mots de 32 bits y sont en petit-boutiste.
fn octet(h: &Host, a: u32) -> u8 {
    h.mem.r8((a ^ 3) & 0x7F_FFFF)
}

/// RiceCRC32 de GLideN64 (TxUtil.cpp, Hiroshi Morii, GPL v2 ou ultérieure) : `lire(o)` rend l'octet `o`, les lignes sont lues
/// de droite à gauche par mots de 32 bits. Une ligne de moins de quatre octets lit un mot qui commence avant elle.
fn rice(lire: impl Fn(u32) -> u8, largeur: u32, hauteur: u32, siz: u32, pas: u32) -> u32 {
    let octets = (largeur << siz >> 1) as i32;
    let (mut crc, mut ligne) = (0u32, 0u32);
    for y in (0..hauteur).rev() {
        let mut x = octets - 4;
        let mut mot;
        loop {
            let a = ligne.wrapping_add(x as u32);
            mot = u32::from_le_bytes([0, 1, 2, 3].map(|k| lire(a.wrapping_add(k)))) ^ x as u32;
            crc = crc.rotate_left(4).wrapping_add(mot);
            x -= 4;
            if x < 0 {
                break;
            }
        }
        crc = crc.wrapping_add(mot ^ y);
        ligne = ligne.wrapping_add(pas);
    }
    crc
}

/// checksum64 de GLideN64 (TxUtil.cpp) : la palette n'est lue que jusqu'au plus grand indice de la texture. `None` pour un aplat
/// d'indice 0 : cette somme-là lit deux octets à côté de sa couleur, tous les aplats auraient le même nom.
fn somme(lire: impl Fn(u32) -> u8, (l, h): (u32, u32), siz: u32, pas: u32, palette: Option<&[u8]>) -> Option<u64> {
    let crc = rice(&lire, l, h, siz, pas) as u64;
    let Some(p) = palette else { return Some(crc) };
    let mut max = 0;
    for o in (0..h).flat_map(|y| (0..l << siz >> 1).map(move |x| y.wrapping_mul(pas).wrapping_add(x))) {
        let b = lire(o) as u32;
        max = max.max(if siz == 0 { (b >> 4).max(b & 15) } else { b });
    }
    (max > 0).then(|| (rice(|o| p.get(o as usize).copied().unwrap_or(0), max + 1, 1, 2, 0) as u64) << 32 | crc)
}

/// Mots de 64 bits par ligne d'après dxt (GLideN64, Textures.cpp, ReverseDXT) ; un dxt court laisse un doute, levé par la largeur.
fn mots_par_ligne(dxt: u32, largeur: u32, siz: u32) -> u32 {
    if dxt == 0x800 {
        return 1;
    }
    let bas = 2047 / dxt;
    let bas = bas + (2048u32.div_ceil(bas.max(1)) > dxt || bas == 0) as u32;
    let haut = 2047 / (dxt - 1);
    let voulu = (if siz == 0 { largeur / 16 } else { (largeur << (siz - 1)) / 8 }).max(1);
    if (bas..=haut).contains(&voulu) { voulu } else { (bas + haut) / 2 }
}

/// Coordonnées entières d'un tile, comme GLideN64 : (uls, ult, lrs, lrt).
fn bornes(t: &Tile) -> (u32, u32, u32, u32) {
    (t.uls >> 2 & 0x3FF, t.ult >> 2 & 0x3FF, t.lrs >> 2 & 0x3FF, t.lrt >> 2 & 0x3FF)
}

impl Suivi {
    /// `None` sans pack actif ni extraction : le jeu ne paie alors rien.
    pub fn ouvrir(rom: &[u8], dossiers: &[PathBuf]) -> Option<Box<Suivi>> {
        let vers = std::env::var_os("N64_EXTRAIRE").filter(|d| !d.is_empty()).map(PathBuf::from);
        if dossiers.is_empty() && vers.is_none() {
            return None;
        }
        let p = PACK.get_or_init(|| indexer(dossiers));
        eprintln!("[textures] {} images dans {} pack(s)", p.fichiers.len(), dossiers.len());
        let nom = String::from_utf8_lossy(&rom[0x20..0x34]).trim_end_matches([' ', '\0']).replace(|c: char| c.is_control() || "<>:\"/\\|?*\u{FFFD}#".contains(c), "_");
        let mk64 = nom.contains("MARIOKART64");
        Some(Box::new(Suivi { charges: Box::new([Charge::default(); 512]), cumul: [(0, 0); 8], dernier: 0, palettes: [0; 1024], mk64, extraire: vers.map(|d| (nom, ecrivain(d))), ecrites: Default::default() }))
    }

    /// Un chargement recouvre ce qui était connu plus loin en TMEM.
    fn noter(&mut self, tmem: u32, octets: u32, c: Charge) {
        let d = tmem as usize & 511;
        let fin = (d + octets.div_ceil(8) as usize).clamp(d + 1, 512);
        self.charges[d..fin].fill(Charge::default());
        self.charges[d] = c;
    }

    pub fn bloc(&mut self, (_, siz, _, adresse): (u32, u32, u32, u32), n: usize, t: &Tile, octets: u32, dxt: u32) {
        self.dernier = n;
        self.noter(t.tmem, octets, Charge { adresse, siz, dxt, ..Default::default() });
    }

    pub fn tuile(&mut self, (_, siz, image, adresse): (u32, u32, u32, u32), n: usize, t: &Tile, deux_cycles: bool) {
        let (uls, ult, lrs, lrt) = bornes(t);
        self.dernier = n;
        if lrs < uls || lrt < ult {
            return;
        }
        let borne = |v: u32, m: u32| if m != 0 { v.min(1 << m) } else { v };
        let (h, largeur, hauteur) = (lrt - ult + 1, borne(lrs - uls + 1, t.masks), borne(lrt - ult + 1, t.maskt));
        self.noter(t.tmem, t.line * 8 * h, Charge { adresse, uls, ult, largeur, hauteur, image, siz, dxt: 0, tuile: true });
        if t.line == 0 {
            return;
        }
        let c = &mut self.cumul[n];
        if t.masks == 0 {
            c.0 = c.0.max(largeur);
        }
        if t.maskt == 0 {
            c.1 = c.1.max(hauteur + if !deux_cycles && t.tmem % t.line == 0 { t.tmem / t.line } else { 0 });
        }
    }

    pub fn tlut(&mut self, h: &Host, adresse: u32, t: &Tile, n: usize) {
        let d = (t.tmem as usize).wrapping_sub(256) * 2;
        for k in 0..n * 2 {
            if let Some(o) = self.palettes.get_mut(d.wrapping_add(k)) {
                *o = octet(h, adresse + k as u32);
            }
        }
    }

    /// À la première lecture d'un tile après un chargement : la taille vue par GLideN64 est celle que plusieurs chargements ont
    /// réunie (Textures.cpp, _calcTileSizes). Rend de quoi distinguer deux chargements au même contenu.
    pub fn lecture(&mut self, g: &[Tile; 8], t: &Tile, tlut: u32) -> u64 {
        let k = t.tmem as usize & if tlut == 0 { 511 } else { 255 };
        let l = &g[self.dernier];
        let (cl, ch) = std::mem::take(&mut self.cumul[self.dernier]);
        let c = &mut self.charges[k];
        if l.tmem == t.tmem {
            if cl != 0 && l.masks == 0 {
                c.largeur = cl;
            }
            if ch != 0 && l.maskt == 0 {
                c.hauteur = ch;
            }
        }
        use std::hash::{Hash, Hasher};
        let mut s = std::hash::DefaultHasher::new();
        // L'adresse ne compte pas : le même contenu chargé d'ailleurs donne la même texture.
        (Charge { adresse: (c.adresse != 0) as u32, ..*c }, bornes(t), t.masks, t.maskt, t.cms & 2, t.cmt & 2).hash(&mut s);
        s.finish()
    }

    /// Somme « Rice » de la texture d'un tile et taille qu'elle couvre (GLideN64, Textures.cpp, _loadHiresTexture).
    fn mesurer(&self, h: &Host, t: &Tile, tlut: u32) -> Option<(u64, u32, u32)> {
        let c = &self.charges[t.tmem as usize & 511];
        if c.adresse == 0 {
            return None;
        }
        let (uls, ult, lrs, lrt) = bornes(t);
        let (l, ht, pas, adresse);
        if c.tuile {
            pas = c.image << c.siz >> 1;
            adresse = c.adresse + c.ult * pas + (((c.uls << c.siz) + 1) >> 1);
            l = c.largeur.min(c.image) << c.siz.saturating_sub(t.siz);
            ht = if self.mk64 { c.hauteur & !1 } else { c.hauteur };
        } else {
            let (tl, th) = ((lrs.wrapping_sub(uls) & 0x3FF) + 1, (lrt.wrapping_sub(ult) & 0x3FF) + 1);
            let cote = |m: u32, n: u32| if m == 0 { n } else { 1 << m };
            let (ml, mh) = (cote(t.masks, tl), cote(t.maskt, th));
            l = if t.cms & 2 != 0 && tl <= 256 { ml.min(tl) } else { ml };
            ht = if (t.cmt & 2 != 0 && th <= 256) || mh > 256 { mh.min(th) } else { mh };
            // Largeur de la texture en service, qui ne sert qu'à lever le doute de dxt.
            let place = if tlut == 0 { 8192 >> t.siz } else { [4096, 2048, 2048, 1024][t.siz as usize & 3] };
            let service = if t.cms & 2 != 0 { ml.min(tl) } else if ml * mh <= place { ml } else { tl };
            pas = match c.dxt {
                _ if t.siz == 3 => t.line << 4,
                0 => t.line << 3,
                1 => 8,
                d => mots_par_ligne(d, service, t.siz) << 3,
            };
            adresse = c.adresse;
        }
        if !(1..=1024).contains(&l) || !(1..=1024).contains(&ht) {
            return None;
        }
        let palette = (t.siz < 2 && (tlut != 0 || t.fmt == 2)).then(|| &self.palettes[if t.siz == 1 { 0 } else { t.pal as usize * 32 }..]);
        Some((somme(|o| octet(h, adresse.wrapping_add(o)), (l, ht), t.siz, pas, palette)?, l, ht))
    }

    /// Texture du pack pour ce tile : son numéro et la taille, en texels du jeu, qu'elle couvre.
    pub fn chercher(&self, h: &Host, t: &Tile, tlut: u32) -> Option<(u32, u32, u32)> {
        let p = PACK.get().filter(|p| !p.fichiers.is_empty())?;
        let (crc, l, ht) = self.mesurer(h, t, tlut)?;
        // Les deux sommes, puis chacune seule (TxFilter.cpp, hirestex) ; format et taille doivent être les mêmes (TxCache.cpp).
        [crc, crc >> 32, crc & 0xFFFF_FFFF].iter().filter(|&&c| c != 0).find_map(|&c| p.index.get(&(c, t.fmt, t.siz))).map(|&n| (n | if tlut == 3 { IA16 } else { 0 }, l, ht))
    }

    /// Texture pas encore extraite : le nom de son fichier, et sa taille.
    pub fn a_extraire(&mut self, h: &Host, t: &Tile, tlut: u32) -> Option<(String, (u32, u32))> {
        self.extraire.as_ref()?;
        let (crc, l, ht) = self.mesurer(h, t, tlut)?;
        if !self.ecrites.insert((crc, t.fmt, t.siz)) {
            return None;
        }
        let debut = format!("{}#{:08X}#{:X}#{:X}", self.extraire.as_ref()?.0, crc as u32, t.fmt, t.siz);
        // Mêmes cas que GLideN64 (TxFilter.cpp, dmptx).
        Some((if t.fmt == 2 || (t.fmt, t.siz) == (0, 0) { format!("{debut}#{:08X}_ciByRGBA.png", (crc >> 32) as u32) } else { debut + "_all.png" }, (l, ht)))
    }

    pub fn extraire(&self, nom: String, t: Tex) {
        if let Some((_, tx)) = &self.extraire {
            let _ = tx.send((nom, t));
        }
    }
}

/// Fil qui écrit les textures extraites ; un fichier déjà là (que le joueur a pu retoucher) n'est jamais remplacé.
fn ecrivain(dir: PathBuf) -> Sender<(String, Tex)> {
    let (tx, rx) = channel::<(String, Tex)>();
    std::thread::spawn(move || {
        let _ = std::fs::create_dir_all(&dir);
        for (nom, t) in rx {
            let f = dir.join(nom);
            if !f.exists() {
                if let Err(e) = ecrire_png(&f, t.w, t.h, &t.rgba) {
                    eprintln!("[textures] {} : {e}", f.display());
                }
            }
        }
    });
    tx
}

pub fn ecrire_png(f: &Path, l: u32, h: u32, rgba: &[u8]) -> Result<(), String> {
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(f).map_err(|e| e.to_string())?), l, h);
    e.set_color(png::ColorType::Rgba);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().and_then(|mut w| w.write_image_data(&rgba[..(l * h * 4) as usize])).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- images

/// Plus grand côté accepté.
const COTE: u32 = 4096;

fn ouvrir_png(f: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    lire_png(std::io::BufReader::new(std::fs::File::open(f).map_err(|e| e.to_string())?))
}

/// Largeur, hauteur et points RVBA d'un PNG de 4096 x 4096 au plus.
pub fn lire_png(f: impl std::io::BufRead + std::io::Seek) -> Result<(u32, u32, Vec<u8>), String> {
    let mut d = png::Decoder::new_with_limits(f, png::Limits { bytes: 128 << 20 });
    d.set_transformations(png::Transformations::normalize_to_color8());
    let mut r = d.read_info().map_err(|e| e.to_string())?;
    let (l, h) = (r.info().width, r.info().height);
    if l > COTE || h > COTE {
        return Err(format!("image de {l}x{h}, {COTE}x{COTE} au plus"));
    }
    let mut b = vec![0; r.output_buffer_size().ok_or("image trop grande")?];
    let i = r.next_frame(&mut b).map_err(|e| e.to_string())?;
    b.truncate(i.buffer_size());
    let rgba = match i.color_type {
        png::ColorType::Rgba => b,
        png::ColorType::Rgb => b.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => b.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        _ => b.iter().flat_map(|&g| [g, g, g, 255]).collect(),
    };
    Ok((l, h, rgba))
}

/// Dans le numéro d'une image : lue par le jeu avec une palette IA16, dont la transparence est progressive.
const IA16: u32 = 1 << 31;

/// Image d'une texture, alpha compris (TxHiResLoader.cpp, loadFileInfoTex).
fn image(f: &Fichiers, ia16: bool) -> Result<(u32, u32, Vec<u8>), String> {
    let (l, h, mut px) = ouvrir_png(&f.image)?;
    if let Some(a) = &f.alpha {
        let (la, ha, pa) = ouvrir_png(a)?;
        if (la, ha) != (l, h) {
            return Err("les images _rgb et _a n'ont pas la même taille".into());
        }
        px.chunks_exact_mut(4).zip(pa.chunks_exact(4)).for_each(|(p, a)| p[3] = a[0]);
    }
    // Format d'intensité : une image sans transparence prend sa clarté pour alpha.
    if f.fmt == 4 && px.chunks_exact(4).all(|p| p[3] >= 0xFE) {
        px.chunks_exact_mut(4).for_each(|p| p[3] = ((p[0] as u32 + p[1] as u32 + p[2] as u32) / 3) as u8);
    }
    if f.fmt == 2 && !ia16 || (f.fmt, f.siz) == (0, 2) {
        detourer(l as usize, h as usize, &mut px);
    }
    Ok((l, h, px))
}

/// Texture à alpha d'un bit, coupé à la moitié comme une conversion en 5551 ; les points transparents prennent la couleur de leurs voisins opaques
/// (le filtre la mélange au bord). Une image dont l'alpha est déjà net garde ses couleurs, comme le jeu.
fn detourer(l: usize, h: usize, px: &mut [u8]) {
    if px.chunks_exact(4).all(|p| p[3] == 0 || p[3] == 255) {
        return;
    }
    let opaque: Vec<bool> = px.chunks_exact(4).map(|p| p[3] >= 128).collect();
    px.chunks_exact_mut(4).for_each(|p| p[3] = if p[3] >= 128 { 255 } else { 0 });
    for i in (0..l * h).filter(|&i| !opaque[i]) {
        let (x, y) = (i % l, i / l);
        let (mut s, mut n) = ([0u32; 3], 0);
        for v in (y.saturating_sub(1)..(y + 2).min(h)).flat_map(|b| (x.saturating_sub(1)..(x + 2).min(l)).map(move |a| b * l + a)).filter(|&v| opaque[v]) {
            n += 1;
            (0..3).for_each(|c| s[c] += px[v * 4 + c] as u32);
        }
        if n > 0 {
            (0..3).for_each(|c| px[i * 4 + c] = (s[c] / n) as u8);
        }
    }
}

/// Moitié d'une image, moyenne de quatre points (couleurs pesées par leur alpha, sinon les bords découpés noircissent).
fn moitie(l: u32, h: u32, px: &[u8]) -> (u32, u32, Vec<u8>) {
    let (l2, h2) = ((l / 2).max(1), (h / 2).max(1));
    let mut v = Vec::with_capacity((l2 * h2 * 4) as usize);
    for y in 0..h2 {
        for x in 0..l2 {
            let q = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(a, b)| {
                let o = (((y * 2 + b).min(h - 1) * l + (x * 2 + a).min(l - 1)) * 4) as usize;
                [0, 1, 2, 3].map(|c| px[o + c] as u32)
            });
            let a: u32 = q.iter().map(|p| p[3]).sum();
            v.extend([0, 1, 2].map(|c| if a == 0 { q.iter().map(|p| p[c]).sum::<u32>() / 4 } else { q.iter().map(|p| p[c] * p[3]).sum::<u32>() / a } as u8));
            v.push((a / 4) as u8);
        }
    }
    (l2, h2, v)
}

// ---------------------------------------------------------------- côté carte graphique

/// Mémoire de la carte graphique laissée aux packs.
const OCTETS: usize = 512 << 20;
/// Passages de rendu après lesquels une texture qui n'a plus servi peut partir.
const VIEUX: u64 = 1000;

enum Etat {
    Demandee,
    Prete { vue: wgpu::TextureView, octets: usize, vu: u64 },
    Refusee,
}

type Prete = Option<(wgpu::TextureView, usize)>;

/// Textures des packs, côté rendu.
pub struct Hd {
    etats: HashMap<u32, Etat>,
    demandes: Sender<u32>,
    pretes: Receiver<(u32, Prete)>,
    octets: usize,
    /// Mémoire pleine de textures en service : rien n'est demandé avant ce passage.
    plein: u64,
    /// N64_PACK_ATTENDRE=1 (essais) : le jeu attend chaque image, le résultat ne dépend plus de la vitesse du PC.
    attendre: bool,
}

pub fn actif() -> bool {
    PACK.get().is_some_and(|p| !p.fichiers.is_empty())
}

impl Hd {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Hd> {
        if !actif() {
            return None;
        }
        let (demandes, file) = channel::<u32>();
        let (tx, pretes) = channel();
        let file = Arc::new(Mutex::new(file));
        for _ in 0..2 {
            let (file, tx, device, queue) = (file.clone(), tx.clone(), device.clone(), queue.clone());
            std::thread::spawn(move || loop {
                let Ok(n) = file.lock().unwrap().recv() else { return };
                let f = &PACK.get().unwrap().fichiers[(n & !IA16) as usize - 1];
                let v = image(f, n & IA16 != 0).and_then(|(l, h, px)| envoyer(&device, &queue, l, h, px)).map_err(|e| eprintln!("[textures] {} : {e}", f.image.display())).ok();
                if tx.send((n, v)).is_err() {
                    return;
                }
            });
        }
        Some(Hd { etats: HashMap::new(), demandes, pretes, octets: 0, plein: 0, attendre: std::env::var("N64_PACK_ATTENDRE").as_deref() == Ok("1") })
    }

    /// Une fois par envoi au GPU : range ce que les fils ont préparé. Vrai si des textures sont parties.
    pub fn recevoir(&mut self, tour: u64) -> bool {
        let mut parties = false;
        while let Ok((n, v)) = self.pretes.try_recv() {
            parties |= self.ranger(n, v, tour);
        }
        parties
    }

    fn ranger(&mut self, n: u32, v: Prete, tour: u64) -> bool {
        let Some((vue, octets)) = v else {
            self.etats.insert(n, Etat::Refusee);
            return false;
        };
        let avant = self.octets;
        if self.octets + octets > OCTETS {
            self.etats.retain(|_, e| !matches!(e, Etat::Prete { octets, vu, .. } if *vu + VIEUX < tour && { self.octets -= *octets; true }));
        }
        if self.octets + octets > OCTETS {
            self.plein = tour + VIEUX;
            self.etats.remove(&n);
        } else {
            self.octets += octets;
            self.etats.insert(n, Etat::Prete { vue, octets, vu: tour });
        }
        self.octets < avant
    }

    /// Texture du pack à dessiner à la place de `t`, ou `None` (pas encore prête, illisible) : celle du jeu reste.
    pub fn vue(&mut self, t: &Tex, tour: u64) -> Option<wgpu::TextureView> {
        if t.hd == 0 {
            return None;
        }
        if !self.etats.contains_key(&t.hd) && tour >= self.plein && self.demandes.send(t.hd).is_ok() {
            self.etats.insert(t.hd, Etat::Demandee);
            while self.attendre && matches!(self.etats.get(&t.hd), Some(Etat::Demandee)) {
                let (n, v) = self.pretes.recv().ok()?;
                self.ranger(n, v, tour);
            }
        }
        match self.etats.get_mut(&t.hd) {
            Some(Etat::Prete { vue, vu, .. }) if vue.texture().mip_level_count() >= t.niv => {
                *vu = tour;
                Some(vue.clone())
            }
            _ => None,
        }
    }
}

/// Envoie une image et ses réductions sans passer par le fil du jeu. Les niveaux de détail du jeu ne servent plus (comme dans GLideN64) :
/// au loin, ses couleurs à lui remplaceraient celles du pack.
fn envoyer(device: &wgpu::Device, queue: &wgpu::Queue, l: u32, h: u32, px: Vec<u8>) -> Result<(wgpu::TextureView, usize), String> {
    let max = device.limits().max_texture_dimension_2d;
    if l.max(h) > max {
        return Err(format!("image de {l}x{h}, {max}x{max} au plus sur cette carte graphique"));
    }
    let niveaux = l.max(h).ilog2() + 1;
    let t = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: l, height: h, depth_or_array_layers: 1 },
        mip_level_count: niveaux,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut enc = device.create_command_encoder(&Default::default());
    let mut octets = 0;
    let mut im = (l, h, px);
    for n in 0..niveaux {
        if n > 0 {
            im = moitie(im.0, im.1, &im.2);
        }
        let (l, h, px) = &im;
        octets += px.len();
        let pas = (l * 4).next_multiple_of(256);
        let b = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (pas * h) as u64, usage: wgpu::BufferUsages::COPY_SRC, mapped_at_creation: true });
        {
            let mut m = b.slice(..).get_mapped_range_mut().map_err(|e| e.to_string())?;
            for (y, r) in px.chunks_exact(*l as usize * 4).enumerate() {
                m.slice(y * pas as usize..y * pas as usize + r.len()).copy_from_slice(r);
            }
        }
        b.unmap();
        enc.copy_buffer_to_texture(
            wgpu::TexelCopyBufferInfo { buffer: &b, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(pas), rows_per_image: Some(*h) } },
            wgpu::TexelCopyTextureInfo { texture: &t, mip_level: n, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            wgpu::Extent3d { width: *l, height: *h, depth_or_array_layers: 1 },
        );
    }
    queue.submit([enc.finish()]);
    Ok((t.create_view(&Default::default()), octets))
}

/// Shader d'un jeu avec pack : la lecture d'une texture (`sample`) passe d'abord aux texels de l'image du pack, `k` fois plus
/// fins, et à la réduction qui convient quand elle est plus fine que l'écran. Une texture du jeu a k = 1 : rien ne change.
pub const SHADER: &str = r#"
fn sample(t: texture_2d<f32>, s: sampler, st: vec2<f32>, tp: vec4<f32>, ts: vec4<f32>, lim: vec2<f32>, ext: vec2<f32>, n: f32) -> vec4<f32> {
    var m = i32(n);
    var k = vec2<f32>(textureDimensions(t, m)) / tp.zw;
    let j = max(abs(dpdx(st)), abs(dpdy(st))) * ts.xy * k;
    if (k.x > 1.0 || k.y > 1.0) {
        m = min(m + i32(round(log2(max(max(j.x, j.y), 1.0)))), i32(textureNumLevels(t)) - 1);
        k = vec2<f32>(textureDimensions(t, m)) / tp.zw;
    }
    return lire(t, s, st, tp * k.xyxy, vec4<f32>(ts.xy * k, ts.zw), lim, (ext + 1.0) * k - 1.0, f32(m));
}
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noms() {
        let n = |crc, fmt, siz, genre| Some(Nom { crc, fmt, siz, genre });
        assert_eq!(Nom::lire("SUPER MARIO 64#0A1B2C3D#0#2_all.png"), n(0x0A1B_2C3D, 0, 2, Partie::Tout));
        assert_eq!(Nom::lire("Zelda#0A1B2C3D#2#1#89ABCDEF_ciByRGBA.png"), n(0x89AB_CDEF_0A1B_2C3D, 2, 1, Partie::Tout));
        assert_eq!(Nom::lire("Z#0A1B2C3D#2#0#$_ciByRGBA.png"), n(0x0A1B_2C3D, 2, 0, Partie::Tout));
        assert_eq!(Nom::lire("Z#$#2#0#89ABCDEF_ciByRGBA.png"), n(0x89AB_CDEF, 2, 0, Partie::Tout));
        assert_eq!(Nom::lire("Z#0A1B2C3D#4#1_a.png"), n(0x0A1B_2C3D, 4, 1, Partie::Alpha));
        for f in ["photo.png", "Z#0A1B#0#2_all.png", "Z#00000000#0#2_all.png", "Z#0A1B2C3D#0#2_all.bmp", "é#_all.png", "Z#+A1B2C3D#0#2_all.txt"] {
            assert_eq!(Nom::lire(f), None, "{f}");
        }
    }

    /// Le calcul de référence, recopié tel quel de TxUtil.cpp (RiceCRC32, version en C) sur des octets dans l'ordre d'un PC.
    #[test]
    fn sommes() {
        let d: Vec<u8> = (0..4096u32).map(|k| (k.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        let reference = |src: usize, width: i32, height: i32, size: i32, stride: usize| {
            let (mut src, mut crc) = (src, 0u32);
            let mut y = height - 1;
            while y >= 0 {
                let mut esi = 0u32;
                let mut x = (width << size >> 1) - 4;
                while x >= 0 {
                    esi = u32::from_le_bytes(d[src + x as usize..][..4].try_into().unwrap());
                    esi ^= x as u32;
                    crc = (crc << 4).wrapping_add(crc >> 28 & 15);
                    crc = crc.wrapping_add(esi);
                    x -= 4;
                }
                esi ^= y as u32;
                crc = crc.wrapping_add(esi);
                src += stride;
                y -= 1;
            }
            crc
        };
        for (l, h, siz, pas) in [(32, 32, 2, 64), (16, 8, 0, 8), (21, 7, 1, 24), (8, 5, 3, 32), (10, 3, 2, 24)] {
            assert_eq!(rice(|o| d[o as usize], l, h, siz, pas), reference(0, l as i32, h as i32, siz as i32, pas as usize), "{l}x{h}");
        }
        // Palette : seulement jusqu'au plus grand indice (ici 5, donc six couleurs).
        let ci = [0x01u8, 0x23, 0x45, 0x10].repeat(4);
        assert_eq!(somme(|o| ci[o as usize], (8, 4), 0, 4, Some(&d)).unwrap() >> 32, rice(|o| d[o as usize], 6, 1, 2, 0) as u64);
        assert_eq!(somme(|_| 0, (8, 4), 0, 4, Some(&d)), None);
    }

    #[test]
    fn lignes() {
        // 2048 / mots, arrondi au-dessus : ce que les jeux donnent (CALC_DXT) ; il faut retrouver les mots.
        for mots in 1..=64u32 {
            assert_eq!(mots_par_ligne(2048u32.div_ceil(mots), mots * 4, 2), mots);
        }
    }

    #[test]
    fn bords() {
        let mut px = [200, 100, 0, 254, 0, 0, 0, 127, 0, 0, 0, 0];
        detourer(3, 1, &mut px);
        assert_eq!(px, [200, 100, 0, 255, 200, 100, 0, 0, 0, 0, 0, 0]);
        let net = [200, 100, 0, 255, 0, 0, 9, 0];
        px[..8].copy_from_slice(&net);
        detourer(2, 1, &mut px[..8]);
        assert_eq!(px[..8], net);
    }

    #[test]
    fn reduction() {
        let px = [255, 0, 0, 255, 0, 0, 0, 0, 255, 0, 0, 255, 0, 0, 0, 0];
        assert_eq!(moitie(2, 2, &px), (1, 1, vec![255, 0, 0, 127]));
    }
}
