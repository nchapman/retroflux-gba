//! Physical memory: RAM arrays, cartridge ROM and the wait-state tables.
//!
//! Addresses are decoded by their top byte. Sizes are powers of two so mirrors
//! are cheap masks. Nothing here advances time; the bus charges cycles for
//! accesses based on the region and access width.

/// Wait-state tables indexed by address byte (address >> 24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaitStates {
    pub nonseq16: [u8; 16],
    pub seq16: [u8; 16],
    pub nonseq32: [u8; 16],
    pub seq32: [u8; 16],
}

const BASE_NONSEQ16: [u8; 16] = [0, 0, 2, 0, 0, 0, 0, 0, 4, 4, 4, 4, 4, 4, 4, 4];
const BASE_SEQ16: [u8; 16] = [0, 0, 2, 0, 0, 0, 0, 0, 2, 2, 4, 4, 8, 8, 4, 4];
const BASE_NONSEQ32: [u8; 16] = [0, 0, 5, 0, 0, 1, 1, 0, 7, 7, 9, 9, 13, 13, 9, 4];
const BASE_SEQ32: [u8; 16] = [0, 0, 5, 0, 0, 1, 1, 0, 5, 5, 9, 9, 17, 17, 9, 4];
const ROM_NONSEQ: [u8; 4] = [4, 3, 2, 8];
const ROM_SEQ: [u8; 6] = [2, 1, 4, 1, 8, 1];

/// Cartridge wait-state region groups: `[0x08..=0x09, 0x0A..=0x0B, 0x0C..=0x0D]`.
const CART_GROUPS: [[usize; 2]; 3] = [[8, 9], [10, 11], [12, 13]];

impl WaitStates {
    pub fn new() -> Self {
        Self {
            nonseq16: BASE_NONSEQ16,
            seq16: BASE_SEQ16,
            nonseq32: BASE_NONSEQ32,
            seq32: BASE_SEQ32,
        }
    }

    /// Apply WAITCNT. Bits 0-1 select SRAM timing, 2-3/4 the first cartridge
    /// group's non-sequential/sequential timing, 5-7/8 and 9-11/12 the second
    /// and third, and bit 14 enables Game Pak prefetch.
    pub fn apply_waitcnt(&mut self, waitcnt: u16) {
        let sram = ROM_NONSEQ[(waitcnt & 3) as usize];
        for region in [14, 15] {
            self.nonseq16[region] = sram;
            self.seq16[region] = sram;
            self.nonseq32[region] = 2 * sram + 1;
            self.seq32[region] = 2 * sram + 1;
        }
        for (group, regions) in CART_GROUPS.iter().enumerate() {
            let nonseq = ROM_NONSEQ[((waitcnt >> (2 + 3 * group)) & 3) as usize];
            let seq = ROM_SEQ[((waitcnt >> (4 + 3 * group)) & 1) as usize + 2 * group];
            for &region in regions {
                self.nonseq16[region] = nonseq;
                self.seq16[region] = seq;
                self.nonseq32[region] = nonseq + 1 + seq;
                self.seq32[region] = 2 * seq + 1;
            }
        }
    }

    /// Apply the EWRAM timing field (WAITCNT bits 8-11: 16-bit wait states).
    /// The documented value 15 (zero wait states) is rejected and ignored.
    pub fn apply_ewram_timing(&mut self, timing: u8) {
        let wait = 15 - timing;
        if wait == 0 {
            return;
        }
        self.nonseq16[2] = wait;
        self.seq16[2] = wait;
        self.nonseq32[2] = 2 * wait + 1;
        self.seq32[2] = 2 * wait + 1;
    }
}

impl Default for WaitStates {
    fn default() -> Self {
        Self::new()
    }
}

