#!/usr/bin/env python3
"""Static logic depth of a Yosys JSON netlist under the celllib delay model.

    python tools/synth/depth.py NETLIST.json [--top T] [--hop H] [--paths N] [--json OUT]
                                [--xor 3] [--mux 4]

Prints, for the combinational logic between sequential cells (flops, memories,
ports): the cell count by type, the padded cell mass, and the deepest path in
  levels   cells on the path
  gates    the sum of the cells' `delay_ticks` (src/celllib), rt
  gates+H  the same with H rt of wire for every cell-to-cell hop (default 2: a
           routed hop of a deep path is 2.2-2.5 rt, docs/routing_3d.md 5.6)
and the N deepest endpoints with their start and end registers. The numbers
are a screen for synthesis recipes (docs/synth_depth.md): no placement, no
clock, no setup time. `--json` writes them for the tables.
"""
import argparse
import collections
import json
import sys

# delay_ticks of the default large-design library (comparator XOR, standard MUX)
DELAY = {"$_NOT_": 1, "$_NAND_": 1, "$_OR_": 1, "$_AND_": 2, "$_NOR_": 2, "$_XOR_": 3, "$_MUX_": 4,
         "$_BUF_": 0}
# footprints (w, d) of the same library; flops are the falling-edge-launch cells
FOOT = {"$_NOT_": (1, 4), "$_NAND_": (3, 4), "$_OR_": (3, 4), "$_AND_": (3, 7), "$_NOR_": (3, 7),
        "$_XOR_": (7, 7), "$_MUX_": (9, 14), "$_DFF_P_": (5, 9), "$_DFFE_PP_": (9, 10)}
SPACING_X, ROW_PITCH = 8, 22
OUT_PINS = ("Y", "Q")
NONE = -10 ** 9


def is_seq(t):
    return t.startswith("$_DFF") or t.startswith("$mem") or t.startswith("$__AGNI_") or t.startswith("$_SDFF")


def load(path, top=None):
    d = json.load(open(path))
    mods = d["modules"]
    if top and top in mods:
        return top, mods[top]
    name = max(mods, key=lambda m: len(mods[m].get("cells", {})))
    return name, mods[name]


