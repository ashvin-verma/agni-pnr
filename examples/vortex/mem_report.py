#!/usr/bin/env python3
"""Memories of a Yosys netlist, as the feasibility report lists them.

Usage: mem_report.py pre_map.json [--md]

pre_map.json is `write_json` right after `synth -flatten -run begin:fine`
(memories still `$mem_v2`, before `memory_map`). For every memory: words x
bits, read ports (clocked or asynchronous, per port), write ports (and whether
they carry per-bit/byte enables), initial contents, and how agni-pnr would
build it today:

  rf-macro   32x32 (or 4x4) 2R1W, both reads synchronous on the write clock,
             whole-word write enable, no INIT (celllib/mem.rs regfile,
             `synthesis.memories.regfile: macro`; only shapes with an MCHPRS
             proof, `mem::measured`)
  rom-macro  no write port, synchronous read, 2^n <= 4096 words, <= 64 bits
             (celllib/rom.rs)
  flops      anything else: `memory_map` (words x bits DFFs + read muxes +
             write decoders)
"""
import json
import sys


def bits(v):
    if isinstance(v, int):
        return v
    s = str(v).strip()
    if set(s) <= set("01xz") and s:
        return int(s.replace("x", "0").replace("z", "0"), 2)
    return int(s)


def raw(v):
    return v if isinstance(v, str) else format(v, "b")


def classify(words, width, nrd, nwr, rd_clk, has_init, masked):
    sync = [c == "1" for c in rd_clk]
    if nwr == 0:
        if nrd == 1 and all(sync) and words <= 4096 and width <= 64 and words & (words - 1) == 0:
            return "rom-macro"
        return "flops (ROM without a macro shape: async read, >1 port or too large)"
    if ((words, width) in ((32, 32), (4, 4)) and nrd == 2 and nwr == 1 and all(sync)
            and not masked and not has_init):
        return "rf-macro"
    why = []
    if (words, width) not in ((32, 32), (4, 4)):
        why.append("shape")
    if nrd != 2 or nwr != 1:
        why.append("%dR%dW" % (nrd, nwr))
    if not all(sync):
        why.append("async read")
    if masked:
        why.append("masked write")
    if has_init:
        why.append("init")
    return "flops (no macro: %s)" % ", ".join(why)


def main():
    path = sys.argv[1]
    md = "--md" in sys.argv
    d = json.load(open(path))
    rows = []
    for mname, m in d["modules"].items():
        for cname, c in m["cells"].items():
            if c["type"] != "$mem_v2":
                continue
            p = c["parameters"]
            words, width = bits(p["SIZE"]), bits(p["WIDTH"])
            nrd, nwr = bits(p["RD_PORTS"]), bits(p["WR_PORTS"])
            rd_clk = raw(p["RD_CLK_ENABLE"]).zfill(nrd)[-nrd:] if nrd else ""
            init = raw(p.get("INIT", "x"))
            has_init = any(ch in "01" for ch in init)
            # write enables: one bit per data bit per port; "masked" when the
            # bits of one port are not all the same net
            en = c["connections"].get("WR_EN", [])
            masked = False
            for k in range(nwr):
                e = en[k * width:(k + 1) * width]
                if len(set(map(str, e))) > 1:
                    masked = True
            rows.append((words, width, nrd, nwr, rd_clk, masked, has_init,
                         classify(words, width, nrd, nwr, rd_clk, has_init, masked), cname))
    rows.sort(key=lambda r: (-r[0] * r[1], r[8]))
    total = sum(r[0] * r[1] for r in rows)
    if md:
        print("| memory | words x bits | bits | read ports | write ports | init | maps to |")
        print("|---|---|---|---|---|---|---|")
    for words, width, nrd, nwr, rd_clk, masked, has_init, cls, cname in rows:
        rd = "%d (%s)" % (nrd, "/".join("sync" if c == "1" else "async" for c in rd_clk)) if nrd else "0"
        wr = "%d%s" % (nwr, " masked" if masked else "")
        if md:
            print("| `%s` | %dx%d | %d | %s | %s | %s | %s |" % (
                cname, words, width, words * width, rd, wr, "yes" if has_init else "no", cls))
        else:
            print("%6dx%-4d %8d bits  rd %-22s wr %-9s init %-3s -> %-10s %s" % (
                words, width, words * width, rd, wr, "yes" if has_init else "no", cls, cname))
    print(("\n%d memories, %d bits" if not md else "\n%d memories, %d bits in all.") % (len(rows), total))


if __name__ == "__main__":
    main()
