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
SECTION_B = 10.05 * 1024         # world: bytes per allocated 16^3 chunk section, empty or not
CLIP_PEAK_B = 3.56               # schematic loader: transient bytes per block of volume
NODE_LIMIT = 1 << 27             # redpiler: nodes (ForwardLink keeps a node id in 27 bits)
RAM_GB = 31

# redpiler, MB above the world: (after the compile, at the compile's peak)
LM_MB = dict(unopt=(530, 1439), opt=(61, 140))       # the LM chip                       (lm1, lm1o)
ROM_MB = dict(unopt=(90, 248), opt=(13, 32))         # one ROM macro                     (rom1, rom1o)

LM = dict(                       # the LM chip, pico_lm.schem (65,536 weights)
    placed=7_664_506, box=(1521, 57, 1732),
    nodes_unopt=3_801_743, nodes_ident=380_410, nodes_opt=269_796,
    ms_clock_unopt=544 / 6.35, ms_clock_opt=544 / 56.5,   # ms of host time per 544 rt clock
    clocks_token=42, period=544, macs_clock=64,
)
ROM = dict(                      # one 1024 x 64 ROM macro (mux 2, tier 8) with levers and lamps
    bits=65_536, placed=1_174_130, box=(854, 10, 1083),
    nodes_unopt=572_729, nodes_ident=75_455, nodes_opt=43_773,
    ms_read_unopt=544 / 56.6, ms_read_opt=544 / 688.0,    # ms per clock with a new address
)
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
        # every chunk as high as it needs (ROM 1 section, logic 4), or one box as high as the logic
        sections_trim=foot / 256 + lm_foot / 256 * lm_high,
        sections_box=(foot + lm_foot) / 256 * lm_high,
    )


def ram(c, mode, layout):
    """(GB after the compile, GB at the compile's peak)."""
    world = c["sections_" + layout] * SECTION_B / MB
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

    print("| weights | ROM density | macros | placed blocks | wire-level nodes | wire-level RAM, peak | optimised RAM, peak | the same in a box |")
    print("|---|---|---|---|---|---|---|---|")
    for w in sizes:
        for name, d in dens:
            c = chip(w, d)
            un = ram(c, "unopt", "trim")
            op = ram(c, "opt", "trim")
            ob = ram(c, "opt", "box")
            lim = " (over 2^27)" if c["nodes_unopt"] > NODE_LIMIT else ""
            print(f"| {w / 1e6:.2f}M | {name} ({d:.0f}/bit) | {c['macros']:.0f} | {c['placed'] / 1e6:.0f}M | "
                  f"{c['nodes_unopt'] / 1e6:.1f}M{lim} | {un[1]:.1f} GB | {op[1]:.1f} GB | {ob[1]:.1f} GB |")
    print()
    print("| weights | compile, wire-level | compile, optimised | token, tables (optimised / wire-level) | token, dense (optimised / wire-level) |")
    print("|---|---|---|---|---|")
    for w in sizes:
        c = chip(w, ROM["placed"] / ROM["bits"])
        # tables: the LM chip's 42 clocks; two macros read per clock, the others hold their address
        t_tab = [LM["clocks_token"] * (LM["ms_clock_" + m] + 2 * ROM["ms_read_" + m]) / 1000 for m in ("opt", "unopt")]
        # dense: every weight once per token on the LM chip's engine (64 MAC per clock), the ROM
        # rows it reads (128 bits = 2 macros per clock) included
        clocks = w / LM["macs_clock"]
        t_den = [clocks * (LM["ms_clock_" + m] + 2 * ROM["ms_read_" + m]) / 1000 for m in ("opt", "unopt")]
        print(f"| {w / 1e6:.2f}M | {fmt_t(c['placed'] / 1e6 * COMPILE_S_M['unopt'])} | {fmt_t(c['placed'] / 1e6 * COMPILE_S_M['opt'])} | "
              f"{fmt_t(t_tab[0])} / {fmt_t(t_tab[1])} | {fmt_t(t_den[0])} / {fmt_t(t_den[1])} |")


if __name__ == "__main__":
    main()
