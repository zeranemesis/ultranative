//! Tâches audio du RSP traitées en natif : listes de commandes des microcodes ABI1 (« audio »), naudio
//! et nead (Zelda, Mario Kart, Star Fox…). Portage des fonctions de mupen64plus-rsp-hle (GPL-2 ou plus).
//!
//! Disposition mémoire : comme la RDRAM du moteur, le tampon de travail garde l'ordre des mots de l'hôte ;
//! l'octet N64 `a` est à `a ^ 3`, le demi-mot N64 `a` à `a ^ 2`.

use crate::*;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Abi {
    Audio,
    AudioGe,
    Naudio,
    NaudioDk,
    NaudioMp3,
    NeadMk,
    NeadSf,
    NeadSfj,
    NeadFz,
    NeadWrjb,
    NeadOot,
    NeadMm,
    NeadMmb,
}

pub struct Audio {
    buf: Box<[u8; 0x1000]>,
    abi: Option<(u32, Option<Abi>)>,
    segments: [u32; 16],
    a_in: u16,
    a_out: u16,
    count: u16,
    dry_right: u16,
    wet_left: u16,
    wet_right: u16,
    dry: i16,
    wet: i16,
    vol: [i16; 2],
    target: [i16; 2],
    rate: [i32; 2],
    lp: u32,
    /// Livres de coefficients ADPCM : 16 prédicteurs de 16 valeurs (un code peut viser n'importe lequel).
    table: [i16; 256],
    env_values: [u16; 3],
    env_steps: [u16; 3],
    filter_count: u16,
    filter_lut: [u32; 2],
    pub tasks: u64,
}

impl Default for Audio {
    fn default() -> Self {
        Audio {
            buf: Box::new([0; 0x1000]),
            abi: None,
            segments: [0; 16],
            a_in: 0,
            a_out: 0,
            count: 0,
            dry_right: 0,
            wet_left: 0,
            wet_right: 0,
            dry: 0,
            wet: 0,
            vol: [0; 2],
            target: [0; 2],
            rate: [0; 2],
            lp: 0,
            table: [0; 256],
            env_values: [0; 3],
            env_steps: [0; 3],
            filter_count: 0,
            filter_lut: [0; 2],
            tasks: 0,
        }
    }
}

impl Audio {
    /// Ce que le RSP garde d'une tâche de son à l'autre ; le microcode, lui, est reconnu à nouveau.
    pub fn etat(&mut self, f: &mut crate::etat::Flux) {
        crate::champs!(f, self.segments, self.a_in, self.a_out, self.count, self.dry_right, self.wet_left, self.wet_right, self.dry, self.wet, self.vol, self.target, self.rate, self.lp, self.table, self.env_values, self.env_steps, self.filter_count, self.filter_lut, self.tasks);
        f.octets(&mut self.buf[..]);
        if f.lire {
            self.abi = None;
        }
    }
}

include!("audio_lut.rs");

fn clamp16(x: i32) -> i16 {
    x.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

fn vmulf(x: i16, y: i16) -> i32 {
    (x as i32 * y as i32 + 0x4000) >> 15
}

fn rdot(n: usize, x: &[i16], y: &[i16]) -> i32 {
    (0..n).map(|k| x[k] as i32 * y[n - 1 - k] as i32).sum()
}

/// Accès au tampon et à la RDRAM, en adresses N64.
struct M<'a> {
    b: &'a mut [u8; 0x1000],
    d: &'a mut [u8],
    /// Copies faites vers la RDRAM : adresse, longueur.
    ecrits: Vec<(u32, u16)>,
}

