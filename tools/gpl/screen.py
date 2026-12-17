#!/usr/bin/env python3
"""Screen a gpl question on several seeds without routing (docs/gpl.md).

    python tools/gpl/screen.py PROBLEM.json OUTDIR TAG [--seeds 1-8] [--jobs 2] [--batch]
                               [--gpl tools/gpl/gpl.py] [--keep] [-- gpl args...]

Runs gpl.py once per seed on a `place-export` problem, reads each log and
prints one row per seed plus the median, mean and range of: lambda0, overflow
at iteration 100, iterations, HPWL, final overflow, gpl's placement STA period
and the gpl seconds. One placement says little (the period of one design and
configuration spreads by 10-25% over the seeds, often in two clusters), so
compare means with their standard errors over 8 or more seeds. OUTDIR/TAG.json
keeps the rows; `--table` prints saved results side by side.

--batch: all the seeds in ONE gpl process (`--starts N --start-stride 1
--restart-from own --stats`): start r is seed + r, placed independently of the others, and the
row of a seed is the state at that start's own convergence, which is what a
run of that seed alone writes. With `--restarts R` in the gpl args the columns
c1..cR are each start's best period after 1..R restart cycles of its own. A
torch process holds 1.5 GB, so this is also the way to screen without taking
the machine's memory.

    python tools/gpl/screen.py --table OUTDIR TAG_A TAG_B ...
"""
import argparse
import json
import os
import re
import statistics
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))

PAT = {
    "bins": (r"bins (\d+x\d+)", str),
    "lambda0": (r"lambda0=(\S+)", float),
    "ovf100": (r"it\s+100\s+hpwl\s+\S+\s+ovf\s+(\S+)", float),
    "hpwl": (r"done: HPWL (\S+)", float),
    "ovf": (r"done: HPWL \S+ overflow (\S+)", float),
    "iters": (r"done: HPWL \S+ overflow \S+ iters (\d+)", int),
    "secs": (r"done: HPWL \S+ overflow \S+ iters \d+ time (\S+)s", float),
    "sta": (r"placement STA period \(.*\): (\d+)", float),
    "sta_walls": (r"placement STA period with it (\d+)", float),
    "picked": (r"\[gpl\] picked (.*)", str),
}


def parse(text):
    row = {}
    for k, (pat, cast) in PAT.items():
        m = re.findall(pat, text)
        if m:
            row[k] = cast(m[-1])
    # with --starts / --restarts: the best period of all the starts when all have converged (c0)
    # and after every restart cycle (c1..)
    for c, m in enumerate(re.findall(r"best placement STA period per start \[([^\]]*)\]", text)):
        row[f"c{c}"] = min(float(v) for v in m.split(","))
    return row


def seeds_of(s):
    out = []
    for part in s.split(","):
        if "-" in part:
            a, b = part.split("-")
            out.extend(range(int(a), int(b) + 1))
        else:
            out.append(int(part))
    return out


def fmt(v, k):
    if v is None:
        return "-"
    if k[0] == "c" and k[1:].isdigit():
        return f"{v:.0f}"
    if k == "lambda0":
        return f"{v:.2e}"
    if k in ("ovf100", "ovf"):
        return f"{v:.3f}"
    if k in ("hpwl",):
        return f"{v / 1e3:.0f}k"
    if k in ("secs",):
        return f"{v:.0f}"
    return f"{v:.0f}" if isinstance(v, float) else str(v)


COLS = ["lambda0", "ovf100", "iters", "hpwl", "ovf", "sta", "secs"]


def cols_of(rows):
    """COLS plus the restart-cycle columns c1.. the rows carry."""
    cyc = sorted({k for r in rows for k in r if k[0] == "c" and k[1:].isdigit()}, key=lambda k: int(k[1:]))
    return COLS[:6] + cyc + COLS[6:]


def summary(rows, k):
    v = [r[k] for r in rows if k in r]
    if not v:
        return None
    return {"median": statistics.median(v), "mean": statistics.fmean(v), "min": min(v), "max": max(v), "n": len(v),
            "se": statistics.stdev(v) / len(v) ** 0.5 if len(v) > 1 else 0.0}


def print_rows(tag, rows):
    cols = cols_of(rows)
    print(f"## {tag}  bins {rows[0].get('bins', '?') if rows else '?'}")
    print("seed  " + "  ".join(f"{c:>9}" for c in cols))
    for r in rows:
        print(f"{r['seed']:4d}  " + "  ".join(f"{fmt(r.get(c), c):>9}" for c in cols))
    for name in ("median", "mean", "min", "max"):
        print(f"{name[:4]:>4}  " + "  ".join(
            f"{fmt((summary(rows, c) or {}).get(name), c):>9}" for c in cols))
    sys.stdout.flush()


