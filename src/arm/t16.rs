//! Thumb (16-bit) instruction execution with the oracle's cycle accounting.
//!
//! Every instruction charges one prefetch cycle plus the sequential 16-bit
//! fetch wait of its code region; register-specified shifts and multiplies
//! add their internal cycles, data accesses add their region's wait (plus the
//! internal cycles), and pipeline refills charge a non-sequential followed by
//! a sequential fetch of the target region.

use super::a32::{bx, multiply_wait};
use super::ops::{
    addition_carry_flags, addition_flags, logical_flags, set_nz, shift_asr, shift_lsl, shift_lsr,
    shift_ror, subtraction_carry_flags, subtraction_flags,
};
use super::{Cpu, FLAG_C, LR, PC, SP, advance_pipeline, opcode};
use crate::gba::{Block, System};

fn prefetch_cycles(sys: &System, cpu: &Cpu) -> i64 {
    1 + i64::from(sys.mem.wait.seq16[cpu.active_region as usize])
}

fn region_adjust(sys: &System, cpu: &Cpu) -> i64 {
    let region = cpu.active_region as usize;
    i64::from(sys.mem.wait.nonseq16[region] - sys.mem.wait.seq16[region])
}

fn sign_extend_11(value: u32) -> i32 {
    (value << 21) as i32 >> 20
}

/// Execute one Thumb instruction.
pub fn step(cpu: &mut Cpu, sys: &mut System) {
    let opcode = opcode(cpu) & 0xFFFF;
    advance_pipeline(cpu, sys);
    let mut cycles = prefetch_cycles(sys, cpu);
    match opcode >> 13 {
        0 => shift_or_add_sub(cpu, opcode, &mut cycles, sys),
        1 => immediate_op(cpu, opcode),
        2 => match opcode >> 11 & 3 {
            0 => alu(cpu, sys, opcode, &mut cycles),
            1 => high_register(cpu, sys, opcode, &mut cycles),
            2 => load_pc_relative(cpu, sys, opcode, &mut cycles),
            _ => load_store_register(cpu, sys, opcode, &mut cycles),
        },
        3 => load_store_immediate(cpu, sys, opcode, &mut cycles),
        4 => halfword_or_stack(cpu, sys, opcode, &mut cycles),
        5 => {
            if opcode & 0x0800 == 0 {
                load_address(cpu, opcode);
            } else {
                misc(cpu, sys, opcode, &mut cycles);
            }
        }
        6 => block_transfer(cpu, sys, opcode, &mut cycles),
        7 => conditional(cpu, sys, opcode, &mut cycles),
        _ => long_branch(cpu, sys, opcode, &mut cycles),
    }
    cpu.cycles += cycles;
}

fn shift_or_add_sub(cpu: &mut Cpu, opcode: u32, cycles: &mut i64, _sys: &mut System) {
    let rd = (opcode & 7) as usize;
    let rm = (opcode >> 3 & 7) as usize;
    let amount = opcode >> 6 & 0x1F;
    let value = cpu.r[rm];
    let (result, carry) = match opcode >> 11 & 3 {
        0 => shift_lsl(value, amount),
        1 => shift_lsr(value, amount),
        2 if amount == 0 => {
            let sign = value >> 31;
            (sign.wrapping_neg(), sign)
        }
        2 => shift_asr(value, amount),
        _ => return add_sub_3bit(cpu, opcode),
    };
    let carry = if amount == 0 && opcode >> 11 & 3 == 0 {
        cpu.cpsr & FLAG_C >> 29
    } else {
        carry
    };
    logical_flags(cpu, result, carry);
    cpu.r[rd] = result;
    let _ = cycles;
}

