#!/usr/bin/env python3
"""Capture observable output from one trusted libretro core.

Measurement tool only: it loads a core the caller trusts, steps it with neutral
or scripted input, and writes what the frontend would observe (frames as BMP,
per-step sample counts and raw stereo samples). Use it to read the reference's
behavior or to inspect a candidate; it never alters either.

    python3 tools/capture.py CORE GAME --frames 60 --out DIR [--set k=v ...]
                                      [--press 10-20:a,start]
"""
import faulthandler
faulthandler.enable()
import argparse
import ctypes
import os
import struct
import tempfile

EXPERIMENTAL = 0x10000
GET_OVERSCAN = 1
GET_CAN_DUPE = 3
SET_MESSAGE = 6
SET_PERFORMANCE_LEVEL = 8
GET_SYSTEM_DIRECTORY = 9
SET_PIXEL_FORMAT = 10
SET_INPUT_DESCRIPTORS = 11
SET_KEYBOARD_CALLBACK = 15
GET_VARIABLE = 15
SET_VARIABLES = 16
GET_VARIABLE_UPDATE = 17
SET_SUPPORT_NO_GAME = 18
GET_LIBRETRO_PATH = 19
GET_RUMBLE_INTERFACE = 23
GET_INPUT_DEVICE_CAPABILITIES = 24
GET_LOG_INTERFACE = 27
GET_PERF_INTERFACE = 28
GET_SAVE_DIRECTORY = 31
SET_VARIABLE = 70
SET_CORE_OPTIONS_V2 = 67
SET_CORE_OPTIONS_V2_INTL = 68
GET_CORE_OPTIONS_VERSION = 52
SET_CORE_OPTIONS = 53
SET_CORE_OPTIONS_DISPLAY = 55
GET_PREFERRED_HW_RENDER = 56
SET_GEOMETRY = 37
SET_SYSTEM_AV_INFO = 32
SET_MESSAGE_EXT = 60
SET_AUDIO_BUFFER_STATUS_CALLBACK = 62
SET_MINIMUM_AUDIO_LATENCY = 63
GET_LANGUAGE = 39
GET_FASTFORWARDING = 12
SET_SERIALIZATION_QUIRKS = 74
GET_INPUT_BITMASKS = 51 | EXPERIMENTAL
GET_INPUT_MAX_USERS = 17 + 64
SET_CONTROLLER_INFO = 35
SHUTDOWN = 2
GET_AUDIO_VIDEO_ENABLE = 59 | EXPERIMENTAL

PIXEL_0RGB1555, PIXEL_XRGB8888, PIXEL_RGB565 = 0, 1, 2
BUTTONS = {"b": 0, "y": 1, "select": 2, "start": 3, "up": 4, "down": 5, "left": 6, "right": 7,
           "a": 8, "x": 9, "l": 10, "r": 11}


class RetroVariable(ctypes.Structure):
    _fields_ = [("key", ctypes.c_char_p), ("value", ctypes.c_char_p)]


def write_bmp(path, width, height, rgba):
    row = width * 4
    pad = (4 - row % 4) % 4
    data = bytearray()
    for y in range(height - 1, -1, -1):
        data += rgba[y * row:(y + 1) * row]
        data += b"\0" * pad
    header = b"BM" + struct.pack("<IHHI", 54 + len(data), 0, 0, 54)
    header += struct.pack("<IiiHHIIiiII", 40, width, height, 1, 32, 0, len(data), 2835, 2835, 0, 0)
    with open(path, "wb") as f:
        f.write(header + data)


