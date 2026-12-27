# Oracle notes

Observations of the pinned mGBA 0.10.5 libretro build that the Rust machine must
reproduce. Each entry says whether it was **measured** with `tools/capture.py`
or **read** in the pinned source to answer a specific observable-behavior
question. Nothing here is a translation of upstream code; the machine
implements the behavior in its own design. Probe programs live in
`tests/probes` and are built with `tools/mkrom.py`.

## Startup and reset (no external BIOS)

Measured with `tests/probes/reset_regs.s`:

| Item | Value |
|---|---|
| r0–r3 | 0 |
| r4–r12 | not drawn by the probe; the oracle zeroes the whole register file at reset |
| SP | System/User `0x03007F00`, IRQ `0x03007FA0`, Supervisor `0x03007FE0`, FIQ 0 (banks verified with a separate mode-switch probe) |
| LR | `0x08000000` (System bank) |
| PC | `0x08000000` in ARM mode, state System, CPSR flags `C=1`, `I=0` |
| POSTFLG | 1, WAITCNT 0, VCOUNT `0x7E` |
| I/O defaults (`GBAIOInit`) | DISPCNT `0x0080`, KEYINPUT `0x3FF`, SOUNDBIAS `0x200`, BG2/3 PA/PD `0x100` |
| Video phase | Starts at line 126; the first HBlank event fires 89 cycles after the first instruction (measured: a DISPSTAT read starting at cycle 88 still sees no HBlank, one at 89 does; the bit clears for a read at 313 and the second HBlank is visible from 1321). The first frontend step therefore covers a partial interval before the line-160 VBlank ends it. Steady-state frames are 280,896 cycles. |

The frame a frontend receives is the one rendered up to entry into VBlank
(line 160). `DISPCNT=0x80` at reset means untouched output is forced blank.

## Pixels and presentation

Measured. The reference is configured for RGB565 (libretro pixel format 2),
pitch 512 bytes, 256 pixels of stride per row. Each 16-bit word is mGBA's
conversion of the 15-bit color `c`:

```
word = ((c & 0x1F) << 11) | ((c & 0x3E0) << 1) | ((c & 0x7C00) >> 10)
```

so the low five bits of a word are the GBA **red** component, the next six are
green and the high five are blue. Decode with
`(w >> 11) | ((w & 0x7C0) >> 1) | ((w & 31) << 10)`. Forced blank and the
initial buffer are `0xFFDF` (white). Mode 3 bitmap mode needs DISPCNT `0x0403`
(mode 3 plus BG2 enable). An idle mode-0 display with no tiles is black.

Audio arrives in batches: 80 samples on the first step, 545 on steps 2–8,
546 on steps 9–10, climbing to 552 before settling around 548–552 (measured
on three games, then for 60 steps on a silent probe). Read in `audio.c`,
`libretro.c` and `blip_buf.c`, and reproduced exactly:

