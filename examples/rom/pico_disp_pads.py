"""The digit layout of pico_disp's 84 segment pads (docs/pads.md, docs/cpu_display.md): writes

  pico_disp.pads.json                    place.pads: port bit -> [x, z], next to this script
  ../../tools/mc/labels/pico_disp.labels.json   names for the data pack tool (one label per digit)

    pico_disp_pads.py [--x0 X] [--top Z] [--gap G] [--view north|south]

Placement coordinates: x east from the die's west edge, z south, the first cell row at z 0, the
port row (clk, resetn, trap stay on it) at z -5. The lamp field lies north of the chip. One digit
is 5 wide and 11 tall, every segment three lamps that touch, one block free between two segments
(pads of different nets must not be neighbours), G free columns between two digits:

    .aaa.      seg[3 * (7 * d + s) + k]: d = digit (0 = ones), s = 0..6 for a..g, k = the pad
    f...b
    f...b
    f...b
    .....
    .ggg.
    .....
    e...c
    e...c
    e...c
    .ddd.

--view: where the reader is. north (default): in front of the chip, north of the lamps, looking
south at them with the chip behind: the thousands digit is at the east end and the a segments
are the southern row (what is left and up on the reader's screen). south: over the chip looking
north, the map view with north up: thousands at the west end, a segments in the northern row.
--x0: the west column of the field; --top: z of its northern row (the field is 11 rows deep and
must end north of the port row). Prints the field as the reader sees it.
"""
import argparse
import json
import os

# segment -> its three pads (u east, v south), the digit's north-west corner at (0, 0)
SEGS = {
    "a": [(1, 0), (2, 0), (3, 0)],
    "b": [(4, 1), (4, 2), (4, 3)],
    "c": [(4, 7), (4, 8), (4, 9)],
    "d": [(1, 10), (2, 10), (3, 10)],
    "e": [(0, 7), (0, 8), (0, 9)],
    "f": [(0, 1), (0, 2), (0, 3)],
    "g": [(1, 5), (2, 5), (3, 5)],
}
W, H = 5, 11
SEG7 = {"0": "abcdef", "1": "bc", "2": "abdeg", "3": "abcdg", "4": "bcfg", "5": "acdfg",
        "6": "acdefg", "7": "abc", "8": "abcdefg", "9": "abcdfg", "-": "g", " ": ""}
NAMES = ("ONES", "TENS", "HUNDREDS", "THOUSANDS")


def pads(x0, top, gap, view="north"):
    m = {}
    for d in range(4):
        for s, name in enumerate("abcdefg"):
            for k, (u, v) in enumerate(SEGS[name]):
                if view == "south":   # north up: thousands (d = 3) at the west end
                    x, z = x0 + (3 - d) * (W + gap) + u, top + v
                else:                 # turned half round: thousands at the east end, a in the south
                    x, z = x0 + d * (W + gap) + (W - 1 - u), top + (H - 1 - v)
                m[f"seg[{3 * (7 * d + s) + k}]"] = [x, z]
    return m


def check(m):
    """The placement rule for output pads: pads of different nets are never flat neighbours."""
    at = {tuple(p): int(n[4:-1]) // 3 for n, p in m.items()}
    assert len(at) == len(m) == 84, "two pads on one block"
    for (x, z), net in at.items():
        for q in ((x + 1, z), (x, z + 1)):
            assert at.get(q, net) == net, f"segments {net} and {at[q]} touch at {(x, z)} / {q}"


def picture(m, lit=None, view="north"):
    """The pads as the reader sees them (view north: south is up and west is right); `lit` = a
    4-character string to show (default: segment names)."""
    xs, zs = [p[0] for p in m.values()], [p[1] for p in m.values()]
    rows = [["."] * (max(xs) - min(xs) + 1) for _ in range(max(zs) - min(zs) + 1)]
    for name, (x, z) in m.items():
        i = int(name[4:-1])
        d, s = i // 21, "abcdefg"[i // 3 % 7]
        if lit is None or s in SEG7[lit[3 - d]]:
            r, c = z - min(zs), x - min(xs)
            if view == "north":
                r, c = len(rows) - 1 - r, len(rows[0]) - 1 - c
            rows[r][c] = s if lit is None else "#"
    return "\n".join("    " + "".join(r) for r in rows)


def labels(m):
    # fnmatch globs: "[[]" is a literal "["
    areas = {NAMES[d]: [f"seg[[]{i}]" for i in range(21 * d, 21 * d + 21)] for d in (3, 2, 1, 0)}
    ports = {"run": "CLOCK (on = run, off = pause)", "resetn": "RESET (on = go, off = back to ----)", "clk": "clock", "trap": "trap"}
    for d in range(4):
        for s in range(7):
            for k in range(3):
                ports[f"seg[{3 * (7 * d + s) + k}]"] = f"{NAMES[d].lower()} {'abcdefg'[s]}"
    return {
        "title": "picorv32 + decimal display",
        "desc": ("RISC-V CPU counting 0000, 0001, ... on four lamp digits. Levers: CLOCK on, wait 2 minutes, then RESET on. "
                 "CLOCK off pauses the count, on again continues it: flip it whenever you like"),
        "areas": areas,
        "ports": ports,
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--x0", type=int, default=16, help="west column of the lamp field")
    ap.add_argument("--top", type=int, default=-20, help="z of the field's northern row (it is 11 rows deep)")
    ap.add_argument("--gap", type=int, default=5, help="free columns between two digits")
    ap.add_argument("--view", choices=("north", "south"), default="north", help="where the reader stands")
    a = ap.parse_args()
    assert a.top + H - 1 < -5, "the digits must end north of the port row (z -5)"
    m = pads(a.x0, a.top, a.gap, a.view)
    check(m)
    here = os.path.dirname(os.path.abspath(__file__))
    out = os.path.join(here, "pico_disp.pads.json")
    rows = sorted(m.items(), key=lambda t: int(t[0][4:-1]))
    with open(out, "w", newline="\n") as f:
        f.write("{\n" + ",\n".join(f" {json.dumps(k)}: {json.dumps(v)}" for k, v in rows) + "\n}\n")
    with open(os.path.join(here, "..", "..", "tools", "mc", "labels", "pico_disp.labels.json"), "w", newline="\n") as f:
        json.dump(labels(m), f, indent=1)
        f.write("\n")
    xs, zs = [p[0] for p in m.values()], [p[1] for p in m.values()]
    print(f"{out}: 84 pads, x {min(xs)}..{max(xs)}, z {min(zs)}..{max(zs)}, read from the {a.view}")
    print(picture(m, None, a.view))
    print("\n  showing 1234:\n" + picture(m, "1234", a.view))


if __name__ == "__main__":
    main()