def analyse(path, top=None, hop=2, delay=DELAY, npaths=8):
    name, m = load(path, top)
    cells = {cn: c for cn, c in m["cells"].items() if c["type"] != "$scopeinfo"}
    types = collections.Counter(c["type"] for c in cells.values())
    # net -> driver cell / start label
    drv = {}
    label = {}
    for nn, n in m.get("netnames", {}).items():
        for i, b in enumerate(n["bits"]):
            if isinstance(b, int) and (b not in label or n.get("hide_name", 0) == 0 and label[b][1]):
                label[b] = ("%s[%d]" % (nn, i) if len(n["bits"]) > 1 else nn, n.get("hide_name", 0))
    in_bits = set()
    out_bits = {}
    for pn, p in m.get("ports", {}).items():
        for i, b in enumerate(p["bits"]):
            if not isinstance(b, int):
                continue
            if p["direction"] == "input":
                in_bits.add(b)
            else:
                out_bits[b] = "%s[%d]" % (pn, i)
    for cn, c in cells.items():
        pd = c.get("port_directions", {})
        for p, bits in c["connections"].items():
            out = pd.get(p) == "output" if pd else p in OUT_PINS
            if out:
                for b in bits:
                    if isinstance(b, int):
                        drv[b] = cn

    def ins(c):
        pd = c.get("port_directions", {})
        for p, bits in c["connections"].items():
            out = pd.get(p) == "output" if pd else p in OUT_PINS
            if not out:
                for b in bits:
                    if isinstance(b, int):
                        yield p, b

    # arrival at each comb cell output: (levels, gates, gates + hop), each maximised on its own;
    # the predecessor is kept for the gates+hop metric
    arr = {}
    src = {}
    order = []
    state = {}
    for root in cells:
        if is_seq(cells[root]["type"]) or root in state:
            continue
        stack = [(root, None)]
        while stack:
            cn, it = stack[-1]
            if it is None:
                state[cn] = 1
                it = iter([drv[b] for _, b in ins(cells[cn]) if b in drv and not is_seq(cells[drv[b]]["type"])])
                stack[-1] = (cn, it)
            nxt = next(it, None)
            if nxt is None:
                stack.pop()
                state[cn] = 2
                order.append(cn)
            elif nxt not in state:
                stack.append((nxt, None))
            elif state[nxt] == 1:
                raise SystemExit("combinational loop at %s" % nxt)
    for cn in order:
        c = cells[cn]
        dl = delay.get(c["type"])
        if dl is None:
            raise SystemExit("no delay for cell type %s" % c["type"])
        lv = g = gh = 0
        pred = None
        # the same gates+hop arrival by where the path starts: an input port / a sequential cell
        fi = fr = NONE
        for _, b in ins(c):
            s = drv.get(b)
            if s is None:
                if b in in_bits:
                    fi = max(fi, 0)
                continue
            if is_seq(cells[s]["type"]):
                fr = max(fr, 0)
                continue
            a = arr[s]
            lv = max(lv, a[0])
            g = max(g, a[1])
            if a[2] + hop > gh:
                gh, pred = a[2] + hop, s
            fi = max(fi, src[s][0] + hop)
            fr = max(fr, src[s][1] + hop)
        arr[cn] = (lv + 1, g + dl, gh + dl, pred)
        src[cn] = (fi + dl, fr + dl)

    # endpoints: sequential cell inputs (not the clock) and output ports
    ends = []
    # worst gates+hop by class of path: in2reg, reg2reg, in2out, reg2out
    cls = {"in2reg": 0, "reg2reg": 0, "in2out": 0, "reg2out": 0}
    for cn, c in cells.items():
        if not is_seq(c["type"]):
            continue
        for p, b in ins(c):
            if p in ("C", "CLK") or p.endswith("_CLK"):
                continue
            s = drv.get(b)
            if s is not None and not is_seq(cells[s]["type"]):
                ends.append((arr[s], s, "%s.%s" % (label.get(drv_q(c), (cn, 0))[0] if c["type"].startswith("$_DFF") else cn, p)))
                cls["in2reg"] = max(cls["in2reg"], src[s][0] + hop)
                cls["reg2reg"] = max(cls["reg2reg"], src[s][1] + hop)
    for b, pn in out_bits.items():
        s = drv.get(b)
        if s is not None and not is_seq(cells[s]["type"]):
            ends.append((arr[s], s, "port " + pn))
            cls["in2out"] = max(cls["in2out"], src[s][0] + hop)
            cls["reg2out"] = max(cls["reg2out"], src[s][1] + hop)

    def start_of(cn):
        # walk the gates+hop predecessors back to the first cell, name what feeds it
        n = 0
        while arr[cn][3] is not None:
            cn = arr[cn][3]
            n += 1
        srcs = []
        for _, b in ins(cells[cn]):
            s = drv.get(b)
            if s is None:
                srcs.append("in " + label.get(b, (str(b), 0))[0])
            else:
                srcs.append(label.get(b, (s, 0))[0])
        return ", ".join(sorted(set(srcs))[:2])

    res = {
        "top": name, "cells": len(cells), "types": dict(types),
        "seq": sum(v for t, v in types.items() if is_seq(t)),
        "mass": sum((FOOT[t][0] + SPACING_X) * ROW_PITCH * v for t, v in types.items() if t in FOOT),
        "levels": max((e[0][0] for e in ends), default=0),
        "gates": max((e[0][1] for e in ends), default=0),
        "gates_hop": max((e[0][2] + hop for e in ends), default=0),
        "hop": hop, "classes": cls,
    }
    ends.sort(key=lambda e: -e[0][2])
    res["paths"] = [{"end": e[2], "levels": e[0][0], "gates": e[0][1], "gates_hop": e[0][2] + hop,
                     "start": start_of(e[1])} for e in ends[:npaths]]
    # how many endpoints are within 10% / 25% of the worst (is the worst an outlier?)
    w = res["gates_hop"]
    res["ends"] = len(ends)
    res["ends_90"] = sum(1 for e in ends if e[0][2] + hop >= 0.9 * w)
    res["ends_75"] = sum(1 for e in ends if e[0][2] + hop >= 0.75 * w)
    hist = collections.Counter((e[0][2] + hop) // 20 * 20 for e in ends)
    res["hist20"] = {str(k): hist[k] for k in sorted(hist)}
    return res


def drv_q(c):
    for b in c["connections"].get("Q", []):
        if isinstance(b, int):
            return b
    return None


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("netlist", nargs="+")
    ap.add_argument("--top")
    ap.add_argument("--hop", type=int, default=2)
    ap.add_argument("--xor", type=int, default=3)
    ap.add_argument("--mux", type=int, default=4)
    ap.add_argument("--paths", type=int, default=8)
    ap.add_argument("--json")
    ap.add_argument("--brief", action="store_true")
    ap.add_argument("--io", action="store_true", help="also print the worst gates+hop by class of path")
    a = ap.parse_args()
    delay = dict(DELAY)
    delay["$_XOR_"], delay["$_MUX_"] = a.xor, a.mux
    sys.setrecursionlimit(100000)
    out = {}
    for p in a.netlist:
        r = analyse(p, a.top, a.hop, delay, a.paths)
        out[p] = r
        t = r["types"]
        short = " ".join("%s %d" % (k.strip("$_"), t[k]) for k in sorted(t))
        print("%s: %d cells (%d seq), mass %.2fM | levels %d, gates %d rt, gates+%d/hop %d rt | ends %d, within 10%% %d, 25%% %d"
              % (p, r["cells"], r["seq"], r["mass"] / 1e6, r["levels"], r["gates"], r["hop"], r["gates_hop"],
                 r["ends"], r["ends_90"], r["ends_75"]))
        if a.io:
            print("  gates+%d/hop by class: %s" % (r["hop"], ", ".join("%s %d" % kv for kv in r["classes"].items())))
        if not a.brief:
            print("  " + short)
            for q in r["paths"]:
                print("  %4d rt (%3d levels, %3d gates)  %s  <-  %s" % (q["gates_hop"], q["levels"], q["gates"], q["end"], q["start"]))
    if a.json:
        json.dump(out, open(a.json, "w"), indent=1)


if __name__ == "__main__":
    main()
