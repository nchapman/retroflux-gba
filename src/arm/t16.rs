//! Thumb (16-bit) instruction execution with the oracle's cycle accounting.
//!
//! Every instruction charges one prefetch cycle plus the sequential 16-bit
//! fetch wait of its code region; register-specified shifts and multiplies
//! add their internal cycles, data accesses add their region's wait (plus the
//! internal cycles), and pipeline refills charge a non-sequential followed by
//! a sequential fetch of the target region.

use super::a32::{bx, multiply_wait};
use super::ops::{Shift, adc, add, logical_flags, sbc, set_nz, sub};
use super::{Cpu, LR, PC, SP, advance_pipeline, opcode};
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
    issue::<FOLD>(cpu, sys, opcode(cpu) as u16);
}

// Resolve conditional branches before fetching the sequential slot. The last
// two selectors are traps, not ARM's AL/NV predicates.
#[decoder(
    16,
    profile(
        feature = "profile",
        "cpu.thumb.issue",
        ISSUE,
        crate::profile::thumb_issue
    )
)]
#[inline(always)]
fn issue<const FOLD: bool>(cpu: &mut Cpu, sys: &mut System, word: u16) {
    let mut cycles = prefetch_cycles(sys, cpu);
    match word {
        Conditional("1101 condition:b4 offset:s8") => {
            if cpu.condition(condition) {
                // Only a taken ROM branch can discard the fetch unobserved.
                if FOLD && (8..=13).contains(&cpu.active_region) {
                    cpu.r[PC] = cpu.r[PC].wrapping_add(2);
                } else {
                    advance_pipeline(cpu, sys);
                }
                taken_branch::<FOLD>(cpu, sys, condition, (offset << 1) as i32, cycles);
            } else {
                advance_pipeline(cpu, sys);
                conditional_trap(cpu, sys, word);
                cpu.cycles += cycles;
            }
        }
        _ => {
            advance_pipeline(cpu, sys);
            dispatch::<FOLD>(cpu, sys, word, &mut cycles);
            cpu.cycles += cycles;
        }
    }
}

// A first match on the major family keeps the Thumb hot loop compact.
#[decoder(
    16,
    group = 3,
    profile(
        feature = "profile",
        "cpu.thumb.family",
        FAMILIES,
        crate::profile::thumb_family
    )
)]
#[inline(always)]
fn dispatch<const FOLD: bool>(cpu: &mut Cpu, sys: &mut System, word: u16, cycles: &mut i64) {
    match word {
        Lsl("00000 amount:u5 rm:r3 rd:r3") => immediate_shift(cpu, Shift::Lsl, rm, rd, amount),
        Lsr("00001 amount:u5 rm:r3 rd:r3") => immediate_shift(cpu, Shift::Lsr, rm, rd, amount),
        Asr("00010 amount:u5 rm:r3 rd:r3") => immediate_shift(cpu, Shift::Asr, rm, rd, amount),
        AddSub("00011 immediate:bool subtract:bool op:r3 rs:r3 rd:r3") => {
            let operand = if immediate { op as u32 } else { cpu.r[op] };
            let result = if subtract {
                sub(cpu.r[rs], operand)
            } else {
                add(cpu.r[rs], operand)
            };
            cpu.r[rd] = result.set_flags(cpu);
        }
        Immediate("001 .. ... ........") => immediate_op(cpu, word),
        Alu("010000 .... ... ...") => alu(cpu, sys, word, cycles),
        HighRegister("010001 .. .... ....") => high_register(cpu, sys, word, cycles),
        Literal("01001 rd:r3 offset:u8") => {
            let address = literal_address(cpu.r[PC], offset);
            cpu.r[rd] = sys.load32(cpu, address, cycles);
            *cycles += region_adjust(sys, cpu);
        }
        RegisterTransfer("0101 ... rm:r3 rn:r3 rd:r3") => {
            let address = cpu.r[rn].wrapping_add(cpu.r[rm]);
            load_store_register(cpu, sys, word, rd, address, cycles);
            *cycles += region_adjust(sys, cpu);
        }
        ImmediateTransfer("011 byte:bool load:bool offset:u5 rn:r3 rd:r3") => {
            let address = cpu.r[rn].wrapping_add(if byte { offset } else { offset << 2 });
            transfer_word_byte(cpu, sys, load, rd, address, byte, cycles);
        }
        Halfword("1000 load:bool offset:u5 rn:r3 rd:r3") => {
            let address = cpu.r[rn].wrapping_add(offset << 1);
            if load {
                cpu.r[rd] = sys.load16(cpu, address, cycles);
            } else {
                sys.store16(cpu, address, cpu.r[rd] as u16, cycles);
            }
            *cycles += region_adjust(sys, cpu);
        }
        StackRelative("1001 load:bool rd:r3 offset:u8") => {
            let address = cpu.r[SP].wrapping_add(offset << 2);
            transfer_word_byte(cpu, sys, load, rd, address, false, cycles);
        }
        Address("1010 stack:bool rd:r3 offset:u8") => {
            let base = if stack { cpu.r[SP] } else { cpu.r[PC] & !3 };
            cpu.r[rd] = base.wrapping_add(offset << 2);
        }
        Misc("1011 .... ........") => misc(cpu, sys, word, cycles),
        BlockTransfer("1100 load:bool rb:r3 list:b8") => {
            let mode = if load { Block::LDM } else { Block::STM };
            block_transfer(cpu, sys, rb, u16::from(list), mode, cycles);
        }
        AlreadyIssued("1101 ............") => unreachable!("conditional prefix handled by issue"),
        Branch("11100 offset:s11") => {
            profile_detail!(RefillBranch);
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
            profile_detail!(RefillBranch);
            *cycles += cpu.write_pc(sys, target);
        }
    }
}

