//! Génération du code machine avec Cranelift : une fonction par région, sans passer par un compilateur externe.
//! Le code produit ne contient aucune relocation : les registres MIPS, la mémoire, les autres régions et les
//! aides sont atteints par des pointeurs rangés dans `Cpu`. Il se charge donc par simple copie en mémoire
//! exécutable, et il est compilé pour le processeur de la machine (AVX2 s'il est là, sinon le jeu de base).

#![allow(deprecated)]

use crate::discover::{Program, Region};
use crate::isa::{flow, Flow, I};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::types::{F32, F64, I16, I32, I64, I8};
use cranelift_codegen::ir::{AbiParam, Block, Function, InstBuilder, MemFlagsData as MemFlags, SigRef, Signature, Type, UserFuncName, Value};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::Context;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use n64rt::{aide, Cpu, Slow};
use std::collections::HashMap;
use std::mem::offset_of;

/// Bancs de 64 Ko couverts par une région.
pub fn banks(r: &Region) -> Vec<u32> {
    let mut b: Vec<u32> = r.spans().iter().flat_map(|&(s, l)| (s >> 16)..=((s + l - 1) >> 16)).collect();
    b.dedup();
    b
}

/// Processeur cible : celui de la machine, avec toutes ses extensions (détecté une fois).
pub fn isa() -> Result<&'static OwnedTargetIsa, String> {
    static ISA: std::sync::OnceLock<Result<OwnedTargetIsa, String>> = std::sync::OnceLock::new();
    ISA.get_or_init(detect).as_ref().map_err(|e| e.clone())
}

/// Même processeur, compilation la plus rapide (allocation des registres en une passe : code plus gros
/// et un peu plus lent) : pour le code qui manque en pleine partie, remplacé ensuite par la version
/// optimisée compilée en arrière-plan.
pub fn isa_rapide() -> Result<&'static OwnedTargetIsa, String> {
    static ISA: std::sync::OnceLock<Result<OwnedTargetIsa, String>> = std::sync::OnceLock::new();
    ISA.get_or_init(|| detect_avec(true)).as_ref().map_err(|e| e.clone())
}

fn detect() -> Result<OwnedTargetIsa, String> {
    detect_avec(false)
}

fn detect_avec(rapide: bool) -> Result<OwnedTargetIsa, String> {
    let mut f = settings::builder();
    f.set("opt_level", if rapide { "none" } else { "speed" }).map_err(|e| e.to_string())?;
    if rapide {
        f.set("regalloc_algorithm", "single_pass").map_err(|e| e.to_string())?;
    }
    f.set("enable_verifier", "false").map_err(|e| e.to_string())?;
    // Windows agrandit la pile page après page : un cadre de plus de 4 Ko doit toucher chacune, sinon il saute la page de garde.
    f.set("enable_probestack", "true").map_err(|e| e.to_string())?;
    f.set("probestack_strategy", "inline").map_err(|e| e.to_string())?;
    // N64_CPU_BASE=1 : jeu d'instructions de base (x86-64 SSE2 seul), pour vérifier les vieux processeurs.
    let b = cranelift_native::builder_with_options(std::env::var_os("N64_CPU_BASE").is_none())?;
    b.finish(settings::Flags::new(f)).map_err(|e| e.to_string())
}

/// Code machine d'une région (sa fonction commence au début).
/// `base` : décalage des numéros de région dans les tables du moteur (code préparé à part).
/// `registres` : garder les registres du MIPS dans ceux du processeur (code rapide, mais compilation
/// beaucoup plus longue pour les fonctions à nombreux points d'entrée) ; sans, chaque accès passe par la
/// mémoire (compilation en temps linéaire, pour le code qui manque en pleine partie).
pub fn compile(p: &Program, ri: usize, base: usize, isa: &OwnedTargetIsa, ctx: &mut Context, fctx: &mut FunctionBuilderContext, registres: bool) -> Result<Vec<u8>, String> {
    let cc = isa.default_call_conv();
    let mut sig = Signature::new(cc);
    sig.params.push(AbiParam::new(I64));
    sig.params.push(AbiParam::new(I32));
    sig.returns.push(AbiParam::new(I32));
    ctx.clear();
    ctx.func = Function::with_name_signature(UserFuncName::user(0, ri as u32), sig);
    {
        let b = FunctionBuilder::new(&mut ctx.func, fctx);
        let mut e = E::new(p, ri, b, cc, registres);
        e.base = base as u32;
        e.ri = (ri + base) as u32;
        e.region();
        e.b.seal_all_blocks();
        e.b.finalize(isa.frontend_config());
    }
    let code = ctx.compile(isa.as_ref(), &mut Default::default()).map_err(|e| format!("région {ri} : {:?}", e.inner))?;
    if !code.buffer.relocs().is_empty() {
        return Err(format!("région {ri} : relocation inattendue"));
    }
    Ok(code.code_buffer().to_vec())
}

/// Coût moyen d'une instruction, attentes de la mémoire et des caches comprises : le R4300 n'atteint une instruction
/// par cycle que sur du code et des données déjà en cache. NHL Breakaway divise par une durée nulle s'il va trop vite.
const CYCLES_PAR_INSTRUCTION: i64 = 2;

/// Boucle `t..=from` qui ne fait que relire la mémoire en attendant qu'elle change : rend (registre, décalage) de
/// chaque lecture. Aucune écriture, aucun appel, et aucun registre ne garde une valeur d'un tour à l'autre
/// (un compteur de délai, par exemple, fait refuser la boucle).
fn attente_memoire(mot: impl Fn(u32) -> Option<u32>, t: u32, from: u32) -> Option<Vec<(usize, i16)>> {
    if from - t > 40 {
        return None;
    }
    let ins: Vec<u32> = (t..=from + 4).step_by(4).map(&mot).collect::<Option<_>>()?;
    let mut lectures = Vec::new();
    // Pour chaque instruction : registres lus, registre écrit.
    let mut flux: Vec<([usize; 2], usize)> = Vec::new();
    for (k, &w) in ins.iter().enumerate() {
        let (op, rs, rt, rd) = (w >> 26, (w >> 21 & 31) as usize, (w >> 16 & 31) as usize, (w >> 11 & 31) as usize);
        let a = t + 4 * k as u32;
        flux.push(match op {
            0x20 | 0x21 | 0x23 | 0x24 | 0x25 | 0x27 => {
                lectures.push((rs, w as i16));
                ([rs, 0], rt)
            }
            0x09..=0x0F => ([rs, 0], rt),
            0x00 if matches!(w & 63, 0x00 | 0x02 | 0x03) => ([rt, 0], rd),
            0x00 if matches!(w & 63, 0x21 | 0x23..=0x27 | 0x2A | 0x2B) => ([rs, rt], rd),
            0x02 if a == from => ([0, 0], 0),
            0x01 if rt <= 3 => ([rs, 0], 0),
            0x04..=0x07 | 0x14..=0x17 => ([rs, rt], 0),
            _ => return None,
        });
        // Un autre branchement doit sortir de la boucle.
        if matches!(op, 0x01 | 0x04..=0x07 | 0x14..=0x17) && a != from {
            let c = a.wrapping_add(4).wrapping_add(((w as i16 as i32) << 2) as u32);
            if (t..=from + 4).contains(&c) {
                return None;
            }
        }
    }
    let ecrits: Vec<usize> = flux.iter().map(|f| f.1).filter(|&r| r != 0).collect();
    let mut faits = Vec::new();
    for (lus, ecrit) in &flux {
        if lus.iter().any(|r| *r != 0 && ecrits.contains(r) && !faits.contains(r)) {
            return None;
        }
        faits.push(*ecrit);
    }
    (!lectures.is_empty() && lectures.iter().all(|(r, _)| !ecrits.contains(r))).then_some(lectures)
}

#[cfg(test)]
mod tests_attente {
    fn a(ins: &[u32], de: usize) -> bool {
        super::attente_memoire(|x| ins.get((x as usize - 0x8000_0000) / 4).copied(), 0x8000_0000, 0x8000_0000 + 4 * de as u32).is_some()
    }
    #[test]
    fn seulement_les_vraies_attentes() {
        // lbu v0,0(v1) ; bnez v0,-2 ; nop
        assert!(a(&[0x9062_0000, 0x1440_FFFE, 0], 1));
        // Compteur de délai : lw v0,0(v1) ; addiu a0,a0,-1 ; bnez a0,-3 ; nop
        assert!(!a(&[0x8C62_0000, 0x2484_FFFF, 0x1480_FFFD, 0], 2));
        // Écriture : sw v0,0(v1)
        assert!(!a(&[0x8C62_0000, 0xAC62_0000, 0x1440_FFFD, 0], 2));
        // Parcours de liste : lw v1,0(v1)
        assert!(!a(&[0x8C63_0000, 0x1460_FFFE, 0], 1));
        // Aucune lecture : boucle vide sans mémoire
        assert!(!a(&[0x2402_0001, 0x1440_FFFE, 0], 1));
    }
}

