"""One table row per examples/rom/flow.sh run (macro placement benchmark,
docs/macro_placement.md).
Usage: python tools/gpl/macro_metrics.py OUTDIR/DESIGN_sS.log [...]
Reads the run log, its .gpl.log, .pos.json and the flow's "==" line (from
the .flow file next to it, if present). Columns:
  gpl HPWL, legalized HPWL (after the Rust legalizer), legalizer macro
  displacement (Manhattan, sum / max over macros, from the gpl position to
  the fixed position), macros moved by the legalizer, wire blocks,
  repeaters, die, period, reg2reg, verdicts.
"""
import json
import os
import re
import sys


def grab(pat, text, conv=str, default=None, last=False):
    m = re.findall(pat, text)
    if not m:
        return default
    return conv(m[-1] if last else m[0])


def row(log):
    t = open(log, encoding="utf-8", errors="replace").read()
    base = log[:-4]
    g = open(base + ".gpl.log").read() if os.path.exists(base + ".gpl.log") else ""
    pos = json.load(open(base + ".pos.json")) if os.path.exists(base + ".pos.json") else None
    fixed = re.findall(r"macro (\d+) fixed at \((\d+), (\d+)\)", t)
    disp, mx = 0, 0
    if pos is not None and fixed:
        # cell index -> name: the order of the problem file's cells
        design = re.sub(r"_s\d+$", "", os.path.basename(base))
        prob = [f for f in os.listdir(os.path.dirname(log)) if f == design + ".prob.json"]
        names = None
        if prob:
            P = json.load(open(os.path.join(os.path.dirname(log), prob[0])))
            names = [c["name"] for c in P["cells"]]
        if names:
            # positions are rescaled when the legalizer's die differs
            ax, az = pos["area"]["x"], pos["area"]["z"]
            dies = re.findall(r"auto-grown from \d+x\d+ to (\d+)x(\d+)", t)
            fx, fz = (int(dies[-1][0]) / ax, int(dies[-1][1]) / az) if dies else (1.0, 1.0)
            for i, x, z in fixed[-len(set(f[0] for f in fixed)):]:
                gx, gz = pos["cells"][names[int(i)]]
                gx, gz = gx * fx, gz * fz
                d = abs(gx - int(x)) + abs(gz - int(z))
                disp += d
                mx = max(mx, d)
    r = {
        "run": os.path.basename(base),
        "gpl_hpwl": grab(r"done: HPWL (\d+)", g, int),
        "leg_hpwl": grab(r"legalized \d+ cells in [\d.]+s, hpwl = (\d+)", t, int, last=True),
        "moved": len(re.findall(r"macro \d+ moved from", t)),
        "grow": len(re.findall(r"growing the die", t)),
        "disp": f"{disp:.0f}/{mx:.0f}",
        "wire": grab(r"(\d+) wire blocks", t, int, last=True),
        "reps": grab(r"(\d+) repeaters", t, int, last=True),
        "die": grab(r"auto-grown from \d+x\d+ to (\d+x\d+)", t, str, last=True),
        "period": grab(r"run period=(\d+)", t, int, last=True),
        "reg2reg": grab(r"STA: reg2reg=(\d+)", t, int, last=True),
        "failed": grab(r"(\d+) failed nets", t, int, last=True),
        "hard": grab(r"; (\d+) HARD", t, int, last=True),
        "rviol": grab(r"router violations: (\d+)", t, int, last=True),
        "hold": grab(r"HOLD \(1 rt per gate[^:]*: (\d+) of", t, int, last=True),
        "lockstep": grab(r"lockstep: (\d+) of", t, int, last=True),
        "check": "PASS" if "CHECK PASS" in t else "FAIL",
        "hash": grab(r"route state hash (\w+)", t, str, last=True),
        "gpl_s": grab(r"done: .* time ([\d.]+)s", g, float),
    }
    fl = base + ".flow"
    if os.path.exists(fl):
        f = open(fl).read()
        r["wall_s"] = grab(r"exit \d+ (\d+)s", f, int)
        r["peak_mb"] = grab(r"peak (\d+)MB", f, int)
    return r


if __name__ == "__main__":
    rows = [row(p) for p in sys.argv[1:]]
    keys = list(rows[0].keys())
    for r in rows:
        for k in r:
            if k not in keys:
                keys.append(k)
    print("| " + " | ".join(keys) + " |")
    print("|" + "---|" * len(keys))
    for r in rows:
        print("| " + " | ".join(str(r.get(k, "")) for k in keys) + " |")
