use native_retroflux_gba::gba::{Gba, KEY_A, KEY_B, io};

#[test]
fn keypad_reads_are_active_low_before_and_after_input() {
    let mut gba = Gba::new(vec![]);
    assert_eq!(io::read(&mut gba.sys, &gba.cpu, io::KEYINPUT), 0x3ff);
    gba.set_keys(KEY_A | KEY_B);
    assert_eq!(io::read(&mut gba.sys, &gba.cpu, io::KEYINPUT), 0x3fc);
    gba.set_keys(0);
    assert_eq!(io::read(&mut gba.sys, &gba.cpu, io::KEYINPUT), 0x3ff);
}

#[test]
fn keypad_irq_requires_all_selected_buttons_in_and_mode() {
    let mut gba = Gba::new(vec![]);
    io::write(
        &mut gba.sys,
        &mut gba.cpu,
        io::KEYCNT,
        0xc000 | KEY_A | KEY_B,
    );
    gba.set_keys(0);
    assert_eq!(gba.sys.reg(io::IF) & io::IRQ_KEYPAD, 0);
    gba.set_keys(KEY_A);
    assert_eq!(gba.sys.reg(io::IF) & io::IRQ_KEYPAD, 0);
    gba.set_keys(KEY_A | KEY_B);
    assert_eq!(gba.sys.reg(io::IF) & io::IRQ_KEYPAD, io::IRQ_KEYPAD);
}
