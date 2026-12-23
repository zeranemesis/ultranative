//! Microcodes dont le format des listes n'est pas celui de F3D : Turbo3D (Dark Rift), Factor 5 (Rogue Squadron, Naboo),
//! Boss Game Studios (World Driver Championship, Stunt Racer 64).
//! Formats relus dans le code RSP des cartouches.

use super::*;

/// Commandes RDP brutes jusqu'à un mot nul.
fn liste_rdp(g: &mut Gfx, h: &mut Host, mut a: u32) {
    // shortcut: 4096 commandes au plus par liste, à relever si un jeu en envoie davantage.
    for _ in 0..4096 {
        let (w0, w1) = (rd32(h, a), rd32(h, a + 4));
        a += 8;
        if w0 == 0 {
            break;
        }
        let op = w0 >> 24 | 0xC0;
        if op == 0xE4 || op == 0xE5 {
            (g.half1, g.half2) = (rd32(h, a), rd32(h, a + 4));
            a += 8;
        }
        rdp_cmd(g, h, op, w0, w1);
    }
    g.meme_etat = false;
}

/// Turbo3D : une suite de blocs {état global, objet, sommets, triangles}, finie par un objet nul. Pas de pile de
/// matrices, de lumières ni de brouillard ; chaque objet porte sa matrice complète et son mode de rendu.
pub(super) fn turbo3d(g: &mut Gfx, h: &mut Host, mut a: u32) {
    let b = geom_bits(Ucode::F3d);
    g.tex_scale = [1.0; 2];
    loop {
        let [etat, objet, sommets, tris] = [0, 4, 8, 12].map(|k| rd32(h, a + k));
        a += 16;
        if etat != 0 {
            let e = g.seg(etat);
            (g.omh, g.oml) = (rd32(h, e + 8) & 0xFF_FFFF, rd32(h, e + 12));
            g.seg = std::array::from_fn(|k| rd32(h, e + 16 + k as u32 * 4));
            viewport(g, h, e + 80);
            let l = rd32(h, e + 96);
            if l != 0 {
                liste_rdp(g, h, g.seg(l));
            }
        }
        if objet == 0 {
            return;
        }
        let o = g.seg(objet);
        let (rendu, tile) = (rd32(h, o), rd32(h, o + 4));
        let [n, v0, nt, drap] = [8, 9, 10, 11].map(|k| rd8(h, o + k));
        g.geom = rendu & (b.zbuf | b.smooth | b.cull_back) | b.shade;
        g.tex_on = rendu & 2 != 0;
        (g.tex_tile, g.tex_niveau) = ((tile & 7) as usize, (tile >> 3 & 7) as usize);
        (g.omh, g.oml) = (rd32(h, o + 16) & 0xFF_FFFF, rd32(h, o + 20));
        g.meme_etat = false;
        if drap & 1 == 0 {
            g.mvp = read_mtx(h, o + 24);
            g.mvp_dirty = false;
        }
        if sommets != 0 {
            let s = g.seg(sommets);
            if drap & 2 == 0 {
                load_vtx(g, h, s, v0 as usize, n as usize);
            } else {
                // Sommets déjà projetés : x, y (10.2), z (16.16), s, t, couleur.
                for k in 0..n as u32 {
                    let p = s + k * 16;
                    let c = |o: u32| rd16(h, p + o) as i16 as f32;
                    let (vs, vt) = (g.vp_scale, g.vp_trans);
                    if let Some(v) = g.verts.get_mut(v0 as usize + k as usize) {
                        *v = V { clip: [(c(0) / 4.0 - vt[0]) / vs[0], (vt[1] - c(2) / 4.0) / vs[1], (c(4) - vt[2]) / vs[2], 1.0], color: rgba32(rd32(h, p + 12)), st: [c(8) / 32.0, c(10) / 32.0] };
                    }
                }
            }
        }
        let l = rd32(h, o + 12);
        if l != 0 {
            liste_rdp(g, h, g.seg(l));
        }
        if drap & 4 == 0 && tris != 0 {
            let t = g.seg(tris);
            for k in 0..nt as u32 {
                let [i, j, l, plat] = rd32(h, t + k * 4).to_be_bytes().map(|x| x as usize);
                // Ombrage plat : le quatrième octet désigne le sommet qui donne la couleur (`tri` prend le dernier).
                let [i, j, l] = match plat {
                    0 => [j, l, i],
                    1 => [l, i, j],
                    _ => [i, j, l],
                };
                tri(g, h, i, j, l);
            }
        }
    }
}

// ---------------------------------------------------------------- Factor 5 : Rogue Squadron

/// Un bloc de liste : adresse du mot suivant du bloc courant et de la commande à lire.
type Bloc = (u32, u32);
/// Taille d'un bloc : son premier mot est l'adresse du bloc suivant, lu quand ses 0x108 octets sont finis ou sur 0xB5.
const BLOC: u32 = 0x108;

/// Triangle ou quadrilatère Factor 5 : la couleur (et la texture) de chaque coin arrive avec la commande.
fn coins(g: &mut Gfx, s: &[usize], couleurs: &[[f32; 4]], st: Option<&[[f32; 2]]>) {
    let brouillard = g.geom & geom_bits(Ucode::F5rogue).fog != 0;
    for (k, &i) in s.iter().enumerate() {
        let Some(v) = g.verts.get_mut(i) else { continue };
        // Avec le brouillard, l'alpha calculé au chargement du sommet remplace celui de la couleur.
        let a = if brouillard { v.color[3] } else { couleurs[k][3] };
        v.color = [couleurs[k][0], couleurs[k][1], couleurs[k][2], a];
        if let Some(st) = st {
            v.st = st[k];
        }
    }
}

/// Texels d'une coordonnée brute (10.5) ; `tri` divise par deux sans correction de perspective, pas ce microcode.
fn texels(g: &Gfx, v: f32) -> f32 {
    v / if g.omh & 0x8_0000 != 0 { 32.0 } else { 16.0 }
}

/// Sommet de 8 octets (x, y, z) déjà lu, transformé par la matrice combinée.
fn sommet_f5(g: &mut Gfx, i: usize, [x, y, z]: [i16; 3]) {
    let p = [x as f32, y as f32, z as f32, 1.0];
    let clip = std::array::from_fn(|j| (0..4).map(|k| p[k] * g.mvp[k][j]).sum());
    let a = if g.geom & geom_bits(Ucode::F5rogue).fog != 0 { fog_alpha(g, clip) } else { 1.0 };
    if let Some(v) = g.verts.get_mut(i) {
        v.clip = clip;
        v.color[3] = a;
    }
}

/// Rogue Squadron : base F3D, listes en blocs chaînés, couleurs et textures dans les commandes de triangles, grilles
/// de terrain produites par le microcode. Formats relus dans son code RSP, noms d'après GLideN64 (F5Rogue.cpp).
pub(super) fn rogue(g: &mut Gfx, h: &mut Host, debut: u32) {
    let mut pile: Vec<Bloc> = Vec::new();
    // Échelle des textures : quatre parties entières puis quatre fractions, posées par 0x03/0x82.
    let mut ech = [1.0f32; 2];
    let (mut bloc, mut pc) = (debut, debut + 8);
    g.meme_etat = false;
    for _ in 0..300_000 {
        if pc == bloc + BLOC {
            bloc = g.seg(rd32(h, bloc));
            pc = bloc + 8;
        }
        let (c, w0, w1) = (pc, rd32(h, pc), rd32(h, pc + 4));
        let op = w0 >> 24;
        if trace_dl() == Some(h.frame as u64) {
            eprintln!("[dl] {c:08x} {w0:08x} {w1:08x} pile {}", pile.len());
        }
        pc += 8;
        g.meme_etat &= matches!(op, 0x01 | 0x02 | 0x04 | 0x06 | 0x07 | 0xB4 | 0xB5 | 0xB8 | 0xBF);
        match op {
            // La matrice combinée n'est recalculée qu'au chargement de la matrice de vue.
            0x01 if w0 >> 16 & 1 != 0 => g.proj = read_mtx(h, g.seg(w1)),
            0x01 => {
                g.mvp = mul(&read_mtx(h, g.seg(w1)), &g.proj);
                g.mvp_dirty = false;
            }
            0x02 => g.color_base = g.seg(w1),
            0x03 => {
                match w0 >> 16 & 0xFF {
                    0x80 => {
                        viewport(g, h, c + 8);
                        // L'axe vertical de la caméra descend, comme l'écran.
                        g.vp_scale[1] = -g.vp_scale[1];
                    }
                    0x82 => ech = [0, 2].map(|k| rd16(h, c + 8 + k) as i16 as f32 + rd16(h, c + 16 + k) as f32 / 65536.0),
                    _ => {}
                }
                pc += 16;
            }
            0x04 => {
                let a = g.seg(w1);
                for k in 0..w0 >> 10 & 0x3F {
                    sommet_f5(g, k as usize, [0, 2, 4].map(|o| rd16(h, a + k * 8 + o) as i16));
                }
            }
            0x05 => {
                grille(g, h, c);
                pc += 32;
            }
            0x06 | 0x07 => {
                if op == 0x06 && pile.len() < 64 {
                    pile.push((bloc, pc));
                }
                bloc = g.seg(w1);
                pc = bloc + 8;
            }
            0xB5 => {
                bloc = g.seg(rd32(h, bloc));
                pc = bloc + 8;
            }
            0xB8 => match pile.pop() {
                Some(b) => (bloc, pc) = b,
                None => return,
            },
            0xB3 | 0xBE => {
                let m = rd32(h, pc);
                pc += 8;
                let r = if op == 0xB3 { &mut g.oml } else { &mut g.omh };
                *r = *r & m | w1;
            }
            0xB4 | 0xBF => {
                let n = if op == 0xB4 { 4 } else { 3 };
                const RANG: [u32; 4] = [16, 8, 0, 24];
                let ic = rd32(h, pc);
                let s = RANG.map(|k| (w1 >> k & 0xFF) as usize / 5);
                let couleurs = RANG.map(|k| rgba32(rd32(h, g.color_base + (ic >> k & 0xFF))));
                pc += 8;
                let mut st = None;
                if w0 & 2 != 0 {
                    st = Some([0, 1, 2, 3].map(|k| [0, 1].map(|j| texels(g, (rd16(h, pc + k * 4 + j * 2) as i16 as f32 * ech[j as usize]).floor()))));
                    pc += 16;
                }
                coins(g, &s[..n], &couleurs, st.as_ref().map(|s| &s[..]));
                triangle_f5(g, h, [s[0], s[1], s[2]]);
                if n == 4 {
                    triangle_f5(g, h, [s[0], s[2], s[3]]);
                }
            }
            0xBB => {
                g.geom = g.geom & !2 | (w0 & 1) << 1;
                (g.tex_tile, g.tex_niveau) = ((w0 >> 8 & 7) as usize, (w0 >> 11 & 7) as usize);
            }
            0xBC => match w0 & 0xFF {
                // Brouillard : de 0 à 1 selon z/w, en 16.16 ; `fog_alpha` compte jusqu'à 255.
                0x08 => g.fog_mul = w1 as i32 as f32 / 65536.0 * 255.0,
                0x0A => g.fog_off = w1 as i32 as f32 / 65536.0 * 255.0,
                _ => {}
            },
            0xBD => {
                let proj = [g.proj[0][0], g.proj[1][1]];
                rect_f5(g, h, c, proj, rd32(h, c + 4));
                pc += 16;
            }
            0xE4 | 0xE5 => {
                (g.half1, g.half2) = (rd32(h, pc), rd32(h, pc + 4));
                pc += 8;
                rdp_cmd(g, h, op, w0, w1);
            }
            0xC0.. => rdp_cmd(g, h, op, w0, w1),
            0xB6 | 0xB7 | 0xB9 | 0xBA => {
                gbi1(g, h, Ucode::F5rogue, op, w0, w1, &mut pc, &mut Vec::new());
            }
            _ => {}
        }
    }
    eprintln!("[gfx] liste d'affichage sans fin ({pc:08x})");
}

