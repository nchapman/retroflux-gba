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
/// Sound master enable (I/O offset).
pub const SOUNDCNT_X: u32 = 0x084;
/// Sound bias (I/O offset).
pub const SOUNDBIAS: u32 = 0x088;
/// Channel A FIFO, first halfword (I/O offset).
pub const FIFO_A_LO: u32 = 0x0A0;
/// Channel B FIFO, first halfword (I/O offset).
pub const FIFO_B_LO: u32 = 0x0A8;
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
/// Key input, active low (I/O offset).
pub const KEYINPUT: u32 = 0x130;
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
    if let Some(timer) = timer_slot(address, TM0CNT_LO) {
        return sys.timer_read_counter(timer, cpu);
    }
    if address == KEYINPUT {
        let value = 0x3FF ^ sys.keys;
        sys.set_reg(KEYINPUT, value);
        return value;
    }
    if UNMAPPED.contains(&address) || matches!(address, DMA0CNT_LO | 0x0C4 | 0x0D0 | 0x0DC) {
        return 0;
    }
    let open_bus = matches!(address, 0x10..=0x46 | 0x4C | 0x56 | 0xA0..=0xAF)
        || dma_slot(address, DMA0SAD_LO).is_some_and(|slot| slot.1 < 8);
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
    } else {
        cpu.prefetch[1]
    }
}

/// 16-bit register write.
pub fn write(sys: &mut System, cpu: &mut Cpu, address: u32, value: u16) {
    let address = address & (SIZE_IO - 1);
    if address < SOUND1CNT_LO && !(DISPSTAT..=VCOUNT).contains(&address) {
        let stored = sys.video.renderer.write_register(address, value);
        sys.set_reg(address, stored);
        return;
    }
    if (SOUND1CNT_LO..=SOUNDCNT_LO).contains(&address) && sys.reg(SOUNDCNT_X) & 0x80 == 0 {
        return;
    }
    match address {
        DISPSTAT => sys.set_reg(DISPSTAT, sys.reg(DISPSTAT) & 0x7 | value & 0xFFF8),
        VCOUNT => {}
        SOUNDCNT_X => sys.set_reg(SOUNDCNT_X, value & 0x80 | sys.reg(SOUNDCNT_X) & 0xF),
        SOUNDBIAS => sys.set_reg(SOUNDBIAS, value & 0xC3FE),
        KEYCNT => {
            sys.set_reg(KEYCNT, value & 0xC3FF);
            test_keypad_irq(sys);
        }
        WAITCNT => {
            let value = value & 0x5FFF;
            sys.mem.wait.apply_waitcnt(value);
            sys.set_reg(WAITCNT, value);
        }
        IE => {
            sys.set_reg(IE, value);
            sys.test_irq(1);
        }
        IF => {
            sys.set_reg(IF, sys.reg(IF) & !value);
            sys.test_irq(1);
        }
        IME => {
            sys.set_reg(IME, value & 1);
            sys.test_irq(1);
        }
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
        _ if (0x060..0x0A0).contains(&address) => sys.set_reg(address, sound_mask(address, value)),
        _ if (FIFO_A_LO..FIFO_B_LO + 8).contains(&address) => {}
        _ if address >= 0x400 => {}
        _ => {
            if let Some((channel, offset)) = dma_slot(address, DMA0SAD_LO) {
                dma_write(sys, cpu, channel, offset, value);
            } else if let Some(timer) = timer_slot(address, TM0CNT_LO) {
                sys.timers.write_reload(timer, value);
            } else if let Some(timer) = timer_slot(address, TM0CNT_HI) {
                let control = value & 0xC7;
                sys.timer_write_control(timer, control, cpu);
                sys.set_reg(address, control);
            } else {
                sys.set_reg(address, value);
            }
        }
    }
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
        0x082 => value & 0x770F,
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
    } else if offset == 8 {
        let count = if channel == 3 { value } else { value & 0x3FFF };
        sys.dma.write_count(channel, count);
        sys.set_reg(address, value);
    } else {
        let stored = sys.dma_write_control(channel, value);
        sys.set_reg(address, stored);
    }
}

/// 32-bit register write: address/data pairs go through the DMA engine,
/// everything else is two 16-bit writes (low half first).
pub fn write32(sys: &mut System, cpu: &mut Cpu, address: u32, value: u32) {
    let address = address & (SIZE_IO - 3);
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
    if address > SIZE_IO {
        return;
    }
    let shift = 8 * (address & 1);
    let merged = u16::from(value) << shift | sys.reg(address & !1) & !(0xFFu16 << shift);
    write(sys, cpu, address & !1, merged);
}

/// Halt the CPU until the next enabled interrupt.
pub fn halt(sys: &mut System, cpu: &mut Cpu) {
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
    let active = sys.keys & mask;
    let trigger = if keycnt & 0x8000 != 0 {
        active == mask
    } else {
        active != 0
    };
    if trigger {
        sys.raise_irq(IRQ_KEYPAD, 0);
    }
}
