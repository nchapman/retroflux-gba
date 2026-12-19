use native_retroflux_gba::gba::{Gba, io};
use native_retroflux_gba::timeline::Event;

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

#[test]
fn starting_a_fifo_timer_shortens_the_current_cpu_run() {
    let mut gba = Gba::new(vec![0; 256]);
    let (sys, cpu) = (&mut gba.sys, &mut gba.cpu);
    io::write(sys, cpu, io::SOUNDCNT_X, 0x80);
    io::write(sys, cpu, io::SOUNDCNT_HI, 0x0300);
    sys.timeline.deschedule(Event::Audio);
    cpu.cycles = 12;
    cpu.next_event = 100;
    io::write(sys, cpu, io::TM0CNT_LO, 0xffe0);
    io::write(sys, cpu, io::TM0CNT_HI, 0x80);
    assert_eq!(cpu.next_event, 44);
}

#[test]
fn rewriting_an_enabled_sound_dma_keeps_the_fifo_destination_fixed() {
    let mut gba = Gba::new(vec![0; 256]);
    let (sys, cpu) = (&mut gba.sys, &mut gba.cpu);
    io::write(sys, cpu, io::SOUNDCNT_X, 0x80);
    io::write(sys, cpu, io::SOUNDCNT_HI, 0x0300);
    sys.write32(cpu, 0x0400_00bc, 0x0300_0000);
    sys.write32(cpu, 0x0400_00c0, 0x0400_00a0);
    // Increment/reload is ignored in FIFO mode, including on a second write.
    sys.write32(cpu, 0x0400_00c4, 0xf660_0004);
    sys.write16(cpu, 0x0400_00c6, 0xf660);
    sys.timer_tick(0, 0);
    sys.dma_service(cpu, 0);
    assert_eq!(sys.dma.channel[1].next_dest, 0x0400_00a0);
}

#[test]
fn vblank_includes_audio_already_due_in_the_same_instruction() {
    let mut gba = Gba::new(vec![0; 256]);
    // The final instruction crossed both VBlank and the end of the first
    // full mixer block. The frontend should get that block on this frame.
    gba.sys.video.vcount = 159;
    gba.sys.video.hblank_next = false;
    gba.sys.timeline.schedule(Event::Video, 1020, 0);
    gba.cpu.cycles = 1027;
    gba.run_frame();
    assert_eq!(gba.sys.audio.available(), 4);
}
