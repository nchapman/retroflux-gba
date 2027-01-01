# Checking retroflux-gba

The SDK adapter in `src/lib.rs` maps options, input and AV onto the
`Gba` machine in `src/gba/mod.rs`. The ARM/Thumb CPU lives in `src/arm/`;
`src/gba/bus.rs` and `src/timeline.rs` are the access and timing boundaries.
For cartridge protocol state see `src/gba/save.rs`; for restore validation
start at `src/state.rs`. Keep host save bytes out of machine snapshots.
[Snapshot format v4](../PLAN.md#lifecycle-gates) uses `state_record!` to
encode fields in wire-list order, not Rust struct layout. Protocol tags
occupy one byte and `usize` indices use checked little-endian `u32`. The
wire tests pin a [full v4 image](../src/state/tests.rs) and exact Flash bytes.
Decode into a fresh candidate and validate before committing; never serialize
host battery bytes, persistent clock data or scratch caches.

## Audio qualification

- **Hardware fidelity.** Check the bias-dependent DAC hold and edge ordering in `src/gba/audio.rs`. Agreement with mGBA does not establish the response of the physical output circuit. Independent hardware captures are still needed.
- **Signal integrity.** Compare early and late drains of the same partial block in `src/gba/audio.rs`. Check the queue and drain average after a fresh-session restore in `src/state/tests.rs`. Measure the optional low-pass separately from the DAC.
- **Playback quality.** Capture the 32,768 Hz guest output before host conversion. Check queue depth, underruns, drops and latency separately on desktop and handheld. Level-matched listening during pause, resume and rate changes is still needed.

For an output-preserving change require identical sample counts, PCM digests
and restored output, and no new steady-state allocations. The historical
[paired calibration](https://github.com/nchapman/retroflux/blob/c3f47c0b7dec7b9ec516ce0c4f8c6b4bda75ba4e/docs/dsp.md#post-review-calibration)
measured 523,438 ns p95 per synthetic frame on `arm-iwram`.
Use that result as a reference, not a portable time limit. Recalibrate with
identical builds on the test host, then alternate base and candidate.
Investigate repeatable slowdowns outside the same-build noise on each
workload. Record intentional sound changes against a separate audio baseline.

## Public checks

Start with `mise run check`. The two lint reviews, `mise run lint:strict`
and `mise run lint:complexity`, are advisory. Inspect panic paths and large
functions in context. Explain surprising timing constants with a regression
test. For a fast path, compare against simple execution both inside its safe
window and at the first event that must stop it.

- `mise run coverage` requires at least 90% total native line coverage from
  library and integration tests with default features. CI installs `cargo-llvm-cov` 0.9.1 and
  `mise exec -- rustup component add llvm-tools-preview`. Inline tests
  contribute to the total. Look for missed branches in image validation,
  restore and device scheduling, not a target percentage.
- `mise run audit` needs `cargo-deny` (tested with 0.22.3) and current
  RustSec data. It checks advisories, licenses, duplicate versions and
  sources, including development dependencies. Inspect warnings and review
  [the policy](../deny.toml) on lockfile changes. The [export check](../tools/audit_export.py)
  requires `GPL-2.0-only` for both workspace crates and checks exact license
  expressions for locked normal and build dependencies on all targets,
  including the SDK. It does not verify source attribution,
  native libraries or binary distribution rights.

The `retroflux-libretro` development dependency brings in `retroflux-archive`.
Its ZIP and 7z readers use `libbz2-rs-sys@0.2.8` (bzip2-1.0.6) via `bzip2`;
`sevenz-rust2` also uses `ppmd-rust@1.6.0` (MIT-0 selected over CC0-1.0).
These exact-version exceptions do not extend to the export. Recheck the
license files and dependency paths on upgrades and preserve licenses and
applicable notices in vendored sources.

Install both tools before `mise run release:check`, which also needs trusted
private inputs. A public check cannot establish frozen gameplay parity.

`check` runs the Thumb single-step comparisons (`cargo test --locked --test
thumb_fast`), including stack waits at different deadlines in both work RAMs.
It also runs the benchmark and register example tests on generated inputs.
For native/export parity alone, run `cargo build --locked --workspace` then
`cargo run --locked --example export_parity`. The keypad and SRAM probes
compare normalized output, RAM and checkpoints, including writes observed
after restore, reset and importing the battery into freshly loaded sessions.
The RTC probe checks clock advancement and persistence across reset.

## Inspect register accesses during frozen gameplay

From this checkout with private [acceptance inputs](../suites/gameplay/README.md):

```sh
umask 077
mkdir -p target
mise run coverage:registers > target/registers.json
jq '.routes[] | {suite, id, frames, addresses: (.registers | length)}' target/registers.json
jq '.io.registers[] | select(.writes.count > 0 and .reads.count == 0)' target/registers.json
```

Pinned Lab verifies the complete group and pipes the private workload to
the [native runner](../examples/registers.rs). It rechecks input identities
and plays every step from a fresh load using SDK defaults. No reference,
new recordings, external saves or decision server. Keep reports private:
they include case and input identities. Use only successful output. The
runner rejects incomplete rosters, option overrides, workloads over 512 KiB
and groups over 750,000 steps. Use trusted, immutable files: the runner
preflights file sizes (64 MiB each) and limits expanded content to 64 MiB.
The core still rejects cartridges larger than its 32 MiB window. Lab's archive
and recording readers reopen paths; don't modify inputs during verification
or replay.

The window is `0x04000000–0x040003ff`. A halfword or word contributes
one observation per aligned little-endian byte lane, before CPU read
rotation or device write masking. Byte stores count just the driven lane,
not synthesized read-modify-write bytes. Includes CPU, firmware bus and DMA
accesses (including FIFO writes). Excludes direct BIOS resets, internal
updates, instruction fetches, inspection and idle detection. Folded polling
loops do not reconstruct skipped reads; counts describe executed accesses.

In `retroflux-gba.register-coverage.v1`, each route lists sorted numeric
addresses. `io.registers` combines all routes. Each direction has a `count`
and byte masks `seen_zero` and `seen_one` (bits observed clear or set at
least once). Reads include open bus; writes include ignored values. Missing
rows mean unobserved, not unused. These candidate-only observations prove
neither device effects nor reference parity. They do not affect the Rust
line coverage gate. The `registers` feature is off in ordinary builds.

## Low-pass comparison

Replacing the local Q16 step with `retroflux-dsp` at
`3e3d8a9` matched five frozen inputs with filtering on and off, but
`mise run bench:compare -- af8820e --pairs 16` showed +2.52% on `arm-iwram`
after +1.94% in eight pairs. A separate 12-pair run gave +2.39% vs +0.32%
for baseline against itself and −0.42% for changing only the dependency.
The benchmark leaves filtering **off**. This is consistent with a code
layout effect, not a measurement of filter arithmetic. Moving history to
locals or preventing inlining didn't remove the slowdown on this M4 Max
with Rust 1.99.0. We accept this synthetic benchmark cost for shared,
tested arithmetic. The filtered replay comparison showed no measurable
change (−0.09%, MAD 1.63 percentage points over 12 pairs).

## Measuring Blip drain work

```sh
mise exec -- cargo test --locked --release --lib measure_stereo_drain_work -- --ignored --nocapture
```

The [probe](../src/gba/audio/filter/drain_work.rs) runs 600 no-cartridge
frames with the real `Drain::release` and `Audio::take`. For `r` ready
samples **before** releasing `n`, each `Filter::drain` copies `r - n + 18`
`i32`s (including any unpublished pair and the impulse tail), then zeros
`n` slots. It does **not** shift the full 1,118-slot allocation. The regular
unit test seeds distinct values to check the retained, cleared and untouched
regions, including empty and one-sample drains.

| Steps | Copied per channel (range; total) | Zeroed per channel (range; total) |
| --- | ---: | ---: |
| 1–60 | 18–67; 2,412 | 80–552; 32,448 |
| 61–600 | 18–21; 10,635 | 548–552; 296,257 |

On an Apple M4 Max (Rust 1.99.0, `af8820e` plus the probe), median stereo
cost per step was **3.91 ns** for the copy alone, **45.24 ns** for copy plus
clear and **1,703 ns** for the full drain. Each of nine trials replayed the
schedule 100 times on warm, silent buffers. These are separate timings,
not additive costs or an end-to-end speedup. Frame execution, impulse
production and allocation are outside the timed loops.

Keep the contiguous layout. The isolated copy costs about 0.23% of the
full drain here. A ring would still need clean slots for accumulating taps
and would complicate contiguous tap writes and snapshot order. This result
does not cover hosts repeatedly draining tiny slices of a full backlog.

## Comparing throughput

From the root of a trusted Git checkout with a committed lockfile:

```sh
mise run bench:compare -- HEAD --pairs 4
```

This executes both revisions. Use Python 3, Git and tar on an idle machine.
Lab’s `bench-compare` builds the same self-contained
[example](../examples/bench.rs) against the selected commit and worktree
in separate release directories. Both SDK pins must support the shared
benchmark and workload APIs. It alternates order and reports the median
paired change (negative is faster), percentiles and slowest 60-step window.
Use `--json` for machine-readable comparisons or `--weighted` for total time
per frame across the selection. This harness does not implement `--windows`.

`cargo run --locked --release --example bench` runs the ARM mode 3 pixel
stream, Thumb keypad loop and ARM IWRAM loop, each with 30 warmup and 600
measured steps. The IWRAM loop mixes immediate and register shifts, carry-based
conditional instructions and word loads and stores outside the copied code.
Timing includes SDK step callbacks, not input loading or hashing. A fresh
verification pass hashes video, stereo samples, AV, final state and battery
bytes. The driver rejects changes in case order, frame counts or digests.
Repeatability is not a reference comparison.

For authorized frozen inputs, pipe a trusted Lab export directly to the
benchmark. Unlike register coverage, this accepts filtered selections:

```sh
set -o pipefail
mise run lab -- suite workload --suite gba --fast --json |
    cargo run --locked --release --example bench -- --workload
mise run lab -- suite workload --suite gba --fast --json |
    mise run bench:compare -- HEAD --pairs 4 --timeout 600 --workload -
```

Use Bash and keep the stream private: it contains local paths. Both tools
recheck the same file, frame and JSON budgets, require GBA mode and default
candidate options, and verify the exact exported archive member name
and content identity. The benchmark
preloads one route at a time and measures every recorded input from power-on
without warmup. Reports use `suite/id`, not filenames. For performance against
a reference use `bench:suite` separately.

## Profile native frame work

Use Python 3.10 or later, Git, tar and the trusted
[frozen gameplay inputs](../suites/gameplay/README.md). The mise tasks run
Lab’s `profile capture` with the GBA example’s positional window protocol and
[drilldowns](../tools/profile-drilldowns.json). Leave `RETROFLUX_LAB` unset
for the pinned Lab. For example, measure 120 frames starting at frame 1501:

```sh
mise run profile -- --suite gba --case sonic-advance --first 1501 --frames 120 \
    --output target/profiles/sonic
mise run lab -- profile explain --input target/profiles/sonic/capture.json \
    --counter cpu.thumb.dispatch
```

`--output` now names a **new directory**, not a JSON file. Lab writes
`capture.json`, `report.json`, `report.md` and `index.html` there. Without
`--output` Lab chooses a directory under `target/profiles`. Keep captures
and reports private. Omit `--case` for the selected suite, or use `--fast`
for the fast subset. Windows are one-based, default to the entire recording
and must fit every selected case. Use `--trials` to change the default three
timing runs. Shorten the interval or select fewer routes if a capture exceeds
Lab’s 32 MiB limit.

Lab exports verified inputs once. The example rechecks each workload and runs
native SDK steps with counting sinks in a normal release build. Timing excludes
loading, decoding, pre-roll and hashing. A separate `profile` release build
counts guest work step by step after the same pre-roll. Each timing and counter
pass independently verifies the **whole** recording on a fresh machine using
`bench::replay_digest`. Lab requires identical digests. This is not a reference
comparison, recording generator or parity gate.

### Sample or compare a window

```sh
mise run profile -- --suite gba --case sonic-advance --first 1501 --frames 120 \
    --sample --repeat 30 --output target/profiles/sonic-stacks
mise run profile:compare -- --base HEAD --suite gba --case sonic-advance --first 1501 \
    --frames 120 --trials 8 --output target/profiles/sonic-pair
```

`--sample` needs one `--case` and permission to attach macOS `sample` or Linux
`perf`. The separate symbol build starts fresh for each repeat. Lab keeps
only stacks rooted at `profile_window`, after pre-roll and without digest
verification. Increase `--repeat` for short windows. These samples describe
host work across the selected window, not individual frame timings.

`profile:compare` is `profile -- --compare` with the same GBA settings. It
executes **both** the trusted base commit and worktree with the current example
and their own compatible lockfiles. Lab alternates AB/BA on identical inputs,
checks full replay digests across revisions and runs `profile compare` on
`base.json` and `capture.json`. Inspect the per-route changes in the report;
negative is faster. Use at least six pairs for a verdict (default eight).
Counters and optional stacks come from the candidate only. Don’t run other
builds in `target/profile-build` or change inputs during a capture.

### Follow a counter lead

For the `arm-detail` recipe, replace the old `--arm-detail` flag with
`--counter-feature profile-arm`. This adds 23 ALU, operand and flag series.
The `profile-detail` recipe includes these and adds ARM paths, refill reasons,
row misses, invalidations, renderer paths and rejected bursts. Neither changes
the timing build. Start with a bounded capture:

```sh
mise run profile -- --counter-feature profile-detail --first 1201 --frames 480 \
    --trials 1 --output target/profiles/detail
mise run lab -- profile contrast --input target/profiles/detail/capture.json \
    --counter dist.ppu.row.compose --counter cpu.arm.dispatch \
    --counter cpu.thumb.dispatch --frames 120 --tolerance-pct 10
mise run lab -- profile breakdown --input target/profiles/detail/capture.json \
    --counter dist.cpu.arm.operand.plain
```

If a pair qualifies, compare the miss and composition distributions. More
snapshot invalidations suggest checking memory writes; a shift toward scalar
rows suggests checking renderer paths. Neither shows time saved. Reuse each
reported case, first frame and length with `profile:compare` to test a change.

Counter series describe executed work, not host time or guest hardware totals:

| Counters | Counts per native SDK step |
|---|---|
| `cpu.arm.dispatch`, `cpu.arm.iwram_dispatch`, `cpu.thumb.dispatch` | Interpreter dispatches, including condition-failed ARM instructions and BIOS instructions. The IWRAM fast path is a subset of ARM, and Thumb's actually decoded wait-loop probe instructions count as dispatches. |
| `cpu.arm.condition_failed`, `dist.cpu.arm.family.*` | Failed predicates skip the ARM match. The failures plus all selected family rows equal ARM dispatches, including IWRAM. |
| `dist.cpu.arm.alu.*` | With `profile-arm` or `profile-detail`, one operation per entry to the ARM ALU. Not all Data rows reach it: multiply, status accesses and BX do not. |
| `dist.cpu.arm.operand.*` | The same ALU entries by encoded operand: unrotated literal, rotated literal, plain register (LSL #0), fixed shift including RRX, or register-specified shift even if the amount is zero. |
| `dist.cpu.arm.flags.*` | The same ALU entries by selected flag path (set or keep), not actual changes to NZCV. These distributions are separate: they do not tell you which operation used which operand. |
| `dist.cpu.thumb.issue.*` | Every Thumb dispatch selects `Conditional` (including undefined and SWI) or `_` (sequential). This is a prefix count, not taken branches. |
| `dist.cpu.thumb.family.*` | Only sequential Thumb instructions enter this match. Its total equals the issue `_` bucket. `AlreadyIssued` must remain zero. Do not add these counts to the issue group. |
| `cpu.arm.folded_countdown_iterations`, `cpu.thumb.folded_wait_iterations` | Whole iterations skipped by the ARM countdown and Thumb stable-wait fast paths, respectively. They are not dispatches and do not include other optimizations such as BIOS bulk copies. |
| `cpu.pipeline_refills`, `cpu.halt_requests` | Explicit PC refills and HALT calls (including optimized interrupt waits); not sequential fetches, implicit refills within folded work or time spent asleep. |
| `dist.ppu.row.*` | One bucket for each visible row reaching the renderer: reset-row reuse, cache hit, forced-blank fill on a miss, or composition on a miss. Frameskip-suppressed rows are excluded; the startup step is partial. |
| `apu.dac_slots`, `apu.filter_commits`, `apu.fifo_dma_requests` | Mixer slots evaluated (even if the output queue is full), stereo filter commits, and timer-driven FIFO refill requests accepted by DMA. Startup may commit a pair without evaluating new slots. |
| `dist.dma.element.*`, `dma.bytes` | One scalar or video-burst bucket per DMA element, using transfer width for bytes. No completion-only callbacks, and no extra count for the read half of the transfer. |
| `timer.overflows`, `scheduler.callbacks` | Timer overflow handlers, including cascades, and due events dispatched by the scheduler, respectively. Cascades and bulk DMA elements are not separate scheduler callbacks. |

Additional `profile-detail` distributions:

| Counters | Counts per native SDK step |
|---|---|
| `dist.cpu.arm.path.*` | IWRAM fast path and remaining fallback dispatches, including failed predicates. Use `cpu.arm.family` for decoded classes. |
| `dist.cpu.refill.*` | One reason per explicit refill: direct branch, exchange, data result, transfer, exception or jump/firmware hand-off. |
| `dist.ppu.miss.*` | One reason per miss, **including forced blank**: invalid snapshot during display, empty row or changed register/latch key. |
| `dist.ppu.invalidate.*` | Line-zero cache decisions, not row counts: invalid/initial snapshot, background VRAM change, other VRAM or background palette change, or selective object checks. Counts the first applicable cause; object checks need not evict a row. |
| `dist.ppu.composition.*` | Indexed or scalar renderer, exactly one per composed row. |
| `dist.dma.reject.*` | First failed guard per attempted burst (inactive, boundary, address control, timing, competition, address, deadline or unsupported span). Not elements; late events bypassing the burst probe are excluded. |

All distributions retain zero buckets, so Lab can distinguish measured
inactivity from missing coverage. Select either dispatch counter in the
timeline to see its related groups. The [decoder profiling workflow](https://github.com/nchapman/retroflux/blob/b6e28c7e5c8a34e2c0f70a4aa0071c7bad9da032/docs/profiling.md#profile-a-cpu-decoder)
explains how to select contrasting cases and check a proposed optimization.
Shares describe work, not the fraction of frame time spent in a device.
