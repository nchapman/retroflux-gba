#[path = "probes/sram.rs"]
mod sram;

use native_retroflux_gba::Core;
use retroflux_sdk::{Content, Load};
use retroflux_test_host::TestHost;

#[test]
fn sram_tracks_host_edits_across_frames_reset_and_fresh_load() {
    let rom = sram::cartridge();
    let load = Load::content(Content::Bytes(&rom));
    let mut host = TestHost::<Core>::load(load).unwrap();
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

    let mut fresh = TestHost::<Core>::load(load).unwrap();
    bytes[1] = 0;
    fresh.restore_save_ram(&bytes).unwrap();
    fresh.run_frames(1).unwrap();
    bytes[1] = bytes[0];
    assert_eq!(fresh.save_ram().unwrap(), bytes);
}
