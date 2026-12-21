//! CPU and DMA data access: region decoding, wait states, open-bus values
//! and the prefetch-buffer stall model.
//!
//! Loads cost two and stores one internal cycle on top of the region's wait;
//! accesses below the cartridge additionally consult the Game Pak prefetch
//! buffer model, which can advance the CPU while the next opcode is fetched.

use super::{Cpu, System, io};
use crate::arm::PC;
use crate::memory::{read_u16, read_u32, write_u16, write_u32};

/// Base of the cartridge ROM address space.
pub const BASE_CART: u32 = 0x0800_0000;
/// Base of the cartridge SRAM address space.
pub const BASE_SRAM: u32 = 0x0E00_0000;
/// Firmware image size: 16 KiB.
pub const BIOS_SIZE: u32 = 0x4000;
/// On-board work RAM: 256 KiB.
pub const EWRAM_SIZE: u32 = 0x4_0000;
/// On-chip work RAM: 32 KiB.
pub const IWRAM_SIZE: u32 = 0x8000;
/// Palette RAM: 1 KiB.
pub const PALETTE_SIZE: u32 = 0x400;
/// Video RAM: 96 KiB.
pub const VRAM_SIZE: u32 = 0x1_8000;
/// Object attribute memory: 1 KiB.
pub const OAM_SIZE: u32 = 0x400;
/// Size of each cartridge wait-state mirror: 32 MiB.
pub const CART_MIRROR_SIZE: u32 = 0x200_0000;
/// Largest cartridge SRAM: 64 KiB.
pub const SRAM_SIZE: u32 = crate::memory::SRAM_SIZE as u32;
const REGION_INVALID: u8 = 0xFF;
const DEAD_BEEF: u32 = 0xDEAD_BEEF;

// AGB Print uses halfword registers in the cartridge address space.
const PRINT_CONTROL: u32 = 0x01fe_20f8;
const PRINT_PUT: u32 = PRINT_CONTROL + 6;
const PRINT_PROTECT: u32 = 0x01fe_2ffe;
const PRINT_UNLOCK: u16 = 0x20;

// Observe the bus lanes, not the I/O decoder's mirrors, merged byte writes
// or internal register traffic. Reads reach here before CPU rotation.
#[cfg(feature = "registers")]
fn observe_io<const N: usize>(address: u32, bytes: [u8; N], observe: fn(u32, u8)) {
    if (0x0400_0000..0x0400_0000 + io::SIZE_IO).contains(&address) {
        let base = address & !(N as u32 - 1);
        for (lane, byte) in bytes.into_iter().enumerate() {
            observe(base + lane as u32, byte);
        }
    }
}

/// Direction of a block transfer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Block {
    /// Transfer memory to registers (load) rather than from them.
    pub load: bool,
    /// Decrement before (push-style) instead of incrementing from the base.
    pub before: bool,
    /// Run addresses upward from the base instead of downward.
    pub up: bool,
}

impl Block {
    /// `LDM Rn, {..}` (increment after).
    pub const LDM: Block = Block {
        load: true,
        before: false,
        up: true,
    };
    /// `STM Rn, {..}` (increment after).
    pub const STM: Block = Block {
        load: false,
        before: false,
        up: true,
    };
    /// `LDMIB Rn, {..}` (increment before).
    pub const LDM_IB: Block = Block {
        load: true,
        before: true,
        up: true,
    };
    /// `STMIB Rn, {..}` (increment before).
    pub const STM_IB: Block = Block {
        load: false,
        before: true,
        up: true,
    };
    /// `LDMDA Rn, {..}` (decrement after).
    pub const LDM_DA: Block = Block {
        load: true,
        before: false,
        up: false,
    };
    /// `STMDA Rn, {..}` (decrement after).
    pub const STM_DA: Block = Block {
        load: false,
        before: false,
        up: false,
    };
    /// `LDMDB Rn, {..}` (decrement before).
    pub const LDM_DB: Block = Block {
        load: true,
        before: true,
        up: false,
    };
    /// `STMDB Rn, {..}` (decrement before).
    pub const STM_DB: Block = Block {
        load: false,
        before: true,
        up: false,
    };
    /// `STMFD`/`PUSH`.
    pub const PUSH: Block = Block::STM_DB;
    /// `LDMFD`/`POP`.
    pub const POP: Block = Block::LDM;
}

/// Prefetch stall for `wait` internal cycles (multiply timing).
pub fn multiply_stall(sys: &mut System, cpu: &Cpu, wait: i64) -> i64 {
    prefetch_stall(sys, cpu, wait)
}

/// Prefetch stall for an access of `wait` cycles below the cartridge.
fn prefetch_stall(sys: &mut System, cpu: &Cpu, wait: i64) -> i64 {
    if !(8..=13).contains(&cpu.active_region) || !sys.mem.prefetch {
        return wait;
    }
    let region = cpu.active_region as usize;
    let dist = sys.last_prefetched_pc.wrapping_sub(cpu.r[PC]);
    let mut previous_loads = 0;
    let mut max_loads = 8;
    if dist < 16 {
        previous_loads = (dist >> 1) as i64;
        max_loads -= previous_loads;
    }
    let s = i64::from(sys.mem.wait.seq16[region]);
    let nonseq_to_seq = i64::from(sys.mem.wait.nonseq16[region]) - s + 1;
    let mut stall = s + 1;
    let mut loads = 1;
    while stall < wait && loads < max_loads {
        stall += s;
        loads += 1;
    }
    sys.last_prefetched_pc = cpu.r[PC].wrapping_add(2 * (loads + previous_loads - 1) as u32);
    let mut wait = stall.max(wait);
    wait -= nonseq_to_seq;
    wait -= stall - 1;
    wait
}

