"""Run a loader pack (tools/mc/loader.py) in MCHPRS: `agni:NAME` from an empty world to its closing
message, the world against the schematic, slow chunks, and the failure paths.

    python tools/mc/loader_check.py --exe agni-pnr --pack PACK --schem X.schem --corner X Y Z --name cpu
        --out DIR [--design pico_disp] [--extra "X Y Z BLOCK"]... [--tests TESTS_PACK]

Checks, each from an empty world unless it says otherwise:
  1. `agni:NAME` typed by a player far away: the closing message, no command that fails silently,
     the world equal to the schematic block for block (plus the --extra blocks), nothing lost for
     want of a support. The interpreter removes a block whose support is air when its tile is
     placed, as the game does (mcfn.support_of); with --supports-off it places tiles as they stand.
  2. the same with every chunk taking 35 s to load, and with chunks that load one after another.
  3. chunks that are not loaded when the wait gives up: no closing message but the one that says
     tiles are missing; `agni:NAME_build_0` again once they are loaded: the closing message, the
     world equal to the schematic.
  4. --tests PACK: `agni:test_<design>` of that pack after check 1 prints PASS.
  5. a pack with `NAME_seam` (loader.py since the seam pass): the build's id and place are recorded
     (score #id_<design>, storage agni:site); a seam block taken away comes back with
     `agni:NAME_finish`; a tile's block taken away gives the red line and no closing message.
The world is compared twice: at the closing message and --settle game ticks later (a block set
late, as a torch the final pass puts back, leaves its neighbours a few ticks behind). --no-drops
asks for a placing in which no block is ever without its support and the world is equal at the
closing message. The process stops itself past --mem-limit GB (python + world-serve).
"""
import argparse
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import mcfn  # noqa: E402
import schem2pack as sp  # noqa: E402
import selftest_check_free as scf  # noqa: E402


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--exe", required=True)
    ap.add_argument("--pack", required=True)
    ap.add_argument("--schem", required=True)
    ap.add_argument("--corner", type=int, nargs=3, required=True)
    ap.add_argument("--name", default="cpu")
    ap.add_argument("--design", help="default: the schematic's file name")
    ap.add_argument("--out", required=True)
    ap.add_argument("--extra", action="append", default=[], metavar="'X Y Z BLOCK'", help="a block the pack sets beside the build")
    ap.add_argument("--tests", help="a tests-only pack for the build: its test must pass on the placed world")
    ap.add_argument("--supports-off", action="store_true", help="place tiles as they stand (no support model)")
    ap.add_argument("--settle", type=int, default=600, help="game ticks between the last command and the comparison")
    ap.add_argument("--no-drops", action="store_true",
                    help="also require that no block lost its support at any moment and that the world is equal at the closing message")
    ap.add_argument("--only", type=int, action="append", help="run only these checks (1..5)")
    ap.add_argument("--mem-limit", type=float, default=0.6)
    a = ap.parse_args()
    os.makedirs(a.out, exist_ok=True)
    log = open(os.path.join(a.out, "loader_check.log"), "w", encoding="utf-8")
    design = a.design or os.path.splitext(os.path.basename(a.schem))[0].lower()
    site = tuple(a.corner)
    size = scf.schem_ids(a.schem)[0]
    rows = []
    t00 = time.time()
    packs = [a.pack] + ([a.tests] if a.tests else [])
    only = set(a.only or (1, 2, 3, 4, 5))

    def row(name, ok, detail=""):
        rows.append((name, bool(ok), detail))
        line = f"{'ok  ' if ok else 'FAIL'} {name}{': ' + detail if detail else ''}"
        print(line, flush=True)
        log.write(line + "\n")
        log.flush()

    world = mcfn.World(a.exe)
    memory = scf.Memory(world.p, a.mem_limit) if os.name == "nt" else None
    lo = (min(site[0] - 16, 0), -64, min(site[2] - 16, 0))
    hi = (site[0] + size[0] + 16, site[1] + size[1] + 12, site[2] + size[2] + 16)

    def fresh(**kw):
        world.new(lo, hi)
        g = mcfn.Game(world, mcfn.Pack(packs), supports=not a.supports_off, **kw)
        g.player.pos = (5000.5, 80.0, 5000.5)
        return g

    def run(g, cmd, limit=400000):
        n0, g0 = len(g.chat), g.gt
        g.player_run(cmd)
        left = g.run_until_idle(limit)
        lines = [line for _, line in g.chat[n0:]]
        log.write(f"> {cmd}\n" + "".join(f"    [{t}] {line}\n" for t, line in g.chat[n0:]))
        log.flush()
        return lines, (None if left is None else g.gt - g0)

    def placed(lines):
        return any(f"{design} placed" in x for x in lines)

    def state(g, t0):
        n_now = scf.compare(world, site, a.schem)[3]
        want, seen, diff, n_diff = None, None, [], 0
        if n_now or not a.no_drops:
            g.run(a.settle)  # what the last commands changed has run out
        want, seen, diff, n_diff = scf.compare(world, site, a.schem)
        kinds = {}
        for _, got, st in diff:
            k = f"{got.split('[')[0].replace('minecraft:', '')} for {st.split('[')[0].replace('minecraft:', '')}"
            kinds[k] = kinds.get(k, 0) + 1
        extras = []
        for e in a.extra:
            x, y, z, block = e.split()
            got = world.req("get %s %s %s" % (x, y, z))
            if got.split("[")[0] != block.split("[")[0]:
                extras.append(f"{block} at {x} {y} {z} is {got}")
        ok = not n_diff and want == seen and not extras and not (a.no_drops and (n_now or g.dropped))
        text = (f"{len(g.tiles)} tiles, {want} blocks in the schematic, {n_now} differ at the closing message"
                + (f" and {n_diff} {a.settle} game ticks later" if n_now or not a.no_drops else "") + f", {len(g.dropped)} lost for want of a support, "
                f"{len(g.forced)} chunks force-loaded, {len(g.soft_fails)} commands failed silently, longest chain {g.max_sequence}, {time.time() - t0:.0f} s"
                + (f"; of the first {len(diff)}: {kinds}; first: {diff[0]}" if diff else "") + (f"; {extras}" if extras else "")
                + (f"; first lost: {g.dropped[0][2]} at {g.dropped[0][1]}" if g.dropped else "")
                + (f"; first silent failure: {g.soft_fails[0][1]}" if g.soft_fails else ""))
        return ok, text

    # 1. the plain case
    if 1 in only:
        t0 = time.time()
        g = fresh()
        lines, ticks = run(g, f"function agni:{a.name}")
        ok, text = state(g, t0)
        last = lines[-1] if lines else ""
        row(f"agni:{a.name} from an empty world: the closing message, the world equal to the schematic",
            ok and placed(lines) and ticks is not None and not g.soft_fails,
            f"{ticks} game ticks; {text} | {last[:90]}")
        fn = os.path.join(a.pack, "data", "agni", "function")
        if 5 in only and os.path.isfile(os.path.join(fn, f"{a.name}_seam.mcfunction")):
            sid = sp.schem_id(a.schem)
            rec, where = g.scores.get((f"#id_{design}", "agni")), g.storage.get("agni:site", {}).get(design)
            row("the build's id and place are recorded for the self-test", rec == sid and where == {"x": site[0], "y": site[1], "z": site[2]},
                f"score #id_{design} = {rec} (the schematic's: {sid}), storage agni:site {design} = {where}")
            # a seam block gone: the final pass puts it back
            seam, _ = sp.seam_blocks(a.schem)
            p0, st0 = seam[0][0], seam[0][1]
            q = (site[0] + p0[0], site[1] + p0[1], site[2] + p0[2])
            world.setblock(q, "minecraft:air")
            g.run(40)
            lines, ticks = run(g, f"function agni:{a.name}_finish")
            g.run(a.settle)
            back = world.req("get %d %d %d" % q)
            n_diff = scf.compare(world, site, a.schem)[3]
            row(f"a block on a tile seam taken away, then agni:{a.name}_finish", placed(lines) and back.split("[")[0] == st0.split("[")[0] and not n_diff,
                f"{st0} at {q} is {back}; {n_diff} blocks differ from the schematic {a.settle} game ticks later")
            # a tile's block gone: no closing message
            m = None
            for ln in open(os.path.join(fn, f"{a.name}_finish.mcfunction"), encoding="utf-8"):
                if ln.startswith("execute if block "):
                    m = ln.split()
                    break
            q = (int(m[3]), int(m[4]), int(m[5]))
            was = world.req("get %d %d %d" % q)
            world.put(q, "minecraft:air")
            lines, ticks = run(g, f"function agni:{a.name}_finish")
            red = [x for x in lines if "only " in x]
            world.put(q, was)
            again, _ = run(g, f"function agni:{a.name}_finish")
            row(f"one tile's block taken away, then agni:{a.name}_finish: the red line and no closing message; put back: the closing message",
                red and not placed(lines) and placed(again), " | ".join(x[:120] for x in lines) + " || " + again[-1][:40])
        if a.tests and 4 in only:
            n0 = len(g.chat)
            g.player.pos = (9000.5, 80.0, 9000.5)
            tl, tt = run(g, f"function agni:test_{design}")
            verdict = next((x for x in reversed(tl) if "PASS" in x or "FAIL" in x), "no verdict")
            row(f"agni:test_{design} on the world agni:{a.name} placed", f"agni test {design}: PASS" in verdict and not g.soft_fails,
                f"{verdict}; {tt} game ticks" + (f"; {g.soft_fails[:1]}" if g.soft_fails else ""))

    # 2. slow chunks
    if 2 in only:
        for label, kw, per in (("every chunk loads 700 game ticks after the force-load", {"load_delay": 700}, None),
                               ("chunks load one after another, the last 1,500 game ticks after the force-load", {}, "ramp")):
            t0 = time.time()
            g = fresh(**kw)
            if per:
                cx0, cz0 = site[0] >> 4, site[2] >> 4
                ncx, ncz = (size[0] >> 4) + 2, (size[2] >> 4) + 2
                g.load_delay_of = lambda cx, cz: 20 + (1480 * ((cx - cx0) * ncz + (cz - cz0))) // (ncx * ncz)
            lines, ticks = run(g, f"function agni:{a.name}")
            ok, text = state(g, t0)
            row(f"agni:{a.name}, {label}", ok and placed(lines) and not g.soft_fails, f"{ticks} game ticks; {text}")

    # 3. chunks that are not there when the wait gives up
    if 3 in only:
        t0 = time.time()
        g = fresh()
        cxm = (site[0] + size[0] // 2) >> 4
        late = 1 << 30
        g.load_delay_of = lambda cx, cz: late if cx >= cxm else 20
        lines, ticks = run(g, f"function agni:{a.name}")
        n_tiles, fails = len(g.tiles), len(g.soft_fails)
        n_all = sum(1 for k in g.pack.structures if k.startswith(f"agni:{design}/"))
        red = [x for x in lines if "only " in x or "missing" in x or "not in place" in x]
        row(f"agni:{a.name} with the eastern half of the chunks never loaded: no closing message, a message that tiles are missing",
            not placed(lines) and red and 0 < n_tiles < n_all and ticks is not None,
            f"{ticks} game ticks, {n_tiles} of {n_all} tiles placed, {fails} commands failed silently | " + " | ".join(x[:110] for x in lines[-2:]))
        # the chunks arrive; the repair command of the message
        for c in list(g.forced):
            g.forced[c] = min(g.forced[c], g.gt)
        g.soft_fails.clear()
        lines, ticks = run(g, f"function agni:{a.name}_build_0")
        ok, text = state(g, t0)
        row(f"agni:{a.name}_build_0 again when the chunks are loaded: the closing message, the world equal to the schematic",
            ok and placed(lines) and not g.soft_fails, f"{ticks} game ticks; {text}")

    peak = memory.read() if memory else None
    failed = sum(not ok for _, ok, _ in rows)
    tail = f"{len(rows) - failed} of {len(rows)} checks ok, {time.time() - t00:.0f} s" + (
        f", peak memory {peak[0]:.2f} GB python + {peak[1]:.2f} GB world-serve" if peak else "")
    log.write(tail + "\n")
    json.dump({"rows": [{"name": r[0], "ok": r[1], "detail": r[2]} for r in rows]}, open(os.path.join(a.out, "loader_check.json"), "w"), indent=1)
    world.close()
    print(f"{tail} -> {a.out}/loader_check.log")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
