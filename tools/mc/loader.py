"""A loader for a large design in a data pack made by schem2pack.py: one command force-loads the
chunks, waits until they are loaded, places the design's tiles a few at a time over many ticks,
and says "placed" only when every tile and every block on a tile seam is there.

    loader.py PACK DESIGN --corner X Y Z [--name cpu] --ports PORTS.json [--schem X.schem]
              [--batch 12] [--gap 10] [--poll 20] [--timeout 90] [--view-lamps] [--done TEXT]

PACK/data/agni/function/DESIGN.mcfunction is schem2pack's own function (the tiles relative to the
player, then the labels). The loader reads it, keeps what it read in PACK/agni_loader.json (so it
can run again) and removes it: a function that places a hundred tiles at the player in one tick,
with no force-loading, stalls the game and leaves out every tile whose chunks are not loaded.
It writes:

  NAME.mcfunction            force-loads the chunks the build stands in (rectangles of at most
                             16 x 16 chunks, in chunk coordinates: 256 is the limit of one
                             command), starts NAME_wait; with --view-lamps the player is moved in
                             front of the lamp field (north of it, looking south and down), to the
                             lowest of a few viewpoints from which every lamp is in plain sight
                             (rays cast through the schematic), onto a glass block
  NAME_wait.mcfunction       every --poll ticks: is every chunk loaded (`execute unless loaded`)?
                             Then NAME_build_0. After --timeout looks it places anyway and says
                             so; the check at the end tells whether tiles are missing
  NAME_build_<i>.mcfunction  --batch tiles each, --gap ticks apart. NAME_build_0 first sets the
                             support blocks of the seams (below). With a clock generator in the
                             design (clockgen.py merge writes its box into the sidecar), every
                             tile the generator touches is in the first batch: its blocks land in
                             one tick, in their settled state, so its latch cannot see half a
                             circuit. The last batch adds the labels (replacing those of an
                             earlier run) and starts NAME_finish
  NAME_finish.mcfunction     counts one block of every tile. All there: NAME_seam. Else a red
                             line that says how many are missing and to run NAME_build_0 again
  NAME_seam.mcfunction       sets every seam block that is gone (`keep`), counts them, and only
                             then NAME_done; else a red line
  NAME_done.mcfunction       records the build for the self-test (score #id_DESIGN of
                             objective agni: schem2pack.schem_id of the schematic; storage
                             agni:site DESIGN: the corner) and prints the closing message with
                             the lever positions
  NAME_help, NAME_clear_labels

**Seams.** `place template` runs block and shape updates (only `strict` does not, and 26.4's
client does not show blocks placed that way). A block whose support is not there when its tile
lands is removed: a wall torch on the edge of a tile whose block is in the next tile. The loader
finds every block of the schematic whose support is in another tile (schem2pack.seam_blocks; any
direction) and does two things: NAME_build_0 sets those support blocks before the first tile, so
the torch finds its block when its tile lands (the later tile then writes the same block again);
and NAME_seam sets a torch that is gone all the same and refuses to say "placed" without it. A
build with a supported block on its lowest level needs ground under it: the loader stops.

--corner is where the schematic's minimum corner goes, in world coordinates. Everything is placed
at fixed coordinates, so /function agni:NAME works from anywhere, and running NAME_build_0 again
repairs a missing tile. `agni:all` loses this design; in a pack with no other design `all`,
`help` and `clear_labels` go too (NAME_help and NAME_clear_labels take their place), so this pack
and a pack of other designs can lie in one world. Function files are UTF-8 with LF line ends.
"""
import argparse
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import schem2pack as sp  # noqa: E402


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


