# Game Boy Advance roadmap

- **L0 — scaffold (current candidate):** ROM-free machine, SDK checks and
  libretro export. The candidate does not emulate GBA hardware yet.
- **L1 — reference:** The AI pilot reached Neo Green Hill Zone in Sonic Advance.
  At frame 1,620 Sonic runs over a sandy rise under three rings. The frozen
  The frozen route matched mGBA against itself for all 1,920 frames. The frozen baseline now
  covers 29 games and 71,040 frames; the candidate matches all 29 on video,
  audio and AV. Expand to 50 later; start L2 now.
- **L2 — first pixels:** Boot a small original ARM program, exercise Thumb
  transitions, write a mode 3 bitmap and compare the first frame. Establish
  interrupt, timer and DMA tests before using game output to tune timing.
- **L3 — first game:** Match Sonic Advance from power-on through the final
  recorded frame, including audio and AV settings, not just the visible event.
- **L4 — coverage:** Group failures by the earliest differing behavior. Add
  missing rendering modes, BIOS services, audio and backup protocols with
  focused tests. Verify every frozen route and the separate lifecycle gates
  in the [architecture plan](PLAN.md).
