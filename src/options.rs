//! Preferences shared by native sessions and the libretro export. Keep the
//! pinned frontend's keys and wire values, not translated menu labels.

use retroflux_sdk::{CoreError, CoreOption};

const LOW_PASS: &str = "mgba_audio_low_pass_filter";
const RANGE: &str = "mgba_audio_low_pass_range";
const OPPOSING: &str = "mgba_allow_opposing_directions";
const FRAMESKIP: &str = "mgba_frameskip";
pub(crate) const IDLE: &str = "mgba_idle_optimization";

pub(crate) const OPTIONS: &[CoreOption] = &[
    CoreOption {
        key: LOW_PASS,
        description: "Low-pass audio filter",
        default: "disabled",
        values: &["disabled", "enabled"],
    },
    CoreOption {
        key: RANGE,
        description: "Low-pass filter strength (%)",
        default: "60",
        values: &[
            "5", "10", "15", "20", "25", "30", "35", "40", "45", "50", "55", "60", "65", "70",
            "75", "80", "85", "90", "95",
        ],
    },
    CoreOption {
        key: OPPOSING,
        description: "Allow opposing directions",
        default: "no",
        values: &["no", "yes"],
    },
    CoreOption {
        key: IDLE,
        description: "Idle loop removal (reload required)",
        default: "Remove Known",
        values: &["Remove Known", "Don't Remove"],
    },
    CoreOption {
        key: FRAMESKIP,
        description: "Frames to skip after each rendered frame",
        default: "0",
        values: &["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10"],
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Settings {
    pub low_pass: bool,
    pub range: u8,
    pub allow_opposing: bool,
    pub remove_idle: bool,
    pub frameskip: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            low_pass: false,
            range: 60,
            allow_opposing: false,
            remove_idle: true,
            frameskip: 0,
        }
    }
}

crate::state::record!(Settings {
    low_pass,
    range,
    allow_opposing,
    remove_idle,
    frameskip
});

