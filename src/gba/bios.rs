//! Firmware services behind `SWI`.
//!
//! The reference core runs without the real BIOS image. A few services are
//! ARM routines in a small firmware image (see `bios.S`: the SWI dispatcher,
//! Halt, IntrWait, VBlankIntrWait, CpuSet, CpuFastSet and the stall loop);
//! the rest are replaced by high-level calls that charge the cycles the real
//! routine would have taken. This module is the high-level half plus the
//! dispatch between the two, following the reference's accounting
//! (`docs/ORACLE.md`).

mod copy;
pub(crate) use copy::{repeat_ram_fill, repeat_video_copy};

use crate::arm::{self, Cpu};
use crate::gba::{System, affine, io, unpack};

/// SoftReset: resets the stacks and IWRAM tail, restarts at the entry point.
pub const SOFT_RESET: u8 = 0x00;
/// RegisterRamReset: clears selected RAMs and serial registers and forces blank.
pub const REGISTER_RAM_RESET: u8 = 0x01;
/// Halt: low power until an enabled interrupt.
pub const HALT: u8 = 0x02;
/// Stop: lowest power until a keypad, serial or cartridge interrupt.
pub const STOP: u8 = 0x03;
/// IntrWait: waits for one of the interrupt flags in r1.
pub const INTR_WAIT: u8 = 0x04;
/// VBlankIntrWait: waits for the vertical blank interrupt.
pub const VBLANK_INTR_WAIT: u8 = 0x05;
/// Div: r0 / r1.
pub const DIV: u8 = 0x06;
/// DivARM: r1 / r0 with the ARM-style register order.
pub const DIV_ARM: u8 = 0x07;
/// Sqrt: integer square root of r0.
pub const SQRT: u8 = 0x08;
/// ArcTan: tan^-1(r0 / 2^14).
pub const ARCTAN: u8 = 0x09;
/// ArcTan2: angle of (r0, r1) in the unit circle.
pub const ARCTAN2: u8 = 0x0A;
/// CpuSet: memory copy or fill.
pub const CPU_SET: u8 = 0x0B;
/// CpuFastSet: memory copy or fill, eight words at a time.
pub const CPU_FAST_SET: u8 = 0x0C;
/// GetBiosCheckSum: the firmware checksum.
pub const GET_BIOS_CHECKSUM: u8 = 0x0D;
/// BgAffineSet: affine parameters for backgrounds.
pub const BG_AFFINE_SET: u8 = 0x0E;
/// ObjAffineSet: affine parameters for objects.
pub const OBJ_AFFINE_SET: u8 = 0x0F;
/// BitUnPack: unpacks 1/2/4/8-bit pixels.
pub const BIT_UNPACK: u8 = 0x10;
/// LZ77UnCompWram: LZ77 decompression into WRAM.
pub const LZ77_UNCOMP_WRAM: u8 = 0x11;
/// LZ77UnCompVram: LZ77 decompression into VRAM (halfwords).
pub const LZ77_UNCOMP_VRAM: u8 = 0x12;
/// HuffUnComp: Huffman decompression.
pub const HUFFMAN_UNCOMP: u8 = 0x13;
/// RLUnCompWram: run-length decompression into WRAM.
pub const RL_UNCOMP_WRAM: u8 = 0x14;
/// RLUnCompVram: run-length decompression into VRAM (halfwords).
pub const RL_UNCOMP_VRAM: u8 = 0x15;
/// Diff8bitUnFilterWram: 8-bit delta unfilter into WRAM.
pub const DIFF_8BIT_UNFILTER_WRAM: u8 = 0x16;
/// Diff8bitUnFilterVram: 8-bit delta unfilter into VRAM.
pub const DIFF_8BIT_UNFILTER_VRAM: u8 = 0x17;
/// Diff16bitUnFilter: 16-bit delta unfilter.
pub const DIFF_16BIT_UNFILTER: u8 = 0x18;
/// SoundBias: sound bias control (no effect here).
pub const SOUND_BIAS: u8 = 0x19;
/// MidiKey2Freq: the frequency of a MIDI key.
pub const MIDI_KEY_2_FREQ: u8 = 0x1F;
/// SoundDriverGetJumpList: the sound driver's jump table.
pub const SOUND_DRIVER_GET_JUMP_LIST: u8 = 0x2A;
/// Internal: the firmware's stall loop reads its budget from r11.
pub const STALL_COUNT: u8 = 0xF0;
/// Internal: flush the debug print buffer (nothing to flush).
pub const PRINT_FLUSH: u8 = 0xFA;

