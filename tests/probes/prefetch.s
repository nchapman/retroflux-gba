@ Count TM0 cycles for repeated IWRAM loads from code running in ROM.
@ First with Game Pak prefetch off, then on. Store each count as two pixels.
.arm
_entry:
    mov r4, #0x04000000
    ldr r0, =0x403
    strh r0, [r4]
    add r5, r4, #0x100
    add r6, r4, #0x200
    mov r7, #0x03000000
    mov r8, #0x06000000
    mov r9, #0
round:
    strh r9, [r6, #4]
    mov r0, #0x80
    strh r0, [r5, #2]
    mov r1, #128
loop:
    ldr r2, [r7]
    ldr r3, [r7]
    subs r1, r1, #1
    bne loop
    ldrh r0, [r5]
    mov r1, #0
    strh r1, [r5, #2]
    and r2, r0, #255
    strh r2, [r8], #2
    mov r2, r0, lsr #8
    strh r2, [r8], #2
    cmp r9, #0
    mov r9, #0x4000
    beq round
stop:
    b stop
