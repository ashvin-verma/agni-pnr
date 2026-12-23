"""A small interpreter for the data-pack commands the agni self-test uses, with MCHPRS as the world.

The game cannot run here, so the functions `selftest.py` generates are checked by running them
through this file. It keeps the command side of the game (functions and macros, the schedule,
scores, command storage, entities, loaded chunks, chat) and asks `agni-pnr world-serve` for every
block: the world is the MCHPRS engine the sign-off uses. Each command form is implemented from its
Minecraft Wiki page and nothing else; an unknown command or argument is an error, so a pack that
runs here uses only the forms listed below. docs/mc_selftest.md has the sources and what this
cannot show.

Commands: function (with `with storage`, macro lines), schedule function / clear, execute
(if|unless score / block / loaded / data storage / entity, store result|success score / storage,
positioned, align, as, at, run), scoreboard (objectives add, players set / add / remove / reset /
operation), data (get entity / storage, modify storage set value / set from storage, remove storage),
setblock, forceload add / remove / query, place template, summon, kill, tellraw, title actionbar, tp.

Time. One game tick is: the scheduled functions that are due, then the block ticks, then what a
player typed (minecraft.wiki/w/Tick, game process). MCHPRS counts redstone ticks, two game ticks
each, so its tick runs on every second game tick (`phase` says which). With `cmd_lag` a change
made by a scheduled function is seen by the block ticks one redstone tick later, as the wiki's
order implies for a real game tick (src/serve_cmd.rs); without it the change is seen at once, as
MCHPRS does for the sign-off's lever. A pack should pass both ways and in both phases.

    python tools/mc/mcfn.py --exe agni-pnr --pack PACK --at 0,-59,0 --box -8,-62,-8,300,40,200 \
        --run "function agni:adder4" --run "function agni:test_adder4"
"""
import argparse
import json
import math
import os
import re
import subprocess
import sys

MAX_SEQUENCE = 65536  # game rule max_command_sequence_length (minecraft.wiki/w/Function_(Java_Edition))
MAX_FORCELOAD = 256  # chunks per /forceload add (minecraft.wiki/w/Commands/forceload)


class CommandError(Exception):
    """The interpreter does not know this command form, or the pack is malformed."""


# --- the world -----------------------------------------------------------------------------------
class World:
    """Client of `agni-pnr world-serve`. Redstone ticks are batched until the next block access."""

    def __init__(self, exe, extra=()):
        self.p = subprocess.Popen([exe, *extra, "world-serve"], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  text=True, encoding="utf-8", bufsize=1)
        self.owed = 0
        self.rt = 0
        self.box = None

    def _ask(self, line):
        self.p.stdin.write(line + "\n")
        self.p.stdin.flush()
        rows = []
        while True:
            a = self.p.stdout.readline()
            if not a:
                raise RuntimeError(f"world-serve died on: {line}")
            a = a.rstrip("\n")
            if a.startswith("b "):
                rows.append(a)
                continue
            if a.startswith("ok"):
                return a[3:], rows
            raise RuntimeError(f"world-serve: {line} -> {a}")

    def req(self, line):
        self.flush()
        return self._ask(line)[0]

    def flush(self):
        if self.owed:
            n, self.owed = self.owed, 0
            self._ask(f"tick {n}")

    def new(self, lo, hi):
        self.box = (tuple(lo), tuple(hi))
        return self.req("new %d %d %d %d %d %d" % (*lo, *hi))

    def inside(self, p):
        return self.box is not None and all(self.box[0][i] <= p[i] <= self.box[1][i] for i in range(3))

    def tick(self, n=1):
        self.owed += n
        self.rt += n

    def get(self, p):
        """(block id, {property: value})."""
        return split_state(self.req("get %d %d %d" % tuple(p)))

    def put(self, p, state):
        return self.req("put %d %d %d %s" % (*p, state)) == "1"

    def setblock(self, p, state, strict=False, lag=False):
        return self.req("setblock %d %d %d %s%s%s" % (*p, state, " strict" if strict else "", " lag" if lag else "")) == "1"

    def use(self, p, lag=False):
        return self.req("use %d %d %d%s" % (*p, " lag" if lag else "")) == "1"

    def template(self, path, p):
        n, solid = self.req("template %s %d %d %d" % (path.replace("\\", "/"), *p)).split()
        return int(n), int(solid)

    def dump(self, lo, hi):
        """{(x, y, z): state string (+ ' N' comparator output)} of the non-air blocks in the box."""
        self.flush()
        _, rows = self._ask("dump %d %d %d %d %d %d" % (*lo, *hi))
        out = {}
        for r in rows:
            _, x, y, z, rest = r.split(" ", 4)
            out[(int(x), int(y), int(z))] = rest
        return out

    def pending(self):
        return int(self.req("pending").split()[0])

    def burn(self):
        offs, most, burnouts = (int(v) for v in self.req("burn").split())
        return {"turn_offs": offs, "max_per_30rt": most, "burnouts": burnouts}

    def close(self):
        try:
            self.p.stdin.write("quit\n")
            self.p.stdin.flush()
            self.p.wait(timeout=10)
        except Exception:
            self.p.kill()


def split_state(s):
    if "[" not in s:
        return s, {}
    name, rest = s.split("[", 1)
    return name, dict(kv.split("=", 1) for kv in rest.rstrip("]").split(",") if kv)


def norm_id(s):
    return s if ":" in s else "minecraft:" + s


