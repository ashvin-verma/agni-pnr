"""Check a self-test pack without the game: run its functions in the interpreter (mcfn.py) on MCHPRS.

    python tools/mc/selftest_check.py --exe agni-pnr --pack PACK --manifest M.json \
        --version-json version.json --out REPORT_DIR [--quick]

What it runs (each on a fresh world, the player at an odd, negative, unaligned position):

 1. `agni:all` places every design (also with a view distance of 2 chunks and slow chunk loading);
    the blocks in the world equal each design's schematic.
 2. `agni:test_all` reports PASS for every design, in four timing models (the MCHPRS tick on even or
    odd game ticks; a command's change seen at once or one redstone tick late), with the player
    beside the builds and far away (only the force-loaded chunks tick), and with slow chunk loading.
    No command fails silently, the levers and the force-loading end as they began, no torch burns.
 3. Broken builds report FAIL: per design, the wire that feeds an output pad removed; a wrong
    expected bit; a period three times too short (clocked designs); a lever cut off from its wire
    (the harness line).
 4. `agni:test_stop` in the middle of a test and of a placement: levers and force-loading restored,
    the next test runs.
 5. A design that is not placed, a recorded position without a build, a second test while one runs,
    force-loading that was there before the test, a site recorded by hand.
 6. The same tests with the lever written as a player's click instead of a command's setblock.

`--quick` cuts the calculator to 24 vectors (the other designs run in full) and skips some models.
"""
import argparse
import copy
import json
import os
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import mcfn  # noqa: E402
import schem2pack as sp  # noqa: E402
import selftest  # noqa: E402

PLAYER = (-37.3, -59.0, 21.7)
FAR = (5000.5, -59.0, 5000.5)
BUSY = "agni: a test or a placement is running. /function agni:test_stop stops it."


class Check:
    def __init__(self, out):
        self.rows, self.failed = [], 0
        self.log = open(os.path.join(out, "check.log"), "w", encoding="utf-8")

    def row(self, name, ok, detail=""):
        self.rows.append((name, bool(ok), detail))
        self.failed += not ok
        line = f"{'ok  ' if ok else 'FAIL'} {name}{': ' + detail if detail else ''}"
        print(line, flush=True)
        self.log.write(line + "\n")
        self.log.flush()

    def note(self, text):
        self.log.write(text + "\n")
        self.log.flush()


