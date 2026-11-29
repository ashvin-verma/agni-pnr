"""RV32I instruction set simulator written from the ISA manual (not from the
RTL). Memory map as in src/sim/cpu_program.rs. Produces the store sequence.

What ends a program: the write to TOHOST, or a trap (halts this core).
A misaligned store is not performed.
"""
M = 0xFFFFFFFF
CONSOLE, TOHOST, ARM = 0x10000000, 0x20000000, 0x24000000
MMIO = (CONSOLE, TOHOST, ARM)
PASS = 123456789


def sx(v, bits):
    v &= (1 << bits) - 1
    return (v - (1 << bits)) & M if v >> (bits - 1) else v


def sg(v):
    return v - (1 << 32) if v >> 31 else v


class Trap(Exception):
    pass


class Iss:
    def __init__(self, image, words, alias=False):
        self.mem = bytearray(words * 4)
        for a, b in image.items():
            self.mem[a] = b
        self.alias = alias
        self.x = [0] * 32
        self.pc = 0
        self.stores = []
        self.loads = []
        self.n = 0
        self.counts = {}
        self.armed = False
        self.result = None

    def at(self, a, n):
        if a >= len(self.mem) and not self.alias:
            raise SystemExit("ISS: access %08x outside memory at pc %08x" % (a, self.pc))
        return a % len(self.mem)

    def load(self, a, n):
        if a & (n - 1):
            raise Trap("misaligned load %08x" % a)
        self.loads.append((a, n))
        if a & ~3 in MMIO:
            return 0
        i = self.at(a, n)
        return int.from_bytes(self.mem[i:i + n], "little")

    def store(self, a, v, n):
        if a & (n - 1):
            raise Trap("misaligned store %08x" % a)
        v &= (1 << (8 * n)) - 1
        sh = a & 3
        self.stores.append((a & ~3, v << (8 * sh), ((1 << n) - 1) << sh))
        w = a & ~3
        if w == TOHOST:
            self.result = v
        elif w == ARM:
            self.armed = True
        elif w != CONSOLE:
            i = self.at(a, n)
            self.mem[i:i + n] = v.to_bytes(n, "little")

    def step(self):
        pc = self.pc
        if pc & 3:
            raise Trap("misaligned fetch %08x" % pc)
        i = int.from_bytes(self.mem[self.at(pc, 4):self.at(pc, 4) + 4], "little")
        x = self.x
        op, rd, f3 = i & 0x7F, i >> 7 & 31, i >> 12 & 7
        a, b, f7 = x[i >> 15 & 31], x[i >> 20 & 31], i >> 25
        immi = sx(i >> 20, 12)
        nxt = (pc + 4) & M
        r, name = None, None
        if op == 0x37:
            name, r = "lui", i & 0xFFFFF000
        elif op == 0x17:
            name, r = "auipc", (pc + (i & 0xFFFFF000)) & M
        elif op == 0x6F:
            imm = sx((i >> 31) << 20 | (i >> 12 & 0xFF) << 12 | (i >> 20 & 1) << 11 | (i >> 21 & 0x3FF) << 1, 21)
            name, r, nxt = "jal", nxt, (pc + imm) & M
        elif op == 0x67 and f3 == 0:
            name, r, nxt = "jalr", nxt, (a + immi) & M & ~1
        elif op == 0x63 and f3 not in (2, 3):
            imm = sx((i >> 31) << 12 | (i >> 7 & 1) << 11 | (i >> 25 & 0x3F) << 5 | (i >> 8 & 15) << 1, 13)
            t = {0: a == b, 1: a != b, 4: sg(a) < sg(b), 5: sg(a) >= sg(b), 6: a < b, 7: a >= b}[f3]
            name = {0: "beq", 1: "bne", 4: "blt", 5: "bge", 6: "bltu", 7: "bgeu"}[f3]
            if t:
                nxt = (pc + imm) & M
        elif op == 0x03 and f3 in (0, 1, 2, 4, 5):
            name = {0: "lb", 1: "lh", 2: "lw", 4: "lbu", 5: "lhu"}[f3]
            n = 1 << (f3 & 3)
            r = self.load((a + immi) & M, n)
            if f3 < 2:
                r = sx(r, 8 * n)
        elif op == 0x23 and f3 < 3:
            name = {0: "sb", 1: "sh", 2: "sw"}[f3]
            self.store((a + sx(f7 << 5 | rd, 12)) & M, b, 1 << f3)
        elif op in (0x13, 0x33):
            reg = op == 0x33
            alt = f7 == 0x20
            if reg:
                ok = f7 == 0 or (alt and f3 in (0, 5))
            else:
                ok = f3 not in (1, 5) or f7 == 0 or (alt and f3 == 5)
                b = immi
            if not ok:
                raise Trap("illegal %08x" % i)
            sh = b & 31
            if f3 == 0:
                r = (a - b if reg and alt else a + b) & M
            elif f3 == 1:
                r = a << sh & M
            elif f3 == 2:
                r = int(sg(a) < sg(b))
            elif f3 == 3:
                r = int(a < b)
            elif f3 == 4:
                r = a ^ b
            elif f3 == 5:
                r = (sg(a) >> sh if alt else a >> sh) & M
            elif f3 == 6:
                r = a | b
            else:
                r = a & b
            name = ["add", "sll", "slt", "sltu", "xor", "srl", "or", "and"][f3]
            if f3 == 5 and alt:
                name = "sra"
            if reg and f3 == 0 and alt:
                name = "sub"
            if not reg:
                name = {"sltu": "sltiu"}.get(name, name + "i")
        elif op == 0x0F and f3 == 0:
            name = "fence"
        elif op == 0x73 and f3 == 2 and (i >> 15 & 31) == 0 and i >> 20 in (
            0xC00, 0xC01, 0xC02, 0xC80, 0xC81, 0xC82):
            # cycle/time are timing dependent: use only their relations
            name = {0xC00: "rdcycle", 0xC01: "rdtime", 0xC02: "rdinstret",
                    0xC80: "rdcycleh", 0xC81: "rdtimeh", 0xC82: "rdinstreth"}[i >> 20]
            r = {"c": 0, "e": 0}.get(name[-1], 0) if name.endswith("h") else (
                self.n if name == "rdinstret" else self.n * 4)
        else:
            raise Trap("illegal %08x" % i)
        if r is not None and rd:
            x[rd] = r & M
        self.pc = nxt
        self.n += 1
        self.counts[name] = self.counts.get(name, 0) + 1

    def run(self, limit=2000000):
        """-> 'pass' | 'fail N' | 'trap (armed) why' | 'trap why' | 'limit'"""
        while self.n < limit:
            try:
                self.step()
            except Trap as t:
                self.why = str(t)
                return ("armed " if self.armed else "") + "trap: %s at %08x" % (t, self.pc)
            if self.result is not None:
                return "pass" if self.result == PASS and not self.armed else "fail %d" % self.result
        return "limit"


def load_elf(path):
    d = open(path, "rb").read()
    g = lambda o, n: int.from_bytes(d[o:o + n], "little")
    assert d[:4] == b"\x7fELF" and d[4] == 1 and g(18, 2) == 243 and g(24, 4) == 0, path
    img = {}
    for k in range(g(44, 2)):
        p = g(28, 4) + k * g(42, 2)
        if g(p, 4) == 1:
            o, pa, sz = g(p + 4, 4), g(p + 12, 4), g(p + 16, 4)
            for j in range(sz):
                img[pa + j] = d[o + j]
    return img
