"""Turn agni-pnr vanilla schematics into a vanilla Java Edition data pack.

    python tools/mc/schem2pack.py OUT_DIR --jar <.minecraft>/versions/<v>/<v>.jar DESIGN.schem [...]

Each DESIGN.schem (Sponge v2, as written by `agni-pnr export-vanilla`, i.e. every block in its settled
state) and its DESIGN.ports.json sidecar become:

- structure templates `data/agni/structure/<design>/t<i>_<k>.nbt`: the design cut into tiles of at most
  48 x 48 blocks (x, z); every block of the box is written, air included, so the volume is cleared;
- a function `agni:<design>` that places the tiles with `place template` and floating labels (text
  displays) over the ports: inputs green, clock inputs aqua, outputs gold. Placement runs the normal
  block updates (the file is the settled state, so they change nothing); `--strict` places with
  `strict` (no updates, as the sign-off loads the file), but in 26.4 the client did not show those blocks;
- `agni:all` (every design, laid out in rows), `agni:clear_labels`, `agni:help`.

The design's minimum corner goes to ~2 ~1 ~2 of the player (one air block over the ground) for a
single design. The pack format, DataVersion and palette keys come from the game jar (`version.json`:
`pack_version.data_major`, `world_version`; one of the game's own structure files: 26.4 uses
`id`/`properties`, the Minecraft Wiki documents `Name`/`Properties`). See tools/mc/README.md.
"""
import argparse
import fnmatch
import gzip
import io
import json
import os
import struct
import sys

TILE = 48

# --- NBT ---------------------------------------------------------------------------------------
END, BYTE, SHORT, INT, LONG, FLOAT, DOUBLE, BYTES, STRING, LIST, COMPOUND, INTS, LONGS = range(13)


def read_nbt(data):
    f = io.BytesIO(data)

    def rd(fmt):
        return struct.unpack(">" + fmt, f.read(struct.calcsize(">" + fmt)))[0]

    def rstr():
        n = rd("H")
        return f.read(n).decode("utf-8")

    def payload(t):
        if t == BYTE:
            return rd("b")
        if t == SHORT:
            return rd("h")
        if t == INT:
            return rd("i")
        if t == LONG:
            return rd("q")
        if t == FLOAT:
            return rd("f")
        if t == DOUBLE:
            return rd("d")
        if t == BYTES:
            return f.read(rd("i"))
        if t == STRING:
            return rstr()
        if t == LIST:
            et, n = rd("b"), rd("i")
            return [payload(et) for _ in range(n)]
        if t == COMPOUND:
            out = {}
            while True:
                tt = rd("b")
                if tt == END:
                    return out
                k = rstr()
                out[k] = (tt, payload(tt))
        if t == INTS:
            return [rd("i") for _ in range(rd("i"))]
        if t == LONGS:
            return [rd("q") for _ in range(rd("i"))]
        raise ValueError(f"NBT tag {t}")

    t = rd("b")
    assert t == COMPOUND, "root is not a compound"
    rstr()
    return payload(COMPOUND)


def plain(v):
    """(tag, value) tree -> plain Python values (compounds keep their tags one level down)."""
    t, x = v
    if t == COMPOUND:
        return {k: plain(e) for k, e in x.items()}
    if t == LIST:
        return x
    return x


class W:
    def __init__(self):
        self.b = io.BytesIO()

    def put(self, fmt, *v):
        self.b.write(struct.pack(">" + fmt, *v))

    def s(self, txt):
        e = txt.encode("utf-8")
        self.put("H", len(e))
        self.b.write(e)

    def tag(self, t, v):
        """v is typed: INT -> int, STRING -> str, LIST -> (elem_tag, [values]), COMPOUND -> {k: (t, v)}."""
        if t == BYTE:
            self.put("b", v)
        elif t == SHORT:
            self.put("h", v)
        elif t == INT:
            self.put("i", v)
        elif t == LONG:
            self.put("q", v)
        elif t == FLOAT:
            self.put("f", v)
        elif t == DOUBLE:
            self.put("d", v)
        elif t == STRING:
            self.s(v)
        elif t == LIST:
            et, items = v
            self.put("b", et if items else END)
            self.put("i", len(items))
            for it in items:
                self.tag(et, it)
        elif t == COMPOUND:
            for k, (tt, vv) in v.items():
                self.put("b", tt)
                self.s(k)
                self.tag(tt, vv)
            self.put("b", END)
        elif t == INTS:
            self.put("i", len(v))
            for x in v:
                self.put("i", x)
        else:
            raise ValueError(f"cannot write tag {t}")


