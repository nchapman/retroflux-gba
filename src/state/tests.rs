use super::*;
use crate::timeline::Event;
use retroflux_sdk::{Content, Emulator};
use retroflux_test_host::TestHost;

fn snapshot(core: &Core) -> Vec<u8> {
    let mut bytes = vec![0xcc; core.state_bytes()];
    core.serialize(&mut bytes).unwrap();
    bytes
}

#[test]
fn failed_restore_never_replaces_live_state() {
    let mut core = Core::load(Content::Bytes(&[0; 256])).unwrap();
    let initial = snapshot(&core);
    core.machine.run_frame();
    let live = snapshot(&core);
    assert_ne!(initial, live);
    let reject = |core: &mut Core, bytes: &[u8]| {
        assert!(core.unserialize(bytes).is_err());
        assert_eq!(snapshot(core), live);
    };
    reject(&mut core, &initial[..initial.len() - 1]);
    for index in [0, MAGIC.len(), HEADER, initial.len() - 1] {
        let mut modified = initial.clone();
        modified[index] ^= 1;
        reject(&mut core, &modified);
    }
    let other = Core::load(Content::Bytes(&[1; 256])).unwrap();
    reject(&mut core, &snapshot(&other));
    // A well-checksummed image can still contain invalid hardware state.
    // Drain is last, so the entire staged machine has already been decoded.
    let mut invalid = Core::load(Content::Bytes(&[0; 256])).unwrap();
    invalid.drain.average = f32::NAN;
    reject(&mut core, &snapshot(&invalid));
    invalid.drain = Drain::new();
    invalid.machine.sys.dma.active = Some(4);
    reject(&mut core, &snapshot(&invalid));
    invalid.machine.sys.dma.active = None;
    invalid.machine.cpu.active_mask ^= 0x1000;
    reject(&mut core, &snapshot(&invalid));
    invalid.machine.cpu.active_mask ^= 0x1000;
    invalid.machine.sys.timeline.deschedule(Event::Video);
    reject(&mut core, &snapshot(&invalid));
    core.unserialize(&initial).unwrap();
    assert_eq!(snapshot(&core), initial);
}

#[test]
fn agb_print_cursor_and_write_gate_survive_restore() {
    let mut core = Core::load(Content::Bytes(&[0; 256])).unwrap();
    let gba = &mut core.machine;
    gba.sys.write16(&mut gba.cpu, 0x09fe_2ffe, 0x20);
    gba.sys.write16(&mut gba.cpu, 0x09fe_20fe, 7);
    let checkpoint = snapshot(&core);
    core.machine.reset();
    core.unserialize(&checkpoint).unwrap();
    let gba = &mut core.machine;
    assert_eq!(gba.sys.read16(&gba.cpu, 0x09fe_20fe), 7);
    gba.sys.write16(&mut gba.cpu, 0x09fe_20fe, 8);
    assert_eq!(gba.sys.read16(&gba.cpu, 0x09fe_20fe), 8);
}

#[test]
fn pending_dma_irq_and_sound_resume_on_the_same_cycles() {
    let mut core = Core::load(Content::None).unwrap();
    let gba = &mut core.machine;
    gba.run_frame();
    gba.sys.audio.take(77).unwrap();
    gba.sys.mem.iwram[..8].copy_from_slice(b"transfer");
    let cpu = &mut gba.cpu;
    let sys = &mut gba.sys;
    sys.write16(cpu, 0x0400_0084, 0x80);
    sys.write16(cpu, 0x0400_0082, 0x0304);
    sys.write32(cpu, 0x0400_00a0, 0x7f01_ff80);
    sys.write32(cpu, 0x0400_0100, 0x0080_fe00);
    sys.write32(cpu, 0x0400_00d4, 0x0300_0000);
    sys.write32(cpu, 0x0400_00d8, 0x0200_0100);
    sys.write32(cpu, 0x0400_00dc, 0x8400_0002);
    sys.timeline.schedule(Event::Irq, 3, cpu.cycles);
    let checkpoint = snapshot(&core);
    core.machine.run_frame();
    let next = snapshot(&core);
    assert_eq!(&core.system_ram()[0x100..0x108], b"transfer");
    let samples = core.machine.sys.audio.take(500).unwrap();
    assert!(samples.iter().any(|pair| *pair != [0, 0]));
    core.unserialize(&checkpoint).unwrap();
    assert_eq!(snapshot(&core), checkpoint);
    core.machine.run_frame();
    assert_eq!(snapshot(&core), next);
    assert_eq!(core.machine.sys.audio.take(500).unwrap(), samples);
}

#[test]
fn fresh_native_session_resumes_the_audio_queue_and_drain_average() {
    let mut a = TestHost::<Core>::load(Content::None).unwrap();
    a.run_frames(16).unwrap();
    let checkpoint = a.capture_state().unwrap();
    let mut b = TestHost::<Core>::load(Content::None).unwrap();
    b.restore_state(&checkpoint).unwrap();
    for _ in 0..12 {
        let at = a.audio.samples().len();
        let bt = b.audio.samples().len();
        a.run_frames(1).unwrap();
        b.run_frames(1).unwrap();
        assert_eq!(&a.audio.samples()[at..], &b.audio.samples()[bt..]);
        assert_eq!(
            a.video.last_frame().unwrap().data,
            b.video.last_frame().unwrap().data
        );
    }
    assert_eq!(a.capture_state().unwrap(), b.capture_state().unwrap());
}
