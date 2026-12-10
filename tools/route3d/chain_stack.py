"""Stack the deepest combinational path of a gpl placement into columns (experiment, docs/routing_3d.md 5.6).

usage: chain_stack.py problem.json positions.json out.json [paths [satellite_net [rows_per_column]]]
       chain_stack.py problem.json - pins.json [paths [rows_per_column [room]]]     (pins for `gpl.py --pin`)

A cell's inputs are on its north edge and its output on its south edge, so the
only hop that needs no repeater is to a sink in the next row south with the pins
in one column (row pitch - cell depth + 1 blocks of wire). This rewrites the
positions of the cells of the `paths` deepest paths that share no cell (gate
delays only, as deep_path.py) so that each one stands in the row under its
driver, pins aligned; a column that reaches the last row continues at the top of
the next column. The other cells of a path cell's nets of at most
`satellite_net` endpoints (a counter bit's flop and XOR gates) stand east of it
in its row. Every other cell keeps its gpl position; the legalizer
(`place.init`) resolves the overlaps.
Uniform row pitch only (not `place.row_classes`).
"""
import json
import math
import sys

GATE_RT = {"$_NOT_": 1, "$_AND_": 2, "$_OR_": 1, "$_XOR_": 4, "$_MUX_": 4, "$_NAND_": 1, "$_NOR_": 2}


def deepest_path(P, skip=()):
    """[(cell, input pin index or None, output pin index or None)] from the path's first gate to its last.
    Cells in `skip` end paths like flops do (for the next deepest path that shares no cell)."""
    cells = P["cells"]
    n = len(cells)
    seq = ["DFF" in c["type"] or "macro" in c or i in skip for i, c in enumerate(cells)]
    delay = [0 if s else GATE_RT.get(c["type"], 2) for c, s in zip(cells, seq)]
    fan = [[] for _ in range(n)]
    indeg = [0] * n
    for net in P["nets"]:
        drv = None
        for k, (ci, pi) in enumerate(net["eps"]):
            if ci >= 0 and cells[ci]["pins"][pi]["dir"] == "out":
                drv = k
        if drv is None:
            continue
        dc, dp = net["eps"][drv]
        for k, (ci, pi) in enumerate(net["eps"]):
            if k != drv and ci >= 0:
                fan[dc].append((ci, dp, pi))
                if not seq[ci] and not seq[dc]:
                    indeg[ci] += 1
    at = list(delay)
    prev = [None] * n
    order = [i for i in range(n) if not seq[i] and indeg[i] == 0]
    for c in order:
        for (s, dp, sp) in fan[c]:
            if seq[s]:
                continue
            if at[c] + delay[s] > at[s]:
                at[s] = at[c] + delay[s]
                prev[s] = (c, dp, sp)
            indeg[s] -= 1
            if indeg[s] == 0:
                order.append(s)
    end = max((i for i in range(n) if not seq[i]), key=lambda i: at[i])
    depth = at[end]
    path = [(end, None, None)]
    while prev[path[-1][0]] is not None:
        c, dp, sp = prev[path[-1][0]]
        s, _, so = path[-1]
        path[-1] = (s, sp, so)
        path.append((c, None, dp))
    path.reverse()
    return path, depth


