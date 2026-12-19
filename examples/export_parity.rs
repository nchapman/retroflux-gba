//! Compare the workspace's freshly built export with the SDK on an original probe.

use std::{env, error::Error, fs, process::Command};

use native_retroflux_gba::{
    Core,
    gba::{KEY_A, KEY_B, KEY_L, KEY_R},
};
use retroflux_compare::capture::Capture;
use retroflux_core::{Button, Control, InputSource, SaveRam, SaveState, Session, Step};
use retroflux_libretro::{Directories, LibretroCore, MemoryRegion};
use retroflux_sdk::{Content, NativeSession};

struct Pad(Button);

impl InputSource for Pad {
    fn poll(&mut self) {}

    fn state(&self, port: u32, control: Control) -> i16 {
        i16::from(port == 0 && control == self.0.control())
    }
}

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let temp = tempfile::tempdir()?;
    let rom = temp.path().join("keypad.gba");
    let build = Command::new("python3")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["tools/mkrom.py", "tests/probes/keypad.s"])
        .arg(&rom)
        .output()?;
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let mut native = NativeSession::<Core>::load(Content::Bytes(&fs::read(&rom)?))?;
    let mut left = Capture::default();
    let mut right = Capture::default();
    let mut pad = Pad(Button::A);
    let core = workspace_export()?;
    let mut export = core.start(
        &mut right.host(&mut pad),
        Some(&rom),
        Directories {
            system: temp.path().join("system"),
            save: temp.path().join("save"),
        },
    )?;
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
        pad = Pad(button);
        left.begin();
        right.begin();
        let mut a = left.host(&mut pad);
        let mut export_pad = Pad(button);
        let mut b = right.host(&mut export_pad);
        if step == 2 {
            battery[0] = 42;
            native.restore_save_ram(&mut a, &battery)?;
            export.restore_save_ram(&mut b, &battery)?;
            native.restore_state(&mut a, &state)?;
            export.restore_state(&mut b, &state)?;
        } else if step == 3 {
            native.reset()?;
            export.reset(&mut b)?;
        }
        assert_eq!(native.step(&mut a)?, Step::Continue);
        assert_eq!(export.step(&mut b)?, Step::Continue);
        // The probe continuously writes the active-low keypad to pixel zero.
        assert_eq!(&native.video_ram()[..2], &(0x3ff ^ key).to_le_bytes());
        let snapshot = native.capture_state(&mut a)?;
        assert!(
            snapshot == export.capture_state(&mut b)?,
            "snapshot step {step}"
        );
        if step == 0 {
            state = snapshot;
        }
        let mut saved = vec![0; battery.len()];
        native.read_save_ram(&mut a, &mut saved)?;
        assert!(
            saved == battery && saved == export.read_memory(&mut b, MemoryRegion::SaveRam)?,
            "battery step {step}"
        );
        assert!(
            native.video_ram() == export.read_memory(&mut b, MemoryRegion::VideoRam)?,
            "VRAM step {step}"
        );
        assert!(
            native.system_ram() == export.read_memory(&mut b, MemoryRegion::SystemRam)?,
            "EWRAM step {step}"
        );
        let a = left.finish()?;
        let b = right.finish()?;
        assert!(a.av.is_some());
        assert_eq!(a.av, b.av, "AV step {step}");
        assert!(
            !a.video.is_empty() && a.video == b.video,
            "video step {step}"
        );
        assert!(
            !a.audio.is_empty() && a.audio == b.audio,
            "audio step {step}"
        );
    }
    export.close(&mut right.host(&mut pad))?;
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
    Ok(unsafe { LibretroCore::open(library)? })
}
