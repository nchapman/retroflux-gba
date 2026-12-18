//! Display timing: HDraw/HBlank alternation, VCOUNT and DISPSTAT bookkeeping,
//! scanline drawing and the VBlank DMA/IRQ triggers.
//!
//! A line is 1232 cycles: 1008 of drawing followed by 224 of HBlank. The
//! scanline is rendered when its HBlank starts, from the register state at
//! that moment. Frames end when VCOUNT reaches 160 at the start of HDraw.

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
    /// Enable counters per background: 0 off, 4 on, 1..3 being enabled one
    /// step per drawn line, negative being disabled early. A layer enabled
    /// mid-frame in a bitmap mode only draws two lines later.
    pub enabled: [i32; 4],
    /// Line that follows the one being drawn; 0 at frame start.
    pub next_y: usize,
}

impl Video {
    /// A controller at the power-on line with an empty frame.
    pub fn new() -> Self {
        Self {
            vcount: RESET_VCOUNT,
            hblank_next: true,
            frame_done: false,
            should_stall: false,
            frame_counter: 0,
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
        self.renderer = Renderer::new();
        // Rows never drawn yet read as the forced-blank white.
        self.output.fill(color565(0x7FFF));
    }

    fn start_hdraw(&mut self, sys: &mut System, late: i64) {
        self.hblank_next = true;
        sys.timeline.schedule(Event::Video, HDRAW_LENGTH - late, 0);
        self.vcount = (self.vcount + 1) % VERTICAL_TOTAL;
        sys.set_reg(io::VCOUNT, self.vcount);
        if self.vcount < VERTICAL_PIXELS {
            self.should_stall = true;
        }
        let mut dispstat = sys.reg(io::DISPSTAT) & !DISPSTAT_HBLANK;
        if self.vcount == dispstat >> 8 {
            dispstat |= DISPSTAT_VCOUNT_MATCH;
            sys.set_reg(io::DISPSTAT, dispstat);
            if dispstat & DISPSTAT_VCOUNT_IRQ != 0 {
                sys.raise_irq(IRQ_VCOUNT, late);
            }
        } else {
            dispstat &= !DISPSTAT_VCOUNT_MATCH;
            sys.set_reg(io::DISPSTAT, dispstat);
        }
        match self.vcount {
            0 => super::io::test_keypad_irq(sys),
            VERTICAL_PIXELS => self.enter_vblank(sys, dispstat, late),
            x if x == VERTICAL_TOTAL - 1 => {
                sys.set_reg(io::DISPSTAT, sys.reg(io::DISPSTAT) & !DISPSTAT_VBLANK)
            }
            _ => {}
        }
    }

    fn enter_vblank(&mut self, sys: &mut System, dispstat: u16, late: i64) {
        let dispstat = dispstat | DISPSTAT_VBLANK;
        sys.set_reg(io::DISPSTAT, dispstat);
        self.renderer.finish_frame();
        dma::run_vblank(sys, -late);
        if dispstat & DISPSTAT_VBLANK_IRQ != 0 {
            sys.raise_irq(IRQ_VBLANK, late);
        }
        self.frame_counter = self.frame_counter.wrapping_add(1);
        self.frame_done = true;
        sys.early_exit = true;
    }

    fn start_hblank(&mut self, sys: &mut System, late: i64) {
        self.hblank_next = false;
        sys.timeline.schedule(Event::Video, HBLANK_LENGTH - late, 0);
        let dispstat = sys.reg(io::DISPSTAT) | DISPSTAT_HBLANK;
        sys.set_reg(io::DISPSTAT, dispstat);
        if self.vcount < VERTICAL_PIXELS {
            self.draw_scanline(sys);
            dma::run_hblank(sys, -late);
        }
        if (2..VERTICAL_PIXELS + 2).contains(&self.vcount) {
            dma::run_display_start(sys, -late);
        }
        if dispstat & DISPSTAT_HBLANK_IRQ != 0 {
            sys.raise_irq(IRQ_HBLANK, late - 6);
        }
        self.should_stall = false;
    }

    fn draw_scanline(&mut self, sys: &System) {
        let y = self.vcount as usize;
        let row = self.renderer.scanline(sys, y);
        let start = y * super::WIDTH;
        self.output[start..start + super::WIDTH].copy_from_slice(row);
    }
}

/// Fire the due video event, `late` cycles after its scheduled time.
pub fn tick(sys: &mut System, late: i64) {
    let mut video = std::mem::take(&mut sys.video);
    if video.hblank_next {
        video.start_hblank(sys, late);
    } else {
        video.start_hdraw(sys, late);
    }
    sys.video = video;
}

impl Renderer {
    fn new() -> Self {
        Self {
            row: vec![0; super::WIDTH],
            sprites: vec![layers::Sprite::default(); super::WIDTH],
            sx: 0,
            sy: 0,
            refx: 0,
            refy: 0,
            dx: 256,
            dmx: 0,
            dy: 0,
            dmy: 256,
            enabled: [0; 4],
            next_y: 0,
        }
    }

