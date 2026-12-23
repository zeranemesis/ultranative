//! RSP et RDP : registres, DMA, tâches (graphiques et audio traités en natif).

use crate::gfx::Attente;
use crate::*;

#[derive(Default)]
pub struct Rsp {
    pub mem_addr: u32,
    pub dram_addr: u32,
    pub status: u32,
    pub semaphore: u32,
    pub pc: u32,
    pub dp_start: u32,
    pub dp_end: u32,
    pub dp_current: u32,
    pub dp_status: u32,
    pub tasks: u64,
}

impl crate::etat::Etat for Rsp {
    fn passer(&mut self, f: &mut crate::etat::Flux) {
        crate::champs!(f, self.mem_addr, self.dram_addr, self.status, self.semaphore, self.pc, self.dp_start, self.dp_end, self.dp_current, self.dp_status, self.tasks);
    }
}

const HALT: u32 = 1;
const BROKE: u32 = 2;
const INTR_BREAK: u32 = 0x40;
const SIG1: u32 = 0x100;
const SIG2: u32 = 0x200;
const SIG3: u32 = 0x400;

pub fn read_reg(h: &mut Host, p: u32) -> u32 {
    let r = &mut h.rsp;
    if p == 0x0408_0000 {
        return r.pc;
    }
    match p & 0x1F {
        0x00 => r.mem_addr,
        0x04 => r.dram_addr,
        0x10 => r.status | if r.status & HALT == 0 { 0 } else { 0 },
        0x14 | 0x18 => 0,
        0x1C => {
            let v = r.semaphore;
            r.semaphore = 1;
            v
        }
        _ => 0,
    }
}

pub fn dma(h: &mut Host, v: u32, to_sp: bool) {
    let len = ((v & 0xFFF) | 7) + 1;
    let count = ((v >> 12) & 0xFF) + 1;
    let skip = (v >> 20) & 0xFFF;
    let mut m = h.rsp.mem_addr & 0x1FF8;
    let bank = m & 0x1000;
    let mut d = h.rsp.dram_addr & 0xFF_FFF8;
    for _ in 0..count {
        for k in (0..len).step_by(4) {
            let si = ((bank | ((m + k) & 0xFFF)) >> 2) as usize;
            if to_sp {
                h.mem.spmem[si] = h.mem.r32(d + k);
            } else {
                let w = h.mem.spmem[si];
                h.mem.w32(d + k, w);
            }
        }
        m = bank | ((m + len) & 0xFFF);
        d += len + skip;
    }
    if !to_sp {
        crate::cop0::touche(h, h.rsp.dram_addr & 0xFF_FFF8, (len + skip) * count);
    }
    h.rsp.mem_addr = m;
    h.rsp.dram_addr = d;
}

pub fn write_reg(h: &mut Host, _c: &mut Cpu, p: u32, v: u32) {
    if p == 0x0408_0000 {
        h.rsp.pc = v & 0xFFC;
        return;
    }
    match p & 0x1F {
        0x00 => h.rsp.mem_addr = v & 0x1FF8,
        0x04 => h.rsp.dram_addr = v & 0xFF_FFF8,
        0x08 => dma(h, v, true),
        0x0C => dma(h, v, false),
        0x10 => {
            let s = &mut h.rsp.status;
            let mut start = false;
            if v & 1 != 0 {
                *s &= !HALT;
                start = true;
            }
            if v & 2 != 0 {
                *s |= HALT;
            }
            if v & 4 != 0 {
                *s &= !BROKE;
            }
            if v & 8 != 0 {
                h.lower(MI_SP);
            }
            if v & 0x10 != 0 {
                h.raise(MI_SP);
            }
            let s = &mut h.rsp.status;
            if v & 0x80 != 0 {
                *s &= !INTR_BREAK;
            }
            if v & 0x100 != 0 {
                *s |= INTR_BREAK;
            }
            for k in 0..8 {
                if v & (0x200 << (2 * k)) != 0 {
                    *s &= !(0x80 << k);
                }
                if v & (0x400 << (2 * k)) != 0 {
                    *s |= 0x80 << k;
                }
            }
            if start {
                run_task(h);
                return;
            }
            // Le processeur répond à une tâche qui l'attend.
            match h.gfx.attente {
                Some(Attente::Signal) if v & 0x8000 != 0 && h.io.sp_next == u64::MAX => reprendre(h),
                Some(Attente::Secondaire) if v & 0x400 != 0 => reprendre(h),
                // Demande de céder la place (osSpTaskYield) : la tâche s'arrête et sera relancée plus tard.
                Some(Attente::Saut(..)) if v & 0x400 != 0 => {
                    h.io.sp_next = u64::MAX;
                    h.rsp.status |= HALT | BROKE | SIG1;
                    if h.rsp.status & INTR_BREAK != 0 {
                        h.raise(MI_SP);
                    }
                }
                _ => {}
            }
        }
        0x1C => h.rsp.semaphore = 0,
        _ => {}
    }
}

