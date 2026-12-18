@ Alternate positive and negative PCM at a rate that walks across the
@ DAC boundary. Loop in ROM so overflows may land inside a branch.
.arm
_entry:
    mov r0, #0x04000000
    mov r1, #0x80
    strh r1, [r0, #0x84]
    ldr r1, =0x0b04
    strh r1, [r0, #0x82]
    ldr r1, =0x4200
    strh r1, [r0, #0x88]
    adr r1, wave
    str r1, [r0, #0xbc]
    add r1, r0, #0xa0
    str r1, [r0, #0xc0]
    ldr r1, =0xb7400004
    str r1, [r0, #0xc4]
    ldr r1, =0x0080f9c4
    str r1, [r0, #0x100]
    b .
wave:
    .word 0x10f020e0
