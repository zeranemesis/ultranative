//! Lecture d'une ROM N64 (.z64 gros-boutiste, .v64 octets échangés, .n64 petit-boutiste) et de son en-tête.

pub struct Rom {
    /// Contenu remis en gros-boutiste (.z64).
    pub data: Vec<u8>,
    pub code: String,
    pub name: String,
    /// Adresse où l'IPL3 copie le premier Mo du jeu (ROM 0x1000) et où il saute.
    pub entry: u32,
}

pub fn normalize(mut d: Vec<u8>) -> Result<Vec<u8>, String> {
    if d.len() < 0x101000 {
        // Petites ROM : on complète pour que la copie de 1 Mo du démarrage reste dans le fichier.
        d.resize(0x101000, 0);
    }
    match &d[..4] {
        [0x80, 0x37, 0x12, 0x40] => {}
        [0x37, 0x80, 0x40, 0x12] => d.chunks_exact_mut(2).for_each(|c| c.swap(0, 1)),
        [0x40, 0x12, 0x37, 0x80] => d.chunks_exact_mut(4).for_each(|c| c.reverse()),
        m => return Err(format!("en-tête inconnu {m:02x?}")),
    }
    Ok(d)
}

pub fn be32(d: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(d[o..o + 4].try_into().unwrap())
}

impl Rom {
    pub fn load(path: &str) -> Result<Rom, String> {
        Ok(Rom::depuis(normalize(std::fs::read(path).map_err(|e| format!("{path}: {e}"))?)?))
    }

    /// ROM déjà remise en gros-boutiste (`normalize`).
    pub fn depuis(data: Vec<u8>) -> Rom {
        let name = String::from_utf8_lossy(&data[0x20..0x34]).trim().to_string();
        let code: String = data[0x3B..0x3F].iter().map(|&b| if b.is_ascii_alphanumeric() { b as char } else { '_' }).collect();
        let code = format!("{code}{:02X}", data[0x3F]);
        let entry = find_entry(&data);
        Rom { data, code, name, entry }
    }
}

/// L'adresse de l'en-tête est décalée par certains CIC (6103 : -0x100000, 6106 : -0x200000).
/// Sans table de CIC : on garde le décalage pour lequel le code d'entrée saute dans la zone copiée.
pub fn find_entry(d: &[u8]) -> u32 {
    let hdr = be32(d, 8);
    // CIC 7102 (Lylat Wars) : son IPL3 ignore l'en-tête et charge le jeu à 0x80000480.
    if crc32(&d[0x40..0x1000]) == 0x009E_9EA3 {
        return 0x8000_0480;
    }
    for delta in [0u32, 0x10_0000, 0x20_0000] {
        let e = hdr.wrapping_sub(delta);
        if entry_targets_inside(d, e) {
            return e;
        }
    }
    hdr
}

/// Cherche dans les 64 premières instructions un `lui/addiu` + `jr` qui vise [e, e + 1 Mo).
fn entry_targets_inside(d: &[u8], e: u32) -> bool {
    let mut hi = [0u32; 32];
    for i in 0..64 {
        let w = be32(d, 0x1000 + i * 4);
        let (op, rs, rt) = (w >> 26, (w >> 21 & 31) as usize, (w >> 16 & 31) as usize);
        let imm = w & 0xFFFF;
        match op {
            0x0F => hi[rt] = imm << 16,
            0x09 | 0x0D => {
                let v = if op == 0x09 { hi[rs].wrapping_add(imm as i16 as i32 as u32) } else { hi[rs] | imm };
                hi[rt] = v;
            }
            0x00 if w & 0x3F == 0x08 => {
                let t = hi[rs];
                return t >= e && t < e + 0x10_0000;
            }
            0x03 => {
                let t = (e & 0xF000_0000) | ((w & 0x03FF_FFFF) << 2);
                return t >= e && t < e + 0x10_0000;
            }
            _ => {}
        }
    }
    false
}

/// Blocs de code rangés tels quels dans la cartouche et chargés à une adresse fixe : trouvés par les tables
/// de la libultra (`début ROM, fin ROM, …, adresse`), validés par leurs appels internes qui doivent tomber
/// sur des débuts de fonction. Rend (début ROM, longueur, adresse). Les blocs compressés ou relogés à une
/// adresse choisie en jeu ne sont pas vus ici : ils restent récoltés à leur première exécution.
pub fn blocs(d: &[u8]) -> Vec<(u32, u32, u32)> {
    let n = d.len() as u32;
    let mut vus = std::collections::HashSet::new();
    let mut best: std::collections::HashMap<u32, (u32, u32, u32)> = Default::default();
    for o in (0x1000..(d.len().min(0x40_0000) - 24)).step_by(4) {
        let (a, b) = (be32(d, o), be32(d, o + 4));
        if !(0x1000 <= a && a < b && b <= n && a % 16 == 0 && (0x400..=0x20_0000).contains(&(b - a))) {
            continue;
        }
        let Some(v) = (2..6).map(|k| be32(d, o + 4 * k)).find(|&v| (0x8000_0400..0x8080_0000).contains(&v)) else { continue };
        if v % 16 != 0 || !vus.insert((a, v)) {
            continue;
        }
        let len = (b - a) & !3;
        let (ok, faux) = appels_internes(&d[a as usize..(a + len) as usize], v);
        if ok >= 4 && ok >= 9 * faux && best.get(&a).is_none_or(|x| ok > x.2) {
            best.insert(a, (len, v, ok));
        }
    }
    // Copies écrites en dur dans le code : `début ROM, fin ROM, adresse` mis dans a0-a3 juste avant un appel.
    // Le code de démarrage d'abord, puis chaque bloc trouvé (qui en charge parfois d'autres).
    let mut a_lire: Vec<(u32, u32)> = vec![(0x1000, 0x10_0000)];
    a_lire.extend(best.iter().map(|(&a, &(l, _, _))| (a, l)));
    let mut lus = std::collections::HashSet::new();
    while let Some((debut, l)) = a_lire.pop() {
        if !lus.insert(debut) {
            continue;
        }
        let fin = (debut + l).min(n) as usize;
        for (a, b, v) in copies_en_dur(&d[debut as usize..fin]) {
            if !(0x1000 <= a && a < b && b <= n && a % 4 == 0 && (0x400..=0x20_0000).contains(&(b - a))) || v % 4 != 0 || !vus.insert((a, v)) {
                continue;
            }
            let len = (b - a) & !3;
            let (ok, faux) = appels_internes(&d[a as usize..(a + len) as usize], v);
            if ok >= 4 && ok >= 9 * faux && best.get(&a).is_none_or(|x| ok > x.2) {
                best.insert(a, (len, v, ok));
                a_lire.push((a, len));
            }
        }
    }
    let mut v: Vec<(u32, u32, u32)> = best.into_iter().map(|(a, (l, v, _))| (a, l, v)).collect();
    v.sort_unstable();
    v
}

