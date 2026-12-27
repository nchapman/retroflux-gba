//! I/O register reads and writes with their side effects.
//!
//! The register file is a flat array of 16-bit slots; most registers are
//! plain storage while the display, interrupt, DMA, timer and audio-control
//! registers route through their devices.

use super::{Cpu, System};

/// Display control (I/O offset).
pub const DISPCNT: u32 = 0x000;
/// Display status and interrupt enables (I/O offset).
pub const DISPSTAT: u32 = 0x004;
/// Vertical counter (I/O offset).
pub const VCOUNT: u32 = 0x006;
/// BG2 horizontal displacement per pixel (dx) (I/O offset).
pub const BG2PA: u32 = 0x020;
/// BG2 horizontal displacement per line (dmx) (I/O offset).
pub const BG2PB: u32 = 0x022;
/// BG2 vertical displacement per pixel (dy) (I/O offset).
pub const BG2PC: u32 = 0x024;
/// BG2 vertical displacement per line (dmy) (I/O offset).
pub const BG2PD: u32 = 0x026;
/// BG3 horizontal displacement per pixel (I/O offset).
pub const BG3PA: u32 = 0x030;
/// BG3 vertical displacement per line (I/O offset).
pub const BG3PD: u32 = 0x036;
/// Channel 1 sweep, base of the sound register block (I/O offset).
pub const SOUND1CNT_LO: u32 = 0x060;
/// Sound control, end of the sound register block (I/O offset).
pub const SOUNDCNT_LO: u32 = 0x080;
/// Direct Sound routing, clocks, reset strobes and gain (I/O offset).
pub const SOUNDCNT_HI: u32 = 0x082;
/// Sound master enable (I/O offset).
pub const SOUNDCNT_X: u32 = 0x084;
/// Sound bias (I/O offset).
pub const SOUNDBIAS: u32 = 0x088;
/// Channel A FIFO, first halfword (I/O offset).
pub const FIFO_A_LO: u32 = 0x0A0;
/// Channel B FIFO, first halfword (I/O offset).
pub const FIFO_B_LO: u32 = 0x0A4;
/// DMA 0 source address, first halfword (I/O offset).
pub const DMA0SAD_LO: u32 = 0x0B0;
/// DMA 0 word count, first halfword (I/O offset).
pub const DMA0CNT_LO: u32 = 0x0B8;
/// DMA 0 control (I/O offset).
pub const DMA0CNT_HI: u32 = 0x0BA;
/// Bytes between consecutive DMA channels' register groups.
pub const DMA_SPACING: u32 = 12;
/// Timer 0 reload value, first of the four timer register pairs (I/O offset).
pub const TM0CNT_LO: u32 = 0x100;
/// Timer 0 control; each timer's pair is 4 bytes apart (I/O offset).
pub const TM0CNT_HI: u32 = 0x102;
/// Serial I/O control (I/O offset).
pub const SIOCNT: u32 = 0x128;
/// Normal 8-bit serial data or multiplayer send data (I/O offset).
pub const SIODATA8: u32 = 0x12A;
/// Key input, active low (I/O offset).
pub const KEYINPUT: u32 = 0x130;
/// Serial control (I/O offset).
pub const RCNT: u32 = 0x134;
/// Reset value of RCNT: general-purpose output, no serial mode.
pub const RCNT_INITIAL: u16 = 0x8000;
/// JOY receive data, low halfword (I/O offset).
pub const JOY_RECV_LO: u32 = 0x150;
/// JOY receive data, high halfword (I/O offset).
pub const JOY_RECV_HI: u32 = 0x152;
/// JOY transmit data, low halfword (I/O offset).
pub const JOY_TRANS_LO: u32 = 0x154;
/// JOY transmit data, high halfword (I/O offset).
pub const JOY_TRANS_HI: u32 = 0x156;
/// JOY status (I/O offset).
pub const JOYSTAT: u32 = 0x158;
/// JOY control (I/O offset).
pub const JOYCNT: u32 = 0x140;
/// Key interrupt control (I/O offset).
pub const KEYCNT: u32 = 0x132;
/// Interrupt enable (I/O offset).
pub const IE: u32 = 0x200;
/// Interrupt flags, write 1 to clear (I/O offset).
pub const IF: u32 = 0x202;
/// Memory wait states (I/O offset).
pub const WAITCNT: u32 = 0x204;
/// Interrupt master enable (I/O offset).
pub const IME: u32 = 0x208;
/// Power-on flag (I/O offset).
pub const POSTFLG: u32 = 0x300;
/// Halt control (I/O offset).
pub const HALTCNT: u32 = 0x301;
/// Size of the I/O address block (I/O offset).
pub const SIZE_IO: u32 = 0x400;
/// Keypad interrupt bit in IE/IF.
pub const IRQ_KEYPAD: u16 = 1 << 12;
/// Serial interrupt bit in IE/IF.
pub const IRQ_SIO: u16 = 1 << 7;
/// JOYSTAT bit set when a JOY transmit is requested.
const JOYSTAT_TRANS: u16 = 8;
/// JOYSTAT bit cleared by reading the received data.
const JOYSTAT_RECV: u16 = 2;