# --- SNBT (the subset the pack writes) -----------------------------------------------------------
class Snbt:
    def __init__(self, s):
        self.s, self.i = s, 0

    def ws(self):
        while self.i < len(self.s) and self.s[self.i].isspace():
            self.i += 1

    def value(self):
        self.ws()
        c = self.s[self.i]
        if c == "{":
            self.i += 1
            out = {}
            while True:
                self.ws()
                if self.s[self.i] == "}":
                    self.i += 1
                    return out
                k = self.key()
                self.ws()
                assert self.s[self.i] == ":", f"SNBT: ':' expected at {self.i} in {self.s}"
                self.i += 1
                out[k] = self.value()
                self.ws()
                if self.s[self.i] == ",":
                    self.i += 1
        if c == "[":
            self.i += 1
            out = []
            while True:
                self.ws()
                if self.s[self.i] == "]":
                    self.i += 1
                    return out
                out.append(self.value())
                self.ws()
                if self.s[self.i] == ",":
                    self.i += 1
        if c in "\"'":
            return self.quoted()
        m = re.compile(r"[A-Za-z0-9_.+\-]+").match(self.s, self.i)
        assert m, f"SNBT: value expected at {self.i} in {self.s}"
        self.i = m.end()
        t = m.group(0)
        if re.fullmatch(r"[+-]?\d+[bBsSlL]?", t):
            return int(t.rstrip("bBsSlL"))
        if re.fullmatch(r"[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?[fFdD]?", t):
            return float(t.rstrip("fFdD"))
        if t in ("true", "false"):
            return int(t == "true")
        return t

    def key(self):
        self.ws()
        if self.s[self.i] in "\"'":
            return self.quoted()
        m = re.compile(r"[A-Za-z0-9_.+\-]+").match(self.s, self.i)
        assert m, f"SNBT: key expected at {self.i} in {self.s}"
        self.i = m.end()
        return m.group(0)

    def quoted(self):
        q = self.s[self.i]
        self.i += 1
        out = []
        while self.s[self.i] != q:
            if self.s[self.i] == "\\":
                self.i += 1
            out.append(self.s[self.i])
            self.i += 1
        self.i += 1
        return "".join(out)


def snbt(s):
    p = Snbt(s)
    v = p.value()
    p.ws()
    if p.i != len(s):
        raise CommandError(f"SNBT: trailing text in {s!r}")
    return v


def macro_text(v):
    """A macro argument as it is inserted (minecraft.wiki/w/Function_(Java_Edition), Macros)."""
    if isinstance(v, bool):
        return "1" if v else "0"
    if isinstance(v, int):
        return str(v)
    if isinstance(v, float):
        return repr(v)
    if isinstance(v, str):
        return v
    raise CommandError(f"macro argument {v!r}: only numbers and strings are modelled")


# --- the pack ------------------------------------------------------------------------------------
class Pack:
    """Functions and structure templates of one or more data-pack folders (later folders win)."""

    def __init__(self, dirs):
        self.functions, self.structures = {}, {}
        for d in dirs:
            data = os.path.join(d, "data")
            if not os.path.isdir(data):
                raise CommandError(f"{d}: no data folder")
            for ns in sorted(os.listdir(data)):
                for kind, ext, table in (("function", ".mcfunction", self.functions), ("structure", ".nbt", self.structures)):
                    root = os.path.join(data, ns, kind)
                    for cur, _, files in os.walk(root):
                        for f in files:
                            if not f.endswith(ext):
                                continue
                            rel = os.path.relpath(os.path.join(cur, f), root).replace("\\", "/")[: -len(ext)]
                            if not re.fullmatch(r"[a-z0-9_.\-/]+", rel) or not re.fullmatch(r"[a-z0-9_.\-]+", ns):
                                raise CommandError(f"{ns}:{rel}: not a valid resource location")
                            path = os.path.join(cur, f)
                            table[f"{ns}:{rel}"] = self.read_function(path) if kind == "function" else path

    @staticmethod
    def read_function(path):
        lines, cont = [], ""
        with open(path, encoding="utf-8") as f:
            for raw in f:
                line = cont + raw.rstrip("\n").rstrip("\r")
                cont = ""
                if line.rstrip().endswith("\\"):
                    cont = line.rstrip()[:-1]
                    continue
                s = line.strip()
                if not s or s.startswith("#"):
                    continue
                if s.startswith("/"):
                    raise CommandError(f"{path}: a function line may not start with a slash: {s}")
                lines.append(s)
        return lines


class Entity:
    def __init__(self, kind, pos, tags, nbt):
        self.kind, self.pos, self.tags, self.nbt = kind, pos, set(tags), nbt
        self.dead = False


class Ctx:
    """Where and as whom a command runs."""

    def __init__(self, pos, who=None, player=False):
        self.pos, self.who, self.player = pos, who, player

    def at(self, pos):
        return Ctx(pos, self.who, self.player)


# --- the game ------------------------------------------------------------------------------------
# A block that needs another block to stay: where that block is, seen from it. The Minecraft Wiki:
# a redstone torch "is removed if its attachment block is moved, removed, or destroyed"; dust,
# repeaters, comparators and levers likewise need the block they stand on or hang on. `place
# template` and `setblock` run block and shape updates unless `strict` ("place blocks as-is
# without triggering block updates and shape updates"), so a block that arrives before its
# support does not stay. A wall torch's `facing` points away from its support.
WALL_SUPPORT = {"north": (0, 0, 1), "south": (0, 0, -1), "west": (1, 0, 0), "east": (-1, 0, 0)}
FLOOR_SUPPORTED = ("minecraft:redstone_wire", "minecraft:repeater", "minecraft:comparator", "minecraft:redstone_torch")


