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


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--exe", required=True)
    ap.add_argument("--base", required=True)
    ap.add_argument("--place", required=True, help="the base pack's command that places the build")
    ap.add_argument("--pack", required=True)
    ap.add_argument("--manifest", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--phase", type=int, default=0)
    ap.add_argument("--no-cmd-lag", action="store_true")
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
    _, blocks, ents = sp.read_schem(e["schem"])
    w, h, l = size
    have = world.dump(site, (site[0] + w - 1, site[1] + h - 1, site[2] + l - 1))
    want = 0
    diff = []
    for i, b in enumerate(blocks):
        if b == "minecraft:air":
            continue
        want += 1
        x, y, z = i % w, i // (w * l), (i // w) % l
        name, props = sp.split_state(b)
        st = name + ("[" + ",".join(f"{k}={v}" for k, v in sorted(props.items())) + "]" if props else "")
        if (x, y, z) in ents and "OutputSignal" in ents[(x, y, z)]:
            st += f" {ents[(x, y, z)]['OutputSignal'][1]}"
        if have.get((site[0] + x, site[1] + y, site[2] + z)) != st and len(diff) < 5:
            diff.append(((x, y, z), have.get((site[0] + x, site[1] + y, site[2] + z)), st))
    row(f"`{a.place}` places {n}; the blocks equal the schematic", not diff and want == len(have) and not g.soft_fails,
        f"{len(g.tiles)} tiles, {want} blocks, {ticks} game ticks, {time.time() - t0:.0f} s" + (f"; differ: {diff[:2]}" if diff else "")
        + (f"; {len(have)} in the world" if want != len(have) else "") + (f"; {g.soft_fails[:1]}" if g.soft_fails else ""))
    del blocks, have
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
    row("the test leaves the clock stopped and reset held",
        lev == {fr["run"]: "false", fr["reset"]: "false" if fr["release"] == 1 else "true"}, str(lev))

    # 3. an output pad cut off: a pad that is 0 in reset and 1 in the first value
    reset_bits, value_bits = fr["states"][0][2], fr["states"][1][2]
    cut = None
    for j, name in enumerate(d["outs"]):
        if reset_bits[j] == 0 and value_bits[j] == 1 and d["pads"].get(name):
            p = d["pads"][name]
            for dx, dy, dz in ((1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (1, 1, 0), (-1, 1, 0), (0, 1, 1), (0, 1, -1),
                               (1, -1, 0), (-1, -1, 0), (0, -1, 1), (0, -1, -1)):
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
    row(f"with the feeder of {cut[0]} removed", verdict(lines).startswith(f"agni test {n}: FAIL") and len(bad) == 1 and "pads differ" in bad[0]
        and any(x.startswith("  actual:   ") for x in lines),
        f"{verdict(lines)} | {bad[0] if bad else ''}; {ticks} game ticks, {time.time() - t1:.0f} s")
    world.setblock(cut[1], cut[2])

    # 4. the clock a tick short: one ring repeater with a shorter delay
    run_pos = d["levers"][e["free_run"]["run"]]
    rep = None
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
    row(f"with one clock-ring repeater at delay {props['delay']} instead of {rep[2]['delay']}",
        verdict(lines).startswith(f"agni test {n}: FAIL") and "reads off a clock" in clock,
        f"{verdict(lines)} | {clock}; {ticks} game ticks, {time.time() - t1:.0f} s")
    world.put(rep[0], rep[1])
    g.run(4 * d["period"])  # the ring settles on its own period again

    # the build repaired: PASS again (the test stops the clock and waits out the ring first)
    lines, ticks = run(f"function agni:test_{n}")
    row("repaired, the test passes again", verdict(lines) == f"agni test {n}: PASS {d['vectors']}/{d['vectors']}" and not g.soft_fails, verdict(lines))
    world.close()
    failed = sum(not ok for _, ok, _ in rows)
    json.dump({"rows": [{"name": r[0], "ok": r[1], "detail": r[2]} for r in rows], "seconds": round(time.time() - t0, 1)},
              open(os.path.join(a.out, "check_free.json"), "w"), indent=1)
    print(f"{len(rows) - failed} of {len(rows)} checks ok, {time.time() - t0:.0f} s -> {a.out}/check_free.log")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
