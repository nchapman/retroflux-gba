//! Display timing: HDraw/HBlank alternation, VCOUNT and DISPSTAT bookkeeping,
//! scanline drawing and the VBlank DMA/IRQ triggers.
//!
//! A line is 1232 cycles: 1008 of drawing followed by 224 of HBlank. The
//! scanline is rendered when its HBlank starts, from the register state at
//! that moment. Frames end when VCOUNT reaches 160 at the start of HDraw.

mod cache;
mod layers;

use super::{System, dma, io};
use crate::timeline::Event;

/// HBlank on line 126 starts 89 cycles after the first instruction,
/// which executes at master cycle 28 on a skipped-firmware boot.
pub const SKIP_BIOS_DELAY: i64 = 117;
/// Cycles of drawing per line.
pub const HDRAW_LENGTH: i64 = 1008;
/// Cycles of HBlank per line.
pub const HBLANK_LENGTH: i64 = 224;
/// Visible lines per frame.
pub const VERTICAL_PIXELS: u16 = 160;
/// Lines per frame including VBlank.
pub const VERTICAL_TOTAL: u16 = 228;
/// Line the display is on at the firmware hand-off.
pub const RESET_VCOUNT: u16 = 0x7E;

const DISPSTAT_VBLANK: u16 = 1 << 0;
const DISPSTAT_HBLANK: u16 = 1 << 1;
const DISPSTAT_VCOUNT_MATCH: u16 = 1 << 2;
const DISPSTAT_VBLANK_IRQ: u16 = 1 << 3;
const DISPSTAT_HBLANK_IRQ: u16 = 1 << 4;
const DISPSTAT_VCOUNT_IRQ: u16 = 1 << 5;

/// VBlank interrupt bit in IE/IF.
pub const IRQ_VBLANK: u16 = 1 << 0;
/// HBlank interrupt bit in IE/IF.
pub const IRQ_HBLANK: u16 = 1 << 1;
/// VCount match interrupt bit in IE/IF.
pub const IRQ_VCOUNT: u16 = 1 << 2;

/// A scanline borrows only the bus data it reads. This keeps the display
/// controller in place through both halves of every scanline.
struct DisplayMemory<'a> {
    mem: &'a crate::memory::Memory,
    regs: &'a [u16; super::IO_SIZE / 2],
}

impl DisplayMemory<'_> {
    fn reg(&self, address: u32) -> u16 {
        self.regs[address as usize / 2]
    }
}

#[cfg(test)]
impl System {
    fn display_memory(&self) -> DisplayMemory<'_> {
        DisplayMemory {
            mem: &self.mem,
            regs: &self.regs,
        }
    }
}

/// The display controller.
#[derive(Default)]
pub struct Video {
    /// Current line, 0-227.
    pub vcount: u16,
    /// `true` while the scheduled event starts HBlank (drawing), `false` for HDraw.
    pub hblank_next: bool,
    /// Set when the frame was presented at VBlank.
    pub frame_done: bool,
    /// Set at the start of HDraw for visible lines: VRAM accesses may stall.
    pub should_stall: bool,
    /// Frames presented since reset.
    pub frame_counter: u32,
    skip_remaining: u8,
    /// The frame presented at the last VBlank in RGB565 (red in bits 11-15,
    /// green in 6-10, blue in 0-4).
    pub output: Vec<u16>,
    /// Scanline composition state.
    pub renderer: Renderer,
}

/// Background layer fully enabled in the oracle's renderer.
const ENABLED_MAX: i32 = 4;

/// Per-scanline drawing state.
#[derive(Default)]
pub struct Renderer {
    /// Row being composed during HBlank.
    row: Vec<u16>,
    sprites: Vec<layers::Sprite>,
    object_rows: layers::ObjectRows,
    /// BG2 signed 20.8 reference point. Reload from BG2X/BG2Y at frame
    /// end and on register writes.
    pub sx: i32,
    /// Vertical reference point.
    pub sy: i32,
    /// Horizontal reference point reload value.
    pub refx: i32,
    /// Vertical reference point reload value.
    pub refy: i32,
    /// Per-pixel steps (BG2PA, BG2PC) and per-line steps (BG2PB, BG2PD),
    /// stored as signed 8.8 fixed-point values.
    /// Horizontal step per pixel (BG2PA).
    pub dx: i32,
    /// Horizontal step per line (BG2PB).
    pub dmx: i32,
    /// Vertical step per pixel (BG2PC).
    pub dy: i32,
    /// Vertical step per line (BG2PD).
    pub dmy: i32,
    // BG3 displacement accumulated since each reference register was loaded.
    bg3_offset: [i32; 2],
    /// Enable counters per background: 0 off, 4 on, 1..3 being enabled one
    /// step per drawn line, negative being disabled early. A layer enabled
    /// mid-frame in a bitmap mode only draws two lines later.
    pub enabled: [i32; 4],
    /// Line that follows the one being drawn; 0 at frame start.
    pub next_y: usize,
    // Reset forces white without writing DISPCNT into the scanline cache.
    // Only the all-zero register image can alias those initial white rows.
    nonzero_registers: u64,
    reset_rows: [u64; 3],
    cache: cache::RowCache,
}

