//! ARM (32-bit) instruction execution with the oracle's cycle accounting.
//!
//! Every instruction charges one prefetch cycle plus the sequential fetch wait
//! of its code region; memory accesses add their region's wait (plus the
//! internal cycles), and pipeline refills charge a non-sequential followed by
//! a sequential fetch of the target region.

use super::ops::{
    AluResult, Shift, add, arm_immediate, arm_shifted_operand, logical, set_long_nz, set_nz, sub,
};
use super::{Cpu, LR, MODE_SYSTEM, MODE_USER, PC, PSR_F, PSR_I, PSR_T, advance_pipeline, opcode};
use crate::gba::{Block, System};
use retroflux_cpu::decoder;

const PSR_FLAGS: u32 = 0xFF00_0000;
const PSR_STATE: u32 = PSR_I | PSR_F | PSR_T;
const PSR_MODE: u32 = 0x1F;
const PSR_CONTROL: u32 = PSR_STATE | PSR_MODE;

/// Sequential fetch wait of the code region for the current state.
fn prefetch_cycles(sys: &System, cpu: &Cpu) -> i64 {
    1 + sys.code_waits(cpu).1
}

/// Non-sequential minus sequential fetch wait of the code region.
fn region_adjust(sys: &System, cpu: &Cpu) -> i64 {
    let (nonseq, seq) = sys.code_waits(cpu);
    nonseq - seq
}

/// Prefetch-buffer stall for `wait` internal cycles of a multiply.
fn multiply_stall(sys: &mut System, cpu: &Cpu, wait: i64) -> i64 {
    sys.multiply_stall(cpu, wait)
}

/// Execute one ARM instruction.
#[inline(always)]
pub fn step(cpu: &mut Cpu, sys: &mut System) {
    run_step::<false>(cpu, sys);
}

#[inline(always)]
pub(super) fn run_step<const FOLD: bool>(cpu: &mut Cpu, sys: &mut System) {
    if FOLD && cpu.active_region == 3 {
        run_iwram(cpu, sys);
        return;
    }
    #[cfg(feature = "profile")]
    crate::profile::add(crate::profile::Counter::ArmDispatch, 1);
    let opcode = opcode(cpu);
    let cycles = prefetch_cycles(sys, cpu);
    advance_pipeline(cpu, sys);
    let condition = (opcode >> 28) as u8;
    if condition != 0xE && !cpu.condition(condition) {
        cpu.cycles += cycles;
        return;
    }
    execute::<FOLD>(cpu, sys, opcode, cycles);
}

#[inline(always)]
fn execute<const FOLD: bool>(cpu: &mut Cpu, sys: &mut System, opcode: u32, mut cycles: i64) {
    dispatch::<FOLD>(cpu, sys, opcode, &mut cycles);
    cpu.cycles += cycles;
}

#[decoder(32)]
#[inline(always)]
fn dispatch<const FOLD: bool>(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    match opcode {
        Register(".... 000 ..... .... .... .... .... ....") => {
            register_group(cpu, sys, opcode, cycles)
        }
        Immediate(".... 001 ..... .... .... .... .... ....") => {
            data_processing(cpu, sys, opcode, cycles)
        }
        Single(".... 01 ...... rn:r4 rd:r4 .... .... ....") => {
            single_transfer::<false>(cpu, sys, opcode, rn, rd, cycles)
        }
        BlockTransfer(".... 100 before:bool up:bool .. load:bool rn:r4 list:u16") => {
            let block = Block { load, before, up };
            block_transfer(cpu, sys, opcode, rn, list as u16, block, cycles)
        }
        Branch(".... 101 ..... .... .... .... .... ....") => {
            *cycles += branch(cpu, sys, opcode);
            // Publish the full charge before probing the next iteration.
            cpu.cycles += std::mem::take(cycles);
            if FOLD && matches!(cpu.prefetch[1], 0x8aff_fffd | 0x1aff_fffd) {
                repeat_countdown(cpu, sys);
            } else if FOLD && opcode == 0xbaff_fffb && cpu.active_region == 0 {
                crate::gba::bios::repeat_video_copy(cpu, sys);
            } else if FOLD && opcode == 0xbaff_fffc && cpu.active_region == 0 {
                crate::gba::bios::repeat_ram_fill(cpu, sys);
            }
        }
        CoprocessorTransfer(".... 110 ..... .... .... .... .... ....") => {}
        CoprocessorOperation(".... 1110 .... .... .... .... .... ....") => {}
        Swi(".... 1111 number:b8 .... .... .... ....") => sys.swi(cpu, number),
    }
}

// MUL only (no accumulate, long result or flag update).
fn plain_mul(op: u32) -> bool {
    op & 0x0ff0_00f0 == 0x90
}

