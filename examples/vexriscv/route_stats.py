"""Offline route/placement statistics for the 3D-routing question.

Usage: python route_stats.py DUMP PROBLEM.json [TILE] [SYNTH.json]
  DUMP     AGNI_DUMP_ROUTES file (W/R/C lines, see src/main.rs dump_routes)
  PROBLEM  place-export problem (cell footprints w x d)
Prints: utilisation (cell footprint / placed bbox), wire cells per y layer,
net length distribution and the longest nets, detour (routed length / HPWL
of the endpoints the wire touches), a coarse tile congestion map (wire cells
per tile column over the 12 layers) and how much of the wire is spent on long
nets that stacking cells (shorter x/z distances) would shorten.
"""
import collections
import json
import sys

dump, prob = sys.argv[1], sys.argv[2]
TILE = int(sys.argv[3]) if len(sys.argv) > 3 else 128
names = {}
if len(sys.argv) > 4:  # yosys netnames: bit id -> shortest public name
    S = json.load(open(sys.argv[4]))
    for m in S["modules"].values():
        for nm, d in m.get("netnames", {}).items():
            for i, b in enumerate(d["bits"]):
                if isinstance(b, int):
                    lab = nm if len(d["bits"]) == 1 else "%s[%d]" % (nm, i)
                    if b not in names or (nm[0] != "$") > (names[b][0] != "$") or len(lab) < len(names[b]):
                        names[b] = lab
P = json.load(open(prob))
fp = {c["name"]: (c["w"], c["d"]) for c in P["cells"]}

nets = collections.defaultdict(list)
cells = []
reps = 0
for line in open(dump):
    t = line.split()
    if not t:
        continue
    if t[0] == "W":
        nets[int(t[1])].extend(tuple(map(int, c.split(","))) for c in t[2:])
    elif t[0] == "R":
        reps += 1
    elif t[0] == "C":
        x, y, z = map(int, t[3].split(","))
        cells.append((t[2], x, y, z, t[4] if len(t) > 4 else ""))

# placement utilisation
xs = [c[1] for c in cells]
zs = [c[3] for c in cells]
bx0, bx1, bz0, bz1 = min(xs), max(xs), min(zs), max(zs)
foot = sum(fp.get(c[4], (1, 1))[0] * fp.get(c[4], (1, 1))[1] for c in cells)
bbox = (bx1 - bx0 + 1) * (bz1 - bz0 + 1)
print("cells %d  bbox %dx%d = %d blocks^2  footprint %d  utilisation %.1f%%  (all at y=%s)"
      % (len(cells), bx1 - bx0 + 1, bz1 - bz0 + 1, bbox, foot, 100.0 * foot / bbox,
         sorted({c[2] for c in cells})))
print("cell y levels:", collections.Counter(c[2] for c in cells).most_common())

# wire volume per layer (unique cells per net)
lay = collections.Counter()
total = 0
lens = []
for n, cs in nets.items():
    u = set(cs)
    total += len(u)
    for c in u:
        lay[c[1]] += 1
    if u:
        hx = max(c[0] for c in u) - min(c[0] for c in u)
        hz = max(c[2] for c in u) - min(c[2] for c in u)
        lens.append((len(u), hx + hz, n))
print("routed nets %d  wire cells %d  repeaters %d" % (len(nets), total, reps))
print("wire cells per y layer:")
for y in sorted(lay):
    print("  y=%3d %9d  %5.1f%%" % (y, lay[y], 100.0 * lay[y] / total))
plane = (bx1 - bx0 + 1) * (bz1 - bz0 + 1)
print("layer fill (wire cells / bbox area): " + " ".join("y%d=%.2f%%" % (y, 100.0 * lay[y] / plane) for y in sorted(lay)))

lens.sort(reverse=True)
L = [l for l, _, _ in lens]
cum = 0
print("net length (wire cells): median %d  p90 %d  p99 %d  max %d" %
      (L[len(L) // 2], L[len(L) // 10], L[len(L) // 100], L[0]))
for frac in (0.01, 0.05, 0.10):
    k = max(1, int(len(L) * frac))
    print("  longest %4.0f%% of nets (%d) carry %.1f%% of all wire" % (100 * frac, k, 100.0 * sum(L[:k]) / total))
print("top 15 nets: (wire cells, bbox half-perimeter of the routed tree, net id)")
for l, h, n in lens[:15]:
    print("  %7d %6d  net %d %s" % (l, h, n, names.get(n, "")[:60]))
tot_h = sum(h for _, h, _ in lens)
print("sum of tree bbox HPWL %d vs wire cells %d -> wire/HPWL %.2f" % (tot_h, total, total / max(1, tot_h)))

# tile congestion: wire cells per TILE x TILE column, all layers
grid = collections.Counter()
cg = collections.Counter()
for n, cs in nets.items():
    for c in set(cs):
        grid[((c[0] - bx0) // TILE, (c[2] - bz0) // TILE)] += 1
for c in cells:
    w, d = fp.get(c[4], (1, 1))
    cg[((c[1] - bx0) // TILE, (c[3] - bz0) // TILE)] += w * d
nl = len(lay)
cap = TILE * TILE * nl
vals = sorted(grid.values(), reverse=True)
nx = (bx1 - bx0) // TILE + 1
nz = (bz1 - bz0) // TILE + 1
print("tile %dx%d (x %d layers = %d cells): %d tiles; wire fill max %.1f%%  p90 %.1f%%  median %.1f%%"
      % (TILE, TILE, nl, cap, nx * nz, 100.0 * vals[0] / cap, 100.0 * vals[len(vals) // 10] / cap,
         100.0 * vals[len(vals) // 2] / cap))
print("wire fill map (0-9 = tenths of the max tile; rows = z):")
mx = vals[0]
for tz in range(nz):
    print("  " + "".join(str(min(9, int(10 * grid[(tx, tz)] / mx))) if grid[(tx, tz)] else "." for tx in range(nx)))
print("cell footprint fill per tile (%% of tile area): max %.1f%%"
      % (100.0 * max(cg.values()) / (TILE * TILE)))