const UNMAPPED: [u32; 13] = [
    0x066, 0x06A, 0x06E, 0x076, 0x07A, 0x07E, 0x086, 0x08A, 0x136, 0x142, 0x15A, 0x206, 0x302,
];

/// Index and offset of a register inside a bank of four DMA channels.
fn dma_slot(address: u32, base: u32) -> Option<(usize, u32)> {
    let offset = address.wrapping_sub(base);
    (offset < 4 * DMA_SPACING).then_some(((offset / DMA_SPACING) as usize, offset % DMA_SPACING))
}

fn timer_slot(address: u32, base: u32) -> Option<usize> {
    let offset = address.wrapping_sub(base);
    (offset < 16 && offset.is_multiple_of(4)).then_some((offset / 4) as usize)
}

/// 16-bit register read at an even offset within the I/O block.
pub fn read(sys: &mut System, cpu: &Cpu, address: u32) -> u16 {
    let address = address & (SIZE_IO - 1) & !1;
    if matches!(address, IE | IF | IME | DISPSTAT | VCOUNT) {
        return sys.reg(address);
    }
    if let Some(timer) = timer_slot(address, TM0CNT_LO) {
        return sys.timer_read_counter(timer, cpu);
    }
    if (0x90..0xa0).contains(&address) {
        return sys.audio.wave_word(sys.sys_time(cpu), address);
    }
    if address == SOUNDCNT_X && sys.reg(address) != 0 {
        return 0x80 | sys.audio.channel_status();
    }
    if address == KEYINPUT {
        // The pinned frontend only applies this preference on a live
        // variable update. Keypad IRQ detection still sees the raw buttons.
        let mut keys = sys.keys;
        if sys.options_updated && !sys.settings.allow_opposing {
            for axis in [
                super::KEY_LEFT | super::KEY_RIGHT,
                super::KEY_UP | super::KEY_DOWN,
            ] {
                if keys & axis == 0 {
                    keys |= axis;
                }
            }
        }
        return keys;
    }
    if UNMAPPED.contains(&address) || matches!(address, DMA0CNT_LO | 0x0C4 | 0x0D0 | 0x0DC) {
        return 0;
    }
    if matches!(address, JOY_RECV_LO | JOY_RECV_HI) {
        sys.set_reg(JOYSTAT, sys.reg(JOYSTAT) & !JOYSTAT_RECV);
    }
    let open_bus = matches!(
        address,
        0x10..=0x46 | 0x4C | 0x56 | 0xA0..=0xAF
    ) || dma_slot(address, DMA0SAD_LO).is_some_and(|slot| slot.1 < 8);
    if open_bus {
        return load_bad(sys, cpu) as u16;
    }
    sys.reg(address)
}

/// Value seen when reading a location without a backing device.
pub fn load_bad(sys: &System, cpu: &Cpu) -> u32 {
    let width = if cpu.thumb() { 2 } else { 4 };
    if sys.performing_dma || cpu.r[15].wrapping_sub(sys.dma_pc) == width {
        sys.bus
    } else if cpu.thumb() && matches!(cpu.active_region, 2 | 5 | 6 | 8..=13) {
        // A fetch on a 16-bit instruction bus drives the same opcode on
        // both halfword lanes, even for a load from the upper lane.
        (cpu.prefetch[1] & 0xFFFF) * 0x0001_0001
    } else {
        cpu.prefetch[1]
    }
}

