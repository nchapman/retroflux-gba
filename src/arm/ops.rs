//! Shared ARM/Thumb operation helpers: flags, shifter operands and the ALU.

use super::{Cpu, FLAG_C, FLAG_N, FLAG_V, FLAG_Z, PC};

/// N and Z from a result.
pub fn set_nz(cpu: &mut Cpu, value: u32) {
    cpu.cpsr = (cpu.cpsr & !(FLAG_N | FLAG_Z)) | (value & FLAG_N) | nz_zero(value);
}

fn nz_zero(value: u32) -> u32 {
    if value == 0 { FLAG_Z } else { 0 }
}

/// N, Z, C and V from `m + n` producing `d`.
pub fn addition_flags(cpu: &mut Cpu, m: u32, n: u32, d: u32) {
    cpu.cpsr = (cpu.cpsr & !(FLAG_N | FLAG_Z | FLAG_C | FLAG_V))
        | (d & FLAG_N)
        | nz_zero(d)
        | carry_from(m, n, d)
        | v_addition(m, n, d);
}

/// N, Z, C and V from `m + n + carry_in` producing `d`.
pub fn addition_carry_flags(cpu: &mut Cpu, m: u32, n: u32, carry_in: u32, d: u32) {
    let carry = ((u64::from(m) + u64::from(n) + u64::from(carry_in)) >> 32) as u32;
    cpu.cpsr = (cpu.cpsr & !(FLAG_N | FLAG_Z | FLAG_C | FLAG_V))
        | (d & FLAG_N)
        | nz_zero(d)
        | (carry << 29)
        | v_addition(m, n, d);
}

/// N, Z, C and V from `m - n` producing `d`.
pub fn subtraction_flags(cpu: &mut Cpu, m: u32, n: u32, d: u32) {
    cpu.cpsr = (cpu.cpsr & !(FLAG_N | FLAG_Z | FLAG_C | FLAG_V))
        | (d & FLAG_N)
        | nz_zero(d)
        | borrow_from(m, n)
        | v_subtraction(m, n, d);
}

/// N, Z, C and V from `m - n - borrow_in` producing `d`.
pub fn subtraction_carry_flags(cpu: &mut Cpu, m: u32, n: u32, borrow_in: u32, d: u32) {
    let carry = (u64::from(m) >= u64::from(n) + u64::from(borrow_in)) as u32;
    cpu.cpsr = (cpu.cpsr & !(FLAG_N | FLAG_Z | FLAG_C | FLAG_V))
        | (d & FLAG_N)
        | nz_zero(d)
        | (carry << 29)
        | v_subtraction(m, n, d);
}

/// N, Z and C from a logical result; V is preserved.
pub fn logical_flags(cpu: &mut Cpu, value: u32, carry: u32) {
    cpu.cpsr = (cpu.cpsr & !(FLAG_N | FLAG_Z | FLAG_C))
        | (value & FLAG_N)
        | nz_zero(value)
        | (carry << 29);
}

fn carry_from(m: u32, n: u32, d: u32) -> u32 {
    ((((m >> 31) + (n >> 31)) > (d >> 31)) as u32) << 29
}

fn borrow_from(m: u32, n: u32) -> u32 {
    ((m >= n) as u32) << 29
}

fn v_addition(m: u32, n: u32, d: u32) -> u32 {
    let same_sign = (m ^ n) & FLAG_N == 0;
    let sign_changed = (m ^ d) & FLAG_N != 0;
    ((same_sign && sign_changed) as u32) << 28
}

fn v_subtraction(m: u32, n: u32, d: u32) -> u32 {
    let diff_sign = (m ^ n) & FLAG_N != 0;
    let sign_changed = (m ^ d) & FLAG_N != 0;
    ((diff_sign && sign_changed) as u32) << 28
}

/// Logical shift left of a value by 0..=255, returning the result and carry.
pub fn shift_lsl(value: u32, shift: u32) -> (u32, u32) {
    match shift {
        0 => (value, 0),
        1..=31 => (value << shift, (value >> (32 - shift)) & 1),
        32 => (0, value & 1),
        _ => (0, 0),
    }
}

/// Logical shift right, returning the result and carry.
pub fn shift_lsr(value: u32, shift: u32) -> (u32, u32) {
    match shift {
        1..=31 => (value >> shift, (value >> (shift - 1)) & 1),
        32 => (0, value >> 31),
        _ => (0, 0),
    }
}

/// Arithmetic shift right, returning the result and carry.
pub fn shift_asr(value: u32, shift: u32) -> (u32, u32) {
    let sign = value >> 31;
    match shift {
        1..=31 => {
            let result = ((value as i32) >> shift) as u32;
            (result, (value >> (shift - 1)) & 1)
        }
        32.. => (sign.wrapping_neg(), sign),
        _ => (0, 0),
    }
}

/// Rotate right by 1..=32, returning the result and carry.
pub fn shift_ror(value: u32, shift: u32) -> (u32, u32) {
    let rotate = shift & 31;
    if rotate == 0 {
        (value, value >> 31)
    } else {
        let result = value.rotate_right(rotate);
        (result, (value >> (rotate - 1)) & 1)
    }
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
    pub fn from_bits(bits: u32) -> Self {
        match bits {
            0 => Shift::Lsl,
            1 => Shift::Lsr,
            2 => Shift::Asr,
            _ => Shift::Ror,
        }
    }
}

