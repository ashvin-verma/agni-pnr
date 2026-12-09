"""Stacked runs against the 2D run of the same seed, from a farm results.json (analysis only).

usage: stack_table.py RESULTS.json [MORE.json ...] [BASE_CONFIG]   (BASE_CONFIG: the 2D config name, default 2d)

Prints one markdown table per design (a row per config and seed: footprint, blocks, period, peak RSS,
route time, LVS, the bar) and the go / no-go thresholds of docs/routing_3d.md section 4, phase 1.
"""
import json
import sys
from collections import defaultdict

# metric -> (limit of stacked / 2D, designs it applies to or None = all)
LIMITS = [
    ("footprint", 0.30, None),
    ("blocks", 0.80, None),
    ("rss", 1.0, None),
    ("pnr", 1.5, None),
    ("period", 1.0, None),
    ("period", 0.70, "serv"),
]


def vals(r):
    box = r.get("box")
    w, h, l = (int(v) for v in box.split("x")) if box else (0, 0, 0)
    bar = (
        r.get("status") == "ok"
        and r.get("failed_nets") == 0
        and r.get("drc_hard") == 0
        and r.get("router_violations") == 0
        and r.get("hold_violations") == 0
        and not r.get("lockstep_wrong")
        and not r.get("state_wrong")
        and r.get("burnouts") in (0, None)
        and r.get("check") == "PASS"
        and r.get("lvs") == "PASS"
    )
    return {
        "box": box or "-",
        "footprint": w * l,
        "blocks": r.get("blocks") or 0,
        "period": r.get("period") or 0,
        "rss": r.get("peak_rss_mb") or 0,
        "pnr": r.get("pnr_s") or 0,
        "wall": r.get("wall_s") or 0,
        "lvs": r.get("lvs") or "-",
        "hard": r.get("hard_failed"),
        "repair_failed": r.get("failed_nets"),
        "bar": bar,
        "routed": r.get("failed_nets") == 0 and bool(r.get("period")),
        "status": r.get("status"),
    }


def main():
    files = [a for a in sys.argv[1:] if a.endswith(".json")]
    rest = [a for a in sys.argv[1:] if not a.endswith(".json")]
    base = rest[0] if rest else "2d"
    by = defaultdict(dict)
    for f in files:  # a later file replaces an earlier one's run of the same design, config and seed
        for r in json.load(open(f)):
            by[r["design"]][(r["config"], r["seed"])] = vals(r)
    worst = defaultdict(lambda: (0.0, ""))
    bar_fail = []
    for d, runs in by.items():
        print(f"\n### {d}\n")
        print("| config | seed | box (x, y, z) | footprint | blocks | period | peak RSS | route s | wall s | hard-pass failed | LVS | bar |")
        print("|---|---|---|---|---|---|---|---|---|---|---|---|")
        for (c, s), v in sorted(runs.items(), key=lambda kv: (kv[0][1] or 0, kv[0][0] != base, kv[0][0])):
            b = runs.get((base, s))
            if b and not b["routed"]:
                b = None  # no ratios against a 2D run that did not route
            def cell(k, fmt="{:,}"):
                t = fmt.format(v[k])
                if c != base and b and b[k]:
                    t += f" ({v[k] / b[k]:.2f}x)"
                return t
            print(
                f"| {c} | {s} | {v['box']} | {cell('footprint')} | {cell('blocks')} | {cell('period')} | "
                f"{cell('rss', '{:.0f} MB')} | {cell('pnr', '{:.0f}')} | {v['wall']:.0f} | {v['hard']} | {v['lvs']} | "
                f"{'pass' if v['bar'] else 'FAIL (' + str(v['status']) + ')'} |"
            )
            if not v["bar"]:
                bar_fail.append((d, c, s))
            if c != base and b:
                for k, lim, only in LIMITS:
                    if only and only != d:
                        continue
                    if b[k]:
                        x = v[k] / b[k]
                        key = (c, k, lim, only)
                        if x > worst[key][0]:
                            worst[key] = (x, f"{d} s{s}")
    print("\n### thresholds (stacked / 2D of the same seed, worst run)\n")
    print("| config | metric | limit | worst | where | verdict |")
    print("|---|---|---|---|---|---|")
    for (c, k, lim, only), (x, where) in sorted(worst.items()):
        name = k + (f" ({only})" if only else "")
        print(f"| {c} | {name} | <= {lim:.2f}x | {x:.2f}x | {where} | {'go' if x <= lim else 'NO-GO'} |")
    print(f"\nbar: {'every run passes' if not bar_fail else 'FAILED: ' + ', '.join(f'{d} {c} s{s}' for d, c, s in bar_fail)}")


if __name__ == "__main__":
    main()
