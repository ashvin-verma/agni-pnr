#!/usr/bin/env python3
"""Table of routed flow runs, and how well gpl's placement STA predicts them (docs/gpl.md).

    python tools/gpl/runs_table.py RUNS_DIR [RUNS_DIR ...]

RUNS_DIR holds one run directory per run (`agni-pnr flow --run-dir RUNS_DIR/<design>_s<seed>`).
Prints one row per run with the full bar (failed nets, HARD DRC, router and hold violations,
lockstep, CHECK, burnouts, LVS), the period and gpl's own numbers, the medians per group and
design, and per design the correlation of gpl's placement STA period with the routed reg2reg
and period over all the runs given.
"""
import json
import os
import re
import statistics
import sys


def load(run_dir):
    f = os.path.join(run_dir, "metrics.json")
    if not os.path.exists(f):
        return None
    m = json.load(open(f))
    q = dict(m.get("qor") or {})
    q["status"], q["wall_s"], q["peak_rss_mb"] = m.get("status"), m.get("wall_s"), m.get("peak_rss_mb")
    log = os.path.join(run_dir, "gpl.log")
    if os.path.exists(log):
        t = open(log).read()
        for k, pat in (("gpl_sta", r"placement STA period \(.*\): (\d+)"), ("gpl_hpwl", r"done: HPWL (\d+)"),
                       ("gpl_iters", r"done: HPWL \S+ overflow \S+ iters (\d+)"), ("lambda0", r"lambda0=(\S+)"),
                       ("gpl_time", r"done: .* time (\S+)s")):
            x = re.findall(pat, t)
            if x and k not in q:
                q[k] = float(x[-1])
    return q


def bar(q):
    """The full bar: every count zero, CHECK and LVS PASS."""
    zero = ["failed_nets", "drc_hard", "router_violations", "hold_violations", "lockstep_wrong", "burnouts"]
    bad = [k for k in zero if q.get(k) not in (0, None)]
    missing = [k for k in zero if q.get(k) is None]
    if q.get("check") != "PASS":
        bad.append(f"check={q.get('check')}")
    if q.get("lvs") not in ("PASS", None):
        bad.append(f"lvs={q.get('lvs')}")
    if q.get("status") != "ok":
        bad.append(f"status={q.get('status')}")
    return "pass" if not bad and not missing else ("FAIL " + ",".join(bad) if bad else "? no " + ",".join(missing))


def corr(a, b):
    if len(a) < 3 or len(set(a)) < 2 or len(set(b)) < 2:
        return None
    return statistics.correlation(a, b)


def main():
    runs = []
    for g in sys.argv[1:]:
        for d in sorted(os.listdir(g)):
            m = re.fullmatch(r"(.+)_s(\d+)", d)
            q = load(os.path.join(g, d)) if m else None
            if q is None:
                continue
            q.update(group=os.path.basename(os.path.normpath(g)), design=m.group(1), seed=int(m.group(2)))
            runs.append(q)
    f = lambda v, n=0: "-" if v is None else (f"{v:.{n}f}" if isinstance(v, (int, float)) else str(v))
    print("| group | design | seed | bar | failed / hard-pass | HARD / router / hold | lockstep | burnouts | LVS | "
          "reg2reg | high | period | blocks | gpl STA | gpl HPWL | gpl s | route state | wall s |")
    print("|" + "---|" * 18)
    for q in runs:
        print(f"| {q['group']} | {q['design']} | {q['seed']} | {bar(q)} | {f(q.get('failed_nets'))} / {f(q.get('hard_failed'))} | "
              f"{f(q.get('drc_hard'))} / {f(q.get('router_violations'))} / {f(q.get('hold_violations'))} | "
              f"{f(q.get('lockstep_wrong'))} | {f(q.get('burnouts'))} | {f(q.get('lvs'))} | {f(q.get('reg2reg'))} | "
              f"{f(q.get('high'))} | **{f(q.get('period'))}** | {f(q.get('blocks'))} | {f(q.get('gpl_sta'))} | "
              f"{f(q.get('gpl_hpwl'))} | {f(q.get('gpl_s'))} | {str(q.get('route_state_hash'))[:8]} | {f(q.get('wall_s'))} |")
    print()
    print("| group | design | runs passing | period median (each) | reg2reg median | blocks median | gpl STA median | gpl s |")
    print("|---|---|---|---|---|---|---|---|")
    keys = sorted({(q["design"], q["group"]) for q in runs})
    med = lambda v: "-" if not v else f"{statistics.median(v):.0f}"
    for d, g in keys:
        rs = [q for q in runs if q["design"] == d and q["group"] == g]
        ok = [q for q in rs if bar(q) == "pass"]
        per = [q["period"] for q in rs if q.get("period") is not None]
        print(f"| {g} | {d} | {len(ok)}/{len(rs)} | **{med(per)}** ({' / '.join(f(p) for p in per)}) | "
              f"{med([q['reg2reg'] for q in rs if q.get('reg2reg') is not None])} | "
              f"{med([q['blocks'] for q in rs if q.get('blocks') is not None])} | "
              f"{med([q['gpl_sta'] for q in rs if q.get('gpl_sta') is not None])} | "
              f"{med([q['gpl_s'] for q in rs if q.get('gpl_s') is not None])} |")
    print()
    print("| design | runs | corr(gpl STA, reg2reg) | corr(gpl STA, period) | corr(gpl HPWL, blocks) |")
    print("|---|---|---|---|---|")
    for d in sorted({q["design"] for q in runs}):
        rs = [q for q in runs if q["design"] == d and q.get("gpl_sta") is not None and q.get("period") is not None]
        c = lambda a, b: f(corr([q[a] for q in rs if q.get(b) is not None], [q[b] for q in rs if q.get(b) is not None]), 2)
        print(f"| {d} | {len(rs)} | {c('gpl_sta', 'reg2reg')} | {c('gpl_sta', 'period')} | {c('gpl_hpwl', 'blocks')} |")


if __name__ == "__main__":
    main()
