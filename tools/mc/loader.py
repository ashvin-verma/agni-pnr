"""A loader for a large design in a data pack made by schem2pack.py: one command force-loads the
chunks, then places the design's tiles a few at a time over many ticks (one function that places
a hundred tiles stalls the game, and a tile whose chunks are not loaded is not placed).

    loader.py PACK DESIGN --corner X Y Z [--name cpu] [--forceload F.mcfunction] [--ports PORTS.json]
              [--batch 12] [--gap 10] [--start 300] [--view-lamps] [--done TEXT]

PACK/data/agni/function/DESIGN.mcfunction is schem2pack's own function (the tiles relative to the
player, then the labels). This writes, next to it:

  NAME.mcfunction            force-load, wait --start ticks, start the build; with --view-lamps the
                             player is moved in front of the lamp field (north of it, looking south
                             and down), to the lowest of a few viewpoints from which every lamp is
                             in plain sight (rays cast through the schematic next to PORTS.json)
  NAME_build_<i>.mcfunction  --batch tiles each, --gap ticks apart; the last one adds the labels
                             (replacing those of an earlier run) and says where the levers are.
                             With --ports and a clock generator in the design (clockgen.py merge
                             writes its box into the sidecar), every tile the generator touches
                             is in the first batch: its blocks land in one tick, in their settled
                             state, so its latch cannot see half a circuit
  DESIGN_forceload.mcfunction  a copy of --forceload (written by export-vanilla / clockgen.py merge)

--corner is where the schematic's minimum corner goes, in world coordinates (chunk-aligned x and z
keep the tiles on chunk borders). Everything is placed at fixed coordinates, so /function
agni:NAME works from anywhere, and running a build function again repairs a missing tile.
"""
import argparse
import json
import os
import re
import shutil
import sys


