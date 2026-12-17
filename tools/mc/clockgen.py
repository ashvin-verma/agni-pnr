"""A vanilla clock generator for a signed-off design: the waveform the MCHPRS sign-off harness
drives (period P, high time H, in redstone ticks), built from repeaters and torches, started by
a lever and wired to the design's clk pad. docs/vanilla_clock.md has the circuit and the proof.

    clockgen.py gen   --period P --high H [--design DESIGN.vanilla.schem] -o CLOCK.raw.schem
    agni-pnr sim-world --schem CLOCK.raw.schem --settle-out CLOCK.schem       # settled state
    clockgen.py merge DESIGN.vanilla.schem CLOCK.schem -o OUT.schem   # + OUT.ports.json, OUT.forceload.mcfunction
    clockgen.py wave  TRACE --period P --high H     # a sim-world --watch clk trace

The circuit (flat, one level; x east, z south, the design to the south):

    return row   <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- .
    R                                                                              ^
    S1 < . T4 S4 < < < < < < < < < < < < < < < < < <  (H line)  . run wire        ^
    T1                                                          L lever           ^
    .                                                           .                 ^
    S2 < . T0 S0 < < < < < < < < < < < < < < < < < <  (delay 1) .                 ^
    T2                                                                            ^
    X  -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> .
    v   out column (repeaters) down to the stone that replaces the clk pad's lever

  With --design the generator is fitted to the design: it comes to the pad from the north as
  drawn, or, when the design has blocks in that column, from the west (the same circuit mirrored
  in the x = z diagonal: the out column runs east, the body lies west of the design).

  T0 = NOT run (stop). T4 = NOT (run delayed by the H line). T1 = NOR(loop, T4), T2 = X =
  NOR(T1, stop) = (loop OR NOT run_delayed) AND run. Lever on: X rises and stays high until
  the H line lets go, which makes one pulse H wide. The pulse travels round the ring (out row,
  east column, return row) and re-enters through T1 / T2 exactly P ticks later, for as long as
  the lever is on. Lever off: stop holds X low and the pulse in the ring dies at T2.

Every torch turns off at most once per period, so none can burn out. Restart rule: after
switching off, leave the lever off for one period plus H before switching on again (the ring
and the H line must be empty; a pulse still in the ring would come round as a second one).
"""
import argparse
import gzip
import json
import os
import re
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import nbtedit as nbt  # noqa: E402

STONE = "minecraft:stone"
STOP_LAG = 256  # rt from the lever going off to the last clock edge it can still let through (wave check)
WIRE = "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]"
# repeater `facing` is the side its input comes from
FLOW = {"s": "north", "n": "south", "e": "west", "w": "east"}
MIRROR = {"north": "west", "west": "north", "south": "east", "east": "south"}  # in the x = z diagonal
SIDES = ("north", "west")


def rep(flow, delay):
    assert 1 <= delay <= 4, delay
    return f"minecraft:repeater[delay={delay},facing={FLOW[flow]},locked=false,powered=false]"


def torch(away, lit):
    """Wall torch; `away` is the direction pointing away from its block."""
    return f"minecraft:redstone_wall_torch[facing={away},lit={'true' if lit else 'false'}]"


def spread(total, n):
    """n repeater delays (1..4 each) that add up to total."""
    assert n <= total <= 4 * n, f"{n} repeaters cannot make {total} rt"
    base, extra = divmod(total, n)
    return [base + 1] * extra + [base] * (n - extra)


