"""Program, weights and expected results for pico_tsa4 / pico_tsa8 (picorv32 +
an N x N ternary systolic array, pico_tsa.v / tsa.v; docs/ternary_sa.md).

Usage: python tsa_prog.py N   (N = 4 or 8; run from examples/rom)
Writes pico_tsaN.hex (256-word instruction ROM), tsaN_w00..tsaN_w<N-1>.hex
(one 16 x 2N weight ROM per array row) and pico_tsaN.exp (the expected MMIO
stores). The expected stores come from the ternary matrix arithmetic below
(y = x W over integers), not from the RTL.

Weights are ternary {-1, 0, +1}, 2 bits each (bit 0 nonzero, bit 1 negative,
as examples/weights tnr): sets 0..12 are TWN-ternarised Gaussian rows
(delta = 0.7 mean|w| per row, ~40% zeros), set 13 a checkerboard, set 14 all
+1, set 15 all -1. Activations are signed int8, with the -128 / 127 corners.
"""
import random
import sys

from pico_prog import Asm, MMIO, ROM_WORDS, pack8

SETS = 16
ENC = {0: 0b00, 1: 0b01, -1: 0b11}


def tsa_weights(n):
    """W[k][i][j] in {-1, 0, 1}: weight of PE (i, j) in set k (deterministic)."""
    rng = random.Random(3000 + n)
    w = []
    for _ in range(13):
        rows = []
        for _ in range(n):
            g = [rng.gauss(0.0, 1.0) for _ in range(n)]
            delta = 0.7 * sum(abs(v) for v in g) / n
            rows.append([0 if abs(v) <= delta else (1 if v > 0 else -1) for v in g])
        w.append(rows)
    w.append([[1 if (i + j) % 2 == 0 else -1 for j in range(n)] for i in range(n)])  # 13 checkerboard
    w.append([[1] * n for _ in range(n)])    # 14 all +1
    w.append([[-1] * n for _ in range(n)])   # 15 all -1
    return w


def tsa_jobs(n):
    """(weight set, [activation vectors x[0..n-1]]) per job."""
    rng = random.Random(88 + n)
    vec = lambda: [rng.randint(-128, 127) for _ in range(n)]
    alt = [-128 if i % 2 == 0 else 127 for i in range(n)]
    return [
        (0, [vec() for _ in range(4)]),
        (5, [vec() for _ in range(3)]),
        (15, [[-128] * n, [127] * n, alt, vec()]),      # all -1: column sum +128 n per -128 vector
        (14, [[-128] * n, [-128] * n, [-128] * n, vec()]),
        (13, [alt, vec()]),
        (9, [vec() for _ in range(6)]),
    ]


def model(n):
    """Expected OUT stores: per job y[j] = sum over vectors v and rows i of x_v[i] * W[i][j]."""
    m = 0xFFFFFFFF
    w = tsa_weights(n)
    out, ck = [], 0
    for k, vs in tsa_jobs(n):
        for j in range(n):
            y = sum(x[i] * w[k][i][j] for x in vs for i in range(n))
            assert -(1 << 23) <= y < (1 << 23)
            out.append(y & m)
            ck = (ck + y) & m
    out.append(ck)
    out.append(123456789)
    return out


def program(n):
    nb = n // 4  # activation words per vector
    a = Asm()
    T = 96  # job table at word 96: per job [wsel, nvec, vec words (word 0 first)...]
    jobs = tsa_jobs(n)
    table = []
    for k, vs in jobs:
        table += [k, len(vs)]
        for v in vs:
            table += [pack8(v[4 * b:4 * b + 4]) for b in range(nb)]
    # x1 = MMIO, x2 = table pointer, x3 = jobs left, x7 = checksum
    a.li(1, MMIO)
    a.li(2, 4 * T)
    a.addi(3, 0, len(jobs))
    a.addi(7, 0, 0)
    a.label("job")
    a.lw(4, 2, 0)
    a.sw(4, 1, 0x10)    # WSEL: weights load into the PEs
    a.sw(0, 1, 0x18)    # CLR
    a.lw(5, 2, 4)       # vectors in this job
    a.addi(2, 2, 8)
    a.label("vec")
    for b in range(1, nb):
        a.lw(6, 2, 4 * b)
        a.sw(6, 1, 0x80 + 4 * b)   # stage activation word b
    a.lw(6, 2, 0)
    a.sw(6, 1, 0x14)    # ACT: inject one activation vector
    a.addi(2, 2, 4 * nb)
    a.addi(5, 5, -1)
    a.bne(5, 0, "vec")
    for _ in range(n):  # let the last vector drain (column N-1 after 2N cycles, + accumulator)
        a.addi(0, 0, 0)
    a.addi(9, 1, 0x20)  # x9 = &ACC0, x10 = columns left
    a.addi(10, 0, n)
    a.label("col")
    a.lw(8, 9, 0)
    a.sw(8, 1, 0)       # column j result
    a.add(7, 7, 8)
    a.addi(9, 9, 4)
    a.addi(10, 10, -1)
    a.bne(10, 0, "col")
    a.addi(3, 3, -1)
    a.bne(3, 0, "job")
    a.sw(7, 1, 0)       # checksum
    a.li(18, 123456789)
    a.sw(18, 1, 0)
    a.label("spin")
    a.jal(0, "spin")
    a.link()
    assert len(a.code) <= T, len(a.code)
    img = a.code + [0] * (T - len(a.code)) + table
    assert len(img) <= ROM_WORDS, len(img)
    img += [0] * (ROM_WORDS - len(img))
    return img


def write(n):
    w = tsa_weights(n)
    digits = (2 * n + 3) // 4
    for i in range(n):
        with open("tsa%d_w%02d.hex" % (n, i), "w", newline="\n") as f:
            f.write("\n".join("%0*x" % (digits, sum(ENC[w[k][i][j]] << (2 * j) for j in range(n)))
                              for k in range(SETS)) + "\n")
    with open("pico_tsa%d.hex" % n, "w", newline="\n") as f:
        f.write("\n".join("%08x" % v for v in program(n)) + "\n")
    exp = model(n)
    with open("pico_tsa%d.exp" % n, "w", newline="\n") as f:
        f.write("\n".join("%08x" % v for v in exp) + "\n")
    zeros = sum(v == 0 for k in range(13) for r in w[k] for v in r) / (13 * n * n)
    print("pico_tsa%d.hex + tsa%d_w00..%02d.hex: %d expected stores, %.0f%% zero weights in sets 0-12"
          % (n, n, n - 1, len(exp), 100 * zeros))


if __name__ == "__main__":
    write(int(sys.argv[1]))
