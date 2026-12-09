"""Table of flow runs with and without the macro-wall term (docs/routing_3d.md section 5.6).

usage: wall_table.py RUNS_DIR [design ...]
RUNS_DIR/<design>/<config>/s<seed>/ holds metrics.json, log.txt and gpl.log of one
`agni-pnr flow` run each. Prints one row per run and the median per (design, config).
bar = 0 failed nets, 0 HARD, 0 router violations, 0 hold violations, lockstep clean,
CHECK PASS, 0 burnouts, LVS PASS.
"""
import json
import os
import re
import statistics
import sys


def grab(path, pat, cast=float):
    try:
        m = None
        for line in open(path, errors="replace"):
            g = re.search(pat, line)
            if g:
                m = g
        return cast(m.group(1)) if m else None
    except OSError:
        return None


def row(d):
    try:
        m = json.load(open(os.path.join(d, "metrics.json")))
    except (OSError, ValueError):
        return None
    q = m.get("qor", {})
    bar = (m.get("status") == "ok" and q.get("check") == "PASS" and q.get("lvs") == "PASS"
           and all(q.get(k) == 0 for k in ("failed_nets", "drc_hard", "router_violations", "hold_violations",
                                           "lockstep_wrong", "burnouts")))
    box = q.get("box", "")
    fp = None
    if box:
        x, _, z = (int(v) for v in box.split("x"))
        fp = x * z
    log, gl = os.path.join(d, "log.txt"), os.path.join(d, "gpl.log")
    return {
        "bar": "pass" if bar else "FAIL", "period": q.get("period"), "raw": q.get("raw_period"),
        "r2r": q.get("reg2reg"), "high": q.get("high"), "die": q.get("die"), "box": box, "footprint": fp,
        "blocks": q.get("blocks"), "wire": q.get("wire_blocks"), "reps": q.get("repeaters"),
        "hardF": q.get("hard_failed"), "pnr_s": q.get("pnr_s"), "wall_s": m.get("wall_s"),
        "rss": m.get("peak_rss_mb"),
        "inside": grab(gl, r"(\d+) bodies inside the stack", int),
        "span": grab(gl, r"total layer span (\d+)", int),
        "hpwl": grab(gl, r"done: HPWL (\d+)"),
        "gsta": grab(gl, r"placement STA period \(dist[^)]*\): (\d+)"),
        "forced_n": grab(log, r"WALLS forced connections: (\d+)", int),
        "forced_wire": grab(log, r"wire above the unforced ratio \([^)]*\): (\d+) blocks"),
        "forced_rt": grab(log, r"repeater delay above it: (\d+) rt"),
        "wall_rt": grab(log, r"walls cost (-?\d+) rt"),
    }


COLS = ["bar", "inside", "period", "raw", "r2r", "high", "die", "box", "footprint", "blocks", "wire", "reps", "hardF",
        "pnr_s", "wall_s", "rss", "span", "hpwl", "gsta", "forced_n", "forced_wire", "forced_rt", "wall_rt"]
MED = ["period", "raw", "r2r", "high", "footprint", "blocks", "wire", "reps", "hardF", "pnr_s", "wall_s", "rss", "span",
       "hpwl", "gsta", "forced_n", "forced_wire", "forced_rt", "wall_rt"]


def fmt(v):
    if v is None:
        return "-"
    if isinstance(v, float):
        return f"{v:.0f}"
    return str(v)


def main(root, only):
    lines = [["design", "config", "seed"] + COLS]
    for design in sorted(os.listdir(root)):
        if only and design not in only:
            continue
        for cfg in sorted(os.listdir(os.path.join(root, design))):
            rows = []
            base = os.path.join(root, design, cfg)
            for s in sorted(os.listdir(base)):
                r = row(os.path.join(base, s))
                if r is None:
                    continue
                rows.append(r)
                lines.append([design, cfg, s] + [fmt(r[c]) for c in COLS])
            if len(rows) > 1:
                med = {c: None for c in COLS}
                for c in MED:
                    v = [r[c] for r in rows if r[c] is not None]
                    if v:
                        med[c] = statistics.median(v)
                med["bar"] = f"{sum(r['bar'] == 'pass' for r in rows)}/{len(rows)}"
                lines.append([design, cfg, "median"] + [fmt(med[c]) for c in COLS])
    w = [max(len(l[i]) for l in lines) for i in range(len(lines[0]))]
    for l in lines:
        print(" ".join(c.ljust(w[i]) for i, c in enumerate(l)).rstrip())


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2:])
