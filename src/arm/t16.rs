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
    1 + sys.code_waits(cpu).1
}

#[inline(always)]
fn region_adjust(sys: &System, cpu: &Cpu) -> i64 {
    let (nonseq, seq) = sys.code_waits(cpu);
    nonseq - seq
}

/// Sign-extended 11-bit branch field, as a byte displacement (halfwords × 2).
fn branch_offset(value: u32) -> i32 {
    (value << 21) as i32 >> 20
}

/// Execute one Thumb instruction.
#[inline(always)]
pub fn step(cpu: &mut Cpu, sys: &mut System) {
    run_step::<false>(cpu, sys);
}

#[inline(always)]
pub(super) fn run_step<const FOLD: bool>(cpu: &mut Cpu, sys: &mut System) {
    #[cfg(feature = "profile")]
    crate::profile::add(crate::profile::Counter::ThumbDispatch, 1);
    let opcode = opcode(cpu) & 0xFFFF;
    let mut cycles = prefetch_cycles(sys, cpu);
    // Taken ROM branches replace both slots without observing the discarded
    // fetch. Keep the normal advance for BIOS exits and traps.
    if FOLD && (0xd000..0xde00).contains(&opcode) && (8..=13).contains(&cpu.active_region) {
        let condition = (opcode >> 8 & 0xF) as u8;
        if cpu.condition(condition) {
            cpu.r[PC] = cpu.r[PC].wrapping_add(2);
            taken_branch::<FOLD>(cpu, sys, condition, opcode, cycles);
        } else {
            advance_pipeline(cpu, sys);
            cpu.cycles += cycles;
        }
        return;
    }
    advance_pipeline(cpu, sys);
    match opcode >> 13 {
        0 => shift_or_add_sub(cpu, opcode, &mut cycles, sys),
        1 => immediate_op(cpu, opcode),
        2 if opcode & 0x1000 != 0 => load_store_register(cpu, sys, opcode, &mut cycles),
        2 => match opcode >> 10 & 3 {
            0 => alu(cpu, sys, opcode, &mut cycles),
            1 => high_register(cpu, sys, opcode, &mut cycles),
            _ => load_pc_relative(cpu, sys, opcode, &mut cycles),
        },
        3 => load_store_immediate(cpu, sys, opcode, &mut cycles),
        4 => halfword_or_stack(cpu, sys, opcode, &mut cycles),
        5 => {
            if opcode & 0x1000 == 0 {
                load_address(cpu, opcode);
            } else {
                misc(cpu, sys, opcode, &mut cycles);
            }
        }
        6 if opcode & 0x1000 != 0 => {
            let condition = (opcode >> 8 & 0xF) as u8;
            match condition {
                0xF => sys.swi(cpu, opcode as u8),
                0xE => cpu.raise_undefined(sys),
                _ if cpu.condition(condition) => {
                    taken_branch::<FOLD>(cpu, sys, condition, opcode, cycles);
                    return;
                }
                _ => {}
            }
        }
        6 => block_transfer(cpu, sys, opcode, &mut cycles),
        7 => match opcode >> 12 {
            0xF => long_branch(cpu, sys, opcode, &mut cycles),
            0xE if opcode & 0x0800 != 0 => cpu.raise_undefined(sys),
            0xE => {
                let offset = branch_offset(opcode & 0x7FF) as u32;
                cycles += cpu.write_pc(sys, cpu.r[PC].wrapping_add(offset));
                // A backward jump may land on a literal load or a branch
                // trampoline leading to the wait condition.
                if FOLD && opcode & 0x400 != 0 && matches!(cpu.prefetch[0] >> 11, 9 | 28) {
                    cpu.cycles += cycles;
                    repeat_stable_wait(cpu, sys);
                    return;
                }
            }
            // Unreachable: the opcode is masked to 16 bits.
            _ => {}
        },
        // Unreachable: the opcode is masked to 16 bits.
        _ => {}
    }
    cpu.cycles += cycles;
}

#[inline(always)]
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
    let kind = opcode >> 11 & 3;
    let (result, carry) = match kind {
        0 if amount == 0 => (value, cpu.cpsr & FLAG_C >> 29),
        // LSR #0 is a 32-bit shift: zero result, carry from bit 31.
        1 if amount == 0 => (0, value >> 31),
        _ => (result, carry),
    };
    logical_flags(cpu, result, carry);
    cpu.r[rd] = result;
    let _ = cycles;
}

