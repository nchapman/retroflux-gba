//! Native SDK adapter for the Game Boy Advance.
#![forbid(unsafe_code)]

// Keep reason hooks (including their arguments) out of normal and summary builds.
macro_rules! profile_detail {
    ($counter:ident) => {
        #[cfg(feature = "profile-detail")]
        crate::profile::reason(crate::profile::Reason::$counter);
    };
}

pub mod arm;
pub mod gba;
mod memory;
mod options;
#[cfg(feature = "profile")]
pub mod profile;
#[cfg(feature = "registers")]
pub mod registers;
mod state;
pub mod timeline;

use sha2::{Digest, Sha256};

use retroflux_sdk::{
    AvInfo, Button, CoreError, CoreInfo, Emulator, FrameContext, Geometry, InputDescriptor,
    LoadConfig, LoadContent, PixelFormat, Step, Video,
};

use gba::{
    KEY_A, KEY_B, KEY_DOWN, KEY_L, KEY_LEFT, KEY_R, KEY_RIGHT, KEY_SELECT, KEY_START, KEY_UP,
};

/// Joypad labels, in the SDK's virtual button order.
const INPUT_DESCRIPTORS: &[InputDescriptor] = &[
    InputDescriptor::button(0, Button::B, "B"),
    InputDescriptor::button(0, Button::Y, "Unused"),
    InputDescriptor::button(0, Button::Select, "Select"),
    InputDescriptor::button(0, Button::Start, "Start"),
    InputDescriptor::button(0, Button::Up, "Up"),
    InputDescriptor::button(0, Button::Down, "Down"),
    InputDescriptor::button(0, Button::Left, "Left"),
    InputDescriptor::button(0, Button::Right, "Right"),
    InputDescriptor::button(0, Button::A, "A"),
    InputDescriptor::button(0, Button::X, "Unused"),
    InputDescriptor::button(0, Button::L, "L"),
    InputDescriptor::button(0, Button::R, "R"),
];

/// The cartridge machine behind the native SDK and the libretro export,
/// with the audio drain the reference frontend applies to it.
pub struct Core {
    machine: gba::Gba,
    drain: Drain,
    audio_pairs: Box<[[i16; 2]; gba::audio::MAX_READY as usize]>,
    content_id: [u8; 32],
}

/// How the reference frontend paces audio: each step it releases a 180-step
/// moving average of the mixer's queue depth, truncated and bounded by what
/// is queued. The average starts at a frame's nominal sample count and
/// survives a reset.
struct Drain {
    average: f32,
    filtered: [i32; 2],
}

impl Drain {
    /// Weight of the latest queue depth in the average.
    const ALPHA: f32 = 1.0 / 180.0;

    fn new() -> Self {
        Self {
            average: gba::audio::NOMINAL_SAMPLES as f32,
            filtered: [0; 2],
        }
    }

    /// One pole per channel, after resampling. Quantize the feedback on
    /// every sample, including rounding negative results toward minus infinity.
    fn filter(&mut self, samples: &mut [[i16; 2]], strength: u8) {
        let feedback = ((u32::from(strength) << 16) / 100) as u16;
        for pair in samples {
            for (sample, last) in pair.iter_mut().zip(&mut self.filtered) {
                // The snapshot stores i32 but validates a signed PCM value.
                *sample = retroflux_dsp::low_pass_q16(*last as i16, *sample, feedback);
                *last = i32::from(*sample);
            }
        }
    }

    /// Samples to release from a queue of `available` samples.
    fn release(&mut self, available: u32) -> usize {
        if available == 0 {
            return 0;
        }
        self.average = Self::ALPHA * available as f32 + (1.0 - Self::ALPHA) * self.average;
        (self.average as usize).min(available as usize)
    }
}

