"""Check the self-test of a design on its own clock (a `free_run` entry) without the game.

    python tools/mc/selftest_check_free.py --exe agni-pnr --base PACK_THAT_PLACES --place "function agni:cpu" \
        --pack TESTS_ONLY_PACK --manifest M.json --out REPORT_DIR

The base pack is the pack the build was placed from in the world (its own placing function runs
here too); the tests-only pack of selftest.py lies over it. Checked, in the interpreter (mcfn.py) on
MCHPRS, every redstone tick on the interpreted engine:

 1. the placed blocks equal the schematic of the manifest;
 2. `agni:test_<design>` reports PASS with the player far away, and the clock line says every cycle
    had the period and the high time of the sidecar;
 3. with the wire that feeds one output pad removed it reports FAIL and names the value;
 4. with one repeater of the clock ring a tick shorter it reports FAIL on the clock.
"""
import argparse
import json
import os
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import mcfn  # noqa: E402
import schem2pack as sp  # noqa: E402


def schem_ids(path):
    """(size, palette index of every cell as uint16, {index: state}, block entities) of a Sponge
    schematic: schem2pack.read_schem without its list of one string per cell."""
    import gzip
    os.environ.setdefault("OPENBLAS_NUM_THREADS", "1")   # its thread buffers are half a GB of commit
    import numpy as np
    raw = open(path, "rb").read()
    root = sp.read_nbt(gzip.decompress(raw) if raw[:2] == b"\x1f\x8b" else raw)
    if "Schematic" in root and root["Schematic"][0] == sp.COMPOUND and len(root) == 1:
        root = root["Schematic"][1]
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
    del cont
    assert len(ids) == w * h * l, f"{path}: {len(ids)} blocks for {w}x{h}x{l}"
    ents = {}
    for be in root.get("BlockEntities", (sp.LIST, []))[1]:
        nbt = {k: v for k, v in be.items() if k not in ("Pos", "Id")}
        ents[tuple(be["Pos"][1])] = nbt
    return (w, h, l), ids, pal, ents


def compare(world, site, schem):
    """The world against a schematic whose minimum corner stands at `site`, block for block and
    level by level (a build of 28 million cells stays a light job): (blocks in the schematic,
    blocks in the world's box, the first 50 differences, how many differ)."""
    (w, h, l), ids, pal, ents = schem_ids(schem)
    norm = {}
    for i, b in pal.items():
        name, props = sp.split_state(b)
        norm[i] = name + ("[" + ",".join(f"{k}={v}" for k, v in sorted(props.items())) + "]" if props else "")
    air = [i for i, b in pal.items() if b == "minecraft:air"]
    want = seen = n_diff = 0
    diff = []
    for y in range(h):
        level = ids[y * l * w:(y + 1) * l * w]
        want += len(level) - sum(int((level == i).sum()) for i in air)
        have = world.dump((site[0], site[1] + y, site[2]), (site[0] + w - 1, site[1] + y, site[2] + l - 1))
        seen += len(have)
        for (x, _, z), got in have.items():
            x, z = x - site[0], z - site[2]
            st = norm[int(level[z * w + x])]
            if (x, y, z) in ents and "OutputSignal" in ents[(x, y, z)]:
                st += f" {ents[(x, y, z)]['OutputSignal'][1]}"
            if got != st:
                n_diff += 1
                if len(diff) < 50:
                    diff.append(((x, y, z), got, st))
        if len(have) != len(level) - sum(int((level == i).sum()) for i in air):
            # a block of the schematic that is air in the world
            for i in (level != air[0]).nonzero()[0].tolist() if air else range(len(level)):
                x, z = i % w, i // w
                if (site[0] + x, site[1] + y, site[2] + z) not in have:
                    n_diff += 1
                    if len(diff) < 50:
                        diff.append(((x, y, z), "minecraft:air", norm[int(level[i])]))
    return want, seen, diff, n_diff


