# Tiled video diagnostics

The scanline renderer in `src/gba/video.rs` samples display state at HBlank.
`video/layers.rs` composes mode 0 text layers and mode 1 BG0/BG1 text plus
BG2 affine tiles with OBJ, windows, color effects and the backdrop. Mode 1
uses a flat map of byte tile indices. BG2X/Y are signed 20.8 reference
coordinates; signed 8.8 PA/PC advance across a line and PB/PD advance the
reference between lines. Out-of-map coordinates are transparent unless
BG2CNT requests wrapping. Mode 2 composes BG2 and BG3 with independent
transforms. The [renderer test](../src/gba/video/layers.rs) checks that
reloading BG2's reference leaves BG3's line displacement intact.

Affine objects select a matrix from the fourth halfwords of four OAM
entries. Transform the displacement from the center of the display bounds
into texture coordinates, then clip to the original texture. Double-size
expands only the display bounds. Non-affine objects still use flips.

Modes 3–5 feed BG2 through the same compositor, so windows, OBJ priority
and effects also apply to bitmap pixels. Mode 3 uses a single 240 × 160
page of direct colors. Modes 4 and 5 select pages at offsets 0 and `0xA000`:
240 × 160 palette indices (zero is transparent) or 160 × 128 direct colors.
OBJ tile numbers below 512 overlap bitmap storage and are unavailable.

## Regression probes

- `bitmap`: Mode 4 page selection, affine scaling, transparent indices,
  darkening and an opaque sprite from the upper OBJ tile range.
- `videoaffine`: Mode 1, negative horizontal step and fractional shear,
  a nonzero map byte, transparent texels over text, and a mid-frame switch
  from clipping to wrapping.
- `videoobj`: Two objects sharing a signed quarter-turn transform, including
  one with double-size bounds crossing the left screen edge.

The reference expectations in `tests/probes/expected` cover six presentations
per probe. Hash the 240 × 160 little-endian RGB565 words without row padding,
not the converted BMP. The existing `layers` probe covers mode 0 scrolling,
flips, an ordinary OBJ and windowed darkening.

## Frozen video replay

Use the `gba` acceptance case `sonic-advance`, not the TAS diagnostic. From
power-on, apply one recording step per `retro_run`. A v1 recording step is
40 bytes; the first little-endian halfword is player one's libretro button
mask. The mask query ID is **256**. Returning zero for that query leaves the
language screen idle and can yield a false match. Compare the raw visible
rows on the same one-based step, including any repeated presentations.

The original five-frame lead at step 49 came from polling Flash during
save initialization. Returning the programmed byte immediately let the
CPU finish early and switch DISPCNT to `0x0040`. Modeling Flash busy
periods resolved the transition without shifting frames or changing the
renderer. The video-only diagnostic matched all 1,920 steps at their
original indices.

For the normal comparison including audio and AV settings, build the
configured release candidate, then run:

```sh
mise run lab -- --local retroflux.local.toml suite run --suite gba --case sonic-advance
```
