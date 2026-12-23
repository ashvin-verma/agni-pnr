#!/usr/bin/env python3
"""Tile a schematic into one bigger schematic file (capacity bench, docs/capacity.md).

    tile_schem.py IN.schem NX NZ [--gap 16] -o OUT.schem

OUT.schem holds NX x NZ copies of IN.schem, GAP blocks of air apart; OUT.ports.json names the
ports of copy K = IX * NZ + IZ `cK.name`, as `agni-pnr sim-world --tile NXxNZ` does in memory.
The file is what the standard loader reads, so it measures that path; `--tile` builds the same
world without the file. One file ends at 32,767 blocks a side and 2^31 bytes of block data
(the Sponge format's short and byte-array lengths).
"""
import argparse
import json
import os
import sys

import numpy as np

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "mc"))
import clockgen as cg  # noqa: E402
import nbtedit as nbt  # noqa: E402


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("schem")
    ap.add_argument("nx", type=int)
    ap.add_argument("nz", type=int)
    ap.add_argument("--gap", type=int, default=16)
    ap.add_argument("-o", "--out", required=True)
    a = ap.parse_args()

    name, root, s, ids, palette = cg.load_schem(a.schem)
    h, l, w = ids.shape
    px, pz = w + a.gap, l + a.gap
    W, L = a.nx * px - a.gap, a.nz * pz - a.gap
    assert W <= 32767 and L <= 32767, f"{W} x {L}: a schematic side ends at 32,767 blocks"
    air = palette.get("minecraft:air")
    assert air is not None, "no minecraft:air in the palette: nothing to fill the gaps with"
    out = np.full((h, L, W), air, dtype=ids.dtype)
    for ix in range(a.nx):
        for iz in range(a.nz):
            out[:, iz * pz:iz * pz + l, ix * px:ix * px + w] = ids
    ents = []
    for ix in range(a.nx):
        for iz in range(a.nz):
            for e in s["BlockEntities"][1][1]:
                p = e["Pos"][1]
                ents.append(dict(e, Pos=(nbt.INTS, [p[0] + ix * px, p[1], p[2] + iz * pz])))
    s["BlockEntities"] = (nbt.LIST, (nbt.COMPOUND, ents))
    cg.save_schem(a.out, name, root, s, out, palette)

    sc = json.load(open(cg.sidecar(a.schem)))
    ports = {"inputs": {}, "outputs": {}, "clock_pins": [], "const_outputs": {}, "lamps": {}}
    for ix in range(a.nx):
        for iz in range(a.nz):
            k = ix * a.nz + iz
            sh = lambda p: [p[0] + ix * px, p[1], p[2] + iz * pz]
            for key in ("inputs", "outputs", "lamps"):
                ports[key].update({f"c{k}.{n}": sh(p) for n, p in sc.get(key, {}).items()})
            ports["const_outputs"].update({f"c{k}.{n}": v for n, v in sc.get("const_outputs", {}).items()})
            ports["clock_pins"] += [sh(p) for p in sc.get("clock_pins", [])]
    if not ports["lamps"]:
        del ports["lamps"]
    json.dump(ports, open(cg.sidecar(a.out), "w"), indent=1)
    placed = int(np.count_nonzero(out != air))
    print(f"{a.out}: {a.nx} x {a.nz} copies of {w} x {h} x {l} = {W} x {h} x {L}, "
          f"{W * h * L:,} blocks of volume, {placed:,} placed, {os.path.getsize(a.out):,} bytes")


if __name__ == "__main__":
    main()
