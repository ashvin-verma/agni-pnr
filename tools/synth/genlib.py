#!/usr/bin/env python3
"""The cell library as an abc genlib (docs/synth_depth.md).

    python tools/synth/genlib.py OUT.genlib [--hop 2] [--xor 3] [--mux 4]

One GATE per mapped cell, named as Yosys' own stdcells.genlib names them (NOT, AND, NAND, OR,
NOR, XOR, MUX with pins A, B, S -> Y), so `abc -g AND,NAND,OR,NOR,XOR,MUX -script S` with
`read_library OUT.genlib` first in S maps on this library and Yosys reads the result back as
$_AND_ ... $_MUX_ cells.

- delay = the cell's `delay_ticks` (src/celllib) + `--hop` rt of wire. A gate-to-gate hop of a
  deep path costs 2.2-2.5 rt when routed (docs/routing_3d.md 5.6), more than most gates, so a
  level costs about the same whatever the gate.
- area  = the padded cell mass the die is sized from: (width + place.spacing_x) x row pitch.

The table below must equal the library; the unit test `celllib::genlib_tests::genlib_matches_library`
reads this file and checks it against `CellLibrary`.
"""
import argparse

# name: (delay_ticks, width, function, phase)
CELLS = {
    "NOT": (1, 1, "Y=!A", "INV"),
    "AND": (2, 3, "Y=A*B", "NONINV"),
    "NAND": (1, 3, "Y=!(A*B)", "INV"),
    "OR": (1, 3, "Y=A+B", "NONINV"),
    "NOR": (2, 3, "Y=!(A+B)", "INV"),
    "XOR": (3, 7, "Y=(A*!B)+(!A*B)", "UNKNOWN"),      # comparator XOR (the default); classic: 4, 7
    "MUX": (4, 9, "Y=(A*B)+(S*B)+(!S*A)", "UNKNOWN"),  # standard MUX; comparator MUX: 5, 5
}
SPACING_X, ROW_PITCH = 8, 22


def text(hop=2, delays=None):
    delays = delays or {}
    g = lambda v: ("%g" % v)
    out = ["GATE ZERO 1 Y=CONST0;", "GATE ONE 1 Y=CONST1;",
           # no buffer cell in the library: priced out, Yosys turns any that is left into a wire
           "GATE BUF 1000 Y=A; PIN * NONINV 1 999 %s 0 %s 0" % (g(1 + hop), g(1 + hop))]
    for name, (d, w, fn, phase) in CELLS.items():
        d = delays.get(name, d) + hop
        out.append("GATE %s %d %s; PIN * %s 1 999 %s 0 %s 0" % (name, (w + SPACING_X) * ROW_PITCH, fn, phase, g(d), g(d)))
    return "\n".join(out) + "\n"


def write(path, hop=2, delays=None):
    open(path, "w", newline="\n").write(text(hop, delays))


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("out")
    ap.add_argument("--hop", type=float, default=2)
    ap.add_argument("--xor", type=int, default=3)
    ap.add_argument("--mux", type=int, default=4)
    a = ap.parse_args()
    write(a.out, a.hop, {"XOR": a.xor, "MUX": a.mux})
