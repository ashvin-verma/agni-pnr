#!/usr/bin/env python3
"""Everything the LM chip (pico_lm, lm.v) is built from, written from a trained model:

  lm_l1_<r>.hex, lm_l2_<r>.hex   weight ROMs (2 bits per ternary weight, 64 bits per ROM word)
  lm_font.hex                    5 x 7 glyphs, 32 x 35
  lm_gen.vh, lm_fn.vh            parameters; lookup address function and sampler noise table
  pico_lm.hex                    firmware (256 x 32): prompt, sampler seed, generate, check points
  pico_lm.exp, pico_lm.tok       expected MMIO stores and expected symbols (integer reference)
  pico_lm.pads.json              place.pads: the lamp field
  pico_lm.labels.json            names for the data pack tool (tools/mc/schem2pack.py)
  lmdisp.tv, lmdisp.pads.json    the display unit test (lmdisp.v): vectors from the font table
  lmdisp_row.pads.json           the same lamps as a row along the die edge (comparison)

  python lm_export.py model.npz [--prompt "alice "] [--n 64] [--steps 2] [--greedy] [--temp 0.8]
"""
import argparse
import json
import os
import sys

import corpus
import font
import lm_ref

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "rom"))
from pico_prog import Asm, MMIO  # noqa: E402

NCH = 8                 # characters on the lamp line
PITCH = (4, 4)          # lamp pitch along the line (z) and across it (x)
GAP = 8                 # extra blocks between two characters
PAD_SOUTH_Z = -13       # the southernmost lamps (the port row is at z -5)
PAD_X = 256             # west edge of the chip's lamp line: east of the port row (56 pads, 4 apart)
PASS = 123456789


def out(name, text):
    """Write a generated file; one whose content is unchanged is left alone."""
    path = os.path.join(HERE, name)
    try:
        with open(path, newline="") as f:
            if f.read() == text:
                return
    except OSError:
        pass
    with open(path, "w", newline="\n") as f:
        f.write(text)


def trits(row):
    """H ternary weights -> integer, 2 bits each: bit 0 nonzero, bit 1 negative."""
    v = 0
    for j, w in enumerate(row):
        w = int(w)
        assert w in (-1, 0, 1)
        v |= (1 if w else 0) << (2 * j) | (1 if w < 0 else 0) << (2 * j + 1)
    return v


def write_roms(ref):
    nr = ref.h // 32
    assert ref.h % 32 == 0
    ra = max(5, ref.rows.bit_length())       # the last row stays all zeros: lm.v's idle address
    assert ref.rows < (1 << ra)
    l1 = [trits(r) for r in ref.A] + [0] * ((1 << ra) - ref.rows)
    l2 = [trits(r) for r in ref.U]
    for r in range(nr):
        out(f"lm_l1_{r}.hex", "".join(f"{(w >> (64 * r)) & (2**64 - 1):016x}\n" for w in l1))
        out(f"lm_l2_{r}.hex", "".join(f"{(w >> (64 * r)) & (2**64 - 1):016x}\n" for w in l2))
    out("lm_font.hex", "".join(f"{g:09x}\n" for g in font.GLYPHS))
    return ra


def write_vh(ref, ra, noise, nch):
    assert ref.nf <= 15, "the hidden counters are 5 bits"
    k = ref.k
    out("lm_gen.vh", f"""// written by lm_export.py: parameters of lm.v
`define LM_K {k}
`define LM_H {ref.h}
`define LM_NF {ref.nf}
`define LM_RA {ra}
`define LM_NCH {nch}
`define LM_PAD {corpus.SPACE}
`define LM_SEED {lm_ref.LFSR_RESET}
""")
    lines = ["// written by lm_export.py: included inside lm_core",
             "// ROM row of the lookup made in cycle c (= cnt[4:0]) from the context x (symbol p at x[5p +: 5])",
             f"function [{ra - 1}:0] lm_addr(input [4:0] c, input [{5 * k - 1}:0] x);", "  case (c)"]
    for i, ((pos, rb), off) in enumerate(zip(ref.feats, ref.offs)):
        sh = lm_ref.feat_shifts(pos, rb)
        bits = []
        for b in range(rb - 1, -1, -1):
            t = [f"x[{5 * p + b - s}]" for p, s in zip(pos, sh) if s <= b < s + 5]
            bits.append(" ^ ".join(t) if t else "1'b0")
        name = "".join(f"{p:x}" for p in pos)
        lines.append(f"    5'd{32 - ref.nf + i}: lm_addr = {ra}'d{off} | {{{', '.join(bits)}}};   // symbols {name}, {1 << rb} rows")
    lines += [f"    default: lm_addr = {ra}'d0;", "  endcase", "endfunction", "",
              "// sampler noise (Gumbel quantiles in score units)",
              "function [4:0] lm_noise(input [4:0] r);", "  case (r)"]
    lines += [f"    5'd{k}: lm_noise = 5'd{n};" for k, n in enumerate(noise)]
    lines += ["  endcase", "endfunction", ""]
    out("lm_fn.vh", "\n".join(lines))


