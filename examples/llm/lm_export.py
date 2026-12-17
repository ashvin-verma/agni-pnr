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

  python lm_export.py model.npz [--prompt "alice "] [--n 24] [--steps 2] [--greedy] [--temp 0.6]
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
PITCH = (4, 4)          # lamp pitch (x, z)
GAP = 4                 # extra columns between two characters
PAD_BOTTOM_Z = -13      # the glyphs' bottom row (the port row is at z -5)
PASS = 123456789


def out(name, text):
    with open(os.path.join(HERE, name), "w", newline="\n") as f:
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
    k = max(ref.k, nch)          # the context register also feeds the lamp line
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


def pads(nch, x0, pitch=PITCH, gap=GAP, bottom=PAD_BOTTOM_Z, port="px"):
    """place.pads of the lamp field: character ch, row r (0 = top), column c (0 = west)."""
    px, pz = pitch
    p = {}
    for ch in range(nch):
        for r in range(7):
            for c in range(5):
                p[f"{port}[{35 * ch + 5 * r + c}]"] = [x0 + ch * (5 * px + gap) + c * px, bottom - (6 - r) * pz]
    return p


def field_width(nch, pitch=PITCH, gap=GAP):
    return nch * (5 * pitch[0] + gap) - gap - (pitch[0] - 1)


def disp_tv(nch, text):
    """Vectors of the display unit test (lmdisp.v), from the font table: a symbol pushed in
    vector k is in the register after edge k and on the lamps after edge k + 1."""
    ins = ["resetn", "ld"] + [f"t[{i}]" for i in range(4, -1, -1)]
    outs = [f"px[{i}]" for i in range(35 * nch - 1, -1, -1)]
    lines = ["# lmdisp: written by lm_export.py from the font table", "clock: clk", "inputs: " + " ".join(ins),
             "outputs: " + " ".join(outs)]
    syms = None                 # the symbol register, [0] = newest; None = unknown

    def cyc(resetn, ld, t):
        nonlocal syms
        if syms is None:
            lamps = ["x"] * (35 * nch)
        else:
            v = sum(font.GLYPHS[s] << (35 * (nch - 1 - i)) for i, s in enumerate(syms))
            lamps = [str((v >> i) & 1) for i in range(35 * nch - 1, -1, -1)]
        if not resetn:
            syms = [corpus.SPACE] * nch
        elif ld:
            syms = [t] + syms[:-1]
        bits = [resetn, ld] + [(t >> i) & 1 for i in range(4, -1, -1)]
        lines.append(" ".join(map(str, bits)) + " | " + " ".join(lamps))
    for _ in range(3):
        cyc(0, 0, 0)
    for t in corpus.encode(text):
        cyc(1, 1, t)
        cyc(1, 0, 31 - t)
    for _ in range(3):
        cyc(1, 0, 0)
    return "\n".join(lines) + "\n"


def labels(ref, nch, prompt_text, n_total, text):
    return {
        "title": "LM chip: a neural network writes text",
        "desc": f"picorv32 + a ternary character model ({ref.A.size + ref.U.size} weights in ROM). RESET off for 4 clocks, then on, "
                f"and run the clock: the lamps show the last {nch} symbols. Prompt \"{prompt_text}\", then it writes on.",
        "groups": {"clk": "CLOCK", "resetn": "RESET (off = reset)", "out": "OUT (check points)", "nstores": "stores",
                   "tok": "symbol (5 bits)", "ntok": "symbols written"},
        "areas": {f"the last {nch} symbols": ["px[*"]},
        "ports": {"clk": "clock: one on/off = one step", "resetn": "off = reset, on = run", "trap": "CPU trap"},
    }


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("model")
    ap.add_argument("--prompt", default="alice ")
    ap.add_argument("--n", type=int, default=24, help="symbols written in one go")
    ap.add_argument("--steps", type=int, default=2, help="symbols written one at a time first (each checked through OUT)")
    ap.add_argument("--greedy", action="store_true", help="arg max instead of the sampler")
    ap.add_argument("--temp", type=float, default=0.6, help="sampler temperature")
    ap.add_argument("--seed", type=lambda s: int(s, 0), default=lm_ref.LFSR_RESET)
    ap.add_argument("--nch", type=int, default=NCH)
    ap.add_argument("--pad-x", type=int, default=None, help="west end of the lamp field (placement x)")
    a = ap.parse_args()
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
    x0 = a.pad_x if a.pad_x is not None else 0
    out("pico_lm.pads.json", json.dumps(pads(a.nch, x0), indent=1) + "\n")
    out("pico_lm.labels.json", json.dumps(labels(ref, a.nch, a.prompt, len(toks), text), indent=1) + "\n")
    out("lmdisp.tv", disp_tv(a.nch, "the quick brown fox jumps over a lazy dog,.'!?"))
    out("lmdisp.pads.json", json.dumps(pads(a.nch, x0), indent=1) + "\n")
    print(f"model: {ref.nf} lookups, K {ref.k}, H {ref.h}, {ref.rows} first-layer rows (ROM 2^{ra} x {2 * ref.h}), "
          f"{ref.A.size + ref.U.size} ternary weights; clocks per symbol {ref.nf + 35}")
    print(f"firmware: {len(code)} words; {'sampler' if sample else 'arg max'}" + (f", temperature {a.temp}, noise {noise}" if sample else ""))
    print(f"text: \"{text}\"")
    print(font.show(toks[-a.nch:]))


if __name__ == "__main__":
    main()
