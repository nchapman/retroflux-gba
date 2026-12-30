use native_retroflux_gba::{Core, gba::Gba};
use retroflux_sdk::{Content, Load};
use retroflux_test_host::TestHost;

const DATA: u32 = 0x0800_00c4;

fn cartridge() -> Vec<u8> {
    let mut rom = vec![0; 512];
    rom[..4].copy_from_slice(&0xeaff_fffeu32.to_le_bytes()); // ARM: b .
    rom[256..267].copy_from_slice(b"SIIRTC_V001");
    rom[272..284].copy_from_slice(b"FLASH1M_V103");
    rom
}

fn pins(g: &mut Gba, value: u16) {
    g.sys.write16(&mut g.cpu, DATA, value);
}

fn send(g: &mut Gba, byte: u8) {
    for bit in 0..8 {
        let low = 4 | (u16::from(byte >> bit & 1) << 1);
        pins(g, low);
        pins(g, low | 1);
    }
}

fn start(g: &mut Gba, cmd: u8) {
    g.sys.write16(&mut g.cpu, DATA + 4, 1);
    g.sys.write16(&mut g.cpu, DATA + 2, 7);
    pins(g, 1);
    pins(g, 5);
    send(g, cmd.reverse_bits());
}

fn read<const N: usize>(g: &mut Gba, cmd: u8) -> [u8; N] {
    start(g, cmd);
    g.sys.write16(&mut g.cpu, DATA + 2, 5);
    std::array::from_fn(|_| {
        let mut byte = 0;
        for bit in 0..8 {
            pins(g, 4);
            pins(g, 5);
            byte |= ((g.sys.read16(&g.cpu, DATA) as u8 >> 1) & 1) << bit;
        }
        byte
    })
}

#[test]
fn serial_calendar_rolls_into_leap_day_at_the_exact_cycle_and_survives_reset() {
    let mut g = Gba::new(cartridge());
    assert_eq!(read::<1>(&mut g, 0x63), [0x40]);
    start(&mut g, 0x64);
    for b in [0x24, 2, 0x28, 3, 0x23, 0x59, 0x59] {
        send(&mut g, b);
    }
    g.cpu.cycles += (1 << 24) - 1;
    assert_eq!(read::<3>(&mut g, 0x67), [0x23, 0x59, 0x59]);
    g.cpu.cycles += 1;
    assert_eq!(read::<7>(&mut g, 0x65), [0x24, 2, 0x29, 4, 0, 0, 0]);
    g.reset();
    assert_eq!(read::<7>(&mut g, 0x65), [0x24, 2, 0x29, 4, 0, 0, 0]);
}

#[test]
fn host_clock_is_separate_from_flash_and_replays_with_machine_state() {
    let rom = cartridge();
    let load = Load::content(Content::Bytes(&rom));
    let mut host = TestHost::<Core>::load(load).unwrap();
    let initial = host.rtc().unwrap();
    assert_eq!(initial.len(), 12);
    host.run_frames(1).unwrap();
    let rtc = host.rtc().unwrap();
    assert_ne!(rtc, initial);
    let state = host.capture_state().unwrap();
    host.run_frames(2).unwrap();
    let end = host.rtc().unwrap();
    let final_state = host.capture_state().unwrap();
    host.restore_state(&state).unwrap();
    assert_eq!(host.rtc().unwrap(), end);
    host.restore_rtc(&rtc).unwrap();
    host.run_frames(2).unwrap();
    assert_eq!(host.rtc().unwrap(), end);
    assert_eq!(host.capture_state().unwrap(), final_state);
    host.reset().unwrap();
    assert_eq!(host.rtc().unwrap(), end);
    let mut fresh = TestHost::<Core>::load(load).unwrap();
    fresh.restore_rtc(&end).unwrap();
    fresh.run_frames(1).unwrap();
    host.run_frames(1).unwrap();
    assert_eq!(fresh.rtc().unwrap(), host.rtc().unwrap());
    assert_eq!(host.save_ram().unwrap(), vec![0xff; 128 * 1024]);
}