/// Extra stall for VRAM accesses while the display is reading it.
fn vram_stall(sys: &System, wait: i64) -> i64 {
    let dispcnt = sys.reg(io::DISPCNT);
    if dispcnt & 7 != 2 || dispcnt & 0x0C00 != 0x0C00 {
        return 0;
    }
    let until = sys
        .timeline
        .until(crate::timeline::Event::Video, 0)
        .unwrap_or(0);
    (until - wait).max(0)
}

/// Firmware accesses are untimed unless the service charges a stall budget.
pub(crate) struct ServiceBus<'a> {
    cpu: &'a mut Cpu,
    sys: &'a mut System,
    timed: bool,
    /// Cycles charged so far.
    pub(crate) cycles: i64,
}

impl<'a> ServiceBus<'a> {
    pub(crate) fn new(cpu: &'a mut Cpu, sys: &'a mut System) -> Self {
        Self {
            cpu,
            sys,
            timed: false,
            cycles: 0,
        }
    }

    pub(crate) fn timed(cpu: &'a mut Cpu, sys: &'a mut System) -> Self {
        Self {
            timed: true,
            ..Self::new(cpu, sys)
        }
    }

    pub(crate) fn load32(&mut self, address: u32) -> u32 {
        if self.timed {
            self.sys.load32(self.cpu, address, &mut self.cycles)
        } else {
            self.sys.read32(self.cpu, address)
        }
    }

    pub(crate) fn load16(&mut self, address: u32) -> u16 {
        if self.timed {
            self.sys.load16(self.cpu, address, &mut self.cycles) as u16
        } else {
            self.sys.read16(self.cpu, address)
        }
    }

    pub(crate) fn load8(&mut self, address: u32) -> u8 {
        if self.timed {
            self.sys.load8(self.cpu, address, &mut self.cycles) as u8
        } else {
            self.sys.read8(self.cpu, address)
        }
    }

    pub(crate) fn store32(&mut self, address: u32, value: u32) {
        if self.timed {
            self.sys.store32(self.cpu, address, value, &mut self.cycles);
        } else {
            self.sys.write32(self.cpu, address, value);
        }
    }

    pub(crate) fn store16(&mut self, address: u32, value: u16) {
        if self.timed {
            self.sys.store16(self.cpu, address, value, &mut self.cycles);
        } else {
            self.sys.write16(self.cpu, address, value);
        }
    }

    pub(crate) fn store8(&mut self, address: u32, value: u8) {
        if self.timed {
            self.sys.store8(self.cpu, address, value, &mut self.cycles);
        } else {
            self.sys.write8(self.cpu, address, value);
        }
    }
}

impl System {
    /// Prefetch stall for a multiply or halfword-transfer internal wait.
    pub fn multiply_stall(&mut self, cpu: &Cpu, wait: i64) -> i64 {
        multiply_stall(self, cpu, wait)
    }

    /// Move the registers of `list` between `address` and the register file,
    /// charging the oracle's per-element cycles. Returns the end address for
    /// the base writeback.
    pub fn transfer_block(
        &mut self,
        cpu: &mut Cpu,
        address: u32,
        list: u16,
        mode: Block,
        cycles: &mut i64,
    ) -> u32 {
        // Full-descending stacks in IWRAM have no bus waits. Handle
        // the usual sparse saves without setting up a general bus transfer.
        if address >> 24 == 3
            && list != 0
            && (mode == Block::POP || (mode == Block::PUSH && list & 0x8000 == 0))
        {
            let count = list.count_ones();
            let start = if mode.load {
                address
            } else {
                address - count * 4
            };
            let offset = (start & (IWRAM_SIZE - 4)) as usize;
            if start >> 24 == 3
                && let Some(data) = self.mem.iwram.get_mut(offset..offset + 4 * count as usize)
            {
                let mut pending = list;
                for word in data.as_chunks_mut::<4>().0 {
                    let reg = &mut cpu.r[pending.trailing_zeros() as usize];
                    pending &= pending - 1;
                    if mode.load {
                        *reg = u32::from_le_bytes(*word);
                    } else {
                        *word = reg.to_le_bytes();
                    }
                }
                *cycles += prefetch_stall(self, cpu, i64::from(count) + i64::from(mode.load));
                return if mode.load {
                    address + count * 4
                } else {
                    start
                };
            }
        }
        self.transfer_general(cpu, address, list, mode, cycles)
    }

    #[inline(never)]
    fn transfer_general(
        &mut self,
        cpu: &mut Cpu,
        address: u32,
        list: u16,
        mode: Block,
        cycles: &mut i64,
    ) -> u32 {
        let mut address = address;
        let count = if list == 0 { 1 } else { list.count_ones() } as i64;
        let step = if mode.up { 4i64 } else { -4i64 };
        if !mode.up {
            address = address.wrapping_sub((count * 4 - 4) as u32);
        }
        if mode.before {
            address = address.wrapping_add(step as u32);
        }
        let misalign = address & 3;
        let region = (address >> 24) as usize;
        if region < 14 {
            address &= !3;
        }
        // The first element pays sequential rather than non-sequential waits;
        // an unmapped region has none.
        let waits = self.mem.wait;
        let mut wait = if region < 16 {
            i64::from(waits.seq32[region]) - i64::from(waits.nonseq32[region])
        } else {
            0
        };
        if list == 0 {
            if mode.load {
                let value = self.read32(cpu, address);
                cpu.r[15] = value;
            } else {
                let value = cpu.r[PC].wrapping_add(if cpu.thumb() { 2 } else { 4 });
                self.write32(cpu, address, value);
            }
            wait += 16;
            address = address.wrapping_add(64);
        } else if self.linear_block(cpu, address, list, mode.load) {
            let cost = match region {
                3 => 1,
                6 => 2,
                _ => 1 + i64::from(waits.seq32[region]),
            };
            wait += count * cost;
            address += count as u32 * 4;
        } else {
            let mut pending = list;
            while pending != 0 {
                let reg = pending.trailing_zeros() as usize;
                pending &= pending - 1;
                if mode.load {
                    cpu.r[reg] = self.read32(cpu, address);
                } else {
                    let value = cpu.r[reg].wrapping_add(if reg == PC { 4 } else { 0 });
                    self.write32(cpu, address, value);
                }
                wait = self.element_wait(address, mode.load, wait);
                address = address.wrapping_add(4);
            }
        }
        if mode.load {
            wait += 1;
        }
        if address < BASE_CART && address.wrapping_sub(4) < BASE_CART {
            wait = prefetch_stall(self, cpu, wait);
        }
        *cycles += wait;
        if mode.before {
            address = address.wrapping_sub(step as u32);
        }
        if !mode.up {
            address = address.wrapping_sub((count * 4 + 4) as u32);
        }
        address | misalign
    }

