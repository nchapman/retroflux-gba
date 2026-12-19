use native_retroflux_gba::Core;
use retroflux_sdk::Content;
use retroflux_test_host::TestHost;

#[test]
fn sram_tracks_host_edits_across_frames_reset_and_fresh_load() {
    // Continuously copy the first SRAM byte to the second.
    let mut rom = [0; 0xc4];
    for (word, instruction) in rom.as_chunks_mut::<4>().0.iter_mut().zip([
        0xe3a0_040e_u32, // mov r0, #0x0e000000
        0xe5d0_1000,     // ldrb r1, [r0]
        0xe5c0_1001,     // strb r1, [r0, #1]
        0xeaff_fffc,     // b back to ldrb
    ]) {
        word.copy_from_slice(&instruction.to_le_bytes());
    }
    let load = || TestHost::<Core>::load(Content::Bytes(&rom)).unwrap();
    let mut host = load();
    let mut bytes = host.save_ram().unwrap();
    assert_eq!(bytes.len(), 128 * 1024);
    assert!(bytes.iter().all(|&b| b == 0xff));
    bytes[0x1ffff] = 0x42;
    for value in [0x12, 0x34] {
        bytes[0] = value;
        host.restore_save_ram(&bytes).unwrap();
        host.run_frames(1).unwrap();
        bytes[1] = value;
        assert_eq!(host.save_ram().unwrap(), bytes);
    }
    let state = host.capture_state().unwrap();
    bytes[0] = 0x77;
    host.restore_save_ram(&bytes).unwrap();
    host.restore_state(&state).unwrap();
    assert_eq!(host.save_ram().unwrap(), bytes);
    host.run_frames(1).unwrap();
    bytes[1] = bytes[0];
    assert_eq!(host.save_ram().unwrap(), bytes);
    host.reset().unwrap();
    assert_eq!(host.save_ram().unwrap(), bytes);
    host.run_frames(1).unwrap();
    assert_eq!(host.save_ram().unwrap(), bytes);

    let mut fresh = load();
    bytes[1] = 0;
    fresh.restore_save_ram(&bytes).unwrap();
    fresh.run_frames(1).unwrap();
    bytes[1] = bytes[0];
    assert_eq!(fresh.save_ram().unwrap(), bytes);
}
