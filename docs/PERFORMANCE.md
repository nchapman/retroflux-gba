# Timing the frozen GBA routes

Use the same two trusted libretro libraries for correctness and speed. Build
in release mode, then check the pins and replay **before** timing. A benchmark
by itself does not detect missing frames, incorrect audio or idle input.

```sh
mise run build:export
mise run doctor
mise run lab -- --local retroflux.local.toml verify --json > "$verify_report"
```

For an A/B run set `lock` to the local frozen `gba` lock file and `reference`
and `candidate` to the same libraries authorized in the local configuration.
Use private paths for both reports. The named-suite benchmark measures only
the candidate by default; add `--paired --verify-first` to check for a match
before timing both cores. The explicit lock form below can also time both sides.

```sh
mise run lab -- suite bench "$lock" --reference "$reference" \
  --candidate "$candidate" --trials 3 --json > "$bench_report"
```

Check `lock_checksum` and both `core_blake3` entries against the verification
report. Use all 50 cases from frame 1 through their endpoints (148,680 frames).
Compare aggregate elapsed time, not the arithmetic mean of per-game FPS.
Rank cases by candidate minus reference `elapsed_ns` to find the most time to
recover. For profiling, select one `--case` at a time and use its
`slowest_window` to choose `--from-frame` and `--frames`. Earlier inputs
still run from power-on. Recheck the full suite after a change.

## Correctness checks for the fast paths

- [Thumb fast-path tests](../tests/thumb_fast.rs) compare waits against single
  stepping across different deadlines. Only complete iterations with identical
  registers, flags and pipeline can repeat. RAM and the display status latches
  are stable between device events; a timer can change on every instruction.
- `src/gba/video/cache.rs` checks memory changes between and within frames.
  A reused row still advances the affine and layer-enable state. Tile drawing
  is checked against scalar composition in `src/gba/video/layers.rs`.
- `src/timeline.rs` and `src/gba/dma.rs` check coincident device deadlines
  and bus arbitration. A throughput gain must not change the instruction or
  DMA element that runs across a deadline.

Reset, persistence and state restore are separate from power-on parity. Check
those with both [lifecycle gates](../PLAN.md#lifecycle-gates).
