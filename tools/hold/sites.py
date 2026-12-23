"""Where a routed design has room for delay of a capture pin's own: the cells of the pin's own branch that
may become a repeater (docs/hold_pad.md section 3.3).

    python tools/hold/sites.py HOLD.json ROUTES.txt OUT.json

HOLD.json: `diag.hold_dump` of a full route; ROUTES.txt: `diag.dump_routes` of the same route (same
placement, same settings; checked: the same repeaters on the same nets). A cell of a wire may become a
repeater by the rule of `burn_repair::Tree::site`: a flat straight-through cell on no other branch, no
repeater yet, and no cell behind it next to another cell of the net (the output would feed back). Counted
here on the pin's own branch only (from the pin back to the first cell another wire touches), and not
where a repeater of any net points into its side (it would lock).

OUT.json: {"cell:port": [sites, sites with no two adjacent, cells on the pin's own branch, repeaters
there already]}; a pin whose own cell is on another wire too has no branch of its own (0 cells).
"""
import json, sys
from collections import Counter, defaultdict

DIRS = {"North": (0, -1), "South": (0, 1), "West": (-1, 0), "East": (1, 0)}
CARD = ((1, 0), (-1, 0), (0, 1), (0, -1))


def load_routes(path):
    wires = defaultdict(list); reps = []; cells = {}
    for line in open(path):
        t = line.split()
        if not t:
            continue
        if t[0] == "W":
            wires[int(t[1])].append([tuple(map(int, c.split(","))) for c in t[2:]])
        elif t[0] == "R":
            reps.append((tuple(map(int, t[1].split(","))), t[2]))
        elif t[0] == "C":
            cells[int(t[1])] = (t[2], tuple(map(int, t[3].split(","))))
    return wires, reps, cells


def branch_sites(w, at, rep_front):
    """(sites as indices into w from the pin back, cells on the pin's own branch, repeaters there)"""
    if at[w[-1]] != 1:
        return [], 0, 0
    j0 = len(w) - 1                      # w[j0..] is on this wire alone
    while j0 > 0 and at[w[j0 - 1]] == 1:
        j0 -= 1
    sites = []
    d = set()                            # the cells behind the candidate
    bad = Counter()                      # cells of the net next to a cell of d, themselves not in d
    for j in range(len(w) - 2, max(j0, 1) - 1, -1):
        x = w[j + 1]
        d.add(x)
        bad.pop(x, None)
        for dx, dz in CARD:
            for dy in (-1, 0, 1):
                nb = (x[0] + dx, x[1] + dy, x[2] + dz)
                if nb not in d and at.get(nb, 0) > 0:
                    bad[nb] += 1
        a, c, b = w[j - 1], w[j], w[j + 1]
        tx, tz = c[0] - a[0], c[2] - a[2]
        flat = a[1] == c[1] == b[1] and (tx, tz) == (b[0] - c[0], b[2] - c[2])
        if not flat or c in rep_front or any(nb != c for nb in bad):
            continue
        # a repeater of any net beside it that points into it would lock it
        if any(rep_front.get(s) == c for s in ((c[0] + tz, c[1], c[2] + tx), (c[0] - tz, c[1], c[2] - tx))):
            continue
        sites.append(j)
    return sites, len(w) - j0, sum(1 for c in w[j0:] if c in rep_front)


def main(hold, routes, out):
    D = json.load(open(hold))
    wires, reps, cells = load_routes(routes)
    assert len(reps) == len(D["reps"]), f"not the same route: {len(reps)} repeaters in {routes}, {len(D['reps'])} in {hold}"
    # a repeater's `facing` is its input side (burn_repair), so its output is the cell on the other side
    rep_front = {p: (p[0] - DIRS[f][0], p[1], p[2] - DIRS[f][1]) for p, f in reps}
    cellsets = {n: set(c for w in ws for c in w) for n, ws in wires.items()}
    for i, r in enumerate(D["reps"]):
        assert r[0] < 0 or reps[i][0] in cellsets.get(r[0], ()), f"not the same route: repeater {i} at {reps[i][0]} is not on net {r[0]}"
    clock = set(D["clock_nets"])
    # the pin of (cell type, port) is the cell's origin plus an offset that every cell of the type shares:
    # the offset at which (nearly) every such pin finds the end of a wire of its net
    ends = {n: set(w[-1] for w in ws) for n, ws in wires.items()}
    votes = defaultdict(Counter); count = Counter()
    for cell, port, n, *_ in D["caps"]:
        ty, o = cells[cell]
        count[(ty, port)] += 1
        for e in ends.get(n, ()):
            votes[(ty, port)][(e[0] - o[0], e[1] - o[1], e[2] - o[2])] += 1
    offset = {}
    for k, v in votes.items():
        top = v.most_common(2)
        if top[0][1] >= 0.9 * count[k] and (len(top) == 1 or top[1][1] < top[0][1]):
            offset[k] = top[0][0]
    res = {}; unknown = Counter()
    trees = {}
    for cell, port, n, *_ in D["caps"]:
        ty, o = cells[cell]
        if n in clock:
            continue
        if (ty, port) not in offset or n not in wires:
            unknown[ty] += 1
            continue
        off = offset[(ty, port)]
        pin = (o[0] + off[0], o[1] + off[1], o[2] + off[2])
        if n not in trees:
            trees[n] = (Counter(c for w in wires[n] for c in w), {w[-1]: w for w in wires[n]})
        at, by_end = trees[n]
        w = by_end.get(pin)
        if w is None:
            unknown[ty] += 1
            continue
        sites, own, have = branch_sites(w, at, rep_front)
        apart = 0; last = None
        for j in sites:
            if last is None or last - j >= 2:
                apart += 1; last = j
        res[f"{cell}:{port}"] = [len(sites), apart, own, have]
    json.dump(res, open(out, "w"))
    n = len(res)
    print(f"{hold}: {len(D['caps'])} capture pins, {n} found at the end of a wire, {sum(unknown.values())} not {dict(unknown) if unknown else ''}")
    if n:
        h = Counter(min(v[0], 12) for v in res.values()); h2 = Counter(min(v[1], 8) for v in res.values())
        print("  cells that may become a repeater on the pin's own branch, pins by count 0 / 1 / ... / 12+: " + " / ".join(str(h[i]) for i in range(13)))
        print("  the same with no two adjacent, 0 / 1 / ... / 8+: " + " / ".join(str(h2[i]) for i in range(9)))
        ln = sorted(v[2] for v in res.values())
        print(f"  cells on the pin's own branch: median {ln[n // 2]}, 10% {ln[n // 10]}, 90% {ln[n * 9 // 10]}; no branch of its own (the pin's cell is on "
              f"another wire too): {sum(1 for v in res.values() if v[2] == 0)}; pins with a repeater on their own branch already: {sum(1 for v in res.values() if v[3])}")


if __name__ == "__main__":
    main(*sys.argv[1:4])