    // A contiguous register range in a single ordinary memory bank needs
    // just one address decode. Retain the element path for PC stores,
    // mirror crossings, devices, and display contention.
    fn linear_block(&mut self, cpu: &mut Cpu, address: u32, list: u16, load: bool) -> bool {
        let first = list.trailing_zeros() as usize;
        let count = list.count_ones() as usize;
        let sparse = first + count != 16 - list.leading_zeros() as usize;
        if (!load && list & 0x8000 != 0) || sparse {
            return false;
        }
        let region = address >> 24;
        let (memory, offset) = match region {
            2 => (&mut self.mem.ewram, address & (EWRAM_SIZE - 1)),
            3 => (&mut self.mem.iwram, address & (IWRAM_SIZE - 1)),
            6 if !load && !self.video.should_stall => (&mut self.mem.vram, address & 0x1_ffff),
            8..=13 if load && (address + 4 * count as u32 - 1) >> 24 == region => {
                (&mut self.mem.rom, address & (CART_MIRROR_SIZE - 1))
            }
            _ => return false,
        };
        let offset = offset as usize;
        let Some(data) = memory.get_mut(offset..offset + 4 * count) else {
            return false;
        };
        let regs = &mut cpu.r[first..first + count];
        if load {
            for (reg, word) in regs.iter_mut().zip(data.as_chunks::<4>().0) {
                *reg = u32::from_le_bytes(*word);
            }
        } else if region == 6 {
            let mut bytes = [0; 64];
            for (word, reg) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(regs) {
                *word = reg.to_le_bytes();
            }
            self.video.renderer.store(data, 0, &bytes[..data.len()]);
        } else {
            for (word, reg) in data.as_chunks_mut::<4>().0.iter_mut().zip(regs) {
                *word = reg.to_le_bytes();
            }
        }
        true
    }

    /// Cycles after one more block element at `address`: every word costs a
    /// cycle on top of its region's sequential wait (SRAM bytes are written
    /// one at a time; a byte read replaces the running total), and the VRAM
    /// display stall is measured against the cycles charged so far.
    fn element_wait(&mut self, address: u32, load: bool, wait: i64) -> i64 {
        let region = (address >> 24) as usize;
        let waits = self.mem.wait;
        match region {
            2 | 8..=13 => wait + 1 + i64::from(waits.seq32[region]),
            5 => wait + 1 + i64::from(waits.seq32[5]),
            6 => {
                let dispcnt = self.reg(io::DISPCNT);
                let limit = if dispcnt & 7 >= 3 { 0x1_4000 } else { 0x1_0000 };
                let base = wait + 2;
                if self.video.should_stall && address & 0x1_FFFF < limit {
                    base + vram_stall(self, base)
                } else {
                    base
                }
            }
            14..=15 if load => i64::from(waits.nonseq16[region]) + 1,
            14..=15 => wait + 5,
            _ => wait + 1,
        }
    }

    // Sequential steps retain the latched mask even across a mirror.
    #[inline(always)]
    fn code_offset(cpu: &Cpu, address: u32) -> usize {
        ((address & cpu.active_mask) as usize) + cpu.active_offset
    }

    #[inline(always)]
    pub(crate) fn fetch_iwram(&self, cpu: &Cpu, address: u32) -> u32 {
        debug_assert_eq!(cpu.active_region, 3);
        read_u32(&self.mem.iwram, Self::code_offset(cpu, address) as u32)
    }

    /// Instruction fetch from the active code region (no cycle accounting).
    #[inline(always)]
    pub fn fetch(&self, cpu: &Cpu, address: u32) -> u32 {
        let offset = Self::code_offset(cpu, address);
        // Inline just the Game Pak and IWRAM paths in the decoder.
        if cpu.active_region == 3 {
            return read_u32(&self.mem.iwram, offset as u32);
        }
        if (8..=13).contains(&cpu.active_region) {
            if cpu.thumb() {
                return u32::from(read_u16(&self.mem.rom, offset as u32));
            }
            return read_u32(&self.mem.rom, offset as u32);
        }
        if cpu.active_region == 0 {
            return read_u32(&self.mem.bios, offset as u32);
        }
        self.fetch_other(cpu, offset)
    }

    #[inline(never)]
    fn fetch_other(&self, cpu: &Cpu, offset: usize) -> u32 {
        let mem = &self.mem;
        // Only Game Pak and VRAM narrow Thumb fetches. The other regions
        // retain the upper half of the word in the pipeline.
        let bytes = match cpu.active_region {
            2 => &mem.ewram,
            5 => &mem.palette,
            6 => return Self::read_vram_code(mem, offset, cpu.thumb()),
            7 => &mem.oam,
            _ => return DEAD_BEEF,
        };
        read_u32(bytes, offset as u32)
    }

    fn read_vram_code(mem: &crate::memory::Memory, offset: usize, thumb: bool) -> u32 {
        let offset = (offset & 0x1_FFFF) as u32;
        let index = if offset >= VRAM_SIZE {
            offset & 0x1_7FFC
        } else {
            offset & 0x1_FFFC
        };
        if thumb {
            u32::from(read_u16(&mem.vram, index))
        } else {
            read_u32(&mem.vram, index)
        }
    }

