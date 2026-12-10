//! The two kernels of vx_prog.py in Rust, for the toolchain the repository
//! already uses for CPU tests (tools/isa): rustc, target riscv32i-unknown-none-elf,
//! LLVM's assembler and rust-lld. No runtime, no stack, no data section.
//! Build and run: `RS=1 sh ../run.sh VORTEX_DIR OUTDIR VORTEX_RTL.v` (see run.sh).
#![no_std]
#![no_main]
use core::arch::{asm, global_asm};

// CTA entry (Vortex KMU model, upstream sw/kernel/src/vx_start.S): every CTA starts
// here. The scheduler re-enters a reused warp by rewinding the PC over exactly these
// five instructions, so the window must stay 20 bytes.
global_asm!(
    ".section .text.start, \"ax\"",
    ".globl _start",
    "_start:",
    "csrr s11, 0xCE1",                 // CTA_ENTRY: the kernel (DCR KERNEL_ENTRY0)
    "csrr a0, 0x340",                  // MSCRATCH: the argument pointer (DCR STARTUP_ARG0)
    "jalr ra, s11",
    ".insn r 0x0b, 7, 0, x0, x0, x0",  // wsync
    ".insn r 0x0b, 0, 0, x0, x0, x0",  // tmc x0: retire the warp
);

#[inline(always)]
fn block_x() -> usize {
    let v: usize;
    unsafe { asm!("csrr {0}, 0xCD6", out(reg) v, options(nomem, nostack)) }; // CTA_BLOCK_ID_X
    v
}

#[inline(always)]
fn block_y() -> usize {
    let v: usize;
    unsafe { asm!("csrr {0}, 0xCD7", out(reg) v, options(nomem, nostack)) }; // CTA_BLOCK_ID_Y
    v
}

#[repr(C)]
pub struct VecAdd {
    a: *const u32,
    b: *const u32,
    c: *mut u32,
}

/// c[i] = a[i] + b[i], i = blockIdx.x
#[no_mangle]
pub unsafe extern "C" fn vecadd(g: &VecAdd) {
    let i = block_x();
    *g.c.add(i) = (*g.a.add(i)).wrapping_add(*g.b.add(i));
}

#[repr(C)]
pub struct Fold {
    c: *const u32,
    t: *const u32,
    d: *mut u32,
}

/// i = 4 * blockIdx.y + blockIdx.x; v = c[i] folded x + 1 times with t; d[i] from v and c[7 - i]
#[no_mangle]
pub unsafe extern "C" fn fold(g: &Fold) {
    let x = block_x();
    let i = 4 * block_y() + x;
    let mut v = *g.c.add(i);
    let m = *g.c.add(7 - i);
    for j in 0..=x {
        v = (v << 1) ^ (v >> 31) ^ *g.t.add(j);
    }
    *g.d.add(i) = if v >= m { v.wrapping_sub(m) } else { (v ^ m).wrapping_add(1) };
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
