"""Checks a recorded .tv (from the RTL or the synthesized netlist) against the Python
reference written by gen.py (<design>.ref.json). Usage: check.py DESIGN TVFILE"""
import json, sys

d, tv = sys.argv[1], sys.argv[2]
ref = json.load(open(d + ".ref.json"))
outs = None
rows = []
for line in open(tv):
    line = line.strip()
    if line.startswith("outputs:"):
        outs = line.split()[1:]
    elif line and not line.startswith("#") and "|" in line:
        rows.append(line.split("|")[1].split())
col = {n: i for i, n in enumerate(outs)}
bad = 0
for row, port, val in ref["checks"]:
    w = dict(ref["outputs"])[port]
    bits = [rows[row][col["%s[%d]" % (port, b)]] for b in range(w - 1, -1, -1)]
    got = int("".join(bits), 2) if all(b in "01" for b in bits) else None
    if got != val:
        bad += 1
        if bad <= 5:
            print("  row %d %s: got %s want %d" % (row, port, got, val))
print("%s: %d / %d reference checks %s" % (tv, len(ref["checks"]) - bad, len(ref["checks"]), "OK" if not bad else "FAIL"))
sys.exit(1 if bad else 0)