def firmware(prompt, steps, n, sample, seed):
    """The program: seed the sampler, push the prompt, write `steps` symbols one at a time
    (each checked through OUT), then `n` in one go, then the pass marker."""
    a = Asm()
    a.li(1, MMIO)
    if sample:
        a.li(5, seed)
        a.sw(5, 1, 12)
    for t in prompt:
        a.li(5, t)
        a.sw(5, 1, 4)
    mode = 256 if sample else 0

    def gen(count, lab):
        # GEN: wdata[7:0] = how many symbols, wdata[8] = the sampler. A count past 8 bits would
        # land in the mode bit (300 arg-max symbols would become 44 sampled ones).
        if not 1 <= count <= 255:
            raise ValueError(f"one GEN writes 1 .. 255 symbols, not {count}")
        a.li(5, mode | count)
        a.sw(5, 1, 8)
        a.label(lab)
        a.lw(6, 1, 16)
        a.br(4, 6, 0, lab)          # blt x6, x0: busy is bit 31
        a.sw(6, 1, 0)               # STAT -> OUT
    for i in range(steps):
        gen(1, f"w{i}")
    if n:
        gen(n, "wf")
    a.li(7, PASS)
    a.sw(7, 1, 0)
    a.label("spin")
    a.jal(0, "spin")
    a.link()
    assert len(a.code) <= 256, len(a.code)
    return a.code


def pads(nch, x0, pitch=PITCH, gap=GAP, south=PAD_SOUTH_Z, port="px"):
    """place.pads of the lamp line: character ch, glyph row r (0 = top), column c (0 = left).

    The line runs north from the chip: the newest character is next to the die, the oldest at
    the far (north) end, and the top of a glyph is east. Stand west of it and face east: the
    text reads left to right. Why not along the die's edge: nothing is routed over a pinned pad
    (docs/pads.md), so a lamp is reached at pad level or from the one level below it, and a
    5 x 7 matrix is 7 lamps deep. North of the die the routing grid is free on both long
    sides of this line, so every lamp is at most 4 deep from a side; along the die's edge the
    far side would be the grid's 8-block margin."""
    pa, pc = pitch
    chp = 5 * pa + gap
    p = {}
    for ch in range(nch):
        for r in range(7):
            for c in range(5):
                p[f"{port}[{35 * ch + 5 * r + c}]"] = [x0 + (6 - r) * pc, south - ((nch - 1 - ch) * chp + (4 - c) * pa)]
    return p


def pads_row(nch, x0, pitch=(4, 4), gap=4, bottom=-13, port="px"):
    """The same lamps as a line along the die's north edge (west to east, top = north): kept
    for the display unit test's comparison (docs/llm_chip.md)."""
    px, pz = pitch
    return {f"{port}[{35 * ch + 5 * r + c}]": [x0 + ch * (5 * px + gap) + c * px, bottom - (6 - r) * pz]
            for ch in range(nch) for r in range(7) for c in range(5)}


def disp_tv(nch, text):
    """Vectors of the display unit test (lmdisp.v), from the font table. A model of lm_disp:
    the glyph of a symbol loaded in vector k is on the lamps after edge k + 1; reset shifts
    one blank in per clock."""
    ins = ["resetn", "ld"] + [f"t[{i}]" for i in range(4, -1, -1)]
    outs = [f"px[{i}]" for i in range(35 * nch - 1, -1, -1)]
    lines = ["# lmdisp: written by lm_export.py from the font table", "clock: clk", "inputs: " + " ".join(ins),
             "outputs: " + " ".join(outs)]
    pix = [None] * nch          # glyphs, [0] = west; None = unknown
    e, g = 0, 0

    def cyc(resetn, ld, t):
        nonlocal pix, e, g
        if e or not resetn:
            pix = pix[1:] + [g if resetn else 0]
        e, g = int(resetn and ld), font.GLYPHS[t]
        lamps = []
        for ch in range(nch - 1, -1, -1):
            lamps += ["x"] * 35 if pix[ch] is None else [str((pix[ch] >> i) & 1) for i in range(34, -1, -1)]
        bits = [resetn, ld] + [(t >> i) & 1 for i in range(4, -1, -1)]
        lines.append(" ".join(map(str, bits)) + " | " + " ".join(lamps))
    for _ in range(nch + 2):
        cyc(0, 0, 0)
    for t in corpus.encode(text):
        cyc(1, 1, t)
        cyc(1, 0, 31 - t)
    for _ in range(3):
        cyc(1, 0, 0)
    for i, t in enumerate(corpus.encode("reset")):      # reset in the middle of a line
        cyc(1, 1, t)
    cyc(0, 1, 0)
    cyc(0, 0, 5)
    for _ in range(3):
        cyc(1, 0, 0)
    return "\n".join(lines) + "\n"


