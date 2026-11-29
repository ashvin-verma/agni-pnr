"""Directed, trap and random RV32I programs (assembler text), by name.
Every result is stored; the ISS supplies the expected store sequence."""
import random

CORNER = [0, 1, 0xFFFFFFFF, 0x7FFFFFFF, 0x80000000, 0x55555555, 0xAAAAAAAA, 0x00010000,
          0xFFFF8000, 0x12345678]
IMM = [0, 1, -1, 2047, -2048, 0x555, -0x556, 0x2A]
RR = ["add", "sub", "slt", "sltu", "xor", "or", "and"]
RI = ["addi", "slti", "sltiu", "xori", "ori", "andi"]
DATA = 0x8000

HEAD = """.section .text.start
.global _start
_start:
"""
PASS = """
 lui a0,0x20000
 li a1,123456789
 sw a1,0(a0)
99: j 99b
"""


def li(r, v):
    return " li %s,0x%x\n" % (r, v & 0xFFFFFFFF)


def prog(body, tail=PASS):
    return HEAD + " lui x31,0x8\n" + body + tail


def zero_regs(but=()):
    return "".join(" li x%d,0\n" % i for i in range(1, 32) if i not in but)


def directed():
    P = {}
    rnd = random.Random(7)
    extra = [(rnd.getrandbits(32), rnd.getrandbits(32)) for _ in range(6)]
    pairs = [(a, b) for a in CORNER[:5] for b in CORNER[:5]]
    pairs += [(0x55555555, 0xAAAAAAAA), (0xAAAAAAAA, 0xAAAAAAAA), (0x55555555, 0x55555555),
              (0xFFFF8000, 0x8000), (0x12345678, 0x87654321)] + extra
    for op in RR:
        s = ""
        for a, b in pairs:
            s += li("x5", a) + li("x6", b) + " %s x7,x5,x6\n sw x7,0(x31)\n" % op
        s += li("x5", 0xDEADBEEF) + " %s x5,x5,x5\n sw x5,4(x31)\n" % op      # rd=rs1=rs2
        s += li("x5", 0x1234567) + " %s x0,x5,x5\n sw x0,8(x31)\n" % op
        P["d_" + op] = prog(s)
    for op in ("sll", "srl", "sra"):
        s = ""
        for v in (0x80000001, 0x7FFFFFFE, 0xA5A5C3C3):
            s += li("x5", v)
            for n in list(range(32)) + [32, 63, 0x80000005, 0xFFFFFFFF]:
                if v == 0xA5A5C3C3 and n % 5 and n < 32:
                    continue
                s += li("x6", n) + " %s x7,x5,x6\n sw x7,0(x31)\n" % op
        s += " li x6,3\n %s x0,x5,x6\n sw x0,0(x31)\n %s x6,x5,x6\n sw x6,0(x31)\n" % (op, op)
        P["d_" + op] = prog(s)
        s = ""
        for v in (0x80000001, 0x7FFFFFFE):
            s += li("x5", v)
            for n in range(32):
                s += " %si x7,x5,%d\n sw x7,0(x31)\n" % (op, n)
        s += " %si x5,x5,7\n sw x5,0(x31)\n %si x0,x5,3\n sw x0,0(x31)\n" % (op, op)
        P["d_%si" % op] = prog(s)
    for op in RI:
        s = ""
        for v in CORNER:
            s += li("x5", v)
            for im in IMM:
                s += " %s x7,x5,%d\n sw x7,0(x31)\n" % (op, im)
        for k in range(11):
            s += " %s x7,x5,%d\n sw x7,0(x31)\n" % (op, 1 << k)
        s += " %s x5,x5,-3\n sw x5,0(x31)\n %s x0,x5,5\n sw x0,0(x31)\n" % (op, op)
        P["d_" + op] = prog(s)
    for op in ("lui", "auipc"):
        s = ""
        for k in range(20):
            s += " %s x7,0x%x\n sw x7,0(x31)\n" % (op, 1 << k)
        for v in (0, 0xFFFFF, 0x55555, 0xAAAAA):
            s += " %s x7,0x%x\n sw x7,0(x31)\n" % (op, v)
        s += " %s x0,0x12345\n sw x0,0(x31)\n" % op
        P["d_" + op] = prog(s)
    # branches: value corners, both directions
    for op in ("beq", "bne", "blt", "bge", "bltu", "bgeu"):
        s = ""
        for a, b in pairs + [(0x12345678, 0x12345679)] + [(1 << k, 0) for k in range(0, 32, 5)]:
            s += li("x5", a) + li("x6", b)
            s += " li x7,1\n %s x5,x6,1f\n li x7,0\n1: sw x7,0(x31)\n" % op
        for a, b in ((0, 0), (1, 0), (0, 1), (0xFFFFFFFF, 1)):
            s += li("x5", a) + li("x6", b)
            s += " li x7,0\n j 2f\n1: li x7,1\n j 3f\n2: %s x5,x6,1b\n3: sw x7,0(x31)\n" % op
        s += " li x5,5\n li x7,0\n" + {
            "beq": "1: addi x7,x7,1\n addi x5,x5,-1\n beq x5,x0,2f\n j 1b\n2:",
            "bne": "1: addi x7,x7,1\n addi x5,x5,-1\n bne x5,x0,1b\n",
            "blt": "1: addi x7,x7,1\n blt x7,x5,1b\n",
            "bge": "1: addi x7,x7,1\n bge x5,x7,1b\n",
            "bltu": "1: addi x7,x7,1\n bltu x7,x5,1b\n",
            "bgeu": "1: addi x7,x7,1\n bgeu x5,x7,1b\n"}[op] + " sw x7,0(x31)\n"
        P["d_" + op] = prog(s)
    # branch displacement bits, both signs
    s = ""
    for k in range(3, 12):
        s += " li x7,%d\n beq x0,x0,8f\n" % k + " .word 0\n" * ((1 << k) // 4 - 1) + "8: sw x7,0(x31)\n"
    for k in range(3, 12):
        s += " j 7f\n8: sw x7,0(x31)\n j 9f\n" + " .word 0\n" * ((1 << k) // 4 - 3 if k > 3 else 0)
        s += "7: li x7,%d\n beq x0,x0,8b\n9:\n" % (64 + k)
    P["d_brdisp"] = prog(s)
    # jal displacement bits: near by layout, far by address wrapping (alias)
    s = ""
    for k in range(3, 12):
        s += " jal x7,8f\n" + " .word 0\n" * ((1 << k) // 4 - 1) + "8: sw x7,0(x31)\n"
    for k in range(3, 12):
        s += " j 7f\n8: sw x7,0(x31)\n j 9f\n" + " .word 0\n" * max(0, (1 << k) // 4 - 3)
        s += "7: jal x7,8b\n9:\n"
    P["d_jal"] = prog(s)

    def jal_word(rd, off):
        off &= 0x1FFFFF
        return (off >> 20 & 1) << 31 | (off >> 1 & 0x3FF) << 21 | (off >> 11 & 1) << 20 | (
            off >> 12 & 0xFF) << 12 | rd << 7 | 0x6F

    s = ""
    for off in [(1 << k) for k in range(16, 20)] + [-(1 << k) for k in range(16, 21)]:
        s += " .word 0x%x\n .word 0\n sw x7,0(x31)\n" % jal_word(7, off + 8)
        s += " auipc x8,0\n sw x8,0(x31)\n"
    P["a_jalfar"] = prog(s)
    # jalr
    s = ""
    for im in (0, 4, -4, 2044, -2048, 1, 5):
        s += " la x5,8f\n addi x5,x5,%d\n jalr x7,%d(x5)\n .word 0\n" % (
            -im if im & 1 == 0 and im != -2048 else (-(im & ~1) if im != -2048 else 1024), im if im != -2048 else -1024)
        s += "8: sw x7,0(x31)\n"
    s += " la x7,8f\n jalr x7,0(x7)\n .word 0\n8: sw x7,0(x31)\n"          # rd = rs1
    s += " la x7,8f\n jalr x0,0(x7)\n .word 0\n8: sw x7,0(x31)\n sw x0,0(x31)\n"
    s += " la x7,8f+1\n jalr x1,0(x7)\n .word 0\n8: sw x1,0(x31)\n"        # bit 0 cleared
    s += " la x7,f\n li x10,3\n jalr x1,0(x7)\n sw x10,0(x31)\n la x7,f\n jalr x1,0(x7)\n sw x10,0(x31)\n j g\n"
    s += "f: add x10,x10,x10\n ret\ng:\n"
    P["d_jalr"] = prog(s)
    # program counter in high memory (alias)
    s = ""
    for hi in (0x5555, 0xAAAA, 0xFFFF, 0x8000, 0x7FFF, 0x0001):
        s += " la x5,8f\n" + li("x6", hi << 16) + " add x5,x5,x6\n jalr x7,0(x5)\n .word 0\n"
        s += "8: sw x7,0(x31)\n auipc x8,0xfffff\n sw x8,0(x31)\n jal x9,8f\n .word 0\n8: sw x9,0(x31)\n"
        s += " beq x0,x0,8f\n .word 0\n8: auipc x8,0\n sw x8,0(x31)\n"
    P["a_pchigh"] = prog(s)
    # the pc+4 carry chain and the jal adder across every bit: a stub at
    # image address 0xfff8 is entered at high aliases and runs over the end
    # of memory into _start, which jumps to the saved resume address
    s = " lui x31,0x8\n"
    for hi in (0x0000, 0xFFFF, 0x7FFF, 0x00FF, 0x07FF, 0x5555, 0xAAAA):
        s += " la x20,8f\n sw x20,0x7c0(x0)\n" + li("x5", hi << 16 | 0xFFF8) + " jalr x7,0(x5)\n .word 0\n"
        s += "8: sw x8,0(x31)\n sw x0,0x7c0(x0)\n"
    for hi in (0x0000, 0x4000, 0x8000, 0xC000, 0xFFFF):
        for lo in (0x4000, 0xC000):
            s += li("x5", hi << 16 | lo) + " jalr x7,0(x5)\n sw x7,0(x31)\n sw x8,0(x31)\n"
    P["a_pcwrap"] = (HEAD + " lw x20,0x7c0(x0)\n beq x20,x0,1f\n jalr x0,0(x20)\n.org 0x7c0\n .word 0\n1:\n" + s + PASS
                     + ".org 0x4000\n auipc x8,0\n jalr x0,0(x7)\n.org 0xc000\n auipc x8,0x5\n jalr x0,0(x7)\n"
                     + ".org 0xfff8\n auipc x8,0\n nop\n")
    # loads / stores
    s = " la x5,tab\n"
    for op, n in (("lb", 1), ("lbu", 1), ("lh", 2), ("lhu", 2), ("lw", 4)):
        for off in range(0, 24, n):
            s += " %s x7,%d(x5)\n sw x7,0(x31)\n" % (op, off)
        for off in range(0, 8, n):
            s += " addi x6,x5,%d\n %s x7,-8(x6)\n sw x7,0(x31)\n" % (8 + off, op)
        s += " %s x0,4(x5)\n sw x0,0(x31)\n mv x7,x5\n %s x7,8(x7)\n sw x7,0(x31)\n" % (op, op)
    tab = "\n.balign 4\ntab: .word 0x80ff7f01,0x00000000,0xffffffff,0x8000ff80,0x7fff0080,0xa55a5aa5\n"
    P["d_loads"] = prog(s, PASS + tab)
    s = ""
    for op, n in (("sb", 1), ("sh", 2), ("sw", 4)):
        for bg, v in ((0, 0xFFFFFFFF), (0xFFFFFFFF, 0), (0x11223344, 0xA1B2C3D4)):
            for off in range(0, 8, n):
                s += li("x6", bg) + li("x7", v) + " sw x6,64(x31)\n sw x6,68(x31)\n"
                s += " %s x7,%d(x31)\n lw x8,64(x31)\n lw x9,68(x31)\n sw x8,0(x31)\n sw x9,4(x31)\n" % (op, 64 + off)
        s += " addi x5,x31,100\n %s x7,-4(x5)\n lw x8,96(x31)\n sw x8,0(x31)\n %s x0,64(x31)\n" % (op, op)
        s += " lw x8,64(x31)\n sw x8,0(x31)\n"
    P["d_stores"] = prog(s)
    s = li("x7", 0xCAFE0000)
    for k in range(2, 11):
        s += " addi x7,x7,1\n sw x7,%d(x31)\n lw x8,%d(x31)\n sw x8,0(x31)\n" % (1 << k, 1 << k)
        s += " sw x7,%d(x31)\n lw x8,%d(x31)\n sw x8,0(x31)\n" % (-(1 << k), -(1 << k))
    s += " sb x7,2047(x31)\n lbu x8,2047(x31)\n sw x8,0(x31)\n sb x7,-2048(x31)\n lb x8,-2048(x31)\n sw x8,0(x31)\n"
    P["d_memdisp"] = prog(s)
    s = li("x7", 0x600D0000)
    for hi in [1 << k for k in range(0, 16)] + [0xFFFF, 0xAAAA, 0x5555]:
        s += li("x5", hi << 16 | 0x9000) + " addi x7,x7,1\n sw x7,0(x5)\n lw x8,4(x5)\n lhu x9,2(x5)\n sh x9,6(x5)\n"
        s += " sw x8,0(x31)\n sw x9,0(x31)\n sw x5,0(x31)\n"
    P["a_memhigh"] = prog(s)
    # register file: every register, every bit both ways, both read ports
    s = ""
    for k in (0, 1):
        for i in range(1, 32):
            s += li("x%d" % i, ((i * 0x9E3779B1) & 0xFFFFFFFF) ^ (0xFFFFFFFF if k else 0))
        # rs2 port (store data), base x0; rs1 port (add into another register)
        for i in range(1, 32):
            s += " sw x%d,0x400(x0)\n" % i
        for i in range(1, 32):
            j = 1 if i != 1 else 2
            s += " sw x%d,0x500(x0)\n add x%d,x%d,x0\n sw x%d,0x400(x0)\n lw x%d,0x500(x0)\n" % (j, j, i, j, j)
    for v in (0xFFFFFFFF, 0):
        s += li("x1", v) + "".join(" mv x%d,x%d\n" % (i + 1, i) for i in range(1, 31)) + " sw x31,0x400(x0)\n"
        s += "".join(" sw x%d,0x400(x0)\n" % i for i in range(1, 32))
    P["d_regs"] = HEAD + " j 1f\n.org 0x600\n1:\n" + s + PASS
    # x0 is never written
    s = li("x5", 0xFFFFFFFF) + " lui x0,0xfffff\n sw x0,0(x31)\n auipc x0,1\n sw x0,0(x31)\n jal x0,8f\n .word 0\n8: sw x0,0(x31)\n"
    s += " la x6,8f\n jalr x0,0(x6)\n .word 0\n8: sw x0,0(x31)\n sw x5,4(x31)\n lw x0,4(x31)\n sw x0,0(x31)\n add x0,x5,x5\n add x7,x0,x0\n sw x7,0(x31)\n"
    s += " addi x0,x5,1\n slli x0,x5,1\n rdcycle x0\n sw x0,0(x31)\n or x7,x0,x5\n sw x7,0(x31)\n and x7,x5,x0\n sw x7,0(x31)\n sub x7,x0,x5\n sw x7,0(x31)\n"
    P["d_x0"] = prog(s)
    # dependences
    s = " li x5,1\n" + " add x5,x5,x5\n" * 6 + " sw x5,0(x31)\n sw x5,4(x31)\n lw x6,4(x31)\n add x6,x6,x6\n sw x6,8(x31)\n lw x7,8(x31)\n lw x8,0(x7)\n"
    s += " li x8,0x8010\n sw x8,12(x31)\n lw x9,12(x31)\n sw x9,0(x9)\n lw x9,0(x9)\n sw x9,0(x31)\n"
    s += " lw x9,12(x31)\n beq x9,x8,1f\n li x9,0\n1: sw x9,0(x31)\n la x5,2f\n sw x5,16(x31)\n lw x5,16(x31)\n jalr x5,0(x5)\n .word 0\n2: sw x5,0(x31)\n"
    s += " li x5,7\n li x5,9\n sw x5,0(x31)\n lw x5,16(x31)\n li x5,3\n sw x5,0(x31)\n sll x5,x5,x5\n sw x5,0(x31)\n sra x5,x5,x5\n sw x5,0(x31)\n"
    s += " auipc x5,0\n addi x5,x5,-4\n sw x5,0(x31)\n sb x5,20(x31)\n lbu x6,20(x31)\n sb x6,21(x31)\n lh x6,20(x31)\n sw x6,0(x31)\n"
    P["d_hazard"] = prog(s)
    # counters: only relations that the ISA fixes
    s = " rdinstret x5\n rdinstret x6\n sub x6,x6,x5\n sw x6,0(x31)\n rdinstret x5\n nop\n nop\n beq x0,x0,1f\n nop\n1: lw x7,0(x31)\n rdinstret x6\n sub x6,x6,x5\n sw x6,0(x31)\n"
    s += " rdcycle x5\n rdcycle x6\n sltu x7,x5,x6\n sw x7,0(x31)\n rdtime x7\n sltu x8,x6,x7\n sw x8,0(x31)\n rdinstret x9\n sltu x8,x9,x7\n sw x8,0(x31)\n"
    s += " rdcycleh x5\n sw x5,0(x31)\n rdinstreth x5\n sw x5,0(x31)\n rdtimeh x5\n sw x5,0(x31)\n rdcycle x0\n sw x0,0(x31)\n"
    P["d_counters"] = prog(s)
    s = " li x5,5\n fence\n fence rw,rw\n fence iorw,iorw\n fence.tso\n sw x5,0(x31)\n nop\n slti x0,x0,1\n lui x0,5\n add x0,x5,x5\n sw x5,0(x31)\n"
    P["d_fence"] = prog(s)
    return P


def traps():
    w = {
        "ecall": 0x73, "ebreak": 0x100073, "zero": 0, "ones": 0xFFFFFFFF, "c_nop": 0x00010001,
        "mul": 0x02208033, "mulh": 0x02209033, "mulhsu": 0x0220A033, "mulhu": 0x0220B033,
        "div": 0x0220C033, "divu": 0x0220D033, "rem": 0x0220E033, "remu": 0x0220F033,
        "csrrw": 0x30009073, "csrrs_w": 0xC000A0F3, "csrrc": 0xC00030F3, "csrrwi": 0xC00050F3,
        "csr_mstatus": 0x300020F3, "mret": 0x30200073, "wfi": 0x10500073, "fence_i": 0x0000100F,
        "slli_f7": 0x40109093, "srli_f7": 0x0210D093, "slli_f7b": 0x02109093, "add_f7": 0x402090B3, "sub_f7": 0x80208033,
        "xor_f7": 0x4020C0B3, "and_f7": 0x0220F0B3 ^ 0x40000000, "ld": 0x0000B083, "lwu": 0x0000E083,
        "l_f3_7": 0x0000F083, "sd": 0x0010B023, "s_f3_7": 0x0010F023, "jalr_f3": 0x00009067,
        "b_f3_2": 0x00002063, "b_f3_3": 0x00003063, "flw": 0x0000A007, "fsw": 0x0010A027,
        "amo": 0x0010A02F, "op32": 0x0000003B, "opimm32": 0x0000001B, "fop": 0x00000053, "custom1": 0x2B,
        "getq": 0x0000008B, "setq": 0x0200008B, "retirq": 0x0400000B, "maskirq": 0x0600008B,
        "waitirq": 0x0800008B, "timer": 0x0A00008B, "low01": 0x00000031, "low10": 0x00000032,
    }
    arm = " lui x5,0x24000\n li x1,0x8040\n li x2,0x1111\n sw x0,0(x5)\n"
    P = {"t_" + k: prog(arm + " .word 0x%08x\n" % v) for k, v in w.items()}
    for op, offs in (("lw", (1, 2, 3)), ("lh", (1, 3)), ("lhu", (1, 3)), ("sw", (1, 2, 3)), ("sh", (1, 3))):
        for o in offs:
            # (a misaligned store reaches the bus before the halt: quirks())
            if op not in ("sw", "sh"):
                P["t_%s_mis%d" % (op, o)] = prog(arm + " %s x2,%d(x1)\n" % (op, o))
    P["t_bge_mis"] = prog(arm + " .word 0x0011d163\n")           # bge x3,x1,+2 (x3 = 0x7fffffff)
    P["t_bge_mis"] = P["t_bge_mis"].replace(" lui x5,0x24000", " li x3,0x7fffffff\n lui x5,0x24000")
    P["t_jal_mis"] = prog(arm + " .word 0x0020006f\n")          # jal x0,+2
    P["t_jalr_mis"] = prog(arm + " la x3,8f\n jalr x4,2(x3)\n8: nop\n")
    P["t_beq_mis"] = prog(arm + " .word 0x00000163\n")          # beq x0,x0,+2
    P["n_bne_mis"] = prog(" .word 0x00001163\n sw x0,0(x31)\n")  # not taken: no trap
    return P


def quirks():
    """Where the RTL itself leaves the ISA text: reported, not in the pass set."""
    arm = " lui x5,0x24000\n li x1,0x8040\n li x2,0x1111\n sw x0,0(x5)\n"
    P = {"q_%s_mis%d" % (op, o): prog(arm + " %s x2,%d(x1)\n" % (op, o))
         for op, o in (("sw", 1), ("sw", 2), ("sw", 3), ("sh", 1), ("sh", 3))}
    # absolute retired-instruction count seen by the first instruction
    P["q_instret"] = HEAD + " rdinstret x5\n sw x5,0x400(x0)\n" + PASS
    # FENCE with rd/rs1 fields set: the spec says ignore them
    P["q_fence_rd"] = prog(" li x5,5\n li x6,6\n .word 0x0ff3028f\n sw x5,0(x31)\n")
    return P


def rnd(seed, n, alias):
    """Random program: ALU, memory through a base register, forward/backward
    branches, jumps; registers x1..x28 random, x29 loop counter, x30/x31 base."""
    r = random.Random(seed)
    reg = lambda: "x%d" % r.randrange(0, 29)
    dst = lambda: "x%d" % r.choice([0] + list(range(1, 29)) * 2)

    def val():
        return r.choice([r.getrandbits(32), r.choice(CORNER), 1 << r.randrange(32),
                         (-1 << r.randrange(32)) & 0xFFFFFFFF])

    def base():
        hi = 0
        if alias:
            hi = r.choice([0x5555, 0xAAAA, 0xFFFF, r.randrange(65536)])
            if hi in (0x1000, 0x2000, 0x2400):
                hi += 1
        return li("x31", hi << 16 | 0x9000 | r.randrange(0, 0x800, 4))

    def one():
        k = r.random()
        if k < 0.30:
            return " %s %s,%s,%s\n" % (r.choice(RR + ["sll", "srl", "sra"]), dst(), reg(), reg())
        if k < 0.50:
            return " %s %s,%s,%d\n" % (r.choice(RI), dst(), reg(), r.randrange(-2048, 2048))
        if k < 0.60:
            return " %s %s,%s,%d\n" % (r.choice(["slli", "srli", "srai"]), dst(), reg(), r.randrange(32))
        if k < 0.66:
            return " %s %s,%d\n" % (r.choice(["lui", "auipc"]), dst(), r.getrandbits(20))
        if k < 0.80:
            op, n = r.choice([("lb", 1), ("lbu", 1), ("lh", 2), ("lhu", 2), ("lw", 4)])
            return " %s %s,%d(x31)\n" % (op, dst(), r.randrange(-1024 // n, 1024 // n) * n)
        if k < 0.97:
            op, n = r.choice([("sb", 1), ("sh", 2), ("sw", 4), ("sw", 4)])
            return " %s %s,%d(x31)\n" % (op, reg(), r.randrange(-1024 // n, 1024 // n) * n)
        return r.choice([" fence\n", li("x%d" % r.randrange(1, 29), val())])

    s = "".join(li("x%d" % i, val()) for i in range(1, 29)) + " li x29,0\n li x30,0\n" + base()
    lab = 0
    while n > 0:
        k = r.random()
        lab += 1
        blk = [one() for _ in range(r.randrange(1, 7))]
        n -= len(blk)
        if k < 0.35:
            s += "".join(blk)
        elif k < 0.65:
            b = r.choice(["beq", "bne", "blt", "bge", "bltu", "bgeu"])
            s += " %s %s,%s,L%d\n" % (b, reg(), reg(), lab) + "".join(blk) + "L%d:\n" % lab
        elif k < 0.75:
            s += " jal %s,L%d\n" % (dst(), lab) + "".join(blk) + "L%d:\n" % lab
        elif k < 0.85:
            s += " la x30,L%d\n" % lab
            if alias:
                s += " lui x29,0x%05x\n add x30,x30,x29\n" % (r.randrange(65536) << 4)
            im = r.randrange(-512, 512) * 4
            s += " addi x30,x30,%d\n jalr %s,%d(x30)\n" % (-im, dst(), im) + "".join(blk) + "L%d:\n" % lab
        elif k < 0.95:
            s += " li x29,%d\nL%d:\n" % (r.randrange(2, 5), lab) + "".join(blk)
            s += " addi x29,x29,-1\n bne x29,x0,L%d\n" % lab
        else:
            s += base()
    s += " li x31,0x8000\n" + "".join(" sw x%d,%d(x31)\n" % (i, 4 * i) for i in range(1, 30))
    return HEAD + s + PASS
