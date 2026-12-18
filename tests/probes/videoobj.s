@ Two affine objects sharing a quarter-turn matrix. The doubled bounds
@ of the second object must not stretch its texture. X wraps across zero.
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
    ldr r1, =0x00200110
    str r1, [r0]
    ldr r1, =0x01fa0330
    str r1, [r0, #8]
    mov r1, #0x100
    strh r1, [r0, #14]
    rsb r1, r1, #0
    strh r1, [r0, #22]
    mov r0, #0x05000000
    add r0, r0, #0x200
    mov r1, #31
    strh r1, [r0, #2]
    mov r1, #0x3e0
    strh r1, [r0, #4]
    mov r0, #0x06000000
    add r0, r0, #0x10000
    ldr r1, =0x22111110
    mov r2, #8
fill:
    str r1, [r0], #4
    subs r2, r2, #1
    bne fill
    mov r0, #0x04000000
    mov r1, #0x1040
    strh r1, [r0]
    b .
