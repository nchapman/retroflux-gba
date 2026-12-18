use native_retroflux_gba::gba::{Gba, io};

#[test]
fn master_status_reports_triggered_channels_and_ignores_written_flags() {
    let mut gba = Gba::new(vec![0; 256]);
    let (sys, cpu) = (&mut gba.sys, &mut gba.cpu);
    io::write(sys, cpu, io::SOUNDCNT_X, 0x8f);
    assert_eq!(io::read(sys, cpu, io::SOUNDCNT_X), 0x80);
    for (index, (config, value, trigger)) in [
        (0x62, 0xf000, 0x64),
        (0x68, 0xf000, 0x6c),
        (0x70, 0x80, 0x74),
        (0x78, 0xf000, 0x7c),
    ]
    .into_iter()
    .enumerate()
    {
        io::write(sys, cpu, config, value);
        io::write(sys, cpu, trigger, 0x8000);
        assert_eq!(
            io::read(sys, cpu, io::SOUNDCNT_X),
            0x80 | ((2 << index) - 1)
        );
    }
    io::write(sys, cpu, 0x70, 0);
    assert_eq!(io::read(sys, cpu, io::SOUNDCNT_X), 0x8b);
    io::write(sys, cpu, io::SOUNDCNT_X, 0);
    assert_eq!(io::read(sys, cpu, io::SOUNDCNT_X), 0);
}
