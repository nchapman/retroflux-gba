# GBA gameplay verification

## Reference

Use [mGBA 0.10.5](https://github.com/mgba-emu/mgba/tree/26b7884bc25a5933960f3cdcd98bac1ae14d42e2)
from upstream, not an arbitrary nightly. The reference in `retroflux.toml`
was built on macOS ARM64 with Apple Clang 21.0.0 and CMake 4.5.0. From a
separate checkout at the linked commit:

```sh
cmake -S . -B build -DCMAKE_POLICY_VERSION_MINIMUM=3.5 -DCMAKE_BUILD_TYPE=Release \
  -DLIBMGBA_ONLY=ON -DBUILD_LIBRETRO=ON -DM_CORE_GB=OFF -DM_CORE_GBA=ON
cmake --build build --target mgba_libretro -j 8
shasum -a 256 build/mgba_libretro.dylib
```

Check the digest before executing. A rebuild is not necessarily byte-identical.
Do not repin to hide a difference. This external core is not part of the port;
review upstream licensing before any redistribution. No external BIOS, firmware
or existing saves. Set `mgba_use_bios=OFF` and `mgba_frameskip=0` in every plan.
The synthetic bitmap probe reported 240×160, about 59.73 Hz and 32,768 Hz
stereo. Two cold instances matched 120 frames; setting only the second to
frameskip 1 changed pixel (0,0) at frame 2. Neither test establishes game parity.

## Original `gba` baseline

The [GBA acceptance plan](acceptance/gba.json) has 50 reviewed AI routes
(148,680 frames). The expanded lock retains all 29 original entries unchanged
and adds 21 routes. All 50 matched mGBA against itself. This self-check is
separate from candidate verification.
Lab's power-on previews replaced divergent checkpoint previews where needed.
Some routes continued an earlier AI recording with `playtest --prefix-input`.
The [presets](presets/gba.json) describe new trials, not a way to recover the
exact frozen recordings. Keep the originals. Never substitute fresh trials.

## Shared gameplay

`mise run verify` rebuilds the candidate and checks **150 acceptance cases**:
`gba` plus [**shared-gba**](acceptance/shared-gba.json) (100 reviewed gameplay
routes, 512,765 steps). These are not neutral boots. Earlier parity results
cover only `gba`. The fast pilot is for triage, not a substitute for the
full gate. Always specify both IDs because case names can repeat:

```sh
mise run build:export &&
  mise run lab -- --local retroflux.local.toml suite run --suite shared-gba --case sonic-advance
```

Lab exits 0 for a match, 1 for differences and 2 for a blocked run.
Report differences without changing the recordings or pins.

### Restore on a new checkout

Configure trusted paths in `retroflux.local.toml` and set `ROM_LIBRARY` to
an absolute path to the exact cartridge library. From the port root, create
a **new** ignored workspace. Copy the recordings (do not symlink them) and
approved review from the sibling checkout. Only `roms/` is a link.

```sh
(
  set -eu
  src=../retroflux-sdk/regressions/gba
  work=.retroflux/gameplay/shared-gba
  mkdir -p .retroflux/gameplay
  mkdir "$work"
  cp -RL "$src/recordings" "$work/recordings"
  cp "$src/baseline.json" "$work/review.json"
  ln -s "${ROM_LIBRARY:?set the exact library path}" "$work/roms"
  mise run lab -- --local retroflux.local.toml suite freeze --suite shared-gba
)
```

Project freeze enforces the [approved lock digest](acceptance/shared-gba.sha256)
(`--expect-lock-sha256`). If restoration fails, check the inputs and reference
build; never repin or generate replacement trials. Restore the other suites
separately before running `mise run doctor`.

## Record and compare

From this project root, use the approved AI service in the ignored `.env`
(`RETROFLUX_DECISION_URL`). For a standalone private plan, set `plan` to a
fresh plan with `roms/` and `recordings/` beside it and `core` to the trusted
library. Use one case first:

```sh
mise run lab -- suite generate "$plan" --case sonic-advance --reference "$core" \
  --player model --env-file .env
mise run lab -- suite inspect "$plan" --reference "$core" --json > "$review"
```

Use a fresh review path. Inspect replay frames, not just hashes. Put menu
instructions in the goal; retry stalled cases in a new workspace. Freeze only
after labeling a visible gameplay event and frame. Keep private recordings,
locks and reports under `.retroflux/`; publish only plans, presets and pins.

```sh
mise run lab -- suite list
mise run verify:full
```

`verify:full` rebuilds the export and runs the following gates in order:
`doctor` checks acceptance artifacts without executing the cores. `verify`
tests the candidate, not mGBA against itself. The [transition and save
checks](../../PLAN.md#lifecycle-gates) then exercise `gba` reset, snapshot replay
and battery persistence. Use the release export at the configured path.
Report unsupported modes or unstable observations as blocked.

After verifying parity, use
`mise run bench:suite -- --suite gba --trials 3` to time the candidate export.
The pinned Lab times only the candidate by default. Append
`--paired --verify-first` to require a match before timing both cores.
