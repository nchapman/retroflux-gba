use native_retroflux_gba::gba::Gba;

const PORT: u32 = 0x0D00_0000;
const BUFFER: u32 = 0x0300_0000;

fn transfer(gba: &mut Gba, source: u32, dest: u32, count: u16) {
    let sys = &mut gba.sys;
    sys.dma.write_sad(3, source);
    sys.dma.write_dad(3, dest);
    sys.dma.write_count(3, count);
    sys.dma_write_control(3, 0x8000, &mut gba.cpu);
    for _ in 0..=count {
        let delay = sys.dma.first_element(sys).unwrap();
        sys.timeline.advance(delay);
        sys.dma_service(&mut gba.cpu, 0);
    }
}

fn send(gba: &mut Gba, bits: &str) {
    for (i, bit) in bits.bytes().enumerate() {
        // Only D0 is wired to the serial input.
        gba.sys.write16(
            &mut gba.cpu,
            BUFFER + 2 * i as u32,
            0xfffe | u16::from(bit - b'0'),
        );
    }
    transfer(gba, BUFFER, PORT, bits.len() as u16);
}

fn receive(gba: &mut Gba, address: &str) -> u64 {
    send(gba, &format!("11{address}0"));
    transfer(gba, PORT, BUFFER, 68);
    let mut data = 0;
    for i in 0..68 {
        let bit = gba.sys.read16(&gba.cpu, BUFFER + 2 * i);
        if i < 4 {
            assert_eq!(bit, 0, "dummy bit {i}");
        } else {
            assert!(bit <= 1);
            data = data << 1 | u64::from(bit);
        }
    }
    data
}

#[test]
fn eeprom_short_address_program_busy_and_reset() {
    let mut gba = Gba::new(vec![]);
    let data = 0x89ab_cdef_0123_4567_u64;
    send(&mut gba, &format!("10101101{data:064b}0"));
    assert_eq!(gba.sys.read16(&gba.cpu, PORT), 0);
    gba.sys.timeline.advance(115_000);
    assert_eq!(gba.sys.read16(&gba.cpu, PORT), 1);
    send(&mut gba, "111011010");
    gba.reset();
    assert_eq!(gba.sys.read16(&gba.cpu, PORT), 1);
    assert_eq!(receive(&mut gba, "101101"), data);
    assert_eq!(receive(&mut gba, "101100"), u64::MAX);
}

#[test]
fn eeprom_long_address_uses_upper_blocks_without_aliasing() {
    let mut gba = Gba::new(vec![]);
    assert_eq!(receive(&mut gba, "00001111111111"), u64::MAX);
    send(&mut gba, &format!("1000001111111111{:064b}0", 42));
    gba.sys.timeline.advance(115_000);
    assert_eq!(receive(&mut gba, "00000000111111"), u64::MAX);
    assert_eq!(receive(&mut gba, "00001111111111"), 42);
}

#[test]
fn truncated_and_invalid_commands_do_not_program_or_select_eeprom() {
    let mut gba = Gba::new(vec![]);
    let before = gba.sys.read16(&gba.cpu, PORT + 12);
    send(&mut gba, "11000000");
    send(&mut gba, "100000000");
    assert_eq!(gba.sys.read16(&gba.cpu, PORT + 12), before);
    assert_eq!(receive(&mut gba, "000000"), u64::MAX);
}

#[test]
fn trailing_clock_value_is_not_data() {
    let mut gba = Gba::new(vec![]);
    send(&mut gba, &format!("10000000{:064b}1", 42));
    gba.sys.timeline.advance(115_000);
    assert_eq!(receive(&mut gba, "000000"), 42);
}

#[test]
fn large_rom_only_decodes_the_last_256_bytes_of_ws2_as_eeprom() {
    let mut gba = Gba::new(vec![0x55; 0x100_0002]);
    send(&mut gba, "110000000");
    assert_eq!(gba.sys.read16(&gba.cpu, PORT), 0x5555);
    // The same command is still in the DMA source buffer.
    transfer(&mut gba, BUFFER, 0x0DFF_FF00, 9);
    assert_eq!(gba.sys.read16(&gba.cpu, PORT), 0x5555);
    for _ in 0..4 {
        assert_eq!(gba.sys.read16(&gba.cpu, 0x0DFF_FF00), 0);
    }
    assert_eq!(gba.sys.read16(&gba.cpu, 0x0DFF_FF00), 1);
}

#[test]
fn parallel_and_serial_detection_are_mutually_exclusive() {
    let mut gba = Gba::new(vec![]);
    gba.sys.write8(&mut gba.cpu, 0x0e00_0000, 42);
    send(&mut gba, "110000000");
    assert_eq!(gba.sys.read16(&gba.cpu, PORT + 12), 6);
    assert_eq!(gba.sys.read8(&gba.cpu, 0x0e00_0000), 42);

    let mut gba = Gba::new(vec![]);
    send(&mut gba, "110000000");
    gba.sys.write8(&mut gba.cpu, 0x0e00_0000, 42);
    assert_eq!(gba.sys.read8(&gba.cpu, 0x0e00_0000), 0);
    assert_eq!(receive(&mut gba, "000000"), u64::MAX);
}

#[test]
fn eeprom_library_selects_serial_storage_before_parallel_dma() {
    let mut rom = vec![0; 0x100];
    rom.extend_from_slice(b"EEPROM_V123\0");
    let mut gba = Gba::new(rom);
    transfer(&mut gba, BUFFER, 0x0e00_0000, 1);
    assert_eq!(receive(&mut gba, "000000"), u64::MAX);
}

#[test]
fn malformed_or_unaligned_eeprom_tags_do_not_override_bus_detection() {
    for marker in [b"EEPROM_V12?\0", b"\0EEPROM_V123"] {
        let mut rom = vec![0; 0x100];
        rom.extend_from_slice(marker);
        let mut gba = Gba::new(rom);
        gba.sys.write8(&mut gba.cpu, 0x0e00_0000, 42);
        assert_eq!(gba.sys.read8(&gba.cpu, 0x0e00_0000), 42);
    }
}
