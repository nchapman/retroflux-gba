//! The firmware's data services: decompression, unpacking and unfiltering.
//!
//! Each service walks its source through the bus, so the waits and the side
//! effects of its accesses are the routine's own, and leaves r0 and r1 past
//! what it consumed. Only LZ77 is charged for its accesses, on top of the
//! routine's fixed overheads; the others cost the call alone
//! (`docs/ORACLE.md`). The formats are the documented BIOS ones.

use crate::arm::Cpu;
use crate::gba::{System, bus::ServiceBus as Bus};

/// A byte stream leaving a service, written a byte at a time or assembled
/// into halfwords for the VRAM variants.
struct Bytes {
    dest: u32,
    halfwords: bool,
    /// The low byte of the halfword being assembled.
    low: u8,
}

impl Bytes {
    fn new(dest: u32, halfwords: bool) -> Self {
        Self {
            dest,
            halfwords,
            low: 0,
        }
    }

    /// Append one byte.
    fn push(&mut self, bus: &mut Bus, byte: u8) {
        if self.halfwords {
            if self.dest & 1 == 0 {
                self.low = byte;
            } else {
                bus.store16(self.dest - 1, u16::from(self.low) | u16::from(byte) << 8);
            }
        } else {
            bus.store8(self.dest, byte);
        }
        self.dest = self.dest.wrapping_add(1);
    }

    /// Zero-fill to the next word; the count is the header's padding to
    /// four bytes.
    fn pad(&mut self, bus: &mut Bus, mut padding: i32) {
        if self.halfwords {
            if self.dest & 1 != 0 {
                padding -= 1;
                self.dest = self.dest.wrapping_add(1);
            }
            while padding > 0 {
                bus.store16(self.dest, 0);
                self.dest = self.dest.wrapping_add(2);
                padding -= 2;
            }
        } else {
            while padding > 0 {
                bus.store8(self.dest, 0);
                self.dest = self.dest.wrapping_add(1);
                padding -= 1;
            }
        }
    }
}

/// LZ77UnCompWram (`halfwords` clear) or LZ77UnCompVram: decompress r0 to
/// r1. Returns the routine's cycle count for the stall.
pub(crate) fn lz77(cpu: &mut Cpu, sys: &mut System, halfwords: bool) -> i32 {
    let (mut source, dest) = (cpu.r[0], cpu.r[1]);
    let mut bus = Bus::timed(cpu, sys);
    bus.cycles = 20;
    let mut remaining = (bus.load32(source) >> 8) & 0xFF_FFFF;
    source = source.wrapping_add(4);
    let mut out = Bytes::new(dest, halfwords);
    let (mut flags, mut blocks_left) = (0u8, 0u32);
    while remaining > 0 {
        bus.cycles += 14;
        if blocks_left == 0 {
            flags = bus.load8(source);
            source = source.wrapping_add(1);
            blocks_left = 8;
            continue;
        }
        bus.cycles += 18;
        if flags & 0x80 != 0 {
            let code =
                u32::from(bus.load8(source.wrapping_add(1))) | u32::from(bus.load8(source)) << 8;
            source = source.wrapping_add(2);
            // A back-reference may run past the declared size; the routine
            // keeps copying without counting those bytes.
            let from = out.dest.wrapping_sub((code & 0x0FFF) + 1);
            for i in 0..(code >> 12) + 3 {
                bus.cycles += 10;
                remaining = remaining.saturating_sub(1);
                let at = from.wrapping_add(i);
                let byte = if halfwords {
                    bus.cycles += 4;
                    (bus.load16(at & !1) >> ((at & 1) * 8)) as u8
                } else {
                    bus.load8(at)
                };
                out.push(&mut bus, byte);
            }
        } else {
            let byte = bus.load8(source);
            out.push(&mut bus, byte);
            source = source.wrapping_add(1);
            remaining -= 1;
        }
        flags <<= 1;
        blocks_left -= 1;
    }
    let cycles = bus.cycles as i32;
    cpu.r[0] = source;
    cpu.r[1] = out.dest;
    cpu.r[3] = 0;
    cycles
}

