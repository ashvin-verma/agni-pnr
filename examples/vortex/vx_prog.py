"""Kernels and host tables for the Vortex SoC (vx_soc.v), assembled here
(the minimal RV32I encoder of examples/rom/pico_prog.py plus the CSR reads and
the two Vortex instructions a kernel needs; no toolchain).

Usage: vx_prog.py [--elf KERNELS.elf] [--out DIR]
  --elf   take the code from an ELF linked at the ROM base instead (rs/kernels.rs
          built by rustc: the same two kernels in Rust); tables, launches and
          expected results stay the ones below
  --out   where to write (default: next to this file)

Writes:
  vx_soc.hex      the 256-word ROM image (code, kernel arguments, tables)
  vx_soc.exp      the words the host reads back, in order (the expected
                  contents of the result buffer after each launch), computed
                  here from the kernels' arithmetic, independent of any RTL
  vx_soc_host.vh  the host sequencer's DCR writes per launch, the read-back
                  lengths and the checksum the on-die `pass` output compares

Memory map (byte addresses; the bus is word-addressed):
  0x8000_0000  ROM, 256 words: CTA entry stub at word 0, kernels, data
  0x9000_0000  RAM, 32 words (the register-file macro): the result buffer

The image follows Vortex's kernel ABI (sw/kernel/src/vx_start.S, KMU entry
model): the KMU starts every CTA at the image base, where a fixed
5-instruction window reads the kernel entry (CSR CTA_ENTRY) and the argument
pointer (CSR MSCRATCH), calls the kernel, then `wsync` and `tmc x0` retire the
warp. The scheduler re-enters a reused warp by rewinding the PC over exactly
these 20 bytes (VX_warp_sched_ctx.sv), so the window must keep that shape.

Launch 1, vecadd over a grid of 8 CTAs (tests/kernel/vecadd in miniature):
  c[i] = a[i] + b[i]            i = blockIdx.x; a, b in the ROM, c = RAM[0..7]
Launch 2, fold over a 4 x 2 grid (2-D block index, a data-dependent loop,
a taken/not-taken branch, loads of launch 1's results from the RAM):
  i = 4 * blockIdx.y + blockIdx.x; v = c[i]; m = c[7 - i]
  for j in 0..blockIdx.x: v = (v << 1) ^ (v >> 31) ^ t[j]
  d[i] = v - m if v >= m (unsigned) else (v ^ m) + 1     d = RAM[8..15]
"""
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "rom"))
from pico_prog import Asm, r, i  # noqa: E402

ROM_WORDS = 256
ROM_BASE = 0x80000000
RAM_BASE = 0x90000000
M32 = 0xFFFFFFFF

# registers
ZERO, RA = 0, 1
T0, T1, T2 = 5, 6, 7
S0, S1 = 8, 9
A0, A1, A2, A3, A4, A5, A6, A7 = 10, 11, 12, 13, 14, 15, 16, 17
S11 = 27
T3, T4, T5, T6 = 28, 29, 30, 31

# Vortex CSRs and DCRs (VX_types.toml at the pinned commit)
CSR_MSCRATCH = 0x340
CSR_CTA_BLOCK_ID_X = 0xCD6
CSR_CTA_BLOCK_ID_Y = 0xCD7
CSR_CTA_ENTRY = 0xCE1
DCR = dict(STARTUP_ADDR0=0x010, KERNEL_ENTRY0=0x012, STARTUP_ARG0=0x014,
           BLOCK_DIM_X=0x016, BLOCK_DIM_Y=0x017, BLOCK_DIM_Z=0x018,
           GRID_DIM_X=0x019, GRID_DIM_Y=0x01A, GRID_DIM_Z=0x01B,
           LMEM_SIZE=0x01C, BLOCK_SIZE=0x01D,
           WARP_STEP_X=0x01E, WARP_STEP_Y=0x01F, WARP_STEP_Z=0x020,
           CLUSTER_DIM_X=0x021, CLUSTER_DIM_Y=0x022, CLUSTER_DIM_Z=0x023)

N = 8                       # vector length = CTAs per launch
A = [0x00000003, 0x10000000, 0x7FFFFFFF, 0x000000FF, 0xDEADBEEF, 0x00010000, 0x12345678, 0xFFFFFFFF]
B = [0x00000004, 0xF0000001, 0x00000001, 0x0000FF01, 0x21524110, 0x0000FFFF, 0x87654321, 0x00000002]
T = [0x9E3779B9, 0x7F4A7C15, 0xF39CC060, 0x5CEDC834]

# ROM layout (word indices)
W_ARGS1, W_ARGS2, W_A, W_B, W_T = 96, 100, 104, 112, 120


