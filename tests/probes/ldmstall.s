@ Loops of 512 iterations timed with TM0 (prescaler 1). Each round runs one block
@ transfer per iteration: (0) stmfd/ldmfd of six registers on the IWRAM stack,
@ (1) ldmia from IWRAM, (2) ldmia from ROM, (3) ldmia from palette,
@ (4) stmia to IWRAM, (5) stmia to palette, (6) stmia to EWRAM, (7) ldmia from
@ EWRAM, (8) Thumb push/pop of four registers, (9) Thumb ldmia r1! of two from
@ IWRAM, (10) Thumb stmia r1! of two to IWRAM. Draws the eleven TM0 counts.
.arm
_entry:
    mov     r5, #0x04000000
    mov     r4, #0x400
    add     r4, r4, #3
    strh    r4, [r5]
    ldr     r8, =0x03000200
    ldr     r9, =0x03000100
    ldr     r0, =0x03007F00
    mov     sp, r0
    ldr     r12, =0x05000000
    ldr     r14, =0x02000000
    add     r7, r5, #0x100
    mov     r10, #0

round:
    mov     r1, #0x80
    strh    r1, [r7, #2]
    mov     r2, #512
    cmp     r10, #8
    blt     dispatch
    cmp     r10, #8
    beq     thumb8
    cmp     r10, #9
    beq     thumb9
    b       thumb10
dispatch:
    cmp     r10, #0
    beq     loop0
    cmp     r10, #1
    beq     loop1
    cmp     r10, #2
    beq     loop2
    cmp     r10, #3
    beq     loop3
    cmp     r10, #4
    beq     loop4
    cmp     r10, #5
    beq     loop5
    cmp     r10, #6
    beq     loop6
    b       loop7

loop0:
    subs    r2, r2, #1
    stmfd   sp!, {r0-r3, r12, lr}
    ldmfd   sp!, {r0-r3, r12, lr}
    bne     loop0
    b       done
loop1:
    subs    r2, r2, #1
    ldmia   r9, {r0, r1, r3, r4}
    bne     loop1
    b       done
loop2:
    ldr     r1, =romtab
loop2l:
    subs    r2, r2, #1
    ldmia   r1, {r0, r3, r4, r12}
    bne     loop2l
    ldr     r12, =0x05000000
    b       done
loop3:
    subs    r2, r2, #1
    ldmia   r12, {r0, r1, r3, r4}
    bne     loop3
    b       done
loop4:
    subs    r2, r2, #1
    stmia   r9, {r0, r1, r3, r4}
    bne     loop4
    b       done
loop5:
    subs    r2, r2, #1
    stmia   r12, {r0, r1, r3, r4}
    bne     loop5
    b       done
loop6:
    subs    r2, r2, #1
    stmia   r14, {r0, r1, r3, r4}
    bne     loop6
    b       done
loop7:
    subs    r2, r2, #1
    ldmia   r14, {r0, r1, r3, r4}
    bne     loop7
    b       done

thumb8:
    ldr     r0, =thumb8_loop + 1
    adr     r3, back
    bx      r0
thumb9:
    ldr     r1, =0x03000800
    ldr     r0, =thumb9_loop + 1
    adr     r3, back
    bx      r0
thumb10:
    ldr     r1, =0x03000800
    ldr     r0, =thumb10_loop + 1
    adr     r3, back
    bx      r0
back:
    b       done

done:
    mov     r1, #0
    strh    r1, [r7, #2]
    ldrh    r3, [r7]
    str     r3, [r8], #4
    add     r10, r10, #1
    cmp     r10, #11
    blt     round

    ldr     r1, =0x03000200
    mov     r4, #0
    str     r4, [r8], #4
    ldr     r1, =0x03000200
    mov     r0, #0x06000000
    mov     r2, #0
word:
    ldr     r4, [r1, r2, lsl #2]
    mov     r3, #0
bit:
    movs    r4, r4, lsr #1
    mov     r5, #0
    movcs   r5, #0x7C00
    strh    r5, [r0, #2]!
    add     r3, r3, #1
    cmp     r3, #32
    bne     bit
    add     r0, r0, #416
    add     r2, r2, #1
    cmp     r2, #12
    bne     word
    b       .

.thumb
.align 1
thumb8_loop:
    subs    r2, r2, #1
    push    {r1, r3, r4, lr}
    pop     {r1, r3, r4}
    add     sp, #4
    bne     thumb8_loop
    bx      r3
.align 1
thumb9_loop:
    subs    r2, r2, #1
    ldmia   r1!, {r0, r4}
    bne     thumb9_loop
    bx      r3
.align 1
thumb10_loop:
    subs    r2, r2, #1
    stmia   r1!, {r0, r4}
    bne     thumb10_loop
    bx      r3
.align 2
romtab:
    .word 0x11111111, 0x22222222, 0x33333333, 0x44444444
