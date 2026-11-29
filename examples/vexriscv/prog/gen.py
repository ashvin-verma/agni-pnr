"""Machine-mode test program for VexRiscv (RV32I + CsrPluginConfig.small).

Writes trap.hex ($readmemh word image, base 0) and trap.exp (the expected
sequence of stores to RESULT, one hex word per line). The expected values
come from the RISC-V privileged spec plus the generator config of the core
(see PROVENANCE.md), not from running the RTL.

Memory map (shared by tb.v and src/sim/wishbone_harness.rs):
  0x00000000  RAM, 1024 words, reset vector 0
  0x10000000  RESULT  every store is logged (the .exp sequence)
  0x20000000  TOHOST  123456789 = pass, anything else = fail code
  0x30000000  TIMER   store N>0: timerInterrupt rises N cycles later and
                      stays high; store 0: low
  0x30000004  EXTIRQ  store v: externalInterruptArray = v (level)
Usage: python gen.py OUTDIR
"""
import os
import sys

RESULT, TOHOST, TIMER = 0x10000000, 0x20000000, 0x30000000
PASS = 123456789
R = {f"x{i}": i for i in range(32)}
R.update(zero=0, ra=1, sp=2, gp=3, tp=4, t0=5, t1=6, t2=7, s0=8, s1=9,
         a0=10, a1=11, a2=12, a3=13, a4=14, a5=15, s2=18, s3=19, s4=20,
         s5=21, t3=28, t4=29, t5=30, t6=31)
CSR = dict(mstatus=0x300, mie=0x304, mtvec=0x305, mepc=0x341, mcause=0x342,
           mtval=0x343, mip=0x344, mintmask=0xBC0, mintpend=0xFC0)


class Asm:
    def __init__(self):
        self.items = []  # (kind, payload)
        self.labels = {}

    def label(self, n):
        self.labels[n] = 4 * len(self.items)

    def here(self):
        return 4 * len(self.items)

    def emit(self, f):  # f(pc, labels) -> word
        self.items.append(f)

    def word(self, w):
        self.emit(lambda pc, L: w)

    def assemble(self):
        return [f(4 * i, self.labels) for i, f in enumerate(self.items)]


def r(x):
    return R[x]


def enc_i(op, f3, rd, rs1, imm):
    assert -2048 <= imm < 2048, imm
    return ((imm & 0xFFF) << 20) | (r(rs1) << 15) | (f3 << 12) | (r(rd) << 7) | op


def enc_s(op, f3, rs1, rs2, imm):
    assert -2048 <= imm < 2048
    imm &= 0xFFF
    return ((imm >> 5) << 25) | (r(rs2) << 20) | (r(rs1) << 15) | (f3 << 12) | ((imm & 31) << 7) | op


def enc_b(f3, rs1, rs2, off):
    assert -4096 <= off < 4096 and off % 2 == 0
    o = off & 0x1FFF
    return (((o >> 12) & 1) << 31) | (((o >> 5) & 63) << 25) | (r(rs2) << 20) | (r(rs1) << 15) | \
        (f3 << 12) | (((o >> 1) & 15) << 8) | (((o >> 11) & 1) << 7) | 0x63


def enc_j(rd, off):
    o = off & 0x1FFFFF
    return (((o >> 20) & 1) << 31) | (((o >> 1) & 0x3FF) << 21) | (((o >> 11) & 1) << 20) | \
        (((o >> 12) & 0xFF) << 12) | (r(rd) << 7) | 0x6F


a = Asm()


def li(rd, v):
    v &= 0xFFFFFFFF
    lo = v & 0xFFF
    if lo >= 0x800:
        lo -= 0x1000
    hi = ((v - lo) >> 12) & 0xFFFFF
    if hi:
        a.word((hi << 12) | (r(rd) << 7) | 0x37)  # lui
        if lo:
            a.word(enc_i(0x13, 0, rd, rd, lo))
    else:
        a.word(enc_i(0x13, 0, rd, "zero", lo))


def addi(rd, rs, i): a.word(enc_i(0x13, 0, rd, rs, i))
def sw(rs2, off, rs1): a.word(enc_s(0x23, 2, rs1, rs2, off))
def sb(rs2, off, rs1): a.word(enc_s(0x23, 0, rs1, rs2, off))
def lw(rd, off, rs1): a.word(enc_i(0x03, 2, rd, rs1, off))
def lb(rd, off, rs1): a.word(enc_i(0x03, 0, rd, rs1, off))
def lbu(rd, off, rs1): a.word(enc_i(0x03, 4, rd, rs1, off))
def lh(rd, off, rs1): a.word(enc_i(0x03, 1, rd, rs1, off))
def csrrw(rd, c, rs): a.word((CSR[c] << 20) | (r(rs) << 15) | (1 << 12) | (r(rd) << 7) | 0x73)
def csrrs(rd, c, rs): a.word((CSR[c] << 20) | (r(rs) << 15) | (2 << 12) | (r(rd) << 7) | 0x73)
def csrrc(rd, c, rs): a.word((CSR[c] << 20) | (r(rs) << 15) | (3 << 12) | (r(rd) << 7) | 0x73)
def csrw(c, rs): csrrw("zero", c, rs)
def csrr(rd, c): csrrs(rd, c, "zero")
def csrs(c, rs): csrrs("zero", c, rs)
def csrc(c, rs): csrrc("zero", c, rs)


def br(f3, rs1, rs2, lab):
    a.emit(lambda pc, L: enc_b(f3, rs1, rs2, L[lab] - pc))