const fn cpu(o: usize) -> i32 {
    o as i32
}
const R: i32 = cpu(offset_of!(Cpu, r));
const HI: i32 = cpu(offset_of!(Cpu, hi));
const LO: i32 = cpu(offset_of!(Cpu, lo));

/// Place d'un registre dans `Cpu` (32 : HI, 33 : LO).
fn reg_off(n: usize) -> i32 {
    match n {
        32 => HI,
        33 => LO,
        _ => R + 8 * n as i32,
    }
}
const FPR: i32 = cpu(offset_of!(Cpu, f));
const FCR31: i32 = cpu(offset_of!(Cpu, fcr31));
const FR: i32 = cpu(offset_of!(Cpu, fr));
const CU1: i32 = cpu(offset_of!(Cpu, cu1));
const LL: i32 = cpu(offset_of!(Cpu, ll));
const CYCLES: i32 = cpu(offset_of!(Cpu, cycles));
const RPAGES: i32 = cpu(offset_of!(Cpu, rpages));
const WPAGES: i32 = cpu(offset_of!(Cpu, wpages));
const GENS: i32 = cpu(offset_of!(Cpu, gens));
const SLOW: i32 = cpu(offset_of!(Cpu, slow));
const HELP: i32 = cpu(offset_of!(Cpu, help));

/// Fonctions de `Slow`.
#[derive(Clone, Copy)]
enum S {
    R8,
    R16,
    R32,
    R64,
    W8,
    W16,
    W32,
    W64,
    Event,
    Mfc0,
    Mtc0,
    Tlb,
    Eret,
    Exception,
    Cache,
    Unhandled,
    Defaut,
}

impl S {
    fn off(self) -> i32 {
        (match self {
            S::R8 => offset_of!(Slow, r8),
            S::R16 => offset_of!(Slow, r16),
            S::R32 => offset_of!(Slow, r32),
            S::R64 => offset_of!(Slow, r64),
            S::W8 => offset_of!(Slow, w8),
            S::W16 => offset_of!(Slow, w16),
            S::W32 => offset_of!(Slow, w32),
            S::W64 => offset_of!(Slow, w64),
            S::Event => offset_of!(Slow, event),
            S::Mfc0 => offset_of!(Slow, mfc0),
            S::Mtc0 => offset_of!(Slow, mtc0),
            S::Tlb => offset_of!(Slow, tlb),
            S::Eret => offset_of!(Slow, eret),
            S::Exception => offset_of!(Slow, exception),
            S::Cache => offset_of!(Slow, cache),
            S::Unhandled => offset_of!(Slow, unhandled),
            S::Defaut => offset_of!(Slow, defaut),
        }) as i32
    }
}

fn tr() -> MemFlags {
    MemFlags::trusted()
}
/// Mémoire du jeu : jamais de faute (les pages absentes passent par le chemin lent).
fn gm() -> MemFlags {
    MemFlags::new().with_notrap()
}

struct E<'a> {
    p: &'a Program,
    r: &'a Region,
    b: FunctionBuilder<'a>,
    cc: CallConv,
    c: Value,
    labels: HashMap<u32, Block>,
    dispatch: Block,
    sigs: HashMap<(Vec<Type>, Vec<Type>), SigRef>,
    /// Registres gardés dans des variables (0..31 GPR, 32 HI, 33 LO) : écrits dans `Cpu` avant tout appel
    /// ou retour, relus après un appel.
    vars: [Option<Variable>; 34],
    /// Registres que la région peut modifier : les seuls à réécrire dans `Cpu`.
    dirty: [bool; 34],
    base: u32,
    /// Numéro de la région traduite, noté dans chaque cadre d'appel.
    ri: u32,
    /// CU1 déjà vérifié depuis le début du bloc et le dernier appel (un appel peut changer de fil).
    cu1_vu: bool,
    /// Adresse du saut quand l'instruction émise est sa case de délai.
    saut: Option<u32>,
    /// Adresse de l'instruction émise (défaut du TLB sur une donnée).
    ici: u32,
    /// Fin des instructions déjà comptées (voir `avance`).
    fin: u32,
}

/// Ce qu'un appel vers l'hôte peut lire ou changer dans les registres MIPS.
#[derive(Clone, Copy, PartialEq)]
enum Sync {
    /// Tout (exceptions, événements : un autre fil peut tourner).
    Full,
    /// Seulement HI et LO écrits (divisions).
    HiLo,
    None,
}

/// Où va le flot après une instruction.
enum Fall {
    Linear,
    Label(u32),
    Return(u32),
    Unhandled(u32),
}

impl<'a> E<'a> {
    fn new(p: &'a Program, ri: usize, mut b: FunctionBuilder<'a>, cc: CallConv, registres: bool) -> Self {
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let c = b.block_params(entry)[0];
        let pc = b.block_params(entry)[1];
        let dispatch = b.create_block();
        b.append_block_param(dispatch, I32);
        let r = &p.regions[ri];
        let mut labels = HashMap::new();
        for &l in &r.labels {
            labels.insert(l, b.create_block());
        }
        // Registres cités par les instructions de la région (en plus large : tous les champs rs/rt/rd).
        let mut used = [false; 34];
        used[31] = true;
        for &a in &r.insns {
            if let Some(w) = p.images[r.image].word(a) {
                let i = I(w);
                used[i.rs()] = true;
                used[i.rt()] = true;
                used[i.rd()] = true;
                if i.op() == 0 && matches!(i.funct(), 0x10..=0x1F) {
                    used[32] = true;
                    used[33] = true;
                }
            }
        }
        used[0] = false;
        if !registres {
            used = [false; 34];
        }
        // Registres écrits (au sens large : toute destination possible d'une instruction de la région).
        let mut dirty = [false; 34];
        for &a in &r.insns {
            if let Some(w) = p.images[r.image].word(a) {
                let i = I(w);
                if let Some(d) = crate::isa::writes(i) {
                    dirty[d] = true;
                }
                match i.op() {
                    0x03 => dirty[31] = true,
                    0x01 if i.rt() & 0x10 != 0 => dirty[31] = true,
                    0x38 | 0x3C => dirty[i.rt()] = true,
                    0x00 if matches!(i.funct(), 0x11 | 0x13 | 0x18..=0x1F) => {
                        dirty[32] = true;
                        dirty[33] = true;
                    }
                    _ => {}
                }
            }
        }
        dirty[0] = false;
        let mut vars = [None; 34];
        // Chargement des registres dans le bloc d'entrée, avant l'aiguillage.
        let mut e = E { p, r, b, cc, c, labels, dispatch, sigs: HashMap::new(), vars, dirty, base: 0, ri: 0, cu1_vu: false, saut: None, ici: 0, fin: 0 };
        for (n, &u) in used.iter().enumerate() {
            if u {
                let v = e.b.declare_var(I64);
                let x = e.b.ins().load(I64, tr(), c, reg_off(n));
                e.b.def_var(v, x);
                vars[n] = Some(v);
            }
        }
        e.vars = vars;
        e.b.ins().jump(dispatch, &[pc.into()]);
        e
    }

    fn flush(&mut self) {
        for n in 1..34 {
            if !self.dirty[n] {
                continue;
            }
            if let Some(v) = self.vars[n] {
                let x = self.b.use_var(v);
                self.b.ins().store(tr(), x, self.c, reg_off(n));
            }
        }
    }
    fn reload(&mut self) {
        for n in 1..34 {
            if let Some(v) = self.vars[n] {
                let x = self.b.ins().load(I64, tr(), self.c, reg_off(n));
                self.b.def_var(v, x);
            }
        }
    }
    /// Retour vers l'appelant (les registres sont d'abord rangés dans `Cpu`).
    fn ret(&mut self, v: Value) {
        self.flush();
        self.b.ins().return_(&[v]);
    }

    fn word(&self, a: u32) -> Option<u32> {
        self.p.images[self.r.image].word(a)
    }

    // ------------------------------------------------------------ appels

