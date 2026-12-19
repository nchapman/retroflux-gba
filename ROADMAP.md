# Game Boy Advance roadmap

The [frozen baseline](suites/gameplay/README.md) now covers 50 games and
148,680 frames. It retains the original 29 routes, including Sonic Advance:
at frame 1,620 Sonic runs over a sandy rise under three rings. The comparison
continues through the last recorded frame (1,920), not just the milestone.

## Current gates

- Match all 50 routes from power-on on video, audio, AV and shutdown.
- Check reset against the reference and midpoint replay against the candidate
  on every route. Require at least 29 live battery-writing routes for the
  [persistence checks](PLAN.md#lifecycle-gates).
- Check native and libretro output with the same original probes. Run the
  [performance comparison](docs/PERFORMANCE.md) only after verifying parity.

## Next coverage

Investigate idle-loop timing outside the frozen set. Add focused tests for
new behaviors before expanding the suite again. Keep the reference settings
and reviewed inputs fixed; do not infer general compatibility from 50 routes.