- A sampling event fires every 1024 cycles from reset and queues
  `2 << SOUNDBIAS` resolution bits (two at reset) samples. The queue counts
  them as available in blocks of four, one block per 2048 clock units, and
  stops at 1096 (twice a frame's nominal 548) if nothing drains. The first
  step ends at master cycle 40,997 (40,969 cycles after cartridge entry):
  41 events, 80 available. Skipping the firmware schedules HBlank at 117;
  the first instruction starts at cycle 28, not at the DAC clock origin.
- After each frame the frontend folds the queue depth into a 180-step moving
  average (single precision, starting at 548), truncates it and releases that
  many samples, never more than queued. With no audio thread configured the
  mixer never waits for room.
- A reset clears the queue and restarts the sampling clock but leaves the
  frontend's average alone.

The `direct`, `dacphase`, `square`, `wave`, `noise` and `envelope` probes
compare three concatenated stereo PCM payloads, excluding capture headers.
See [FIFO timing](FIFO.md). In `gba/audio.c` and `gb/audio.c`, the 512 Hz
sequencer closes elapsed DAC slots even if the next audio callback has
shifted. An IRQ vector refill can move that callback by two cycles when
both events are serviced together. Routing writes synchronize all four
PSG channels. Wave playback rotates nibbles and restarts its divider on a
high frequency write; the noise DAC retains its value until the next shift.
These observations are about the pin, not a claim of full PSG coverage.

The declared AV info (measured with `tools/capture.py`): 240×160 with aspect
ratio 1.5, 59.727500915527344 frames per second (the clock over the frame
period rounded to single precision, then widened) and 32768 Hz. The lab
compares it exactly, so the machine declares the same values.

## Video timeline

Read (`video.c` `_startHdraw`/`_startHblank`) and measured with 1-cycle
DISPSTAT-read steps. One alternating event drives the display; each firing
reschedules itself with `period - cyclesLate`, so the schedule stays absolute
despite late service:

- **HDraw start** (224 cycles after the HBlank start): VCOUNT
  increments (wrapping at 228), the HBlank flag clears, the VCount flag and
  its IRQ are evaluated against DISPSTAT bits 8–15/5. At VCOUNT 0 a frame
  starts; at 160 the VBlank flag sets, the frame is finished and presented,
  VBlank DMA runs, the VBlank IRQ is raised (if DISPSTAT bit 3), the frame
  counter increments and the frontend step ends; at 227 the VBlank flag clears.
- **HBlank start** (1008 cycles after the HDraw start): the HBlank
  flag sets, scanline `VCOUNT` is rasterized from the register and memory
  state *at that instant* (so mid-line writes are not visible until the next
  line), HBlank DMA runs for VCOUNT < 160, display-start DMA runs for VCOUNT
  2–161, and the HBlank IRQ is raised with a 6-cycle fudge subtracted from
  its lateness.

So the frame handed to the frontend contains lines 0–159 rasterized at their
respective HBlank starts, ending with the HDraw event of line 160. The CPU
runs until the next event's absolute time; an instruction that crosses that
time completes first and the event is serviced late by the overrun.

## Timers

Read (`timer.c`, `io.c` `GBAIORead`) and measured. A timer's time is the
scheduler clock plus the cycles of the instruction in flight, masked to the
prescaler tick. Enabling a timer starts it at the start of the enabling store;
a TMCNT_L read returns the counter two cycles before the reading instruction
starts (the read itself costs those two cycles). Measured after enabling at
the end of a 9-cycle I/O store: 7 immediately, 67 after ten `nop`s, 127 after
twenty, 16 after an I/O `strh` (9), 17 after an I/O `ldr` (10), 22 after a
VRAM `strh` (15).

## Interrupts, HALT and IntrWait

Read (`gba.c` `_triggerIRQ`, `GBAHalt`, `GBATestIRQ`, `GBAProcessEvents`;
`io.c` IE/IF/IME/HALTCNT writes) and confirmed with probes:

- Writing IE, IF or IME requests an IRQ check. A pending IRQ (IE & IF) is
  delivered by a scheduled event 7 cycles later, never inline. Only one IRQ
  event may be pending at a time.
- When the IRQ event fires, HALT is released unconditionally. The exception is
  taken only if IME is set and the CPSR I bit is clear; otherwise the request
  is dropped until the next IE/IF/IME write or exception return re-checks it.
- Every exception return that restores the CPSR (`ldm ..^`, `subs pc, ..`,
  `msr` followed by the read in `_ARMReadCPSR`) re-arms the 7-cycle IRQ event
  if IE & IF is still non-zero. A handler that never acknowledges IF is
  re-entered continuously; real games acknowledge IF, so this is not visible
  in the suite.
- The bank switch on an exception return is driven by the mode the core is
  actually in, which it tracks separately from the CPSR mode bits: the SPSR
  is copied into the CPSR first and the mode is then re-applied against the
  live bank (`arm.c` `ARMSetPrivilegeMode`, `GBAReadCPSR`). Keying the switch
  on the CPSR bits skips it and leaves the IRQ stack and link register in the
  interrupted mode.
- IF bits are never cleared by hardware; only IF writes clear them.
- HALTCNT sets the halted flag and makes the next event the current time. While
  halted the CPU skips to each event; if IME or IE is clear it stops being
  polled until the next write.
- `OFFSET_MASK` strips the region byte before `GBAIOWrite8`. The firmware's
  byte stores to HALTCNT and IME take effect. A trace shows `IntrWait` idle
  until the next interrupt, not polling continuously. For an IE/IF/IME
  store, the IRQ check counts from instruction time with one cycle already
  elapsed, rather than from the previous scheduler event.

## Firmware services

Read (`gba.c` `GBASwi`, `bios.c`, `hle-bios.s`) and confirmed with the
`intrwait`, `irqonly` and `spin` probes:

- Without a BIOS file the oracle maps a built-in firmware image of a few
  hundred bytes (`hle-bios.s`). SWIs are taken as ARM exceptions into it. Its
  dispatcher reads the service number from the instruction stream (the byte
  before the return address: the Thumb immediate, or ARM bits 16–23),
  switches to System mode keeping the caller's I bit and jumps through a
  table. It preserves r2 and r4–r11 only; r0, r1, r3 and r12 are clobbered
  across a SWI, matching the AAPCS scratch convention.
- The IRQ vector trampoline pushes r0–r3, r12 and lr and calls the handler
  word at 0x03007FFC; a handler returns with `bx lr`. SWI Halt, IntrWait,
  VBlankIntrWait, CpuSet, CpuFastSet and SoundDriverGetJumpList run as ARM
  code with real timing; a CpuSet source below 0x02000000 returns at once.
- Every other service returns from the dispatcher to a high-level call that
  charges `45 + nonseq16` cycles (the fetch of the service number) plus the
  return fetches (ARM: nonseq32 + seq32; Thumb: nonseq16 + seq16), and leaves
  `mov r2, #4` (`0xE3A02004`) prefetched for the return path.
- Div, DivARM, Sqrt, ArcTan and ArcTan2 also produce the routine's own cycle
  count. At 18 or more, the firmware's stall loop burns it: 18 are dropped,
  the remainder modulo 4 is charged inline, and a nested `swi 0xF00000` loads
  the rest into r11 for a four-cycle loop. Below 18 the count is charged
  inline. ArcTan leaves intermediate products in r1 and r3, ArcTan2 in r1
  with r3 = 0x170; CpuSet leaves r3 = 0x170 too.
- SoftReset resets the three stacks, clears the IWRAM tail and restarts at
  the entry point (EWRAM when the multiboot flag at 0x03007FFA is set).
  RegisterRamReset writes DISPCNT 0x80 and clears the selected memories.
  Stop only forces an event service. GetBiosCheckSum returns 0xBAAE187F,
  r1 = 1, r3 = 0x4000. The affine, unpacking, unfiltering and decompression
  services are high-level calls that transform memory in place and charge
  only the call (LZ77 additionally a stall proportional to its loads).

## ROM loading heuristic

In mGBA `26b7884`, `gba.c` (`GBAIsMB`) checks images up to 256 KiB for
an entry branch at `0xC0` before looking for relocation literals. Its fallback
uses `~0x1FFFF` for both address tests: `0x02000000–0x0201FFFF` for RAM and
`0x08000000–0x0801FFFF` for ROM. One RAM reference and fewer than two ROM
references indicate a download. The oracle also follows PC-relative loads.

Retroflux recognizes standard fixed headers, unconditional entry branches
and direct literals in the next 128 words. Unfixed headers and indirect-only
signatures may classify differently. Downloads start in EWRAM at `0x020000C0`
without a cartridge; reset repeats the download. The frozen suite images all
exceed 256 KiB, so use separate small probes to exercise this path.

## Instruction set edges

**Read** in the pinned decoder (`emitter-arm.h`, `decoder-thumb.c`) and the
trap handlers (`isa-arm.c`, `gba.c`) to settle behavior the probes do not
reach:

- ARM bits 27-25 = 000 split on bits 7 and 4: bit 4 clear or bit 7 clear is
  data processing (register shifts included); both set means multiply
  (bits 6-5 clear, bits 11-8 = 1001), swap (bits 11-8 clear, bit 24 set) or a
  halfword transfer. The remaining patterns in that space raise an undefined
  instruction trap.
- Coprocessor loads, stores and register transfers (bits 27-25 = 110, and
  111 with bit 24 clear) only log in the oracle: they execute as no-ops.
- Thumb `0xDE00-0xDEFF` and `0xE800-0xEFFF` raise undefined; `0xDF00` is SWI.
- ARM MUL and MLA use signed early termination on the multiplier, even
  though only the low product word is written. MLA costs an extra cycle
  (`isa-arm.c`, checked against instruction timestamps in IWRAM).
- Exception entry (IRQ, SWI, undefined) charges the pipeline refill
  (`2 + nonseq + seq` waits) like any branch.
- Shift carries: `LSL #n` carries bit 32-n of the input, `LSR #0` and
  `ASR #0` are 32-bit shifts, `ROR #0` is RRX.

## Bus, firmware and display probes

- `ldmstall` times ARM and Thumb block transfers with TM0. Each transferred
  word adds an internal cycle in addition to region waits. VRAM stalls are
  measured against the elapsed transfer, not a new budget for each word.
  `prefetch` repeats IWRAM loads from ROM before and after enabling WAITCNT
  bit 14. The overlap applies to code executing from the cartridge; the
  nonsequential-to-sequential adjustment can be negative in WS2. Checked
  against the timing paths in `memory.c`.
- `biosdata` renders register returns and destination words for SWIs 0x0E–18.
  Firmware data accesses accrue region waits, not the fetch and instruction
  overhead of individual CPU loads and stores. This probe checks results,
  not exact timing for every service.
- `serial` reads disconnected normal and multiplayer control as 0x0004 and
  0x200C. The multiplayer slots read back written data, not the pipeline.
- `flash` sees ID bytes 32 1B (hex), erased bytes FF and a programmed byte
  after returning to array mode. The second-bank ID 62 13 is from the
  pinned `savedata.h`. `flashbusy` checks sector polling: the selected
  sector reads 0x5F during programming (650 cycles) and erase (30,000
  cycles). Programming refreshes the deadline, not the sector selection.
  Frontend persistence remains unverified.
- `layers` combines mode 0 scrolling, flipped tiles, an object and a window.
  At half brightness white darkens to RGB565 0x7BD0, not 0x7BCF: blue
  rounds up while red and green round down. This also holds across the
  opening fade in a separate no-input capture.

- `mosaic` combines scrolled text and affine BG2 with overlapping objects.
  Group samples in screen space before scrolling or transforming them.
  A mosaic OBJ can extend through the last horizontal block. A transparent
  texel in a later, higher-priority OBJ can promote the earlier object's
  color without replacing it. Switching from three to two pixels per block
  isolates a software renderer quirk: the affine tile path stops repeating
  horizontally at width two, but still groups lines vertically.

## Cartridge and execution timing

- `irqbus` exposes protected firmware reads byte by byte after returning
  from a VBlank IRQ (`0xE55EC002`) and a stalling Div SWI (`0xE3A02004`).
  The pipeline fetches these words past the respective return instructions;
  they are bus values, not executed instructions. Zero padding instead can
  change branches and multiply timings long before an audio difference.
- DMA3 halfword packets clock EEPROM on bit zero. The 9/17-clock reads and
  73/81-clock writes distinguish short and long addresses. The programming
  interval is 115,000 cycles from the last data bit, not the stop clock.
  A read returns four dummy zeroes before the 64 data bits. The EEPROM
  tests cover both address lengths, polling, reset and cartridge decoding.
- When IRQ entry precedes a DMA start or display edge in one scheduler
  batch, the pipeline refill has already advanced the CPU. Include that
  elapsed time in the transfer start and the next display deadline.
- The reference can sleep on a Thumb IRQ flag wait. A trace showed two
  taken loop branches followed by a halt at the load until the interrupt.
  Recognize stable masked halfword waits in IWRAM, not game addresses.
  Keep executing if registers change, DMA can write RAM, interrupts are
  masked, the VBlank IRQ source is off, or the load polls I/O or external
  RAM. Skipping ordinary loops
  changes instruction overrun at timer deadlines and therefore samples.
- Halfword writes to the first cartridge window do not incur a ROM read
  wait. The debug-port unlock store at `0x09FE2FFE` exposed four extra
  cycles per store with the default WAITCNT. This is a timing correction,
  not an implementation of the debug print buffer.
- A zero DMA count encodes the channel maximum even before software first
  writes the count. A parallel save read before any unlock selects SRAM
  with erased (`0xFF`) bytes; serial EEPROM remains mutually exclusive.
- LZ77 charges full loads and stores, including fetch and prefetch effects,
  rather than only region waits. Other unpacking calls remain untimed.
- Pulse 1 clocks its frequency sweep twice per eight sequencer steps. Keep
  a shadow divider for the next overflow check. A stopped pulse retains its
  last DAC sample, while a silent pulse with no pending envelope rise defers
  phase advancement until a register write. `sweepzero` confirms that a
  zero period with nonzero shift does not sweep on every clock: the initial
  overflow check still applies, but there are no periodic pitch changes.
- ARM `CMN` sets flags as an addition without storing the result. Check
  carry and overflow separately, especially around negative clipping limits.

## Frozen replay edge cases

- CPU traces distinguish an odd unsigned halfword load (rotate the aligned
  halfword right by eight in a 32-bit register) from a signed one (extend
  the addressed byte). Thumb prefetch on a 16-bit instruction bus drives
  both halfword lanes of an otherwise undriven word.
- `SOUNDCNT_X` reports the active PSG channels, not the current DAC levels.
  Direct Sound routing applies at mix time. A timer callback in the same
  batch as IRQ entry sees the refill cycles when determining whether a DAC
  slot remains, without moving the timer deadline. The resampler must retain
  the impulse tail across a partial drain; frontend availability still grows
  in four-pair blocks.
- The pinned software renderer starts in forced blank with an unwritten,
  zeroed register history. `blankcache` shows that releasing blank with a
  zero write can reuse white rows. A changed video-memory value invalidates
  them; rewriting identical data does not. This models the observable reset
  case, not a general-purpose scanline cache.
- A rectangular window edge can restart a partial text mosaic block from
  the current two-tile span. Out-of-range text graphics are transparent,
  not wrapped to tile zero. An affine mosaic starts a block on an in-bounds
  fetch, even for a transparent texel, but retries clipped coordinates.

## Probe authoring rules

Learned from failed probes; each one cost an afternoon:

- Keep EWRAM literals (`0x0200xxxx`) after file offset `0x2C0`, or build the
  address with `mov`/`add`.
- `IF` is `0x04000202`; `0x04000200` is IE. Handlers must acknowledge IF.
- Keep state across SWIs in r4–r11, never r0–r3 or r12.
- `IF` is `0x04000202` and `DISPSTAT` is `0x04000006`: double-check the
  absolute address of every I/O literal, not just its offset from 0x04000000.
  An un-acknowledged IRQ is re-entered about every 140 cycles.
- `and` immediates must be 8-bit rotated; mask with `lsl`/`lsr` pairs instead.
- Thumb-1: `movs`/`adds`/`lsls` forms, 8-bit immediates, halfword offsets
  ≤ 62, literal pools 4-aligned; ARM `strh`/`ldrh` offsets ≤ 255 without a
  register offset; ARM `mov imm` must be a rotated 8-bit value.
- Variables the CPU writes must live in WRAM, not ROM.
- Table-driven handlers load the handler word, not the table address.
- Reading a pixel as a count: decode the 15-bit color first; red is `c >> 10`.

## Tools

- `python3 tools/mkrom.py SRC.s OUT.gba`: clang `arm-none-eabi` `armv4t` assembly at
  `0x080000C0` behind a minimal header, `R_ARM_ABS32` relocations applied.
- `python3 -u tools/capture.py CORE ROM --frames N --out DIR`: writes per-step
  RGB565 words, RGBA, BMP, `summary.txt` with sample counts, and `audio.bin`.
  The tool sets no core options by default. For the [pinned reference](../suites/gameplay/README.md#reference),
  append `--set mgba_use_bios=OFF --set mgba_frameskip=0`. Use only a trusted
  library and keep it and the capture directory out of Git.