#[decoder(16)]
#[inline(always)]
fn conditional_trap(cpu: &mut Cpu, sys: &mut System, word: u16) {
    match word {
        Undefined("1101 1110 ........") => cpu.raise_undefined(sys),
        Swi("1101 1111 number:b8") => sys.swi(cpu, number),
        _ => {} // Failed branch condition.
    }
}

#[inline(always)]
fn immediate_shift(cpu: &mut Cpu, kind: Shift, rm: usize, rd: usize, amount: u32) {
    let (result, carry) = kind.immediate(cpu.r[rm], amount, cpu.carry());
    logical_flags(cpu, result, carry);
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
            sub(cpu.r[rd], immediate).set_flags(cpu);
        }
        Add("... 10 rd:r3 immediate:u8") => {
            cpu.r[rd] = add(cpu.r[rd], immediate).set_flags(cpu);
        }
        Sub("... 11 rd:r3 immediate:u8") => {
            cpu.r[rd] = sub(cpu.r[rd], immediate).set_flags(cpu);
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
            set_nz(cpu, cpu.r[rd]);
        }
        Eor("...... 0001 ... ...") => {
            cpu.r[rd] = value ^ operand;
            set_nz(cpu, cpu.r[rd]);
        }
        Lsl("...... 0010 ... ...") => register_shift(cpu, value, operand, Shift::Lsl, rd, cycles),
        Lsr("...... 0011 ... ...") => register_shift(cpu, value, operand, Shift::Lsr, rd, cycles),
        Asr("...... 0100 ... ...") => register_shift(cpu, value, operand, Shift::Asr, rd, cycles),
        Adc("...... 0101 ... ...") => {
            cpu.r[rd] = adc(value, operand, cpu.carry() != 0).set_flags(cpu)
        }
        Sbc("...... 0110 ... ...") => {
            cpu.r[rd] = sbc(value, operand, cpu.carry() != 0).set_flags(cpu)
        }
        Ror("...... 0111 ... ...") => register_shift(cpu, value, operand, Shift::Ror, rd, cycles),
        Tst("...... 1000 ... ...") => set_nz(cpu, value & operand),
        Neg("...... 1001 ... ...") => cpu.r[rd] = sub(0, operand).set_flags(cpu),
        Cmp("...... 1010 ... ...") => {
            sub(value, operand).set_flags(cpu);
        }
        Cmn("...... 1011 ... ...") => {
            add(value, operand).set_flags(cpu);
        }
        Orr("...... 1100 ... ...") => {
            cpu.r[rd] = value | operand;
            set_nz(cpu, cpu.r[rd]);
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
            set_nz(cpu, cpu.r[rd]);
        }
        Mvn("...... 1111 ... ...") => {
            cpu.r[rd] = !operand;
            set_nz(cpu, cpu.r[rd]);
        }
    }
}