    /// Make `address` the active code region. Returns the non-sequential and
    /// sequential fetch waits of that region for the current execution state.
    #[inline(always)]
    pub fn set_active_region(&mut self, cpu: &mut Cpu, address: u32) -> (u8, u8) {
        self.last_prefetched_pc = 0;
        let region = (address >> 24) as u8;
        let rom_len = self.mem.rom_len() as u32;
        // A branch to 0xffxxxxxx can match the invalid-window sentinel,
        // but never selects a cartridge region or its wait table.
        if region == cpu.active_region && region != REGION_INVALID {
            Self::align_mask(cpu);
            if region < 8 || (address & (CART_MIRROR_SIZE - 1)) < rom_len {
                return self.fetch_waits(cpu);
            }
        }
        self.change_region(cpu, address, region, rom_len)
    }

    #[inline(never)]
    fn change_region(&mut self, cpu: &mut Cpu, address: u32, region: u8, rom_len: u32) -> (u8, u8) {
        if cpu.active_region == 0 {
            self.bios_prefetch = cpu.prefetch[1];
        }
        cpu.active_region = region;
        cpu.active_offset = 0;
        cpu.active_mask = match region {
            0 => BIOS_SIZE - 1,
            2 => EWRAM_SIZE - 1,
            3 => IWRAM_SIZE - 1,
            5 => PALETTE_SIZE - 1,
            6 if address & 0x1_0000 != 0 => {
                cpu.active_offset = 0x8000;
                0x7FFF
            }
            6 => 0xFFFF,
            7 => OAM_SIZE - 1,
            8..=13 => self.mem.rom_mask,
            _ => {
                cpu.active_region = REGION_INVALID;
                cpu.active_mask = 0;
                return (0, 0);
            }
        };
        if (8..=13).contains(&region) && (address & (CART_MIRROR_SIZE - 1)) >= rom_len {
            cpu.active_region = REGION_INVALID;
            cpu.active_mask = 0;
            return (0, 0);
        }
        cpu.active_mask &= if cpu.thumb() { !1 } else { !3 };
        self.fetch_waits(cpu)
    }

    fn align_mask(cpu: &mut Cpu) {
        if cpu.thumb() {
            cpu.active_mask |= 2;
        } else {
            cpu.active_mask &= !3;
        }
    }

    fn fetch_waits(&self, cpu: &Cpu) -> (u8, u8) {
        let region = cpu.active_region as usize;
        let wait = &self.mem.wait;
        if cpu.thumb() {
            (wait.nonseq16[region], wait.seq16[region])
        } else {
            (wait.nonseq32[region], wait.seq32[region])
        }
    }

    /// Non-sequential and sequential fetch waits of the code region for the
    /// current instruction width; an unmapped region has none.
    pub fn code_waits(&self, cpu: &Cpu) -> (i64, i64) {
        if cpu.active_region >= 16 {
            return (0, 0);
        }
        let (nonseq, seq) = self.fetch_waits(cpu);
        (i64::from(nonseq), i64::from(seq))
    }

    fn finish_load(&mut self, cpu: &Cpu, address: u32, wait: i64, cycles: &mut i64) {
        let wait = wait + 2;
        let wait = if address < BASE_CART {
            prefetch_stall(self, cpu, wait)
        } else {
            wait
        };
        *cycles += wait;
    }

    fn finish_store(&mut self, cpu: &Cpu, address: u32, wait: i64, cycles: &mut i64) {
        let wait = if address < BASE_CART {
            prefetch_stall(self, cpu, wait + 1)
        } else {
            wait + 1
        };
        *cycles += wait;
    }

    /// Read a word, rotated for unaligned addresses, charging `cycles`.
    #[inline(always)]
    pub fn load32(&mut self, cpu: &Cpu, address: u32, cycles: &mut i64) -> u32 {
        let (value, wait) = self.access32(cpu, address);
        self.finish_load(cpu, address, wait, cycles);
        value.rotate_right((address & 3) * 8)
    }

    /// Read a halfword (rotated when odd-aligned), charging `cycles`.
    #[inline(always)]
    pub fn load16(&mut self, cpu: &Cpu, address: u32, cycles: &mut i64) -> u32 {
        let (value, wait) = self.access16(cpu, address);
        self.finish_load(cpu, address, wait, cycles);
        value.rotate_right((address & 1) * 8)
    }

    /// Read a byte, charging `cycles`.
    #[inline(always)]
    pub fn load8(&mut self, cpu: &Cpu, address: u32, cycles: &mut i64) -> u32 {
        let (value, wait) = self.access8(cpu, address);
        self.finish_load(cpu, address, wait, cycles);
        value
    }

    /// Write a word, charging `cycles`.
    pub fn store32(&mut self, cpu: &mut Cpu, address: u32, value: u32, cycles: &mut i64) {
        let wait = self.write32(cpu, address, value);
        self.finish_store(cpu, address, wait, cycles);
    }

    /// Write a halfword, charging `cycles`.
    pub fn store16(&mut self, cpu: &mut Cpu, address: u32, value: u16, cycles: &mut i64) {
        let wait = self.write16(cpu, address, value);
        self.finish_store(cpu, address, wait, cycles);
    }

    /// Write a byte, charging `cycles`.
    pub fn store8(&mut self, cpu: &mut Cpu, address: u32, value: u8, cycles: &mut i64) {
        let wait = self.write8(cpu, address, value);
        self.finish_store(cpu, address, wait, cycles);
    }

    /// Non-sequential wait of a region for a 32-bit access (LDM/STM model).
    pub fn region_nonseq32(&self, region: u8) -> i64 {
        self.mem
            .wait
            .nonseq32
            .get(region as usize)
            .copied()
            .map_or(0, i64::from)
    }

