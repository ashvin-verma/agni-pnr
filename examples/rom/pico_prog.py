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
    def and_(self, rd, a, c): self.emit(r(0x33, rd, 7, a, c, 0))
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


# ---- pico_soc1k (1024-word ROM: code and data spread over the whole ROM)

ROM1K_WORDS = 1024


def program_1k():
    """pico_soc's program, with its blocks spread over a 1024-word ROM (code
    at words 0, 300, 800 and 1010, jumping between them; the table at word
    960) plus a strided table walk (16 words at 512 + 16k) summed into one
    extra store before the pass marker."""
    a = Asm()
    T = 960
    table = [0x01234567, 0x89ABCDEF, 0x0F1E2D3C, 0x4B5A6978, 7, 1000, 0xFFFFFFFF, 0x80000000]
    t2 = [(0x9E3779B9 * (k + 1)) & 0xFFFFFFFF for k in range(16)]

    def org(word):
        assert len(a.code) <= word, (len(a.code), word)
        a.code += [0] * (word - len(a.code))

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
    a.sw(4, 1, 0)
    a.addi(2, 2, 4)
    a.bne(2, 3, "sum")
    a.sw(5, 1, 0)
    a.jal(0, "b")
    org(300)
    a.label("b")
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
    a.jal(0, "c")
    org(800)
    a.label("c")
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
    a.sub(16, 12, 4)
    a.sltu(17, 4, 12)
    a.add(16, 16, 17)
    a.sw(16, 1, 0)
    # strided walk: 16 words at 512 + 16k
    a.li(2, 4 * 512)
    a.addi(3, 0, 16)
    a.addi(19, 0, 0)
    a.label("walk")
    a.lw(6, 2, 0)
    a.xor(19, 19, 6)
    a.add(19, 19, 3)
    a.addi(2, 2, 64)
    a.addi(3, 3, -1)
    a.bne(3, 0, "walk")
    a.sw(19, 1, 0)
    a.jal(0, "d")
    org(1010)
    a.label("d")
    a.li(18, 123456789)
    a.sw(18, 1, 0)
    a.label("spin")
    a.jal(0, "spin")
    a.link()
    img = list(a.code)
    assert len(img) <= ROM1K_WORDS
    img += [0] * (ROM1K_WORDS - len(img))
    for k, v in enumerate(table):
        assert img[T + k] == 0
        img[T + k] = v
    for k, v in enumerate(t2):
        assert img[512 + 16 * k] == 0
        img[512 + 16 * k] = v
    m = 0xFFFFFFFF
    exp = expected(table)
    acc = 0
    for k, v in enumerate(t2):
        acc = ((acc ^ v) + (16 - k)) & m
    exp.insert(len(exp) - 1, acc)
    return img, exp


def write_1k():
    img, exp = program_1k()
    with open("pico_soc1k.hex", "w") as f:
        f.write("\n".join("%08x" % w for w in img) + "\n")
    with open("pico_soc1k.exp", "w") as f:
        f.write("\n".join("%08x" % v for v in exp) + "\n")
    print("pico_soc1k.hex: %d words, %d expected stores" % (len(img), len(exp)))


# ---- pico_disp (picorv32 + 64-word ROM + four-digit decimal display, pico_disp.v)

DISP_WORDS = 64


def program_disp():
    """A decimal counter kept in BCD in software: 0000, 0001, ... 9999, 0000, ...
    Every store shows a new value. x10 is the count (four BCD digits), x8 the
    constant 0xA0; x5 / x6 are scratch for the carries. The ones digit is
    unrolled (addi + sw, no branch): 8 cycles per update for eight updates in
    ten, 14 for the carry into the tens and 11 for the update after it (the
    jump back); 39 / 54 for a carry into the hundreds / thousands, 58 for the
    wrap; 9.16 on average (measured by pico_disp_tb.v). The first store (0000,
    from x0) is the first instruction, so the display leaves its reset pattern
    as soon as the core runs (10 cycles after resetn rises at the pad); no
    register is read before the program has written it."""
    a = Asm()
    a.sw(0, 0, 0)               # 0000
    a.addi(8, 0, 0xA0)
    a.addi(10, 0, 0)
    a.label("loop")
    for _ in range(9):
        a.addi(10, 10, 1)
        a.sw(10, 0, 0)
    a.addi(10, 10, 7)           # ..x9 -> ..(x+1)0
    a.andi(5, 10, 0xF0)
    a.beq(5, 8, "c100")
    a.label("show")
    a.sw(10, 0, 0)
    a.jal(0, "loop")
    a.label("c100")
    a.addi(10, 10, 0x60)        # .xA0 -> .(x+1)00
    a.li(6, 0xF00)
    a.and_(5, 10, 6)
    a.li(6, 0xA00)
    a.bne(5, 6, "show")
    a.addi(10, 10, 0x600)       # xA00 -> (x+1)000
    a.li(6, 0xF000)
    a.and_(5, 10, 6)
    a.li(6, 0xA000)
    a.bne(5, 6, "show")
    a.addi(10, 0, 0)            # 9999 -> 0000
    a.jal(0, "show")
    a.link()
    assert len(a.code) <= DISP_WORDS, len(a.code)
    return a.code + [0] * (DISP_WORDS - len(a.code)), len(a.code)


