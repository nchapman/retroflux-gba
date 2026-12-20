//! Differential probes at actual scheduler boundaries, including instruction
//! overrun and any time the CPU owes after servicing a batch of devices.
use super::*;
use crate::state::Field;
use retroflux_state::Writer;

fn encoded(value: &impl Field) -> Vec<u8> {
    let mut bytes = vec![0; value.size()];
    value.put(&mut Writer::new(&mut bytes)).unwrap();
    bytes
}

#[track_caller]
fn compare_until(setup: impl Fn() -> Gba, until: i64) -> (Gba, bool) {
    let mut slept = false;
    let (mut fast, mut slow) = (setup(), setup());
    // Allow simultaneous deadlines, but fail rather than spin on a stalled queue.
    let mut batches = 0;
    while fast.sys.timeline.now() < until {
        batches += 1;
        assert!(
            batches <= 1024,
            "event queue stalled at {:?}",
            fast.sys.timeline.now()
        );
        let now = fast.sys.timeline.now();
        arm::run(&mut fast.cpu, &mut fast.sys);
        while slow.cpu.cycles < slow.cpu.next_event {
            let before = slow.cpu.cycles;
            arm::step(&mut slow.cpu, &mut slow.sys);
            assert!(slow.cpu.cycles > before, "step stalled at {now} + {before}");
        }
        // Compare before dispatch can discard an overrun or refill the queue.
        assert!(
            encoded(&fast.cpu) == encoded(&slow.cpu),
            "CPU from {now}: run {:?}, step {:?}",
            fast.cpu,
            slow.cpu
        );
        slept |= fast.cpu.halted;
        fast.process_events();
        slow.process_events();
        // Include timer phases, pending DMA, audio history and RAM, not
        // just visible registers or the next event's timestamp.
        let (a, b) = (encoded(&fast), encoded(&slow));
        if a != b {
            let offset = a.iter().zip(&b).position(|(x, y)| x != y);
            panic!("machine diverged after batch from {now}, state byte {offset:?}");
        }
    }
    (fast, slept)
}

