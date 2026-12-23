//! Correctifs de ROM (.bps, .ips, .ups, .xdelta/.vcdiff) appliqués en mémoire à une ROM .z64. Un correctif est une donnée
//! non fiable : chaque taille et chaque adresse est vérifiée, et le résultat ne dépasse pas la plus grande cartouche.

use n64recomp::rom::crc32;

/// La plus grande cartouche N64.
pub const TAILLE_MAX: usize = 64 << 20;

const ABIME: &str = "correctif abîmé ou incomplet";
const GROS: &str = "le jeu obtenu dépasse 64 Mo, la taille de la plus grande cartouche";

pub fn appliquer(rom: Vec<u8>, c: &[u8]) -> Result<Vec<u8>, String> {
    match c {
        [b'P', b'A', b'T', b'C', b'H', ..] => ips(rom, &c[5..]),
        [b'B', b'P', b'S', b'1', ..] => bps(&rom, c),
        [b'U', b'P', b'S', b'1', ..] => ups(rom, c),
        [0xD6, 0xC3, 0xC4, ..] => vcdiff(&rom, c),
        _ => Err("ce n'est pas un correctif BPS, IPS, UPS ou xdelta".into()),
    }
}

/// Lecture bornée d'un correctif.
struct Lecteur<'a> {
    d: &'a [u8],
    p: usize,
}

impl<'a> Lecteur<'a> {
    fn prendre(&mut self, n: usize) -> Result<&'a [u8], String> {
        let v = self.d.get(self.p..).and_then(|r| r.get(..n)).ok_or(ABIME)?;
        self.p += n;
        Ok(v)
    }
    fn octet(&mut self) -> Result<u8, String> {
        Ok(self.prendre(1)?[0])
    }
    /// Entier gros-boutiste de `n` octets.
    fn be(&mut self, n: usize) -> Result<usize, String> {
        Ok(self.prendre(n)?.iter().fold(0, |a, &b| a << 8 | b as usize))
    }
    fn fini(&self) -> bool {
        self.p >= self.d.len()
    }
    /// Nombre de BPS et UPS : sept bits par octet, poids faibles d'abord, le bit 7 marque le dernier.
    fn nombre(&mut self) -> Result<usize, String> {
        let (mut v, mut m) = (0usize, 1usize);
        for _ in 0..6 {
            let x = self.octet()? as usize;
            v += (x & 127) * m;
            if x & 128 != 0 {
                return Ok(v);
            }
            m <<= 7;
            v += m;
        }
        Err(ABIME.into())
    }
    /// Nombre de VCDIFF : sept bits par octet, poids forts d'abord, le bit 7 annonce la suite.
    fn entier(&mut self) -> Result<usize, String> {
        let mut v = 0;
        for _ in 0..6 {
            let x = self.octet()? as usize;
            v = v << 7 | x & 127;
            if x & 128 == 0 {
                return Ok(v);
            }
        }
        Err(ABIME.into())
    }
}

/// IPS n'a aucune somme de contrôle : rien n'y dit s'il vise ce jeu.
fn ips(mut rom: Vec<u8>, c: &[u8]) -> Result<Vec<u8>, String> {
    let mut l = Lecteur { d: c, p: 0 };
    let mut ecrits = 0;
    loop {
        let o = l.be(3)?;
        let reste = c.len() - l.p;
        // « EOF », suivi ou non de la taille finale ; ailleurs, c'est un décalage comme un autre.
        if o == 0x45_4F46 && (reste == 0 || reste == 3) {
            if reste == 3 {
                rom.truncate(l.be(3)?);
            }
            return Ok(rom);
        }
        let n = l.be(2)?;
        let (n, repete) = if n == 0 { (l.be(2)?, Some(l.octet()?)) } else { (n, None) };
        // Huit octets de correctif en écrivent 65 535 : le total est borné, sinon un fichier piégé occupe le PC des minutes.
        ecrits += n;
        if ecrits > TAILLE_MAX {
            return Err(ABIME.into());
        }
        // Trois octets de décalage et deux de longueur : jamais plus de 16 Mo, sans autre borne.
        if rom.len() < o + n {
            rom.resize(o + n, 0);
        }
        match repete {
            Some(b) => rom[o..o + n].fill(b),
            None => rom[o..o + n].copy_from_slice(l.prendre(n)?),
        }
    }
}

