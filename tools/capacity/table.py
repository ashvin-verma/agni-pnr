#!/usr/bin/env python3
"""One table row per capacity run (docs/capacity.md) from the logs of lm_tile.sh / rom_tile.sh.

    table.py LOG [LOG ...]          # markdown rows
    table.py --tsv LOG [LOG ...]    # tab separated, one line per run, every field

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
        if line.startswith("[heavy] running"):
            r["heavy"] = line
    if passes:
        r["nodes_first"], r["links_first"] = passes[0][0], passes[1][1] if len(passes) > 1 else None
        r["nodes"], r["links"] = passes[-1]
    return r


def gb(mb):
    return f"{mb / 1024:.2f}"


def main():
    args = sys.argv[1:]
    tsv = args[:1] == ["--tsv"]
    for path in args[tsv:]:
        r = parse(path)
        mem = r["mem"]
        g = lambda k, f="commit": mem.get(k, {}).get(f)
        laps = " / ".join(f"{x[3]:,}" for x in r["laps"])
        cells = [
            path.replace("\\", "/").split("/")[-1],
            str(r.get("copies", "")),
            f"{r.get('blocks', 0) / 1e6:.2f}M",
            "x".join(str(c * 16) for c in r.get("chunks", ())),
            str(r.get("sections", "")),
            r.get("mode", ""),
            f"{r.get('nodes', 0) / 1e6:.2f}M / {(r.get('links') or 0) / 1e6:.2f}M",
            f"{r.get('load_s', 0):.1f}",
            gb(g("world loaded") or 0),
            f"{r.get('compile_s', 0):.1f}",
            gb(g("after compile") or 0),
            gb(g("end of run", "peak") or 0),
            laps,
            f"{r['read_ms']:.0f}" if r.get("read_ms") else "",
            r.get("check", ""),
        ]
        print("\t".join(cells) if tsv else "| " + " | ".join(cells) + " |")


if __name__ == "__main__":
    main()
