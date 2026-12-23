#!/usr/bin/env python3
"""Before / after tables of routed flow runs for docs/synth_depth.md.

    python tools/synth/runs_table.py [--rows] [--floors] [--common] [--order DESIGN,...] LABEL=RUNS_DIR [LABEL=RUNS_DIR ...]

RUNS_DIR holds one run directory per run, named <design>_s<seed> (`agni-pnr flow --run-dir`).
Prints, per design, one line per LABEL: the seeds' periods and the medians of raw STA, reg2reg,
clock high, period, cells, blocks, die, place-and-route seconds, hard-pass failures and how many
runs meet the full bar (0 failed nets, 0 HARD DRC, 0 router / hold violations, lockstep clean,
0 burnouts, LVS PASS, CHECK PASS). `--common` keeps, per design, only the seeds that every LABEL
has (a LABEL may be given for several directories). `--rows` also prints every run; `--floors` the timing floors of
runs made with `signoff.timing_report` (raw period with no wire delay / no gate delay / no skew, and
what the 12 worst endpoints are made of).
"""
import json
import os
import re
import statistics
import sys

ZERO = ["failed_nets", "drc_hard", "router_violations", "hold_violations", "lockstep_wrong", "burnouts"]


def load(d):
    f = os.path.join(d, "metrics.json")
    if not os.path.exists(f):
        return None
    m = json.load(open(f))
    q = dict(m.get("qor") or {})
    q["status"], q["wall_s"], q["peak_rss_mb"] = m.get("status"), m.get("wall_s"), m.get("peak_rss_mb")
    log = os.path.join(d, "flow.log")
    if os.path.exists(log):
        t = open(log, errors="replace").read()
        x = re.findall(r"^STA: reg2reg=(\d+) in2reg=(\d+) clk2out=(\d+) clk_arrival=(\d+)\.\.(\d+)", t, re.M)
        if x:
            q["in2reg"], q["clk2out"], q["clk_last"] = int(x[-1][1]), int(x[-1][2]), int(x[-1][4])
        x = re.findall(r"in2reg \d+ \+ apply (\d+)", t)
        if x:
            q["apply"] = int(x[-1])
        # signoff.timing_report: what the raw period would be without wire / without gate delay,
        # and the make-up of the 12 worst endpoints
        x = re.findall(r"^TIMING floors.*?zero skew (\d+).*?zero wire (\d+) \| zero gate delay (\d+) \| gates only (\d+)", t, re.M)
        if x:
            q["zero_skew"], q["zero_wire"], q["zero_gate"], q["gates_only"] = map(int, x[-1])
        x = re.findall(r"^TIMING mean of worst 12: high (\d+) skew (-?[\d.]+) gates ([\d.]+) \(([\d.]+)\) wire ([\d.]+) \(dist (\d+)\)", t, re.M)
        if x:
            q["w12_skew"], q["w12_gates"], q["w12_levels"], q["w12_wire"], q["w12_dist"] = map(float, x[-1][1:])
    return q


def bar(q):
    bad = [k for k in ZERO if q.get(k) not in (0,)]
    if q.get("check") != "PASS":
        bad.append("check")
    if q.get("lvs") != "PASS":
        bad.append("lvs")
    if q.get("status") != "ok":
        bad.append("status")
    return not bad, ",".join(bad)


def med(v):
    v = [x for x in v if x is not None]
    return statistics.median(v) if v else None


def f(v, k=False):
    if v is None:
        return "-"
    if k:
        return "%.2fM" % (v / 1e6)
    return "%d" % round(v)