/// An ordinary MUL in IWRAM has no fetch waits or cartridge prefetch stall.
fn iwram_mul(cpu: &mut Cpu, op: u32) -> i64 {
    let rd = (op >> 16 & 15) as usize;
    if rd == PC {
        return 0;
    }
    let rs = cpu.r[(op >> 8 & 15) as usize];
    cpu.r[rd] = rs.wrapping_mul(cpu.r[(op & 15) as usize]);
    multiply_wait(rs, true)
}

/// Keep the pipeline local through IWRAM arithmetic. Materialize it before
/// bus accesses, which can observe the queue or change the next deadline.
#[inline(never)]
fn run_iwram(cpu: &mut Cpu, sys: &mut System) {
    // IWRAM has no fetch waits. Keep PC current for register operands,
    // even when the queue and cycle counter need not be written back.
    let mut cycles = cpu.cycles;
    let [mut op, mut next] = cpu.prefetch;
    let mut pc = cpu.r[PC];
    while cycles < cpu.next_event && cpu.active_region == 3 && !cpu.thumb() {
        #[cfg(feature = "profile")]
        crate::profile::arm_iwram();
        let rd = (op >> 12 & 15) as usize;
        let rn = (op >> 16 & 15) as usize;
        pc = pc.wrapping_add(4);
        cpu.r[PC] = pc;
        let cond = (op >> 28) as u8;
        if cond == 14 || cpu.condition(cond) {
            match op >> 20 & 255 {
                0 if plain_mul(op) => cycles += iwram_mul(cpu, op),
                // A direct branch replaces both slots. Skip the discarded sequential
                // fetch and keep the refill in this loop for local IWRAM targets.
                0xa0..=0xbf if branch_target(pc, op) >> 24 == 3 => {
                    cycles += 1 + branch(cpu, sys, op);
                    if matches!(cpu.prefetch[1], 0x8aff_fffd | 0x1aff_fffd) {
                        cpu.cycles = cycles;
                        repeat_countdown(cpu, sys);
                        cycles = cpu.cycles;
                    }
                    pc = cpu.r[PC];
                    [op, next] = cpu.prefetch;
                    continue;
                }
                // Common flag-preserving operations bypass the full ALU.
                0x08 if op & 0x10 == 0 && rd != PC => {
                    let m = arm_shifted_operand(cpu, op, cpu.carry()).0;
                    cpu.r[rd] = cpu.r[rn].wrapping_add(m);
                }
                0x28 if rd != PC => cpu.r[rd] = cpu.r[rn].wrapping_add(arm_immediate(op)),
                0x38 if rd != PC => cpu.r[rd] = cpu.r[rn] | arm_immediate(op),
                0x3a if rd != PC => cpu.r[rd] = arm_immediate(op),
                0x3c if rd != PC => cpu.r[rd] = cpu.r[rn] & !arm_immediate(op),
                // Exclude register shifts, special encodings (BX, PSR) and PC writes.
                0x00..=0x3f
                    if op & 0x0200_0010 != 0x10 && op & 0x0190_0000 != 0x0100_0000 && rd != PC =>
                {
                    arithmetic(cpu, sys, op, &mut cycles);
                }
                _ => {
                    cpu.prefetch = [next, sys.fetch(cpu, pc)];
                    cpu.cycles = cycles;
                    // Specialize ordinary transfers without PC writeback or refill.
                    let mut elapsed = 1;
                    if op & 0x0c00_0000 == 0x0400_0000 && rn != PC && rd != PC {
                        single_transfer::<false>(cpu, sys, op, rn, rd, &mut elapsed);
                        cpu.cycles += elapsed;
                    } else if op & 0x0e00_0090 == 0x90 && op & 0x60 != 0 && rn != PC && rd != PC {
                        single_transfer::<true>(cpu, sys, op, rn, rd, &mut elapsed);
                        cpu.cycles += elapsed;
                    } else {
                        execute::<true>(cpu, sys, op, 1);
                    }
                    pc = cpu.r[PC];
                    [op, next] = cpu.prefetch;
                    cycles = cpu.cycles;
                    continue;
                }
            }
        }
        cycles += 1;
        op = next;
        next = sys.fetch(cpu, pc);
    }
    cpu.prefetch = [op, next];
    cpu.cycles = cycles;
}