/// Fin commune à BPS et UPS : empreintes de l'original, du résultat, du correctif. Rend les deux premières.
fn empreintes(c: &[u8]) -> Result<(u32, u32), String> {
    let n = c.len();
    if n < 18 {
        return Err(ABIME.into());
    }
    let [a, b, p] = [n - 12, n - 8, n - 4].map(|o| u32::from_le_bytes(c[o..o + 4].try_into().unwrap()));
    if crc32(&c[..n - 4]) != p {
        return Err(ABIME.into());
    }
    Ok((a, b))
}

fn vise(rom: &[u8], taille: usize, empreinte: u32) -> Result<(), String> {
    let ici = crc32(rom);
    if rom.len() != taille || ici != empreinte {
        return Err(format!("ce correctif vise une autre version du jeu : il attend {taille} octets (CRC32 {empreinte:08X}), le jeu en a {} (CRC32 {ici:08X})", rom.len()));
    }
    Ok(())
}

fn bps(rom: &[u8], c: &[u8]) -> Result<Vec<u8>, String> {
    let (avant, apres) = empreintes(c)?;
    let mut l = Lecteur { d: &c[4..c.len() - 12], p: 0 };
    let (source, cible, notes) = (l.nombre()?, l.nombre()?, l.nombre()?);
    l.prendre(notes)?;
    vise(rom, source, avant)?;
    if cible > TAILLE_MAX {
        return Err(GROS.into());
    }
    let mut out: Vec<u8> = Vec::with_capacity(cible);
    let (mut src, mut dst) = (0usize, 0usize);
    let decale = |p: usize, v: usize| if v & 1 != 0 { p.checked_sub(v >> 1) } else { Some(p + (v >> 1)) };
    while !l.fini() {
        let a = l.nombre()?;
        let (genre, n) = (a & 3, (a >> 2) + 1);
        if n > cible - out.len() {
            return Err(ABIME.into());
        }
        match genre {
            0 => out.extend_from_slice(rom.get(out.len()..out.len() + n).ok_or(ABIME)?),
            1 => out.extend_from_slice(l.prendre(n)?),
            2 => {
                src = decale(src, l.nombre()?).ok_or(ABIME)?;
                out.extend_from_slice(rom.get(src..src + n).ok_or(ABIME)?);
                src += n;
            }
            _ => {
                dst = decale(dst, l.nombre()?).ok_or(ABIME)?;
                recopier(&mut out, dst, n)?;
                dst += n;
            }
        }
    }
    if out.len() != cible || crc32(&out) != apres {
        return Err(ABIME.into());
    }
    Ok(out)
}

/// `n` octets relus dans ce qui vient d'être écrit ; la copie peut se recouvrir (motif répété).
fn recopier(out: &mut Vec<u8>, de: usize, n: usize) -> Result<(), String> {
    if de >= out.len() {
        return Err(ABIME.into());
    }
    let mut reste = n;
    while reste > 0 {
        let k = reste.min(out.len() - de);
        out.extend_from_within(de..de + k);
        reste -= k;
    }
    Ok(())
}

fn ups(mut rom: Vec<u8>, c: &[u8]) -> Result<Vec<u8>, String> {
    let (avant, apres) = empreintes(c)?;
    let mut l = Lecteur { d: &c[4..c.len() - 12], p: 0 };
    let (source, cible) = (l.nombre()?, l.nombre()?);
    vise(&rom, source, avant)?;
    if cible > TAILLE_MAX {
        return Err(GROS.into());
    }
    rom.resize(source.max(cible), 0);
    let mut p = 0;
    while !l.fini() {
        p += l.nombre()?;
        loop {
            let x = l.octet()?;
            if x == 0 {
                break;
            }
            *rom.get_mut(p).ok_or(ABIME)? ^= x;
            p += 1;
        }
        p += 1;
    }
    rom.truncate(cible);
    if crc32(&rom) != apres {
        return Err(ABIME.into());
    }
    Ok(rom)
}

