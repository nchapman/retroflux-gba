//! Accelerate CpuSet and CpuFastSet loops in bios.S.
//! Enter immediately after a taken BLT, when the pipeline has just refilled.
use crate::arm::{Cpu, PC, ops::subtraction_flags};
use crate::gba::System;

#[inline(never)]
pub(crate) fn repeat_video_copy(cpu: &mut Cpu, sys: &mut System) {
    // Verify the actual instructions, not just a firmware address. The first
    // two are queued; custom firmware can change either of the other two.
    let pc = cpu.r[PC];
    let (src, dst, limit, stride, store) = match cpu.prefetch {
        // CMP r5,r4; LDRHLT r3,[r12],#2; STRHLT r3,[r5],#2
        [0xe155_0004, 0xb0dc_30b2] => (12, 5, 4, 2, 0xb0c5_30b2),
        // CMP r1,r4/r2; LDMLT r0!,{r3 ...}; STMLT r1!,{r3 ...}
        [0xe151_0004, 0xb8b0_0008] => (0, 1, 4, 4, 0xb8a1_0008),
        [0xe151_0002, 0xb8b0_07f8] => (0, 1, 2, 32, 0xb8a1_07f8),
        _ => return,
    };
    let source = cpu.r[src];
    let dest = cpu.r[dst];
    let end = cpu.r[limit];
    let from = (source >> 24) as usize;
    let to = (dest >> 24) as usize;
    if !matches!(from, 2 | 3 | 8..=12)
        || !matches!(to, 5..=7)
        || (to == 6 && sys.video.should_stall)
        || (source | dest) & (stride.min(4) - 1) != 0
        || (end as i32) <= dest as i32
        || sys.fetch(cpu, pc.wrapping_add(4)) != store
        || sys.fetch(cpu, pc.wrapping_add(8)) != 0xbaff_fffb
    {
        return;
    }
    // Four BIOS fetches, two refill cycles, and the normal data bus costs.
    // Block transfers charge the sequential wait plus a first-word adjustment.
    let wait = &sys.mem.wait;
    let period = if stride == 2 {
        6 + 3 + i64::from(wait.nonseq16[from])
    } else {
        let block = |region| {
            let seq = i64::from(wait.seq32[region]);
            i64::from(stride / 4) * (1 + seq) + seq - i64::from(wait.nonseq32[region])
        };
        6 + 1 + block(from) + block(to)
    };
    let remaining = cpu.next_event.saturating_sub(cpu.cycles);
    if remaining < period || period <= 0 {
        return;
    }
    let count = (remaining / period).min(i64::from((end - dest) / stride));
    let bytes = count as u32 * stride;
    if bytes == 0 {
        return;
    }
    let Some(data) = sys.copy_to_video(source, dest, bytes) else {
        return;
    };
    // At the next observable boundary, registers hold the last load, the
    // comparison *before* the final store and both incremented pointers.
    if stride == 2 {
        cpu.r[3] = u32::from(crate::memory::read_u16(data, bytes - 2));
    } else {
        let last = &data[(bytes - stride) as usize..];
        for (reg, word) in cpu.r[3..].iter_mut().zip(last.as_chunks::<4>().0) {
            *reg = u32::from_le_bytes(*word);
        }
    }
    let compared = dest + bytes - stride;
    subtraction_flags(cpu, compared, end, compared.wrapping_sub(end));
    cpu.r[src] += bytes;
    cpu.r[dst] += bytes;
    cpu.cycles += count * period;
}