// The frame and reset-row mask are observable. The decoded row cache,
// object indices and line scratch are rebuilt from restored physical memory.
crate::state::record!(Video { vcount, hblank_next, frame_done, should_stall, frame_counter, skip_remaining, output, renderer }
    check |v| v.vcount < VERTICAL_TOTAL && v.skip_remaining <= 10);
crate::state::record!(Renderer {
    sx, sy, refx, refy, dx, dmx, dy, dmy, bg3_offset, enabled, next_y, nonzero_registers, reset_rows,
} skip { row, sprites, object_rows, cache } check |r| r.next_y < super::HEIGHT && r.enabled.iter().all(|n| (-4..=ENABLED_MAX).contains(n))
    && [r.dx, r.dmx, r.dy, r.dmy].iter().all(|n| i16::try_from(*n).is_ok())
    && r.bg3_offset.iter().all(|n| n.unsigned_abs() < 1 << 24)
    && [r.sx, r.sy, r.refx, r.refy].iter().all(|n| n.unsigned_abs() < 1 << 29));

impl Video {
    /// A controller at the power-on line with an empty frame.
    pub fn new() -> Self {
        Self {
            vcount: RESET_VCOUNT,
            hblank_next: true,
            frame_done: false,
            should_stall: false,
            frame_counter: 0,
            skip_remaining: 0,
            output: vec![0; super::WIDTH * super::HEIGHT],
            renderer: Renderer::new(),
        }
    }

    /// Skipped-firmware phase: line 126 with its HBlank [`SKIP_BIOS_DELAY`] away.
    pub fn reset(&mut self) {
        self.vcount = RESET_VCOUNT;
        // The skipped firmware's first event starts HBlank of line 126.
        self.hblank_next = true;
        self.frame_done = false;
        self.should_stall = false;
        self.frame_counter = 0;
        self.skip_remaining = 0;
        self.renderer = Renderer::new();
        // Rows never drawn yet read as the forced-blank white.
        self.output.fill(color565(0x7FFF));
    }

    fn start_hdraw(sys: &mut System, late: i64) {
        sys.video.hblank_next = true;
        sys.video.vcount = (sys.video.vcount + 1) % VERTICAL_TOTAL;
        sys.set_reg(io::VCOUNT, sys.video.vcount);
        if sys.video.vcount < VERTICAL_PIXELS {
            sys.video.should_stall = true;
        }
        let mut dispstat = sys.reg(io::DISPSTAT) & !DISPSTAT_HBLANK;
        if sys.video.vcount == dispstat >> 8 {
            dispstat |= DISPSTAT_VCOUNT_MATCH;
            sys.set_reg(io::DISPSTAT, dispstat);
            if dispstat & DISPSTAT_VCOUNT_IRQ != 0 {
                sys.raise_irq(IRQ_VCOUNT, late);
            }
        } else {
            dispstat &= !DISPSTAT_VCOUNT_MATCH;
            sys.set_reg(io::DISPSTAT, dispstat);
        }
        match sys.video.vcount {
            0 => super::io::test_keypad_irq(sys),
            VERTICAL_PIXELS => Self::enter_vblank(sys, dispstat, late),
            x if x == VERTICAL_TOTAL - 1 => {
                sys.set_reg(io::DISPSTAT, sys.reg(io::DISPSTAT) & !DISPSTAT_VBLANK)
            }
            _ => {}
        }
    }

    fn enter_vblank(sys: &mut System, dispstat: u16, late: i64) {
        let dispstat = dispstat | DISPSTAT_VBLANK;
        sys.set_reg(io::DISPSTAT, dispstat);
        if sys.video.skip_remaining == 0 {
            sys.video.renderer.finish_frame();
            sys.video.skip_remaining = sys.settings.frameskip;
        } else {
            sys.video.skip_remaining -= 1;
        }
        dma::run_vblank(sys, -late);
        if dispstat & DISPSTAT_VBLANK_IRQ != 0 {
            sys.raise_irq(IRQ_VBLANK, late);
        }
        sys.video.frame_counter = sys.video.frame_counter.wrapping_add(1);
        sys.video.frame_done = true;
        sys.early_exit = true;
    }