def expected_disp(n):
    """The displayed values, from the arithmetic: the count modulo 10000 as
    four BCD digits."""
    return [int("%04d" % (k % 10000), 16) for k in range(n)]


def write_disp():
    img, used = program_disp()
    exp = expected_disp(10100)  # past the wrap at 9999
    with open("pico_disp.hex", "w", newline="\n") as f:
        f.write("\n".join("%08x" % w for w in img) + "\n")
    with open("pico_disp.exp", "w", newline="\n") as f:
        f.write("\n".join("%04x" % v for v in exp) + "\n")
    print("pico_disp.hex: %d words (%d used), %d expected display values" % (len(img), used, len(exp)))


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
    for _ in range(4):  # let the last vector drain (5 + 3 cycles; each instruction takes several)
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


# ---- pico_dma (picorv32 + DMA-fed N x N systolic array, pico_dma.v / sa_dma.v)

DMA_DEPTH = 32  # rows per buffer (AW = 5)
DMA_QD = 2      # descriptor queue depth
DMA_V = 32      # activation vectors the CPU writes (fills the buffer)


def dma_weights(n):
    """W[k][i][j]: signed int8 weight of PE (i, j) in set k (deterministic)."""
    import random
    rng = random.Random(4000 + n)
    w = [[[rng.randint(-128, 127) for _ in range(n)] for _ in range(n)] for _ in range(SA_SETS)]
    # set 15: the int8 corners
    w[15] = [[(127, -128, 1, -1, 0, 64, -64, 2)[(i + 3 * j) % 8] for j in range(n)] for i in range(n)]
    w[15][0] = [-128] * n
    return w


def dma_acts(n):
    import random
    rng = random.Random(9000 + n)
    v = [[rng.randint(-128, 127) for _ in range(n)] for _ in range(DMA_V)]
    v[3] = [-128] * n
    v[4] = [127] * n
    v[6] = [-128 if i % 2 else 127 for i in range(n)]
    return v


def dma_descs():
    """(src, len, sstride, dst, dstride, wsel, acc). Strides and addresses mod DEPTH."""
    return [
        (0, 16, 1, 0, 1, 3, 0),     # long stream
        (16, 8, 1, 16, 1, 3, 0),    # same weights: follows back to back
        (0, 4, 3, 24, 1, 15, 0),    # weight switch (corners), stride 3
        (1, 4, 3, 24, 1, 9, 1),     # accumulate onto rows 24..27 (K tiling)
        (5, 1, 1, 28, 1, 9, 0),
        (6, 5, 1, 28, 0, 9, 1),     # reduction: 5 vectors summed into row 28
        (2, 5, 255, 29, 1, 3, 0),   # stride -1 from row 2 (wraps), dst wraps 29..1
    ]


def dma_weights_t(n, ternary):
    """int8 sets (dma_weights) or ternary sets in {-1, 0, +1} (tsa_prog.tsa_weights)."""
    if ternary:
        from tsa_prog import tsa_weights
        return tsa_weights(n)
    return dma_weights(n)


def dma_model(n, ternary=0):
    """Result RAMs after the DMA run, from the matrix arithmetic alone."""
    m = 0xFFFFFFFF
    w, x = dma_weights_t(n, ternary), dma_acts(n)
    res = [[None] * DMA_DEPTH for _ in range(n)]
    for src, ln, ss, dst, ds, k, acc in dma_descs():
        for v in range(ln):
            a, d = (src + v * ss) % DMA_DEPTH, (dst + v * ds) % DMA_DEPTH
            for j in range(n):
                y = sum(x[a][i] * w[k][i][j] for i in range(n))
                res[j][d] = ((res[j][d] if acc else 0) + y) & m
    return res


def pack_words(xs):
    """int8 lanes -> 32-bit words, 4 lanes per word, lane 0 in the low byte."""
    return [pack8(xs[b:b + 4]) for b in range(0, len(xs), 4)]