/// Cycle budget below which a stalling service is charged directly.
const STALL_FLOOR: i32 = 18;
/// Base cost of a high-level service: the handler prologue and the SWI
/// number fetch.
const CALL_CYCLES: i64 = 45;
/// The `mov r2, #4` the dispatcher has prefetched when a service returns.
const CALL_RETURN_PREFETCH: u32 = 0xE3A0_2004;
/// Checksum reported by GetBiosCheckSum.
pub const BIOS_CHECKSUM: u32 = 0xBAAE_187F;
/// I/O register window base.
const BASE_IO: u32 = 0x0400_0000;
/// Top of the system stack in IWRAM.
const SP_SYSTEM: u32 = 0x0300_7F00;
/// Top of the IRQ stack in IWRAM.
const SP_IRQ: u32 = 0x0300_7FA0;
/// Top of the supervisor stack in IWRAM.
const SP_SUPERVISOR: u32 = 0x0300_7FE0;
/// Multiboot flag in IWRAM: nonzero restarts in WRAM.
const MULTI_BOOT_FLAG: usize = 0x7FFA;
/// Size of the IWRAM tail SoftReset clears.
const IWRAM_RESET_TAIL: usize = 0x200;
/// Firmware return value left in r3 by the arithmetic and copy services.
const R3_MARKER: u32 = 0x170;
/// Work RAM base: the data services refuse sources below it.
const BASE_WRAM: u32 = 0x0200_0000;

/// The firmware image assembled from `bios.S`.
pub fn image() -> &'static [u8] {
    include_bytes!(concat!(env!("OUT_DIR"), "/bios.bin"))
}

/// What a service leaves for the dispatcher to charge.
enum Service {
    /// The firmware image runs it; nothing more to charge here.
    Firmware,
    /// Done; charge the call overhead.
    Call,
    /// Done; charge the call plus the routine's own cycles.
    Routine(i32),
}

/// Perform a `SWI`: dispatch to a high-level service or raise the exception
/// so the firmware image runs it.
pub fn swi(cpu: &mut Cpu, sys: &mut System, immediate: u8) {
    if immediate == STALL_COUNT {
        cpu.r[11] = sys.bios_stall as u32;
        return;
    }
    if immediate == PRINT_FLUSH {
        return;
    }
    match service(cpu, sys, immediate) {
        Service::Firmware => {}
        Service::Call => charge_call(cpu, sys),
        Service::Routine(stall) => charge_routine(cpu, sys, stall),
    }
    sys.bios_prefetch = CALL_RETURN_PREFETCH;
}

