//! Tâches vidéo du RSP propres à Resident Evil 2 : décodage YCbCr des films, moyenne de deux images, agrandissement.
//! D'après re2.c de mupen64plus-rsp-hle (Gilles Siberlin, GPL v2 ou ultérieure).

use crate::Host;

/// Vrai si le microcode lancé est l'un des trois du jeu (somme de ses 256 premiers octets) : la tâche est alors faite.
pub fn task(h: &mut Host) -> bool {
    let ucode = h.mem.spmem[0xFD0 >> 2] & 0x7F_FFFF;
    let somme: u32 = (0..64).map(|k| h.mem.r32(ucode + 4 * k).to_be_bytes().iter().map(|b| *b as u32).sum::<u32>()).sum();
    let p = h.mem.spmem[0xFD8 >> 2] & 0x7F_FFFF;
    let a: [i32; 11] = std::array::from_fn(|k| h.mem.r32(p + 4 * k as u32) as i32);
    match somme {
        0x3B44 => film(h, a),
        0x3D84 => moyenne(h, a),
        0x450F => agrandir(h, a),
        _ => return false,
    }
    true
}

/// Image d'un film, YCbCr 4:2:0 vers 32 bits : luminance, Cb, Cr, destination, largeur, hauteur, …, pas de deux lignes.
fn film(h: &mut Host, a: [i32; 11]) {
    let [mut y, mut cb, mut cr, mut dst, w, hh] = [0, 1, 2, 3, 4, 5].map(|k| a[k] as u32);
    let (w, pas) = (w.min(1024), (a[9] >> 1) as u32);
    for _ in 0..hh.min(1024).div_ceil(2) {
        for j in (0..w).step_by(2) {
            let (b, r) = (h.mem.r8(cb) as f32 - 128.0, h.mem.r8(cr) as f32 - 128.0);
            (cb, cr) = (cb + 1, cr + 1);
            for l in 0..2 {
                for c in 0..2 {
                    let y = h.mem.r8(y + l * w + j + c) as f32 * 0.582_199_1;
                    let px = [y + 0.701_004 * r, y - 0.357_070_92 * r - 0.172_073_36 * b, y + 0.886_001_6 * b, 0.0].map(|v| v as u8);
                    h.mem.w32(dst + l * pas + (j + c) * 4, u32::from_be_bytes(px));
                }
            }
        }
        (y, dst) = (y + 2 * w, dst + 2 * pas);
    }
}

/// Image intercalée entre deux images d'un film : moyenne de la source et de la destination, rendue dans celle-ci.
fn moyenne(h: &mut Host, a: [i32; 11]) {
    let (w, lignes, pas) = ((a[2] >> 1) as u32, (a[4] << 1) as u32, (a[7] >> 1) as u32);
    for i in 0..lignes.min(2048) {
        for j in (0..w.min(4096)).step_by(4) {
            let (s, d) = (a[0] as u32 + i * pas + j, a[1] as u32 + i * pas + j);
            // Moyenne octet par octet, sans retenue de l'un à l'autre.
            let (p, q) = (h.mem.r32(s) & 0xFFFF_FF00, h.mem.r32(d) & 0xFFFF_FF00);
            h.mem.w32(d, (p & q) + (((p ^ q) & 0xFEFE_FE00) >> 1));
        }
    }
}

/// Décor de 320 points de large, trois octets par point, mis à l'échelle en RGBA 5551 par interpolation.
fn agrandir(h: &mut Host, a: [i32; 11]) {
    let src = (a[0] as u32).wrapping_add(((a[9] >> 16) * 960) as u32);
    let [dst, w, hh, rx, ry] = [1, 2, 3, 4, 5].map(|k| a[k] as u32);
    let w = w.min(1024);
    for i in 0..hh.min(1024) {
        let y = i as u64 * ry as u64;
        let (ligne, fy) = (src.wrapping_add((y >> 16) as u32 * 960), y & 0xFFFF);
        let point = |j: u32| {
            let x = j as u64 * rx as u64;
            let (p, fx) = (ligne.wrapping_add((x >> 16) as u32 * 3), x & 0xFFFF);
            let c = |k: u32| {
                let [a, b, c, d] = [0, 3, 960, 963].map(|o| h.mem.r8(p + o + k) as u64);
                ((a * (65536 - fx) * (65536 - fy) + b * fx * (65536 - fy) + c * (65536 - fx) * fy + d * fx * fy) >> 35) as u32
            };
            c(2) << 11 | c(1) << 6 | c(0) << 1 | 1
        };
        // Les points d'une ligne d'abord : la destination se range par mots de deux points.
        let points: Vec<u32> = (0..w).map(point).collect();
        for (j, v) in points.into_iter().enumerate() {
            let o = dst + (i * w + j as u32) * 2;
            let s = 16 - 8 * (o & 2);
            let mot = h.mem.r32(o & !3);
            h.mem.w32(o & !3, mot & !(0xFFFF << s) | v << s);
        }
    }
}