fn write_waitcnt(sys: &mut System, value: u16) {
    let value = value & 0x5FFF;
    sys.mem.prefetch = value & 0x4000 != 0;
    sys.mem.wait.apply_waitcnt(value);
    sys.set_reg(WAITCNT, value);
}

fn sound_write_time(sys: &mut System, cpu: &Cpu, address: u32) -> i64 {
    let now = sys.sys_time(cpu);
    // Wave RAM access synchronizes the wave latch, not the DAC mixer.
    if address < 0x90 {
        sys.audio
            .before_timer(now, sys.reg(SOUNDBIAS), sys.reg(SOUNDCNT_HI));
    }
    now
}

fn write_bias(sys: &mut System, cpu: &Cpu, value: u16) {
    if (sys.reg(SOUNDBIAS) ^ value) & 0xc000 != 0 {
        sys.audio.change_resolution(sys.sys_time(cpu), value);
    }
    sys.set_reg(SOUNDBIAS, value & 0xC3FE);
}

fn write_master_sound(sys: &mut System, value: u16) {
    if value & 0x80 == 0 {
        sys.set_reg(SOUNDCNT_HI, sys.reg(SOUNDCNT_HI) & 0xFF00);
    }
    sys.set_reg(SOUNDCNT_X, value & 0x80);
}

/// 16-bit register write.
pub fn write(sys: &mut System, cpu: &mut Cpu, address: u32, value: u16) {
    let address = address & (SIZE_IO - 1);
    if matches!(address, IE | IF | IME) {
        let stored = match address {
            IF => sys.reg(IF) & !value,
            IME => value & 1,
            _ => value,
        };
        sys.set_reg(address, stored);
        sys.test_cpu_irq(cpu, 1);
        return;
    }
    if address < SOUND1CNT_LO && !(DISPSTAT..=VCOUNT).contains(&address) {
        let stored = sys.video.renderer.write_register(address, value);
        sys.set_reg(address, stored);
        return;
    }
    if (SOUND1CNT_LO..=SOUNDCNT_LO).contains(&address) && sys.reg(SOUNDCNT_X) & 0x80 == 0 {
        return;
    }
    // Direct Sound routing and gain apply when the pending DAC block is
    // mixed. Unlike PSG writes, changing them does not flush earlier slots.
    if (SOUND1CNT_LO..FIFO_A_LO).contains(&address) && address != SOUNDCNT_HI {
        let now = sound_write_time(sys, cpu, address);
        for (offset, byte) in value.to_le_bytes().into_iter().enumerate() {
            sys.audio.write_psg(now, address + offset as u32, byte);
        }
    }
    match address {
        DISPSTAT => sys.set_reg(DISPSTAT, sys.reg(DISPSTAT) & 0x7 | value & 0xFFF8),
        VCOUNT => {}
        SOUNDCNT_HI => {
            sys.audio.fifo.reset(value);
            sys.set_reg(SOUNDCNT_HI, value & 0x770F);
        }
        SOUNDCNT_X => write_master_sound(sys, value),
        SOUNDBIAS => write_bias(sys, cpu, value),
        KEYCNT => {
            // Newly selected held keys must count as a change in AND mode.
            let added = value & !sys.reg(KEYCNT) & 0x3ff;
            if added & !sys.keys != 0 {
                sys.keypad_match = None;
            }
            sys.set_reg(KEYCNT, value & 0xC3FF);
            test_keypad_irq(sys);
        }
        WAITCNT => write_waitcnt(sys, value),
        POSTFLG => {
            if cpu.active_region == 0 && sys.reg(POSTFLG) != 0 && value & 0x8000 == 0 {
                halt(sys, cpu);
            }
        }
        HALTCNT => {
            if value & 0x80 == 0 {
                halt(sys, cpu);
            }
        }
        // The serial mode comes from RCNT's top bits and SIOCNT's clock bits.
        RCNT => sys.set_reg(RCNT, sys.reg(RCNT) & 0x0F | value & 0xC1F0),
        SIOCNT => write_serial_control(sys, value),
        JOY_TRANS_LO | JOY_TRANS_HI => {
            sys.set_reg(JOYSTAT, sys.reg(JOYSTAT) | JOYSTAT_TRANS);
            sys.set_reg(address, value);
        }
        JOYCNT | JOYSTAT if serial_mode(sys, sys.reg(SIOCNT)) == 12 => {
            let old = sys.reg(address);
            let stored = if address == JOYCNT {
                value & 0x0040 | old & !(value & 0x0007) & !0x0040
            } else {
                value & 0x0030 | old & !0x0030
            };
            sys.set_reg(address, stored);
        }
        _ if (0x060..0x0A0).contains(&address) => sys.set_reg(address, sound_mask(address, value)),
        _ if (FIFO_A_LO..FIFO_B_LO + 4).contains(&address) => {
            let other = sys.reg(address ^ 2);
            let (low, high) = if address & 2 == 0 {
                (value, other)
            } else {
                (other, value)
            };
            write32(
                sys,
                cpu,
                address & !3,
                u32::from(low) | u32::from(high) << 16,
            );
        }
        0x0A8..=0x0AF => {}
        _ if address >= 0x400 => {}
        _ => {
            if let Some((channel, offset)) = dma_slot(address, DMA0SAD_LO) {
                dma_write(sys, cpu, channel, offset, value);
            } else if let Some(timer) = timer_slot(address, TM0CNT_LO) {
                sys.timers.write_reload(timer, value);
            } else if let Some(timer) = timer_slot(address, TM0CNT_HI) {
                let control = value & 0xC7;
                sys.timer_write_control(timer, control, cpu);
                // A new overflow can clock the FIFO and start DMA before
                // the previous CPU deadline. Do not run past it.
                if let Some(next) = sys.timeline.next(0) {
                    cpu.next_event = cpu.next_event.min(next);
                }
                sys.set_reg(address, control);
            } else {
                sys.set_reg(address, value);
            }
        }
    }
}

