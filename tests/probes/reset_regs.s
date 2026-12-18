@ Draws the power-on register values as bit rows in a mode 3 bitmap.
@ Row 4+i, x=16..47: bit j of word i lights red. Words: r0 r1 r2 r3 sp lr cpsr
@ fiq_sp irq_sp svc_sp usr_sp postflg waitcnt vcount_at_start.
.arm
.global _start
_start:
    mov     r4, r1
    mov     r1, #0x02000000
    str     r0, [r1, #0]
    str     r4, [r1, #4]
    str     r2, [r1, #8]
    str     r3, [r1, #12]
    str     sp, [r1, #16]
    str     lr, [r1, #20]
    mrs     r4, cpsr
    str     r4, [r1, #24]
    mov     r5, #0x04000000
    ldrh    r4, [r5, #6]
    str     r4, [r1, #52]
    ldr     r4, [r5, #0x204]
    str     r4, [r1, #48]
    ldrb    r4, [r5, #0x300]
    str     r4, [r1, #44]
    msr     cpsr_c, #0x10
    mov     r4, sp
    msr     cpsr_c, #0x1F
    str     r4, [r1, #40]
    msr     cpsr_c, #0x13
    mov     r4, sp
    msr     cpsr_c, #0x1F
    str     r4, [r1, #36]
    msr     cpsr_c, #0x12
    mov     r4, sp
    msr     cpsr_c, #0x1F
    str     r4, [r1, #32]
    msr     cpsr_c, #0x11
    mov     r4, sp
    msr     cpsr_c, #0x1F
    str     r4, [r1, #28]

    mov     r5, #0x04000000
    mov     r4, #0x0400
    add     r4, r4, #3
    strh    r4, [r5]
    ldr     r0, lt_vram
    mov     r2, #0
word:
    ldr     r4, [r1, r2, lsl #2]
    mov     r3, #0
bit:
    movs    r4, r4, lsr #1
    mov     r5, #0
    movcs   r5, #0x7C00
    strh    r5, [r0, #2]!
    add     r3, r3, #1
    cmp     r3, #32
    bne     bit
    add     r0, r0, #416
    add     r2, r2, #1
    cmp     r2, #14
    bne     word
    b       .
.align 2
lt_vram:
    .word 0x06000000 + 4*480 + 16*2
