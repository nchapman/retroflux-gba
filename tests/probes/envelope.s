@ Square 2 with a decaying envelope and noise at a constant volume.
@ Refresh stereo routing between DAC ticks without changing its value.
.arm
_entry:
    mov r0, #0x04000000
    mov r1, #0x80
    strh r1, [r0, #0x84]
    ldr r2, =0x2877
    strh r2, [r0, #0x80]
    mov r1, #2
    strh r1, [r0, #0x82]
    ldr r1, =0x9180
    strh r1, [r0, #0x68]
    ldr r1, =0x86da
    strh r1, [r0, #0x6c]
    mov r1, #0x3800
    strh r1, [r0, #0x78]
    mov r1, #0x8000
    strh r1, [r0, #0x7c]
    mov r3, #200
loop:
    strh r2, [r0, #0x80]
    subs r3, r3, #1
    bne loop
    b .
