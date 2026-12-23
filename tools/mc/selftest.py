"""Generate the in-game self-test of agni builds: a data pack that drives a build's levers in real
Minecraft, reads its output pads and prints PASS or FAIL in chat.

    python tools/mc/selftest.py OUT_DIR --jar <.minecraft>/versions/<v>/<v>.jar --manifest M.json
    python tools/mc/selftest.py OUT_DIR --version-json version.json --manifest M.json [--tests-only]

The manifest names the designs (docs/mc_selftest.md):

    {"designs": [{"name": "counter4", "schem": "out/counter4.schem", "tv": "examples/counter4.tv",
                  "period": 44, "high": 22, "in_lead": 5, "raw": 40}],
     "sites": {"pico_disp": [16, -59, 16]}}

- `schem` is the settled vanilla schematic of `agni-pnr export-vanilla`; its `.ports.json` sidecar
  gives the pads, its `.labels.json` the labels. `tv` is the design's vector file.
- `period`, `high` and `in_lead` are the sign-off's numbers in redstone ticks (`selftest_timing.py`
  reads them from `agni-pnr sim-mc-clocked --sta` on the same route); `raw` is the STA period
  before the margin. A design without a `clock:` line in its vectors needs only `period`.
- `sites`: a build that stands at a fixed place (lowest corner x, y, z).

The pack is the pack of `schem2pack.py` (tiles, `agni:<design>`, `agni:all`, labels) plus:

- `agni:test_<design>`: force-loads the build, checks the pads are there, saves the levers, runs
  every vector on the sign-off's schedule, restores the levers, prints `PASS n/n` or `FAIL` with
  the first failing vectors (inputs, expected and actual bits).
- `agni:test_all`: every design in turn, then a summary.
- `agni:test_stop`: stops, restores the levers and the force-loading.
- `agni:site_<design>`: records where the build stands (`agni:<design>` and `agni:all` call it).

`--tests-only` writes the test functions without tiles and placing functions: a small pack to put
next to the pack a large build was placed from.

How the functions work is in docs/mc_selftest.md; `selftest_check.py` runs them in MCHPRS.
"""
import argparse
import json
import math
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import schem2pack as sp  # noqa: E402

NS = "agni"
OBJ = "agni"
FORCE_SPAN = 240  # blocks per /forceload rectangle: at most 16 x 16 chunks wherever the build stands
GUARD_RT = 2  # redstone ticks added to a combinational step: a command's change lands one tick late
LAMP_RT = 2  # a redstone lamp turns off 4 game ticks after its power goes
DETAIL = 3  # failing vectors printed in full


def comp(*parts):
    """A text component that is valid both as JSON and as SNBT: a list of compounds with quoted keys.
    A part is a string, (string, color), ("score", holder) or a ready dict."""
    out = []
    for p in parts:
        if isinstance(p, dict):
            out.append(p)
        elif isinstance(p, tuple) and p[0] == "score":
            c = {"score": {"name": p[1], "objective": OBJ}}
            if len(p) > 2:
                c["color"] = p[2]
            out.append(c)
        elif isinstance(p, tuple):
            out.append({"text": p[0], "color": p[1]})
        else:
            out.append({"text": p})
    for c in out:
        for v in c.values():
            if isinstance(v, str) and ('"' in v or "\\" in v or "'" in v or not v.isascii()):
                raise ValueError(f"text {v!r}: quotes, backslashes and non-ASCII are kept out of commands")
    return json.dumps(out, separators=(",", ":"))


def say(*parts):
    return "tellraw @a " + comp(*parts)


def parse_tv(path):
    ins, outs, clock, vectors = [], [], None, []
    for line in open(path, encoding="utf-8"):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        if line.startswith("clock:"):
            clock = line[6:].strip()
        elif line.startswith("inputs:"):
            ins = line[7:].split()
        elif line.startswith("outputs:"):
            outs = line[8:].split()
        elif line.count("|") == 1:
            a, b = (s.split() for s in line.split("|"))
            if len(a) != len(ins) or len(b) != len(outs):
                raise ValueError(f"{path}: malformed vector: {line}")
            vectors.append(([int(v != "0") for v in a], [None if v in ("x", "-") else int(v != "0") for v in b]))
    if not ins or not outs or not vectors:
        raise ValueError(f"{path}: inputs, outputs and at least one vector are needed")
    return ins, outs, clock, vectors


def groups(names):
    """Consecutive bits of one bus: [(bus, [index of each bit in names])]."""
    out = []
    for i, n in enumerate(names):
        b = sp.bus(n)[0]
        if out and out[-1][0] == b:
            out[-1][1].append(i)
        else:
            out.append((b, [i]))
    return out


def rel(p, d=(0, 0, 0)):
    return "~%d ~%d ~%d" % (p[0] + d[0], p[1] + d[1], p[2] + d[2])