def csrr(a, rd, csr):
    a.emit((csr << 20) | (2 << 12) | (rd << 7) | 0x73)


def program():
    a = Asm()
    # ---- CTA entry: the 5-instruction dispatch window (STARTUP_ADDR)
    a.label("_start")
    csrr(a, S11, CSR_CTA_ENTRY)
    csrr(a, A0, CSR_MSCRATCH)
    a.emit(i(0x67, RA, 0, S11, 0))          # jalr ra, s11
    a.emit(r(0x0B, 0, 7, 0, 0, 0))          # wsync
    a.emit(r(0x0B, 0, 0, 0, 0, 0))          # tmc x0
    assert a.here() == 20

    # ---- kernel 1: vecadd(args = {a, b, c})
    a.label("vecadd")
    a.lw(T1, A0, 0)
    a.lw(T2, A0, 4)
    a.lw(T3, A0, 8)
    csrr(a, T0, CSR_CTA_BLOCK_ID_X)
    a.slli(T0, T0, 2)
    a.add(T1, T1, T0)
    a.lw(T4, T1, 0)
    a.add(T2, T2, T0)
    a.lw(T5, T2, 0)
    a.add(T4, T4, T5)
    a.add(T3, T3, T0)
    a.sw(T4, T3, 0)
    a.emit(i(0x67, ZERO, 0, RA, 0))         # ret

    # ---- kernel 2: fold(args = {c, t, d})
    a.label("fold")
    a.lw(S0, A0, 0)
    a.lw(S1, A0, 4)
    a.lw(A1, A0, 8)
    csrr(a, T0, CSR_CTA_BLOCK_ID_X)
    csrr(a, T1, CSR_CTA_BLOCK_ID_Y)
    a.slli(T2, T1, 2)
    a.add(T2, T2, T0)                       # i = 4y + x
    a.slli(T3, T2, 2)
    a.add(T4, S0, T3)
    a.lw(A2, T4, 0)                         # v = c[i]
    a.addi(T5, ZERO, 7)
    a.sub(T5, T5, T2)
    a.slli(T5, T5, 2)
    a.add(T5, S0, T5)
    a.lw(A3, T5, 0)                         # m = c[7 - i]
    a.addi(T6, ZERO, 0)                     # j
    a.label("loop")
    a.slli(A4, T6, 2)
    a.add(A4, S1, A4)
    a.lw(A5, A4, 0)                         # t[j]
    a.slli(A6, A2, 1)
    a.srli(A7, A2, 31)
    a.xor(A2, A6, A7)
    a.xor(A2, A2, A5)
    a.addi(T6, T6, 1)
    a.br(7, T0, T6, "loop")                 # bgeu x, j: x + 1 iterations
    a.bltu(A2, A3, "less")
    a.sub(A2, A2, A3)
    a.jal(ZERO, "store")
    a.label("less")
    a.xor(A2, A2, A3)
    a.addi(A2, A2, 1)
    a.label("store")
    a.add(A1, A1, T3)
    a.sw(A2, A1, 0)
    a.emit(i(0x67, ZERO, 0, RA, 0))         # ret
    a.link()
    return a.code, a.labels


