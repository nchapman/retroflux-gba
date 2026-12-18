//! Assemble the firmware image (`src/gba/bios.S`) with clang's ARMv4T
//! backend into the 16 KiB BIOS window the machine maps at 0x00000000.
//!
//! The same toolchain assembles the probe ROMs (`tools/mkrom.py`). Set
//! `CLANG` to use a specific compiler.

use std::{env, fs, path::PathBuf, process::Command};

/// BIOS window size; the image is zero padded to it.
const BIOS_SIZE: usize = 0x4000;

fn main() {
    if let Err(error) = assemble() {
        println!("cargo:error=firmware image: {error}");
        std::process::exit(1);
    }
}

/// Assemble the firmware into `$OUT_DIR/bios.bin`.
fn assemble() -> Result<(), String> {
    let manifest =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or("CARGO_MANIFEST_DIR unset")?);
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR unset")?);
    let source = manifest.join("src/gba/bios.S");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-env-changed=CLANG");
    let obj = out.join("bios.o");
    let clang = env::var_os("CLANG").unwrap_or_else(|| "clang".into());
    let status = Command::new(&clang)
        .args([
            "--target=arm-none-eabi",
            "-march=armv4t",
            "-x",
            "assembler",
            "-c",
        ])
        .arg(&source)
        .arg("-o")
        .arg(&obj)
        .status()
        .map_err(|e| format!("cannot run {clang:?}: {e}; set CLANG to an ARM-capable clang"))?;
    if !status.success() {
        return Err(format!(
            "{clang:?} failed to assemble {} ({status}); set CLANG to an ARM-capable clang",
            source.display()
        ));
    }
    let elf = fs::read(&obj).map_err(|e| format!("read {}: {e}", obj.display()))?;
    let text = elf_section(&elf, ".text")?;
    let mut image = vec![0u8; BIOS_SIZE];
    let fit = image.len();
    image.get_mut(..text.len()).ok_or_else(|| {
        format!(
            "firmware image is {} bytes, over the {fit}-byte window",
            text.len()
        )
    })?;
    image[..text.len()].copy_from_slice(text);
    fs::write(out.join("bios.bin"), image).map_err(|e| format!("write firmware image: {e}"))
}

/// Bytes of a section of a little-endian ELF32 object file.
fn elf_section<'a>(elf: &'a [u8], wanted: &str) -> Result<&'a [u8], String> {
    let u16_at = |offset: usize| -> Result<usize, String> {
        Ok(u16::from_le_bytes(
            elf.get(offset..offset + 2)
                .ok_or("truncated ELF header")?
                .try_into()
                .map_err(|_| "not an ELF32 header")?,
        ) as usize)
    };
    let u32_at = |offset: usize| -> Result<usize, String> {
        Ok(u32::from_le_bytes(
            elf.get(offset..offset + 4)
                .ok_or("truncated ELF header")?
                .try_into()
                .map_err(|_| "not an ELF32 header")?,
        ) as usize)
    };
    let magic = elf.get(..6).ok_or("empty object file")?;
    if magic != b"\x7fELF\x01\x01" {
        return Err("expected a little-endian ELF32 object".into());
    }
    let (shoff, shentsize, shnum, shstrndx) =
        (u32_at(0x20)?, u16_at(0x2E)?, u16_at(0x30)?, u16_at(0x32)?);
    let section = |index: usize| -> Result<&[u8], String> {
        let start = shoff + index * shentsize;
        elf.get(start..start + shentsize)
            .ok_or_else(|| format!("section header {index} lies outside the object file"))
    };
    let u32_of = |bytes: &[u8], at: usize| -> Result<usize, String> {
        Ok(u32::from_le_bytes(
            bytes
                .get(at..at + 4)
                .ok_or("short section header")?
                .try_into()
                .map_err(|_| "short section header")?,
        ) as usize)
    };
    let (strings_offset, strings_size) = {
        let header = section(shstrndx)?;
        (u32_of(header, 16)?, u32_of(header, 20)?)
    };
    let strings = elf
        .get(strings_offset..strings_offset + strings_size)
        .ok_or("section name table lies outside the object file")?;
    let name_of = |header: &[u8]| -> Result<&[u8], String> {
        let start = u32_of(header, 0)?;
        let name = strings.get(start..).ok_or("section name out of range")?;
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        Ok(&name[..end])
    };
    for index in 0..shnum {
        let header = section(index)?;
        if name_of(header)? == wanted.as_bytes() {
            let (offset, size) = (u32_of(header, 16)?, u32_of(header, 20)?);
            return elf
                .get(offset..offset + size)
                .ok_or_else(|| format!("section {wanted} lies outside the object file"));
        }
    }
    Err(format!("object has no {wanted} section"))
}
