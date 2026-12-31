use super::*;
use crate::timeline::Event;
use retroflux_sdk::{Content, Emulator, Load};
use retroflux_test_host::TestHost;

const BLANK_CART: Load<'static> = Load::content(Content::Bytes(&[0; 256]));

fn snapshot(core: &Core) -> Vec<u8> {
    let mut bytes = vec![0xcc; core.state_bytes()];
    core.serialize(&mut bytes).unwrap();
    bytes
}

#[test]
fn object_code_window_resumes_from_current_and_legacy_v4_states() {
    let mut core = BLANK_CART.build::<Core>().unwrap();
    let machine = &mut core.machine;
    machine.sys.mem.vram[0x10008..0x1000c].copy_from_slice(&0xe3a0_102au32.to_le_bytes());
    machine.cpu.jump(&mut machine.sys, 0x0601_0000);
    let current = snapshot(&core);
    core.machine.cpu.active_offset = 0x8000;
    let legacy = snapshot(&core);
    for state in [current, legacy] {
        core.reset().unwrap();
        core.restore(&state).unwrap();
        let machine = &mut core.machine;
        for _ in 0..3 {
            crate::arm::step(&mut machine.cpu, &mut machine.sys);
        }
        assert_eq!(machine.cpu.r[1], 42);
    }
}

#[test]
fn multiboot_restore_keeps_live_ram_and_original_reset_image_separate() {
    let mut image = [0; 512];
    image[3] = 0xea;
    image[0xb2] = 0x96;
    image[0xe0..0xe4].copy_from_slice(&0x0200_0100u32.to_le_bytes());
    let mut core = Load::content(Content::Bytes(&image))
        .build::<Core>()
        .unwrap();
    assert_eq!(core.save_ram_bytes(), 0);
    core.machine.sys.mem.ewram[3] = 42;
    let state = snapshot(&core);
    core.reset().unwrap();
    core.restore(&state).unwrap();
    assert_eq!(core.machine.sys.mem.ewram[3], 42);
    core.reset().unwrap();
    assert_eq!(&core.machine.sys.mem.ewram[..image.len()], &image);

    // A small cartridge can also reference RAM, but links its code in ROM.
    for offset in [0xe4, 0xe8] {
        image[offset..offset + 4].copy_from_slice(&0x0800_0100u32.to_le_bytes());
    }
    let cart = Load::content(Content::Bytes(&image))
        .build::<Core>()
        .unwrap();
    assert_eq!(cart.machine.sys.mem.rom, image);
}