/// On-board and video memory plus the cartridge image.
#[derive(Debug)]
pub struct Memory {
    pub bios: Vec<u8>,
    pub ewram: Vec<u8>,
    pub iwram: Vec<u8>,
    pub palette: Vec<u8>,
    pub vram: Vec<u8>,
    pub oam: Vec<u8>,
    pub rom: Vec<u8>,
    /// Mirrors wrap within this many bytes (a power of two at least 4 KiB... ROM sized).
    pub rom_mask: u32,
    pub(crate) rtc: Option<crate::gba::rtc::Rtc>,
    pub save: crate::gba::save::Save,
    /// AGB Print request, bank and read/write cursors, plus the write gate.
    pub(crate) print_control: [u16; 4],
    pub(crate) print_protect: u16,
    pub wait: WaitStates,
    /// Game Pak prefetch buffer enabled by WAITCNT bit 14.
    pub prefetch: bool,
}

pub const EWRAM_SIZE: usize = 1 << 18;
pub const IWRAM_SIZE: usize = 1 << 15;
pub const PALETTE_SIZE: usize = 1 << 10;
pub const VRAM_SIZE: usize = 96 << 10;
pub const OAM_SIZE: usize = 1 << 10;
/// Largest cartridge SRAM: 64 KiB.
pub const SRAM_SIZE: usize = 1 << 16;
pub const BIOS_SIZE: usize = 1 << 14;

impl Memory {
    /// Memory for a cartridge image. The ROM is padded up to a power of two so
    /// the mirror mask is a simple mask; an empty image yields no cartridge.
    pub fn new(rom: Vec<u8>) -> Self {
        let rom_mask = if rom.is_empty() {
            0
        } else {
            rom.len().next_power_of_two() as u32 - 1
        };
        Self {
            bios: vec![0; BIOS_SIZE],
            ewram: vec![0; EWRAM_SIZE],
            iwram: vec![0; IWRAM_SIZE],
            palette: vec![0; PALETTE_SIZE],
            vram: vec![0; VRAM_SIZE],
            oam: vec![0; OAM_SIZE],
            rom,
            rom_mask,
            rtc: None,
            save: Default::default(),
            print_control: [0; 4],
            print_protect: 0,
            wait: WaitStates::new(),
            prefetch: false,
        }
    }

    /// Replace the firmware image; shorter images are padded, longer ones cut.
    pub fn set_bios(&mut self, image: &[u8]) {
        self.bios.fill(0);
        let len = image.len().min(BIOS_SIZE);
        self.bios[..len].copy_from_slice(&image[..len]);
    }

    // Larger ROMs occupy the second half of WS2 except its last 256 bytes.
    pub(crate) fn eeprom_port(&self, address: u32) -> bool {
        address >> 24 == 13 && (self.rom_len() <= 0x100_0000 || address >= 0x0DFF_FF00)
    }

    pub fn rom_len(&self) -> usize {
        self.rom.len()
    }

    /// True when the address selects the on-board work RAM.
    pub fn is_ewram(address: u32) -> bool {
        address >> 24 == 0x02
    }
}

// The bus handles region-specific mirrors. Physical storage isn't always
// a power of two (VRAM is 96 KiB), so don't re-mask in-range offsets.
#[inline(always)]
fn read_bytes<const N: usize>(mem: &[u8], address: u32) -> [u8; N] {
    let at = address as usize;
    if let Some(bytes) = mem.get(at..).and_then(|tail| tail.first_chunk()) {
        return *bytes;
    }
    mirrored_read(mem, at)
}

// A Thumb fetch at the end of a RAM bank can straddle the mirror.
// Keep modulo operations out of the instruction decoder's hot path.
#[cold]
#[inline(never)]
fn mirrored_read<const N: usize>(mem: &[u8], at: usize) -> [u8; N] {
    std::array::from_fn(|i| mem[at.wrapping_add(i) % mem.len()])
}

fn write_bytes(mem: &mut [u8], address: u32, bytes: &[u8]) {
    let at = address as usize;
    if let Some(dst) = mem
        .get_mut(at..)
        .and_then(|tail| tail.get_mut(..bytes.len()))
    {
        dst.copy_from_slice(bytes);
        return;
    }
    for (i, &byte) in bytes.iter().enumerate() {
        mem[at.wrapping_add(i) % mem.len()] = byte;
    }
}

