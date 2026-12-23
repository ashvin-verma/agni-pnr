"""Turn agni-pnr vanilla schematics into a vanilla Java Edition data pack.

    python tools/mc/schem2pack.py OUT_DIR --jar <.minecraft>/versions/<v>/<v>.jar DESIGN.schem [...]

Each DESIGN.schem (Sponge v2, as written by `agni-pnr export-vanilla`, i.e. every block in its settled
state) and its DESIGN.ports.json sidecar become:

- structure templates `data/agni/structure/<design>/t<i>_<k>.nbt`: the design cut into tiles of at most
  48 x 48 blocks (x, z); every block of the box is written, air included, so the volume is cleared;
- a function `agni:<design>` that places the tiles with `place template` and floating labels (text
  displays) over the ports: inputs green, clock inputs aqua, outputs gold. Placement runs the normal
  block and shape updates. The file is the settled state, so they change nothing inside a tile; at
  a seam they do: a block whose support is in a tile that comes later in the function (a wall
  torch on the tile's edge) is removed by the game, so the function sets those blocks again after
  the last tile (`seam_blocks`). `--strict` places with `strict` (no updates, as the sign-off loads
  the file), but in 26.4 the client did not show those blocks;
- `agni:all` (every design, laid out in rows), `agni:clear_labels`, `agni:help`.

A design of more than a few tiles is not placed by `agni:<design>` (one tick, at the player, no
force-loading): `tools/mc/loader.py` replaces that function by a loader. `--keep-tiles` writes
the functions for tiles that are in OUT_DIR already. Function files are UTF-8 with LF line ends.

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


def schem_root(path):
    with open(path, "rb") as f:
        raw = f.read()
    root = read_nbt(gzip.decompress(raw) if raw[:2] == b"\x1f\x8b" else raw)
    if "Schematic" in root and root["Schematic"][0] == COMPOUND and len(root) == 1:
        root = root["Schematic"][1]
    return root


def schem_cells(path):
    """((w, h, l), palette index of every cell as a numpy array [y, z, x], {index: state}, block
    entities) of a schematic: read_schem without its list of one string per cell."""
    os.environ.setdefault("OPENBLAS_NUM_THREADS", "1")   # its thread buffers are half a GB of commit
    import numpy as np
    root = schem_root(path)
    w, h, l = (root[k][1] & 0xFFFF for k in ("Width", "Height", "Length"))
    pal = {idx: name for name, (_, idx) in root["Palette"][1].items()}
    b = np.frombuffer(root["BlockData"][1], dtype=np.uint8)
    cont = b >= 128                       # varints of one or two bytes (a palette under 16,384)
    if not cont.any():
        ids = b
    else:
        assert not (cont[1:] & cont[:-1]).any() and not cont[-1], f"{path}: a palette index of three bytes"
        v = (b & 0x7F).astype(np.uint16)
        v[:-1] += (b[1:].astype(np.uint16) << 7) * cont[:-1]
        start = np.ones(len(b), dtype=bool)
        start[1:] = ~cont[:-1]
        ids = v[start]
    assert len(ids) == w * h * l, f"{path}: {len(ids)} blocks for {w}x{h}x{l}"
    ents = {}
    for be in root.get("BlockEntities", (LIST, []))[1]:
        ents[tuple(be["Pos"][1])] = {k: v for k, v in be.items() if k != "Pos"}
    return (w, h, l), ids.reshape(h, l, w), pal, ents


def schem_id(path):
    """A number from 1 to 2^31 - 1 that names a schematic's content: its size, the block state of
    every cell and the block entities (31 bits of a SHA-256; not of the file's bytes, gzip stamps
    the time). A build pack writes it into the world when the build stands (score #id_<design>
    of objective agni) and a test pack refuses a build with another id. It tells two builds
    apart; it is no proof against a made-up file."""
    import hashlib
    import numpy as np
    (w, h, l), ids, pal, ents = schem_cells(path)
    names = sorted(pal.values())
    rank = np.zeros(max(pal) + 1, dtype=np.uint16)
    for i, n in pal.items():
        rank[i] = names.index(n)
    d = hashlib.sha256()
    d.update(f"{w} {h} {l}\n".encode() + "\n".join(names).encode("utf-8") + b"\n")
    d.update(rank[ids].astype("<u2").tobytes())
    for pos in sorted(ents):
        d.update(repr((pos, sorted((k, repr(v)) for k, v in ents[pos].items()))).encode("utf-8"))
    return int(d.hexdigest()[:8], 16) & 0x7FFFFFFF or 1


# A block that needs another block to stay, and where that block is, seen from it. The Minecraft
# Wiki: a redstone torch "is removed if its attachment block is moved, removed, or destroyed";
# dust, repeaters, comparators and levers need the block they stand or hang on in the same way.
# A wall torch's `facing` points away from its support.
WALL_SUPPORT = {"north": (0, 0, 1), "south": (0, 0, -1), "west": (1, 0, 0), "east": (-1, 0, 0)}
FLOOR_SUPPORTED = ("minecraft:redstone_wire", "minecraft:repeater", "minecraft:comparator", "minecraft:redstone_torch")


def support_of(name, props):
    """The offset (dx, dy, dz) of the block this one needs, or None."""
    if name == "minecraft:redstone_wall_torch":
        return WALL_SUPPORT[props.get("facing", "north")]
    if name in FLOOR_SUPPORTED:
        return (0, -1, 0)
    if name == "minecraft:lever":
        face = props.get("face", "wall")
        return (0, -1, 0) if face == "floor" else (0, 1, 0) if face == "ceiling" else WALL_SUPPORT[props.get("facing", "north")]
    return None


def seam_blocks(schem, order=None):
    """Blocks whose support is in another tile, in any direction: [(pos, state, support pos,
    support state)], and those whose support would be outside the schematic (under its lowest
    level: such a build needs ground under it). `place template` runs shape updates, and a block
    whose support is not there yet is removed. `order`: {(tile i, tile k): rank in placing}; with
    it only the blocks whose support comes later are returned."""
    import numpy as np
    (w, h, l), ids, pal, _ = schem_cells(schem)
    seam, outside = [], []
    for pid, state in pal.items():
        name, props = split_state(state)
        off = support_of(name, props)
        if off is None:
            continue
        for y, z, x in np.argwhere(ids == pid).tolist():
            sx, sy, sz = x + off[0], y + off[1], z + off[2]
            if not (0 <= sx < w and 0 <= sy < h and 0 <= sz < l):
                outside.append(((x, y, z), state))
                continue
            a, b = (x // TILE, z // TILE), (sx // TILE, sz // TILE)
            if a != b and (order is None or order[b] > order[a]):
                seam.append(((x, y, z), state, (sx, sy, sz), pal[int(ids[sy, sz, sx])]))
    return sorted(seam), sorted(outside)


def write_design(out, name, schem, data_version, keep_tiles=False):
    if keep_tiles:
        # the tiles are in the pack already (cut from this schematic by an earlier run): the
        # functions need the size only
        root = schem_root(schem)
        size = tuple(root[k][1] & 0xFFFF for k in ("Width", "Height", "Length"))
        tiles = []
        for x0, z0, tw, tl in tiles_of(size):
            t = f"t{x0 // TILE}_{z0 // TILE}"
            f = os.path.join(out, "data", "agni", "structure", name, t + ".nbt")
            assert os.path.isfile(f), f"--keep-tiles: {f} is missing"
            tiles.append((t, x0, z0))
        return (size, tiles) + sidecars(schem)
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
    return (size, tiles) + sidecars(schem)


def sidecars(schem):
    ports, labels = {}, {}
    stem = os.path.splitext(schem)[0]
    if os.path.isfile(stem + ".ports.json"):
        ports = json.load(open(stem + ".ports.json", encoding="utf-8"))
    if os.path.isfile(stem + ".labels.json"):
        labels = json.load(open(stem + ".labels.json", encoding="utf-8"))
    return ports, labels


def write_fn(path, lines):
    """A function file: UTF-8, LF line ends (the game reads CRLF too, but a pack made on Windows
    should not differ from one made elsewhere)."""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    text = lines if isinstance(lines, str) else "\n".join(lines)
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text if text.endswith("\n") else text + "\n")


def seam_cmds(schem, tiles, ox, oy, oz):
    """After the last tile of a function that places `tiles` in this order: set again, where it
    is gone, every block whose support came with a later tile (`keep`: only into air)."""
    order = {(x0 // TILE, z0 // TILE): i for i, (_, x0, z0) in enumerate(tiles)}
    seam, _ = seam_blocks(schem, order)
    return [f"setblock ~{ox + x} ~{oy + y} ~{oz + z} {state} keep" for (x, y, z), state, _, _ in seam]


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


def aligned(cmds, seam):
    """The tiles, then the blocks of their seams, then the labels. A label is summoned relative to
    the block the player stands in (`align xyz`), like the tiles, not to where in it they stand."""
    tiles = [c for c in cmds if c.startswith("place template ")]
    return tiles + seam + ["execute align xyz run " + c if c.startswith("summon ") else c for c in cmds if c not in tiles]


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("out")
    ap.add_argument("--keep-tiles", action="store_true",
                    help="the structure files are in OUT already (an earlier run on the same schematics): write the functions only")
    ap.add_argument("--jar", help="the game's versions/<v>/<v>.jar: pack format, DataVersion and palette keys")
    ap.add_argument("--version-json", help="the game's version.json, without --jar; then --palette-keys or --keep-tiles is needed")
    ap.add_argument("--palette-keys", choices=("id", "Name"),
                    help="structure palette keys without --jar: `id` for 26.4, which places air for a Name palette (README.md)")
    ap.add_argument("--row-width", type=int, default=260, help="agni:all wraps to a new row past this many blocks")
    ap.add_argument("--strict", action="store_true",
                    help="place templates with `strict` (no block/shape updates); in 26.4 the client did not show them")
    ap.add_argument("schems", nargs="+")
    a = ap.parse_args()
    global STRICT, KEYS
    STRICT = a.strict
    if a.jar:
        v, KEYS = detect(a.jar)
    elif a.version_json:
        v = json.load(open(a.version_json, encoding="utf-8"))
        if a.palette_keys:
            KEYS = ("id", "properties") if a.palette_keys == "id" else ("Name", "Properties")
        elif not a.keep_tiles:
            sys.exit("without --jar, say which palette keys the game reads: --palette-keys id (26.4) or Name")
    else:
        sys.exit("give --jar or --version-json")
    fmt = v["pack_version"]["data_major"]
    data_version = v["world_version"]
    os.makedirs(a.out, exist_ok=True)
    with open(os.path.join(a.out, "pack.mcmeta"), "w", encoding="utf-8", newline="\n") as f:
        json.dump({"pack": {"description": f"agni-pnr redstone designs ({v['id']})", "min_format": fmt, "max_format": fmt}}, f, indent=2)
    fn_dir = os.path.join(a.out, "data", "agni", "function")
    os.makedirs(fn_dir, exist_ok=True)
    designs = []
    schem_of = {}
    for s in a.schems:
        name = os.path.splitext(os.path.basename(s))[0].lower()
        size, tiles, ports, labels = write_design(a.out, name, s, data_version, a.keep_tiles)
        designs.append((name, size, tiles, ports, labels))
        schem_of[name] = s
        write_fn(os.path.join(fn_dir, name + ".mcfunction"),
                 [f"# agni-pnr: {name} ({size[0]}x{size[1]}x{size[2]}), min corner at ~2 ~1 ~2"]
                 + aligned(place_cmds(name, size, tiles, ports, 2, 1, 2, labels), seam_cmds(s, tiles, 2, 1, 2))
                 + [f'tellraw @s {{"text":"agni: placed {name}. Flip the levers under the green labels.","color":"yellow"}}'])
        print(f"{name}: {size[0]}x{size[1]}x{size[2]}, {len(tiles)} tiles, "
              f"{len(ports.get('inputs', {}))} inputs, {len(ports.get('outputs', {}))} outputs")
    # all designs in rows, 10 blocks apart
    cmds, x, z, row_depth = [], 2, 2, 0
    for name, size, tiles, ports, labels in designs:
        if x > 2 and x + size[0] > a.row_width:
            x, z, row_depth = 2, z + row_depth + 20, 0
        cmds += aligned(place_cmds(name, size, tiles, ports, x, 1, z, labels), seam_cmds(schem_of[name], tiles, x, 1, z))
        x += size[0] + 16
        row_depth = max(row_depth, size[2])
    write_fn(os.path.join(fn_dir, "all.mcfunction"), ["# agni-pnr: every design, in rows starting at ~2 ~1 ~2"] + cmds + [
        'tellraw @s {"text":"agni: placed every design. Green labels = input levers, aqua = clock, gold = outputs.","color":"yellow"}'])
    write_fn(os.path.join(fn_dir, "clear_labels.mcfunction"), ["kill @e[type=minecraft:text_display,tag=agni]"])
    names = ", ".join(d[0] for d in designs)
    write_fn(os.path.join(fn_dir, "help.mcfunction"), [
        f'tellraw @s {{"text":"agni: /function agni:<design> places one design next to you ({names}); '
        f'/function agni:all places them all; /function agni:clear_labels removes the labels.","color":"yellow"}}'])
    print(f"pack format {fmt}, DataVersion {data_version}, " + ("the tiles that were there" if a.keep_tiles else f"palette keys {KEYS}") + f": {a.out}")


if __name__ == "__main__":
    main()
