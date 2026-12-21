@ Sustain a stereo square wave and advance a battery-backed color each VBlank.
.arm
_entry:
    mov r0, #0x04000000
    mov r1, #0x80
    strh r1, [r0, #0x84]
    ldr r1, =0x2277
    strh r1, [r0, #0x80]
    mov r1, #2
    strh r1, [r0, #0x82]
    ldr r1, =0xf080
    strh r1, [r0, #0x68]
    ldr r1, =0x8700
    strh r1, [r0, #0x6c]

    @ With all layers disabled, palette entry zero fills the screen.
    mov r1, #0
    strh r1, [r0]
    mov r2, #0x05000000
    mov r3, #0x0e000000
wait_visible:
    ldrh r1, [r0, #6]
    cmp r1, #160
    bhs wait_visible
wait_blank:
    ldrh r1, [r0, #6]
    cmp r1, #160
    blo wait_blank
    ldrb r1, [r3]
    add r1, r1, #1
    and r1, r1, #255
    strb r1, [r3]
    strh r1, [r2]
    b wait_visible

.ltorg
.align 2
    .asciz "SRAM_V112"
.align 2
    .asciz "SIIRTC_V001"
