@ Read the cartridge clock's control register into EWRAM, one pin at a time.
.arm
_entry:
    b setup
    .space 8                     @ GPIO halfwords at C4, C6 and C8
    .asciz "SIIRTC_V001"
    .asciz "FLASH1M_V103"
    .align 2
setup:
    mov r0, #0x08000000
    mov r1, #1
    strh r1, [r0, #0xc8]
    mov r2, #7
    strh r2, [r0, #0xc6]
    strh r1, [r0, #0xc4]
    mov r1, #5
    strh r1, [r0, #0xc4]
    mov r2, #0x63
    mov r3, #8
command:
    and r4, r2, #0x80
    mov r4, r4, lsr #6
    orr r4, r4, #4
    strh r4, [r0, #0xc4]
    orr r4, r4, #1
    strh r4, [r0, #0xc4]
    mov r2, r2, lsl #1
    subs r3, r3, #1
    bne command
    strh r1, [r0, #0xc6]
    mov r2, #4
    mov r3, #8
    mov r5, #0
response:
    strh r2, [r0, #0xc4]
    strh r1, [r0, #0xc4]
    ldrh r4, [r0, #0xc4]
    and r4, r4, #2
    mov r5, r5, lsr #1
    orr r5, r5, r4, lsl #6
    subs r3, r3, #1
    bne response
    mov r0, #0x02000000
    strb r5, [r0]
    b .
