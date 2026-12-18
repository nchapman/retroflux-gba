@ Channel 4 only. Start with fast 15-bit noise and let the envelope decay.
@ At scanline 140 of the next raster retrigger with a slower 7-bit sequence and rising volume.
.arm
_entry:
    mov r0, #0x04000000
    mov r1, #0x80
    strh r1, [r0, #0x84]
    ldr r1, =0x8877
    strh r1, [r0, #0x80]
    mov r1, #2
    strh r1, [r0, #0x82]
    mov r1, #0x6100
    strh r1, [r0, #0x78]
    mov r1, #0x8000
    strh r1, [r0, #0x7c]
wait_line_zero:
    ldrh r2, [r0, #6]
    cmp r2, #0
    bne wait_line_zero
wait_line_140:
    ldrh r2, [r0, #6]
    cmp r2, #140
    bne wait_line_140
    mov r1, #0x3900
    strh r1, [r0, #0x78]
    ldr r1, =0x802b
    strh r1, [r0, #0x7c]
    b .