/// HuffUnPack: decompress the tree and bit stream at r0 into words of
/// 2, 4 or 8-bit symbols at r1. A symbol size that does not divide a word
/// is left undecoded, as the reference does.
pub(crate) fn huffman(cpu: &mut Cpu, sys: &mut System) {
    let (mut source, mut dest) = (cpu.r[0] & !3, cpu.r[1]);
    let mut bus = Bus::new(cpu, sys);
    let header = bus.load32(source);
    let mut remaining = (header >> 8).next_multiple_of(4);
    let bits = match header & 0xF {
        0 => 8,
        bits @ (2 | 4 | 8) => bits,
        _ => return,
    };
    // Tree offsets include the size byte at offset 0. The root is at 1;
    // each node indexes a later pair relative to its own aligned pair.
    let tree = source.wrapping_add(4);
    let size = (u32::from(bus.load8(tree)) + 1) * 2;
    source = tree.wrapping_add(size);
    let mut at = 1;
    let (mut word, mut seen) = (0u32, 0u32);
    while remaining > 0 {
        let stream = bus.load32(source);
        source = source.wrapping_add(4);
        for shift in (0..32).rev() {
            let right = (stream >> shift) & 1;
            let node = bus.load8(tree.wrapping_add(at));
            at = (at & !1) + u32::from(node & 0x3F) * 2 + 2 + right;
            if at >= size {
                return;
            }
            if node & (0x80 >> right) == 0 {
                continue;
            }
            let symbol = u32::from(bus.load8(tree.wrapping_add(at)));
            at = 1;
            word |= (symbol & ((1 << bits) - 1)) << seen;
            seen += bits;
            if seen == 32 {
                bus.store32(dest, word);
                dest = dest.wrapping_add(4);
                remaining -= 4;
                if remaining == 0 {
                    break;
                }
                word = 0;
                seen = 0;
            }
        }
    }
    cpu.r[0] = source;
    cpu.r[1] = dest;
}

/// RLUnCompWram or RLUnCompVram: run-length decode r0 into r1, padded with
/// zeros to a word boundary.
pub(crate) fn run_length(cpu: &mut Cpu, sys: &mut System, halfwords: bool) {
    let (mut source, dest) = (cpu.r[0], cpu.r[1]);
    let mut bus = Bus::new(cpu, sys);
    let mut remaining = (bus.load32(source & !3) >> 8) & 0xFF_FFFF;
    let padding = (remaining.wrapping_neg() & 3) as i32;
    source = source.wrapping_add(4);
    let mut out = Bytes::new(dest, halfwords);
    while remaining > 0 {
        let header = bus.load8(source);
        source = source.wrapping_add(1);
        let (mut count, value) = if header & 0x80 != 0 {
            (i32::from(header & 0x7F) + 3, Some(bus.load8(source)))
        } else {
            (i32::from(header) + 1, None)
        };
        if value.is_some() {
            source = source.wrapping_add(1);
        }
        while count > 0 && remaining > 0 {
            count -= 1;
            remaining -= 1;
            let byte = match value {
                Some(byte) => byte,
                None => {
                    let byte = bus.load8(source);
                    source = source.wrapping_add(1);
                    byte
                }
            };
            out.push(&mut bus, byte);
        }
    }
    out.pad(&mut bus, padding);
    cpu.r[0] = source;
    cpu.r[1] = out.dest;
}

/// The Diff unfilters: accumulate byte or halfword deltas. The halfword
/// services finish the last pair even for an odd declared byte count.
pub(crate) fn unfilter(cpu: &mut Cpu, sys: &mut System, wide_in: bool, wide_out: bool) {
    let (mut source, mut dest) = (cpu.r[0] & !3, cpu.r[1]);
    let mut bus = Bus::new(cpu, sys);
    let length = bus.load32(source) >> 8;
    source = source.wrapping_add(4);
    if wide_in {
        let mut sample = 0u16;
        for _ in 0..length.div_ceil(2) {
            sample = sample.wrapping_add(bus.load16(source));
            bus.store16(dest, sample);
            source = source.wrapping_add(2);
            dest = dest.wrapping_add(2);
        }
    } else {
        let mut sample = 0u8;
        let step = if wide_out { 2 } else { 1 };
        for _ in 0..length.div_ceil(step) {
            sample = sample.wrapping_add(bus.load8(source));
            if wide_out {
                let low = sample;
                sample = sample.wrapping_add(bus.load8(source.wrapping_add(1)));
                bus.store16(dest, u16::from_le_bytes([low, sample]));
            } else {
                bus.store8(dest, sample);
            }
            source = source.wrapping_add(step);
            dest = dest.wrapping_add(step);
        }
    }
    cpu.r[0] = source;
    cpu.r[1] = dest;
}

