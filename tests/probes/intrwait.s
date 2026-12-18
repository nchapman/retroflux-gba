@ Counts VBlankIntrWait returns in pixel (10,10): red = count & 31.
@ Installs an IRQ handler that acknowledges IF and sets the BIOS interrupt
@ flag at 0x03007FF8, as real game handlers do. Without the IF ack the
@ pending IRQ is re-raised after every return and the main code starves.
@ SWIs are issued from Thumb code, as real games do.
.arm
.global _start
_start:
    ldr     r5, lt_handlers
    ldr     r6, lt_wram
    mov     r4, #0
    strh    r4, [r6]            @ clear flag
    str     r5, [r6, #4]        @ IRQ vector -> 0x03007FFC
    add     lr, pc, #1
    bx      lr
.code 16
.thumb_func
thumb_start:
    ldr     r0, lt_io
    ldr     r1, lt_ie
    movs     r2, #1
    strh    r2, [r1]
    strh    r2, [r1, #8]        @ IME = 1
    movs     r2, #8
    strh    r2, [r0, #4]        @ DISPSTAT: VBlank IRQ
    ldr     r2, lt_dispcnt
    strh    r2, [r0]            @ DISPCNT: mode 3, BG2 on
    ldr     r3, lt_pixel
    movs     r4, #0
loop:
    adds     r4, #1
    movs     r1, r4
    lsls     r1, r1, #10         @ red = count
    strh    r1, [r3]
    swi     #5
    b       loop
.align 2
lt_handlers:
    .word irq_handler
lt_io:
    .word 0x04000000
lt_ie:
    .word 0x04000200
lt_dispcnt:
    .word 0x0403
lt_wram:
    .word 0x03007FF8
lt_pixel:
    .word 0x06000000 + 10*480 + 10*2

.arm
irq_handler:
    mov     r1, #0x03000000
    add     r1, r1, #0x7F00
    mov     r2, #1
    strh    r2, [r1, #0xF8]     @ [0x03007FF8] = 1
    ldr     r1, lt_if
    strh    r2, [r1]            @ IF = 1 (acknowledge VBlank IRQ)
    bx      lr
.align 2
lt_if:
    .word 0x04000202
