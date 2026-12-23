#!/usr/bin/env python3
"""What a chip of W ternary weights costs to simulate in MCHPRS (docs/capacity.md, section 6).

    model.py                 # the tables of docs/capacity.md
    model.py --weights 2e6   # one more size

The chip is the LM chip's logic plus a bank of 1024 x 64 ROM macros (2 bits per weight).
Every coefficient below is measured (docs/capacity.md says in which run); the chip sizes are
extrapolations from them.
"""
import argparse
import math

MB = 1024 * 1024
GB = 1024 ** 3

# --- measured -------------------------------------------------------------------------------
SECTION_B = 10.3 * 1024          # world: bytes per allocated 16^3 chunk section, empty or not
SECTION_1_B = 11.1 * 1024        # the same in a world one section layer high (the ROM bank)
CLIP_PEAK_B = 3.56               # schematic loader: transient bytes per block of volume
NODE_LIMIT = 1 << 27             # redpiler: nodes (ForwardLink keeps a node id in 27 bits)
RAM_GB = 31

# redpiler, MB above the world: (after the compile, at the compile's peak)
LM_MB = dict(unopt=(530, 1439), opt=(58.5, 138.5))   # the LM chip                 (lm1; lm4ot / 4)
ROM_MB = dict(unopt=(90.5, 248), opt=(11.3, 30.3))   # one ROM macro               (rom8t / 8; rom32ot / 32)

LM = dict(                       # the LM chip, pico_lm.schem (65,536 weights)
    placed=7_664_506, box=(1521, 57, 1732),
    nodes_unopt=3_801_743, nodes_ident=380_410, nodes_opt=269_796,
    clocks_token=42, period=544, macs_clock=64,
)
ROM = dict(                      # one 1024 x 64 ROM macro (mux 2, tier 8) with levers and lamps
    bits=65_536, placed=1_174_130, box=(854, 10, 1083),
    nodes_unopt=572_729, nodes_ident=75_455, nodes_opt=43_773,
)
# host milliseconds per 544 rt clock, (optimised, wire-level)
MS_LOGIC = (9.6, 86.0)           # the LM chip running, its 4 ROMs included (lm1o, lm1)
MS_ROM_ONE = (1.0, 9.0)          # one macro reads a new word, the others hold  (rom16ot, rom8t: "one")
MS_ROM_ALL = (6.1, 13.6)         # each macro when 32 (8) read at once          (rom32ot, rom8t: "read")
# compile seconds per million placed blocks (the LM chip; the ROM is 20% lower)
COMPILE_S_M = dict(unopt=2.9, opt=0.94)
# --------------------------------------------------------------------------------------------


def chip(weights, placed_per_bit, logic=1.0):
    """Blocks, nodes and world sections of `logic` LM chips of logic + a ROM bank."""
    bits = 2 * weights
    k = placed_per_bit / (ROM["placed"] / ROM["bits"])    # ROM blocks relative to today's macro
    n = bits / ROM["bits"]                                # macros of today's shape
    rom_placed = bits * placed_per_bit
    foot = n * (ROM["box"][0] + 16) * (ROM["box"][2] + 16) * k    # blocks^2, 16 blocks between macros
    lm_foot = LM["box"][0] * LM["box"][2] * logic
    lm_high = math.ceil(LM["box"][1] / 16)
    return dict(
        macros=n, k=k, logic=logic,
        placed=rom_placed + LM["placed"] * logic,
        nodes_unopt=n * ROM["nodes_unopt"] * k + LM["nodes_unopt"] * logic,
        # the optimised graph has no wire: its nodes follow the bits, not the blocks
        nodes_ident=n * ROM["nodes_ident"] + LM["nodes_ident"] * logic,
        # the bank one section layer per layer of macros and the logic 4 ("stacked"), or a flat
        # bank beside the die in one box as high as the logic
        world_stacked=foot / 256 * SECTION_1_B + lm_foot / 256 * lm_high * SECTION_B,
        world_box=(foot + lm_foot) / 256 * lm_high * SECTION_B,
    )


def ram(c, mode, layout):
    """(GB after the compile, GB at the compile's peak)."""
    world = c["world_" + layout] / MB
    # wire-level nodes follow the placed blocks; the optimised graph has no wire: it follows the bits
    k = c["k"] if mode == "unopt" else 1.0
    return tuple((world + c["macros"] * ROM_MB[mode][i] * k + c["logic"] * LM_MB[mode][i]) * MB / GB for i in (0, 1))


def fmt_t(s):
    return f"{s:.1f} s" if s < 90 else f"{s / 60:.0f} min" if s < 5400 else f"{s / 3600:.1f} h"


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--weights", type=float, action="append")
    a = ap.parse_args()
    sizes = a.weights or [65_536, 0.25e6, 1e6, 5e6]
    dens = [("today, the bare macro", ROM["placed"] / ROM["bits"]), ("today, in a chip", 36.0), ("target", 10.0)]

    print("| weights | ROM density | macros | placed blocks | wire-level nodes | wire-level, GB at the peak | optimised, GB at the peak | optimised, flat bank in a box |")
    print("|---|---|---|---|---|---|---|---|")
    for w in sizes:
        for name, d in dens:
            c = chip(w, d)
            un = ram(c, "unopt", "stacked")
            op = ram(c, "opt", "stacked")
            ob = ram(c, "opt", "box")
            lim = " (over 2^27)" if c["nodes_unopt"] > NODE_LIMIT else ""
            print(f"| {w / 1e6:.2f}M | {name} ({d:.0f}/bit) | {c['macros']:.0f} | {c['placed'] / 1e6:.0f}M | "
                  f"{c['nodes_unopt'] / 1e6:.1f}M{lim} | {un[1]:.1f} | {op[1]:.1f} | {ob[1]:.1f} |")
    print()
    print("| weights | macros | clocks | token, optimised | token, wire-level |")
    print("|---|---|---|---|---|")
    ck = LM["clocks_token"]
    for w in sizes:
        n = chip(w, ROM["placed"] / ROM["bits"])["macros"]
        rows = [
            # the LM chip's engine and tables: 2 macros (128 bits) read per clock, the others hold
            ("tables, gated bank", ck, [ck * (MS_LOGIC[m] + 2 * MS_ROM_ONE[m]) / 1000 for m in (0, 1)]),
            # the same with the address on every macro of the bank
            ("tables, every macro reads", ck, [ck * (MS_LOGIC[m] + n * MS_ROM_ALL[m]) / 1000 for m in (0, 1)]),
            # every weight once per token on the same engine (64 MAC per clock), gated bank
            ("dense, 64 MAC per clock", w / LM["macs_clock"],
             [w / LM["macs_clock"] * (MS_LOGIC[m] + 2 * MS_ROM_ONE[m]) / 1000 for m in (0, 1)]),
        ]
        for name, clocks, t in rows:
            print(f"| {w / 1e6:.2f}M, {name} | {n:.0f} | {clocks:,.0f} | {fmt_t(t[0])} | {fmt_t(t[1])} |")
    print()
    print("| weights | compile, wire-level | compile, optimised |")
    print("|---|---|---|")
    for w in sizes:
        c = chip(w, ROM["placed"] / ROM["bits"])
        print(f"| {w / 1e6:.2f}M | {fmt_t(c['placed'] / 1e6 * COMPILE_S_M['unopt'])} | {fmt_t(c['placed'] / 1e6 * COMPILE_S_M['opt'])} |")


if __name__ == "__main__":
    main()
