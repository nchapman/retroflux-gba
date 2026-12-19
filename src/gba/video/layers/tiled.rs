//! Indexed background drawing for tile layers and unscaled mode 4 rows.
//! Keep the two frontmost palette indices, then resolve blending and color once.
use super::{
    BACKDROP, DisplayMemory, ENABLED_MAX, OBJ, Pixel, Renderer, WIDTH, affine_index, color565,
    contains, effect, effect_mask, half, io, object_window_mask,
};

// Order in bits 10..15, OBJ translucency in bit 9, palette index in
// bits 0..8. The winning OBJ and every BG have distinct orders, so the
// minimum of two words picks the front pixel without decoding either.
const BACK: u16 = 32 << 10;
const TRANSLUCENT: u16 = 1 << 9;
const OBJ_PALETTE: u16 = 1 << 8;
const INDEX: u16 = 511;

struct Layers {
    top: [u16; WIDTH],
    lower: [u16; WIDTH],
    masks: [u16; WIDTH],
}

impl Layers {
    fn add(&mut self, bg: usize, ctrl: u16, indices: &[u8; WIDTH], alpha: bool) {
        let order = ((ctrl & 3) * 8 + 1 + bg as u16) << 10;
        let mask = 1 << bg;
        for (x, &index) in indices.iter().enumerate() {
            let visible = (index != 0) & (self.masks[x] & mask != 0);
            let pixel = if visible {
                order | u16::from(index)
            } else {
                BACK
            };
            if alpha {
                self.lower[x] = self.lower[x].min(self.top[x].max(pixel));
            }
            self.top[x] = self.top[x].min(pixel);
        }
    }
}

fn pixel(palette: &[u8; 1024], value: u16) -> Pixel {
    let order = value >> 10;
    // Each priority band has one OBJ slot followed by BG0..BG3.
    const LAYERS: [u16; 8] = [OBJ, 1, 2, 4, 8, 0, 0, 0];
    Pixel {
        order,
        layer: if value == BACK {
            BACKDROP
        } else {
            LAYERS[usize::from(order & 7)]
        },
        color: half(palette, usize::from(value & INDEX) * 2),
        translucent: value & TRANSLUCENT != 0,
    }
}

/// Expand eight 4bpp pixels. Palette banks apply only to opaque nibbles.
fn narrow(row: &[u8], bank: u8) -> [u8; 8] {
    let mut result = [0; 8];
    for (pair, byte) in result.as_chunks_mut::<2>().0.iter_mut().zip(row) {
        pair[0] = byte & 15;
        pair[1] = byte >> 4;
    }
    result.map(|v| if v == 0 { 0 } else { bank | v })
}

/// Decode complete tiles into a padded line, including the tiles partially
/// visible at the left and right edges of a scrolled background.
fn text_row(sys: &DisplayMemory<'_>, ctrl: u16, scroll: usize, y: usize) -> [u8; WIDTH + 8] {
    let large_x = usize::from(ctrl >> 14 & 1);
    let block_y = (y >> 8 & usize::from(ctrl >> 15)) << large_x;
    let map = (usize::from(ctrl >> 8 & 31) + block_y) * 2048 + ((y / 8) & 31) * 64;
    let base = usize::from(ctrl >> 2 & 3) * 0x4000;
    let wide = ctrl & 0x80 != 0;
    let stride = if wide { 8 } else { 4 };
    let vram = &sys.mem.vram;
    let mut line = [0; WIDTH + 8];
    for (i, tile) in line.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let x = scroll / 8 + i;
        let offset = map + (x >> 5 & large_x) * 2048 + (x & 31) * 2;
        let entry = half(vram, offset & 0xffff);
        let row = if entry & 0x800 != 0 { 7 - y % 8 } else { y % 8 };
        let at = base + (usize::from(entry & 1023) * 8 + row) * stride;
        if at >= 0x10000 {
            continue;
        }
        if wide {
            tile.copy_from_slice(&vram[at..at + 8]);
        } else {
            *tile = narrow(&vram[at..at + 4], (entry >> 8) as u8 & 0xf0);
        }
        if entry & 0x400 != 0 {
            tile.reverse();
        }
    }
    line
}

// Cached rows have no window boundaries. Re-read only short spans that
// start and end inside one tile; never alter the shared decoded row.
fn clip_flipped_tiles(
    sys: &DisplayMemory<'_>,
    bg: u32,
    scroll: usize,
    y: usize,
    indices: &mut [u8; WIDTH],
) {
    if sys.reg(io::DISPCNT) & 0x6000 == 0 {
        return;
    }
    let [left0, right0] = sys.reg(0x40).to_be_bytes();
    let [left1, right1] = sys.reg(0x42).to_be_bytes();
    for start in [0, left0, right0, left1, right1].map(usize::from) {
        if start >= WIDTH
            || start > 0
                && super::window(sys, start - 1, y, false).0
                    == super::window(sys, start, y, false).0
        {
            continue;
        }
        if let Some(end) = super::clipped_end(sys, y, start, scroll) {
            for (offset, index) in indices[start..end].iter_mut().enumerate() {
                *index = super::text_index(sys, bg, start + offset, y, start) as u8;
            }
        }
    }
}

