// Firmware image: the exception vectors and the services that run as ARM
// code on the machine. Everything else a SWI offers is a high-level call in
// `bios.rs`; this image holds the pieces whose cycle costs must come out of
// the interpreter: the SWI dispatcher (which calls the service in the
// caller's mode), the interrupt waits, the bulk copies, the IRQ trampoline
// and the stall loop that burns the cycle budget of a high-level call.
//
// Built by `build.rs` into the 16 KiB BIOS window. Addresses follow the
// layout documented in `docs/ORACLE.md` so the dispatcher's immediate loads
// stay encodable.
    .arm
    .syntax unified
    .section .text
    .global _start
_start:
// ---------------------------------------------------------------------------
// Vectors
// ---------------------------------------------------------------------------
.org 0x00
    b cold_start
.org 0x04
    b undefined_return
.org 0x08
    b swi_entry
.org 0x0C
prefetch_abort:
    b prefetch_abort
.org 0x10
data_abort:
    b data_abort
.org 0x14
    mov r0, r0
.org 0x18
    b irq_dispatch
.org 0x1C
fiq:
    b fiq

// ---------------------------------------------------------------------------
// SWI entry (0x40): make sure the Supervisor stack exists, then find the
// service, run it in System mode with the IRQ mask the caller had, and
// return to the caller's mode and flags.
// ---------------------------------------------------------------------------
// Older Clang assemblers need these MOV immediates defined before use.
.equ SWI_TABLE, 0xD4
.equ SWI_STALL, 0x348
.org 0x40
swi_entry:
    cmp sp, #0
    moveq sp, #0x04000000
    subeq sp, sp, #32
    push {r11, r12, lr}
    ldrb r12, [lr, #-2]           // service number: Thumb low byte, ARM bits 16-23
    mov r11, #SWI_TABLE
    ldr r12, [r11, r12, lsl #2]
    mov r11, #SWI_STALL
    cmp r11, r12                  // a stall service fetches its budget first
    mrs r11, spsr
    stmdb sp!, {r11}
    and r11, r11, #0x80
    orr r11, r11, #0x1F
    msr cpsr_c, r11
    svceq #0xF00000
    push {r2, lr}
    cmp r12, #0
    mov r8, r8
    mov r8, r8
    mov r8, r8
    mov r8, r8
    mov r8, r8
    mov r8, r8
    movne lr, pc
    bxne r12
    mov r8, r8
    mov r8, r8
    mov r8, r8
    pop {r2, lr}
    msr cpsr_fc, #0x93            // Supervisor mode, IRQs masked
    ldm sp!, {r11}
    msr spsr_fc, r11
    pop {r11, r12, lr}
    movs pc, lr
    // Match the protected readback of a high-level SWI after returning
    // through the firmware stall loop as well.
.org 0xCC
    .word 0xE3A02004

// Service table: one handler address per SWI number 0x00-0x2B.
.org SWI_TABLE
swi_table:
    .word swi_return              // 0x00 SoftReset (high level)
    .word swi_return              // 0x01 RegisterRamReset (high level)
    .word swi_halt                // 0x02 Halt
    .word swi_return              // 0x03 Stop (high level)
    .word swi_intr_wait           // 0x04 IntrWait
    .word swi_vblank_intr_wait    // 0x05 VBlankIntrWait
    .word swi_stall               // 0x06 Div
    .word swi_stall               // 0x07 DivARM
    .word swi_stall               // 0x08 Sqrt
    .word swi_stall               // 0x09 ArcTan
    .word swi_stall               // 0x0A ArcTan2
    .word swi_cpu_set             // 0x0B CpuSet
    .word swi_cpu_fast_set        // 0x0C CpuFastSet
    .word swi_return              // 0x0D GetBiosCheckSum (high level)
    .word swi_return              // 0x0E BgAffineSet (high level)
    .word swi_return              // 0x0F ObjAffineSet (high level)
    .word swi_return              // 0x10 BitUnPack (high level)
    .word swi_stall               // 0x11 LZ77UnCompWram
    .word swi_stall               // 0x12 LZ77UnCompVram
    .word swi_return              // 0x13 HuffUnComp (high level)
    .word swi_return              // 0x14 RLUnCompWram (high level)
    .word swi_return              // 0x15 RLUnCompVram (high level)
    .word swi_return              // 0x16 Diff8bitUnFilterWram (high level)
    .word swi_return              // 0x17 Diff8bitUnFilterVram (high level)
    .word swi_return              // 0x18 Diff16bitUnFilter (high level)
    .word swi_return              // 0x19 SoundBias (high level)
    .word swi_return              // 0x1A
    .word swi_return              // 0x1B
    .word swi_return              // 0x1C
    .word swi_return              // 0x1D
    .word swi_return              // 0x1E
    .word swi_return              // 0x1F
    .word swi_return              // 0x20
    .word swi_return              // 0x21
    .word swi_return              // 0x22
    .word swi_return              // 0x23
    .word swi_return              // 0x24
    .word swi_return              // 0x25
    .word swi_return              // 0x26
    .word swi_return              // 0x27
    .word swi_return              // 0x28
    .word swi_return              // 0x29
    .word swi_jump_list           // 0x2A SoundDriverGetJumpList
    .word 0                       // 0x2B: nothing

// ---------------------------------------------------------------------------
// IRQ entry (0x184): the handler lives at 0x03007FFC and returns with
// `bx lr` to the trampoline's epilogue.
// ---------------------------------------------------------------------------
.org 0x184
irq_dispatch:
    push {r0, r1, r2, r3, r12, lr}
    mov r0, #0x04000000
    add lr, pc, #0
    ldr pc, [r0, #-4]
irq_return:
    pop {r0, r1, r2, r3, r12, lr}
    subs pc, lr, #4
    // The return refills from cartridge code, but the second speculative
    // word remains visible to protected BIOS reads (see the irqbus probe).
.org 0x1A0
    .word 0xE55EC002

// ---------------------------------------------------------------------------
// Undefined instruction: retry it (the firmware has no recovery).
.org 0x1A4
undefined_return:
    subs pc, lr, #4

// Services without firmware-side work.
// ---------------------------------------------------------------------------
.org 0x1B0
swi_return:
    bx lr

// Halt: clear HALTCNT, the CPU idles until IE and IF overlap.
.org 0x1B4
swi_halt:
    mov r11, #0
    mov r12, #0x04000000
    strb r11, [r12, #0x301]
    bx lr

// VBlankIntrWait is IntrWait(1, 1).
.org 0x1C4
swi_vblank_intr_wait:
    mov r0, #1
    mov r1, #1

// IntrWait: r1 selects the awaited IRQ bits; r0 nonzero drops the awaited
// flags already raised first, otherwise an already-raised flag returns at
// once. The firmware's flag word at 0x03007FF8 (reached through the IWRAM
// mirror at 0x03FFFFF8) is set by the game's IRQ handler.
.org 0x1CC
swi_intr_wait:
    push {r2, r3, lr}
    mov r12, #0x04000000
    cmp r0, #0
    mov r0, #0
    mov r2, #1
    beq swi_intr_wait_check
    ldrh r3, [r12, #-8]
    bic r3, r3, r1
    strh r3, [r12, #-8]
swi_intr_wait_halt:
    strb r0, [r12, #0x301]       // halt until an IRQ
swi_intr_wait_check:
    strb r0, [r12, #0x208]       // IME = 0 while the flags are examined
    ldrh r3, [r12, #-8]
    ands r3, r3, r1
    eorne r3, r3, r1             // the consumed flags leave the word
    strhne r3, [r12, #-8]
    strb r2, [r12, #0x208]       // IME = 1
    beq swi_intr_wait_halt
    pop {r2, r3, pc}

// ---------------------------------------------------------------------------
// CpuSet (0x214): r0 source, r1 destination, r2 control (bits 0-20 count,
// bit 24 fixed source, bit 26 32-bit). A fixed source fills with one value;
// the 32-bit fill loads it once, before the length check, so a zero count
// still writes a word.
// ---------------------------------------------------------------------------
.org 0x214
swi_cpu_set:
    push {r4, r5, lr}
    lsl r4, r2, #12
    mov r12, r0
    mov r5, r1
    tst r2, #0x01000000
    beq swi_cpu_set_increment
    tst r2, #0x04000000
    beq swi_cpu_set_half_fixed
    add r4, r5, r4, lsr #10
    ldm r0!, {r3}
1:  cmp r1, r4
    stmlt r1!, {r3}
    blt 1b
    b swi_cpu_set_done
swi_cpu_set_half_fixed:
    bic r12, r12, #1
    bic r5, r5, #1
    add r4, r5, r4, lsr #11
    ldrh r3, [r12]
4:  cmp r5, r4
    strhlt r3, [r5], #2
    blt 4b
    b swi_cpu_set_done
swi_cpu_set_increment:
    tst r2, #0x04000000
    beq swi_cpu_set_half_increment
    add r4, r5, r4, lsr #10
2:  cmp r1, r4
    ldmlt r0!, {r3}
    stmlt r1!, {r3}
    blt 2b
    b swi_cpu_set_done
swi_cpu_set_half_increment:
    add r4, r5, r4, lsr #11
3:  cmp r5, r4
    ldrhlt r3, [r12], #2
    strhlt r3, [r5], #2
    blt 3b
swi_cpu_set_done:
    mov r3, #0x170
    pop {r4, r5, pc}

// ---------------------------------------------------------------------------
// CpuFastSet (0x2A8): r0 source, r1 destination, r2 control (bits 0-20
// count in words, a multiple of 8; bit 24 fixed source). Eight words per
// iteration; a fixed source fills with the first word.
// ---------------------------------------------------------------------------
.org 0x2A8
swi_cpu_fast_set:
    push {r4, r5, r6, r7, r8, r9, r10, lr}
    tst r2, #0x01000000
    lsl r3, r2, #12
    add r2, r1, r3, lsr #10
    beq 6f
    ldr r3, [r0]
    mov r4, r3
    mov r5, r3
    mov r6, r3
    mov r7, r3
    mov r8, r3
    mov r9, r3
    mov r10, r3
5:  cmp r1, r2
    stmlt r1!, {r3, r4, r5, r6, r7, r8, r9, r10}
    blt 5b
    b 7f
6:  cmp r1, r2
    ldmlt r0!, {r3, r4, r5, r6, r7, r8, r9, r10}
    stmlt r1!, {r3, r4, r5, r6, r7, r8, r9, r10}
    blt 6b
7:
    pop {r4, r5, r6, r7, r8, r9, r10, pc}

// ---------------------------------------------------------------------------
// SoundDriverGetJumpList (0x300): the driver's jump table at r0 gets 32
// copies of the firmware's return address marker; r1 is cleared.
// ---------------------------------------------------------------------------
.org 0x300
swi_jump_list:
    push {r4, r5, r6, r7, r8, r9, r10}
    ldr r1, [pc, #56]           // 0x344: the firmware's return-address marker
    mov r3, r1
    mov r4, r1
    mov r5, r1
    mov r6, r1
    mov r7, r1
    mov r8, r1
    mov r9, r1
    mov r10, r1
    stm r0!, {r1, r3, r4, r5, r6, r7, r8, r9, r10}
    stm r0!, {r1, r3, r4, r5, r6, r7, r8, r9, r10}
    stm r0!, {r1, r3, r4, r5, r6, r7, r8, r9, r10}
    stm r0!, {r1, r3, r4, r5, r6, r7, r8, r9, r10}
    mov r1, #0
    pop {r4, r5, r6, r7, r8, r9, r10}
    bx lr
.org 0x344
    .word swi_return

// ---------------------------------------------------------------------------
// Stall loop (0x348): burn r11 cycles, four at a time. The high-level
// arithmetic services put their budget in r11 through `swi 0xF0` above.
// ---------------------------------------------------------------------------
.org SWI_STALL
swi_stall:
    subs r11, r11, #4
    bhi swi_stall
    bx lr

// ---------------------------------------------------------------------------
// Power-on (0x354): stacks for every privileged mode, then the cartridge.
// The reference core hands off in Rust, so this only runs on a cold start.
// ---------------------------------------------------------------------------
.org 0x354
cold_start:
    msr cpsr_c, #0x1F
    ldr sp, =0x03007F00
    msr cpsr_c, #0x12
    ldr sp, =0x03007FA0
    msr cpsr_c, #0x13
    ldr sp, =0x03007FE0
    msr cpsr_c, #0x1F
    ldr pc, =0x08000000
    .ltorg