def parse_press(spec):
    out = []
    for item in spec:
        rng, _, names = item.partition(":")
        lo, _, hi = rng.partition("-")
        mask = 0
        for n in names.split(","):
            if n:
                mask |= 1 << BUTTONS[n.strip().lower()]
        out.append((int(lo), int(hi or lo), mask))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("core")
    ap.add_argument("game", nargs="?")
    ap.add_argument("--frames", type=int, default=60)
    ap.add_argument("--out", required=True)
    ap.add_argument("--set", action="append", default=[])
    ap.add_argument("--press", action="append", default=[])
    ap.add_argument("--log", action="store_true")
    ap.add_argument("--frames-from", type=int, default=1, help="first step to dump as BMP")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    lib = ctypes.CDLL(os.path.abspath(args.core))
    options = dict(kv.split("=", 1) for kv in args.set)
    persistent = []
    state = {"format": PIXEL_0RGB1555, "frame": None, "w": 0, "h": 0, "pitch": 0,
             "presentations": 0, "av": None}

    def keep(s):
        b = s.encode()
        persistent.append(b)
        return ctypes.c_char_p(b)

    @ctypes.CFUNCTYPE(ctypes.c_bool, ctypes.c_uint, ctypes.c_void_p)
    def environment(cmd, data):
        if cmd == GET_OVERSCAN:
            ctypes.cast(data, ctypes.POINTER(ctypes.c_bool))[0] = False
        elif cmd == GET_CAN_DUPE:
            ctypes.cast(data, ctypes.POINTER(ctypes.c_bool))[0] = True
        elif cmd in (SET_MESSAGE, SET_MESSAGE_EXT, SET_PERFORMANCE_LEVEL, SET_INPUT_DESCRIPTORS,
                     SET_CONTROLLER_INFO, SET_CORE_OPTIONS_DISPLAY, SET_VARIABLE, SET_VARIABLES,
                     SET_CORE_OPTIONS_V2, SET_CORE_OPTIONS_V2_INTL, SET_CORE_OPTIONS, SET_GEOMETRY,
                     SET_SYSTEM_AV_INFO, SET_MINIMUM_AUDIO_LATENCY, SET_SERIALIZATION_QUIRKS):
            if cmd == SET_SERIALIZATION_QUIRKS:
                ctypes.cast(data, ctypes.POINTER(ctypes.c_uint64))[0] = 0
        elif cmd == GET_SYSTEM_DIRECTORY or cmd == GET_SAVE_DIRECTORY:
            ctypes.cast(data, ctypes.POINTER(ctypes.c_char_p))[0] = keep(args.out)
        elif cmd == SET_PIXEL_FORMAT:
            state["format"] = ctypes.cast(data, ctypes.POINTER(ctypes.c_int))[0]
        elif cmd == GET_VARIABLE:
            v = ctypes.cast(data, ctypes.POINTER(RetroVariable))[0]
            key = v.key.decode()
            v.value = keep(options[key]) if key in options else None
        elif cmd == GET_VARIABLE_UPDATE:
            ctypes.cast(data, ctypes.POINTER(ctypes.c_bool))[0] = False
        elif cmd == SET_SUPPORT_NO_GAME:
            pass
        elif cmd == GET_LOG_INTERFACE:
            if not args.log:
                return False

            @ctypes.CFUNCTYPE(None, ctypes.c_int, ctypes.c_char_p)
            def log(level, msg):
                print(f"[core {level}] {msg.decode(errors='replace').rstrip()}")

            class LogCB(ctypes.Structure):
                _fields_ = [("log", type(log))]

            # The core keeps the function pointer past this call; the owning
            # Python object must outlive the environment callback.
            persistent.append(log)
            ctypes.cast(data, ctypes.POINTER(LogCB))[0].log = log
        elif cmd == GET_LANGUAGE:
            ctypes.cast(data, ctypes.POINTER(ctypes.c_int))[0] = 0
        elif cmd == GET_FASTFORWARDING:
            ctypes.cast(data, ctypes.POINTER(ctypes.c_bool))[0] = False
        elif cmd == GET_INPUT_BITMASKS:
            pass
        elif cmd == GET_CORE_OPTIONS_VERSION:
            ctypes.cast(data, ctypes.POINTER(ctypes.c_uint))[0] = 2
        elif cmd == GET_PREFERRED_HW_RENDER:
            return False
        elif cmd == SET_AUDIO_BUFFER_STATUS_CALLBACK:
            return False
        elif cmd == GET_AUDIO_VIDEO_ENABLE:
            ctypes.cast(data, ctypes.POINTER(ctypes.c_int))[0] = 3
        elif cmd == SHUTDOWN:
            state["shutdown"] = True
        elif cmd == GET_LIBRETRO_PATH:
            ctypes.cast(data, ctypes.POINTER(ctypes.c_char_p))[0] = keep(args.core)
        elif cmd == GET_RUMBLE_INTERFACE:
            return False
        else:
            return False
        return True

    @ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_uint, ctypes.c_uint, ctypes.c_size_t)
    def video(data, width, height, pitch):
        state["presentations"] += 1
        if not data:
            return
        bpp = 4 if state["format"] == PIXEL_XRGB8888 else 2
        buf = ctypes.string_at(data, pitch * (height - 1) + width * bpp)
        state["frame"] = buf
        state["w"], state["h"], state["pitch"] = width, height, pitch

    @ctypes.CFUNCTYPE(ctypes.c_size_t, ctypes.POINTER(ctypes.c_int16), ctypes.c_size_t)
    def audio_batch(data, frames):
        vals = ctypes.string_at(data, frames * 4)
        state.setdefault("audio", []).extend(struct.unpack("<%dh" % (frames * 2), vals))
        return frames

    @ctypes.CFUNCTYPE(None, ctypes.c_int16, ctypes.c_int16)
    def audio_sample(left, right):
        state.setdefault("audio", []).extend([left, right])

    @ctypes.CFUNCTYPE(None)
    def poll():
        pass

    @ctypes.CFUNCTYPE(ctypes.c_int16, ctypes.c_uint, ctypes.c_uint, ctypes.c_uint, ctypes.c_uint)
    def input_state(port, device, index, cid):
        if device == 1 and cid == 256:  # RETRO_DEVICE_ID_JOYPAD_MASK
            return state.get("mask", 0)
        if device == 1:
            return 1 if (state.get("mask", 0) >> cid) & 1 else 0
        return 0

    lib.retro_set_environment(environment)
    lib.retro_set_video_refresh(video)
    lib.retro_set_audio_sample(audio_sample)
    lib.retro_set_audio_sample_batch(audio_batch)
    lib.retro_set_input_poll(poll)
    lib.retro_set_input_state(input_state)
    lib.retro_init()
    class SystemInfo(ctypes.Structure):
        _fields_ = [("library_name", ctypes.c_char_p), ("library_version", ctypes.c_char_p),
                    ("valid_extensions", ctypes.c_char_p), ("need_fullpath", ctypes.c_bool),
                    ("block_extract", ctypes.c_bool)]
    info = SystemInfo()
    lib.retro_get_system_info(ctypes.byref(info))
    print("core:", info.library_name.decode(), info.library_version.decode())
    game = None
    if args.game:
        with open(args.game, "rb") as f:
            payload = f.read()
        data = ctypes.create_string_buffer(payload, len(payload))
        path = ctypes.c_char_p(os.path.abspath(args.game).encode())
        class GameInfo(ctypes.Structure):
            _fields_ = [("path", ctypes.c_char_p), ("data", ctypes.c_void_p), ("size", ctypes.c_size_t),
                        ("meta", ctypes.c_char_p)]
        gi = GameInfo(path, ctypes.c_void_p(ctypes.addressof(data)), len(payload), None)
        game = gi
    if not lib.retro_load_game(ctypes.byref(game) if game else None):
        print("load_game failed")
        return 1

    class Geometry(ctypes.Structure):
        _fields_ = [("base_width", ctypes.c_uint), ("base_height", ctypes.c_uint), ("max_width", ctypes.c_uint),
                    ("max_height", ctypes.c_uint), ("aspect_ratio", ctypes.c_float)]

    class Timing(ctypes.Structure):
        _fields_ = [("fps", ctypes.c_double), ("sample_rate", ctypes.c_double)]

    class AvInfo(ctypes.Structure):
        _fields_ = [("geometry", Geometry), ("timing", Timing)]

    av = AvInfo()
    lib.retro_get_system_av_info(ctypes.byref(av))
    print(f"av: {av.geometry.base_width}x{av.geometry.base_height} max {av.geometry.max_width}x{av.geometry.max_height} "
          f"aspect {av.geometry.aspect_ratio} fps {av.timing.fps} sample_rate {av.timing.sample_rate}")
    print("pixel format:", {PIXEL_0RGB1555: "0RGB1555", PIXEL_RGB565: "RGB565", PIXEL_XRGB8888: "XRGB8888"}[state["format"]])

    presses = parse_press(args.press)
    summary = open(os.path.join(args.out, "summary.txt"), "w")
    audio_log = open(os.path.join(args.out, "audio.bin"), "wb")
    w = h = 0
    for step in range(1, args.frames + 1):
        state["mask"] = 0
        for lo, hi, m in presses:
            if lo <= step <= hi:
                state["mask"] |= m
        state["audio"] = []
        state["presentations"] = 0
        lib.retro_run()
        samples = state["audio"]
        audio_log.write(struct.pack("<I", step) + struct.pack("<I", len(samples) // 2))
        audio_log.write(struct.pack("<%dh" % len(samples), *samples))
        frame = state["frame"]
        line = f"step {step}: presentations={state['presentations']} samples={len(samples)//2} frame={'none' if frame is None else 'yes'}"
        if samples:
            nz = sum(1 for s in samples if s)
            line += f" nonzero={nz} first={samples[:8]}"
        if state.get("shutdown"):
            line += " SHUTDOWN"
        print(line)
        summary.write(line + "\n")
        if frame is not None and step >= args.frames_from:
            src_bpp = 4 if state["format"] == PIXEL_XRGB8888 else 2
            w, h = state["w"], state["h"]
            visible = b"".join(frame[y * state["pitch"]:y * state["pitch"] + w * src_bpp] for y in range(h))
            packed = bytearray(w * h * 4)
            if src_bpp == 4:
                for i in range(0, len(visible), 4):
                    packed[i], packed[i + 1], packed[i + 2], packed[i + 3] = visible[i + 2], visible[i + 1], visible[i], 255
            else:
                for i in range(0, len(visible), 2):
                    v = visible[i] | (visible[i + 1] << 8)
                    if state["format"] == PIXEL_RGB565:
                        r, g, b = (v >> 11) & 31, (v >> 5) & 63, v & 31
                        r, g, b = (r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2)
                    else:
                        r, g, b = (v >> 10) & 31, (v >> 5) & 31, v & 31
                        r, g, b = (r << 3) | (r >> 2), (g << 3) | (g >> 2), (b << 3) | (b >> 2)
                    j = i * 2
                    packed[j:j + 4] = bytes([r, g, b, 255])
            with open(os.path.join(args.out, f"frame_{step:04d}.rgb565" if state["format"] == PIXEL_RGB565 else f"frame_{step:04d}.raw16"), "wb") as f:
                f.write(visible)
            write_bmp(os.path.join(args.out, f"frame_{step:04d}.bmp"), w, h, packed)
            with open(os.path.join(args.out, f"frame_{step:04d}.rgba"), "wb") as f:
                f.write(packed)
        if state.get("shutdown"):
            break
    lib.retro_unload_game()
    lib.retro_deinit()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
