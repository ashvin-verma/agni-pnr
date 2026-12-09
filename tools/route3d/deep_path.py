"""The deepest combinational path of a gpl placement (gate delays only) and how it is placed (analysis only).

usage: deep_path.py problem.json positions.json [tier_pitch]
Prints the path's gate delay, its hops, the pin-to-pin Manhattan run and the
layer changes along it: a stacked placement that splits the cells by net cut
alone can bounce a carry chain between layers (docs/routing_3d.md, section 5).
"""
import json
import sys

GATE_RT = {"$_NOT_": 1, "$_AND_": 2, "$_OR_": 1, "$_XOR_": 4, "$_MUX_": 4, "$_NAND_": 1, "$_NOR_": 2}


def main(problem, positions, pitch=12):
    P = json.load(open(problem))
    pos = json.load(open(positions))
    cells = P["cells"]
    n = len(cells)
    xy = [pos["cells"][c["name"]] for c in cells]
    xy = [(p[0], p[1]) if isinstance(p, list) else (p["x"], p["z"]) for p in xy]
    tier = [int(pos.get("tiers", {}).get(c["name"], 0)) for c in cells]
    seq = ["DFF" in c["type"] or "macro" in c for c in cells]
    delay = [0 if s else GATE_RT.get(c["type"], 2) for c, s in zip(cells, seq)]
    fan = [[] for _ in range(n)]  # driver cell -> (sink cell, driver pin, sink pin)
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
    # longest gate-delay path over combinational cells (flops and macros start and end paths)
    at = [delay[i] for i in range(n)]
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
    path = [end]
    hops = []
    while prev[path[-1]] is not None:
        c, dp, sp = prev[path[-1]]
        hops.append((c, dp, path[-1], sp))
        path.append(c)
    run = changes = levels = 0
    for c, dp, s, sp in hops:
        a, b = cells[c]["pins"][dp], cells[s]["pins"][sp]
        run += abs(xy[c][0] + a["x"] - xy[s][0] - b["x"]) + abs(xy[c][1] + a["z"] - xy[s][1] - b["z"])
        dt = abs(tier[c] - tier[s])
        changes += dt > 0
        levels += pitch * dt
    print(f"{problem}: deepest path {at[end]} rt of gates, {len(hops)} hops, run {run} blocks "
          f"({run / max(len(hops), 1):.1f} per hop), {changes} hops change layer ({levels} levels)")
    print("  layers along the path:", "".join(str(tier[c]) for c in reversed(path)))


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else 12)