def viewpoint(ports_path):
    """(eye, target, lamps in sight, lamps) in schematic coordinates: north of the pad lamps
    (the `seg[...]` ones if there are any), as low and as far as still shows every lamp."""
    import numpy as np
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import clockgen
    ports = json.load(open(ports_path))
    lamps = ports.get("lamps", {})
    pts = [tuple(p) for n, p in lamps.items() if n.startswith("seg[")] or [tuple(p) for p in lamps.values()]
    assert pts, f"{ports_path} lists no lamps"
    assert ports_path.endswith(".ports.json"), ports_path
    _, _, _, ids, pal = clockgen.load_schem(ports_path[:-len(".ports.json")] + ".schem")
    thin = [i for n, i in pal.items() if any(k in n for k in ("air", "redstone_wire", "repeater", "torch", "lever", "comparator"))]
    opaque = ~np.isin(ids, thin)
    h, l, w = opaque.shape
    xs, ys, zs = ([p[i] for p in pts] for i in range(3))
    mx, mz, top = (min(xs) + max(xs)) / 2 + 0.5, (min(zs) + max(zs)) / 2 + 0.5, max(ys) + 1

    def sees(eye, lamp):  # the middle of the lamp's top face
        d = np.array([lamp[0] + 0.5 - eye[0], lamp[1] + 1.0 - eye[1], lamp[2] + 0.5 - eye[2]])
        n = int(np.linalg.norm(d) / 0.2) + 1
        for i in range(1, n):
            x, y, z = (int(v) for v in np.floor(np.array(eye) + d * (i / n)))
            if (x, y, z) != lamp and 0 <= x < w and 0 <= y < h and 0 <= z < l and opaque[y, z, x]:
                return False
        return True

    best = None
    for dy, dz in ((16, 14), (20, 14), (24, 14), (24, 10), (32, 10), (40, 8), (56, 6)):
        eye = (mx, top + dy, min(zs) - dz + 0.5)
        n = sum(sees(eye, p) for p in pts)
        if best is None or n > best[2]:
            best = (eye, (mx, top, mz), n, len(pts))
        if n == len(pts):
            break
    return best


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("pack")
    ap.add_argument("design")
    ap.add_argument("--corner", type=int, nargs=3, required=True, metavar=("X", "Y", "Z"))
    ap.add_argument("--name", default="cpu")
    ap.add_argument("--forceload", help="the design's forceload function (relative to its minimum corner)")
    ap.add_argument("--batch", type=int, default=12, help="tiles per function")
    ap.add_argument("--gap", type=int, default=10, help="game ticks between two batches")
    ap.add_argument("--start", type=int, default=300, help="game ticks between force-loading and the first batch")
    ap.add_argument("--ports", help="the design's ports sidecar (the schematic next to it)")
    ap.add_argument("--view-lamps", action="store_true", help="move the player north of the lamps of --ports, looking south at them")
    ap.add_argument("--done", default="Flip the levers under the green labels.", help="what to do next, said when the last tile is placed")
    a = ap.parse_args()

    fn = os.path.join(a.pack, "data", "agni", "function")
    lines = [l.rstrip("\n") for l in open(os.path.join(fn, a.design + ".mcfunction"), encoding="utf-8")]
    tiles = [l for l in lines if l.startswith("place template ")]
    labels = [l for l in lines if l.startswith("summon ")]
    assert tiles, f"{a.design}.mcfunction places no tiles"
    # schem2pack puts the minimum corner at ~2 ~1 ~2 of whoever runs its function
    pat = re.compile(r"place template \S+ ~(-?\d+) ~(-?\d+) ~(-?\d+).*")
    off = min(tuple(int(v) for v in pat.fullmatch(t).groups()) for t in tiles)
    assert off == (2, 1, 2), f"unexpected tile offsets {off}"
    cx, cy, cz = a.corner
    at = f"execute positioned {cx - off[0]} {cy - off[1]} {cz - off[2]} run "

    head = [f"# {a.name}: force-load the chunks of {a.design}, then place it in batches (minimum corner {cx} {cy} {cz})"]
    if a.forceload:
        shutil.copyfile(a.forceload, os.path.join(fn, f"{a.design}_forceload.mcfunction"))
        head.append(f"execute positioned {cx} {cy} {cz} run function agni:{a.design}_forceload")
    first = []
    side = json.load(open(a.ports)) if a.ports else {}
    box = side.get("clock", {}).get("box")
    if box:
        org = [tuple(int(v) - o for v, o in zip(pat.fullmatch(t).groups(), off)) for t in tiles]   # (x, y, z) of each tile
        step = min(v for q in org for v in (q[0], q[2]) if v > 0) if len(tiles) > 1 else 1 << 30
        hit = lambda q: q[0] <= box[1][0] and q[0] + step > box[0][0] and q[2] <= box[1][2] and q[2] + step > box[0][2]
        first = [t for t, q in zip(tiles, org) if hit(q)]
        tiles = first + [t for t in tiles if t not in first]
    batches = [tiles[:max(a.batch, len(first))]]
    rest = tiles[len(batches[0]):]
    batches += [rest[i:i + a.batch] for i in range(0, len(rest), a.batch)]
    secs = (a.start + a.gap * (len(batches) - 1)) / 20
    head.append('tellraw @a {"text":"agni: force-loading the area of ' + a.design + f'; {len(tiles)} tiles follow, about {secs:.0f} s.","color":"yellow"}}')
    head.append(f"schedule function agni:{a.name}_build_0 {a.start}t")
    view = ""
    if a.view_lamps:
        assert a.ports, "--view-lamps needs --ports"
        eye, target, n, total = viewpoint(a.ports)
        head.append("tp @s " + " ".join(f"{v + c:g}" for v, c in zip(eye, a.corner))
                    + " facing " + " ".join(f"{v + c:g}" for v, c in zip(target, a.corner)))
        view = f"; the player is put at {head[-1][6:]}, {n} of {total} lamps in sight"
    with open(os.path.join(fn, a.name + ".mcfunction"), "w", newline="\n") as f:
        f.write("\n".join(head) + "\n")

    done = 0
    for i, b in enumerate(batches):
        out = [at + t for t in b]
        done += len(b)
        if i + 1 < len(batches):
            out.append('title @a actionbar {"text":"placing ' + a.design + f': {done} of {len(tiles)} tiles","color":"yellow"}}')
            out.append(f"schedule function agni:{a.name}_build_{i + 1} {a.gap}t")
        else:
            # the labels carry a tag of their own, so that running the build again replaces them
            tag = f"agni_{a.design}"
            if all(l.count('Tags:["agni"]') == 1 for l in labels):
                out.append(f"kill @e[type=minecraft:text_display,tag={tag}]")
                out += [at + l.replace('Tags:["agni"]', f'Tags:["agni","{tag}"]') for l in labels]
            else:
                out += [at + l for l in labels]
            levers = "".join(f" Lever {n}: {x + cx} {y + cy} {z + cz}." for n, (x, y, z) in sorted(side.get("inputs", {}).items()))
            out.append('tellraw @a ' + json.dumps({"text": f"{a.design} placed. {a.done}{levers}", "color": "green"}))
        with open(os.path.join(fn, f"{a.name}_build_{i}.mcfunction"), "w", newline="\n", encoding="utf-8") as f:
            f.write("\n".join(out) + "\n")
    # stale batches of an earlier, larger build
    i = len(batches)
    while os.path.exists(os.path.join(fn, f"{a.name}_build_{i}.mcfunction")):
        os.remove(os.path.join(fn, f"{a.name}_build_{i}.mcfunction"))
        i += 1
    with open(os.path.join(fn, "help.mcfunction"), "w", newline="\n") as f:
        f.write('tellraw @s ' + json.dumps({
            "text": f"agni: /function agni:{a.name} force-loads and places {a.design} at {cx} {cy} {cz} "
                    f"(if a tile is missing, run /function agni:{a.name}_build_0 again); "
                    "/function agni:clear_labels removes the labels.", "color": "yellow"}) + "\n")
    print(f"{fn}: {a.name}.mcfunction + {len(batches)} build functions ({len(tiles)} tiles, {len(labels)} labels), "
          f"minimum corner {cx} {cy} {cz}, about {secs:.0f} s to place{view}"
          + (f"; the clock generator's {len(first)} tiles are in the first batch" if first else ""))


if __name__ == "__main__":
    main()