def table(outdir, tags):
    print("| run | bins | n | lambda0 | ovf at 100 | iterations | HPWL mean | placement STA mean +- s.e. | median (min-max) | gpl s |")
    print("|---|---|---|---|---|---|---|---|---|---|")
    for t in tags:
        # "a+b" pools the rows of two saved runs (the same question on more seeds)
        rows = [r for part in t.split("+") for r in json.load(open(os.path.join(outdir, part + ".json")))["rows"]]
        s = {c: summary(rows, c) for c in COLS}
        rng = lambda c: "-" if s[c] is None else (
            f"{fmt(s[c]['min'], c)}-{fmt(s[c]['max'], c)}" if s[c]["min"] != s[c]["max"] else fmt(s[c]["min"], c))
        med = lambda c: "-" if s[c] is None else fmt(s[c]["median"], c)
        sta = "-" if s["sta"] is None else f"**{s['sta']['mean']:.0f}** +- {s['sta']['se']:.0f}"
        hp = "-" if s["hpwl"] is None else fmt(s["hpwl"]["mean"], "hpwl")
        cyc = ""
        for c in cols_of(rows):
            if c[0] == "c" and c[1:].isdigit():
                x = summary(rows, c)
                cyc += f" {c} **{x['mean']:.0f}** +- {x['se']:.0f} ({x['min']:.0f}-{x['max']:.0f})"
                if summary(rows, "h" + c):
                    cyc += f" hpwl {fmt(summary(rows, 'h' + c)['mean'], 'hpwl')};"
        print(f"| {t} | {rows[0].get('bins', '?')} | {len(rows)} | {rng('lambda0')} | {rng('ovf100')} | "
              f"{med('iters')} ({rng('iters')}) | {hp} | {sta} | "
              f"{med('sta')} ({rng('sta')}) | {med('secs')} |{cyc}")


def batch(a, extra):
    seeds = seeds_of(a.seeds)
    assert seeds == list(range(seeds[0], seeds[0] + len(seeds))), "--batch: consecutive seeds"
    log = os.path.join(a.outdir, a.tag + ".log")
    pos = os.path.join(a.outdir, a.tag + ".pos.json")
    stats = os.path.join(a.outdir, a.tag + ".stats.json")
    with open(log, "w") as f:
        rc = subprocess.call([sys.executable, a.gpl, "--seed", str(seeds[0]), "--starts", str(len(seeds)), "--start-stride", "1",
                              "--restart-from", "own", "--stats", stats, *extra, a.problem, pos],
                             stdout=f, stderr=subprocess.STDOUT)
    if rc != 0:
        print(f"FAILED: see {log}")
        sys.exit(1)
    if not a.keep and os.path.exists(pos):
        os.remove(pos)
    st = json.load(open(stats))
    rows = []
    for r, seed in enumerate(seeds):
        fr = st["first"][r]
        row = {"seed": seed, "rc": 0, "bins": f"{st['bins'][0]}x{st['bins'][1]}", "lambda0": st["lambda0"][r],
               "ovf100": st["ovf100"][r], "iters": fr["it"], "hpwl": fr["hpwl"], "ovf": fr["ovf"],
               "sta": fr["sta"], "secs": st["seconds"]}
        for c, cy in enumerate(st["cycles"]):
            row[f"c{c + 1}"] = cy["sta"][r]
            row[f"hc{c + 1}"] = cy["hpwl"][r]
        rows.append(row)
    json.dump({"problem": a.problem, "args": extra, "gpl": a.gpl, "batch": True, "seconds": st["seconds"],
               "rows": rows}, open(os.path.join(a.outdir, a.tag + ".json"), "w"), indent=1)
    print_rows(a.tag + " " + " ".join(extra) + f"  (one batch, {st['seconds']:.0f} s)", rows)


def main():
    if len(sys.argv) > 1 and sys.argv[1] == "--table":
        return table(sys.argv[2], sys.argv[3:])
    argv = sys.argv[1:]
    extra = []
    if "--" in argv:
        i = argv.index("--")
        argv, extra = argv[:i], argv[i + 1:]
    ap = argparse.ArgumentParser()
    ap.add_argument("problem")
    ap.add_argument("outdir")
    ap.add_argument("tag")
    ap.add_argument("--seeds", default="1-8")
    ap.add_argument("--jobs", type=int, default=2, help="gpl runs at a time (one GPU)")
    ap.add_argument("--gpl", default=os.path.join(HERE, "gpl.py"))
    ap.add_argument("--keep", action="store_true", help="keep the positions files")
    ap.add_argument("--batch", action="store_true", help="all seeds as the starts of one gpl process")
    a = ap.parse_args(argv)
    os.makedirs(a.outdir, exist_ok=True)
    if a.batch:
        return batch(a, extra)

    def one(seed):
        log = os.path.join(a.outdir, f"{a.tag}_s{seed}.log")
        pos = os.path.join(a.outdir, f"{a.tag}_s{seed}.pos.json")
        t0 = time.time()
        with open(log, "w") as f:
            rc = subprocess.call([sys.executable, a.gpl, "--seed", str(seed), *extra, a.problem, pos],
                                 stdout=f, stderr=subprocess.STDOUT)
        row = parse(open(log).read())
        row.update(seed=seed, rc=rc, wall=round(time.time() - t0, 1))
        if not a.keep and os.path.exists(pos):
            os.remove(pos)
        return row

    with ThreadPoolExecutor(a.jobs) as ex:
        rows = list(ex.map(one, seeds_of(a.seeds)))
    bad = [r["seed"] for r in rows if r["rc"] != 0]
    json.dump({"problem": a.problem, "args": extra, "gpl": a.gpl, "rows": rows},
              open(os.path.join(a.outdir, a.tag + ".json"), "w"), indent=1)
    print_rows(a.tag + " " + " ".join(extra), rows)
    if bad:
        print(f"FAILED seeds: {bad}")
        sys.exit(1)


if __name__ == "__main__":
    main()