/// Run a high-level service, or raise the exception for one the firmware
/// image implements.
fn service(cpu: &mut Cpu, sys: &mut System, immediate: u8) -> Service {
    if let Some(service) = data(cpu, sys, immediate) {
        return service;
    }
    match immediate {
        SOFT_RESET => {
            soft_reset(cpu, sys);
            Service::Call
        }
        REGISTER_RAM_RESET => {
            register_ram_reset(cpu, sys);
            Service::Call
        }
        HALT | INTR_WAIT | VBLANK_INTR_WAIT => {
            cpu.raise_swi(sys);
            Service::Firmware
        }
        STOP => {
            stop(cpu);
            Service::Call
        }
        DIV => Service::Routine(divide(cpu, cpu.r[0], cpu.r[1])),
        DIV_ARM => Service::Routine(divide(cpu, cpu.r[1], cpu.r[0])),
        SQRT => {
            let (root, cycles) = sqrt(cpu.r[0]);
            cpu.r[0] = root;
            Service::Routine(cycles)
        }
        ARCTAN => {
            let (value, a, b, cycles) = arctan(cpu.r[0] as i32);
            cpu.r[0] = value as i16 as i32 as u32;
            cpu.r[1] = a as u32;
            cpu.r[3] = b as u32;
            Service::Routine(cycles)
        }
        ARCTAN2 => {
            let (value, a, cycles) = arctan2(cpu.r[0] as i32, cpu.r[1] as i32);
            cpu.r[0] = value as i16 as u16 as u32;
            cpu.r[1] = a as u32;
            cpu.r[3] = R3_MARKER;
            Service::Routine(cycles)
        }
        CPU_SET | CPU_FAST_SET => {
            // The no-BIOS dispatcher compares the source as a signed address.
            // Rejected calls pay only the prologue, not the firmware copy loop.
            if (cpu.r[0] as i32) < BASE_WRAM as i32 {
                Service::Call
            } else {
                cpu.raise_swi(sys);
                Service::Firmware
            }
        }
        GET_BIOS_CHECKSUM => {
            cpu.r[0] = BIOS_CHECKSUM;
            cpu.r[1] = 1;
            cpu.r[3] = crate::memory::BIOS_SIZE as u32;
            Service::Call
        }
        MIDI_KEY_2_FREQ => {
            midi_key_2_freq(cpu, sys);
            Service::Call
        }
        SOUND_DRIVER_GET_JUMP_LIST => {
            cpu.raise_swi(sys);
            Service::Firmware
        }
        _ => Service::Call,
    }
}

/// The affine, unpacking, unfiltering and decompression services
/// (`unpack`, `affine`), or `None` for any other service number.
fn data(cpu: &mut Cpu, sys: &mut System, immediate: u8) -> Option<Service> {
    // Decompression and unfiltering sources must sit in a RAM or cartridge
    // region; a refused call charges the call and returns.
    let ram_source = cpu.r[0] & 0x0E00_0000 != 0;
    match immediate {
        BG_AFFINE_SET => affine::background(cpu, sys),
        OBJ_AFFINE_SET => affine::object(cpu, sys),
        BIT_UNPACK => {
            if cpu.r[0] >= BASE_WRAM {
                unpack::bit_unpack(cpu, sys);
            }
        }
        LZ77_UNCOMP_WRAM | LZ77_UNCOMP_VRAM => {
            if ram_source {
                let halfwords = immediate == LZ77_UNCOMP_VRAM;
                return Some(Service::Routine(unpack::lz77(cpu, sys, halfwords)));
            }
        }
        HUFFMAN_UNCOMP => {
            if ram_source {
                unpack::huffman(cpu, sys);
            }
        }
        RL_UNCOMP_WRAM | RL_UNCOMP_VRAM => {
            if ram_source {
                unpack::run_length(cpu, sys, immediate == RL_UNCOMP_VRAM);
            }
        }
        DIFF_8BIT_UNFILTER_WRAM | DIFF_8BIT_UNFILTER_VRAM | DIFF_16BIT_UNFILTER => {
            if ram_source {
                let wide_in = immediate == DIFF_16BIT_UNFILTER;
                let wide_out = immediate != DIFF_8BIT_UNFILTER_WRAM;
                unpack::unfilter(cpu, sys, wide_in, wide_out);
            }
        }
        _ => return None,
    }
    Some(Service::Call)
}

/// Charge the dispatcher's prologue and the fetch of the service number.
fn charge_call(cpu: &mut Cpu, sys: &mut System) {
    let region = cpu.active_region as usize;
    let wait = sys.mem.wait;
    // Code in an unmapped region fetches without wait states, as everywhere
    // else in the bus.
    let (nonseq16, seq16, nonseq32, seq32) = if region < 16 {
        (
            wait.nonseq16[region],
            wait.seq16[region],
            wait.nonseq32[region],
            wait.seq32[region],
        )
    } else {
        (0, 0, 0, 0)
    };
    let mut cycles = CALL_CYCLES + i64::from(nonseq16);
    cycles += if cpu.thumb() {
        i64::from(nonseq16) + i64::from(seq16)
    } else {
        i64::from(nonseq32) + i64::from(seq32)
    };
    cpu.cycles += cycles;
}

