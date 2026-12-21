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
use retroflux_cpu::decoder;

fn prefetch_cycles(sys: &System, cpu: &Cpu) -> i64 {
    1 + sys.code_waits(cpu).1
}

#[inline(always)]
fn region_adjust(sys: &System, cpu: &Cpu) -> i64 {
    let (nonseq, seq) = sys.code_waits(cpu);
    nonseq - seq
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
    dispatch::<FOLD>(cpu, sys, opcode as u16, &mut cycles);
    cpu.cycles += cycles;
}

#[decoder(16)]
#[inline(always)]
fn dispatch<const FOLD: bool>(cpu: &mut Cpu, sys: &mut System, word: u16, cycles: &mut i64) {
    let opcode = u32::from(word);
    match word {
        Lsl("00000 amount:u5 rm:r3 rd:r3") => {
            let value = cpu.r[rm];
            let (result, carry) = if amount == 0 {
                (value, cpu.cpsr & FLAG_C >> 29)
            } else {
                shift_lsl(value, amount)
            };
            logical_flags(cpu, result, carry);
            cpu.r[rd] = result;
        }
        Lsr("00001 amount:u5 rm:r3 rd:r3") => {
            let value = cpu.r[rm];
            let (result, carry) = if amount == 0 {
                (0, value >> 31)
            } else {
                shift_lsr(value, amount)
            };
            logical_flags(cpu, result, carry);
            cpu.r[rd] = result;
        }
        Asr("00010 amount:u5 rm:r3 rd:r3") => {
            let value = cpu.r[rm];
            let (result, carry) = if amount == 0 {
                let sign = value >> 31;
                (sign.wrapping_neg(), sign)
            } else {
                shift_asr(value, amount)
            };
            logical_flags(cpu, result, carry);
            cpu.r[rd] = result;
        }
        AddSub("00011 ..... ... ...") => add_sub_3bit(cpu, opcode),
        Immediate("001 .. ... ........") => immediate_op(cpu, word),
        Alu("010000 .... ... ...") => alu(cpu, sys, word, cycles),
        HighRegister("010001 .. .... ....") => high_register(cpu, sys, word, cycles),
        Literal("01001 ... ........") => load_pc_relative(cpu, sys, opcode, cycles),
        RegisterTransfer("0101 ... ... ... ...") => {
            load_store_register(cpu, sys, word, cycles);
            *cycles += region_adjust(sys, cpu);
        }
        ImmediateTransfer("011 .. ..... ... ...") => load_store_immediate(cpu, sys, opcode, cycles),
        Halfword("1000 load:bool ..... ... rd:r3") => {
            let address = immediate_address(cpu, opcode, 1);
            if load {
                cpu.r[rd] = sys.load16(cpu, address, cycles);
            } else {
                sys.store16(cpu, address, cpu.r[rd] as u16, cycles);
            }
            *cycles += region_adjust(sys, cpu);
        }
        StackRelative("1001 load:bool rd:r3 offset:u8") => {
            let address = cpu.r[SP].wrapping_add(offset << 2);
            if load {
                cpu.r[rd] = sys.load32(cpu, address, cycles);
            } else {
                sys.store32(cpu, address, cpu.r[rd], cycles);
            }
            *cycles += region_adjust(sys, cpu);
        }
        Address("1010 stack:bool rd:r3 offset:u8") => {
            let base = if stack { cpu.r[SP] } else { cpu.r[PC] & !3 };
            cpu.r[rd] = base.wrapping_add(offset << 2);
        }
        Misc("1011 .... ........") => misc(cpu, sys, word, cycles),
        BlockTransfer("1100 . ... ........") => block_transfer(cpu, sys, opcode, cycles),
        Conditional("1101 .... ........") => conditional::<FOLD>(cpu, sys, word, cycles),
        Branch("11100 offset:s11") => {
            *cycles += cpu.write_pc(sys, cpu.r[PC].wrapping_add(offset << 1));
            // A backward jump may land on a literal load or a branch trampoline.
            if FOLD && (offset as i32) < 0 && matches!(cpu.prefetch[0] >> 11, 9 | 28) {
                cpu.cycles += std::mem::take(cycles);
                repeat_stable_wait(cpu, sys);
            }
        }
        Undefined("11101 ...........") => cpu.raise_undefined(sys),
        BlPrefix("11110 offset:s11") => cpu.r[LR] = cpu.r[PC].wrapping_add(offset << 12),
        BlSuffix("11111 offset:u11") => {
            let target = cpu.r[LR].wrapping_add(offset << 1);
            cpu.r[LR] = cpu.r[PC].wrapping_sub(1);
            *cycles += cpu.write_pc(sys, target);
        }
    }
}

