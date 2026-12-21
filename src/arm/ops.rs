//! Shared ARM/Thumb operation helpers: flags, shifter operands and the ALU.

use super::{Cpu, FLAG_C, FLAG_N, FLAG_V, FLAG_Z, PC};
use retroflux_cpu::Word;

#[inline(always)]
fn nz(value: u32) -> u32 {
    (value & FLAG_N) | if value == 0 { FLAG_Z } else { 0 }
}

/// N and Z from a result, preserving C and V.
#[inline(always)]
pub fn set_nz(cpu: &mut Cpu, value: u32) {
    cpu.cpsr = (cpu.cpsr & !(FLAG_N | FLAG_Z)) | nz(value);
}

/// For long products N comes only from the high word, Z from both words.
#[inline(always)]
pub(super) fn set_long_nz(cpu: &mut Cpu, lo: u32, hi: u32) {
    cpu.cpsr =
        (cpu.cpsr & !(FLAG_N | FLAG_Z)) | (hi & FLAG_N) | if lo | hi == 0 { FLAG_Z } else { 0 };
}

impl Cpu {
    #[inline(always)]
    pub(super) fn carry(&self) -> u32 {
        (self.cpsr & FLAG_C) >> 29
    }
}

/// Keep flag calculation independent of destination writeback: tests discard
/// the value, and ARM instructions with S clear discard the flags instead.
#[derive(Clone, Copy)]
pub(super) struct AluResult {
    pub value: u32,
    cv: u32,
}

impl AluResult {
    #[inline(always)]
    pub fn set_flags(self, cpu: &mut Cpu) -> u32 {
        cpu.cpsr = (cpu.cpsr & !(FLAG_N | FLAG_Z | FLAG_C | FLAG_V)) | nz(self.value) | self.cv;
        self.value
    }
}

#[inline(always)]
pub(super) fn add(lhs: u32, rhs: u32, carry_in: u32) -> AluResult {
    let sum = lhs.add_flags(rhs, carry_in != 0, 0);
    AluResult {
        value: sum.value,
        cv: (u32::from(sum.carry) << 29) | (u32::from(sum.overflow) << 28),
    }
}

/// ARM C means no borrow on both input and output.
#[inline(always)]
pub(super) fn sub(lhs: u32, rhs: u32, carry_in: u32) -> AluResult {
    let diff = lhs.sub_flags(rhs, carry_in == 0, 0);
    AluResult {
        value: diff.value,
        cv: (u32::from(!diff.borrow) << 29) | (u32::from(diff.overflow) << 28),
    }
}

/// Apply the final comparison of a folded BIOS copy loop.
#[inline(always)]
pub fn subtraction_flags(cpu: &mut Cpu, lhs: u32, rhs: u32) {
    sub(lhs, rhs, 1).set_flags(cpu);
}

#[inline(always)]
pub(super) fn logical(value: u32, carry: u32, cpsr: u32) -> AluResult {
    AluResult {
        value,
        cv: (carry << 29) | (cpsr & FLAG_V),
    }
}

/// N, Z and C from a logical result; V is preserved.
#[inline(always)]
pub fn logical_flags(cpu: &mut Cpu, value: u32, carry: u32) {
    logical(value, carry, cpu.cpsr).set_flags(cpu);
}

/// Shift kinds encoded in data-processing instructions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Shift {
    /// Logical shift left.
    Lsl,
    /// Logical shift right.
    Lsr,
    /// Arithmetic shift right.
    Asr,
    /// Rotate right.
    Ror,
}

impl Shift {
    /// Decode the two-bit shift kind of a data-processing instruction.
    #[inline(always)]
    pub fn from_bits(bits: u32) -> Self {
        match bits {
            0 => Self::Lsl,
            1 => Self::Lsr,
            2 => Self::Asr,
            _ => Self::Ror,
        }
    }

    /// Zero in the five-bit immediate field means LSL #0, LSR/ASR #32 or RRX.
    #[inline(always)]
    pub(super) fn immediate(self, value: u32, amount: u32, carry: u32) -> (u32, u32) {
        if amount != 0 {
            return self.nonzero(value, amount);
        }
        match self {
            Self::Lsl => (value, carry),
            Self::Lsr => (0, value >> 31),
            Self::Asr => ((value as i32 >> 31) as u32, value >> 31),
            Self::Ror => ((carry << 31) | (value >> 1), value & 1),
        }
    }

    /// Only the low byte counts; zero always preserves carry, even for ROR.
    #[inline(always)]
    pub(super) fn register(self, value: u32, rs: u32, carry: u32) -> (u32, u32) {
        let amount = rs & 0xff;
        if amount == 0 {
            (value, carry)
        } else {
            self.nonzero(value, amount)
        }
    }

    #[inline(always)]
    fn nonzero(self, value: u32, amount: u32) -> (u32, u32) {
        match self {
            Self::Lsl => match amount {
                1..=31 => (value << amount, (value >> (32 - amount)) & 1),
                32 => (0, value & 1),
                _ => (0, 0),
            },
            Self::Lsr => match amount {
                1..=31 => (value >> amount, (value >> (amount - 1)) & 1),
                32 => (0, value >> 31),
                _ => (0, 0),
            },
            Self::Asr if amount >= 32 => ((value as i32 >> 31) as u32, value >> 31),
            Self::Asr => (
                ((value as i32) >> amount) as u32,
                (value >> (amount - 1)) & 1,
            ),
            Self::Ror => {
                let result = value.rotate_right(amount);
                (result, result >> 31)
            }
        }
    }
}

