# Direct Sound FIFO observations

Source inspection and synthetic probes, not hardware measurements. The reference is mGBA
0.10.5 (`26b7884bc25a5933960f3cdcd98bac1ae14d42e2`, as in `retroflux.toml`).
The Rust tests use synthetic bus transactions and timer overflows.

- **I/O** (`src/gba/memory.c`, `io.c`, `audio.c`): the word ports are
  `0x040000A0` and `0x040000A4`. One store queues one word. Narrow stores
  merge their lanes with a shadow of the next write slot, not the last
  sample written. Reads still see open bus. `SOUNDCNT_H` retains `0x770F`;
  bits 11 and 15 reset the respective queue positions, not an already
  fetched word. Turning off the sound master clears the low control byte.
  The pin masks a byte-store address with `OFFSET_MASK` (`0x00FFFFFF`),
  which removes the region byte. The Rust bus passes I/O offsets to
  `write8`, including for IME and HALTCNT.
- **Queue** (`include/mgba/internal/gba/audio.h`, `src/gba/audio.c`):
  eight word slots with wrapping positions. A full lap without a read looks
  empty. The playback latch consumes signed bytes low-first; once exhausted,
  a clock with no queued word produces zero.
- **Clocks** (`src/gba/timer.c`): between overflow IRQ and cascade, timer 0
  or 1 clocks each routed stream selecting it, provided master sound is on.
  A cascaded timer 1 overflow is also eligible.
- **DMA** (`src/gba/audio.c`, `dma.c`): special-timing DMA 1 or 2 binds by
  destination, with word width and fixed destination. The refill test counts
  queued words *before* fetching a new playback word and excludes the latch.
  Fewer than four queued words requests four transfers at the overflow's
  deadline, without the usual three-cycle start delay. Transfer completion,
  IRQ and repeat still go through the DMA scheduler.
- **Mixer** (`src/gba/audio.c`): `Fifo::levels(SOUNDCNT_H)` returns the
  current `(left, right)` sum in pre-bias units. Each signed PCM byte is
  multiplied by **2 at 50%** or **4 at 100%**. Both channels at full gain
  can sum to `-1024..=1016` on either side. Do not clip before adding PSG
  and bias. The pin tracks which sample slots a timer change affects within
  a mixer batch; `levels` is instantaneous, not a retrospective batch.
