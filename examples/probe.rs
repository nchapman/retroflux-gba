//! Run a ROM for a number of frames and write the frames a frontend would
//! observe, in the same layout as `tools/capture.py`, for side-by-side
//! inspection during development.
//!
//!     cargo run --release --example probe -- ROM.gba OUT_DIR [--frames N]

use std::{env, fs, io::Write, path::PathBuf};

use native_retroflux_gba::{arm, gba::Gba};

fn rgb565_bytes(frame: &[u16]) -> Vec<u8> {
    frame.iter().flat_map(|p| p.to_le_bytes()).collect()
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let mut frames = 2;
    let mut out = PathBuf::from("cap");
    let mut rom = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--frames" => {
                frames = args[i + 1].parse().unwrap_or(2);
                i += 2;
            }
            "--out" => {
                out = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            arg => {
                rom = Some(fs::read(arg).expect("read ROM"));
                i += 1;
            }
        }
    }
    let rom = rom.unwrap_or_default();
    if let Ok(at) = std::env::var("EWRAM") {
        let mut gba = Gba::new(rom);
        for _ in 0..60 {
            arm::step(&mut gba.cpu, &mut gba.sys);
        }
        let at: usize = at.parse().unwrap_or(0);
        let bytes = &gba.sys.mem.ewram[at..at + 64];
        for (i, chunk) in bytes.chunks(4).enumerate() {
            println!(
                "ewram[{:03x}] = {:08x}",
                at + i * 4,
                u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]])
            );
        }
        return;
    }
    if let Ok(at) = std::env::var("VRAM") {
        vram_dump(rom, at.parse().unwrap_or(0), 32);
        return;
    }
    if std::env::var("DBG2").is_ok() {
        debug_mem(rom);
        return;
    }
    if std::env::var("DBG").is_ok() {
        debug_io(rom);
        return;
    }
    if std::env::var("TRACE").is_ok() {
        trace(
            rom,
            std::env::var("TRACE")
                .unwrap_or_default()
                .parse()
                .unwrap_or(40),
        );
        return;
    }
    fs::create_dir_all(&out).expect("create output directory");
    let mut gba = Gba::new(rom);
    let mut summary = fs::File::create(out.join("summary.txt")).expect("summary");
    for step in 1..=frames {
        gba.run_frame();
        let frame = &gba.sys.video.output;
        fs::write(
            out.join(format!("frame_{step:04}.rgb565")),
            rgb565_bytes(frame),
        )
        .expect("frame");
        writeln!(summary, "step {step}: presentations=1 samples=0 frame=yes").expect("summary");
    }
}

/// Trace the first instructions of a ROM: `probe --trace ROM`.
pub fn trace(rom: Vec<u8>, count: usize) {
    let mut gba = Gba::new(rom);
    for _ in 0..count {
        let pc = gba.cpu.r[15];
        let op = gba.cpu.prefetch[0];
        arm::step(&mut gba.cpu, &mut gba.sys);
        println!(
            "pc={pc:08x} op={op:08x} cycles={} r1={:08x} r4={:08x} r5={:08x} r2={:08x} cpsr={:08x}",
            gba.cpu.cycles, gba.cpu.r[1], gba.cpu.r[4], gba.cpu.r[5], gba.cpu.r[2], gba.cpu.cpsr
        );
    }
    println!("dispcnt={:04x}", gba.sys.reg(0x000));
}

pub fn debug_io(rom: Vec<u8>) {
    let mut gba = Gba::new(rom);
    println!(
        "dispcnt before={:04x} rom_len={:#x}",
        gba.sys.reg(0),
        gba.sys.mem.rom_len()
    );
    gba.sys.set_reg(0, 0x403);
    println!("dispcnt after set_reg={:04x}", gba.sys.reg(0));
    let mut c = 0;
    let v = gba.sys.load32(&gba.cpu, 0x080000DC, &mut c);
    println!("load32 dc = {:08x} cycles {}", v, c);
    let mut c = 0;
    gba.sys.store16(&mut gba.cpu, 0x04000000, 0x403, &mut c);
    println!("dispcnt after store16={:04x} cycles {}", gba.sys.reg(0), c);
}

pub fn vram_dump(rom: Vec<u8>, address: usize, len: usize) {
    let mut gba = Gba::new(rom);
    for _ in 0..40 {
        arm::step(&mut gba.cpu, &mut gba.sys);
    }
    let at = address & 0x1FFFF;
    println!("vram: {:02x?}", &gba.sys.mem.vram[at..at + len]);
    println!("dispcnt {:04x}", gba.sys.reg(0));
}

pub fn debug_mem(rom: Vec<u8>) {
    let mut gba = Gba::new(rom);
    let mut c = 0;
    let v = gba.sys.load16(&gba.cpu, 0x08000106, &mut c);
    println!("load16 08000106 = {:x} cycles {}", v, c);
    let v = gba.sys.load16(&gba.cpu, 0x08000104, &mut c);
    println!("load16 08000104 = {:x}", v);
    gba.sys.store16(&mut gba.cpu, 0x060012C2, 0x0001, &mut c);
    println!(
        "vram[0x12C2..] = {:02x?} wait={}",
        &gba.sys.mem.vram[0x12C2..0x12C8],
        c
    );
    let v = gba.sys.load16(&gba.cpu, 0x060012C2, &mut c);
    println!("load16 060012C2 = {:x}", v);
}