/// Expanded ARM immediate: an 8-bit value rotated right by an even amount.
#[inline(always)]
pub fn arm_immediate(opcode: u32) -> u32 {
    let rotate = (opcode & 0xF00) >> 7;
    (opcode & 0xFF).rotate_right(rotate)
}

/// ARM shifter operand with its carry-out. `carry_in` is the current C flag.
#[inline(always)]
pub fn arm_shifted_operand(cpu: &Cpu, opcode: u32, carry_in: u32) -> (u32, u32) {
    if opcode & 0x0200_0000 != 0 {
        let value = arm_immediate(opcode);
        return (
            value,
            if opcode & 0xF00 == 0 {
                carry_in
            } else {
                value >> 31
            },
        );
    }
    let rm = (opcode & 0xF) as usize;
    let kind = Shift::from_bits((opcode >> 5) & 3);
    if opcode & 0x10 != 0 {
        // Register-specified shift: PC operands read as the instruction address plus 12.
        let rs = ((opcode >> 8) & 0xF) as usize;
        let value = if rm == PC {
            cpu.r[rm].wrapping_add(4)
        } else {
            cpu.r[rm]
        };
        return kind.register(value, cpu.r[rs], carry_in);
    }
    kind.immediate(cpu.r[rm], (opcode >> 7) & 0x1F, carry_in)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cpu_with(cpsr: u32) -> Cpu {
        let mut cpu = Cpu::new();
        cpu.cpsr = cpsr;
        cpu
    }

    #[test]
    fn addition_flags_follow_signed_overflow_not_carry() {
        let mut cpu = cpu_with(0);
        assert_eq!(add(0x7FFF_FFFF, 1, 0).set_flags(&mut cpu), 0x8000_0000);
        assert_eq!(cpu.cpsr, FLAG_N | FLAG_V);
        assert_eq!(add(0xFFFF_FFFF, 1, 0).set_flags(&mut cpu), 0);
        assert_eq!(cpu.cpsr, FLAG_Z | FLAG_C);
        // -2^31 + -2^31 wraps to zero: carry and overflow.
        assert_eq!(add(0x8000_0000, 0x8000_0000, 0).set_flags(&mut cpu), 0);
        assert_eq!(cpu.cpsr, FLAG_Z | FLAG_C | FLAG_V);
    }

    #[test]
    fn subtraction_borrow_is_unsigned() {
        let mut cpu = cpu_with(0);
        assert_eq!(sub(0, 1, 1).set_flags(&mut cpu), 0xFFFF_FFFF);
        assert_eq!(cpu.cpsr, FLAG_N);
        assert_eq!(sub(5, 5, 1).set_flags(&mut cpu), 0);
        assert_eq!(cpu.cpsr, FLAG_Z | FLAG_C);
        assert_eq!(sub(5, 5, 0).set_flags(&mut cpu), 0xFFFF_FFFF);
        assert_eq!(cpu.cpsr, FLAG_N);
    }

    #[test]
    fn logical_flags_keep_overflow() {
        let mut cpu = cpu_with(FLAG_V | FLAG_C);
        logical_flags(&mut cpu, 0x8000_0000, 0);
        assert_eq!(cpu.cpsr & (FLAG_N | FLAG_C | FLAG_V), FLAG_N | FLAG_V);
    }

    #[test]
    fn shifts_handle_amounts_at_and_above_32() {
        use Shift::*;
        assert_eq!(Lsl.register(0x8000_0001, 31, 1), (0x8000_0000, 0));
        assert_eq!(Lsl.register(0x8000_0000, 1, 0), (0, 1));
        assert_eq!(Lsl.register(0x4000_0000, 1, 1), (0x8000_0000, 0));
        assert_eq!(Lsl.register(0x8000_0001, 32, 0), (0, 1));
        assert_eq!(Lsl.register(1, 33, 1), (0, 0));
        assert_eq!(Lsr.register(0x8000_0000, 32, 0), (0, 1));
        assert_eq!(Asr.register(0x8000_0000, 40, 0), (0xFFFF_FFFF, 1));
        assert_eq!(Ror.register(3, 32, 1), (3, 0));
        assert_eq!(Ror.register(3, 1, 0), (0x8000_0001, 1));
        assert_eq!(Ror.register(3, 256, 1), (3, 1));
        assert_eq!(Ror.register(3, 255, 1), (6, 0));
    }

    #[test]
    fn immediate_operand_rotates_and_sets_carry() {
        let cpu = cpu_with(0);
        // 0xFF rotated right by 24 (rotate field 12): 0xFF00.
        let opcode = 0xE3A0_0CFF;
        assert_eq!(arm_shifted_operand(&cpu, opcode, 0), (0xFF00, 0));
        let cpu = cpu_with(FLAG_C);
        assert_eq!(arm_shifted_operand(&cpu, 0xE3A0_0000, 1), (0, 1));
        // RRX with carry set shifts a 1 in at the top.
        let mut cpu = Cpu::new();
        cpu.r[3] = 2;
        assert_eq!(arm_shifted_operand(&cpu, 0xE1A0_0063, 1), (0x8000_0001, 0));
    }
}