    /// Reload the reference point at the end of a frame and settle layers that
    /// were still being enabled.
    pub fn finish_frame(&mut self) {
        self.next_y = 0;
        self.sx = self.refx;
        self.sy = self.refy;
        for enabled in &mut self.enabled {
            if *enabled > 0 {
                *enabled = ENABLED_MAX;
            }
        }
    }

    /// Apply a video register write and return the value the register keeps.
    pub fn write_register(&mut self, address: u32, value: u16) -> u16 {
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

    /// Compose line `y` from the current register state and advance the
    /// BG2 reference point. Forced-blank lines skip both.
    fn scanline(&mut self, sys: &System, y: usize) -> &[u16] {
        self.next_y = if y == super::HEIGHT - 1 { 0 } else { y + 1 };
        let dispcnt = sys.reg(io::DISPCNT);
        if dispcnt & 0x80 != 0 {
            self.forced_blank();
            return &self.row;
        }
        let mode = dispcnt & 7;
        if mode <= 1 {
            self.tile_line(sys, y, mode);
        } else {
            self.render_line(sys, dispcnt);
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
        &self.row
    }

    fn forced_blank(&mut self) {
        self.row.fill(color565(0x7FFF));
    }

    fn render_line(&mut self, sys: &System, dispcnt: u16) {
        let backdrop = color565(u16::from_le_bytes([sys.mem.palette[0], sys.mem.palette[1]]));
        self.row.fill(backdrop);
        // Bitmap modes draw BG2 only once fully enabled; other modes draw no
        // layers yet.
        if self.enabled[2] != ENABLED_MAX {
            return;
        }
        let source_y = self.sy >> 8;
        if source_y < 0 {
            return;
        }
        let source_y = source_y as usize;
        match dispcnt & 7 {
            3 => self.bitmap16_line(sys, source_y, 0, super::WIDTH),
            4 => self.bitmap8_line(sys, source_y, if dispcnt & 0x10 != 0 { 0xA000 } else { 0 }),
            5 => self.bitmap16_line(
                sys,
                source_y,
                if dispcnt & 0x10 != 0 { 0xA000 } else { 0 },
                160,
            ),
            _ => {}
        }
    }

    /// Mode 3 (240 wide) and mode 5 (160 wide) 16-bit bitmap lines; the
    /// pixels are opaque.
    fn bitmap16_line(&mut self, sys: &System, y: usize, page: usize, width: usize) {
        let stride = if width == 160 { 320 } else { 480 };
        let base = page + y * stride;
        let vram = &sys.mem.vram;
        if base + 2 > vram.len() {
            return;
        }
        for x in 0..width {
            let offset = base + x * 2;
            if offset + 2 > vram.len() {
                break;
            }
            self.row[x] = color565(u16::from_le_bytes([vram[offset], vram[offset + 1]]));
        }
    }

    /// Mode 4 paletted bitmap line; index 0 is transparent.
    fn bitmap8_line(&mut self, sys: &System, y: usize, page: usize) {
        let base = page + y * super::WIDTH;
        let vram = &sys.mem.vram;
        for x in 0..super::WIDTH {
            let index = match vram.get(base + x) {
                Some(&index) if index != 0 => index as usize,
                _ => continue,
            };
            self.row[x] = color565(u16::from_le_bytes([
                sys.mem.palette[index * 2],
                sys.mem.palette[index * 2 + 1],
            ]));
        }
    }
}

/// Convert a GBA 15-bit BGR color to the oracle's 16-bit output layout.
pub fn color565(color: u16) -> u16 {
    let r = u32::from(color & 0x1F);
    let g = u32::from(color >> 5 & 0x1F);
    let b = u32::from(color >> 10 & 0x1F);
    ((r << 11) | (g << 6) | b) as u16
}
