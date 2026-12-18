# Optional TASVideos diagnostics

These 5 power-on replays (80800 frames) are **not acceptance gates**.
They compare video, audio and AV timing against the pinned reference.
All cases are
reviewed excerpts, not claims of full synchronization with the original emulator.

With the private assets installed and a trusted candidate already built:

```sh
mise run verify:tas
mise run lab -- --local retroflux.local.toml suite run --suite tas-gba --case tas-sonic
```

Only the listed suites run. Reference options are frozen per plan;
the candidate uses the project mode settings.

## Sources and cut points

Shift adds (+) or removes (−) leading neutral frames only. The length
includes this adjustment. The plan labels observed milestones.

| Suite | Case | TASVideos publication and authors | Shift | Frames |
| --- | --- | --- | ---: | ---: |
| tas-gba | tas-sonic | [5137M](https://tasvideos.org/5137M) GBA Sonic Advance by Mukki & ruadath | 0 | 19800 |
| tas-gba | tas-fusion | [4404M](https://tasvideos.org/4404M) GBA Metroid Fusion by Reseren | 0 | 35000 |
| tas-gba | tas-ninja | [4303M](https://tasvideos.org/4303M) GBA Ninja Five-O by Memory | -193 | 4400 |
| tas-gba | tas-astro | [4497M](https://tasvideos.org/4497M) GBA Astro Boy: Omega Factor by Drakodan | 0 | 14400 |
| tas-gba | tas-wario-4 | [5096M](https://tasvideos.org/5096M) GBA Wario Land 4 "Normal" by Reseren | 0 | 7200 |

Each private `.retroflux/gameplay/<suite>/` contains the original
publication ZIPs under `sources/`, the game and recording files named in
the plan, and the approved `lock.json`. From the repository root,
`shasum -a 256 -c suites/gameplay/diagnostics/tas*.sha256` checks the
archives, public plans and private locks. Lab verifies replay assets.
Keep all private assets out of Git.
