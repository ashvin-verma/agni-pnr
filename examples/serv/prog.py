#!/usr/bin/env python3
"""Test program for SERV: a tiny RV32I assembler and an independent ISS.
Writes prog.hex (memory image) and expect.hex (every store the program must
do, in order: address, lane mask, masked bus data)."""
P = []  # (mnemonic, args)
L = {}


def lab(n):
    L[n] = 4 * len(P)


def i(m, *a):
    P.append((m, a))


def li(rd, v):
    v &= 0xFFFFFFFF
    lo = v & 0xFFF
    if lo >= 0x800:
        lo -= 0x1000
    i('lui', rd, ((v - lo) >> 12) & 0xFFFFF)
    i('addi', rd, rd, lo)


li(1, 0x12345678)
li(2, 0x9ABCDEF1)
i('addi', 10, 0, 0x100)
i('add', 3, 1, 2); i('sw', 3, 10, 0)
i('sub', 4, 1, 2); i('sw', 4, 10, 4)
i('xor', 5, 1, 2); i('sw', 5, 10, 8)
i('and', 6, 1, 2); i('or', 7, 6, 5); i('sw', 7, 10, 12)
i('srai', 8, 2, 7); i('sw', 8, 10, 16)
i('addi', 9, 0, 13)
i('sll', 11, 1, 9); i('srl', 12, 2, 9); i('add', 12, 12, 11); i('sw', 12, 10, 20)
i('slt', 13, 2, 1); i('sltu', 14, 2, 1); i('slli', 13, 13, 4); i('or', 14, 14, 13)
i('sw', 14, 10, 24)
i('sb', 1, 10, 29); i('sh', 2, 10, 34)
i('lw', 15, 10, 8); i('lb', 16, 10, 3); i('lhu', 17, 10, 2); i('add', 15, 15, 16)
i('add', 15, 15, 17); i('sw', 15, 10, 36)
# fibonacci loop
i('addi', 18, 0, 0); i('addi', 19, 0, 1); i('addi', 20, 0, 6)
lab('loop')
i('add', 21, 18, 19); i('addi', 18, 19, 0); i('addi', 19, 21, 0)
i('addi', 20, 20, -1); i('bne', 20, 0, 'loop')
i('sw', 19, 10, 40)
i('blt', 2, 1, 'l1'); i('sw', 0, 10, 44)
lab('l1')
i('bgeu', 1, 2, 'bad'); i('jal', 22, 'sub'); i('sw', 23, 10, 48)
i('auipc', 24, 1); i('sw', 24, 10, 52); i('sw', 22, 10, 56)
i('addi', 25, 0, 0x7A5); i('sw', 25, 0, 0x1FC)
lab('hang'); i('jal', 0, 'hang')
lab('sub'); i('addi', 23, 22, 1); i('jalr', 0, 22, 0)
lab('bad'); i('sw', 0, 0, 0x1F8); i('jal', 0, 'bad')

R3 = dict(add=(0, 0), sub=(0, 32), sll=(1, 0), slt=(2, 0), sltu=(3, 0), xor=(4, 0), srl=(5, 0), sra=(5, 32), **{'or': (6, 0), 'and': (7, 0)})
BR = dict(beq=0, bne=1, blt=4, bge=5, bltu=6, bgeu=7)
LD = dict(lb=0, lh=1, lw=2, lbu=4, lhu=5)
ST = dict(sb=0, sh=1, sw=2)
M32 = 0xFFFFFFFF


