"""Layer-crossing demand against capacity in a stacked schematic (analysis only).

usage: via_use.py SCHEM [TILE]      (reads SCHEM's .ports.json sidecar for the pin levels)

A staircase between two layers passes every level between them, so the wire cells on the level
just under a layer's pin level - 4 (the top level of the layer below) count the crossings of
that boundary. Per boundary: wire cells, mean and maximum per TILE x TILE tile (default 16)
against the tile's capacity at wire pitch 2 (TILE * TILE / 2), and the share of tiles above
25% / 50% of it.
"""
import gzip
import json
import sys

import numpy as np

from schem_layers import classify, decode_varints, read_nbt

PITCH = 12


def main():
    path = sys.argv[1]
    tile = int(sys.argv[2]) if len(sys.argv) > 2 else 16
    root = read_nbt(gzip.open(path, "rb").read())
    root = root.get("Schematic", root)
    w, h, l = root["Width"], root["Height"], root["Length"]
    data = decode_varints(root["BlockData"])
    wire = [i for name, i in root["Palette"].items() if classify(name) in ("wire", "rep")]
    wires = np.isin(data, wire).reshape(h, l, w)
    # port pads stand on the pin level of their layer
    ports = json.load(open(path[: -len(".schem")] + ".ports.json"))
    ys = sorted({p[1] for k in ("inputs", "outputs") for p in ports[k].values()})
    y_pin0, layers = ys[0], (ys[-1] - ys[0]) // PITCH + 1
    cap = tile * tile / 2
    print(f"{path}: {w} x {h} x {l}, {layers} layers, pin level of layer 0 at schematic y {y_pin0}, tile {tile}, capacity {cap:.0f}")
    print("| boundary | level y | wire cells | fill | per tile mean | per tile max | tiles > 25% | tiles > 50% |")
    print("|---|---|---|---|---|---|---|---|")
    for t in range(layers - 1):
        y = y_pin0 + PITCH * (t + 1) - 5  # top level of layer t
        lv = wires[y]
        nz, nx = l // tile, w // tile
        tiles = lv[: nz * tile, : nx * tile].reshape(nz, tile, nx, tile).sum((1, 3))
        print(f"| {t} / {t + 1} | {y} | {int(lv.sum()):,} | {100 * lv.mean():.2f}% | {tiles.mean():.1f} | {int(tiles.max())} | "
              f"{100 * (tiles > cap / 4).mean():.2f}% | {100 * (tiles > cap / 2).mean():.2f}% |")


if __name__ == "__main__":
    main()
