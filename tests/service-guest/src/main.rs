#![no_std]
#![no_main]
core::arch::global_asm!(
    r#"
.section .text.entry
.global _start
_start:
// Arm64 Image header used by U-Boot bootm.
b entry
.long 0
.quad 0x80000
.quad 0x20000
.quad 0
.space 24
.long 0x644d5241
.long 0
entry:
mov x0, #0x9000000
adr x1, msg
1:
ldrb w2, [x1], #1
cbz w2, 2f
strb w2, [x0]
b 1b
2:
wfe
b 2b
msg:
.asciz "OSTOOL-GUEST ready\r\nCHECK-PASSED\r\n"
"#
);
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