/// Charge a routine's own cycles: long enough ones burn in the firmware's
/// stall loop, charged in multiples of four; the dispatcher's prologue
/// covers the first `STALL_FLOOR` of them.
fn charge_routine(cpu: &mut Cpu, sys: &mut System, stall: i32) {
    if stall >= STALL_FLOOR {
        sys.bios_stall = stall - STALL_FLOOR;
        cpu.cycles += i64::from(sys.bios_stall & 3);
        sys.bios_stall &= !3;
        cpu.raise_swi(sys);
        sys.bios_prefetch = CALL_RETURN_PREFETCH;
        return;
    }
    cpu.cycles += i64::from(stall);
    charge_call(cpu, sys);
}

/// SoftReset: every mode's stack and link register restart, the IWRAM tail
/// clears, and execution restarts in ARM state at the entry point.
fn soft_reset(cpu: &mut Cpu, sys: &mut System) {
    for (mode, sp) in [
        (arm::MODE_IRQ, SP_IRQ),
        (arm::MODE_SUPERVISOR, SP_SUPERVISOR),
        (arm::MODE_SYSTEM, SP_SYSTEM),
    ] {
        cpu.set_privilege_mode(mode);
        cpu.spsr = 0;
        cpu.r[arm::LR] = 0;
        cpu.r[arm::SP] = sp;
    }
    let flag = sys.mem.iwram[MULTI_BOOT_FLAG] as i8;
    let tail = sys.mem.iwram.len() - IWRAM_RESET_TAIL;
    sys.mem.iwram[tail..].fill(0);
    let entry = if flag != 0 {
        0x0200_0000
    } else {
        crate::gba::BASE_CART
    };
    cpu.set_execution_mode(false);
    // The high-level dispatch charge includes the hand-off to the entry point.
    cpu.jump(sys, entry);
}

/// RegisterRamReset: the display is forced to a blank frame and the
/// selected memories and serial registers reset.
fn register_ram_reset(cpu: &mut Cpu, sys: &mut System) {
    let registers = cpu.r[0];
    let mut cycles = 0;
    sys.store16(cpu, BASE_IO | io::DISPCNT, 0x0080, &mut cycles);
    let mem = &mut sys.mem;
    if registers & 0x01 != 0 {
        mem.ewram.fill(0);
    }
    if registers & 0x02 != 0 {
        let kept = mem.iwram.len() - IWRAM_RESET_TAIL;
        mem.iwram[..kept].fill(0);
    }
    if registers & 0x1c != 0 {
        sys.video.renderer.memory_changed();
    }
    if registers & 0x04 != 0 {
        mem.palette.fill(0);
    }
    if registers & 0x08 != 0 {
        mem.vram.fill(0);
    }
    if registers & 0x10 != 0 {
        mem.oam.fill(0);
    }
    if registers & 0x20 != 0 {
        // Clear the serial control in normal mode before selecting GPIO.
        // With no cable attached, the input line reads high.
        io::write(sys, cpu, io::SIOCNT, 0);
        io::write(sys, cpu, io::SIODATA8, 0);
        io::write(sys, cpu, io::RCNT, io::RCNT_INITIAL);
    }
    if registers & 0x80 != 0 {
        // mGBA 26b7884 _RegisterRamReset: use device writes rather than
        // clearing the register file, so pending events and wait tables agree.
        for range in [
            io::DISPSTAT..0x4e,
            0x50..0x56,
            io::DMA0SAD_LO..io::DMA0SAD_LO + 4 * io::DMA_SPACING,
            io::TM0CNT_LO..io::TM0CNT_LO + 16,
        ] {
            for port in range.step_by(2) {
                let value = match port {
                    io::BG2PA | io::BG2PD | io::BG3PA | io::BG3PD => 0x100,
                    _ => 0,
                };
                io::write(sys, cpu, port, value);
            }
        }
        io::write(sys, cpu, io::IE, 0);
        io::write(sys, cpu, io::IF, 0xffff);
        io::write(sys, cpu, io::WAITCNT, 0);
        io::write(sys, cpu, io::IME, 0);
    }
}

