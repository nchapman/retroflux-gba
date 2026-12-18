@ Mode 0: 4bpp stripes with horizontal flip, scrolling, WIN0 darkening
@ and a higher priority 8x8 OBJ. Hide the other 127 objects.
.arm
_entry:
    mov r0, #0x07000000
    mov r1, #0x200
    mov r2, #128
hide:
    strh r1, [r0], #8
    subs r2, r2, #1
    bne hide
    mov r0, #0x07000000
    ldr r1, =0x00100020
    str r1, [r0]
    mov r0, #0x05000000
    ldr r1, =0x001f7fff
    str r1, [r0]
    mov r1, #0x3e0
    strh r1, [r0, #4]
    add r0, r0, #0x200
    mov r1, #0x7c00
    strh r1, [r0, #2]
    mov r0, #0x06000000
    add r1, r0, #0x10000
    ldr r2, =0x22111000
    ldr r3, =0x11111111
    mov r4, #8
fill:
    str r2, [r0], #4
    str r3, [r1], #4
    subs r4, r4, #1
    bne fill
    mov r0, #0x06000000
    add r0, r0, #0x800
    mov r1, #0x400
    strh r1, [r0, #2]
    mov r0, #0x04000000
    ldr r1, =0x101
    strh r1, [r0, #8]
    mov r1, #3
    strh r1, [r0, #0x10]
    mov r1, #120
    strh r1, [r0, #0x40]
    mov r1, #160
    strh r1, [r0, #0x44]
    mov r1, #0x3f
    strh r1, [r0, #0x48]
    mov r1, #0x1f
    strh r1, [r0, #0x4a]
    mov r1, #0xff
    strh r1, [r0, #0x50]
    mov r1, #8
    strh r1, [r0, #0x54]
    mov r1, #0x3100
    strh r1, [r0]
    b .