    /// 32-bit read returning the region's wait alongside the value.
    #[inline(always)]
    fn access32(&mut self, cpu: &Cpu, address: u32) -> (u32, i64) {
        let wait = &self.mem.wait;
        match address >> 24 {
            2 => (
                read_u32(&self.mem.ewram, address & (EWRAM_SIZE - 4)),
                i64::from(wait.nonseq32[2]),
            ),
            3 => (read_u32(&self.mem.iwram, address & (IWRAM_SIZE - 4)), 0),
            8..=13 => {
                let region = (address >> 24) as usize;
                (self.read_cart(address, 4), i64::from(wait.nonseq32[region]))
            }
            _ => self.access32_other(cpu, address),
        }
    }

    #[inline(never)]
    fn access32_other(&mut self, cpu: &Cpu, address: u32) -> (u32, i64) {
        let wait = self.mem.wait;
        match address >> 24 {
            0 if address < BIOS_SIZE => {
                let value = if cpu.active_region == 0 {
                    read_u32(&self.mem.bios, address & !3)
                } else {
                    self.bios_prefetch
                };
                (value, 0)
            }
            4 => {
                let value = io::read32(self, cpu, address);
                #[cfg(feature = "registers")]
                observe_io(address, value.to_le_bytes(), crate::registers::read);
                (value, 0)
            }
            5 => (
                read_u32(&self.mem.palette, address & (PALETTE_SIZE - 4)),
                i64::from(wait.nonseq32[5]),
            ),
            6 => {
                let (value, stall) = self.read_vram32(address, cpu);
                (value, 1 + stall)
            }
            7 => (read_u32(&self.mem.oam, address & (OAM_SIZE - 4)), 0),
            14..=15 => {
                let value = self.load8(cpu, address, &mut 0);
                (
                    value | value << 8 | value << 16,
                    i64::from(wait.nonseq16[address as usize >> 24]),
                )
            }
            _ => (io::load_bad(self, cpu), 0),
        }
    }

    /// 32-bit read without cycle accounting (DMA, FIFO).
    pub fn read32(&mut self, cpu: &Cpu, address: u32) -> u32 {
        self.access32(cpu, address)
            .0
            .rotate_right((address & 3) * 8)
    }

    fn read_vram32(&mut self, address: u32, cpu: &Cpu) -> (u32, i64) {
        let offset = address & 0x1_FFFF;
        let dispcnt = self.reg(io::DISPCNT);
        let value = if offset >= VRAM_SIZE {
            if offset & (VRAM_SIZE | 0x1_4000) == VRAM_SIZE && dispcnt & 7 >= 3 {
                0
            } else {
                read_u32(&self.mem.vram, offset & 0x1_7FFC)
            }
        } else {
            read_u32(&self.mem.vram, offset & 0x1_FFFC)
        };
        let limit = if dispcnt & 7 >= 3 { 0x1_4000 } else { 0x1_0000 };
        let stall = if self.video.should_stall && offset < limit {
            vram_stall(self, 1)
        } else {
            0
        };
        let _ = cpu;
        (value, stall)
    }

    /// Cartridge read of `size` bytes; beyond the image the bus shows the
    /// address (shifted right one bit) like the oracle's open bus.
    fn read_cart(&self, address: u32, size: u32) -> u32 {
        let mirror = address & (CART_MIRROR_SIZE - 1);
        let rom = &self.mem.rom;
        if mirror < self.mem.rom_len() as u32 {
            let at = mirror & !(size - 1);
            match size {
                4 => read_u32(rom, at),
                2 => u32::from(read_u16(rom, at)),
                _ => u32::from(rom[at as usize]),
            }
        } else {
            let half = (address & !(size - 1)) >> 1;
            match size {
                4 => (half & 0xFFFF) | (half.wrapping_add(1) & 0xFFFF) << 16,
                2 => match mirror & !1 {
                    PRINT_PROTECT => u32::from(self.mem.print_protect),
                    offset @ PRINT_CONTROL..=PRINT_PUT => {
                        u32::from(self.mem.print_control[((offset - PRINT_CONTROL) / 2) as usize])
                    }
                    _ => half & 0xFFFF,
                },
                _ => half >> ((address & 1) * 8) & 0xFF,
            }
        }
    }

    /// Inline the two work RAM paths in the halfword transfer decoder.
    #[inline(always)]
    fn access16(&mut self, cpu: &Cpu, address: u32) -> (u32, i64) {
        match address >> 24 {
            2 => (
                u32::from(read_u16(&self.mem.ewram, address & (EWRAM_SIZE - 2))),
                i64::from(self.mem.wait.nonseq16[2]),
            ),
            3 => (
                u32::from(read_u16(&self.mem.iwram, address & (IWRAM_SIZE - 2))),
                0,
            ),
            _ => self.access16_other(cpu, address),
        }
    }

