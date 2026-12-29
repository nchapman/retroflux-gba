//! ARM7TDMI interpreter core: register file, modes, exceptions and the run loop.
//!
//! The core keeps `r[15]` with the architecture's "instruction plus 8" (ARM)
//! or "plus 4" (Thumb) convention during execution, a prefetched next word for
//! the pipeline and open-bus reads, and the active code region's mask. All
//! cycle accounting is charged to [`Cpu::cycles`] by the executors and the bus.

pub mod a32;
pub mod ops;
pub mod t16;

use crate::gba::System;

/// LDRSH always performs a halfword access. At odd addresses the bus rotates
/// the addressed byte into the low lane, and only that byte is sign extended.
#[inline(always)]
fn load_signed_halfword(cpu: &Cpu, sys: &mut System, address: u32, cycles: &mut i64) -> u32 {
    let value = sys.load16(cpu, address, cycles);
    if address & 1 == 0 {
        value as i16 as u32
    } else {
        value as i8 as u32
    }
}

/// Register index of the stack pointer.
pub const SP: usize = 13;
/// Register index of the link register.
pub const LR: usize = 14;
/// Register index of the program counter.
pub const PC: usize = 15;

/// CPSR mode field: User.
pub const MODE_USER: u32 = 0x10;
/// CPSR mode field: Fast Interrupt.
pub const MODE_FIQ: u32 = 0x11;
/// CPSR mode field: Interrupt.
pub const MODE_IRQ: u32 = 0x12;
/// CPSR mode field: Supervisor.
pub const MODE_SUPERVISOR: u32 = 0x13;
/// CPSR mode field: Abort.
pub const MODE_ABORT: u32 = 0x17;
/// CPSR mode field: Undefined.
pub const MODE_UNDEFINED: u32 = 0x1B;
/// CPSR mode field: System (shares User registers).
pub const MODE_SYSTEM: u32 = 0x1F;

/// CPSR negative flag.
pub const FLAG_N: u32 = 1 << 31;
/// CPSR zero flag.
pub const FLAG_Z: u32 = 1 << 30;
/// CPSR carry flag.
pub const FLAG_C: u32 = 1 << 29;
/// CPSR overflow flag.
pub const FLAG_V: u32 = 1 << 28;
/// CPSR IRQ disable bit.
pub const PSR_I: u32 = 1 << 7;
/// CPSR FIQ disable bit.
pub const PSR_F: u32 = 1 << 6;
/// CPSR Thumb state bit.
pub const PSR_T: u32 = 1 << 5;
const PSR_MODE: u32 = 0x1F;

const SP_SYSTEM: u32 = 0x0300_7F00;
const SP_IRQ: u32 = 0x0300_7FA0;
const SP_SUPERVISOR: u32 = 0x0300_7FE0;

const BASE_UNDEFINED: u32 = 0x04;
const BASE_SWI: u32 = 0x08;
const BASE_IRQ: u32 = 0x18;

/// Register banks: 0 is the shared user/System set (a scratch for SPSR), 1 FIQ,
/// 2 IRQ, 3 Supervisor, 4 Abort, 5 Undefined.
#[derive(Clone, Copy, Debug, Default)]
struct Banks {
    sp_lr: [[u32; 2]; 6],
    /// FIQ's r8-r12 followed by the shared r8-r12 saved while FIQ runs.
    fiq_r8_r12: [u32; 10],
    spsr: [u32; 6],
}