fn triangle_f5(g: &mut Gfx, h: &Host, [a, b, c]: [usize; 3]) {
    // La texture suit le bit 1 du mode de géométrie.
    g.tex_on = g.geom & 2 != 0;
    tri(g, h, a, b, c);
}

/// Profondeur à l'écran d'un sommet, dans l'échelle du viewport.
fn z_ecran(g: &Gfx, i: usize) -> f32 {
    let c = g.verts[i].clip;
    c[2] / c[3] * g.vp_scale[2] + g.vp_trans[2]
}

/// Commande 0x05 : carré de terrain de n x n sommets régulièrement espacés, hauteurs (un octet) et couleurs lues en
/// RDRAM, ou un seul carré dont tout est dans la commande.
fn grille(g: &mut Gfx, h: &mut Host, c: u32) {
    let p: [u32; 10] = std::array::from_fn(|k| rd32(h, c + k as u32 * 4));
    let oct = |o: usize| (p[o / 4] >> (24 - 8 * (o % 4)) & 0xFF) as usize;
    let demi = |o: usize| (p[o / 4] >> (16 - 8 * (o % 4)) & 0xFFFF) as i32;
    let pas = demi(0x26);
    let (x0, y0, z0) = (demi(0x20), demi(0x22) << 4, demi(0x24));
    let tex = demi(0x1E);
    let inverse = oct(2) & 1 != 0;
    if oct(2) & 2 != 0 {
        for k in 0..4 {
            sommet_f5(g, k, [x0 + (k as i32 & 1) * pas, y0 + demi(4 + 2 * k), z0 + (k as i32 >> 1) * pas].map(|v| v as i16));
        }
        let couleurs = [3, 4, 5, 6].map(|k| rgba32(p[k]));
        let t = texels(g, tex as i16 as f32);
        coins(g, &[0, 1, 2, 3], &couleurs, Some(&[[0.0, t], [t, t], [0.0, 0.0], [t, 0.0]]));
        let ordre = if (z_ecran(g, 1) < z_ecran(g, 2)) != inverse { [[0, 1, 3], [0, 3, 2]] } else { [[0, 3, 2], [0, 1, 3]] };
        for t in ordre {
            triangle_f5(g, h, t);
        }
        return;
    }
    // Lecture : un sommet sur 2^pas_h ; les couleurs, sur une grille 2^pas_c fois plus lâche que les hauteurs.
    let (cote, pas_c, pas_h) = (oct(1), oct(2) >> 4, oct(3));
    let n = (cote.max(1) - 1 >> pas_h.min(8)) + 1;
    let lc = (cote.max(1) - 1 >> pas_c) + 1;
    if n < 2 || n * n > g.verts.len() {
        return;
    }
    let (hauteurs, couleurs) = (g.seg(p[2]), g.seg(p[3]));
    // Hauteur puis rouge, vert, bleu, alpha de chaque point.
    let mut m = vec![[0i32; 5]; n * n];
    let coul = |i: usize, j: usize| rd32(h, couleurs + ((j * lc + i) * 4) as u32).to_be_bytes().map(|x| x as i32);
    for j in 0..n {
        for i in 0..n {
            let (fi, fj) = (i << pas_h, j << pas_h);
            let (ci, cj) = (fi >> pas_c, fj >> pas_c);
            let masque = (1 << pas_c) - 1;
            let a = coul(ci, cj);
            let b = coul(ci + (fi & masque != 0) as usize, cj + (fj & masque != 0) as usize);
            let y = (rd8(h, hauteurs + (fj * cote + fi) as u32) as i8 as i32) << 4;
            m[j * n + i] = [y, a[0] + b[0] >> 1, a[1] + b[1] >> 1, a[2] + b[2] >> 1, a[3] + b[3] >> 1];
        }
    }
    // Un point rejoint le point entre `a` et `b` (à `f` 65536es du chemin) selon le poids `w`.
    let vers = |m: &mut Vec<[i32; 5]>, d: usize, a: usize, b: usize, f: i64, w: i64| {
        for k in 0..5 {
            let cible = m[a][k] as i64 * (65536 - f) + m[b][k] as i64 * f >> 16;
            m[d][k] = (cible * w + m[d][k] as i64 * (65536 - w) >> 16) as i32;
        }
    };
    // Bords : un voisin deux fois moins fin aligne un point sur deux, puis le bord glisse vers le niveau suivant.
    // (octet du voisin, poids, premier point, écart le long du bord)
    let bords = [(6, 0x1A, 0, 1), (7, 0x1C, (n - 1) * n, 1), (4, 0x16, 0, n), (5, 0x18, n - 1, n)];
    for (voisin, poids, d, e) in bords {
        let w = demi(poids) as i64;
        let lache = oct(voisin) != pas_h;
        for k in (1..n - 1).step_by(2) {
            if lache {
                vers(&mut m, d + k * e, d + (k - 1) * e, d + (k + 1) * e, 0x8000, 65536);
            } else {
                vers(&mut m, d + k * e, d + (k - 1) * e, d + (k + 1) * e, 0x8000, w);
            }
        }
        if lache && w != 0 && n > 4 {
            for k in (1..n - 1).filter(|k| k & 3 != 0) {
                vers(&mut m, d + k * e, d + (k & !3) * e, d + ((k & !3) + 4) * e, (k as i64 & 3) << 14, w);
            }
        }
    }
    let w = demi(0x14) as i64;
    for j in 1..n - 1 {
        for i in 1..n - 1 {
            if (i | j) & 1 != 0 {
                let e = (j & 1) * n + (i & 1);
                let d = j * n + i;
                vers(&mut m, d, d - e, d + e, 0x8000, w);
            }
        }
    }
    // Les sommets sont rangés par x puis z, les points lus par z puis x.
    let s: Vec<usize> = (0..n * n).collect();
    let point = |k: usize| m[(k % n) * n + k / n];
    for &k in &s {
        let y = y0 + point(k)[0];
        sommet_f5(g, k, [x0 + (k / n) as i32 * pas, y, z0 + (k % n) as i32 * pas].map(|v| v as i16));
    }
    let couleurs: Vec<[f32; 4]> = s.iter().map(|&k| { let q = point(k); [1, 2, 3, 4].map(|j| q[j] as f32 / 255.0) }).collect();
    let st: Vec<[f32; 2]> = s.iter().map(|&k| [k / n, n - 1 - k % n].map(|v| texels(g, (tex * v as i32) as i16 as f32))).collect();
    coins(g, &s, &couleurs, Some(&st));
    // Deux triangles par carreau, et ceux qui bouchent les bords alignés sur un voisin moins fin ; dessinés du plus
    // loin au plus proche (ou l'inverse), pour les terrains translucides.
    let mut t: Vec<[usize; 3]> = (0..n * n).filter(|k| k / n < n - 1 && k % n < n - 1).flat_map(|k| [[k, k + n, k + n + 1], [k, k + n + 1, k + 1]]).collect();
    let bord = |d: usize, e: usize, sens: bool| {
        (0..n - 2).step_by(2).map(move |k| { let [a, b, c] = [k, k + 2, k + 1].map(|k| d + k * e); if sens { [a, b, c] } else { [a, c, b] } })
    };
    for (voisin, d, e) in [(6, 0, n), (7, n - 1, n), (4, 0, 1), (5, (n - 1) * n, 1)] {
        if oct(voisin) != pas_h {
            t.extend(bord(d, e, matches!(voisin, 6 | 5)));
        }
    }
    let mut t: Vec<(f32, [usize; 3])> = t.into_iter().map(|t| (t.iter().map(|&i| z_ecran(g, i)).sum(), t)).collect();
    t.sort_by(|a, b| if inverse { a.0.total_cmp(&b.0) } else { b.0.total_cmp(&a.0) });
    for (_, t) in t {
        triangle_f5(g, h, t);
    }
}