    #[inline(never)]
    fn access16_other(&mut self, cpu: &Cpu, address: u32) -> (u32, i64) {
        let wait = self.mem.wait;
        match address >> 24 {
            0 if address < BIOS_SIZE => {
                let value = if cpu.active_region == 0 {
                    read_u16(&self.mem.bios, address & !1)
                } else {
                    (self.bios_prefetch >> ((address & 2) * 8)) as u16
                };
                (u32::from(value), 0)
            }
            4 => {
                let value = io::read(self, cpu, address & !1);
                #[cfg(feature = "registers")]
                observe_io(address, value.to_le_bytes(), crate::registers::read);
                (u32::from(value), 0)
            }
            5 => (
                u32::from(read_u16(&self.mem.palette, address & (PALETTE_SIZE - 2))),
                0,
            ),
            6 => {
                let value = self.read_vram16(address);
                let dispcnt = self.reg(io::DISPCNT);
                let limit = if dispcnt & 7 >= 3 { 0x1_4000 } else { 0x1_0000 };
                let stall = if self.video.should_stall && address & 0x1_FFFF < limit {
                    vram_stall(self, 0)
                } else {
                    0
                };
                (u32::from(value), stall)
            }
            7 => (
                u32::from(read_u16(&self.mem.oam, address & (OAM_SIZE - 2))),
                0,
            ),
            8..=13 => {
                let region = (address >> 24) as usize;
                if self.mem.eeprom_port(address)
                    && let Some(bit) = self.mem.save.read_serial(self.sys_time(cpu))
                {
                    return (u32::from(bit), i64::from(wait.nonseq16[region]));
                }
                if let Some(rtc) = &self.mem.rtc
                    && let Some(value) = rtc.read(address & (CART_MIRROR_SIZE - 2))
                {
                    return (u32::from(value), i64::from(wait.nonseq16[region]));
                }
                (self.read_cart(address, 2), i64::from(wait.nonseq16[region]))
            }
            14..=15 => {
                let value = self.load8(cpu, address, &mut 0) as u16;
                (
                    u32::from(value),
                    i64::from(wait.nonseq16[address as usize >> 24]),
                )
            }
            _ => {
                let value = io::load_bad(self, cpu) >> ((address & 2) * 8);
                (value & 0xFFFF, 0)
            }
        }
    }

    /// 16-bit read without cycle accounting.
    pub fn read16(&mut self, cpu: &Cpu, address: u32) -> u16 {
        let (value, _) = self.access16(cpu, address);
        (value >> ((address & 1) * 8)) as u16
    }

    fn read_vram16(&self, address: u32) -> u16 {
        let offset = address & 0x1_FFFF;
        if offset >= VRAM_SIZE {
            if offset & (VRAM_SIZE | 0x1_4000) == VRAM_SIZE && self.reg(io::DISPCNT) & 7 >= 3 {
                0
            } else {
                read_u16(&self.mem.vram, offset & 0x1_7FFE)
            }
        } else {
            read_u16(&self.mem.vram, offset & 0x1_FFFE)
        }
    }

    /// 8-bit read returning the region's wait alongside the value.
    #[inline(always)]
    fn access8(&mut self, cpu: &Cpu, address: u32) -> (u32, i64) {
        let wait = &self.mem.wait;
        match address >> 24 {
            2 => (
                u32::from(self.mem.ewram[(address & (EWRAM_SIZE - 1)) as usize]),
                i64::from(wait.nonseq16[2]),
            ),
            3 => (
                u32::from(self.mem.iwram[(address & (IWRAM_SIZE - 1)) as usize]),
                0,
            ),
            8..=13 => {
                let region = (address >> 24) as usize;
                (self.read_cart(address, 1), i64::from(wait.nonseq16[region]))
            }
            _ => self.access8_other(cpu, address),
        }
    }

    #[inline(never)]
    fn access8_other(&mut self, cpu: &Cpu, address: u32) -> (u32, i64) {
        let wait = self.mem.wait;
        match address >> 24 {
            0 if address < BIOS_SIZE => {
                let value = if cpu.active_region == 0 {
                    u32::from(self.mem.bios[address as usize])
                } else {
                    self.bios_prefetch >> ((address & 3) * 8) & 0xFF
                };
                (value, 0)
            }
            4 => {
                let value = (io::read(self, cpu, address & 0xFFFE) >> ((address & 1) * 8)) as u8;
                #[cfg(feature = "registers")]
                observe_io(address, value.to_le_bytes(), crate::registers::read);
                (u32::from(value), 0)
            }
            5 => (
                u32::from(self.mem.palette[(address & (PALETTE_SIZE - 1)) as usize]),
                0,
            ),
            6 => {
                let offset = address & 0x1_FFFF;
                let index = if offset >= VRAM_SIZE {
                    offset & 0x1_7FFF
                } else {
                    offset
                } as usize;
                let stall = if self.video.should_stall {
                    vram_stall(self, 0)
                } else {
                    0
                };
                (u32::from(self.mem.vram[index]), stall)
            }
            7 => (
                u32::from(self.mem.oam[(address & (OAM_SIZE - 1)) as usize]),
                0,
            ),
            14..=15 => (
                u32::from(self.mem.save.read(address, self.sys_time(cpu))),
                i64::from(wait.nonseq16[address as usize >> 24]),
            ),
            _ => (io::load_bad(self, cpu) >> ((address & 3) * 8) & 0xFF, 0),
        }
    }

    /// 8-bit read without cycle accounting.
    pub fn read8(&mut self, cpu: &Cpu, address: u32) -> u8 {
        self.access8(cpu, address).0 as u8
    }

    /// Copy an aligned DMA or firmware span and return the transferred data.
    /// Mirror crossings, out-of-image reads and EEPROM need the ordinary bus path.
    pub(super) fn copy_to_video(&mut self, source: u32, dest: u32, bytes: u32) -> Option<&[u8]> {
        if source >> 24 == 6 && dest >> 24 == 6 {
            // Mask first: mirrors can alias. Overlapping DMA must read back
            // earlier writes in bus order, not behave like memmove.
            let span = |address: u32| {
                let start = (address & 0x1_ffff) as usize;
                start..start + bytes as usize
            };
            let [data, target] = self
                .mem
                .vram
                .get_disjoint_mut([span(source), span(dest)])
                .ok()?;
            self.video.renderer.store(target, 0, data);
            return Some(data);
        }
        let (memory, offset) = match source >> 24 {
            2 => (&self.mem.ewram, source & (EWRAM_SIZE - 1)),
            3 => (&self.mem.iwram, source & (IWRAM_SIZE - 1)),
            8..=12 if (source + bytes - 1) >> 24 == source >> 24 => {
                let offset = source & (CART_MIRROR_SIZE - 1);
                // Halfword loads can see GPIO instead of the underlying ROM.
                if offset < 0xca && offset + bytes > 0xc4 && self.mem.rtc.is_some() {
                    return None;
                }
                (&self.mem.rom, offset)
            }
            _ => return None,
        };
        let data = memory.get(offset as usize..(offset + bytes) as usize)?;
        let (target, offset) = match dest >> 24 {
            5 => (&mut self.mem.palette, dest & (PALETTE_SIZE - 1)),
            6 => (&mut self.mem.vram, dest & 0x1_FFFF),
            7 => (&mut self.mem.oam, dest & (OAM_SIZE - 1)),
            _ => return None,
        };
        let span = target.get_mut(offset as usize..(offset + bytes) as usize)?;
        self.video.renderer.store(span, 0, data);
        Some(data)
    }

