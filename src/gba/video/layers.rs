//! Tile lookup and per-pixel composition for tiled backgrounds and OBJ.
mod tiled;

use super::{DisplayMemory, ENABLED_MAX, Renderer, color565, io};
use crate::gba::{HEIGHT, WIDTH};

const OBJ: u16 = 1 << 4;
const BACKDROP: u16 = 1 << 5;

#[derive(Clone, Copy)]
struct Pixel {
    color: u16,
    layer: u16,
    order: u16,
    translucent: bool,
}

fn half(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn tile_index(data: &[u8], at: usize, x: usize, wide: bool, bank: usize) -> usize {
    if wide {
        return usize::from(data[at + x]);
    }
    let index = usize::from(data[at + x / 2] >> (4 * (x & 1)) & 15);
    if index == 0 { 0 } else { bank * 16 + index }
}

/// Mosaic groups screen pixels before scrolling or affine transformation.
fn block_origin(sys: &DisplayMemory<'_>, ctrl: u16, x: usize, y: usize) -> (usize, usize) {
    if ctrl & 0x40 == 0 {
        return (x, y);
    }
    let size = usize::from(sys.reg(0x4c));
    (x - x % ((size & 15) + 1), y - y % ((size >> 4 & 15) + 1))
}

// A flipped tile clipped at both ends of a window span is read backwards
// from the count of visible texels, not from the unclipped tile edge.
fn clipped_end(sys: &DisplayMemory<'_>, y: usize, start: usize, scroll: usize) -> Option<usize> {
    let offset = (start + scroll) & 7;
    if offset == 0 || sys.reg(io::DISPCNT) & 0x6000 == 0 {
        return None;
    }
    let region = window(sys, start, y, false).0;
    (start + 1..start + 8 - offset).find(|&x| x == WIDTH || window(sys, x, y, false).0 != region)
}

fn text_index(sys: &DisplayMemory<'_>, bg: u32, x: usize, y: usize, span_start: usize) -> usize {
    let ctrl = sys.reg(8 + 2 * bg);
    let screen_y = y;
    let (x, y) = block_origin(sys, ctrl, x, y);
    let scroll = usize::from(sys.reg(0x10 + 4 * bg));
    // At a rectangular window edge the renderer reloads a partial mosaic
    // block from a two-tile span. A sample two tiles back aliases the
    // current tile, retaining its column. Subsequent blocks are unaffected.
    let x = if x < span_start && (span_start + scroll) / 8 == (x + scroll) / 8 + 2 {
        x + 16
    } else {
        x
    };
    let x = (x + scroll) & 511;
    let y = (y + usize::from(sys.reg(0x12 + 4 * bg))) & 511;
    let large_x = usize::from(ctrl >> 14 & 1);
    let block = (x >> 8 & large_x) + ((y >> 8 & usize::from(ctrl >> 15)) << large_x);
    let map = usize::from(ctrl >> 8 & 31) + block;
    let offset = map * 2048 + ((y / 8) & 31) * 64 + ((x / 8) & 31) * 2;
    let vram = &sys.mem.vram;
    let entry = half(vram, offset & 0xffff);
    let col = if entry & 0x400 == 0 {
        x % 8
    } else if let Some(end) = clipped_end(sys, screen_y, span_start, scroll) {
        (end + scroll - 1).wrapping_sub(x) & 7
    } else {
        7 - x % 8
    };
    let row = if entry & 0x800 != 0 { 7 - y % 8 } else { y % 8 };
    let wide = ctrl & 0x80 != 0;
    let base = usize::from(ctrl >> 2 & 3) * 0x4000;
    let line = usize::from(entry & 1023) * 8 + row;
    let at = base + line * if wide { 8 } else { 4 };
    if at >= 0x10000 {
        return 0;
    }
    tile_index(vram, at, col, wide, usize::from(entry >> 12))
}

fn text(sys: &DisplayMemory<'_>, bg: u32, x: usize, y: usize, span_start: usize) -> Option<Pixel> {
    let ctrl = sys.reg(8 + 2 * bg);
    let index = text_index(sys, bg, x, y, span_start);
    (index != 0).then(|| Pixel {
        color: half(&sys.mem.palette, index * 2),
        layer: 1 << bg,
        order: (ctrl & 3) * 8 + 1 + bg as u16,
        translucent: false,
    })
}

/// Each tiled affine layer has a flat byte map, 8-bit texels and a square extent.
fn affine_index(sys: &DisplayMemory<'_>, ctrl: u16, sx: i32, sy: i32) -> Option<u8> {
    let side = 128_usize << (ctrl >> 14);
    let x = (sx >> 8) as usize;
    let y = (sy >> 8) as usize;
    if ctrl & 0x2000 == 0 && (x >= side || y >= side) {
        return None;
    }
    let (x, y) = (x % side, y % side);
    let map = usize::from(ctrl >> 8 & 31) * 2048;
    let offset = map + y / 8 * (side / 8) + x / 8;
    let tile = usize::from(sys.mem.vram[offset & 0xffff]);
    let base = usize::from(ctrl >> 2 & 3) * 0x4000;
    let at = base + tile * 64 + y % 8 * 8 + x % 8;
    Some(sys.mem.vram[at & 0xffff])
}

fn affine(
    sys: &DisplayMemory<'_>,
    sx: i32,
    sy: i32,
    bg: usize,
    screen_x: usize,
    phase: &mut usize,
) -> Option<Pixel> {
    // Only an in-bounds sample starts a mosaic block, even if its
    // texel is transparent. Retry clipped samples at the next pixel.
    let ctrl = sys.reg(8 + bg as u32 * 2);
    let Some(index) = affine_index(sys, ctrl, sx, sy) else {
        *phase = screen_x + 1;
        return None;
    };
    (index != 0).then(|| Pixel {
        color: half(&sys.mem.palette, usize::from(index) * 2),
        layer: 1 << bg,
        order: (ctrl & 3) * 8 + 1 + bg as u16,
        translucent: false,
    })
}

/// Bitmap BG2 uses the same affine coordinates as a tiled background,
/// but clips to the page rather than wrapping through the map.
fn bitmap(sys: &DisplayMemory<'_>, mode: u16, sx: i32, sy: i32) -> Option<Pixel> {
    let (width, height) = if mode == 5 { (160, 128) } else { (240, 160) };
    let (x, y) = ((sx >> 8) as usize, (sy >> 8) as usize);
    if x >= width || y >= height {
        return None;
    }
    let page = if mode != 3 && sys.reg(io::DISPCNT) & 16 != 0 {
        0xa000
    } else {
        0
    };
    let index = y * width + x;
    let color = if mode == 4 {
        let entry = usize::from(sys.mem.vram[page + index]);
        if entry == 0 {
            return None;
        }
        half(&sys.mem.palette, 2 * entry)
    } else {
        half(&sys.mem.vram, page + 2 * index)
    };
    Some(Pixel {
        color,
        layer: 4,
        order: (sys.reg(0xc) & 3) * 8 + 3,
        translucent: false,
    })
}

fn contains(bounds: u16, point: usize) -> bool {
    let [start, end] = bounds.to_be_bytes().map(usize::from);
    if start <= end {
        (start..end).contains(&point)
    } else {
        point >= start || point < end
    }
}

// The OBJ window selects a different brightness palette for backgrounds.
// Sprites and the backdrop retain the outside palette. Carry the difference
// in bit 6 until the winning layer is known; rectangles replace both masks.
fn object_window_mask(sys: &DisplayMemory<'_>) -> u16 {
    let outside = sys.reg(0x4a);
    let inside = outside >> 8 & 63;
    let difference = if sys.reg(0x50) & 0x80 != 0 {
        (inside ^ outside) & 32
    } else {
        0
    };
    inside | difference << 1
}

fn effect_mask(mask: u16, layer: u16) -> u16 {
    if layer == OBJ || layer == BACKDROP {
        mask ^ (mask >> 1 & 32)
    } else {
        mask
    }
}

fn window(sys: &DisplayMemory<'_>, x: usize, y: usize, obj_window: bool) -> (u32, u16) {
    let display = sys.reg(io::DISPCNT);
    if display & 0xe000 == 0 {
        return (0, 0x3f);
    }
    for i in 0..2 {
        if display & (0x2000 << i) != 0
            && contains(sys.reg(0x40 + 2 * i), x)
            && contains(sys.reg(0x44 + 2 * i), y)
        {
            return (i + 1, sys.reg(0x48) >> (8 * i) & 63);
        }
    }
    (
        0,
        if obj_window {
            object_window_mask(sys)
        } else {
            sys.reg(0x4a) & 63
        },
    )
}

fn effect(sys: &DisplayMemory<'_>, top: Pixel, lower: Pixel, mask: u16) -> u16 {
    let ctrl = sys.reg(0x50);
    let target = ctrl & top.layer != 0 && mask & 32 != 0;
    let mode = ctrl >> 6 & 3;
    let alpha = (top.translucent || (target && mode == 1)) && ctrl >> 8 & lower.layer != 0;
    if !alpha && (!target || mode < 2) {
        return top.color;
    }
    let weights = sys.reg(0x52);
    let a = (weights & 31).min(16);
    let b = (weights >> 8 & 31).min(16);
    let fade = (sys.reg(0x54) & 31).min(16);
    let mut result = 0;
    for shift in [0, 5, 10] {
        let c = (top.color >> shift) & 31_u16;
        let d = (lower.color >> shift) & 31_u16;
        // A translucent OBJ forces alpha over the background palette
        // selected by the window's brightness effect.
        let out = if alpha {
            let d = if mode >= 2 && ctrl & lower.layer != 0 && mask & 32 != 0 {
                brightness(d, mode, fade, shift)
            } else {
                d
            };
            ((c * a + d * b) / 16).min(31)
        } else {
            brightness(c, mode, fade, shift)
        };
        result |= out << shift;
    }
    result
}

fn brightness(c: u16, mode: u16, fade: u16, shift: u16) -> u16 {
    if mode == 2 {
        c + (31 - c) * fade / 16
    } else if shift == 10 {
        c - c * fade / 16
    } else {
        c * (16 - fade) / 16
    }
}

/// Keep OBJ indices until composition, since most may be occluded.
#[derive(Clone, Copy)]
pub(super) struct Sprite {
    order: u8,
    index: u8,
    translucent: bool,
    window: bool,
}

impl Default for Sprite {
    fn default() -> Self {
        Self {
            order: 32,
            index: 0,
            translucent: false,
            window: false,
        }
    }
}

impl Sprite {
    fn pixel(self, palette: &[u8]) -> Option<Pixel> {
        (self.index != 0).then(|| Pixel {
            order: u16::from(self.order),
            color: half(palette, 512 + usize::from(self.index) * 2),
            layer: OBJ,
            translucent: self.translucent,
        })
    }
}

const SIZES: [[(usize, usize); 4]; 3] = [
    [(8, 8), (16, 16), (32, 32), (64, 64)],
    [(16, 8), (32, 8), (32, 16), (64, 32)],
    [(8, 16), (8, 32), (16, 32), (32, 64)],
];

/// Each matrix occupies the fourth halfword of four consecutive OAM entries.
fn matrix(oam: &[u8], attr1: u16) -> [i32; 4] {
    let base = usize::from(attr1 >> 9 & 31) * 32;
    std::array::from_fn(|i| i32::from(half(oam, base + i * 8 + 6) as i16))
}

/// Screen rows covered by each OBJ. Rebuild only when OAM changes; most
/// sprites intersect a small fraction of the 160 visible scanlines.
#[derive(Default)]
pub(super) struct ObjectRows {
    oam: Vec<u8>,
    masks: Vec<u128>,
}

impl ObjectRows {
    /// Retain lines untouched by changes to OAM or the OBJ palette.
    /// Both old and new coverage matter for moving sprites.
    pub(super) fn changed_lines(old: &[u8], new: &[u8], banks: [bool; 16]) -> [bool; HEIGHT] {
        let mut dirty = [false; HEIGHT];
        let palette_changed = banks.contains(&true);
        for (a, b) in old.as_chunks::<8>().0.iter().zip(new.as_chunks::<8>().0) {
            // Attribute 3 is a matrix coefficient, not part of this OBJ.
            // Compare it through the affine objects that actually use it.
            if a[..6] == b[..6] {
                let affine = half(a, 0) & 0x100 != 0;
                let attr1 = half(a, 2);
                let recolored = if half(a, 0) & 0x2000 != 0 {
                    palette_changed
                } else {
                    banks[usize::from(a[5] >> 4)]
                };
                if !recolored && (!affine || matrix(old, attr1) == matrix(new, attr1)) {
                    continue;
                }
            }
            for line in object_lines(a).chain(object_lines(b)) {
                if let Some(row) = dirty.get_mut(line) {
                    *row = true;
                }
            }
        }
        dirty
    }

    fn covering(&mut self, oam: &[u8], y: usize) -> u128 {
        if self.oam != oam {
            self.oam.clear();
            self.oam.extend_from_slice(oam);
            self.masks.resize(256, 0);
            self.masks.fill(0);
            for (index, object) in oam.as_chunks::<8>().0.iter().enumerate() {
                for line in object_lines(object) {
                    self.masks[line] |= 1 << index;
                }
            }
        }
        self.masks[y]
    }
}

fn object_lines(object: &[u8; 8]) -> impl Iterator<Item = usize> {
    let a = half(object, 0);
    let start = usize::from(a & 255);
    let height = if a & 0x300 == 0x200 || a >> 14 == 3 || a >> 10 & 3 == 3 {
        0
    } else {
        let b = half(object, 2);
        let (w, h) = SIZES[usize::from(a >> 14)][usize::from(b >> 14)];
        let double = usize::from(a & 0x200 != 0);
        let x = usize::from(b & 511);
        // The scanline budget excludes objects starting at the right edge,
        // but includes a wrapped box ending exactly at the left edge.
        if x >= WIDTH && x + (w << double) < 512 {
            0
        } else {
            h << double
        }
    };
    (start..start + height).map(|line| line & 255)
}

/// Return whether a translucent OBJ can force blending on this line.
fn objects(
    sys: &DisplayMemory<'_>,
    y: usize,
    row: &mut [Sprite],
    objects: &mut ObjectRows,
) -> bool {
    row.fill(Sprite::default());
    let display = sys.reg(io::DISPCNT);
    if display & 0x1000 == 0 {
        return false;
    }
    let mut translucent = false;
    let mut visible = objects.covering(&sys.mem.oam, y);
    // HBlank interval free reserves the last 256 OBJ cycles for CPU access.
    let mut budget: usize = if display & 32 == 0 { 1210 } else { 954 };
    while visible != 0 && budget != 0 {
        // Consume in OAM order to preserve ties and transparent promotions.
        let index = visible.trailing_zeros() as usize;
        visible &= visible - 1;
        let object = &sys.mem.oam[index * 8..][..8];
        let a = half(object, 0);
        let b = half(object, 2);
        let c = half(object, 4);
        let mode = a >> 10 & 3;
        translucent |= mode == 1;
        let (w, h) = SIZES[usize::from(a >> 14)][usize::from(b >> 14)];
        let transform = (a & 0x100 != 0).then(|| matrix(&sys.mem.oam, b));
        let double = usize::from(a & 0x200 != 0);
        let (width, height) = (w << double, h << double);
        let cost = if transform.is_some() {
            10 + width * 2
        } else {
            width
        };
        budget = budget.saturating_sub(cost);
        let line = y.wrapping_sub(usize::from(a & 255)) & 255;
        let wide = a & 0x2000 != 0;
        let units = if wide { 2 } else { 1 };
        let stride = if display & 64 != 0 { w / 8 * units } else { 32 };
        let base = usize::from(c & 1023);
        let base = if display & 64 == 0 {
            base & !(units - 1)
        } else {
            base
        };
        if display & 7 >= 3 && base < 512 {
            continue;
        }
        let order = ((c >> 10 & 3) * 8) as u8;
        let mosaic = if a & 0x1000 != 0 {
            usize::from(sys.reg(0x4c) >> 8)
        } else {
            0
        };
        let block = (mosaic & 15) + 1;
        let line = line.saturating_sub(y % ((mosaic >> 4) + 1));
        // A partial first block samples the sprite edge; the final sample
        // remains visible to the right edge of its screen-aligned block.
        let left = i32::from((b << 7) as i16 >> 7);
        let right = (left + width as i32).max(0) as usize;
        let start = left.max(0) as usize;
        let attr = ObjectPixel {
            order,
            mode,
            display,
        };
        let end = right.next_multiple_of(block).min(WIDTH);
        if start >= end {
            continue;
        }
        for (offset, dst) in row[start..end].iter_mut().enumerate() {
            if mode != 2 && dst.order <= order {
                continue;
            }
            let x = start + offset;
            let i = (x as i32 - left) as usize;
            let i = if block == 1 {
                i
            } else {
                i.saturating_sub(x % block)
            };
            let (col, line) = if let Some([pa, pb, pc, pd]) = transform {
                let u = i as i32 - (width / 2) as i32;
                let v = line as i32 - (height / 2) as i32;
                let col = ((pa * u + pb * v) >> 8) + (w / 2) as i32;
                let row = ((pc * u + pd * v) >> 8) + (h / 2) as i32;
                if col as usize >= w || row as usize >= h {
                    continue;
                }
                (col as usize, row as usize)
            } else {
                (
                    if b & 0x1000 != 0 { w - 1 - i } else { i },
                    if b & 0x2000 != 0 { h - 1 - line } else { line },
                )
            };
            let tile = (base + line / 8 * stride + col / 8 * units) & 1023;
            let at = 0x10000 + (tile * 32 + line % 8 * 4 * units) % 0x8000;
            let index = tile_index(&sys.mem.vram, at, col % 8, wide, usize::from(c >> 12));
            attr.draw(dst, index as u8);
        }
    }
    translucent
}

struct ObjectPixel {
    order: u8,
    mode: u16,
    display: u16,
}

impl ObjectPixel {
    fn draw(&self, dst: &mut Sprite, index: u8) {
        if self.mode == 2 {
            dst.window |= index != 0 && self.display & 0x8000 != 0;
        } else if self.order < dst.order && (index | dst.index) != 0 {
            // A transparent texel can promote an earlier OBJ but cannot
            // supply its own color. Equal priority keeps the first OBJ.
            if index != 0 {
                dst.index = index;
            }
            dst.order = self.order;
            dst.translucent = self.mode == 1;
        }
    }
}

impl Renderer {
    pub(super) fn compose_line(&mut self, sys: &DisplayMemory<'_>, y: usize, mode: u16) {
        let translucent = objects(sys, y, &mut self.sprites, &mut self.object_rows);
        let indexed = match mode {
            0 | 1 => !self.has_mosaic(sys, mode),
            // A full-width, unscaled mode 4 row is already a line of palette indices.
            4 => {
                self.sx >> 8 == 0
                    && self.dx == 256
                    && self.dy == 0
                    && ((self.sy >> 8) as usize) < HEIGHT
                    && (sys.reg(0x0c) & 0x40 == 0 || sys.reg(0x4c) & 0xff == 0)
            }
            _ => false,
        };
        if indexed {
            profile_detail!(RowIndexed);
            self.compose_indexed(sys, y, mode, translucent);
        } else {
            profile_detail!(RowScalar);
            self.compose_pixels(sys, y, mode);
        }
    }

    fn has_mosaic(&self, sys: &DisplayMemory<'_>, mode: u16) -> bool {
        sys.reg(0x4c) & 0xff != 0
            && (0..4 - usize::from(mode))
                .any(|bg| self.enabled[bg] == ENABLED_MAX && sys.reg(8 + bg as u32 * 2) & 0x40 != 0)
    }

    fn compose_pixels(&mut self, sys: &DisplayMemory<'_>, y: usize, mode: u16) {
        let backdrop = Pixel {
            color: half(&sys.mem.palette, 0),
            layer: BACKDROP,
            order: 32,
            translucent: false,
        };
        let backgrounds = match mode {
            0 => 0..4,
            1 => 0..3,
            2 => 2..4,
            3..=5 => 2..3,
            _ => 0..0,
        };
        let reference = |addr| {
            let bits = i32::from(sys.reg(addr)) | (i32::from(sys.reg(addr + 2)) << 16);
            (bits << 4) >> 4
        };
        let step = |addr| i32::from(sys.reg(addr) as i16);
        let transforms = [
            (self.sx, self.sy, self.dx, self.dy, self.dmx, self.dmy),
            (
                reference(0x38) + self.bg3_offset[0],
                reference(0x3c) + self.bg3_offset[1],
                step(0x30),
                step(0x34),
                step(0x32),
                step(0x36),
            ),
        ];
        let mut phases = [0; 2];
        let mut region = 0;
        let mut span_start = 0;
        for (x, out) in self.row.iter_mut().enumerate() {
            let sprite = self.sprites[x];
            let (window_id, mask) = window(sys, x, y, sprite.window);
            if region != window_id {
                region = window_id;
                span_start = x;
                phases = [0; 2];
            }
            let mut top = sprite
                .pixel(&sys.mem.palette)
                .filter(|_| mask & OBJ != 0)
                .unwrap_or(backdrop);
            let mut lower = backdrop;
            for bg in backgrounds.clone() {
                if mask & (1 << bg) == 0 || self.enabled[bg] != ENABLED_MAX {
                    continue;
                }
                let pixel = if mode != 0 && bg >= 2 {
                    let ctrl = sys.reg(8 + bg as u32 * 2);
                    let affine_phase = phases[bg - 2];
                    let (col, line) = block_origin(sys, ctrl, x - affine_phase, y);
                    // The pinned affine tile path skips horizontal repetition
                    // at width two; vertical mosaic still advances in blocks.
                    let col = if mode <= 2 && sys.reg(0x4c) & 15 == 1 {
                        x
                    } else {
                        col + affine_phase
                    };
                    let rewind = (y - line) as i32;
                    let (sx, sy, dx, dy, dmx, dmy) = transforms[bg - 2];
                    let sx = sx + dx * col as i32 - dmx * rewind;
                    let sy = sy + dy * col as i32 - dmy * rewind;
                    if mode <= 2 {
                        affine(sys, sx, sy, bg, x, &mut phases[bg - 2])
                    } else {
                        bitmap(sys, mode, sx, sy)
                    }
                } else {
                    text(sys, bg as u32, x, y, span_start)
                };
                if let Some(pixel) = pixel {
                    if pixel.order < top.order {
                        lower = top;
                        top = pixel;
                    } else if pixel.order < lower.order {
                        lower = pixel;
                    }
                }
            }
            *out = color565(effect(sys, top, lower, effect_mask(mask, top.layer)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gba::System;

    #[test]
    fn object_starting_after_the_last_scanline_cycle_is_dropped() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0, 0x1000);
        // Eight 64-wide affine boxes, one 32-wide affine and one regular
        // 32-wide object use exactly 8 * 138 + 74 + 32 = 1210 cycles.
        let objects = sys.mem.oam.as_chunks_mut::<8>().0;
        for obj in &mut objects[..8] {
            obj[1] = 3;
            obj[3] = 0x80;
        }
        objects[8][1] = 1;
        objects[8][3] = 0x80;
        objects[9][3] = 0x80;
        objects[10][4] = 1;
        sys.mem.vram[0x10020] = 1;
        let mut r = Renderer::new();
        r.compose_line(&sys.display_memory(), 0, 0);
        assert_eq!(r.sprites[0].index, 0);
        sys.mem.oam[9 * 8 + 3] = 0x40;
        r.compose_line(&sys.display_memory(), 0, 0);
        assert_eq!(r.sprites[0].index, 1);
    }

    #[test]
    fn mode_two_composes_independently_transformed_backgrounds() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0, 0x0c02);
        sys.set_reg(0x0c, 0x100);
        sys.set_reg(0x0e, 0x205);
        sys.set_reg(io::BG3PA, 0xff00);
        sys.set_reg(0x38, 0x200);
        sys.mem.vram[0] = 1;
        sys.mem.vram[0x4001] = 2;
        sys.mem.vram[0x4002] = 2;
        sys.mem.palette[2] = 7;
        sys.mem.palette[4] = 9;
        let mut r = Renderer::new();
        r.enabled.fill(ENABLED_MAX);
        r.compose_line(&sys.display_memory(), 0, 2);
        assert_eq!(r.row[..3], [color565(7), color565(9), 0]);

        // A BG2 reference reload must not reset BG3's line displacement.
        sys.set_reg(io::BG3PD, 256);
        sys.mem.vram[0x4009] = 1;
        r.advance_line(&sys.display_memory(), 2);
        r.write_register(0x2c, 0);
        r.compose_line(&sys.display_memory(), 1, 2);
        assert_eq!(r.row[1], color565(7));
        r.write_register(0x3c, 0);
        r.compose_line(&sys.display_memory(), 2, 2);
        assert_eq!(r.row[1], color565(9));
    }

    #[test]
    fn wide_object_keeps_odd_tile_base_only_in_linear_mapping() {
        let mut sys = System::new(Vec::new());
        sys.mem.oam[1] = 0x20;
        sys.mem.oam[4] = 1;
        sys.mem.vram[0x10000] = 1;
        sys.mem.vram[0x10020] = 2;
        let mut r = Renderer::new();
        for (display, index) in [(0x1000, 1), (0x1040, 2)] {
            sys.set_reg(0, display);
            r.compose_line(&sys.display_memory(), 0, 0);
            assert_eq!(r.sprites[0].index, index);
        }
    }

    #[test]
    fn translucent_object_blends_over_faded_background() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0x50, 0x01c1);
        sys.set_reg(0x52, 0x0808);
        sys.set_reg(0x54, 8);
        let top = Pixel {
            color: 8,
            layer: OBJ,
            order: 0,
            translucent: true,
        };
        let lower = Pixel {
            color: 16,
            layer: 1,
            order: 1,
            translucent: false,
        };
        assert_eq!(effect(&sys.display_memory(), top, lower, 32), 8);
        assert_eq!(effect(&sys.display_memory(), top, lower, 0), 12);
    }

    #[test]
    fn tiled_rows_match_scalar_composition_across_scroll_windows_and_blends() {
        let mut sys = System::new(Vec::new());
        // Mixed flips, palette banks, transparent texels and map entries.
        let mut seed = 23_u32;
        for byte in sys.mem.vram.iter_mut().chain(&mut sys.mem.palette) {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (seed >> 24) as u8;
        }
        let mut r = Renderer::new();
        r.enabled.fill(ENABLED_MAX);
        r.sx = -768;
        r.sy = 512;
        sys.set_reg(0x40, 0xa018);
        sys.set_reg(0x44, 0x00a0);
        sys.set_reg(0x48, 0x2b);
        sys.set_reg(0x4a, 0x3f1d);
        for (i, sprite) in r.sprites.iter_mut().enumerate() {
            sprite.window = i % 7 == 2;
            if i % 3 != 0 {
                sprite.order = (i as u8 % 4) * 8;
                sprite.index = i as u8;
            }
        }
        for step in 0..768_u16 {
            // Neutral alpha must still suppress brightness on a translucent OBJ.
            let (weights, fade) = [(0x080b, 7), (0x10, 7), (0x1f, 0)][usize::from(step >> 8)];
            sys.set_reg(0x52, weights);
            sys.set_reg(0x54, fade);
            let mode = step >> 7 & 1;
            sys.set_reg(0, mode | if step & 8 != 0 { 0xb000 } else { 0x1000 });
            sys.set_reg(
                0x50,
                [0, 0x3f7f, 0x3fbf, 0x3fff, 0xe0, 0x3f00, 0xbf, 0xff][usize::from(step >> 4 & 7)],
            );
            for bg in 0..4_u16 {
                let ctrl = [0xc100, 0x8284, 0x4008, 0x1f8c][usize::from(bg)];
                sys.set_reg(8 + 2 * u32::from(bg), ctrl | ((bg + step) & 3));
                sys.set_reg(0x10 + 4 * u32::from(bg), 247 + bg + step);
                sys.set_reg(0x12 + 4 * u32::from(bg), 252 + bg);
            }
            let y = usize::from(step % 160);
            let translucent = step & 4 == 0;
            for (i, sprite) in r.sprites.iter_mut().enumerate() {
                sprite.translucent = sprite.index != 0 && translucent && i % 5 == 2;
            }
            r.compose_pixels(&sys.display_memory(), y, mode);
            let expected = r.row.clone();
            r.compose_indexed(&sys.display_memory(), y, mode, translucent);
            assert_eq!(r.row, expected, "line {y}");
        }
    }

    #[test]
    fn mode_four_matches_scalar_pixels_on_both_pages_and_at_clipping_edges() {
        let mut sys = System::new(Vec::new());
        for (i, byte) in sys.mem.vram.iter_mut().enumerate() {
            *byte = (i ^ (i >> 9)) as u8;
        }
        for (i, byte) in sys.mem.palette.iter_mut().enumerate() {
            *byte = i as u8;
        }
        sys.set_reg(0x40, 0x08e0);
        sys.set_reg(0x44, 0x00a0);
        sys.set_reg(0x48, 0x34);
        sys.set_reg(0x4a, 0x10);
        sys.set_reg(0x54, 9);
        sys.set_reg(0x52, 0x0808);
        sys.mem.oam[1] = 4; // translucent OBJ, tile 512
        sys.mem.oam[2] = 16;
        sys.mem.oam[5] = 2;
        let mut renderer = Renderer::new();
        renderer.enabled[2] = ENABLED_MAX;
        for display in [0x1444, 0x3454] {
            sys.set_reg(0, display);
            for blend in [0, 0xff, 0x3f7f] {
                sys.set_reg(0x50, blend);
                for (sx, sy, dx) in [
                    (0, 0, 256),
                    (255, 159, 256),
                    (-1, 0, 256),
                    (0, 160, 256),
                    (0, 12, 128),
                ] {
                    renderer.sx = sx;
                    renderer.sy = sy << 8;
                    renderer.dx = dx;
                    renderer.compose_line(&sys.display_memory(), 0, 4);
                    let actual = renderer.row.clone();
                    renderer.compose_pixels(&sys.display_memory(), 0, 4);
                    assert_eq!(actual, renderer.row);
                }
            }
        }
    }

    #[test]
    fn text_mosaic_samples_screen_blocks_before_scroll() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(8, 0x1c0); // 8bpp, map at 0x800, mosaic enabled
        sys.set_reg(0x10, 1);
        sys.set_reg(0x12, 2);
        sys.set_reg(0x4c, 0x12); // 3 pixels wide, 2 lines high
        sys.mem.vram[2 * 8 + 1] = 1;
        sys.mem.palette[2] = 9;
        assert_eq!(
            text(&sys.display_memory(), 0, 2, 1, 0).map(|p| p.color),
            Some(9)
        );
        assert!(text(&sys.display_memory(), 0, 3, 1, 0).is_none());
        assert!(text(&sys.display_memory(), 0, 2, 2, 0).is_none());
        sys.set_reg(8, 0x180);
        assert!(text(&sys.display_memory(), 0, 2, 1, 0).is_none());
    }

    #[test]
    fn text_tiles_beyond_background_vram_do_not_wrap() {
        let mut sys = System::new(Vec::new());
        sys.mem.vram[0] = 1;
        sys.mem.vram[0x10000] = 1;
        sys.mem.vram[0x801] = 2; // tile 512 at character base 3
        sys.set_reg(8, 0x10c);
        assert!(text(&sys.display_memory(), 0, 0, 0, 0).is_none());
        sys.mem.vram[0x801] = 1; // tile 256 in 8bpp
        sys.set_reg(8, 0x18c);
        assert!(text(&sys.display_memory(), 0, 0, 0, 0).is_none());
    }

    #[test]
    fn object_window_brightness_selects_background_but_not_sprite_or_backdrop() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0, 0x9140);
        sys.set_reg(8, 0x100);
        sys.set_reg(0x4a, 0x3f1f);
        sys.set_reg(0x50, 0xbf);
        sys.set_reg(0x54, 16);
        sys.mem.palette[0x202] = 31;
        // Three OBJ-window pixels over a sprite, a BG and the backdrop.
        for object in sys.mem.oam[16..].as_chunks_mut::<8>().0 {
            object[1] = 2;
        }
        sys.mem.oam[1] = 8;
        sys.mem.oam[12] = 1;
        sys.mem.vram[0x10000..0x10002].copy_from_slice(&[0x11, 1]);
        sys.mem.vram[0x10020] = 1;
        sys.mem.vram[0] = 0x10;
        let mut r = Renderer::new();
        r.enabled[0] = ENABLED_MAX;
        r.compose_line(&sys.display_memory(), 0, 0);
        let expected = [color565(31), color565(0x7fff), 0];
        assert_eq!(r.row[..3], expected);
        r.compose_pixels(&sys.display_memory(), 0, 0);
        assert_eq!(r.row[..3], expected);
        sys.set_reg(0x50, 0xa0);
        r.compose_line(&sys.display_memory(), 0, 0);
        assert_eq!(r.row[2], 0);
    }

    #[test]
    fn flipped_text_clipped_at_both_window_edges_reverses_only_the_visible_count() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0, 0x6100);
        sys.set_reg(8, 0x100);
        sys.set_reg(0x40, 0x0610);
        sys.set_reg(0x42, 0x0001);
        sys.set_reg(0x44, 1);
        sys.set_reg(0x46, 1);
        sys.set_reg(0x48, 0x0101);
        sys.set_reg(0x4a, 1);
        sys.mem.vram[0x801] = 4;
        sys.mem.vram[..4].copy_from_slice(&[0x21, 0x43, 0x65, 0x87]);
        for i in 1..=8 {
            sys.mem.palette[2 * i] = i as u8;
        }
        let mut r = Renderer::new();
        r.enabled[0] = ENABLED_MAX;
        let expected = [8, 5, 4, 3, 2, 1, 2, 1].map(color565);
        r.compose_line(&sys.display_memory(), 0, 0);
        assert_eq!(r.row[..8], expected);
        r.compose_pixels(&sys.display_memory(), 0, 0);
        assert_eq!(r.row[..8], expected);
    }

    #[test]
    fn text_mosaic_reloads_a_partial_block_at_a_window_edge() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0, 0x2100);
        sys.set_reg(8, 0x140); // 4bpp, mosaic, map at 0x800
        sys.set_reg(0x40, 0x0818); // WIN0 ends at x=24
        sys.set_reg(0x44, 1);
        sys.set_reg(0x48, 1);
        sys.set_reg(0x4a, 1);
        sys.set_reg(0x4c, 14); // x=15..29 straddles three tiles
        sys.mem.vram[0x802] = 1;
        sys.mem.vram[0x806] = 2;
        sys.mem.vram[35] = 0x10;
        sys.mem.vram[67] = 0x20;
        sys.mem.palette[2] = 7;
        sys.mem.palette[4] = 9;
        let mut renderer = Renderer::new();
        renderer.enabled[0] = ENABLED_MAX;
        renderer.compose_line(&sys.display_memory(), 0, 0);
        assert_eq!(renderer.row[23], color565(7));
        assert_eq!(renderer.row[24], color565(9));
        assert_eq!(renderer.row[29], color565(9));
        assert_eq!(renderer.row[30], 0);
    }

    #[test]
    fn object_coverage_wraps_and_rebuilds_after_oam_changes() {
        let mut rows = ObjectRows::default();
        let mut oam = [0; 1024];
        // The last OBJ starts just above the screen, with a double-size
        // affine box. All other entries are regular 8x8 sprites at zero.
        oam[1016..1018].copy_from_slice(&0x03fc_u16.to_le_bytes());
        assert_eq!(rows.covering(&oam, 7), u128::MAX);
        assert_eq!(rows.covering(&oam, 11), 1 << 127);
        assert_eq!(rows.covering(&oam, 12), 0);
        oam[1017] = 2; // disabled, not double size
        assert_eq!(rows.covering(&oam, 7), u128::MAX >> 1);
        assert_eq!(rows.covering(&oam, 11), 0);
    }

    #[test]
    fn transparent_affine_objects_consume_scanline_time() {
        let mut sys = System::new(Vec::new());
        sys.mem.vram[0x10020] = 1;
        // Each transparent 64-wide affine OBJ costs 10 + 2*64 cycles.
        for (count, hblank_free, x, drawn) in [
            (6, true, 0, true),
            (7, true, 0, false),
            (7, false, 0, true),
            (9, false, 0, false),
            // Even one visible column costs the full width, but an OBJ
            // starting past the last column does not enter the scanline.
            (9, false, 239, false),
            (9, false, 240, true),
            // The left edge includes an OBJ ending exactly at x=0.
            (9, false, 512 - 64, false),
        ] {
            sys.set_reg(0, 0x1000 | (u16::from(hblank_free) << 5));
            for obj in sys.mem.oam.as_chunks_mut::<8>().0.iter_mut().take(count) {
                obj[..6].copy_from_slice(&[0, 1, 0, 0xc0, 0, 0]);
            }
            let attr1: u16 = 0xc000 | x;
            let offset = (count - 1) * 8 + 2;
            sys.mem.oam[offset..offset + 2].copy_from_slice(&attr1.to_le_bytes());
            sys.mem.oam[count * 8..count * 8 + 6].copy_from_slice(&[0, 0, 0, 0, 1, 0]);
            let mut row = [Sprite::default(); WIDTH];
            objects(
                &sys.display_memory(),
                0,
                &mut row,
                &mut ObjectRows::default(),
            );
            assert_eq!(row[0].index != 0, drawn);
        }
    }

    #[test]
    fn object_mosaic_repeats_to_the_end_of_the_screen_block() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0, 0x1000);
        sys.set_reg(0x4c, 0x1300); // 4 pixels wide, 2 lines high
        sys.mem.oam[..4].copy_from_slice(&[0, 0x10, 1, 0]);
        sys.mem.vram[0x10000] = 1;
        sys.mem.vram[0x10003] = 0x10;
        sys.mem.palette[514] = 7;
        let mut row = [Sprite::default(); WIDTH];
        objects(
            &sys.display_memory(),
            1,
            &mut row,
            &mut ObjectRows::default(),
        );
        let color = |x: usize| row[x].pixel(&sys.mem.palette).map(|p| p.color);
        assert_eq!(color(0), None);
        assert_eq!(color(3), Some(7));
        assert_eq!(color(4), None);
        assert_eq!(color(11), Some(7));
        assert_eq!(color(12), None);
    }

    #[test]
    fn transparent_object_pixels_can_promote_an_earlier_object() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0, 0x1000);
        for object in sys.mem.oam.as_chunks_mut::<8>().0 {
            object[1] = 2; // disabled
        }
        sys.mem.oam[..16].copy_from_slice(&[
            0, 0, 0, 0, 0, 8, 0, 0, // first in OAM, priority 2
            0, 0, 0, 0, 1, 0, 0, 0, // second in OAM, priority 0
        ]);
        sys.mem.vram[0x10000] = 1;
        sys.mem.vram[0x10020] = 0x20;
        sys.mem.palette[514] = 7;
        sys.mem.palette[516] = 9;
        let mut row = [Sprite::default(); WIDTH];
        objects(
            &sys.display_memory(),
            0,
            &mut row,
            &mut ObjectRows::default(),
        );
        assert_eq!(
            row[0].pixel(&sys.mem.palette).map(|p| (p.color, p.order)),
            Some((7, 0))
        );
        assert_eq!(
            row[1].pixel(&sys.mem.palette).map(|p| (p.color, p.order)),
            Some((9, 0))
        );
    }

    #[test]
    fn clipped_affine_mosaic_starts_at_first_in_bounds_sample() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0x0c, 0x140);
        sys.set_reg(0x4c, 2); // three pixels wide
        sys.mem.vram[0] = 1;
        sys.mem.vram[3] = 2;
        sys.mem.palette[2] = 7;
        sys.mem.palette[4] = 9;
        let mut renderer = Renderer::new();
        renderer.enabled[2] = ENABLED_MAX;
        renderer.sx = -256;
        renderer.compose_line(&sys.display_memory(), 0, 1);
        assert_eq!(renderer.row[0], 0);
        assert_eq!(&renderer.row[1..4], &[color565(7); 3]);
        assert_eq!(&renderer.row[4..7], &[color565(9); 3]);

        sys.mem.vram[0] = 0;
        sys.mem.vram[1] = 1;
        renderer.compose_line(&sys.display_memory(), 0, 1);
        assert_eq!(&renderer.row[1..4], &[0; 3]);
        assert_eq!(renderer.row[4], color565(9));
    }

    #[test]
    fn affine_mosaic_rewinds_both_axes_to_the_block_origin() {
        let mut sys = System::new(Vec::new());
        sys.set_reg(0x0c, 0x140); // BG2 mosaic, map at 0x800
        sys.set_reg(0x4c, 0x12);
        sys.mem.vram[0] = 1;
        sys.mem.palette[2] = 9;
        let mut renderer = Renderer::new();
        renderer.enabled[2] = ENABLED_MAX;
        // X advances downwards and Y to the right. Line one starts at (1,0).
        renderer.sx = 256;
        renderer.dmx = 256;
        renderer.dx = 0;
        renderer.dy = 256;
        renderer.dmy = 0;
        renderer.compose_line(&sys.display_memory(), 1, 1);
        assert_eq!(
            &renderer.row[..4],
            &[color565(9), color565(9), color565(9), 0]
        );
        sys.set_reg(0x4c, 0x11);
        renderer.compose_line(&sys.display_memory(), 1, 1);
        assert_eq!(&renderer.row[..2], &[color565(9), 0]);
    }
}