def labels(ref, nch, prompt_text, n_total, text):
    """Names for the data pack tool. `run` is the lever of the clock generator (free_run.sh);
    a schematic without one has the `clk` lever instead."""
    return {
        "title": "LM chip: a neural network writes text",
        "desc": f"picorv32 + a ternary character model ({ref.A.size + ref.U.size} weights in ROM). Levers: CLOCK on, wait {nch + 4} clocks, "
                f"then RESET on. The lamps show the last {nch} symbols: stand west of the lamp line and face east. "
                f"Prompt \"{prompt_text}\", then it writes on, one symbol per {ref.nf + 35} clocks. CLOCK off pauses it.",
        "groups": {"out": "OUT (check points)", "nstores": "stores", "tok": "symbol (5 bits)", "ntok": "symbols written"},
        "areas": {f"the last {nch} symbols": ["px[[]*"]},
        "ports": {"run": "CLOCK (on = run, off = pause)", "clk": "clock: one on/off = one step",
                  "resetn": "RESET (on = go, off = reset)", "trap": "CPU trap"},
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("model")
    ap.add_argument("--prompt", default="alice ")
    ap.add_argument("--n", type=int, default=64, help="symbols written in one go")
    ap.add_argument("--steps", type=int, default=2, help="symbols written one at a time first (each checked through OUT)")
    ap.add_argument("--greedy", action="store_true", help="arg max instead of the sampler")
    ap.add_argument("--temp", type=float, default=0.8, help="sampler temperature")
    ap.add_argument("--seed", type=lambda s: int(s, 0), default=lm_ref.LFSR_RESET)
    ap.add_argument("--nch", type=int, default=NCH)
    ap.add_argument("--pad-x", type=int, default=PAD_X, help="west end of the chip's lamp field (placement x)")
    a = ap.parse_args()
    if not 0 <= a.n <= 255:
        ap.error(f"--n {a.n}: 0 .. 255 (GEN's count is 8 bits; bit 8 is the sampler switch)")
    if a.steps < 0:
        ap.error(f"--steps {a.steps}: 0 or more")
    ref = lm_ref.Ref(a.model)
    ra = write_roms(ref)
    noise = lm_ref.noise_table(ref.alpha, a.temp)
    write_vh(ref, ra, noise, a.nch)
    prompt = corpus.encode(a.prompt)
    sample = not a.greedy
    code = firmware(prompt, a.steps, a.n, sample, a.seed)
    out("pico_lm.hex", "".join(f"{w:08x}\n" for w in code + [0] * (256 - len(code))))
    gen, _, _ = ref.generate(prompt, a.steps + a.n, a.seed, noise if sample else None)
    toks = prompt + gen
    stores = [(toks[len(prompt) + i] << 8) | ((len(prompt) + i + 1) & 255) for i in range(a.steps)]
    if a.n:
        stores.append((toks[-1] << 8) | (len(toks) & 255))
    stores.append(PASS)
    out("pico_lm.exp", "".join(f"{s:08x}\n" for s in stores))
    out("pico_lm.tok", "".join(f"{t:02x}\n" for t in toks))
    text = corpus.decode(toks)
    out("pico_lm.txt", text + "\n")
    out("pico_lm.pads.json", json.dumps(pads(a.nch, a.pad_x), indent=1) + "\n")
    out("pico_lm.labels.json", json.dumps(labels(ref, a.nch, a.prompt, len(toks), text), indent=1) + "\n")
    out("lmdisp.tv", disp_tv(a.nch, "the quick brown fox jumps over a lazy dog,.'!?"))
    out("lmdisp.pads.json", json.dumps(pads(a.nch, 8), indent=1) + "\n")
    out("lmdisp_row.pads.json", json.dumps(pads_row(a.nch, 8), indent=1) + "\n")
    print(f"model: {ref.nf} lookups, K {ref.k}, H {ref.h}, {ref.rows} first-layer rows (ROM 2^{ra} x {2 * ref.h}), "
          f"{ref.A.size + ref.U.size} ternary weights; clocks per symbol {ref.nf + 35}")
    print(f"firmware: {len(code)} words; {'sampler' if sample else 'arg max'}" + (f", temperature {a.temp}, noise {noise}" if sample else ""))
    print(f"text: \"{text}\"")
    print(font.show(toks[-a.nch:]))


if __name__ == "__main__":
    main()
