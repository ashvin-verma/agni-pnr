#!/usr/bin/env python3
"""One table row per capacity run (docs/capacity.md) from the logs of lm_tile.sh / rom_tile.sh.

    table.py --lm LOG [LOG ...]     # the LM chip table (rates: every copy running | one copy)
    table.py --rom LOG [LOG ...]    # the ROM table (rates: every copy reads | holds | one reads)
    table.py LOG [LOG ...]          # rows with every lap

Reads the lines `sim-world` prints (world, mem, redpiler, lap, engine), the node and link
counts redpiler logs at trace level (RUST_LOG=mchprs_redpiler=trace), and the verdict of the
check that follows.
"""
import re
import sys


def parse(path):
    r = {"log": path, "laps": [], "mem": {}}
    passes = []          # (pass name or None, nodes, links) in order
    for line in open(path, errors="replace"):
        line = line.rstrip()
        m = re.match(r"world: (\d+) cop\w+ in (\d+) x (\d+) x (\d+) chunks = (\d+) sections \((\d+) hold blocks\), (\d+) blocks, loaded in ([\d.]+) s", line)
        if m:
            r.update(copies=int(m[1]), chunks=(int(m[2]), int(m[3]), int(m[4])), sections=int(m[5]),
                     used=int(m[6]), blocks=int(m[7]), load_s=float(m[8]))
        m = re.match(r"mem (.+?)\s+([\d.]+) s\s+working set\s+(\d+) MB\s+commit\s+(\d+) MB\s+peaks\s+(\d+) /\s+(\d+) MB", line)
        if m:
            r["mem"][m[1].strip()] = dict(dt=float(m[2]), ws=int(m[3]), commit=int(m[4]), peak_ws=int(m[5]), peak=int(m[6]))
        m = re.search(r"node_count: (\d+)", line)
        if m:
            passes.append([int(m[1]), None])
        m = re.search(r"edge_count: (\d+)", line)
        if m and passes:
            passes[-1][1] = int(m[1])
        m = re.match(r"redpiler: compiled in ([\d.]+) s \((.+)\)", line)
        if m:
            r.update(compile_s=float(m[1]), mode=m[2])
        m = re.match(r"lap\s+(\d+) \.\.\s+(\d+):\s+(\d+) rt in\s+([\d.]+) s =\s+(\d+) rt/s", line)
        if m:
            r["laps"].append((int(m[1]), int(m[2]), float(m[4]), int(m[5])))
        m = re.match(r"engine: ([\d.]+) s for (\d+) rt = (\d+) rt/s; reading ports: ([\d.]+) s(?: \(([\d.]+) ms per sample\))?", line)
        if m:
            r.update(engine_s=float(m[1]), ticks=int(m[2]), read_s=float(m[4]), read_ms=float(m[5]) if m[5] else None)
        m = re.search(r"default_link_count: (\d+)", line)
        if m:
            r["links_default"] = int(m[1])
        m = re.search(r"side_link_count: (\d+)", line)
        if m:
            r["links_side"] = int(m[1])
        if "FREE RUN" in line or "ROM CHECK" in line:
            r["check"] = line.strip()
        if line.startswith("MEM LIMIT"):
            r["stop"] = line
        if line.startswith("== ") and " flags:" in line:
            r["tight"], r["trim"] = "--tight" in line, "--trim" in line
        if line.startswith("[heavy] running"):
            r["heavy"] = line
    if passes:
        r["nodes_first"], r["links_first"] = passes[0][0], passes[1][1] if len(passes) > 1 else None
        r["nodes"], r["links"] = passes[-1]
    return r


def gb(mb):
    return f"{mb / 1024:.2f}" if mb is not None else "?"


def rate(r):
    """rt/s with 3 significant digits."""
    if r is None:
        return ""
    return f"{r / 1e6:.1f}M" if r >= 1e6 else f"{r / 1e3:.0f}k" if r >= 1e5 else f"{r / 1e3:.1f}k" if r >= 1e3 else f"{r}"


def cnt(n):
    return f"{n / 1e6:.2f}M" if n >= 1e6 else f"{n / 1e3:.0f}k"


HEAD = {
    "lm": "| copies | placed blocks | world, blocks | sections | redpiler | nodes / links | load s | compile s | GB loaded | GB compiled | GB peak | rt/s all | rt/s one | ms per port read | check |",
    "rom": "| copies | placed blocks | world, blocks | sections | redpiler | nodes / links | load s | compile s | GB loaded | GB compiled | GB peak | rt/s read | rt/s hold | rt/s one | check |",
}


def main():
    args = sys.argv[1:]
    kind = None
    if args[:1] in (["--lm"], ["--rom"]):
        kind = args.pop(0)[2:]
        print(HEAD[kind])
        print("|" + "---|" * HEAD[kind].count("|", 1))
    for path in args:
        r = parse(path)
        mem = r["mem"]
        g = lambda k, f="commit": mem.get(k, {}).get(f)
        laps = [x[3] for x in r["laps"]]
        lap = lambda i: rate(laps[i]) if i < len(laps) else ""
        mode = {"every wire a node": "wire-level", "optimised": "optimised", "optimised, io only": "optimised, io only"}.get(r.get("mode"), r.get("mode", ""))
        opts = [o for o in ("tight", "trim") if r.get(o)]
        peak = max((m["peak"] for m in mem.values()), default=None)
        check = r.get("check", "").replace("FREE RUN ", "").replace("ROM CHECK ", "") or ("stopped: " + r["stop"] if r.get("stop") else "no result")
        cells = [
            str(r.get("copies", "")),
            f"{r.get('blocks', 0) / 1e6:.1f}M",
            " x ".join(str(c * 16) for c in r.get("chunks", ())) + (" (" + ", ".join(opts) + ")" if opts else ""),
            f"{r.get('sections', 0):,}",
            mode,
            f"{cnt(r['nodes'])} / {cnt(r.get('links') or 0)}" if r.get("nodes") else "",
            f"{r.get('load_s', 0):.1f}",
            f"{r['compile_s']:.1f}" if "compile_s" in r else "",
            gb(g("world loaded")),
            gb(g("after compile")),
            gb(peak),
        ]
        if kind == "rom":
            cells += [lap(2), lap(4), lap(6)]
        elif kind == "lm":
            cells += [lap(2), lap(4), f"{r['read_ms']:.0f}" if r.get("read_ms") is not None else ""]
        else:
            cells += [" / ".join(rate(x) for x in laps)]
        cells += [check]
        print("| " + " | ".join(cells) + " |")


if __name__ == "__main__":
    main()