#[test]
fn thumb_poll_matches_steps_through_timer_irq_and_hblank_dma() {
    for (wait, dma) in [(0, true), (0x4014, true), (0x4014, false)] {
        let setup = || {
            // ldrh r1,[r2]; ands r1,r3; cmp r1,#0; beq loop; bx r7
            let code = [0x8811u16, 0x4019, 0x2900, 0xd0fb, 0x4738];
            let mut image: Vec<_> = code.into_iter().flat_map(u16::to_le_bytes).collect();
            image.resize(256, 0);
            let mut gba = Gba::new(image);
            let (cpu, sys) = (&mut gba.cpu, &mut gba.sys);
            io::write(sys, cpu, io::WAITCNT, wait);
            cpu.set_execution_mode(true);
            cpu.jump(sys, BASE_CART);
            cpu.r[2] = 0x0300_0100;
            cpu.r[3] = 1;
            cpu.r[7] = 0x0300_0200;
            // On exit, count down in ARM IWRAM: subs r8,#1; bne loop.
            cpu.r[8] = 10_000;
            sys.write32(cpu, cpu.r[7], 0xe258_8001);
            sys.write32(cpu, cpu.r[7] + 4, 0x1aff_fffd);

            // IRQ handler: acknowledge Timer 0, count visits and return.
            cpu.r[4] = 0x0400_0000 + io::IF;
            cpu.r[5] = 8;
            sys.write32(cpu, 0x0300_7ffc, 0x0300_0300);
            sys.write32(cpu, 0x0300_0300, 0xe1c4_50b0);
            sys.write32(cpu, 0x0300_0304, 0xe286_6001);
            if dma {
                sys.write32(cpu, 0x0300_0308, 0xe12f_ff1e);
            } else {
                // Without DMA the poll may sleep. Wake it with the IRQ and
                // set the flag in the handler (strh r3,[r2]; bx lr).
                sys.write32(cpu, 0x0300_0308, 0xe1c2_30b0);
                sys.write32(cpu, 0x0300_030c, 0xe12f_ff1e);
            }
            io::write(sys, cpu, io::IE, 9);
            io::write(sys, cpu, io::IME, 1);
            io::write(sys, cpu, io::DISPSTAT, 8);
            io::write32(sys, cpu, io::TM0CNT_LO, 0x00c0_fe01);

            // Repeating DMA writes zero on the first HBlank and one on
            // the second. The otherwise eligible idle poll must keep spinning.
            if dma {
                sys.write32(cpu, 0x0200_0000, 0x0001_0000);
                io::write32(sys, cpu, io::DMA0SAD_LO, 0x0200_0000);
                io::write32(sys, cpu, io::DMA0SAD_LO + 4, cpu.r[2]);
                io::write32(sys, cpu, io::DMA0SAD_LO + 8, 0xa240_0001);
            }
            gba
        };
        #[cfg(not(feature = "profile"))]
        let (gba, slept) = compare_until(setup, 2 * audio::SAMPLE_INTERVAL);
        #[cfg(feature = "profile")]
        let (gba, slept) = {
            let (result, counts) =
                crate::profile::capture(|| compare_until(setup, 2 * audio::SAMPLE_INTERVAL));
            let counts: std::collections::BTreeMap<_, _> = counts.collect();
            assert!(counts["cpu.arm.folded_countdown_iterations"] > 0);
            if dma {
                assert!(counts["cpu.thumb.folded_wait_iterations"] > 0);
                assert_eq!(counts["cpu.halt_requests"], 0);
            } else {
                assert!(counts["cpu.halt_requests"] > 0);
            }
            result
        };
        assert_eq!(slept, !dma);
        assert_eq!(gba.cpu.r[1], 1);
        assert!(gba.cpu.r[6] >= 3);
        assert!(gba.cpu.r[8] < 10_000);
    }
}

#[test]
fn thumb_mask_copy_wait_can_run_past_the_last_fifo_slot() {
    // LDRH r1,[r2]; ADDS r4,r3,#0; ANDS r4,r1; CMP r4,#0; BEQ loop.
    // Copy the mask on every pass; the load itself is not the AND destination.
    // With a 16-cycle loop starting at 28, ADDS at 1022 crosses the
    // timer deadline at 1023. The FIFO advances too late to latch byte 1
    // before the 1024-cycle DAC callback. Sleeping (or an earlier timer)
    // lets that byte reach both channels at half gain.
    for (deadline, remove_idle, level) in [(1022, false, 2), (1023, false, 0), (1023, true, 2)] {
        let setup = || {
            let code = [0x8811u16, 0x1c1c, 0x400c, 0x2c00, 0xd0fa];
            let mut image: Vec<_> = code.into_iter().flat_map(u16::to_le_bytes).collect();
            image.resize(256, 0);
            let mut gba = Gba::new(image);
            let (cpu, sys) = (&mut gba.cpu, &mut gba.sys);
            sys.settings.remove_idle = remove_idle;
            io::write(sys, cpu, io::WAITCNT, 0x4014);
            cpu.set_execution_mode(true);
            cpu.jump(sys, BASE_CART);
            cpu.r[2] = 0x0300_0100;
            cpu.r[3] = 1;
            sys.write16(cpu, cpu.r[2], 2);
            io::write(sys, cpu, io::IE, 9);
            io::write(sys, cpu, io::IME, 1);
            io::write(sys, cpu, io::DISPSTAT, 8);
            io::write(sys, cpu, io::SOUNDCNT_X, 0x80);
            io::write(sys, cpu, io::SOUNDCNT_HI, 0x0300);
            io::write32(sys, cpu, io::FIFO_A_LO, 0x0403_0201);
            let period = (deadline - cpu.cycles) as u16;
            io::write32(
                sys,
                cpu,
                io::TM0CNT_LO,
                0x00c0_0000 | u32::from(period.wrapping_neg()),
            );
            gba
        };
        let (gba, slept) = compare_until(setup, audio::SAMPLE_INTERVAL);
        assert_eq!(slept, remove_idle);
        assert_eq!(
            gba.sys.audio.fifo.levels(0x0300),
            (level, level),
            "{deadline} {remove_idle}"
        );
    }
}

