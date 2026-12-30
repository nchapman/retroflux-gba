# Game Boy Advance roadmap

The [original `gba` suite](suites/gameplay/README.md) covers 50 games and
148,680 frames. It retains the original 29 routes, including Sonic Advance:
at frame 1,620 Sonic runs over a sandy rise under three rings. The comparison
continues through the last recorded frame (1,920), not just the milestone.

## Current gates

- Match 50 `gba` and 100 `shared-gba` routes from power-on on video, audio, AV and shutdown.
- Check reset against the reference and midpoint replay against the candidate
  on every `gba` route. Require at least 29 live battery-writing routes for the
  [persistence checks](PLAN.md#lifecycle-gates).
- Check native and libretro output with the same original probes. Run the
  [performance comparison](docs/PERFORMANCE.md) only after verifying parity.

## Next steps when accuracy work resumes

**Before `shared-gba`: 50/50 `gba` routes matched.** The [register report](docs/quality.md#inspect-register-accesses-during-frozen-gameplay)
shows that all 50 routes read KEYINPUT, but only one wrote the low byte of
KEYCNT (`0x04000132`) and none read it. [Keypad probes](tests/keypad.rs) now
check IF, including held-key AND suppression and OR repeats. Recheck
frozen parity after the keypad and
[cartridge clock](PLAN.md#cartridge-clock) changes. Clock-dependent gameplay,
offline elapsed time and special boards remain outside that baseline.

Treat the [F-Zero audio differences](PLAN.md#gba-options-outside-acceptance)
as prior findings, not a waiver for shared gameplay. The [IRQ probe](tests/probes/idlewait.s)
showed that the pinned reference responds differently to identical waits
depending on cartridge header and wait location. Spinning fixes all five
non-acceptance recordings but breaks Metal Slug Advance and Super Mario
Advance 4. Keep defaults, pins and frozen inputs unchanged. Don't add a
title whitelist or compensate in the mixer.