impl M<'_> {
    fn u8(&self, a: u16) -> u8 {
        self.b[((a ^ 3) & 0xFFF) as usize]
    }
    fn set_u8(&mut self, a: u16, v: u8) {
        self.b[((a ^ 3) & 0xFFF) as usize] = v;
    }
    fn s16(&self, a: u16) -> i16 {
        let i = ((a ^ 2) & 0xFFE) as usize;
        i16::from_le_bytes([self.b[i], self.b[i + 1]])
    }
    fn set_s16(&mut self, a: u16, v: i16) {
        let i = ((a ^ 2) & 0xFFE) as usize;
        self.b[i..i + 2].copy_from_slice(&v.to_le_bytes());
    }
    /// k-ième échantillon d'un tampon commençant en `p`.
    fn smp(&self, p: u16, k: usize) -> i16 {
        self.s16(p.wrapping_add(2 * k as u16))
    }
    fn set_smp(&mut self, p: u16, k: usize, v: i16) {
        self.set_s16(p.wrapping_add(2 * k as u16), v)
    }
    fn mix(&mut self, p: u16, k: usize, src: i16, gain: i16) {
        let v = self.smp(p, k);
        self.set_smp(p, k, clamp16(v as i32 + ((src as i32 * gain as i32) >> 15)));
    }
    fn di(&self, a: u32) -> usize {
        (a as usize) % self.d.len()
    }
    fn d16(&self, a: u32) -> i16 {
        let i = self.di(a ^ 2) & !1;
        i16::from_le_bytes([self.d[i], self.d[i + 1]])
    }
    fn set_d16(&mut self, a: u32, v: i16) {
        let i = self.di(a ^ 2) & !1;
        self.d[i..i + 2].copy_from_slice(&v.to_le_bytes());
    }
    fn d32(&self, a: u32) -> i32 {
        ((self.d16(a) as u16 as u32) << 16 | self.d16(a + 2) as u16 as u32) as i32
    }
    fn set_d32(&mut self, a: u32, v: i32) {
        self.set_d16(a, (v >> 16) as i16);
        self.set_d16(a + 2, v as i16);
    }
    /// Même zone dans le tampon et en RDRAM (mots alignés, même ordre des octets), si aucune ne fait le tour.
    fn blocs(&self, dmem: u16, addr: u32, count: u16) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
        let (b, d, n) = ((dmem & 0xFFF) as usize, self.di(addr), count as usize);
        (b + n <= self.b.len() && d + n <= self.d.len()).then_some((b..b + n, d..d + n))
    }
    /// Copie DMA du RSP (alignements imposés comme sur la console).
    fn load(&mut self, dmem: u16, addr: u32, count: u16) {
        let (dmem, addr, count) = (dmem & !3, addr & !7, (count + 7) & !7);
        if let Some((b, d)) = self.blocs(dmem, addr, count) {
            self.b[b].copy_from_slice(&self.d[d]);
            return;
        }
        for k in 0..count as u32 {
            let v = self.d[self.di((addr + k) ^ 3)];
            self.set_u8(dmem.wrapping_add(k as u16), v);
        }
    }
    fn save(&mut self, dmem: u16, addr: u32, count: u16) {
        let (dmem, addr, count) = (dmem & !3, addr & !7, (count + 7) & !7);
        if let Some((b, d)) = self.blocs(dmem, addr, count) {
            self.d[d].copy_from_slice(&self.b[b]);
            self.ecrits.push((addr, count));
            return;
        }
        for k in 0..count as u32 {
            let v = self.u8(dmem.wrapping_add(k as u16));
            let i = self.di((addr + k) ^ 3);
            self.d[i] = v;
        }
    }
    fn clear(&mut self, dmem: u16, count: u16) {
        let b = (dmem & 0xFFF) as usize;
        if (dmem | count) & 3 == 0 && b + count as usize <= self.b.len() {
            return self.b[b..b + count as usize].fill(0);
        }
        for k in 0..count {
            self.set_u8(dmem.wrapping_add(k), 0);
        }
    }
    fn mov(&mut self, o: u16, i: u16, count: u16) {
        for k in 0..count {
            let v = self.u8(i.wrapping_add(k));
            self.set_u8(o.wrapping_add(k), v);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Ramp {
    value: i64,
    step: i64,
    target: i64,
}

fn ramp_step(r: &mut Ramp) -> i16 {
    r.value += r.step;
    let reached = if r.step <= 0 { r.value <= r.target } else { r.value >= r.target };
    if reached {
        r.value = r.target;
        r.step = 0;
    }
    (r.value >> 16) as i16
}

#[allow(clippy::too_many_arguments)]
fn envmix_out(m: &mut M, n: usize, bufs: [u16; 4], k: usize, src: i16, l: i16, r: i16, dry: i16, wet: i16) {
    let g = [
        clamp16((l as i32 * dry as i32 + 0x4000) >> 15),
        clamp16((r as i32 * dry as i32 + 0x4000) >> 15),
        clamp16((l as i32 * wet as i32 + 0x4000) >> 15),
        clamp16((r as i32 * wet as i32 + 0x4000) >> 15),
    ];
    for i in 0..n {
        m.mix(bufs[i], k, src, g[i]);
    }
}

/// État d'enveloppe gardé par le jeu en RDRAM entre deux tâches (80 octets ; le jeu ne le lit pas).
struct EnvState {
    wet: i16,
    dry: i16,
    target: [i32; 2],
    rate: [i32; 2],
    seq: [i32; 2],
    value: [i32; 2],
}

fn env_load(m: &M, a: u32) -> EnvState {
    EnvState {
        wet: m.d16(a),
        dry: m.d16(a + 2),
        target: [m.d32(a + 8), m.d32(a + 12)],
        rate: [m.d32(a + 16), m.d32(a + 20)],
        seq: [m.d32(a + 24), m.d32(a + 28)],
        value: [m.d32(a + 32), m.d32(a + 36)],
    }
}

fn env_save(m: &mut M, a: u32, s: &EnvState) {
    m.set_d16(a, s.wet);
    m.set_d16(a + 2, s.dry);
    for i in 0..2 {
        let o = 4 * i as u32;
        m.set_d32(a + 8 + o, s.target[i]);
        m.set_d32(a + 16 + o, s.rate[i]);
        m.set_d32(a + 24 + o, s.seq[i]);
        m.set_d32(a + 32 + o, s.value[i]);
    }
}

impl Audio {
    fn envmix_exp(&self, m: &mut M, init: bool, aux: bool, bufs: [u16; 4], dmemi: u16, count: u16, address: u32) {
        let n = if aux { 4 } else { 2 };
        let mut ramps = [Ramp::default(); 2];
        let (mut exp_seq, exp_rates, dry, wet);
        if init {
            for i in 0..2 {
                ramps[i].value = (self.vol[i] as i64) << 16;
                ramps[i].target = (self.target[i] as i64) << 16;
            }
            exp_rates = self.rate;
            exp_seq = [self.vol[0] as i32 * self.rate[0], self.vol[1] as i32 * self.rate[1]];
            dry = self.dry;
            wet = self.wet;
        } else {
            let s = env_load(m, address);
            wet = s.wet;
            dry = s.dry;
            for i in 0..2 {
                ramps[i].target = s.target[i] as i64;
                ramps[i].value = s.value[i] as i64;
            }
            exp_rates = s.rate;
            exp_seq = s.seq;
        }
        for r in &mut ramps {
            r.step = r.target - r.value;
        }
        let mut ptr = 0usize;
        let mut y = 0;
        while y < count {
            for i in 0..2 {
                if ramps[i].step != 0 {
                    exp_seq[i] = ((exp_seq[i] as i64 * exp_rates[i] as i64) >> 16) as i32;
                    ramps[i].step = (exp_seq[i] as i64 - ramps[i].value) >> 3;
                }
            }
            for _ in 0..8 {
                let l = ramp_step(&mut ramps[0]);
                let r = ramp_step(&mut ramps[1]);
                let src = m.smp(dmemi, ptr);
                envmix_out(m, n, bufs, ptr, src, l, r, dry, wet);
                ptr += 1;
            }
            y += 16;
        }
        let s = EnvState {
            wet,
            dry,
            target: [ramps[0].target as i32, ramps[1].target as i32],
            rate: exp_rates,
            seq: exp_seq,
            value: [ramps[0].value as i32, ramps[1].value as i32],
        };
        env_save(m, address, &s);
    }

    /// Enveloppe linéaire (GoldenEye, Blast Corps, Diddy Kong Racing ; naudio avec ses quatre sorties).
    fn envmix_lin(&self, m: &mut M, init: bool, n: usize, bufs: [u16; 4], dmemi: u16, count: u16, address: u32) {
        let mut ramps = [Ramp::default(); 2];
        let (dry, wet);
        if init {
            for i in 0..2 {
                ramps[i].value = (self.vol[i] as i64) << 16;
                ramps[i].target = (self.target[i] as i64) << 16;
                ramps[i].step = (self.rate[i] / 8) as i64;
            }
            dry = self.dry;
            wet = self.wet;
        } else {
            let s = env_load(m, address);
            wet = s.wet;
            dry = s.dry;
            for i in 0..2 {
                ramps[i].target = s.target[i] as i64;
                ramps[i].step = s.rate[i] as i64;
                ramps[i].value = s.value[i] as i64;
            }
        }
        for k in 0..(count >> 1) as usize {
            let l = ramp_step(&mut ramps[0]);
            let r = ramp_step(&mut ramps[1]);
            let src = m.smp(dmemi, k);
            envmix_out(m, n, bufs, k, src, l, r, dry, wet);
        }
        let s = EnvState {
            wet,
            dry,
            target: [ramps[0].target as i32, ramps[1].target as i32],
            rate: [ramps[0].step as i32, ramps[1].step as i32],
            seq: [0; 2],
            value: [ramps[0].value as i32, ramps[1].value as i32],
        };
        env_save(m, address, &s);
    }

    #[allow(clippy::too_many_arguments)]
    fn adpcm(&self, m: &mut M, init: bool, lp: bool, two_bits: bool, mut dmemo: u16, mut dmemi: u16, mut count: u16, address: u32) {
        let mut last = [0i16; 16];
        if !init {
            let a = if lp { self.lp } else { address };
            for (i, v) in last.iter_mut().enumerate() {
                *v = m.d16(a + 2 * i as u32);
            }
        }
        for &v in &last {
            m.set_s16(dmemo, v);
            dmemo = dmemo.wrapping_add(2);
        }
        while count >= 32 {
            let code = m.u8(dmemi);
            dmemi = dmemi.wrapping_add(1);
            let scale = (code >> 4) as u32;
            let cb = &self.table[((code & 0xF) as usize) << 4..][..16];
            let mut frame = [0i16; 16];
            if two_bits {
                let rshift = 14u32.saturating_sub(scale);
                for i in 0..4 {
                    let b = m.u8(dmemi.wrapping_add(i as u16));
                    for (j, (mask, sh)) in [(0xC0u8, 8u32), (0x30, 10), (0x0C, 12), (0x03, 14)].iter().enumerate() {
                        frame[i * 4 + j] = (((b & mask) as u16) << sh) as i16 >> rshift;
                    }
                }
                dmemi = dmemi.wrapping_add(4);
            } else {
                let rshift = 12u32.saturating_sub(scale);
                for i in 0..8 {
                    let b = m.u8(dmemi.wrapping_add(i as u16));
                    frame[i * 2] = (((b & 0xF0) as u16) << 8) as i16 >> rshift;
                    frame[i * 2 + 1] = (((b & 0x0F) as u16) << 12) as i16 >> rshift;
                }
                dmemi = dmemi.wrapping_add(8);
            }
            for half in 0..2 {
                let (l1, l2) = if half == 0 { (last[14], last[15]) } else { (last[6], last[7]) };
                let src = &frame[half * 8..half * 8 + 8];
                for i in 0..8 {
                    let accu = ((src[i] as i32) << 11) + cb[i] as i32 * l1 as i32 + cb[8 + i] as i32 * l2 as i32 + rdot(i, &cb[8..], src);
                    last[half * 8 + i] = clamp16(accu >> 11);
                }
            }
            for &v in &last {
                m.set_s16(dmemo, v);
                dmemo = dmemo.wrapping_add(2);
            }
            count -= 32;
        }
        for (i, &v) in last.iter().enumerate() {
            m.set_d16(address + 2 * i as u32, v);
        }
    }
}

fn resample(m: &mut M, init: bool, dmemo: u16, dmemi: u16, count: u16, pitch: u32, address: u32) {
    // Positions en échantillons (demi-mots) dans le tampon.
    let get = |m: &M, p: u16| m.s16((p & 0x7FF) * 2);
    let set = |m: &mut M, p: u16, v: i16| m.set_s16((p & 0x7FF) * 2, v);
    let mut ipos = (dmemi >> 1).wrapping_sub(4);
    let mut opos = dmemo >> 1;
    let mut accu: u32;
    if init {
        for k in 0..4 {
            set(m, ipos.wrapping_add(k), 0);
        }
        accu = 0;
    } else {
        for k in 0..4 {
            let v = m.d16(address + 2 * k as u32);
            set(m, ipos.wrapping_add(k), v);
        }
        accu = m.d16(address + 8) as u16 as u32;
    }
    for _ in 0..count >> 1 {
        let lut = &RESAMPLE_LUT[((accu & 0xFC00) >> 8) as usize..][..4];
        let v = (0..4).map(|k| get(m, ipos.wrapping_add(k as u16)) as i32 * lut[k] as i32).sum::<i32>();
        set(m, opos, clamp16(v >> 15));
        opos = opos.wrapping_add(1);
        accu += pitch;
        ipos = ipos.wrapping_add((accu >> 16) as u16);
        accu &= 0xFFFF;
    }
    for k in 0..4 {
        let v = get(m, ipos.wrapping_add(k));
        m.set_d16(address + 2 * k as u32, v);
    }
    m.set_d16(address + 8, accu as i16);
}

fn resample_zoh(m: &mut M, dmemo: u16, dmemi: u16, count: u16, pitch: u32, mut accu: u32) {
    let mut ipos = dmemi >> 1;
    let mut opos = dmemo >> 1;
    for _ in 0..count >> 1 {
        let v = m.s16((ipos & 0x7FF) * 2);
        m.set_s16((opos & 0x7FF) * 2, v);
        opos = opos.wrapping_add(1);
        accu += pitch;
        ipos = ipos.wrapping_add((accu >> 16) as u16);
        accu &= 0xFFFF;
    }
}

fn mix(m: &mut M, o: u16, i: u16, count: u16, gain: i16) {
    for k in 0..(count >> 1) as usize {
        let s = m.smp(i, k);
        m.mix(o, k, s, gain);
    }
}

fn interleave(m: &mut M, o: u16, l: u16, r: u16, count: u16) {
    for k in 0..(count >> 1) as usize {
        let (a, b) = (m.smp(l, k), m.smp(r, k));
        m.set_smp(o, 2 * k, a);
        m.set_smp(o, 2 * k + 1, b);
    }
}

#[allow(clippy::too_many_arguments)]
fn polef(m: &mut M, init: bool, dmemo: u16, mut dmemi: u16, count: u16, gain: u16, table: &[i16; 256], address: u32) {
    let mut count = (count + 15) & !15;
    let h1: [i16; 8] = table[0..8].try_into().unwrap();
    let before: [i16; 8] = table[8..16].try_into().unwrap();
    let h2: [i16; 8] = std::array::from_fn(|i| ((before[i] as i32 * gain as i32) >> 14) as i16);
    let (mut l1, mut l2) = if init { (0, 0) } else { (m.d16(address + 4), m.d16(address + 6)) };
    let mut dst = dmemo;
    loop {
        let frame: [i16; 8] = std::array::from_fn(|i| m.s16(dmemi.wrapping_add(2 * i as u16)));
        dmemi = dmemi.wrapping_add(16);
        for i in 0..8 {
            let accu = frame[i] as i32 * gain as i16 as i32 + h1[i] as i32 * l1 as i32 + before[i] as i32 * l2 as i32 + rdot(i, &h2, &frame);
            m.set_smp(dst, i, clamp16(accu >> 14));
        }
        l1 = m.smp(dst, 6);
        l2 = m.smp(dst, 7);
        dst = dst.wrapping_add(16);
        if count <= 16 {
            break;
        }
        count -= 16;
    }
    for k in 0..4 {
        let v = m.smp(dst.wrapping_sub(8), k);
        m.set_d16(address + 2 * k as u32, v);
    }
}

fn iirf(m: &mut M, init: bool, dmemo: u16, mut dmemi: u16, count: u16, table: &[i16; 256], address: u32) {
    let mut count = ((count + 15) & !15) as i32;
    let mut frame = [0i16; 8];
    let mut ibuf = [0i16; 4];
    let mut index: usize = 7;
    if !init {
        frame[6] = m.d16(address + 4);
        frame[7] = m.d16(address + 6);
        ibuf[1] = m.d16(address + 8);
        ibuf[2] = m.d16(address + 10);
    }
    let mut prev = vmulf(table[9], frame[6]) * 2;
    let mut dst = dmemo;
    loop {
        for i in 0..8 {
            ibuf[index & 3] = m.s16(dmemi);
            let mut accu = prev + vmulf(table[0], ibuf[index & 3]) + vmulf(table[1], ibuf[index.wrapping_sub(1) & 3]) + vmulf(table[0], ibuf[index.wrapping_sub(2) & 3]);
            accu += vmulf(table[8], frame[index]) * 2;
            prev = vmulf(table[9], frame[index]) * 2;
            frame[i] = accu as i16;
            m.set_smp(dst, i, accu as i16);
            index = (index + 1) & 7;
            dmemi = dmemi.wrapping_add(2);
        }
        dst = dst.wrapping_add(16);
        count -= 16;
        if count <= 0 {
            break;
        }
    }
    m.set_d16(address + 4, frame[6]);
    m.set_d16(address + 6, frame[7]);
    m.set_d16(address + 8, ibuf[index.wrapping_sub(2) & 3]);
    m.set_d16(address + 10, ibuf[index.wrapping_sub(1) & 3]);
}

/// Filtre à 8 coefficients des nead (Zelda). Le code d'origine indexe la mémoire dans la disposition de
/// l'hôte : l'élément « brut » j est l'élément N64 j^1, d'où les `^ 2` sur les adresses.
fn filter(m: &mut M, dmem: u16, count: u16, address: u32, lut: [u32; 2]) {
    let raw_d = |m: &M, a: u32, j: usize| -> i16 { m.d16((a + 2 * j as u32) ^ 2) };
    let raw_b = |m: &M, p: u16, j: usize| -> i16 { m.s16(p.wrapping_add(2 * j as u16) ^ 2) };
    let mut l6 = [0i16; 8];
    for x in 0..8 {
        let v = ((raw_d(m, lut[1], x) as i32 + raw_d(m, lut[0], x) as i32) >> 1) as i16;
        l6[x] = v;
        m.set_d16((lut[0] + 2 * x as u32) ^ 2, v);
        m.set_d16((lut[1] + 2 * x as u32) ^ 2, v);
    }
    let mut prev: [i16; 8] = std::array::from_fn(|j| raw_d(m, address, j));
    let mut out = Vec::with_capacity(count as usize / 2 + 8);
    let mut p = dmem;
    let mut x = 0;
    while x < count {
        let i1 = prev;
        let i2: [i16; 8] = std::array::from_fn(|j| raw_b(m, p, j));
        // Les huit sorties sont des fenêtres glissantes sur cette suite, coefficients l6[6,7,4,5,2,3,0,1].
        let seq = [i1[0], i1[3], i1[2], i1[5], i1[4], i1[7], i1[6], i2[1], i2[0], i2[3], i2[2], i2[5], i2[4], i2[7], i2[6]];
        let coef = [6usize, 7, 4, 5, 2, 3, 0, 1];
        let mut v = [0i32; 8];
        for (w, &o) in [1usize, 0, 3, 2, 5, 4, 7, 6].iter().enumerate() {
            v[o] = (0..8).map(|k| seq[w + k] as i32 * l6[coef[k]] as i32).sum();
        }
        for o in v {
            out.push(((o + 0x4000) >> 15) as i16);
        }
        prev = i2;
        p = p.wrapping_add(16);
        x += 16;
    }
    for j in 0..8 {
        m.set_d16((address + 2 * j as u32) ^ 2, prev[j]);
    }
    for (j, &v) in out.iter().enumerate().take(count as usize / 2) {
        m.set_s16(dmem.wrapping_add(2 * j as u16) ^ 2, v);
    }
}

#[allow(clippy::too_many_arguments)]
fn envmix_nead(m: &mut M, swap: bool, dl: u16, dr: u16, mut wl: u16, mut wr: u16, dmemi: u16, count: u32, ev: &mut [u16; 3], es: &[u16; 3], xors: [i16; 4]) {
    if swap {
        std::mem::swap(&mut wl, &mut wr);
    }
    let count = (count + 7) & !7;
    let mut base = 0usize;
    while base < count as usize {
        for i in 0..8 {
            let k = base + i;
            let s = m.smp(dmemi, k) as i32;
            let l = (((s * ev[0] as i32) >> 16) as i16) ^ xors[0];
            let r = (((s * ev[1] as i32) >> 16) as i16) ^ xors[1];
            let l2 = (((l as i32 * ev[2] as i32) >> 16) as i16) ^ xors[2];
            let r2 = (((r as i32 * ev[2] as i32) >> 16) as i16) ^ xors[3];
            for (b, v) in [(dl, l), (dr, r), (wl, l2), (wr, r2)] {
                let o = m.smp(b, k);
                m.set_smp(b, k, clamp16(o as i32 + v as i32));
            }
        }
        for j in 0..3 {
            ev[j] = ev[j].wrapping_add(es[j]);
        }
        base += 8;
    }
}

fn hilogain(m: &mut M, w1: u32, w2: u32) {
    let gain = (w1 >> 16) as i8 as i32;
    let count = (w1 & 0xFFF) as u16;
    let dmem = (w2 >> 16) as u16;
    for k in 0..(count >> 1) as usize {
        let v = clamp16((m.smp(dmem, k) as i32 * gain) >> 4);
        m.set_smp(dmem, k, v);
    }
}

fn repeat64(m: &mut M, o: u16, i: u16, count: u8) {
    let b: Vec<u8> = (0..128).map(|k| m.u8(i.wrapping_add(k))).collect();
    for c in 0..count as u16 {
        for (k, &v) in b.iter().enumerate() {
            m.set_u8(o.wrapping_add(c * 128 + k as u16), v);
        }
    }
}

fn copy_blocks(m: &mut M, mut o: u16, mut i: u16, block: u16, count: u8) {
    let mut left = count as i32;
    loop {
        let mut bytes = block as i32;
        loop {
            m.mov(o, i, 0x20);
            bytes -= 0x20;
            i = i.wrapping_add(0x20);
            o = o.wrapping_add(0x20);
            if bytes <= 0 {
                break;
            }
        }
        left -= 1;
        if left <= 0 {
            break;
        }
    }
}

const NAUDIO_COUNT: u16 = 0x170;
const NAUDIO_MAIN: u16 = 0x4F0;
const NAUDIO_MAIN2: u16 = 0x660;
const NAUDIO_DRY_LEFT: u16 = 0x9D0;
const NAUDIO_DRY_RIGHT: u16 = 0xB40;
const NAUDIO_WET_LEFT: u16 = 0xCB0;
const NAUDIO_WET_RIGHT: u16 = 0xE20;

/// Microcode reconnu au contenu de ses données (comme mupen64plus-rsp-hle).
fn detect(m: &M, ucode_data: u32) -> Option<Abi> {
    let w = |a: u32| m.d32(ucode_data + a) as u32;
    if w(0) == 1 {
        if w(0x30) == 0xF000_0F00 {
            return match w(0x28) {
                0x1E24_138C => Some(Abi::Audio),
                0x1DC8_138C | 0x1E3C_1390 => Some(Abi::AudioGe),
                _ => None,
            };
        }
        return match w(0x10) {
            0x1118_1350 => Some(Abi::NeadMk),
            0x1118_12E0 => Some(Abi::NeadSfj),
            0x1104_12AC => Some(Abi::NeadWrjb),
            0x1104_12CC => Some(Abi::NeadSf),
            0x1CD0_1250 | 0x1F4C_1230 => Some(Abi::NeadFz),
            0x1F08_122C | 0x1F38_122C | 0x1F68_1230 | 0x1EAC_11B8 => Some(Abi::NeadOot),
            0x1F80_1250 => Some(Abi::NeadMm),
            0x1094_11F8 => Some(Abi::NeadMmb),
            _ => None,
        };
    }
    match w(0x10) {
        0x0000_127C | 0x0000_1280 => Some(Abi::Naudio),
        0x1C58_126C => Some(Abi::NaudioDk),
        0x1AE8_143C | 0x1AB0_140C => Some(Abi::NaudioMp3),
        _ => None,
    }
}

pub fn task(h: &mut Host) {
    let dm = |h: &Host, o: u32| h.mem.spmem[(o >> 2) as usize];
    let ucode_data = dm(h, 0xFD8) & 0xFF_FFFF;
    let data = dm(h, 0xFF0) & 0xFF_FFFF;
    let size = dm(h, 0xFF4);
    let a = &mut h.audio;
    a.tasks += 1;
    let rd = &mut h.mem.rdram;
    // SAFETY : la RDRAM est un tableau de mots u32 ; on la voit en octets (même disposition que M::d*).
    let d = unsafe { std::slice::from_raw_parts_mut(rd.as_mut_ptr() as *mut u8, rd.len() * 4) };
    let mut buf = std::mem::replace(&mut a.buf, Box::new([0; 0x1000]));
    let mut m = M { b: &mut buf, d, ecrits: Vec::new() };
    let abi = match a.abi {
        Some((ud, abi)) if ud == ucode_data => abi,
        _ => {
            let abi = detect(&m, ucode_data);
            eprintln!("[audio] microcode {abi:?} (données {ucode_data:08x} : {:08x} {:08x})", m.d32(ucode_data + 0x10), m.d32(ucode_data + 0x28));
            a.abi = Some((ucode_data, abi));
            abi
        }
    };
    if let Some(abi) = abi {
        if matches!(abi, Abi::Audio | Abi::AudioGe) {
            a.segments = [0; 16];
        }
        let mut p = data;
        while p < data + size {
            let w1 = m.d32(p) as u32;
            let w2 = m.d32(p + 4) as u32;
            p += 8;
            a.command(&mut m, abi, w1, w2);
        }
    }
    let ecrits = m.ecrits;
    a.buf = buf;
    for (a, n) in ecrits {
        for k in (0..n as u32).step_by(4096).chain([n.max(1) as u32 - 1]) {
            h.mem.oublier(a + k);
        }
    }
}

const A_INIT: u32 = 1;
const A_LOOP: u32 = 2;
const A_LEFT: u32 = 2;
const A_VOL: u32 = 4;
const A_AUX: u32 = 8;

impl Audio {
    fn addr(&self, so: u32) -> u32 {
        let seg = ((so >> 24) & 0x3F) as usize;
        if seg < 16 { self.segments[seg].wrapping_add(so & 0xFF_FFFF) } else { so & 0xFF_FFFF }
    }

    fn command(&mut self, m: &mut M, abi: Abi, w1: u32, w2: u32) {
        match abi {
            Abi::Audio | Abi::AudioGe => self.abi1(m, abi == Abi::AudioGe, w1, w2),
            Abi::Naudio | Abi::NaudioDk | Abi::NaudioMp3 => self.naudio(m, abi, w1, w2),
            _ => self.nead(m, abi, w1, w2),
        }
    }

    fn abi1(&mut self, m: &mut M, ge: bool, w1: u32, w2: u32) {
        const B: u16 = 0x5C0;
        let flags = (w1 >> 16) & 0xFF;
        let al = |c: u16, n: u16| c.wrapping_add(n - 1) & !(n - 1);
        match (w1 >> 24) & 0x7F {
            1 => {
                let a = self.addr(w2);
                let (o, i, c) = (self.a_out, self.a_in, al(self.count, 32));
                self.adpcm(m, flags & A_INIT != 0, flags & A_LOOP != 0, false, o, i, c, a);
            }
            2 => {
                let c = (w2 & 0xFFF) as u16;
                if c != 0 {
                    m.clear((w1 as u16).wrapping_add(B), al(c, 16));
                }
            }
            3 => {
                let a = self.addr(w2);
                let bufs = [self.a_out, self.dry_right, self.wet_left, self.wet_right];
                let aux = flags & A_AUX != 0;
                if ge {
                    self.envmix_lin(m, flags & A_INIT != 0, if aux { 4 } else { 2 }, bufs, self.a_in, self.count, a);
                } else {
                    self.envmix_exp(m, flags & A_INIT != 0, aux, bufs, self.a_in, self.count, a);
                }
            }
            4 => {
                if self.count != 0 {
                    let a = self.addr(w2);
                    m.load(self.a_in, a, self.count);
                }
            }
            5 => {
                let a = self.addr(w2);
                resample(m, flags & A_INIT != 0, self.a_out, self.a_in, al(self.count, 16), (w1 & 0xFFFF) << 1, a);
            }
            6 => {
                if self.count != 0 {
                    let a = self.addr(w2);
                    m.save(self.a_out, a, self.count);
                }
            }
            7 => {
                let seg = ((w2 >> 24) & 0x3F) as usize;
                if seg < 16 {
                    self.segments[seg] = w2 & 0xFF_FFFF;
                }
            }
            8 => {
                if flags & A_AUX != 0 {
                    self.dry_right = (w1 as u16).wrapping_add(B);
                    self.wet_left = ((w2 >> 16) as u16).wrapping_add(B);
                    self.wet_right = (w2 as u16).wrapping_add(B);
                } else {
                    self.a_in = (w1 as u16).wrapping_add(B);
                    self.a_out = ((w2 >> 16) as u16).wrapping_add(B);
                    self.count = w2 as u16;
                }
            }
            9 => {
                if flags & A_AUX != 0 {
                    self.dry = w1 as i16;
                    self.wet = w2 as i16;
                } else {
                    let lr = if flags & A_LEFT != 0 { 0 } else { 1 };
                    if flags & A_VOL != 0 {
                        self.vol[lr] = w1 as i16;
                    } else {
                        self.target[lr] = w1 as i16;
                        self.rate[lr] = w2 as i32;
                    }
                }
            }
            10 => {
                let c = w2 as u16;
                if c != 0 {
                    m.mov(((w2 >> 16) as u16).wrapping_add(B), (w1 as u16).wrapping_add(B), al(c, 16));
                }
            }
            11 => {
                let a = self.addr(w2);
                let n = (al(w1 as u16, 8) >> 1).min(256);
                for i in 0..n as usize {
                    self.table[i] = m.d16(a + 2 * i as u32);
                }
            }
            12 => {
                if self.count != 0 {
                    mix(m, (w2 as u16).wrapping_add(B), ((w2 >> 16) as u16).wrapping_add(B), al(self.count, 32), w1 as i16);
                }
            }
            13 => {
                if self.count != 0 {
                    interleave(m, self.a_out, ((w2 >> 16) as u16).wrapping_add(B), (w2 as u16).wrapping_add(B), al(self.count, 16));
                }
            }
            14 => {
                if self.count != 0 {
                    let a = self.addr(w2);
                    let t = self.table;
                    polef(m, flags & A_INIT != 0, self.a_out, self.a_in, al(self.count, 16), w1 as u16, &t, a);
                }
            }
            15 => self.lp = self.addr(w2),
            _ => {}
        }
    }

    fn naudio(&mut self, m: &mut M, abi: Abi, w1: u32, w2: u32) {
        let main = |x: u32| (x as u16 & 0xFFF).wrapping_add(NAUDIO_MAIN);
        let cmd = (w1 >> 24) & 0x7F;
        match (cmd, abi) {
            (0, Abi::NaudioMp3) => {
                // Distorsion de Conker.
                let dmem = main(w1);
                let gain = w2 as i16 as i32;
                let att = (w2 >> 16) as i32;
                for k in 0..NAUDIO_COUNT as usize {
                    let v = clamp16(m.smp(dmem, k) as i32 * gain);
                    m.set_smp(dmem, k, ((v as i32 * att) >> 16) as i16);
                }
            }
            (1, _) => {
                let flags = w2 >> 28;
                let count = ((w2 >> 16) & 0xFFF) as u16;
                let (i, o) = (((w2 >> 12) & 0xF) as u16 + NAUDIO_MAIN, (w2 & 0xFFF) as u16 + NAUDIO_MAIN);
                self.adpcm(m, flags & A_INIT != 0, flags & A_LOOP != 0, false, o, i, (count + 0x1F) & !0x1F, w1 & 0xFF_FFFF);
            }
            (2, _) => m.clear((w1 as u16).wrapping_add(NAUDIO_MAIN), (w2 & 0xFFF) as u16),
            (3, _) => {
                self.vol[1] = w1 as i16;
                let bufs = [NAUDIO_DRY_LEFT, NAUDIO_DRY_RIGHT, NAUDIO_WET_LEFT, NAUDIO_WET_RIGHT];
                self.envmix_lin(m, (w1 >> 16) & A_INIT != 0, 4, bufs, NAUDIO_MAIN, NAUDIO_COUNT, w2 & 0xFF_FFFF);
            }
            (4, _) => m.load(main(w1), w2 & 0xFF_FFFF, ((w1 >> 12) & 0xFFF) as u16),
            (5, _) => {
                let o = if w2 & 3 != 0 { NAUDIO_MAIN2 } else { NAUDIO_MAIN };
                resample(m, (w2 >> 30) & A_INIT != 0, o, ((w2 >> 2) & 0xFFF) as u16 + NAUDIO_MAIN, NAUDIO_COUNT, ((w2 >> 14) & 0xFFFF) << 1, w1 & 0xFF_FFFF);
            }
            (6, _) => m.save(main(w1), w2 & 0xFF_FFFF, ((w1 >> 12) & 0xFFF) as u16),
            (7 | 8, Abi::NaudioDk) | (12, _) => mix(m, (w2 as u16).wrapping_add(NAUDIO_MAIN), ((w2 >> 16) as u16).wrapping_add(NAUDIO_MAIN), NAUDIO_COUNT, w1 as i16),
            // shortcut: décodeur MP3 (Banjo-Tooie, Jet Force Gemini, Perfect Dark, Conker) pas encore porté : silence sur ces voix.
            (7, Abi::NaudioMp3) => {}
            (9, _) => {
                let flags = (w1 >> 16) & 0xFF;
                if flags & A_VOL != 0 {
                    if flags & A_LEFT != 0 {
                        self.vol[0] = w1 as i16;
                        self.dry = (w2 >> 16) as i16;
                        self.wet = w2 as i16;
                    } else {
                        self.target[1] = w1 as i16;
                        self.rate[1] = w2 as i32;
                    }
                } else {
                    self.target[0] = w1 as i16;
                    self.rate[0] = w2 as i32;
                }
            }
            (10, _) => {
                let c = w2 as u16;
                m.mov(((w2 >> 16) as u16).wrapping_add(NAUDIO_MAIN), (w1 as u16).wrapping_add(NAUDIO_MAIN), c.wrapping_add(3) & !3);
            }
            (11, _) => {
                let n = ((w1 as u16) >> 1).min(256);
                for i in 0..n as usize {
                    self.table[i] = m.d16((w2 & 0xFF_FFFF) + 2 * i as u32);
                }
            }
            (13, _) => interleave(m, NAUDIO_MAIN, NAUDIO_DRY_LEFT, NAUDIO_DRY_RIGHT, NAUDIO_COUNT),
            (14, Abi::NaudioMp3) => {
                let dmem = if (w2 >> 24) == 0 { NAUDIO_MAIN } else { NAUDIO_MAIN2 };
                let t = self.table;
                let init = (w1 >> 16) & A_INIT != 0;
                if t[0] == 0 && t[1] == 0 {
                    polef(m, init, dmem, dmem, NAUDIO_COUNT, w1 as u16, &t, w2 & 0xFF_FFFF);
                } else {
                    iirf(m, init, dmem, dmem, NAUDIO_COUNT, &t, w2 & 0xFF_FFFF);
                }
            }
            (14, _) => self.rate[1] = (self.rate[1] & !0xFFFF) | (w2 & 0xFFFF) as i32,
            (15, _) => self.lp = w2 & 0xFF_FFFF,
            _ => {}
        }
    }

    fn nead(&mut self, m: &mut M, abi: Abi, w1: u32, w2: u32) {
        use Abi::*;
        let cmd = (w1 >> 24) & 0x7F;
        let mk = abi == NeadMk;
        let early = matches!(abi, NeadMk | NeadSf | NeadSfj);
        let late = matches!(abi, NeadOot | NeadMm | NeadMmb);
        match cmd {
            1 => {
                let flags = (w1 >> 16) & 0xFF;
                let (o, i, c) = (self.a_out, self.a_in, self.count.wrapping_add(0x1F) & !0x1F);
                self.adpcm(m, flags & 1 != 0, flags & 2 != 0, flags & 4 != 0, o, i, c, w2 & 0xFF_FFFF);
            }
            2 => {
                let c = (w2 & 0xFFF) as u16;
                if c != 0 {
                    m.clear(w1 as u16, c);
                }
            }
            4 if !mk => {
                let c = ((w1 >> 12) & 0xFF0) as u16;
                let (i, o) = ((w2 >> 16) as u16, w2 as u16);
                for k in 0..(c >> 1) as usize {
                    let v = clamp16(m.smp(o, k) as i32 + m.smp(i, k) as i32);
                    m.set_smp(o, k, v);
                }
            }
            5 => resample(m, (w1 >> 16) & 1 != 0, self.a_out, self.a_in, self.count.wrapping_add(0xF) & !0xF, (w1 & 0xFFFF) << 1, w2 & 0xFF_FFFF),
            6 if !mk && abi != NeadFz => resample_zoh(m, self.a_out, self.a_in, self.count, (w1 & 0xFFFF) << 1, w2 & 0xFFFF),
            7 if late => self.filter_cmd(m, w1, w2),
            8 => {
                self.a_in = w1 as u16;
                self.a_out = (w2 >> 16) as u16;
                self.count = w2 as u16;
            }
            9 if late => repeat64(m, (w2 >> 16) as u16, w1 as u16, (w1 >> 16) as u8),
            10 => {
                let c = w2 as u16;
                if c != 0 {
                    m.mov((w2 >> 16) as u16, w1 as u16, c.wrapping_add(3) & !3);
                }
            }
            11 => {
                let n = ((w1 as u16) >> 1).min(256);
                for i in 0..n as usize {
                    self.table[i] = m.d16((w2 & 0xFF_FFFF) + 2 * i as u32);
                }
            }
            12 => mix(m, w2 as u16, (w2 >> 16) as u16, ((w1 >> 12) & 0xFF0) as u16, w1 as i16),
            13 => {
                if early {
                    if self.count != 0 {
                        interleave(m, self.a_out, (w2 >> 16) as u16, w2 as u16, self.count);
                    }
                } else {
                    interleave(m, w1 as u16, (w2 >> 16) as u16, w2 as u16, ((w1 >> 12) & 0xFF0) as u16);
                }
            }
            14 if late => hilogain(m, w1, w2),
            14 if early => {
                if self.count != 0 {
                    let t = self.table;
                    polef(m, (w1 >> 16) & A_INIT != 0, self.a_out, self.a_in, self.count, w1 as u16, &t, w2 & 0xFF_FFFF);
                }
            }
            15 => self.lp = w2 & 0xFF_FFFF,
            16 => copy_blocks(m, (w2 >> 16) as u16, w1 as u16, w2 as u16, (w1 >> 16) as u8),
            17 => {
                let (o, i) = (w2 as u16, (w2 >> 16) as u16);
                for k in 0..(w1 as u16) as usize {
                    let v = m.smp(i, 2 * k);
                    m.set_smp(o, k, v);
                }
            }
            18 => {
                self.env_values[2] = ((w1 >> 8) & 0xFF00) as u16;
                self.env_steps[2] = if mk { 0 } else { w1 as u16 };
                self.env_steps[0] = (w2 >> 16) as u16;
                self.env_steps[1] = w2 as u16;
            }
            19 => {
                let dmemi = ((w1 >> 12) & 0xFF0) as u16;
                let count = (w1 >> 8) & 0xFF;
                let swap = !mk && (w1 >> 4) & 1 != 0;
                let x = |bit: u32, sh: u32| -(((w1 & bit) >> sh) as i16);
                let xors = if mk { [x(2, 1), x(1, 0), 0, 0] } else { [x(2, 1), x(1, 0), x(8, 1), x(4, 1)] };
                let (dl, dr, wl, wr) = (((w2 >> 20) & 0xFF0) as u16, ((w2 >> 12) & 0xFF0) as u16, ((w2 >> 4) & 0xFF0) as u16, ((w2 << 4) & 0xFF0) as u16);
                let es = self.env_steps;
                envmix_nead(m, swap, dl, dr, wl, wr, dmemi, count, &mut self.env_values, &es, xors);
            }
            20 => m.load(w1 as u16 & 0xFFF, w2 & 0xFF_FFFF, ((w1 >> 12) & 0xFFF) as u16),
            21 => m.save(w1 as u16 & 0xFFF, w2 & 0xFF_FFFF, ((w1 >> 12) & 0xFFF) as u16),
            22 => {
                self.env_values[0] = (w2 >> 16) as u16;
                self.env_values[1] = w2 as u16;
            }
            24 if matches!(abi, NeadSf | NeadSfj | NeadWrjb) => hilogain(m, w1, w2),
            26 if matches!(abi, NeadSf | NeadSfj | NeadWrjb | NeadFz) => repeat64(m, (w2 >> 16) as u16, w1 as u16, (w1 >> 16) as u8),
            27 if abi == NeadWrjb => self.filter_cmd(m, w1, w2),
            _ => {}
        }
    }

    fn filter_cmd(&mut self, m: &mut M, w1: u32, w2: u32) {
        let address = w2 & 0xFF_FFFF;
        if (w1 >> 16) & 0xFF > 1 {
            self.filter_count = w1 as u16;
            self.filter_lut[0] = address;
        } else {
            self.filter_lut[1] = address + 0x10;
            filter(m, w1 as u16, self.filter_count, address, self.filter_lut);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordre_n64() {
        let mut b = Box::new([0u8; 0x1000]);
        let mut d = vec![0u8; 0x1000];
        let mut m = M { b: &mut b, d: &mut d, ecrits: Vec::new() };
        for k in 0..4 {
            m.set_smp(0x100, k, k as i16 + 1);
            m.set_smp(0x200, k, -(k as i16) - 1);
        }
        interleave(&mut m, 0x300, 0x100, 0x200, 8);
        let v: Vec<i16> = (0..8).map(|k| m.smp(0x300, k)).collect();
        assert_eq!(v, [1, -1, 2, -2, 3, -3, 4, -4]);
        m.set_d32(0x20, 0x1234_5678);
        assert_eq!(m.d32(0x20), 0x1234_5678);
        // Le mot N64 0x12345678 en RDRAM est le mot u32 de l'hôte.
        assert_eq!(u32::from_le_bytes(m.d[0x20..0x24].try_into().unwrap()), 0x1234_5678);
        m.load(0x400, 0x20, 8);
        assert_eq!(m.u8(0x400), 0x12);
        assert_eq!(m.s16(0x402), 0x5678);
    }
}
