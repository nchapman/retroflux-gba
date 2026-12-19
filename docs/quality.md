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
stream and Thumb keypad loop, each with 30 warmup and 600 measured steps.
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
