#!/usr/bin/env python3
"""Check a free run of the LM chip on its own clock generator: nothing but two levers (the
clock's `run`, the chip's `resetn`) drives the world.

    lm_free_check.py TRACE --period P --rise0 T [--tv pico_lm.tv] [--tok pico_lm.tok]

TRACE is a `sim-world` trace (branch cpu-display, docs/vanilla_clock.md) with two samples per
clock cycle k: T + kP - 1 and T + kP, where T is the tick of the first rising edge at the clk
pad. Checked:

- clock: clk reads 0 at T + kP - 1 and 1 at T + kP in every cycle;
- cycles: from the edge that takes resetn in, every port of every cycle (read one tick before
  the next rising edge, as sign-off reads ports) equals the RTL vectors pico_lm.tv, the 280
  lamp pads included. resetn is flipped at an arbitrary tick, so the alignment is found (one
  of the first edges after the lever), not assumed;
- lamps: every lamp block is lit exactly when its pad is powered (when the trace has them);
- text: the symbols read back from the `tok` / `ntok` pads are pico_lm.tok, and the lamps
  at the end spell its last 8 symbols (decoded with font.py).
"""
import argparse
import sys

import corpus
import font


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("trace")
    ap.add_argument("--period", type=int, required=True)
    ap.add_argument("--rise0", type=int, required=True, help="tick of the first rising edge at the clk pad")
    ap.add_argument("--tv", default="pico_lm.tv")
    ap.add_argument("--tok", default="pico_lm.tok")
    a = ap.parse_args()

    ports, samples, levers = [], {}, []
    for line in open(a.trace):
        f = line.split()
        if f[:1] == ["ports"]:
            ports = f[1:]
        elif f[:1] == ["s"]:
            samples[int(f[1])] = f[2]
        elif f[:1] == ["l"]:
            levers.append((int(f[1]), f[2], int(f[3])))
    col = {n: i for i, n in enumerate(ports)}
    P, T = a.period, a.rise0
    fails = []

    def check(ok, text):
        if not ok:
            fails.append(text)

    # clock
    n = 0
    while T + n * P in samples and T + n * P - 1 in samples:
        n += 1
    bad = [k for k in range(n) if samples[T + k * P - 1][col["clk"]] != "0" or samples[T + k * P][col["clk"]] != "1"]
    check(n > 0 and not bad, f"clock: {len(bad)} of {n} edges are not at T + kP (first {bad[:3]})")
    print(f"clock: {n} rising edges, each exactly {P} rt after the last")

    # vectors: line i = the ports after edge i, read 1 rt before edge i + 1
    outs, vec = [], []
    for line in open(a.tv):
        if line.startswith("outputs:"):
            outs = line.split()[1:]
        elif line[:1] in "01":
            ins, o = line.split("|")
            vec.append((ins.split(), o.split()))
    rst = sum(1 for i, _ in vec if i[0] == "0")
    on = [t for t, name, v in levers if name == "resetn" and v == 1]
    check(len(on) == 1, "resetn: expected one release")
    k_first = -(-(on[0] - T) // P)               # the first edge at or after the lever
    best = None
    for k0 in range(k_first, k_first + 4):
        diff = cyc = 0
        for m in range(len(vec) - rst):
            t = T + (k0 + m + 1) * P - 1
            if t not in samples:
                break
            s = samples[t]
            cyc += 1
            diff += any(w != "x" and s[col[name]] != w for name, w in zip(outs, vec[rst + m][1]))
        if best is None or diff < best[0]:
            best = (diff, cyc, k0)
    diff, cyc, k0 = best
    check(diff == 0 and cyc == len(vec) - rst, f"cycles: {diff} of {cyc} differ from {a.tv} ({len(vec) - rst} wanted)")
    print(f"cycles: {cyc - diff} of {cyc} equal {a.tv} port for port ({len(outs)} ports), from edge {k0} "
          f"({k0 * P + T - on[0]} rt after the resetn lever)")

    # lamps
    lamps = [(col[f"lamp({p})"], col[p]) for p in outs if f"lamp({p})" in col]
    if lamps:
        bad = sum(1 for m in range(cyc) for li, pi in lamps
                  if samples[T + (k0 + m + 1) * P - 1][li] != samples[T + (k0 + m + 1) * P - 1][pi])
        check(bad == 0, f"lamps: {bad} lamp samples differ from their pad")
        print(f"lamps: {len(lamps)} lamps lit exactly when their pad is powered in {cyc} cycles")

    # text
    def bus(s, name, w):
        return sum(int(s[col[f"{name}[{i}]"]]) << i for i in range(w))
    want = [int(x, 16) for x in open(a.tok).read().split()]
    got, last = [], 0
    for m in range(cyc):
        s = samples[T + (k0 + m + 1) * P - 1]
        if bus(s, "ntok", 8) != last:
            last = bus(s, "ntok", 8)
            got.append(bus(s, "tok", 5))
    check(got == want, f"text: {len(got)} symbols read, {len(want)} wanted")
    s = samples[T + (k0 + cyc) * P - 1]
    nch = sum(1 for p in col if p.startswith("px[")) // 35
    line = []
    for ch in range(nch):
        g = sum(int(s[col[f"px[{35 * ch + i}]"]]) << i for i in range(35))
        line.append(font.GLYPHS.index(g) if g in font.GLYPHS else -1)
    shown = "".join(corpus.VOCAB[t] if t >= 0 else "#" for t in line)
    check(line == want[-nch:], f"lamps at the end: \"{shown}\"")
    print(f"text: \"{corpus.decode(got)}\"")
    print(f"lamps at the end: \"{shown}\"")
    for f in fails:
        print("FAIL", f)
    print("FREE RUN PASS" if not fails else "FREE RUN FAIL")
    sys.exit(1 if fails else 0)


if __name__ == "__main__":
    main()