#[inline(always)]
pub fn read_u16(mem: &[u8], address: u32) -> u16 {
    u16::from_le_bytes(read_bytes(mem, address))
}

#[inline(always)]
pub fn read_u32(mem: &[u8], address: u32) -> u32 {
    u32::from_le_bytes(read_bytes(mem, address))
}

pub fn write_u16(mem: &mut [u8], address: u32, value: u16) {
    write_bytes(mem, address, &value.to_le_bytes());
}

pub fn write_u32(mem: &mut [u8], address: u32, value: u32) {
    write_bytes(mem, address, &value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vram_middle_bank_is_distinct_from_the_first_bank() {
        let mut vram = vec![0; VRAM_SIZE];
        write_u32(&mut vram, 0x7000, 0x1234_5678);
        write_u16(&mut vram, 0xf000, 0xabcd);
        assert_eq!(read_u32(&vram, 0x7000), 0x1234_5678);
        assert_eq!(read_u16(&vram, 0xf000), 0xabcd);
        assert_eq!(&vram[0xf000..0xf002], &[0xcd, 0xab]);
    }

    #[test]
    fn reset_wait_states_match_documented_defaults() {
        let wait = WaitStates::new();
        // 16-bit ROM access in wait state 2: 4 non-sequential, 8 sequential.
        assert_eq!((wait.nonseq16[0xC], wait.seq16[0xC]), (4, 8));
        // 32-bit accesses on the 16-bit bus cost two accesses plus one.
        assert_eq!((wait.nonseq32[8], wait.seq32[8]), (7, 5));
        // EWRAM: 2 (16-bit) / 5 (32-bit); IWRAM free; VRAM only pays for 32-bit.
        assert_eq!((wait.nonseq16[2], wait.nonseq32[2]), (2, 5));
        assert_eq!((wait.seq32[3], wait.nonseq32[6]), (0, 1));
    }

    #[test]
    fn waitcnt_updates_each_cart_group_independently() {
        let mut wait = WaitStates::new();
        // SRAM 3 cycles, WS0 3/1, WS1 2/1, WS2 8/8, prefetch on.
        wait.apply_waitcnt(0x43D5);
        assert_eq!((wait.nonseq16[0xE], wait.seq32[0xE]), (3, 7));
        assert_eq!((wait.nonseq16[8], wait.seq16[8], wait.seq32[8]), (3, 1, 3));
        assert_eq!((wait.nonseq16[0xA], wait.seq16[0xA]), (2, 1));
        assert_eq!((wait.nonseq32[0xC], wait.seq32[0xC]), (17, 17));
        assert_eq!((wait.nonseq16[9], wait.nonseq32[11]), (3, 4));
    }

    #[test]
    fn ewram_timing_is_rejected_at_zero_waits() {
        let mut wait = WaitStates::new();
        wait.apply_ewram_timing(2);
        assert_eq!((wait.nonseq16[2], wait.nonseq32[2]), (13, 27));
        wait.apply_ewram_timing(15);
        assert_eq!(wait.nonseq16[2], 13);
    }

    #[test]
    fn rom_mask_rounds_to_a_power_of_two() {
        assert_eq!(Memory::new(vec![0; 0x1000]).rom_mask, 0xFFF);
        assert_eq!(Memory::new(vec![0; 0x1001]).rom_mask, 0x1FFF);
        assert_eq!(Memory::new(Vec::new()).rom_mask, 0);
    }

    #[test]
    fn byte_readers_mirror_and_wrap() {
        let mut mem = Memory::new(vec![0; 16]);
        let palette = &mut mem.palette;
        write_u32(palette, PALETTE_SIZE as u32 + 2, 0x1234_5678);
        assert_eq!(read_u32(palette, 2), 0x1234_5678);
        assert_eq!(read_u16(palette, 2), 0x5678);
        assert_eq!(read_u32(palette, 2 * PALETTE_SIZE as u32 + 2), 0x1234_5678);
    }
}
