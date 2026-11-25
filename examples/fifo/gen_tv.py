#!/usr/bin/env python3
"""Vectors for fifo.v from a Python queue model: gen_tv.py W out.tv"""
import random, sys
W, out = int(sys.argv[1]), sys.argv[2]
r = random.Random(1)
q, o = [], []
bits = lambda v: ' '.join(str(v >> b & 1) for b in range(W - 1, -1, -1))
def step(rst, wr, rd, din):
    if rst:
        q.clear()
    else:
        f, e = len(q) == 64, not q
        if rd and not e: q.pop(0)
        if wr and not f: q.append(din)
    d = bits(q[0]) if q else ' '.join('x' * W)
    o.append(f"{rst} {wr} {rd} {bits(din)} | {d} {int(len(q) == 64)} {int(not q)}")
for _ in range(3): step(1, 0, 0, 0)
for _ in range(70): step(0, 1, 0, r.getrandbits(W))          # fill past full
for _ in range(4): step(0, 0, 0, 0)
for _ in range(80): step(0, r.random() < .5, r.random() < .5, r.getrandbits(W))
o = [l.replace('True', '1').replace('False', '0') for l in o]
for _ in range(70): step(0, 0, 1, 0)                         # drain past empty
for _ in range(2): step(0, 0, 0, 0)
o = [l.replace('True', '1').replace('False', '0') for l in o]
n = lambda s: ' '.join(f'{s}[{b}]' for b in range(W - 1, -1, -1))
open(out, 'w', newline='\n').write(f"# gen_tv.py {W}\nclock: clk\ninputs: rst wr rd {n('din')}\noutputs: {n('dout')} full empty\n" + '\n'.join(o) + '\n')