def enc(pc, m, a):
    if m in R3:
        f3, f7 = R3[m]
        return f7 << 25 | a[2] << 20 | a[1] << 15 | f3 << 12 | a[0] << 7 | 0x33
    if m == 'addi':
        return (a[2] & 0xFFF) << 20 | a[1] << 15 | a[0] << 7 | 0x13
    if m == 'slli':
        return a[2] << 20 | a[1] << 15 | 1 << 12 | a[0] << 7 | 0x13
    if m == 'srai':
        return 32 << 25 | a[2] << 20 | a[1] << 15 | 5 << 12 | a[0] << 7 | 0x13
    if m in LD:
        return (a[2] & 0xFFF) << 20 | a[1] << 15 | LD[m] << 12 | a[0] << 7 | 0x03
    if m in ST:
        o = a[2] & 0xFFF
        return (o >> 5) << 25 | a[0] << 20 | a[1] << 15 | ST[m] << 12 | (o & 31) << 7 | 0x23
    if m == 'lui':
        return a[1] << 12 | a[0] << 7 | 0x37
    if m == 'auipc':
        return a[1] << 12 | a[0] << 7 | 0x17
    if m == 'jalr':
        return (a[2] & 0xFFF) << 20 | a[1] << 15 | a[0] << 7 | 0x67
    o = (L[a[-1]] - pc) & M32
    if m == 'jal':
        return (o >> 20 & 1) << 31 | (o >> 1 & 0x3FF) << 21 | (o >> 11 & 1) << 20 | (o >> 12 & 0xFF) << 12 | a[0] << 7 | 0x6F
    return (o >> 12 & 1) << 31 | (o >> 5 & 63) << 25 | a[1] << 20 | a[0] << 15 | BR[m] << 12 | (o >> 1 & 15) << 8 | (o >> 11 & 1) << 7 | 0x63


def iss():
    s32 = lambda v: v - (1 << 32) if v & 0x80000000 else v
    r, mem, pc, log, n = [0] * 32, {}, 0, [], 0
    while True:
        m, a = P[pc // 4]
        n += 1
        npc, rd, v = pc + 4, None, 0
        if m in R3:
            x, y = r[a[1]], r[a[2]]
            rd = a[0]
            v = dict(add=x + y, sub=x - y, sll=x << (y & 31), slt=s32(x) < s32(y), sltu=x < y, xor=x ^ y,
                     srl=x >> (y & 31), sra=s32(x) >> (y & 31), **{'or': x | y, 'and': x & y})[m]
        elif m == 'addi':
            rd, v = a[0], r[a[1]] + a[2]
        elif m == 'slli':
            rd, v = a[0], r[a[1]] << a[2]
        elif m == 'srai':
            rd, v = a[0], s32(r[a[1]]) >> a[2]
        elif m == 'lui':
            rd, v = a[0], a[1] << 12
        elif m == 'auipc':
            rd, v = a[0], pc + (a[1] << 12)
        elif m in LD:
            rd, ad = a[0], (r[a[1]] + a[2]) & M32
            w = mem.get(ad & ~3, 0) >> 8 * (ad & 3)
            v = dict(lw=w, lb=((w & 255) ^ 128) - 128, lbu=w & 255, lh=((w & 65535) ^ 32768) - 32768, lhu=w & 65535)[m]
        elif m in ST:
            ad = (r[a[1]] + a[2]) & M32
            nb = 1 << ST[m]
            sel = ((1 << nb) - 1) << (ad & 3)
            mask = sum(255 << 8 * b for b in range(4) if sel >> b & 1)
            d = (r[a[0]] << 8 * (ad & 3)) & mask
            mem[ad & ~3] = mem.get(ad & ~3, 0) & ~mask & M32 | d
            log.append((ad & ~3, sel, d))
            if ad == 0x1FC:
                return log, n
        elif m == 'jal':
            rd, v, npc = a[0], pc + 4, L[a[1]]
        elif m == 'jalr':
            rd, v, npc = a[0], pc + 4, (r[a[1]] + a[2]) & ~1
        else:
            x, y = r[a[0]], r[a[1]]
            t = dict(beq=x == y, bne=x != y, blt=s32(x) < s32(y), bge=s32(x) >= s32(y), bltu=x < y, bgeu=x >= y)[m]
            if t:
                npc = L[a[2]]
        if rd:
            r[rd] = int(v) & M32
        pc = npc


log, n = iss()
open('prog.hex', 'w', newline='\n').write(''.join('%08x\n' % enc(4 * k, *p) for k, p in enumerate(P)))
open('expect.hex', 'w', newline='\n').write(''.join('%08x %x %08x\n' % l for l in log))
print(len(P), 'words,', n, 'instructions executed,', len(log), 'stores')