/// The serial mode selected by RCNT and SIOCNT: 0 and 1 are normal 8- and
/// 32-bit, 2 multiplayer, 3 UART, 8 general purpose and 12 JOYBUS.
fn serial_mode(sys: &System, control: u16) -> u16 {
    let mode = (sys.reg(RCNT) & 0xC000 | control & 0x3000) >> 12;
    if mode < 8 { mode & 3 } else { mode & 0xC }
}

/// SIOCNT write with nothing attached: the serial line idles high, a start
/// with the line high completes at once (raising the serial interrupt when
/// enabled), and multiplayer mode reports a ready parent.
fn write_serial_control(sys: &mut System, value: u16) {
    let value = match serial_mode(sys, value) {
        0 | 1 => {
            let started = value | 0x0004;
            if started & 0x0081 == 0x0081 {
                if started & 0x4000 != 0 {
                    sys.raise_irq(IRQ_SIO, 0);
                }
                started & !0x0080
            } else {
                started
            }
        }
        2 => value & 0xFF83 | 0x000C,
        _ => value,
    };
    sys.set_reg(SIOCNT, value);
}

/// Writable bits of the channel-control sound registers.
fn sound_mask(address: u32, value: u16) -> u16 {
    match address {
        0x060 => value & 0x007F,
        0x062 => value & 0xFFC0,
        0x064 => value & 0x4000,
        0x068 => value & 0xFFC0,
        0x06C => value & 0x4000,
        0x070 => value & 0x00E0,
        0x072 => value & 0xE000,
        0x074 => value & 0x4000,
        0x078 => value & 0xFF00,
        0x07C => value & 0x40FF,
        0x080 => value & 0xFF77,
        _ => value,
    }
}