    fn sig(&mut self, params: &[Type], rets: &[Type]) -> SigRef {
        let k = (params.to_vec(), rets.to_vec());
        if let Some(&s) = self.sigs.get(&k) {
            return s;
        }
        let mut sig = Signature::new(self.cc);
        // Petits entiers étendus à 32 bits comme l'attend l'interface C.
        let ext = |t: Type| if t == I8 || t == I16 { AbiParam::new(t).uext() } else { AbiParam::new(t) };
        sig.params.extend(params.iter().map(|&t| ext(t)));
        sig.returns.extend(rets.iter().map(|&t| ext(t)));
        let s = self.b.import_signature(sig);
        self.sigs.insert(k, s);
        s
    }

    fn call_ptr(&mut self, f: Value, params: &[Type], rets: &[Type], args: &[Value], sync: Sync) -> Option<Value> {
        let s = self.sig(params, rets);
        if sync == Sync::Full {
            self.flush();
        }
        let inst = self.b.ins().call_indirect(s, f, args);
        let r = self.b.inst_results(inst).first().copied();
        if sync == Sync::Full {
            self.cu1_vu = false;
        }
        match sync {
            Sync::Full => self.reload(),
            Sync::HiLo => {
                for n in [32, 33] {
                    if let Some(v) = self.vars[n] {
                        let x = self.b.ins().load(I64, tr(), self.c, reg_off(n));
                        self.b.def_var(v, x);
                    }
                }
            }
            Sync::None => {}
        }
        r
    }

    fn slow(&mut self, f: S, params: &[Type], rets: &[Type], args: &[Value]) -> Option<Value> {
        let sp = self.b.ins().load(I64, tr(), self.c, SLOW);
        let fp = self.b.ins().load(I64, tr(), sp, f.off());
        // Accès mémoire lents : le moteur ne touche ni aux registres, ni aux fils.
        let sync = if matches!(f, S::R8 | S::R16 | S::R32 | S::R64 | S::W8 | S::W16 | S::W32 | S::W64 | S::Defaut) { Sync::None } else { Sync::Full };
        self.call_ptr(fp, params, rets, args, sync)
    }

    /// Cycles comptés d'avance quand rien n'est encore exécuté à partir de `a`. Un bloc est compté à son entrée, et ses bornes
    /// dépendent de l'ordre de découverte : l'hôte ne doit voir que l'heure exacte de l'instruction, sinon le même jeu
    /// diverge d'un lancement à l'autre (GoldenEye).
    fn avance(&self, a: u32) -> i64 {
        self.fin.saturating_sub(a) as i64 / 4 * CYCLES_PAR_INSTRUCTION
    }
    /// Rend `n` cycles au budget (les reprend s'il est négatif).
    fn rendre(&mut self, n: i64) {
        if n != 0 {
            let cy = self.b.ins().load(I64, tr(), self.c, CYCLES);
            let cy = self.b.ins().iadd_imm(cy, n);
            self.b.ins().store(tr(), cy, self.c, CYCLES);
        }
    }
    /// `slow` à l'heure exacte de l'instruction en cours.
    fn a_l_heure(&mut self, f: S, params: &[Type], rets: &[Type], args: &[Value]) -> Option<Value> {
        let n = self.avance(self.ici + 4);
        self.rendre(n);
        let r = self.slow(f, params, rets, args);
        self.rendre(-n);
        r
    }

    fn help(&mut self, k: usize, params: &[Type], rets: &[Type], args: &[Value]) -> Option<Value> {
        let hp = self.b.ins().load(I64, tr(), self.c, HELP);
        let fp = self.b.ins().load(I64, tr(), hp, (k * 8) as i32);
        let sync = match k {
            aide::CALL_REGION | aide::CALL_DYN => Sync::Full,
            aide::DIV | aide::DIVU | aide::DDIV | aide::DDIVU => Sync::HiLo,
            _ => Sync::None,
        };
        self.call_ptr(fp, params, rets, args, sync)
    }

    fn i32c(&mut self, v: u32) -> Value {
        self.b.ins().iconst(I32, v as i32 as i64)
    }
    fn i64c(&mut self, v: u64) -> Value {
        self.b.ins().iconst(I64, v as i64)
    }

    /// Rend `r` (adresse MIPS) si elle diffère de `expect`, sinon continue dans un nouveau bloc.
    fn ret_if_ne(&mut self, r: Value, expect: u32) {
        let ret = self.b.create_block();
        let cont = self.b.create_block();
        let ne = self.b.ins().icmp_imm(IntCC::NotEqual, r, expect as i32 as i64);
        self.b.ins().brif(ne, ret, &[], cont, &[]);
        self.b.set_cold_block(ret);
        self.b.switch_to_block(ret);
        self.ret(r);
        self.b.switch_to_block(cont);
    }

    /// Résultat encodé d'une aide d'appel : `AUCUNE` pour continuer, sinon l'adresse à rendre.
    fn ret_if_some(&mut self, x: Value) {
        let ret = self.b.create_block();
        let cont = self.b.create_block();
        let some = self.b.ins().icmp_imm(IntCC::NotEqual, x, -1);
        self.b.ins().brif(some, ret, &[], cont, &[]);
        self.b.switch_to_block(ret);
        let v = self.b.ins().ireduce(I32, x);
        self.ret(v);
        self.b.switch_to_block(cont);
    }

    // ------------------------------------------------------------ registres

    fn gr(&mut self, n: usize) -> Value {
        match (n, self.vars[n]) {
            (0, _) => self.b.ins().iconst(I64, 0),
            (_, Some(v)) => self.b.use_var(v),
            _ => self.b.ins().load(I64, tr(), self.c, reg_off(n)),
        }
    }
    fn sr(&mut self, n: usize, x: Value) {
        match (n, self.vars[n]) {
            (0, _) => {}
            (_, Some(v)) => self.b.def_var(v, x),
            _ => {
                self.b.ins().store(tr(), x, self.c, reg_off(n));
            }
        }
    }
    fn g32(&mut self, n: usize) -> Value {
        if n == 0 {
            return self.b.ins().iconst(I32, 0);
        }
        let x = self.gr(n);
        self.b.ins().ireduce(I32, x)
    }
    fn sx(&mut self, v: Value) -> Value {
        self.b.ins().sextend(I64, v)
    }
    /// rd = sx(v32)
    fn sr32(&mut self, n: usize, v: Value) {
        if n != 0 {
            let x = self.sx(v);
            self.sr(n, x);
        }
    }
    fn bool64(&mut self, v: Value) -> Value {
        self.b.ins().uextend(I64, v)
    }

    // ------------------------------------------------------------ mémoire

    fn page(&mut self, a: Value, write: bool) -> Value {
        let tbl = self.b.ins().load(I64, tr(), self.c, if write { WPAGES } else { RPAGES });
        let idx = self.b.ins().ushr_imm(a, 12);
        let idx = self.b.ins().uextend(I64, idx);
        let off = self.b.ins().ishl_imm(idx, 3);
        let at = self.b.ins().iadd(tbl, off);
        self.b.ins().load(I64, tr(), at, 0)
    }

    /// Adresse hôte dans la page `pg` : (a & 0xFFF & mask) ^ xor.
    fn host(&mut self, pg: Value, a: Value, mask: u32, xor: u32) -> Value {
        let o = self.b.ins().band_imm(a, (0xFFF & mask) as i64);
        let o = if xor != 0 { self.b.ins().bxor_imm(o, xor as i64) } else { o };
        let o = self.b.ins().uextend(I64, o);
        self.b.ins().iadd(pg, o)
    }

    /// Chemin lent d'un accès aux données : hors de KSEG0/1, l'hôte lève le défaut du TLB s'il y a lieu, puis on continue ici.
    /// Le gestionnaire du jeu rend les registres tels quels : rien n'est relu, et seul le pointeur de pile, dont il peut se servir,
    /// est rangé avant (les ranger tous à chaque accès coûtait 40 % de temps de plus au code de tous les jeux).
    /// `suivi` : l'accès lent qui vient ensuite reprend lui-même les cycles rendus (voir `Cpu::avance`).
    fn defaut(&mut self, a: Value, write: bool, suivi: bool) {
        if let Some(v) = self.vars[29].filter(|_| self.dirty[29]) {
            let x = self.b.use_var(v);
            self.b.ins().store(tr(), x, self.c, reg_off(29));
        }
        let epc = self.saut.unwrap_or(self.ici);
        let n = self.avance(self.ici + 4);
        let code = if write { 3 } else { 2 } | if self.saut.is_some() { 0x100 } else { 0 } | if suivi { (n as u32) << 16 } else { 0 };
        if !suivi {
            self.rendre(n);
        }
        let (c, pv, cv) = (self.c, self.i32c(epc), self.i32c(code));
        self.slow(S::Defaut, &[I64, I32, I32, I32], &[], &[c, pv, a, cv]);
        if !suivi {
            self.rendre(-n);
        }
    }