def write_nbt_gz(path, root):
    w = W()
    w.put("b", COMPOUND)
    w.s("")
    w.tag(COMPOUND, root)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with gzip.open(path, "wb") as f:
        f.write(w.b.getvalue())


# --- Sponge v2 schematic -----------------------------------------------------------------------
def read_schem(path):
    with open(path, "rb") as f:
        raw = f.read()
    root = read_nbt(gzip.decompress(raw) if raw[:2] == b"\x1f\x8b" else raw)
    if "Schematic" in root and root["Schematic"][0] == COMPOUND and len(root) == 1:
        root = root["Schematic"][1]
    w, h, l = (root[k][1] & 0xFFFF for k in ("Width", "Height", "Length"))
    pal = {idx: name for name, (_, idx) in root["Palette"][1].items()}
    data = root["BlockData"][1]
    ids, i = [], 0
    while i < len(data):  # varints
        v, shift = 0, 0
        while True:
            b = data[i]
            i += 1
            v |= (b & 0x7F) << shift
            if not b & 0x80:
                break
            shift += 7
        ids.append(v)
    assert len(ids) == w * h * l, f"{path}: {len(ids)} blocks for {w}x{h}x{l}"
    ents = {}
    for be in root.get("BlockEntities", (LIST, []))[1]:
        pos = be["Pos"][1]
        nbt = {k: v for k, v in be.items() if k not in ("Pos", "Id")}
        nbt["id"] = (STRING, be["Id"][1])
        ents[tuple(pos)] = nbt
    return (w, h, l), [pal[x] for x in ids], ents


def split_state(s):
    if "[" not in s:
        return s, {}
    name, rest = s.split("[", 1)
    props = dict(kv.split("=", 1) for kv in rest.rstrip("]").split(",") if kv)
    return name, props


# --- pack --------------------------------------------------------------------------------------
def tiles_of(size):
    w, _, l = size
    for x0 in range(0, w, TILE):
        for z0 in range(0, l, TILE):
            yield x0, z0, min(TILE, w - x0), min(TILE, l - z0)


def write_design(out, name, schem, data_version):
    size, blocks, ents = read_schem(schem)
    w, h, l = size
    tiles = []
    for x0, z0, tw, tl in tiles_of(size):
        palette, index, bl = [], {}, []
        for y in range(h):
            for z in range(z0, z0 + tl):
                for x in range(x0, x0 + tw):
                    st = blocks[(y * l + z) * w + x]
                    if st not in index:
                        index[st] = len(palette)
                        n, props = split_state(st)
                        entry = {KEYS[0]: (STRING, n)}
                        if props:
                            entry[KEYS[1]] = (COMPOUND, {k: (STRING, v) for k, v in props.items()})
                        palette.append(entry)
                    b = {"state": (INT, index[st]), "pos": (LIST, (INT, [x - x0, y, z - z0]))}
                    if (x, y, z) in ents:
                        b["nbt"] = (COMPOUND, ents[(x, y, z)])
                    bl.append(b)
        root = {
            "DataVersion": (INT, data_version),
            "size": (LIST, (INT, [tw, h, tl])),
            "palette": (LIST, (COMPOUND, palette)),
            "blocks": (LIST, (COMPOUND, bl)),
            "entities": (LIST, (COMPOUND, [])),
        }
        t = f"t{x0 // TILE}_{z0 // TILE}"
        write_nbt_gz(os.path.join(out, "data", "agni", "structure", name, t + ".nbt"), root)
        tiles.append((t, x0, z0))
    ports, labels = {}, {}
    stem = os.path.splitext(schem)[0]
    if os.path.isfile(stem + ".ports.json"):
        ports = json.load(open(stem + ".ports.json"))
    if os.path.isfile(stem + ".labels.json"):
        labels = json.load(open(stem + ".labels.json", encoding="utf-8"))
    return size, tiles, ports, labels