    fn start_hblank(sys: &mut System, late: i64) {
        sys.video.hblank_next = false;
        let dispstat = sys.reg(io::DISPSTAT) | DISPSTAT_HBLANK;
        sys.set_reg(io::DISPSTAT, dispstat);
        if sys.video.vcount < VERTICAL_PIXELS {
            // Skipping only suppresses drawing; timing, DMA and IRQs continue.
            if sys.video.skip_remaining == 0 {
                sys.video.draw_scanline(&DisplayMemory {
                    mem: &sys.mem,
                    regs: &sys.regs,
                });
            }
            dma::run_hblank(sys, -late);
        }
        if (2..VERTICAL_PIXELS + 2).contains(&sys.video.vcount) {
            dma::run_display_start(sys, -late);
        }
        if dispstat & DISPSTAT_HBLANK_IRQ != 0 {
            sys.raise_irq(IRQ_HBLANK, late - 6);
        }
        sys.video.should_stall = false;
    }

    fn draw_scanline(&mut self, sys: &DisplayMemory<'_>) {
        let y = self.vcount as usize;
        let renderer = &mut self.renderer;
        if y == 0 {
            renderer.cache.begin_frame(sys.mem);
        }
        let dispcnt = sys.reg(io::DISPCNT);
        if renderer.reuse_reset_row(y, dispcnt) {
            #[cfg(feature = "profile")]
            crate::profile::add(crate::profile::Counter::ResetRow, 1);
            return;
        }
        let mode = dispcnt & 7;
        let key = cache::RowKey::new(sys, renderer);
        let hit = renderer.cache.hit(y, key);
        #[cfg(feature = "profile")]
        crate::profile::add(
            if hit {
                crate::profile::Counter::CachedRow
            } else if dispcnt & 0x80 != 0 {
                crate::profile::Counter::BlankRow
            } else {
                crate::profile::Counter::ComposedRow
            },
            1,
        );
        if !hit {
            if dispcnt & 0x80 != 0 {
                renderer.forced_blank();
            } else {
                renderer.compose_line(sys, y, mode);
            }
            let start = y * super::WIDTH;
            self.output[start..start + super::WIDTH].copy_from_slice(&renderer.row);
        }
        if dispcnt & 0x80 == 0 {
            renderer.advance_line(sys, mode);
        }
    }
}

/// Fire the due video event, `late` cycles after its scheduled time.
pub fn tick(sys: &mut System, late: i64) {
    // Callers stepping individual lines can edit raw memory between ticks.
    sys.video.renderer.cache.invalidate();
    tick_after(sys, late, 0);
}

pub(super) fn tick_after(sys: &mut System, late: i64, elapsed: i64) {
    // An earlier event in this batch can already have charged a CPU
    // pipeline refill. Schedule relative to that clock, not the batch start.
    let length = if sys.video.hblank_next {
        HBLANK_LENGTH
    } else {
        HDRAW_LENGTH
    };
    sys.timeline.schedule(Event::Video, length - late, elapsed);
    if sys.video.hblank_next {
        Video::start_hblank(sys, late);
    } else {
        Video::start_hdraw(sys, late);
    }
}

impl Renderer {
    fn new() -> Self {
        Self {
            row: vec![0; super::WIDTH],
            sprites: vec![layers::Sprite::default(); super::WIDTH],
            object_rows: layers::ObjectRows::default(),
            sx: 0,
            sy: 0,
            refx: 0,
            refy: 0,
            dx: 256,
            dmx: 0,
            dy: 0,
            dmy: 256,
            bg3_offset: [0; 2],
            enabled: [0; 4],
            next_y: 0,
            nonzero_registers: 0,
            reset_rows: [0; 3],
            cache: cache::RowCache::new(),
        }
    }

    /// Reload the reference point at the end of a frame and settle layers that
    /// were still being enabled.
    pub fn finish_frame(&mut self) {
        self.next_y = 0;
        self.sx = self.refx;
        self.sy = self.refy;
        self.bg3_offset = [0; 2];
        for enabled in &mut self.enabled {
            if *enabled > 0 {
                *enabled = ENABLED_MAX;
            }
        }
    }