/// Fold complete iterations of `subs Rn,Rn,#step; bhi/bne .-4` after
/// the taken branch. Both instructions are now queued, even on entry from
/// self-modifying code. Every taken branch restores this same pipeline.
#[inline(never)]
fn repeat_countdown(cpu: &mut Cpu, sys: &System) {
    let opcode = cpu.prefetch[0];
    let rd = (opcode >> 12 & 15) as usize;
    if opcode >> 20 != 0xe25 || rd == PC || rd != (opcode >> 16 & 15) as usize {
        return;
    }
    let step = arm_immediate(opcode);
    let (nonseq, seq) = sys.code_waits(cpu);
    // Two sequential advances, then the non-sequential/sequential refill.
    let period = 4 + nonseq + 3 * seq;
    let remaining = cpu.next_event.saturating_sub(cpu.cycles);
    if step == 0 || remaining < period {
        return;
    }
    // Leave zero, underflow and any partial iteration to normal execution.
    let taken = cpu.r[rd].saturating_sub(1) / step;
    let count = i64::from(taken).min(remaining / period);
    if count != 0 {
        #[cfg(feature = "profile")]
        crate::profile::add(crate::profile::Counter::ArmCountdown, count as u64);
        let result = cpu.r[rd] - count as u32 * step;
        sub(result + step, step, 1).set_flags(cpu);
        cpu.r[rd] = result;
        cpu.cycles += count * period;
    }
}

/// Only register forms reserve bit 7 + bit 4 for non-ALU operations.
#[decoder(32)]
#[inline(always)]
fn register_group(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    match opcode {
        ImmediateShift(".... 000 ..... .... .... .... ...0 ....") => {
            data_processing(cpu, sys, opcode, cycles)
        }
        RegisterShift(".... 000 ..... .... .... .... 0..1 ....") => {
            data_processing(cpu, sys, opcode, cycles)
        }
        Multiply(".... 000 00... .... .... .... 1001 ....") => multiply(cpu, sys, opcode, cycles),
        MultiplyLong(".... 000 01... .... .... .... 1001 ....") => {
            multiply_long(cpu, sys, opcode, cycles)
        }
        // As in the guest's SWP/SWPB aliases, bit 21 is ignored.
        Swap(".... 000 10 byte:bool .0 rn:r4 rd:r4 0000 1001 rm:r4") => {
            swap(cpu, sys, rn, rd, rm, byte, cycles)
        }
        Halfword(".... 000 ..... rn:r4 rd:r4 .... 1011 ....") => {
            single_transfer::<true>(cpu, sys, opcode, rn, rd, cycles)
        }
        Signed(".... 000 ..... rn:r4 rd:r4 .... 11.1 ....") => {
            single_transfer::<true>(cpu, sys, opcode, rn, rd, cycles)
        }
        _ => cpu.raise_undefined(sys),
    }
}

#[decoder(32)]
#[inline(always)]
fn data_processing(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    match opcode {
        TestWithoutS(".... ... 10..0 .... .... .... .... ....") => {
            test_space(cpu, sys, opcode, cycles)
        }
        _ => arithmetic(cpu, sys, opcode, cycles),
    }
}

/// With S clear, only a subset of test encodings access status registers.
#[decoder(32)]
#[inline(always)]
fn test_space(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    match opcode {
        Mrs(".... 00010 saved:bool 00 1111 rd:r4 0000 0000 0000") => {
            cpu.r[rd] = if saved { cpu.spsr } else { cpu.cpsr };
        }
        MsrImmediate(".... 00110 .10 .... 1111 .... .... ....") => {
            write_status(cpu, sys, opcode, arm_immediate(opcode))
        }
        MsrRegister(".... 00010 .10 .... 1111 .... .... ....") => {
            register_status(cpu, sys, opcode, cycles)
        }
        _ => arithmetic(cpu, sys, opcode, cycles),
    }
}

/// BX occupies one exact sub-encoding of the permissive register MSR space.
#[decoder(32)]
#[inline(always)]
fn register_status(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    match opcode {
        Bx(".... 0001 0010 1111 1111 1111 0001 rm:r4") => *cycles += bx(cpu, sys, cpu.r[rm]),
        _ => write_status(cpu, sys, opcode, cpu.r[(opcode & 15) as usize]),
    }
}

#[inline(always)]
fn arithmetic(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let register_shift = opcode & 0x0200_0010 == 0x0000_0010;
    if register_shift {
        *cycles += 1;
    }
    let rd = (opcode >> 12 & 0xF) as usize;
    let rn = (opcode >> 16 & 0xF) as usize;
    let carry_in = cpu.carry();
    let (operand, shifter_carry) = arm_shifted_operand(cpu, opcode, carry_in);
    let mut n = cpu.r[rn];
    if rn == PC && register_shift {
        n = n.wrapping_add(4);
    }
    let kind = (opcode >> 21 & 0xF) as u8;
    // Test operations set flags without an S bit.
    let set_flags = opcode & 0x10_0000 != 0 || matches!(kind, 0x8..=0xB);
    let result = alu(kind, n, operand, carry_in, shifter_carry, cpu.cpsr);
    if set_flags {
        if rd == PC && has_spsr(cpu) {
            cpu.cpsr = cpu.spsr;
            cpu.read_cpsr(sys);
        } else {
            result.set_flags(cpu);
        }
    }
    if matches!(kind, 0x8..=0xB) {
        return;
    }
    if rd == PC {
        cpu.r[PC] = result.value;
        *cycles += cpu.write_pc(sys, result.value);
    } else {
        cpu.r[rd] = result.value;
    }
}

