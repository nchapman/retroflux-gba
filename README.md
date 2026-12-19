# retroflux-gba

A Rust Game Boy Advance emulator tested against a pinned mGBA build on
50 frozen gameplay routes (148,680 frames). See the [architecture plan](PLAN.md)
and [roadmap](ROADMAP.md) for scope and verification.

`src/gba/mod.rs` owns the machine, `src/lib.rs` adapts it to the
[Retroflux SDK](https://github.com/nchapman/retroflux/blob/5d6e7f2be989b924834b4b35845e7ab20bca9784/CORE_SDK.md),
and `libretro/` exports the same implementation. The checks below need no
game ROMs or reference core.

Install mise, Python 3 and Clang with ARMv4T support (on Linux also install `pkg-config`,
`libasound2-dev` and `libudev-dev`). Review `mise.toml`, then run:

```sh
mise trust
mise install
mise run check
mise run doctor:public
mise run build:export
```

`check` includes a direct SDK vs debug libretro comparison on the original
keypad probe: video, stereo samples, AV, RAM views and serialized state
across input changes, restore, host battery edits and reset. `doctor:public`
validates public plans and pins only. `build:export` builds the locked release
workspace. Cartridge images must fit the 32 MiB Game Pak window; banked
extensions are not supported.

Run `mise run lab -- suite list` to see gameplay suites. The first Lab run
builds the pinned release with Cargo and caches it across projects. No global
install or sibling checkout is needed. For a trusted development build, set
`RETROFLUX_LAB` to its executable path.

See [quality checks](docs/quality.md) for coverage, dependency audits,
advisory lints and ROM-free benchmark comparisons.
With the Retroflux frontend on PATH, try the debug build (Linux: use `.so`):

```sh
retroflux run --core target/debug/libretroflux_gba_libretro.dylib --headless --frames 60
```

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

See [gameplay verification](suites/gameplay/README.md) for project commands.

See [v0.1 release preparation](RELEASE.md) for the original test cartridge,
export checks, RetroArch metadata and remaining distribution gates.

`NOTICE-Retroflux` covers the Retroflux starter material, not your emulator.
Choose and document a license for your work separately. Review dependencies,
reference provenance and redistribution rights before copying or publishing
anything. Both packages start with publishing disabled.
