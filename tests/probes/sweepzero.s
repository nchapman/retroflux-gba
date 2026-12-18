@ Pulse 1: a nonzero shift but zero sweep period. An update on each
@ sweep clock would increase the pitch and then trip overflow.
.arm
_entry:
    mov r0, #0x04000000
    mov r1, #0x80
    strh r1, [r0, #0x84]
    ldr r1, =0x1177
    strh r1, [r0, #0x80]
    mov r1, #2
    strh r1, [r0, #0x82]
    mov r1, #1
    strh r1, [r0, #0x60]
    ldr r1, =0xf080
    strh r1, [r0, #0x62]
    mov r1, #0x8400
    strh r1, [r0, #0x64]
    b .