def plan(period, high):
    """Counts and delays. The first pulse is H wide when the H line is H + N - 1 long (the stop
    row costs N ticks, its N repeaters at delay 1); the ring is P - 2 of repeaters + T1 + T2."""
    assert high >= 4 and period - high >= 4, "a repeater at delay 4 keeps only pulses and gaps of 4 rt or more"
    n = max(1, -(-(high - 1) // 3))
    w = max(-(-(-(-(period - 2) // 4) - 7) // 2), n + 6)
    m = 2 * w + 7
    assert m <= period - 2, f"period {period} is too short for a high time of {high}"
    return n, w, spread(high + n - 1, n), spread(period - 2, m)


def build(period, high, k, side="north"):
    """Block map {(x, y, z): state} with the clk pad at (0, 0, 0), the lever position and the
    last repeater of the out column. k = repeaters in the out column (>= 1). side = where the
    out column comes from: north (as drawn above) or west (mirrored in the x = z diagonal)."""
    assert side in SIDES, side
    n, w, hline, ring = plan(period, high)
    b = {}

    def put(x, z, state):
        assert (x, 0, z) not in b, (x, z)
        b[(x, 0, z)] = state
        if not state.startswith(STONE) and "wall_torch" not in state:
            b[(x, -1, z)] = STONE  # dust, repeaters and the lever stand on stone

    za = -k - 7
    xe, xr = 5 + n, w + 1  # lever column, east column of the ring
    ring = list(ring)
    # the gates, north to south in the pad's column
    put(0, za - 1, WIRE)
    put(0, za, rep("s", ring.pop()))             # ring -> S1
    put(0, za + 1, STONE)                        # S1
    put(0, za + 2, torch("south", False))        # T1 = NOR(ring, T4)
    put(0, za + 3, WIRE)
    put(0, za + 4, STONE)                        # S2
    put(0, za + 5, torch("south", False))        # T2 = X = NOR(T1, stop)
    put(0, za + 6, WIRE)                         # X
    for z in range(za + 7, 0):
        put(0, z, rep("s", 1))                   # out column
    put(0, 0, STONE)                             # the pad: strongly powered, as the lever did
    # T4 = NOT(run after the H line), T0 = NOT run; both rows flow west
    for z, delays in ((za + 1, hline), (za + 4, [1] * n)):
        put(1, z, rep("w", 1))
        put(2, z, WIRE)
        put(3, z, torch("west", True))
        put(4, z, STONE)
        for i, d in enumerate(delays):
            put(5 + i, z, rep("w", d))
        put(xe, z, WIRE)
    put(xe, za + 2, WIRE)                        # the lever (sim-world / the merge put it here)
    put(xe, za + 3, WIRE)
    # the ring: out row east, east column north, return row west
    for x in range(1, w + 1):
        put(x, za + 6, rep("e", ring.pop()))
    put(xr, za + 6, WIRE)
    for z in range(za + 5, za - 1, -1):
        put(xr, z, rep("n", ring.pop()))
    put(xr, za - 1, WIRE)
    for x in range(w, 0, -1):
        put(x, za - 1, rep("w", ring.pop()))
    assert not ring
    lever, out = (xe, 0, za + 2), (0, 0, -1)
    lint(b, (0, za + 3))
    if side == "west":
        b = {(z, y, x): re.sub(r"facing=(\w+)", lambda m: "facing=" + MIRROR[m.group(1)], st) for (x, y, z), st in b.items()}
        lever, out = lever[::-1], out[::-1]
    return b, lever, out


VEC = {"north": (0, -1), "south": (0, 1), "east": (1, 0), "west": (-1, 0)}


def lint(b, link):
    """The vanilla rules of docs/vanilla_compat.md that are about structure, on the generator's
    blocks (the design's DRC does not see them): palette (VAN.BLK.1), supports (DRC.SUP.1,
    VAN.SUP.2), no dust on dust (VAN.STACK.1), no diode head-on into a diode (VAN.PRI.1), no
    diode into a repeater's side (no lock, so no lock race: VAN.PRI.2). `link` is the one dust
    that feeds a block: it must be a straight line from its torch, with nothing beside it."""
    def facing(st):
        return VEC[st.split("facing=")[1].split(",")[0].rstrip("]")]

    for (x, y, z), st in b.items():
        kind = st.split("[")[0]
        assert kind in (STONE, "minecraft:redstone_wire", "minecraft:repeater", "minecraft:redstone_wall_torch"), st
        if kind == "minecraft:redstone_wall_torch":
            fx, fz = facing(st)  # points away from its block
            assert b.get((x - fx, y, z - fz)) == STONE, f"torch at {(x, z)} is not on stone"
        elif kind != STONE:
            assert b.get((x, y - 1, z)) == STONE, f"{kind} at {(x, z)} is not on stone"
        if kind == "minecraft:repeater":
            fx, fz = facing(st)      # the side the input comes from; the output is opposite
            front = b.get((x - fx, y, z - fz), "")
            assert not (front.startswith("minecraft:repeater") and facing(front) == (-fx, -fz)), f"head-on diodes at {(x, z)}"
            for sx, sz in ((fz, fx), (-fz, -fx)):
                side = b.get((x + sx, y, z + sz), "")
                assert not (side.startswith("minecraft:repeater") and facing(side) == (sx, sz)), f"repeater at {(x, z)} can be locked"
    x, z = link
    assert b[(x, 0, z)] == WIRE and (x - 1, 0, z) not in b and (x + 1, 0, z) not in b
    assert "wall_torch" in b[(x, 0, z - 1)] and b[(x, 0, z + 1)] == STONE


# --- Sponge v2 schematics ----------------------------------------------------------------------
def varints(ids):
    import numpy as np
    ids = np.asarray(ids, dtype=np.uint32).ravel()
    if ids.max(initial=0) < 128:
        return ids.astype(np.uint8).tobytes()
    assert ids.max() < 1 << 14
    two = np.empty((ids.size, 2), dtype=np.uint8)
    big = ids >= 128
    two[:, 0] = (ids & 0x7F) | (big.astype(np.uint32) << 7)
    two[:, 1] = ids >> 7
    keep = np.ones((ids.size, 2), dtype=bool)
    keep[:, 1] = big
    return two[keep].tobytes()


def unvarints(data):
    import numpy as np
    b = np.frombuffer(data, dtype=np.uint8)
    cont = (b & 0x80) != 0
    if not cont.any():
        return b.astype(np.uint16)
    start = np.flatnonzero(~np.concatenate(([False], cont[:-1])))
    ids = (b[start] & 0x7F).astype(np.uint16)
    two = cont[start]
    nxt = start[two] + 1
    assert not cont[nxt].any(), "palette ids of three bytes"
    ids[two] |= b[nxt].astype(np.uint16) << 7
    return ids


def load_schem(path):
    """(root name, root, the Schematic compound, ids[y, z, x], palette {state: id})."""
    import numpy as np
    name, root = nbt.read(gzip.decompress(open(path, "rb").read()))
    s = root["Schematic"][1] if "Schematic" in root else root
    w, h, l = (s[k][1] & 0xFFFF for k in ("Width", "Height", "Length"))
    ids = unvarints(s["BlockData"][1])
    assert ids.size == w * h * l, f"{path}: {ids.size} blocks for {w}x{h}x{l}"
    return name, root, s, np.array(ids).reshape(h, l, w), {k: v for k, (_, v) in s["Palette"][1].items()}


def save_schem(path, name, root, s, ids, palette):
    h, l, w = ids.shape
    s["Width"], s["Height"], s["Length"] = (nbt.SHORT, w), (nbt.SHORT, h), (nbt.SHORT, l)
    s["Palette"] = (nbt.COMPOUND, {k: (nbt.INT, v) for k, v in palette.items()})
    s["PaletteMax"] = (nbt.INT, max(palette.values()) + 1)
    s["BlockData"] = (nbt.BYTES, varints(ids))
    with gzip.open(path, "wb") as f:
        f.write(nbt.write(name, root))


def write_blocks(path, blocks):
    """A block map as a schematic normalized to its minimum corner; returns the minimum."""
    import numpy as np
    mn = [min(p[i] for p in blocks) for i in range(3)]
    mx = [max(p[i] for p in blocks) for i in range(3)]
    palette = {"minecraft:air": 0}
    for st in sorted(set(blocks.values())):
        palette.setdefault(st, len(palette))
    ids = np.zeros((mx[1] - mn[1] + 1, mx[2] - mn[2] + 1, mx[0] - mn[0] + 1), dtype=np.uint16)
    for (x, y, z), st in blocks.items():
        ids[y - mn[1], z - mn[2], x - mn[0]] = palette[st]
    s = {"Version": (nbt.INT, 2), "DataVersion": (nbt.INT, 3578), "BlockEntities": (nbt.LIST, (nbt.COMPOUND, []))}
    save_schem(path, "", {"Schematic": (nbt.COMPOUND, s)}, s, ids, palette)
    return mn


# --- the generator at the pad --------------------------------------------------------------------
NEAR = ((1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, 1, 0), (0, -1, 0), (1, 1, 0), (-1, 1, 0),
        (0, 1, 1), (0, 1, -1), (1, -1, 0), (-1, -1, 0), (0, -1, 1), (0, -1, -1))
AIR = "minecraft:air"


def attach(ids, palette, pad, cblocks, cpad):
    """The clock's blocks {(x, y, z): state} (its pad stone at cpad) in the design ids[y, z, x],
    on the design's clk pad. Returns (ids of the grown box, palette, (gx, gz) = columns / rows
    added on the west / north, design cells changed). AssertionError when it does not fit:
    every check that keeps the signed-off design what it was is here."""
    import numpy as np
    px, py, pz = pad
    h, l, w = ids.shape
    at = {(x + px - cpad[0], y + py - cpad[1], z + pz - cpad[2]): st for (x, y, z), st in cblocks.items()}
    assert all(0 <= y < h for _, y, _ in at), "the clock does not fit the design's height"
    gx, gz = max(0, -min(q[0] for q in at)), max(0, -min(q[2] for q in at))
    ex, ez = max(0, max(q[0] for q in at) + 1 - w), max(0, max(q[2] for q in at) + 1 - l)
    palette = dict(palette)
    names = {v: k for k, v in palette.items()}

    def get(q):  # the design's block; air outside its box
        x, y, z = q
        return names[int(ids[y, z, x])] if 0 <= x < w and 0 <= y < h and 0 <= z < l else AIR

    assert get(pad).startswith("minecraft:lever"), f"the clk pad holds {get(pad)}"
    out = np.full((h, l + gz + ez, w + gx + ex), palette[AIR], dtype=np.uint16)
    out[:, gz:gz + l, gx:gx + w] = ids
    placed = set()
    for q, st in sorted(at.items()):
        old = get(q)
        if q == pad:
            assert st == STONE, st  # the lever becomes the stone the out column powers
        elif old == st == STONE:
            continue
        else:
            assert old == AIR, f"design block {old} at {q} is in the clock's way"
            # a new solid block over dust would cut that dust's staircase connections
            assert st != STONE or "redstone_wire" not in get((q[0], q[1] - 1, q[2])), f"design dust under {q}"
        out[q[1], q[2] + gz, q[0] + gx] = palette.setdefault(st, len(palette))
        placed.add(q)
    # The pad's dust neighbours are fed by the stone as they were by the lever. A powered stone
    # also feeds what is above it, and the lever fed its support block: nothing may be there.
    support = (px, py - 1, pz)
    assert get((px, py + 1, pz)) == AIR, f"{get((px, py + 1, pz))} above the clk pad"
    for dx, dy, dz in NEAR[:4] + NEAR[5:6]:
        q = (support[0] + dx, support[1] + dy, support[2] + dz)
        assert q in placed or get(q) in (AIR, STONE), f"{get(q)} at {q}, beside the clk pad's support block"
    # No other block of the design may touch a block of the clock (beside it, or one level up or
    # down beside it).
    for q in sorted(placed - {pad}):
        for dx, dy, dz in NEAR:
            n = (q[0] + dx, q[1] + dy, q[2] + dz)
            assert n in placed or n == support or get(n) == AIR, f"design block {get(n)} at {n} touches the clock at {q}"
    inside = sum(1 for x, _, z in placed if 0 <= x < w and 0 <= z < l)
    assert int((out[:, gz:gz + l, gx:gx + w] != ids).sum()) == inside
    return out, palette, (gx, gz), inside


def sidecar(path):
    return os.path.splitext(path)[0] + ".ports.json"


# --- commands ----------------------------------------------------------------------------------
def cmd_gen(a):
    pad = design = None
    if a.design:
        _, _, _, ids, palette = load_schem(a.design)
        design = (ids, palette)
        pad = tuple(json.load(open(sidecar(a.design)))["inputs"][a.clk])
    elif a.ports:
        pad = tuple(json.load(open(a.ports))["inputs"][a.clk])
    why = []
    for side in (SIDES if a.side == "auto" else (a.side,)):
        # the out column leaves the design's box: two repeaters stand outside it
        k = 3 if pad is None else (pad[2] if side == "north" else pad[0]) + 2
        blocks, lever, out = build(a.period, a.high, k, side)
        if design:
            try:
                attach(design[0], design[1], pad, blocks, (0, 0, 0))
            except AssertionError as e:
                why.append(f"from the {side}: {e}")
                continue
        break
    else:
        sys.exit(f"{a.design}: no room for the clock at the {a.clk} pad {list(pad)}\n  " + "\n  ".join(why))
    for w_ in why:
        print(f"  not {w_}")
    mn = write_blocks(a.out, blocks)
    rel = lambda p: [p[i] - mn[i] for i in range(3)]
    n, w, hline, ring = plan(a.period, a.high)
    json.dump({"inputs": {"run": rel(lever)}, "outputs": {"clk": rel(out)}, "clock_pins": [],
               "clock": {"period": a.period, "high": a.high, "pad": rel((0, 0, 0)), "side": side, "out_column": k,
                         "ring_repeaters": len(ring), "h_line_repeaters": n}},
              open(sidecar(a.out), "w"), indent=1)
    size = [max(p[i] for p in blocks) - mn[i] + 1 for i in range(3)]
    print(f"{a.out}: period {a.period} rt, high {a.high} rt, to the pad from the {side}: "
          f"{size[0]} x {size[1]} x {size[2]} blocks, {sum('repeater' in s for s in blocks.values())} repeaters "
          f"(ring {len(ring)}: {sum(ring)} rt + 2 torches; H line {n}: {sum(hline)} rt; out column {k}), 4 torches, 1 lever")


def cmd_merge(a):
    name, root, s, ids, palette = load_schem(a.design)
    dp = json.load(open(sidecar(a.design)))
    _, _, cs_, cids, cpal = load_schem(a.clock)
    assert not cs_["BlockEntities"][1][1], "the clock has no comparators"
    cp = json.load(open(sidecar(a.clock)))
    cnames = {v: k for k, v in cpal.items()}
    ch, cl, cw = cids.shape
    cblocks = {(x, y, z): cnames[int(cids[y, z, x])]
               for y in range(ch) for z in range(cl) for x in range(cw) if cnames[int(cids[y, z, x])] != AIR}
    pad, cpad = tuple(dp["inputs"][a.clk]), tuple(cp["clock"]["pad"])
    out, palette, (gx, gz), inside = attach(ids, palette, pad, cblocks, cpad)
    for e in s["BlockEntities"][1][1]:
        p = e["Pos"][1]
        e["Pos"] = (nbt.INTS, [p[0] + gx, p[1], p[2] + gz])
    save_schem(a.out, name, root, s, out, palette)
    sh = lambda p: [p[0] + gx, p[1], p[2] + gz]
    cs = lambda p: sh([p[i] + pad[i] - cpad[i] for i in range(3)])
    ports = {
        "inputs": {k: sh(v) for k, v in dp["inputs"].items() if k != a.clk},
        "outputs": {k: sh(v) for k, v in dp["outputs"].items()},
        "clock_pins": [],
        "const_outputs": dp.get("const_outputs", {}),
        "clock": dict(cp["clock"], pad=sh(pad)),
    }
    if "lamps" in dp:  # export.output_lamps: the block under each pad
        ports["lamps"] = {k: sh(v) for k, v in dp["lamps"].items()}
    ports["inputs"]["run"] = cs(cp["inputs"]["run"])
    ports["outputs"][a.clk] = cs(cp["outputs"]["clk"])
    json.dump(ports, open(sidecar(a.out), "w"), indent=1)
    h, l, w = out.shape
    # as export-vanilla: tiles of at most 16 x 16 chunks (one /forceload covers 256), relative to
    # the paste point; the generator and the design must tick together
    cx, cz = w // 16 + 1, l // 16 + 1
    fl = ["# agni-pnr: force-load every chunk of the build. Run positioned at the paste",
          "# point (the schematic's minimum corner): execute positioned X Y Z run function <ns>:<this>"]
    fl += [f"forceload add ~{tx * 16} ~{tz * 16} ~{min(tx + 15, cx) * 16 + 15} ~{min(tz + 15, cz) * 16 + 15}"
           for tz in range(0, cz + 1, 16) for tx in range(0, cx + 1, 16)]
    with open(os.path.splitext(a.out)[0] + ".forceload.mcfunction", "w", newline="\n") as f:
        f.write("\n".join(fl) + "\n")
    print(f"{a.out}: {w} x {h} x {l} (the design's box + {gx} columns west, {gz} rows north for the clock: "
          f"{cw} x {ch} x {cl}, to the pad from the {cp['clock'].get('side', 'north')}); "
          f"{inside} blocks inside the design's box (the stone on the clk pad, the out column and its supports), "
          f"every other design block unchanged; levers: run at {ports['inputs']['run']}, "
          + ", ".join(f"{k} at {v}" for k, v in sorted(ports["inputs"].items()) if k != "run")
          + f"; {(cx + 1) * (cz + 1)} chunks to force-load ({len(fl) - 2} commands)")


def cmd_wave(a):
    """Check a sim-world trace of the clk port (`--watch clk`): while the lever is on, every
    rise comes P after the last one and every pulse is H wide; the lever going off may cut one
    pulse short, and nothing follows it."""
    ev, levers = [], []
    for line in open(a.trace):
        f = line.split()
        if f[:1] == ["e"] and f[2] == a.clk:
            ev.append((int(f[1]), int(f[3])))
        elif f[:1] == ["l"] and f[2] == a.run:
            levers.append((int(f[1]), int(f[3])))
    end = max([t for t, _ in ev + levers], default=0)
    pulses = []  # (rise, width or None while still high at the end of the trace)
    for (t, v), nxt in zip(ev, ev[1:] + [(None, 0)]):
        if v == 1:
            pulses.append((t, None if nxt[0] is None else nxt[0] - t))
    ons = [t for t, v in levers if v == 1]
    print(f"{a.trace}: {len(pulses)} pulses of {a.clk}, lever {a.run}: "
          + ", ".join(f"{'on' if v else 'off'} at {t}" for t, v in levers))
    bad = 0 if ons else 1
    if pulses and (not ons or pulses[0][0] < ons[0]):
        print("  a pulse before the lever was on  <-- WRONG")
        bad += 1
    for k, t0 in enumerate(ons):
        t2 = ons[k + 1] if k + 1 < len(ons) else None                      # the next start
        t1 = next((t for t, v in levers if v == 0 and t > t0), None)        # this run's stop
        mine = [p for p in pulses if p[0] >= t0 and (t2 is None or p[0] < t2)]
        if not mine:
            print(f"  lever on at {t0}: no pulse  <-- WRONG")
            bad += 1
            continue
        periods = sorted({q[0] - p[0] for p, q in zip(mine, mine[1:])})
        widths = {}
        for r, wd in mine[:-1]:
            widths[wd] = widths.get(wd, 0) + 1
        last_r, last_w = mine[-1]
        note = ""
        if t1 is None or last_w == a.high:
            # a whole last pulse, or one still high when the trace ends
            if last_w is not None:
                widths[last_w] = widths.get(last_w, 0) + 1
        else:
            note = f"; the lever at {t1} cut the last pulse (rise {last_r}) to {last_w} rt"
            if last_w is None or last_w > a.high:
                note += "  <-- WRONG"
                bad += 1
        ok = periods in ([], [a.period]) and set(widths) <= {a.high}
        if t1 is not None and last_r > t1 + STOP_LAG:
            ok = False
            note += f"; a pulse {last_r - t1} rt after the lever went off"
        bad += not ok
        print(f"  lever on at {t0}: first rise {mine[0][0] - t0} rt later, {len(mine)} pulses, period {periods}, "
              f"high {dict(sorted(widths.items()))}{note}" + ("" if ok else "  <-- WRONG"))
    print(f"CLOCK WAVE {'PASS' if not bad else 'FAIL'} (want period {a.period}, high {a.high}; trace to {end} rt)")
    sys.exit(1 if bad else 0)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    g = sub.add_parser("gen", help="the raw generator (settle it with agni-pnr sim-world --settle-out)")
    g.add_argument("--period", type=int, required=True, help="rt, as published by sign-off (metrics.json qor.period)")
    g.add_argument("--high", type=int, required=True, help="rt (qor.high)")
    g.add_argument("--design", help="the design's vanilla schematic (+ its ports sidecar): the generator is fitted "
                                    "to its clk pad, from the first side with room")
    g.add_argument("--ports", help="without --design: the design's ports sidecar, to size the out column")
    g.add_argument("--side", choices=("auto",) + SIDES, default="auto", help="where the out column comes from")
    g.add_argument("--clk", default="clk")
    g.add_argument("-o", "--out", required=True)
    g.set_defaults(fn=cmd_gen)
    m = sub.add_parser("merge", help="design + settled generator: one schematic, the lever in place of the clk pad's")
    m.add_argument("design")
    m.add_argument("clock")
    m.add_argument("--clk", default="clk")
    m.add_argument("-o", "--out", required=True)
    m.set_defaults(fn=cmd_merge)
    v = sub.add_parser("wave", help="check a sim-world trace of the clk port against period and high")
    v.add_argument("trace")
    v.add_argument("--period", type=int, required=True)
    v.add_argument("--high", type=int, required=True)
    v.add_argument("--clk", default="clk")
    v.add_argument("--run", default="run")
    v.set_defaults(fn=cmd_wave)
    a = ap.parse_args()
    a.fn(a)


if __name__ == "__main__":
    main()