/// Durée d'une tâche de son, en cycles : 4000 unités de Count, comme mupen64plus-core (rsp_core.c, GPL v2 ou ultérieure).
const DUREE_SON: u64 = 8000;

/// Tâche lancée (le jeu vient d'enlever HALT) : OSTask en DMEM 0xFC0.
fn run_task(h: &mut Host) {
    let rd = |h: &Host, o: u32| h.mem.spmem[(o >> 2) as usize];
    let kind = rd(h, 0xFC0);
    h.rsp.tasks += 1;
    if std::env::var_os("N64_FILS").is_some() && kind != 2 {
        eprintln!("[tâche] image {} type {kind} drapeaux {:x} statut {:x} dp {:x} mi {:02x}/{:02x}", h.frame, rd(h, 0xFC4), h.rsp.status, h.rsp.dp_status, h.mi_intr, h.mi_mask);
    }
    match kind {
        _ if kind != 2 && crate::re2::task(h) => {}
        1 => {
            // Fin de la tâche graphique un peu plus tard, comme le vrai RSP : le planificateur de
            // Banjo-Kazooie lit l'état juste après le lancement et attend une tâche encore en cours.
            let t = crate::cycles();
            crate::gfx::task(h);
            crate::retouches::suivre(h, true);
            h.temps[0] += crate::cycles() - t;
            dater_fin(h);
            return;
        }
        2 => {
            let t = crate::cycles();
            crate::audio::task(h);
            h.temps[1] += crate::cycles() - t;
            // Jamais finie dans l'instruction qui la lance : le planificateur de NFL Quarterback Club 98 peut la lancer
            // sa file de messages pleine, qu'il vide aussitôt ; une fin immédiate y serait perdue et le jeu s'arrête.
            h.io.sp_next = h.now() + DUREE_SON;
            h.avancer(h.io.sp_next);
            return;
        }
        4 => crate::jpeg::task(h),
        _ => {
            if h.cfg.log {
                eprintln!("[rsp] tâche de type {kind} ignorée");
            }
        }
    }
    fin_tache(h);
}

/// Date du prochain changement d'état de la tâche graphique : sa fin, son signal, ou la relecture d'un saut sur
/// elle-même.
fn dater_fin(h: &mut Host) {
    h.io.sp_next = h.now()
        + match h.gfx.attente {
            // shortcut: le RSP relit le saut sans arrêt et calcule les sommets de Boss au fil de l'eau ; ici un pas fixe de
            // 5000 cycles (53 µs), à resserrer si un jeu y est sensible.
            Some(Attente::Saut(..) | Attente::Signal) => 5000,
            Some(Attente::Secondaire) => {
                h.io.sp_next = u64::MAX;
                return;
            }
            _ => h.io.vi_period / 16,
        };
    h.avancer(h.io.sp_next);
}

fn reprendre(h: &mut Host) {
    let t = crate::cycles();
    crate::gfx::reprendre(h);
    h.temps[0] += crate::cycles() - t;
    dater_fin(h);
}

/// Échéance de `dater_fin`.
pub fn suite(h: &mut Host) {
    match h.gfx.attente {
        None => fin_tache(h),
        Some(Attente::Signal) => {
            h.rsp.status = h.rsp.status & !(SIG1 | SIG2) | SIG3;
            h.raise(MI_SP);
        }
        Some(_) => reprendre(h),
    }
}

/// Le RSP s'arrête sur `break` : état et interruption SP.
pub fn fin_tache(h: &mut Host) {
    h.rsp.status |= HALT | BROKE | SIG2;
    if h.rsp.status & INTR_BREAK != 0 {
        h.raise(MI_SP);
    }
}

pub fn read_dp(h: &mut Host, p: u32) -> u32 {
    match p & 0x1F {
        0x00 => h.rsp.dp_start,
        0x04 => h.rsp.dp_end,
        0x08 => h.rsp.dp_current,
        0x0C => h.rsp.dp_status | 0x80,
        _ => 0,
    }
}

pub fn write_dp(h: &mut Host, _c: &mut Cpu, p: u32, v: u32) {
    match p & 0x1F {
        0x00 => {
            h.rsp.dp_start = v & 0xFF_FFF8;
            h.rsp.dp_current = h.rsp.dp_start;
        }
        0x04 => {
            h.rsp.dp_end = v & 0xFF_FFF8;
            // Commandes RDP envoyées directement par le processeur.
            crate::gfx::rdp_direct(h);
            h.rsp.dp_current = h.rsp.dp_end;
        }
        0x0C => {
            let s = &mut h.rsp.dp_status;
            for (k, b) in [(0, 0), (2, 1), (4, 2)] {
                if v & (1 << k) != 0 {
                    *s &= !(1 << b);
                }
                if v & (2 << k) != 0 {
                    *s |= 1 << b;
                }
            }
            // Dégel : le dessin retenu se termine.
            if h.rsp.dp_status & 2 == 0 && h.io.dp_gele {
                h.io.dp_gele = false;
                h.io.dp_next = h.now() + h.io.vi_period / 12;
                h.avancer(h.io.dp_next);
            }
        }
        _ => {}
    }
}