/// CpuFastSet's fixed-source loop: CMP; STMLT r1!,{r3-r10}; BLT.
/// Use the live register pattern, even if an interrupt changed part of it.
#[inline(never)]
pub(crate) fn repeat_ram_fill(cpu: &mut Cpu, sys: &mut System) {
    let dest = cpu.r[1];
    let end = cpu.r[2];
    if cpu.prefetch != [0xe151_0002, 0xb8a1_07f8]
        || sys.fetch(cpu, cpu.r[PC].wrapping_add(4)) != 0xbaff_fffc
        || dest & 3 != 0
        || (end as i32) <= dest as i32
    {
        return;
    }
    let region = (dest >> 24) as usize;
    let ram = match region {
        2 => &mut sys.mem.ewram,
        3 => &mut sys.mem.iwram,
        _ => return,
    };
    // Three instructions and two branch refill cycles, plus eight stores.
    let seq = i64::from(sys.mem.wait.seq32[region]);
    let period = 5 + 8 * (1 + seq) + seq - i64::from(sys.mem.wait.nonseq32[region]);
    let remaining = cpu.next_event.saturating_sub(cpu.cycles);
    if period <= 0 || remaining < period {
        return;
    }
    let count = (remaining / period).min(i64::from((end - dest) / 32));
    let bytes = count as u32 * 32;
    let offset = dest as usize & (ram.len() - 1);
    let Some(span) = ram.get_mut(offset..offset + bytes as usize) else {
        return;
    };
    if span.is_empty() {
        return;
    }
    for block in span.as_chunks_mut::<32>().0 {
        for (word, reg) in block.as_chunks_mut::<4>().0.iter_mut().zip(&cpu.r[3..11]) {
            *word = reg.to_le_bytes();
        }
    }
    let compared = dest + bytes - 32;
    subtraction_flags(cpu, compared, end, compared.wrapping_sub(end));
    cpu.r[1] += bytes;
    cpu.cycles += count * period;
}

#[cfg(test)]
mod tests {
    use crate::{arm, gba::Gba};

    #[test]
    fn firmware_loops_match_single_steps_at_device_deadlines() {
        for (start, source, dest, stride) in [
            (0x2dc, 0, 0x0200_0080, 32),
            (0x2dc, 0, 0x0300_7fc0, 32),
            (0x290, 0x0300_0000, 0x0700_0000, 2),
            (0x290, 0x0800_0000, 0x0600_0000, 2),
            (0x278, 0x0200_0000, 0x0500_0000, 4),
            (0x2ec, 0x0800_0000, 0x0600_0000, 32),
            (0x2ec, 0x0300_0000, 0x0700_0000, 32),
            // Fall back for mirror crossings and unaligned halfwords.
            (0x290, 0x0300_7ff0, 0x0700_03f6, 2),
            (0x290, 0x0800_0001, 0x0600_0000, 2),
        ] {
            let setup = || {
                let mut gba = Gba::new((0..512).map(|i| i as u8).collect());
                gba.sys.mem.iwram[..512].copy_from_slice(&gba.sys.mem.rom);
                gba.sys.mem.ewram[..512].copy_from_slice(&gba.sys.mem.rom);
                gba.cpu.jump(&mut gba.sys, start);
                gba.cpu.r[0] = source;
                gba.cpu.r[12] = source;
                gba.cpu.r[1] = dest;
                gba.cpu.r[5] = dest;
                gba.cpu.r[10] = 0xaabb_ccdd;
                gba.cpu.r[if stride == 32 { 2 } else { 4 }] = dest + 11 * stride;
                gba
            };
            let (mut fast, mut slow) = (setup(), setup());
            for duration in [1, 22, 29, 161, 17, 207, 181] {
                fast.cpu.next_event = fast.cpu.cycles + duration;
                slow.cpu.next_event = fast.cpu.next_event;
                arm::run(&mut fast.cpu, &mut fast.sys);
                while slow.cpu.cycles < slow.cpu.next_event {
                    arm::step(&mut slow.cpu, &mut slow.sys);
                }
                assert_eq!(fast.cpu.cycles, slow.cpu.cycles);
                assert_eq!(fast.cpu.r, slow.cpu.r);
                assert_eq!(fast.cpu.cpsr, slow.cpu.cpsr);
                assert_eq!(fast.cpu.prefetch, slow.cpu.prefetch);
                assert_eq!(fast.sys.mem.iwram, slow.sys.mem.iwram);
                assert_eq!(fast.sys.mem.ewram, slow.sys.mem.ewram);
                assert_eq!(fast.sys.mem.palette, slow.sys.mem.palette);
                assert_eq!(fast.sys.mem.vram, slow.sys.mem.vram);
                assert_eq!(fast.sys.mem.oam, slow.sys.mem.oam);
                if fast.cpu.r[if stride == 2 { 5 } else { 1 }] >= dest + 11 * stride {
                    break;
                }
            }
        }
    }
}