def program_dma(n):
    a = Asm()
    nb = n // 4
    T = 96  # data at word 96: activations (DMA_V * nb words), then descriptors
    acts = sum((pack_words(v) for v in dma_acts(n)), [])
    descs = dma_descs()
    dtab = []
    for src, ln, ss, dst, ds, k, acc in descs:
        dtab += [(dst << 24) | ((ss & 255) << 16) | (ln << 8) | src, (acc << 16) | (k << 8) | (ds & 255)]
    a.li(1, MMIO)
    a.li(20, MMIO + 0x1000)
    a.li(22, MMIO + 0x2000)
    # fill the activation buffer from the table
    a.li(2, 4 * T)
    a.addi(3, 0, len(acts))
    a.addi(4, 20, 0)
    a.label("fill")
    a.lw(6, 2, 0)
    a.sw(6, 4, 0)
    a.addi(2, 2, 4)
    a.addi(4, 4, 4)
    a.addi(3, 3, -1)
    a.bne(3, 0, "fill")
    for b in range(nb):         # read back row 5 (CPU port of the buffer)
        a.lw(8, 20, 4 * (5 * nb + b))
        a.sw(8, 1, 0)
    a.lw(8, 1, 0x4C)            # CAPS
    a.sw(8, 1, 0)
    # push the descriptors (wait while the queue is full)
    a.li(2, 4 * (T + len(acts)))
    a.addi(3, 0, len(descs))
    a.addi(9, 0, DMA_QD)
    a.label("desc")
    a.lw(6, 2, 0)
    a.lw(7, 2, 4)
    a.label("full")
    a.lw(8, 1, 0x48)
    a.srli(8, 8, 8)
    a.andi(8, 8, 0xFF)
    a.beq(8, 9, "full")
    a.sw(6, 1, 0x40)
    a.sw(7, 1, 0x44)
    a.addi(2, 2, 8)
    a.addi(3, 3, -1)
    a.addi(10, 3, DMA_QD - len(descs))
    a.bne(10, 0, "nogo")  # queue full for the first time: start the engine
    a.addi(10, 0, 1)
    a.sw(10, 1, 0x50)
    a.label("nogo")
    a.bne(3, 0, "desc")
    # wait until every descriptor is done
    a.addi(9, 0, len(descs))
    a.label("poll")
    a.lw(8, 1, 0x48)
    a.andi(8, 8, 0xFF)
    a.bne(8, 9, "poll")
    # read every result row, column by column, and store it
    a.addi(7, 0, 0)
    a.addi(12, 22, 0)
    a.addi(11, 0, DMA_DEPTH)
    a.label("row")
    for j in range(n):
        a.lw(8, 12, 4 * DMA_DEPTH * j)
        a.sw(8, 1, 0)
        a.add(7, 7, 8)
    a.addi(12, 12, 4)
    a.addi(11, 11, -1)
    a.bne(11, 0, "row")
    a.sw(7, 1, 0)       # checksum
    a.li(18, 123456789)
    a.sw(18, 1, 0)
    a.label("spin")
    a.jal(0, "spin")
    a.link()
    assert len(a.code) <= T, len(a.code)
    img = a.code + [0] * (T - len(a.code)) + acts + dtab
    assert len(img) <= ROM_WORDS, len(img)
    img += [0] * (ROM_WORDS - len(img))
    return img


def expected_dma(n, ternary=0):
    m = 0xFFFFFFFF
    nb = n // 4
    out = pack_words(dma_acts(n)[5])
    out.append((n << 24) | (ternary << 23) | (8 << 16) | (5 << 8) | DMA_QD)
    res = dma_model(n, ternary)
    ck = 0
    for r in range(DMA_DEPTH):
        for j in range(n):
            assert res[j][r] is not None, (j, r)
            out.append(res[j][r])
            ck = (ck + res[j][r]) & m
    out.append(ck)
    out.append(123456789)
    return out


