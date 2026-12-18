@ VBlank handler flags the caller to sample the protected firmware bus.
@ Present each byte separately so all bits survive RGB555 conversion.
.arm
_entry:
    mov r4, #0x04000000
    ldr r0, =0x0403
    strh r0, [r4]
    mov r5, #0x03000000
    ldr r0, =handler
    str r0, [r4, #-4]
    add r6, r4, #0x200
    mov r0, #1
    strh r0, [r6]
    strh r0, [r6, #8]
    mov r0, #8
    strh r0, [r4, #4]
wait:
    ldr r0, [r5]
    cmp r0, #0
    beq wait
    mov r0, #0
    ldr r1, [r0]
    mov r2, #0x06000000
    mov lr, pc
    b emit
    mov r0, #100
    mov r1, #2
    swi 0x060000
    mov r0, #0
    ldr r1, [r0]
    mov r2, #0x06000000
    add r2, r2, #8
    mov lr, pc
    b emit
    b .
emit:
    mov r3, #4
show:
    and r0, r1, #255
    strh r0, [r2], #2
    mov r1, r1, lsr #8
    subs r3, r3, #1
    bne show
    bx lr
handler:
    mov r0, #1
    strh r0, [r6, #2]
    str r0, [r5]
    bx lr
