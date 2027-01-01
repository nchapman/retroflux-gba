# Retroflux GBA

A Game Boy Advance emulator written in Rust for Retroflux and other libretro frontends.

<a id="run-a-game"></a>

## Quick start

1. Download the [v0.4.0 ZIP](https://github.com/nchapman/retroflux-gba/releases/tag/v0.4.0) for your platform.
   Check it against `SHA256SUMS` before extracting. See [installation](RELEASE.md)
   for CPU and OS requirements.
2. Load the extracted core library in your frontend. In RetroArch,
   put the library in the cores directory and the `.info` file in the core
   info directory, then choose **Load Core**.
3. Choose **Load Content** and open your own `.gba` file (up to 32 MiB).
   The core implements BIOS services internally. External BIOS boot and
   banked cartridges aren't supported. Starting without a game shows a white screen.

Use the first joypad's D-pad, A, B, L, R, Start and Select. The
[core options](PLAN.md#gba-options-outside-acceptance) control audio filtering,
opposing directions, frameskip and idle loop removal. Changing idle loop
removal requires reloading the game.

<a id="cartridge-clock-development-builds"></a>

### Saves and cartridge clock

Use in-game saves to move from v0.1.0 to v0.4.0. [Save states](PLAN.md#lifecycle-gates)
require the same cartridge, options and snapshot format (v4 since v0.2.0).
Loading a state doesn't rewind save RAM or the cartridge clock. For deterministic
replay, restore all three from the same checkpoint.

Since v0.2.0, cartridges with a word-aligned `SIIRTC_V` tag followed by three
digits have a [clock](PLAN.md#cartridge-clock). It starts at 2000-01-01
00:00:00 and advances only while the game runs. Games can set the date and
time. Use a frontend that preserves `RETRO_MEMORY_RTC` alongside save RAM.

<a id="build-from-source"></a>

## Build and test

Install [mise](https://mise.jdx.dev/), Git, Python 3 and Clang with ARMv4T
support. On Debian or Ubuntu, also install `pkg-config`, `libasound2-dev`
and `libudev-dev`. Clone the repository:

```sh
git clone https://github.com/nchapman/retroflux-gba.git
cd retroflux-gba
```

Review [mise.toml](mise.toml) before trusting it. Then install the pinned Rust
toolchain, run the public checks and build the export. These steps need
no game ROMs, BIOS or reference core:

```sh
mise trust
mise install
mise run check
mise run doctor:public
mise run build:export
mise run conformance
```

- `check` compares the SDK and debug libretro core on original keypad, RTC
  and SRAM probes. It checks video, stereo samples, AV settings, RAM and
  serialized state across input changes, restore, battery edits, reset and
  fresh loads.
- `doctor:public` validates public plans and pins only.
- `build:export` builds the locked release workspace.
- `conformance` exercises the release library with an original probe and
  generates RetroArch metadata in `target/info/`. See [Windows setup](RELEASE.md#check-the-actual-export)
  for the Lab executable requirement.

Cargo puts the core in `target/release/` as `libretroflux_gba_libretro.dylib`
(macOS), `libretroflux_gba_libretro.so` (Linux) or `retroflux_gba_libretro.dll`
(Windows). With Retroflux on PATH, run 60 frames without a window on macOS:

```sh
retroflux run --core target/release/libretroflux_gba_libretro.dylib --headless --frames 60 game.gba
```

## Development and verification

The [original `gba` baseline](ROADMAP.md) matched pinned mGBA 0.10.5 on
50 frozen gameplay routes (148,680 frames). This doesn't establish hardware
accuracy or cover clock-dependent gameplay. The earlier [F-Zero investigation](PLAN.md#gba-options-outside-acceptance)
does not exempt shared routes from audio comparison.

The [machine](src/gba/mod.rs) uses [checked CPU decoders](src/arm/).
`src/lib.rs` adapts it to the [Retroflux SDK](https://github.com/nchapman/retroflux-sdk/blob/d8d51d9d1b6ef8e4c197e51a0093dd13b701de80/CORE_SDK.md),
and `libretro/` exports the same implementation. Both use a fixed 240×160
RGB565 display and the [shared low-pass filter](docs/quality.md#low-pass-comparison).
Native hosts can pass `Load::content(Content::Bytes(&rom)).options(&choices)`
to `NativeSession::<Core>::load`. Startup choices are applied before the
first frame and do not count as live option changes.

Run `mise run lab -- suite list` to see gameplay suites. The first Lab run
builds the pinned revision with Cargo and caches it across projects.
To override it, set `RETROFLUX_LAB` to the absolute path of a trusted build.

See [quality checks](docs/quality.md) for coverage, dependency audits,
advisory lints, ROM-free benchmark comparisons and
[native frame profiling](docs/quality.md#profile-native-frame-work).

### Private gameplay checks

Read [PLAN.md](PLAN.md) and [ROADMAP.md](ROADMAP.md) before implementing devices.
Copy `retroflux.local.example.toml` to `retroflux.local.toml` for private paths.
Keep binaries, firmware, content, saves, recordings and credentials private.
Loading a core runs native code; use only trusted libraries. Set the candidate
to `target/release/libretroflux_gba_libretro.dylib` (`.so` on Linux) and
unset `RETROFLUX_LAB` for pinned release checks.

- `mise run doctor` checks local acceptance prerequisites without running
  cores. Build the release export first.
- `mise run verify` rebuilds and compares all 150 acceptance routes:
  50 `gba` and 100 [shared-gba](suites/gameplay/README.md#shared-gameplay).
- `mise run verify:full` builds once, runs doctor and power-on verification,
  then reset, restore and battery checks on `gba`.
- `mise run release:check` runs `check`, `doctor:public`, `audit`, `coverage`
  and `verify:full`, stopping at the first failure without publishing.
  Run `conformance` and [optional TAS diagnostics](suites/gameplay/diagnostics/tas.md)
  (`mise run verify:tas`) separately.

See [gameplay verification](suites/gameplay/README.md) for project commands
and [release preparation](RELEASE.md) for binary qualification and packaging.

## License

Retroflux GBA is free software under the [GNU General Public License,
version 2 only](LICENSE) (`GPL-2.0-only`), without warranty. The Retroflux
starter retains its [MIT notice](NOTICE-Retroflux). See the [Blip Buffer
notice](NOTICE-blip_buf) for the audio filter's attribution, GPLv2 election
and Rust port MIT notice. No BIOS, game image or reference core is included.