/// Register-specified shifts cost one internal cycle and only touch the carry
/// when the shift amount is non-zero.
#[inline(always)]
fn register_shift(
    cpu: &mut Cpu,
    value: u32,
    amount_register: u32,
    kind: Shift,
    rd: usize,
    cycles: &mut i64,
) {
    *cycles += 1;
    let (result, carry) = kind.register(value, amount_register, cpu.carry());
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
                profile_detail!(RefillData);
                *cycles += cpu.write_pc(sys, cpu.r[PC]);
            }
        }
        Cmp("...... 01 . rm:r4 ...") => {
            sub(cpu.r[rd], cpu.r[rm]).set_flags(cpu);
        }
        Mov("...... 10 . rm:r4 ...") => {
            cpu.r[rd] = cpu.r[rm];
            if rd == PC {
                profile_detail!(RefillData);
                *cycles += cpu.write_pc(sys, cpu.r[PC]);
            }
        }
        Bx("...... 11 . rm:r4 ...") => *cycles += bx(cpu, sys, cpu.r[rm]),
    }
}

/// Format 7: register-offset transfers; bits 11-9 select the access.
#[decoder(16)]
#[inline(always)]
fn load_store_register(
    cpu: &mut Cpu,
    sys: &mut System,
    word: u16,
    rd: usize,
    address: u32,
    cycles: &mut i64,
) {
    match word {
        Str(".... 000 ... ... ...") => sys.store32(cpu, address, cpu.r[rd], cycles),
        Strh(".... 001 ... ... ...") => sys.store16(cpu, address, cpu.r[rd] as u16, cycles),
        Strb(".... 010 ... ... ...") => sys.store8(cpu, address, cpu.r[rd] as u8, cycles),
        Ldrsb(".... 011 ... ... ...") => cpu.r[rd] = sys.load8(cpu, address, cycles) as i8 as u32,
        Ldr(".... 100 ... ... ...") => cpu.r[rd] = sys.load32(cpu, address, cycles),
        Ldrh(".... 101 ... ... ...") => cpu.r[rd] = sys.load16(cpu, address, cycles),
        Ldrb(".... 110 ... ... ...") => cpu.r[rd] = sys.load8(cpu, address, cycles),
        Ldrsh(".... 111 ... ... ...") => {
            cpu.r[rd] = super::load_signed_halfword(cpu, sys, address, cycles);
        }
    }
}

#[inline(always)]
fn transfer_word_byte(
    cpu: &mut Cpu,
    sys: &mut System,
    load: bool,
    rd: usize,
    address: u32,
    byte: bool,
    cycles: &mut i64,
) {
    if load {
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
    *cycles += region_adjust(sys, cpu);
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
        profile_detail!(RefillTransfer);
        *cycles += cpu.write_pc(sys, cpu.r[PC]);
    }
}

fn block_transfer(
    cpu: &mut Cpu,
    sys: &mut System,
    rb: usize,
    list: u16,
    mode: Block,
    cycles: &mut i64,
) {
    let end = sys.transfer_block(cpu, cpu.r[rb], list, mode, cycles);
    *cycles += region_adjust(sys, cpu);
    if mode.load && list == 0 {
        // The empty-list load transfers PC, not a low register.
        profile_detail!(RefillTransfer);
        *cycles += cpu.write_pc(sys, cpu.r[PC]);
    } else if !mode.load || list & (1 << rb) == 0 {
        cpu.r[rb] = end;
    }
}

