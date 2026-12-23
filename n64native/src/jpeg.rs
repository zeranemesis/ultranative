//! Tâche RSP de décodage JPEG (type 4) des Zelda : fonds précalculés d'Ocarina of Time et de Majora's Mask.
//! Même calcul que le microcode : quantification, zigzag, DCT inverse, conversion en RGBA 5551 sur place.

use crate::Host;

const ZIGZAG: [usize; 64] = [
    0, 1, 5, 6, 14, 15, 27, 28, 2, 4, 7, 13, 16, 26, 29, 42, 3, 8, 12, 17, 25, 30, 41, 43, 9, 11, 18, 24, 31, 40, 44, 53, 10, 19, 23, 32, 39, 45, 52, 54, 20, 22, 33, 38, 46, 51, 55, 60, 21, 34, 37,
    47, 50, 56, 59, 61, 35, 36, 48, 49, 57, 58, 62, 63,
];

fn idct(src: &[i16; 64]) -> [i16; 64] {
    let c = |u: usize| if u == 0 { std::f32::consts::FRAC_1_SQRT_2 } else { 1.0 };
    let cs = |x: usize, u: usize| (((2 * x + 1) * u) as f32 * std::f32::consts::PI / 16.0).cos();
    // Lignes puis colonnes (séparable).
    let mut tmp = [0f32; 64];
    for v in 0..8 {
        for x in 0..8 {
            tmp[v * 8 + x] = (0..8).map(|u| c(u) * src[v * 8 + u] as f32 * cs(x, u)).sum::<f32>() / 2.0;
        }
    }
    let mut out = [0i16; 64];
    for y in 0..8 {
        for x in 0..8 {
            out[y * 8 + x] = ((0..8).map(|v| c(v) * tmp[v * 8 + x] * cs(y, v)).sum::<f32>() / 2.0) as i16;
        }
    }
    out
}

pub fn task(h: &mut Host) {
    let data = h.mem.spmem[0xFF0 >> 2] & 0x7F_FFFF;
    let r32 = |h: &Host, a: u32| h.mem.r32(a & 0x7F_FFFC);
    let ucode_data = h.mem.spmem[0xFD8 >> 2];
    if r32(h, ucode_data + 0x20) == 0x0010_000C {
        return task_yuv(h, data, ucode_data + 0x20);
    }
    let mut addr = r32(h, data) & 0x7F_FFFF;
    let count = r32(h, data + 4);
    let mode = r32(h, data + 8);
    if mode != 0 && mode != 2 {
        return;
    }
    let mut q = [[0i16; 64]; 3];
    for (k, t) in q.iter_mut().enumerate() {
        let p = r32(h, data + 12 + 4 * k as u32) & 0x7F_FFFF;
        for (i, e) in t.iter_mut().enumerate() {
            *e = h.mem.r16(p + 2 * i as u32) as i16;
        }
    }
    let sbc = mode as usize + 4;
    for _ in 0..count.min(0x4000) {
        let mut mb = vec![0i16; sbc * 64];
        for (i, e) in mb.iter_mut().enumerate() {
            *e = h.mem.r16(addr + 2 * i as u32) as i16;
        }
        for sb in 0..sbc {
            let chroma = sbc - sb <= 2;
            let qi = if chroma { 3 - (sbc - sb) } else { 0 };
            let b = &mut mb[sb * 64..sb * 64 + 64];
            let mut z = [0i16; 64];
            for i in 0..64 {
                let v = (b[ZIGZAG[i]] as i32 * q[qi][ZIGZAG[i]] as i32).clamp(-0x8000, 0x7FFF) as i16;
                z[i] = v.wrapping_shl(4);
            }
            b.copy_from_slice(&idct(&z));
        }
        // Une ligne de 16 pixels RGBA 5551 : y (8 px) puis le bloc voisin (y + 64), u et v (u + 64) pour deux pixels.
        // Valeurs à l'échelle 16 (sortie de la DCT) : composantes sur 12 bits, centrées sur 0x800 pour la luminance.
        let line = |h: &mut Host, y: usize, u: usize, a: u32| {
            for k in (0..16).step_by(2) {
                let mut px = [0u16; 2];
                for (j, p) in px.iter_mut().enumerate() {
                    let k = k + j;
                    let fy = (if k < 8 { mb[y + k] } else { mb[y + 64 + k - 8] }) as f32 + 2048.0;
                    let (fu, fv) = (mb[u + k / 2] as f32, mb[u + 64 + k / 2] as f32);
                    let c = |x: f32| (x as i32).clamp(0, 0xFF0) as u16;
                    let (r, g, b) = (c(fy + 1.4025 * fv), c(fy - 0.3443 * fu - 0.7144 * fv), c(fy + 1.7729 * fu));
                    *p = (r << 4) & 0xF800 | (g >> 1) & 0x7C0 | (b >> 6) & 0x3E | 1;
                }
                h.mem.w32(a + 2 * k as u32, (px[0] as u32) << 16 | px[1] as u32);
            }
        };
        let mut a = addr;
        if mode == 0 {
            for i in 0..8 {
                line(h, i * 8, 128 + i * 8, a);
                a += 32;
            }
        } else {
            let (mut yo, mut uo) = (0, 256);
            for i in 0..8 {
                line(h, yo, uo, a);
                line(h, yo + 8, uo, a + 32);
                yo += if i == 3 { 64 + 16 } else { 16 };
                uo += 8;
                a += 64;
            }
        }
        addr += 2 * (sbc * 64) as u32;
    }
}