class Memory:
    """Peak working set and commit of this process and of world-serve, polled; past `limit` GB in
    all, world-serve (our own child) is stopped: the check then belongs in the job queue."""

    def __init__(self, child, limit):
        import ctypes
        import ctypes.wintypes as wt
        import threading

        class PMC(ctypes.Structure):
            _fields_ = [("cb", wt.DWORD), ("faults", wt.DWORD)] + [(k, ctypes.c_size_t) for k in (
                "peak_ws", "ws", "qpp", "qp", "qpnp", "qnp", "commit", "peak_commit")]

        self.PMC, self.ct, self.child, self.limit, self.over = PMC, ctypes, child, limit, False
        self.k32 = ctypes.windll.kernel32
        self.k32.K32GetProcessMemoryInfo.argtypes = [wt.HANDLE, ctypes.POINTER(PMC), wt.DWORD]
        self.k32.GetCurrentProcess.restype = wt.HANDLE
        self.peak = [0.0, 0.0]
        if limit:
            threading.Thread(target=self.watch, daemon=True).start()

    def one(self, handle):
        c = self.PMC()
        c.cb = self.ct.sizeof(c)
        if not self.k32.K32GetProcessMemoryInfo(handle, self.ct.byref(c), c.cb):
            return 0.0
        return max(c.peak_ws, c.peak_commit) / 2 ** 30

    def read(self):
        me = self.one(self.k32.GetCurrentProcess())
        if self.child.poll() is None:
            self.peak[1] = max(self.peak[1], self.one(int(self.child._handle)))
        self.peak[0] = max(self.peak[0], me)
        return self.peak

    def watch(self):
        while self.child.poll() is None:
            if sum(self.read()) > self.limit:
                self.over = True
                self.child.kill()
                return
            time.sleep(1.0)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--mem-limit", type=float, default=0, metavar="GB",
                    help="stop when this process and world-serve together pass GB (peak working set or commit)")
    ap.add_argument("--exe", required=True)
    ap.add_argument("--base", required=True)
    ap.add_argument("--place", required=True, help="the base pack's command that places the build")
    ap.add_argument("--pack", required=True)
    ap.add_argument("--manifest", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--phase", type=int, default=0)
    ap.add_argument("--no-cmd-lag", action="store_true")
    ap.add_argument("--models", action="store_true", help="the good build in all four timing models, on the one placed world")
    ap.add_argument("--no-compare", action="store_true", help="skip the block-for-block comparison with the schematic (a large build)")
    ap.add_argument("--running", type=int, default=0, metavar="N",
                    help="also start the test N times with the clock running and reset released, at N phases of the period")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    log = open(os.path.join(a.out, "check_free.log"), "w", encoding="utf-8")
    rows = []

    def row(name, ok, detail=""):
        rows.append((name, bool(ok), detail))
        line = f"{'ok  ' if ok else 'FAIL'} {name}{': ' + detail if detail else ''}"
        print(line, flush=True)
        log.write(line + "\n")
        log.flush()

    man = json.load(open(a.manifest))
    e = man["designs"][0]
    n = e["name"]
    d = json.load(open(os.path.join(a.pack, "agni_selftest.json")))["designs"][0]
    size = d["size"]
    t0 = time.time()
    # a fixed place from the manifest, or where the pack's own placing puts it from the player
    player = (0.5, -59.0, 0.5)
    site = (2, -58, 2)
    if n in man.get("sites", {}):
        site = tuple(man["sites"][n])
        player = (site[0] + 4.5, site[1] + 0.0, site[2] + 4.5)

    world = mcfn.World(a.exe)
    memory = Memory(world.p, a.mem_limit) if os.name == "nt" else None
    world.new((site[0] - 16, -64, site[2] - 16), (site[0] + size[0] + 16, site[1] + size[1] + 12, site[2] + size[2] + 16))
    g = mcfn.Game(world, mcfn.Pack([a.base, a.pack]), phase=a.phase, cmd_lag=not a.no_cmd_lag)
    g.player.pos = player

    def run(cmd, limit=400000):
        n0, g0 = len(g.chat), g.gt
        g.player_run(cmd)
        left = g.run_until_idle(limit)
        lines = [line for _, line in g.chat[n0:]]
        log.write(f"> {cmd}\n" + "".join(f"    [{t}] {line}\n" for t, line in g.chat[n0:]))
        log.flush()
        return lines, (None if left is None else g.gt - g0)

    # 1. the base pack's own placing, then block for block against the schematic
    lines, ticks = run(a.place)
    w, h, l = size
    want = seen = 0
    diff = []
    if not a.no_compare:
        want, seen, diff, n_diff = compare(world, site, e["schem"])
    row(f"`{a.place}` places {n}" + ("" if a.no_compare else "; the blocks equal the schematic"),
        not diff and want == seen and not g.soft_fails and len(g.tiles) == len(g.pack.structures),
        f"{len(g.tiles)} tiles, {want} blocks compared, {len(g.forced)} chunks left force-loaded, {ticks} game ticks, longest chain {g.max_sequence}, "
        f"{time.time() - t0:.0f} s" + (f"; {n_diff} differ: {diff[:2]}" if diff else "")
        + (f"; {seen} in the world" if want != seen else "") + (f"; {g.soft_fails[:1]}" if g.soft_fails else ""))
    forced0 = set(g.forced)

    def verdict(lines):
        return next((x for x in reversed(lines) if x.startswith(f"agni test {n}: PASS") or x.startswith(f"agni test {n}: FAIL")), "no verdict")

    def at(p):
        return (site[0] + p[0], site[1] + p[1], site[2] + p[2])

    # 2. the good build, the player far away
    g.player.pos = (9000.5, 80.0, 9000.5)
    t1, r1 = time.time(), world.rt
    lines, ticks = run(f"function agni:test_{n}")
    clock = next((x for x in lines if "clock:" in x), "")
    row(f"agni:test_{n} on the good build", verdict(lines) == f"agni test {n}: PASS {d['vectors']}/{d['vectors']}" and "exact in each of" in clock
        and not g.soft_fails and set(g.forced) == forced0 and g.scores.get(("#busy", "agni")) == 0,
        f"{verdict(lines)}; {clock[len('agni test ' + n + ': '):]}; {ticks} game ticks, {world.rt - r1} rt in {time.time() - t1:.0f} s, burn {world.burn()}"
        + (f"; {g.soft_fails[:1]}" if g.soft_fails else ""))
    lev = {k: world.get(at(p))[1].get("powered") for k, p in d["levers"].items()}
    fr = d["free"]

    # the build's id: the build pack wrote the id of the schematic it placed into the world (score
    # #id_<design>); the test pack carries the id of the schematic its vectors belong to
    bid, idk = d.get("build_id"), (f"#id_{n}", "agni")
    rec = g.scores.get(idk)
    if bid is not None:
        gray = any("no record of which build" in x for x in lines)
        row("the placing recorded the build's id and the test knows it" if rec else "the placing recorded no build id: the test says so and goes on",
            (rec == bid and not gray) if rec else gray, f"the world has {rec}, the test is for {bid}")
        g.scores[idk] = bid - 1 if bid > 1 else bid + 1
        bl, bt = run(f"function agni:test_{n}")
        row("with another build's id in the world the test refuses", any("is not the one this test was made for" in x for x in bl) and bt is not None and bt <= 2
            and set(g.forced) == forced0 and g.scores.get(("#busy", "agni")) == 0
            and lev == {k: world.get(at(p))[1].get("powered") for k, p in d["levers"].items()}, " | ".join(bl)[:230])
        if rec is None:
            del g.scores[idk]
        else:
            g.scores[idk] = rec
        # agni:site_<design> for a place whose chunk is not loaded records nothing and says so;
        # at the build's corner it records the corner, and the build there has no known id
        was = json.dumps(g.storage.get("agni:site", {}).get(n))
        n_soft = len(g.soft_fails)
        sl, _ = run(f"execute positioned -7000 64 -7000 run function agni:site_{n}")
        del g.soft_fails[n_soft:]
        kept = json.dumps(g.storage.get("agni:site", {}).get(n)) == was and g.scores.get(idk) == rec
        far = g.player.pos
        g.player.pos = player
        sl2, _ = run("execute positioned %d %d %d run function agni:site_%s" % (site + (n,)))
        g.player.pos = far
        now = g.storage.get("agni:site", {}).get(n)
        row(f"agni:site_{n}: a place that is not loaded is not recorded; the build's corner is",
            any("could not be recorded" in x for x in sl) and kept and any("is at the position recorded" in x for x in sl2)
            and now == {"x": site[0], "y": site[1], "z": site[2]} and g.scores.get(idk) == 0 and not g.soft_fails,
            f"{' | '.join(sl)[:120]} || {' | '.join(sl2)}; site {now}, id {g.scores.get(idk)}")
        # the id stays 0 (unknown) until the last run of this check, which must say so and pass
    if a.models:
        for phase, lag in ((1 - a.phase, not a.no_cmd_lag), (a.phase, a.no_cmd_lag), (1 - a.phase, a.no_cmd_lag)):
            g.phase, g.cmd_lag = phase, lag
            lines, ticks = run(f"function agni:test_{n}")
            first = next((x for x in lines if "first rise" in x), "")
            row(f"agni:test_{n}, MCHPRS tick on {'even' if phase == 0 else 'odd'} game ticks, command lag {'on' if lag else 'off'}",
                verdict(lines) == f"agni test {n}: PASS {d['vectors']}/{d['vectors']}" and not g.soft_fails,
                f"{verdict(lines)}; {first[len('agni test ' + n + ': '):]}; {ticks} game ticks")
        g.phase, g.cmd_lag = a.phase, not a.no_cmd_lag
    row("the test leaves the clock stopped and reset held",
        lev == {fr["run"]: "false", fr["reset"]: "false" if fr["release"] == 1 else "true"}, str(lev))

    # 2b. the design running when the test starts (as a player leaves it): the run lever on, reset
    # released, and the test typed at N different moments of the clock's period
    if a.running:
        firsts, bad = [], []
        for i in range(a.running):
            for k in (fr["run"], fr["reset"]):
                want = "true" if k == fr["run"] or fr["release"] == 1 else "false"
                if world.get(at(d["levers"][k]))[1]["powered"] != want:
                    world.use(at(d["levers"][k]))
            g.run(6 * d["period"] + (i * 2 * d["period"]) // a.running + i % 2)
            lines, ticks = run(f"function agni:test_{n}")
            first = next((x for x in lines if "first rise" in x), "")
            firsts.append(first[first.find("first rise") + 11:].split(" ")[0])
            if verdict(lines) != f"agni test {n}: PASS {d['vectors']}/{d['vectors']}" or g.soft_fails:
                bad.append((i, verdict(lines)))
        row(f"the test started with the clock running and reset released, at {a.running} moments of the period", not bad,
            f"{a.running - len(bad)} of {a.running} PASS; first rise after the lever, game ticks: {sorted(set(firsts))}" + (f"; {bad[:3]}" if bad else ""))

    def negatives(tag):
        # 3. an output pad cut off: a pad that is 0 in reset and 1 in the first value
        reset_bits, value_bits = fr["states"][0][2], fr["states"][1][2]
        pad_cells = {tuple(q) for q in d["pads"].values() if q}
        cut = None
        for j, name in enumerate(d["outs"]):
            if reset_bits[j] == 0 and value_bits[j] == 1 and d["pads"].get(name):
                p = d["pads"][name]
                for dx, dy, dz in ((1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (1, 1, 0), (-1, 1, 0), (0, 1, 1), (0, 1, -1),
                                   (1, -1, 0), (-1, -1, 0), (0, -1, 1), (0, -1, -1)):
                    if (p[0] + dx, p[1] + dy, p[2] + dz) in pad_cells:
                        continue  # the pads of one lamp segment touch: a pad is not a feeder
                    q = at((p[0] + dx, p[1] + dy, p[2] + dz))
                    if world.get(q)[0] in ("minecraft:redstone_wire", "minecraft:repeater"):
                        cut = (name, q, world.req("get %d %d %d" % q))
                        break
            if cut:
                break
        world.setblock(cut[1], "minecraft:air")
        t1 = time.time()
        lines, ticks = run(f"function agni:test_{n}")
        bad = [x for x in lines if "the outputs should be" in x]
        row(f"with the feeder of {cut[0]} removed{tag}", verdict(lines).startswith(f"agni test {n}: FAIL") and len(bad) == 1 and "pads differ" in bad[0]
            and any(x.startswith("  actual:   ") for x in lines),
            f"{verdict(lines)} | {bad[0] if bad else ''}; {ticks} game ticks, {time.time() - t1:.0f} s")
        world.setblock(cut[1], cut[2])

        # 4. the clock a tick short: one ring repeater with a shorter delay
        run_pos = d["levers"][e["free_run"]["run"]]
        rep = None
        ck = json.load(open(os.path.splitext(e["schem"])[0] + ".ports.json")).get("clock", {})
        if "lockout" in ck:
            # the latch generator (clockgen.build): the ring's out row starts beside X, the dust
            # out_column + 1 cells before the pad, and runs across the out column's direction
            k, pad = ck["out_column"], ck["pad"]
            for i in range(1, 40):
                q = at((pad[0] + i, pad[1], pad[2] - k - 1) if ck["side"] == "north" else (pad[0] - k - 1, pad[1], pad[2] + i))
                name, props = world.get(q)
                if name != "minecraft:repeater":
                    break
                if int(props["delay"]) > 1 and rep is None:
                    rep = (q, world.req("get %d %d %d" % q), props)
        else:
            for dx in range(-3, 4):
                for dz in range(-3, 4):
                    q = at((run_pos[0] + dx, run_pos[1], run_pos[2] + dz))
                    name, props = world.get(q)
                    if name == "minecraft:repeater" and int(props["delay"]) > 1 and rep is None:
                        rep = (q, world.req("get %d %d %d" % q), props)
        props = dict(rep[2], delay=str(int(rep[2]["delay"]) - 1))
        world.put(rep[0], "minecraft:repeater[" + ",".join(f"{k}={v}" for k, v in sorted(props.items())) + "]")
        t1 = time.time()
        lines, ticks = run(f"function agni:test_{n}")
        clock = next((x for x in lines if "clock:" in x), "")
        row(f"with one clock-ring repeater at delay {props['delay']} instead of {rep[2]['delay']}{tag}",
            verdict(lines).startswith(f"agni test {n}: FAIL") and "reads off a clock" in clock,
            f"{verdict(lines)} | {clock}; {ticks} game ticks, {time.time() - t1:.0f} s")
        world.put(rep[0], rep[1])
        g.run(4 * d["period"])  # the ring settles on its own period again

    negatives("")
    if a.models:
        for phase, lag in ((1 - a.phase, not a.no_cmd_lag), (a.phase, a.no_cmd_lag), (1 - a.phase, a.no_cmd_lag)):
            g.phase, g.cmd_lag = phase, lag
            negatives(f", MCHPRS tick on {'even' if phase == 0 else 'odd'} game ticks, command lag {'on' if lag else 'off'}")
        g.phase, g.cmd_lag = a.phase, not a.no_cmd_lag

    # a lamp that does not show its pad. Taken from a pad that is dark in every state of the test.
    lamp = next(((k, at(p)) for k, p in d["lamps"].items() if all(st[2][d["outs"].index(k)] == 0 for st in fr["states"])), None)
    if lamp:
        pad = at(d["pads"][lamp[0]])

        def consistent():
            return "minecraft:redstone_lamp[lit=%s]" % ("false" if world.get(pad)[1]["power"] == "0" else "true")

        # (a) no lamp at all (a stone still carries the pad's wire): the test does not start
        world.setblock(lamp[1], "minecraft:stone")
        lines, ticks = run(f"function agni:test_{n}")
        row(f"with a stone in place of the lamp of {lamp[0]}", verdict(lines).startswith(f"agni test {n}: FAIL, no {n}") and "1 of" in verdict(lines)
            and set(g.forced) == forced0 and g.scores.get(("#busy", "agni")) == 0, verdict(lines))
        world.put(lamp[1], consistent())
        # (b) lit under a dark pad, placed with no update. The pad is dark now only if the last run
        # ended before the counter reached it; the row fails loudly otherwise.
        dark = world.get(pad)[1]["power"] == "0"
        world.put(lamp[1], "minecraft:redstone_lamp[lit=true]")
        lines, ticks = run(f"function agni:test_{n}")
        lamps = next((x for x in lines if "lamps:" in x), "")
        row(f"with the lamp of {lamp[0]} lit under a dark pad", dark and verdict(lines).startswith(f"agni test {n}: FAIL") and "did not show its pad" in lamps,
            f"{verdict(lines)} | {lamps}")
        world.put(lamp[1], consistent())

    # agni:test_stop in the middle of a run: the clock paused, reset held; force-loading that the
    # test added stays until a latch generator is at rest, and no test starts until then
    g.player_run(f"function agni:test_{n}")
    g.run(2 * fr["rest_wait"] + 2 * fr["seek_max"] + 5 * d["period"] + 7)
    mid = {k: world.get(at(p))[1].get("powered") for k, p in d["levers"].items()}
    forced_mid = set(g.forced)
    n0 = len(g.chat)
    g.player_run("function agni:test_stop")
    stop_lines = [line for _, line in g.chat[n0:]]
    lev = {k: world.get(at(p))[1].get("powered") for k, p in d["levers"].items()}
    resting = g.scores.get(("#busy", "agni")) == 1
    n0 = len(g.chat)
    g.player_run(f"function agni:test_{n}")
    refused = [line for _, line in g.chat[n0:]]
    kept = set(g.forced) == forced_mid
    left = g.run_until_idle(100000)
    want_rest = fr.get("first_rise") is not None and forced_mid != forced0
    row("agni:test_stop in the middle of a run" + (": the force-loading the test added stays until the clock is at rest" if want_rest else ""),
        mid[fr["run"]] == "true" and lev == {fr["run"]: "false", fr["reset"]: "false" if fr["release"] == 1 else "true"}
        and resting == want_rest and (not want_rest or (kept and any("is running" in x for x in refused)))
        and left is not None and set(g.forced) == forced0 and g.scores.get(("#busy", "agni")) == 0 and not g.soft_fails,
        f"levers {mid} -> {lev}; forced chunks {len(forced0)} before, {len(forced_mid)} in the test, {len(g.forced)} after; "
        + " | ".join(stop_lines + ([] if not want_rest else refused[:1] + [line for _, line in g.chat[n0 + len(refused):]])))
    if not want_rest:
        # the refused start above did start: stop it again
        g.player_run("function agni:test_stop")
        g.run_until_idle(100000)

    # the build repaired: PASS again (the test pauses the clock and waits for the ring to rest first)
    lines, ticks = run(f"function agni:test_{n}")
    first = next((x for x in lines if "first rise" in x), "")
    gray = any("no record of which build" in x for x in lines)
    row("repaired, the test passes again" + ("; it says that the world has no build id" if bid is not None else ""),
        verdict(lines) == f"agni test {n}: PASS {d['vectors']}/{d['vectors']}" and not g.soft_fails and (bid is None or gray),
        f"{verdict(lines)}; {first[len('agni test ' + n + ': '):]}")
    peak = memory.read() if memory else None
    failed = sum(not ok for _, ok, _ in rows)
    json.dump({"rows": [{"name": r[0], "ok": r[1], "detail": r[2]} for r in rows], "seconds": round(time.time() - t0, 1)},
              open(os.path.join(a.out, "check_free.json"), "w"), indent=1)
    world.close()
    tail = f"{len(rows) - failed} of {len(rows)} checks ok, {time.time() - t0:.0f} s" + (f", peak memory {peak[0]:.2f} GB python + {peak[1]:.2f} GB world-serve" if peak else "")
    log.write(tail + "\n")
    print(f"{tail} -> {a.out}/check_free.log")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