/// CPU state for one machine.
#[derive(Clone, Debug)]
pub struct Cpu {
    /// General registers r0–r15 of the current bank.
    pub r: [u32; 16],
    banks: Banks,
    /// Low registers, flags and branch PC on the preceding RAM poll.
    poll: Option<([u32; 8], u32, u32)>,
    /// Current program status register.
    pub cpsr: u32,
    /// Privilege mode whose register bank is live; the CPSR mode bits may be
    /// written before the bank switch happens.
    privilege: u32,
    /// Saved status of the current mode's bank.
    pub spsr: u32,
    /// Prefetch queue: the instruction about to execute and the word after it.
    pub prefetch: [u32; 2],
    /// Top byte of the address of the code being executed.
    pub active_region: u8,
    /// Address mask of the active code region; bit 1 tracks Thumb fetches.
    pub active_mask: u32,
    /// Base offset of the active code window (the VRAM bank for region 6).
    pub active_offset: usize,
    /// Cycles since the last event service.
    pub cycles: i64,
    /// Run until `cycles` reaches this.
    pub next_event: i64,
    /// Set by HALTCNT until an interrupt request releases it.
    pub halted: bool,
}

crate::state::record!(Banks {
    sp_lr,
    fiq_r8_r12,
    spsr
});
crate::state::record!(Cpu {
    r, banks, poll, cpsr, privilege, spsr, prefetch, active_region, active_mask, active_offset,
    cycles, next_event, halted,
} check |c| c.privilege <= 0x1f
    && (0..=0x10000).contains(&c.cycles)
    && (-0x10000..=0x10000).contains(&c.next_event));

impl Cpu {
    /// Power-on state before the firmware or cartridge entry is selected.
    pub fn new() -> Self {
        let mut cpu = Self {
            r: [0; 16],
            banks: Banks::default(),
            poll: None,
            cpsr: MODE_SYSTEM,
            privilege: MODE_SYSTEM,
            spsr: 0,
            prefetch: [0; 2],
            active_region: 0,
            active_mask: 0,
            active_offset: 0,
            cycles: 0,
            next_event: 0,
            halted: false,
        };
        // Firmware hand-off leaves System's SP set; IRQ and Supervisor get
        // their own stacks, the remaining banks start empty.
        cpu.r[SP] = SP_SYSTEM;
        cpu.banks.sp_lr[2][0] = SP_IRQ;
        cpu.banks.sp_lr[3][0] = SP_SUPERVISOR;
        cpu.cpsr = MODE_SYSTEM | FLAG_C;
        cpu
    }

    /// True while executing the 16-bit instruction set.
    pub fn thumb(&self) -> bool {
        self.cpsr & PSR_T != 0
    }

    /// Mode field of the CPSR.
    pub fn mode(&self) -> u32 {
        self.cpsr & PSR_MODE
    }

    /// Privilege mode whose register bank is live.
    pub fn privilege_mode(&self) -> u32 {
        self.privilege
    }

    fn bank(mode: u32) -> usize {
        match mode {
            MODE_FIQ => 1,
            MODE_IRQ => 2,
            MODE_SUPERVISOR => 3,
            MODE_ABORT => 4,
            MODE_UNDEFINED => 5,
            _ => 0,
        }
    }

    /// Switch banked registers and SPSR for a new privilege mode. The CPSR
    /// mode bits are the caller's to update.
    pub(crate) fn set_privilege_mode(&mut self, mode: u32) {
        let current = self.privilege;
        self.privilege = mode;
        if mode == current {
            return;
        }
        let new_bank = Self::bank(mode);
        let old_bank = Self::bank(current);
        if new_bank != old_bank {
            if mode == MODE_FIQ || current == MODE_FIQ {
                let (old_fiq, new_fiq) = if old_bank == 1 { (1, 0) } else { (0, 1) };
                for i in 0..5 {
                    self.banks.fiq_r8_r12[old_fiq * 5 + i] = self.r[8 + i];
                }
                for i in 0..5 {
                    self.r[8 + i] = self.banks.fiq_r8_r12[new_fiq * 5 + i];
                }
            }
            self.banks.sp_lr[old_bank] = [self.r[SP], self.r[LR]];
            [self.r[SP], self.r[LR]] = self.banks.sp_lr[new_bank];
            self.banks.spsr[old_bank] = self.spsr;
            self.spsr = self.banks.spsr[new_bank];
        }
    }

