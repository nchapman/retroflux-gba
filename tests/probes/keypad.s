@ Display the active-low keypad register in pixel zero.
.arm
_entry:
    mov r0, #0x04000000
    ldr r1, =0x0403
    strh r1, [r0]
    mov r1, #0x06000000
    add r0, r0, #0x100
read_keys:
    ldrh r2, [r0, #0x30]
    strh r2, [r1]
    b read_keys
