@ Flash polling status during byte program and sector erase. Sample the
@ target, its neighbor, another sector, then the target after settling.
.arm
_entry:
    mov r4, #0x0e000000
    ldr r5, =0x0e005555
    ldr r6, =0x0e002aaa
    mov r7, #0x06000000
    mov r8, #0x04000000
    ldr r0, =0x403
    strh r0, [r8]
    add r9, r4, #4096
    mov r0, #0xa0
    mov lr, pc
    b command
    mov r1, #0x65
    strb r1, [r9]
    mov lr, pc
    b sample
    mov r0, #0x80
    mov lr, pc
    b command
    mov lr, pc
    b unlock
    mov r0, #0x30
    strb r0, [r9]
    mov lr, pc
    b sample
    @ Program again after selecting sector one with an erase.
    mov r0, #0xa0
    mov lr, pc
    b command
    mov r1, #0x95
    strb r1, [r9]
    mov lr, pc
    b sample
stop:
    b stop
sample:
    ldrb r1, [r9]
    strh r1, [r7], #2
    ldrb r1, [r9, #1]
    strh r1, [r7], #2
    ldrb r1, [r4]
    strh r1, [r7], #2
    mov r2, #4096
wait:
    subs r2, r2, #1
    bne wait
    ldrb r1, [r9]
    strh r1, [r7], #2
    bx lr
command:
    mov r3, lr
    mov lr, pc
    b unlock
    strb r0, [r5]
    bx r3
unlock:
    mov r1, #0xaa
    strb r1, [r5]
    mov r1, #0x55
    strb r1, [r6]
    bx lr