// ---------------------------------------------------------------- VCDIFF (RFC 3284) et ce que xdelta3 y ajoute

const RIEN: u8 = 0;
const AJOUT: u8 = 1;
const REPETE: u8 = 2;
const COPIE: u8 = 3;

/// Table de codes de la RFC 3284 (5.6) : deux instructions (genre, longueur, mode d'adresse) par code.
fn table() -> Vec<[(u8, u8, u8); 2]> {
    let rien = (RIEN, 0, 0);
    let mut t = vec![[(REPETE, 0, 0), rien]];
    t.extend((0..18).map(|n| [(AJOUT, n, 0), rien]));
    for m in 0..9 {
        t.extend([0].into_iter().chain(4..19).map(|n| [(COPIE, n, m), rien]));
    }
    for m in 0..9 {
        let long = if m < 6 { 7 } else { 5 };
        t.extend((1..5).flat_map(|a| (4..long).map(move |n| [(AJOUT, a, 0), (COPIE, n, m)])));
    }
    t.extend((0..9).map(|m| [(COPIE, 4, m), (AJOUT, 1, 0)]));
    t
}

fn vcdiff(rom: &[u8], c: &[u8]) -> Result<Vec<u8>, String> {
    let mut l = Lecteur { d: c, p: 4 };
    let genre = l.octet()?;
    if c.get(3) != Some(&0) || genre & !7 != 0 {
        return Err("version du format xdelta inconnue".into());
    }
    let compression = if genre & 1 != 0 { l.octet()? } else { 0 };
    if !matches!(compression, 0..=2) {
        return Err(format!("compression {compression} de ce correctif xdelta non prise en charge"));
    }
    if genre & 2 != 0 {
        return Err("table de codes particulière de ce correctif xdelta non prise en charge".into());
    }
    if genre & 4 != 0 {
        let n = l.entier()?;
        l.prendre(n)?;
    }
    let table = table();
    let mut lzma: [Lzma; 3] = Default::default();
    let mut out = Vec::new();
    // Octets recopiés et décompressés, plus un forfait par fenêtre : sans borne, quelques Ko piégés occupent le PC des minutes.
    let mut travail = 0;
    let mut compter = |n: usize| {
        travail += n;
        if travail > 4 * TAILLE_MAX { Err(ABIME) } else { Ok(()) }
    };
    while !l.fini() {
        compter(4096)?;
        let genre = l.octet()?;
        if genre & !7 != 0 || genre & 3 == 3 {
            return Err(ABIME.into());
        }
        let (taille, debut) = if genre & 3 != 0 { (l.entier()?, l.entier()?) } else { (0, 0) };
        let n = l.entier()?;
        let mut f = Lecteur { d: l.prendre(n)?, p: 0 };
        let cible = f.entier()?;
        if out.len() + cible > TAILLE_MAX {
            return Err(GROS.into());
        }
        let serre = f.octet()?;
        let longueurs = [f.entier()?, f.entier()?, f.entier()?];
        let somme = if genre & 4 != 0 { Some(f.be(4)? as u32) } else { None };
        let mut parts: [Vec<u8>; 3] = Default::default();
        for (k, n) in longueurs.into_iter().enumerate() {
            let d = f.prendre(n)?;
            parts[k] = match (serre >> k & 1, compression) {
                (0, _) => d.to_vec(),
                (_, 0) => return Err(ABIME.into()),
                (_, x) => {
                    let mut s = Lecteur { d, p: 0 };
                    let n = s.entier()?;
                    compter(n)?;
                    if x == 1 { djw(&d[s.p..], n)? } else { lzma[k].section(&d[s.p..], n)? }
                }
            };
        }
        let copie;
        let segment = match genre & 3 {
            1 => rom.get(debut..debut + taille).ok_or("ce correctif vise une autre version du jeu : l'original attendu est plus grand")?,
            2 => {
                compter(taille)?;
                copie = out.get(debut..debut + taille).ok_or(ABIME)?.to_vec();
                &copie[..]
            }
            _ => &[],
        };
        let d = out.len();
        fenetre(&table, segment, cible, &parts, &mut out)?;
        if somme.is_some_and(|s| s != adler32(&out[d..])) {
            return Err("ce correctif vise une autre version du jeu, ou il est abîmé".into());
        }
    }
    Ok(out)
}

