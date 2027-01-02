# Retroflux GBA changelog

## 0.4.0 — 2027-01-01

- Add a Linux ARM64 libretro build for glibc 2.28 or newer.
- Reject incorrectly sized save RAM buffers without writing partial saves.
- Check cartridge clock continuation across native and libretro restores.
- Expand acceptance testing from 50 to 150 gameplay routes.
- Update the SDK, Lab and release workflow to `d8d51d9`.

## 0.3.0 — 2026-12-29

- Add Multiboot startup and correct BIOS bus values, IRQ returns, VRAM fetches and DMA timing.
- Link the Android ARM64 library for 16 KB memory pages.

## 0.2.1 — 2026-12-22

- Add a Linux ARM 32-bit (ARMv7 hard-float) libretro build for devices
  such as the Miyoo Mini. Emulator code and SDK pin are unchanged.

## 0.2.0 — 2026-12-21

- Add an emulated-time clock for marked RTC cartridges. Keep the separate
  clock file with the battery save. Machine snapshots now use v4 and reject
  v3; migrate via in-game saves before upgrading.
- Correct keypad interrupt edges and GPIO reads during video copies. Expose
  no-content support in metadata and keep playing after snapshot rejection.

## 0.1.0 — 2026-12-19

- Native Game Boy Advance core and libretro export, with battery saves
  and [machine snapshots](src/state.rs) (format v3).
- Frozen acceptance and lifecycle checks, original `.gba` export probe
  and RetroArch metadata generation.
- [GPL-2.0-only](LICENSE) licensing for the native core and libretro export,
  with [Blip Buffer attribution](NOTICE-blip_buf) and export license checks.

See [release preparation](RELEASE.md) for qualification and distribution
requirements. Desktop binaries and corresponding source are available on the release page.
