@ Disconnected serial controller. Draw reset RCNT, normal and multiplayer
@ control, multiplayer data readback and JOYBUS interrupt enable.
.arm
_entry:
    mov r4, #0x04000000
    ldr r0, =0x403
    strh r0, [r4]
    add r4, r4, #0x100
    mov r5, #0x06000000
.macro show offset
    ldrh r1, [r4, #\offset]
    strh r1, [r5], #2
    mov r1, r1, lsr #8
    strh r1, [r5], #2
.endm
    show 0x34
    mov r0, #0
    strh r0, [r4, #0x34]
    strh r0, [r4, #0x28]
    show 0x28
    mov r0, #0x2000
    strh r0, [r4, #0x28]
    show 0x28
    mov r0, #0x42
    strh r0, [r4, #0x20]
    show 0x20
    mov r0, #0xc000
    strh r0, [r4, #0x34]
    mov r0, #0x47
    strh r0, [r4, #0x40]
    show 0x40
    b .
