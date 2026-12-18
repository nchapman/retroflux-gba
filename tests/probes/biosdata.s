@ One six-word record per data SWI: returned r0/r1 followed by four
@ destination words. Draw one bit per pixel, low bit first, from row 0.
.arm
    mov     r8, #0x02000000
    mov     r5, #0x04000000
    ldr     r4, =0x403
    strh    r4, [r5]
.macro run number, source
    ldr     r0, =\source
    add     r1, r8, #8
    swi     #(\number << 16)
    stmia   r8, {r0, r1}
    add     r8, r8, #24
.endm
    mov     r2, #1
    run     0x0e, bg
    mov     r3, #4
    run     0x0f, obj
    ldr     r2, =descriptor
    run     0x10, pixels
    run     0x11, lz
    run     0x12, lz
    run     0x13, huff
    run     0x14, runs
    run     0x15, runs
    run     0x16, deltas
    run     0x17, deltas
    run     0x18, wide

    mov     r1, #0x02000000
    mov     r0, #0x06000000
word:
    ldr     r4, [r1], #4
    mov     r3, #32
bit:
    movs    r4, r4, lsr #1
    mov     r5, #0
    movcs   r5, #0x7c00
    strh    r5, [r0], #2
    subs    r3, r3, #1
    bne     bit
    add     r0, r0, #416
    cmp     r1, r8
    blo     word
    b       .

bg: .word 0, 0x12345
    .short 16, -8, 0x180, 0x80, 0x20ff, 0
obj: .short 0x100, -0x180, 0x4000, 0
descriptor: .short 4
    .byte 8, 16
    .word 0x80000100
pixels: .byte 0, 1, 128, 255
lz: .word 0x810
    .byte 0x08, 'a', 'b', 'c', 'd', 0x10, 3
.balign 4
huff: .word 0x428
    .byte 3, 0x80, 'A', 0xc0, 'B', 'C', 0, 0
    .word 0x58000000                 @ 0 10 11 0 = ABCA
runs: .word 0x630
    .byte 1, 0x23, 0x45, 0x81, 0x67
.balign 4
deltas: .word 0x481
    .byte 0xfe, 3, 4, 0xff
wide: .word 0x482
    .short 0xfffe, 4
