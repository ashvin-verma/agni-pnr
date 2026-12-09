"""One markdown row per `flow` run directory: metrics.json + block totals of the schematic (analysis only).

usage: run_table.py RUN_DIR [RUN_DIR ...]
"""
import glob
import gzip
import json
import os
import sys

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from schem_layers import classify, decode_varints, read_nbt  # noqa: E402


def blocks(path):
    root = read_nbt(gzip.open(path, "rb").read())
    root = root.get("Schematic", root)
    w, h, l = root["Width"], root["Height"], root["Length"]
    data = decode_varints(root["BlockData"])
    pal = root["Palette"]
    air = [i for name, i in pal.items() if classify(name) == "air"]
    wire = [i for name, i in pal.items() if classify(name) in ("wire", "rep")]
    nonair = int((~np.isin(data, air)).sum())
    wires = np.isin(data, wire).reshape(h, l, w)
    per_col = wires.sum(axis=0)
    return (w, h, l), nonair, float((per_col == 0).mean()), float(wires.reshape(h, -1).mean(axis=1).max())


COLS = ["layers", "die", "box (x, y, z)", "footprint", "blocks", "box fill", "empty columns", "wire blocks",
        "repeaters", "hard-pass failed", "failed", "HARD / router / hold", "burnouts", "raw", "reg2reg / high",
        "period", "every-pin", "check", "peak RSS", "wall"]


def row(d):
    m = json.load(open(os.path.join(d, "metrics.json")))
    man = json.load(open(os.path.join(d, "manifest.json")))
    q = m["qor"]
    layers = 1
    for src in (man.get("config", {}), man.get("resolved", {}), man):
        try:
            layers = src["place"]["layers"]
            break
        except (KeyError, TypeError):
            pass
    sch = [f for f in glob.glob(os.path.join(d, "*.schem")) if ".vanilla." not in f]
    (w, h, l), nonair, empty, _ = blocks(sch[0])
    runs = q.get("signoff_runs", [])
    full = next((r["period"] for r in runs if r["check"] == "Full"), "-")
    return [layers, q["die"], f"{w} x {h} x {l}", f"{w * l:,}", f"{nonair:,}", f"{100 * nonair / (w * h * l):.1f}%",
            f"{100 * empty:.0f}%", f"{q['wire_blocks']:,}", f"{q['repeaters']:,}", q.get("hard_failed", "-"),
            q["failed_nets"], f"{q['drc_hard']} / {q['router_violations']} / {q['hold_violations']}",
            q.get("burnouts", "-"), q.get("raw_period", "-"), f"{q.get('reg2reg', '-')} / {q.get('high', '-')}",
            q["period"], full, q["check"], f"{m['peak_rss_mb']:.0f} MB", f"{m['wall_s']:.0f} s"]


if __name__ == "__main__":
    rows = [row(d) for d in sys.argv[1:]]
    print("| " + " | ".join(["run"] + [os.path.basename(os.path.normpath(d)) for d in sys.argv[1:]]) + " |")
    print("|" + "---|" * (len(rows) + 1))
    for i, c in enumerate(COLS):
        print("| " + " | ".join([c] + [str(r[i]) for r in rows]) + " |")
