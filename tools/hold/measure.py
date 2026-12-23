"""Predicted clock high from the clock-only route of every saved placement against the routed one
(docs/hold_pad.md section 1). python tools/hold/measure.py, with the clock-only dumps of
tools/hold/co_batch.py in tmp/co/clk and the routed runs in $RUNS (default tmp/r)."""
import glob, json, os, re, sys, statistics as st
import numpy as np
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import holdlib as H

OLD = os.environ.get("RUNS", "tmp/r")   # the routed runs: RUNS/<group>/<design>_s<seed>/{positions.json,metrics.json,flow.log}
DES = ["serv", "picorv32_macro", "pico_soc_rf", "sha256", "pico_tdma8n_rf"]
KS = [float(k) for k in os.environ.get("KS", "12,13,13.5,14,15,16").split(",")]

def truth(g, d, s):
    p = f"{OLD}/{g}/{d}_s{s}"
    try:
        q = json.load(open(p + "/metrics.json"))["qor"]
    except Exception:
        return None
    if q.get("period") is None:
        return None
    t = {k: q.get(k) for k in ("high", "reg2reg", "period", "gpl_sta", "gpl_hpwl", "route_hash", "wire_blocks", "repeaters")}
    log = open(p + "/flow.log", errors="replace").read()
    m = re.search(r"HOLD \(1 rt per gate, high \d+\).*worst pair (\d+)->(\d+)\.(\S+) path (\d+) rt \((\d+) gates\), clk (-?\d+)->(-?\d+)", log)
    if m:
        t["pair"] = (int(m[1]), int(m[2]), m[3], int(m[4]), int(m[5]), int(m[6]), int(m[7]))
    return t

