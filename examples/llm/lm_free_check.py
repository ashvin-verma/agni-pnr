#!/usr/bin/env python3
"""Check a free run of the LM chip on its own clock generator: nothing but two levers (the
clock's `run`, the chip's `resetn`) drives the world.

    lm_free_check.py TRACE --period P --rise0 T --ports SIDECAR [--tv pico_lm.tv] [--tok pico_lm.tok]
                     [--work A-B[,A-B...]]                     the long run
    lm_free_check.py TRACE --period P --rise0 T --ports SIDECAR [--tv pico_lm.tv] --sweep E
                                                               the reset lever at every phase

TRACE is a `sim-world` trace (docs/vanilla_clock.md) with two samples per clock cycle k:
T + kP - 1 and T + kP, where T is the tick of the first rising edge at the clk pad. SIDECAR is
the ports sidecar of the schematic that was run. Checked in both modes:

- clock: clk reads 0 at T + kP - 1 and 1 at T + kP in every cycle;
- lamps: every lamp of the sidecar has a `lamp(<port>)` column in the trace and is lit exactly
  when its pad is powered. A trace without lamp columns, or with fewer of them than the sidecar
  has lamps, FAILS: the number of lamps checked has to be the number of lamps of the build.

The long run (one release of resetn):

- cycles: from the edge that takes resetn in, every port of every cycle (read one tick before
  the next rising edge, as sign-off reads ports) equals the RTL vectors pico_lm.tv, the 280
  lamp pads included. The alignment is found (an edge next to the lever), not assumed;
- text: the symbols read back from the `tok` / `ntok` pads are pico_lm.tok, and the lamps
  at the end spell its last 8 symbols (decoded with font.py);
- --work A-B: the tick windows torch burnout was measured over (the whole run through redpiler's
  turn-off log, or windows on the interpreted engine).
  One of them has to hold the chip at work: a whole symbol computed inside it (two symbols
  in the window, the second ENGINE_CLOCKS or more after the first: the engine takes NF + 35
  clocks, the CPU pushes prompt symbols 11 apart) and a lamp changing. The reset and the wait
  for the prompt do not count.

The reset sweep (--sweep E: E releases of resetn, the lever off again before the next one):

- every release is taken in at the edge before the lever, at the first edge after it or one
  edge later, and from there every port of every cycle equals the vectors until the lever
  goes off again: --min-cycles of them at least (35 = the first prompt symbol, in cycle 32,
  and its glyph on the lamps, in cycle 33);
- the E releases are at E different phases of the clock (all of them when E = P).
"""
import argparse
import json
import sys

import corpus
import font

ENGINE_CLOCKS = 36      # fewest clocks from one symbol to the next when the engine computes it


def finish(fails, what="FREE RUN"):
    for f in fails:
        print("FAIL", f)
    print(f"{what} PASS" if not fails else f"{what} FAIL")
    sys.exit(1 if fails else 0)


