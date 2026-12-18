@ Writes 16 selected 15-bit colors to mode 3 row 10, x = 0..15.
.arm
.global _start
_start:
    mov     r5, #0x04000000
    mov     r4, #0x0400
    add     r4, r4, #3
    strh    r4, [r5]
    ldr     r0, lt_table
    ldr     r1, lt_vram
    mov     r2, #0
next:
    add     r6, r0, r2, lsl #1
    ldrh    r3, [r6]
    add     r6, r1, r2, lsl #1
    strh    r3, [r6]
    add     r2, r2, #1
    cmp     r2, #16
    bne     next
    b       .
.align 2
lt_table:
    .word table
lt_vram:
    .word 0x06000000 + 10*480
table:
    .hword 0x0000, 0x0001, 0x0020, 0x0400, 0x7FFF, 0x3DEF, 0x0002, 0x0040
    .hword 0x0800, 0x0010, 0x0200, 0x0004, 0x0080, 0x1000, 0x7A49, 0x2531