/// Commande 0xBD : rectangle texturé centré sur un sommet, dont la taille suit la distance (tirs, explosions, fumée).
fn rect_f5(g: &mut Gfx, h: &mut Host, c: u32, proj: [f32; 2], prim: u32) {
    let w0 = rd32(h, c);
    let i = (w0 >> 8 & 0xFF) as usize / 5;
    if !visible(g, i) {
        return;
    }
    let v = g.verts[i];
    let [x, y, _, w] = v.clip;
    let d = |o: u32| rd16(h, c + o) as f32;
    let flip = w0 & 1 != 0;
    let (l, ht) = if flip { (d(14), d(12)) } else { (d(12), d(14)) };
    // Demi-taille en quarts de pixel, entière comme dans le microcode.
    let dx = (l / w * g.vp_scale[0] * 2.0 * proj[0]).abs().floor() / 4.0;
    let dy = (ht / w * g.vp_scale[1] * 2.0 * proj[1]).abs().floor() / 4.0;
    if dx <= 0.0 || dy <= 0.0 {
        return;
    }
    let (cx, cy) = (x / w * g.vp_scale[0] + g.vp_trans[0], -y / w * g.vp_scale[1] + g.vp_trans[1]);
    // Texture entière sur le rectangle, retournée selon les bits 1 et 2.
    let bord = |t: f32, retourne: bool| {
        let (a, b) = if retourne { (t, 0.0) } else { (0.0, t) };
        [a, b].map(|v| (v - 16.0) / 32.0)
    };
    let (s, t) = (bord(d(16), w0 & 2 != 0), bord(d(18), w0 & 4 != 0));
    g.prim_depth = z_ecran(g, i).max(0.0) / 1023.0;
    g.prim = rgba32(prim);
    g.prim_lod = 0.0;
    if g.geom & geom_bits(Ucode::F5rogue).fog != 0 {
        g.fog = rgba32(rd32(h, c + 8));
        g.fog[3] = v.color[3];
    }
    rect(g, h, [cx - dx, cy - dy, cx + dx, cy + dy], [s[0], t[0]], [s[1], t[1]], flip, g.tex_tile, None);
}

// ---------------------------------------------------------------- Factor 5 : Battle for Naboo, Indiana Jones

/// Mémoire de travail du microcode (DMEM) : la liste y copie elle-même matrices, sommets, couleurs et lumières, et
/// ses commandes les désignent par leur adresse.
struct Travail(Vec<u8>);

/// Adresses fixes de cette mémoire.
const VTX: u32 = 0x170;
const COULEURS: u32 = 0x480;
const ECLAIREES: u32 = 0xD40;
const SOUS_LISTE: u32 = 0x58C;
/// Terrain de Naboo en cours : le bloc qui le dessine remplace les commandes ordinaires de triangles.
const TERRAIN: u32 = 0x37E;

impl Travail {
    fn o(&self, a: u32) -> u32 {
        self.0[(a & 0xFFF) as usize] as u32
    }
    fn h(&self, a: u32) -> u32 {
        self.o(a) << 8 | self.o(a + 1)
    }
    fn s(&self, a: u32) -> i32 {
        self.h(a) as i16 as i32
    }
    fn m(&self, a: u32) -> u32 {
        self.h(a) << 16 | self.h(a + 2)
    }
    fn pose<const N: usize>(&mut self, a: u32, v: [u8; N]) {
        for (k, v) in v.into_iter().enumerate() {
            self.0[(a as usize + k) & 0xFFF] = v;
        }
    }
    fn ph(&mut self, a: u32, v: u32) {
        self.pose(a, (v as u16).to_be_bytes());
    }
    fn pm(&mut self, a: u32, v: u32) {
        self.pose(a, v.to_be_bytes());
    }
    /// DMA : mots de 64 bits entiers, adresses ramenées à 8 octets.
    fn lire(&mut self, h: &Host, a: u32, src: u32, n: u32) {
        for k in (0..n.next_multiple_of(8)).step_by(4) {
            self.pm((a & 0xFF8) + k, rd32(h, (src & 0xFF_FFF8) + k));
        }
    }
    fn ecrire(&self, h: &mut Host, a: u32, dst: u32, n: u32) {
        for k in (0..n).step_by(4) {
            h.mem.w32((dst & 0x7F_FFF8) + k, self.m(a + k));
        }
    }
    fn matrice(&self, a: u32) -> [[f32; 4]; 4] {
        std::array::from_fn(|i| std::array::from_fn(|j| {
            let k = a + (i * 4 + j) as u32 * 2;
            (self.h(k) << 16 | self.h(k + 32)) as i32 as f32 / 65536.0
        }))
    }
    fn point(&self, a: u32) -> [i16; 3] {
        [0, 2, 4].map(|k| self.s(a + k) as i16)
    }
    /// Couleur (rouge, vert, bleu, alpha), de 0 à 1.
    fn couleur(&self, a: u32) -> [f32; 4] {
        rgba32(self.m(a))
    }
    fn pose_couleur(&mut self, a: u32, c: [f32; 4]) {
        self.pose(a, c.map(|v| (v.clamp(0.0, 1.0) * 255.0) as u8));
    }
}

fn indice(a: u32) -> usize {
    ((a & 0xFFF).saturating_sub(0x600) / 40) as usize
}

/// Battle for Naboo et Indiana Jones and the Infernal Machine : mêmes blocs que Rogue Squadron, mais l'éclairage, les
/// particules et le terrain sont faits par le microcode. Formats relus dans son code RSP, avec l'aide des notes de
/// GLideN64 (F5Indi_Naboo.cpp).
pub(super) fn naboo(g: &mut Gfx, h: &mut Host, debut: u32) {
    let mut t = Travail(vec![0; 0x1000]);
    let donnees = h.mem.spmem[0xFD8 >> 2];
    t.lire(h, 0, donnees, 0x100);
    t.ph(0x168, 0xFF);
    (g.geom, g.omh, g.oml) = (0, 0, 0);
    let mut reste = 300_000;
    liste_f5(g, h, &mut t, debut, &mut reste);
    if reste == 0 {
        eprintln!("[gfx] liste d'affichage sans fin ({debut:08x})");
    }
}

/// Rend vrai si la liste finit par 0xBD (sous-liste du terrain, voir `purger`).
fn liste_f5(g: &mut Gfx, h: &mut Host, t: &mut Travail, debut: u32, reste: &mut u32) -> bool {
    let mut pile: Vec<Bloc> = Vec::new();
    let (mut bloc, mut pc) = (debut, debut + 8);
    g.meme_etat = false;
    while *reste > 0 {
        *reste -= 1;
        if pc == bloc + BLOC {
            bloc = g.seg(rd32(h, bloc));
            pc = bloc + 8;
        }
        let (c, w0, w1) = (pc, rd32(h, pc), rd32(h, pc + 4));
        let op = w0 >> 24;
        if trace_dl() == Some(h.frame as u64) {
            eprintln!("[dl] {c:08x} {w0:08x} {w1:08x} pile {}", pile.len());
        }
        pc += 8;
        g.meme_etat &= matches!(op, 0x01 | 0x05 | 0x06 | 0x07 | 0xB4 | 0xB5 | 0xB8 | 0xBC | 0xBE | 0xBF);
        match op {
            0x01 => {
                copie(h, t, w0, w1);
                let n = w1 >> 24;
                match w0 >> 20 & 3 {
                    1 => {
                        // Sommets donnés par leurs numéros dans une table de points de 6 octets.
                        if w0 >> 22 & 1 != 0 {
                            for k in (0..n.min(46)).rev() {
                                let p = t.m(0x154).wrapping_add(t.h(VTX + k * 2) * 6);
                                for j in 0..3 {
                                    let v = rd16(h, p + j * 2) as u32;
                                    t.ph(VTX + k * 8 + j * 2, v);
                                }
                            }
                        }
                        sommets(g, t, VTX, 0, n as usize, 0x5C0);
                    }
                    2 => eclairer(t, w0, w1),
                    3 => t.pose(0x58B, [n as u8]),
                    _ => {}
                }
            }
            // Source des copies sans adresse : une chaîne de blocs elle aussi.
            0x02 => {
                suite_flux(h, t, w1);
                t.pm(0xFDC, w0 & 0x1FF);
            }
            0x05 => {
                match w1 & 0x3F {
                    0x09 | 0x0C => {
                        terrain(g, h, t, c, w1 & 0x3F == 0x0C);
                        parcourir(g, h, t, None, reste);
                        pc += 16;
                    }
                    0x0F if w1 & 0x40 != 0 => t.pose(TERRAIN, [0]),
                    0x0F => pc += regler_terrain(h, t, c),
                    0x15 => {
                        pc += 24;
                        let [p, q] = [20, 24].map(|o| rd32(h, c + o));
                        let proj = [16, 0].map(|k| ((p >> k & 0xFFFF) << 16 | q >> k & 0xFFFF) as i32 as f32 / 65536.0);
                        if visible(g, (w0 >> 8 & 0xFF) as usize / 5) {
                            purger(g, h, t, false, reste);
                            rect_f5(g, h, c, proj, rd32(h, c + 28));
                        }
                    }
                    // Sommets choisis un à un, avec la seconde matrice.
                    0x18 => {
                        let choix = w1 & 0xFFFF_0000 | w0 & 0xFFFF;
                        for k in (0..32).filter(|k| choix >> k & 1 != 0) {
                            sommets(g, t, VTX + k * 8, k as usize, 1, 0xE40);
                        }
                    }
                    0x24 => {
                        pc += 32;
                        purger(g, h, t, false, reste);
                        particules(g, h, t, c);
                    }
                    0x27 => {
                        pc += 16;
                        mouvoir(h, t, c);
                    }
                    _ => {}
                }
            }
            0x06 | 0x07 => {
                if op == 0x06 && pile.len() < 64 {
                    pile.push((bloc, pc));
                }
                bloc = g.seg(w1);
                pc = bloc + 8;
            }
            0xB5 => {
                bloc = g.seg(rd32(h, bloc));
                pc = bloc + 8;
            }
            0xB8 => match pile.pop() {
                Some(b) if w1 == 0 => (bloc, pc) = b,
                _ => return false,
            },
            0xBD if t.o(TERRAIN) != 0 => {
                // Mode du RDP et dernière commande de la sous-liste : l'état du terrain sans recouvrement.
                let v = [t.m(0x120), t.m(0x124), rd32(h, c - 8), rd32(h, c - 4)];
                for (k, v) in v.into_iter().enumerate() {
                    t.pm(0xE50 + k as u32 * 4, v);
                }
                return true;
            }
            0xBE if t.o(TERRAIN) != 0 => {
                t.ph(0xDB8, w0);
                parcourir(g, h, t, Some(w1), reste);
            }
            0xB4 | 0xBF if t.o(TERRAIN) == 0 => {
                let n = if op == 0xB4 { 4 } else { 3 };
                let s = [4, 6, 12, 14].map(|o| indice(rd16(h, c + o) as u32));
                let couleurs = [1, 2, 3, 0].map(|k| t.couleur(ECLAIREES + rd8(h, c + 8 + k) as u32));
                pc += 8;
                // L'état en attente ne sert que si quelque chose est dessiné.
                // shortcut: il est aussi appliqué pour un triangle éliminé, à revoir si un jeu compte dessus.
                purger(g, h, t, false, reste);
                let mut st = None;
                if w0 & 0x200 != 0 {
                    st = Some(if w0 & 0x800 != 0 { reflets(h, t, pc).map(|p| p.map(|v| texels(g, v))) } else { [0, 1, 2, 3].map(|k| [0, 2].map(|j| texels(g, rd16(h, pc + k * 4 + j) as i16 as f32))) });
                    pc += 16;
                }
                coins(g, &s[..n], &couleurs, st.as_ref().map(|s| &s[..]));
                triangle_f5(g, h, [s[0], s[1], s[2]]);
                if n == 4 {
                    triangle_f5(g, h, [s[0], s[2], s[3]]);
                }
            }
            0xB6 => g.geom &= w1,
            0xB7 => g.geom |= w1,
            0xB9 | 0xBA => {
                let a = 0x120 + (w0 >> 16 & 4);
                // 0xB9 ne s'applique que dans le mode de rendu noté en 0x11C.
                if op == 0xBA || w0 >> 23 & 1 == t.m(0x11C) {
                    let masque = (i32::MIN >> (w0 & 31)) as u32 >> (w0 >> 8 & 31);
                    t.pm(a, t.m(a) & !masque | w1);
                    (g.omh, g.oml) = (t.m(0x120) & 0xFF_FFFF, t.m(0x124));
                }
            }
            0xBB => {
                g.geom = g.geom & !2 | w0 & 2;
                (g.tex_tile, g.tex_niveau) = ((w0 >> 8 & 7) as usize, (w0 >> 11 & 7) as usize);
            }
            0xBC => t.pm(w0, w1),
            0xE4 | 0xE5 => {
                purger(g, h, t, false, reste);
                (g.half1, g.half2) = (rd32(h, pc), rd32(h, pc + 4));
                pc += 8;
                rdp_cmd(g, h, op, w0, w1);
            }
            0xC0.. => rdp_cmd(g, h, op, w0, w1),
            _ => {}
        }
    }
    false
}