/// Stop: without a frontend sleep hook the reference only forces an event
/// service and keeps running.
fn stop(cpu: &mut Cpu) {
    cpu.next_event = cpu.cycles;
}

/// Div: r0 = quotient, r1 = remainder, r3 = |quotient|; a zero divisor
/// returns the documented pseudo-result. Returns the routine's own cycles.
fn divide(cpu: &mut Cpu, num: u32, denom: u32) -> i32 {
    let (num, denom) = (num as i32, denom as i32);
    let (quotient, remainder) = if denom == 0 {
        (if num < 0 { -1 } else { 1 }, num)
    } else if denom == -1 && num == i32::MIN {
        (i32::MIN, 0)
    } else {
        (num.wrapping_div(denom), num.wrapping_rem(denom))
    };
    cpu.r[0] = quotient as u32;
    cpu.r[1] = remainder as u32;
    cpu.r[3] = quotient.wrapping_abs() as u32;
    // The routine iterates once per bit the divisor has below the dividend;
    // a dividend no larger still takes one pass.
    let loops = (denom as u32).leading_zeros() as i32 - (num as u32).leading_zeros() as i32;
    4 + 13 * loops.max(1) + 7
}

/// Sqrt: integer root by successive approximation, with the routine's
/// iteration count in cycles.
fn sqrt(x: u32) -> (u32, i32) {
    if x == 0 {
        return (0, 53);
    }
    let mut cycles: i32 = 15;
    let mut bound: u32 = 1;
    let mut upper = x;
    while bound < upper {
        upper >>= 1;
        bound <<= 1;
        cycles += 6;
    }
    loop {
        cycles += 6;
        let mut upper = x;
        let mut accum: u32 = 0;
        let mut lower = bound;
        loop {
            cycles += 5;
            let old_lower = lower;
            if lower <= upper >> 1 {
                lower <<= 1;
            }
            if old_lower >= upper >> 1 {
                break;
            }
        }
        loop {
            cycles += 8;
            accum <<= 1;
            if upper >= lower {
                accum += 1;
                upper -= lower;
            }
            if lower == bound {
                break;
            }
            lower >>= 1;
        }
        let old_bound = bound;
        bound = (bound + accum) >> 1;
        if bound >= old_bound {
            bound = old_bound;
            break;
        }
    }
    (bound, cycles)
}

/// Cycles of the routine's multiply by a small operand.
fn multiply_wait(operand: i32) -> i32 {
    let operand = operand as u32;
    if operand & 0xFFFF_FF00 == 0xFFFF_FF00 || operand & 0xFFFF_FF00 == 0 {
        1
    } else if operand & 0xFFFF_0000 == 0xFFFF_0000 || operand & 0xFFFF_0000 == 0 {
        2
    } else if operand & 0xFF00_0000 == 0xFF00_0000 || operand & 0xFF00_0000 == 0 {
        3
    } else {
        4
    }
}

/// ArcTan: the 16-bit angle of i / 2^14, with the routine's intermediate
/// products (left in r1 and r3) and its cycle count.
fn arctan(i: i32) -> (i32, i32, i32, i32) {
    let mul = |a: i32, b: i32| a.wrapping_mul(b);
    let mut cycles: i32 = 37;
    cycles += multiply_wait(mul(i, i));
    let a = (mul(i, i) >> 14).wrapping_neg();
    cycles += multiply_wait(mul(0xA9, a));
    let mut b = (mul(0xA9, a) >> 14) + 0x390;
    for step in [0x91C, 0xFB6, 0x16AA, 0x2081, 0x3651, 0xA2F9] {
        cycles += multiply_wait(mul(b, a));
        b = (mul(b, a) >> 14) + step;
    }
    (mul(i, b) >> 16, a, b, cycles)
}