def write_dma(n, ternary=0):
    """int8 (pico_dmaN, dmaN_wNN.hex: 8 bits per weight) or ternary (pico_tdmaN,
    tdmaN_wNN.hex: 2 bits per weight, bit 0 nonzero, bit 1 negative)."""
    assert n % 4 == 0 and 4 <= n <= 8
    name = ("pico_tdma%d" if ternary else "pico_dma%d") % n
    pfx = ("tdma%d" if ternary else "dma%d") % n
    w = dma_weights_t(n, ternary)
    enc = (lambda v: {0: 0, 1: 1, -1: 3}[v]) if ternary else (lambda v: v & 0xFF)
    wb = 2 if ternary else 8
    for i in range(n):
        with open("%s_w%02d.hex" % (pfx, i), "w", newline="\n") as f:
            f.write("\n".join("%0*x" % ((wb * n + 3) // 4, sum(enc(w[k][i][j]) << (wb * j) for j in range(n)))
                              for k in range(SA_SETS)) + "\n")
    img = program_dma(n)
    with open(name + ".hex", "w", newline="\n") as f:
        f.write("\n".join("%08x" % v for v in img) + "\n")
    exp = expected_dma(n, ternary)
    with open(name + ".exp", "w", newline="\n") as f:
        f.write("\n".join("%08x" % v for v in exp) + "\n")
    print("%s.hex + %s_w00..%02d.hex: %d expected stores" % (name, pfx, n - 1, len(exp)))


# ---- sa4 unit test (sa4.v alone, cycle by cycle): every column's sum must
# arrive in one step. pico_sa's MMIO test accumulates whole jobs, so a row
# whose product lands a cycle early or late still gives the right job sums;
# this stimulus clears the accumulators while products are in flight.

SA4_LAT = 5  # vector injected (act_we) at edge s: column j's sum enters acc at edge s + SA4_LAT + j


def sa4_unit_stim():
    """Per cycle (wsel_we, wsel, act_we, x[0..3], clr). Weight switches only
    when nothing is in flight (the PEs load at edge wsel + 2)."""
    import random
    rng = random.Random(4)
    vec = lambda: [rng.randint(-128, 127) for _ in range(SA_N)]
    idle = lambda n: [(0, 0, 0, [0] * SA_N, 0)] * n
    st = []
    for k in (3, 15, 7):
        st += [(1, k, 0, [0] * SA_N, 0)] + idle(3)
        st += [(0, 0, 0, [0] * SA_N, 1)]                 # clear
        st += [(0, 0, 1, vec(), 0)]                      # one vector alone
        st += idle(12)
        for d in range(SA4_LAT - 1, SA4_LAT + SA_N + 1):  # clear d cycles after a vector
            st += [(0, 0, 1, vec(), 0)] + idle(d - 1) + [(0, 0, 0, [0] * SA_N, 1)] + idle(12)
        st += [(0, 0, 1, vec(), 0) for _ in range(5)]      # back to back
        st += idle(2) + [(0, 0, 1, vec(), 1)] + idle(1) + [(0, 0, 0, [0] * SA_N, 1)] + idle(12)
    return st


def sa4_unit_expected(st):
    """acc0..3 after every edge, from the matrix arithmetic and SA4_LAT."""
    w = sa_weights()
    n = len(st)
    arrive = [[0] * SA_N for _ in range(n + SA4_LAT + SA_N + 1)]
    k = 0
    for e, (wwe, ws, awe, x, clr) in enumerate(st):
        if awe:
            for j in range(SA_N):
                arrive[e + SA4_LAT + j][j] += sum(x[i] * w[k][i][j] for i in range(SA_N))
        if wwe:
            k = ws
    acc, out = [0] * SA_N, []
    for e, (wwe, ws, awe, x, clr) in enumerate(st):
        acc = [0] * SA_N if clr else [(acc[j] + arrive[e][j]) for j in range(SA_N)]
        out.append(list(acc))
    return out


def write_sa4_unit():
    st = sa4_unit_stim()
    nl = chr(10)
    with open("sa4_unit.stim", "w", newline=nl) as f:
        for wwe, ws, awe, x, clr in st:
            f.write("%x %x %x %08x %x" % (wwe, ws, awe, pack8(x), clr) + nl)
    with open("sa4_unit.exp", "w", newline=nl) as f:
        for a in sa4_unit_expected(st):
            f.write(" ".join("%06x" % (v & 0xFFFFFF) for v in a) + nl)
    print("sa4_unit.stim / .exp: %d cycles" % len(st))


if __name__ == "__main__":
    import sys
    if sys.argv[1:2] in (["dma"], ["tdma"]):
        write_dma(int(sys.argv[2]) if len(sys.argv) > 2 else 4, int(sys.argv[1] == "tdma"))
        sys.exit(0)
    if sys.argv[1:] == ["sa"]:
        write_sa()
        write_sa4_unit()
        sys.exit(0)
    if sys.argv[1:] == ["1k"]:
        write_1k()
        sys.exit(0)
    if sys.argv[1:] == ["disp"]:
        write_disp()
        sys.exit(0)
    img, table = program()
    with open("pico_soc.hex", "w") as f:
        f.write("\n".join("%08x" % w for w in img) + "\n")
    with open("pico_soc.exp", "w") as f:
        f.write("\n".join("%08x" % v for v in expected(table)) + "\n")
    print("pico_soc.hex: %d words, %d expected stores" % (len(img), len(expected(table))))
