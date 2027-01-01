//! The program that the SPC700 runs after reset. It receives a program from the main CPU.
//!
//! The one in the chip belongs to Nintendo. This one was written for RRC from the description of
//! the transfer in fullsnes ("SNES APU Main CPU Communication Port") and does the same at the
//! ports:
//!
//! 1. It clears `$00-$EF`, shows `$AA` and `$BB` in ports 0 and 1, and waits for `$CC` in port 0.
//! 2. It takes an address from ports 2 and 3. If port 1 is 0 it jumps there. Port 0 comes back.
//! 3. If not, port 0 counts the bytes that follow in port 1, from 0, and each count comes back.
//! 4. A count that is too high ends the block, and the next address is taken as in 2.
//!
//! A byte takes 25 cycles, as in the chip. Games start some frames late if it takes longer.

pub const START: u16 = 0xffc0;

#[rustfmt::skip]
pub const PROGRAM: [u8; 64] = [
    // reset:
    0xcd, 0xef,             //        mov   x,#$ef
    0xbd,                   //        mov   sp,x
    0xe8, 0x00,             //        mov   a,#0
    0xc6,                   // clear: mov   (x),a
    0x1d,                   //        dec   x
    0xd0, 0xfc,             //        bne   clear
    0xe8, 0xaa,             //        mov   a,#$aa
    0x8d, 0xbb,             //        mov   y,#$bb
    0xda, 0xf4,             //        movw  $f4,ya
    0x78, 0xcc, 0xf4,       // hello: cmp   $f4,#$cc
    0xd0, 0xfb,             //        bne   hello
    0x2f, 0x13,             //        bra   block
    0xeb, 0xf4,             // first: mov   y,$f4
    0xd0, 0xfc,             //        bne   first
    0xe4, 0xf5,             // take:  mov   a,$f5
    0xcb, 0xf4,             //        mov   $f4,y
    0xd7, 0x00,             //        mov   [$00]+y,a
    0xfc,                   //        inc   y
    0xf0, 0x17,             //        beq   page
    0x7e, 0xf4,             // next:  cmp   y,$f4
    0xf0, 0xf3,             //        beq   take
    0x10, 0xfa,             //        bpl   next
    0xba, 0xf6,             // block: movw  ya,$f6
    0xda, 0x00,             //        movw  $00,ya
    0xe4, 0xf4,             //        mov   a,$f4
    0xf8, 0xf5,             //        mov   x,$f5
    0xc4, 0xf4,             //        mov   $f4,a
    0xd0, 0xe1,             //        bne   first
    0x7d,                   //        mov   a,x
    0xfd,                   //        mov   y,a
    0x1f, 0x00, 0x00,       //        jmp   [!$0000+x]
    0xab, 0x01,             // page:  inc   $01
    0x2f, 0xe5,             //        bra   next
    0xc0, 0xff,             // The reset vector.
];