impl Settings {
    pub fn apply(&mut self, key: &str, value: &str) -> Result<(), CoreError> {
        let Some(choice) = OPTIONS
            .iter()
            .find(|o| o.key == key && o.values.contains(&value))
        else {
            return Err(format!("unsupported GBA option: {key}={value}").into());
        };
        match choice.key {
            LOW_PASS => self.low_pass = value == "enabled",
            RANGE => self.range = value.parse().map_err(|_| "invalid filter strength")?,
            OPPOSING => self.allow_opposing = value == "yes",
            IDLE => self.remove_idle = value == "Remove Known",
            FRAMESKIP => self.frameskip = value.parse().map_err(|_| "invalid frameskip")?,
            _ => return Err("unhandled GBA option".into()),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::IDLE;
    use crate::{Core, arm, gba::io};
    use retroflux_sdk::{Content, Emulator};

    // ldrh r1,[r2]; ands r1,r3; cmp r1,#0; beq loop
    const IRQ_WAIT: &[u16] = &[0x8811, 0x4019, 0x2900, 0xd0fb];

    fn poller(code: &[u16], policy: &str) -> crate::gba::Gba {
        let mut rom: Vec<_> = code.iter().flat_map(|op| op.to_le_bytes()).collect();
        rom.resize(256, 0);
        let mut core = Core::load_configured(Content::Bytes(&rom), &[(IDLE, policy)]).unwrap();
        assert!(core.set_option(IDLE, "Remove Known").is_err());
        core.reset();
        let (cpu, sys) = (&mut core.machine.cpu, &mut core.machine.sys);
        cpu.set_execution_mode(true);
        cpu.jump(sys, 0x0800_0000);
        cpu.r[2] = 0x0300_0100;
        cpu.r[3] = 1;
        sys.set_reg(io::IE, 1);
        sys.set_reg(io::IME, 1);
        sys.set_reg(io::DISPSTAT, 8);
        core.machine
    }

    #[test]
    fn dont_remove_reaches_the_same_instruction_and_cycle_as_single_stepping() {
        // A short load/compare loop and a longer IRQ flag wait can both
        // batch identical iterations. Neither may sleep or skip a deadline.
        for code in [&[0x8811, 0x2900, 0xd0fc][..], IRQ_WAIT] {
            let mut fast = poller(code, "Don't Remove");
            let mut slow = poller(code, "Don't Remove");
            for deadline in (131..1500).step_by(137) {
                fast.cpu.next_event = deadline;
                slow.cpu.next_event = deadline;
                arm::run(&mut fast.cpu, &mut fast.sys);
                while slow.cpu.cycles < deadline {
                    arm::step(&mut slow.cpu, &mut slow.sys);
                }
                assert!(!fast.cpu.halted);
                assert_eq!(fast.cpu.cycles, slow.cpu.cycles);
                assert_eq!(fast.cpu.r, slow.cpu.r);
                assert_eq!(fast.cpu.cpsr, slow.cpu.cpsr);
                assert_eq!(fast.cpu.prefetch, slow.cpu.prefetch);
            }
        }
    }

    #[test]
    fn idle_policy_survives_reset_and_controls_stable_irq_waits() {
        for (policy, sleep) in [("Remove Known", true), ("Don't Remove", false)] {
            let mut gba = poller(IRQ_WAIT, policy);
            let (cpu, sys) = (&mut gba.cpu, &mut gba.sys);
            for _ in 0..8 {
                arm::step(cpu, sys);
            }
            assert_eq!(cpu.halted, sleep, "{policy}");
        }
    }

    #[test]
    fn idle_probe_rejects_a_wrapped_pc_even_with_a_latched_rom_window() {
        let mut gba = poller(IRQ_WAIT, "Remove Known");
        gba.cpu.r[arm::PC] = 0xffff_fffe;
        gba.cpu.prefetch[0] = 0xd0fb;
        gba.cpu.cpsr |= arm::FLAG_Z;
        arm::step(&mut gba.cpu, &mut gba.sys);
        assert!(!gba.cpu.halted);
    }

    #[test]
    fn irq_wait_reloads_a_flag_changed_by_dma_after_the_load() {
        // Mark the exit (movs r4,#1) and park until VBlank.
        let code = [IRQ_WAIT, &[0x2401, 0xe7fe]].concat();
        for policy in ["Don't Remove", "Remove Known"] {
            let mut gba = poller(&code, policy);
            let (cpu, sys) = (&mut gba.cpu, &mut gba.sys);
            sys.write16(cpu, 0x0300_0200, 1);
            sys.dma.write_sad(3, 0x0300_0200);
            sys.dma.write_dad(3, cpu.r[2]);
            sys.dma.write_count(3, 1);
            sys.dma_write_control(3, 0xa000, cpu);
            // HBlank at the first taken branch: the second LDRH starts
            // before DMA, but the one-shot channel is off by the next BEQ.
            for _ in 0..4 {
                arm::step(cpu, sys);
            }
            sys.timeline
                .schedule(crate::timeline::Event::Video, cpu.cycles, 0);
            gba.run_frame();
            assert_eq!(gba.sys.read16(&gba.cpu, 0x0300_0100), 1);
            assert_eq!(gba.cpu.r[4], 1, "{policy}");
        }
    }

    #[test]
    fn irq_wait_must_keep_polling_when_dma_crosses_into_iwram() {
        let mut gba = poller(IRQ_WAIT, "Remove Known");
        let (cpu, sys) = (&mut gba.cpu, &mut gba.sys);
        cpu.r[2] = 0x0300_7ffe;
        // HBlank DMA writes first to DISPCNT, then to the watched flag via
        // the last IWRAM mirror. It need not raise a wakeup IRQ.
        sys.dma.write_sad(3, 0x0200_0000);
        sys.dma.write_dad(3, 0x0400_0000);
        sys.dma.write_count(3, 2);
        sys.dma_write_control(3, 0xa020, cpu);
        for _ in 0..8 {
            arm::step(cpu, sys);
        }
        assert!(!cpu.halted);
    }
}