#[decoder(8)]
#[inline(always)]
fn alu(kind: u8, n: u32, operand: u32, carry: u32, shifter_carry: u32, cpsr: u32) -> AluResult {
    let logic = |value| logical(value, shifter_carry, cpsr);
    match kind {
        And(".... 0000") => logic(n & operand),
        Eor(".... 0001") => logic(n ^ operand),
        Sub(".... 0010") => sub(n, operand, 1),
        Rsb(".... 0011") => sub(operand, n, 1),
        Add(".... 0100") => add(n, operand, 0),
        Adc(".... 0101") => add(n, operand, carry),
        Sbc(".... 0110") => sub(n, operand, carry),
        Rsc(".... 0111") => sub(operand, n, carry),
        Tst(".... 1000") => logic(n & operand),
        Teq(".... 1001") => logic(n ^ operand),
        Cmp(".... 1010") => sub(n, operand, 1),
        Cmn(".... 1011") => add(n, operand, 0),
        Orr(".... 1100") => logic(n | operand),
        Mov(".... 1101") => logic(operand),
        Bic(".... 1110") => logic(n & !operand),
        Mvn(".... 1111") => logic(!operand),
    }
}

fn has_spsr(cpu: &Cpu) -> bool {
    !matches!(cpu.privilege_mode(), MODE_SYSTEM | MODE_USER)
}

fn write_status(cpu: &mut Cpu, sys: &mut System, opcode: u32, operand: u32) {
    let use_spsr = opcode & 0x0040_0000 != 0;
    let mut mask = 0;
    if opcode & 0x1_0000 != 0 {
        mask |= PSR_CONTROL;
    }
    if opcode & 0x8_0000 != 0 {
        mask |= PSR_FLAGS;
    }
    if use_spsr {
        cpu.spsr = (cpu.spsr & !mask) | (operand & mask) | 0x10;
        return;
    }
    if mask & PSR_FLAGS != 0 {
        cpu.cpsr = (cpu.cpsr & !PSR_FLAGS) | (operand & PSR_FLAGS);
    }
    if mask & PSR_STATE != 0 {
        cpu.cpsr = (cpu.cpsr & !PSR_STATE) | (operand & PSR_STATE);
    }
    if cpu.privilege_mode() != MODE_USER && mask & PSR_MODE != 0 {
        let mode = (operand & 0xF) | 0x10;
        cpu.set_privilege_mode(mode);
        cpu.cpsr = (cpu.cpsr & !PSR_MODE) | (operand & PSR_MODE);
    }
    cpu.read_cpsr(sys);
    if cpu.thumb() {
        // A Thumb NOP separates the state change from the Thumb stream.
        cpu.prefetch[0] = THUMB_NOP;
        cpu.prefetch[1] &= 0xFFFF;
        cpu.r[PC] = cpu.r[PC].wrapping_add(2);
    } else {
        cpu.prefetch[0] = sys.fetch(cpu, cpu.r[PC].wrapping_sub(4));
        cpu.prefetch[1] = sys.fetch(cpu, cpu.r[PC]);
    }
}

/// `mov r8, r8`: the Thumb NOP queued after a state-changing MSR.
const THUMB_NOP: u32 = 0x46C0;

/// 1..=4 internal cycles depending on the multiplier operand's leading bits.
#[inline(always)]
pub fn multiply_wait(rs: u32, signed: bool) -> i64 {
    let significant = if signed && (rs as i32) < 0 { !rs } else { rs };
    i64::from(4 - (significant.leading_zeros() / 8).min(3))
}

fn multiply(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode >> 16 & 0xF) as usize;
    let rs = (opcode >> 8 & 0xF) as usize;
    let rm = (opcode & 0xF) as usize;
    let rn = (opcode >> 12 & 0xF) as usize;
    if rd != PC {
        let accumulate = opcode & 0x0020_0000 != 0;
        let wait = multiply_wait(cpu.r[rs], true) + i64::from(accumulate);
        *cycles += multiply_stall(sys, cpu, wait);
        let product = cpu.r[rm].wrapping_mul(cpu.r[rs]);
        let result = if accumulate {
            product.wrapping_add(cpu.r[rn])
        } else {
            product
        };
        if opcode & 0x0010_0000 != 0 {
            set_nz(cpu, result);
        }
        cpu.r[rd] = result;
    }
    *cycles += region_adjust(sys, cpu);
}

