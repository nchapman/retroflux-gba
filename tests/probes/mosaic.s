@ Two patterned backgrounds, one scrolled and one affine. A transparent
@ high-priority OBJ overlaps a lower-priority mosaic OBJ behind BG0.
.arm
_entry:
    mov r0, #0x05000000
    ldr r1, =0x001f0000
    str r1, [r0]
    mov r1, #0x3e0
    strh r1, [r0, #4]
    add r0, r0, #0x200
    mov r1, #0x7c00
    strh r1, [r0, #2]
    mov r0, #0x06000000
    ldr r1, =0x01000101
    str r1, [r0]
    add r0, r0, #0x4000
    ldr r1, =0x02000202
    str r1, [r0]
    add r0, r0, #0xc000
    ldr r1, =0x11110011
    str r1, [r0]
    mov r0, #0x07000000
    mov r1, #0x200
    mov r3, #128
hide:
    strh r1, [r0], #8
    subs r3, r3, #1
    bne hide
    mov r0, #0x07000000
    ldr r1, =0x00011020
    str r1, [r0]
    mov r1, #0x800
    strh r1, [r0, #4]
    ldr r1, =0x00010020
    str r1, [r0, #8]
    mov r1, #1
    strh r1, [r0, #12]
    mov r0, #0x04000000
    strh r1, [r0, #0x10]
    ldr r1, =0x08c1
    strh r1, [r0, #8]
    ldr r1, =0x0946
    strh r1, [r0, #12]
    ldr r1, =0x1312
    strh r1, [r0, #0x4c]
    ldr r1, =0x1541
    strh r1, [r0]
    @ Two-pixel affine mosaic: the software renderer bypasses horizontal
    @ repetition at this size. Leave vertical grouping active.
wait:
    ldrh r1, [r0, #6]
    cmp r1, #64
    bne wait
    ldr r1, =0x1311
    strh r1, [r0, #0x4c]
    b .
