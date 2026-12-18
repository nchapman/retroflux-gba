@ No SWI: a VBlank IRQ handler acknowledges IF and increments the red value
@ of pixel (10,10) once per frame. The counter lives in IWRAM below the BIOS
@ stack area, since ROM writes are ignored.
.arm
.global _start
_start:
    mov     r5, #0x04000000
    mov     r4, #0x0400
    add     r4, r4, #3
    strh    r4, [r5]            @ DISPCNT: mode 3, BG2 on
    ldr     r6, lt_count
    mov     r4, #0
    str     r4, [r6]            @ count = 0
    ldr     r4, =irq_handler
    ldr     r6, lt_vector
    str     r4, [r6]            @ [0x03007FFC] = handler
    mov     r4, #1
    add     r7, r5, #0x200
    strh    r4, [r7]            @ IE = VBlank
    strh    r4, [r7, #8]        @ IME = 1
    mov     r4, #8
    strh    r4, [r5, #4]        @ DISPSTAT: VBlank IRQ
    b       .

irq_handler:
    mov     r1, #0x03000000
    add     r1, r1, #0x7F00
    ldr     r2, [r1]            @ count
    add     r2, r2, #1
    str     r2, [r1]
    ldr     r3, lt_pixel
    mov     r2, r2, lsl #10
    strh    r2, [r3]
    ldr     r1, lt_if
    mov     r2, #1
    strh    r2, [r1]            @ IF = 1: acknowledge VBlank
    bx      lr
.align 2
lt_count:
    .word 0x03007F00
lt_if:
    .word 0x04000202
lt_vector:
    .word 0x03007FFC
lt_pixel:
    .word 0x06000000 + 10*480 + 10*2
