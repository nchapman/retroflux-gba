//! The framebuffer already holds the last result for each scanline. Reuse it
//! only with identical contributing memory, display registers and renderer latches.
use super::{DisplayMemory, Renderer, layers::ObjectRows};
use crate::{
    gba::{HEIGHT, WIDTH},
    memory::Memory,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct RowKey {
    display: u16,
    // BG0CNT through BLDY; exclude the changing DISPSTAT and VCOUNT.
    registers: [u16; 39],
    affine: [i32; 6],
    bg3_offset: [i32; 2],
    enabled: [i32; 4],
}

impl RowKey {
    pub(super) fn new(sys: &DisplayMemory<'_>, r: &Renderer) -> Self {
        let mut registers = [0; 39];
        registers.copy_from_slice(&sys.regs[4..=0x54 / 2]);
        Self {
            display: sys.regs[0],
            registers,
            affine: [r.sx, r.sy, r.dx, r.dy, r.dmx, r.dmy],
            bg3_offset: r.bg3_offset,
            enabled: r.enabled,
        }
    }
}

/// Cache a tile-aligned span, so pixel scrolling within that span does
/// not require decoding it again. Indices do not depend on the palette.
#[derive(Clone)]
struct TextRow {
    key: (u16, usize, usize),
    indices: [u8; WIDTH + 8],
}

#[derive(Default)]
pub(super) struct RowCache {
    text: [Vec<Option<TextRow>>; 4],
    rows: Vec<Option<RowKey>>,
    snapshot: Vec<u8>,
    valid: bool,
}

impl RowCache {
    pub(super) fn new() -> Self {
        Self {
            rows: vec![None; HEIGHT],
            ..Self::default()
        }
    }

    pub(super) fn invalidate(&mut self) {
        // Once the frame's memory image changes, no further lines belong
        // to that snapshot. Resume caching at the next line zero.
        self.valid = false;
    }

    pub(super) fn begin_frame(&mut self, mem: &Memory) {
        let vram = mem.vram.len();
        let palette = vram + mem.palette.len();
        // Text maps and character data are confined to the first 64 KiB.
        let bg_changed = !self.valid || self.snapshot[..0x10000] != mem.vram[..0x10000];
        if bg_changed {
            for layer in &mut self.text {
                layer.fill(None);
            }
        }
        if bg_changed
            || self.snapshot[0x10000..vram] != mem.vram[0x10000..]
            || self.snapshot[vram..vram + 512] != mem.palette[..512]
        {
            #[cfg(feature = "profile-detail")]
            if !self.valid {
                profile_detail!(SnapshotReset);
            } else if bg_changed {
                profile_detail!(BackgroundChanged);
            } else {
                profile_detail!(OtherChanged);
            }
            self.rows.fill(None);
            self.snapshot.clear();
            self.snapshot.extend_from_slice(&mem.vram);
            self.snapshot.extend_from_slice(&mem.palette);
            self.snapshot.extend_from_slice(&mem.oam);
            self.valid = true;
        } else if self.snapshot[palette..] != mem.oam
            || self.snapshot[vram + 512..palette] != mem.palette[512..]
        {
            profile_detail!(ObjectsChanged);
            // In 4bpp mode a sprite can reference only its own 16-color bank.
            let old_banks = self.snapshot[vram + 512..palette].as_chunks::<32>().0;
            let new_banks = mem.palette[512..].as_chunks::<32>().0;
            let banks = std::array::from_fn(|i| old_banks[i] != new_banks[i]);
            self.snapshot[vram + 512..palette].copy_from_slice(&mem.palette[512..]);
            let old = &mut self.snapshot[palette..];
            let dirty = ObjectRows::changed_lines(old, &mem.oam, banks);
            for (row, changed) in self.rows.iter_mut().zip(dirty) {
                if changed {
                    *row = None;
                }
            }
            old.copy_from_slice(&mem.oam);
        }
    }

    pub(super) fn text_row(
        &mut self,
        bg: usize,
        ctrl: u16,
        x: usize,
        y: usize,
        out: &mut [u8; WIDTH],
        decode: impl FnOnce() -> [u8; WIDTH + 8],
    ) {
        let start = x & 7;
        if !self.valid {
            out.copy_from_slice(&decode()[start..start + WIDTH]);
            return;
        }
        let layer = &mut self.text[bg];
        if layer.is_empty() {
            layer.resize(256, None);
        }
        let key = (ctrl, x / 8, y & 511);
        let slot = &mut layer[y & 255];
        if slot.as_ref().is_some_and(|row| row.key != key) {
            *slot = None;
        }
        let row = slot.get_or_insert_with(|| TextRow {
            key,
            indices: decode(),
        });
        out.copy_from_slice(&row.indices[start..start + WIDTH]);
    }

    pub(super) fn hit(&mut self, y: usize, key: RowKey) -> bool {
        if !self.valid {
            profile_detail!(RowInvalid);
            return false;
        }
        let row = &mut self.rows[y];
        if *row == Some(key) {
            return true;
        }
        #[cfg(feature = "profile-detail")]
        if row.is_some() {
            profile_detail!(RowKey);
        } else {
            profile_detail!(RowEmpty);
        }
        *row = Some(key);
        false
    }
}

#[cfg(test)]
mod tests {
    use crate::gba::{
        System, WIDTH,
        video::{Video, color565},
    };

    #[cfg(feature = "profile-detail")]
    #[test]
    fn distinguish_memory_flushes_from_row_key_changes_and_renderer_paths() {
        let mut sys = System::new(Vec::new());
        let mut video = Video::new();
        let (_, counts) = crate::profile::capture(|| {
            for (mode, byte) in [(0, 0), (0, 0), (3, 0), (3, 1)] {
                video.renderer.finish_frame();
                sys.mem.vram[0] = byte;
                sys.set_reg(0, video.renderer.write_register(0, mode));
                video.vcount = 0;
                video.draw_scanline(&sys.display_memory());
            }
        });
        let counts: std::collections::BTreeMap<_, _> = counts.collect();
        assert_eq!(counts["dist.ppu.row.cache_hit"], 1);
        assert_eq!(counts["dist.ppu.row.compose"], 3);
        assert_eq!(counts["dist.ppu.invalidate.snapshot"], 1);
        assert_eq!(counts["dist.ppu.invalidate.background_vram"], 1);
        assert_eq!(counts["dist.ppu.miss.empty"], 2);
        assert_eq!(counts["dist.ppu.miss.changed_key"], 1);
        assert_eq!(counts["dist.ppu.composition.indexed"], 1);
        assert_eq!(counts["dist.ppu.composition.scalar"], 2);
    }

    #[test]
    fn repeated_scanlines_advance_affine_state_and_respect_later_writes() {
        let mut sys = System::new(Vec::new());
        let mut video = Video::new();
        sys.set_reg(0, video.renderer.write_register(0, 0x403));
        sys.mem.vram[0] = 1;
        sys.mem.vram[2 * WIDTH] = 2;
        for _ in 0..2 {
            video.renderer.finish_frame();
            video.vcount = 0;
            video.draw_scanline(&sys.display_memory());
            assert_eq!(video.renderer.sy, 256);
            video.vcount = 1;
            video.draw_scanline(&sys.display_memory());
            assert_eq!(video.output[WIDTH], color565(2));
        }
        video.renderer.finish_frame();
        video.vcount = 0;
        video.draw_scanline(&sys.display_memory());
        video.renderer.store(&mut sys.mem.vram, 2 * WIDTH, &[3]);
        video.vcount = 1;
        video.draw_scanline(&sys.display_memory());
        assert_eq!(video.output[WIDTH], color565(3));
    }

    #[test]
    fn text_scroll_reuses_indices_but_not_colors_or_changed_tiles() {
        let mut sys = System::new(Vec::new());
        let mut video = Video::new();
        sys.set_reg(0, video.renderer.write_register(0, 0x100));
        sys.set_reg(8, 0x8180); // 8bpp map, second screen block below the first
        sys.mem.vram[..8].copy_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        sys.mem.vram[64..72].fill(9);
        sys.mem.vram[0x802] = 1;
        sys.mem.vram[0x1000] = 1;
        for index in 1..=10 {
            sys.mem.palette[index * 2] = index as u8;
        }
        let mut draw = |sys: &mut System, x, y| {
            video.renderer.finish_frame();
            sys.set_reg(0x10, x);
            sys.set_reg(0x12, y);
            video.vcount = 0;
            video.draw_scanline(&sys.display_memory());
            video.output[0]
        };
        assert_eq!(draw(&mut sys, 0, 0), color565(1));
        assert_eq!(draw(&mut sys, 7, 0), color565(8));
        sys.mem.palette[16] = 20;
        assert_eq!(draw(&mut sys, 7, 0), color565(20));
        assert_eq!(draw(&mut sys, 8, 0), color565(9));
        assert_eq!(draw(&mut sys, 0, 0), color565(1));
        assert_eq!(draw(&mut sys, 0, 256), color565(9));
        sys.mem.vram[64] = 10;
        assert_eq!(draw(&mut sys, 0, 256), color565(10));
    }

    #[test]
    fn vblank_palette_changes_recolor_banked_and_8bpp_sprites() {
        let mut sys = System::new(Vec::new());
        let mut video = Video::new();
        sys.set_reg(0, video.renderer.write_register(0, 0x1000));
        for obj in sys.mem.oam.as_chunks_mut::<8>().0 {
            obj[1] = 2;
        }
        sys.mem.oam[1] = 0;
        sys.mem.oam[5] = 0xf0; // 4bpp bank 15
        sys.mem.oam[9] = 0x20; // 8bpp, ignores bank selector
        sys.mem.oam[10] = 8;
        sys.mem.vram[0x10000] = 0xf1;
        video.vcount = 0;
        for color in [7, 19, 0] {
            video.renderer.finish_frame();
            sys.mem.palette[512 + 2 * 0xf1] = color;
            video.draw_scanline(&sys.display_memory());
            assert_eq!(
                [video.output[0], video.output[8]],
                [color565(u16::from(color)); 2]
            );
        }
    }

    #[test]
    fn vblank_sprite_moves_redraw_old_and_new_bounds_and_matrix_users() {
        let mut sys = System::new(Vec::new());
        let mut video = Video::new();
        sys.set_reg(0, video.renderer.write_register(0, 0x1000));
        for obj in sys.mem.oam.as_chunks_mut::<8>().0 {
            obj[1] = 2;
        }
        sys.mem.oam[1] = 1; // affine, matrix zero
        sys.mem.oam[7] = 1; // PA = 1.0
        sys.mem.oam[31] = 1; // PD = 1.0, held in a disabled entry
        sys.mem.vram[0x10000] = 1;
        sys.mem.palette[514] = 7;
        for (y, pd, expected) in [(0, 1, [7, 0]), (16, 1, [0, 7]), (16, 0, [0, 0])] {
            sys.mem.oam[0] = y;
            sys.mem.oam[31] = pd;
            video.renderer.finish_frame();
            for line in [0, 16] {
                video.vcount = line;
                video.draw_scanline(&sys.display_memory());
            }
            assert_eq!(
                [video.output[0], video.output[16 * WIDTH]],
                expected.map(color565)
            );
        }
    }

    #[test]
    fn vblank_memory_and_register_changes_redraw_the_same_line() {
        let mut sys = System::new(Vec::new());
        let mut video = Video::new();
        sys.set_reg(0, 0);
        video.vcount = 0;
        for (color, blank, expected) in [(1, false, 1), (2, false, 2), (2, true, 0x7fff)] {
            video.renderer.finish_frame();
            sys.mem.palette[0] = color;
            sys.set_reg(
                0,
                video
                    .renderer
                    .write_register(0, if blank { 0x80 } else { 0 }),
            );
            video.draw_scanline(&sys.display_memory());
            assert_eq!(video.output[0], color565(expected));
        }
    }
}