/// Format 2: ADD/SUB with a 3-bit register or immediate second operand.
fn add_sub_3bit(cpu: &mut Cpu, opcode: u32) {
    let rd = (opcode & 7) as usize;
    let rn = (opcode >> 3 & 7) as usize;
    let operand = if opcode & 0x400 != 0 {
        cpu.r[(opcode >> 6 & 7) as usize]
    } else {
        opcode >> 6 & 7
    };
    let (result, flags_sub) = if opcode & 0x200 != 0 {
        (cpu.r[rn].wrapping_sub(operand), true)
    } else {
        (cpu.r[rn].wrapping_add(operand), false)
    };
    if flags_sub {
        subtraction_flags(cpu, cpu.r[rn], operand, result);
    } else {
        addition_flags(cpu, cpu.r[rn], operand, result);
    }
    cpu.r[rd] = result;
}

fn immediate_op(cpu: &mut Cpu, opcode: u32) {
    let rd = (opcode >> 8 & 7) as usize;
    let immediate = opcode & 0xFF;
    match opcode >> 11 & 3 {
        0 => {
            cpu.r[rd] = immediate;
            set_nz(cpu, immediate);
        }
        1 => subtraction_flags(cpu, cpu.r[rd], immediate, cpu.r[rd].wrapping_sub(immediate)),
        2 => {
            let result = cpu.r[rd].wrapping_add(immediate);
            addition_flags(cpu, cpu.r[rd], immediate, result);
            cpu.r[rd] = result;
        }
        _ => {
            let result = cpu.r[rd].wrapping_sub(immediate);
            subtraction_flags(cpu, cpu.r[rd], immediate, result);
            cpu.r[rd] = result;
        }
    }
}

fn alu(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode & 7) as usize;
    let rm = (opcode >> 3 & 7) as usize;
    let operand = cpu.r[rm];
    let value = cpu.r[rd];
    match opcode >> 6 & 0xF {
        0x0 => {
            cpu.r[rd] = value & operand;
            set_nz(cpu, value & operand);
        }
        0x1 => {
            cpu.r[rd] = value ^ operand;
            set_nz(cpu, value ^ operand);
        }
        0x2 => register_shift(cpu, value, operand, 0, rd, cycles),
        0x3 => register_shift(cpu, value, operand, 1, rd, cycles),
        0x4 => register_shift(cpu, value, operand, 2, rd, cycles),
        0x5 => {
            let carry_in = cpu.cpsr >> 29 & 1;
            let result = value.wrapping_add(operand).wrapping_add(carry_in);
            addition_carry_flags(cpu, value, operand, carry_in, result);
            cpu.r[rd] = result;
        }
        0x6 => {
            let borrow_in = 1 - (cpu.cpsr >> 29 & 1);
            let result = value.wrapping_sub(operand).wrapping_sub(borrow_in);
            subtraction_carry_flags(cpu, value, operand, borrow_in, result);
            cpu.r[rd] = result;
        }
        0x7 => register_shift(cpu, value, operand, 3, rd, cycles),
        0x8 => set_nz(cpu, value & operand),
        0x9 => {
            let result = operand.wrapping_neg();
            subtraction_flags(cpu, 0, operand, result);
            cpu.r[rd] = result;
        }
        0xA => subtraction_flags(cpu, value, operand, value.wrapping_sub(operand)),
        0xB => addition_flags(cpu, value, operand, value.wrapping_add(operand)),
        0xC => {
            cpu.r[rd] = value | operand;
            set_nz(cpu, value | operand);
        }
        0xD => {
            *cycles += sys.multiply_stall(cpu, multiply_wait(value, true));
            *cycles += region_adjust(sys, cpu);
            let result = value.wrapping_mul(operand);
            cpu.r[rd] = result;
            set_nz(cpu, result);
        }
        0xE => {
            cpu.r[rd] = value & !operand;
            set_nz(cpu, value & !operand);
        }
        _ => {
            cpu.r[rd] = !operand;
            set_nz(cpu, !operand);
        }
    }
}

