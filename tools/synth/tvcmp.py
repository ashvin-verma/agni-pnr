#!/usr/bin/env python3
"""Compare two .tv vector files: tvcmp.py RTL.tv GATE.tv
Equal = every bit the RTL defines (0/1) is the same in the gate-level file; an x in the RTL file is
a don't-care (a register the RTL never resets), as the flow's own vector check treats it."""
import sys

a = [l.rstrip() for l in open(sys.argv[1]) if l.strip() and not l.startswith("#")]
b = [l.rstrip() for l in open(sys.argv[2]) if l.strip() and not l.startswith("#")]
if len(a) != len(b):
    sys.exit("DIFFER: %d lines against %d" % (len(a), len(b)))
bits = dc = 0
for i, (x, y) in enumerate(zip(a, b)):
    if x == y:
        bits += sum(c in "01" for c in x)
        continue
    xs, ys = x.split(), y.split()
    if len(xs) != len(ys):
        sys.exit("DIFFER: line %d" % (i + 1))
    for j, (p, q) in enumerate(zip(xs, ys)):
        if p in "xX":
            dc += 1
        elif p != q:
            sys.exit("DIFFER: line %d field %d: %s against %s" % (i + 1, j, p, q))
        else:
            bits += p in "01"
print("equal on the %d bits the RTL defines (%d don't-care bits, %d lines)" % (bits, dc, len(a)))