def label(x, y, z, text, color, scale=1.0, width=200):
    """A floating text display that always faces the player (billboard center)."""
    t = json.dumps(text)
    tf = ""
    if scale != 1.0:
        tf = (f",transformation:{{left_rotation:[0f,0f,0f,1f],right_rotation:[0f,0f,0f,1f],"
              f"translation:[0f,0f,0f],scale:[{scale:g}f,{scale:g}f,{scale:g}f]}}")
    return (f'summon minecraft:text_display ~{x + 0.5:g} ~{y:g} ~{z + 0.5:g} '
            f'{{text:{{text:{t},color:"{color}"}},billboard:"center",shadow:1b,line_width:{width},'
            f'Tags:["agni"]{tf}}}')


STRICT = False
# palette entry keys: the Minecraft Wiki documents Name / Properties; the structure files inside the
# 26.4 jar use id / properties, and 26.4 places air for a Name / Properties palette. With --jar the
# keys are read from the game's own structure files.
KEYS = ("Name", "Properties")


def detect(jar):
    """version.json and the palette keys of the game's own structure files, from versions/<v>/<v>.jar."""
    import zipfile
    z = zipfile.ZipFile(jar)
    v = json.loads(z.read("version.json"))
    for nm in z.namelist():
        if nm.startswith("data/minecraft/structure/") and nm.endswith(".nbt"):
            pal = read_nbt(gzip.decompress(z.read(nm)))["palette"][1]
            if pal:
                k = set(pal[0].keys())
                return v, ("id", "properties") if "id" in k else ("Name", "Properties")
    return v, KEYS


def bus(pname):
    """'a[3]' -> ('a', 3); 'y' -> ('y', None)."""
    if pname.endswith("]") and "[" in pname:
        b, i = pname[:-1].split("[", 1)
        if i.isdigit():
            return b, int(i)
    return pname, None