fn fenetre(table: &[[(u8, u8, u8); 2]], seg: &[u8], cible: usize, [donnees, codes, adresses]: &[Vec<u8>; 3], out: &mut Vec<u8>) -> Result<(), String> {
    let base = out.len();
    let [mut d, mut i, mut a] = [donnees, codes, adresses].map(|d| Lecteur { d, p: 0 });
    let (mut proches, mut place, mut memes) = ([0usize; 4], 0, [0usize; 768]);
    while !i.fini() {
        for (genre, n, mode) in table[i.octet()? as usize] {
            if genre == RIEN {
                continue;
            }
            let n = if n == 0 { i.entier()? } else { n as usize };
            let ici = out.len() - base;
            if n > cible - ici {
                return Err(ABIME.into());
            }
            match genre {
                AJOUT => out.extend_from_slice(d.prendre(n)?),
                REPETE => {
                    let b = d.octet()?;
                    out.resize(out.len() + n, b);
                }
                _ => {
                    let ici = seg.len() + ici;
                    let o = match mode {
                        0 => a.entier()?,
                        1 => ici.checked_sub(a.entier()?).ok_or(ABIME)?,
                        2..=5 => proches[mode as usize - 2] + a.entier()?,
                        _ => memes[(mode as usize - 6) * 256 + a.octet()? as usize],
                    };
                    if o >= ici {
                        return Err(ABIME.into());
                    }
                    proches[place] = o;
                    place = (place + 1) & 3;
                    memes[o % 768] = o;
                    // La copie commence dans l'original et peut continuer dans ce que la fenêtre vient d'écrire.
                    let k = n.min(seg.len().saturating_sub(o));
                    out.extend_from_slice(&seg[o.min(seg.len())..][..k]);
                    if k < n {
                        recopier(out, base + o + k - seg.len(), n - k)?;
                    }
                }
            }
        }
    }
    if out.len() - base != cible { Err(ABIME.into()) } else { Ok(()) }
}