fn suite_flux(h: &Host, t: &mut Travail, a: u32) {
    t.pm(0xFD8, rd32(h, a));
    t.pm(0xFD4, a + 8);
    t.pm(0xFDC, 0x100);
}

/// Copie en DMEM depuis l'adresse de la commande ou, sans adresse, depuis la suite du flux de données.
fn copie(h: &Host, t: &mut Travail, w0: u32, w1: u32) {
    let (mut a, mut n) = (w0 >> 8 & 0xFFF, (w0 & 0xFF) + 1);
    if n == 1 {
        return;
    }
    if w1 & 0xFF_FFFF != 0 {
        t.lire(h, a, w1, n);
        return;
    }
    // Une chaîne qui boucle sur elle-même donne toujours 0x100 octets de plus : la boucle finit.
    while n > 0 {
        let (src, dispo) = (t.m(0xFD4), t.m(0xFDC));
        let k = n.min(dispo);
        if k > 0 {
            t.lire(h, a, src, k);
        }
        (a, n) = (a + k, n - k);
        t.pm(0xFD4, src + k);
        t.pm(0xFDC, dispo - k);
        if dispo == k {
            suite_flux(h, t, t.m(0xFD8));
        }
    }
}

/// Transforme `n` points de la DMEM ; le décalage commun (0x128) ne vaut que pour la matrice ordinaire.
fn sommets(g: &mut Gfx, t: &Travail, src: u32, i0: usize, n: usize, matrice: u32) {
    let s = |a: u32| t.s(a) as f32 / 4.0;
    g.vp_scale = [s(0x130), -s(0x132), s(0x134)];
    g.vp_trans = [s(0x138), s(0x13A), s(0x13C)];
    [g.fog_mul, g.fog_off] = [0x160, 0x164].map(|a| t.m(a) as i32 as f32 / 65536.0 * 255.0);
    g.mvp = t.matrice(matrice);
    g.mvp_dirty = false;
    let d = if matrice == 0x5C0 { t.point(0x128) } else { [0; 3] };
    for k in 0..n.min(46) {
        let p = t.point(src + k as u32 * 8);
        sommet_f5(g, i0 + k, [0, 1, 2].map(|j| p[j].wrapping_add(d[j])));
    }
}

/// Couleurs des sommets : réglage d'ensemble (0x158), puis lumières s'il y en a.
fn eclairer(t: &mut Travail, w0: u32, w1: u32) {
    let n = (w1 >> 24 & 0x7F).next_multiple_of(2).min(144);
    if w0 >> 23 & 1 != 0 {
        for k in (0..n).rev() {
            let v = t.h(COULEURS + k * 2);
            t.pose(COULEURS + k * 4, [(v >> 11 << 3) as u8, (v >> 5 << 2) as u8, (v << 3) as u8, 0xFF]);
        }
    }
    let nl = t.o(0x58B);
    let fac = [0x158, 0x15C].map(|a| t.couleur(a));
    let base: Vec<[f32; 4]> = (0..n).map(|k| { let c = t.couleur(COULEURS + k * 4); std::array::from_fn(|j| c[j] * fac[k as usize & 1][j]) }).collect();
    if (w1 >> 24 | nl) & 0x80 != 0 {
        for (k, c) in base.iter().enumerate() {
            t.pose_couleur(ECLAIREES + k as u32 * 4, *c);
        }
        return;
    }
    // Normales et numéros de sommets sur 4 octets, ou numéros seuls sur un octet.
    let seuls = w0 >> 22 & 1 != 0;
    let mut r = vec![[0.0f32; 4]; n as usize];
    // Chaque lumière a deux positions (deux repères) ; un bit par sommet choisit.
    let choix = [t.m(0x5B0), t.m(0x5B4)];
    for l in (0..nl).map(|l| 0xB00 + l * 24) {
        let (lum, genre) = (t.couleur(l + 16), t.o(l + 19));
        for (k, r) in r.iter_mut().enumerate() {
            let k = k as u32;
            let b = &base[k as usize];
            let second = choix[(k as usize >> 5) & 1] >> (k & 31) & 1;
            let rep = |s: u32| t.point(l + s * 8).map(|v| v as f32);
            let force = match genre {
                0 => 1.0,
                1 if !seuls => {
                    let d = rep(second);
                    (0..3).map(|j| d[j] / 32768.0 * (t.o(0x380 + k * 4 + j as u32) as i8 as f32 / 128.0)).sum::<f32>().max(0.0)
                }
                _ => {
                    // Lumière ponctuelle : 1 - d² x pente (négative dans les données), nulle au-delà.
                    let (i, d) = if seuls { (t.o(0x380 + k), rep(second)) } else { (t.o(0x383 + k * 4), rep(0)) };
                    let p = t.point(VTX + i);
                    let d2: f32 = (0..3).map(|j| ((p[j] as f32 - d[j]) / 256.0).powi(2)).sum();
                    let f = d2 * (t.m(l + 20) as i32 as f32 / 65536.0);
                    if (-1.0..0.0).contains(&f) { f + 1.0 } else { 0.0 }
                }
            };
            for j in 0..3 {
                r[j] = (r[j] + lum[j] * force * if seuls && genre == 4 { 1.0 } else { b[j] }).min(1.0);
            }
            r[3] = b[3];
        }
    }
    let total = if seuls && nl != 0 { t.couleur(0x5A8) } else { [1.0; 4] };
    for (k, c) in r.iter().enumerate() {
        t.pose_couleur(ECLAIREES + k as u32 * 4, std::array::from_fn(|j| c[j] * total[j]));
    }
    if nl != 0 || !seuls {
        t.pose(0x5B0, [0; 8]);
    }
}

/// Texture en reflet : direction du sommet (dans le repère de la seconde matrice) vue depuis le point 0x0F0.
fn reflets(h: &Host, t: &Travail, pc: u32) -> [[f32; 2]; 4] {
    let m = t.matrice(0xE40);
    let (oeil, ech) = (t.point(0xF0), [0xEC, 0xEE].map(|a| t.s(a) as f32));
    [0, 1, 2, 3].map(|k| {
        let p = t.point(VTX + rd8(h, pc + k * 4 + 3) as u32).map(|v| v as f32);
        let v: [f32; 3] = std::array::from_fn(|j| p[0] * m[0][j] + p[1] * m[1][j] + p[2] * m[2][j] + m[3][j] - oeil[j] as f32);
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-3);
        // Constante 0xAB du microcode après sa racine inverse (128 fois trop grande).
        [0, 1].map(|j| v[j] / l * ech[j] * (128.0 * 171.0 / 65536.0))
    })
}

