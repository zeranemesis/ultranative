//! Champs d'une instruction R4300 et nature de son effet sur le flot de contrôle.

#[derive(Clone, Copy)]
pub struct I(pub u32);

impl I {
    pub fn op(self) -> u32 {
        self.0 >> 26
    }
    pub fn rs(self) -> usize {
        (self.0 >> 21 & 31) as usize
    }
    pub fn rt(self) -> usize {
        (self.0 >> 16 & 31) as usize
    }
    pub fn rd(self) -> usize {
        (self.0 >> 11 & 31) as usize
    }
    pub fn sa(self) -> u32 {
        self.0 >> 6 & 31
    }
    pub fn funct(self) -> u32 {
        self.0 & 63
    }
    pub fn imm(self) -> u32 {
        self.0 & 0xFFFF
    }
    pub fn simm(self) -> i32 {
        self.0 as u16 as i16 as i32
    }
    pub fn fmt(self) -> u32 {
        self.rs() as u32
    }
    pub fn ft(self) -> usize {
        self.rt()
    }
    pub fn fs(self) -> usize {
        self.rd()
    }
    pub fn fd(self) -> usize {
        self.sa() as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flow {
    Next,
    /// Branchement conditionnel (ou `b` si `always`) ; `likely` : la case de délai n'est exécutée que s'il est pris.
    Branch { target: u32, likely: bool, always: bool, link: bool },
    Jump(u32),
    Call(u32),
    /// `jr ra`
    Return,
    /// `jr rs` (rs != ra) : table de sauts ou appel terminal indirect.
    JumpReg(usize),
    /// `jalr`
    CallReg,
    Eret,
    Invalid,
}

pub fn branch_target(pc: u32, i: I) -> u32 {
    pc.wrapping_add(4).wrapping_add((i.simm() << 2) as u32)
}

/// Instruction arithmétique qui écrit r0 (hors nop) : jamais produite par un compilateur, signe de données.
/// Sauf mfhi/mflo $zero : le compilateur d'EA (FIFA, NBA Live, Triple Play) s'en sert pour attendre mult/div.
fn writes_zero(i: I) -> bool {
    if i.0 == 0 {
        return false;
    }
    match i.op() {
        0x00 => matches!(i.funct(), 0x00..=0x07 | 0x14..=0x17 | 0x20..=0x2F | 0x38..=0x3F) && i.rd() == 0,
        0x08..=0x0F | 0x18 | 0x19 => i.rt() == 0,
        _ => false,
    }
}

pub fn flow(pc: u32, i: I) -> Flow {
    if writes_zero(i) {
        return Flow::Invalid;
    }
    let br = |likely: bool, always: bool, link: bool| Flow::Branch { target: branch_target(pc, i), likely, always, link };
    match i.op() {
        0x00 => match i.funct() {
            0x08 => {
                if i.rs() == 31 {
                    Flow::Return
                } else {
                    Flow::JumpReg(i.rs())
                }
            }
            0x09 => Flow::CallReg,
            0x05 | 0x0A | 0x0B | 0x0E | 0x15 | 0x28 | 0x29 | 0x35 | 0x37 | 0x39 | 0x3D => Flow::Invalid,
            0x01 => Flow::Invalid,
            _ => Flow::Next,
        },
        0x01 => match i.rt() {
            0x00 | 0x01 => br(false, i.rt() == 1 && i.rs() == 0, false),
            0x02 | 0x03 => br(true, i.rt() == 3 && i.rs() == 0, false),
            0x10 | 0x11 => br(false, i.rt() == 0x11 && i.rs() == 0, true),
            0x12 | 0x13 => br(true, false, true),
            0x08..=0x0E => Flow::Next, // trappes conditionnelles
            _ => Flow::Invalid,
        },
        0x02 => Flow::Jump((pc.wrapping_add(4) & 0xF000_0000) | ((i.0 & 0x03FF_FFFF) << 2)),
        0x03 => Flow::Call((pc.wrapping_add(4) & 0xF000_0000) | ((i.0 & 0x03FF_FFFF) << 2)),
        0x04 => br(false, i.rs() == 0 && i.rt() == 0, false),
        0x05 | 0x06 | 0x07 => br(false, false, false),
        0x14 => br(true, i.rs() == 0 && i.rt() == 0, false),
        0x15 | 0x16 | 0x17 => br(true, false, false),
        0x10 => match i.rs() {
            0x00 | 0x01 | 0x04 | 0x05 => Flow::Next,
            0x10 => match i.funct() {
                0x01 | 0x02 | 0x06 | 0x08 => Flow::Next,
                0x18 => Flow::Eret,
                _ => Flow::Invalid,
            },
            _ => Flow::Invalid,
        },
        0x11 => match i.rs() {
            0x00 | 0x01 | 0x02 | 0x04 | 0x05 | 0x06 => Flow::Next,
            0x08 => match i.rt() & 3 {
                0 | 1 => br(false, false, false),
                _ => br(true, false, false),
            },
            0x10 | 0x11 | 0x14 | 0x15 => Flow::Next,
            _ => Flow::Invalid,
        },
        0x08..=0x0F | 0x18..=0x1B | 0x20..=0x27 | 0x28..=0x2F | 0x30 | 0x31 | 0x34 | 0x35 | 0x37 | 0x38 | 0x39 | 0x3C
        | 0x3D | 0x3F => Flow::Next,
        _ => Flow::Invalid,
    }
}

/// Registre GPR écrit (approximation pour les recherches de constantes).
pub fn writes(i: I) -> Option<usize> {
    match i.op() {
        0x00 => Some(i.rd()),
        0x08..=0x0F | 0x18 | 0x19 | 0x1A | 0x1B | 0x20..=0x27 | 0x30 | 0x34 | 0x37 => Some(i.rt()),
        0x10 | 0x11 if i.rs() <= 2 => Some(i.rt()),
        _ => None,
    }
}
