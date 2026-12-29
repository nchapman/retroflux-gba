//! Memory visible at the skipped-firmware hand-off.

use native_retroflux_gba::gba::Gba;

#[test]
fn cartridge_entry_preserves_the_firmware_bus_latch() {
    let mut rom = vec![0; 512];
    rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes());
    let mut gba = Gba::new(rom);
    for _ in 0..2 {
        assert_eq!(gba.sys.read32(&gba.cpu, 0), 0xe59e_1000);
        assert_eq!(gba.sys.read8(&gba.cpu, 0xc3), 0xe5);
        gba.sys.bios_prefetch = 0;
        gba.reset();
    }
}

#[test]
fn reset_retains_vram_but_clears_palette_oam_and_work_ram() {
    let mut gba = Gba::new(Vec::new());
    let mem = &mut gba.sys.mem;
    assert!(mem.vram.iter().all(|&byte| byte == 0));
    mem.vram.fill(0x55);
    mem.palette.fill(0x55);
    mem.oam.fill(0x55);
    mem.ewram.fill(0x55);
    mem.iwram.fill(0x55);

    gba.reset();
    let mem = &gba.sys.mem;
    assert_eq!(mem.vram.len(), 96 * 1024);
    assert!(mem.vram.iter().all(|&byte| byte == 0x55));
    for bank in [&mem.palette, &mem.oam, &mem.ewram, &mem.iwram] {
        assert!(bank.iter().all(|&byte| byte == 0));
    }
}

#[test]
fn register_ram_reset_restores_bus_and_interrupt_defaults_only_for_bit_seven() {
    use native_retroflux_gba::gba::{bios, io};
    let mut gba = Gba::new(vec![0; 512]);
    let (sys, cpu) = (&mut gba.sys, &mut gba.cpu);
    io::write(sys, cpu, io::WAITCNT, 0x4014);
    io::write(sys, cpu, io::IE, 1);
    io::write(sys, cpu, io::IME, 1);
    sys.set_reg(io::IF, 2);
    io::write(sys, cpu, io::BG2PA, 12);
    io::write(sys, cpu, io::TM0CNT_HI, 0x80);
    cpu.r[0] = 0x01;
    bios::swi(cpu, sys, bios::REGISTER_RAM_RESET);
    assert_eq!(sys.reg(io::WAITCNT), 0x4014);
    cpu.r[0] = 0x80;
    bios::swi(cpu, sys, bios::REGISTER_RAM_RESET);
    for port in [io::WAITCNT, io::IE, io::IME, io::IF, io::TM0CNT_HI] {
        assert_eq!(sys.reg(port), 0, "register {port:#x}");
    }
    assert!(!sys.mem.prefetch);
    assert_eq!(sys.reg(io::BG2PA), 0x100);
}

#[test]
fn register_ram_reset_leaves_multiplayer_for_gpio_only_when_requested() {
    use native_retroflux_gba::gba::{bios, io};
    let mut gba = Gba::new(vec![0; 512]);
    let (sys, cpu) = (&mut gba.sys, &mut gba.cpu);
    io::write(sys, cpu, io::RCNT, 0);
    io::write(sys, cpu, io::SIOCNT, 0x2000);
    io::write(sys, cpu, io::SIODATA8, 0x1234);
    cpu.r[0] = 1;
    bios::swi(cpu, sys, bios::REGISTER_RAM_RESET);
    assert_eq!(io::read(sys, cpu, io::RCNT), 0);
    assert_eq!(io::read(sys, cpu, io::SIOCNT), 0x200c);
    cpu.r[0] = 0x20;
    bios::swi(cpu, sys, bios::REGISTER_RAM_RESET);
    assert_eq!(io::read(sys, cpu, io::RCNT), 0x8000);
    assert_eq!(io::read(sys, cpu, io::SIOCNT), 4);
    assert_eq!(io::read(sys, cpu, io::SIODATA8), 0);
}

#[test]
fn soft_reset_refills_the_cartridge_pipeline_without_a_second_fetch_charge() {
    use native_retroflux_gba::gba::bios;
    let mut rom = vec![0; 512];
    rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes());
    let mut gba = Gba::new(rom);
    let (sys, cpu) = (&mut gba.sys, &mut gba.cpu);
    cpu.jump(sys, 0x0800_0100);
    let start = cpu.cycles;
    bios::swi(cpu, sys, bios::SOFT_RESET);
    assert_eq!(cpu.r[15], 0x0800_0004);
    assert_eq!(cpu.prefetch[0], 0xea00_002e);
    // ARM dispatcher at the default cartridge waits: 45 + 4 + 7 + 5.
    assert_eq!(cpu.cycles - start, 61);
}