    /// Switch execution state. Ends the current run segment so pending events
    /// are serviced at the mode boundary.
    pub(crate) fn set_execution_mode(&mut self, thumb: bool) {
        if thumb == self.thumb() {
            return;
        }
        if thumb {
            self.cpsr |= PSR_T;
            self.active_mask |= 2;
        } else {
            self.cpsr &= !PSR_T;
            self.active_mask &= !2;
        }
        self.next_event = self.cycles;
    }

    /// MSR and exception return have already installed the new T bit. Unlike
    /// BX, this need not end the run segment: the run loop rechecks T after
    /// each instruction. Re-test pending interrupts before refilling the PC.
    fn read_cpsr(&mut self, sys: &mut System) {
        self.set_privilege_mode(self.mode());
        sys.test_cpu_irq(self, 0);
    }

    fn restore_spsr(&mut self, sys: &mut System) {
        self.cpsr = self.spsr;
        self.read_cpsr(sys);
    }

    /// Instruction width of the current state.
    fn width(&self) -> u32 {
        if self.thumb() { 2 } else { 4 }
    }

    /// Point the pipeline at `address`: refills both slots and charges the
    /// non-sequential plus sequential fetch of the new region.
    pub(crate) fn write_pc(&mut self, sys: &mut System, address: u32) -> i64 {
        self.refill(sys, address)
    }

    // Inline only at direct branch sites where the decoder knows the fetch width.
    #[inline(always)]
    fn refill(&mut self, sys: &mut System, address: u32) -> i64 {
        #[cfg(feature = "profile")]
        crate::profile::add(crate::profile::Counter::PipelineRefills, 1);
        let width = self.width();
        self.poll = None;
        let pc = address & !(width - 1);
        let (nonseq, seq) = sys.set_active_region(self, pc);
        self.prefetch[0] = sys.fetch(self, pc);
        self.r[PC] = pc.wrapping_add(width);
        self.prefetch[1] = sys.fetch(self, self.r[PC]);
        i64::from(2 + nonseq + seq)
    }

    /// Reset the pipeline at `address` after a reset or firmware hand-off.
    pub fn jump(&mut self, sys: &mut System, address: u32) {
        profile_detail!(RefillJump);
        self.write_pc(sys, address);
    }

    /// The first queued slot follows a trapping instruction, but is itself
    /// the interrupted instruction for an IRQ sampled between steps.
    fn queued_pc(&self) -> u32 {
        self.r[PC].wrapping_sub(self.width())
    }

    /// The pipeline refill at the vector costs the branch cycles directly.
    fn raise_exception(&mut self, sys: &mut System, vector: u32, link: u32, mode: u32) {
        let cpsr = self.cpsr;
        self.set_privilege_mode(mode);
        self.cpsr = (self.cpsr & !PSR_MODE) | mode;
        self.r[LR] = link;
        self.set_execution_mode(false);
        profile_detail!(RefillException);
        self.cycles += self.write_pc(sys, vector);
        self.spsr = cpsr;
        self.cpsr |= PSR_I;
    }

    /// Take an undefined-instruction trap; the handler resumes at `lr`.
    pub fn raise_undefined(&mut self, sys: &mut System) {
        self.raise_exception(sys, BASE_UNDEFINED, self.queued_pc(), MODE_UNDEFINED);
    }

    /// Take an IRQ if the I flag is clear. `lr - 4` resumes at the first
    /// instruction that has not yet executed.
    pub fn raise_irq(&mut self, sys: &mut System) {
        if self.cpsr & PSR_I != 0 {
            return;
        }
        let link = self.queued_pc().wrapping_add(4);
        self.raise_exception(sys, BASE_IRQ, link, MODE_IRQ);
        self.halted = false;
    }

    /// Take a software interrupt in Supervisor mode.
    pub fn raise_swi(&mut self, sys: &mut System) {
        self.raise_exception(sys, BASE_SWI, self.queued_pc(), MODE_SUPERVISOR);
    }

