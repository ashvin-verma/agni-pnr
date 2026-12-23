"""Hold padding, paired: the same placement and route with and without `signoff.hold_pad`.
python tools/hold/padtable.py [GROUP ...]   (run dirs tmp/pf/GROUP/<srcgroup>_<design>_s<seed>)"""
import glob, json, math, os, re, sys, statistics as st
sys.path.insert(0, "tools/gpl")
from runs_table import load, bar

OLD = os.environ.get("RUNS", "tmp/r")   # the routed runs: RUNS/<group>/<design>_s<seed>/{positions.json,metrics.json,flow.log}
ROOT = {"tpu": os.environ.get("TPU_RUNS", "D:/agni-ops")}   # groups kept somewhere else
groups = sys.argv[1:] or ["pad"]
rows = []
for G in groups:
    for rd in sorted(glob.glob(f"tmp/pf/{G}/*")):
        name = os.path.basename(rd)
        m = re.match(r"(before|after|k8|r2|tpu)_(.+)_s(\d)$", name)
        if not m:
            continue
        g, d, s = m.groups()
        new = load(rd); old = load(f"{ROOT.get(g, OLD)}/{g}/{d}_s{s}")
        if new is None:
            print(f"{G} {name}: no metrics yet")
            continue
        log = open(rd + "/flow.log", errors="replace").read()
        padl = re.search(r"HOLD pad: .*", log)
        # the last one: a burnout repair round plans the clock again
        clk = re.findall(r"CLOCK: raw STA (\d+) rt \(reg2reg (-?\d+) \+ launch (\d+), in2reg (-?\d+) \+ apply (\d+), clk2out (-?\d+), in2out (-?\d+)", log)
        rep = re.findall(r"VAN.BURN.2 repair, round \d+ of at most \d+: (\d+) burnouts on (\d+) torches; (\d+) glitch filters", log)
        rows.append((G, d, g, s, old, new, padl.group(0) if padl else "", clk[-1] if clk else None, rep))
print("design          src    s | bar  | route same | period: before -> after (change) | high: before -> after | reg2reg: before -> after | pins / repeaters / rt added / short | wall s, peak MB")
agg = {}
tally = {"runs": 0, "on the full bar": 0, "same route": 0, "slower": 0, "same period": 0, "faster": 0, "reg2reg later": 0, "with a burnout repair round": 0}
for G, d, g, s, old, new, padl, clk, rep in rows:
    tally["runs"] += 1
    tally["on the full bar"] += bar(new) == "pass"
    tally["same route"] += old.get("route_hash") == new.get("route_hash")
    tally["with a burnout repair round"] += bool(rep)
    if old.get("period") and new.get("period"):
        tally["slower" if new["period"] > old["period"] else "same period" if new["period"] == old["period"] else "faster"] += 1
        tally["reg2reg later"] += (new.get("reg2reg") or 0) > (old.get("reg2reg") or 0)
    same = "yes" if old.get("route_hash") == new.get("route_hash") else f"NO"
    p0, p1 = old.get("period"), new.get("period")
    ch = f"{100 * (p1 / p0 - 1):+5.1f}%" if p0 and p1 else "  -  "
    if p0 and p1 and bar(new) == "pass":
        agg.setdefault((G, d), []).append((p0, p1))
    print(f"{d:15s} {g:6s} {s} | {bar(new):4s} | {same:3s} | {p0} -> {p1} ({ch}) | {old.get('high')} -> {new.get('high')} | {old.get('reg2reg')} -> {new.get('reg2reg')} | "
          f"{new.get('hold_pad_pins')} / {new.get('hold_pad_repeaters')} / {new.get('hold_pad_rt')} / {new.get('hold_pad_short')} | {new.get('wall_s')}, {new.get('peak_rss_mb')}")
    if clk:
        print(f"{'':27s} raw {clk[0]} = reg2reg {clk[1]} + launch {clk[2]}; in2reg {clk[3]} + apply {clk[4]}; clk2out {clk[5]}; in2out {clk[6]}")
    if padl:
        print(f"{'':27s} {padl[:230]}")
    for k, r in enumerate(rep):
        print(f"{'':27s} burnout repair round {k + 1}: {r[0]} burnouts on {r[1]} torches, {r[2]} glitch filters")
for (G, d), v in agg.items():
    print(f"{G} {d}: n={len(v)} mean period {st.fmean(a for a, _ in v):.0f} -> {st.fmean(b for _, b in v):.0f} ({100 * (st.fmean(b for _, b in v) / st.fmean(a for a, _ in v) - 1):+.1f}%)")
print("; ".join(f"{k} {v}" for k, v in tally.items()))