#[test]
fn failed_restore_never_replaces_live_state() {
    let mut core = BLANK_CART.build::<Core>().unwrap();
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
    let other = Load::content(Content::Bytes(&[1; 256]))
        .build::<Core>()
        .unwrap();
    reject(&mut core, &snapshot(&other));
    // A well-checksummed image can still contain invalid hardware state.
    // Drain is last, so the entire staged machine has already been decoded.
    let mut invalid = BLANK_CART.build::<Core>().unwrap();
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
    let mut core = BLANK_CART.build::<Core>().unwrap();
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
    let mut core = Load::content(Content::None).build::<Core>().unwrap();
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

#[test]
fn checksummed_snapshots_cannot_force_unbounded_device_catch_up() {
    let mut live = BLANK_CART.build::<Core>().unwrap();
    live.machine.run_frame();
    let before = snapshot(&live);
    let mut reject = |change: fn(&mut gba::Gba)| {
        let mut invalid = BLANK_CART.build::<Core>().unwrap();
        change(&mut invalid.machine);
        assert!(live.unserialize(&snapshot(&invalid)).is_err());
        assert_eq!(snapshot(&live), before);
    };
    reject(|m| m.cpu.cycles = i64::from(i32::MAX));
    reject(|m| m.sys.timeline.schedule(Event::Video, 1 << 26, 0));
    reject(|m| m.sys.timeline.schedule(Event::Audio, -(1 << 26), 0));
    reject(|m| {
        m.sys.write32(&mut m.cpu, 0x0400_0100, 0x0080_ffff);
        m.sys.timeline.schedule(Event::Timer0, -(1 << 26), 0);
    });
}

#[test]
fn restore_rejects_an_active_dma_with_a_different_bus_deadline() {
    let mut core = Load::content(Content::None).build::<Core>().unwrap();
    let before = snapshot(&core);
    let mut pending = Load::content(Content::None).build::<Core>().unwrap();
    let gba = &mut pending.machine;
    gba.sys.write32(&mut gba.cpu, 0x0400_00dc, 0x8400_0002);
    gba.sys.dma.channel[3].when += 1;
    assert!(core.unserialize(&snapshot(&pending)).is_err());
    assert_eq!(snapshot(&core), before);
}

#[test]
fn rejected_states_keep_the_cartridge_battery_and_replay_intact() {
    // Same header and size, different last byte outside the header.
    let rom = [0; 257];
    let mut other = rom;
    other[256] = 1;
    // Exercise the Emulator directly to inspect the internal battery mirror
    // before another frame can repopulate it from host storage.
    let mut a = Load::content(Content::Bytes(&rom)).build::<Core>().unwrap();
    let b = Load::content(Content::Bytes(&other))
        .build::<Core>()
        .unwrap();
    let mut battery = vec![0xff; a.save_ram_bytes()];
    battery[0] = 0x55;
    battery[0x1ffff] = 0x33;
    let cells = std::cell::Cell::from_mut(battery.as_mut_slice()).as_slice_of_cells();
    a.machine.sys.mem.save.import(cells).unwrap();
    a.machine.run_frame();
    let before = snapshot(&a);
    let mut long = before.clone();
    long.push(0);
    for invalid in [snapshot(&b).as_slice(), &[], &before[..HEADER], &long] {
        assert!(a.unserialize(invalid).is_err());
        assert_eq!(snapshot(&a), before);
        cells[0].set(0);
        cells[0x1ffff].set(0);
        a.machine.sys.mem.save.export(cells).unwrap();
        assert_eq!((cells[0].get(), cells[0x1ffff].get()), (0x55, 0x33));
    }
    a.machine.run_frame();
    let next = snapshot(&a);
    a.unserialize(&before).unwrap();
    a.machine.run_frame();
    assert_eq!(snapshot(&a), next);
}

#[test]
fn version_four_wire_image() {
    // Full image from the original v4 codec, including its SHA-256 trailer.
    let mut core = BLANK_CART.build::<Core>().unwrap();
    core.machine.run_frame();
    let image = snapshot(&core);
    assert_eq!(
        blake3::hash(&image).to_hex().as_str(),
        "df6f0a473a9214bc88b39ea05c13008184e00d5968b7abe09336ed370ef3fcd8"
    );
    // Earlier v4 builds started with a zero BIOS latch. Reconstruct that
    // machine state to pin the original wire layout independently of reset.
    core.machine.sys.bios_prefetch = 0;
    let image = snapshot(&core);
    assert_eq!(
        blake3::hash(&image).to_hex().as_str(),
        "9d60818ad0dd04e6a200d12cef2eb37d3468f5db769b98c13a62ea6c0417ab7c"
    );
}

#[test]
fn rtc_read_resumes_mid_byte_with_the_original_latch() {
    let mut rom = [0; 256];
    rom[224..235].copy_from_slice(b"SIIRTC_V001");
    let mut core = Load::content(Content::Bytes(&rom)).build::<Core>().unwrap();
    let data = 0x0800_00c4;
    let write = |g: &mut gba::Gba, value| {
        g.sys.write16(&mut g.cpu, data, value);
    };
    let g = &mut core.machine;
    g.sys.write16(&mut g.cpu, data + 4, 1);
    g.sys.write16(&mut g.cpu, data + 2, 7);
    write(g, 1);
    write(g, 5);
    for i in (0..8).rev() {
        let pins = 4 | ((0x63 >> i & 1) << 1);
        write(g, pins);
        write(g, pins | 1);
    }
    g.sys.write16(&mut g.cpu, data + 2, 5);
    let nibble = |g: &mut gba::Gba| {
        let mut result = 0;
        for i in 0..4 {
            write(g, 4);
            write(g, 5);
            result |= ((g.sys.read16(&g.cpu, data) >> 1) & 1) << i;
        }
        result
    };
    assert_eq!(nibble(g), 0);
    let state = snapshot(&core);
    assert_eq!(nibble(&mut core.machine), 4);
    core.reset().unwrap();
    core.unserialize(&state).unwrap();
    assert_eq!(nibble(&mut core.machine), 4);
}

#[test]
fn rtc_restore_rejects_mismatched_hardware_and_stale_time_anchors() {
    let mut rom = [0; 256];
    rom[224..235].copy_from_slice(b"SIIRTC_V001");
    let load = Load::content(Content::Bytes(&rom));
    let mut core = load.build::<Core>().unwrap();
    let before = snapshot(&core);
    let mut invalid = load.build::<Core>().unwrap();
    invalid
        .machine
        .sys
        .mem
        .rtc
        .as_mut()
        .unwrap()
        .advance(1 << 24);
    assert!(core.unserialize(&snapshot(&invalid)).is_err());
    invalid.machine.sys.mem.rtc = None;
    assert!(core.unserialize(&snapshot(&invalid)).is_err());
    assert_eq!(snapshot(&core), before);
}