/// Format 2: ADD/SUB with a 3-bit register or immediate second operand.
fn add_sub_3bit(cpu: &mut Cpu, opcode: u32) {
    let rd = (opcode & 7) as usize;
    let rs = (opcode >> 3 & 7) as usize;
    let operand = if opcode & 0x400 != 0 {
        opcode >> 6 & 7
    } else {
        cpu.r[(opcode >> 6 & 7) as usize]
    };
    let value = cpu.r[rs];
    let result = if opcode & 0x200 != 0 {
        subtraction_flags(cpu, value, operand, value.wrapping_sub(operand));
        value.wrapping_sub(operand)
    } else {
        addition_flags(cpu, value, operand, value.wrapping_add(operand));
        value.wrapping_add(operand)
    };
    cpu.r[rd] = result;
}

#[inline(always)]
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

#[inline(always)]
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

#[inline(always)]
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

#[inline(always)]
fn load_pc_relative(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode >> 8 & 7) as usize;
    let address = literal_address(cpu.r[PC], opcode);
    cpu.r[rd] = sys.load32(cpu, address, cycles);
    *cycles += region_adjust(sys, cpu);
}

/// Format 7: register-offset transfers; bits 11-9 select the access.
#[inline(always)]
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

#[inline(always)]
fn load_store_immediate(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode & 7) as usize;
    let byte = opcode & 0x1000 != 0;
    let address = immediate_address(cpu, opcode, if byte { 0 } else { 2 });
    transfer_word_byte(cpu, sys, opcode, rd, address, byte, cycles);
    *cycles += region_adjust(sys, cpu);
}

#[inline(always)]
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

