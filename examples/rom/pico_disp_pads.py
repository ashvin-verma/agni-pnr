"""The digit layout of pico_disp's 84 segment pads, as a `place.pads` map (port bit -> [x, z] in
placement coordinates: x east from the die's west edge, z south from the first cell row; the
port row is z = -5 and pinned pads go north of it).

    pico_disp_pads.py [--x0 X] [--z0 Z] [--pitch P] [--gap G] -o pico_disp.pads.json

Seen from above with north up, as a player south of the chip looking north reads it: four digits
west to east, thousands first. One digit, in pad pitches (each segment is 3 pads long):

    . a a a .        a       seg[3 * (7 * d + s) + k]: d = digit (0 = ones), s = a..g, k = pad;
    f . . . b      f   b     k runs west to east in a, g, d and north to south in f, b, e, c
    f . . . b        g
    f . . . b      e   c
    . g g g .        d
    e . . . c
    e . . . c
    e . . . c
    . d d d .

--x0 / --z0: the south-west pad cell of the thousands digit (its bottom-left corner); --pitch:
blocks between pads (2 leaves the one-block ring a pinned pad keeps); --gap: pad pitches between
digits. Prints the picture it wrote, so the map can be checked by eye.
"""
import argparse
import json

# segment -> its three pads (u east, v south) in pad pitches, the digit's north-west corner at (0, 0)
SEGS = {
    "a": [(1, 0), (2, 0), (3, 0)],
    "b": [(4, 1), (4, 2), (4, 3)],
    "c": [(4, 5), (4, 6), (4, 7)],
    "d": [(1, 8), (2, 8), (3, 8)],
    "e": [(0, 5), (0, 6), (0, 7)],
    "f": [(0, 1), (0, 2), (0, 3)],
    "g": [(1, 4), (2, 4), (3, 4)],
}
W, H = 5, 9  # pad pitches per digit


def pads(x0, z0, pitch, gap):
    m = {}
    for d in range(4):
        u0 = (3 - d) * (W + gap)  # thousands (d = 3) at the west end
        for s, name in enumerate("abcdefg"):
            for k, (u, v) in enumerate(SEGS[name]):
                m[f"seg[{3 * (7 * d + s) + k}]"] = [x0 + pitch * (u0 + u), z0 - pitch * (H - 1 - v)]
    return m


def picture(m, lit=None):
    """The pads as text, north up; `lit` = a 4-character string to show (default: every pad)."""
    seg7 = {"0": "abcdef", "1": "bc", "2": "abdeg", "3": "abcdg", "4": "bcfg", "5": "acdfg",
            "6": "acdefg", "7": "abc", "8": "abcdefg", "9": "abcdfg", "-": "g", " ": ""}
    xs = sorted({p[0] for p in m.values()})
    zs = sorted({p[1] for p in m.values()})
    step = min(b - a for a, b in zip(xs, xs[1:]))
    rows = {z: [" "] * ((xs[-1] - xs[0]) // step + 1) for z in zs}
    for name, (x, z) in m.items():
        i = int(name[4:-1])
        d, s = i // 21, "abcdefg"[i // 3 % 7]
        if lit is None or s in seg7[lit[3 - d]]:
            rows[z][(x - xs[0]) // step] = s if lit is None else "#"
    return "\n".join("    " + "".join(rows[z]).rstrip() for z in zs)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--x0", type=int, default=24, help="x of the thousands digit's west pad column")
    ap.add_argument("--z0", type=int, default=-9, help="z of the digits' south pad row (north of the port row: < -5)")
    ap.add_argument("--pitch", type=int, default=2)
    ap.add_argument("--gap", type=int, default=2)
    ap.add_argument("-o", "--out", required=True)
    a = ap.parse_args()
    assert a.z0 < -5 and a.pitch >= 2, "pinned pads go north of the port row, a block apart"
    m = pads(a.x0, a.z0, a.pitch, a.gap)
    assert len(m) == 84 and len({tuple(p) for p in m.values()}) == 84
    rows = sorted(m.items(), key=lambda t: int(t[0][4:-1]))
    with open(a.out, "w", newline="\n") as f:
        f.write("{\n" + ",\n".join(f" {json.dumps(k)}: {json.dumps(v)}" for k, v in rows) + "\n}\n")
    xs, zs = [p[0] for p in m.values()], [p[1] for p in m.values()]
    print(f"{a.out}: 84 pads, x {min(xs)}..{max(xs)}, z {min(zs)}..{max(zs)} (pitch {a.pitch})")
    print(picture(m))
    print("\n  showing 1234:\n" + picture(m, "1234"))


if __name__ == "__main__":
    main()