    /// Même contrôle avant une aide qui fait elle-même l'accès (LWL, SWR…).
    fn posee(&mut self, a: Value, write: bool) {
        let pg = self.page(a, write);
        let lent = self.b.create_block();
        let cont = self.b.create_block();
        self.b.ins().brif(pg, cont, &[], lent, &[]);
        self.b.set_cold_block(lent);
        self.b.switch_to_block(lent);
        self.defaut(a, write, false);
        self.b.ins().jump(cont, &[]);
        self.b.switch_to_block(cont);
    }

    /// Lecture de `ty` (I8, I16, I32, I64) : chemin rapide par la table des pages, sinon aide lente.
    fn load(&mut self, a: Value, ty: Type) -> Value {
        let pg = self.page(a, false);
        let fast = self.b.create_block();
        let slow = self.b.create_block();
        let join = self.b.create_block();
        self.b.append_block_param(join, ty);
        self.b.ins().brif(pg, fast, &[], slow, &[]);
        self.b.switch_to_block(fast);
        let v = match ty {
            I8 => {
                let h = self.host(pg, a, !0, 3);
                self.b.ins().load(I8, gm(), h, 0)
            }
            I16 => {
                let h = self.host(pg, a, !0, 2);
                self.b.ins().load(I16, gm(), h, 0)
            }
            I32 => {
                let h = self.host(pg, a, !3, 0);
                self.b.ins().load(I32, gm(), h, 0)
            }
            _ => {
                let h = self.host(pg, a, !7, 0);
                let hi = self.b.ins().load(I32, gm(), h, 0);
                let lo = self.b.ins().load(I32, gm(), h, 4);
                let hi = self.b.ins().uextend(I64, hi);
                let lo = self.b.ins().uextend(I64, lo);
                let hi = self.b.ins().ishl_imm(hi, 32);
                self.b.ins().bor(hi, lo)
            }
        };
        self.b.ins().jump(join, &[v.into()]);
        self.b.set_cold_block(slow);
        self.b.switch_to_block(slow);
        self.defaut(a, false, true);
        let (f, m) = match ty {
            I8 => (S::R8, !0u32),
            I16 => (S::R16, !1),
            I32 => (S::R32, !3),
            _ => (S::R64, !7),
        };
        let am = self.b.ins().band_imm(a, m as i32 as i64);
        let c = self.c;
        let v = self.slow(f, &[I64, I32], &[ty], &[c, am]).unwrap();
        self.b.ins().jump(join, &[v.into()]);
        self.b.switch_to_block(join);
        self.b.block_params(join)[0]
    }

    fn store(&mut self, a: Value, v: Value, ty: Type) {
        let pg = self.page(a, true);
        let fast = self.b.create_block();
        let slow = self.b.create_block();
        let join = self.b.create_block();
        self.b.ins().brif(pg, fast, &[], slow, &[]);
        self.b.switch_to_block(fast);
        match ty {
            I8 => {
                let h = self.host(pg, a, !0, 3);
                self.b.ins().store(gm(), v, h, 0);
            }
            I16 => {
                let h = self.host(pg, a, !1, 2);
                self.b.ins().store(gm(), v, h, 0);
            }
            I32 => {
                let h = self.host(pg, a, !3, 0);
                self.b.ins().store(gm(), v, h, 0);
            }
            _ => {
                let h = self.host(pg, a, !7, 0);
                let hi = self.b.ins().ushr_imm(v, 32);
                let hi = self.b.ins().ireduce(I32, hi);
                let lo = self.b.ins().ireduce(I32, v);
                self.b.ins().store(gm(), hi, h, 0);
                self.b.ins().store(gm(), lo, h, 4);
            }
        }
        self.b.ins().jump(join, &[]);
        self.b.set_cold_block(slow);
        self.b.switch_to_block(slow);
        self.defaut(a, true, true);
        let (f, m) = match ty {
            I8 => (S::W8, !0u32),
            I16 => (S::W16, !1),
            I32 => (S::W32, !3),
            _ => (S::W64, !7),
        };
        let am = self.b.ins().band_imm(a, m as i32 as i64);
        let c = self.c;
        self.slow(f, &[I64, I32, ty], &[], &[c, am, v]);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }

    // ------------------------------------------------------------ flottants