impl Emulator for Core {
    // Core::restore validates a detached machine and drain. Only its infallible
    // commit transfers live ROM and battery backing or replaces scratch state.
    const ATOMIC_RESTORE: bool = true;
    const INFO: CoreInfo = CoreInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        extensions: &["gba"],
        supports_no_content: true,
    };
    const INPUT_DESCRIPTORS: &'static [InputDescriptor] = INPUT_DESCRIPTORS;

    const OPTIONS: &'static [retroflux_sdk::CoreOption] = options::OPTIONS;
    const VIDEO: Video = Video::software(PixelFormat::Rgb565);

    fn set_option(&mut self, key: &str, value: &str) -> Result<(), CoreError> {
        if key == options::IDLE {
            return Err("idle loop changes require a reload".into());
        }
        let sys = &mut self.machine.sys;
        sys.settings.apply(key, value)?;
        sys.options_updated = true;
        Ok(())
    }

    fn load(content: LoadContent<'_>, config: LoadConfig<'_>) -> Result<Self, CoreError> {
        let rom = match content {
            LoadContent::Path(_) => return Err("GBA cartridges require byte content".into()),
            LoadContent::None => Vec::new(),
            LoadContent::Bytes(bytes) => {
                if bytes.len() < 0xC4 {
                    return Err("GBA headers are 0xC4 bytes".into());
                }
                if bytes.len() > gba::bus::CART_MIRROR_SIZE as usize {
                    return Err("GBA image exceeds the 32 MiB Game Pak window".into());
                }
                bytes.to_vec()
            }
        };
        let content_id = Sha256::digest(&rom).into();
        let mut machine = gba::Gba::new(rom);
        for &(key, value) in config.options() {
            machine.sys.settings.apply(key, value)?;
        }
        Ok(Self {
            content_id,
            machine,
            drain: Drain::new(),
            audio_pairs: Box::new([[0; 2]; gba::audio::MAX_READY as usize]),
        })
    }

    fn av_info(&self) -> AvInfo {
        AvInfo {
            geometry: Geometry {
                width: gba::WIDTH as u32,
                height: gba::HEIGHT as u32,
                aspect_ratio: Some(1.5),
            },
            frames_per_second: gba::FRAME_RATE,
            sample_rate_hz: f64::from(gba::audio::SAMPLE_RATE),
        }
    }

    fn run_frame(&mut self, frame: &mut FrameContext<'_>) -> Result<Step, CoreError> {
        let pad = frame.joypad(0);
        let mut pressed = 0;
        for (button, key) in [
            (Button::A, KEY_A),
            (Button::B, KEY_B),
            (Button::Select, KEY_SELECT),
            (Button::Start, KEY_START),
            (Button::Right, KEY_RIGHT),
            (Button::Left, KEY_LEFT),
            (Button::Up, KEY_UP),
            (Button::Down, KEY_DOWN),
            (Button::R, KEY_R),
            (Button::L, KEY_L),
        ] {
            if pad.pressed(button) {
                pressed |= key;
            }
        }
        let has_cartridge = !self.machine.sys.mem.rom.is_empty();
        if has_cartridge {
            self.machine.sys.mem.save.import(frame.save_ram())?;
        }
        if let Some(rtc) = &mut self.machine.sys.mem.rtc {
            let mut bytes = [0; gba::rtc::STORAGE_BYTES];
            frame.copy_rtc_into(&mut bytes)?;
            rtc.import(bytes);
        }
        self.machine.set_keys(pressed);
        self.machine.run_frame();
        if has_cartridge {
            self.machine.sys.mem.save.export(frame.save_ram())?;
        }
        if let Some(rtc) = &self.machine.sys.mem.rtc {
            frame.copy_rtc_from(&rtc.export())?;
        }
        frame.present_rgb565(
            &self.machine.sys.video.output,
            gba::WIDTH as u32,
            gba::HEIGHT as u32,
            gba::WIDTH,
        )?;
        let released = self.drain.release(self.machine.sys.audio.available());
        let pairs = &mut self.audio_pairs[..released];
        self.machine.sys.audio.take_into(pairs)?;
        let settings = self.machine.sys.settings;
        if settings.low_pass {
            self.drain.filter(pairs, settings.range);
        }
        if !pairs.is_empty() {
            frame.write_audio_pairs(pairs)?;
        }
        Ok(Step::Continue)
    }

    fn system_ram(&self) -> &[u8] {
        &self.machine.sys.mem.ewram
    }

    fn video_ram(&self) -> &[u8] {
        &self.machine.sys.mem.vram
    }

    fn save_ram_bytes(&self) -> usize {
        if self.machine.sys.mem.rom.is_empty() {
            0
        } else {
            gba::save::BATTERY_BYTES
        }
    }

    fn init_save_ram(&self, bytes: &mut [u8]) {
        bytes.fill(0xff);
    }

    fn rtc_bytes(&self) -> usize {
        if self.machine.sys.mem.rtc.is_some() {
            gba::rtc::STORAGE_BYTES
        } else {
            0
        }
    }

    fn init_rtc(&self, bytes: &mut [u8]) {
        if let Some(rtc) = &self.machine.sys.mem.rtc {
            bytes.copy_from_slice(&rtc.export());
        }
    }

    fn state_bytes(&self) -> usize {
        self.snapshot_size()
    }

    fn serialize(&self, bytes: &mut [u8]) -> Result<(), CoreError> {
        self.capture(bytes)
    }

    fn unserialize(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        self.restore(bytes)
    }

    fn reset(&mut self) -> Result<(), CoreError> {
        self.machine.reset();
        Ok(())
    }
}