/// Appels `jal` du bloc (chargé en `v`) vers lui-même : combien tombent sur un début de fonction (après
/// un `jr ra` + délai, ou sur un `addiu sp,sp,-x`), combien ailleurs.
fn appels_internes(c: &[u8], v: u32) -> (u32, u32) {
    let w = |o: usize| be32(c, o);
    let mut debuts = std::collections::HashSet::new();
    for o in (0..c.len()).step_by(4) {
        let x = w(o);
        if x >> 16 == 0x27BD && x & 0x8000 != 0 {
            debuts.insert(o as u32);
        }
        if x == 0x03E0_0008 {
            debuts.insert(o as u32 + 8);
        }
    }
    let (mut ok, mut faux) = (0, 0);
    for o in (0..c.len()).step_by(4) {
        let x = w(o);
        if x >> 26 == 3 {
            let t = (0x8000_0000 | (x & 0x3FF_FFFF) << 2).wrapping_sub(v);
            if (t as usize) < c.len() {
                if debuts.contains(&t) {
                    ok += 1;
                } else {
                    faux += 1;
                }
            }
        }
    }
    (ok, faux)
}

/// Triplets (début ROM, fin ROM, adresse) chargés en constantes dans a0-a3 (`lui` puis `addiu`/`ori`)
/// avant un `jal`, dans un morceau de code.
fn copies_en_dur(c: &[u8]) -> Vec<(u32, u32, u32)> {
    let mut r = [None::<u32>; 32];
    let mut out = Vec::new();
    for o in (0..c.len() & !3).step_by(4) {
        let w = be32(c, o);
        let (op, rs, rt, imm) = (w >> 26, (w >> 21 & 31) as usize, (w >> 16 & 31) as usize, w & 0xFFFF);
        match op {
            0x0F => r[rt] = Some(imm << 16),
            0x09 => r[rt] = r[rs].map(|x| x.wrapping_add(imm as i16 as i32 as u32)),
            0x0D => r[rt] = r[rs].map(|x| x | imm),
            0x03 => {
                // Le délai de l'appel peut encore poser un argument.
                let mut a = r;
                if o + 4 < c.len() {
                    let x = be32(c, o + 4);
                    let (xo, xs, xt, xi) = (x >> 26, (x >> 21 & 31) as usize, (x >> 16 & 31) as usize, x & 0xFFFF);
                    match xo {
                        0x09 => a[xt] = a[xs].map(|y| y.wrapping_add(xi as i16 as i32 as u32)),
                        0x0D => a[xt] = a[xs].map(|y| y | xi),
                        0x0F => a[xt] = Some(xi << 16),
                        _ => {}
                    }
                }
                let args: Vec<u32> = (4..8).filter_map(|k| a[k]).collect();
                for &v in args.iter().filter(|&&v| (0x8000_0400..0x8080_0000).contains(&v)) {
                    for &x in args.iter().filter(|&&x| x < 0x0400_0000) {
                        for &y in args.iter().filter(|&&y| y > x && y < 0x0400_0000) {
                            out.push((x, y, v));
                        }
                    }
                }
                r = [None; 32];
            }
            _ => {
                // Toute autre écriture d'un registre en efface la constante (approché : rd des opérations R,
                // rt des autres) ; les branches et retours remettent tout à zéro.
                if op == 0 {
                    r[(w >> 11 & 31) as usize] = None;
                    if w & 0x3F == 8 || w & 0x3F == 9 {
                        r = [None; 32];
                    }
                } else if (4..8).contains(&op) || op == 1 || op == 2 {
                    r = [None; 32];
                } else if !(0x28..0x30).contains(&op) {
                    r[rt] = None;
                }
            }
        }
        r[0] = Some(0);
    }
    out
}

pub fn crc32(d: &[u8]) -> u32 {
    static T: [u32; 256] = {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 * 8 {
            if i % 8 == 0 {
                t[i / 8] = (i / 8) as u32;
            }
            let c = t[i / 8];
            t[i / 8] = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
            i += 1;
        }
        t
    };
    !d.iter().fold(!0, |c, &b| (c >> 8) ^ T[(c as u8 ^ b) as usize])
}
