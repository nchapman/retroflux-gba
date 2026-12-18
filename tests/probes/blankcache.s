@ Reset blank is not a DISPCNT write. Release it with all registers zero,
@ then invalidate the cached rows with a palette write during VBlank.
.arm
.global _start
_start:
    mov r0, #0x04000000
    mov r1, #0
visible:
    ldrh r2, [r0, #6]
    cmp r2, #40
    bne visible
    strh r1, [r0]
    mov r3, #0x05000000
    strh r1, [r3]   @ Unchanged palette data must not invalidate rows.
next:
    ldrh r2, [r0, #6]
    cmp r2, #20
    bne next
blank:
    ldrh r2, [r0, #6]
    cmp r2, #160
    bne blank
    mov r1, #31
    strh r1, [r3]
    b .
