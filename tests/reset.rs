//! Memory visible at the skipped-firmware hand-off.

use native_retroflux_gba::gba::Gba;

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