def from_elf(path):
    """Code words and symbol offsets of an RV32 ELF linked at ROM_BASE."""
    import struct
    b = open(path, "rb").read()
    assert b[:5] == b"\x7fELF\x01", "not a 32-bit ELF"
    phoff, shoff = struct.unpack_from("<II", b, 28)
    phnum, shentsize, shnum = struct.unpack_from("<HHH", b, 44)
    code = []
    for k in range(phnum):
        t, off, va, _pa, fs, ms = struct.unpack_from("<6I", b, phoff + 32 * k)
        if t != 1 or ms == 0:
            continue
        assert fs == ms and va >= ROM_BASE and va % 4 == 0 and fs % 4 == 0, "code only: no data, no bss"
        w0 = (va - ROM_BASE) // 4
        code += [0] * (w0 + fs // 4 - len(code))
        code[w0:w0 + fs // 4] = struct.unpack_from("<%dI" % (fs // 4), b, off)
    sh = [struct.unpack_from("<10I", b, shoff + shentsize * k) for k in range(shnum)]
    labels = {}
    for h in sh:
        if h[1] != 2:                       # SHT_SYMTAB
            continue
        stroff = sh[h[6]][4]
        for o in range(h[4], h[4] + h[5], 16):
            name, value = struct.unpack_from("<II", b, o)
            end = b.index(b"\0", stroff + name)
            labels[b[stroff + name:end].decode()] = value - ROM_BASE
    # the image has no stack: no load, store or addi may use sp (x2)
    for n, w in enumerate(code):
        op, rd, rs1 = w & 0x7F, (w >> 7) & 31, (w >> 15) & 31
        assert not (op in (0x03, 0x23) and rs1 == 2) and not (op == 0x13 and rd == 2), \
            "word %d (%08x) uses the stack pointer" % (n, w)
    return code, labels


def image(code):
    assert len(code) <= W_ARGS1, len(code)
    img = code + [0] * (ROM_WORDS - len(code))
    img[W_ARGS1:W_ARGS1 + 3] = [ROM_BASE + 4 * W_A, ROM_BASE + 4 * W_B, RAM_BASE]
    img[W_ARGS2:W_ARGS2 + 3] = [RAM_BASE, ROM_BASE + 4 * W_T, RAM_BASE + 4 * N]
    img[W_A:W_A + N] = A
    img[W_B:W_B + N] = B
    img[W_T:W_T + len(T)] = T
    return img


def model():
    c = [(x + y) & M32 for x, y in zip(A, B)]
    d = []
    for y in range(2):
        for x in range(4):
            k = 4 * y + x
            v, m = c[k], c[7 - k]
            for j in range(x + 1):
                v = (((v << 1) & M32) ^ (v >> 31)) ^ T[j]
            d.append((v - m) & M32 if v >= m else ((v ^ m) + 1) & M32)
    return c, d


def launches(labels):
    """DCR writes (name, value) of each launch, in order."""
    k = lambda n: ROM_BASE + labels[n]  # noqa: E731
    l1 = [("STARTUP_ADDR0", k("_start")), ("KERNEL_ENTRY0", k("vecadd")),
          ("STARTUP_ARG0", ROM_BASE + 4 * W_ARGS1),
          ("GRID_DIM_X", N), ("GRID_DIM_Y", 1), ("GRID_DIM_Z", 1),
          ("BLOCK_DIM_X", 1), ("BLOCK_DIM_Y", 1), ("BLOCK_DIM_Z", 1),
          ("LMEM_SIZE", 0), ("BLOCK_SIZE", 1),
          ("WARP_STEP_X", 1), ("WARP_STEP_Y", 0), ("WARP_STEP_Z", 0),
          ("CLUSTER_DIM_X", 1), ("CLUSTER_DIM_Y", 1), ("CLUSTER_DIM_Z", 1)]
    l2 = [("KERNEL_ENTRY0", k("fold")), ("STARTUP_ARG0", ROM_BASE + 4 * W_ARGS2),
          ("GRID_DIM_X", 4), ("GRID_DIM_Y", 2)]
    return l1, l2


def main():
    args = sys.argv[1:]
    out = args[args.index("--out") + 1] if "--out" in args else HERE
    code, labels = from_elf(args[args.index("--elf") + 1]) if "--elf" in args else program()
    assert labels["_start"] == 0 and code[3:5] == [0x0000700B, 0x0000000B], "CTA entry window"
    img, ncode = image(code), len(code)
    c, d = model()
    exp = c + c + d                 # read-back after launch 1 (c), after launch 2 (c, d)
    l1, l2 = launches(labels)
    with open(os.path.join(out, "vx_soc.hex"), "w") as f:
        f.write("\n".join("%08x" % w for w in img) + "\n")
    with open(os.path.join(out, "vx_soc.exp"), "w") as f:
        f.write("\n".join("%08x" % v for v in exp) + "\n")
    tab = l1 + l2
    with open(os.path.join(out, "vx_soc_host.vh"), "w") as f:
        f.write("// generated by vx_prog.py: do not edit\n")
        f.write("localparam NDCR1 = %d;   // DCR writes of launch 1: entries 0 .. NDCR1 - 1\n" % len(l1))
        f.write("localparam NDCR = %d;    // launch 2: entries NDCR1 .. NDCR - 1\n" % len(tab))
        f.write("localparam NSCAN1 = %d;  // words read back after launch 1\n" % len(c))
        f.write("localparam NSCAN2 = %d;  // and after launch 2\n" % (len(c) + len(d)))
        f.write("localparam [31:0] CHECK = 32'h%08x;  // sum of every word read back\n" % (sum(exp) & M32))
        f.write("function [43:0] dcr_tab;  // {DCR address, value}\n  input [4:0] k;\n  case (k)\n")
        for n, (name, v) in enumerate(tab):
            f.write("    5'd%d: dcr_tab = {12'h%03x, 32'h%08x};  // %s\n" % (n, DCR[name], v & M32, name))
        f.write("    default: dcr_tab = 44'd0;\n  endcase\nendfunction\n")
    print("vx_soc.hex: %d code words, %d DCR writes, %d words read back, checksum %08x"
          % (ncode, len(tab), len(exp), sum(exp) & M32))


if __name__ == "__main__":
    main()