    /// 32-bit write without cycle accounting; returns the region's wait.
    pub fn write32(&mut self, cpu: &mut Cpu, address: u32, value: u32) -> i64 {
        let wait = self.mem.wait;
        match address >> 24 {
            2 => {
                write_u32(&mut self.mem.ewram, address & (EWRAM_SIZE - 4), value);
                i64::from(wait.nonseq32[2])
            }
            3 => {
                write_u32(&mut self.mem.iwram, address & (IWRAM_SIZE - 4), value);
                0
            }
            4 => {
                #[cfg(feature = "registers")]
                observe_io(address, value.to_le_bytes(), crate::registers::write);
                io::write32(self, cpu, address, value);
                0
            }
            5 => {
                self.video.renderer.store(
                    &mut self.mem.palette,
                    (address & (PALETTE_SIZE - 4)) as usize,
                    &value.to_le_bytes(),
                );
                i64::from(wait.nonseq32[5])
            }
            6 => {
                self.write_vram32(address, value);
                1 + self.vram_write_stall(address)
            }
            7 => {
                self.video.renderer.store(
                    &mut self.mem.oam,
                    (address & (OAM_SIZE - 4)) as usize,
                    &value.to_le_bytes(),
                );
                0
            }
            8..=13 => i64::from(wait.nonseq32[address as usize >> 24]),
            14..=15 => {
                for i in 0..4 {
                    let byte = (value >> (i * 8)) as u8;
                    let at = (address & !3) + i;
                    self.mem.save.write(at, byte, self.sys_time(cpu));
                }
                i64::from(wait.nonseq16[address as usize >> 24])
            }
            _ => 0,
        }
    }

    fn is_bg_vram(&self, address: u32) -> bool {
        let dispcnt = self.reg(io::DISPCNT);
        let limit = if dispcnt & 7 >= 3 { 0x1_4000 } else { 0x1_0000 };
        address & 0x1_FFFF < limit
    }

    fn vram_write_stall(&self, address: u32) -> i64 {
        if self.video.should_stall && self.is_bg_vram(address) {
            vram_stall(self, 1)
        } else {
            0
        }
    }

    fn write_vram32(&mut self, address: u32, value: u32) {
        let offset = address & 0x1_FFFF;
        let dispcnt = self.reg(io::DISPCNT);
        if offset >= VRAM_SIZE {
            if offset & (VRAM_SIZE | 0x1_4000) == VRAM_SIZE && dispcnt & 7 >= 3 {
                return;
            }
            self.video.renderer.store(
                &mut self.mem.vram,
                (offset & 0x1_7FFC) as usize,
                &value.to_le_bytes(),
            );
        } else {
            self.video.renderer.store(
                &mut self.mem.vram,
                (offset & 0x1_FFFC) as usize,
                &value.to_le_bytes(),
            );
        }
    }

    fn write_vram16(&mut self, address: u32, value: u16) {
        let offset = address & 0x1_FFFE;
        let dispcnt = self.reg(io::DISPCNT);
        if offset >= VRAM_SIZE {
            if offset & (VRAM_SIZE | 0x1_4000) == VRAM_SIZE && dispcnt & 7 >= 3 {
                return;
            }
            self.video.renderer.store(
                &mut self.mem.vram,
                (offset & 0x1_7FFE) as usize,
                &value.to_le_bytes(),
            );
        } else {
            self.video.renderer.store(
                &mut self.mem.vram,
                (offset & 0x1_FFFE) as usize,
                &value.to_le_bytes(),
            );
        }
    }

    /// 16-bit write without cycle accounting; returns the region's wait.
    pub fn write16(&mut self, cpu: &mut Cpu, address: u32, value: u16) -> i64 {
        let wait = self.mem.wait;
        match address >> 24 {
            2 => {
                write_u16(&mut self.mem.ewram, address & (EWRAM_SIZE - 2), value);
                i64::from(wait.nonseq16[2])
            }
            3 => {
                write_u16(&mut self.mem.iwram, address & (IWRAM_SIZE - 2), value);
                0
            }
            4 => {
                #[cfg(feature = "registers")]
                observe_io(address, value.to_le_bytes(), crate::registers::write);
                io::write(self, cpu, address & !1, value);
                0
            }
            5 => {
                self.video.renderer.store(
                    &mut self.mem.palette,
                    (address & (PALETTE_SIZE - 2)) as usize,
                    &value.to_le_bytes(),
                );
                0
            }
            6 => {
                self.write_vram16(address, value);
                self.vram_write_stall(address)
            }
            7 => {
                self.video.renderer.store(
                    &mut self.mem.oam,
                    (address & (OAM_SIZE - 2)) as usize,
                    &value.to_le_bytes(),
                );
                0
            }
            8..=9 => {
                let offset = address & (CART_MIRROR_SIZE - 2);
                match offset {
                    0xc4..=0xc8 => {
                        let now = self.sys_time(cpu);
                        if let Some(rtc) = &mut self.mem.rtc {
                            rtc.write(offset, value, now);
                        }
                    }
                    PRINT_PROTECT => self.mem.print_protect = value,
                    PRINT_CONTROL..=PRINT_PUT if self.mem.print_protect == PRINT_UNLOCK => {
                        self.mem.print_control[((offset - PRINT_CONTROL) / 2) as usize] = value;
                    }
                    _ => {}
                }
                0
            }
            14..=15 => {
                self.mem
                    .save
                    .write(address, value as u8, self.sys_time(cpu));
                i64::from(wait.nonseq16[address as usize >> 24])
            }
            _ => 0,
        }
    }