def support_of(name, props):
    """The offset of the block this one needs, or None."""
    if name == "minecraft:redstone_wall_torch":
        return WALL_SUPPORT[props.get("facing", "north")]
    if name in FLOOR_SUPPORTED:
        return (0, -1, 0)
    if name == "minecraft:lever":
        face = props.get("face", "wall")
        return (0, -1, 0) if face == "floor" else (0, 1, 0) if face == "ceiling" else WALL_SUPPORT[props.get("facing", "north")]
    return None


class Game:
    def __init__(self, world, pack, phase=0, cmd_lag=True, load_delay=3, sim_distance=4, view_distance=8,
                 spawn=(0.5, -59.0, 0.5), click=False, log=None, supports=True):
        self.world, self.pack = world, pack
        self.phase, self.cmd_lag, self.load_delay, self.sim_distance = phase, cmd_lag, load_delay, sim_distance
        # Chunks within the view distance hold blocks a command can read and write; only those
        # within the simulation distance tick. A force-loaded chunk does both.
        self.view_distance = max(view_distance, sim_distance)
        self.size_cache = {}
        self.spawn = spawn  # a scheduled function runs as the server at world spawn
        self.click = click  # model a lever setblock as a player's click (for comparison only)
        self.gt = 0
        self.in_schedule_phase = False
        self.objectives = set()
        self.scores = {}
        self.storage = {}
        self.entities = []
        self.schedule = []  # (due, seq, function)
        self.seq = 0
        self.forced = {}  # chunk -> game tick it is ready
        self.player = Entity("minecraft:player", (0.5, -59.0, 0.5), (), None)
        self.chat = []  # (game tick, text)
        self.actionbar = []
        self.log = log
        # what a real game would do silently and a pack must not rely on
        self.soft_fails = []
        self.builds = {}  # design -> chunks its templates cover
        self.tiles = []  # (lo, hi, design)
        self.count = 0
        self.max_sequence = 0
        self.lever_writes = 0
        self.unloaded_writes = 0
        self.depth = 0
        self.supports = supports  # model blocks that lose their support when they are placed
        self.dropped = []  # (game tick, position, state, command)
        self.load_delay_of = None  # (cx, cz) -> ticks until a force-loaded chunk is ready; default load_delay

    # ---- chunks
    def loaded(self, cx, cz):
        px, pz = math.floor(self.player.pos[0]) >> 4, math.floor(self.player.pos[2]) >> 4
        if max(abs(cx - px), abs(cz - pz)) <= self.sim_distance:
            return True
        t = self.forced.get((cx, cz))
        return t is not None and t <= self.gt

    def block_loaded(self, p):
        return self.loaded(p[0] >> 4, p[2] >> 4)

    def reachable(self, cx, cz):
        """A command can read and write blocks here (the chunk may not tick)."""
        px, pz = math.floor(self.player.pos[0]) >> 4, math.floor(self.player.pos[2]) >> 4
        return max(abs(cx - px), abs(cz - pz)) <= self.view_distance or self.loaded(cx, cz)

    def block_reachable(self, p):
        return self.reachable(p[0] >> 4, p[2] >> 4)

    def drop_if_unsupported(self, p, state, why, tile=None):
        """Removes the block at p when the block it needs is air. `tile`: the blocks of the template
        just placed, to look the support up without asking the world."""
        name, props = split_state(state.split(" ")[0])
        off = support_of(norm_id(name), props)
        if off is None:
            return False
        q = (p[0] + off[0], p[1] + off[1], p[2] + off[2])
        if tile is not None and q in tile:
            return False
        if self.world.inside(q) and self.world.get(q)[0] != "minecraft:air":
            return False
        self.world.setblock(p, "minecraft:air")
        self.dropped.append((self.gt, p, state, why))
        if self.log:
            self.log(f"[{self.gt}] DROPPED {state} at {p}: no block at {q} ({why})")
        return True

    def soft(self, what):
        self.soft_fails.append((self.gt, what))
        if self.log:
            self.log(f"[{self.gt}] SOFT FAIL {what}")

    def design_at(self, p):
        for lo, hi, d in self.tiles:
            if all(lo[i] <= p[i] <= hi[i] for i in range(3)):
                return d
        return None

    def check_build_loaded(self, p, why):
        """A lever write or a pad read on a build needs every chunk of that build ticking."""
        d = self.design_at(p)
        if d is None:
            return
        missing = [c for c in sorted(self.builds[d]) if not self.loaded(*c)]
        if missing:
            self.soft(f"{why} at {p}: {len(missing)} of {len(self.builds[d])} chunks of {d} are not loaded (first {missing[0]})")

    # ---- positions
    def coord(self, tok, base, centre):
        if tok.startswith("^"):
            raise CommandError("local coordinates (^) are not modelled")
        if tok.startswith("~"):
            return base + (float(tok[1:]) if len(tok) > 1 else 0.0)
        v = float(tok)
        # an absolute x or z written without a decimal point is the block's centre
        return v + 0.5 if centre and re.fullmatch(r"-?\d+", tok) else v

    def vec3(self, toks, ctx):
        return (self.coord(toks[0], ctx.pos[0], True), self.coord(toks[1], ctx.pos[1], False), self.coord(toks[2], ctx.pos[2], True))

    def block_pos(self, toks, ctx):
        out = []
        for i, t in enumerate(toks[:3]):
            if not t.startswith("~") and not re.fullmatch(r"-?\d+", t):
                raise CommandError(f"block position {t!r}: an integer or ~ is expected")
            out.append(math.floor(self.coord(t, ctx.pos[i], False)))
        return tuple(out)

    def column(self, toks, ctx):
        x = math.floor(self.coord(toks[0], ctx.pos[0], False))
        z = math.floor(self.coord(toks[1], ctx.pos[2], False))
        return x, z

    # ---- selectors
    def select(self, sel, ctx):
        if sel == "@s":
            return [ctx.who] if ctx.who is not None else []
        if sel in ("@a", "@p"):
            return [self.player]
        m = re.fullmatch(r"@e(?:\[(.*)\])?", sel)
        if not m:
            raise CommandError(f"selector {sel!r} is not modelled")
        args = dict(kv.split("=", 1) for kv in (m.group(1) or "").split(",") if kv)
        unknown = set(args) - {"type", "tag", "limit", "sort", "distance"}
        if unknown:
            raise CommandError(f"selector argument {sorted(unknown)} is not modelled")
        out = []
        for e in self.entities + [self.player]:
            if e.dead:
                continue
            # an entity in a chunk that is not loaded cannot be selected
            if not self.loaded(math.floor(e.pos[0]) >> 4, math.floor(e.pos[2]) >> 4):
                continue
            if "type" in args and norm_id(args["type"]) != e.kind:
                continue
            if "tag" in args and args["tag"] not in e.tags:
                continue
            if "distance" in args:
                m2 = re.fullmatch(r"\.\.(\d+(?:\.\d+)?)", args["distance"])
                if not m2:
                    raise CommandError(f"distance={args['distance']} is not modelled")
                if math.dist(e.pos, ctx.pos) > float(m2.group(1)):
                    continue
            out.append(e)
        if args.get("sort") == "nearest":
            out.sort(key=lambda e: math.dist(e.pos, ctx.pos))
        elif "sort" in args:
            raise CommandError(f"sort={args['sort']} is not modelled")
        if "limit" in args:
            out = out[: int(args["limit"])]
        return out

    # ---- storage
    def path_get(self, root, path):
        cur = root
        for part in path.split("."):
            m = re.fullmatch(r"([A-Za-z0-9_]+)(?:\[(\d+)\])?", part)
            if not m:
                raise CommandError(f"NBT path {path!r} is not modelled")
            if not isinstance(cur, dict) or m.group(1) not in cur:
                return None
            cur = cur[m.group(1)]
            if m.group(2) is not None:
                if not isinstance(cur, list) or int(m.group(2)) >= len(cur):
                    return None
                cur = cur[int(m.group(2))]
        return cur

    def path_set(self, root, path, value):
        parts = path.split(".")
        cur = root
        for part in parts[:-1]:
            if not re.fullmatch(r"[A-Za-z0-9_]+", part):
                raise CommandError(f"NBT path {path!r} is not modelled")
            cur = cur.setdefault(part, {})
            if not isinstance(cur, dict):
                return False
        if not re.fullmatch(r"[A-Za-z0-9_]+", parts[-1]):
            raise CommandError(f"NBT path {path!r} is not modelled")
        cur[parts[-1]] = value
        return True

    # ---- text
    def text(self, comp):
        if isinstance(comp, str):
            return comp
        if isinstance(comp, list):
            return "".join(self.text(c) for c in comp)
        if isinstance(comp, dict):
            known = {"text", "color", "bold", "italic", "score", "extra"}
            if set(comp) - known:
                raise CommandError(f"text component keys {sorted(set(comp) - known)} are not modelled")
            if "score" in comp:
                s = comp["score"]
                v = self.scores.get((s["name"], s["objective"]))
                out = "" if v is None else str(v)
            else:
                out = str(comp.get("text", ""))
            return out + "".join(self.text(c) for c in comp.get("extra", []))
        raise CommandError(f"text component {comp!r}")

    def component(self, s):
        # the pack writes components that are both JSON and SNBT: quoted keys, lists of compounds only
        try:
            return json.loads(s)
        except json.JSONDecodeError:
            return snbt(s)

    # ---- functions
    def call(self, fid, ctx, args=None):
        fid = norm_id(fid)
        if fid not in self.pack.functions:
            raise CommandError(f"function {fid} does not exist")
        lines = self.pack.functions[fid]
        if any(l.startswith("$") for l in lines):
            if args is None:
                raise CommandError(f"function {fid} has macro lines and was called without arguments")
            out = []
            for l in lines:
                if l.startswith("$"):
                    def sub(m):
                        if m.group(1) not in args:
                            raise KeyError(m.group(1))
                        return macro_text(args[m.group(1)])
                    try:
                        l = re.sub(r"\$\(([A-Za-z0-9_]+)\)", sub, l[1:])
                    except KeyError as e:
                        # a missing argument: the whole function is not invoked
                        self.soft(f"function {fid}: macro argument {e} is missing, nothing runs")
                        return 0
                out.append(l)
            lines = out
        self.depth += 1
        if self.depth > 200:
            raise CommandError(f"function {fid}: call depth over 200")
        for l in lines:
            self.command(l, ctx)
        self.depth -= 1
        return 1

    def top(self, cmd, ctx):
        """One command chain from the top: a typed command or a scheduled function."""
        self.count = 0
        self.command(cmd, ctx)
        self.max_sequence = max(self.max_sequence, self.count)
        if self.count > MAX_SEQUENCE:
            self.soft(f"{cmd}: {self.count} commands in one chain, over max_command_sequence_length {MAX_SEQUENCE}")

    # ---- commands
    def command(self, cmd, ctx):
        """Runs one command; returns (success, result)."""
        self.count += 1
        if self.log:
            self.log(f"[{self.gt}] {cmd}")
        head, _, rest = cmd.partition(" ")
        fn = getattr(self, "c_" + head, None)
        if fn is None:
            raise CommandError(f"command {head!r} is not modelled: {cmd}")
        return fn(rest, ctx)

    def c_function(self, rest, ctx):
        t = rest.split()
        if len(t) == 1:
            return self.call(t[0], ctx), 1
        if len(t) in (4, 5) and t[1] == "with" and t[2] == "storage":
            root = self.storage.get(norm_id(t[3]), {})
            args = root if len(t) == 4 else self.path_get(root, t[4])
            if not isinstance(args, dict):
                self.soft(f"function {rest}: no compound at that path")
                return 0, 0
            return self.call(t[0], ctx, args), 1
        raise CommandError(f"function {rest}")

    def c_schedule(self, rest, ctx):
        t = rest.split()
        if t[0] == "clear" and len(t) == 2:
            fid = norm_id(t[1])
            n = len([s for s in self.schedule if s[2] == fid])
            self.schedule = [s for s in self.schedule if s[2] != fid]
            return (1, n) if n else (0, 0)
        if t[0] == "function" and len(t) in (3, 4):
            fid = norm_id(t[1])
            if fid not in self.pack.functions:
                raise CommandError(f"schedule: function {fid} does not exist")
            m = re.fullmatch(r"(\d+)(t|s|d)?", t[2])
            if not m:
                raise CommandError(f"schedule time {t[2]!r}")
            n = int(m.group(1)) * {"t": 1, None: 1, "s": 20, "d": 24000}[m.group(2)]
            mode = t[3] if len(t) == 4 else "replace"
            if mode not in ("replace", "append"):
                raise CommandError(f"schedule mode {mode!r}")
            if mode == "replace":
                self.schedule = [s for s in self.schedule if s[2] != fid]
            # typed by a player (after this tick's schedule phase) or from a scheduled function:
            # N ticks later, and never in the tick that is running
            due = self.gt + max(n, 1)
            self.seq += 1
            self.schedule.append((due, self.seq, fid))
            return 1, due
        raise CommandError(f"schedule {rest}")

    def c_scoreboard(self, rest, ctx):
        t = rest.split()
        if t[:2] == ["objectives", "add"] and len(t) == 4:
            if t[3] != "dummy":
                raise CommandError(f"criterion {t[3]} is not modelled")
            if t[2] in self.objectives:
                return 0, 0
            self.objectives.add(t[2])
            return 1, 1
        if t[0] == "players":
            if t[1] in ("set", "add", "remove") and len(t) == 5:
                self.objective(t[3])
                v = int(t[4])
                old = self.scores.get((t[2], t[3]), 0)
                new = v if t[1] == "set" else old + v if t[1] == "add" else old - v
                self.scores[(t[2], t[3])] = new
                return 1, new
            if t[1] == "get" and len(t) == 4:
                self.objective(t[3])
                if (t[2], t[3]) not in self.scores:
                    self.soft(f"scoreboard players get {t[2]}: no score, the command fails")
                    return 0, 0
                return 1, self.scores[(t[2], t[3])]
            if t[1] == "reset" and len(t) in (3, 4):
                for k in [k for k in self.scores if k[0] == t[2] and (len(t) == 3 or k[1] == t[3])]:
                    del self.scores[k]
                return 1, 1
            if t[1] == "operation" and len(t) == 7:
                self.objective(t[3])
                self.objective(t[6])
                a = self.scores.get((t[2], t[3]), 0)
                b = self.scores.get((t[5], t[6]), 0)
                op = t[4]
                if op == "=":
                    a = b
                elif op == "+=":
                    a += b
                elif op == "-=":
                    a -= b
                elif op == "*=":
                    a *= b
                else:
                    raise CommandError(f"scoreboard operation {op} is not modelled")
                self.scores[(t[2], t[3])] = a
                return 1, a
        raise CommandError(f"scoreboard {rest}")

    def objective(self, name):
        if name not in self.objectives:
            raise CommandError(f"scoreboard objective {name} does not exist")

    def c_data(self, rest, ctx):
        t = rest.split(None, 6)
        if t[0] == "get" and t[1] == "entity" and len(t) in (4, 5):
            es = self.select(t[2], ctx)
            if len(es) != 1:
                self.soft(f"data get entity {t[2]}: {len(es)} entities")
                return 0, 0
            m = re.fullmatch(r"Pos\[([012])\]", t[3])
            if not m:
                raise CommandError(f"data get entity path {t[3]} is not modelled")
            v = es[0].pos[int(m.group(1))] * (float(t[4]) if len(t) == 5 else 1.0)
            return 1, math.floor(v)
        if t[0] == "get" and t[1] == "storage" and len(t) in (4, 5):
            v = self.path_get(self.storage.get(norm_id(t[2]), {}), t[3])
            if v is None:
                return 0, 0
            if isinstance(v, (int, float)):
                return 1, math.floor(v * (float(t[4]) if len(t) == 5 else 1.0))
            return 1, len(v)
        if t[0] == "modify" and t[1] == "storage" and t[4] == "set":
            root = self.storage.setdefault(norm_id(t[2]), {})
            if t[5] == "value":
                return (1, 1) if self.path_set(root, t[3], snbt(rest.split(" value ", 1)[1])) else (0, 0)
            if t[5] == "from":
                src = rest.split(" from ", 1)[1].split()
                if src[0] != "storage" or len(src) != 3:
                    raise CommandError(f"data modify ... from {src}")
                v = self.path_get(self.storage.get(norm_id(src[1]), {}), src[2])
                if v is None:
                    self.soft(f"data {rest}: nothing at the source path")
                    return 0, 0
                return (1, 1) if self.path_set(root, t[3], json.loads(json.dumps(v))) else (0, 0)
        if t[0] == "remove" and t[1] == "storage" and len(t) == 4:
            root = self.storage.get(norm_id(t[2]), {})
            parts = t[3].split(".")
            cur = self.path_get(root, ".".join(parts[:-1])) if len(parts) > 1 else root
            if isinstance(cur, dict) and parts[-1] in cur:
                del cur[parts[-1]]
                return 1, 1
            return 0, 0
        raise CommandError(f"data {rest}")

    def c_setblock(self, rest, ctx):
        t = rest.split()
        if len(t) not in (4, 5):
            raise CommandError(f"setblock {rest}")
        p = self.block_pos(t, ctx)
        mode = t[4] if len(t) == 5 else "replace"
        if mode not in ("replace", "strict", "keep"):
            raise CommandError(f"setblock mode {mode} is not modelled")
        name, props = split_state(t[3])
        if not self.block_reachable(p):
            self.unloaded_writes += 1
            self.soft(f"setblock at {p}: the position is not loaded, the command fails")
            return 0, 0
        if mode == "keep":
            # only into air; a block that is there already is the normal case, not a failure to report
            if self.world.get(p)[0] != "minecraft:air":
                return 0, 0
            mode = "replace"
        if norm_id(name) == "minecraft:lever":
            self.lever_writes += 1
            self.check_build_loaded(p, "lever write")
        # a change made in the schedule phase, with this game tick's block ticks still to come
        lag = self.cmd_lag and self.in_schedule_phase and self.gt % 2 == self.phase
        if self.click and norm_id(name) == "minecraft:lever" and mode == "replace":
            cur, cprops = self.world.get(p)
            if cur != "minecraft:lever":
                raise CommandError(f"click model: no lever at {p}")
            if cprops.get("powered") == props.get("powered"):
                return 0, 0
            self.world.use(p, lag)
            return 1, 1
        ok = self.world.setblock(p, t[3], strict=mode == "strict", lag=lag)
        if ok and self.supports and mode != "strict":
            self.drop_if_unsupported(p, t[3], f"setblock {rest}")
        return (1, 1) if ok else (0, 0)

    def c_forceload(self, rest, ctx):
        t = rest.split()
        if t[0] in ("add", "remove") and len(t) in (3, 5):
            x0, z0 = self.column(t[1:3], ctx)
            x1, z1 = self.column(t[3:5], ctx) if len(t) == 5 else (x0, z0)
            cx0, cx1 = sorted((x0 >> 4, x1 >> 4))
            cz0, cz1 = sorted((z0 >> 4, z1 >> 4))
            chunks = [(cx, cz) for cx in range(cx0, cx1 + 1) for cz in range(cz0, cz1 + 1)]
            if t[0] == "add":
                if len(chunks) > MAX_FORCELOAD:
                    self.soft(f"forceload add {rest}: {len(chunks)} chunks, over {MAX_FORCELOAD}: the command fails")
                    return 0, 0
                new = [c for c in chunks if c not in self.forced]
                for c in new:
                    # chunks load asynchronously: not in the tick of the command
                    self.forced[c] = self.gt + (self.load_delay_of(*c) if self.load_delay_of else self.load_delay)
                return (1, len(new)) if new else (0, 0)
            old = [c for c in chunks if c in self.forced]
            for c in old:
                del self.forced[c]
            return (1, len(old)) if old else (0, 0)
        if t[0] == "query" and len(t) == 3:
            x, z = self.column(t[1:3], ctx)
            return (1, 1) if (x >> 4, z >> 4) in self.forced else (0, 0)
        raise CommandError(f"forceload {rest}")

    def c_place(self, rest, ctx):
        t = rest.split()
        if t[0] != "template" or len(t) not in (5, 10):
            raise CommandError(f"place {rest}")
        if len(t) == 10 and t[5:] != ["none", "none", "1", "0", "strict"]:
            raise CommandError(f"place {rest}")
        tid = norm_id(t[1])
        if tid not in self.pack.structures:
            raise CommandError(f"place: no template {tid}")
        p = self.block_pos(t[2:5], ctx)
        if tid not in self.size_cache:
            self.size_cache[tid] = template_size(self.pack.structures[tid])
        size = self.size_cache[tid]
        hi = tuple(p[i] + size[i] - 1 for i in range(3))
        chunks = {(cx, cz) for cx in range(p[0] >> 4, (hi[0] >> 4) + 1) for cz in range(p[2] >> 4, (hi[2] >> 4) + 1)}
        if any(not self.reachable(*c) for c in chunks):
            self.soft(f"place template {tid} at {p}: a chunk it covers is not loaded, the command fails")
            return 0, 0
        # the file is the settled state; placement writes every block of the box. Without `strict`
        # the game then runs shape updates: a block whose support is not there yet does not stay.
        self.world.template(self.pack.structures[tid], p)
        if self.supports and len(t) == 5:
            tile = self.world.dump(p, hi)
            for q, state in tile.items():
                if "torch" in state or "lever" in state or q[1] == p[1]:
                    self.drop_if_unsupported(q, state, f"place template {tid}", tile)
        design = tid.split(":", 1)[1].rsplit("/", 1)[0]
        # a tile placed over an older one replaces it
        self.tiles = [t for t in self.tiles if any(t[1][i] < p[i] or t[0][i] > hi[i] for i in range(3))]
        self.tiles.append((p, hi, design))
        self.builds = {}
        for lo2, hi2, d2 in self.tiles:
            self.builds.setdefault(d2, set()).update(
                (cx, cz) for cx in range(lo2[0] >> 4, (hi2[0] >> 4) + 1) for cz in range(lo2[2] >> 4, (hi2[2] >> 4) + 1))
        return 1, 1

    def c_summon(self, rest, ctx):
        t = rest.split(None, 4)
        if len(t) < 4:
            raise CommandError(f"summon {rest}")
        pos = self.vec3(t[1:4], ctx)
        nbt = t[4] if len(t) == 5 else ""
        m = re.search(r"Tags:\[([^\]]*)\]", nbt)
        tags = [s.strip().strip('"') for s in m.group(1).split(",")] if m else []
        if not self.reachable(math.floor(pos[0]) >> 4, math.floor(pos[2]) >> 4):
            self.soft(f"summon at {pos}: the position is not loaded, the command fails")
            return 0, 0
        self.entities.append(Entity(norm_id(t[0]), pos, tags, nbt))
        return 1, 1

    def c_kill(self, rest, ctx):
        es = [e for e in self.select(rest.strip(), ctx) if e is not self.player]
        for e in es:
            e.dead = True
        self.entities = [e for e in self.entities if not e.dead]
        return (1, len(es)) if es else (0, 0)

    def c_tellraw(self, rest, ctx):
        sel, _, comp = rest.partition(" ")
        if sel not in ("@a", "@s"):
            raise CommandError(f"tellraw target {sel} is not modelled")
        if sel == "@s" and ctx.who is not self.player:
            return 0, 0  # a scheduled function has no @s: nobody sees the line
        line = self.text(self.component(comp))
        self.chat.append((self.gt, line))
        if self.log:
            self.log(f"[{self.gt}] CHAT {line}")
        return 1, 1

    def c_title(self, rest, ctx):
        t = rest.split(None, 2)
        if len(t) != 3 or t[0] != "@a" or t[1] != "actionbar":
            raise CommandError(f"title {rest}")
        self.actionbar.append((self.gt, self.text(self.component(t[2]))))
        return 1, 1

    def c_tp(self, rest, ctx):
        t = rest.split()
        if t[0] != "@s" or len(t) < 4:
            raise CommandError(f"tp {rest}")
        if ctx.who is self.player:
            self.player.pos = self.vec3(t[1:4], ctx)
            return 1, 1
        return 0, 0

    def c_execute(self, rest, ctx):
        results = []
        self.exec_chain(rest.split(" "), ctx, [], results)
        return (1 if any(s for s, _ in results) else 0), sum(r for _, r in results)

    def store(self, stores, success, result):
        for kind, target in stores:
            v = success if kind == "success" else result
            if target[0] == "score":
                self.objective(target[2])
                self.scores[(target[1], target[2])] = v
            else:
                self.path_set(self.storage.setdefault(norm_id(target[1]), {}), target[2], int(v * target[3]))

    def exec_chain(self, t, ctx, stores, results):
        if not t:
            raise CommandError("execute: no subcommand")
        sub = t[0]
        if sub == "run":
            s, r = self.command(" ".join(t[1:]), ctx)
            self.store(stores, s, r)
            results.append((s, r))
            return
        if sub in ("if", "unless"):
            kind = t[1]
            if kind == "score" and t[4] == "matches":
                self.objective(t[3])
                v = self.scores.get((t[2], t[3]))
                ok = v is not None and in_range(v, t[5])
                n = 6
            elif kind == "score" and t[4] in ("<", "<=", "=", ">=", ">"):
                a, b = self.scores.get((t[2], t[3])), self.scores.get((t[5], t[6]))
                ok = a is not None and b is not None and {"<": a < b, "<=": a <= b, "=": a == b, ">=": a >= b, ">": a > b}[t[4]]
                n = 7
            elif kind == "block":
                p = self.block_pos(t[2:5], ctx)
                name, props = split_state(t[5])
                if name.startswith("#"):
                    raise CommandError("block tags are not modelled")
                n = 6
                if not self.block_reachable(p):
                    # unloaded: the test fails whichever way it is asked
                    self.soft(f"execute {sub} block at {p}: the position is not loaded")
                    self.end_condition(False, True, t[n:], ctx, stores, results)
                    return
                self.check_build_loaded(p, "block test")
                have, hprops = self.world.get(p)
                ok = have == norm_id(name) and all(hprops.get(k) == v for k, v in props.items())
            elif kind == "loaded":
                p = self.block_pos(t[2:5], ctx)
                ok = self.block_loaded(p)
                n = 5
            elif kind == "data" and t[2] == "storage":
                ok = self.path_get(self.storage.get(norm_id(t[3]), {}), t[4]) is not None
                n = 5
            elif kind == "entity":
                ok = bool(self.select(t[2], ctx))
                n = 3
            else:
                raise CommandError(f"execute {sub} {kind} is not modelled")
            self.end_condition(ok == (sub == "if"), False, t[n:], ctx, stores, results)
            return
        if sub == "store":
            kind = t[1]
            if kind not in ("result", "success"):
                raise CommandError(f"execute store {kind}")
            if t[2] == "score":
                self.exec_chain(t[5:], ctx, stores + [(kind, ("score", t[3], t[4]))], results)
            elif t[2] == "storage":
                if t[5] != "int":
                    raise CommandError(f"execute store ... storage type {t[5]} is not modelled")
                self.exec_chain(t[7:], ctx, stores + [(kind, ("storage", t[3], t[4], float(t[6])))], results)
            else:
                raise CommandError(f"execute store ... {t[2]} is not modelled")
            return
        if sub == "positioned":
            if t[1] == "as":
                raise CommandError("execute positioned as is not modelled")
            self.exec_chain(t[4:], ctx.at(self.vec3(t[1:4], ctx)), stores, results)
            return
        if sub == "align":
            pos = list(ctx.pos)
            for ax in t[1]:
                pos["xyz".index(ax)] = float(math.floor(pos["xyz".index(ax)]))
            self.exec_chain(t[2:], ctx.at(tuple(pos)), stores, results)
            return
        if sub == "as":
            for e in self.select(t[1], ctx):
                self.exec_chain(t[2:], Ctx(ctx.pos, e, e is self.player), stores, results)
            return
        if sub == "at":
            for e in self.select(t[1], ctx):
                self.exec_chain(t[2:], ctx.at(e.pos), stores, results)
            return
        raise CommandError(f"execute subcommand {sub!r} is not modelled")

    def end_condition(self, ok, unloaded, rest, ctx, stores, results):
        if rest:
            if ok:
                self.exec_chain(rest, ctx, stores, results)
            return  # a failed test that is not last ends the branch; nothing is stored
        s = 1 if ok else 0
        self.store(stores, s, s)
        results.append((s, s))

    # ---- time
    def player_run(self, cmd):
        """A command typed by the player: handled after the world's tick."""
        if cmd.startswith("/"):
            cmd = cmd[1:]
        self.top(cmd, Ctx(self.player.pos, self.player, True))

    def server_run(self, cmd):
        """A command from the server console: no entity, at world spawn."""
        self.top(cmd, Ctx(self.spawn, None, False))

    def tick(self):
        """One game tick: scheduled functions, block ticks. Typed commands go in between calls."""
        self.gt += 1
        due = sorted(s for s in self.schedule if s[0] <= self.gt)
        self.schedule = [s for s in self.schedule if s[0] > self.gt]
        self.in_schedule_phase = True
        for _, _, fid in due:
            self.top(f"function {fid}", Ctx(self.spawn, None, False))
        self.in_schedule_phase = False
        if self.gt % 2 == self.phase:
            self.world.tick(1)

    def run(self, ticks):
        for _ in range(ticks):
            self.tick()

    def run_until_idle(self, limit, settle=0):
        """Ticks until nothing is scheduled (then `settle` more); returns the ticks run, or None at the limit."""
        n = 0
        while self.schedule:
            if n >= limit:
                return None
            self.tick()
            n += 1
        self.run(settle)
        return n


