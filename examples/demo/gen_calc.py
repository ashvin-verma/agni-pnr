#!/usr/bin/env python3
"""Files of the calc demo (calc.v: A + B on two 7-segment lamp digits), next to this script:

  calc.pads.json    place.pads: where every pad goes (docs/pads.md)
  calc.tv           all 256 input combinations and the lamps each must show
  calc.labels.json  names for the data pack tool (title, description, one name per port)

  python gen_calc.py [--x X]

Layout, in placement coordinates (x east, z south, the cells start at z 0), seen from above
with north up. X is the west end of the lever row:

    z -20        .aaa.     .aaa.       tens digit (no f: never lit), ones digit
                 ....b     f...b       every segment is three lamps, one block apart
                 ....b     f...b       from the next segment
                 ....b     f...b
                 .....     .....
                 .ggg.     .ggg.
                 .....     .....
                 e...c     e...c
                 e...c     e...c
                 e...c     e...c
    z -10        .ddd.     .ddd.

    z  -5   A8 A4 A2 A1    B8 B4 B2 B1     levers, 4 apart, most significant bit on the west
"""
import argparse
import json
import os

# digit -> lit segments
SEG = {0: "abcdef", 1: "bc", 2: "abdeg", 3: "abcdg", 4: "bcfg", 5: "acdfg", 6: "acdefg", 7: "abc",
       8: "abcdefg", 9: "abcdfg"}
TENS = "abcdeg"      # the tens digit shows blank, 1, 2 or 3: f is never lit
ONES = "abcdefg"
WHERE = {"a": "top", "b": "upper right", "c": "lower right", "d": "bottom", "e": "lower left",
         "f": "upper left", "g": "middle"}
LEVER_Z, TOP_Z = -5, -20


def digit(x0, z0):
    """Segment -> its three pads (port bit 0, 1, 2), west to east or north to south."""
    return {
        "a": [(x0 + 1 + i, z0) for i in range(3)],
        "f": [(x0, z0 + 1 + i) for i in range(3)],
        "b": [(x0 + 4, z0 + 1 + i) for i in range(3)],
        "g": [(x0 + 1 + i, z0 + 5) for i in range(3)],
        "e": [(x0, z0 + 7 + i) for i in range(3)],
        "c": [(x0 + 4, z0 + 7 + i) for i in range(3)],
        "d": [(x0 + 1 + i, z0 + 10) for i in range(3)],
    }


def pads(x, top=TOP_Z):
    p = {}
    for i in range(4):          # a[3] a[2] a[1] a[0]   b[3] b[2] b[1] b[0]
        p[f"a[{i}]"] = (x + 4 * (3 - i), LEVER_Z)
        p[f"b[{i}]"] = (x + 20 + 4 * (3 - i), LEVER_Z)
    for name, segs, x0 in (("tens", TENS, x + 9), ("ones", ONES, x + 19)):
        d = digit(x0, top)
        for s in segs:
            for i, q in enumerate(d[s]):
                p[f"{name}_{s}[{i}]"] = q
    return p


def vectors():
    ins = [f"a[{i}]" for i in (3, 2, 1, 0)] + [f"b[{i}]" for i in (3, 2, 1, 0)]
    outs = [f"tens_{s}[{i}]" for s in TENS for i in range(3)]
    outs += [f"ones_{s}[{i}]" for s in ONES for i in range(3)]
    lines = ["# calc: every A, B; written by gen_calc.py", "inputs: " + " ".join(ins), "outputs: " + " ".join(outs)]
    for a in range(16):
        for b in range(16):
            s = a + b
            t, o = divmod(s, 10)
            lit_t = SEG[t] if t else ""
            v = [int(c in lit_t) for c in TENS for _ in range(3)]
            v += [int(c in SEG[o]) for c in ONES for _ in range(3)]
            bits = f"{a:04b}{b:04b}"
            lines.append(" ".join(bits) + " | " + " ".join(map(str, v)))
    return "\n".join(lines) + "\n"


def labels():
    ports = {}
    for bus, big in (("a", "A"), ("b", "B")):
        for i in range(4):
            ports[f"{bus}[{i}]"] = f"{big} bit {i} ({1 << i}s)"
    for name, segs in (("tens", TENS), ("ones", ONES)):
        for s in segs:
            for i in range(3):
                ports[f"{name}_{s}[{i}]"] = f"{name} digit, segment {s} ({WHERE[s]})"
    groups = {"a": "A (levers: 8s 4s 2s 1s)", "b": "B (levers: 8s 4s 2s 1s)"}
    for name, segs in (("tens", TENS), ("ones", ONES)):
        for s in segs:
            groups[f"{name}_{s}"] = f"{name} {s}"
    return {
        "title": "Calculator: A + B",
        "desc": "Set A and B on the levers (8s 4s 2s 1s each); the lamps show A + B in decimal, 0 to 30",
        "groups": groups,
        "ports": ports,
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--x", type=int, default=46, help="west end of the lever row (default: about the middle of the die)")
    a = ap.parse_args()
    here = os.path.dirname(os.path.abspath(__file__))
    with open(os.path.join(here, "calc.pads.json"), "w", newline="\n") as f:
        json.dump({k: list(v) for k, v in pads(a.x).items()}, f, indent=1)
        f.write("\n")
    with open(os.path.join(here, "calc.tv"), "w", newline="\n") as f:
        f.write(vectors())
    with open(os.path.join(here, "calc.labels.json"), "w", newline="\n") as f:
        json.dump(labels(), f, indent=1)
        f.write("\n")


if __name__ == "__main__":
    main()
