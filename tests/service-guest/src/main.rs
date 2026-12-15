#![no_std]
#![no_main]
core::arch::global_asm!(
    r#"
.section .text.entry
.global _start
_start:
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