def say(text, color, sel="@a"):
    return f"tellraw {sel} " + json.dumps({"text": text, "color": color}, ensure_ascii=True, separators=(",", ":"))


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("pack")
    ap.add_argument("design")
    ap.add_argument("--corner", type=int, nargs=3, required=True, metavar=("X", "Y", "Z"))
    ap.add_argument("--name", default="cpu")
    ap.add_argument("--ports", help="the design's ports sidecar (the schematic next to it)")
    ap.add_argument("--schem", help="the design's schematic; default: next to --ports")
    ap.add_argument("--batch", type=int, default=12, help="tiles per function")
    ap.add_argument("--gap", type=int, default=10, help="game ticks between two batches")
    ap.add_argument("--poll", type=int, default=20, help="game ticks between two looks at the chunks")
    ap.add_argument("--timeout", type=int, default=90, help="looks at the chunks before the tiles are placed anyway")
    ap.add_argument("--view-lamps", action="store_true", help="move the player north of the lamps of --ports, looking south at them")
    ap.add_argument("--done", default="Flip the levers under the green labels.", help="what to do next, said when the last tile is placed")
    ap.add_argument("--forceload", help="ignored: the force-load is computed from the corner and the size")
    ap.add_argument("--start", type=int, help="ignored: the loader waits for the chunks, not for a time")
    a = ap.parse_args()
    schem = a.schem or (a.ports[:-len(".ports.json")] + ".schem" if a.ports else None)
    assert schem and os.path.isfile(schem), "the schematic is needed (--schem, or --ports with the schematic next to it)"
    name, design = a.name, a.design
    T = sp.TILE

    fn = os.path.join(a.pack, "data", "agni", "function")
    keep = os.path.join(a.pack, "agni_loader.json")
    src = os.path.join(fn, design + ".mcfunction")
    lines = [l.rstrip("\r\n") for l in open(src, encoding="utf-8")] if os.path.isfile(src) else []
    tile_lines = [l for l in lines if l.startswith("place template ")]
    if tile_lines:
        labels = [l.split("run ", 1)[1] if l.startswith("execute align xyz run summon ") else l
                  for l in lines if l.startswith("summon ") or l.startswith("execute align xyz run summon ")]
        saved = json.load(open(keep, encoding="utf-8")) if os.path.isfile(keep) else {}
        saved[design] = {"tiles": tile_lines, "labels": labels}
        with open(keep, "w", encoding="utf-8", newline="\n") as f:
            json.dump(saved, f, indent=1)
    else:
        assert os.path.isfile(keep) and design in json.load(open(keep, encoding="utf-8")), \
            f"{src} places no tiles and {keep} has none for {design}: run schem2pack.py first"
        d = json.load(open(keep, encoding="utf-8"))[design]
        tile_lines, labels = d["tiles"], d["labels"]
    # schem2pack puts the minimum corner at ~2 ~1 ~2 of whoever runs its function
    pat = re.compile(r"place template agni:(\S+)/(t(\d+)_(\d+)) ~(-?\d+) ~(-?\d+) ~(-?\d+)")
    tiles = []   # (tile id, i, k)
    for t in tile_lines:
        m = pat.fullmatch(t)
        assert m and m.group(1) == design, t
        i, k = int(m.group(3)), int(m.group(4))
        assert (int(m.group(5)), int(m.group(6)), int(m.group(7))) == (2 + T * i, 1, 2 + T * k), f"unexpected tile offset: {t}"
        tiles.append((m.group(2), i, k))
    cx, cy, cz = a.corner
    (w, h, l), ids, pal, _ = sp.schem_cells(schem)
    assert len(tiles) == len(list(sp.tiles_of((w, h, l)))), f"{len(tiles)} tiles in the pack, the schematic of {w}x{h}x{l} has {len(list(sp.tiles_of((w, h, l))))}"
    W = lambda x, y, z: f"{x + cx} {y + cy} {z + cz}"
    # labels: relative to the minimum corner, on .0 so that an integer x or z is not moved to the block's centre
    at_labels = f"execute positioned {cx - 2}.0 {cy - 1} {cz - 2}.0 run "

    # the clock generator's tiles first, in one tick
    side = json.load(open(a.ports, encoding="utf-8")) if a.ports else {}
    box = side.get("clock", {}).get("box")
    first = []
    if box:
        first = [t for t in tiles if T * t[1] <= box[1][0] and T * t[1] + T > box[0][0] and T * t[2] <= box[1][2] and T * t[2] + T > box[0][2]]
        tiles = first + [t for t in tiles if t not in first]
    batches = [tiles[:max(a.batch, len(first))]]
    rest = tiles[len(batches[0]):]
    batches += [rest[i:i + a.batch] for i in range(0, len(rest), a.batch)]
    order = {(i, k): n for n, (_, i, k) in enumerate(tiles)}

    # blocks whose support is in another tile; one block of every tile that says the tile is there
    seam, outside = sp.seam_blocks(schem)
    assert not outside, (f"{len(outside)} blocks on the lowest level need a block under the build (first: {outside[0]}): "
                         "the corner would have to stand on solid ground")
    late = [s for s in seam if order[(s[2][0] // T, s[2][2] // T)] > order[(s[0][0] // T, s[0][2] // T)]]
    supports = sorted({(s[2], s[3]) for s in seam})
    for _, st in supports:
        assert sp.support_of(*sp.split_state(st)) is None, f"a seam support that needs a support itself: {st}"
    import numpy as np
    plain = [i for i, n in pal.items() if n in ("minecraft:stone", "minecraft:sandstone")]
    other = [i for i, n in pal.items() if n != "minecraft:air" and i not in plain]
    early = {p for p, _ in supports}   # set before the tiles: no proof that a tile is there
    sentinels = []
    for _, i, k in tiles:
        sub = ids[:, T * k:T * k + T, T * i:T * i + T]
        for group in (plain, other):
            pos = [q for q in np.argwhere(np.isin(sub, group)).tolist() if (q[2] + T * i, q[0], q[1] + T * k) not in early]
            if pos:
                y, z, x = pos[len(pos) // 2]
                sentinels.append((x + T * i, y, z + T * k, pal[int(sub[y, z, x])].split("[")[0]))
                break
    assert len(sentinels) == len(tiles), "a tile without a block: nothing says whether it was placed"
    sid = sp.schem_id(schem)
    obj = "agni"
    sc = lambda v: f"#{name}_{v} {obj}"

    # ---- NAME: force-load, then wait
    cx0, cx1, cz0, cz1 = cx >> 4, (cx + w - 1) >> 4, cz >> 4, (cz + l - 1) >> 4
    chunks = [(x, z) for x in range(cx0, cx1 + 1) for z in range(cz0, cz1 + 1)]
    head = [f"# {name}: force-load the {len(chunks)} chunks of {design}, wait for them, place it in batches (minimum corner {cx} {cy} {cz})"]
    for x0 in range(cx0, cx1 + 1, 16):
        for z0 in range(cz0, cz1 + 1, 16):
            head.append(f"forceload add {16 * x0} {16 * z0} {16 * min(x0 + 15, cx1) + 15} {16 * min(z0 + 15, cz1) + 15}")
    secs = max(1, -(-a.gap * len(batches) // 20))
    head += [say(f"agni: force-loading the area of {design}. The {len(tiles)} tiles follow when every chunk is loaded, about {secs:.0f} s "
                 "of placing. Keep the tick rate normal until the placed message.", "yellow"),
             f"scoreboard objectives add {obj} dummy",
             f"scoreboard players set {sc('wt')} 0",
             f"schedule function agni:{name}_wait {a.poll}t"]
    view, glass = "", []
    if a.view_lamps:
        assert a.ports, "--view-lamps needs --ports"
        eye, target, n, total = viewpoint(a.ports)
        e = [v + c for v, c in zip(eye, a.corner)]
        head.append("tp @s " + " ".join(f"{v:g}" for v in e) + " facing " + " ".join(f"{v + c:g}" for v, c in zip(target, a.corner)))
        view = f"; the player is put at {head[-1][6:]}, {n} of {total} lamps in sight"
        gx, gy, gz = int(e[0] // 1), int(e[1] // 1) - 1, int(e[2] // 1)
        if not (cx <= gx < cx + w and cy <= gy < cy + h and cz <= gz < cz + l):
            # a block to stand on at the viewpoint (outside the build's box); the wait sets it too,
            # because the chunk may not be loaded in the tick of the teleport
            glass = [f"setblock {gx} {gy} {gz} minecraft:glass keep"]
    sp.write_fn(os.path.join(fn, name + ".mcfunction"), head + glass)

    # ---- NAME_wait
    wait = [f"# {name}: start placing when every chunk of the build is loaded (a look every {a.poll} ticks; after {a.timeout} looks place anyway)",
            f"scoreboard players add {sc('wt')} 1", f"scoreboard players set {sc('unl')} 0"]
    wait += [f"execute unless loaded {16 * x} {cy} {16 * z} run scoreboard players add {sc('unl')} 1" for x, z in chunks]
    un = f"execute if score {sc('unl')} matches 1.. "
    wait += glass + [
        un + 'run title @a actionbar [{"text":"agni: waiting for chunks, ","color":"yellow"},{"score":{"name":"#%s_unl","objective":"%s"},"color":"yellow"},'
             '{"text":" not loaded yet","color":"yellow"}]' % (name, obj),
        un + f"if score {sc('wt')} matches ..{a.timeout - 1} run schedule function agni:{name}_wait {a.poll}t",
        un + f"if score {sc('wt')} matches {a.timeout}.. run " + say(
            f"agni: some chunks still report as not loaded after {a.timeout} looks. Placing anyway; the check at the end says whether tiles are missing.", "red"),
        un + f"if score {sc('wt')} matches {a.timeout}.. run function agni:{name}_build_0",
        f"execute if score {sc('unl')} matches 0 run function agni:{name}_build_0"]
    sp.write_fn(os.path.join(fn, name + "_wait.mcfunction"), wait)

    # ---- the batches
    done = 0
    for i, b in enumerate(batches):
        out = []
        if i == 0 and supports:
            out.append(f"# the blocks that hold a block of another tile ({len(seam)} wall torches and the like on tile seams): first, so that")
            out.append("# the game does not remove those when their tile lands before the tile of their support")
            out += [f"setblock {W(*p)} {st}" for p, st in supports]
        out += [f"place template agni:{design}/{t} {W(T * ti, 0, T * tk)}" for t, ti, tk in b]
        done += len(b)
        if i + 1 < len(batches):
            out.append('title @a actionbar {"text":"placing %s: %d of %d tiles","color":"yellow"}' % (design, done, len(tiles)))
            out.append(f"schedule function agni:{name}_build_{i + 1} {a.gap}t")
        else:
            # the labels carry a tag of their own, so that running the build again replaces them
            tag = f"agni_{design}"
            assert all(l.count('Tags:["agni"]') == 1 for l in labels), "a label without the agni tag"
            out.append(f"kill @e[type=minecraft:text_display,tag={tag}]")
            out += [at_labels + l.replace('Tags:["agni"]', f'Tags:["agni","{tag}"]') for l in labels]
            out.append(f"schedule function agni:{name}_finish {a.gap}t")
        sp.write_fn(os.path.join(fn, f"{name}_build_{i}.mcfunction"), out)
    i = len(batches)   # stale batches of an earlier, larger build
    while os.path.exists(os.path.join(fn, f"{name}_build_{i}.mcfunction")):
        os.remove(os.path.join(fn, f"{name}_build_{i}.mcfunction"))
        i += 1

    # ---- the end: every tile, every seam block, then the message
    nt, ns = len(sentinels), len(seam)
    fin = [f"# {name}: one block of every tile must be there before the build is called placed",
           f"scoreboard objectives add {obj} dummy", f"scoreboard players set {sc('ok')} 0"]
    fin += [f"execute if block {W(x, y, z)} {b} run scoreboard players add {sc('ok')} 1" for x, y, z, b in sentinels]
    fin += [f"execute unless score {sc('ok')} matches {nt} run " + 'tellraw @a [{"text":"agni: only ","color":"red"},{"score":{"name":"#%s_ok","objective":"%s"},"color":"red"},'
            '{"text":" of %d tiles of %s are in place (chunks were not loaded in time). Run /function agni:%s_build_0 again and wait for this message.","color":"red"}]'
            % (name, obj, nt, design, name),
            f"execute if score {sc('ok')} matches {nt} run function agni:{name}_seam"]
    sp.write_fn(os.path.join(fn, name + "_finish.mcfunction"), fin)
    sm = [f"# {name}: blocks whose support is in another tile. Where one is gone (the game removes a block whose support",
          "# is not there when its tile lands) it is set again; keep = only into air.",
          f"scoreboard players set {sc('seam')} 0"]
    sm += [f"setblock {W(*p)} {st} keep" for p, st, _, _ in seam]
    sm += [f"execute if block {W(*p)} {st.split('[')[0]} run scoreboard players add {sc('seam')} 1" for p, st, _, _ in seam]
    sm += [f"execute unless score {sc('seam')} matches {ns} run " + 'tellraw @a [{"text":"agni: only ","color":"red"},{"score":{"name":"#%s_seam","objective":"%s"},"color":"red"},'
           '{"text":" of %d blocks on the tile seams of %s are in place. Run /function agni:%s_finish again; if it stays, /function agni:%s_build_0.","color":"red"}]'
           % (name, obj, ns, design, name, name),
           f"execute if score {sc('seam')} matches {ns} run function agni:{name}_done"]
    sp.write_fn(os.path.join(fn, name + "_seam.mcfunction"), sm)
    levers = "".join(f" Lever {n}: {x + cx} {y + cy} {z + cz}." for n, (x, y, z) in sorted(side.get("inputs", {}).items()))
    sp.write_fn(os.path.join(fn, name + "_done.mcfunction"), [
        f"# {name}: every tile and every seam block is there. The build's id is the schematic's (schem2pack.schem_id); the self-test reads both.",
        f"scoreboard players set #id_{design} {obj} {sid}",
        f"data modify storage agni:site {design} set value {{x:{cx},y:{cy},z:{cz}}}",
        say(f"{design} placed. {a.done}{levers}", "green")])
    sp.write_fn(os.path.join(fn, name + "_clear_labels.mcfunction"), [f"kill @e[type=minecraft:text_display,tag=agni_{design}]"])
    sp.write_fn(os.path.join(fn, name + "_help.mcfunction"), [say(
        f"agni: /function agni:{name} force-loads and places {design} at {cx} {cy} {cz} (if tiles are missing it says so: "
        f"/function agni:{name}_build_0 places them again); /function agni:{name}_clear_labels removes the labels.", "yellow", "@s")])

    # ---- no function that places every tile at the player
    for f in (design + ".mcfunction", design + "_forceload.mcfunction"):
        if os.path.isfile(os.path.join(fn, f)):
            os.remove(os.path.join(fn, f))
    allf = os.path.join(fn, "all.mcfunction")
    others = False
    if os.path.isfile(allf):
        kept, mine = [], False
        for ln in [x.rstrip("\r\n") for x in open(allf, encoding="utf-8")]:
            if ln.startswith("place template "):
                mine = ln.startswith(f"place template agni:{design}/")
                others = others or not mine
            elif not (ln.startswith("summon ") or ln.startswith("execute align xyz run summon ") or ln.startswith("setblock ")):
                mine = False
            if not mine:
                kept.append(ln)
        if others:
            sp.write_fn(allf, kept)
            # the pack's help named this design among those that agni:<design> places
            rest_names = sorted({m.group(1) for ln in kept for m in [re.match(r"place template agni:([a-z0-9_]+)/", ln)] if m})
            sp.write_fn(os.path.join(fn, "help.mcfunction"), [say(
                f"agni: /function agni:<design> places one design next to you ({', '.join(rest_names)}); /function agni:all places them all; "
                f"/function agni:{name} places {design} at {cx} {cy} {cz}; /function agni:clear_labels removes the labels.", "yellow", "@s")])
        else:
            os.remove(allf)
    if not others:
        for f in ("help.mcfunction", "clear_labels.mcfunction"):
            if os.path.isfile(os.path.join(fn, f)):
                os.remove(os.path.join(fn, f))
    with open(keep, encoding="utf-8") as f:
        saved = json.load(f)
    saved[design].update({"name": name, "corner": [cx, cy, cz], "id": sid, "schem": schem.replace("\\", "/"), "tiles_placed": len(tiles),
                          "seam_blocks": ns, "seam_supports": len(supports), "seam_blocks_before_their_support": len(late),
                          "chunks": len(chunks), "batches": len(batches)})
    with open(keep, "w", encoding="utf-8", newline="\n") as f:
        json.dump(saved, f, indent=1)
    print(f"{fn}: {name}.mcfunction, {name}_wait, {len(batches)} build functions ({len(tiles)} tiles, {len(labels)} labels), {name}_finish, "
          f"{name}_seam ({ns} blocks whose support is in another tile, {len(late)} of them in a tile placed before it; "
          f"{len(supports)} support blocks set first), {name}_done (build id {sid}); {len(chunks)} chunks force-loaded; "
          f"minimum corner {cx} {cy} {cz}, about {secs:.0f} s to place{view}"
          + (f"; the clock generator's {len(first)} tiles are in the first batch" if first else ""))


if __name__ == "__main__":
    main()