def spans(ps):
    """[3, 4, 5, 9] -> '3..5, 9'"""
    if not ps:
        return "none"
    ps, runs, lo = sorted(ps), [], None
    for i, p in enumerate(ps):
        if lo is None:
            lo = p
        if i + 1 == len(ps) or ps[i + 1] != p + 1:
            runs.append(f"{lo}" if lo == p else f"{lo}..{p}")
            lo = None
    return ", ".join(runs)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("trace")
    ap.add_argument("--period", type=int, required=True)
    ap.add_argument("--rise0", type=int, required=True, help="tick of the first rising edge at the clk pad")
    ap.add_argument("--ports", required=True, help="ports sidecar of the schematic that was run: its lamps are the lamps to check")
    ap.add_argument("--tv", default="pico_lm.tv")
    ap.add_argument("--tok", default="pico_lm.tok")
    ap.add_argument("--work", default="", help="A-B[,A-B...]: the tick windows torch burnout was measured over; one must hold the chip writing")
    ap.add_argument("--sweep", type=int, default=0, help="E: the trace is a reset sweep of E releases")
    ap.add_argument("--min-cycles", type=int, default=35, help="sweep: cycles compared after each release, at least")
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
    what = "RESET SWEEP" if a.sweep else "FREE RUN"
    fails = []

    def check(ok, text):
        if not ok:
            fails.append(text)
        return ok

    # clock
    if not check("clk" in col, "clock: the trace has no clk column"):
        finish(fails, what)
    n = 0
    while T + n * P in samples and T + n * P - 1 in samples:
        n += 1
    bad = [k for k in range(n) if samples[T + k * P - 1][col["clk"]] != "0" or samples[T + k * P][col["clk"]] != "1"]
    if check(n > 0 and not bad, f"clock: {len(bad)} of {n} edges are not at T + kP (first {bad[:3]})"):
        print(f"clock: {n} rising edges, each exactly {P} rt after the last")

    # vectors: line i = the ports after edge i, read 1 rt before edge i + 1
    outs, vec = [], []
    for line in open(a.tv):
        if line.startswith("outputs:"):
            outs = line.split()[1:]
        elif line[:1] in ("0", "1"):
            ins, o = line.split("|")
            vec.append((ins.split(), o.split()))
    rst = sum(1 for i, _ in vec if i[0] == "0")
    run_vec = [o for _, o in vec[rst:]]
    missing = [p for p in outs if p not in col]
    if not check(run_vec and not missing,
                 f"ports: {len(run_vec)} vectors after reset; {len(missing)} of {len(outs)} vector ports are not in the trace (first {missing[:3]})"):
        finish(fails, what)
    ocol = [col[p] for p in outs]

    def compare(k0, t_end, limit):
        """Vector cycle m against the sample one tick before edge k0 + m + 1, while that sample
        lies before t_end. -> (cycles that differ, cycles compared)"""
        diff = cyc = 0
        for m in range(min(limit, len(run_vec))):
            t = T + (k0 + m + 1) * P - 1
            if t >= t_end or t not in samples:
                break
            s = samples[t]
            cyc += 1
            diff += any(w != "x" and s[c] != w for c, w in zip(ocol, run_vec[m]))
        return diff, cyc

    def align(t_on, t_end, cands, limit=1 << 60):
        """The edge that takes the release in: the candidate (relative to the first edge at or
        after the lever) with the fewest differing cycles. -> (differ, compared, edge, candidate)"""
        k_first = -(-(t_on - T) // P)
        best = None
        for d in cands:
            diff, cyc = compare(k_first + d, t_end, limit)
            if best is None or (diff, -cyc) < (best[0], -best[1]):
                best = (diff, cyc, k_first + d, d)
        return best

    # lamps: the sidecar says how many there are, and all of them have to be in the trace
    side = json.load(open(a.ports)).get("lamps", {})
    lamps = [(col[f"lamp({p})"], col[p]) for p in sorted(side) if f"lamp({p})" in col and p in col]
    px_no_lamp = [p for p in outs if p.startswith("px[") and p not in side]
    check(len(side) > 0, f"lamps: the sidecar {a.ports} lists no lamps")
    check(not px_no_lamp, f"lamps: {len(px_no_lamp)} pads of the lamp line have no lamp in the sidecar (first {px_no_lamp[:3]})")
    check(len(lamps) == len(side),
          f"lamps: the trace has lamp columns for {len(lamps)} of the sidecar's {len(side)} lamps; the others are not checked")

    def lamp_bad(k0, cyc):
        return sum(1 for m in range(cyc) for li, pi in lamps
                   if samples[T + (k0 + m + 1) * P - 1][li] != samples[T + (k0 + m + 1) * P - 1][pi])

    ons = [t for t, name, v in levers if name == "resetn" and v == 1]
    offs = [t for t, name, v in levers if name == "resetn" and v == 0]

    if a.sweep:
        check(len(ons) == a.sweep, f"sweep: {len(ons)} releases of resetn in the trace, {a.sweep} wanted")
        phases = [(t - T) % P for t in ons]
        check(len(set(phases)) == len(phases), f"sweep: {len(phases) - len(set(phases))} releases repeat a phase")
        if a.sweep >= P:
            check(set(phases) == set(range(P)), f"sweep: {len(set(phases))} of the clock's {P} phases covered")
        taken = {-1: [], 0: [], 1: []}
        badp, shortp, cycles, lbad, lchk = [], [], 0, 0, 0
        for t_on, ph in zip(ons, phases):
            later = [t for t in offs if t > t_on]
            diff, cyc, k0, d = align(t_on, min(later) if later else 1 << 60, (-1, 0, 1), 200)
            cycles += cyc
            if diff:
                badp.append((ph, diff, cyc))
            elif cyc < a.min_cycles:
                shortp.append((ph, cyc))
            else:
                taken[d].append(ph)
            lbad += lamp_bad(k0, cyc)
            lchk += cyc * len(lamps)
        check(not badp, f"sweep: {len(badp)} of {len(ons)} releases do not start the chip as the vectors do "
                        f"(phase, cycles that differ, cycles compared: {badp[:6]})")
        check(not shortp, f"sweep: {len(shortp)} releases have fewer than {a.min_cycles} cycles to compare (phase, cycles: {shortp[:6]})")
        check(lbad == 0, f"lamps: {lbad} lamp samples differ from their pad")
        print(f"sweep: {len(ons)} releases of resetn at {len(set(phases))} phases of the {P} rt clock; "
              f"{len(ons) - len(badp) - len(shortp)} start as the vectors do, {cycles} cycles compared port for port ({len(outs)} ports)")
        print(f"  taken in at the edge before the lever: {len(taken[-1])} (phases {spans(taken[-1])})")
        print(f"  at the first edge after it:            {len(taken[0])} (phases {spans(taken[0])})")
        print(f"  one edge later:                        {len(taken[1])} (phases {spans(taken[1])})")
        if lamps:
            print(f"lamps: {len(lamps)} of the sidecar's {len(side)} lamps, lit exactly when their pad is powered in {lchk - lbad} of {lchk} samples")
        finish(fails, what)

    if not check(len(ons) == 1, f"resetn: {len(ons)} releases, one wanted"):
        finish(fails, what)
    diff, cyc, k0, _ = align(ons[0], 1 << 60, (-1, 0, 1, 2))
    check(diff == 0 and cyc == len(run_vec), f"cycles: {diff} of {cyc} differ from {a.tv} ({len(run_vec)} wanted)")
    print(f"cycles: {cyc - diff} of {cyc} equal {a.tv} port for port ({len(outs)} ports), from edge {k0} "
          f"({k0 * P + T - ons[0]} rt after the resetn lever)")

    bad = lamp_bad(k0, cyc)
    check(bad == 0, f"lamps: {bad} lamp samples differ from their pad")
    if lamps:
        print(f"lamps: {len(lamps)} of the sidecar's {len(side)} lamps, lit exactly when their pad is powered in "
              f"{cyc * len(lamps) - bad} of {cyc * len(lamps)} samples ({cyc} cycles)")

    # text
    def bus(s, name, w):
        return sum(int(s[col[f"{name}[{i}]"]]) << i for i in range(w))
    want = [int(x, 16) for x in open(a.tok).read().split()]
    got, last, sym_at = [], 0, []
    for m in range(cyc):
        s = samples[T + (k0 + m + 1) * P - 1]
        if bus(s, "ntok", 8) != last:
            last = bus(s, "ntok", 8)
            got.append(bus(s, "tok", 5))
            sym_at.append(T + (k0 + m + 1) * P - 1)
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

    # the windows of the burnout measurement: is the chip at work in one of them?
    if a.work:
        lcols = [li for li, _ in lamps] or [col[p] for p in outs if p.startswith("px[")]
        working = 0
        for w in a.work.split(","):
            lo, hi = (int(x) for x in w.split("-"))
            ts = sorted(t for t in samples if lo <= t <= hi and (t - T + 1) % P == 0)
            syms = sum(1 for t in sym_at if lo <= t <= hi)
            whole = sum(1 for t0, t1 in zip(sym_at, sym_at[1:]) if lo <= t0 and t1 <= hi and t1 - t0 >= ENGINE_CLOCKS * P)
            changes = sum(1 for t0, t1 in zip(ts, ts[1:]) if any(samples[t0][c] != samples[t1][c] for c in lcols))
            working += whole > 0 and changes > 0
            print(f"burnout measured over {lo}-{hi}: {len(ts)} cycles, {syms} symbols enter, {whole} computed from start to end "
                  f"inside it, the lamps change {changes} times")
        check(working > 0, "burnout windows: none holds a whole symbol computed and a lamp changing: "
                           "the burnout measurement does not cover the chip at work")
    else:
        print("burnout windows: none given (--work); whether a burnout measurement covers the chip at work is NOT checked")
    finish(fails, what)


if __name__ == "__main__":
    main()