rows = []
seen = set()
for g in ("before", "after", "k8", "r2"):
    for d in DES:
        for s in (1, 2, 3):
            f = f"tmp/co/clk/{g}_{d}_s{s}/hold.json"
            t = truth(g, d, s)
            if t is None or not os.path.exists(f):
                continue
            key = (d, t["route_hash"])
            if key in seen:
                continue
            seen.add(key)
            D = H.load(f)
            r = {"g": g, "d": d, "s": s, **t}
            clk = D["clk"]
            xs = np.array([D["cdist"][c] for c in clk], float); ys = np.array([clk[c] for c in clk], float)
            r["bpr"] = 1 / np.polyfit(xs, ys, 1)[0]
            r["clkmax"] = max(clk.values())
            r["unrouted"] = sum(1 for x in D["seq"] if not x[3])
            for k in KS:
                hi, wf, worst = H.plan(D, wire=lambda rec, kind, k=k: int((rec[6] if kind == "cap" else rec[5]) // k))
                r[f"h{k:g}"] = hi
                r[f"w{k:g}"] = worst
            # reg2reg from the clean clock and distance wires (does the clock route add to gpl's STA?)
            r["r2r_model"] = H.setup(D, wire=lambda rec, kind: int((rec[6] if kind == "cap" else rec[5]) // 13.5))
            # the pair that bound the real route, with the clean clock
            if "pair" in t:
                a, b = t["pair"][0], t["pair"][1]
                r["pclk"] = (clk.get(a), clk.get(b))
            rows.append(r)

def corr(a, b):
    a, b = np.array(a, float), np.array(b, float)
    if len(a) < 3 or a.std() == 0 or b.std() == 0:
        return float("nan")
    return float(np.corrcoef(a, b)[0, 1])

print(f"{len(rows)} routed placements with a clock-only route")
print("design          g      s | routed high reg2reg period | clean clock: blocks/rt, max arr | bound pair clk real -> clean | predicted high at k = " + " ".join(f"{k:g}" for k in KS))
for r in rows:
    pr = r.get("pair")
    pc = r.get("pclk")
    print(f"{r['d']:15s} {r['g']:6s} {r['s']} | {r['high']:4.0f} {r['reg2reg']:5.0f} {r['period']:5.0f} | {r['bpr']:5.2f} {r['clkmax']:4d} u{r['unrouted']} | "
          + (f"{pr[5]:3d}->{pr[6]:3d} : {pc[0]}->{pc[1]} (path {pr[3]} rt, {pr[4]} gates)" if pr and pc else "-") + " | " + " ".join(f"{r[f'h{k:g}']:4.0f}" for k in KS))
print()
print("correlation of the predicted high with the routed high, and of 1.10 x (gpl STA + predicted high) with the routed period")
print("design          n   " + " ".join(f"k={k:<5g}" for k in KS) + " |  period: " + " ".join(f"k={k:<5g}" for k in KS) + " | gpl STA alone")
pool = {k: ([], []) for k in KS}; poolp = {k: ([], []) for k in KS}; pg = ([], [])
for d in DES:
    rs = [r for r in rows if r["d"] == d]
    if len(rs) < 3:
        continue
    hc, pc = [], []
    mh = st.fmean(r["high"] for r in rs); mp = st.fmean(r["period"] for r in rs)
    for k in KS:
        ph = [r[f"h{k:g}"] for r in rs]; pp = [1.1 * (r["gpl_sta"] + r[f"h{k:g}"]) for r in rs]
        hc.append(corr(ph, [r["high"] for r in rs])); pc.append(corr(pp, [r["period"] for r in rs]))
        pool[k][0].extend(np.array(ph) / max(st.fmean(ph), 1e-9)); pool[k][1].extend(r["high"] / mh for r in rs)
        poolp[k][0].extend(np.array(pp) / st.fmean(pp)); poolp[k][1].extend(r["period"] / mp for r in rs)
    g = [r["gpl_sta"] for r in rs]
    pg[0].extend(np.array(g) / st.fmean(g)); pg[1].extend(r["period"] / mp for r in rs)
    print(f"{d:15s} {len(rs):2d}  " + " ".join(f"{c:+.2f}  " for c in hc) + " |          " + " ".join(f"{c:+.2f}  " for c in pc) + f" | {corr(g, [r['period'] for r in rs]):+.2f}")
print(f"{'pooled':15s} {len(rows):2d}  " + " ".join(f"{corr(*pool[k]):+.2f}  " for k in KS) + " |          " + " ".join(f"{corr(*poolp[k]):+.2f}  " for k in KS) + f" | {corr(*pg):+.2f}")
print()
print("mean predicted high / mean routed high per design:")
for d in DES:
    rs = [r for r in rows if r["d"] == d]
    if rs:
        print(f"  {d:15s} routed {st.fmean(r['high'] for r in rs):5.1f} (sd {st.pstdev([r['high'] for r in rs]):4.1f}) | " + " ".join(f"k={k:g}: {st.fmean(r[f'h{k:g}'] for r in rs):5.1f}" for k in KS))
print()
print("reg2reg: correlation with the routed reg2reg of gpl's STA, and of the STA on the clean clock with distance wires (k=13.5)")
a, b, c = [], [], []
for d in DES:
    rs = [r for r in rows if r["d"] == d]
    if len(rs) >= 3:
        R = [r["reg2reg"] for r in rs]; G = [r["gpl_sta"] for r in rs]; M = [r["r2r_model"] for r in rs]
        print(f"  {d:15s} gpl STA {corr(G, R):+.2f} (mean {st.fmean(G):5.1f})   clean clock + distance {corr(M, R):+.2f} (mean {st.fmean(M):5.1f})   routed mean {st.fmean(R):5.1f}")
        a.extend(np.array(R) / st.fmean(R)); b.extend(np.array(G) / st.fmean(G)); c.extend(np.array(M) / st.fmean(M))
print(f"  {'pooled':15s} gpl STA {corr(b, a):+.2f}   clean clock + distance {corr(c, a):+.2f}")
print()
print("pick: routed period of the placement each rule would pick out of a design's placements (lower is better)")
print("design          n  | best  mean  worst | gpl STA | STA + high k=13.5 | STA + high k=15 | model reg2reg + high k=13.5 | routed reg2reg + routed high floor")
tot = {}
for d in DES:
    rs = [r for r in rows if r["d"] == d]
    if len(rs) < 3:
        continue
    P = [r["period"] for r in rs]
    rules = {
        "sta": [r["gpl_sta"] for r in rs],
        "h13.5": [r["gpl_sta"] + r["h13.5"] for r in rs],
        "h15": [r["gpl_sta"] + r["h15"] for r in rs],
        "model": [r["r2r_model"] + r["h13.5"] for r in rs],
    }
    pick = {k: P[int(np.argmin(v))] for k, v in rules.items()}
    for k, v in pick.items():
        tot.setdefault(k, []).append(v / st.fmean(P))
    tot.setdefault("best", []).append(min(P) / st.fmean(P))
    cm = {k: corr(v, P) for k, v in rules.items()}
    print(f"{d:15s} {len(rs):2d} | {min(P):4.0f} {st.fmean(P):5.1f} {max(P):5.0f} | {pick['sta']:4.0f} ({cm['sta']:+.2f}) | {pick['h13.5']:4.0f} ({cm['h13.5']:+.2f}) | {pick['h15']:4.0f} ({cm['h15']:+.2f}) | {pick['model']:4.0f} ({cm['model']:+.2f})")
print("mean pick / mean period over the designs: " + ", ".join(f"{k} {st.fmean(v):.3f}" for k, v in tot.items()))
json.dump([{k: v for k, v in r.items()} for r in rows], open("tmp/measure.json", "w"), default=str)

# cost per candidate
import csv
try:
    cost = {}
    for row in csv.reader(open("tmp/co/clk/batch.tsv"), delimiter="\t"):
        g, d, s, rc, dt, one, tree = row
        cost.setdefault(d, []).append((float(dt), float(one), int(rc)))
    print()
    print("cost of one clock-only route (whole process: parse, legalise, grid, pin claims, route, hold plan, dump):")
    for d in DES:
        v = cost.get(d, [])
        if v:
            print(f"  {d:15s} n={len(v):2d} wall {st.fmean(x[0] for x in v):5.1f} s (max {max(x[0] for x in v):.1f}), peak commit {st.fmean(x[1] for x in v):5.0f} MB (max {max(x[1] for x in v):.0f}), non-zero exits {sum(1 for x in v if x[2])}")
except FileNotFoundError:
    pass