/// BitUnPack: expand the pixels at r0 from `width` bits to a wider field
/// and store them as words at r1. r2 points at the field descriptor: the
/// source length in bytes, both widths, and the value to add to nonzero
/// pixels (or to every pixel when its top bit is set).
pub(crate) fn bit_unpack(cpu: &mut Cpu, sys: &mut System) {
    let (mut source, mut dest) = (cpu.r[0], cpu.r[1]);
    let descriptor = cpu.r[2];
    let mut bus = Bus::new(cpu, sys);
    let mut length = u32::from(bus.load16(descriptor));
    let (width, target) = (
        bus.load8(descriptor.wrapping_add(2)),
        bus.load8(descriptor.wrapping_add(3)),
    );
    if !matches!(width, 1 | 2 | 4 | 8) || !matches!(target, 1 | 2 | 4 | 8 | 16 | 32) {
        return;
    }
    let bias = bus.load32(descriptor.wrapping_add(4));
    let (mut input, mut left, mut word, mut filled) = (0u32, 0u32, 0u32, 0u32);
    while length > 0 || left > 0 {
        if left == 0 {
            input = u32::from(bus.load8(source));
            source = source.wrapping_add(1);
            length -= 1;
            left = 8;
        }
        let pixel = input & ((1 << width) - 1);
        input >>= width;
        let pixel = if pixel != 0 || bias & 0x8000_0000 != 0 {
            pixel.wrapping_add(bias & 0x7FFF_FFFF)
        } else {
            pixel
        };
        left -= u32::from(width);
        word |= pixel << filled;
        filled += u32::from(target);
        if filled == 32 {
            bus.store32(dest, word);
            dest = dest.wrapping_add(4);
            word = 0;
            filled = 0;
        }
    }
    cpu.r[0] = source;
    cpu.r[1] = dest;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(mut rom: Vec<u8>) -> (Cpu, System) {
        rom.resize(rom.len().next_power_of_two(), 0);
        let mut gba = crate::gba::Gba::new(rom);
        gba.reset();
        gba.cpu.r[0] = 0x0800_0000;
        gba.cpu.r[1] = 0x0200_0000;
        (gba.cpu, gba.sys)
    }

    #[test]
    fn lz77_charges_complete_memory_accesses() {
        let (mut cpu, mut sys) = data(vec![0x10, 1, 0, 0, 0, b'x']);
        // Header, flag and literal from ROM; one byte stored to EWRAM.
        let overhead = 20 + 14 + 14 + 18;
        assert_eq!(lz77(&mut cpu, &mut sys, false), overhead + 9 + 6 + 6 + 3);
    }

    #[test]
    fn lz77_decodes_literals_and_back_references() {
        // Nine bytes out: the literals "abcd", a reference four back for
        // four bytes ("abcd"), then the literal "x". Flag bits mark
        // compressed blocks, most significant first.
        let rom = vec![
            0x10, 9, 0, 0, 0x08, b'a', b'b', b'c', b'd', 0x10, 0x03, b'x',
        ];
        let (mut cpu, mut sys) = data(rom);
        let stall = lz77(&mut cpu, &mut sys, false);
        let got = &sys.mem.ewram[..9];
        assert_eq!(got, b"abcdabcdx");
        assert_eq!(cpu.r[0], 0x0800_000C);
        assert_eq!(cpu.r[1], 0x0200_0009);
        assert_eq!(cpu.r[3], 0);
        // Default ROM word/byte loads take 9/6 cycles. EWRAM byte
        // loads and stores take 4 and 3 cycles respectively.
        let literal = 14 + 18 + 6 + 3;
        let copied = 14 + 18 + 2 * 6 + 4 * (10 + 4 + 3);
        let expected = 20 + 9 + 14 + 6 + 5 * literal + copied;
        assert_eq!(i64::from(stall), expected);
    }

    #[test]
    fn bit_unpack_accepts_full_byte_pixels() {
        let (mut cpu, mut sys) = data(vec![0, 255, 0, 0, 2, 0, 8, 16, 0, 1, 0, 128]);
        cpu.r[2] = cpu.r[0] + 4;
        bit_unpack(&mut cpu, &mut sys);
        assert_eq!(&sys.mem.ewram[..4], &[0, 1, 255, 1]);
    }

    #[test]
    fn run_length_pads_longer_than_one_word() {
        let (mut cpu, mut sys) = data(vec![0x30, 6, 0, 0, 0x83, 9]);
        sys.mem.ewram[..8].fill(1);
        run_length(&mut cpu, &mut sys, true);
        assert_eq!(&sys.mem.ewram[..8], &[9, 9, 9, 9, 9, 9, 0, 0]);
        assert_eq!(cpu.r[1], 0x0200_0008);
    }

    #[test]
    fn huffman_consumes_one_bit_per_branch() {
        let (mut cpu, mut sys) = data(vec![
            0x28, 4, 0, 0, 3, 0x80, b'A', 0xc0, b'B', b'C', 0, 0, 0, 0, 0, 0x58,
        ]);
        huffman(&mut cpu, &mut sys);
        assert_eq!(&sys.mem.ewram[..4], b"ABCA");
        assert_eq!(cpu.r[0], 0x0800_0010);
    }

    #[test]
    fn huffman_finishes_the_last_word() {
        let (mut cpu, mut sys) = data(vec![0x28, 3, 0, 0, 1, 0xc0, 1, 2, 0, 0, 0, 0x50]);
        huffman(&mut cpu, &mut sys);
        assert_eq!(&sys.mem.ewram[..4], &[1, 2, 1, 2]);
        assert_eq!(cpu.r[1], 0x0200_0004);
    }

    #[test]
    fn huffman_rejects_branches_outside_tree() {
        let (mut cpu, mut sys) = data(vec![0x28, 4, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        huffman(&mut cpu, &mut sys);
        assert_eq!(cpu.r[1], 0x0200_0000);
    }

    #[test]
    fn odd_delta_length_finishes_the_last_halfword() {
        let (mut cpu, mut sys) = data(vec![0x82, 3, 0, 0, 1, 2, 3, 4]);
        unfilter(&mut cpu, &mut sys, true, true);
        assert_eq!(&sys.mem.ewram[..4], &[1, 2, 4, 6]);
        assert_eq!(cpu.r[1], 0x0200_0004);
        let (mut cpu, mut sys) = data(vec![0x81, 3, 0, 0, 1, 2, 3, 4]);
        unfilter(&mut cpu, &mut sys, false, true);
        assert_eq!(&sys.mem.ewram[..4], &[1, 3, 6, 10]);
        assert_eq!(cpu.r[1], 0x0200_0004);
    }

    #[test]
    fn delta_pairs_are_independent_of_destination_alignment() {
        let (mut cpu, mut sys) = data(vec![0x81, 4, 0, 0, 1, 2, 3, 4]);
        cpu.r[1] += 1;
        unfilter(&mut cpu, &mut sys, false, true);
        assert_eq!(&sys.mem.ewram[..4], &[1, 3, 6, 10]);
        assert_eq!(cpu.r[1], 0x0200_0005);
    }

    #[test]
    fn output_pointer_wraps_at_address_limit() {
        let (mut cpu, mut sys) = data(vec![0x81, 2, 0, 0, 1, 2]);
        cpu.r[1] = u32::MAX;
        unfilter(&mut cpu, &mut sys, false, false);
        assert_eq!(cpu.r[1], 1);
    }
}