/// Avant de dessiner : la sous-liste d'état en attente (0x58C), et le mode de recouvrement du terrain.
fn purger(g: &mut Gfx, h: &mut Host, t: &mut Travail, sol: bool, reste: &mut u32) {
    let avant = t.o(0x101);
    if sol {
        let v = t.o(0x102) | t.o(0x103);
        t.pose(0x100, [avant as u8, v as u8]);
    }
    let l = t.m(SOUS_LISTE);
    let mut change = sol && avant != t.o(0x101);
    if l != 0 {
        let bd = liste_f5(g, h, t, g.seg(l), reste);
        t.pm(SOUS_LISTE, 0);
        if bd {
            // Variantes à un et deux cycles, dont la liste a déjà donné les combinaisons (0xE68 et 0xE78).
            let m = t.m(0x120) & 0xFFCF_FFFF;
            t.pm(0xE70, m);
            t.pm(0xE60, m | 0x10_0000);
        }
        change = bd && t.o(0x101) != 0;
    }
    if change {
        let a = 0xE50 + t.o(0x101);
        for a in [a, a + 8] {
            let (w0, w1) = (t.m(a), t.m(a + 4));
            rdp_cmd(g, h, w0 >> 24, w0, w1);
        }
        g.meme_etat = false;
    }
}

fn visible(g: &Gfx, i: usize) -> bool {
    // Hors du champ (ou derrière la caméra), le microcode ne dessine pas ses rectangles.
    g.verts.get(i).is_some_and(|v| {
        let [x, y, z, w] = v.clip;
        w > 0.0 && z.abs() <= w && x.abs() <= COUPE * w && y.abs() <= COUPE * w
    })
}

/// Commande 0x05/0x24 : particules par paquets de 32 points, un rectangle texturé par point visible.
fn particules(g: &mut Gfx, h: &mut Host, t: &mut Travail, c: u32) {
    let d = |h: &Host, o: u32| rd16(h, c + o) as f32;
    let proj = [0, 2].map(|k| (rd16(h, c + 16 + k) as i16 as f32) + d(h, 20 + k) / 65536.0);
    let (taille, tex) = ([d(h, 28), d(h, 30)], [d(h, 24), d(h, 26)].map(|v| v / 32.0 - 0.5));
    let maxi = [d(h, 2), d(h, 4)];
    let teinte = rgba32(rd32(h, c + 12));
    for lot in 0..rd8(h, c + 1) as u32 {
        let mut choix = rd32(h, c + 32);
        if choix == 0 {
            continue;
        }
        t.lire(h, VTX, rd32(h, c + 8) + lot * 0x100, 0x100);
        // Boîtes où les points ne sont pas dessinés (intérieurs à l'abri de la pluie ou de la neige).
        for b in (0..rd8(h, c + 39) as u32).map(|b| 0xC28 + b * 16) {
            let (bas, haut) = (t.point(b), t.point(b + 8));
            for k in 0..32 {
                let p = t.point(VTX + k * 8);
                if (0..3).all(|j| p[j] >= bas[j] && p[j] < haut[j]) {
                    choix &= !(1 << k);
                }
            }
        }
        sommets(g, t, VTX, 0, 32, 0x5C0);
        for k in (0..32usize).filter(|k| choix >> k & 1 != 0) {
            if !visible(g, k) {
                continue;
            }
            let a = VTX + k as u32 * 8;
            let [x, y, _, w] = g.verts[k].clip;
            let ech = t.o(a + 6) + COULEURS;
            // Demi-taille en quarts de pixel, d'un pixel au moins, bornée par la commande.
            let demi = |j: usize| {
                let vs = g.vp_scale[j].abs() * 2.0;
                (taille[j] / w * vs * proj[j].abs() * t.h(ech + j as u32 * 2) as f32 / 65536.0).min(vs * maxi[j] / 65536.0).max(4.0).floor() / 4.0
            };
            let (dx, dy) = (demi(0), demi(1));
            let (cx, cy) = (x / w * g.vp_scale[0] + g.vp_trans[0], -y / w * g.vp_scale[1] + g.vp_trans[1]);
            g.prim_depth = z_ecran(g, k).max(0.0) / 1023.0;
            let p = t.couleur(0x380 + t.o(a + 7));
            g.prim = std::array::from_fn(|j| p[j] * teinte[j]);
            g.prim_lod = 0.0;
            rect(g, h, [cx - dx, cy - dy, cx + dx, cy + dy], [-0.5; 2], tex, false, 0, None);
        }
    }
}

/// Commande 0x05/0x27 : le microcode fait vivre 32 particules (âge, vitesse, renaissance) et les rend au jeu.
fn mouvoir(h: &mut Host, t: &mut Travail, c: u32) {
    let [w0, w1, points, masque] = [0, 4, 8, 12].map(|o| rd32(h, c + o));
    t.lire(h, 0xC10, masque, 8);
    let vivantes = t.m(0xC10);
    if vivantes == 0 {
        return;
    }
    let duree = (w0 & 0xFFFF) as i64;
    let mode = rd16(h, c + 22);
    let vitesse = [16, 18, 20].map(|o| rd16(h, c + o) as i16 as i64);
    t.lire(h, VTX, points, 0x100);
    let (mut finies, mut age) = (0u32, 0u32);
    // Hasard du microcode : l'horloge du RDP, remplacée par celle du jeu (résultat reproductible).
    let mut horloge = h.now() as u32;
    for i in (0..32).filter(|i| vivantes >> i & 1 != 0) {
        let (p, l) = (VTX + i * 8, 0xB00 + i * 8);
        if mode & 0x2000 == 0 {
            let a = (t.s(l) as i64 + (t.s(l + 2) as i64 * duree >> 12)) as i16;
            age = if a < 0x1000 { a as u16 as u32 } else { 0 };
            t.ph(l, age);
            if a >= 0x1000 {
                if mode & 0x4000 == 0 {
                    finies |= 1 << i;
                    continue;
                }
                horloge = horloge.wrapping_mul(0x0019_660D).wrapping_add(0x3C6E_F35F);
                let r = horloge >> 8;
                for (j, v) in [r, r >> 3, r >> 9, t.h(p + 6)].into_iter().enumerate() {
                    let j = j as u32 * 2;
                    t.ph(p + j, (v & t.h(0xC18 + j)).wrapping_add(t.h(0xC20 + j)));
                }
                age = (t.s(l + 2) as i64 * duree >> 12) as u16 as u32;
                t.ph(l, age);
            }
            age >>= 4;
            if mode & 0x40 != 0 {
                t.pose(p + 6, [(age & 0xFC) as u8]);
            }
            if mode & 0x20 != 0 {
                t.pose(p + 7, [(age & 0xFC) as u8]);
            }
        }
        // Deux vitesses propres en plus : par particule, selon l'âge, ou par numéro.
        let table = |base: u32, num: bool, vie: bool, o: u32| base + if num { i * 8 } else if vie { age & 0xF8 } else { t.o(l + o) * 8 };
        let u = (mode & 0x380 != 0).then(|| t.point(table(0x380, mode & 0x200 != 0, mode & 0x80 != 0, 4)));
        let v = (mode & 0x1C00 != 0).then(|| t.point(table(COULEURS, mode & 0x1000 != 0, mode & 0x400 != 0, 5)));
        for j in 0..3usize {
            let o = j as u32 * 2;
            let somme = vitesse[j] + u.map_or(0, |u| u[j] as i64) + v.map_or(0, |v| v[j] as i64);
            let mut x = (t.s(p + o) as i64 + (somme * duree >> 12)) as i16;
            if mode & 8 != 0 {
                let (bas, long) = (t.s(0xC00 + o) as i16, t.s(0xC08 + o) as i16);
                if x < bas {
                    x = x.wrapping_add(long);
                }
                if x >= bas.wrapping_add(long) {
                    x = x.wrapping_sub(long);
                }
            }
            t.ph(p + o, x as u32);
        }
    }
    t.ecrire(h, VTX, points, 0x100);
    if mode & 4 == 0 {
        t.pm(0xC10, vivantes & !finies);
        t.ecrire(h, 0xC10, masque, 8);
        t.ecrire(h, 0xB00, w1 >> 8, 0x100);
    }
}

/// Commande 0x05/0x0F : réglages du terrain, complets la première fois (64 octets), puis par niveau de détail (16).
/// Rend la taille des données qui suivent la commande.
fn regler_terrain(h: &Host, t: &mut Travail, c: u32) -> u32 {
    let oct = |o: u32| rd8(h, c + o) as u32;
    let signe = |o: u32| oct(o) as i8 as i32 as u32;
    let demi = |o: u32| oct(o) << 8 | oct(o + 1);
    let mot = |o: u32| rd32(h, c + o);
    if t.o(TERRAIN) != 0 {
        t.ph(0xDB8, 0);
        t.pm(0x100, 0);
        t.ph(0xDBC, demi(2));
        let (pas, pas2) = (signe(1), signe(4));
        for (a, v) in [(0xDC0, pas << 24 | 0xFFFF), (0xDC4, pas * 2), (0xDC8, pas << 24), (0xDCC, pas2)] {
            t.pm(a, v);
        }
        t.ph(0xDD6, pas2 * 2);
        for (a, o) in [(0xDE2, 8), (0xDF2, 10), (0xE02, 12), (0xE12, 14), (0xE26, 5)] {
            t.ph(a, demi(o));
            t.ph(a + 8, demi(o));
        }
        return 8;
    }
    for (a, o) in [(0xDD0, 8), (0xDD4, 10), (0xDE0, 0x10), (0xDF0, 0x12), (0xE00, 0x14), (0xE10, 0x16), (0xDE4, 0x18), (0xDF4, 0x1A), (0xE04, 0x1C), (0xE14, 0x1E), (0xDE6, 0x20), (0xDF6, 0x22), (0xE06, 0x24), (0xE16, 0x26)] {
        t.ph(a, demi(o));
        t.ph(a + 8, demi(o));
    }
    for (a, v) in [(0xDDE, 0x100), (0xDD2, demi(0x38)), (0xDDA, demi(0x3A)), (0xE24, demi(0x3C)), (0xE2C, demi(0x3E)), (0xE20, demi(2)), (0xE28, demi(2) + 0xFF & 0xFF00), (0xE22, demi(0x34)), (0xE2A, signe(0x2F))] {
        t.ph(a, v);
    }
    for (a, v) in [(0xE40, mot(0x28)), (0xE48, mot(0x2C)), (0xE30, 0x7FFF_7FFF), (0xE34, mot(0x30))] {
        t.pm(a, v);
        t.pm(a + if a < 0xE40 { 8 } else { 4 }, v);
    }
    t.pm(0xF8, mot(12));
    t.pose(0xFC, [oct(1) as u8, oct(0x2B) as u8]);
    t.lire(h, 0xC68, mot(4) >> 8, 0xF0);
    t.pose(TERRAIN, [0xFF]);
    for k in 0..29 {
        t.ph(0xD58 + k * 2, 0x600 + k * 40);
    }
    56
}

