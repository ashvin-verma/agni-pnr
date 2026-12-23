#!/usr/bin/env python3
"""Check a Yosys JSON netlist before it goes into the flow.

Usage: netlist_check.py netlist.json

1. Cell types: only the flow's library (AND, NAND, OR, NOR, XOR, NOT, MUX,
   DFF, DFFE) and memories.
2. Cell input pins tied to a constant. The flow has no tie cells: a pin tied
   to 0 is left unconnected (reads 0), a pin tied to 1 has no physical driver
   (LVS.CONST1). A gate with a constant input is also a gate that should not
   exist. Prints every such pin with the cell's other connections.

Exits 1 on a foreign cell type or a pin tied to 1 or x.
"""
import json
import sys

LIB = {"$_AND_", "$_NAND_", "$_OR_", "$_NOR_", "$_XOR_", "$_NOT_", "$_MUX_", "$_DFF_P_", "$_DFFE_PP_"}


def main():
    d = json.load(open(sys.argv[1]))
    bad = 0
    for mname, m in d["modules"].items():
        names = {}
        for n, v in m["netnames"].items():
            for k, b in enumerate(v["bits"]):
                if isinstance(b, int) and (b not in names or len(n) < len(names[b])):
                    names[b] = "%s[%d]" % (n, k) if len(v["bits"]) > 1 else n
        n = 0
        foreign = {}
        for cname, c in m["cells"].items():
            if c["type"].startswith("$mem"):
                continue
            if c["type"] not in LIB:
                foreign[c["type"]] = foreign.get(c["type"], 0) + 1
                continue
            for p, bits in c["connections"].items():
                if c.get("port_directions", {}).get(p) == "output":
                    continue
                for b in bits:
                    if isinstance(b, str):
                        n += 1
                        bad += b != "0"
                        others = {q: [names.get(x, x) for x in bb] for q, bb in c["connections"].items() if q != p}
                        print("%s %s.%s = %s   %s" % (c["type"], cname, p, b, others))
        for t, k in sorted(foreign.items()):
            bad += 1
            print("%s: %d cells of a type outside the library" % (t, k))
        print("%s: %d constant cell inputs" % (mname, n))
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
