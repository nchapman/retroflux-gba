#!/usr/bin/env python3
"""Build a tiny original GBA test ROM from ARM/Thumb assembly.

    python3 tools/mkrom.py SOURCE.s OUTPUT.gba [--title TITLE]

The source is assembled with clang's ARMv4T backend (same as `clang --target
arm-none-eabi -march=armv4t`), linked at 0x08000000 behind a minimal cartridge
header, and padded to a power-of-two size. These fixtures carry no game code.
"""
import argparse
import os
import struct
import subprocess
import tempfile

ENTRY_OFFSET = 0xC0


def assemble(source, obj):
    result = subprocess.run(
        ["clang", "--target=arm-none-eabi", "-march=armv4t", "-x", "assembler",
         "-c", source, "-o", obj],
        capture_output=True, text=True,
    )
    if result.returncode:
        raise SystemExit(f"clang failed to assemble {source}:\n{result.stderr}")


def elf_sections(obj):
    data = open(obj, "rb").read()
    assert data[:4] == b"\x7fELF" and data[4] == 1, "expected a 32-bit ELF object"
    shoff, = struct.unpack_from("<I", data, 0x20)
    shentsize, shnum = struct.unpack_from("<HH", data, 0x2E)
    shstrndx, = struct.unpack_from("<H", data, 0x32)
    headers = [struct.unpack_from("<10I", data, shoff + i * shentsize) for i in range(shnum)]
    strtab = headers[shstrndx]
    names = data[strtab[4]:strtab[4] + strtab[5]]

    def name(h):
        return names[h[0]:names.index(b"\0", h[0])].decode()

    out = {}
    relocs = []
    for h in headers:
        n = name(h)
        if h[2] & 2 and n in (".text", ".rodata", ".data"):
            out[n] = (h[3] & ~1, data[h[4]:h[4] + h[5]], h[8])  # addr, bytes, alignment
        elif h[1] == 9 and n.startswith(".rel"):  # SHT_REL: pairs of (offset, info)
            relocs.extend(struct.unpack_from("<II", data, h[4] + 8 * i) for i in range(h[5] // 8))
    return out, relocs


def build(source, output, title):
    with tempfile.TemporaryDirectory() as tmp:
        obj = os.path.join(tmp, "rom.o")
        assemble(source, obj)
        sections, relocs = elf_sections(obj)
    base = sections[".text"][0]
    assert base == 0, f".text must start at 0 (got {base:#x})"
    text = bytearray(sections[".text"][1])
    for name in (".rodata", ".data"):
        if name in sections:
            addr, blob, align = sections[name]
            assert addr >= len(text), f"{name} overlaps .text"
            text += b"\0" * (addr - len(text)) + blob
    load = 0x08000000 + ENTRY_OFFSET
    for offset, info in relocs:
        assert info & 0xFF == 2, f"unsupported relocation type {info & 0xFF} at {offset:#x}"
        struct.pack_into("<I", text, offset, (struct.unpack_from("<I", text, offset)[0] + load) & 0xFFFFFFFF)
    header = bytearray(ENTRY_OFFSET)
    header[0:4] = struct.pack("<I", 0xEA000000 | ((ENTRY_OFFSET - 8) // 4))
    header[0xA0:0xAC] = title.encode().ljust(12, b"\0")[:12]
    header[0xAC:0xB0] = b"TEST"
    header[0xB0:0xB2] = b"00"
    header[0xBD] = 0x96
    rom = bytes(header) + bytes(text)
    size = 1 << max(15, (len(rom) - 1).bit_length())
    with open(output, "wb") as f:
        f.write(rom.ljust(size, b"\0"))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("source")
    ap.add_argument("output")
    ap.add_argument("--title", default="RETROFLUX")
    args = ap.parse_args()
    build(args.source, args.output, args.title)
    print(f"{args.output}: {os.path.getsize(args.output)} bytes")


if __name__ == "__main__":
    main()
