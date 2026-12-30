# Retroflux GBA architecture

Build a deterministic Rust Game Boy Advance. Target the [pinned mGBA build](retroflux.toml)
with external BIOS use disabled and no frame skipping. Start with one reviewed
power-on route, Sonic Advance, then match all 150 routes across `gba` and
`shared-gba`. A reference self-match is not candidate parity.

## Boundaries

Keep Retroflux GB's separation of native machine, SDK adapter and libretro
export. Do not reuse the GB CPU, display schedule or boot state. Implement
independently from documented hardware behavior and measured output, not by
translating mGBA. Use [Retroflux's shared components](https://github.com/nchapman/retroflux/blob/b6e28c7e5c8a34e2c0f70a4aa0071c7bad9da032/docs/authoring-patterns.md)
for codecs, inspection and conformance where useful.

```text
native tests ───────────────┐
libretro → SDK adapter ─────┴─ Machine: power, reset, frame step, snapshots
                               ├─ ARM7TDMI: ARM/Thumb pipeline and exceptions
                               └─ System: timeline, bus, memory and I/O
                                   ├─ DMA, timers, interrupts, keypad
                                   ├─ PPU: raster, VRAM, palette and OAM
                                   ├─ APU: PSG, Direct Sound FIFOs and mixer
                                   └─ Game Pak: ROM, backup memory, peripherals
```

- **Boot and CPU.** Specify the no-external-BIOS reset state, entry PC, stack
  banks, exception vectors and SWI behavior. Test ARM and Thumb execution,
  state switches, flags, alignment, pipeline refills, IRQ entry and HALT with
  small original programs. Implement BIOS services independently as needed;
  don't distribute firmware or assume a skipped intro defines the boot state.
- **Time and memory.** Use one integer timeline at 16,777,216 cycles/s. Charge
  accesses by region, width and sequential status. Model Game Pak wait states
  and prefetch, RAM mirrors, I/O side effects and open bus. Explicitly order
  DMA, display events, timer overflows and IRQ sampling. CPU stalls don't
  pause peripherals. Peeks and physical memory inspection never advance time.
- **Video.** Model 228 lines × 1,232 cycles, including HBlank and VBlank;
  visible output is 240×160. Start with mode 3 bitmap writes to prove the
  path. Add tiled backgrounds, sprites, affine modes, priority, windows and
  blending as the pilot needs them. Preserve register-write timing; don't
  redraw a whole frame from end-of-frame state. Separate native colors from
  the exported pixel format.
- **Sound.** Schedule PSG and Direct Sound with the same clock. Timers feed
  FIFO consumption and DMA refill requests. Separate synthesis from output
  buffering; preserve sample phase and pending audio across calls. Measure
  mGBA's actual stereo batches, not just its nominal 32,768 Hz rate.
- **Host and state.** Latch host input for a step; implement active-low keys
  and keypad IRQs in the guest. Keep host persistence distinct from snapshots.
  Model SRAM, Flash and EEPROM protocols explicitly. Validate content, mode
  and state version before committing a restore, including pending transfers,
  timers, pipeline, raster and audio state. Treat sensors, link play and
  special cartridges as separate scope until deterministic fixtures exist.

## What the oracle changes

These are constraints of the pinned [mGBA 0.10.5 libretro build](suites/gameplay/README.md),
not claims about every GBA. All 50 original `gba` entries share one effective option
map. External BIOS, frameskip, Game Boy Player forcing and the audio low-pass
filter are off. Idle optimization is `Remove Known`. Don't start by adding a
loop skipper: first reproduce the visible behavior with ordinary execution.

| Evidence from the pinned source | Design decision and first test |
|---|---|
| [Reset phase](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/gba/video.c#L65-L79) and [frame completion](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/gba/video.c#L167-L190) | Without an external BIOS the display starts at line 126, 117 cycles before the scheduled HBlank event. Frame completion occurs on entry to VBlank at line 160. Test the first partial interval separately from steady-state 280,896-cycle frames. |
| [CPU run boundary](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/gba/core.c#L719-L727) and [DMA service](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/gba/dma.c#L243-L274) | A frontend step waits for a frame event with a safety bound. Keep absolute deadlines and carry instruction or transfer overrun forward. Test a DMA crossing VBlank, including when the CPU can next take an IRQ. |
| [Timer overflow](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/gba/timer.c#L13-L43) and [DMA triggers](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/gba/dma.c#L112-L153) | Timer overflow, IRQ requests, cascades, FIFO reads and DMA compete on one timeline. Test coincident timer and blanking requests; never update audio once per frame. |
| [Host input and output](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/platform/libretro/libretro.c#L545-L651) | Apply input before execution. Compare visible 240×160 pixels, not row padding. The wrapper uses a moving average of available audio to decide how much to drain. Keep the pending stereo queue and drain history in shared presentation state, not the APU or a second export scheduler. |
| [Save size](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/platform/libretro/libretro.c#L1159-L1170) and [state API](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/platform/libretro/libretro.c#L1015-L1054) | Autodetection can expose 128 KiB before the actual device is known. Don't infer a cartridge protocol from host buffer length. Test save ownership, machine restore and full-context replay independently. |

**Measured startup target.** Lab replay of the frozen Sonic Advance, Double
Dragon Advance and Kirby: Nightmare in Dream Land inputs yielded the same
stereo frame counts: 80 on step 1, 545 on steps 2–8, 546 on steps 9–10 and
32,448 total through step 60. Test counts before amplitudes, then require
exact samples. These are regression observations, not a hard-coded schedule.

**Game Pak coverage.** The original `gba` images span 4, 8 and 16 MiB. An inventory of
word-aligned save-library markers found 26 EEPROM-only, 7 SRAM-only,
5 Flash-only, one with all three and 11 without a recognized marker.
These are leads, not device verdicts. Confirm with transactions and
independent synthetic fixtures; no marker does not imply no backup storage.

## Implementation order

1. **Clock and bus first.** Give every access a timestamp, owner, address,
   width and sequential flag. A central dispatcher advances to the next
   deadline and arbitrates CPU/DMA access. Devices request work through the
   dispatcher, never by recursively running one another. Pin same-cycle order
   with collision tests. Start with a simple deterministic implementation.
2. **First frame.** Bring up ARM reset, Thumb transitions, RAM and mode 3
   with original tiny programs. Check boot phase, first pixel, AV metadata
   and the audio-count target through both adapters. Add SWIs, timers, IRQs
   and DMA in the order needed by the first divergence.
3. **One complete route.** Match Sonic Advance through the Neo Green Hill
   checkpoint at 1,620 and the endpoint at 1,920. Add tile, sprite, blending,
   sound and cartridge behavior against specific failing tests. Don't wait
   for a complete instruction set or every graphics mode to start comparing.
4. **Broaden coverage.** Run the fast set after each fix, then all 150. Group
   failures by the earliest observable disagreement. Add reset and restore
   tests at pending DMA, IRQ and audio boundaries before optimizing.

## Development loop

1. Follow [gameplay verification](suites/gameplay/README.md). Confirm both
   builds reproduce their own output. Keep the reviewed reference inputs fixed.
2. Run `mise run check` and rebuild the configured candidate with
   `mise run build:export`. Lab runs the existing binary.
3. Run `mise run lab -- --local retroflux.local.toml suite run --suite gba --case ID`
   once the suite exists. Record the last match and first differing channel,
   frame and values. Use bounded traces of cycle, PC, ARM/Thumb state, bus
   owner, address, width, DMA, IRQ and raster position to narrow it down.
   Candidate traces are clues, not proof of reference behavior.
4. Add a failing synthetic test, fix the hardware behavior and replay the
   pilot. Expand by observed device coverage, not per-game exceptions. Keep
   performance optimizations behind differential tests.

## GBA options outside acceptance

The SDK and libretro export use the same keys and values. A separate Lab
`diff` can override both cores without changing a plan or lock:

```sh
mise run lab -- diff --reference "$REFERENCE" --candidate "$CANDIDATE" \
  --reference-option mgba_use_bios=OFF \
  --reference-option mgba_frameskip=2 --candidate-option mgba_frameskip=2 \
  --reference-option mgba_audio_low_pass_filter=enabled \
  --candidate-option mgba_audio_low_pass_filter=enabled \
  --replay-input "$RECORDING" "$CONTENT"
```

| Option | Values (default first) | Behavior |
|---|---|---|
| `mgba_frameskip` | `0` through `10` | Hold the last picture for this many steps. Input, audio and emulation continue. |
| `mgba_audio_low_pass_filter` | `disabled`, `enabled` | Filter stereo output after resampling. |
| `mgba_audio_low_pass_range` | `60`; `5`–`95` in steps of `5` | Percentage of the previous filtered sample fed back per channel. |
| `mgba_allow_opposing_directions` | `no`, `yes` | Like the pinned frontend, apply the preference to keypad reads on the first live option update, not initial load. |
| `mgba_idle_optimization` | `Remove Known`, `Don't Remove` | Reload required. The former recognizes some interrupt waits; the latter keeps the CPU spinning. |

**Open idle-policy difference (bbe03bc).** With the pinned defaults, all five
F-Zero recordings outside acceptance match video and AV through the end
(17,280 frames). Both Maximum Velocity inputs first differ at frame 244,
left sample 298 (reference 0, candidate 6); all three GP Legend inputs at
frame 423, left sample 98 (134 vs 133). With each input and its content
resolved from the same private plan:

```sh
mise run lab -- diff --reference "$REFERENCE" --candidate "$CANDIDATE" \
  --reference-option mgba_use_bios=OFF --reference-option mgba_frameskip=0 \
  --compare video,audio,av --first-per-channel --replay-input "$RECORDING" "$CONTENT"
```

All five match with `Don't Remove` on both sides **or** on the candidate
alone. On the 1,920-frame route per title, switching policies within each
core changed only the candidate's audio.

A diagnostic build also matched all five by retaining the repeated `ram_poll`
state instead of calling `io::halt`, so the decoder ran every iteration of
that wait without batching. This and candidate-only `Don't Remove` both
break Metal Slug Advance at frame 549 and Super Mario Advance 4 at 644.
All four titles reach the same 16-cycle Thumb wait: aligned IWRAM halfword
load, copy mask 1 with ADD #0, AND into the copy, compare with zero and
branch back. Low registers, flags and branch PC repeat; all four encounter
it with IE `0x2001`. Suppressing just the first sleep still gave both original
F-Zero differences on the 1,920-frame routes.

Candidate timing on those short routes (cycles from power-on, default vs
spinning):

- Maximum Velocity: the pulse 1 control write at 68,169,720 vs 68,169,729
  straddles the 68,169,728 DAC boundary. The first nonzero PSG slot moves
  by 256 cycles, before any nonzero FIFO output.
- GP Legend: Timer 0 starts at the same cycle with the same 924-cycle
  period. The overflow due at 118,345,979 runs ten cycles late vs on time,
  crossing a DAC slot while both CPUs are awake. At 118,367,231 the sleeping
  CPU permits an on-time latch; spinning overruns by one cycle and misses
  the last FIFO slot. The [original deadline probe](src/gba/deadlines.rs)
  isolates that one-cycle effect against single stepping.

**Black-box discriminator (b3ad37f).** Changing only the four game-code
bytes of an original cartridge changes the pinned reference's response to
an otherwise identical wait. The probe never reads those bytes. It has
one wait, no earlier loops, no DMA or timers and only VBlank IRQs. The
handler displays the saved IRQ return address at pixel (0,0), then releases
the wait. This exposes *where* the CPU was interrupted, without audio.

Across 60 probes, exactly one of the default and spinning candidate builds
above matched each reference run for ten frames (video, audio and AV). The
other first differed at that pixel on frame 4:

- At ROM offset `0x290` the reference pixel was `#a5a200` (default) with
  the Metal Slug Advance header code, `#d6a200` (spinning) with the other
  four codes. At `0x72a` it was `#73cb08` (default) with the Super Mario
  Advance 4 code, `#a5cb08` (spinning) otherwise.
- At both F-Zero wait offsets all five codes matched spinning. Moving any
  of the four waits by one Thumb instruction in either direction also
  matched spinning for every code.

Thus neither execution history nor loop location and shape alone can
reproduce `Remove Known` for these inputs. This measures output, not the
reference's internal mechanism. Keep valid waits intact; don't add a
cartridge/address whitelist or compensate in the mixer.

<details>
<summary>Reproduce the header-only comparison</summary>

Build the [original wait probe](tests/probes/idlewait.s) with
`python3 tools/mkrom.py tests/probes/idlewait.s target/wait.gba`.
For each wait offset (`0x290`, `0x72a`, `0xc26`, `0xc2a`, and each ±2),
set `.org` to that offset minus the `0xc0` header. Use the generated
`TEST` code and separately substitute just bytes `0xac..0xaf` inclusive
from each of the four frozen cartridges into the **probe**, leaving the
checksum byte unchanged. Run the Lab `diff` above without `--replay-input`,
using `--frames 10` and the probe as content. Do not alter the originals.

The generated `TEST` cartridge at offset `0x290` exposes the unresolved
difference directly. For the spinning control add only
`--candidate-option "mgba_idle_optimization=Don't Remove"`; keep both
preset reference options unchanged. The public native test checks this
control's frame-four pixel, not a default-policy parity claim.

</details>

`Detect and Remove`, external BIOS boot/skip, Game Boy Player
forcing and the solar sensor are not supported. GB model, palette, palette
preset and SGB border options don't apply to this GBA-only core.

## Lifecycle gates

Lab reuses the frozen inputs. Run `mise run verify:full` for all gates below.
To run individually, after rebuilding and running `mise run doctor`, run
both checks on `gba` in addition to power-on `verify` across both suites:

```sh
mise run lab -- --local retroflux.local.toml suite transitions --suite gba
mise run lab -- --local retroflux.local.toml suite saves --suite gba
```

- **Transitions:** require all 50 routes to match the reference for 60
  steps after reset and replay exactly for 60 steps from a midpoint
  snapshot. Replay compares the candidate against itself, including EWRAM
  and VRAM; it does not load reference states.
- **Saves:** discover the first live change rather than assuming a midpoint
  write. Require at least 29 routes to demonstrate no battery rollback on
  state load, cold transfer to a fresh session and exact full-context replay
  including save bytes. Unchanged routes are skips, not passes.

The SDK reserves a fixed 128 KiB erased (`0xff`) buffer per cartridge. The
host owns those bytes. Identify the protocol from complete, word-aligned
library tags before relying on bus traffic. An unambiguous SRAM tag keeps
an initial write to the Flash unlock address from being lost; a Flash tag
prevents an early array read from selecting SRAM. Conflicting SRAM and
Flash tags alone still require bus detection (see `src/gba/save.rs`).
Machine state includes the protocol and any in-flight response, not the
battery image. For rewind, restore the matching battery first, then the
machine snapshot. Cold transfer checks the host boundary, not disk I/O or
in-game menu progress.

For unmarked cartridges, ordinary write-first SRAM still works. A sparse,
full-byte test ramp written to blank storage and immediately read back in
the same frame is treated as a probe for absent storage. This is a heuristic,
not a board database. It never applies to pre-existing non-erased saves.

Reset preserves VRAM and DAC history, unlike a fresh power-on. Snapshot
format v4 adds the cartridge GPIO transaction and keypad IRQ sample to the
selected options, keypad preference latch, filter history and frameskip phase.
Restore requires the same cartridge, options and format version. The decoder
validates a separate machine before committing. A rejected snapshot leaves the
SDK and [libretro export](libretro/src/tests.rs) playable with unchanged machine
state, save RAM and RTC. A frontend may still close a session on rejection.

**Last verified baseline:** all 50 original `gba` cases matched from cold load to
its expected endpoint on video, audio, AV and shutdown with no blockers.
Require ROM-free checks, native/export parity, reset, restore and persistence
checks separately. Report the build, lock digest, coverage gaps and failures.
No claim of physical hardware equivalence follows from these comparisons.

## Cartridge clock

Behavioral references reviewed: mGBA 0.10.5, revision
`26b7884bc25a5933960f3cdcd98bac1ae14d42e2` ([MPL-2.0](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/LICENSE)).
See its [GPIO protocol](https://github.com/mgba-emu/mgba/blob/26b7884bc25a5933960f3cdcd98bac1ae14d42e2/src/gba/cart/gpio.c),
`src/gba/{memory,savedata,gba,io}.c` and `src/platform/libretro/libretro.c`.
The Rust implementation is independent. The reference samples local time;
we use emulated cycles and allow guest time writes. No host time, timezone,
cartridge whitelist or mGBA save trailer is used.

- Detect an aligned `SIIRTC_Vnnn` independently of the backup chip. Expose
  halfword GPIO data, direction and read-enable at `080000C4/C6/C8`.
  Support serial reset, control, calendar and time. Reads latch once per
  command. No forced IRQ, alarm, light sensor or unmarked-board detection.
- The SDK RTC region is 12 bytes. Offsets 0–6 are binary year (00–99 from
  2000), month, day, weekday (Sunday = 0), hour (0–23), minute and second.
  Byte 7 is control (initially `0x40`), 8–10 are the little-endian divider
  modulo 16,777,216 cycles and 11 is format version 1. Invalid dates or
  versions restart at the initial epoch. Only the wire protocol uses BCD.
- Calendar, control and fraction survive reset. The v4 machine image retains
  pin state, shift position, latched reply and timeline anchor, not persistent
  storage. Match the machine image with both host regions for replay. The
  [serial tests](tests/rtc.rs) and [ARM probe](tests/probes/rtc.s) use no
  private inputs. This is not a frozen gameplay or offline-time claim.