class Design:
    def __init__(self, entry, default_site=None):
        self.name = entry["name"]
        self.schem = entry["schem"]
        self.entry = entry
        self.site = default_site
        stem = os.path.splitext(self.schem)[0]
        self.ports = json.load(open(stem + ".ports.json", encoding="utf-8"))
        self.size, blocks, _ = sp.read_schem(self.schem)
        # what the build pack writes into the world when it has placed this schematic (loader.py's
        # NAME_done, this pack's own placing): the test refuses a build made from another one
        self.sid = sp.schem_id(self.schem)
        w, h, l = self.size
        self.block = lambda p: blocks[(p[1] * l + p[2]) * w + p[0]] if 0 <= p[0] < w and 0 <= p[1] < h and 0 <= p[2] < l else "minecraft:air"
        self.ins, self.outs, self.clock, self.vectors = parse_tv(entry["tv"])
        if "max_vectors" in entry and len(self.vectors) > entry["max_vectors"]:
            if self.clock:
                raise ValueError(f"{self.name}: max_vectors on a clocked design would skip state")
            n, m = len(self.vectors), entry["max_vectors"]
            self.vectors = [self.vectors[round(i * (n - 1) / (m - 1))] for i in range(m)]
        # a design on its own clock generator (tools/mc/clockgen.py): two levers, outputs over time
        self.free = entry.get("free_run")
        if self.free:
            self.tv_clock, self.clock = self.clock, None
            ck = self.ports.get("clock", {})
            entry.setdefault("period", ck.get("period"))
            entry.setdefault("high", ck.get("high"))
            if not entry["period"] or not entry["high"]:
                raise ValueError(f"{self.name}: free_run needs the clock's period and high time (the sidecar's `clock`)")
        self.period = int(entry["period"])
        self.levers = {}  # input name -> (pos, off state, on state, wire beside it or None)
        self.audit = []
        names = self.ins + ([self.clock] if self.clock else [])
        if self.free:
            names = [self.free["run"], self.free["reset"]]
        for n in names:
            if n not in self.ports["inputs"]:
                raise ValueError(f"{self.name}: input {n} of {entry['tv']} has no pad in the sidecar")
            p = tuple(self.ports["inputs"][n])
            name, props = sp.split_state(self.block(p))
            if name != "minecraft:lever":
                raise ValueError(f"{self.name}: pad of {n} at {p} is {name}, not a lever: not a settled vanilla schematic")
            if props.get("face") != "floor":
                raise ValueError(f"{self.name}: lever of {n} is {props}: only floor levers are handled")
            state = lambda on: "minecraft:lever[face=%s,facing=%s,powered=%s]" % (props["face"], props["facing"], "true" if on else "false")
            wire = None
            for d in ((0, 0, 1), (1, 0, 0), (-1, 0, 0), (0, 0, -1)):
                q = (p[0] + d[0], p[1] + d[1], p[2] + d[2])
                if self.block(q).startswith("minecraft:redstone_wire"):
                    wire = q
                    break
            self.levers[n] = (p, state(False), state(True), wire)
            # A command's setblock updates the six blocks around the lever. A click also updates the
            # blocks around the block the lever stands on: nothing there may need that update.
            base = (p[0], p[1] - 1, p[2])
            for d in ((1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (0, -1, 0)):
                q = (base[0] + d[0], base[1] + d[1], base[2] + d[2])
                b = self.block(q).split("[")[0]
                if b not in ("minecraft:air", "minecraft:stone", "minecraft:sandstone", "minecraft:glass", "minecraft:redstone_lamp"):
                    self.audit.append(f"{n}: {b} at {q} touches the block under the lever at {p}")
        self.pads = {}  # output name -> pos, or None for a constant output
        for n in self.outs:
            if n in self.ports.get("const_outputs", {}):
                self.pads[n] = None
                continue
            if n not in self.ports["outputs"]:
                raise ValueError(f"{self.name}: output {n} of {entry['tv']} has no pad in the sidecar")
            p = tuple(self.ports["outputs"][n])
            if not self.block(p).startswith("minecraft:redstone_wire"):
                raise ValueError(f"{self.name}: pad of {n} at {p} is {self.block(p)}, not redstone wire")
            self.pads[n] = p
        self.lamps = {n: tuple(p) for n, p in self.ports.get("lamps", {}).items() if n in self.outs}
        for vi, (_, exp) in enumerate(self.vectors):
            for n, e in zip(self.outs, exp):
                c = self.ports.get("const_outputs", {}).get(n)
                if c is not None and e is not None and bool(e) != bool(c):
                    raise ValueError(f"{self.name}: vector {vi + 1} expects {n}={e} but the output is tied to {int(c)}")
        self.nv = len(self.vectors)
        if self.free:
            self.init_free()
        elif self.clock:
            self.high, self.lead = int(entry["high"]), int(entry["in_lead"])
            if not (0 < self.high < self.period and 0 < self.lead < self.period):
                raise ValueError(f"{self.name}: high {self.high} and in_lead {self.lead} must lie inside the period {self.period}")
        else:
            self.step = self.period + GUARD_RT + (LAMP_RT if self.lamps else 0)
        self.slack = self.period - int(entry["raw"]) if entry.get("raw") else None

    def init_free(self):
        """The expected outputs as runs: from the cycle whose edge takes reset in, [(bits, cycles)].
        State 0 is the reset state; states 1..values must each last exactly their cycles."""
        f = self.free
        self.high = int(self.entry["high"])
        if not (2 <= self.high <= self.period - 2):
            raise ValueError(f"{self.name}: high {self.high} must leave two ticks on each side of the period {self.period}")
        col = self.ins.index(f["reset"])
        self.release = int(f.get("release", 1))  # the reset lever's state when the design runs
        on = [i for i, (iv, _) in enumerate(self.vectors) if iv[col] == self.release]
        if not on:
            raise ValueError(f"{self.name}: {f['reset']} is never {self.release} in the vectors")
        rows = []
        if on[0] > 0 and all(v is not None for v in self.vectors[on[0] - 1][1]):
            rows.append(self.vectors[on[0] - 1][1])  # the outputs in reset
        for iv, ev in self.vectors[on[0]:]:
            if iv[col] != self.release:
                break
            rows.append(ev)
        runs = []
        for ev in rows:
            if runs and runs[-1][0] == ev:
                runs[-1][1] += 1
            else:
                runs.append([ev, 1])
        self.nv = int(f.get("values", 3))
        if len(runs) < self.nv + 2:
            raise ValueError(f"{self.name}: the vectors hold {len(runs) - 2} complete values after reset, {self.nv} asked for")
        self.states = [(ev, n) for ev, n in runs[: self.nv + 2]]
        if any(v is None for ev, _ in self.states for v in ev):
            raise ValueError(f"{self.name}: a don't-care output after reset: the runs of equal outputs are not defined")
        c = self.ports["outputs"].get(self.tv_clock)
        pad = self.ports.get("clock", {}).get("pad")
        if (c is None or not self.block(tuple(c)).startswith("minecraft:redstone_wire")) and pad:
            # the clock pad is a block the generator powers: the wire beside it shows the clock
            c = next((q for q in ((pad[0] + 1, pad[1], pad[2]), (pad[0] - 1, pad[1], pad[2]), (pad[0], pad[1], pad[2] + 1), (pad[0], pad[1], pad[2] - 1))
                      if self.block(q).startswith("minecraft:redstone_wire")), None)
        if c is None or not self.block(tuple(c)).startswith("minecraft:redstone_wire"):
            raise ValueError(f"{self.name}: no wire to read the clock from (outputs.{self.tv_clock} or beside clock.pad)")
        self.clk_wire = tuple(c)
        # The latch generator (docs/vanilla_clock.md) publishes its numbers: the lever is a pause
        # switch, a stopped ring is at rest `lockout` after its last pulse was killed (at most a
        # period after the lever), and from rest the first rise comes `first_rise` after the lever.
        # The first generator had no latch: its ring had to run empty for P + H before a restart.
        ck = self.ports.get("clock", {})
        self.first_rise = ck.get("first_rise") if "lockout" in ck else None
        if self.first_rise is not None:
            self.rest_wait = self.period + int(ck["lockout"]) + 16
            self.seek_max = max(self.period, int(ck["lockout"]) + int(self.first_rise)) + 32
        else:
            self.rest_wait = self.period + self.high + 8
            self.seek_max = 2 * self.period + 64
        for n, q in self.lamps.items():
            if not self.block(q).startswith("minecraft:redstone_lamp"):
                raise ValueError(f"{self.name}: lamp of {n} at {q} is {self.block(q)}")
        # cycles: the release at cycle 3, the reset state (an edge or two more than its run), the values
        self.max_cycles = 3 + self.states[0][1] + 3 + sum(n for _, n in self.states[1:-1]) + 3

    def state_text(self, i):
        """What state i shows: four digits for a 7-segment display on seg[3 * (7 * d + s) + k], else its number."""
        ev = dict(zip(self.outs, self.states[i][0]))
        seg = {0b0111111: "0", 0b0000110: "1", 0b1011011: "2", 0b1001111: "3", 0b1100110: "4", 0b1101101: "5",
               0b1111101: "6", 0b0000111: "7", 0b1111111: "8", 0b1101111: "9", 0b1000000: "-", 0: "_"}
        try:
            return "".join(seg[sum(ev[f"seg[{3 * (7 * d + sg)}]"] << sg for sg in range(7))] for d in (3, 2, 1, 0))
        except KeyError:
            return bits_text(self, self.outs, self.states[i][0])

    # the schedule, in game ticks from the first step
    def timeline(self):
        ev = []  # (game tick, order within the tick, action, argument)
        n = len(self.vectors)
        if not self.clock:
            for k in range(n):
                ev.append((2 * self.step * k, 2, "apply", k))
                ev.append((2 * self.step * (k + 1), 1, "check", k))
        else:
            p, h, lead = self.period, self.high, self.lead
            ev.append((0, 0, "clock", 0))
            for k in range(n):
                edge = p * (k + 1)
                ev.append((2 * (edge - lead), 2, "apply", k))
                ev.append((2 * edge, 3, "clock", 1))
                ev.append((2 * (edge + h), 0, "clock", 0))
                ev.append((2 * (edge + p - lead), 1, "check", k))
        ev.sort()
        steps = []
        for t, _, act, arg in ev:
            if not steps or steps[-1][0] != t:
                steps.append((t, []))
            steps[-1][1].append((act, arg))
        return steps

    def duration(self):
        if self.free:
            end = self.rest_wait if self.first_rise is not None else self.period + GUARD_RT + LAMP_RT
            return 2 * self.rest_wait + 2 * self.seek_max + 2 * self.period * self.max_cycles + 2 * end
        return self.timeline()[-1][0]


def lever_cmds(d, name, on):
    p, off_s, on_s, wire = d.levers[name]
    out = ["setblock %s %s" % (rel(p), on_s if on else off_s)]
    if wire:
        # the wire beside the lever follows it in the same tick, or the setblock did not reach it
        out.append("execute %s block %s minecraft:redstone_wire[power=15] run scoreboard players add #drv %s 1"
                   % ("unless" if on else "if", rel(wire), OBJ))
    return out


def bits_text(d, names, values):
    """`a=0111 b=0001 cin=0`."""
    return " ".join("%s=%s" % (b, "".join("x" if values[i] is None else str(values[i]) for i in idx)) for b, idx in groups(names))


MARKER = "@e[type=minecraft:marker,tag=agni_site,sort=nearest,limit=1]"


def marker_cmds():
    """A marker at the block these run at; #site is 1 if it can be read back. In a chunk that is
    not loaded it cannot (a selector sees loaded chunks only), and nothing may be recorded then."""
    return [
        f"scoreboard players set #site {OBJ} 0",
        'execute align xyz run summon minecraft:marker ~ ~ ~ {Tags:["agni_site"]}',
        f"execute store success score #site {OBJ} run data get entity {MARKER} Pos[0]",
    ]


def site_cmds(n):
    """Record the block position these run at as the lowest corner of design n; #site says
    whether that worked (the earlier record stays if not)."""
    ok = f"execute if score #site {OBJ} matches 1 "
    return marker_cmds() + [ok + f"run data modify storage {NS}:site {n} set value {{x:0,y:0,z:0}}"] + [
        ok + f"store result storage {NS}:site {n}.{ax} int 1 run data get entity {MARKER} Pos[{i}]"
        for i, ax in enumerate("xyz")
    ] + ["kill @e[type=minecraft:marker,tag=agni_site]"]


NOT_LOADED = "this position is in a chunk that is not loaded, so it could not be recorded. Go there (or /forceload add the chunk) and run the command again."


BUSY = say(("agni: a test or a placement is running. /function agni:test_stop stops it.", "red"))


def gen_design(d, fns, place):
    """The functions of one design. `place`: the commands that place it with its lowest corner at
    the position they run at, or None for a pack without tiles."""
    n = d.name
    base = f"zz/{n}"
    fq = f"{NS}:{base}"
    w, h, l = d.size
    nv = d.nv
    steps = [] if d.free else d.timeline()
    total = d.duration()
    secs = total / 20.0
    full = place is not None   # a pack with the tiles has agni:all and agni:test_all; a pack of tests alone has not

    # --- where the build stands
    fns[f"site_{n}"] = [
        f"# agni: the block position this runs at is the lowest corner of {n} ("
        + (f"agni:{n} records it" if full else "the pack that places the build records it") + "; by hand:",
        f"# /execute positioned X Y Z run function {NS}:site_{n})",
    ] + site_cmds(n) + [
        f"execute if score #site {OBJ} matches 1 run " + say((f"agni: {n} is at the position recorded", "gray")),
        f"execute if score #site {OBJ} matches 0 run " + say((f"agni: {n}: " + NOT_LOADED, "red")),
        # a build whose place is given by hand: which build it is, is not known (0)
        f"execute if score #site {OBJ} matches 1 run scoreboard players set #id_{n} {OBJ} 0",
    ]

    # --- force-loading, shared by placing and testing. A rectangle spans at most 240 blocks, so it
    # covers at most 16 x 16 chunks wherever the build stands: /forceload takes 256 a command.
    rects = [(x0, z0, min(x0 + FORCE_SPAN, w) - 1, min(z0 + FORCE_SPAN, l) - 1)
             for x0 in range(0, w, FORCE_SPAN) for z0 in range(0, l, FORCE_SPAN)]
    # every chunk of the footprint holds one of these columns (two of them where the build ends
    # in the chunk of its last multiple of 16: asked twice, removed once, the second remove fails)
    xs = sorted(set(list(range(0, w, 16)) + [w - 1]))
    zs = sorted(set(list(range(0, l, 16)) + [l - 1]))
    cols = [(x, z) for x in xs for z in zs]
    # was a chunk forced before? Then it stays forced after: asked of every chunk, before any is
    # added (a rectangle of this test is not a rectangle of whoever forced chunks here before)
    force = [f"execute store success score #fc{i} {OBJ} run forceload query ~{x} ~{z}" for i, (x, z) in enumerate(cols)]
    force += [f"forceload add ~{x0} ~{z0} ~{x1} ~{z1}" for x0, z0, x1, z1 in rects]
    latch = bool(d.free) and d.first_rise is not None
    if latch:
        # did this run add force-loading? Then a stop keeps it until the clock is at rest
        force += [f"scoreboard players set #fnew {OBJ} 0"] + [
            f"execute if score #fc{i} {OBJ} matches 0 run scoreboard players set #fnew {OBJ} 1" for i in range(len(cols))]
    fns[f"{base}/force"] = force + [f"scoreboard players set #forced {OBJ} 1", f"scoreboard players set #warned {OBJ} 0"]
    fns[f"{base}/unforce"] = [
        f"execute if score #forced {OBJ} matches 1 if score #fc{i} {OBJ} matches 0 run forceload remove ~{x} ~{z}"
        for i, (x, z) in enumerate(cols)] + [f"scoreboard players set #forced {OBJ} 0"]
    fns[f"{base}/probe"] = [f"scoreboard players set #w {OBJ} 0"] + [
        f"execute unless loaded ~{x} ~0 ~{z} run scoreboard players set #w {OBJ} 1" for x, z in cols]
    fns[f"{base}/waiting"] = [
        f"execute if score #warned {OBJ} matches 0 run " + say((f"agni {n}: waiting for its chunks to load", "gray")),
        f"scoreboard players set #warned {OBJ} 1",
        f"schedule function {NS}:zz/go 5t",
    ]
    setup = [
        f"scoreboard players set #busy {OBJ} 1",
        f"scoreboard players set #saved {OBJ} 0",
        f"scoreboard players set #forced {OBJ} 0",
        f'data modify storage {NS}:t d set value "{n}"',
    ] + [f"data modify storage {NS}:t {ax} set from storage {NS}:site {n}.{ax}" for ax in "xyz"]

    # --- placing: record the place, force-load it, wait, place
    if place is not None:
        fns[n] = [
            f"# agni-pnr: {n} ({w}x{h}x{l}), lowest corner at ~2 ~1 ~2",
            f"function {NS}:zz/init",
            f"execute if score #busy {OBJ} matches 1 run " + BUSY,
            f"execute unless score #busy {OBJ} matches 1 positioned ~2 ~1 ~2 run function {fq}/pstart",
        ]
        fns[f"{base}/pstart"] = site_cmds(n) + [
            f"scoreboard players set #pall {OBJ} 0",
            f"execute if score #site {OBJ} matches 1 run function {fq}/pbegin",
            f"execute if score #site {OBJ} matches 0 run " + say((f"agni: {n} is not placed: " + NOT_LOADED, "red")),
        ]
        fns[f"{base}/pbegin"] = setup + [f'data modify storage {NS}:t s set value "pload"', f"function {NS}:zz/go"]
        fns[f"{base}/pload"] = [f"function {fq}/force", f'data modify storage {NS}:t s set value "pwait"', f"schedule function {NS}:zz/go 1t"]
        fns[f"{base}/pwait"] = [
            f"function {fq}/probe",
            f"execute if score #w {OBJ} matches 1 run function {fq}/waiting",
            f"execute if score #w {OBJ} matches 0 run function {fq}/place",
        ]
        fns[f"{base}/place"] = place + [
            f"scoreboard players set #id_{n} {OBJ} {d.sid}",
            f"function {fq}/unforce",
            say((f"agni: placed {n}. Flip the levers under the green labels, or /function agni:test_{n}", "yellow")),
            f"execute if score #pall {OBJ} matches 0 run scoreboard players set #busy {OBJ} 0",
            f"execute if score #pall {OBJ} matches 1 run schedule function {NS}:zz/pall_next 1t",
        ]

    # --- start of a test
    fns[f"test_{n}"] = [
        f"# agni: test {n} in the game: {nv} {'values' if d.free else 'vectors'} of {os.path.basename(d.entry['tv'])}, {total} game ticks",
        f"function {NS}:zz/init",
        f"execute if score #busy {OBJ} matches 1 run " + BUSY,
        f"execute unless score #busy {OBJ} matches 1 run function {fq}/start",
    ]
    fns[f"{base}/start"] = [f"scoreboard players set #all {OBJ} 0", f"function {fq}/start1"]
    start1 = []
    if d.site:
        start1.append(f"execute unless data storage {NS}:site {n} run data modify storage {NS}:site {n} set value {{x:{d.site[0]},y:{d.site[1]},z:{d.site[2]}}}")
    # The build pack wrote the id of the schematic it placed (score #id_<design>): another id is
    # another build, whatever stands at the pads. No id, or 0: an older build pack, or a place
    # given by hand.
    known = f"score #id_{n} {OBJ} matches 1.."
    start1 += [
        f"scoreboard players set #res {OBJ} 0",
        f"scoreboard players set #r_{n} {OBJ} 0",
        f"scoreboard players set #idbad {OBJ} 0",
        f"execute if {known} unless score #id_{n} {OBJ} matches {d.sid} run scoreboard players set #idbad {OBJ} 1",
        f"execute if score #idbad {OBJ} matches 1 run function {fq}/badid",
        f"execute if score #idbad {OBJ} matches 0 unless data storage {NS}:site {n} run function {fq}/nosite",
        f"execute if score #idbad {OBJ} matches 0 if data storage {NS}:site {n} unless {known} run "
        + say((f"agni test {n}: this world has no record of which build stands here (an older build pack, or a position given by hand). "
               f"The test is for build {d.sid}; it can only check that the pads are where that build has them.", "gray")),
        f"execute if score #idbad {OBJ} matches 0 if data storage {NS}:site {n} run function {fq}/begin",
    ]
    fns[f"{base}/start1"] = start1
    fns[f"{base}/badid"] = [
        say((f"agni test {n}: FAIL, the build in this world is not the one this test was made for: the world has build ", "red"),
            ("score", f"#id_{n}", "red"), (f", the test is for build {d.sid}. Install the test pack made from the same schematic as the build pack.", "red")),
        f"scoreboard players set #r_{n} {OBJ} 4",
    ] + ([f"execute if score #all {OBJ} matches 1 run schedule function {NS}:zz/all_next 1t"] if full else [])
    fns[f"{base}/nosite"] = [
        say((f"agni test {n}: not placed in this world. " + (f"/function agni:{n} places it; for" if place is not None else "For")
             + f" a build that stands already: /execute positioned X Y Z run function agni:site_{n} (its lowest corner).", "yellow")),
        f"scoreboard players set #r_{n} {OBJ} 3",
    ] + ([f"execute if score #all {OBJ} matches 1 run schedule function {NS}:zz/all_next 1t"] if full else [])
    how = (f"clock {d.period} rt, high {d.high} rt, inputs {d.lead} rt before the edge" if d.clock
           else f"on its own clock of {d.period} rt, at most {d.max_cycles} cycles" if d.free else f"{d.step} rt per vector")
    what = "display values" if d.free else "vectors"
    fns[f"{base}/begin"] = setup + [
        f"scoreboard players set #pass {OBJ} 0",
        f"scoreboard players set #fail {OBJ} 0",
        f"scoreboard players set #drv {OBJ} 0",
        f"scoreboard players set #k {OBJ} 0",
    ] + [f"execute store result score #{ax} {OBJ} run data get storage {NS}:site {n}.{ax}" for ax in "xyz"] + [
        f'data modify storage {NS}:t s set value "load"',
        say((f"agni test {n}: {nv} {what}, build at ", "aqua"), ("score", "#x", "aqua"), (" ", "aqua"), ("score", "#y", "aqua"), (" ", "aqua"),
            ("score", "#z", "aqua"), (f", {how}; {total} game ticks ({secs:.0f} s at 20 ticks/s)", "aqua")),
        f"function {NS}:zz/go",
    ]
    fns[f"{base}/load"] = [f"function {fq}/force", f'data modify storage {NS}:t s set value "wait"', f"schedule function {NS}:zz/go 1t"]
    fns[f"{base}/wait"] = [
        f"function {fq}/probe",
        f"execute if score #w {OBJ} matches 1 run function {fq}/waiting",
        f"execute if score #w {OBJ} matches 0 run function {fq}/pre",
    ]

    # --- is the build there
    pads = [p for p in d.pads.values() if p is not None]
    pre = [f"scoreboard players set #bad {OBJ} 0"]
    pre += [f"execute unless block {rel(v[0])} minecraft:lever run scoreboard players add #bad {OBJ} 1" for v in d.levers.values()]
    pre += [f"execute unless block {rel(p)} minecraft:redstone_wire run scoreboard players add #bad {OBJ} 1" for p in pads]
    if d.free:
        pads = pads + [d.clk_wire] + list(d.lamps.values())
        pre.append(f"execute unless block {rel(d.clk_wire)} minecraft:redstone_wire run scoreboard players add #bad {OBJ} 1")
        pre += [f"execute unless block {rel(q)} minecraft:redstone_lamp run scoreboard players add #bad {OBJ} 1" for q in d.lamps.values()]
    pre += [f"execute unless score #bad {OBJ} matches 0 run function {fq}/nobuild",
            f"execute if score #bad {OBJ} matches 0 run function {fq}/first"]
    fns[f"{base}/pre"] = pre
    fns[f"{base}/nobuild"] = [
        say((f"agni test {n}: FAIL, no {n} at the recorded position: ", "red"), ("score", "#bad", "red"),
            (f" of {len(d.levers) + len(pads)} pads are missing." + (f" /function agni:{n} places it." if place is not None else ""), "red")),
        f"scoreboard players set #res {OBJ} 4",
        f"function {fq}/fin",
    ]
    lev = list(d.levers.items())
    first = [f"execute store success score #L{i} {OBJ} if block {rel(v[0])} minecraft:lever[powered=true]" for i, (_, v) in enumerate(lev)]
    first += [f"scoreboard players set #saved {OBJ} 1", f"function {fq}/t0"]
    fns[f"{base}/first"] = first
    restore = []
    if d.clock:
        restore += [f"setblock {rel(d.levers[d.clock][0])} {d.levers[d.clock][1]}"]
    for i, (_, v) in enumerate(lev):
        restore.append(f"execute if score #L{i} {OBJ} matches 0 run setblock {rel(v[0])} {v[1]}")
        restore.append(f"execute if score #L{i} {OBJ} matches 1 run setblock {rel(v[0])} {v[2]}")
    if d.free:
        # The test leaves the design paused and in reset, whatever it was doing before: a clock that
        # runs must not lose part of its chunks when the force-loading goes, and the first
        # generator's ring doubled its clock when the lever came back on too soon.
        restore = [f"setblock {rel(d.levers[d.free['reset']][0])} {d.levers[d.free['reset']][2 - d.release]}",
                   f"setblock {rel(d.levers[d.free['run']][0])} {d.levers[d.free['run']][1]}"]
    fns[f"{base}/restore"] = restore

    def actual_line(lead):
        parts = [lead]
        for b, idx in groups(d.outs):
            parts.append(f"{b}=")
            for j in idx:
                const = d.ports.get("const_outputs", {}).get(d.outs[j])
                parts.append(str(int(const)) if d.pads[d.outs[j]] is None else ("score", f"#o{j}"))
            parts.append(" ")
        return say(*parts)
    reads = [f"execute store success score #o{j} {OBJ} unless block {rel(d.pads[name])} minecraft:redstone_wire[power=0]"
             for j, name in enumerate(d.outs) if d.pads[name] is not None]

    # --- the vectors: what applies and what checks each one; a failing one gets its own function
    apply, check = {}, {}
    every = max(1, math.ceil(nv / 8))
    for k, (iv, ev) in enumerate([] if d.free else d.vectors):
        a = []
        for name, v in zip(d.ins, iv):
            a += lever_cmds(d, name, v)
        apply[k] = a
        c = list(reads)
        c.append(f"scoreboard players set #bad {OBJ} 0")
        c.append(f"scoreboard players set #badl {OBJ} 0")
        for j, name in enumerate(d.outs):
            if d.pads[name] is not None and ev[j] is not None:
                c.append(f"execute unless score #o{j} {OBJ} matches {ev[j]} run scoreboard players add #bad {OBJ} 1")
        for j, name in enumerate(d.outs):
            if name in d.lamps and ev[j] is not None:
                lit = "true" if ev[j] else "false"
                c.append(f"execute unless block {rel(d.lamps[name])} minecraft:redstone_lamp[lit={lit}] run scoreboard players add #badl {OBJ} 1")
        c += [
            f"scoreboard players set #k {OBJ} {k + 1}",
            f"execute if score #bad {OBJ} matches 0 if score #badl {OBJ} matches 0 run scoreboard players add #pass {OBJ} 1",
            f"execute unless score #bad {OBJ} matches 0 run function {fq}/f{k}",
            f"execute if score #bad {OBJ} matches 0 unless score #badl {OBJ} matches 0 run function {fq}/f{k}",
            "title @a actionbar " + comp(f"agni test {n}: vector {k + 1} of {nv}, ", ("score", "#fail"), " failed"),
        ]
        if nv > 16 and (k + 1) % every == 0 and k + 1 < nv:
            c.append(say((f"agni test {n}: {k + 1} of {nv} vectors, ", "gray"), ("score", "#fail", "gray"), (" failed", "gray")))
        check[k] = c
        detail = f"execute if score #fail {OBJ} matches ..{DETAIL} run "
        fns[f"{base}/f{k}"] = [
            f"scoreboard players add #fail {OBJ} 1",
            detail + say((f"agni test {n}: vector {k + 1} of {nv} FAILED: ", "red"), ("score", "#bad", "red"), (" pad bits wrong", "red"),
                         *([(", ", "red"), ("score", "#badl", "red"), (" pad lamps wrong", "red")] if d.lamps else [])),
            detail + say("  inputs:   " + bits_text(d, d.ins, iv)),
            detail + say("  expected: " + bits_text(d, d.outs, ev)),
            detail + actual_line("  actual:   "),
        ]
    if d.free:
        gen_free(d, fns, fq, base, reads, actual_line)

    # --- the schedule: one function per game tick that has something to do
    for i, (t, acts) in enumerate(steps):
        s = []
        for act, arg in acts:
            if act == "clock":
                s += lever_cmds(d, d.clock, arg)
            elif act == "apply":
                s += apply[arg]
            else:
                s += check[arg]
        if i + 1 < len(steps):
            s.append(f'data modify storage {NS}:t s set value "t{i + 1}"')
            s.append(f"schedule function {NS}:zz/go {steps[i + 1][0] - t}t")
        else:
            s.append(f"function {fq}/done")
        fns[f"{base}/t{i}"] = s
    settle = 2 * (d.period + GUARD_RT + LAMP_RT)
    if d.free and d.first_rise is not None:
        # the generator is at rest before the force-loading goes: a ring that loses its pulse while
        # its latch is set (chunks that stop ticking at different moments) does not start again
        settle = 2 * d.rest_wait
    clock_verdict = [] if not d.free else [
        f"execute unless score #cbad {OBJ} matches 0 run scoreboard players add #fail {OBJ} 1",
        f"execute unless score #cbad {OBJ} matches 0 run " + say((f"agni test {n}: clock: ", "red"), ("score", "#cbad", "red"),
            (f" reads off a clock of period {d.period} rt, high {d.high} rt, in ", "red"), ("score", "#cyc", "red"), (" cycles", "red")),
        f"execute if score #cbad {OBJ} matches 0 if score #cyc {OBJ} matches 1.. run " + say((f"agni test {n}: clock: period {d.period} rt and high {d.high} rt exact in each of ", "gray"),
            ("score", "#cyc", "gray"), (" cycles", "gray")),
    ] + ([] if not (d.free and d.lamps) else [
        f"execute unless score #lbad {OBJ} matches 0 run scoreboard players add #fail {OBJ} 1",
        f"execute unless score #lbad {OBJ} matches 0 run " + say((f"agni test {n}: lamps: ", "red"), ("score", "#lbad", "red"),
            (" reads where a lamp did not show its pad (pad wire powered and lamp dark, or the reverse)", "red")),
        f"execute if score #lbad {OBJ} matches 0 if score #rel {OBJ} matches 1 run " + say((f"agni test {n}: lamps: each of the {len(d.lamps)} lamps showed its pad in every cycle", "gray")),
    ]) + ([] if not d.free else [say((f"agni test {n}: the clock is paused and reset is held", "gray"))])
    fns[f"{base}/done"] = clock_verdict + [
        f"function {fq}/restore",
        f'data modify storage {NS}:t s set value "fin"',
        f"schedule function {NS}:zz/go {settle}t",
    ]
    fns[f"{base}/fin"] = [
        f"function {fq}/unforce",
        f"execute unless score #res {OBJ} matches 4 run scoreboard players set #res {OBJ} 2",
        f"execute unless score #res {OBJ} matches 4 if score #fail {OBJ} matches 0 if score #drv {OBJ} matches 0 if score #pass {OBJ} matches {nv} run scoreboard players set #res {OBJ} 1",
        f"execute if score #res {OBJ} matches 1 run " + say((f"agni test {n}: PASS ", "green"), ("score", "#pass", "green"), (f"/{nv}", "green")),
        f"execute if score #res {OBJ} matches 2 run " + say((f"agni test {n}: FAIL ", "red"), ("score", "#pass", "red"), (f"/{nv} {what} passed", "red")),
        f"execute if score #res {OBJ} matches 2 unless score #drv {OBJ} matches 0 run "
        + say(("  harness: ", "red"), ("score", "#drv", "red"),
              (" lever writes did not move the wire beside the lever: a setblock that updates nothing, or a broken lever pad", "red")),
        f"scoreboard players operation #r_{n} {OBJ} = #res {OBJ}",
        f"scoreboard players operation #p_{n} {OBJ} = #pass {OBJ}",
        f"scoreboard players set #saved {OBJ} 0",
    ] + ([f"execute if score #all {OBJ} matches 0 run scoreboard players set #busy {OBJ} 0",
          f"execute if score #all {OBJ} matches 1 run schedule function {NS}:zz/all_next 1t"] if full
         # a pack of tests alone has no test_all: nothing follows a test
         else [f"scoreboard players set #busy {OBJ} 0"])
    fns[f"{base}/abort"] = [
        f"execute if score #saved {OBJ} matches 1 run function {fq}/restore",
        f"function {fq}/unforce",
        say((f"agni: stopped {n}; levers and force-loading are as they were", "yellow")),
    ]
    if latch:
        # A generator whose chunks stop ticking with a pulse in the ring and the latch set may not
        # start again (docs/vanilla_clock.md). Force-loading that this run added therefore goes
        # only when the paused clock has come to rest; until then the pack stays busy.
        rest = 2 * d.rest_wait
        fns[f"{base}/abort"] = [
            f"execute if score #saved {OBJ} matches 1 run function {fq}/restore",
            f"scoreboard players set #rest {OBJ} 0",
            f"execute if score #forced {OBJ} matches 1 if score #fnew {OBJ} matches 1 run function {fq}/rest",
            f"execute if score #rest {OBJ} matches 0 run function {fq}/unforce",
            f"execute if score #rest {OBJ} matches 0 run " + say((f"agni: stopped {n}; the clock is paused, reset is held, the force-loading is as it was", "yellow")),
        ]
        fns[f"{base}/rest"] = [
            f"scoreboard players set #rest {OBJ} 1",
            f'data modify storage {NS}:t s set value "unrest"',
            f"schedule function {NS}:zz/go {rest}t",
            say((f"agni: stopped {n}; the clock is paused and reset is held. The force-loading this test added goes in {rest} game ticks, "
                 f"when the clock is at rest; no test starts until then", "yellow")),
        ]
        fns[f"{base}/unrest"] = [
            f"function {fq}/unforce",
            f"scoreboard players set #rest {OBJ} 0",
            f"scoreboard players set #busy {OBJ} 0",
            say((f"agni: {n}: the clock is at rest, the force-loading is as it was", "yellow")),
        ]
    read_slack = d.period - d.lead - int(d.entry["clk2out"]) if d.clock and d.entry.get("clk2out") is not None else None
    return {"name": n, "vectors": nv, "game_ticks": total, "clocked": bool(d.clock), "free_run": bool(d.free), "period": d.period,
            "high": getattr(d, "high", None), "in_lead": getattr(d, "lead", None), "step": getattr(d, "step", None),
            "slack": d.slack, "read_slack": read_slack, "size": list(d.size), "forceload": len(rects), "wait_columns": len(xs) * len(zs), "build_id": d.sid,
            "free": None if not d.free else {"run": d.free["run"], "reset": d.free["reset"], "release": d.release, "high": d.high,
                                             "clk_wire": list(d.clk_wire), "max_cycles": d.max_cycles,
                                             "first_rise": d.first_rise, "rest_wait": d.rest_wait, "seek_max": d.seek_max,
                                             "states": [[d.state_text(i), c, list(ev)] for i, (ev, c) in enumerate(d.states)]},
            "outs": d.outs, "levers": {k: list(v[0]) for k, v in d.levers.items()}, "pads": {k: (list(v) if v else None) for k, v in d.pads.items()},
            "lamps": {k: list(v) for k, v in d.lamps.items()}, "audit": d.audit}


def gen_free(d, fns, fq, base, reads, actual_line):
    """A design on its own clock: start the clock, find its edge, check its period and high time in
    every cycle, release reset, then follow the outputs once a cycle through the expected runs."""
    n, p, h, nv = d.name, d.period, d.high, d.nv
    run, rst = d.free["run"], d.free["reset"]
    clk = rel(d.clk_wire)
    low = f"block {clk} minecraft:redstone_wire[power=0]"
    off_wait = 2 * d.rest_wait
    seek_max = 2 * d.seek_max

    def step(name, dt):
        return [f'data modify storage {NS}:t s set value "{name}"', f"schedule function {NS}:zz/go {dt}t"]

    fns[f"{base}/t0"] = lever_cmds(d, rst, 1 - d.release) + lever_cmds(d, run, 0) + [
        f"scoreboard players set #{v} {OBJ} 0" for v in ("cyc", "st", "n", "to", "cbad", "lbad", "rel", "end")
    ] + [say((f"agni test {n}: clock paused, reset held; the clock starts in {off_wait} game ticks", "gray"))] + step("fr_on", off_wait)
    fns[f"{base}/fr_on"] = lever_cmds(d, run, 1) + step("fr_seek", 1)
    # every game tick until the clock wire goes high: the rise was in the tick before
    fns[f"{base}/fr_seek"] = [
        f"scoreboard players add #to {OBJ} 1",
        f"execute store success score #c {OBJ} unless {low}",
        f"execute if score #c {OBJ} matches 1 run function {fq}/fr_lock",
        f"execute if score #c {OBJ} matches 0 if score #to {OBJ} matches ..{seek_max} run schedule function {NS}:zz/go 1t",
        f"execute if score #c {OBJ} matches 0 if score #to {OBJ} matches {seek_max + 1}.. run function {fq}/fr_noclk",
    ]
    lock = [say((f"agni test {n}: the clock runs (first rise ", "gray"), ("score", "#to", "gray"), (" game ticks after the lever)", "gray"))]
    if d.first_rise is not None:
        # from rest the generator answers `first_rise` after the lever; a command is up to a tick late
        w0, w1 = 2 * d.first_rise - 4, 2 * d.first_rise + 8
        lock += [
            f"execute unless score #to {OBJ} matches {w0}..{w1} run scoreboard players add #fail {OBJ} 1",
            f"execute unless score #to {OBJ} matches {w0}..{w1} run " + say(
                (f"agni test {n}: a generator at rest answers {w0} to {w1} game ticks after the lever: the pause did not bring it to rest", "red")),
        ]
    fns[f"{base}/fr_lock"] = lock + step("fr_e", 2 * p - 1)
    fns[f"{base}/fr_noclk"] = [
        say((f"agni test {n}: no rise at the clock pad within {seek_max} game ticks of the {run} lever", "red")),
        f"scoreboard players add #fail {OBJ} 1",
        f"function {fq}/done",
    ]
    # four reads a cycle: low in the tick of the rise, high one tick later, high in the tick of the
    # fall, low one tick later. The outputs are read in the tick of the rise: the state the last edge left.
    fns[f"{base}/fr_e"] = [
        f"scoreboard players add #cyc {OBJ} 1",
        f"execute unless {low} run scoreboard players add #cbad {OBJ} 1",
        f"execute if score #rel {OBJ} matches 1 run function {fq}/fr_chk",
        "title @a actionbar " + comp(f"agni test {n}: cycle ", ("score", "#cyc"), f" of at most {d.max_cycles}, ", ("score", "#pass"), f" of {nv} values seen"),
    ] + step("fr_h", 2)
    fns[f"{base}/fr_h"] = [f"execute if {low} run scoreboard players add #cbad {OBJ} 1"] + step("fr_g", 2 * h - 2)
    fns[f"{base}/fr_g"] = [f"execute if {low} run scoreboard players add #cbad {OBJ} 1"] + step("fr_l", 2)
    fns[f"{base}/fr_l"] = [
        f"execute unless {low} run scoreboard players add #cbad {OBJ} 1",
        f"execute if score #cyc {OBJ} matches 3 if score #rel {OBJ} matches 0 run function {fq}/fr_rel",
        f"execute if score #end {OBJ} matches 0 if score #cyc {OBJ} matches {d.max_cycles}.. run function {fq}/fr_stuck",
        f"execute if score #end {OBJ} matches 1 run function {fq}/done",
        f"execute if score #end {OBJ} matches 0 run function {fq}/fr_cont",
    ]
    fns[f"{base}/fr_cont"] = step("fr_e", 2 * p - 2 * h - 2)
    fns[f"{base}/fr_rel"] = lever_cmds(d, rst, d.release) + [
        f"scoreboard players set #rel {OBJ} 1",
        say((f"agni test {n}: reset released in cycle 3; the display should show {', '.join(d.state_text(i) for i in range(1, nv + 1))}", "gray")),
    ]
    fns[f"{base}/fr_stuck"] = [
        say((f"agni test {n}: after ", "red"), ("score", "#cyc", "red"), (" cycles the outputs are still in state ", "red"), ("score", "#st", "red"),
            (f" of {nv + 1} (0 = reset)", "red")),
        actual_line("  pads: "),
        f"scoreboard players add #fail {OBJ} 1",
        f"scoreboard players set #end {OBJ} 1",
    ]
    lamp_reads = []
    for j, name in enumerate(d.outs):
        if name in d.lamps and d.pads[name] is not None:
            q = rel(d.lamps[name])
            lamp_reads += [
                f"execute if score #o{j} {OBJ} matches 1 unless block {q} minecraft:redstone_lamp[lit=true] run scoreboard players add #lbad {OBJ} 1",
                f"execute if score #o{j} {OBJ} matches 0 unless block {q} minecraft:redstone_lamp[lit=false] run scoreboard players add #lbad {OBJ} 1",
            ]
    fns[f"{base}/fr_chk"] = reads + lamp_reads + [
        f"scoreboard players add #n {OBJ} 1",
        f"execute store result storage {NS}:t i int 1 run scoreboard players get #st {OBJ}",
        f"function {fq}/fr_cmp with storage {NS}:t",
        f"execute unless score #m {OBJ} matches 0 run function {fq}/fr_next",
    ]
    fns[f"{base}/fr_cmp"] = [f"$function {fq}/st$(i)"]
    fns[f"{base}/fr_len"] = [f"$function {fq}/ln$(i)"]
    fns[f"{base}/fr_badm"] = [f"$function {fq}/bd$(i)"]
    # the outputs left state i: it lasted #n - 1 cycles; the next state must be state i + 1
    fns[f"{base}/fr_next"] = [
        f"scoreboard players remove #n {OBJ} 1",
        f"function {fq}/fr_len with storage {NS}:t",
        f"scoreboard players add #st {OBJ} 1",
        f"scoreboard players set #n {OBJ} 1",
        f"execute store result storage {NS}:t i int 1 run scoreboard players get #st {OBJ}",
        f"function {fq}/fr_cmp with storage {NS}:t",
        f"execute unless score #m {OBJ} matches 0 run function {fq}/fr_badm with storage {NS}:t",
        f"execute if score #m {OBJ} matches 0 if score #st {OBJ} matches {nv + 1} run scoreboard players set #end {OBJ} 1",
    ]
    for i, (ev, cycles) in enumerate(d.states):
        fns[f"{base}/st{i}"] = [f"scoreboard players set #m {OBJ} 0"] + [
            f"execute unless score #o{j} {OBJ} matches {ev[j]} run scoreboard players add #m {OBJ} 1"
            for j, name in enumerate(d.outs) if d.pads[name] is not None]
        text = d.state_text(i)
        if i == 0 or i == nv + 1:
            # the reset state lasts an edge or two more than in the vectors: the lever is not on a clock edge
            fns[f"{base}/ln{i}"] = [f"# {text}: its length is not checked"]
        else:
            fns[f"{base}/ln{i}"] = [
                f"execute if score #n {OBJ} matches {cycles} run scoreboard players add #pass {OBJ} 1",
                f"execute unless score #n {OBJ} matches {cycles} run scoreboard players add #fail {OBJ} 1",
                f"execute unless score #n {OBJ} matches {cycles} run " + say((f"agni test {n}: {text} stayed for ", "red"), ("score", "#n", "red"),
                                                                             (f" cycles, {cycles} expected", "red")),
            ]
        prev = d.state_text(i - 1) if i else "power-up"
        fns[f"{base}/bd{i}"] = [
            say((f"agni test {n}: cycle ", "red"), ("score", "#cyc", "red"), (f": after {prev} the outputs should be {text}: ", "red"),
                ("score", "#m", "red"), (" pads differ", "red")),
            say("  expected: " + bits_text(d, d.outs, list(ev))),
            actual_line("  actual:   "),
            f"scoreboard players add #fail {OBJ} 1",
            f"scoreboard players set #end {OBJ} 1",
        ]


def gen_common(designs, fns, offsets):
    """`offsets`: where agni:all puts each design, from the player's block ({name: (x, y, z)}), or None."""
    names = [d.name for d in designs]
    total = sum(d.duration() for d in designs)
    fns["zz/init"] = [f"scoreboard objectives add {OBJ} dummy"]
    # One scheduled function drives everything: where (x y z), which design (d) and which step (s)
    # are in storage, so a scheduled run (as the server, at world spawn) finds the build again.
    # `.0`: the corner itself, not the middle of its block.
    fns["zz/go"] = [f"function {NS}:zz/go1 with storage {NS}:t"]
    fns["zz/go1"] = [f"$execute positioned $(x).0 $(y) $(z).0 run function {NS}:zz/$(d)/$(s)"]
    fns["zz/stop1"] = [f"$execute positioned $(x).0 $(y) $(z).0 run function {NS}:zz/$(d)/abort"]
    # zz/init, go, go1, stop1, stop_run and test_stop are the same text in every pack this
    # generator writes, so two packs in one world (the designs, and the tests of a large build)
    # do not differ on a name they share. A run-all that was stopped ends at its own guard
    # (zz/all_next and zz/pall_next look at #all and #pall), not at a `schedule clear` here.
    fns["zz/stop_run"] = [
        f"schedule clear {NS}:zz/go",
        f"execute if score #saved {OBJ} matches 0 if score #forced {OBJ} matches 0 run " + say(("agni: stopped", "yellow")),
        f"execute unless score #saved {OBJ} matches 0 run function {NS}:zz/stop1 with storage {NS}:t",
        f"execute if score #saved {OBJ} matches 0 unless score #forced {OBJ} matches 0 run function {NS}:zz/stop1 with storage {NS}:t",
    ]
    fns["test_stop"] = [
        "# agni: stop the running test or placement; levers and force-loading go back to what they were",
        f"function {NS}:zz/init",
        f"execute if score #busy {OBJ} matches 1 run function {NS}:zz/stop_run",
        f"execute unless score #busy {OBJ} matches 1 run " + say(("agni: nothing is running", "yellow")),
        # a stopped latch clock may still be coming to rest (its design's `rest`): busy until then
        f"execute unless score #rest {OBJ} matches 1 run scoreboard players set #busy {OBJ} 0",
        f"scoreboard players set #all {OBJ} 0",
        f"scoreboard players set #pall {OBJ} 0",
        f"scoreboard players set #saved {OBJ} 0",
    ]
    if offsets is None:
        return   # a pack of tests alone: test_<design>, site_<design> and test_stop, nothing by another name
    fns["test_all"] = [
        "# agni: test every design of the pack in turn",
        f"function {NS}:zz/init",
        f"execute if score #busy {OBJ} matches 1 run " + BUSY,
        f"execute unless score #busy {OBJ} matches 1 run function {NS}:zz/all_start",
    ]
    fns["zz/all_start"] = [
        f"scoreboard players set #busy {OBJ} 1",
        f"scoreboard players set #all {OBJ} 1",
        f"scoreboard players set #ai {OBJ} 0",
        f"scoreboard players set #saved {OBJ} 0",
        f"scoreboard players set #forced {OBJ} 0",
    ] + [f"scoreboard players set #r_{n} {OBJ} 0" for n in names] + [
        say((f"agni test_all: {len(names)} designs ({', '.join(names)}), {total} game ticks: {total / 1200.0:.1f} min at 20 ticks/s; "
             f"/tick sprint {int(math.ceil(total * 1.05 / 1000.0)) * 1000} runs them as fast as the machine can", "aqua")),
        f"function {NS}:zz/all_next",
    ]
    nxt = [f"scoreboard players add #ai {OBJ} 1", f"scoreboard players operation #aj {OBJ} = #ai {OBJ}"]
    nxt += [f"execute if score #aj {OBJ} matches {i + 1} run function {NS}:zz/{n}/start1" for i, n in enumerate(names)]
    nxt += [f"execute if score #aj {OBJ} matches {len(names) + 1} run function {NS}:zz/all_done"]
    fns["zz/all_next"] = [f"execute if score #all {OBJ} matches 1 run function {NS}:zz/all_next1"]   # not after a stop
    fns["zz/all_next1"] = nxt
    done = [f"scoreboard players set #np {OBJ} 0", f"scoreboard players set #nf {OBJ} 0", f"scoreboard players set #ns {OBJ} 0"]
    for d in designs:
        n, nv = d.name, d.nv
        done += [
            f"execute if score #r_{n} {OBJ} matches 1 run scoreboard players add #np {OBJ} 1",
            f"execute if score #r_{n} {OBJ} matches 2 run scoreboard players add #nf {OBJ} 1",
            f"execute if score #r_{n} {OBJ} matches 4 run scoreboard players add #nf {OBJ} 1",
            f"execute if score #r_{n} {OBJ} matches 3 run scoreboard players add #ns {OBJ} 1",
            f"execute if score #r_{n} {OBJ} matches 1 run " + say((f"  {n}: PASS ", "green"), ("score", f"#p_{n}", "green"), (f"/{nv}", "green")),
            f"execute if score #r_{n} {OBJ} matches 2 run " + say((f"  {n}: FAIL ", "red"), ("score", f"#p_{n}", "red"), (f"/{nv}", "red")),
            f"execute if score #r_{n} {OBJ} matches 4 run " + say((f"  {n}: FAIL, no build at the recorded position", "red")),
            f"execute if score #r_{n} {OBJ} matches 3 run " + say((f"  {n}: not placed", "yellow")),
        ]
    nd = len(designs)
    done += [
        f"execute if score #np {OBJ} matches {nd} run " + say((f"agni test_all: PASS {nd}/{nd} designs", "green")),
        f"execute if score #nf {OBJ} matches 0 unless score #np {OBJ} matches {nd} run "
        + say(("agni test_all: PASS ", "yellow"), ("score", "#np", "yellow"), (f"/{nd} designs, ", "yellow"), ("score", "#ns", "yellow"), (" not placed", "yellow")),
        f"execute unless score #nf {OBJ} matches 0 run "
        + say(("agni test_all: FAIL: ", "red"), ("score", "#np", "red"), (f" of {nd} designs passed, ", "red"), ("score", "#nf", "red"),
              (" failed, ", "red"), ("score", "#ns", "red"), (" not placed", "red")),
        f"scoreboard players set #busy {OBJ} 0",
        f"scoreboard players set #all {OBJ} 0",
    ]
    fns["zz/all_done"] = done

    # agni:all: the place of every design follows from the player's block; then one design at a time
    fns["all"] = [
        "# agni-pnr: every design, in rows starting at ~2 ~1 ~2",
        f"function {NS}:zz/init",
        f"execute if score #busy {OBJ} matches 1 run " + BUSY,
        f"execute unless score #busy {OBJ} matches 1 run function {NS}:zz/pall_start",
    ]
    fns["zz/pall_start"] = marker_cmds() + [
        f"execute if score #site {OBJ} matches 1 store result score #p{ax} {OBJ} run data get entity {MARKER} Pos[{i}]"
        for i, ax in enumerate("xyz")] + [
        "kill @e[type=minecraft:marker,tag=agni_site]",
        f"execute if score #site {OBJ} matches 1 run function {NS}:zz/pall_start1",
        f"execute if score #site {OBJ} matches 0 run " + say(("agni: nothing is placed: " + NOT_LOADED, "red")),
    ]
    ps = []
    for n in names:
        ps.append(f"data modify storage {NS}:site {n} set value {{x:0,y:0,z:0}}")
        for ax, off in zip("xyz", offsets[n]):
            ps += [f"scoreboard players operation #q {OBJ} = #p{ax} {OBJ}",
                   f"scoreboard players add #q {OBJ} {off}",
                   f"execute store result storage {NS}:site {n}.{ax} int 1 run scoreboard players get #q {OBJ}"]
    ps += [
        f"scoreboard players set #busy {OBJ} 1",
        f"scoreboard players set #pall {OBJ} 1",
        f"scoreboard players set #ai {OBJ} 0",
        say((f"agni: placing {len(names)} designs ({', '.join(names)})", "aqua")),
        f"function {NS}:zz/pall_next",
    ]
    fns["zz/pall_start1"] = ps
    nxt = [f"scoreboard players add #ai {OBJ} 1", f"scoreboard players operation #aj {OBJ} = #ai {OBJ}"]
    nxt += [f"execute if score #aj {OBJ} matches {i + 1} run function {NS}:zz/{n}/pbegin" for i, n in enumerate(names)]
    nxt += [f"execute if score #aj {OBJ} matches {len(names) + 1} run function {NS}:zz/pall_done"]
    fns["zz/pall_next"] = [f"execute if score #pall {OBJ} matches 1 run function {NS}:zz/pall_next1"]   # not after a stop
    fns["zz/pall_next1"] = nxt
    fns["zz/pall_done"] = [
        say(("agni: placed every design. Green labels = input levers, aqua = clock, gold = outputs. /function agni:test_all tests them.", "yellow")),
        f"scoreboard players set #busy {OBJ} 0",
        f"scoreboard players set #pall {OBJ} 0",
    ]


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("out")
    ap.add_argument("--manifest", required=True)
    ap.add_argument("--jar", help="the game's versions/<v>/<v>.jar: pack format, DataVersion and palette keys")
    ap.add_argument("--version-json", help="the game's version.json, without --jar")
    ap.add_argument("--palette-keys", choices=("id", "Name"), help="structure palette keys without --jar: `id` for 26.4 (tools/mc/README.md)")
    ap.add_argument("--row-width", type=int, default=260)
    ap.add_argument("--tests-only", action="store_true", help="no tiles and no placing functions: the tests alone")
    a = ap.parse_args()
    if a.jar:
        v, sp.KEYS = sp.detect(a.jar)
    elif a.version_json:
        v = json.load(open(a.version_json))
        if a.palette_keys:
            sp.KEYS = ("id", "properties") if a.palette_keys == "id" else ("Name", "Properties")
        elif not a.tests_only:
            sys.exit("without --jar, say which palette keys the game reads: --palette-keys id (26.4) or Name")
    else:
        sys.exit("give --jar or --version-json")
    fmt, data_version = v["pack_version"]["data_major"], v["world_version"]
    man = json.load(open(a.manifest, encoding="utf-8"))
    sites = man.get("sites", {})
    designs = [Design(e, sites.get(e["name"])) for e in man["designs"]]

    os.makedirs(a.out, exist_ok=True)
    what = "self-test of agni-pnr builds" if a.tests_only else "agni-pnr redstone designs and their self-test"
    with open(os.path.join(a.out, "pack.mcmeta"), "w", encoding="utf-8", newline="\n") as f:
        json.dump({"pack": {"description": f"{what} ({v['id']})", "min_format": fmt, "max_format": fmt}}, f, indent=2)
    fns, report = {}, []
    offsets = None if a.tests_only else {}
    x, z, row_depth = 2, 2, 0
    for d in designs:
        place = None
        if not a.tests_only:
            size, tiles, ports, labels = sp.write_design(a.out, d.name, d.schem, data_version)
            place = sp.place_cmds(d.name, size, tiles, ports, 0, 0, 0, labels)
            # after the last tile: the blocks whose support came with a later tile (schem2pack.seam_blocks)
            tl = [c for c in place if c.startswith("place template ")]
            place = tl + sp.seam_cmds(d.schem, tiles, 0, 0, 0) + [c for c in place if not c.startswith("place template ")]
            if x > 2 and x + size[0] > a.row_width:
                x, z, row_depth = 2, z + row_depth + 20, 0
            offsets[d.name] = (x, 1, z)
            x += size[0] + 16
            row_depth = max(row_depth, size[2])
        info = gen_design(d, fns, place)
        report.append(info)
        for line in d.audit:
            print(f"AUDIT {d.name}: {line}", file=sys.stderr)
        if d.clock and info["read_slack"] is not None and info["read_slack"] < 1:
            # the pads are read when the next inputs go on, and a command's change lands one tick late
            sys.exit(f"{d.name}: period {d.period} - in_lead {d.lead} leaves {info['read_slack']} rt after clk2out {d.entry['clk2out']}: "
                     "the pads would be read before they settle; a longer period is needed")
        print(f"{d.name}: {info['vectors']} {'values' if d.free else 'vectors'}, {'clock %d/%d/%d rt' % (d.period, d.high, d.lead) if d.clock else 'own clock %d/%d rt' % (d.period, d.high) if d.free else '%d rt per vector' % d.step}, "
              f"{info['game_ticks']} game ticks, {len(d.levers)} levers, {len([p for p in d.pads.values() if p])} pads, {len(d.lamps)} lamps"
              + (f", read slack {info['read_slack']} rt" if info["read_slack"] is not None else ""))
    gen_common(designs, fns, offsets)
    names = ", ".join(d.name for d in designs)
    if not a.tests_only:
        fns["clear_labels"] = ["kill @e[type=minecraft:text_display,tag=agni]"]
        fns["help"] = [
            f'tellraw @s {{"text":"agni: /function agni:<design> places one design next to you ({names}); /function agni:all places them all; '
            f'/function agni:test_<design> and /function agni:test_all test them in the game; /function agni:test_stop stops a test; '
            f'/function agni:clear_labels removes the labels.","color":"yellow"}}']
    fn_dir = os.path.join(a.out, "data", NS, "function")
    n_lines = 0
    for name, lines in fns.items():
        path = os.path.join(fn_dir, name + ".mcfunction")
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write("\n".join(lines) + "\n")
        n_lines += len(lines)
    # a pack written over an older one: no function of the older generator may stay behind
    keep = {os.path.normpath(os.path.join(fn_dir, name + ".mcfunction")) for name in fns}
    for cur, _, files in os.walk(fn_dir):
        for f in files:
            q = os.path.normpath(os.path.join(cur, f))
            if f.endswith(".mcfunction") and q not in keep and (a.tests_only or os.sep + "zz" + os.sep in q or f.startswith("test_") or f.startswith("site_")):
                os.remove(q)
    with open(os.path.join(a.out, "agni_selftest.json"), "w", encoding="utf-8", newline="\n") as f:
        json.dump({"pack_format": fmt, "data_version": data_version, "tests_only": a.tests_only, "offsets": offsets, "designs": report}, f, indent=1)
    print(f"{len(fns)} functions, {n_lines} lines, pack format {fmt}: {a.out}")


if __name__ == "__main__":
    main()
