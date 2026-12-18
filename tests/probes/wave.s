.arm
_entry:
 mov r0,#0x04000000
 mov r1,#0x80
 strh r1,[r0,#0x84]
 ldr r1,=0x4477
 strh r1,[r0,#0x80]
 mov r1,#2
 strh r1,[r0,#0x82]

 @ Write a descending staircase to bank 1, then two ramps to bank 0.
 ldr r1,=0xffeeddcc
 ldr r2,=0xbbaa9988
 ldr r3,=0x77665544
 ldr r4,=0x33221100
 add r5,r0,#0x90
 stmia r5,{r1-r4}
 mov r1,#0x40
 strh r1,[r0,#0x70]
 ldr r1,=0x67452301
 ldr r2,=0xefcdab89
 ldr r3,=0x76543210
 ldr r4,=0xfedcba98
 stmia r5,{r1-r4}

 @ Play bank 0 at full volume, then combine both banks at 75%.
 mov r1,#0x80
 strh r1,[r0,#0x70]
 mov r1,#0x2000
 strh r1,[r0,#0x72]
 ldr r2,=0x86fe
 strh r2,[r0,#0x74]
 mov r3,#0x1000
1:
 subs r3,r3,#1
 bne 1b
 mov r1,#0xa0
 strh r1,[r0,#0x70]
 mov r1,#0x8000
 strh r1,[r0,#0x72]
 strh r2,[r0,#0x74]
 mov r3,#0x2000
2:
 subs r3,r3,#1
 bne 2b
 mov r1,#0
 strh r1,[r0,#0x70]
 b .
