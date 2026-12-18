@ Mode 4, page one, zoom and repeat a row of transparent and red indices.
@ Darken BG2 and backdrop only. Draw an opaque green OBJ above both.
.arm
_entry:
    mov r0, #0x05000000
    ldr r1, =0x001f7c00
    str r1, [r0]
    add r0, r0, #0x200
    mov r1, #0x3e0
    strh r1, [r0, #2]
    mov r0, #0x06000000
    add r2, r0, #0xa000
    ldr r1, =0x01000100
    str r1, [r2]
    add r2, r0, #0x14000
    ldr r1, =0x11111111
    mov r3, #8
fill:
    str r1, [r2], #4
    subs r3, r3, #1
    bne fill
    mov r0, #0x07000000
    mov r1, #0x200
    mov r3, #128
hide:
    strh r1, [r0], #8
    subs r3, r3, #1
    bne hide
    mov r0, #0x07000000
    mov r2, #24
    strh r2, [r0]
    mov r2, #3
    strh r2, [r0, #2]
    strh r1, [r0, #4]
    mov r0, #0x04000000
    mov r1, #128
    strh r1, [r0, #0x20]
    mov r1, #0
    strh r1, [r0, #0x26]
    mov r1, #0xe4
    strh r1, [r0, #0x50]
    mov r1, #8
    strh r1, [r0, #0x54]
    ldr r1, =0x1454
    strh r1, [r0]
    b .