/// Register-specified shifts cost one internal cycle and only touch the carry
/// when the shift amount is non-zero.
fn register_shift(
    cpu: &mut Cpu,
    value: u32,
    amount_register: u32,
    kind: u32,
    rd: usize,
    cycles: &mut i64,
) {
    *cycles += 1;
    let amount = amount_register & 0xFF;
    let (result, carry) = if amount == 0 {
        (value, cpu.cpsr >> 29 & 1)
    } else {
        match kind {
            0 => shift_lsl(value, amount),
            1 => shift_lsr(value, amount),
            2 => shift_asr(value, amount),
            _ => shift_ror(value, amount),
        }
    };
    logical_flags(cpu, result, carry);
    cpu.r[rd] = result;
}

fn high_register(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode & 7 | opcode >> 4 & 8) as usize;
    let rm = (opcode >> 3 & 0xF) as usize;
    match opcode >> 8 & 3 {
        0 => {
            cpu.r[rd] = cpu.r[rd].wrapping_add(cpu.r[rm]);
            if rd == PC {
                *cycles += cpu.write_pc(sys, cpu.r[PC]);
            }
        }
        1 => {
            let result = cpu.r[rd].wrapping_sub(cpu.r[rm]);
            subtraction_flags(cpu, cpu.r[rd], cpu.r[rm], result);
        }
        2 => {
            cpu.r[rd] = cpu.r[rm];
            if rd == PC {
                *cycles += cpu.write_pc(sys, cpu.r[PC]);
            }
        }
        _ => *cycles += bx(cpu, sys, cpu.r[rm]),
    }
}

fn load_pc_relative(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode >> 8 & 7) as usize;
    let address = (cpu.r[PC] & !3).wrapping_add((opcode & 0xFF) << 2);
    cpu.r[rd] = sys.load32(cpu, address, cycles);
    *cycles += region_adjust(sys, cpu);
}

/// Format 7: register-offset transfers; bits 11-9 select the access.
fn load_store_register(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode & 7) as usize;
    let address = cpu.r[(opcode >> 3 & 7) as usize].wrapping_add(cpu.r[(opcode >> 6 & 7) as usize]);
    let d = cpu.r[rd];
    let value = match opcode >> 9 & 7 {
        0 => {
            sys.store32(cpu, address, d, cycles);
            None
        }
        1 => {
            sys.store16(cpu, address, d as u16, cycles);
            None
        }
        2 => {
            sys.store8(cpu, address, d as u8, cycles);
            None
        }
        3 => Some(sys.load8(cpu, address, cycles) as u8 as i8 as u32),
        4 => Some(sys.load32(cpu, address, cycles)),
        5 => Some(sys.load16(cpu, address, cycles)),
        6 => Some(sys.load8(cpu, address, cycles)),
        _ if address & 1 != 0 => Some(sys.load16(cpu, address, cycles) as u8 as i8 as u32),
        _ => Some(sys.load16(cpu, address, cycles) as u16 as i16 as u32),
    };
    if let Some(value) = value {
        cpu.r[rd] = value;
    }
    *cycles += region_adjust(sys, cpu);
}

fn load_store_immediate(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode & 7) as usize;
    let byte = opcode & 0x1000 != 0;
    let offset = if byte {
        opcode >> 6 & 0x1F
    } else {
        (opcode >> 6 & 0x1F) << 2
    };
    let address = cpu.r[(opcode >> 3 & 7) as usize].wrapping_add(offset);
    transfer_word_byte(cpu, sys, opcode, rd, address, byte, cycles);
    *cycles += region_adjust(sys, cpu);
}

fn transfer_word_byte(
    cpu: &mut Cpu,
    sys: &mut System,
    opcode: u32,
    rd: usize,
    address: u32,
    byte: bool,
    cycles: &mut i64,
) {
    if opcode & 0x0800 != 0 {
        cpu.r[rd] = if byte {
            sys.load8(cpu, address, cycles)
        } else {
            sys.load32(cpu, address, cycles)
        };
    } else if byte {
        sys.store8(cpu, address, cpu.r[rd] as u8, cycles);
    } else {
        sys.store32(cpu, address, cpu.r[rd], cycles);
    }
}