def main(problem, positions, out, k_paths=1, sat_net=6, per_col=0):
    P = json.load(open(problem))
    pos = json.load(open(positions))
    if "row_classes" in P:
        sys.exit("chain_stack: uniform row pitch only")
    cells = P["cells"]
    pitch = P["row_pitch"]
    W, Z = P["area"]["x"], P["area"]["z"]
    sx = P["spacing"]["x"]
    rows = (Z - P["max_depth"]) // pitch + 1
    xy = pos["cells"]
    tiers = pos.get("tiers")
    cell_nets = [[] for _ in cells]
    for ni, net in enumerate(P["nets"]):
        for ci, _ in net["eps"]:
            if ci >= 0:
                cell_nets[ci].append(ni)
    # the k deepest paths that share no cell
    paths, on_path = [], set()
    for _ in range(k_paths):
        path, depth = deepest_path(P, on_path)
        on_path.update(c for c, _, _ in path)
        paths.append((path, depth))
    taken = set(on_path)
    blocks = {}  # layer -> [(x0, x1)] of the columns already laid out
    for path, depth in paths:
        n = len(path)
        ncol = math.ceil(n / (per_col or rows))
        per = math.ceil(n / ncol)
        names = [cells[c]["name"] for c, _, _ in path]
        cx = sum(xy[m][0] for m in names) / n
        cz = sum(xy[m][1] for m in names) / n
        layer = 0
        if tiers is not None:
            ls = [tiers[m] for m in names]
            layer = max(set(ls), key=ls.count)
        # satellites: the other cells of a path cell's small nets stand east of it in its row
        sats = []
        for c, _, _ in path:
            mine = []
            for ni in cell_nets[c]:
                eps = P["nets"][ni]["eps"]
                if len(eps) > sat_net:
                    continue
                for ci, _ in eps:
                    if ci >= 0 and ci not in taken and "macro" not in cells[ci] and len(mine) < 6:
                        taken.add(ci)
                        mine.append(ci)
            sats.append(mine)
        chain_w = max(cells[c]["w"] for c, _, _ in path) + sx + 1
        colw = chain_w + max((sum(cells[m]["w"] + sx for m in ms) for ms in sats), default=0) + sx
        width = colw * ncol
        x0 = min(max(cx - width / 2, sx), W - width - sx)
        # beside the columns already on this layer: the free place nearest the path's own
        free = [x for x in range(sx, int(W - width - sx) + 1, 4)
                if all(x >= b or x + width <= a for (a, b) in blocks.get(layer, []))]
        if not free:
            sys.exit(f"chain_stack: the columns of {len(blocks.get(layer, [])) + 1} paths ({width} wide) "
                     f"do not fit layer {layer}")
        x0 = min(free, key=lambda x: abs(x - x0))
        blocks.setdefault(layer, []).append((x0, x0 + width))
        r0 = min(max(round(cz / pitch - per / 2), 0), rows - per)
        moved = off_layer = 0
        pin_x = None  # x of the previous cell's output pin
        for k, (c, ip, op) in enumerate(path):
            col, r = divmod(k, per)
            cell = cells[c]
            base = x0 + col * colw
            if r == 0 or pin_x is None or ip is None:
                x = base
            else:
                x = pin_x - cell["pins"][ip]["x"]
            z = (r0 + r) * pitch
            o = xy[cell["name"]]
            moved += abs(o[0] - x) + abs(o[1] - z)
            xy[cell["name"]] = [float(x), float(z)]
            if tiers is not None:
                tiers[cell["name"]] = layer
            pin_x = x + cell["pins"][op]["x"] if op is not None else None
            sxo = base + chain_w
            for m in sats[k]:
                xy[cells[m]["name"]] = [float(sxo), float(z)]
                sxo += cells[m]["w"] + sx
                off_layer += tiers is not None and tiers[cells[m]["name"]] != layer
        print(f"chain_stack: path of {depth} rt, {n} cells, in {ncol} columns of {per} rows from row {r0}, "
              f"x {x0:.0f}..{x0 + width:.0f}, layer {layer}; mean move {moved / n:.0f} blocks; "
              f"{sum(len(m) for m in sats)} satellites ({off_layer} on other layers)")
    json.dump(pos, open(out, "w"))


def pins(problem, out, k_paths=1, per_col=0, room=5):
    """Pins for `gpl.py --pin`: the columns of the k deepest paths, before any placement. Path k stands on
    layer k of the middle-out order, the paths of a layer side by side in x; `room` padded cells are
    left free east of every column for the cells gpl puts next to it."""
    P = json.load(open(problem))
    if "row_classes" in P:
        sys.exit("chain_stack: uniform row pitch only")
    cells = P["cells"]
    pitch, W, Z, sx = P["row_pitch"], P["area"]["x"], P["area"]["z"], P["spacing"]["x"]
    rows = (Z - P["max_depth"]) // pitch + 1
    tiers = int(P.get("tiers", 1))
    order = sorted(range(tiers), key=lambda t: abs(t - (tiers - 1) / 2))
    paths, on_path = [], set()
    for _ in range(k_paths):
        path, depth = deepest_path(P, on_path)
        on_path.update(c for c, _, _ in path)
        paths.append((path, depth))
    per_layer = [sum(1 for k in range(k_paths) if k % tiers == l) for l in range(tiers)]
    res = {}
    for k, (path, depth) in enumerate(paths):
        n = len(path)
        ncol = math.ceil(n / (per_col or rows))
        per = math.ceil(n / ncol)
        chain_w = max(cells[c]["w"] for c, _, _ in path) + sx + 1
        colw = chain_w + room * 12
        width = colw * ncol
        slot = W / per_layer[k % tiers]
        x0 = min(max((k // tiers + 0.5) * slot - width / 2, sx), W - width - sx)
        r0 = (rows - per) // 2
        pin_x = None
        for i, (c, ip, op) in enumerate(path):
            col, r = divmod(i, per)
            cell = cells[c]
            x = x0 + col * colw if (r == 0 or pin_x is None or ip is None) else pin_x - cell["pins"][ip]["x"]
            res[cell["name"]] = [float(x), float((r0 + r) * pitch)] + ([order[k % tiers]] if tiers > 1 else [])
            pin_x = x + cell["pins"][op]["x"] if op is not None else None
        print(f"chain_stack: path of {depth} rt, {n} cells, pinned in {ncol} columns of {per} rows from row {r0}, "
              f"x {x0:.0f}..{x0 + width:.0f}, layer {order[k % tiers]}")
    json.dump(res, open(out, "w"))


if __name__ == "__main__":
    a = sys.argv
    if a[2] == "-":
        pins(a[1], a[3], *(int(v) for v in a[4:7]))
    else:
        main(a[1], a[2], a[3], *(int(v) for v in a[4:7]))