/// ArcTan2: the 16-bit angle of (x, y) on the unit circle, the routine's
/// intermediate product (left in r1) and its cycle count.
fn arctan2(x: i32, y: i32) -> (i32, i32, i32) {
    if y == 0 {
        return (if x >= 0 { 0 } else { -0x8000 }, 0, 11);
    }
    if x == 0 {
        return (if y >= 0 { 0x4000 } else { -0x4000 }, 0, 11);
    }
    let ratio = |num: i32, den: i32| num.wrapping_shl(14).wrapping_div(den);
    let quarter = |arg: i32| {
        let (value, a, _, cycles) = arctan(arg);
        (value, a, cycles)
    };
    // Negations and sums wrap, as the routine's two's-complement arithmetic
    // does for the most negative inputs.
    if y >= 0 {
        if x >= 0 {
            if x >= y {
                return quarter(ratio(y, x));
            }
        } else if x.wrapping_neg() >= y {
            let (value, a, cycles) = quarter(ratio(y, x));
            return (value.wrapping_add(0x8000), a, cycles);
        }
        let (value, a, cycles) = quarter(ratio(x, y));
        return (0x4000_i32.wrapping_sub(value), a, cycles);
    }
    if x <= 0 {
        if x.wrapping_neg() > y.wrapping_neg() {
            let (value, a, cycles) = quarter(ratio(y, x));
            return (value.wrapping_add(0x8000), a, cycles);
        }
    } else if x >= y.wrapping_neg() {
        let (value, a, cycles) = quarter(ratio(y, x));
        return (value.wrapping_add(0x10000), a, cycles);
    }
    let (value, a, cycles) = quarter(ratio(x, y));
    ((-0x4000_i32).wrapping_sub(value), a, cycles)
}

/// MidiKey2Freq: the sampling frequency of MIDI key r1 at tuning r2.
fn midi_key_2_freq(cpu: &mut Cpu, sys: &mut System) {
    let mut cycles = 0;
    let key = sys.load32(cpu, cpu.r[0].wrapping_add(4), &mut cycles);
    let semitones = (180.0 - cpu.r[1] as f32 - cpu.r[2] as f32 / 256.0) / 12.0;
    cpu.r[0] = (key as f32 / semitones.exp2()) as u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_services_reject_negative_sources_without_entering_firmware() {
        for op in [CPU_SET, CPU_FAST_SET] {
            let mut gba = crate::gba::Gba::new(vec![0; 512]);
            gba.cpu.r[..3].copy_from_slice(&[0x8300_0000, 0x0300_0100, 8]);
            let pc = gba.cpu.r[15];
            let start = gba.cpu.cycles;
            swi(&mut gba.cpu, &mut gba.sys, op);
            assert_eq!(gba.cpu.r[15], pc);
            assert!(gba.cpu.cycles >= start + CALL_CYCLES);
        }
    }

    #[test]
    fn sqrt_covers_the_whole_range() {
        assert_eq!(sqrt(0), (0, 53));
        assert_eq!(sqrt(1 << 30).0, 32768);
        assert_eq!(sqrt(u32::MAX).0, 65535);
        assert_eq!(sqrt(0x8000_0001).0, 46340);
    }

    #[test]
    fn divide_stalls_by_the_divisor_bits_below_the_dividend() {
        let mut cpu = Cpu::new();
        assert_eq!(divide(&mut cpu, 100, 1), 4 + 13 * 6 + 7);
        assert_eq!((cpu.r[0], cpu.r[1], cpu.r[3]), (100, 0, 100));
        // A dividend no larger than the divisor still takes one pass.
        assert_eq!(divide(&mut cpu, 1, 100), 4 + 13 + 7);
        assert_eq!((cpu.r[0], cpu.r[1], cpu.r[3]), (0, 1, 0));
        assert_eq!(divide(&mut cpu, 5, 0), 4 + 13 * 3 + 7);
        assert_eq!((cpu.r[0], cpu.r[1], cpu.r[3]), (1, 5, 1));
    }

    #[test]
    fn arctan2_tolerates_the_most_negative_inputs() {
        // Negating the most negative value wraps, so these take the
        // degenerate quadrants; the results are the routine's own.
        assert_eq!(arctan2(i32::MIN, 5).0 as i16, 0x4000);
        assert_eq!(arctan2(5, i32::MIN).0 as i16, 0);
        assert_eq!(arctan2(i32::MIN, i32::MIN).0 as i16, -0x4000);
    }
}
