"""Tier-crossing arcs of a stacked gpl placement: horizontal run D against climb H (analysis only).

usage: steep_arcs.py problem.json positions.json [tier_pitch]
An arc with D < H is steeper than a staircase (one level per block): it needs
a detour or a compact via (docs/routing_3d.md, phase 3 gate).
"""
import json
import sys


def main(problem, positions, pitch=12):
    P = json.load(open(problem))
    pos = json.load(open(positions))
    names = [c["name"] for c in P["cells"]]
    cells = pos["cells"]
    xy = [cells[n][:2] if isinstance(cells[n], list) else (cells[n]["x"], cells[n]["z"]) for n in names]
    tier = [int(pos.get("tiers", {}).get(n, 0)) for n in names]
    nets = cross = arcs = steep = 0
    span = {}
    ratio = {}
    for net in P["nets"]:
        eps = [e[0] for e in net["eps"] if e[0] >= 0]
        if len(eps) < 2:
            continue
        nets += 1
        ts = [tier[c] for c in eps]
        sp = max(ts) - min(ts)
        span[sp] = span.get(sp, 0) + 1
        if sp == 0 or len(eps) > 64:
            continue
        cross += 1
        d = eps[0]
        for s in eps[1:]:
            dt = abs(tier[d] - tier[s])
            if dt == 0:
                continue
            run = abs(xy[d][0] - xy[s][0]) + abs(xy[d][1] - xy[s][1])
            arcs += 1
            steep += run < pitch * dt
            b = min(int(2 * run / (pitch * dt)), 8)
            ratio[b] = ratio.get(b, 0) + 1
    print(f"{nets} nets, by tier span {sorted(span.items())}")
    print(f"{cross} crossing nets (<= 64 pins), {arcs} crossing arcs from the first endpoint, {steep} steep (D < H) = {100 * steep / max(arcs, 1):.1f}%")
    print("D/H in halves (last = 4 or more):", sorted(ratio.items()))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else 12)