#[inline(always)]
fn halfword_or_stack(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    if opcode & 0x1000 == 0 {
        let rd = (opcode & 7) as usize;
        let address = immediate_address(cpu, opcode, 1);
        if opcode & 0x0800 != 0 {
            cpu.r[rd] = sys.load16(cpu, address, cycles);
        } else {
            sys.store16(cpu, address, cpu.r[rd] as u16, cycles);
        }
    } else {
        let rd = (opcode >> 8 & 7) as usize;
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
    match opcode >> 6 {
        // 7-bit immediate, scaled to a word count.
        0x2C0 | 0x2C1 => cpu.r[SP] = cpu.r[SP].wrapping_add((opcode & 0x7F) << 2),
        0x2C2 | 0x2C3 => cpu.r[SP] = cpu.r[SP].wrapping_sub((opcode & 0x7F) << 2),
        0x2C8 | 0x2C9 | 0x2CA | 0x2CB | 0x2E8 | 0x2E9 | 0x2EB => {
            extend_reverse(cpu, opcode, opcode >> 6)
        }
        // Bit 2 of the selector is the R flag; bits 1-0 are list bits 7-6.
        0x2D0..=0x2D7 => push_pop(
            cpu,
            sys,
            (opcode & 0xFF) as u16 | if opcode & 0x0100 != 0 { 1 << LR } else { 0 },
            Block::PUSH,
            cycles,
        ),
        0x2F0..=0x2F7 => push_pop(
            cpu,
            sys,
            (opcode & 0xFF) as u16 | if opcode & 0x0100 != 0 { 1 << PC } else { 0 },
            Block::POP,
            cycles,
        ),
        _ => {}
    }
}

/// Sign/zero extensions and byte reversals (0xB2xx, 0xBAxx), selected by
/// `opcode >> 6` (0x2C8-0x2CB, 0x2E8, 0x2E9, 0x2EB).
fn extend_reverse(cpu: &mut Cpu, opcode: u32, kind: u32) {
    let value = cpu.r[(opcode >> 3 & 7) as usize];
    let result = match kind {
        0x2C8 => i32::from(value as u16 as i16) as u32,
        0x2C9 => i32::from(value as i8) as u32,
        0x2CA => u32::from(value as u16),
        0x2CB => u32::from(value as u8),
        0x2E8 => value.swap_bytes(),
        0x2E9 => {
            let swap_halves = |half: u32| (half & 0xFF) << 8 | half >> 8 & 0xFF;
            swap_halves(value) | swap_halves(value >> 16) << 16
        }
        _ => {
            let swapped = (value & 0xFF) << 8 | value >> 8 & 0xFF;
            i32::from(swapped as u16 as i16) as u32
        }
    };
    cpu.r[(opcode & 7) as usize] = result;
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

#[inline(always)]
fn taken_branch<const FOLD: bool>(
    cpu: &mut Cpu,
    sys: &mut System,
    condition: u8,
    opcode: u32,
    cycles: i64,
) {
    let offset = (opcode as u8 as i8 as i32) << 1;
    let target = cpu.r[PC].wrapping_add(offset as u32);
    let poll = (sys.settings.remove_idle
        && condition == 0
        && offset <= -10
        && (8..=13).contains(&cpu.active_region))
    .then(|| ram_poll(cpu, sys, target))
    .flatten();
    cpu.cycles += cycles + cpu.write_pc(sys, target);
    cpu.poll = poll;
    // Probe loads and calls in equality waits or short loops (e.g. load,
    // compare, branch). Longer relational loops are usually counted work:
    // probing them sends every iteration through the single-step decoder.
    if FOLD
        && (condition <= 1 || offset >= -8)
        && offset < 0
        && matches!(cpu.prefetch[0] >> 11, 13 | 15 | 17 | 30)
    {
        repeat_stable_wait(cpu, sys);
    }
}

fn immediate_address(cpu: &Cpu, op: u32, scale: u32) -> u32 {
    let base = cpu.r[(op >> 3 & 7) as usize];
    base.wrapping_add((op >> 6 & 31) << scale)
}

fn literal_address(pc: u32, op: u32) -> u32 {
    (pc & !3).wrapping_add((op & 0xff) << 2)
}

fn stable_load(cpu: &Cpu, sys: &System, op: u32) -> bool {
    let scale = match op >> 11 {
        9 => {
            // The probe runs before the decoder advances the Thumb pipeline.
            let address = literal_address(cpu.r[PC].wrapping_add(2), op);
            return (8..=13).contains(&(address >> 24));
        }
        13 => 2,
        15 => 0,
        17 => 1,
        _ => return false,
    };
    let address = immediate_address(cpu, op, scale);
    if scale == 1 && sys.mem.eeprom_port(address) {
        return sys.mem.save.stable_serial_status(
            sys.sys_time(cpu),
            sys.timeline.now().saturating_add(cpu.next_event),
        );
    }
    // DISPSTAT and VCOUNT are plain halfword latches updated only at
    // device events. Other I/O may sample the clock or have side effects.
    matches!(address >> 24, 2 | 3) || (scale <= 1 && matches!(address, 0x0400_0004..=0x0400_0007))
}

#[test]
fn literal_probe_checks_the_address_after_pipeline_advance() {
    let mut cpu = Cpu::new();
    let sys = System::new(vec![]);
    // LDR r0,[pc,#4] at the very end of the Game Pak window.
    cpu.r[PC] = 0x0dff_fffc;
    assert!(!stable_load(&cpu, &sys, 0x4801));
    cpu.r[PC] -= 2;
    assert!(!stable_load(&cpu, &sys, 0x4801));
    cpu.r[PC] -= 2;
    assert!(stable_load(&cpu, &sys, 0x4801));
}

// Allow single-register saves and restores only on aligned RAM stacks.
// A push must rewrite the same word: then even an aliasing load is stable.
fn stable_stack(cpu: &Cpu, sys: &mut System, op: u32) -> bool {
    let list = op & 0x1ff;
    if !list.is_power_of_two() || cpu.r[SP] & 3 != 0 {
        return false;
    }
    if op & 0x800 != 0 {
        // POP, excluding PC
        return list != 0x100 && matches!(cpu.r[SP] >> 24, 2 | 3);
    }
    let address = cpu.r[SP].wrapping_sub(4);
    let reg = if list == 0x100 {
        LR
    } else {
        list.trailing_zeros() as usize
    };
    matches!(address >> 24, 2 | 3) && sys.read32(cpu, address) == cpu.r[reg]
}

// This is not idle removal: even with "Don't Remove", account for every
// iteration's cycles and stop at the same instruction as the slow decoder.
// Execute a real iteration, admitting only register operations, branches
// within Game Pak ROM and stable memory accesses. No memory changes,
// clock-dependent reads or exceptions. Check each address at the access:
// a loop can change and restore its base.
#[inline(never)]
fn repeat_stable_wait(cpu: &mut Cpu, sys: &mut System) {
    if cpu.poll.is_some()
        || !(8..=13).contains(&cpu.active_region)
        || cpu.next_event.saturating_sub(cpu.cycles) < 64
    {
        return;
    }
    let start = cpu.cycles;
    let regs = cpu.r;
    let flags = cpu.cpsr;
    let pipeline = cpu.prefetch;
    let region = cpu.active_region;
    for _ in 0..16 {
        let op = opcode(cpu);
        match op {
            0..=0x43ff | 0x4500..=0x45ff | 0xd000..=0xddff | 0xe000..=0xe7ff => {}
            0x4600..=0x46ff if op & 0x87 != 0x87 => {} // MOV, not to PC
            0xf000..=0xffff => {}                      // BL prefix/suffix
            0x4700..=0x47ff if cpu.r[(op >> 3 & 15) as usize] & 1 != 0 => {} // Thumb BX
            0xb400..=0xb5ff | 0xbc00..=0xbdff if stable_stack(cpu, sys, op) => {}
            _ if stable_load(cpu, sys, op) => {}
            _ => return,
        }
        step(cpu, sys);
        if cpu.cycles >= cpu.next_event || cpu.active_region != region || cpu.poll.is_some() {
            return;
        }
        if cpu.r[PC] == regs[PC] {
            // A taken branch refills both slots and resets bus prefetch.
            // Only whole iterations fit; the normal decoder runs any tail
            // and accounts for the last instruction's event overshoot.
            let period = cpu.cycles - start;
            if period > 0
                && cpu.r == regs
                && cpu.cpsr == flags
                && cpu.prefetch == pipeline
                && sys.last_prefetched_pc == 0
            {
                let remaining = cpu.next_event - cpu.cycles;
                #[cfg(feature = "profile")]
                crate::profile::add(
                    crate::profile::Counter::ThumbWait,
                    (remaining / period) as u64,
                );
                cpu.cycles += remaining / period * period;
            }
            return;
        }
    }
}

/// A stable interrupt wait sleeps between scheduler events. Spinning instead
/// can run past a DAC deadline. Only accept a fixed RAM load followed by
/// low-register ALU instructions, with no possible concurrent DMA writer.
#[inline(never)]
fn ram_poll(cpu: &mut Cpu, sys: &mut System, target: u32) -> Option<([u32; 8], u32, u32)> {
    use crate::gba::io;
    // The fetch window is latched. A wrapped PC or a branch out of this
    // region does not describe a contiguous loop in the current ROM.
    let region = u32::from(cpu.active_region);
    if cpu.r[PC] >> 24 != region || target >> 24 != region {
        return None;
    }
    // A flag wait masks a RAM value, compares the result with zero and
    // branches back while clear. Ordinary delay loops must keep spinning.
    let compare = sys.fetch(cpu, cpu.r[PC] - 6);
    let mask = sys.fetch(cpu, cpu.r[PC] - 8);
    if compare & 0xf8ff != 0x2800 || mask & 0xffc0 != 0x4000 || mask & 7 != compare >> 8 & 7 {
        return None;
    }
    let load = sys.fetch(cpu, target);
    // IRQ flags are halfwords. Require the load to feed the AND.
    let flag = load & 7;
    if load >> 11 != 17 || (flag != mask & 7 && flag != mask >> 3 & 7) {
        return None;
    }
    let base = cpu.r[(load >> 3 & 7) as usize];
    let address = base.wrapping_add((load >> 6 & 31) * 2);
    // External RAM polling has bus waits that affect event dispatch.
    if address >> 24 != 3
        || cpu.cpsr & super::PSR_I != 0
        || sys.reg(io::IME) & 1 == 0
        // Require a recurring wakeup, not merely an unmasked interrupt.
        || sys.reg(io::IE) & 1 == 0
        || sys.reg(io::DISPSTAT) & 8 == 0
        // Check before remembering a poll: a one-shot DMA can change the
        // flag after the next load and disable itself before the branch.
        || sys.dma.may_write_work_ram()
    {
        return None;
    }
    let state = (std::array::from_fn(|i| cpu.r[i]), cpu.cpsr, cpu.r[PC]);
    if cpu.poll != Some(state) {
        return Some(state);
    }
    if (target + 2..cpu.r[PC] - 4)
        .step_by(2)
        .any(|pc| sys.fetch(cpu, pc) >= 0x4400)
    {
        return None;
    }
    io::halt(sys, cpu);
    None
}

/// Long branch: the prefix (0xF000-0xF7FF) scales its 11-bit field to 4096
/// into LR; the suffix (0xF800-0xFFFF) adds the low half of the target.
fn long_branch(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    if opcode & 0x0800 == 0 {
        let offset = branch_offset(opcode & 0x7FF) as u32;
        cpu.r[LR] = cpu.r[PC].wrapping_add(offset << 11);
        return;
    }
    let target = cpu.r[LR].wrapping_add((opcode & 0x7FF) << 1);
    cpu.r[LR] = cpu.r[PC].wrapping_sub(1);
    *cycles += cpu.write_pc(sys, target);
}