def main():
    args = sys.argv[1:]
    rows = "--rows" in args
    floors = "--floors" in args
    order = []
    if "--order" in args:
        i = args.index("--order")
        order = args[i + 1].split(",")
        del args[i:i + 2]
    common = "--common" in args
    args = [a for a in args if a not in ("--rows", "--floors", "--common")]
    groups = []
    for a in args:
        label, d = a.split("=", 1)
        # a LABEL given twice is one group over both directories (the first run of a seed counts)
        runs = next((r for l, r in groups if l == label), None)
        if runs is None:
            runs = {}
            groups.append((label, runs))
        for name in sorted(os.listdir(d)):
            m = re.fullmatch(r"(.+)_s(\d+)", name)
            q = load(os.path.join(d, name)) if m else None
            if q and int(m.group(2)) not in [s for s, _ in runs.get(m.group(1), [])]:
                runs.setdefault(m.group(1), []).append((int(m.group(2)), q))
    for _, runs in groups:
        for d in runs:
            runs[d].sort(key=lambda x: x[0])
    if common:
        # only the seeds every LABEL has for the design, so that medians compare like with like
        for d in {d for _, runs in groups for d in runs}:
            have = [set(s for s, _ in runs[d]) for _, runs in groups if d in runs]
            keep = set.intersection(*have)
            for _, runs in groups:
                if d in runs:
                    runs[d] = [x for x in runs[d] if x[0] in keep]
    designs = []
    for _, runs in groups:
        for d in runs:
            if d not in designs:
                designs.append(d)
    designs.sort(key=lambda d: order.index(d) if d in order else len(order))
    if rows:
        print("| design | synthesis | seed | bar | raw STA | reg2reg | high | in2reg + apply | clk2out | period | cells | blocks | die | hard-pass failed | route s | peak MB |")
        print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
        for d in designs:
            for label, runs in groups:
                for seed, q in runs.get(d, []):
                    ok, why = bar(q)
                    io = "%s + %s" % (f(q.get("in2reg")), f(q.get("apply"))) if q.get("in2reg") is not None else "-"
                    print("| %s | %s | %d | %s | %s | %s | %s | %s | %s | **%s** | %s | %s | %s | %s | %s | %s |" % (
                        d, label, seed, "pass" if ok else "**FAIL** " + why, f(q.get("raw_period")), f(q.get("reg2reg")),
                        f(q.get("high")), io, f(q.get("clk2out")), f(q.get("period")), f(q.get("cells")),
                        f(q.get("blocks"), True), q.get("die", "-"), f(q.get("hard_failed")), f(q.get("pnr_s")),
                        f(q.get("peak_rss_mb"))))
        print()
    if floors:
        print("| design | synthesis | runs | raw STA | with no wire delay | with no gate delay | with no skew | worst 12 endpoints: gates rt (levels) | wire rt (blocks) | skew rt |")
        print("|---|---|---|---|---|---|---|---|---|---|")
        for d in designs:
            for label, runs in groups:
                qs = [q for _, q in runs.get(d, []) if q.get("zero_wire") is not None]
                if not qs:
                    continue
                m = lambda k: med([q.get(k) for q in qs])
                print("| %s | %s | %d | %s | %s | %s | %s | %s (%s) | %s (%s) | %s |" % (
                    d, label, len(qs), f(m("raw_period")), f(m("zero_wire")), f(m("zero_gate")), f(m("zero_skew")),
                    f(m("w12_gates")), f(m("w12_levels")), f(m("w12_wire")), f(m("w12_dist")), f(m("w12_skew"))))
        print()
    print("| design | synthesis | period by seed | period | raw STA | reg2reg | high | cells | blocks | die | hard-pass failed | route s | bar |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for d in designs:
        base = None
        for label, runs in groups:
            rs = runs.get(d, [])
            if not rs:
                continue
            good = [q for _, q in rs if bar(q)[0]]
            p = med([q.get("period") for q in good])
            if base is None:
                base = p
            ratio = "" if p is None or base in (None, p) else " (%.2fx)" % (p / base)
            dies = sorted({q.get("die", "-") for _, q in rs})
            print("| %s | %s | %s | **%s**%s | %s | %s | %s | %s | %s | %s | %s | %s | %d/%d |" % (
                d, label, " / ".join(f(q.get("period")) if bar(q)[0] else "fail" for _, q in rs), f(p), ratio,
                f(med([q.get("raw_period") for q in good])), f(med([q.get("reg2reg") for q in good])),
                f(med([q.get("high") for q in good])), f(med([q.get("cells") for _, q in rs])),
                f(med([q.get("blocks") for q in good]), True), " ".join(dies), f(med([q.get("hard_failed") for _, q in rs])),
                f(med([q.get("pnr_s") for q in good])), len(good), len(rs)))


if __name__ == "__main__":
    main()
