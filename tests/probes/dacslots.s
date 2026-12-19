@ Fill sixteen slots with an audible tone, go silent at the coarsest
@ resolution, then switch back after a varying number of cycles.
.arm
_entry:
    mov r0, #0x04000000
    mov r1, #0x80
    strh r1, [r0, #0x84]
    ldr r1, =0x4080
    strh r1, [r0, #0x62]
    mov r1, #0x8000
    strh r1, [r0, #0x64]
    ldr r2, =0xc200
    mov r3, #0x200
    ldr r4, =0x1177
    mov r5, #0
again:
    strh r2, [r0, #0x88]
    strh r4, [r0, #0x80]
    mov r6, #151
1:  subs r6, r6, #1
    bne 1b
    strh r5, [r0, #0x80]
    strh r3, [r0, #0x88]
    mov r6, #103
2:  subs r6, r6, #1
    bne 2b
    b again
