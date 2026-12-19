//! Compare the Thumb wait probe with instruction-at-a-time execution.
use native_retroflux_gba::arm::{self, PSR_T};
use native_retroflux_gba::gba::Gba;

const PORT: u32 = 0x0d00_0000;

fn poller() -> Gba {
    // ldrh r0,[r1]; cmp r10,r0; beq start; movs r3,#1; b .
    let code = [0x8808_u16, 0x4582, 0xd0fc, 0x2301, 0xe7fe];
    let mut image: Vec<_> = code.into_iter().flat_map(u16::to_le_bytes).collect();
    image.resize(256, 0);
    let mut gba = Gba::new(image);
    gba.cpu.cpsr |= PSR_T;
    gba.cpu.jump(&mut gba.sys, 0x0800_0000);
    gba.cpu.r[1] = PORT;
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