#[test]
fn control_time_and_aborted_or_invalid_writes() {
    let mut g = Gba::new(cartridge());
    start(&mut g, 0x60);
    assert_eq!(read::<1>(&mut g, 0x63), [0]);
    start(&mut g, 0x66);
    for b in [0x81, 0x23, 0x45] {
        send(&mut g, b);
    }
    assert_eq!(read::<3>(&mut g, 0x67), [0x81, 0x23, 0x45]);
    start(&mut g, 0x62);
    send(&mut g, 0x40);
    start(&mut g, 0x66);
    send(&mut g, 0x12);
    start(&mut g, 0x64);
    for b in [0x23, 2, 0x29, 3, 0x12, 0, 0] {
        send(&mut g, b);
    }
    start(&mut g, 0x66);
    for b in [0, 0x1a, 0] {
        send(&mut g, b);
    }
    assert_eq!(read::<7>(&mut g, 0x65), [0, 1, 1, 6, 0x13, 0x23, 0x45]);
}

#[test]
fn gpio_is_gated_and_independent_of_flash_detection_order() {
    let mut rom = cartridge();
    rom[0xc4..0xc6].copy_from_slice(&0xabcd_u16.to_le_bytes());
    rom[256..288].rotate_left(16);
    let mut g = Gba::new(rom.clone());
    assert_eq!(g.sys.read16(&g.cpu, DATA), 0xabcd);
    assert_eq!(read::<1>(&mut g, 0x63), [0x40]);
    assert_eq!(g.sys.read16(&g.cpu, DATA + 2), 5);
    g.sys.write16(&mut g.cpu, DATA + 4, 0);
    assert_eq!(g.sys.read16(&g.cpu, DATA), 0xabcd);
    for (at, byte) in [(0x5555, 0xaa), (0x2aaa, 0x55), (0x5555, 0x90)] {
        g.sys.write8(&mut g.cpu, 0x0e00_0000 + at, byte);
    }
    assert_eq!(g.sys.read8(&g.cpu, 0x0e00_0000), 0x62);
    assert_eq!(g.sys.read8(&g.cpu, 0x0e00_0001), 0x13);
    rom[282] = b'?';
    let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
    assert!(host.rtc().unwrap().is_empty());
    let mut plain = Gba::new(rom);
    start(&mut plain, 0x63);
    assert_eq!(plain.sys.read16(&plain.cpu, DATA), 0xabcd);
}

#[test]
fn imported_clock_rolls_at_century_and_invalid_storage_recovers() {
    let rom = cartridge();
    let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
    host.restore_rtc(&[99, 12, 31, 4, 23, 59, 59, 0x40, 255, 255, 255, 1])
        .unwrap();
    host.run_frames(1).unwrap();
    assert_eq!(&host.rtc().unwrap()[..8], &[0, 1, 1, 5, 0, 0, 0, 0x40]);
    host.restore_rtc(&[255; 12]).unwrap();
    host.run_frames(1).unwrap();
    assert_eq!(&host.rtc().unwrap()[..8], &[0, 1, 1, 6, 0, 0, 0, 0x40]);
}

#[test]
fn divider_tracks_partial_boot_interval_and_instruction_overrun() {
    let rom = cartridge();
    let mut host = TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
    let mut machine = Gba::new(rom);
    for _ in 0..3 {
        machine.run_frame();
        host.run_frames(1).unwrap();
        let bytes = host.rtc().unwrap();
        let ticks = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], 0]);
        assert_eq!(i64::from(ticks), machine.sys.sys_time(&machine.cpu));
    }
}

#[test]
fn video_dma_crossing_gpio_reads_the_same_halfwords_as_the_cpu() {
    let mut g = Gba::new(cartridge());
    g.sys.write16(&mut g.cpu, DATA + 4, 1);
    g.sys.write16(&mut g.cpu, DATA + 2, 7);
    pins(&mut g, 5);
    // Put all three registers inside the sequential DMA3 burst.
    let source = DATA - 4;
    let expected: Vec<_> = (0..8)
        .flat_map(|i| g.sys.read16(&g.cpu, source + i * 2).to_le_bytes())
        .collect();
    g.sys.write32(&mut g.cpu, 0x0400_00d4, source);
    g.sys.write32(&mut g.cpu, 0x0400_00d8, 0x0600_0000);
    g.sys.write32(&mut g.cpu, 0x0400_00dc, 0x8000_0008);
    g.run_frame();
    assert_eq!(&g.sys.mem.vram[..16], expected);
}
