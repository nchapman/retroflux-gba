//! Compare the workspace's freshly built export with the SDK on original probes.

use std::{env, error::Error, fs, process::Command};

use native_retroflux_gba::{
    Core,
    gba::{KEY_A, KEY_B, KEY_L, KEY_R},
};
use retroflux_compare::{
    Channel,
    parity::{Parity, buttons},
};
use retroflux_libretro::{Directories, LibretroCore, LibretroSession, MemoryRegion};
use retroflux_sdk::{Button, Content, CoreError, NativeSession};

#[path = "../tests/probes/sram.rs"]
mod sram;

fn load(temp: &tempfile::TempDir, name: &str) -> Result<Parity<Core, LibretroSession>, CoreError> {
    let rom = temp.path().join(name);
    let native = NativeSession::<Core>::load(Content::Bytes(&fs::read(&rom)?))?;
    let core = workspace_export()?;
    Ok(Parity::start(native, |host| {
        core.start(
            host,
            Some(&rom),
            Directories {
                system: temp.path().join("system"),
                save: temp.path().join("save"),
            },
        )
    })?)
}

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let temp = tempfile::tempdir()?;
    build_probe(&temp, "keypad")?;
    let mut pair = load(&temp, "keypad.gba")?;
    let mut state = Vec::new();
    let mut battery = vec![0xff; 128 * 1024];
    for (step, (button, key)) in [
        (Button::A, KEY_A),
        (Button::B, KEY_B),
        (Button::R, KEY_R),
        (Button::L, KEY_L),
    ]
    .into_iter()
    .enumerate()
    {
        if step == 2 {
            battery[0] = 42;
            pair.restore_battery(&battery)?;
            pair.restore(&state)?;
            assert!(pair.checkpoint()? == state);
        } else if step == 3 {
            pair.reset(LibretroSession::reset)?;
        }
        assert!(pair.battery()? == battery, "battery before step {step}");
        let output = pair.step(buttons(&[(0, button)]))?;
        assert!(output.av.is_some());
        assert!(!output.video.is_empty() && !output.audio.is_empty());
        let snapshot = pair.checkpoint()?;
        if step == 0 {
            state = snapshot;
        }
        let saved = pair.memory(Channel::Save, |s, h| {
            s.read_memory(h, MemoryRegion::SaveRam)
        })?;
        assert!(saved == battery, "battery step {step}");
        let vram = pair.memory(Channel::Vram, |s, h| {
            s.read_memory(h, MemoryRegion::VideoRam)
        })?;
        // The probe continuously writes the active-low keypad to pixel zero.
        assert_eq!(&vram[..2], &(0x3ff ^ key).to_le_bytes());
        pair.memory(Channel::System, |s, h| {
            s.read_memory(h, MemoryRegion::SystemRam)
        })?;
    }
    pair.close(LibretroSession::close)?;
    clock(&temp)?;
    persistence(&temp)
}

fn build_probe(temp: &tempfile::TempDir, name: &str) -> Result<(), CoreError> {
    let rom = temp.path().join(format!("{name}.gba"));
    let build = Command::new("python3")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .arg("tools/mkrom.py")
        .arg(format!("tests/probes/{name}.s"))
        .arg(&rom)
        .output()?;
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    Ok(())
}

fn clock(temp: &tempfile::TempDir) -> Result<(), CoreError> {
    build_probe(temp, "rtc")?;
    let mut pair = load(temp, "rtc.gba")?;
    let before = pair.memory(Channel::Rtc, |s, h| s.read_memory(h, MemoryRegion::Rtc))?;
    assert_eq!(before.len(), 12);
    pair.step(buttons(&[]))?;
    let ram = pair.memory(Channel::System, |s, h| {
        s.read_memory(h, MemoryRegion::SystemRam)
    })?;
    assert_eq!(ram[0], 0x40);
    let after = pair.rtc()?;
    assert_ne!(before, after);
    let state = pair.checkpoint()?;
    pair.step(buttons(&[]))?;
    let later = pair.rtc()?;
    assert_ne!(after, later);
    let end = pair.checkpoint()?;

    // The divider lives in the host RTC, not the machine checkpoint.
    pair.reset(LibretroSession::reset)?;
    assert_eq!(pair.rtc()?, later);
    pair.restore(&state)?;
    assert_eq!(pair.rtc()?, later);
    pair.restore_rtc(&after)?;
    pair.step(buttons(&[]))?;
    assert_eq!(pair.rtc()?, later);
    assert!(pair.checkpoint()? == end);
    pair.close(LibretroSession::close)?;
    Ok(())
}

fn persistence(temp: &tempfile::TempDir) -> Result<(), CoreError> {
    fs::write(temp.path().join("sram.gba"), sram::cartridge())?;
    let mut pair = load(temp, "sram.gba")?;
    let mut expected = vec![0xff; 128 * 1024];
    assert!(pair.battery()? == expected);
    let state = pair.checkpoint()?;
    expected[0] = 0x34;
    expected[0x1ffff] = 0x42;
    pair.restore_battery(&expected)?;
    pair.step(buttons(&[]))?;
    expected[1] = expected[0];
    let saved = pair.battery()?;
    assert!(saved == expected);
    pair.restore(&state)?;
    assert!(pair.battery()? == saved);
    pair.reset(LibretroSession::reset)?;
    assert!(pair.battery()? == saved);
    pair.close(LibretroSession::close)?;

    let mut fresh = load(temp, "sram.gba")?;
    fresh.restore_battery(&saved)?;
    fresh.step(buttons(&[]))?;
    assert!(fresh.battery()? == expected);
    fresh.checkpoint()?;
    fresh.close(LibretroSession::close)?;
    Ok(())
}

#[allow(
    unsafe_code,
    reason = "Load only the workspace export for the ABI check"
)]
fn workspace_export() -> Result<LibretroCore, Box<dyn Error + Send + Sync>> {
    let library = env::current_exe()?
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join(format!(
            "{}retroflux_gba_libretro{}",
            env::consts::DLL_PREFIX,
            env::consts::DLL_SUFFIX
        ));
    // SAFETY: `check` builds this workspace's trusted SDK export alongside
    // the example. It implements the synchronous libretro ABI on this thread.
    // Sessions never overlap. The SDK export drops its session and resets
    // callback state at deinit; this core owns no background workers.
    Ok(unsafe { LibretroCore::open_reusable(library)? })
}