    /// Adresse et décalage d'un FPR : en mode FR = 0, le simple impair est la moitié haute du pair précédent.
    fn fpr(&mut self, i: usize, double: bool) -> (Value, i32) {
        if i & 1 == 0 {
            return (self.c, FPR + 8 * i as i32);
        }
        let fr = self.b.ins().load(I8, tr(), self.c, FR);
        let a1 = self.i64c(8 * i as u64);
        let a0 = self.i64c(8 * (i & !1) as u64 + if double { 0 } else { 4 });
        let off = self.b.ins().select(fr, a1, a0);
        (self.b.ins().iadd(self.c, off), FPR)
    }
    fn fget(&mut self, i: usize, ty: Type) -> Value {
        let (base, off) = self.fpr(i, ty == F64 || ty == I64);
        self.b.ins().load(ty, tr(), base, off)
    }
    fn fset(&mut self, i: usize, v: Value) {
        let ty = self.b.func.dfg.value_type(v);
        let (base, off) = self.fpr(i, ty == F64 || ty == I64);
        self.b.ins().store(tr(), v, base, off);
    }
    fn set_cc(&mut self, bit: Value) {
        let f = self.b.ins().load(I32, tr(), self.c, FCR31);
        let f = self.b.ins().band_imm(f, !(1i64 << 23));
        let b = self.b.ins().uextend(I32, bit);
        let b = self.b.ins().ishl_imm(b, 23);
        let f = self.b.ins().bor(f, b);
        self.b.ins().store(tr(), f, self.c, FCR31);
    }
    fn cc(&mut self) -> Value {
        let f = self.b.ins().load(I32, tr(), self.c, FCR31);
        let f = self.b.ins().band_imm(f, 1 << 23);
        self.b.ins().icmp_imm(IntCC::NotEqual, f, 0)
    }
    /// Conversion vers un entier ; NaN ou hors bornes : la valeur maximale, comme le R4300 sans exception.
    fn to_int(&mut self, x: Value, ty: Type) -> Value {
        let (lo, hi, max) = if ty == I32 { (-2147483648.0, 2147483648.0, 0x7FFF_FFFFi64) } else { (-9.223372036854776e18, 9.223372036854776e18, i64::MAX) };
        let lo = self.b.ins().f64const(lo);
        let hi = self.b.ins().f64const(hi);
        let a = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, x, lo);
        let b = self.b.ins().fcmp(FloatCC::LessThan, x, hi);
        let ok = self.b.ins().band(a, b);
        let v = self.b.ins().fcvt_to_sint_sat(ty, x);
        let m = self.b.ins().iconst(ty, max);
        self.b.ins().select(ok, v, m)
    }

    // ------------------------------------------------------------ flot

    fn exc(&mut self, a: u32, code: u32) {
        let c = self.c;
        let av = self.i32c(a);
        let cv = self.i32c(code);
        let n = self.avance(a + 4);
        self.rendre(n);
        let x = self.slow(S::Exception, &[I64, I32, I32], &[I32], &[c, av, cv]).unwrap();
        self.ret_if_ne(x, a + 4);
        self.rendre(-n);
    }

    fn unhandled(&mut self, a: u32) {
        self.rendre(self.avance(a));
        let c = self.c;
        let av = self.i32c(a);
        let x = self.slow(S::Unhandled, &[I64, I32], &[I32], &[c, av]).unwrap();
        self.ret(x);
    }

    fn ret_const(&mut self, a: u32) {
        let v = self.i32c(a);
        self.ret(v);
    }

    /// Événement au point `pc` (budget épuisé) ; on rend la main si l'hôte veut aller ailleurs.
    fn event(&mut self, pc: u32) {
        let c = self.c;
        let pv = self.i32c(pc);
        let r = self.slow(S::Event, &[I64, I32], &[I32], &[c, pv]).unwrap();
        // Code vu par le TLB : sa page a pu être retirée pendant l'événement, l'aiguillage revérifie (aucune adresse n'est impaire).
        self.ret_if_ne(r, if pc >> 30 == 2 { pc } else { 1 });
    }

    /// Saut calculé (`jr`) vers `t` : événements dus servis avant d'y aller.
    fn evenement_vers(&mut self, t: Value) {
        let cy = self.b.ins().load(I64, tr(), self.c, CYCLES);
        let ev = self.b.create_block();
        let cont = self.b.create_block();
        let le = self.b.ins().icmp_imm(IntCC::SignedLessThanOrEqual, cy, 0);
        self.b.ins().brif(le, ev, &[], cont, &[]);
        self.b.set_cold_block(ev);
        self.b.switch_to_block(ev);
        let c = self.c;
        let r = self.slow(S::Event, &[I64, I32], &[I32], &[c, t]).unwrap();
        self.ret(r);
        self.b.switch_to_block(cont);
    }

    /// Décompte du budget ; avec `check`, appel de l'hôte quand il est épuisé.
    fn tick(&mut self, n: i64, pc: u32, check: bool) {
        let cy = self.b.ins().load(I64, tr(), self.c, CYCLES);
        let cy = if n != 0 { self.b.ins().iadd_imm(cy, -n) } else { cy };
        if n != 0 {
            self.b.ins().store(tr(), cy, self.c, CYCLES);
        }
        if check {
            let ev = self.b.create_block();
            let cont = self.b.create_block();
            let le = self.b.ins().icmp_imm(IntCC::SignedLessThanOrEqual, cy, 0);
            self.b.ins().brif(le, ev, &[], cont, &[]);
            self.b.set_cold_block(ev);
            self.b.switch_to_block(ev);
            self.event(pc);
            self.b.ins().jump(cont, &[]);
            self.b.switch_to_block(cont);
        }
    }

    /// Saut vers `t` (termine le bloc) : local si c'est une étiquette, sinon rendu à l'appelant.
    ///
    /// Un saut en arrière sert les événements dus, que sa cible soit dans la région ou non : les interruptions
    /// tombent au même endroit quel que soit le découpage en régions (qui dépend de l'ordre de découverte).
    fn goto(&mut self, from: u32, t: u32) {
        if t == from && self.word(from + 4) == Some(0) {
            // `b .` : on passe directement au prochain événement.
            let z = self.i64c(0);
            self.b.ins().store(tr(), z, self.c, CYCLES);
            self.event(t);
        } else if t <= from {
            // Boucle à cheval sur deux pages du TLB : l'image ne contient pas toujours l'autre, on ne la reconnaît jamais.
            let entiere = t >> 30 == 2 || t >> 12 == (from + 4) >> 12;
            if entiere && from - t == 8 && self.word(t).is_some_and(|w| w >> 26 == 3) && self.word(t + 4) == Some(0) && self.word(from + 4) == Some(0) {
                let c = self.c;
                self.help(aide::REPOS, &[I64], &[], &[c]);
            }
            if let Some(l) = if entiere { attente_memoire(|a| self.word(a), t, from) } else { None } {
                // Toutes les cases relues sont en RDRAM : elles ne changent qu'à un événement, on y passe.
                let mut ok = None;
                for (base, off) in l {
                    let b = self.g32(base);
                    let a = self.b.ins().iadd_imm(b, off as i64);
                    // KSEG0 et KSEG1, 8 premiers Mo.
                    let m = self.b.ins().band_imm(a, 0xDF80_0000u32 as i32 as i64);
                    let r = self.b.ins().icmp_imm(IntCC::Equal, m, 0x8000_0000u32 as i32 as i64);
                    ok = Some(ok.map_or(r, |o| self.b.ins().band(o, r)));
                }
                if let Some(ok) = ok {
                    let cy = self.b.ins().load(I64, tr(), self.c, CYCLES);
                    let z = self.i64c(0);
                    let v = self.b.ins().select(ok, z, cy);
                    self.b.ins().store(tr(), v, self.c, CYCLES);
                }
            }
            self.tick(0, t, true);
        }
        if let Some(&blk) = self.labels.get(&t) {
            self.b.ins().jump(blk, &[]);
        } else {
            self.ret_const(t);
        }
    }

    /// Appel de `t` ; on continue ensuite dans le bloc courant.
    fn call(&mut self, t: u32, ret: u32) {
        let c = self.c;
        let tv = self.i32c(t);
        let rv = self.i32c(ret);
        let moi = self.i32c(self.ri);
        let x = match self.p.seedmap.get(&(t, self.r.image)) {
            Some(&ri) => {
                let gens = self.b.ins().load(I64, tr(), self.c, GENS);
                let mut g = self.i32c(0);
                for bk in banks(&self.p.regions[ri]) {
                    let v = self.b.ins().load(I32, tr(), gens, (bk * 4) as i32);
                    g = self.b.ins().iadd(g, v);
                }
                let riv = self.i32c(ri as u32 + self.base);
                self.help(aide::CALL_REGION, &[I64, I32, I32, I32, I32, I32], &[I64], &[c, riv, g, tv, rv, moi]).unwrap()
            }
            None => self.help(aide::CALL_DYN, &[I64, I32, I32, I32], &[I64], &[c, tv, rv, moi]).unwrap(),
        };
        self.ret_if_some(x);
    }

    fn fall(&self, next: u32) -> Fall {
        if self.r.insns.contains(&next) {
            if self.r.labels.contains(&next) {
                Fall::Label(next)
            } else {
                Fall::Linear
            }
        } else if self.r.bad.contains(&next) {
            Fall::Unhandled(next)
        } else {
            // Hors de la région (ou au bord des pages connues de l'image) : l'aiguillage prend la suite,
            // et récolte le code s'il n'existe pas encore.
            Fall::Return(next)
        }
    }

    /// Applique `fall` ; vrai si le bloc est terminé.
    fn do_fall(&mut self, next: u32) -> bool {
        match self.fall(next) {
            Fall::Linear => false,
            Fall::Label(l) => {
                let blk = self.labels[&l];
                self.b.ins().jump(blk, &[]);
                true
            }
            Fall::Return(a) => {
                self.ret_const(a);
                true
            }
            Fall::Unhandled(a) => {
                self.unhandled(a);
                true
            }
        }
    }

    fn branch_cond(&mut self, i: I) -> Value {
        let (rs, rt) = (i.rs(), i.rt());
        match i.op() {
            0x04 | 0x14 | 0x05 | 0x15 => {
                let s = self.gr(rs);
                let t = self.gr(rt);
                let cc = if matches!(i.op(), 0x04 | 0x14) { IntCC::Equal } else { IntCC::NotEqual };
                self.b.ins().icmp(cc, s, t)
            }
            0x06 | 0x16 => {
                let s = self.gr(rs);
                self.b.ins().icmp_imm(IntCC::SignedLessThanOrEqual, s, 0)
            }
            0x07 | 0x17 => {
                let s = self.gr(rs);
                self.b.ins().icmp_imm(IntCC::SignedGreaterThan, s, 0)
            }
            0x01 => {
                let s = self.gr(rs);
                let cc = if rt & 1 == 0 { IntCC::SignedLessThan } else { IntCC::SignedGreaterThanOrEqual };
                self.b.ins().icmp_imm(cc, s, 0)
            }
            0x11 => {
                let c = self.cc();
                if i.rt() & 1 != 0 {
                    c
                } else {
                    self.b.ins().bxor_imm(c, 1)
                }
            }
            _ => unreachable!(),
        }
    }

    // ------------------------------------------------------------ instructions

    fn addr(&mut self, i: I) -> Value {
        let s = self.g32(i.rs());
        self.b.ins().iadd_imm(s, i.simm() as i64)
    }

    /// Trappe si `cond` : exception 13.
    fn trap_if(&mut self, a: u32, cond: Value) {
        let t = self.b.create_block();
        let cont = self.b.create_block();
        self.b.ins().brif(cond, t, &[], cont, &[]);
        self.b.set_cold_block(t);
        self.b.switch_to_block(t);
        self.exc(a, 13);
        self.b.ins().jump(cont, &[]);
        self.b.switch_to_block(cont);
    }

    /// Instruction sans effet sur le flot. `false` : inconnue.
    /// Status.CU1 nul : exception « coprocesseur inutilisable », puis reprise ici.
    fn cu1(&mut self, a: u32) {
        if self.cu1_vu {
            return;
        }
        let v = self.b.ins().load(I8, tr(), self.c, CU1);
        let ok = self.b.create_block();
        let non = self.b.create_block();
        self.b.ins().brif(v, ok, &[], non, &[]);
        self.b.set_cold_block(non);
        self.b.switch_to_block(non);
        let (epc, code) = match self.saut {
            Some(s) => (s, 11 | 0x100),
            None => (a, 11),
        };
        let c = self.c;
        let av = self.i32c(epc);
        let cv = self.i32c(code);
        let n = self.avance(epc);
        self.rendre(n);
        let x = self.slow(S::Exception, &[I64, I32, I32], &[I32], &[c, av, cv]).unwrap();
        self.ret_if_ne(x, epc);
        self.rendre(-n);
        self.b.ins().jump(ok, &[]);
        self.b.switch_to_block(ok);
        self.cu1_vu = true;
    }

    fn simple(&mut self, a: u32, i: I) -> bool {
        self.ici = a;
        if matches!(i.op(), 0x11 | 0x31 | 0x35 | 0x39 | 0x3D) {
            self.cu1(a);
        }
        let (rs, rt, rd) = (i.rs(), i.rt(), i.rd());
        let sa = i.sa() as i64;
        let simm = i.simm() as i64;
        let c = self.c;
        match i.op() {
            0x00 => match i.funct() {
                0x00 | 0x02 | 0x03 => {
                    if i.0 == 0 || rd == 0 {
                        return true;
                    }
                    let v = match i.funct() {
                        0x00 => {
                            let t = self.g32(rt);
                            self.b.ins().ishl_imm(t, sa)
                        }
                        0x02 => {
                            let t = self.g32(rt);
                            self.b.ins().ushr_imm(t, sa)
                        }
                        _ => {
                            let t = self.gr(rt);
                            let t = self.b.ins().sshr_imm(t, sa);
                            self.b.ins().ireduce(I32, t)
                        }
                    };
                    self.sr32(rd, v);
                }
                0x04 | 0x06 | 0x07 => {
                    let s = self.g32(rs);
                    let n = self.b.ins().band_imm(s, 31);
                    let v = match i.funct() {
                        0x04 => {
                            let t = self.g32(rt);
                            self.b.ins().ishl(t, n)
                        }
                        0x06 => {
                            let t = self.g32(rt);
                            self.b.ins().ushr(t, n)
                        }
                        _ => {
                            let t = self.gr(rt);
                            let t = self.b.ins().sshr(t, n);
                            self.b.ins().ireduce(I32, t)
                        }
                    };
                    self.sr32(rd, v);
                }
                0x0C => self.exc(a, 8),
                0x0D => self.exc(a, 9),
                0x0F => {}
                0x10 => {
                    let v = self.gr(32);
                    self.sr(rd, v);
                }
                0x11 => {
                    let v = self.gr(rs);
                    self.sr(32, v);
                }
                0x12 => {
                    let v = self.gr(33);
                    self.sr(rd, v);
                }
                0x13 => {
                    let v = self.gr(rs);
                    self.sr(33, v);
                }
                0x14 | 0x16 | 0x17 => {
                    let s = self.gr(rs);
                    let n = self.b.ins().band_imm(s, 63);
                    let t = self.gr(rt);
                    let v = match i.funct() {
                        0x14 => self.b.ins().ishl(t, n),
                        0x16 => self.b.ins().ushr(t, n),
                        _ => self.b.ins().sshr(t, n),
                    };
                    self.sr(rd, v);
                }
                0x18 | 0x19 => {
                    let s = self.g32(rs);
                    let t = self.g32(rt);
                    let (s, t) = if i.funct() == 0x18 {
                        (self.b.ins().sextend(I64, s), self.b.ins().sextend(I64, t))
                    } else {
                        (self.b.ins().uextend(I64, s), self.b.ins().uextend(I64, t))
                    };
                    let p = self.b.ins().imul(s, t);
                    let lo = self.b.ins().ireduce(I32, p);
                    let lo = self.sx(lo);
                    let hi = self.b.ins().ushr_imm(p, 32);
                    let hi = self.b.ins().ireduce(I32, hi);
                    let hi = self.sx(hi);
                    self.sr(33, lo);
                    self.sr(32, hi);
                }
                0x1C | 0x1D => {
                    let s = self.gr(rs);
                    let t = self.gr(rt);
                    let lo = self.b.ins().imul(s, t);
                    let hi = if i.funct() == 0x1C { self.b.ins().smulhi(s, t) } else { self.b.ins().umulhi(s, t) };
                    self.sr(33, lo);
                    self.sr(32, hi);
                }
                0x1A | 0x1B | 0x1E | 0x1F => {
                    let k = match i.funct() {
                        0x1A => aide::DIV,
                        0x1B => aide::DIVU,
                        0x1E => aide::DDIV,
                        _ => aide::DDIVU,
                    };
                    let s = self.gr(rs);
                    let t = self.gr(rt);
                    self.help(k, &[I64, I64, I64], &[], &[c, s, t]);
                }
                0x20..=0x23 => {
                    let s = self.g32(rs);
                    let t = self.g32(rt);
                    let v = if i.funct() <= 0x21 { self.b.ins().iadd(s, t) } else { self.b.ins().isub(s, t) };
                    self.sr32(rd, v);
                }
                0x24..=0x27 => {
                    let s = self.gr(rs);
                    let t = self.gr(rt);
                    let v = match i.funct() {
                        0x24 => self.b.ins().band(s, t),
                        0x25 => self.b.ins().bor(s, t),
                        0x26 => self.b.ins().bxor(s, t),
                        _ => {
                            let o = self.b.ins().bor(s, t);
                            self.b.ins().bnot(o)
                        }
                    };
                    self.sr(rd, v);
                }
                0x2A | 0x2B => {
                    let s = self.gr(rs);
                    let t = self.gr(rt);
                    let v = self.b.ins().icmp(if i.funct() == 0x2A { IntCC::SignedLessThan } else { IntCC::UnsignedLessThan }, s, t);
                    let v = self.bool64(v);
                    self.sr(rd, v);
                }
                0x2C..=0x2F => {
                    let s = self.gr(rs);
                    let t = self.gr(rt);
                    let v = if i.funct() <= 0x2D { self.b.ins().iadd(s, t) } else { self.b.ins().isub(s, t) };
                    self.sr(rd, v);
                }
                0x30..=0x36 => {
                    let s = self.gr(rs);
                    let t = self.gr(rt);
                    let cc = match i.funct() {
                        0x30 => IntCC::SignedGreaterThanOrEqual,
                        0x31 => IntCC::UnsignedGreaterThanOrEqual,
                        0x32 => IntCC::SignedLessThan,
                        0x33 => IntCC::UnsignedLessThan,
                        0x34 => IntCC::Equal,
                        _ => IntCC::NotEqual,
                    };
                    let v = self.b.ins().icmp(cc, s, t);
                    self.trap_if(a, v);
                }
                0x38 | 0x3A | 0x3B | 0x3C | 0x3E | 0x3F => {
                    let t = self.gr(rt);
                    let n = if i.funct() >= 0x3C { sa + 32 } else { sa };
                    let v = match i.funct() {
                        0x38 | 0x3C => self.b.ins().ishl_imm(t, n),
                        0x3A | 0x3E => self.b.ins().ushr_imm(t, n),
                        _ => self.b.ins().sshr_imm(t, n),
                    };
                    self.sr(rd, v);
                }
                _ => return false,
            },
            0x01 => {
                let s = self.gr(rs);
                let cc = match rt {
                    0x08 => IntCC::SignedGreaterThanOrEqual,
                    0x09 => IntCC::UnsignedGreaterThanOrEqual,
                    0x0A => IntCC::SignedLessThan,
                    0x0B => IntCC::UnsignedLessThan,
                    0x0C => IntCC::Equal,
                    0x0E => IntCC::NotEqual,
                    _ => return false,
                };
                let v = self.b.ins().icmp_imm(cc, s, simm);
                self.trap_if(a, v);
            }
            0x08 | 0x09 => {
                let s = self.g32(rs);
                let v = self.b.ins().iadd_imm(s, simm);
                self.sr32(rt, v);
            }
            0x0A | 0x0B => {
                let s = self.gr(rs);
                let v = self.b.ins().icmp_imm(if i.op() == 0x0A { IntCC::SignedLessThan } else { IntCC::UnsignedLessThan }, s, simm);
                let v = self.bool64(v);
                self.sr(rt, v);
            }
            0x0C..=0x0E => {
                let s = self.gr(rs);
                let im = i.imm() as i64;
                let v = match i.op() {
                    0x0C => self.b.ins().band_imm(s, im),
                    0x0D => self.b.ins().bor_imm(s, im),
                    _ => self.b.ins().bxor_imm(s, im),
                };
                self.sr(rt, v);
            }
            0x0F => {
                let v = self.i64c((i.imm() << 16) as i32 as i64 as u64);
                self.sr(rt, v);
            }
            0x18 | 0x19 => {
                let s = self.gr(rs);
                let v = self.b.ins().iadd_imm(s, simm);
                self.sr(rt, v);
            }
            0x10 => match rs {
                0x00 | 0x01 => {
                    let rdv = self.i32c(rd as u32);
                    let v = self.a_l_heure(S::Mfc0, &[I64, I32], &[I64], &[c, rdv]).unwrap();
                    let v = if rs == 0 {
                        let v = self.b.ins().ireduce(I32, v);
                        self.sx(v)
                    } else {
                        v
                    };
                    self.sr(rt, v);
                }
                0x04 | 0x05 => {
                    let rdv = self.i32c(rd as u32);
                    let t = if rs == 0x04 {
                        let t = self.g32(rt);
                        self.sx(t)
                    } else {
                        self.gr(rt)
                    };
                    self.a_l_heure(S::Mtc0, &[I64, I32, I64], &[], &[c, rdv, t]);
                }
                0x10 => match i.funct() {
                    f @ (0x01 | 0x02 | 0x06 | 0x08) => {
                        let fv = self.i32c(f);
                        self.a_l_heure(S::Tlb, &[I64, I32], &[], &[c, fv]);
                    }
                    _ => return false,
                },
                _ => return false,
            },
            0x11 => return self.cop1(i),
            0x1A | 0x1B | 0x22 | 0x26 => {
                let k = match i.op() {
                    0x1A => aide::LDL,
                    0x1B => aide::LDR,
                    0x22 => aide::LWL,
                    _ => aide::LWR,
                };
                let ad = self.addr(i);
                self.posee(ad, false);
                let t = self.gr(rt);
                let v = self.help(k, &[I64, I32, I64], &[I64], &[c, ad, t]).unwrap();
                self.sr(rt, v);
            }
            0x20 | 0x21 | 0x23 | 0x24 | 0x25 | 0x27 | 0x37 | 0x30 | 0x34 => {
                let ad = self.addr(i);
                let v = match i.op() {
                    0x20 | 0x24 => {
                        let v = self.load(ad, I8);
                        if i.op() == 0x20 { self.b.ins().sextend(I64, v) } else { self.b.ins().uextend(I64, v) }
                    }
                    0x21 | 0x25 => {
                        let v = self.load(ad, I16);
                        if i.op() == 0x21 { self.b.ins().sextend(I64, v) } else { self.b.ins().uextend(I64, v) }
                    }
                    0x23 | 0x30 => {
                        let v = self.load(ad, I32);
                        self.sx(v)
                    }
                    0x27 => {
                        let v = self.load(ad, I32);
                        self.b.ins().uextend(I64, v)
                    }
                    _ => self.load(ad, I64),
                };
                self.sr(rt, v);
                if matches!(i.op(), 0x30 | 0x34) {
                    let one = self.b.ins().iconst(I8, 1);
                    self.b.ins().store(tr(), one, c, LL);
                }
            }
            0x28 | 0x29 | 0x2B | 0x3F | 0x38 | 0x3C => {
                let ad = self.addr(i);
                let t = self.gr(rt);
                let ty = match i.op() {
                    0x28 => I8,
                    0x29 => I16,
                    0x2B | 0x38 => I32,
                    _ => I64,
                };
                let v = if ty == I64 { t } else { self.b.ins().ireduce(ty, t) };
                self.store(ad, v, ty);
                if matches!(i.op(), 0x38 | 0x3C) {
                    let one = self.i64c(1);
                    self.sr(rt, one);
                }
            }
            0x2A | 0x2C | 0x2D | 0x2E => {
                let k = match i.op() {
                    0x2A => aide::SWL,
                    0x2C => aide::SDL,
                    0x2D => aide::SDR,
                    _ => aide::SWR,
                };
                let ad = self.addr(i);
                self.posee(ad, true);
                let t = self.gr(rt);
                self.help(k, &[I64, I32, I64], &[], &[c, ad, t]);
            }
            0x2F => {
                let ad = self.addr(i);
                let rtv = self.i32c(rt as u32);
                self.a_l_heure(S::Cache, &[I64, I32, I32], &[], &[c, rtv, ad]);
            }
            0x31 => {
                let ad = self.addr(i);
                let v = self.load(ad, I32);
                self.fset(rt, v);
            }
            0x35 => {
                let ad = self.addr(i);
                let v = self.load(ad, I64);
                self.fset(rt, v);
            }
            0x39 => {
                let ad = self.addr(i);
                let v = self.fget(rt, I32);
                self.store(ad, v, I32);
            }
            0x3D => {
                let ad = self.addr(i);
                let v = self.fget(rt, I64);
                self.store(ad, v, I64);
            }
            _ => return false,
        }
        true
    }

    fn cop1(&mut self, i: I) -> bool {
        let (rt, fs, ft, fd) = (i.rt(), i.fs(), i.ft(), i.fd());
        let c = self.c;
        match i.fmt() {
            0x00 => {
                let v = self.fget(fs, I32);
                self.sr32(rt, v);
            }
            0x01 => {
                let v = self.fget(fs, I64);
                self.sr(rt, v);
            }
            0x02 => {
                let v = match fs {
                    31 => self.b.ins().load(I32, tr(), c, FCR31),
                    0 => self.i32c(0xA00),
                    _ => self.i32c(0),
                };
                self.sr32(rt, v);
            }
            0x04 => {
                let v = self.g32(rt);
                self.fset(fs, v);
            }
            0x05 => {
                let v = self.gr(rt);
                self.fset(fs, v);
            }
            0x06 => {
                if fs == 31 {
                    let v = self.g32(rt);
                    let v = self.b.ins().band_imm(v, 0x0183_FFFF);
                    self.b.ins().store(tr(), v, c, FCR31);
                }
            }
            0x10 | 0x11 => {
                let ty = if i.fmt() == 0x11 { F64 } else { F32 };
                let f = i.funct();
                match f {
                    0x00..=0x03 => {
                        let x = self.fget(fs, ty);
                        let y = self.fget(ft, ty);
                        let v = match f {
                            0 => self.b.ins().fadd(x, y),
                            1 => self.b.ins().fsub(x, y),
                            2 => self.b.ins().fmul(x, y),
                            _ => self.b.ins().fdiv(x, y),
                        };
                        self.fset(fd, v);
                    }
                    0x04 | 0x05 | 0x07 => {
                        let x = self.fget(fs, ty);
                        let v = match f {
                            4 => self.b.ins().sqrt(x),
                            5 => self.b.ins().fabs(x),
                            _ => self.b.ins().fneg(x),
                        };
                        self.fset(fd, v);
                    }
                    0x06 => {
                        let v = self.fget(fs, if ty == F64 { I64 } else { I32 });
                        self.fset(fd, v);
                    }
                    0x08..=0x0F | 0x24 | 0x25 => {
                        let x = self.fget(fs, ty);
                        let x = if ty == F32 { self.b.ins().fpromote(F64, x) } else { x };
                        // La conversion vers l'entier tronque déjà : seul trunc se passe d'aide.
                        let k = match f {
                            0x24 | 0x25 => Some(aide::ROUND_RM),
                            _ => [Some(aide::NEAREST), None, Some(aide::CEIL), Some(aide::FLOOR)][((f - 8) & 3) as usize],
                        };
                        let r = match k {
                            Some(k) => self.help(k, &[I64, F64], &[F64], &[c, x]).unwrap(),
                            None => x,
                        };
                        let long = matches!(f, 0x08..=0x0B | 0x25);
                        let v = self.to_int(r, if long { I64 } else { I32 });
                        self.fset(fd, v);
                    }
                    0x20 => {
                        let x = self.fget(fs, ty);
                        let v = if ty == F64 { self.b.ins().fdemote(F32, x) } else { x };
                        self.fset(fd, v);
                    }
                    0x21 => {
                        let x = self.fget(fs, ty);
                        let v = if ty == F32 { self.b.ins().fpromote(F64, x) } else { x };
                        self.fset(fd, v);
                    }
                    0x30..=0x3F => {
                        let v = match f & 7 {
                            0 => self.b.ins().iconst(I8, 0),
                            k => {
                                let x = self.fget(fs, ty);
                                let y = self.fget(ft, ty);
                                let cc = [
                                    FloatCC::Unordered,
                                    FloatCC::Unordered,
                                    FloatCC::Equal,
                                    FloatCC::UnorderedOrEqual,
                                    FloatCC::LessThan,
                                    FloatCC::UnorderedOrLessThan,
                                    FloatCC::LessThanOrEqual,
                                    FloatCC::UnorderedOrLessThanOrEqual,
                                ][k as usize];
                                self.b.ins().fcmp(cc, x, y)
                            }
                        };
                        self.set_cc(v);
                    }
                    _ => return false,
                }
            }
            0x14 | 0x15 => {
                let x = if i.fmt() == 0x14 { self.fget(fs, I32) } else { self.fget(fs, I64) };
                let v = match i.funct() {
                    0x20 => self.b.ins().fcvt_from_sint(F32, x),
                    0x21 => self.b.ins().fcvt_from_sint(F64, x),
                    _ => return false,
                };
                self.fset(fd, v);
            }
            _ => return false,
        }
        true
    }

    /// Instruction de la case de délai (doit être « simple »). Faux si le bloc a été terminé.
    fn delay(&mut self, a: u32) -> bool {
        // Case de délai hors de l'image (code coupé au bord d'une copie) : l'hôte reprend au branchement,
        // qui n'a pas d'étiquette ici et sera récolté avec la mémoire complète.
        let Some(w) = self.word(a + 4) else {
            self.rendre(self.avance(a));
            self.ret_const(a);
            return false;
        };
        let i = I(w);
        self.saut = Some(a);
        let ok = self.simple(a + 4, i);
        self.saut = None;
        if !ok {
            self.unhandled(a + 4);
            return false;
        }
        true
    }

    /// Instructions exécutées d'affilée à partir de `a` : jusqu'à la prochaine étiquette, ou jusqu'au prochain saut
    /// avec sa case de délai. Le total compté est donc celui des instructions exécutées, étiquettes ou pas.
    fn cout(&self, a: u32) -> i64 {
        let mut n = 0;
        loop {
            let x = a + 4 * n;
            if n > 0 && (!self.r.insns.contains(&x) || self.r.labels.contains(&x)) {
                return n as i64;
            }
            n += 1;
            if !self.word(x).is_some_and(|w| matches!(flow(x, I(w)), Flow::Next)) {
                return n as i64 + 1;
            }
        }
    }

    fn region(&mut self) {
        let r = self.r;
        // Aiguillage d'entrée : le numéro d'étiquette d'après l'adresse demandée.
        let mut sw = Switch::new();
        for (&l, &blk) in &self.labels {
            sw.set_entry(l as u128, blk);
        }
        let other = self.b.create_block();
        let pc = self.b.block_params(self.dispatch)[0];
        self.b.switch_to_block(self.dispatch);
        sw.emit(&mut self.b, pc, other);
        self.b.switch_to_block(other);
        self.ret(pc);

        let insns: Vec<u32> = r.insns.iter().copied().collect();
        let mut open = false;
        let mut skip = None;
        let mut apres_saut = false;
        let mut k = 0;
        while k < insns.len() {
            let a = insns[k];
            k += 1;
            let label = r.labels.contains(&a);
            if skip == Some(a) && !label {
                continue;
            }
            skip = None;
            if label {
                let blk = self.labels[&a];
                if open {
                    self.b.ins().jump(blk, &[]);
                }
                self.b.switch_to_block(blk);
                self.cu1_vu = false;
                open = true;
            } else if !open {
                // Code joint seulement par une case de délai déjà émise : rien à faire.
                continue;
            }
            if label || apres_saut {
                let n = self.cout(a);
                self.fin = a + 4 * n as u32;
                self.tick(n * CYCLES_PAR_INSTRUCTION, a, false);
            }
            apres_saut = !matches!(flow(a, I(self.word(a).unwrap())), Flow::Next);
            let i = I(self.word(a).unwrap());
            match flow(a, i) {
                Flow::Next => {
                    if !self.simple(a, i) {
                        self.unhandled(a);
                        open = false;
                        continue;
                    }
                    if self.do_fall(a + 4) {
                        open = false;
                    }
                }
                Flow::Invalid => {
                    self.unhandled(a);
                    open = false;
                }
                Flow::Branch { target, likely, always, link } => {
                    skip = Some(a + 4);
                    let t = if always { None } else { Some(self.branch_cond(i)) };
                    if link {
                        let ra = self.i64c(a as i32 as i64 as u64 + 8);
                        self.sr(31, ra);
                    }
                    if !likely && !self.delay(a) {
                        open = false;
                        continue;
                    }
                    let taken = self.b.create_block();
                    let next = self.b.create_block();
                    if likely {
                        match t {
                            Some(t) => {
                                self.b.ins().brif(t, taken, &[], next, &[]);
                            }
                            None => {
                                self.b.ins().jump(taken, &[]);
                            }
                        }
                        self.b.switch_to_block(taken);
                        if self.delay(a) {
                            self.branch_go(a, target, link, next);
                        }
                    } else {
                        match t {
                            Some(t) => {
                                self.b.ins().brif(t, taken, &[], next, &[]);
                            }
                            None => {
                                self.b.ins().jump(taken, &[]);
                            }
                        }
                        self.b.switch_to_block(taken);
                        self.branch_go(a, target, link, next);
                    }
                    self.b.switch_to_block(next);
                    if always && !link {
                        // Bloc inatteignable (branchement toujours pris) : on le ferme.
                        self.ret_const(target);
                        open = false;
                    } else if self.do_fall(a + 8) {
                        open = false;
                    }
                }
                Flow::Jump(t) => {
                    skip = Some(a + 4);
                    if self.delay(a) {
                        self.goto(a, t);
                    }
                    open = false;
                }
                Flow::Call(t) => {
                    skip = Some(a + 4);
                    let ra = self.i64c(a as i32 as i64 as u64 + 8);
                    self.sr(31, ra);
                    if !self.delay(a) {
                        open = false;
                        continue;
                    }
                    self.call(t, a + 8);
                    if self.do_fall(a + 8) {
                        open = false;
                    }
                }
                Flow::CallReg => {
                    skip = Some(a + 4);
                    let t = self.g32(i.rs());
                    let ra = self.i64c(a as i32 as i64 as u64 + 8);
                    self.sr(i.rd(), ra);
                    if !self.delay(a) {
                        open = false;
                        continue;
                    }
                    let c = self.c;
                    let rv = self.i32c(a + 8);
                    let moi = self.i32c(self.ri);
                    let x = self.help(aide::CALL_DYN, &[I64, I32, I32, I32], &[I64], &[c, t, rv, moi]).unwrap();
                    self.ret_if_some(x);
                    if self.do_fall(a + 8) {
                        open = false;
                    }
                }
                Flow::Return => {
                    skip = Some(a + 4);
                    let t = self.g32(31);
                    if self.delay(a) {
                        self.ret(t);
                    }
                    open = false;
                }
                Flow::JumpReg(rs) => {
                    skip = Some(a + 4);
                    let t = self.g32(rs);
                    if self.delay(a) {
                        self.evenement_vers(t);
                        let d = self.dispatch;
                        self.b.ins().jump(d, &[t.into()]);
                    }
                    open = false;
                }
                Flow::Eret => {
                    self.rendre(self.avance(a + 4));
                    let c = self.c;
                    let x = self.slow(S::Eret, &[I64], &[I32], &[c]).unwrap();
                    self.ret(x);
                    open = false;
                }
            }
        }
        if open {
            // Fin des instructions sans terminaison : impossible d'après la découverte, mais le bloc doit finir.
            let last = *insns.last().unwrap();
            self.ret_const(last + 4);
        }
        // Étiquettes jamais atteintes par le parcours linéaire (bloc vide) : retour vers l'hôte.
        let vides: Vec<(u32, Block)> = self.labels.iter().map(|(&l, &b)| (l, b)).filter(|(_, b)| self.b.func.layout.first_inst(*b).is_none()).collect();
        for (l, blk) in vides {
            self.b.switch_to_block(blk);
            self.ret_const(l);
        }
    }

    /// Branchement pris : saut (ou appel s'il lie) ; on est dans le bloc « pris », `next` est la suite.
    fn branch_go(&mut self, a: u32, target: u32, link: bool, next: Block) {
        if link {
            self.call(target, a + 8);
            self.b.ins().jump(next, &[]);
        } else {
            self.goto(a, target);
        }
    }
}