/// Expanded ARM immediate: an 8-bit value rotated right by an even amount.
pub fn arm_immediate(opcode: u32) -> u32 {
    let rotate = (opcode & 0xF00) >> 7;
    let immediate = opcode & 0xFF;
    immediate.rotate_right(rotate)
}

/// ARM shifter operand with its carry-out. `carry_in` is the current C flag.
#[inline(always)]
pub fn arm_shifted_operand(cpu: &Cpu, opcode: u32, carry_in: u32) -> (u32, u32) {
    if opcode & 0x0200_0000 != 0 {
        return arm_immediate_operand(opcode, carry_in);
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
        let amount = cpu.r[rs] & 0xFF;
        if amount == 0 {
            return (value, carry_in);
        }
        return match kind {
            Shift::Lsl => shift_lsl(value, amount),
            Shift::Lsr => shift_lsr(value, amount),
            Shift::Asr => shift_asr(value, amount),
            Shift::Ror => shift_ror(value, amount),
        };
    }
    let amount = (opcode >> 7) & 0x1F;
    let value = cpu.r[rm];
    match (kind, amount) {
        (Shift::Lsl, 0) => (value, carry_in),
        (Shift::Lsl, _) => shift_lsl(value, amount),
        (Shift::Lsr, 0) => (0, value >> 31),
        (Shift::Lsr, _) => shift_lsr(value, amount),
        (Shift::Asr, 0) => {
            let sign = value >> 31;
            (sign.wrapping_neg(), sign)
        }
        (Shift::Asr, _) => shift_asr(value, amount),
        (Shift::Ror, 0) => (((carry_in & 1) << 31) | (value >> 1), value & 1),
        (Shift::Ror, _) => shift_ror(value, amount),
    }
}

fn arm_immediate_operand(opcode: u32, carry_in: u32) -> (u32, u32) {
    if opcode & 0xF00 == 0 {
        (opcode & 0xFF, carry_in)
    } else {
        let operand = arm_immediate(opcode);
        (operand, operand >> 31)
    }
}

/// Rotate `value` right by `amount` (mod 32).
pub fn rotate_right(value: u32, amount: u32) -> u32 {
    let amount = amount & 31;
    if amount == 0 {
        value
    } else {
        value.rotate_right(amount)
    }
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
        addition_flags(&mut cpu, 0x7FFF_FFFF, 1, 0x8000_0000);
        assert_eq!(
            cpu.cpsr & (FLAG_N | FLAG_Z | FLAG_C | FLAG_V),
            FLAG_N | FLAG_V
        );
        addition_flags(&mut cpu, 0xFFFF_FFFF, 1, 0);
        assert_eq!(
            cpu.cpsr & (FLAG_N | FLAG_Z | FLAG_C | FLAG_V),
            FLAG_Z | FLAG_C
        );
        // -2^31 + -2^31 wraps to zero: carry and overflow.
        addition_flags(&mut cpu, 0x8000_0000, 0x8000_0000, 0);
        assert_eq!(cpu.cpsr & (FLAG_C | FLAG_V), FLAG_C | FLAG_V);
    }

    #[test]
    fn subtraction_borrow_is_unsigned() {
        let mut cpu = cpu_with(0);
        subtraction_flags(&mut cpu, 0, 1, 0xFFFF_FFFF);
        assert_eq!(cpu.cpsr & (FLAG_N | FLAG_C | FLAG_V), FLAG_N);
        subtraction_flags(&mut cpu, 5, 5, 0);
        assert_eq!(cpu.cpsr & (FLAG_Z | FLAG_C), FLAG_Z | FLAG_C);
        subtraction_carry_flags(&mut cpu, 5, 5, 1, 0xFFFF_FFFF);
        assert_eq!(cpu.cpsr & FLAG_C, 0);
    }

    #[test]
    fn logical_flags_keep_overflow() {
        let mut cpu = cpu_with(FLAG_V | FLAG_C);
        logical_flags(&mut cpu, 0x8000_0000, 0);
        assert_eq!(cpu.cpsr & (FLAG_N | FLAG_C | FLAG_V), FLAG_N | FLAG_V);
    }

    #[test]
    fn shifts_handle_amounts_at_and_above_32() {
        // The carry is the last bit shifted out: bit 32 - n of the input.
        assert_eq!(shift_lsl(0x8000_0001, 31), (0x8000_0000, 0));
        assert_eq!(shift_lsl(0x8000_0000, 1), (0, 1));
        assert_eq!(shift_lsl(0x4000_0000, 1), (0x8000_0000, 0));
        assert_eq!(shift_lsl(0x8000_0001, 32), (0, 1));
        assert_eq!(shift_lsl(1, 33), (0, 0));
        assert_eq!(shift_lsr(0x8000_0000, 32), (0, 1));
        assert_eq!(shift_asr(0x8000_0000, 40), (0xFFFF_FFFF, 1));
        assert_eq!(shift_ror(0x0000_0003, 32), (0x0000_0003, 0));
        assert_eq!(shift_ror(0x0000_0003, 1), (0x8000_0001, 1));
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