    /// 8-bit write without cycle accounting; returns the region's wait.
    pub fn write8(&mut self, cpu: &mut Cpu, address: u32, value: u8) -> i64 {
        match address >> 24 {
            2 => {
                self.mem.ewram[(address & (EWRAM_SIZE - 1)) as usize] = value;
                i64::from(self.mem.wait.nonseq16[2])
            }
            3 => {
                self.mem.iwram[(address & (IWRAM_SIZE - 1)) as usize] = value;
                0
            }
            4 => {
                #[cfg(feature = "registers")]
                observe_io(address, value.to_le_bytes(), crate::registers::write);
                io::write8(self, cpu, address - 0x0400_0000, value);
                0
            }
            5 => {
                self.video.renderer.store(
                    &mut self.mem.palette,
                    (address & (PALETTE_SIZE - 1)) as usize,
                    &[value],
                );
                0
            }
            6 => {
                // BG VRAM drives both byte lanes on a byte store. OBJ VRAM
                // ignores byte stores entirely.
                if !self.is_bg_vram(address) {
                    return 0;
                }
                self.write_vram16(address, u16::from_le_bytes([value; 2]));
                self.vram_write_stall(address)
            }
            7 => {
                self.video.renderer.store(
                    &mut self.mem.oam,
                    (address & (OAM_SIZE - 1)) as usize,
                    &[value],
                );
                0
            }
            14..=15 => {
                self.mem.save.write(address, value, self.sys_time(cpu));
                i64::from(self.mem.wait.nonseq16[address as usize >> 24])
            }
            _ => 0,
        }
    }
}

#[cfg(all(test, feature = "registers"))]
mod register_tests {
    use super::*;
    use crate::gba::Gba;
    use crate::registers::capture;

    const IO: u32 = 0x0400_0000;

    #[test]
    fn byte_access_omits_the_other_lane_and_internal_merge() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        let high = IO + io::SOUNDCNT_HI + 1;
        sys.set_reg(io::SOUNDCNT_HI, 5);
        let (_, rows) = capture(|| {
            sys.store8(&mut cpu, high, 0xAB, &mut 0);
            assert_eq!(sys.load8(&cpu, high, &mut 0), 0x23);
        });
        assert_eq!(rows.len(), 1);
        let row = &rows[&high];
        assert_eq!(row.writes.count, 1);
        assert_eq!(row.writes.seen_one, 0xAB);
        assert_eq!(row.reads.count, 1);
        assert_eq!(row.reads.seen_one, 0x23);
    }

    #[test]
    fn wide_access_observes_aligned_lanes_before_rotation_and_write_masks() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        let base = IO + io::IE;
        sys.set_reg(io::IF, 0xFFFF);
        let (_, rows) = capture(|| {
            sys.store32(&mut cpu, base + 3, 0xABCD_1234, &mut 0);
            assert_eq!(sys.load32(&cpu, base + 1, &mut 0), 0x3454_3212);
            sys.store16(&mut cpu, base + 1, 0x5678, &mut 0);
            assert_eq!(sys.load16(&cpu, base + 1, &mut 0), 0x7800_0056);
        });
        assert_eq!(rows.len(), 4);
        for (offset, count, written, read) in [
            (0, 2, 0x34 | 0x78, 0x34 | 0x78),
            (1, 2, 0x12 | 0x56, 0x12 | 0x56),
            (2, 1, 0xCD, 0x32),
            (3, 1, 0xAB, 0x54),
        ] {
            let row = &rows[&(base + offset)];
            assert_eq!(row.writes.count, count);
            assert_eq!(row.writes.seen_one, written);
            assert_eq!(row.reads.count, count);
            assert_eq!(row.reads.seen_one, read);
        }
    }

    #[test]
    fn only_data_accesses_inside_the_physical_window_count() {
        let mut sys = System::new(vec![]);
        let mut cpu = Cpu::new();
        let end = IO + io::SIZE_IO;
        let (_, rows) = capture(|| {
            sys.set_active_region(&mut cpu, IO);
            sys.fetch(&cpu, IO);
            sys.set_reg(io::DISPSTAT, 8);
            assert_eq!(io::read(&mut sys, &cpu, io::DISPSTAT), 8);
            sys.read32(&cpu, end);
            sys.write16(&mut cpu, end, 0);
            sys.write8(&mut cpu, end - 1, 0xA5);
        });
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[&(end - 1)].writes.seen_zero, 0x5A);
    }

    #[test]
    fn dma_reports_source_and_fifo_lanes_but_not_control_updates() {
        let mut gba = Gba::new(vec![0; 512]);
        gba.cpu.cycles = 0;
        let src = IO + io::KEYINPUT;
        let dest = IO + io::FIFO_A_LO;
        let dma = IO + io::DMA0SAD_LO;
        gba.sys.write32(&mut gba.cpu, dma, src);
        gba.sys.write32(&mut gba.cpu, dma + 4, dest);
        gba.sys.write32(&mut gba.cpu, dma + 8, 0x8400_0001);
        let (_, rows) = capture(|| {
            gba.sys.timeline.advance(3);
            gba.fire_due();
            gba.sys.timeline.advance(4);
            gba.fire_due();
        });
        assert_eq!(gba.sys.dma.active, None);
        assert_eq!(rows.len(), 8);
        for (offset, byte) in [0xFF, 3, 0, 0].into_iter().enumerate() {
            let read = &rows[&(src + offset as u32)].reads;
            let write = &rows[&(dest + offset as u32)].writes;
            assert_eq!((read.count, read.seen_one), (1, byte));
            assert_eq!((write.count, write.seen_one), (1, byte));
        }
    }
}
