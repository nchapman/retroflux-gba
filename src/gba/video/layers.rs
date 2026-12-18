//! Tile lookup and per-pixel composition for tiled backgrounds and OBJ.
use super::{ENABLED_MAX, Renderer, System, color565, io};
use crate::gba::WIDTH;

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

fn text(sys: &System, bg: u32, x: usize, y: usize) -> Option<Pixel> {
    let ctrl = sys.reg(8 + 2 * bg);
    let x = (x + usize::from(sys.reg(0x10 + 4 * bg))) & 511;
    let y = (y + usize::from(sys.reg(0x12 + 4 * bg))) & 511;
    let large_x = usize::from(ctrl >> 14 & 1);
    let block = (x >> 8 & large_x) + ((y >> 8 & usize::from(ctrl >> 15)) << large_x);
    let map = usize::from(ctrl >> 8 & 31) + block;
    let offset = map * 2048 + ((y / 8) & 31) * 64 + ((x / 8) & 31) * 2;
    let vram = &sys.mem.vram;
    let entry = half(vram, offset & 0xffff);
    let col = if entry & 0x400 != 0 { 7 - x % 8 } else { x % 8 };
    let row = if entry & 0x800 != 0 { 7 - y % 8 } else { y % 8 };
    let wide = ctrl & 0x80 != 0;
    let base = usize::from(ctrl >> 2 & 3) * 0x4000;
    let line = usize::from(entry & 1023) * 8 + row;
    let at = base + line * if wide { 8 } else { 4 };
    let index = tile_index(vram, at & 0xffff, col, wide, usize::from(entry >> 12));
    (index != 0).then(|| Pixel {
        color: half(&sys.mem.palette, index * 2),
        layer: 1 << bg,
        order: (ctrl & 3) * 8 + 1 + bg as u16,
        translucent: false,
    })
}

/// BG2 in mode 1 has a flat byte map, 8-bit texels and a square extent.
fn affine(sys: &System, sx: i32, sy: i32) -> Option<Pixel> {
    let ctrl = sys.reg(0x0c);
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
    let index = usize::from(sys.mem.vram[at & 0xffff]);
    (index != 0).then(|| Pixel {
        color: half(&sys.mem.palette, index * 2),
        layer: 4,
        order: (ctrl & 3) * 8 + 3,
        translucent: false,
    })
}

/// Bitmap BG2 uses the same affine coordinates as a tiled background,
/// but clips to the page rather than wrapping through the map.
fn bitmap(sys: &System, mode: u16, sx: i32, sy: i32) -> Option<Pixel> {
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

fn window(sys: &System, x: usize, y: usize, obj_window: bool) -> u16 {
    let display = sys.reg(io::DISPCNT);
    if display & 0xe000 == 0 {
        return 0x3f;
    }
    for i in 0..2 {
        if display & (0x2000 << i) != 0
            && contains(sys.reg(0x40 + 2 * i), x)
            && contains(sys.reg(0x44 + 2 * i), y)
        {
            return sys.reg(0x48) >> (8 * i) & 63;
        }
    }
    sys.reg(0x4a) >> if obj_window { 8 } else { 0 } & 63
}

fn effect(sys: &System, top: Pixel, lower: Pixel, mask: u16) -> u16 {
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
        let out = if alpha {
            ((c * a + d * b) / 16).min(31)
        } else if mode == 2 {
            c + (31 - c) * fade / 16
        } else {
            if shift == 10 {
                c - c * fade / 16
            } else {
                c * (16 - fade) / 16
            }
        };
        result |= out << shift;
    }
    result
}

#[derive(Default, Clone, Copy)]
pub(super) struct Sprite {
    pixel: Option<Pixel>,
    window: bool,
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

fn objects(sys: &System, y: usize, row: &mut [Sprite]) {
    row.fill(Sprite::default());
    let display = sys.reg(io::DISPCNT);
    if display & 0x1000 == 0 {
        return;
    }
    for object in sys.mem.oam.as_chunks::<8>().0 {
        let a = half(object, 0);
        let b = half(object, 2);
        let c = half(object, 4);
        let mode = a >> 10 & 3;
        if a & 0x300 == 0x200 || a >> 14 == 3 || mode == 3 {
            continue;
        }
        let (w, h) = SIZES[usize::from(a >> 14)][usize::from(b >> 14)];
        let transform = (a & 0x100 != 0).then(|| matrix(&sys.mem.oam, b));
        let double = usize::from(a & 0x200 != 0);
        let (width, height) = (w << double, h << double);
        let line = y.wrapping_sub(usize::from(a & 255)) & 255;
        if line >= height {
            continue;
        }
        let wide = a & 0x2000 != 0;
        let units = if wide { 2 } else { 1 };
        let stride = if display & 64 != 0 { w / 8 * units } else { 32 };
        let base = usize::from(c & 1023) & !(units - 1);
        if display & 7 >= 3 && base < 512 {
            continue;
        }
        let order = (c >> 10 & 3) * 8;
        for i in 0..width {
            let x = (usize::from(b & 511) + i) & 511;
            if x >= WIDTH {
                continue;
            }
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
            let at = 0x10000 + tile * 32 + line % 8 * 4 * units;
            let index = tile_index(&sys.mem.vram, at, col % 8, wide, usize::from(c >> 12));
            if index == 0 {
                continue;
            }
            if mode == 2 {
                row[x].window |= display & 0x8000 != 0;
            } else if row[x].pixel.is_none_or(|old| old.order > order) {
                row[x].pixel = Some(Pixel {
                    color: half(&sys.mem.palette, 512 + index * 2),
                    layer: OBJ,
                    order,
                    translucent: mode == 1,
                });
            }
        }
    }
}

impl Renderer {
    pub(super) fn compose_line(&mut self, sys: &System, y: usize, mode: u16) {
        objects(sys, y, &mut self.sprites);
        let backdrop = Pixel {
            color: half(&sys.mem.palette, 0),
            layer: BACKDROP,
            order: 32,
            translucent: false,
        };
        let backgrounds = match mode {
            0 => 0..4,
            1 => 0..3,
            3..=5 => 2..3,
            _ => 0..0,
        };
        for (x, out) in self.row.iter_mut().enumerate() {
            let sprite = self.sprites[x];
            let mask = window(sys, x, y, sprite.window);
            let mut top = sprite.pixel.filter(|_| mask & OBJ != 0).unwrap_or(backdrop);
            let mut lower = backdrop;
            for bg in backgrounds.clone() {
                if mask & (1 << bg) == 0 || self.enabled[bg] != ENABLED_MAX {
                    continue;
                }
                let pixel = if mode != 0 && bg == 2 {
                    let sx = self.sx + self.dx * x as i32;
                    let sy = self.sy + self.dy * x as i32;
                    if mode == 1 {
                        affine(sys, sx, sy)
                    } else {
                        bitmap(sys, mode, sx, sy)
                    }
                } else {
                    text(sys, bg as u32, x, y)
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
            *out = color565(effect(sys, top, lower, mask));
        }
    }
}
