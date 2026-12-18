//! The framebuffer already holds the last result for each scanline. Reuse it
//! only with identical video memory, display registers and renderer latches.
use super::{Renderer, System};
use crate::{gba::HEIGHT, memory::Memory};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct RowKey {
    display: u16,
    // BG0CNT through BLDY; exclude the changing DISPSTAT and VCOUNT.
    registers: [u16; 39],
    affine: [i32; 6],
    enabled: [i32; 4],
}

impl RowKey {
    pub(super) fn new(sys: &System, r: &Renderer) -> Self {
        let mut registers = [0; 39];
        registers.copy_from_slice(&sys.regs[4..=0x54 / 2]);
        Self {
            display: sys.regs[0],
            registers,
            affine: [r.sx, r.sy, r.dx, r.dy, r.dmx, r.dmy],
            enabled: r.enabled,
        }
    }
}

#[derive(Default)]
pub(super) struct RowCache {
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
        if !self.valid
            || self.snapshot[..vram] != mem.vram
            || self.snapshot[vram..palette] != mem.palette
            || self.snapshot[palette..] != mem.oam
        {
            self.rows.fill(None);
            self.snapshot.clear();
            self.snapshot.extend_from_slice(&mem.vram);
            self.snapshot.extend_from_slice(&mem.palette);
            self.snapshot.extend_from_slice(&mem.oam);
            self.valid = true;
        }
    }

    pub(super) fn hit(&mut self, y: usize, key: RowKey) -> bool {
        if !self.valid {
            return false;
        }
        let row = &mut self.rows[y];
        if *row == Some(key) {
            return true;
        }
        *row = Some(key);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gba::{
        WIDTH,
        video::{Video, color565},
    };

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
            video.draw_scanline(&sys);
            assert_eq!(video.renderer.sy, 256);
            video.vcount = 1;
            video.draw_scanline(&sys);
            assert_eq!(video.output[WIDTH], color565(2));
        }
        video.renderer.finish_frame();
        video.vcount = 0;
        video.draw_scanline(&sys);
        video.renderer.store(&mut sys.mem.vram, 2 * WIDTH, &[3]);
        video.vcount = 1;
        video.draw_scanline(&sys);
        assert_eq!(video.output[WIDTH], color565(3));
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
            video.draw_scanline(&sys);
            assert_eq!(video.output[0], color565(expected));
        }
    }
}
