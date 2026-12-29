# Checking retroflux-gba

The SDK adapter in `src/lib.rs` maps options, input and AV onto the
`Gba` machine in `src/gba/mod.rs`. The ARM/Thumb CPU lives in `src/arm/`;
`src/gba/bus.rs` and `src/timeline.rs` are the access and timing boundaries.
For cartridge protocol state see `src/gba/save.rs`; for restore validation
start at `src/state.rs`. Keep host save bytes out of machine snapshots.
Snapshots retain version 3: `state_record!` uses declaration order in each
wire list, not Rust struct layout. Protocol tags occupy one byte and `usize`
indices use checked little-endian `u32`. The wire tests pin a full image from
the previous codec and exact Flash bytes. Decode into a fresh candidate and
validate before committing; never serialize host battery bytes or scratch caches.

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

Install both tools before `mise run release:check`, which also needs trusted
private inputs. A public check cannot establish frozen gameplay parity.

`check` runs the Thumb single-step comparisons (`cargo test --locked --test
thumb_fast`), including stack waits at different deadlines in both work RAMs.
It also runs the benchmark and register example tests on generated inputs.
For native/export parity alone, run `cargo build --locked --workspace` then
`cargo run --locked --example export_parity`. The keypad and SRAM probes
compare normalized output, RAM and checkpoints, including writes observed
after restore, reset and importing the battery into freshly loaded sessions.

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
runner rejects incomplete rosters, option overrides, workloads over 256 KiB
and groups over 500,000 steps. Use trusted, immutable files: the runner
preflights file sizes (64 MiB each) and limits expanded content to 64 MiB.
The core still rejects cartridges larger than its 32 MiB window. Lab's ZIP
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
The [driver](../tools/bench_compare.py) builds the same self-contained
[example](../examples/bench.rs) against the selected commit and worktree
in separate release directories. Both SDK pins must support the shared
benchmark and workload APIs. It alternates order and reports the median
paired change (negative is faster), percentiles and slowest 60-step window.
Use `--json` for machine-readable comparisons.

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
candidate options, and select exactly one file in a ZIP. The benchmark
preloads one route at a time and measures every recorded input from power-on
without warmup. Reports use `suite/id`, not filenames. For performance against
a reference use `bench:suite` separately.

## Profile native frame work

Use Python 3.10 or later and the existing trusted
[frozen gameplay inputs](../suites/gameplay/README.md). For example, capture
120 frames starting at frame 1501 of Sonic Advance:

```sh
mise run profile -- --case sonic-advance --first 1501 --frames 120 \
    --output target/profiles/sonic/capture.json
```

Select `dist.cpu.arm.family.Data` in Lab to find the `arm-detail` recipe.
Run it on a bounded window; it adds 23 series to the counter build, not
to the release timing build. The normal capture omits these groups rather
than reporting zero events. For example:

```sh
mise run profile -- --arm-detail --first 1201 --frames 480 --trials 1 \
    --output target/profiles/alu/capture.json
mise run lab -- profile breakdown --input target/profiles/alu/capture.json \
    --counter dist.cpu.arm.operand.plain
```

Omit `--case` to profile the acceptance suite, or use `--fast` for the fast
subset. By default the window starts at step 1 and continues to each recording's
end. A specified window must fit every selected route. Use `--trials` to
choose the number of timing runs (default 3). The task refuses to replace a
capture or exceed Lab's 32 MiB capture limit. Captures identify routes and
inputs; keep them private and use only trusted, immutable workload files.

The task reuses Lab's verified workload export and the SDK workload loader. It
runs timed native SDK steps with counting sinks in a normal release build.
Loading, input decoding, pre-roll and hashing are not timed. The `profile`
feature is off by default; its hooks and storage are absent from ordinary
builds. A separate release build counts one step at a time after the same
pre-roll. After each pass, `bench::replay_digest` verifies the whole recording
on a fresh machine without running another timing trial. The task requires
identical digests across all passes. Nothing here runs a
reference, creates a recording or changes the machine's state format. This is
a diagnostic, not a parity or throughput gate.

Use the pinned Lab to render the capture or inspect a counter. Leave
`RETROFLUX_LAB` unset to use the project pin:

```sh
mise run lab -- profile report --input target/profiles/sonic/capture.json \
    --output target/profiles/sonic/report.json --html target/profiles/sonic/index.html
mise run lab -- profile breakdown --input target/profiles/sonic/capture.json \
    --counter dist.dma.element.video_burst
mise run lab -- profile explain --input target/profiles/sonic/capture.json \
    --counter cpu.thumb.dispatch
mise run lab -- profile breakdown --input target/profiles/sonic/capture.json \
    --counter dist.cpu.thumb.family.Immediate
```

Counter series describe executed work, not host time or guest hardware totals:

| Counters | Counts per native SDK step |
|---|---|
| `cpu.arm.dispatch`, `cpu.arm.iwram_dispatch`, `cpu.thumb.dispatch` | Interpreter dispatches, including condition-failed ARM instructions and BIOS instructions. The IWRAM fast path is a subset of ARM, and Thumb's actually decoded wait-loop probe instructions count as dispatches. |
| `cpu.arm.condition_failed`, `dist.cpu.arm.family.*` | Failed predicates skip the ARM match. The failures plus all selected family rows equal ARM dispatches, including IWRAM. |
| `dist.cpu.arm.alu.*` | With `--arm-detail`, one operation per entry to the ARM ALU. Not all Data rows reach it: multiply, status accesses and BX do not. |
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

All distributions retain zero buckets, so Lab can distinguish measured
inactivity from missing coverage. Select either dispatch counter in the
timeline to see its related groups. The [decoder profiling workflow](https://github.com/nchapman/retroflux/blob/5f0edbb64e400f819bf04ff0456f3364cce81fd8/docs/profiling.md#profile-a-cpu-decoder)
explains how to select contrasting cases and check a proposed optimization.
Shares describe work, not the fraction of frame time spent in a device.
