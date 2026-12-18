@ Draw the Flash ID, erased byte, programmed byte and the unlock address
@ after returning to array mode. Commands must not write array data.
.arm
_entry:
    mov r4, #0x0e000000
    ldr r5, =0x0e005555
    ldr r6, =0x0e002aaa
    mov r7, #0x06000000
    mov r8, #0x04000000
    ldr r0, =0x403
    strh r0, [r8]
    mov r0, #0x90
    mov lr, pc
    b command
    ldrb r1, [r4]
    strh r1, [r7], #2
    ldrb r1, [r4, #1]
    strh r1, [r7], #2
    mov r0, #0xf0
    mov lr, pc
    b command
    ldrb r1, [r4]
    strh r1, [r7], #2
    mov r0, #0xa0
    mov lr, pc
    b command
    mov r1, #0x65
    strb r1, [r4]
    mov r2, #4096
wait:
    subs r2, r2, #1
    bne wait
    ldrb r1, [r4]
    strh r1, [r7], #2
    ldrb r1, [r5]
    strh r1, [r7]
stop:
    b stop
command:
    mov r1, #0xaa
    strb r1, [r5]
    mov r1, #0x55
    strb r1, [r6]
    strb r0, [r5]
    bx lr