    /// ARM condition code evaluation.
    pub fn condition(&self, cond: u8) -> bool {
        // Bit i is the answer for NZCV = i. Test one bit instead of
        // dispatching on the condition before decoding each predicated op.
        const N: u16 = 0xFF00;
        const Z: u16 = 0xF0F0;
        const C: u16 = 0xCCCC;
        const V: u16 = 0xAAAA;
        const HI: u16 = C & !Z;
        const GE: u16 = !(N ^ V);
        const GT: u16 = !Z & GE;
        // AL is handled by the ARM decoder; Thumb reserves E and F.
        const MASKS: [u16; 16] = [Z, !Z, C, !C, N, !N, V, !V, HI, !HI, GE, !GE, GT, !GT, 0, 0];
        cond < 16 && MASKS[cond as usize] & (1 << (self.cpsr >> 28)) != 0
    }
}

impl Default for Cpu {
    fn default() -> Self {
        Self::new()
    }
}

/// Execute instructions until `cycles` reaches `next_event`.
///
/// Keep the two decoders, pipeline advance and common ALU operations in this
/// loop. Inlining through the state test specializes fetch width and wait
/// selection without assuming the mode stays fixed across instructions.
pub fn run(cpu: &mut Cpu, sys: &mut System) {
    // Keep each decoder in its own loop so the fetch and wait-state paths
    // see a constant instruction width. An exception return can switch modes
    // without reaching the event deadline.
    while cpu.cycles < cpu.next_event {
        while cpu.thumb() && cpu.cycles < cpu.next_event {
            t16::run_step::<true>(cpu, sys);
        }
        while !cpu.thumb() && cpu.cycles < cpu.next_event {
            a32::run_step::<true>(cpu, sys);
        }
    }
}

/// Execute a single instruction in the current state.
#[inline(always)]
pub fn step(cpu: &mut Cpu, sys: &mut System) {
    if cpu.thumb() {
        t16::step(cpu, sys);
    } else {
        a32::step(cpu, sys);
    }
}

/// Encoding of the instruction about to execute (the pipeline's first slot).
pub fn opcode(cpu: &Cpu) -> u32 {
    cpu.prefetch[0]
}