def last_line(g, prefix):
    for _, line in reversed(g.chat):
        if line.startswith(prefix):
            return line
    return ""


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--exe", required=True)
    ap.add_argument("--pack", required=True, help="the pack selftest.py wrote for --manifest")
    ap.add_argument("--manifest", required=True)
    ap.add_argument("--version-json", required=True, help="for the variant packs the checks generate")
    ap.add_argument("--out", required=True)
    ap.add_argument("--quick", action="store_true")
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    ck = Check(a.out)
    man = json.load(open(a.manifest))
    rep = json.load(open(os.path.join(a.pack, "agni_selftest.json")))
    info, offsets = rep["designs"], rep["offsets"]
    names = [d["name"] for d in info]
    t_start = time.time()

    def variant(tag, edit):
        """A tests-only pack from an edited manifest, to lay over the placing pack."""
        m = copy.deepcopy(man)
        edit(m)
        mp = os.path.join(a.out, f"{tag}.manifest.json")
        json.dump(m, open(mp, "w"), indent=1)
        out = os.path.join(a.out, f"pack_{tag}")
        shutil.rmtree(out, ignore_errors=True)
        r = subprocess.run([sys.executable, os.path.join(HERE, "selftest.py"), out, "--version-json", a.version_json,
                            "--manifest", mp, "--tests-only"], capture_output=True, text=True)
        if r.returncode != 0:
            raise RuntimeError(f"selftest.py failed for {tag}: {r.stderr}")
        return out

    packs = [a.pack]
    if a.quick and "calc" in names:
        def cut(m):
            for e in m["designs"]:
                if e["name"] == "calc":
                    e["max_vectors"] = 24
        packs = [a.pack, variant("quick", cut)]
        info = json.load(open(os.path.join(packs[1], "agni_selftest.json")))["designs"]
    by = {d["name"]: d for d in info}
    limit = 4 * sum(d["game_ticks"] for d in info) + 20000

    # the world box: everything agni:all places from PLAYER, and some room
    pb = [int(v // 1) for v in PLAYER]
    lo = [pb[0] - 24, -64, pb[2] - 24]
    hi = [max(pb[0] + offsets[n][0] + by[n]["size"][0] for n in names) + 24,
          max(pb[1] + offsets[n][1] + by[n]["size"][1] for n in names) + 24,
          max(pb[2] + offsets[n][2] + by[n]["size"][2] for n in names) + 24]

    def new_game(extra_packs=(), **model):
        world = mcfn.World(a.exe)
        world.new(lo, hi)
        g = mcfn.Game(world, mcfn.Pack(packs + list(extra_packs)), **model)
        g.player.pos = PLAYER
        return g

    def site(g, name):
        s = g.storage.get("agni:site", {}).get(name)
        return (s["x"], s["y"], s["z"]) if s else None

    def place_all(g):
        g.player_run("function agni:all")
        if g.run_until_idle(20000) is None or not all(site(g, n) for n in names) or g.soft_fails:
            raise RuntimeError(f"agni:all did not place the designs: {g.soft_fails[:1]} {g.chat[-2:]}")

    def levers(g):
        out = {}
        for d in info:
            s = site(g, d["name"])
            if s is None:
                continue
            for n, p in d["levers"].items():
                out[(d["name"], n)] = g.world.get((s[0] + p[0], s[1] + p[1], s[2] + p[2]))[1].get("powered")
        return out

    def clean(g):
        """Nothing a real game would have done silently, nothing left scheduled or force-loaded."""
        bad = []
        if g.soft_fails:
            bad.append(f"{len(g.soft_fails)} silent failures, first: {g.soft_fails[0][1]}")
        if g.schedule:
            bad.append(f"{len(g.schedule)} functions still scheduled")
        if g.forced:
            bad.append(f"{len(g.forced)} chunks still force-loaded")
        if g.scores.get(("#busy", "agni")) != 0:
            bad.append("#busy is not 0")
        if g.max_sequence > mcfn.MAX_SEQUENCE // 8:
            bad.append(f"{g.max_sequence} commands in one chain")
        if g.world.burn()["burnouts"]:
            bad.append(f"{g.world.burn()['burnouts']} torch burnouts")
        return bad

    def run(g, cmd):
        """Type a command, run until nothing is scheduled: (chat lines, game ticks or None)."""
        n0, t0 = len(g.chat), g.gt
        g.player_run(cmd)
        n = g.run_until_idle(limit)
        return [line for _, line in g.chat[n0:]], (None if n is None else g.gt - t0)

    # ---- 1. placing: the world holds each design's schematic, block for block
    for label, model in (("", {}), (" with a view distance of 2 chunks and chunks that take 300 ticks to load",
                                    dict(view_distance=2, sim_distance=2, load_delay=300))):
        g = new_game(**model)
        lines, ticks = run(g, "function agni:all")
        placed = all(site(g, n) for n in names) and len(g.tiles) == len(g.pack.structures)
        ck.row("agni:all places every design" + label, placed and not clean(g) and lines[-1].startswith("agni: placed every design"),
               f"{len(g.tiles)} tiles in {ticks} game ticks" + "".join("; " + b for b in clean(g)))
        diffs = []
        for e in man["designs"]:
            n = e["name"]
            size, blocks, ents = sp.read_schem(e["schem"])
            s = site(g, n)
            w, h, l = size
            have = g.world.dump(s, (s[0] + w - 1, s[1] + h - 1, s[2] + l - 1))
            want = {}
            for i, b in enumerate(blocks):
                if b == "minecraft:air":
                    continue
                x, y, z = i % w, i // (w * l), (i // w) % l
                name, props = sp.split_state(b)
                st = name + ("[" + ",".join(f"{k}={v}" for k, v in sorted(props.items())) + "]" if props else "")
                if (x, y, z) in ents and "OutputSignal" in ents[(x, y, z)]:
                    st += f" {ents[(x, y, z)]['OutputSignal'][1]}"
                want[(s[0] + x, s[1] + y, s[2] + z)] = st
            diff = [p for p in set(have) | set(want) if have.get(p) != want.get(p)]
            if diff:
                diffs.append(f"{n}: {len(diff)} of {len(want)} blocks differ, e.g. {diff[0]}: world {have.get(diff[0])}, file {want.get(diff[0])}")
        ck.row("the placed blocks equal the schematics" + label, not diffs, "; ".join(diffs) or f"{len(names)} designs")
        if not label:
            before = levers(g)
        g.world.close()

    # ---- 2. good builds pass, in every timing model
    models = [dict(phase=p, cmd_lag=lag) for lag in (True, False) for p in (0, 1)]
    if a.quick:
        models = [dict(phase=0, cmd_lag=True), dict(phase=1, cmd_lag=False)]
    where = [("player beside the builds", PLAYER, {}), ("player far away", FAR, {}),
             ("player far away, chunks take 400 ticks to load", FAR, dict(load_delay=400))]
    summary = {}
    for model in models:
        for label, pos, extra in (where if model == models[0] else where[:2]):
            g = new_game(**model, **extra)
            place_all(g)
            g.player.pos = pos
            lines, ticks = run(g, "function agni:test_all")
            final = last_line(g, "agni test_all: PASS") or last_line(g, "agni test_all: FAIL")
            bad = clean(g)
            if levers(g) != before:
                bad.append("levers not restored")
            tag = f"test_all, MCHPRS tick on {'even' if model['phase'] == 0 else 'odd'} game ticks, command lag {'on' if model['cmd_lag'] else 'off'}, {label}"
            ck.row(tag, final == f"agni test_all: PASS {len(names)}/{len(names)} designs" and not bad and ticks is not None,
                   f"{final or 'no final line'}; {ticks} game ticks, most commands in one chain {g.max_sequence}, "
                   f"{g.lever_writes} lever writes, {g.world.burn()}" + "".join("; " + b for b in bad))
            ck.note("\n".join("    " + line for line in lines))
            summary[tag] = {"final": final, "ticks": ticks, "designs": {n: last_line(g, f"  {n}: ") for n in names}}
            g.world.close()

    # ---- 2b. single tests print PASS n/n; the lever written as a click gives the same
    for click in (False, True):
        g = new_game(click=click)
        place_all(g)
        ok, detail = True, []
        for d in info:
            lines, ticks = run(g, f"function agni:test_{d['name']}")
            got = last_line(g, f"agni test {d['name']}: PASS") or last_line(g, f"agni test {d['name']}: FAIL")
            ok &= got == f"agni test {d['name']}: PASS {d['vectors']}/{d['vectors']}"
            detail.append(f"{got[10:]} ({ticks} ticks)")
        bad = clean(g)
        ck.row("each agni:test_<design>" + (", the lever written as a click" if click else ""), ok and not bad, "; ".join(detail + bad))
        g.world.close()

    # ---- 3. broken builds fail
    wires = ("minecraft:redstone_wire", "minecraft:repeater", "minecraft:comparator", "minecraft:redstone_torch", "minecraft:redstone_wall_torch")
    g = new_game()
    place_all(g)
    for d in info:
        n = d["name"]
        s = site(g, n)
        tv = selftest.parse_tv(next(e["tv"] for e in man["designs"] if e["name"] == n))
        pads = {tuple(p) for p in d["pads"].values() if p}
        cut = None
        for j, out_name in enumerate(tv[1]):
            p = d["pads"].get(out_name)
            if not p or not any(v[1][j] == 1 for v in tv[3]):
                continue
            # what feeds this pad: a conductor beside it, a step up or down, that is no pad itself
            for dx, dy, dz in ((1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1), (1, 1, 0), (-1, 1, 0), (0, 1, 1), (0, 1, -1),
                               (1, -1, 0), (-1, -1, 0), (0, -1, 1), (0, -1, -1)):
                r = (p[0] + dx, p[1] + dy, p[2] + dz)
                q = (s[0] + r[0], s[1] + r[1], s[2] + r[2])
                if r not in pads and g.world.get(q)[0] in wires:
                    cut = (out_name, q)
                    break
            if cut:
                break
        if not cut:
            ck.row(f"broken {n}", False, "found no feeder of an output pad to cut")
            continue
        was = g.world.get(cut[1])[0]
        g.world.setblock(cut[1], "minecraft:air")  # an edit made on the spot, with its block updates
        lines, ticks = run(g, f"function agni:test_{n}")
        final = last_line(g, f"agni test {n}: FAIL") or last_line(g, f"agni test {n}: PASS")
        detail = [line for line in lines if "FAILED" in line or line.startswith("  ")][:4]
        ck.row(f"broken {n} (the {was.split(':')[1]} that feeds {cut[0]} removed) reports FAIL",
               final.startswith(f"agni test {n}: FAIL ") and any("FAILED" in line for line in lines) and not clean(g),
               final + " | " + " | ".join(detail) + "".join("; " + b for b in clean(g)))
    g.world.close()

    # a wrong expected bit: exactly that vector fails, and its bits are printed
    first = "adder4" if "adder4" in by else names[0]
    other = next(x for x in names if x != first)
    tvdir = os.path.join(a.out, "tv")
    os.makedirs(tvdir, exist_ok=True)

    def wrong_bit(m):
        for e in m["designs"]:
            if e["name"] == first:
                rows = open(e["tv"], encoding="utf-8").read().splitlines()
                vec = [i for i, line in enumerate(rows) if "|" in line and not line.strip().startswith("#")]
                left, right = rows[vec[1]].split("|")
                bits = right.split()
                bits[-1] = "1" if bits[-1] == "0" else "0"
                rows[vec[1]] = left + "| " + " ".join(bits)
                e["tv"] = os.path.join(tvdir, f"{first}_wrong.tv").replace("\\", "/")
                open(e["tv"], "w", encoding="utf-8").write("\n".join(rows) + "\n")
    g = new_game([variant("wrongbit", wrong_bit)])
    place_all(g)
    lines, ticks = run(g, f"function agni:test_{first}")
    nv = by[first]["vectors"]
    ck.row(f"{first} with one wrong expected bit in vector 2: that vector fails, with its bits",
           last_line(g, f"agni test {first}: FAIL") == f"agni test {first}: FAIL {nv - 1}/{nv} vectors passed"
           and any(line.startswith(f"agni test {first}: vector 2 of {nv} FAILED: 1 pad bits wrong") for line in lines)
           and sum(line.startswith("  expected: ") for line in lines) == 1 and sum(line.startswith("  actual:   ") for line in lines) == 1,
           " | ".join(lines[1:]))
    g.world.close()

    # a period far too short: the clocked designs must fail (the schedule matters)
    clocked = [d["name"] for d in info if d["clocked"]]
    if clocked:
        def short(m):
            for e in m["designs"]:
                if e["name"] in clocked:
                    e["period"] = max(6, e["raw"] // 3)
                    e["high"] = max(1, e["period"] // 2)
                    e["in_lead"] = min(e["in_lead"], e["period"] - 1)
                    e.pop("clk2out", None)
        g = new_game([variant("short", short)])
        place_all(g)
        for n in clocked:
            lines, ticks = run(g, f"function agni:test_{n}")
            final = last_line(g, f"agni test {n}: FAIL") or last_line(g, f"agni test {n}: PASS")
            ck.row(f"{n} at a third of its period reports FAIL", final.startswith(f"agni test {n}: FAIL"), final)
        g.world.close()

    # a lever cut off from its wire: the harness line
    g = new_game()
    place_all(g)
    d = by[first]
    s = site(g, first)
    lever_name, lp = next(iter(d["levers"].items()))
    wire = None
    for dx, dz in ((0, 1), (1, 0), (-1, 0), (0, -1)):
        q = (s[0] + lp[0] + dx, s[1] + lp[1], s[2] + lp[2] + dz)
        if g.world.get(q)[0] == "minecraft:redstone_wire":
            wire = q
            break
    g.world.setblock(wire, "minecraft:glass")
    lines, ticks = run(g, f"function agni:test_{first}")
    ck.row(f"{first} with the wire beside lever {lever_name} replaced by glass: FAIL with the harness line",
           last_line(g, f"agni test {first}: FAIL") != "" and any(line.startswith("  harness: ") for line in lines),
           " | ".join(line for line in lines if line.startswith("  harness") or "FAIL " in line))
    g.world.close()

    # ---- 4. test_stop
    longest = max((d for d in info if d["name"] != "calc"), key=lambda d: d["game_ticks"])
    n = longest["name"]
    g = new_game()
    place_all(g)
    s = site(g, n)
    for _, p in list(longest["levers"].items())[::2]:  # some levers on before the test
        g.world.use((s[0] + p[0], s[1] + p[1], s[2] + p[2]))  # a click
    g.run(400)
    start = levers(g)
    g.player.pos = FAR
    g.player_run(f"function agni:test_{n}")
    g.run(longest["game_ticks"] // 2)
    mid, forced_mid = levers(g), len(g.forced)
    lines, _ = run(g, "function agni:test_stop")
    ck.row(f"agni:test_stop in the middle of {n}", levers(g) == start and mid != start and forced_mid > 0 and not clean(g)
           and lines == [f"agni: stopped {n}; levers and force-loading are as they were"],
           f"{' | '.join(lines)}; levers restored {levers(g) == start}, {forced_mid} chunks were forced" + "".join("; " + b for b in clean(g)))
    lines, ticks = run(g, f"function agni:test_{n}")
    ck.row(f"{n} after the stop, with levers that were on before the test",
           last_line(g, f"agni test {n}:") == f"agni test {n}: PASS {longest['vectors']}/{longest['vectors']}" and levers(g) == start and not clean(g),
           last_line(g, f"agni test {n}:"))
    lines, _ = run(g, "function agni:test_stop")
    ck.row("agni:test_stop with nothing running", lines == ["agni: nothing is running"], " | ".join(lines))
    # in the middle of test_all
    g.player_run("function agni:test_all")
    g.run(by[names[0]]["game_ticks"] + by[names[1]]["game_ticks"] // 2 + 60)
    lines, _ = run(g, "function agni:test_stop")
    ck.row("agni:test_stop in the middle of agni:test_all", levers(g) == start and not clean(g) and len(lines) == 1 and lines[0].startswith("agni: stopped "),
           " | ".join(lines) + "".join("; " + b for b in clean(g)))
    g.world.close()
    # in the middle of a placement
    g = new_game(load_delay=300)
    g.player_run("function agni:all")
    g.run(350)
    lines, _ = run(g, "function agni:test_stop")
    placed = len(g.tiles)
    ck.row("agni:test_stop in the middle of agni:all", not clean(g) and 0 < placed < len(g.pack.structures) and lines[0].startswith("agni: stopped "),
           f"{' | '.join(lines)}; {placed} of {len(g.pack.structures)} tiles placed" + "".join("; " + b for b in clean(g)))
    lines, _ = run(g, "function agni:all")
    ck.row("agni:all after the stop", len(g.tiles) == len(g.pack.structures) and not clean(g), lines[-1])
    g.world.close()

    # ---- 5. the edges
    g = new_game()
    lines, _ = run(g, f"function agni:{first}")
    ck.row(f"agni:{first} places one design", site(g, first) == (pb[0] + 2, pb[1] + 1, pb[2] + 2) and not clean(g), f"{lines[-1][:40]}, site {site(g, first)}")
    lines, _ = run(g, f"function agni:test_{other}")
    ck.row(f"{other} not placed", len(lines) == 1 and "not placed in this world" in lines[0] and not clean(g), lines[0][:60])
    lines, _ = run(g, "function agni:test_all")
    final = last_line(g, "agni test_all:")
    ck.row("test_all with one design placed", final == f"agni test_all: PASS 1/{len(names)} designs, {len(names) - 1} not placed" and not clean(g), final)
    # a second test, or a placement, while one runs
    g.player_run(f"function agni:test_{first}")
    g.run(20)
    n0 = len(g.chat)
    g.player_run(f"function agni:test_{first}")
    g.player_run("function agni:test_all")
    g.player_run(f"function agni:{other}")
    g.player_run("function agni:all")
    busy = [line for _, line in g.chat[n0:]]
    g.run_until_idle(limit)
    ck.row("a second test or a placement while a test runs is refused", busy == [BUSY] * 4
           and last_line(g, f"agni test {first}: PASS") != "" and site(g, other) is None, last_line(g, f"agni test {first}:"))
    # force-loading that was there before stays
    s = site(g, first)
    size = by[first]["size"]
    g.player_run(f"forceload add {s[0]} {s[2]} {s[0] + size[0] - 1} {s[2] + size[2] - 1}")
    forced = set(g.forced)
    lines, _ = run(g, f"function agni:test_{first}")
    ck.row("force-loading from before the test stays", set(g.forced) == forced and len(forced) > 0 and "PASS" in lines[-1], f"{len(g.forced)} chunks")
    g.player_run(f"forceload remove {s[0]} {s[2]} {s[0] + size[0] - 1} {s[2] + size[2] - 1}")
    # the build gone from its recorded position
    for p in list(by[first]["levers"].values())[:2]:
        g.world.setblock((s[0] + p[0], s[1] + p[1], s[2] + p[2]), "minecraft:air")
    lines, _ = run(g, f"function agni:test_{first}")
    ck.row("a recorded position without the build", any(f"FAIL, no {first} at the recorded position: 2 of" in line for line in lines) and not clean(g),
           " | ".join(lines[1:])[:120])
    # a build that stands already: the site recorded by hand, from the console
    lines, _ = run(g, f"function agni:{other}")
    so = site(g, other)
    g.storage["agni:site"].pop(other)
    lines, _ = run(g, f"function agni:test_{other}")
    not_placed = "not placed in this world" in lines[0]
    g.server_run(f"execute positioned {so[0]} {so[1]} {so[2]} run function agni:site_{other}")
    lines, _ = run(g, f"function agni:test_{other}")
    ck.row(f"the site of {other} recorded by hand", not_placed and site(g, other) == so
           and lines[-1] == f"agni test {other}: PASS {by[other]['vectors']}/{by[other]['vectors']}" and not clean(g), lines[-1])
    g.world.close()

    for tag in ("quick", "wrongbit", "short"):  # the variant packs: megabytes of functions, made again in seconds
        shutil.rmtree(os.path.join(a.out, f"pack_{tag}"), ignore_errors=True)
    json.dump({"rows": [{"name": n, "ok": ok, "detail": d} for n, ok, d in ck.rows], "models": summary,
               "seconds": round(time.time() - t_start, 1)}, open(os.path.join(a.out, "check.json"), "w"), indent=1)
    print(f"{len(ck.rows) - ck.failed} of {len(ck.rows)} checks ok, {time.time() - t_start:.0f} s -> {a.out}/check.log")
    return 1 if ck.failed else 0


if __name__ == "__main__":
    sys.exit(main())