fn dma_write(sys: &mut System, cpu: &mut Cpu, channel: usize, offset: u32, value: u16) {
    let address = DMA0SAD_LO + channel as u32 * DMA_SPACING + offset;
    let pair = address & !3;
    let combined = u32::from(sys.reg(pair)) | u32::from(sys.reg(pair | 2)) << 16;
    let combined = if offset & 2 == 0 {
        combined & 0xFFFF_0000 | u32::from(value)
    } else {
        combined & 0x0000_FFFF | u32::from(value) << 16
    };
    if offset < 8 {
        write32(sys, cpu, pair, combined);
        // Keep the written half for the next partial write even when the
        // channel rejects the incomplete address (e.g. SAD low before high).
        sys.set_reg(address, value);
    } else if offset == 8 {
        let count = if channel == 3 { value } else { value & 0x3FFF };
        sys.dma.write_count(channel, count);
        sys.set_reg(address, value);
    } else {
        let stored = sys.dma_write_control(channel, value, cpu);
        sys.set_reg(address, stored);
    }
}

/// 32-bit register write: FIFO ports and DMA address pairs are atomic,
/// everything else is two 16-bit writes (low half first).
pub fn write32(sys: &mut System, cpu: &mut Cpu, address: u32, value: u32) {
    let address = address & (SIZE_IO - 4);
    if matches!(address, FIFO_A_LO | FIFO_B_LO) {
        let index = usize::from(address == FIFO_B_LO);
        let next = sys.audio.fifo.write(index, value);
        sys.set_reg(address, next as u16);
        sys.set_reg(address | 2, (next >> 16) as u16);
        return;
    }
    if let Some((channel, offset)) = dma_slot(address, DMA0SAD_LO)
        && offset < 8
    {
        let stored = if offset < 4 {
            sys.dma.write_sad(channel, value)
        } else {
            sys.dma.write_dad(channel, value)
        };
        sys.set_reg(address, stored as u16);
        sys.set_reg(address | 2, (stored >> 16) as u16);
        return;
    }
    write(sys, cpu, address, value as u16);
    write(sys, cpu, address | 2, (value >> 16) as u16);
}

/// 32-bit register read as two 16-bit reads.
pub fn read32(sys: &mut System, cpu: &Cpu, address: u32) -> u32 {
    let address = address & (SIZE_IO - 1) & !3;
    u32::from(read(sys, cpu, address)) | u32::from(read(sys, cpu, address | 2)) << 16
}

/// Byte write: merged with the register's other half, then written as 16-bit.
pub fn write8(sys: &mut System, cpu: &mut Cpu, address: u32, value: u8) {
    if address >= SIZE_IO {
        return;
    }
    let shift = 8 * (address & 1);
    let merged = u16::from(value) << shift | sys.reg(address & !1) & !(0xFFu16 << shift);
    if matches!(address, 0x62..=0x65 | 0x68..=0x69 | 0x6c..=0x6d | 0x72..=0x75 | 0x78..=0x79 | 0x7c..=0x7d | 0x90..=0x9f)
    {
        let now = sound_write_time(sys, cpu, address);
        sys.audio.write_psg(now, address, value);
        sys.set_reg(address & !1, sound_mask(address & !1, merged));
    } else {
        write(sys, cpu, address & !1, merged);
    }
}

/// Halt the CPU until the next enabled interrupt.
pub fn halt(sys: &mut System, cpu: &mut Cpu) {
    #[cfg(feature = "profile")]
    crate::profile::add(crate::profile::Counter::HaltRequests, 1);
    cpu.next_event = cpu.cycles;
    cpu.halted = true;
    sys.halted = true;
}

/// Keypad interrupt: a configured edge or level on KEYINPUT.
pub fn test_keypad_irq(sys: &mut System) {
    let keycnt = sys.reg(KEYCNT);
    if keycnt & 0x4000 == 0 {
        return;
    }
    let mask = keycnt & 0x3FF;
    let active = !sys.keys & mask;
    let trigger = if keycnt & 0x8000 != 0 {
        active == mask
    } else {
        active != 0
    };
    // The pinned machine repeats OR requests, but suppresses identical
    // complete key samples in AND mode until the combination changes.
    let repeated = sys.keypad_match == Some(sys.keys);
    sys.keypad_match = trigger.then_some(sys.keys);
    if trigger && (keycnt & 0x8000 == 0 || !repeated) {
        sys.raise_irq(IRQ_KEYPAD, 0);
    }
}