#[inline(always)]
fn taken_branch<const FOLD: bool>(
    cpu: &mut Cpu,
    sys: &mut System,
    condition: u8,
    offset: i32,
    cycles: i64,
) {
    let target = cpu.r[PC].wrapping_add(offset as u32);
    let poll = (sys.settings.remove_idle
        && condition == 0
        && offset <= -10
        && (8..=13).contains(&cpu.active_region))
    .then(|| ram_poll(cpu, sys, target))
    .flatten();
    profile_detail!(RefillBranch);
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

fn literal_address(pc: u32, offset: u32) -> u32 {
    (pc & !3).wrapping_add(offset << 2)
}

fn stable_load(cpu: &Cpu, sys: &System, op: u32) -> bool {
    let scale = match op >> 11 {
        9 => {
            // The probe runs before the decoder advances the Thumb pipeline.
            let address = literal_address(cpu.r[PC].wrapping_add(2), op & 0xff);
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
    let address = immediate_address(cpu, load, 1);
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
    use crate::arm::{FLAG_C, FLAG_N, FLAG_V, FLAG_Z, MODE_SYSTEM, MODE_UNDEFINED};

    const CODE: u32 = 0x0300_1000;

    fn instruction(sys: &mut System, op: u16) -> Cpu {
        let mut cpu = Cpu::new();
        sys.write16(&mut cpu, CODE, op);
        cpu.set_execution_mode(true);
        cpu.jump(sys, CODE);
        cpu
    }

    #[test]
    fn transfer_offsets_scale_by_width_and_rotate_before_extension() {
        let mut sys = System::new(vec![]);
        let data = CODE + 0x200;
        // Same encoded immediate (3) in LDR, LDRB and LDRH; then LDRSH [r1,r2].
        for (op, expected) in [
            (0x68c8, 0x4411_2233),
            (0x78c8, 0x77),
            (0x88c8, 0x5a00_0080),
            (0x5e88, 0xffff_ff80),
        ] {
            let mut cpu = instruction(&mut sys, op);
            sys.write32(&mut cpu, data + 12, 0x1122_3344);
            sys.write32(&mut cpu, data + 4, 0x805a_0077);
            cpu.r[1] = data + 1;
            cpu.r[2] = 6;
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[0], cpu.cycles), (expected, 3), "{op:04x}");
        }
    }

    #[test]
    fn multiple_transfers_store_the_old_base_but_keep_a_loaded_base() {
        let mut sys = System::new(vec![]);
        let data = CODE + 0x200;
        let mut cpu = instruction(&mut sys, 0xc10a); // stmia r1!,{r1,r3}
        cpu.r[1] = data;
        cpu.r[3] = 99;
        step(&mut cpu, &mut sys);
        assert_eq!((cpu.r[1], cpu.cycles), (data + 8, 3));
        let mut cpu = instruction(&mut sys, 0xc90a); // ldmia r1!,{r1,r3}
        cpu.r[1] = data;
        step(&mut cpu, &mut sys);
        assert_eq!((cpu.r[1], cpu.r[3], cpu.cycles), (data, 99, 4));
    }

    #[test]
    fn pop_loads_pc_last_then_refills_in_thumb_state() {
        let mut sys = System::new(vec![]);
        let mut cpu = instruction(&mut sys, 0xbd08); // pop {r3,pc}
        cpu.r[SP] = CODE + 0x100;
        sys.write32(&mut cpu, CODE + 0x100, 42);
        sys.write32(&mut cpu, CODE + 0x104, CODE + 0x203);
        sys.write16(&mut cpu, CODE + 0x202, 0x1234);
        sys.write16(&mut cpu, CODE + 0x204, 0x5678);
        step(&mut cpu, &mut sys);
        assert_eq!((cpu.r[3], cpu.r[SP]), (42, CODE + 0x108));
        assert_eq!((cpu.r[PC], cpu.cycles), (CODE + 0x204, 6));
        assert_eq!(cpu.prefetch.map(|word| word as u16), [0x1234, 0x5678]);
    }

    #[test]
    fn thumb_alu_flags_writeback_and_internal_cycles() {
        let mut sys = System::new(vec![]);
        // All ops use r0 and r1. Initial C is clear and V is set.
        for (op, lhs, rhs, value, flags, cycles) in [
            (0x4148, 1, u32::MAX, 0, FLAG_Z | FLAG_C, 1), // ADC
            (0x4188, 0, u32::MAX, 0, FLAG_Z, 1),          // SBC, full-width borrow
            (0x4248, 1, 0x8000_0000, 0x8000_0000, FLAG_N | FLAG_V, 1), // NEG
            (0x42c8, 0x7fff_ffff, 1, 0x7fff_ffff, FLAG_N | FLAG_V, 1), // CMN
            (
                0x41c8,
                0x8000_0000,
                32,
                0x8000_0000,
                FLAG_N | FLAG_C | FLAG_V,
                2,
            ), // ROR
            (0x4088, 3, 256, 3, FLAG_V, 2),               // LSL, low byte zero
            // Thumb MUL times the old destination (mGBA 26b7884, isa-thumb.c).
            (0x4348, 1, 0x100, 0x100, FLAG_V, 2),
            (0x4348, 0x100, 1, 0x100, FLAG_V, 3),
            (0x4348, 0x10000, 0x10000, 0, FLAG_Z | FLAG_V, 4),
        ] {
            let mut cpu = instruction(&mut sys, op);
            cpu.cpsr = (cpu.cpsr & !FLAG_C) | FLAG_V;
            cpu.r[0] = lhs;
            cpu.r[1] = rhs;
            step(&mut cpu, &mut sys);
            assert_eq!(
                (cpu.r[0], cpu.cpsr & 0xf000_0000, cpu.cycles),
                (value, flags, cycles),
                "{op:04x}"
            );
        }
    }

    #[test]
    fn lsl_zero_preserves_carry_independently_of_mode_bits() {
        let mut sys = System::new(vec![]);
        for carry in [0, FLAG_C] {
            let mut cpu = instruction(&mut sys, 0x0008); // lsls r0,r1,#0
            cpu.r[1] = 7;
            cpu.cpsr = (cpu.cpsr & !FLAG_C) | carry;
            step(&mut cpu, &mut sys);
            assert_eq!((cpu.r[0], cpu.cpsr & FLAG_C, cpu.cycles), (7, carry, 1));
        }
    }

    #[test]
    fn rom_conditional_fetches_and_traps_charge_the_source_wait_before_refill() {
        const ENTRY: u32 = 0x0800_0100;
        for (op, zero, pc, queue, cycles) in [
            (0xd080u16, true, ENTRY - 250, [0x2001, 0x2002], 11),
            (0xdd7f, true, ENTRY + 260, [0x2003, 0x2004], 11),
            (0xdd7f, false, ENTRY + 4, [0x2005, 0x2006], 3),
        ] {
            let mut rom = vec![0; 1024];
            rom[4..8].copy_from_slice(&0x2002_2001u32.to_le_bytes());
            rom[256..258].copy_from_slice(&op.to_le_bytes());
            rom[258..262].copy_from_slice(&0x2006_2005u32.to_le_bytes());
            rom[514..518].copy_from_slice(&0x2004_2003u32.to_le_bytes());
            let mut sys = System::new(rom);
            let mut cpu = Cpu::new();
            if zero {
                cpu.cpsr |= crate::arm::FLAG_Z;
            }
            cpu.set_execution_mode(true);
            cpu.jump(&mut sys, ENTRY);
            cpu.next_event = 1;
            crate::arm::run(&mut cpu, &mut sys);
            assert_eq!((cpu.r[PC], cpu.prefetch, cpu.cycles), (pc, queue, cycles));
        }

        for (op, mode, vector) in [
            (0xde00u16, MODE_UNDEFINED, 4),
            (0xdf02, crate::arm::MODE_SUPERVISOR, 8), // SWI Halt
        ] {
            let mut rom = vec![0; 512];
            rom[256..258].copy_from_slice(&op.to_le_bytes());
            let mut sys = System::new(rom);
            let mut cpu = Cpu::new();
            cpu.set_execution_mode(true);
            cpu.jump(&mut sys, ENTRY);
            let saved = cpu.cpsr;
            cpu.next_event = 100;
            crate::arm::run(&mut cpu, &mut sys);
            assert_eq!((cpu.mode(), cpu.spsr, cpu.r[LR]), (mode, saved, ENTRY + 2));
            assert_eq!((cpu.r[PC], cpu.cycles, cpu.next_event), (vector + 4, 5, 0));
        }
    }

    #[test]
    #[should_panic(expected = "conditional prefix handled by issue")]
    fn sequential_map_rejects_an_already_issued_branch() {
        let mut sys = System::new(vec![]);
        let mut cpu = instruction(&mut sys, 0xd001);
        dispatch::<false>(&mut cpu, &mut sys, 0xd001, &mut 0);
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
    fn bl_sign_extends_only_the_prefix_and_refills_after_the_suffix() {
        // Center the call in the IWRAM mirrors so both extremes have the same waits.
        const CALL: u32 = 0x0380_0000;
        let mut sys = System::new(vec![]);
        for (high, low) in (-1024i32..1024)
            .map(|h| (h, 0x155))
            .chain((0..2048).map(|l| (2, l)))
        {
            let prefix = 0xf000 | (high as u16 & 0x7ff);
            let suffix = 0xf800 | low as u16;
            let base = (CALL + 4).wrapping_add_signed(high * 4096);
            let target = base + 2 * low;
            let mut cpu = Cpu::new();
            sys.write16(&mut cpu, CALL, prefix);
            sys.write16(&mut cpu, CALL + 2, suffix);
            sys.write16(&mut cpu, target, 0x2001);
            sys.write16(&mut cpu, target + 2, 0x2102);
            cpu.set_execution_mode(true);
            cpu.jump(&mut sys, CALL);
            step(&mut cpu, &mut sys);
            assert_eq!(
                (cpu.r[LR], cpu.r[PC], cpu.prefetch[0] as u16, cpu.cycles),
                (base, CALL + 4, suffix, 1),
                "BL {prefix:04x} {suffix:04x} after prefix"
            );
            step(&mut cpu, &mut sys);
            assert_eq!(
                (
                    cpu.r[LR],
                    cpu.r[PC],
                    cpu.prefetch.map(|op| op as u16),
                    cpu.cycles
                ),
                (CALL + 5, target + 2, [0x2001, 0x2102], 4),
                "BL {prefix:04x} {suffix:04x} refill @{target:08x}"
            );
        }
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
