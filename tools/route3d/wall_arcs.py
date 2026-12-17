"""Macro bodies inside the stack against a gpl placement (analysis only; docs/routing_3d.md section 5.6).

usage: wall_arcs.py problem.json positions.json
Per body, the driver -> sink connections it forces round, before legalization:
  through: ends on layers on opposite sides of the body's layer, both inside its
           footprint (they have to leave it to change layer);
  plane:   both ends in the body's own layer, across the footprint in one axis and
           inside its extent in the other (they go round the nearer end).
Forced detour = 2 x (room to the nearest footprint edge + 1). The same counts as
gpl's "[gpl] walls:" line and as `diag.wall_report` after routing.
"""
import json
import sys


def main(problem, positions):
    P = json.load(open(problem))
    pos = json.load(open(positions))
    cells, nets = P["cells"], P["nets"]
    xy = [pos["cells"][c["name"]] for c in cells]
    layer = [int(pos.get("tiers", {}).get(c["name"], 0)) for c in cells]
    bodies = []
    for i, c in enumerate(cells):
        m = c.get("macro")
        if m and m.get("tier", 0) > 0 and int(m.get("layer", 0)) >= 1:
            bodies.append((i, int(m["layer"]) - 1, xy[i][0], xy[i][1], xy[i][0] + c["w"], xy[i][1] + c["d"]))
    if not bodies:
        print("no macro body inside the stack")
        return
    span = {}
    # per body: straddling, through, its detour, its distance, in the layer, plane, its detour, its distance
    rows = {b[0]: [0, 0, 0.0, 0.0, 0, 0, 0.0, 0.0] for b in bodies}
    arcs = 0
    for net in nets:
        drv = None
        for k, (ci, pi) in enumerate(net["eps"]):
            if ci >= 0 and cells[ci]["pins"][pi]["dir"] == "out":
                drv = k
        if drv is None:
            continue
        dc, dp = net["eps"][drv]
        a = (xy[dc][0] + cells[dc]["pins"][dp]["x"], xy[dc][1] + cells[dc]["pins"][dp]["z"])
        for k, (ci, pi) in enumerate(net["eps"]):
            if k == drv or ci < 0:
                continue
            arcs += 1
            lo, hi = min(layer[dc], layer[ci]), max(layer[dc], layer[ci])
            span[hi - lo] = span.get(hi - lo, 0) + 1
            b = (xy[ci][0] + cells[ci]["pins"][pi]["x"], xy[ci][1] + cells[ci]["pins"][pi]["z"])
            bx0, bx1, bz0, bz1 = min(a[0], b[0]), max(a[0], b[0]), min(a[1], b[1]), max(a[1], b[1])
            dist = bx1 - bx0 + bz1 - bz0
            for (m, lb, x0, z0, x1, z1) in bodies:
                if dc == m or ci == m:
                    continue
                r = rows[m]
                ex, ez = min(bx0 - x0, x1 - bx1), min(bz0 - z0, z1 - bz1)
                if lo < lb < hi:
                    r[0] += 1
                    e = min(ex, ez)
                    if e >= 0:
                        r[1] += 1
                        r[2] += 2 * (e + 1)
                        r[3] += dist
                elif lo == hi == lb:
                    r[4] += 1
                    e = max(ez if bx0 < x0 and bx1 > x1 else -1.0, ex if bz0 < z0 and bz1 > z1 else -1.0)
                    if e >= 0:
                        r[5] += 1
                        r[6] += 2 * (e + 1)
                        r[7] += dist
    print(f"{arcs} cell-driven connections, by layer span {sorted(span.items())}")
    tot = [0.0] * 8
    for (m, lb, x0, z0, x1, z1) in bodies:
        r = rows[m]
        tot = [t + v for t, v in zip(tot, r)]
        print(f"body {cells[m]['name']} in layer {lb}, {x1 - x0:.0f} x {z1 - z0:.0f} at ({x0:.0f}, {z0:.0f}): "
              f"{r[0]} connections straddle its layer, {r[1]} through its footprint (forced detour {r[2]:.0f} blocks, "
              f"their distance {r[3]:.0f}); {r[4]} in its layer, {r[5]} across it ({r[6]:.0f} blocks, distance {r[7]:.0f})")
    print(f"total: {tot[0]:.0f} straddle a body's layer, {tot[1]:.0f} through a footprint (forced detour {tot[2]:.0f} "
          f"blocks, their distance {tot[3]:.0f}); {tot[4]:.0f} in a body's layer, {tot[5]:.0f} across it "
          f"({tot[6]:.0f} blocks, distance {tot[7]:.0f})")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