    /// Apply a video register write and return the value the register keeps.
    pub fn write_register(&mut self, address: u32, value: u16) -> u16 {
        let bit = 1_u64 << (address / 2);
        self.nonzero_registers &= !bit;
        if value != 0 {
            self.nonzero_registers |= bit;
            self.reset_rows[self.next_y / 64] &= !(1 << (self.next_y % 64));
        }
        match address {
            io::DISPCNT => {
                let value = value & 0xFFF7;
                let mode = value & 7;
                for bg in 0..4 {
                    self.enable_bg(bg, value >> (8 + bg) & 1 != 0, mode);
                }
                value
            }
            io::BG2PA => {
                self.dx = i32::from(value as i16);
                value
            }
            io::BG2PB => {
                self.dmx = i32::from(value as i16);
                value
            }
            io::BG2PC => {
                self.dy = i32::from(value as i16);
                value
            }
            io::BG2PD => {
                self.dmy = i32::from(value as i16);
                value
            }
            0x038..=0x03F => {
                self.bg3_offset[usize::from(address >= 0x03c)] = 0;
                value
            }
            0x028..=0x02F => {
                let x = address < 0x02C;
                let high = address & 2 != 0;
                let reference = if x { &mut self.refx } else { &mut self.refy };
                let bits = *reference as u32;
                let bits = if high {
                    bits & 0xFFFF | u32::from(value) << 16
                } else {
                    bits & 0xFFFF_0000 | u32::from(value)
                };
                // The upper half is sign-extended from 28 bits.
                *reference = if high {
                    (bits << 4) as i32 >> 4
                } else {
                    bits as i32
                };
                if x {
                    self.sx = self.refx;
                } else {
                    self.sy = self.refy;
                }
                value
            }
            _ => value,
        }
    }

    /// Track a background's enable bit as the oracle does: mid-frame enables
    /// take effect two lines later in bitmap modes, one line in tile modes.
    fn enable_bg(&mut self, bg: usize, active: bool, mode: u16) {
        let was = self.enabled[bg];
        let enabled = &mut self.enabled[bg];
        if !active {
            if self.next_y == 0 || (was > 0 && was < ENABLED_MAX) {
                *enabled = 0;
            } else if was == ENABLED_MAX {
                *enabled = -2;
            }
        } else if was == 0 {
            if self.next_y == 0 {
                *enabled = ENABLED_MAX;
            } else {
                *enabled = if mode > 2 { 2 } else { 1 };
            }
        } else if was < 0 {
            *enabled = ENABLED_MAX;
        }
    }

    /// VBlank writes are compared in bulk at line zero. During active
    /// display a changed byte can affect the very next scanline.
    pub(super) fn memory_changed(&mut self) {
        if self.next_y != 0 {
            self.cache.invalidate();
        }
    }

    pub(super) fn store(&mut self, memory: &mut [u8], offset: usize, value: &[u8]) {
        let target = &mut memory[offset..offset + value.len()];
        if target != value {
            target.copy_from_slice(value);
            self.reset_rows = [0; 3];
            self.memory_changed();
        }
    }

    fn reuse_reset_row(&mut self, y: usize, dispcnt: u16) -> bool {
        self.next_y = if y == super::HEIGHT - 1 { 0 } else { y + 1 };
        let rows = &mut self.reset_rows[y / 64];
        let bit = 1 << (y % 64);
        if self.nonzero_registers != 0 {
            *rows &= !bit;
        } else if dispcnt & 0x80 != 0 {
            *rows |= bit;
        } else {
            return *rows & bit != 0;
        }
        false
    }

    // Reusing the previous pixels must not freeze the affine reference
    // point or the background enable pipeline.
    fn advance_line(&mut self, sys: &DisplayMemory<'_>, mode: u16) {
        if mode == 2 && self.enabled[3] == ENABLED_MAX {
            self.bg3_offset[0] += i32::from(sys.reg(0x32) as i16);
            self.bg3_offset[1] += i32::from(sys.reg(io::BG3PD) as i16);
        }
        if mode != 0 && self.enabled[2] == ENABLED_MAX {
            self.sx += self.dmx;
            self.sy += self.dmy;
        }
        for enabled in &mut self.enabled {
            if *enabled != 0 && *enabled < ENABLED_MAX {
                *enabled += 1;
            }
        }
    }

    fn forced_blank(&mut self) {
        self.row.fill(color565(0x7FFF));
    }
}

/// Convert a GBA 15-bit BGR color to the oracle's 16-bit output layout.
pub fn color565(color: u16) -> u16 {
    let r = u32::from(color & 0x1F);
    let g = u32::from(color >> 5 & 0x1F);
    let b = u32::from(color >> 10 & 0x1F);
    ((r << 11) | (g << 6) | b) as u16
}
