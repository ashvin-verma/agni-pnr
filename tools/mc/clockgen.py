"""A vanilla clock generator for a signed-off design: the waveform the MCHPRS sign-off harness
drives (period P, high time H, in redstone ticks), built from repeaters and torches, started by
a lever and wired to the design's clk pad. docs/vanilla_clock.md has the circuit and the proof.

    clockgen.py gen   --period P --high H [--design DESIGN.vanilla.schem] -o CLOCK.raw.schem
    agni-pnr sim-world --schem CLOCK.raw.schem --settle-out CLOCK.schem       # settled state
    clockgen.py merge DESIGN.vanilla.schem CLOCK.schem -o OUT.schem   # + OUT.ports.json, OUT.forceload.mcfunction
    clockgen.py wave  TRACE --period P --high H [--ports CLOCK.ports.json]   # a sim-world --watch clk trace
    clockgen.py torture CLOCK.schem --bin agni-pnr -o DIR   # every lever move at every phase, in MCHPRS
    clockgen.py samples TRACE --high H    # sim-world --sample value: all ports around every clock edge of TRACE

The circuit (flat, one level; x east, z south, the design to the south):

    return row   <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- .
    R    D' line -> -> -> -> -> -> -> -> -> -> -> -> A < . nL B < L > . .                  ^
    S1 < . T4 S4 < < < < < < < < < < < <  (H line)  .  ta              .                   ^
    T1                                              .  . > C tc . D < . tr Rs . tq Q < < < Q tap
    .                                               .        .      td                     ^
    S2 < . T0 S0 < < < < < < < < < < < <  (delay 1) . . . <  . . . .                       ^
    T2                                           run wire      R wire                      ^
    X  -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> .
    v   out column (repeaters) down to the stone that replaces the clk pad's lever

  With --design the generator is fitted to the design: it comes to the pad from the north as
  drawn, or, when the design has blocks in that column, from the west (the same circuit mirrored
  in the x = z diagonal: the out column runs east, the body lies west of the design).

  The ring and its gate. T0 = NOT R (stop). T4 = NOT (R delayed by the H line). T1 = NOR(loop,
  T4), T2 = X = NOR(T1, stop) = (loop OR NOT R_delayed) AND R. R rises: X rises and stays high
  until the H line lets go, which makes one pulse H wide. The pulse travels round the ring (out
  row, east column, return row) and re-enters through T1 / T2 exactly P ticks later, for as
  long as R is high. R low: stop holds X low and a pulse that arrives dies at T2.

  R is not the lever. It is a latch (two torches, C and D) that the lever L can move at two
  moments only, so that no pulse is ever cut and the ring never holds two:
    set    R rises when L is on, and D' is low: the H line has run empty, which it has only
           when R has been low for H + N ticks. R is low only after a kill (below) or before
           the first start, so the ring is empty too. One whole pulse is then injected, however
           short the lever was on (the set pulse is stretched to 4 ticks by its repeater).
    reset  R falls when L is off while the pulse passes the Q tap, a point of the ring that
           the pulse leaves more than H + N + 20 ticks before its front reaches the gate. The
           gate is shut before the pulse arrives: the pulse dies whole.
  Everything else the lever does between those moments is not seen. Lever off: at most one more
  whole pulse leaves (one that was past the tap), then none. Lever on again: the clock goes on
  as if nothing had happened when the pulse had not been killed yet, and otherwise starts anew
  once the H line is empty. No rule for the player: every pulse at the pad is H wide and two
  rises are never less than P apart, whatever the lever does (`clockgen.py torture`).

Every torch of the ring and the latch turns off at most once per period. nL, ta and tr follow
the lever, which reaches them through delay-4 repeaters: at most one change in 4 ticks, 4
turn-offs in 30 (vanilla burns a torch out at 8). One state has no way out but placing the
generator again: R high with no pulse in the ring. No lever sequence leads to it; a ring that
lost its pulse would (chunks that do not tick together).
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
LEVER_TO_RUN = 12  # rt from the lever to the run wire on a start: lever repeater 4, nL 1, repeater 1, ta 1, set repeater 4, R wire repeater 1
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


FSM_W = 15  # columns of the latch and its gates, between the run wire and the east column


def tap_row(w, n):
    """Repeaters between the Q tap's dust (east column, x = w + 1) and the Q block: one into
    the block, and one after every 13 dust on the way to it."""
    return 1 + (w - n - 20) // 14


def plan(period, high):
    """Counts and delays: a dict. The first pulse is H wide when the H line is H + N - 1 long
    (the stop row costs N ticks, its N repeaters at delay 1); the ring is P - 2 of repeaters +
    T1 + T2, with the Q tap's dust `lead` ticks before the S1 repeater's output.

    Three inequalities place the tap and size the D' row (Dr ticks, N + 2 repeaters), each
    with 8 or more ticks to spare:
      lead >= H + N + 22 + C        a reset as late as the pulse's tail at the tap has shut the
                                    gate before the front arrives (the pulse dies whole); C =
                                    the repeaters of the tap's row, one in a ring of this size;
      lead <= H + 2 N + Dr + 7      a killed pulse has left the gate before a new start pulse
                                    ends (R rises again H + N + Dr + 5 after it fell);
      lead <= P - H - Dr - 10       a pulse reaches the tap only when D' has long been high:
                                    a reset finds the H line full, so the next set waits for
                                    it to run empty.
    Dr and lead are chosen in the middle of what they leave."""
    assert high >= 4 and period - high >= 4, "a repeater at delay 4 keeps only pulses and gaps of 4 rt or more"
    n = max(1, -(-(high - 1) // 3))
    dr = min(4 * (n + 2), max(n + 2, (period - 2 * high - 2 * n - 17) // 2))
    hi = min(high + 2 * n + dr + 7, period - high - dr - 10)
    c = 1
    for _ in range(8):  # the tap's row grows with the ring, and the ring with the lead
        lo = high + n + 22 + c
        assert lo <= hi, (f"period {period} is too short for a high time of {high}: the run latch needs "
                          f"{2 * high + 2 * n + 35} rt or more")
        # in the middle; later when the period is long (each half of the ring has W + 3
        # repeaters: the far half needs lead >= W + 3, the near half 4 (W + 3) >= P - 2 - lead)
        lead = max((lo + hi) // 2, (period - 2) // 5 + 2)
        assert lead <= hi, (f"period {period} is too long for a high time of {high}: the Q tap would be "
                            f"{lead} rt before the gate, {hi} is the most (about {5 * hi} rt of period)")
        w = max(n + 5 + FSM_W, -(-max(lead, period - 2 - lead) // 4) - 3)
        if c == tap_row(w, n):
            break
        c = tap_row(w, n)
    else:
        raise AssertionError(f"period {period}, high {high}: no ring width fits")
    return {"n": n, "w": w, "lead": lead, "hline": spread(high + n - 1, n), "drow": spread(dr, n + 2),
            "out": spread(period - 2 - lead, w + 3),   # out row, then the east column up to the tap
            "back": spread(lead, w + 3),               # the east column from the tap, return row, S1 repeater
            "lockout": high + n + dr + 5}              # from R falling to R rising again, at least


def build(period, high, k, side="north"):
    """Block map {(x, y, z): state} with the clk pad at (0, 0, 0), the lever position, the
    last repeater of the out column and the timing numbers. k = repeaters in the out column
    (>= 1). side = where the out column comes from: north (as drawn above) or west (mirrored
    in the x = z diagonal)."""
    assert side in SIDES, side
    pl = plan(period, high)
    n, w, hline = pl["n"], pl["w"], pl["hline"]
    b = {}

    def put(x, z, state):
        assert (x, 0, z) not in b, (x, z)
        b[(x, 0, z)] = state
        if not state.startswith(STONE) and "wall_torch" not in state:
            b[(x, -1, z)] = STONE  # dust, repeaters and the lever stand on stone

    za = -k - 7
    xe, xr = 5 + n, w + 1  # run wire column, east column of the ring
    ring = pl["out"] + pl["back"]  # in signal order from X: out row, east column, return row, the S1 repeater
    feeds = []             # (dust, direction): a dust that must point into a stone block
    # the gates, north to south in the pad's column
    put(0, za - 1, WIRE)
    put(0, za, rep("s", ring[-1]))               # ring -> S1
    put(0, za + 1, STONE)                        # S1
    put(0, za + 2, torch("south", False))        # T1 = NOR(ring, T4)
    put(0, za + 3, WIRE)
    feeds.append(((0, za + 3), "south"))
    put(0, za + 4, STONE)                        # S2
    put(0, za + 5, torch("south", False))        # T2 = X = NOR(T1, stop)
    put(0, za + 6, WIRE)                         # X
    for z in range(za + 7, 0):
        put(0, z, rep("s", 1))                   # out column
    put(0, 0, STONE)                             # the pad: strongly powered, as the lever did
    # T4 = NOT(R after the H line), T0 = NOT R; both rows flow west from the run wire
    for z, delays in ((za + 1, hline), (za + 4, [1] * n)):
        put(1, z, rep("w", 1))
        put(2, z, WIRE)
        put(3, z, torch("west", True))
        put(4, z, STONE)
        for i, d in enumerate(delays):
            put(5 + i, z, rep("w", d))
    for z in range(za + 1, za + 5):
        put(xe, z, WIRE)                         # the run wire: R, to both rows in the same tick
    # the ring: out row east, east column north (one cell is the Q tap's dust), return row west
    for x in range(1, w + 1):
        put(x, za + 6, rep("e", ring.pop(0)))
    put(xr, za + 6, WIRE)
    for z in range(za + 5, za - 1, -1):
        put(xr, z, WIRE if z == za + 2 else rep("n", ring.pop(0)))   # za + 2: the Q tap
    put(xr, za - 1, WIRE)
    for x in range(w, 0, -1):
        put(x, za - 1, rep("w", ring.pop(0)))
    assert len(ring) == 1
    # D' = S4 strongly powered (the H line's end), brought east along the free row under the
    # return row; its delay is most of the wait between a kill and the next start
    put(4, za, WIRE)
    for x, d in zip(range(5, xe + 2), pl["drow"]):
        put(x, za, rep("e", d))
    u = lambda i: xe + i
    # set = NOR(nL, D'): the lever on and the H line empty
    put(u(2), za, STONE)                         # A
    put(u(2), za + 1, torch("south", False))     # ta
    put(u(3), za, rep("w", 1))
    put(u(4), za, WIRE)
    put(u(5), za, torch("west", True))           # nL = NOT lever
    put(u(6), za, STONE)                         # B
    # the lever, between two delay-4 repeaters: whatever the player does, L changes at most
    # once in 4 ticks, so no torch behind it (nL, ta, tr) can turn off 8 times in 30 ticks
    put(u(7), za, rep("w", 4))
    put(u(8), za, WIRE)                          # the lever (sim-world / the merge put it here)
    put(u(9), za, rep("e", 4))
    for i in (10, 11):
        put(u(i), za, WIRE)                      # L to the reset gate
    put(u(11), za + 1, WIRE)
    feeds.append(((u(11), za + 1), "south"))
    # the latch: tc = NOR(set, R) on C, td = R = NOR(reset, tc) on D; set and reset come through
    # delay-4 repeaters, so a sliver of either is a whole 4-tick pulse at the latch
    put(u(2), za + 2, WIRE)
    put(u(3), za + 2, rep("e", 4))
    put(u(4), za + 2, STONE)                     # C
    put(u(5), za + 2, torch("east", True))       # tc
    put(u(6), za + 2, WIRE)
    feeds.append(((u(6), za + 2), "east"))
    put(u(7), za + 2, STONE)                     # D
    put(u(7), za + 3, torch("south", False))     # td = R
    put(u(8), za + 2, rep("w", 4))
    put(u(9), za + 2, WIRE)
    # reset = NOR(nQ, L): the lever off while the pulse passes the tap
    put(u(10), za + 2, torch("west", False))     # tr
    put(u(11), za + 2, STONE)                    # Rs
    put(u(12), za + 2, WIRE)
    feeds.append(((u(12), za + 2), "west"))
    put(u(13), za + 2, torch("west", True))      # tq = NOT Q
    put(u(14), za + 2, STONE)                    # Q block
    put(u(15), za + 2, rep("w", 1))
    for i, x in enumerate(range(xr - 1, u(15), -1), 1):
        put(x, za + 2, rep("w", 1) if i % 14 == 0 else WIRE)   # from the tap's dust in the east column
    # R: td's dust, back into C (the latch's other half) and west to the run wire
    for i in (4, 5, 6, 7):
        put(u(i), za + 4, WIRE)
    put(u(4), za + 3, WIRE)
    feeds.append(((u(4), za + 3), "north"))
    put(u(3), za + 4, rep("w", 1))
    put(u(2), za + 4, WIRE)
    put(u(1), za + 4, WIRE)
    lever, out = (u(8), 0, za), (0, 0, -1)
    lint(b, feeds, strong_ok={(4, za), (u(4), za + 3), (u(6), za + 2), (0, za + 3)})
    # plan()'s first inequality: the tap's row and tq, then tr, the reset repeater, td, the R
    # wire repeater, the stop row, T0 and its repeater shut the gate N + 10 + C after the tail
    assert sum("repeater" in b[(x, 0, za + 2)] for x in range(u(15), xr)) == tap_row(w, n)
    numbers = {"lead": pl["lead"], "lockout": pl["lockout"], "first_rise": LEVER_TO_RUN + n + 3 + k,
               "stop_lag": pl["lead"] + 2 + k, "tap_row": tap_row(w, n)}
    if side == "west":
        b = {(z, y, x): re.sub(r"facing=(\w+)", lambda m: "facing=" + MIRROR[m.group(1)], st) for (x, y, z), st in b.items()}
        lever, out = lever[::-1], out[::-1]
    return b, lever, out, numbers


VEC = {"north": (0, -1), "south": (0, 1), "east": (1, 0), "west": (-1, 0)}
OPPOSITE = {"north": "south", "south": "north", "east": "west", "west": "east"}


def lint(b, feeds, strong_ok=()):
    """The vanilla rules of docs/vanilla_compat.md that are about structure, on the generator's
    blocks (the design's DRC does not see them): palette (VAN.BLK.1), supports (DRC.SUP.1,
    VAN.SUP.2), no dust on dust (VAN.STACK.1), no diode head-on into a diode (VAN.PRI.1), no
    diode into a repeater's side (no lock, so no lock race: VAN.PRI.2). And what dust does to
    stone: `feeds` lists every (dust, direction) that must point into a block, no other dust
    may point into one, and dust beside a block that a repeater powers (which powers that dust
    too) must be in `strong_ok`."""
    def facing(st):
        return VEC[st.split("facing=")[1].split(",")[0].rstrip("]")]

    def kind(p):
        return b.get(p, "").split("[")[0]

    def sides(p):
        """The directions a dust points: toward dust, torches and repeater ends; with one
        connection also the opposite way; with none, all four."""
        x, _, z = p
        conn = set()
        for d, (dx, dz) in VEC.items():
            q = (x + dx, 0, z + dz)
            if kind(q) in ("minecraft:redstone_wire", "minecraft:redstone_wall_torch"):
                conn.add(d)
            elif kind(q) == "minecraft:repeater" and facing(b[q]) in ((dx, dz), (-dx, -dz)):
                conn.add(d)
        if len(conn) == 1:
            conn.add(OPPOSITE[next(iter(conn))])
        return conn or set(VEC)

    for (x, y, z), st in b.items():
        k = st.split("[")[0]
        assert k in (STONE, "minecraft:redstone_wire", "minecraft:repeater", "minecraft:redstone_wall_torch"), st
        if k == "minecraft:redstone_wall_torch":
            fx, fz = facing(st)  # points away from its block
            assert b.get((x - fx, y, z - fz)) == STONE, f"torch at {(x, z)} is not on stone"
        elif k != STONE:
            assert b.get((x, y - 1, z)) == STONE, f"{k} at {(x, z)} is not on stone"
        if k == "minecraft:repeater":
            fx, fz = facing(st)      # the side the input comes from; the output is opposite
            front = b.get((x - fx, y, z - fz), "")
            assert not (front.startswith("minecraft:repeater") and facing(front) == (-fx, -fz)), f"head-on diodes at {(x, z)}"
            for sx, sz in ((fz, fx), (-fz, -fx)):
                side = b.get((x + sx, y, z + sz), "")
                assert not (side.startswith("minecraft:repeater") and facing(side) == (sx, sz)), f"repeater at {(x, z)} can be locked"
            if b.get((x - fx, y, z - fz)) == STONE:  # it powers this block strongly: so is every dust beside the block
                for dx, dz in VEC.values():
                    q = (x - fx + dx, y, z - fz + dz)
                    assert kind(q) != "minecraft:redstone_wire" or (q[0], q[2]) in strong_ok, f"dust at {(q[0], q[2])} beside a strongly powered block"
    want = {((x, 0, z), d) for (x, z), d in feeds}
    for p, st in b.items():
        if p[1] != 0 or not st.startswith("minecraft:redstone_wire"):
            continue
        for d in sides(p):
            q = (p[0] + VEC[d][0], 0, p[2] + VEC[d][1])
            assert (b.get(q) == STONE) == ((p, d) in want), f"dust at {(p[0], p[2])} and the block {d} of it"
    for p, d in want:
        assert d in sides(p) and b.get(p, "").startswith("minecraft:redstone_wire"), (p, d)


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
        blocks, lever, out, numbers = build(a.period, a.high, k, side)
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
    pl = plan(a.period, a.high)
    n, hline, ring = pl["n"], pl["hline"], pl["out"] + pl["back"]
    json.dump({"inputs": {"run": rel(lever)}, "outputs": {"clk": rel(out)}, "clock_pins": [],
               "clock": dict({"period": a.period, "high": a.high, "pad": rel((0, 0, 0)), "side": side, "out_column": k,
                              "ring_repeaters": len(ring), "h_line_repeaters": n,
                              "box": [rel(mn), rel([max(q[i] for q in blocks) for i in range(3)])]}, **numbers)},
              open(sidecar(a.out), "w"), indent=1)
    size = [max(p[i] for p in blocks) - mn[i] + 1 for i in range(3)]
    print(f"{a.out}: period {a.period} rt, high {a.high} rt, to the pad from the {side}: "
          f"{size[0]} x {size[1]} x {size[2]} blocks, {sum('repeater' in s for s in blocks.values())} repeaters "
          f"(ring {len(ring)}: {sum(ring)} rt + 2 torches; H line {n}: {sum(hline)} rt; out column {k}), "
          f"{sum('torch' in s for s in blocks.values())} torches, 1 lever; first rise {numbers['first_rise']} rt after the lever, "
          f"Q tap {numbers['lead']} rt before the gate, {numbers['lockout']} rt from a kill to the next start")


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
    if "box" in cp["clock"]:  # the generator's blocks: place them in one tick (tools/mc/loader.py)
        ports["clock"]["box"] = [cs(q) for q in cp["clock"]["box"]]
    if "lamps" in dp:  # export.output_lamps: the block under each pad
        ports["lamps"] = {k: sh(v) for k, v in dp["lamps"].items()}
    assert "run" not in ports["inputs"], f"{a.design} has an input named run: the clock's lever takes that name"
    assert a.clk not in ports["outputs"], f"{a.design} has an output named {a.clk}"
    ports["inputs"]["run"] = cs(cp["inputs"]["run"])
    ports["outputs"][a.clk] = cs(cp["outputs"]["clk"])
    json.dump(ports, open(sidecar(a.out), "w"), indent=1)
    h, l, w = out.shape
    # as export-vanilla: rectangles of 240 blocks a side, relative to the paste point. One
    # /forceload takes 256 chunks, and 240 blocks are at most 16 chunks wherever the paste point
    # lies in its chunk (256 blocks from a point that is not on a chunk border are 17). The
    # generator and the design must tick together.
    cx, cz = w // 16 + 1, l // 16 + 1
    fl = ["# agni-pnr: force-load every chunk of the build. Run positioned at the paste",
          "# point (the schematic's minimum corner): execute positioned X Y Z run function <ns>:<this>"]
    fl += [f"forceload add ~{tx * 16} ~{tz * 16} ~{min(tx + 14, cx) * 16 + 15} ~{min(tz + 14, cz) * 16 + 15}"
           for tz in range(0, cz + 1, 15) for tx in range(0, cx + 1, 15)]
    with open(os.path.splitext(a.out)[0] + ".forceload.mcfunction", "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(fl) + "\n")
    print(f"{a.out}: {w} x {h} x {l} (the design's box + {gx} columns west, {gz} rows north for the clock: "
          f"{cw} x {ch} x {cl}, to the pad from the {cp['clock'].get('side', 'north')}); "
          f"{inside} blocks inside the design's box (the stone on the clk pad, the out column and its supports), "
          f"every other design block unchanged; levers: run at {ports['inputs']['run']}, "
          + ", ".join(f"{k} at {v}" for k, v in sorted(ports["inputs"].items()) if k != "run")
          + f"; {(cx + 1) * (cz + 1)} chunks to force-load ({len(fl) - 2} commands)")


def read_trace(path, clk, run):
    ev, levers = [], []
    for line in open(path):
        f = line.split()
        if f[:1] == ["e"] and f[2] == clk:
            ev.append((int(f[1]), int(f[3])))
        elif f[:1] == ["l"] and f[2] == run:
            levers.append((int(f[1]), int(f[3])))
    return ev, levers


def check_wave(ev, levers, period, high, first_rise=None, stop_lag=None, restart=None, tap=1, quiet=False):
    """What the design needs of its clock, whatever the lever did:
      whole    every pulse is exactly `high` wide;
      apart    two rises are `period` apart, or more than that with the lever off while the
               pulse that did not come passed the tap (never less: the ring never holds two);
      stops    no rise later than `stop_lag` after the lever went off (and stayed off);
      runs     with the lever on for good, the first rise comes at most `restart` later
               (`first_rise` exactly, from rest) and the rises go on every `period`.
    `stops`, `runs` and the tap window of `apart` need the generator's numbers (its sidecar:
    the out column alone can be hundreds of ticks); without them they are not checked.
    Returns (number of faults, lines)."""
    end = max([t for t, _ in ev + levers], default=0)
    pulses = []  # (rise, width or None while still high at the end of the trace)
    for (t, v), nxt in zip(ev, ev[1:] + [(None, 0)]):
        if v == 1:
            pulses.append((t, None if nxt[0] is None else nxt[0] - t))
    timed = stop_lag is not None   # the generator's own numbers (its sidecar): without them only `whole` and `apart`
    restart = 2 * period if restart is None else restart
    lines, bad = [], 0

    def fault(text):
        nonlocal bad
        bad += 1
        if bad <= 12:
            lines.append("  " + text + "  <-- WRONG")

    state, spans, t_prev = 0, [], 0   # spans of one lever state: (from, to, state)
    for t, v in levers:
        spans.append((t_prev, t, state))
        t_prev, state = t, v
    spans.append((t_prev, end + 1, state))
    off = lambda t0, t1: any(st == 0 and a_ < t1 and b_ > t0 for a_, b_, st in spans)   # the lever off at some tick of [t0, t1)
    widths = {}
    for r, wd in pulses:
        if wd is not None:
            widths[wd] = widths.get(wd, 0) + 1
            if wd != high:
                fault(f"pulse at {r} is {wd} rt wide")
    gaps = {}
    for (r0, _), (r1, _) in zip(pulses, pulses[1:]):
        g = r1 - r0
        gaps[g] = gaps.get(g, 0) + 1
        if g < period:
            fault(f"rises at {r0} and {r1}: {g} rt apart")
        elif g > period and timed and not off(r0 + period - stop_lag - 4, r0 + period - stop_lag + high + tap + 8):
            # the next pulse was killed: the lever was off while it passed the tap
            fault(f"rises at {r0} and {r1}: {g} rt apart, the lever on from {r0 + period - stop_lag - 4} to {r0 + period - stop_lag + high + tap + 8}")
    for a_, b_, st in spans:
        mine = [r for r, _ in pulses if a_ <= r < b_]
        if not timed:
            continue
        if st == 0:
            late = [r for r in mine if r > a_ + stop_lag]
            if late:
                fault(f"lever off at {a_}: a rise {late[0] - a_} rt later")
        elif b_ - a_ > restart + period:
            if not mine or mine[0] > a_ + restart:
                fault(f"lever on at {a_}: no rise within {restart} rt")
            elif mine[-1] + period < b_ - 1 and b_ <= end:
                fault(f"lever on from {a_} to {b_}: the last rise is at {mine[-1]}")
    rest = [(a_, [r for r, _ in pulses if r >= a_]) for a_, b_, st in spans[1:2] if st == 1]
    for a_, mine in rest:  # the first start, from rest
        if first_rise is not None and (not mine or mine[0] - a_ != first_rise):
            fault(f"lever on at {a_} from rest: first rise {mine[0] - a_ if mine else None} rt later, want {first_rise}")
        elif mine and not quiet:
            lines.append(f"  lever on at {a_} from rest: first rise {mine[0] - a_} rt later")
    if not pulses:
        fault("no pulse")
    over = {g: c for g, c in gaps.items() if g != period}
    lines.append(f"  {len(pulses)} pulses, {len(levers)} lever moves; width {dict(sorted(widths.items()))}; "
                 f"rise to rise {period}: {gaps.get(period, 0)}x, longer (a stop in between): {sum(over.values())}x"
                 + (f" ({min(over)} .. {max(over)} rt)" if over else ""))
    return bad, lines


def clock_numbers(a):
    c = json.load(open(a.ports))["clock"] if a.ports else {}
    if "stop_lag" not in c:
        return dict(first_rise=None, stop_lag=None, restart=None)
    # a start waits for the H line to run empty after a kill; a clock that was not killed goes on
    return dict(first_rise=c["first_rise"], stop_lag=c["stop_lag"] + 4, tap=c.get("tap_row", 1),
                restart=max(c["period"], c["lockout"] + c["first_rise"]) + 24 + c.get("tap_row", 1))


def cmd_wave(a):
    """Check a sim-world trace of the clk port (`--watch clk`) against period and high."""
    ev, levers = read_trace(a.trace, a.clk, a.run)
    print(f"{a.trace}: lever {a.run}: " + ", ".join(f"{'on' if v else 'off'} at {t}" for t, v in levers[:8])
          + (f", ... ({len(levers)} moves)" if len(levers) > 8 else ""))
    bad, lines = check_wave(ev, levers, a.period, a.high, **clock_numbers(a))
    print("\n".join(lines))
    end = max([t for t, _ in ev + levers], default=0)
    print(f"CLOCK WAVE {'PASS' if not bad else 'FAIL'} (want period {a.period}, high {a.high}; trace to {end} rt)")
    sys.exit(1 if bad else 0)


def cmd_samples(a):
    """The `--sample` value for agni-pnr sim-world that reads every port around every clock edge
    of a `--watch clk` trace: one tick before the rise, at the rise, and the same around the
    fall. For a run whose clock is paused with the lever: the edges are where this trace has
    them, not on a grid."""
    ev, _ = read_trace(a.trace, a.clk, a.run)
    end = a.until
    if end is None:
        end = int(re.search(r"\((\d+) rt\)", open(a.trace).readline()).group(1))
    rises = [t for t, v in ev[1:] if v == 1 and t + a.high <= end]
    assert rises, f"{a.trace}: no rise of {a.clk}"
    runs = []   # [first rise, step, count]
    for r in rises:
        if runs and runs[-1][2] == 1:
            runs[-1][1:] = [r - runs[-1][0], 2]
        elif runs and r == runs[-1][0] + runs[-1][1] * runs[-1][2]:
            runs[-1][2] += 1
        else:
            runs.append([r, 1, 1])
    print(",".join(f"{r + d}:{step}:{n}" for r, step, n in runs for d in (-1, 0, a.high - 1, a.high)))


def cmd_torture(a):
    """Every lever move at every phase of the clock, in MCHPRS (agni-pnr sim-world on the
    generator alone), each run checked by check_wave. Three families, the lever moved at every
    `--step`-th phase of the period:
      blip off   the clock running, the lever off for d ticks, then on again;
      blip on    the clock at rest, the lever on for d ticks, then off;
      chatter    the lever toggled every d ticks, eight times, then left on (and off again
                 a few periods later, at a varying phase).
    d runs over 1, 2, 3, 4, 5, 6, 8, 11, ... (x 1.4) to past period + high + the stop lag."""
    import subprocess
    c = json.load(open(sidecar(a.clock)))["clock"]
    P, H = c["period"], c["high"]
    a.ports = sidecar(a.clock)
    nums = clock_numbers(a)
    settle = nums["restart"] + 2 * P       # from any lever move to a clock that runs, or rests, for good
    ds = [1, 2, 3, 4, 5, 6, 8, 11, 15, 21, 30, 42, 59, 83, 116, 162, 227, 318, 445, 623, 872]
    ds = [d for d in ds if d < P + H + c["stop_lag"]] + [P + H + c["stop_lag"] + 7]
    os.makedirs(a.out, exist_ok=True)
    cases = []   # (family, [(dt, value), ...] from the case's start, length)
    for d in ds:
        for ph in range(0, P, a.step):
            cases.append(("blip off", [(0, 1), (settle + ph, 0), (settle + ph + d, 1), (settle + ph + d + settle, 0)], 2 * settle + ph + d + settle))
            cases.append(("blip on", [(ph, 1), (ph + d, 0)], ph + d + settle))
            ch = [(settle + ph + i * d, i % 2) for i in range(8)]   # off first, on last
            cases.append(("chatter", [(0, 1)] + ch + [(ch[-1][0] + settle + (ph * 7) % P, 0)], ch[-1][0] + 2 * settle + P))
    total = {"runs": 0, "cases": len(cases), "moves": 0, "pulses": 0, "ticks": 0, "bad": 0, "offs": 0, "burnouts": 0}
    i = 0
    while i < len(cases):
        t, at, j = 50, [], i
        while j < len(cases) and len(at) < 900:
            for dt, v in cases[j][1]:
                at += ["--at", f"{t + dt}:run={v}"]
            t += cases[j][2]
            j += 1
        trace = os.path.join(a.out, f"torture_{total['runs']}.trace")
        r = subprocess.run([a.bin, "sim-world", "--schem", a.clock] + at
                           + ["--watch", "clk", "--ticks", str(t + P), "--interp", "all", "--out", trace,
                              "--run-dir", os.path.join(a.out, "run")],
                           capture_output=True, text=True)
        assert r.returncode == 0, r.stderr[-2000:]
        m = re.search(r"VAN\.BURN\.2 measured.*max (\d+) per torch in 30 rt.* (\d+) burnouts", r.stdout + r.stderr)
        assert m, (r.stdout + r.stderr)[-600:]
        total["offs"] = max(total["offs"], int(m.group(1)))
        total["burnouts"] += int(m.group(2))
        ev, levers = read_trace(trace, "clk", "run")
        assert len(levers) == len(at) // 2, (len(levers), len(at) // 2)
        bad, lines = check_wave(ev, levers, P, H, **dict(nums, first_rise=None), quiet=True)
        if bad:
            print(f"{trace}: cases {i} .. {j - 1} ({cases[i][0]} .. {cases[j - 1][0]})\n" + "\n".join(lines))
        else:
            os.remove(trace)
        total["runs"] += 1
        total["moves"] += len(levers)
        total["pulses"] += sum(1 for _, v in ev if v == 1)
        total["ticks"] += t + P
        total["bad"] += bad
        i = j
    print(f"{a.clock}: {total['cases']} lever cases (blip off, blip on, chatter; durations {ds[0]} .. {ds[-1]} rt at every "
          f"{a.step} of {P} phases), {total['moves']} lever moves, {total['pulses']} pulses, {total['ticks']} rt in {total['runs']} runs: "
          f"{total['bad']} faults; interpreted engine, vanilla's burnout rule: {total['burnouts']} burnouts, "
          f"at most {total['offs']} turn-offs of one torch in 30 rt (8 burn)")
    ok = not total["bad"] and not total["burnouts"]
    print(f"CLOCK TORTURE {'PASS' if ok else 'FAIL'} (every pulse {H} rt wide, rises {P} rt apart or more)")
    sys.exit(0 if ok else 1)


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
    v.add_argument("--ports", help="the generator's sidecar: its first rise and stop lag are checked too")
    v.add_argument("--clk", default="clk")
    v.add_argument("--run", default="run")
    v.set_defaults(fn=cmd_wave)
    t = sub.add_parser("torture", help="every lever move at every phase, in MCHPRS, on the settled generator alone")
    t.add_argument("clock", help="the settled generator (sim-world --settle-out), its sidecar next to it")
    t.add_argument("--bin", required=True, help="agni-pnr")
    t.add_argument("--step", type=int, default=1, help="every step-th phase of the period")
    t.add_argument("-o", "--out", required=True, help="directory for the traces (kept only when a run fails)")
    t.set_defaults(fn=cmd_torture)
    s = sub.add_parser("samples", help="sim-world --sample value: every port around every clock edge of a --watch clk trace")
    s.add_argument("trace")
    s.add_argument("--high", type=int, required=True)
    s.add_argument("--until", type=int, help="the last tick to sample (default: the trace's length)")
    s.add_argument("--clk", default="clk")
    s.add_argument("--run", default="run")
    s.set_defaults(fn=cmd_samples)
    a = ap.parse_args()
    a.fn(a)


if __name__ == "__main__":
    main()
