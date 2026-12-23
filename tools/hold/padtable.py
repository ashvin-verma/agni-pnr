"""Hold padding, paired: the same placement and route with and without `signoff.hold_pad`.
python tools/hold/padtable.py [GROUP ...]   (run dirs tmp/pf/GROUP/<srcgroup>_<design>_s<seed>)"""
import glob, json, math, os, re, sys, statistics as st
sys.path.insert(0, "tools/gpl")
from runs_table import load, bar

OLD = os.environ.get("RUNS", "tmp/r")   # the routed runs: RUNS/<group>/<design>_s<seed>/{positions.json,metrics.json,flow.log}
groups = sys.argv[1:] or ["pad"]
rows = []
for G in groups:
    for rd in sorted(glob.glob(f"tmp/pf/{G}/*")):
        name = os.path.basename(rd)
        m = re.match(r"(before|after|k8|r2)_(.+)_s(\d)$", name)
        if not m:
            continue
        g, d, s = m.groups()
        new = load(rd); old = load(f"{OLD}/{g}/{d}_s{s}")
        if new is None:
            print(f"{G} {name}: no metrics yet")
            continue
        log = open(rd + "/flow.log", errors="replace").read()
        padl = re.search(r"HOLD pad: .*", log)
        clk = re.search(r"CLOCK: raw STA (\d+) rt \(reg2reg (-?\d+) \+ launch (\d+), in2reg (-?\d+) \+ apply (\d+), clk2out (-?\d+), in2out (-?\d+)", log)
        rows.append((G, d, g, s, old, new, padl.group(0) if padl else "", clk.groups() if clk else None))
print("design          src    s | bar  | route same | period: before -> after (change) | high: before -> after | reg2reg: before -> after | pins / repeaters / rt added / short | wall s, peak MB")
agg = {}
for G, d, g, s, old, new, padl, clk in rows:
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
for (G, d), v in agg.items():
    print(f"{G} {d}: n={len(v)} mean period {st.fmean(a for a, _ in v):.0f} -> {st.fmean(b for _, b in v):.0f} ({100 * (st.fmean(b for _, b in v) / st.fmean(a for a, _ in v) - 1):+.1f}%)")