/// Advance the pipeline by one instruction: the queued word becomes the
/// instruction, and the slot it frees is refilled from the new PC.
#[inline(always)]
pub fn advance_pipeline(cpu: &mut Cpu, sys: &mut System) {
    let width = cpu.width();
    let pc = cpu.r[PC].wrapping_add(width);
    cpu.r[PC] = pc;
    cpu.prefetch[0] = cpu.prefetch[1];
    cpu.prefetch[1] = sys.fetch(cpu, pc);
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODE: u32 = 0x0300_0000;

    #[test]
    fn msr_to_thumb_fetches_both_halves_without_a_refill() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        sys.write32(&mut cpu, CODE, 0xe121_f000); // msr cpsr_c,r0
        sys.write32(&mut cpu, CODE + 8, 0x46c0_2100); // mov r1,#0
        sys.write32(&mut cpu, CODE + 12, 0x3102_3101); // add r1,#1; add r1,#2
        cpu.r[0] = cpu.cpsr | PSR_T;
        cpu.jump(&mut sys, CODE);
        step(&mut cpu, &mut sys);
        assert!(cpu.thumb());
        for expected in [0, 0, 1, 3] {
            step(&mut cpu, &mut sys);
            assert_eq!(cpu.r[1], expected);
        }
    }

    #[test]
    fn iwram_predication_link_and_exchange_retire_at_instruction_boundaries() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        let code = [
            0xe3a0_0003, // mov r0,#3
            0xe001_0090, // mul r1,r0,r0
            0xe081_2080, // add r2,r1,r0,lsl #1
            0xe382_3080, // orr r3,r2,#128
            0xe3c3_4007, // bic r4,r3,#7
            0x0110_2091, // undefined if EQ (false)
            0xeb00_0000, // bl +0 (visible PC)
            0xe3a0_4000, // skipped
            0xe12f_ff15, // bx r5
            0xe3a0_4001,
        ];
        for (i, op) in code.into_iter().enumerate() {
            sys.write32(&mut cpu, CODE + 4 * i as u32, op);
        }
        sys.write32(&mut cpu, CODE + 64, 0x4710_4676); // mov r6,lr; bx r2
        cpu.r[5] = CODE + 65;
        cpu.jump(&mut sys, CODE);
        cpu.next_event = 7;
        run(&mut cpu, &mut sys);
        assert_eq!(&cpu.r[..5], &[3, 9, 15, 143, 136]);
        assert_eq!(cpu.cpsr, MODE_SYSTEM | FLAG_C);
        assert_eq!((cpu.cycles, cpu.r[PC]), (7, CODE + 28));
        assert_eq!(cpu.prefetch, [code[6], code[7]]);

        cpu.next_event = 8; // BL crosses the deadline; BX must wait.
        run(&mut cpu, &mut sys);
        assert_eq!(
            (cpu.cycles, cpu.r[LR], cpu.r[PC]),
            (10, CODE + 28, CODE + 36)
        );
        assert_eq!(cpu.prefetch, [code[8], code[9]]);
        cpu.next_event = 100;
        run(&mut cpu, &mut sys);
        assert!(cpu.thumb());
        assert_eq!((cpu.next_event, cpu.cycles, cpu.r[PC]), (10, 13, CODE + 66));
        assert_eq!(cpu.prefetch, [0x4710_4676, 0x4710]);
        cpu.r[2] = CODE + 30; // Align down to a word on exchange back to ARM.
        cpu.next_event = 100;
        run(&mut cpu, &mut sys);
        assert!(!cpu.thumb());
        assert_eq!((cpu.next_event, cpu.cycles, cpu.r[6]), (14, 17, CODE + 28));
        assert_eq!(cpu.prefetch, [code[7], code[8]]);
    }

    #[test]
    fn irq_wakes_thumb_and_exception_return_resumes_the_interrupted_slot() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        cpu.r[1] = 1;
        sys.write32(&mut cpu, CODE, 0x4148_2005); // mov r0,#5; adc r0,r1
        sys.write32(&mut cpu, CODE + 4, 0x2101_3004);
        sys.write32(&mut cpu, CODE + 64, 0xe25e_f004); // subs pc,lr,#4
        cpu.set_execution_mode(true);
        cpu.jump(&mut sys, CODE);
        step(&mut cpu, &mut sys);
        let saved = cpu.cpsr;
        cpu.halted = true;
        cpu.next_event = 100;
        cpu.raise_irq(&mut sys);
        assert!(!cpu.halted);
        assert_eq!((cpu.mode(), cpu.spsr), (MODE_IRQ, saved));
        assert_eq!((cpu.r[LR], cpu.r[PC], cpu.cycles), (CODE + 6, 0x1c, 3));
        assert_eq!(cpu.next_event, 1);
        assert!(!cpu.thumb());
        cpu.raise_irq(&mut sys); // Masked: no nested refill or new link.
        assert_eq!((cpu.r[LR], cpu.cycles), (CODE + 6, 3));

        cpu.jump(&mut sys, CODE + 64);
        cpu.next_event = 7;
        run(&mut cpu, &mut sys);
        // ADC consumes the restored carry, then clears it.
        assert_eq!(
            (cpu.cpsr, cpu.privilege_mode()),
            (saved & !FLAG_C, MODE_SYSTEM)
        );
        assert_eq!((cpu.r[0], cpu.r[LR], cpu.r[PC]), (7, 0, CODE + 6));
        assert_eq!((cpu.cycles, cpu.prefetch[0] as u16), (7, 0x3004));
    }
}
