# retroflux-gba

[Download v0.1.0](https://github.com/nchapman/retroflux-gba/releases/tag/v0.1.0) · [Core installation](RELEASE.md)

A Rust Game Boy Advance emulator tested against a pinned mGBA build on
50 frozen gameplay routes (148,680 frames). See the [architecture plan](PLAN.md)
and [roadmap](ROADMAP.md) for scope and verification.

`src/gba/mod.rs` owns the machine, `src/lib.rs` adapts it to the
[Retroflux SDK](https://github.com/nchapman/retroflux/blob/5f0edbb64e400f819bf04ff0456f3364cce81fd8/CORE_SDK.md),
and `libretro/` exports the same implementation. The checks below need no
game ROMs or reference core.

This development branch uses checked CPU decoders. The SDK and Lab pin
`5f0edbb` is local: Cargo needs the revision cached or a trusted local
Retroflux checkout configured as its Git source.

## Build from source

Install [mise](https://mise.jdx.dev/), Git, Python 3 and Clang with ARMv4T
support. On Debian or Ubuntu, also install `pkg-config`, `libasound2-dev`
and `libudev-dev`. Clone the repository:

```sh
git clone https://github.com/nchapman/retroflux-gba.git
cd retroflux-gba
```

Review [mise.toml](mise.toml) before trusting it. Then install the pinned Rust
toolchain, run the public checks and build the export:

```sh
mise trust
mise install
mise run check
mise run doctor:public
mise run build:export
mise run conformance
```

`check` includes a direct SDK vs debug libretro comparison on original
keypad, RTC and SRAM probes: video, stereo samples, AV, RAM views and serialized state
across input changes, restore, host battery edits, reset and fresh loads. `doctor:public`
validates public plans and pins only. `build:export` builds the locked release
workspace. `conformance` exercises the release library with an original
probe and generates RetroArch metadata in `target/info/`.

## Run a game

Load `target/release/libretroflux_gba_libretro.dylib` (`.so` on Linux) in
a libretro frontend and open your own `.gba` file. No external BIOS is
needed. Cartridge images must fit the 32 MiB Game Pak window; banked
extensions are not supported.

With the Retroflux frontend on PATH, try the release build (Linux: use `.so`):

```sh
retroflux run --core target/release/libretroflux_gba_libretro.dylib --headless --frames 60 game.gba
```

### Cartridge clock (development builds)

An aligned `SIIRTC_V` tag followed by three digits enables the clock. It
starts at 2000-01-01 00:00:00 and runs only while the machine runs, not
while paused or closed. Games can set the calendar and time. Use a frontend
that preserves `RETRO_MEMORY_RTC` alongside save RAM across sessions. A
machine snapshot alone does not rewind either region; for deterministic
replay restore all three from the same checkpoint. See the [clock format
and limits](PLAN.md#cartridge-clock).

## Development and verification

Run `mise run lab -- suite list` to see gameplay suites. The first Lab run
builds the pinned revision with Cargo and caches it across projects. The
same local Git source requirement applies to Lab. For a trusted development build, set
`RETROFLUX_LAB` to its executable path.

See [quality checks](docs/quality.md) for coverage, dependency audits,
advisory lints, ROM-free benchmark comparisons and
[native frame profiling](docs/quality.md#profile-native-frame-work).

Read [PLAN.md](PLAN.md) and [ROADMAP.md](ROADMAP.md) before implementing devices.
Copy `retroflux.local.example.toml` to `retroflux.local.toml` for private paths.
Keep binaries, firmware, content, saves, recordings and credentials private.
Loading a core runs native code; use only trusted libraries. Set the candidate
to `target/release/libretroflux_gba_libretro.dylib` (`.so` on Linux) and
unset `RETROFLUX_LAB` for pinned release checks.

- `mise run doctor` checks local acceptance prerequisites without running
  cores. Build the release export first.
- `mise run verify` rebuilds and compares all frozen acceptance routes.
- `mise run verify:full` builds once, then runs doctor, power-on verification,
  reset and restore transitions, and battery checks in order.
- `mise run release:check` runs `check`, `doctor:public`, `audit`, `coverage`
  and `verify:full`, stopping at the first failed gate. It does not publish anything. Optional
  TAS diagnostics remain separate (`mise run verify:tas`).

See [gameplay verification](suites/gameplay/README.md) for project commands
and [release preparation](RELEASE.md) for binary qualification and packaging.

## License

Retroflux GBA is free software under the [GNU General Public License,
version 2 only](LICENSE) (`GPL-2.0-only`), without warranty. The Retroflux
starter retains its [MIT notice](NOTICE-Retroflux). See the [Blip Buffer
notice](NOTICE-blip_buf) for the audio filter's attribution, GPLv2 election
and Rust port MIT notice. No BIOS, game image or reference core is included.