/// Autre microcode JPEG (Bottom of the 9th, Ogre Battle 64) : valeurs continues codées par différence, table de
/// quantification du microcode (`table`, rangée par colonnes) réglée par une échelle, sortie en YUV sur place.
/// D'après jpeg_decode_OB de mupen64plus-rsp-hle (GPL v2 ou ultérieure).
fn task_yuv(h: &mut Host, mut addr: u32, table: u32) {
    let count = h.mem.spmem[0xFF4 >> 2];
    let echelle = h.mem.spmem[0xFFC >> 2] as i32;
    let q: [i32; 64] = std::array::from_fn(|i| {
        let v = h.mem.r16(table + 2 * i as u32) as i32;
        match echelle {
            0 => 1,
            1.. => v.saturating_mul(echelle).min(0x7FFF),
            _ => v >> (-echelle).min(31),
        }
    });
    if h.cfg.log {
        eprintln!("[jpeg] {count} macroblocs en {addr:08x}, échelle {echelle}, image {}", h.frame);
    }
    let mut dc = [0i16; 3];
    for _ in 0..count.min(0x4000) {
        let mut mb = [0i16; 6 * 64];
        for sb in 0..6u32 {
            let lu = |i: usize| h.mem.r16(addr + (sb * 64 + i as u32) * 2) as i16;
            let k = sb.saturating_sub(3) as usize;
            dc[k] = dc[k].wrapping_add(lu(0));
            let z = std::array::from_fn(|i| {
                let t = i % 8 * 8 + i / 8;
                let v = if t == 0 { dc[k] } else { lu(ZIGZAG[t]) };
                (v as i32 * q[t]).clamp(-0x8000, 0x7FFF) as i16
            });
            mb[sb as usize * 64..][..64].copy_from_slice(&idct(&z));
        }
        // 16 lignes de 16 pixels : U Y V Y, une ligne de couleur pour deux lignes de luminance.
        for l in 0..16 {
            for m in 0..8 {
                let y = if l < 8 { 0 } else { 128 } + if m < 4 { 0 } else { 64 } + l % 8 * 8 + m % 4 * 2;
                let u = 256 + l / 2 * 8 + m;
                let px = [mb[u], mb[y], mb[u + 64], mb[y + 1]].map(|v| v.clamp(0, 255) as u8);
                h.mem.w32(addr + (l * 32 + m * 4) as u32, u32::from_be_bytes(px));
            }
        }
        addr += 6 * 64 * 2;
    }
}