#[decoder(16)]
#[inline(always)]
fn conditional<const FOLD: bool>(cpu: &mut Cpu, sys: &mut System, word: u16, cycles: &mut i64) {
    match word {
        Undefined("1101 1110 ........") => cpu.raise_undefined(sys),
        Swi("1101 1111 number:b8") => sys.swi(cpu, number),
        _ => {
            let condition = (word >> 8 & 15) as u8;
            if cpu.condition(condition) {
                taken_branch::<FOLD>(cpu, sys, condition, u32::from(word), std::mem::take(cycles));
            }
        }
    }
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

#[decoder(16)]
#[inline(always)]
fn immediate_op(cpu: &mut Cpu, word: u16) {
    match word {
        Mov("... 00 rd:r3 immediate:u8") => {
            cpu.r[rd] = immediate;
            set_nz(cpu, immediate);
        }
        Cmp("... 01 rd:r3 immediate:u8") => {
            subtraction_flags(cpu, cpu.r[rd], immediate, cpu.r[rd].wrapping_sub(immediate))
        }
        Add("... 10 rd:r3 immediate:u8") => {
            let result = cpu.r[rd].wrapping_add(immediate);
            addition_flags(cpu, cpu.r[rd], immediate, result);
            cpu.r[rd] = result;
        }
        Sub("... 11 rd:r3 immediate:u8") => {
            let result = cpu.r[rd].wrapping_sub(immediate);
            subtraction_flags(cpu, cpu.r[rd], immediate, result);
            cpu.r[rd] = result;
        }
    }
}

#[decoder(16)]
#[inline(always)]
fn alu(cpu: &mut Cpu, sys: &mut System, word: u16, cycles: &mut i64) {
    let rd = (word & 7) as usize;
    let rm = (word >> 3 & 7) as usize;
    let operand = cpu.r[rm];
    let value = cpu.r[rd];
    match word {
        And("...... 0000 ... ...") => {
            cpu.r[rd] = value & operand;
            set_nz(cpu, value & operand);
        }
        Eor("...... 0001 ... ...") => {
            cpu.r[rd] = value ^ operand;
            set_nz(cpu, value ^ operand);
        }
        Lsl("...... 0010 ... ...") => register_shift(cpu, value, operand, 0, rd, cycles),
        Lsr("...... 0011 ... ...") => register_shift(cpu, value, operand, 1, rd, cycles),
        Asr("...... 0100 ... ...") => register_shift(cpu, value, operand, 2, rd, cycles),
        Adc("...... 0101 ... ...") => {
            let carry_in = cpu.cpsr >> 29 & 1;
            let result = value.wrapping_add(operand).wrapping_add(carry_in);
            addition_carry_flags(cpu, value, operand, carry_in, result);
            cpu.r[rd] = result;
        }
        Sbc("...... 0110 ... ...") => {
            let borrow_in = 1 - (cpu.cpsr >> 29 & 1);
            let result = value.wrapping_sub(operand).wrapping_sub(borrow_in);
            subtraction_carry_flags(cpu, value, operand, borrow_in, result);
            cpu.r[rd] = result;
        }
        Ror("...... 0111 ... ...") => register_shift(cpu, value, operand, 3, rd, cycles),
        Tst("...... 1000 ... ...") => set_nz(cpu, value & operand),
        Neg("...... 1001 ... ...") => {
            let result = operand.wrapping_neg();
            subtraction_flags(cpu, 0, operand, result);
            cpu.r[rd] = result;
        }
        Cmp("...... 1010 ... ...") => {
            subtraction_flags(cpu, value, operand, value.wrapping_sub(operand))
        }
        Cmn("...... 1011 ... ...") => {
            addition_flags(cpu, value, operand, value.wrapping_add(operand))
        }
        Orr("...... 1100 ... ...") => {
            cpu.r[rd] = value | operand;
            set_nz(cpu, value | operand);
        }
        Mul("...... 1101 ... ...") => {
            *cycles += sys.multiply_stall(cpu, multiply_wait(value, true));
            *cycles += region_adjust(sys, cpu);
            let result = value.wrapping_mul(operand);
            cpu.r[rd] = result;
            set_nz(cpu, result);
        }
        Bic("...... 1110 ... ...") => {
            cpu.r[rd] = value & !operand;
            set_nz(cpu, value & !operand);
        }
        Mvn("...... 1111 ... ...") => {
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

#[decoder(16)]
#[inline(always)]
fn high_register(cpu: &mut Cpu, sys: &mut System, word: u16, cycles: &mut i64) {
    let rd = (word & 7 | word >> 4 & 8) as usize;
    match word {
        Add("...... 00 . rm:r4 ...") => {
            cpu.r[rd] = cpu.r[rd].wrapping_add(cpu.r[rm]);
            if rd == PC {
                *cycles += cpu.write_pc(sys, cpu.r[PC]);
            }
        }
        Cmp("...... 01 . rm:r4 ...") => {
            let result = cpu.r[rd].wrapping_sub(cpu.r[rm]);
            subtraction_flags(cpu, cpu.r[rd], cpu.r[rm], result);
        }
        Mov("...... 10 . rm:r4 ...") => {
            cpu.r[rd] = cpu.r[rm];
            if rd == PC {
                *cycles += cpu.write_pc(sys, cpu.r[PC]);
            }
        }
        Bx("...... 11 . rm:r4 ...") => *cycles += bx(cpu, sys, cpu.r[rm]),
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
#[decoder(16)]
#[inline(always)]
fn load_store_register(cpu: &mut Cpu, sys: &mut System, word: u16, cycles: &mut i64) {
    let rd = (word & 7) as usize;
    let address = cpu.r[(word >> 3 & 7) as usize].wrapping_add(cpu.r[(word >> 6 & 7) as usize]);
    match word {
        Str(".... 000 ... ... ...") => sys.store32(cpu, address, cpu.r[rd], cycles),
        Strh(".... 001 ... ... ...") => sys.store16(cpu, address, cpu.r[rd] as u16, cycles),
        Strb(".... 010 ... ... ...") => sys.store8(cpu, address, cpu.r[rd] as u8, cycles),
        Ldrsb(".... 011 ... ... ...") => cpu.r[rd] = sys.load8(cpu, address, cycles) as i8 as u32,
        Ldr(".... 100 ... ... ...") => cpu.r[rd] = sys.load32(cpu, address, cycles),
        Ldrh(".... 101 ... ... ...") => cpu.r[rd] = sys.load16(cpu, address, cycles),
        Ldrb(".... 110 ... ... ...") => cpu.r[rd] = sys.load8(cpu, address, cycles),
        Ldrsh(".... 111 ... ... ...") => {
            let value = sys.load16(cpu, address, cycles);
            cpu.r[rd] = if address & 1 != 0 {
                value as i8 as u32
            } else {
                value as i16 as u32
            };
        }
    }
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

#[decoder(16)]
fn misc(cpu: &mut Cpu, sys: &mut System, word: u16, cycles: &mut i64) {
    match word {
        AddSp("1011 0000 0 offset:u7") => cpu.r[SP] = cpu.r[SP].wrapping_add(offset << 2),
        SubSp("1011 0000 1 offset:u7") => cpu.r[SP] = cpu.r[SP].wrapping_sub(offset << 2),
        Push("1011 010 link:bool list:b8") => push_pop(
            cpu,
            sys,
            u16::from(list) | (u16::from(link) << LR),
            Block::PUSH,
            cycles,
        ),
        Pop("1011 110 pc:bool list:b8") => push_pop(
            cpu,
            sys,
            u16::from(list) | (u16::from(pc) << PC),
            Block::POP,
            cycles,
        ),
        // Preserve the guest's extension and reversal instructions, but not 0xBA80..=0xBABF.
        Sxth("1011 0010 00 rm:r3 rd:r3") => cpu.r[rd] = cpu.r[rm] as i16 as u32,
        Sxtb("1011 0010 01 rm:r3 rd:r3") => cpu.r[rd] = cpu.r[rm] as i8 as u32,
        Uxth("1011 0010 10 rm:r3 rd:r3") => cpu.r[rd] = cpu.r[rm] & 0xffff,
        Uxtb("1011 0010 11 rm:r3 rd:r3") => cpu.r[rd] = cpu.r[rm] & 0xff,
        Rev("1011 1010 00 rm:r3 rd:r3") => cpu.r[rd] = cpu.r[rm].swap_bytes(),
        Rev16("1011 1010 01 rm:r3 rd:r3") => cpu.r[rd] = cpu.r[rm].swap_bytes().rotate_left(16),
        Revsh("1011 1010 11 rm:r3 rd:r3") => cpu.r[rd] = (cpu.r[rm] as i16).swap_bytes() as u32,
        // Unassigned miscellaneous encodings have no effect, unlike DE and E8..EF.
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
    cpu.cycles += cycles + cpu.refill(sys, target);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arm::{MODE_SYSTEM, MODE_UNDEFINED};

    const CODE: u32 = 0x0300_1000;

    fn instruction(sys: &mut System, op: u16) -> Cpu {
        let mut cpu = Cpu::new();
        sys.write16(&mut cpu, CODE, op);
        cpu.set_execution_mode(true);
        cpu.jump(sys, CODE);
        cpu
    }

    #[test]
    fn conditional_traps_and_branch_boundaries() {
        let mut sys = System::new(vec![]);
        for op in [0xde00, 0xdeff, 0xe800, 0xefff] {
            let mut cpu = instruction(&mut sys, op);
            step(&mut cpu, &mut sys);
            assert_eq!(cpu.mode(), MODE_UNDEFINED, "{op:04x}");
            assert_eq!((cpu.r[LR], cpu.r[PC], cpu.cycles), (CODE + 2, 8, 3));
        }
        let mut cpu = instruction(&mut sys, 0xdf08); // swi Sqrt
        cpu.r[0] = 81;
        step(&mut cpu, &mut sys);
        assert_eq!(cpu.r[0], 9);

        for (op, pc) in [
            (0xe3ff, CODE + 2052),
            (0xe400, CODE - 2042),
            (0xe7ff, CODE + 4),
        ] {
            let mut cpu = instruction(&mut sys, op);
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.mode(), cpu.r[PC], cpu.cycles), (MODE_SYSTEM, pc, 3));
        }
        let mut cpu = instruction(&mut sys, 0xf400); // most negative BL prefix
        step(&mut cpu, &mut sys);
        assert_eq!((cpu.r[LR], cpu.cycles), (CODE + 4 - 0x400000, 1));
    }

    #[test]
    fn reserved_reverse_selector_does_not_write_or_trap() {
        let mut sys = System::new(vec![]);
        for (op, expected) in [(0xba41, 0x3412_80ab), (0xba81, 7), (0xbac1, 0xffff_80ab)] {
            let mut cpu = instruction(&mut sys, op);
            cpu.r[0] = 0x1234_ab80;
            cpu.r[1] = 7;
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[1], cpu.cycles), (expected, 1), "{op:04x}");
        }
    }
}