def place_cmds(name, size, tiles, ports, ox, oy, oz, labels=None):
    """Templates, then labels: a big title and description over the design, a group label per bus
    (from labels["groups"] or the bus name), and a small label per port bit (labels["ports"] or the
    bit's name). Inputs green, clock aqua, outputs gold. labels["areas"] ({"ONES": ["ones_*"], ...})
    puts one big label over the pads whose names match a glob and drops their own labels (a lamp
    digit reads better without 21 names floating over it)."""
    labels = labels or {}
    w, h, l = size
    tail = " none none 1 0 strict" if STRICT else ""
    cmds = [f"place template agni:{name}/{t} ~{ox + x0} ~{oy} ~{oz + z0}{tail}" for t, x0, z0 in tiles]
    clocks = {tuple(p) for p in ports.get("clock_pins", [])}
    names = labels.get("ports", {})
    groups = labels.get("groups", {})
    big = float(labels.get("scale", 1.0))
    allp = {**ports.get("inputs", {}), **ports.get("outputs", {})}
    covered = set()
    for text, pats in labels.get("areas", {}).items():
        hit = [(n, p) for n, p in allp.items() if any(fnmatch.fnmatchcase(n, g) for g in pats)]
        if not hit:
            continue
        covered |= {n for n, _ in hit}
        xs = [p[0] for _, p in hit]
        zs = [p[2] for _, p in hit]
        # north of the pads, so it does not cover them when seen from above
        cmds.append(label(ox + (min(xs) + max(xs)) / 2, oy + max(p[1] for _, p in hit) + 2,
                          oz + min(zs) - 4, text, "gold", 3.5 * big, 400))
    for kind, color in (("inputs", "green"), ("outputs", "gold")):
        seen = {}
        for pname, (px, py, pz) in sorted(ports.get(kind, {}).items()):
            if pname in covered:
                continue
            c = color
            if kind == "inputs" and (pname in ("clk", "clock") or (px, py, pz) in clocks):
                c = "aqua"
            b, i = bus(pname)
            short = names.get(pname, f"{b}{i}" if i is not None else pname)
            cmds.append(label(ox + px, oy + py + 1.4, oz + pz, short, c, 1.4 * big))
            seen.setdefault((b, c), []).append((px, py, pz))
        for (b, c), pts in seen.items():
            if len(pts) < 2 and b not in groups:
                continue
            xs = [p[0] for p in pts]
            cx = (min(xs) + max(xs)) / 2
            cmds.append(label(ox + cx, oy + max(p[1] for p in pts) + 3.6, oz + min(p[2] for p in pts),
                              groups.get(b, b), c, 2.2 * big, 400))
    title = labels.get("title", name)
    desc = labels.get("desc")
    top = oy + h + 6
    cmds.append(label(ox + w / 2 - 0.5, top + (3 if desc else 0), oz + l / 2 - 0.5, title, "white", 5 * big, 400))
    if desc:
        cmds.append(label(ox + w / 2 - 0.5, top, oz + l / 2 - 0.5, desc, "yellow", 2.5 * big, 500))
    return cmds


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("out")
    ap.add_argument("--jar", help="the game's versions/<v>/<v>.jar: pack format, DataVersion and palette keys")
    ap.add_argument("--version-json", help="the game's version.json, without --jar (palette keys Name/Properties)")
    ap.add_argument("--row-width", type=int, default=260, help="agni:all wraps to a new row past this many blocks")
    ap.add_argument("--strict", action="store_true",
                    help="place templates with `strict` (no block/shape updates); in 26.4 the client did not show them")
    ap.add_argument("schems", nargs="+")
    a = ap.parse_args()
    global STRICT, KEYS
    STRICT = a.strict
    if a.jar:
        v, KEYS = detect(a.jar)
    else:
        v = json.load(open(a.version_json))
    fmt = v["pack_version"]["data_major"]
    data_version = v["world_version"]
    os.makedirs(a.out, exist_ok=True)
    json.dump({"pack": {"description": f"agni-pnr redstone designs ({v['id']})", "min_format": fmt, "max_format": fmt}},
              open(os.path.join(a.out, "pack.mcmeta"), "w"), indent=2)
    fn_dir = os.path.join(a.out, "data", "agni", "function")
    os.makedirs(fn_dir, exist_ok=True)
    designs = []
    for s in a.schems:
        name = os.path.splitext(os.path.basename(s))[0].lower()
        size, tiles, ports, labels = write_design(a.out, name, s, data_version)
        designs.append((name, size, tiles, ports, labels))
        with open(os.path.join(fn_dir, name + ".mcfunction"), "w") as f:
            f.write(f"# agni-pnr: {name} ({size[0]}x{size[1]}x{size[2]}), min corner at ~2 ~1 ~2\n")
            f.write("\n".join(place_cmds(name, size, tiles, ports, 2, 1, 2, labels)) + "\n")
            f.write(f'tellraw @s {{"text":"agni: placed {name}. Flip the levers under the green labels.","color":"yellow"}}\n')
        print(f"{name}: {size[0]}x{size[1]}x{size[2]}, {len(tiles)} tiles, "
              f"{len(ports.get('inputs', {}))} inputs, {len(ports.get('outputs', {}))} outputs")
    # all designs in rows, 10 blocks apart
    cmds, x, z, row_depth = [], 2, 2, 0
    for name, size, tiles, ports, labels in designs:
        if x > 2 and x + size[0] > a.row_width:
            x, z, row_depth = 2, z + row_depth + 20, 0
        cmds += place_cmds(name, size, tiles, ports, x, 1, z, labels)
        x += size[0] + 16
        row_depth = max(row_depth, size[2])
    with open(os.path.join(fn_dir, "all.mcfunction"), "w") as f:
        f.write("# agni-pnr: every design, in rows starting at ~2 ~1 ~2\n" + "\n".join(cmds) + "\n")
        f.write('tellraw @s {"text":"agni: placed every design. Green labels = input levers, aqua = clock, gold = outputs.","color":"yellow"}\n')
    with open(os.path.join(fn_dir, "clear_labels.mcfunction"), "w") as f:
        f.write("kill @e[type=minecraft:text_display,tag=agni]\n")
    with open(os.path.join(fn_dir, "help.mcfunction"), "w") as f:
        names = ", ".join(d[0] for d in designs)
        f.write(f'tellraw @s {{"text":"agni: /function agni:<design> places one design next to you ({names}); '
                f'/function agni:all places them all; /function agni:clear_labels removes the labels.","color":"yellow"}}\n')
    print(f"pack format {fmt}, DataVersion {data_version}, palette keys {KEYS}: {a.out}")


if __name__ == "__main__":
    main()
