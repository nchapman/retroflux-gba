//! Tile-at-a-time background drawing for lines without mosaic. Keep the
//! two frontmost palette indices, then resolve OBJ, blending and color once.
use super::{
    BACKDROP, ENABLED_MAX, OBJ, Pixel, Renderer, System, WIDTH, affine_index, color565, contains,
    effect, half, io,
};

// High byte: existing layer order. Low byte: BG palette index. Each BG
// has a unique order, so comparing whole words gives the same priority.
const BACK: u16 = 32 << 8;

struct Backgrounds {
    top: [u16; WIDTH],
    lower: [u16; WIDTH],
    masks: [u16; WIDTH],
}

impl Backgrounds {
    fn add(&mut self, bg: usize, ctrl: u16, indices: &[u8; WIDTH], alpha: bool) {
        let order = ((ctrl & 3) * 8 + 1 + bg as u16) << 8;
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

fn pixel(palette: &[u8], value: u16) -> Pixel {
    let order = value >> 8;
    Pixel {
        order,
        layer: if value == BACK {
            BACKDROP
        } else {
            1 << ((order - 1) & 3)
        },
        color: half(palette, usize::from(value & 255) * 2),
        translucent: false,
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
fn text_row(sys: &System, bg: u32, ctrl: u16, y: usize, out: &mut [u8; WIDTH]) {
    let scroll = usize::from(sys.reg(0x10 + 4 * bg));
    let y = y + usize::from(sys.reg(0x12 + 4 * bg));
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
    let start = scroll & 7;
    out.copy_from_slice(&line[start..start + WIDTH]);
}

impl Renderer {
    fn fill_masks(&self, sys: &System, y: usize, masks: &mut [u16; WIDTH]) {
        let display = sys.reg(io::DISPCNT);
        if display & 0xe000 == 0 {
            return;
        }
        let outside = sys.reg(0x4a);
        masks.fill(outside & 63);
        if display & 0x8000 != 0 {
            for (mask, sprite) in masks.iter_mut().zip(&self.sprites) {
                if sprite.window {
                    *mask = outside >> 8 & 63;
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

    pub(super) fn compose_tiled(&mut self, sys: &System, y: usize, mode: u16, translucent: bool) {
        let blend = sys.reg(0x50);
        // A translucent OBJ can force alpha even outside a blend window,
        // but only if a second target exists. Otherwise ignore lower layers.
        let alpha = blend & 0x3f00 != 0 && (translucent || blend & 0xc0 == 0x40);
        let mut layers = Backgrounds {
            top: [BACK; WIDTH],
            lower: [BACK; WIDTH],
            masks: [0x3f; WIDTH],
        };
        self.fill_masks(sys, y, &mut layers.masks);
        let mut indices = [0; WIDTH];
        for bg in 0..4 - usize::from(mode) {
            if self.enabled[bg] != ENABLED_MAX {
                continue;
            }
            let ctrl = sys.reg(8 + bg as u32 * 2);
            if mode == 1 && bg == 2 {
                for (x, index) in indices.iter_mut().enumerate() {
                    let sx = self.sx + self.dx * x as i32;
                    let sy = self.sy + self.dy * x as i32;
                    *index = affine_index(sys, sx, sy).unwrap_or(0);
                }
            } else {
                text_row(sys, bg as u32, ctrl, y, &mut indices);
            }
            layers.add(bg, ctrl, &indices, alpha);
        }
        let palette = &sys.mem.palette;
        let fade = blend & 0x80 != 0 && sys.reg(0x54) & 31 != 0;
        if !alpha && (!fade || blend & 31 == 0) {
            let backdrop = pixel(palette, BACK);
            let faded = effect(sys, backdrop, backdrop, 32);
            for (x, out) in self.row.iter_mut().enumerate() {
                let top = layers.top[x];
                let obj = self.sprites[x]
                    .pixel
                    .filter(|obj| layers.masks[x] & OBJ != 0 && obj.order < top >> 8);
                *out = color565(match obj {
                    Some(obj) => obj.color,
                    None if top == BACK && layers.masks[x] & 32 != 0 => faded,
                    None => half(palette, usize::from(top & 255) * 2),
                });
            }
            return;
        }
        for (x, out) in self.row.iter_mut().enumerate() {
            let mask = layers.masks[x];
            let mut top = pixel(palette, layers.top[x]);
            let mut lower = pixel(palette, layers.lower[x]);
            if let Some(obj) = self.sprites[x].pixel.filter(|_| mask & OBJ != 0) {
                if obj.order < top.order {
                    lower = top;
                    top = obj;
                } else if obj.order < lower.order {
                    lower = obj;
                }
            }
            *out = color565(effect(sys, top, lower, mask));
        }
    }
}