def template_size(path):
    """The `size` of a structure file. schem2pack writes DataVersion, then size: read only that far."""
    import gzip
    import struct
    with gzip.open(path) as f:
        head = f.read(64)
    try:
        assert head[0] == 10
        at = 3 + struct.unpack(">H", head[1:3])[0]
        while True:
            tag = head[at]
            n = struct.unpack(">H", head[at + 1:at + 3])[0]
            name = head[at + 3:at + 3 + n].decode()
            at += 3 + n
            if tag == 3 and name != "size":  # an int
                at += 4
            elif tag == 9 and name == "size" and head[at] == 3 and struct.unpack(">i", head[at + 1:at + 5])[0] == 3:
                return list(struct.unpack(">3i", head[at + 5:at + 17]))
            else:
                raise AssertionError
    except (AssertionError, IndexError, struct.error):
        from schem2pack import read_nbt
        return list(read_nbt(gzip.open(path).read())["size"][1])


def in_range(v, r):
    if ".." in r:
        lo, hi = r.split("..", 1)
        return (lo == "" or v >= int(lo)) and (hi == "" or v <= int(hi))
    return v == int(r)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--exe", required=True, help="agni-pnr binary (with the world-serve subcommand)")
    ap.add_argument("--pack", action="append", required=True, help="data pack folder (repeatable; later ones win)")
    ap.add_argument("--at", default="0.5,-59,0.5", help="the player's position")
    ap.add_argument("--box", required=True, help="world box x0,y0,z0,x1,y1,z1 the blocks live in")
    ap.add_argument("--run", action="append", default=[], help="a command the player types; the game then runs until nothing is scheduled")
    ap.add_argument("--limit", type=int, default=2_000_000, help="game ticks per command before giving up")
    ap.add_argument("--phase", type=int, default=0, choices=(0, 1))
    ap.add_argument("--no-cmd-lag", action="store_true")
    ap.add_argument("--load-delay", type=int, default=3)
    ap.add_argument("--sim-distance", type=int, default=4, help="chunks around the player that tick")
    ap.add_argument("--view-distance", type=int, default=8, help="chunks around the player a command can reach")
    ap.add_argument("--verbose", action="store_true", help="print every command")
    a = ap.parse_args()
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    box = [int(v) for v in a.box.split(",")]
    world = World(a.exe)
    world.new(box[:3], box[3:])
    g = Game(world, Pack(a.pack), phase=a.phase, cmd_lag=not a.no_cmd_lag, load_delay=a.load_delay,
             sim_distance=a.sim_distance, view_distance=a.view_distance, log=print if a.verbose else None)
    g.player.pos = tuple(float(v) for v in a.at.split(","))
    seen = 0
    for cmd in a.run:
        g.player_run(cmd)
        n = g.run_until_idle(a.limit)
        for t, line in g.chat[seen:]:
            print(f"[{t:7d}] {line}")
        seen = len(g.chat)
        print(f"# {cmd}: {'still running at the limit' if n is None else str(n) + ' game ticks'}")
    print(f"# game tick {g.gt}, {world.rt} redstone ticks, most commands in one chain {g.max_sequence}, "
          f"{g.lever_writes} lever writes, {len(g.soft_fails)} soft failures, burn {world.burn()}")
    for t, s in g.soft_fails[:20]:
        print(f"# SOFT FAIL [{t}] {s}")
    world.close()
    return 1 if g.soft_fails else 0


if __name__ == "__main__":
    sys.exit(main())
