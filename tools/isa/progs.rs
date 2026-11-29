// Longer programs with known answers, compiled by rustc for riscv32i.
// Built once per program with --cfg name.
#![no_std]
#![no_main]
#![allow(dead_code, unexpected_cfgs)]
use core::arch::global_asm;
use core::ptr::write_volatile;

global_asm!(
    ".section .text.start",
    ".global _start",
    "_start:",
    // registers are undefined after reset; prologues save them
    "li x1,0; li x2,0; li x3,0; li x4,0; li x5,0; li x6,0; li x7,0; li x8,0",
    "li x9,0; li x10,0; li x11,0; li x12,0; li x13,0; li x14,0; li x15,0; li x16,0",
    "li x17,0; li x18,0; li x19,0; li x20,0; li x21,0; li x22,0; li x23,0; li x24,0",
    "li x25,0; li x26,0; li x27,0; li x28,0; li x29,0; li x30,0; li x31,0",
    "li sp,0x10000",
    "rdcycle tp",
    "rdinstret gp",
    "call main",
    "1: j 1b"
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    done(0xdead)
}
fn done(v: u32) -> ! {
    unsafe { write_volatile(0x2000_0000 as *mut u32, v) };
    loop {}
}
/// Retired instructions since _start (gp holds the start count): fixed by
/// the ISA. tp holds the start cycle; cycles must exceed instructions.
/// gp/tp are never touched by the compiler, so no counter value is spilled.
fn counters() -> (u32, u32) {
    let (n, ok): (u32, u32);
    unsafe {
        core::arch::asm!(
            "rdinstret {n}", "sub {n},{n},gp", "rdcycle {c}", "sub {c},{c},tp", "sltu {c},{n},{c}",
            n = out(reg) n, c = out(reg) ok)
    };
    (n, ok)
}
fn emit(v: u32) {
    unsafe { write_volatile(0x8000 as *mut u32, v) };
}
fn check(ok: bool, code: u32) {
    if !ok {
        done(code)
    }
}
fn hide<T>(x: T) -> T {
    core::hint::black_box(x)
}

fn sort_test() {
    let mut a = [0u32; 24];
    let mut x = hide(0x1234_5678u32);
    for v in a.iter_mut() {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        *v = x;
    }
    let sum = a.iter().fold(0u32, |s, v| s.wrapping_add(*v));
    quick(&mut a);
    for i in 0..a.len() {
        emit(a[i]);
        check(i == 0 || a[i - 1] <= a[i], 1);
    }
    check(sum == a.iter().fold(0u32, |s, v| s.wrapping_add(*v)), 2);
    // signed insertion sort of bytes
    let mut b: [i8; 12] = hide([5, -3, 127, -128, 0, 1, -1, 64, -64, 2, -2, 9]);
    for i in 1..b.len() {
        let mut j = i;
        while j > 0 && b[j - 1] > b[j] {
            b.swap(j - 1, j);
            j -= 1;
        }
    }
    check(b == [-128, -64, -3, -2, -1, 0, 1, 2, 5, 9, 64, 127], 3);
}
fn quick(a: &mut [u32]) {
    if a.len() < 2 {
        return;
    }
    let p = a[a.len() - 1];
    let mut m = 0;
    for i in 0..a.len() - 1 {
        if a[i] < p {
            a.swap(i, m);
            m += 1;
        }
    }
    let l = a.len() - 1;
    a.swap(m, l);
    let (x, y) = a.split_at_mut(m);
    quick(x);
    quick(&mut y[1..]);
}

fn crc_test() {
    let s: [u8; 9] = hide(*b"123456789");
    let mut c = !0u32;
    for b in s {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { c >> 1 ^ 0xedb8_8320 } else { c >> 1 };
        }
    }
    emit(!c);
    check(!c == 0xcbf4_3926, 1);
}

#[inline(never)]
fn fib(n: u32) -> u32 {
    if n < 2 { n } else { fib(n - 1) + fib(n - 2) }
}
fn fib_test() {
    let r = fib(hide(9));
    emit(r);
    check(r == 34, 1);
    let (mut a, mut b) = (0u32, 1u32);
    for _ in 0..hide(47) {
        (a, b) = (b, a.wrapping_add(b));
    }
    check(a == 2971215073, 2);
}

fn muldiv_test() {
    let a = hide(123_456_789u32);
    let b = hide(987u32);
    emit(a.wrapping_mul(b));
    check(a.wrapping_mul(b) == 1_592_766_455, 1);
    let (q, r) = (a / b, a % b);
    emit(q);
    emit(r);
    check(q == 125_082 && r == 855, 2);
    let s = hide(-7_654_321i32);
    emit((s / 1000) as u32);
    check(s / 1000 == -7654 && s % 1000 == -321, 3);
    check(q.wrapping_mul(b).wrapping_add(r) == a, 4);
}

fn sieve_test() {
    let mut s = [1u8; 128];
    let mut n = 0;
    for i in 2..s.len() {
        if s[i] != 0 {
            n += 1;
            let mut k = i + i;
            while k < s.len() {
                s[k] = 0;
                k += i;
            }
        }
    }
    emit(n);
    check(n == 31, 1);
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];
fn sha_test() {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let mut w = [0u32; 64];
    w[0] = hide(0x61626380);
    w[15] = 24;
    for i in 16..64 {
        let (a, b) = (w[i - 15], w[i - 2]);
        let s0 = a.rotate_right(7) ^ a.rotate_right(18) ^ a >> 3;
        let s1 = b.rotate_right(17) ^ b.rotate_right(19) ^ b >> 10;
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let mut v = h;
    for i in 0..64 {
        let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
        let ch = v[4] & v[5] ^ !v[4] & v[6];
        let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
        let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
        let mj = v[0] & v[1] ^ v[0] & v[2] ^ v[1] & v[2];
        v = [t1.wrapping_add(s0.wrapping_add(mj)), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
    }
    for i in 0..8 {
        h[i] = h[i].wrapping_add(v[i]);
        emit(h[i]);
    }
    check(
        h == [
            0xba7816bf, 0x8f01cfea, 0x414140de, 0x5dae2223, 0xb00361a3, 0x96177a9c, 0xb410ff61, 0xf20015ad,
        ],
        1,
    );
}

#[no_mangle]
extern "C" fn main() -> ! {
    #[cfg(sort)]
    sort_test();
    #[cfg(crc)]
    crc_test();
    #[cfg(fib)]
    fib_test();
    #[cfg(muldiv)]
    muldiv_test();
    #[cfg(sieve)]
    sieve_test();
    #[cfg(sha)]
    sha_test();
    let (n, ok) = counters();
    emit(n);
    check(ok == 1, 99);
    done(123456789)
}