fn multiply_long(cpu: &mut Cpu, sys: &mut System, opcode: u32, cycles: &mut i64) {
    let rd = (opcode >> 12 & 0xF) as usize;
    let rd_hi = (opcode >> 16 & 0xF) as usize;
    let rs = (opcode >> 8 & 0xF) as usize;
    let rm = (opcode & 0xF) as usize;
    let signed = opcode & 0x0040_0000 != 0;
    let accumulate = opcode & 0x0020_0000 != 0;
    if rd_hi != PC && rd != PC {
        let wait = multiply_wait(cpu.r[rs], signed) + 1 + i64::from(accumulate);
        let product: u64 = if signed {
            (i64::from(cpu.r[rm] as i32) * i64::from(cpu.r[rs] as i32)) as u64
        } else {
            u64::from(cpu.r[rm]) * u64::from(cpu.r[rs])
        };
        let result = if accumulate {
            product.wrapping_add(u64::from(cpu.r[rd]))
        } else {
            product
        };
        let hi = result >> 32;
        cpu.r[rd] = result as u32;
        cpu.r[rd_hi] = if accumulate {
            cpu.r[rd_hi].wrapping_add(hi as u32)
        } else {
            hi as u32
        };
        if opcode & 0x0010_0000 != 0 {
            set_long_nz(cpu, cpu.r[rd], cpu.r[rd_hi]);
        }
        *cycles += multiply_stall(sys, cpu, wait);
    }
    *cycles += region_adjust(sys, cpu);
}

#[inline(always)]
fn transfer_offset<const MODE3: bool>(cpu: &Cpu, opcode: u32) -> u32 {
    let rm = (opcode & 0xF) as usize;
    if MODE3 {
        // Bit 22 selects a split immediate instead of a register in mode 3.
        return if opcode & 0x0040_0000 != 0 {
            (opcode >> 4 & 0xF0) | (opcode & 0xF)
        } else {
            cpu.r[rm]
        };
    }
    if opcode & 0x0200_0000 == 0 {
        return opcode & 0xFFF;
    }
    let amount = opcode >> 7 & 0x1F;
    Shift::from_bits(opcode >> 5 & 3)
        .immediate(cpu.r[rm], amount, cpu.carry())
        .0
}

#[inline(always)]
fn writeback(cpu: &mut Cpu, sys: &mut System, rn: usize, indexed: u32, cycles: &mut i64) {
    cpu.r[rn] = indexed;
    if rn == PC {
        *cycles += cpu.write_pc(sys, indexed);
    }
}

#[inline(always)]
fn single_transfer<const MODE3: bool>(
    cpu: &mut Cpu,
    sys: &mut System,
    opcode: u32,
    rn: usize,
    rd: usize,
    cycles: &mut i64,
) {
    let pre = opcode & 0x0100_0000 != 0;
    let up = opcode & 0x0080_0000 != 0;
    let byte = opcode & 0x0040_0000 != 0;
    let writes_back = !pre || opcode & 0x0020_0000 != 0;
    let load = opcode & 0x0010_0000 != 0;
    let base = cpu.r[rn];
    let offset = transfer_offset::<MODE3>(cpu, opcode);
    let indexed = if up {
        base.wrapping_add(offset)
    } else {
        base.wrapping_sub(offset)
    };
    let address = if pre { indexed } else { base };

    // Write back before a load but after a store. This also orders PC refills
    // against the data access and lets a load into Rn win over writeback.
    if load {
        if writes_back {
            writeback(cpu, sys, rn, indexed, cycles);
        }
        let value = if MODE3 {
            match opcode >> 5 & 3 {
                1 => sys.load16(cpu, address, cycles),
                2 => sys.load8(cpu, address, cycles) as i8 as u32,
                3 => super::load_signed_halfword(cpu, sys, address, cycles),
                _ => unreachable!("mode 3 excludes multiply and swap"),
            }
        } else if byte {
            sys.load8(cpu, address, cycles)
        } else {
            sys.load32(cpu, address, cycles)
        };
        cpu.r[rd] = value;
        *cycles += region_adjust(sys, cpu);
        if rd == PC {
            *cycles += cpu.write_pc(sys, value);
        }
    } else {
        let d = if rd == PC {
            cpu.r[PC].wrapping_add(4)
        } else {
            cpu.r[rd]
        };
        if MODE3 {
            sys.store16(cpu, address, d as u16, cycles);
        } else if byte {
            sys.store8(cpu, address, d as u8, cycles);
        } else {
            sys.store32(cpu, address, d, cycles);
        }
        *cycles += region_adjust(sys, cpu);
        if writes_back {
            writeback(cpu, sys, rn, indexed, cycles);
        }
    }
}

fn swap(
    cpu: &mut Cpu,
    sys: &mut System,
    rn: usize,
    rd: usize,
    rm: usize,
    byte: bool,
    cycles: &mut i64,
) {
    let address = cpu.r[rn];
    let d = cpu.r[rm];
    if byte {
        let value = sys.load8(cpu, address, cycles);
        sys.store8(cpu, address, d as u8, cycles);
        cpu.r[rd] = value;
    } else {
        let value = sys.load32(cpu, address, cycles);
        sys.store32(cpu, address, d, cycles);
        cpu.r[rd] = value;
    }
    *cycles += region_adjust(sys, cpu);
}

