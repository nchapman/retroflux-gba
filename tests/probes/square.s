.arm
_entry:
 mov r0,#0x04000000
 mov r1,#0x80
 strh r1,[r0,#0x84]
 ldr r1,=0x2277
 strh r1,[r0,#0x80]
 mov r1,#2
 strh r1,[r0,#0x82]
 ldr r1,=0xf080
 strh r1,[r0,#0x68]
 ldr r1,=0x8700
 strh r1,[r0,#0x6c]
 b .
