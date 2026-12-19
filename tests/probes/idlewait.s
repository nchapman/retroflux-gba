// Original idle-policy probe: display the interrupted Thumb PC via the
// IRQ return address. No timer, DMA, cartridge header reads or input.
.syntax unified
.arm
mov r5,#0x04000000; ldr r0,=0x403; strh r0,[r5]
add r6,r5,#0x200; ldr r0,=0x4014; strh r0,[r6,#4]
ldr r0,=handler; str r0,[r5,#-4]
ldr r0,=0x2001; strh r0,[r6]; mov r0,#1; strh r0,[r6,#8]
mov r0,#8; strh r0,[r5,#4]
mov r2,#0x03000000; mov r3,#1; mov r7,#0x06000000
ldr r0,=wait+1; bx r0
// The BIOS has pushed r0-r3, r12 and lr onto the IRQ stack.
handler:
ldr r1,[sp,#20]; strh r1,[r7]
mov r1,#1; strh r1,[r6,#2]; strh r1,[r2]; bx lr
.ltorg
// mkrom adds a 0xc0-byte header, placing the wait at ROM offset 0x290.
.org 0x1d0
.thumb
wait:
ldrh r1,[r2]; adds r4,r3,#0; ands r4,r1; cmp r4,#0; beq wait
movs r4,#0; strh r4,[r2]; b wait
