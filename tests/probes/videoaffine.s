@ Mode 1 BG2: start outside the map, step left, shear between lines.
@ Transparent texels expose a red text BG0. Repeat with overflow wrapping.
.arm
_entry:
    mov r0, #0x05000000
    ldr r1, =0x001f0000
    str r1, [r0]
    mov r1, #0x3e0
    strh r1, [r0, #4]
    mov r0, #0x06000000
    add r2, r0, #0x4000
    add r5, r0, #0x800
    mov r1, #0x100
    strh r1, [r5]
    add r0, r0, #64
    ldr r1, =0x02000202
    ldr r3, =0x11111111
    mov r4, #8
fill:
    str r1, [r0], #8
    str r3, [r2], #4
    subs r4, r4, #1
    bne fill
    mov r0, #0x04000000
    ldr r1, =0x0405
    strh r1, [r0, #8]
    mov r1, #0x100
    strh r1, [r0, #12]
    mov r1, #0xff00
    strh r1, [r0, #0x20]
    mov r1, #0x80
    strh r1, [r0, #0x22]
    mov r1, #0x9000
    str r1, [r0, #0x28]
    ldr r1, =0x501
    strh r1, [r0]
wait:
    ldrh r1, [r0, #6]
    cmp r1, #80
    bne wait
    mov r1, #0x2100
    strh r1, [r0, #12]
    b .
