//! Native SDK adapter for the Game Boy Advance.
#![forbid(unsafe_code)]

pub mod arm;
pub mod gba;
mod memory;
pub mod timeline;

use retroflux_sdk::{
    AvInfo, Button, Content, CoreError, CoreInfo, Emulator, FrameContext, Geometry,
    InputDescriptor, Step, StereoSample,
};

use gba::{
    KEY_A, KEY_B, KEY_DOWN, KEY_L, KEY_LEFT, KEY_R, KEY_RIGHT, KEY_SELECT, KEY_START, KEY_UP,
};

/// Joypad labels, in the SDK's virtual button order.
const INPUT_DESCRIPTORS: &[InputDescriptor] = &[
    InputDescriptor {
        port: 0,
        control: Button::B.control(),
        description: "B",
    },
    InputDescriptor {
        port: 0,
        control: Button::Y.control(),
        description: "Unused",
    },
    InputDescriptor {
        port: 0,
        control: Button::Select.control(),
        description: "Select",
    },
    InputDescriptor {
        port: 0,
        control: Button::Start.control(),
        description: "Start",
    },
    InputDescriptor {
        port: 0,
        control: Button::Up.control(),
        description: "Up",
    },
    InputDescriptor {
        port: 0,
        control: Button::Down.control(),
        description: "Down",
    },
    InputDescriptor {
        port: 0,
        control: Button::Left.control(),
        description: "Left",
    },
    InputDescriptor {
        port: 0,
        control: Button::Right.control(),
        description: "Right",
    },
    InputDescriptor {
        port: 0,
        control: Button::A.control(),
        description: "A",
    },
    InputDescriptor {
        port: 0,
        control: Button::X.control(),
        description: "Unused",
    },
    InputDescriptor {
        port: 0,
        control: Button::L.control(),
        description: "L",
    },
    InputDescriptor {
        port: 0,
        control: Button::R.control(),
        description: "R",
    },
];

/// The cartridge machine behind the native SDK and the libretro export.
pub struct Core(gba::Gba);

impl Emulator for Core {
    const INFO: CoreInfo = CoreInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        extensions: &["gba"],
        supports_no_content: true,
    };
    const INPUT_DESCRIPTORS: &'static [InputDescriptor] = INPUT_DESCRIPTORS;

    fn load(content: Content<'_>) -> Result<Self, CoreError> {
        let rom = match content {
            Content::None => Vec::new(),
            Content::Bytes(bytes) => {
                if bytes.len() < 0xC4 {
                    return Err("GBA headers are 0xC4 bytes".into());
                }
                bytes.to_vec()
            }
        };
        Ok(Self(gba::Gba::new(rom)))
    }

    fn av_info(&self) -> AvInfo {
        AvInfo {
            geometry: Geometry {
                width: gba::WIDTH as u32,
                height: gba::HEIGHT as u32,
                aspect_ratio: Some(1.5),
            },
            frames_per_second: gba::FRAME_RATE,
            sample_rate_hz: f64::from(gba::SAMPLE_RATE),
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
        self.0.set_keys(pressed);
        self.0.run_frame();
        frame.present_rgb565(
            &self.0.sys.video.output,
            gba::WIDTH as u32,
            gba::HEIGHT as u32,
            gba::WIDTH,
        )?;
        // Silence until the sound chips are modeled; the count is the frame's
        // share of the sample rate.
        let samples = vec![StereoSample { left: 0, right: 0 }; gba::SAMPLES_PER_FRAME];
        frame.write_audio(&samples)?;
        Ok(Step::Continue)
    }

    fn system_ram(&self) -> &[u8] {
        &self.0.sys.mem.ewram
    }

    fn video_ram(&self) -> &[u8] {
        &self.0.sys.mem.vram
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}