fn adler32(d: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for l in d.chunks(5552) {
        for &x in l {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

// ---------------------------------------------------------------- DJW : le codage de Huffman de xdelta3

/// Bits de chaque octet pris du poids faible au poids fort.
struct Bits<'a> {
    d: &'a [u8],
    p: usize,
}

impl Bits<'_> {
    fn bit(&mut self) -> Result<u32, String> {
        let o = *self.d.get(self.p / 8).ok_or(ABIME)?;
        let b = o >> (self.p % 8) & 1;
        self.p += 1;
        Ok(b as u32)
    }
    fn bits(&mut self, n: usize) -> Result<usize, String> {
        (0..n).try_fold(0, |v, _| Ok(v << 1 | self.bit()? as usize))
    }
}

/// Codes canoniques : pour chaque longueur, premier code, nombre de codes et rang du premier symbole.
struct Codes {
    longueurs: Vec<(usize, usize, usize)>,
    symboles: Vec<usize>,
}

impl Codes {
    fn new(l: &[u8]) -> Codes {
        let mut symboles = Vec::new();
        let (mut code, mut longueurs) = (0, Vec::new());
        for n in 1..=l.iter().copied().max().unwrap_or(0) {
            let rang = symboles.len();
            symboles.extend((0..l.len()).filter(|&s| l[s] == n));
            code <<= 1;
            longueurs.push((code, symboles.len() - rang, rang));
            code += symboles.len() - rang;
        }
        Codes { longueurs, symboles }
    }
    fn lire(&self, b: &mut Bits) -> Result<usize, String> {
        let mut code = 0;
        for &(premier, n, rang) in &self.longueurs {
            code = code << 1 | b.bit()? as usize;
            if code >= premier && code < premier + n {
                return Ok(self.symboles[rang + code - premier]);
            }
        }
        Err(ABIME.into())
    }
    /// Suite de `n` valeurs : rang dans la liste des dernières vues, et répétitions de la première. À partir de `saut`, une
    /// valeur nulle `saut` places plus tôt l'est encore et n'est pas écrite.
    fn valeurs(&self, b: &mut Bits, n: usize, saut: usize, liste: &mut [u8]) -> Result<Vec<u8>, String> {
        let mut v: Vec<u8> = Vec::with_capacity(n);
        let (mut encore, mut rang, mut poids) = (0usize, 0usize, 0u32);
        while v.len() < n {
            if saut != 0 && v.len() >= saut && v[v.len() - saut] == 0 {
                v.push(0);
            } else if encore > 0 {
                v.push(liste[0]);
                encore -= 1;
            } else if rang != 0 {
                liste.get_mut(..=rang).ok_or(ABIME)?.rotate_right(1);
                v.push(liste[0]);
                rang = 0;
            } else {
                let s = self.lire(b)?;
                if s <= 1 {
                    encore = (s + 1).checked_shl(poids).filter(|&e| e <= n).ok_or(ABIME)?;
                    poids += 1;
                } else {
                    rang = s - 1;
                    poids = 0;
                }
            }
        }
        if encore != 0 { Err(ABIME.into()) } else { Ok(v) }
    }
}

/// Section codée par DJW, d'après xd3_decode_huff (xdelta3-djw.h, xdelta 3.1, licence Apache 2.0).
fn djw(d: &[u8], taille: usize) -> Result<Vec<u8>, String> {
    if taille == 0 {
        return Err(ABIME.into());
    }
    let mut b = Bits { d, p: 0 };
    let groupes = b.bits(3)? + 1;
    let secteur = if groupes > 1 { (b.bits(5)? + 1) * 5 } else { taille };
    let mut l = [0u8; 22];
    for k in 0..b.bits(4)? + 7 {
        l[k] = b.bits(4)? as u8;
    }
    let mut liste = [0, 4, 5, 6, 7, 8, 9, 10, 3, 11, 2, 12, 13, 1, 14, 15, 16, 17, 18, 19, 20];
    let longueurs = Codes::new(&l).valeurs(&mut b, 256 * groupes, 256, &mut liste)?;
    let codes: Vec<Codes> = longueurs.chunks(256).map(Codes::new).collect();
    let choix = if groupes > 1 {
        let mut l = [0u8; 9];
        for x in &mut l[..=groupes] {
            *x = b.bits(3)? as u8;
        }
        let mut liste: Vec<u8> = (0..groupes as u8).collect();
        Codes::new(&l[..=groupes]).valeurs(&mut b, taille.div_ceil(secteur), 0, &mut liste)?
    } else {
        vec![0]
    };
    let mut out = Vec::with_capacity(taille);
    for g in choix {
        for _ in 0..secteur.min(taille - out.len()) {
            out.push(codes[g as usize].lire(&mut b)? as u8);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------- LZMA2 dans un flux xz, continué de fenêtre en fenêtre

#[derive(Default)]
struct Lzma {
    /// Tout ce qui a été décodé (sert aussi de dictionnaire), et ce qui en a déjà été rendu.
    out: Vec<u8>,
    rendu: usize,
    commence: bool,
    /// Début du dictionnaire en cours.
    dico: usize,
    m: Option<Modele>,
}

const MOITIE: u16 = 1024;

struct Longueur {
    choix: [u16; 2],
    bas: [[u16; 8]; 16],
    milieu: [[u16; 8]; 16],
    haut: [u16; 256],
}

/// Probabilités et état du décodeur LZMA (noms de la spécification LZMA d'Igor Pavlov, domaine public).
struct Modele {
    lc: u32,
    lp: u32,
    pb: u32,
    etat: usize,
    rep: [usize; 4],
    lit: Vec<u16>,
    is_match: [[u16; 16]; 12],
    is_rep: [u16; 12],
    is_rep_g: [[u16; 12]; 3],
    is_rep0_long: [[u16; 16]; 12],
    slot: [[u16; 64]; 4],
    pos: [u16; 128],
    aligne: [u16; 16],
    len: Longueur,
    rep_len: Longueur,
}

impl Modele {
    fn new(lc: u32, lp: u32, pb: u32) -> Modele {
        let l = || Longueur { choix: [MOITIE; 2], bas: [[MOITIE; 8]; 16], milieu: [[MOITIE; 8]; 16], haut: [MOITIE; 256] };
        Modele { lc, lp, pb, etat: 0, rep: [0; 4], lit: vec![MOITIE; 0x300 << (lc + lp)], is_match: [[MOITIE; 16]; 12], is_rep: [MOITIE; 12], is_rep_g: [[MOITIE; 12]; 3], is_rep0_long: [[MOITIE; 16]; 12], slot: [[MOITIE; 64]; 4], pos: [MOITIE; 128], aligne: [MOITIE; 16], len: l(), rep_len: l() }
    }
}

/// Codeur d'intervalle. Passé la fin de l'entrée, il lit des zéros et `Lzma::morceau` refuse le résultat.
struct Plage<'a> {
    d: &'a [u8],
    p: usize,
    large: u32,
    code: u32,
}

impl Plage<'_> {
    fn normaliser(&mut self) {
        if self.large < 1 << 24 {
            self.large <<= 8;
            self.code = self.code << 8 | self.d.get(self.p).copied().unwrap_or(0) as u32;
            self.p += 1;
        }
    }
    fn bit(&mut self, p: &mut u16) -> usize {
        self.normaliser();
        let borne = (self.large >> 11) * *p as u32;
        if self.code < borne {
            self.large = borne;
            *p += (2048 - *p) >> 5;
            0
        } else {
            self.large -= borne;
            self.code -= borne;
            *p -= *p >> 5;
            1
        }
    }
    fn direct(&mut self, n: u32) -> usize {
        (0..n).fold(0, |v, _| {
            self.normaliser();
            self.large >>= 1;
            let b = self.code >= self.large;
            if b {
                self.code -= self.large;
            }
            v << 1 | b as usize
        })
    }
    fn arbre(&mut self, p: &mut [u16], n: u32) -> usize {
        (0..n).fold(1, |m, _| m << 1 | self.bit(&mut p[m])) - (1 << n)
    }
    fn arbre_inverse(&mut self, p: &mut [u16], n: u32) -> usize {
        let mut m = 1;
        (0..n).fold(0, |v, i| {
            let b = self.bit(&mut p[m]);
            m = m << 1 | b;
            v | b << i
        })
    }
    fn longueur(&mut self, l: &mut Longueur, ps: usize) -> usize {
        if self.bit(&mut l.choix[0]) == 0 {
            2 + self.arbre(&mut l.bas[ps], 3)
        } else if self.bit(&mut l.choix[1]) == 0 {
            10 + self.arbre(&mut l.milieu[ps], 3)
        } else {
            18 + self.arbre(&mut l.haut, 8)
        }
    }
}

impl Lzma {
    fn section(&mut self, d: &[u8], taille: usize) -> Result<Vec<u8>, String> {
        let mut l = Lecteur { d, p: 0 };
        if !self.commence {
            if l.prendre(12)?[..6] != *b"\xFD7zXZ\0" {
                return Err(ABIME.into());
            }
            let n = l.octet()? as usize;
            l.prendre(n * 4 + 3)?;
            self.commence = true;
        }
        while !l.fini() && self.out.len() - self.rendu < taille {
            let c = l.octet()?;
            if c == 0 {
                break;
            }
            if c < 3 {
                if c == 1 {
                    self.dico = self.out.len();
                }
                let n = l.be(2)? + 1;
                self.out.extend_from_slice(l.prendre(n)?);
                continue;
            }
            if c < 0x80 {
                return Err(ABIME.into());
            }
            let n = ((c as usize & 0x1F) << 16 | l.be(2)?) + 1;
            let serre = l.be(2)? + 1;
            if c >= 0xE0 {
                self.dico = self.out.len();
            }
            if c >= 0xC0 {
                let p = l.octet()? as u32;
                let (lc, lp, pb) = (p % 9, p / 9 % 5, p / 45);
                if lc + lp > 4 || pb > 4 {
                    return Err(ABIME.into());
                }
                self.m = Some(Modele::new(lc, lp, pb));
            } else if c >= 0xA0 {
                let m = self.m.as_ref().ok_or(ABIME)?;
                self.m = Some(Modele::new(m.lc, m.lp, m.pb));
            }
            if self.out.len() + n > 4 * TAILLE_MAX {
                return Err(ABIME.into());
            }
            self.morceau(l.prendre(serre)?, n)?;
        }
        let v = self.out.get(self.rendu..self.rendu + taille).ok_or(ABIME)?.to_vec();
        self.rendu += taille;
        Ok(v)
    }

    fn morceau(&mut self, d: &[u8], n: usize) -> Result<(), String> {
        let (out, m) = (&mut self.out, self.m.as_mut().ok_or(ABIME)?);
        if d.len() < 5 {
            return Err(ABIME.into());
        }
        let mut r = Plage { d, p: 5, large: u32::MAX, code: u32::from_be_bytes(d[1..5].try_into().unwrap()) };
        let fin = out.len() + n;
        while out.len() < fin {
            let pos = out.len() - self.dico;
            let ps = pos & ((1 << m.pb) - 1);
            let e = m.etat;
            if r.bit(&mut m.is_match[e][ps]) == 0 {
                let avant = if pos > 0 { out[out.len() - 1] as usize } else { 0 };
                let k = ((pos & ((1 << m.lp) - 1)) << m.lc) + (avant >> (8 - m.lc));
                let p = &mut m.lit[0x300 * k..0x300 * (k + 1)];
                let mut s = 1;
                if e >= 7 {
                    let mut x = *out.get(out.len().wrapping_sub(m.rep[0] + 1)).ok_or(ABIME)? as usize;
                    while s < 0x100 {
                        let mb = x >> 7 & 1;
                        x <<= 1;
                        let b = r.bit(&mut p[((1 + mb) << 8) + s]);
                        s = s << 1 | b;
                        if mb != b {
                            break;
                        }
                    }
                }
                while s < 0x100 {
                    s = s << 1 | r.bit(&mut p[s]);
                }
                out.push(s as u8);
                m.etat = if e < 4 { 0 } else if e < 10 { e - 3 } else { e - 6 };
                continue;
            }
            let long = if r.bit(&mut m.is_rep[e]) != 0 {
                let mut court = false;
                if r.bit(&mut m.is_rep_g[0][e]) == 0 {
                    court = r.bit(&mut m.is_rep0_long[e][ps]) == 0;
                } else {
                    let k = if r.bit(&mut m.is_rep_g[1][e]) == 0 { 1 } else { 2 + r.bit(&mut m.is_rep_g[2][e]) };
                    m.rep[..=k].rotate_right(1);
                }
                if court {
                    m.etat = if e < 7 { 9 } else { 11 };
                    1
                } else {
                    m.etat = if e < 7 { 8 } else { 11 };
                    r.longueur(&mut m.rep_len, ps)
                }
            } else {
                m.rep.rotate_right(1);
                m.etat = if e < 7 { 7 } else { 10 };
                let l = r.longueur(&mut m.len, ps);
                let slot = r.arbre(&mut m.slot[(l - 2).min(3)], 6);
                m.rep[0] = if slot < 4 {
                    slot
                } else {
                    let nb = (slot >> 1) as u32 - 1;
                    let base = (2 | slot & 1) << nb;
                    if slot < 14 {
                        base + r.arbre_inverse(&mut m.pos[base - slot..], nb)
                    } else {
                        base + (r.direct(nb - 4) << 4) + r.arbre_inverse(&mut m.aligne, 4)
                    }
                };
                l
            };
            if m.rep[0] >= out.len() - self.dico || long > fin - out.len() {
                return Err(ABIME.into());
            }
            let de = out.len() - m.rep[0] - 1;
            recopier(out, de, long)?;
        }
        r.normaliser();
        if r.p > d.len() { Err(ABIME.into()) } else { Ok(()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fausse ROM de 256 Ko, et la même modifiée, comme dans scripts/essais/correctifs.py qui a écrit `essais_correctifs`.
    fn roms() -> (Vec<u8>, Vec<u8>) {
        let a: Vec<u8> = (0..0x4_0000u32).map(|k| (k.wrapping_mul(k) >> 7 ^ k >> 3) as u8).collect();
        let mut b = a.clone();
        b[0x100..0x110].copy_from_slice(b"modifi\xC3\xA9 par ess");
        b[0x2000..0x3000].fill(0x55);
        b.copy_within(0x1_0000..0x1_4000, 0x2_0000);
        for o in (0x5000..0x6000).chain(0x3_0000..0x3_1000) {
            let v = (o as u32).wrapping_mul(2_654_435_761);
            b[o] = (v >> 24 & v >> 16) as u8;
        }
        b.extend((0..0x1000u32).map(|k| (k % 7) as u8));
        (a, b)
    }

    const FICHIERS: [(&str, &[u8]); 6] = [
        ("ips", include_bytes!("essais_correctifs/essai.ips")),
        ("ups", include_bytes!("essais_correctifs/essai.ups")),
        ("bps", include_bytes!("essais_correctifs/essai.bps")),
        ("xdelta", include_bytes!("essais_correctifs/essai.xdelta")),
        ("xdelta lzma", include_bytes!("essais_correctifs/essai_lzma.xdelta")),
        ("xdelta djw", include_bytes!("essais_correctifs/essai_djw.xdelta")),
    ];

    fn essai(k: usize) {
        let (a, b) = roms();
        let (nom, c) = FICHIERS[k];
        assert!(appliquer(a.clone(), c).unwrap() == b, "{nom}");
        // Une autre version du jeu (IPS ne peut pas le savoir).
        let mut autre = a.clone();
        autre[0x1_0008] ^= 1;
        assert!(nom == "ips" || appliquer(autre, c).unwrap_err().contains("autre version"), "{nom}");
        // Coupé n'importe où, ou un octet changé n'importe où : jamais d'arrêt ni de taille folle.
        let pas = (c.len() / 150).max(1);
        for n in (0..c.len()).step_by(pas) {
            let _ = appliquer(a.clone(), &c[..n]);
            let mut faux = c.to_vec();
            faux[n] ^= 0xFF;
            assert!(appliquer(a.clone(), &faux).map_or(true, |r| r.len() <= TAILLE_MAX), "{nom}");
        }
    }

    #[test]
    fn ips() {
        essai(0);
    }
    #[test]
    fn ups() {
        essai(1);
    }
    #[test]
    fn bps() {
        essai(2);
    }
    #[test]
    fn xdelta() {
        essai(3);
    }
    #[test]
    fn xdelta_lzma() {
        essai(4);
    }
    #[test]
    fn xdelta_djw() {
        essai(5);
    }

    /// Quelques Ko qui demandent des Go de copies : refusés vite.
    #[test]
    fn travail_borne() {
        let ips = [&b"PATCH"[..], &[0, 0, 0, 0, 0, 255, 255, 7].repeat(2000), b"EOF"].concat();
        assert_eq!(appliquer(vec![0; 16], &ips), Err(ABIME.into()));
        let nombre = |n: usize| (0..5).rev().map(|k| (n >> (7 * k)) as u8 & 127 | if k > 0 { 128 } else { 0 }).collect::<Vec<u8>>();
        // Fenêtre : copie éventuelle de tout ce qui précède, puis données et codes.
        let fenetre = |copie: usize, cible: usize, code: &[u8]| {
            let f = [&nombre(cible)[..], &[0], &nombre(1), &nombre(code.len()), &nombre(0), &[7], code].concat();
            let debut = if copie > 0 { [&[2][..], &nombre(copie), &nombre(0)].concat() } else { vec![0] };
            [debut, nombre(f.len()), f].concat()
        };
        let n = TAILLE_MAX - 1000;
        let x = [&[0xD6, 0xC3, 0xC4, 0, 0][..], &fenetre(0, n, &[&[0][..], &nombre(n)].concat()), &fenetre(n, 1, &[2]).repeat(200)].concat();
        assert_eq!(appliquer(vec![0; 16], &x), Err(ABIME.into()));
    }
}