/// Commandes 0x05/0x09 et 0x0C : deux rangées de sommets du terrain. La seconde couche de données (0x78 plus loin) se
/// fond dans la première avec la distance ; vagues et écume pour 0x0C. Le parcours des carreaux suit (`parcourir`).
fn terrain(g: &mut Gfx, h: &Host, t: &mut Travail, c: u32, mer: bool) {
    let (w0, w1) = (rd32(h, c), rd32(h, c + 4));
    for k in 0..6 {
        t.pm(0xDA0 + k * 4, rd32(h, c + k * 4));
    }
    if mer {
        t.lire(h, 0x380, t.m(0xF8), 0x200);
    }
    let table = w0 & 0xFFF;
    let rangs = [table, table + 8].map(|a| t.h(a));
    for k in 0..1 + (w0 >> 15 & 1) {
        let src = t.m(0xDB0 + k * 4) & 0xFF_FFFF;
        t.lire(h, rangs[0] + k * 0x78, src, 0x28);
        t.lire(h, rangs[1] + k * 0x78, src.wrapping_add(t.s(0xDBC) as u32), 0x28);
    }
    let bords = [[0x20, 0x22], [0x24, 0x26]].map(|b| b.map(|o| t.h(table + o)));
    let pas = t.s(0xDC0);
    let depart = [w1.wrapping_add(pas as u32), w1];
    let (brume1, brume2) = (t.couleur(0xE40), t.couleur(0xE48));
    // Valeur 16.16 dont l'entier et la fraction sont dans deux tables.
    let fixe = |ent: u32, frac: u32| t.s(ent) as f32 + t.h(frac) as f32 / 65536.0;
    let mut sorties: Vec<(u32, [f32; 4])> = Vec::new();
    let mut points: Vec<(u32, [i32; 3])> = Vec::new();
    for s in (t.o(0xDB0)..=t.o(0xDB4)).step_by(4) {
        for r in 0..2usize {
            let (q, rang) = (r as u32 * 8, rangs[r]);
            let x = (depart[r] >> 24) as i8 as i32 + (s as i32 - t.o(0xDB0) as i32) / 4 * (pas >> 8);
            let z = (depart[r] >> 8) as i8 as i32;
            // Distance au carré depuis la caméra, dont dépendent tous les mélanges.
            let d2 = (x as f32 - t.h(0xDD0 + q) as f32 / 65536.0).powi(2) + (z as f32 - t.h(0xDD4 + q) as f32 / 65536.0).powi(2);
            let poids = |k: u32| ((fixe(0xDF0 + q + k * 2, 0xDE0 + q + k * 2) - d2) * fixe(0xE10 + q + k * 2, 0xE00 + q + k * 2)).clamp(0.0, t.h(0xE30 + q + k * 2) as f32) / 32768.0;
            let [k, l, m, n] = [0, 1, 2, 3].map(poids);
            let courbe = ((d2 * fixe(0xE2C, 0xE24)).clamp(-32768.0, 32767.0) / 32768.0).powi(2);
            let fond = t.s(0xE26) as f32;
            let brumer = |c: [f32; 4]| -> [f32; 4] { std::array::from_fn(|j| (c[j] * (2.0 - m - n) + brume1[j] * m + brume2[j] * n) / 2.0) };
            let (mut couches, mut y, mut ecume) = ([[0.0f32; 4]; 2], [0.0f32; 2], 0.0f32);
            for (couche, dec) in [0, 0x78].into_iter().enumerate() {
                let a = rang + s + dec;
                if mer {
                    let onde = t.o(0x380 + (t.o(a + 3) + t.o(0xFC + couche as u32) & 0xFF)) as i8 as i32;
                    y[0] += onde as f32 * if couche == 0 { fixe(0xE2A, 0xE22) } else { fixe(0xDDA, 0xDD2) };
                    let mut c = t.couleur(a);
                    if couche == 1 {
                        ecume = t.o(0x4FFu32.wrapping_add(onde as u32)) as f32 / 255.0;
                        c = c.map(|v| v + (1.0 - v) * ecume);
                    }
                    couches[couche] = brumer(c);
                } else {
                    // Un point sur deux va vers le milieu de ses voisins (niveau de détail suivant).
                    let e = s + dec & 4;
                    let (u, v) = (bords[r][0] + s + dec + e, bords[r][1] + s + dec - e);
                    let (c, cu, cv) = (t.couleur(a), t.couleur(u), t.couleur(v));
                    let mel: [f32; 4] = std::array::from_fn(|j| c[j] * (1.0 - l) + (cu[j] + cv[j]) / 2.0 * l);
                    couches[couche] = brumer(mel);
                    y[couche] = (mel[3] * 255.0 * 128.0 * (1.0 - courbe) + fond * courbe) / 2.0;
                }
            }
            let y = if mer {
                let h = (y[0].floor() + t.s(0xE20) as f32) * (1.0 - k) + t.s(0xE28) as f32 * k;
                (h / 2.0 * (1.0 - courbe) + fond * courbe) / 2.0
            } else {
                y[1] * (1.0 - k) + y[0] * k
            };
            points.push((VTX + r as u32 * 0x50 + s * 2, [x << 8, y as i32, z << 8]));
            let melange: [f32; 3] = std::array::from_fn(|j| couches[1][j] * (1.0 - k) + couches[0][j] * k);
            let alpha = if mer { ecume * (1.0 - l) + l } else { k * k };
            sorties.push((rang + s + 0xF0, [couches[0][0], couches[0][1], couches[0][2], k * k]));
            sorties.push((rang + s + 0x168, [melange[0], melange[1], melange[2], alpha]));
        }
    }
    for (a, c) in sorties {
        t.pose_couleur(a, c);
    }
    for (a, p) in points {
        for (j, v) in p.into_iter().enumerate() {
            t.ph(a + j as u32 * 2, v as u32);
        }
    }
    for r in 0..2 {
        let v = t.h(0xDA8 + r * 2);
        let dest = t.h(table + 0x10 + r * 8) + (v >> 5) * 5;
        sommets(g, t, VTX + r * 0x50 + (v >> 5), indice(dest), (v & 31) as usize, 0x5C0);
    }
}

/// Carreaux des deux rangées, selon deux suites de bits (bit 7 : à dessiner, bit 15 : attendre la commande suivante,
/// 0xBE, qui donne la texture de ce carreau). L'état du parcours reste en DMEM entre les commandes.
fn parcourir(g: &mut Gfx, h: &mut Host, t: &mut Travail, texture: Option<u32>, reste: &mut u32) {
    // Quatre sommets d'un carreau : numéros lus dans la table du rang courant.
    let sommet = |t: &Travail, o: u32| {
        let a = t.h(0xDA2).wrapping_add(t.h(0xDB2)).wrapping_add(o);
        (t.s(a) + t.o(0xDA1) as i8 as i32) as u32
    };
    let carreau = |g: &mut Gfx, h: &mut Host, t: &mut Travail, reste: &mut u32| {
        for o in [0x12, 0x1A] {
            let n = [0, 2, 4].map(|k| sommet(t, o + k));
            let s = n.map(|n| indice(t.h(0xD58u32.wrapping_add(n))));
            let couche = t.s(0xDB8);
            let ad = n.map(|n| (0xB78 + couche as u32).wrapping_add(n * 2));
            let mut couleurs = ad.map(|a| t.couleur(a));
            let somme: u32 = ad.iter().map(|a| t.o(a + 3)).sum();
            // Recouvrement : rien si la couche est transparente ici, 0x10 pour un mélange, 0x20 pour elle seule.
            if couche == 0 {
                t.pm(0x100, 0);
            } else {
                let mut mode = if somme == 0 { 0 } else { 0x10 };
                if couche < 0 && somme != 0 {
                    mode = 0;
                    if somme == 3 * 255 {
                        let al = ad.map(|a| t.o(a.wrapping_sub(0x78) + 3));
                        mode = if al.iter().sum::<u32>() == 0 { 0x20 } else { 0x10 };
                        for k in 0..if mode == 0x10 { 3 } else { 1 } {
                            couleurs[k][3] = al[k] as f32 / 255.0;
                        }
                    }
                }
                t.pose(0x103, [mode]);
            }
            for (s, c) in s.into_iter().zip(couleurs) {
                if let Some(v) = g.verts.get_mut(s) {
                    v.color = c;
                }
            }
            purger(g, h, t, true, reste);
            triangle_f5(g, h, s);
        }
    };
    let mut rang = match texture {
        Some(st) => {
            let (s, v) = (texels(g, (st >> 16) as i16 as f32), texels(g, st as i16 as f32));
            for (o, st) in [(0x12, [0.0, v]), (0x14, [s, 0.0]), (0x16, [0.0, 0.0]), (0x1C, [s, v])] {
                let i = indice(t.h(0xD58u32.wrapping_add(sommet(t, o))));
                if let Some(p) = g.verts.get_mut(i) {
                    p.st = st;
                }
            }
            carreau(g, h, t, reste);
            // Reprise après le carreau : rang suivant, ou carreau suivant.
            t.h(0xDB2) == 0
        }
        None => {
            t.ph(0xDB2, 0xFFF0);
            false
        }
    };
    loop {
        if rang {
            let (pas, suite) = (t.o(0xDA5), t.o(0xDAD) | t.o(0xDAF));
            t.pose(0xDA1, [(t.o(0xDA1) + pas) as u8]);
            if suite == 0 {
                return;
            }
            t.ph(0xDB2, 0xFFF0);
            rang = false;
        } else if texture.is_some() || t.h(0xDB2) == 0 {
            t.ph(0xDB2, 0);
        }
        let a = if t.h(0xDB2) == 0 { 0xDAE } else { 0xDAC };
        let bits = t.h(a);
        t.ph(a, bits << 1);
        if bits & 0x80 != 0 {
            if bits & 0x8000 != 0 {
                return;
            }
            carreau(g, h, t, reste);
        }
        if t.h(0xDB2) == 0 {
            rang = true;
        } else {
            t.ph(0xDB2, 0);
        }
    }
}


