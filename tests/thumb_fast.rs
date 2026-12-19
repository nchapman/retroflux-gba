//! Compare the Thumb wait probe with instruction-at-a-time execution.
use native_retroflux_gba::arm::{self, PSR_T};
use native_retroflux_gba::gba::{Gba, io};

const PORT: u32 = 0x0d00_0000;

fn poller() -> Gba {
    // ldrh r0,[r1]; cmp r10,r0; beq start; movs r3,#1; b .
    let mut gba = thumb(&[0x8808, 0x4582, 0xd0fc, 0x2301, 0xe7fe]);
    gba.cpu.r[1] = PORT;
    gba
}

fn thumb(code: &[u16]) -> Gba {
    let mut image: Vec<_> = code.iter().copied().flat_map(u16::to_le_bytes).collect();
    image.resize(256, 0);
    let mut gba = Gba::new(image);
    gba.cpu.cpsr |= PSR_T;
    gba.cpu.jump(&mut gba.sys, 0x0800_0000);
    gba
}

fn send(gba: &mut Gba, bits: &str) {
    let sys = &mut gba.sys;
    for (i, bit) in bits.bytes().enumerate() {
        sys.mem.iwram[2 * i] = bit - b'0';
    }
    sys.dma.write_sad(3, 0x0300_0000);
    sys.dma.write_dad(3, PORT);
    sys.dma.write_count(3, bits.len() as u16);
    sys.dma_write_control(3, 0x8000, &mut gba.cpu);
    for _ in 0..=bits.len() {
        sys.timeline.advance(sys.dma.first_element(sys).unwrap());
        sys.dma_service(&mut gba.cpu, 0);
    }
}

fn compare(fast: &mut Gba, slow: &mut Gba, deadline: i64) {
    fast.cpu.next_event = deadline;
    slow.cpu.next_event = deadline;
    arm::run(&mut fast.cpu, &mut fast.sys);
    while slow.cpu.cycles < deadline {
        arm::step(&mut slow.cpu, &mut slow.sys);
    }
    assert_eq!(fast.cpu.cycles, slow.cpu.cycles);
    assert_eq!(fast.cpu.r, slow.cpu.r);
    assert_eq!(fast.cpu.cpsr, slow.cpu.cpsr);
    assert_eq!(fast.cpu.prefetch, slow.cpu.prefetch);
    assert_eq!(fast.cpu.active_region, slow.cpu.active_region);
    assert_eq!(fast.sys.last_prefetched_pc, slow.sys.last_prefetched_pc);
}

#[test]
fn status_poll_resamples_at_program_completion_within_an_event() {
    let (mut fast, mut slow) = (poller(), poller());
    for gba in [&mut fast, &mut slow] {
        send(gba, &format!("10000000{:064b}0", 0));
    }
    for deadline in (200..114_500).step_by(331) {
        compare(&mut fast, &mut slow, deadline);
        assert_eq!(fast.cpu.r[3], 0);
    }
    compare(&mut fast, &mut slow, 116_000);
    assert_eq!(fast.cpu.r[3], 1);
}

#[test]
fn dummy_bits_are_not_stable_status_reads() {
    let (mut fast, mut slow) = (poller(), poller());
    for gba in [&mut fast, &mut slow] {
        send(gba, "110000000");
    }
    compare(&mut fast, &mut slow, 500);
    assert_eq!(fast.cpu.r[3], 1);
}

#[test]
fn conditional_branches_match_single_steps_at_the_event_boundary() {
    for condition in 0..14 {
        // Branch forward over a MOV, or fall through with both slots live.
        let code = [0xd000 | condition << 8, 0x2101, 0x2202, 0x2303];
        let (mut fast, mut slow) = (thumb(&code), thumb(&code));
        for flags in 0..16 {
            for gba in [&mut fast, &mut slow] {
                gba.cpu.cpsr = (gba.cpu.cpsr & 0x0fff_ffff) | flags << 28;
                gba.cpu.jump(&mut gba.sys, 0x0800_0000);
            }
            let deadline = fast.cpu.cycles + 1;
            compare(&mut fast, &mut slow, deadline);
        }
    }
}

#[test]
fn byte_wait_resamples_video_latches_after_an_event() {
    // ldrb r0,[r1]; cmp r0,#0; beq start; movs r3,#1; b .
    let code = [0x7808, 0x2800, 0xd0fc, 0x2301, 0xe7fe];
    for offset in [io::VCOUNT, io::DISPSTAT, io::DISPSTAT + 1] {
        let (mut fast, mut slow) = (thumb(&code), thumb(&code));
        for gba in [&mut fast, &mut slow] {
            gba.cpu.r[1] = 0x0400_0000 + offset;
            gba.sys.set_reg(offset & !1, 0);
        }
        for deadline in (103..1500).step_by(137) {
            compare(&mut fast, &mut slow, deadline);
            assert_eq!(fast.cpu.r[3], 0);
        }
        for gba in [&mut fast, &mut slow] {
            gba.sys.set_reg(offset & !1, 1 << (8 * (offset & 1)));
        }
        compare(&mut fast, &mut slow, 1700);
        assert_eq!(fast.cpu.r[3], 1);
    }
}

#[test]
fn stack_wait_matches_single_steps_across_fold_threshold_and_loop_tails() {
    // LDRB r0,[r1]; PUSH {r2}; POP {r4}; CMP r0,#0; BEQ start; MOVS r3,#1; B .
    // A first store changes RAM; subsequent identical pushes can be folded.
    let code = [0x7808, 0xb404, 0xbc10, 0x2800, 0xd0fa, 0x2301, 0xe7fe];
    for stack in [0x0200_0100, 0x0300_0100] {
        let (mut fast, mut slow) = (thumb(&code), thumb(&code));
        for gba in [&mut fast, &mut slow] {
            gba.cpu.r[1] = 0x0400_0000 + io::VCOUNT;
            gba.cpu.r[2] = 0x1234_5678;
            gba.cpu.r[13] = stack;
            gba.sys.set_reg(io::VCOUNT, 0);
        }
        for delta in 60..=195 {
            let deadline = fast.cpu.cycles + delta;
            compare(&mut fast, &mut slow, deadline);
            assert_eq!(fast.cpu.r[3], 0);
            assert_eq!(
                fast.sys.read32(&fast.cpu, stack - 4),
                slow.sys.read32(&slow.cpu, stack - 4)
            );
        }
        for gba in [&mut fast, &mut slow] {
            gba.sys.set_reg(io::VCOUNT, 1);
        }
        let deadline = fast.cpu.cycles + 256;
        compare(&mut fast, &mut slow, deadline);
        assert_eq!(fast.cpu.r[3], 1);
        assert_eq!(fast.cpu.r[4], 0x1234_5678);
        assert_eq!(fast.cpu.r[13], stack);
    }
}
