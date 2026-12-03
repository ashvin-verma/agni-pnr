"""Program for the picorv32 + instruction ROM SoC (pico_soc.v), assembled
here (a minimal RV32I encoder; no toolchain needed). Writes pico_soc.hex
(256 words, the ROM image) and pico_soc.exp (the expected MMIO stores).

The program runs from the ROM and has no RAM: it reads a data table from
the ROM itself (lw), computes, and stores results to the MMIO output
register at 0x10000000. It ends by storing 123456789 (pass marker) and
spinning.
"""

ROM_WORDS = 256
MMIO = 0x10000000


def r(op, rd, f3, rs1, rs2, f7):
    return (f7 << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op


def i(op, rd, f3, rs1, imm):
    assert -2048 <= imm < 2048, imm
    return ((imm & 0xFFF) << 20) | (rs1 << 15) | (f3 << 12) | (rd << 7) | op


def s(f3, rs1, rs2, imm):
    imm &= 0xFFF
    return ((imm >> 5) << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) | ((imm & 31) << 7) | 0x23


def b(f3, rs1, rs2, off):
    assert off % 2 == 0 and -4096 <= off < 4096
    o = off & 0x1FFF
    return (((o >> 12) & 1) << 31) | (((o >> 5) & 63) << 25) | (rs2 << 20) | (rs1 << 15) | (f3 << 12) \
        | (((o >> 1) & 15) << 8) | (((o >> 11) & 1) << 7) | 0x63


def j(rd, off):
    o = off & 0x1FFFFF
    return (((o >> 20) & 1) << 31) | (((o >> 1) & 0x3FF) << 21) | (((o >> 11) & 1) << 20) \
        | (((o >> 12) & 0xFF) << 12) | (rd << 7) | 0x6F


def u(op, rd, imm):
    return (imm & 0xFFFFF000) | (rd << 7) | op


class Asm:
    def __init__(self):
        self.code = []
        self.labels = {}
        self.fix = []

    def here(self):
        return 4 * len(self.code)

    def label(self, n):
        self.labels[n] = self.here()

    def emit(self, w):
        self.code.append(w)

    # ---- instructions
    def addi(self, rd, rs1, imm): self.emit(i(0x13, rd, 0, rs1, imm))
    def andi(self, rd, rs1, imm): self.emit(i(0x13, rd, 7, rs1, imm))
    def slli(self, rd, rs1, sh): self.emit(i(0x13, rd, 1, rs1, sh))
    def srli(self, rd, rs1, sh): self.emit(i(0x13, rd, 5, rs1, sh))
    def add(self, rd, a, c): self.emit(r(0x33, rd, 0, a, c, 0))
    def sub(self, rd, a, c): self.emit(r(0x33, rd, 0, a, c, 0x20))
    def xor(self, rd, a, c): self.emit(r(0x33, rd, 4, a, c, 0))
    def sltu(self, rd, a, c): self.emit(r(0x33, rd, 3, a, c, 0))
    def lw(self, rd, rs1, imm): self.emit(i(0x03, rd, 2, rs1, imm))
    def lbu(self, rd, rs1, imm): self.emit(i(0x03, rd, 4, rs1, imm))
    def sw(self, rs2, rs1, imm): self.emit(s(2, rs1, rs2, imm))
    def lui(self, rd, imm): self.emit(u(0x37, rd, imm))

    def li(self, rd, v):
        v &= 0xFFFFFFFF
        lo = v & 0xFFF
        if lo >= 0x800:
            lo -= 0x1000
        hi = (v - lo) & 0xFFFFFFFF
        if hi:
            self.lui(rd, hi)
            if lo:
                self.addi(rd, rd, lo)
        else:
            self.addi(rd, 0, lo)

    def br(self, f3, a, c, lab):
        self.fix.append((len(self.code), "b", f3, a, c, lab))
        self.emit(0)

    def beq(self, a, c, lab): self.br(0, a, c, lab)
    def bne(self, a, c, lab): self.br(1, a, c, lab)
    def bltu(self, a, c, lab): self.br(6, a, c, lab)

    def jal(self, rd, lab):
        self.fix.append((len(self.code), "j", rd, lab))
        self.emit(0)

    def link(self):
        for f in self.fix:
            at = f[0]
            if f[1] == "b":
                _, _, f3, a, c, lab = f
                self.code[at] = b(f3, a, c, self.labels[lab] - 4 * at)
            else:
                _, _, rd, lab = f
                self.code[at] = j(rd, self.labels[lab] - 4 * at)


def program():
    a = Asm()
    T = 64  # data table at word 64 (byte 0x100)
    table = [0x01234567, 0x89ABCDEF, 0x0F1E2D3C, 0x4B5A6978, 7, 1000, 0xFFFFFFFF, 0x80000000]
    # x1 = MMIO, x2 = table pointer, x3 = end, x4 = sum, x5 = xor-mix
    a.li(1, MMIO)
    a.li(2, 4 * T)
    a.addi(3, 2, 4 * len(table))
    a.addi(4, 0, 0)
    a.addi(5, 0, 0)
    a.label("sum")
    a.lw(6, 2, 0)
    a.add(4, 4, 6)
    a.slli(7, 5, 3)
    a.srli(8, 5, 29)
    a.xor(5, 7, 8)
    a.xor(5, 5, 6)
    a.sw(4, 1, 0)       # running sum
    a.addi(2, 2, 4)
    a.bne(2, 3, "sum")
    a.sw(5, 1, 0)       # mixed value
    # byte loads from the table (lbu), summed
    a.li(2, 4 * T)
    a.addi(9, 0, 0)
    a.addi(10, 0, 0)
    a.label("bytes")
    a.lbu(6, 2, 0)
    a.add(9, 9, 6)
    a.addi(2, 2, 1)
    a.addi(10, 10, 1)
    a.addi(11, 0, 12)
    a.bne(10, 11, "bytes")
    a.sw(9, 1, 0)
    # Fibonacci: store F(1..20)
    a.addi(12, 0, 0)
    a.addi(13, 0, 1)
    a.addi(14, 0, 20)
    a.label("fib")
    a.add(15, 12, 13)
    a.addi(12, 13, 0)
    a.addi(13, 15, 0)
    a.sw(12, 1, 0)
    a.addi(14, 14, -1)
    a.bne(14, 0, "fib")
    # sltu / sub sanity
    a.sub(16, 12, 4)
    a.sltu(17, 4, 12)
    a.add(16, 16, 17)
    a.sw(16, 1, 0)
    # pass marker, then spin
    a.li(18, 123456789)
    a.sw(18, 1, 0)
    a.label("spin")
    a.jal(0, "spin")
    a.link()
    assert len(a.code) <= T, len(a.code)
    img = a.code + [0] * (T - len(a.code)) + table
    img += [0] * (ROM_WORDS - len(img))
    return img, table


def expected(table):
    m = 0xFFFFFFFF
    out = []
    s_, x = 0, 0
    for v in table:
        s_ = (s_ + v) & m
        x = (((x << 3) & m) ^ (x >> 29)) ^ v
        out.append(s_)
    out.append(x)
    raw = b"".join(v.to_bytes(4, "little") for v in table)
    out.append(sum(raw[:12]))
    f0, f1 = 0, 1
    for _ in range(20):
        f0, f1 = f1, (f0 + f1) & m
        out.append(f0)
    out.append(((f0 - s_) + (1 if s_ < f0 else 0)) & m)
    out.append(123456789)
    return out


# ---- pico_sa (picorv32 + 4x4 systolic MAC array, pico_sa.v / sa4.v)

SA_SETS = 16  # weight sets per row ROM (16 x 32)
SA_N = 4


def sa_weights():
    """W[k][i][j]: signed int8 weight of PE (i, j) in set k (deterministic)."""
    import random
    rng = random.Random(2026)
    w = [[[rng.randint(-128, 127) for _ in range(SA_N)] for _ in range(SA_N)] for _ in range(SA_SETS)]
    w[15] = [[127, -128, 1, -1], [-128, 127, -1, 1], [64, -64, 0, 127], [-1, 0, -128, 2]]  # corners
    return w


def sa_jobs():
    """(weight set, [activation vectors x[0..3]]) per job."""
    import random
    rng = random.Random(77)
    vec = lambda: [rng.randint(-128, 127) for _ in range(SA_N)]
    return [
        (0, [vec() for _ in range(4)]),
        (5, [vec() for _ in range(3)]),
        (15, [[-128, -128, -128, -128], [127, 127, 127, 127], [-128, 127, -1, 0], vec()]),
        (9, [vec() for _ in range(6)]),
    ]


def pack8(xs):
    return sum((x & 0xFF) << (8 * k) for k, x in enumerate(xs))


def program_sa():
    a = Asm()
    T = 64  # job table at word 64: per job [wsel, nvec, vec...]
    jobs = sa_jobs()
    table = []
    for k, vs in jobs:
        table += [k, len(vs)] + [pack8(v) for v in vs]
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
    a.lw(6, 2, 0)
    a.sw(6, 1, 0x14)    # ACT: inject one activation vector
    a.addi(2, 2, 4)
    a.addi(5, 5, -1)
    a.bne(5, 0, "vec")
    for _ in range(4):  # let the last vector drain (3 + 3 + 1 cycles)
        a.addi(0, 0, 0)
    for j in range(SA_N):
        a.lw(8, 1, 0x20 + 4 * j)
        a.sw(8, 1, 0)   # column j result
        a.add(7, 7, 8)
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
    assert len(img) <= ROM_WORDS
    img += [0] * (ROM_WORDS - len(img))
    return img


def expected_sa():
    """Expected OUT stores, from the matrix arithmetic alone (not the RTL):
    per job y[j] = sum over vectors v and rows i of x_v[i] * W[i][j]."""
    m = 0xFFFFFFFF
    w = sa_weights()
    out, ck = [], 0
    for k, vs in sa_jobs():
        for j in range(SA_N):
            y = sum(x[i] * w[k][i][j] for x in vs for i in range(SA_N))
            assert -(1 << 23) <= y < (1 << 23)
            out.append(y & m)
            ck = (ck + y) & m
    out.append(ck)
    out.append(123456789)
    return out


def write_sa():
    w = sa_weights()
    for i in range(SA_N):
        with open("sa_w%d.hex" % i, "w") as f:
            f.write("\n".join("%08x" % pack8(w[k][i]) for k in range(SA_SETS)) + "\n")
    img = program_sa()
    with open("pico_sa.hex", "w") as f:
        f.write("\n".join("%08x" % v for v in img) + "\n")
    exp = expected_sa()
    with open("pico_sa.exp", "w") as f:
        f.write("\n".join("%08x" % v for v in exp) + "\n")
    print("pico_sa.hex + sa_w0..3.hex: %d expected stores" % len(exp))


if __name__ == "__main__":
    import sys
    if sys.argv[1:] == ["sa"]:
        write_sa()
        sys.exit(0)
    img, table = program()
    with open("pico_soc.hex", "w") as f:
        f.write("\n".join("%08x" % w for w in img) + "\n")
    with open("pico_soc.exp", "w") as f:
        f.write("\n".join("%08x" % v for v in expected(table)) + "\n")
    print("pico_soc.hex: %d words, %d expected stores" % (len(img), len(expected(table))))
