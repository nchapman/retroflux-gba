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

#[test]
fn acknowledged_held_key_repeats_in_or_mode_but_not_in_and_mode() {
    for mode in [0, 0x8000] {
        let mut gba = Gba::new(vec![]);
        gba.set_keys(KEY_A);
        io::write(
            &mut gba.sys,
            &mut gba.cpu,
            io::KEYCNT,
            mode | 0x4000 | KEY_A,
        );
        assert_ne!(gba.sys.reg(io::IF) & io::IRQ_KEYPAD, 0);
        io::write(&mut gba.sys, &mut gba.cpu, io::IF, io::IRQ_KEYPAD);
        gba.set_keys(KEY_A);
        assert_eq!(gba.sys.reg(io::IF) & io::IRQ_KEYPAD != 0, mode == 0);
        gba.set_keys(0);
        gba.set_keys(KEY_A);
        assert_ne!(gba.sys.reg(io::IF) & io::IRQ_KEYPAD, 0);
    }
}

#[test]
fn and_irq_rearms_when_selecting_another_held_key() {
    let mut g = Gba::new(vec![]);
    g.set_keys(KEY_A | KEY_B);
    for (mask, irq) in [(KEY_A, true), (KEY_A, false), (KEY_A | KEY_B, true)] {
        io::write(&mut g.sys, &mut g.cpu, io::IF, io::IRQ_KEYPAD);
        io::write(&mut g.sys, &mut g.cpu, io::KEYCNT, 0xc000 | mask);
        assert_eq!(g.sys.reg(io::IF) & io::IRQ_KEYPAD != 0, irq);
    }
}
