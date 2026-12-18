#!/usr/bin/env python3
"""Record reference output for every probe in tests/probes.

    PYTHONUNBUFFERED=1 python3 tools/record_probes.py CORE_DYLIB [--frames N]

Builds each probe with tools/mkrom.py, captures N steps from the reference
core with tools/capture.py (no external BIOS, no frame skipping) and writes
tests/probes/expected/NAME.txt with one line per step:

    STEP  SHA256-OF-RAW-RGB565-FRAME  AUDIO-SAMPLES

The raw frame is 240x160 little-endian 16-bit words exactly as the reference
presents it. Only hashes are stored; the recordings stay outside the tree.
"""

import argparse
import hashlib
import os
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PROBES = os.path.join(ROOT, "tests", "probes")
EXPECTED = os.path.join(PROBES, "expected")
OPTIONS = ["--set", "mgba_use_bios=OFF", "--set", "mgba_frameskip=0"]


def capture(core, probe, frames, work):
    rom = os.path.join(work, probe + ".gba")
    out = os.path.join(work, "cap_" + probe)
    subprocess.run([sys.executable, os.path.join(ROOT, "tools", "mkrom.py"),
                    os.path.join(PROBES, probe + ".s"), rom], check=True)
    subprocess.run([sys.executable, os.path.join(ROOT, "tools", "capture.py"), core, rom,
                    "--frames", str(frames), "--out", out] + OPTIONS, check=True,
                   env=dict(os.environ, PYTHONUNBUFFERED="1"))
    lines = []
    samples = {}
    with open(os.path.join(out, "summary.txt")) as summary:
        for line in summary:
            parts = line.split()
            if parts and parts[0] == "step":
                count = next(p for p in parts if p.startswith("samples="))
                samples[int(parts[1].rstrip(":"))] = int(count.split("=")[1])
    for step in range(1, frames + 1):
        with open(os.path.join(out, f"frame_{step:04d}.rgb565"), "rb") as frame:
            digest = hashlib.sha256(frame.read()).hexdigest()
        lines.append(f"{step} {digest} {samples.get(step, 0)}")
    return lines


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("core", help="path to the reference libretro core")
    parser.add_argument("--frames", type=int, default=6)
    parser.add_argument("probes", nargs="*", help="probe names (default: every .s file)")
    args = parser.parse_args()
    names = args.probes or sorted(
        name for name in os.listdir(PROBES) if name.endswith(".s") and name != "common.s")
    os.makedirs(EXPECTED, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="gbaprobes") as work:
        for name in names:
            probe = name[:-2] if name.endswith(".s") else name
            lines = capture(args.core, probe, args.frames, work)
            path = os.path.join(EXPECTED, probe + ".txt")
            with open(path, "w") as expected:
                expected.write(f"# probe {probe}: step sha256 rgb565-frame samples\n")
                expected.write("\n".join(lines) + "\n")
            print(f"{probe}: {len(lines)} steps -> {os.path.relpath(path, ROOT)}")


if __name__ == "__main__":
    main()