def beq(x, y, l): br(0, x, y, l)
def bne(x, y, l): br(1, x, y, l)
def blt(x, y, l): br(4, x, y, l)


def j(lab):
    a.emit(lambda pc, L: enc_j("zero", L[lab] - pc))


def la(rd, lab):
    a.emit(lambda pc, L: enc_i(0x13, 0, rd, "zero", L[lab]))


exp = []  # expected RESULT stores; ("label", n) = address of label + n


def log(rs, value):
    sw(rs, 0, "s1")
    exp.append(value)




# ---------------------------------------------------------------- main
a.label("_start")
la("t0", "handler")
csrw("mtvec", "t0")
li("s1", RESULT)
li("s2", TIMER)
li("s0", 0)          # trap counter (handler increments)
li("s3", 0)          # timer-irq flag
li("s4", 0)          # ext-irq flag
# 1. ecall -> handler -> mret (handler logs mcause, mepc)
a.label("t_ecall")
a.word(0x00000073)
exp += [11, ("t_ecall", 0)]
log("s0", 1)
# 2. illegal instruction (all-zero word)
a.label("t_ill")
a.word(0x00000000)
exp += [2, ("t_ill", 0)]
log("s0", 2)
# 3. ebreak: CsrPluginConfig.small has ebreakGen=false, so EBREAK is not
#    decoded and raises illegal instruction (cause 2), not breakpoint (3)
a.label("t_ebreak")
a.word(0x00100073)
exp += [2, ("t_ebreak", 0)]
log("s0", 3)
# 4. loads/stores with byte enables
li("t0", 0x12345678)
li("t1", 0x800)
sw("t0", 0, "t1")
li("t0", 0xAB)
sb("t0", 1, "t1")
lw("t2", 0, "t1")
log("t2", 0x1234AB78)
lb("t2", 1, "t1")
log("t2", 0xFFFFFFAB)
lbu("t2", 1, "t1")
log("t2", 0xAB)
lh("t2", 2, "t1")
log("t2", 0x1234)
# 5. misaligned load -> cause 4
a.label("t_mis")
lw("t2", 2, "t1")
exp += [4, ("t_mis", 0)]
log("s0", 4)
# 6. timer interrupt: MTIE, MIE, arm the timer 20 cycles out, spin
li("t0", 0x80)
csrs("mie", "t0")
li("t0", 8)
csrs("mstatus", "t0")
li("t0", 20)
sw("t0", 0, "s2")
li("t1", 0)
li("t2", 2000)
a.label("wait_t")
bne("s3", "zero", "got_t")
addi("t1", "t1", 1)
bne("t1", "t2", "wait_t")
li("a0", 0x10)
j("fail")
a.label("got_t")
exp += [0x80000007, 0x1880]   # mcause, mstatus in handler (MPP=3, MPIE=1, MIE=0)
log("s0", 5)
csrr("t0", "mstatus")          # after mret: MIE restored
a.word(enc_i(0x13, 7, "t0", "t0", 8))  # andi t0,t0,8
log("t0", 8)
# 7. external interrupt through the LiteX interrupt array (mask CSR 0xBC0)
li("t0", 1)
csrw("mintmask", "t0")
li("t0", 0x800)
csrs("mie", "t0")
li("t0", 1)
sw("t0", 4, "s2")              # EXTIRQ = 1
li("t1", 0)
a.label("wait_e")
bne("s4", "zero", "got_e")
addi("t1", "t1", 1)
bne("t1", "t2", "wait_e")
li("a0", 0x11)
j("fail")
a.label("got_e")
exp += [0x8000000B, 0x1880, 1]  # mcause, mstatus, pending CSR 0xFC0
log("s0", 6)
# done
li("t0", PASS)
li("t1", TOHOST)
sw("t0", 0, "t1")
a.label("halt")
j("halt")

a.label("fail")
li("t1", TOHOST)
sw("a0", 0, "t1")
a.label("fail_loop")
j("fail_loop")

# ---------------------------------------------------------------- handler
a.label("handler")
csrr("t3", "mcause")
sw("t3", 0, "s1")
addi("s0", "s0", 1)
blt("t3", "zero", "irq")
csrr("t4", "mepc")
sw("t4", 0, "s1")
addi("t4", "t4", 4)
csrw("mepc", "t4")
a.word(0x30200073)  # mret
a.label("irq")
csrr("t4", "mstatus")
sw("t4", 0, "s1")
li("t5", 0x80000007)
bne("t3", "t5", "ext")
sw("zero", 0, "s2")            # timer low
li("t5", 0x80)
csrc("mie", "t5")              # and masked, so no re-entry
li("s3", 1)
a.word(0x30200073)
a.label("ext")
li("t5", 0x8000000B)
beq("t3", "t5", "ext_ok")
li("a0", 0x12)
j("fail")
a.label("ext_ok")
csrr("t4", "mintpend")
sw("t4", 0, "s1")
sw("zero", 4, "s2")            # EXTIRQ = 0
csrw("mintmask", "zero")
li("s4", 1)
a.word(0x30200073)

words = a.assemble()
out = sys.argv[1] if len(sys.argv) > 1 else "."
os.makedirs(out, exist_ok=True)
with open(os.path.join(out, "trap.hex"), "w", newline="\n") as f:
    for w in words:
        f.write("%08x\n" % w)
with open(os.path.join(out, "trap.exp"), "w", newline="\n") as f:
    for e in exp:
        if isinstance(e, tuple):
            e = a.labels[e[0]] + e[1]
        f.write("%08x\n" % e)
print("%d words, %d expected results" % (len(words), len(exp)))
