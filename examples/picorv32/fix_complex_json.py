#!/usr/bin/env python3
"""Post-process yosys JSON from synth_complex.ys: the wide gates (NAND3/4,
AND3/4, OR3/4, NOR3/4) are not yosys-internal cell types, so they cannot be
techmapped to `$_NAND3_` inside yosys (rtlil check rejects them). They stay
as AGNI_* liberty cells; rename them to the `$_NAME_` types agni-pnr's celllib
registers, add port directions, and keep only the top module.
Usage: fix_complex_json.py in.json out.json"""
import json, re, sys
d = json.load(open(sys.argv[1]))
mods = d["modules"]
top = max(mods.values(), key=lambda m: len(m.get("cells", {})))
n = 0
for c in top["cells"].values():
    m = re.fullmatch(r"AGNI_(\w+)", c["type"])
    if m:
        c["type"] = "$_%s_" % m.group(1)
        c["port_directions"] = {p: ("output" if p == "Y" else "input") for p in c["connections"]}
        n += 1
name = [k for k, v in mods.items() if v is top][0]
d["modules"] = {name: top}
json.dump(d, open(sys.argv[2], "w"))
print("renamed", n, "cells")
