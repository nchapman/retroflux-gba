@ Output a signed waveform on FIFO A (left) and B (right), timer 0.
@ The timer period is deliberately not a multiple of the output period.
.arm
_entry:
    mov r0, #0x04000000
    mov r1, #0x80
    strh r1, [r0, #0x84]
    ldr r1, =0x9a04
    strh r1, [r0, #0x82]
    ldr r1, =0x40e00020
    ldr r2, =0x2030c010
    mov r3, #5
fill:
    str r1, [r0, #0xa0]
    str r2, [r0, #0xa4]
    subs r3, r3, #1
    bne fill
    ldr r1, =0x0080fc40
    str r1, [r0, #0x100]
    b .