fn halfword_or_stack(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode >> 8 & 7) as usize;
    if opcode & 0x1000 == 0 {
        let address = cpu.r[(opcode >> 3 & 7) as usize].wrapping_add((opcode >> 6 & 0x1F) << 1);
        if opcode & 0x0800 != 0 {
            cpu.r[rd] = sys.load16(cpu, address, cycles);
        } else {
            sys.store16(cpu, address, cpu.r[rd] as u16, cycles);
        }
    } else {
        let address = cpu.r[SP].wrapping_add((opcode & 0xFF) << 2);
        if opcode & 0x0800 != 0 {
            cpu.r[rd] = sys.load32(cpu, address, cycles);
        } else {
            sys.store32(cpu, address, cpu.r[rd], cycles);
        }
    }
    *cycles += region_adjust(sys, cpu);
}

fn load_address(cpu: &mut Cpu, opcode: u32) {
    let rd = (opcode >> 8 & 7) as usize;
    let base = if opcode & 0x0800 != 0 {
        cpu.r[SP]
    } else {
        cpu.r[PC] & !3
    };
    cpu.r[rd] = base.wrapping_add((opcode & 0xFF) << 2);
}

fn misc(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let list = opcode & 0xFF;
    match opcode >> 6 & 0x3F {
        0x2C0 | 0x2C1 => cpu.r[SP] = cpu.r[SP].wrapping_add(list << 2),
        0x2C2 | 0x2C3 => cpu.r[SP] = cpu.r[SP].wrapping_sub(list << 2),
        0x2D0 | 0x2D4 => push_pop(
            cpu,
            sys,
            (list as u16) | if opcode & 0x0100 != 0 { 1 << LR } else { 0 },
            Block::PUSH,
            cycles,
        ),
        0x2F0 | 0x2F4 => push_pop(
            cpu,
            sys,
            (list as u16) | if opcode & 0x0100 != 0 { 1 << PC } else { 0 },
            Block::POP,
            cycles,
        ),
        _ => {}
    }
}

fn push_pop(cpu: &mut Cpu, sys: &mut System, list: u16, mode: Block, cycles: &mut i64) {
    let end = sys.transfer_block(cpu, cpu.r[SP], list, mode, cycles);
    cpu.r[SP] = end;
    *cycles += region_adjust(sys, cpu);
    if mode == Block::POP && list & 1 << PC != 0 {
        *cycles += cpu.write_pc(sys, cpu.r[PC]);
    }
}

fn block_transfer(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rb = (opcode >> 8 & 7) as usize;
    let list = (opcode & 0xFF) as u16;
    let mode = if opcode & 0x0800 != 0 {
        Block::LDM
    } else {
        Block::STM
    };
    let end = sys.transfer_block(cpu, cpu.r[rb], list, mode, cycles);
    *cycles += region_adjust(sys, cpu);
    if mode == Block::LDM {
        if list == 0 {
            *cycles += cpu.write_pc(sys, cpu.r[PC]);
        } else if list & 1 << rb == 0 {
            cpu.r[rb] = end;
        }
    } else {
        cpu.r[rb] = end;
    }
}

fn conditional(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let condition = (opcode >> 8 & 0xF) as u8;
    if condition == 0xF {
        cpu.raise_swi(sys);
    } else if condition != 0xE && cpu.condition(condition) {
        let offset = (opcode as u8 as i8 as i32) << 1;
        *cycles += cpu.write_pc(sys, cpu.r[PC].wrapping_add(offset as u32));
    }
}

fn long_branch(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    if opcode & 0x0800 == 0 {
        let offset = sign_extend_11(opcode & 0x7FF) as u32;
        if opcode & 0x1000 == 0 {
            *cycles += cpu.write_pc(sys, cpu.r[PC].wrapping_add(offset));
        } else {
            cpu.r[LR] = cpu.r[PC].wrapping_add(offset << 11);
        }
        return;
    }
    let target = cpu.r[LR].wrapping_add((opcode & 0x7FF) << 1);
    cpu.r[LR] = cpu.r[PC].wrapping_sub(1);
    *cycles += cpu.write_pc(sys, target);
}