#[inline(always)]
fn branch(cpu: &mut Cpu, sys: &mut System, opcode: u32) -> i64 {
    if opcode & 0x0100_0000 != 0 {
        cpu.r[LR] = cpu.r[PC].wrapping_sub(4);
    }
    cpu.refill(sys, branch_target(cpu.r[PC], opcode))
}

fn branch_target(pc: u32, opcode: u32) -> u32 {
    let offset = ((opcode << 8) as i32 >> 6) as u32;
    pc.wrapping_add(offset)
}

/// Branch and exchange: bit 0 of the target selects Thumb.
pub fn bx(cpu: &mut Cpu, sys: &mut System, target: u32) -> i64 {
    cpu.set_execution_mode(target & 1 != 0);
    cpu.write_pc(sys, target & !1)
}

fn block_transfer(
    cpu: &mut Cpu,
    sys: &mut System,
    opcode: u32,
    rn: usize,
    list: u16,
    block: Block,
    cycles: &mut i64,
) {
    let writeback_bit = opcode & 0x0020_0000 != 0;
    let loads_pc = block.load && (list & (1 << PC) != 0 || list == 0);
    let user_bank = opcode & 0x0040_0000 != 0 && !loads_pc;
    let mode = cpu.privilege_mode();
    if user_bank {
        cpu.set_privilege_mode(MODE_SYSTEM);
    }
    let end = sys.transfer_block(cpu, cpu.r[rn], list, block, cycles);
    if writeback_bit && (list >> rn & 1 == 0) {
        cpu.r[rn] = end;
    }
    if user_bank {
        cpu.set_privilege_mode(mode);
    } else if loads_pc && !matches!(mode, MODE_SYSTEM | MODE_USER) {
        cpu.cpsr = cpu.spsr;
        cpu.read_cpsr(sys);
    }
    if loads_pc {
        *cycles += cpu.write_pc(sys, cpu.r[PC]);
    }
    *cycles += region_adjust(sys, cpu);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arm::{FLAG_C, FLAG_N, FLAG_V, FLAG_Z, MODE_UNDEFINED};

    const CODE: u32 = 0x0300_0000;

    fn instruction(sys: &mut System, op: u32) -> Cpu {
        let mut cpu = Cpu::new();
        sys.write32(&mut cpu, CODE, op);
        cpu.jump(sys, CODE);
        cpu
    }

    #[test]
    fn arithmetic_uses_input_carry_not_shifter_carry() {
        let mut sys = System::new(vec![]);
        // r2 <- r0 op (r1 LSL #1); shifting zero clears the shifter carry.
        for (op, lhs, carry, value, flags) in [
            (
                0xe0b0_2081,
                0x7fff_ffff,
                FLAG_C,
                0x8000_0000,
                FLAG_N | FLAG_V,
            ), // ADCS
            (0xe0d0_2081, 0x8000_0000, 0, 0x7fff_ffff, FLAG_C | FLAG_V), // SBCS
            (0xe0f0_2081, u32::MAX, 0, 0, FLAG_Z),                       // RSCS: 0 - MAX - 1
            (0xe0f0_2081, 1, FLAG_C, u32::MAX, FLAG_N),
            (0xe0a0_2081, u32::MAX, FLAG_C, 0, FLAG_C), // ADC keeps NZCV
        ] {
            let mut cpu = instruction(&mut sys, op);
            cpu.cpsr = MODE_SYSTEM | carry;
            cpu.r[0] = lhs;
            cpu.r[1] = 0;
            step(&mut cpu, &mut sys);
            assert_eq!(
                (cpu.r[2], cpu.cpsr, cpu.cycles),
                (value, MODE_SYSTEM | flags, 1),
                "{op:08x}"
            );
        }
    }

    #[test]
    fn register_shift_reads_advanced_pc_and_costs_one_cycle_even_at_zero() {
        let mut sys = System::new(vec![]);
        // ADDS r2,pc,pc,LSL r1. Both PC operands are instruction + 12.
        for (rs, expected) in [(256, 2 * (CODE + 12)), (32, CODE + 12)] {
            let mut cpu = instruction(&mut sys, 0xe09f_211f);
            cpu.r[1] = rs;
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[2], cpu.r[PC], cpu.cycles), (expected, CODE + 8, 2));
            assert_eq!(cpu.cpsr, MODE_SYSTEM);
        }
    }

    #[test]
    fn flags_control_the_next_instruction_before_its_register_shift() {
        let mut sys = System::new(vec![]);
        // CMP r0,#1; MOVLT r2,r0,LSL r1. INT_MIN - 1 wraps positive with V set.
        for (lhs, expected, cycles) in [(0x8000_0000, 0, 3), (1, 7, 2)] {
            let mut cpu = Cpu::new();
            sys.write32(&mut cpu, CODE, 0xe350_0001);
            sys.write32(&mut cpu, CODE + 4, 0xb1a0_2110);
            cpu.jump(&mut sys, CODE);
            cpu.r[0] = lhs;
            cpu.r[1] = 1;
            cpu.r[2] = 7;
            step(&mut cpu, &mut sys);
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[2], cpu.cycles), (expected, cycles));
        }
    }

    #[test]
    fn long_multiply_sets_nz_from_both_halves_and_preserves_cv() {
        let mut sys = System::new(vec![]);
        for (op, lo, hi, nz, cycles) in [
            (0xe093_2190, u32::MAX, 0, 0, 3),             // UMULLS
            (0xe0d3_2190, u32::MAX, u32::MAX, FLAG_N, 3), // SMULLS
            (0xe0b3_2190, 0, 1, 0, 4),                    // UMLALS: carry from low word
            (0xe0f3_2190, 0, 0, FLAG_Z, 4),               // SMLALS: -1 + 1
        ] {
            let mut cpu = instruction(&mut sys, op);
            cpu.cpsr |= FLAG_V | FLAG_N | FLAG_Z;
            cpu.r[0] = u32::MAX;
            cpu.r[1] = 1;
            cpu.r[2] = 1;
            cpu.r[3] = 0;
            step(&mut cpu, &mut sys);
            assert_eq!(
                (cpu.r[2], cpu.r[3], cpu.cycles),
                (lo, hi, cycles),
                "{op:08x}"
            );
            assert_eq!(cpu.cpsr, MODE_SYSTEM | FLAG_C | FLAG_V | nz, "{op:08x}");
        }
    }

    #[test]
    fn indexed_transfers_use_the_old_source_and_load_over_writeback() {
        let mut sys = System::new(vec![]);
        let data = CODE + 0x300;
        // STR r0,[r0],#4; STRH r0,[r0,#-0x54]!
        for (op, address, end, stored) in [
            (0xe480_0004, data, data + 4, data),
            (0xe160_05b4, data - 0x54, data - 0x54, data & 0xffff),
        ] {
            let mut cpu = instruction(&mut sys, op);
            cpu.r[0] = data;
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[0], cpu.cycles), (end, 2));
            assert_eq!(sys.read32(&cpu, address), stored);
        }
        // LDR r0,[r0],#4; LDRSH r0,[r0,r1]! (odd address).
        for (op, expected) in [(0xe490_0004, 0x1234_805a), (0xe1b0_00f1, 0xffff_ff80)] {
            let mut cpu = instruction(&mut sys, op);
            sys.write32(&mut cpu, data, 0x1234_805a);
            cpu.r[0] = data;
            cpu.r[1] = 1;
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[0], cpu.cycles), (expected, 3));
        }
    }

    #[test]
    fn pc_writeback_refills_after_the_store() {
        let mut sys = System::new(vec![]);
        let mut cpu = instruction(&mut sys, 0xe48f_f000); // str pc,[pc],#0
        sys.write32(&mut cpu, CODE + 12, 0xdead_beef);
        step(&mut cpu, &mut sys);
        // The sequential fetch saw the old word; the refill must see PC+12.
        assert_eq!(cpu.prefetch, [CODE + 12, 0xdead_beef]);
        assert_eq!((cpu.r[PC], cpu.cycles), (CODE + 12, 4));
    }

    #[test]
    fn swap_reads_before_storing_the_aliased_source() {
        let mut sys = System::new(vec![]);
        let data = CODE + 0x100;
        // SWP/SWPB r1,r1,[r0]: word reads rotate, word writes align.
        for (op, loaded, stored) in [
            (0xe100_1091, 0x4411_2233, 0xdead_beef),
            (0xe140_1091, 0x33, 0x1122_ef44),
        ] {
            let mut cpu = instruction(&mut sys, op);
            sys.write32(&mut cpu, data, 0x1122_3344);
            cpu.r[0] = data + 1;
            cpu.r[1] = 0xdead_beef;
            step(&mut cpu, &mut sys);
            assert_eq!(
                (cpu.r[1], sys.read32(&cpu, data), cpu.cycles),
                (loaded, stored, 4)
            );
        }
    }

    #[test]
    fn empty_ldm_loads_pc_but_writes_back_sixteen_words() {
        let mut sys = System::new(vec![]);
        let mut cpu = instruction(&mut sys, 0xe8b0_0000); // ldmia r0!,{}
        cpu.r[0] = CODE + 0x100;
        sys.write32(&mut cpu, CODE + 0x100, CODE + 0x201);
        sys.write32(&mut cpu, CODE + 0x200, 0x1234_5678);
        step(&mut cpu, &mut sys);
        assert_eq!((cpu.r[0], cpu.r[PC]), (CODE + 0x140, CODE + 0x204));
        assert_eq!((cpu.prefetch[0], cpu.cycles), (0x1234_5678, 20));
    }

    #[test]
    fn block_direction_preserves_register_order_and_base_low_bits() {
        let mut sys = System::new(vec![]);
        let data = CODE + 0x200;
        // STM{IA,IB,DA,DB} r0!,{r1,r5,pc}
        for (op, first, end) in [
            (0xe8a0_8022, data, data + 12),
            (0xe9a0_8022, data + 4, data + 12),
            (0xe820_8022, data - 8, data - 12),
            (0xe920_8022, data - 12, data - 12),
        ] {
            let mut cpu = instruction(&mut sys, op);
            cpu.r[0] = data + 1;
            cpu.r[1] = 11;
            cpu.r[5] = 55;
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[0], cpu.cycles), (end + 1, 4));
            assert_eq!(
                [0, 4, 8].map(|i| sys.read32(&cpu, first + i)),
                [11, 55, CODE + 12]
            );
        }
    }

    #[test]
    fn scaled_rrx_uses_carry_without_changing_it() {
        let mut sys = System::new(vec![]);
        // ldr r2,[r0,r1,rrx]!; C provides bit 31 of the offset.
        let mut cpu = instruction(&mut sys, 0xe7b0_2061);
        cpu.r[0] = CODE | 0x8000_0000;
        cpu.r[1] = 0x200;
        sys.write32(&mut cpu, CODE + 0x100, 42);
        step(&mut cpu, &mut sys);
        assert_eq!(
            (cpu.r[0], cpu.r[2], cpu.cpsr & FLAG_C),
            (CODE + 0x100, 42, FLAG_C)
        );
    }

    #[test]
    fn bx_is_an_exception_to_register_msr_but_not_immediate_msr() {
        let mut sys = System::new(vec![]);
        let mut cpu = instruction(&mut sys, 0xe12f_ff10); // bx r0
        cpu.r[0] = CODE + 0x101;
        step(&mut cpu, &mut sys);
        assert!(cpu.thumb());
        assert_eq!((cpu.r[PC], cpu.cycles), (CODE + 0x102, 3));

        for op in [0xe12f_f010, 0xe328_f102] {
            let mut cpu = instruction(&mut sys, op);
            cpu.r[0] = FLAG_N | MODE_SYSTEM;
            step(&mut cpu, &mut sys);
            assert_eq!(cpu.cpsr, FLAG_N | MODE_SYSTEM, "{op:08x}");
            assert_eq!((cpu.r[PC], cpu.cycles), (CODE + 8, 1));
        }
    }

    #[test]
    fn mrs_requires_the_whole_operand_field() {
        let mut sys = System::new(vec![]);
        let mut cpu = instruction(&mut sys, 0xe10f_1000);
        step(&mut cpu, &mut sys);
        assert_eq!(cpu.r[1], FLAG_C | MODE_SYSTEM);

        // A nonzero Rm selects a flag-only TST, even with S clear.
        let mut cpu = instruction(&mut sys, 0xe10f_1002);
        cpu.r[1] = 42;
        step(&mut cpu, &mut sys);
        assert_eq!(cpu.r[1], 42);
        assert_ne!(cpu.cpsr & crate::arm::FLAG_Z, 0);
    }

    #[test]
    fn multiply_width_and_swap_register_holes() {
        let mut sys = System::new(vec![]);
        // MUL and UMULL with the same Rs and Rm; Rs need not be zero.
        for (op, hi) in [(0xe002_0190, 0), (0xe083_2190, 1)] {
            let mut cpu = instruction(&mut sys, op);
            cpu.r[0] = u32::MAX;
            cpu.r[1] = 2;
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[2], cpu.r[3]), (0xffff_fffe, hi));
        }
        let data = CODE + 0x100;
        for op in [0xe100_2091, 0xe120_2091] {
            let mut cpu = instruction(&mut sys, op);
            sys.write32(&mut cpu, data, 42);
            cpu.r[0] = data;
            cpu.r[1] = 7;
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[2], sys.read32(&cpu, data)), (42, 7));
        }
        // Nonzero bits 11:8, or bit 20 set, cannot encode a swap.
        for op in [0xe100_2191, 0xe110_2091] {
            let mut cpu = instruction(&mut sys, op);
            step(&mut cpu, &mut sys);
            assert_eq!(cpu.mode(), MODE_UNDEFINED);
            assert_eq!((cpu.r[LR], cpu.r[PC], cpu.cycles), (CODE + 4, 8, 3));
        }
        let mut cpu = instruction(&mut sys, 0x0110_2091); // EQ fails before the trap
        step(&mut cpu, &mut sys);
        assert_eq!(
            (cpu.mode(), cpu.r[PC], cpu.cycles),
            (MODE_SYSTEM, CODE + 8, 1)
        );
    }
}