impl Renderer {
    fn fill_masks(&self, sys: &DisplayMemory<'_>, y: usize, masks: &mut [u16; WIDTH]) {
        let display = sys.reg(io::DISPCNT);
        if display & 0xe000 == 0 {
            return;
        }
        let outside = sys.reg(0x4a);
        masks.fill(outside & 63);
        if display & 0x8000 != 0 {
            let inside = object_window_mask(sys);
            for (mask, sprite) in masks.iter_mut().zip(&self.sprites) {
                if sprite.window {
                    *mask = inside;
                }
            }
        }
        // WIN0 wins overlaps. Each rectangle contributes at most two spans.
        for i in [1, 0] {
            if display & (0x2000 << i) == 0 || !contains(sys.reg(0x44 + 2 * i), y) {
                continue;
            }
            let mask = sys.reg(0x48) >> (8 * i) & 63;
            let [start, end] = sys.reg(0x40 + 2 * i).to_be_bytes().map(usize::from);
            if start <= end {
                masks[start.min(WIDTH)..end.min(WIDTH)].fill(mask);
            } else {
                masks[start.min(WIDTH)..].fill(mask);
                masks[..end.min(WIDTH)].fill(mask);
            }
        }
    }

    pub(super) fn compose_indexed(
        &mut self,
        sys: &DisplayMemory<'_>,
        y: usize,
        mode: u16,
        translucent: bool,
    ) {
        let blend = sys.reg(0x50);
        // A translucent OBJ can force alpha even outside a blend window,
        // but only if a second target exists. Otherwise ignore lower layers.
        let fade = blend & 0x80 != 0 && sys.reg(0x54) & 31 != 0;
        let weights = sys.reg(0x52);
        let identity = weights & 0x1f10 == 0x10;
        // A backdrop target can only blend over the backdrop itself. Resolve
        // that constant once. Neutral alpha still overrides brightness.
        let alpha = blend & 0x3f00 != 0
            && (translucent || (blend & 0xc0 == 0x40 && blend & 31 != 0))
            && (!identity || fade);
        let mut layers = Layers {
            top: [BACK; WIDTH],
            lower: [BACK; WIDTH],
            masks: [0x3f; WIDTH],
        };
        self.fill_masks(sys, y, &mut layers.masks);
        for (x, sprite) in self.sprites[..WIDTH].iter().enumerate() {
            layers.top[x] = if (sprite.index != 0) & (layers.masks[x] & OBJ != 0) {
                (u16::from(sprite.order) << 10)
                    | (u16::from(sprite.translucent) * TRANSLUCENT)
                    | OBJ_PALETTE
                    | u16::from(sprite.index)
            } else {
                BACK
            };
        }
        let mut indices = [0; WIDTH];
        let backgrounds = match mode {
            0 => 0..4,
            1 => 0..3,
            _ => 2..3,
        };
        for bg in backgrounds {
            if self.enabled[bg] != ENABLED_MAX {
                continue;
            }
            let ctrl = sys.reg(8 + bg as u32 * 2);
            if mode == 4 {
                let page = if sys.reg(io::DISPCNT) & 16 != 0 {
                    0xa000
                } else {
                    0
                };
                let at = page + (self.sy >> 8) as usize * WIDTH;
                indices.copy_from_slice(&sys.mem.vram[at..at + WIDTH]);
            } else if mode == 1 && bg == 2 {
                for (x, index) in indices.iter_mut().enumerate() {
                    let sx = self.sx + self.dx * x as i32;
                    let sy = self.sy + self.dy * x as i32;
                    *index = affine_index(sys, ctrl, sx, sy).unwrap_or(0);
                }
            } else {
                let scroll = usize::from(sys.reg(0x10 + 4 * bg as u32));
                let line = y + usize::from(sys.reg(0x12 + 4 * bg as u32));
                self.cache
                    .text_row(bg, ctrl, scroll, line, &mut indices, || {
                        text_row(sys, ctrl, scroll, line)
                    });
                clip_flipped_tiles(sys, bg as u32, scroll, y, &mut indices);
            }
            layers.add(bg, ctrl, &indices, alpha);
        }
        let palette = &sys.mem.palette.as_chunks::<1024>().0[0];
        if !alpha && (!fade || blend & 31 == 0) {
            let backdrop = pixel(palette, BACK);
            let faded = effect(sys, backdrop, backdrop, 32);
            if faded == backdrop.color {
                for (out, top) in self.row.iter_mut().zip(layers.top) {
                    *out = color565(half(palette, usize::from(top & INDEX) * 2));
                }
                return;
            }
            for (x, out) in self.row.iter_mut().enumerate() {
                let top = layers.top[x];
                let color = half(palette, usize::from(top & INDEX) * 2);
                *out = color565(
                    if (top == BACK) & (effect_mask(layers.masks[x], BACKDROP) & 32 != 0) {
                        faded
                    } else {
                        color
                    },
                );
            }
            return;
        }
        for (x, out) in self.row.iter_mut().enumerate() {
            let top = pixel(palette, layers.top[x]);
            let mask = effect_mask(layers.masks[x], top.layer);
            *out = if top.translucent || ((blend & top.layer != 0) & (mask & 32 != 0)) {
                let lower = pixel(palette, layers.lower[x]);
                color565(effect(sys, top, lower, mask))
            } else {
                color565(top.color)
            };
        }
    }
}