// ---------------------------------------------------------------- Boss Game Studios

/// Deux listes par tâche : la principale (dessin et son) et la secondaire (calcul des sommets de l'image suivante),
/// lancée quand le processeur lève le signal 0. Le vrai RSP peut l'intercaler entre deux objets de la première ; ici
/// elle vient toujours après.
#[derive(Default)]
pub(super) struct Boss {
    pc: [u32; 2],
    /// Signal 0 vu : la liste secondaire peut commencer.
    demande: bool,
    fini: [bool; 2],
}

const SIG0: u32 = 0x80;

// La DMEM garde son contenu entre les commandes (matrices, sommets, son) : même disposition que le microcode.
fn d32(h: &Host, a: u32) -> u32 {
    h.mem.spmem[(a as usize & 0xFFF) >> 2]
}
fn d16(h: &Host, a: u32) -> i32 {
    (d32(h, a) >> (16 - 8 * (a & 2))) as i16 as i32
}
fn d8(h: &Host, a: u32) -> u8 {
    (d32(h, a) >> (24 - 8 * (a & 3))) as u8
}
fn e32(h: &mut Host, a: u32, v: u32) {
    h.mem.spmem[(a as usize & 0xFFF) >> 2] = v;
}
fn e16(h: &mut Host, a: u32, v: i32) {
    let s = 16 - 8 * (a & 2);
    e32(h, a, d32(h, a) & !(0xFFFF << s) | (v as u32 & 0xFFFF) << s);
}
fn e8(h: &mut Host, a: u32, v: u8) {
    let s = 24 - 8 * (a & 3);
    e32(h, a, d32(h, a) & !(0xFF << s) | (v as u32) << s);
}
/// Transfert du microcode entre RDRAM et DMEM (`n` octets, arrondi à 8 par le matériel).
fn dma(h: &mut Host, dmem: u32, dram: u32, n: u32, lire: bool) {
    h.rsp.mem_addr = dmem & 0xFF8;
    h.rsp.dram_addr = dram & 0xFF_FFF8;
    crate::rsp::dma(h, n - 1, lire);
}
fn s16(v: i64) -> i32 {
    v.clamp(-0x8000, 0x7FFF) as i32
}
fn s32(v: i64) -> i64 {
    v.clamp(i32::MIN as i64, i32::MAX as i64)
}
/// Matrice s15.16 de la DMEM.
fn mat(h: &Host, a: u32) -> [[i64; 4]; 4] {
    std::array::from_fn(|i| std::array::from_fn(|j| {
        let o = a + (i * 4 + j) as u32 * 2;
        (d16(h, o) << 16 | d16(h, o + 32) & 0xFFFF) as i64
    }))
}
fn mat_ecrire(h: &mut Host, a: u32, m: &[[i64; 4]; 4]) {
    for (k, &v) in m.iter().flatten().enumerate() {
        let o = a + k as u32 * 2;
        e16(h, o, (v >> 16) as i32);
        e16(h, o + 32, v as i32);
    }
}

/// Début de tâche : la DMEM reçoit les données du microcode.
pub(super) fn boss(g: &mut Gfx, h: &mut Host) {
    let (data, n) = (d32(h, 0xFD8), d32(h, 0xFDC).clamp(1, 0xFC0));
    g.boss = Boss { pc: [d32(h, 0xFF0), d32(h, 0xFF8)], ..Default::default() };
    dma(h, 0, data, n, true);
    g.seg = [0; 16];
    g.geom = geom_bits(Ucode::F3d).smooth | geom_bits(Ucode::F3d).shade;
    g.meme_etat = false;
    h.rsp.status = h.rsp.status & !0x300 | 0x800;
    boss_suite(g, h);
}

/// Avance jusqu'à la fin de la tâche ou jusqu'à la prochaine attente (`g.attente`).
pub(super) fn boss_suite(g: &mut Gfx, h: &mut Host) {
    for k in 0..2 {
        if k == 1 && !g.boss.demande {
            if h.rsp.status & SIG0 == 0 {
                g.attente = Some(Attente::Secondaire);
                return;
            }
            h.rsp.status &= !SIG0;
            g.boss.demande = true;
        }
        if !g.boss.fini[k] && !boss_liste(g, h, k) {
            g.attente = Some(Attente::Signal);
            return;
        }
    }
}

/// Exécute une des deux listes ; `false` si elle s'arrête pour attendre le processeur.
fn boss_liste(g: &mut Gfx, h: &mut Host, k: usize) -> bool {
    // shortcut: garde contre une liste abîmée, à relever si un jeu envoie plus de 300 000 commandes.
    for _ in 0..300_000 {
        let a = g.boss.pc[k];
        let (w0, w1) = (rd32(h, a), rd32(h, a + 4));
        g.boss.pc[k] = a + 8;
        if trace_dl() == Some(h.frame as u64) {
            eprintln!("[boss] liste {k} {a:08x} {w0:08x} {w1:08x}");
        }
        match w0 >> 24 {
            0x02 | 0x1A => {
                g.boss.fini[k] = true;
                return true;
            }
            0x12 => return false,
            0x04 => dma(h, w0, w1, (w0 >> 12 & 0x7FF) + 1, w0 & 0x80_0000 == 0),
            0x06 => e32(h, w0, w1),
            0x08 => {
                let m = mat(h, w1);
                let t = std::array::from_fn(|i| std::array::from_fn(|j| if i < 3 && j < 3 { m[j][i] } else { m[i][j] }));
                mat_ecrire(h, w1, &t);
            }
            0x0A => {
                let (a, b) = (mat(h, w0), mat(h, w1 >> 16));
                let m = std::array::from_fn(|i| std::array::from_fn(|j| s32((0..4).map(|k| a[i][k] * b[k][j] >> 16).sum())));
                mat_ecrire(h, w1, &m);
            }
            0x0C => boss_sommets(h, w0, w1),
            0x0E => boss_rdp(g, h, w1),
            0x10 => boss_objets(g, h, w0, w1),
            0x14 | 0x16 => boss_lumiere(h, w0, w1),
            0x18 => boss_directions(h, w0, w1),
            0x1C => boss_melange(h, w0, w1),
            0x1E => (0xC20..0xE20).step_by(4).for_each(|a| e32(h, a, 0)),
            0x22 => {
                dma(h, 0x630, w0, 0x80, true);
                dma(h, 0, w1, 8, true);
                e32(h, 8, w1);
            }
            0x24 => boss_adpcm(h, w0, w1),
            0x26 => {
                let v = d32(h, w0);
                e32(h, 0, v);
                dma(h, 0, w1, 8, false);
            }
            op => {
                if h.cfg.log && op != 0 {
                    eprintln!("[gfx] commande {op:02x} inconnue (Boss)");
                }
            }
        }
    }
    eprintln!("[gfx] liste d'affichage sans fin ({:08x})", g.boss.pc[k]);
    g.boss.fini[k] = true;
    true
}

/// Projection de sommets (x, y, z sur 16 bits) : 16 octets chacun {x, y écran, 1/w, x, y, codes de découpe,
/// brouillard, w}.
fn boss_sommets(h: &mut Host, w0: u32, w1: u32) {
    let m = mat(h, w0);
    let vs = [d16(h, 0), d16(h, 2)].map(|v| v as i64);
    let vt = [d16(h, 8), d16(h, 10)].map(|v| v as i64);
    let (fm, fo, f) = (d16(h, 6) as i64 & 0xFFFF, d16(h, 14) as i64, d16(h, 0x12) as i64 & 0xFFFF);
    for k in 0..(w1 >> 24) + 1 {
        let (p, d) = ((w1 >> 12) + k * 6, w1 + k * 16);
        let v = [0, 2, 4].map(|o| d16(h, p + o) as i64);
        let c: [i64; 4] = std::array::from_fn(|j| s32(v[0] * m[0][j] + v[1] * m[1][j] + v[2] * m[2][j] + m[3][j]));
        let w = c[3];
        let z = w * f >> 16;
        let inv = if z == 0 { 0x7FFF_FFFF } else if z > 0 { 0x7FFF_FFFF / z } else { !(0x7FFF_FFFF / -z) };
        // `f` est la plus petite valeur de 1/w gardée : au-delà (derrière la caméra), la projection est bornée.
        let borne = if inv < 0 { 0x7FFF_0000 | inv & 0xFFFF } else { inv };
        for i in 0..2 {
            let q = s32(c[i] * borne >> 16);
            e16(h, d + i as u32 * 2, s16(vt[i] + (q * (vs[i] * 2 * f) >> 32)));
            e16(h, d + 8 + i as u32 * 2, (c[i] >> 16) as i32);
        }
        e32(h, d + 4, inv as u32);
        let mut code = 0;
        for (i, &x) in c[..3].iter().enumerate() {
            let (haut, bas) = if (x ^ w) < 0 { (w < 0, x + w <= 0) } else { (x - w >= 0, w < 0) };
            code |= (haut as u8) << (i + 4) | (bas as u8) << i;
        }
        e8(h, d + 12, code);
        let b = s16(fo + ((w >> 16) * fm >> 16));
        let b = d8(h, 0x7B0u32.wrapping_add(b as u32));
        e8(h, d + 13, b);
        e16(h, d + 14, (w >> 16) as i32);
    }
}