#[test]
fn iwram_burst_matches_steps_when_fifo_refill_straddles_audio() {
    for phase in -4..=4 {
        let setup = || {
            let mut gba = Gba::new(vec![0; 256]);
            let (cpu, sys) = (&mut gba.cpu, &mut gba.sys);
            io::write(sys, cpu, io::SOUNDCNT_X, 0x80);
            io::write(sys, cpu, io::SOUNDCNT_HI, 0x0300);
            io::write32(sys, cpu, io::FIFO_A_LO, 0x0403_0201);
            sys.mem.ewram[..16].fill(0x55);
            io::write32(sys, cpu, 0xbc, 0x0200_0000);
            io::write32(sys, cpu, 0xc0, 0x0400_0000 + io::FIFO_A_LO);
            io::write32(sys, cpu, 0xc4, 0xb600_0004);

            // add r2,#1; str r1,[r0]; mul r3,r2,r2; add r2,#1; b mul
            // Start Timer 0 inside the burst, one cycle after hand-off.
            cpu.r[0] = 0x0400_0000 + io::TM0CNT_LO;
            let period = audio::SAMPLE_INTERVAL + phase - cpu.cycles - 1;
            cpu.r[1] = 0x0080_0000 | u32::from((period as u16).wrapping_neg());
            let ops = [
                0xe282_2001u32,
                0xe580_1000,
                0xe003_0292,
                0xe282_2001,
                0xeaff_fffc,
            ];
            for (i, op) in ops.into_iter().enumerate() {
                sys.write32(cpu, 0x0300_0000 + i as u32 * 4, op);
            }
            cpu.jump(sys, 0x0300_0000);
            gba
        };
        let (gba, _) = compare_until(setup, 2 * audio::SAMPLE_INTERVAL);
        assert_eq!(gba.sys.dma.channel[1].next_source, 0x0200_0010);
        assert_ne!(gba.sys.audio.fifo.levels(0x0300), (0, 0));
        assert!(gba.sys.audio.available() > 0);
    }
}

#[test]
fn hblank_replacing_a_countdown_branch_matches_steps_at_each_loop_phase() {
    // Shift the four-cycle loop relative to HBlank. DMA patches the branch
    // across an IWRAM mirror, but cannot replace an already queued opcode.
    for padding in 0..4 {
        let setup = || {
            let mut gba = Gba::new(vec![0; 256]);
            let (cpu, sys) = (&mut gba.cpu, &mut gba.sys);
            let start = 0x0300_7ffc;
            cpu.r[1] = 1000;
            sys.write32(cpu, start, 0xe251_1001); // subs r1,#1
            sys.write32(cpu, start + 4, 0x1aff_fffd); // bne loop
            cpu.jump(sys, start - padding * 4); // zero words: skipped EQ ops
            sys.write32(cpu, 0x0200_0000, 0xeaff_fffe); // b .
            io::write32(sys, cpu, io::DMA0SAD_LO, 0x0200_0000);
            io::write32(sys, cpu, io::DMA0SAD_LO + 4, 0x0300_0000);
            io::write32(sys, cpu, io::DMA0SAD_LO + 8, 0xa400_0001);
            gba
        };
        let (gba, _) = compare_until(setup, video::SKIP_BIOS_DELAY + video::HBLANK_LENGTH);
        assert_eq!(gba.cpu.prefetch[0], 0xeaff_fffe);
        assert!(gba.cpu.r[1] < 1000);
    }
}