/// Commandes RDP d'une liste à part, finie par 0xDF ; les réglages « other mode » passent par des masques.
fn boss_rdp(g: &mut Gfx, h: &mut Host, mut a: u32) {
    // shortcut: 100 000 commandes au plus par liste, à relever si un jeu en envoie davantage.
    for _ in 0..100_000 {
        let (w0, w1) = (rd32(h, a), rd32(h, a + 4));
        a += 8;
        if trace_dl() == Some(h.frame as u64) {
            eprintln!("[boss] rdp {:08x} {w0:08x} {w1:08x}", a - 8);
        }
        let op = w0 >> 24;
        match op {
            0xDD => {
                e32(h, 0x8F8, w0 | 0xFF00_0000);
                e32(h, 0x8FC, w1);
            }
            0xDE => e16(h, 0xC1E, w1 as i32),
            0xDF => return,
            0xE2 | 0xE3 => {
                let o = if op == 0xE2 { 0x8F4 } else { 0x8F0 };
                let m = ((0x8000_0000u32 as i32 >> (w0 & 31)) as u32) >> (w0 >> 8 & 31);
                e32(h, o, d32(h, o) & !m | w1);
            }
            0xEF => {
                for (o, v) in [(0x8F0, w0), (0x8F4, w1)] {
                    let m = d32(h, o + 8);
                    e32(h, o, v & m | d32(h, o) & !m);
                }
            }
            0xE4 | 0xE5 => {
                (g.half1, g.half2) = (rd32(h, a + 4), rd32(h, a + 12));
                a += 16;
            }
            0xE9 => g.sync = true,
            _ => {}
        }
        match op {
            0xDD | 0xDE => {}
            0xE2 | 0xE3 | 0xEF => rdp_cmd(g, h, 0xEF, d32(h, 0x8F0), d32(h, 0x8F4)),
            _ => rdp_cmd(g, h, op, w0, w1),
        }
    }
}

/// Deux chaînes d'objets triés : {suivant et type, trois listes RDP, sommets projetés}. Type 2 : triangle, 4 : quatre
/// sommets en bande.
fn boss_objets(g: &mut Gfx, h: &mut Host, w0: u32, w1: u32) {
    for mut p in [w0, w1] {
        // shortcut: garde contre une chaîne qui boucle, à relever si un jeu trie plus de 100 000 objets.
        for _ in 0..100_000 {
            let o = p & 0xFF_FFF8;
            if o == 0 {
                break;
            }
            let n = match p & 7 {
                0 => 0,
                2 => 3,
                4 => 4,
                _ => {
                    p = rd32(h, o);
                    continue;
                }
            };
            for k in [4, 8, 12] {
                let l = rd32(h, o + k);
                if l != 0 && l != d32(h, 0xEF0 + k) {
                    e32(h, 0xEF0 + k, l);
                    boss_rdp(g, h, l);
                }
            }
            if n > 0 {
                boss_tri(g, h, o + 16, n);
            }
            p = rd32(h, o);
        }
    }
}

/// Sommets de 16 octets : x, y (13.2), couleur, s, t, 1/w.
fn boss_tri(g: &mut Gfx, h: &mut Host, a: u32, n: usize) {
    let cmd = d16(h, 0xC1E) as u32;
    let (w, hh) = (g.cimg.2.max(1) as f32, pass(g).height.max(1) as f32);
    let ks = if g.omh & 0x8_0000 == 0 { 64.0 } else { 32.0 };
    let v: [GpuVtx; 4] = std::array::from_fn(|k| {
        let p = a + (k.min(n - 1) * 16) as u32;
        let c = |o: u32| rd16(h, p + o) as i16 as f32;
        let q = 65536.0 / (rd32(h, p + 12) as i32).max(1) as f32;
        GpuVtx {
            pos: [(c(0) / 2.0 / w - 1.0) * q, (1.0 - c(2) / 2.0 / hh) * q, 0.0, q],
            color: rgba32(rd32(h, p + 4)),
            st: [c(8) / ks, c(10) / ks],
            lim: [0.0; 2],
        }
    });
    g.tex_on = cmd & 0x200 != 0;
    g.tex_niveau = (cmd >> 3 & 7) as usize;
    let st = state(g, h, false, (cmd & 7) as usize);
    g.tris += n as u64 - 2;
    if n == 4 {
        push_draw(g, st, &[v[1], v[2], v[3], v[0], v[1], v[2]]);
    } else {
        push_draw(g, st, &v[..3]);
    }
}

/// Directions des lumières (puis des deux axes de reflet) ramenées dans l'objet et normalisées.
fn boss_directions(h: &mut Host, w0: u32, w1: u32) {
    e32(h, 0x948, w1);
    let m = mat(h, w0).map(|l| l.map(|x| x as f32));
    let mut a = w1 as i32;
    while a >= 0 {
        let p = a as u32;
        let d = [16, 17, 18].map(|o| d8(h, p + o) as i8 as f32);
        let v: [f32; 3] = std::array::from_fn(|j| d[0] * m[0][j] + d[1] * m[1][j] + d[2] * m[2][j]);
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1.0);
        for k in 0..8 {
            let x = if k & 3 < 3 { (v[k as usize & 3] / l * 127.996).floor() as i8 } else { 0 };
            e8(h, p + 24 + k, x as u8);
        }
        a -= 0xFE8;
    }
}

/// Éclairage et coordonnées de reflet, par paires de normales de 3 octets.
fn boss_lumiere(h: &mut Host, w0: u32, w1: u32) {
    let lum = d32(h, 0x948);
    let pas = d8(h, 0x944) as u32;
    let paires = (w1 >> 25) + 1;
    for k in 0..paires * 2 {
        let n = [0, 1, 2].map(|o| d8(h, w0 + k * 3 + o) as i8 as i32);
        let mut c = [0, 1, 2].map(|o| d8(h, lum + o) as i32);
        let (mut a, mut st) = (lum as i32, [0i32; 2]);
        while a > 0 {
            let p = a as u32;
            let d: i32 = [0, 1, 2].iter().map(|&o| n[o as usize] * d8(h, p + 24 + o) as i8 as i32 * 2).sum();
            for (o, c) in c.iter_mut().enumerate() {
                *c = (*c + (d8(h, p + 8 + o as u32) as i32 * d.max(0) >> 15)).min(255);
            }
            st = [st[1], d.clamp(-0x8000, 0x7FFF)];
            a -= 0xFE8;
        }
        let mat = (w0 >> 12) + (k / 4) * pas + (k & 3) * 4;
        for (o, &c) in c.iter().enumerate() {
            let v = c * d8(h, mat + o as u32) as i32 / 255;
            e8(h, (w1 >> 12) + k * 4 + o as u32, v as u8);
        }
        let v = d8(h, mat + 3);
        e8(h, (w1 >> 12) + k * 4 + 3, v);
        for (o, &x) in st.iter().enumerate() {
            // Bit 24 : reflet « linéaire », arc sinus approché par un polynôme du troisième degré.
            let x = if w0 & 0x100_0000 != 0 {
                let c = x as i64 * x as i64 * 2 >> 16;
                let c = c * x as i64 * 2 >> 16;
                s16((c * (0x7FFF + 0x571D) + x as i64 * 0x3A0C) * 2 >> 16)
            } else {
                x
            };
            e16(h, w1 + k * 4 + o as u32 * 2, (x + 0x8000) * 0x400 >> 16);
        }
    }
}

/// Son : `n` échantillons lus en 0x30 au pas demandé, interpolés, ajoutés au mélange stéréo avec les deux volumes.
fn boss_melange(h: &mut Host, w0: u32, w1: u32) {
    let pas = (w0 & 0xFF_FFFF) as i64;
    let pos = (w1 & 0xFF_FFFF) as i64;
    let vol = [d16(h, 0x904), d16(h, 0x906)].map(|v| v as i64 & 0xFFFF);
    let d = d32(h, 0x10);
    for k in 0..(w1 >> 24).div_ceil(4).max(1) * 4 {
        let p = pos + k as i64 * pas;
        let a = 0x30 + (p >> 16) as u32 * 2;
        let (x, y) = (d16(h, a) as i64, d16(h, a + 2) as i64);
        let x = x + ((y - x) * (p & 0xFFFF) >> 16);
        for (c, v) in vol.iter().enumerate() {
            let o = d + k * 4 + c as u32 * 2;
            let s = s16(d16(h, o) as i64 + (v * x >> 16));
            e16(h, o, s);
        }
    }
}

/// ADPCM : blocs de 9 octets (échelle et prédicteur, puis 16 échantillons de 4 bits), sortie en 0x30.
fn boss_adpcm(h: &mut Host, w0: u32, w1: u32) {
    let n = w0 & 0xFFF;
    dma(h, 0x430, w1, n + 16, true);
    let mut a = 0x430 + (w0 >> 12 & 15);
    let mut o = 0x30;
    let mut prec = [d16(h, 0), d16(h, 2)].map(|v| v as i64);
    for _ in 0..n / 9 {
        let t = d8(h, a);
        let livre = 0x630 + (t as u32 & 15) * 32;
        let l: [[i64; 8]; 2] = std::array::from_fn(|r| std::array::from_fn(|k| d16(h, livre + (r * 16 + k * 2) as u32) as i64));
        for demi in 0..2 {
            let q: [i64; 8] = std::array::from_fn(|k| {
                let b = d8(h, a + 1 + demi * 4 + k as u32 / 2);
                (if k & 1 == 0 { b as i8 >> 4 } else { (b << 4) as i8 >> 4 }) as i64
            });
            let s: [i32; 8] = std::array::from_fn(|i| {
                let r = q[i] * 0x800 + (0..i).map(|j| l[1][i - j - 1] * q[j]).sum::<i64>();
                s16(((r << (t >> 4)) + prec[0] * l[0][i] + prec[1] * l[1][i]) >> 11)
            });
            s.iter().enumerate().for_each(|(k, &v)| e16(h, o + k as u32 * 2, v));
            prec = [s[6], s[7]].map(|v| v as i64);
            o += 16;
        }
        a += 9;
    }
    e16(h, 0, prec[0] as i32);
    e16(h, 2, prec[1] as i32);
}
