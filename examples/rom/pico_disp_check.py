"""Check a free run of pico_disp on its own clock generator (agni-pnr sim-world on the merged
schematic of tools/mc/clockgen.py): nothing but two levers drives the world.

    pico_disp_check.py TRACE --period P --high H --rise0 T [--exp pico_disp.exp] [--tv pico_disp.tv]

TRACE holds four samples per clock cycle k (T = the tick of the first rising edge at the clk
pad, from the lever tick + the generator's latency): T + kP - 1, T + kP, T + kP + H - 1 and
T + kP + H. Checked:

- clock: clk reads 0, 1, 1, 0 at those four ticks in every cycle, i.e. every rise comes exactly
  P after the last one and every pulse is exactly H wide. A trace that watched clk at every
  tick (`sim-world --watch clk`: a run that pauses the clock with its lever) is read by its
  own edges instead: the first rise at T, every pulse H wide, two rises P apart or more, and
  the four samples around every rise;
- display: read from the 84 segment pads one tick before each rising edge, as sign-off samples
  ports: the three pads of a segment agree, every digit is a decimal digit (or the reset
  pattern "----" / the power-up blank), trap stays low;
- values: after every release of resetn, the displayed values are the head of pico_disp.exp
  (0000, 0001, ...; from pico_prog.py, i.e. from the arithmetic);
- cycles: from the edge that takes resetn in, every cycle's pads equal the RTL vectors
  (pico_disp.tv) for as long as the vectors and the release last. resetn is flipped at an
  arbitrary tick, so the alignment is found, not assumed: the first or the second edge after
  the lever, or the last edge before it when the lever moves in the first ticks after that
  edge (the clock reaches the synchronizer's flop some ticks after it rises at the pad; the
  sign-off harness applies inputs later than that for the same reason);
- reset: when the lever goes off again the display is back at "----" from the fourth edge on;
- lamps: when the trace has them (export.output_lamps; sim-world samples them as lamp(<port>)),
  every lamp is lit exactly when its pad is powered, in every cycle.
"""
import argparse
import bisect
import re
import sys

SEG = {0b0111111: 0, 0b0000110: 1, 0b1011011: 2, 0b1001111: 3, 0b1100110: 4, 0b1101101: 5,
       0b1111101: 6, 0b0000111: 7, 0b1111111: 8, 0b1101111: 9, 0b1000000: "-", 0: " "}


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("trace")
    ap.add_argument("--period", type=int, required=True)
    ap.add_argument("--high", type=int, required=True)
    ap.add_argument("--rise0", type=int, required=True, help="tick of the first rising edge at the clk pad")
    ap.add_argument("--exp", default="pico_disp.exp")
    ap.add_argument("--tv", default="pico_disp.tv")
    a = ap.parse_args()

    ports, samples, levers, edges, end = [], {}, [], [], 0
    for line in open(a.trace):
        f = line.split()
        if f[:1] == ["ports"]:
            ports = f[1:]
        elif f[:1] == ["s"]:
            samples[int(f[1])] = f[2]
        elif f[:1] == ["l"]:
            levers.append((int(f[1]), f[2], int(f[3])))
        elif f[:1] == ["e"] and f[2] == "clk":
            edges.append((int(f[1]), int(f[3])))
        elif f[:2] == ["#", "sim-world"]:
            end = int(re.search(r"\((\d+) rt\)", line).group(1))
    col = {n: i for i, n in enumerate(ports)}
    P, H, T = a.period, a.high, a.rise0
    errors = []

    # R[k] = the tick of rising edge k at the clk pad
    if edges:
        # clk watched at every tick: the edges are where the world put them
        if edges[0] != (0, 0):
            errors.append(f"clock: clk is not low at tick 0 ({edges[0]})")
        rises = [t for t, v in edges[1:] if v == 1]
        falls = {t for t, v in edges[1:] if v == 0}
        whole = [r for r in rises if r + H <= end]             # the last pulse may run into the end of the trace
        width = [r for r in whole if min((f for f in falls if f > r), default=None) != r + H]
        gaps = [b - c for b, c in zip(rises[1:], rises)]
        unsampled = [r for r in whole if any(r + d not in samples for d in (-1, 0, H - 1, H))]
        if rises[:1] != [T]:
            errors.append(f"clock: the first rise is at {rises[:1]}, want {T}")
        if width:
            errors.append(f"clock: {len(width)} pulses are not {H} rt wide, first at {width[0]}")
        if any(g < P for g in gaps):
            errors.append(f"clock: two rises {min(gaps)} rt apart, less than the period {P}")
        if unsampled:
            errors.append(f"clock: {len(unsampled)} rises without their four samples, first at {unsampled[0]}")
        R = [r for r in whole if r not in set(unsampled)]
        longer = [g for g in gaps if g > P]
        how = (f"clk watched at every tick: {len(rises)} rises, the first at {rises[0] if rises else None}, "
               f"{len(whole) - len(width)} of {len(whole)} pulses {H} rt wide; rise to rise {P}: {gaps.count(P)}x, "
               f"longer (the clock lever was off): {len(longer)}x" + (f" ({min(longer)} .. {max(longer)} rt)" if longer else "")
               + f", shorter: {sum(g < P for g in gaps)}x; 0 / 1 / 1 / 0 around the edge")
    else:
        R = []
        while all(T + len(R) * P + d in samples for d in (-1, 0, H - 1, H)):
            R.append(T + len(R) * P)
        how = f"rise at {T} + k x {P}, fall {H} later"
    n = len(R)

    def edge_from(t):      # the first edge at or after tick t
        return bisect.bisect_left(R, t)

    def edge_to(t):        # the last edge at or before tick t (-1: none)
        return bisect.bisect_right(R, t) - 1

    def phase(t):          # ticks since the last edge
        return (t - R[max(edge_to(t), 0)]) % P

    # clock: four ticks per cycle
    bad_clk = [k for k in range(n)
               if [samples[R[k] + d][col["clk"]] for d in (-1, 0, H - 1, H)] != ["0", "1", "1", "0"]]
    if bad_clk:
        errors.append(f"clock: {len(bad_clk)} cycles off the waveform, first cycle {bad_clk[0]}")
    print(f"clock: {n} cycles sampled; {how}: "
          + ("every cycle" if not bad_clk else f"WRONG in {len(bad_clk)} cycles"))

    # pads one tick before each edge: world[k] = the outputs after edge k
    def pads(k):
        return samples[R[k + 1] - 1]

    def display(s):
        out = ""
        for d in (3, 2, 1, 0):
            v = 0
            for sg in range(7):
                bits = {s[col[f"seg[{3 * (7 * d + sg) + c}]"]] for c in range(3)}
                if len(bits) != 1:
                    return None
                v |= int(bits.pop()) << sg
            if v not in SEG:
                return None
            out += str(SEG[v])
        return out

    shown = [display(pads(k)) for k in range(n - 1)]
    bad = [k for k, v in enumerate(shown) if v is None or v.strip("0123456789") not in ("", "----", "    ")]
    if bad:
        errors.append(f"display: {len(bad)} cycles do not show four digits on three equal pads each, first cycle {bad[0]}")
    trap = [k for k in range(n - 1) if pads(k)[col["trap"]] != "0"]
    if trap:
        errors.append(f"trap high in {len(trap)} cycles, first {trap[0]}")

    # lamps (export.output_lamps): what a player sees is what the pads carry
    lamps = sorted(p[5:-1] for p in ports if p.startswith("lamp("))
    unseen = [nm for nm in lamps if nm not in col]   # a lamp under a lever (export.input_lamps): levers are not sampled
    lamps = [nm for nm in lamps if nm in col]
    if unseen:
        print(f"lamps: {len(unseen)} lamps under ports the trace does not sample ({', '.join(unseen[:4])}): not compared")
    if lamps:
        wrong, seen = 0, {}
        for k in range(n - 1):
            s = pads(k)
            for nm in lamps:
                v = s[col[f"lamp({nm})"]]
                wrong += v != s[col[nm]]
                seen.setdefault(nm, set()).add(v)
        both = sum(1 for nm in lamps if seen[nm] == {"0", "1"})
        if wrong:
            errors.append(f"lamps: {wrong} lamp states differ from their pads")
        missing = [f"seg[{i}]" for i in range(84) if f"seg[{i}]" not in lamps]
        if missing:
            errors.append(f"lamps: {len(missing)} segment pads have no lamp, first {missing[0]}")
        print(f"lamps: {len(lamps)} lamps under the output pads, each lit exactly when its pad is powered in all "
              f"{n - 1} cycles: {'yes' if not wrong else 'NO'}; {both} seen both lit and dark")

    exp = [l.strip() for l in open(a.exp) if l.strip()]
    tv_out, tv_in = [], []
    for line in open(a.tv):
        if "|" not in line or line.startswith("#"):
            continue
        i, o = line.split("|")
        tv_in.append(i.split()[0])
        tv_out.append(o.split())
    names = [f"seg[{b}]" for b in range(83, -1, -1)] + ["trap"]
    first1 = tv_in.index("1")  # the vector cycle whose edge takes resetn = 1 in

    # one episode per resetn release: up to the next time the lever goes off (or the end)
    rst = [(t, v) for t, name, v in levers if name == "resetn"]
    episodes = [(t, next((u for u, w in rst if w == 0 and u > t), None)) for t, v in rst if v == 1]
    if not episodes:
        errors.append("resetn was never released")
    took, lead, n_values, n_cycles, hist, before = {}, {}, 0, 0, {}, []
    for e, (release, stop) in enumerate(episodes):
        kr = edge_from(release)                           # first edge at or after the lever
        k1 = n - 1 if stop is None else min(n - 1, edge_to(stop))  # cycles whose pads are read before the lever goes off
        tag = f"episode {e} (resetn on at {release}, phase {phase(release)})"
        # the displayed values against the arithmetic
        seq, at = [], []
        for k in range(kr, k1):
            v = shown[k]
            if v is not None and v.isdigit() and (not seq or v != seq[-1]):
                seq.append(v)
                at.append(k)
        wrong = [i for i, v in enumerate(seq) if i >= len(exp) or v != exp[i]]
        if wrong:
            errors.append(f"{tag}: value {wrong[0]} is {seq[wrong[0]]}, want {exp[wrong[0]] if wrong[0] < len(exp) else '?'}")
        if not seq:
            errors.append(f"{tag}: the display never left reset")
            continue
        n_values += len(seq)
        for b, c in zip(at[1:], at):
            hist[b - c] = hist.get(b - c, 0) + 1
        # cycle by cycle against the RTL vectors, from the edge that takes resetn in
        match = None
        for j in range(max(kr - 1, 0), kr + 4):
            cmp = 0
            for k in range(j, k1):
                c = k - j + first1
                if c >= len(tv_out):
                    break
                sm = pads(k)
                if any(w != "x" and w != sm[col[nm]] for w, nm in zip(tv_out[c], names)):
                    cmp = -1
                    break
                cmp += 1
            if cmp > 0:
                match = (j, cmp)
                break
        if match is None:
            errors.append(f"{tag}: no alignment of the run with the RTL vectors")
            continue
        took[match[0] - kr] = took.get(match[0] - kr, 0) + 1
        if match[0] < kr:
            before.append(release - R[match[0]])   # how long after that edge (at the pad) the lever moved
        lead[at[0] - match[0] + 1] = lead.get(at[0] - match[0] + 1, 0) + 1
        n_cycles += match[1]
        # back in reset: "----" from the fourth edge after the lever went off until the next release
        if stop is not None:
            nxt = min([t for t, _ in episodes if t > stop], default=None)
            k2 = n - 1 if nxt is None else min(n - 1, edge_to(nxt))
            late = [k for k in range(edge_from(stop) + 3, k2) if shown[k] != "----"]
            if late:
                errors.append(f"{tag}: resetn off at {stop}, but cycle {late[0]} shows {shown[late[0]]!r}")
        if len(episodes) == 1:
            i = max(edge_to(release), 0)
            print(f"display: resetn lever on at tick {release} (cycle {i + (release - R[i]) / P:.2f}); {len(seq)} values "
                  f"{seq[0]} .. {seq[-1]} = the head of {a.exp}: {'yes' if not wrong else 'NO'}")
    if episodes:
        print(f"reset: {len(episodes)} release(s) of the resetn lever at clock phases "
              f"{min(phase(t) for t, _ in episodes)}..{max(phase(t) for t, _ in episodes)} of {P}; taken in by the "
              f"first / second edge after the lever {took.get(0, 0)} / {took.get(1, 0)} times"
              + (f", by the edge before it {len(before)} times (the lever {min(before)} to {max(before)} rt after that edge at the pad)"
                 if before else "") + "; first value 0000 "
              + ", ".join(f"{k} edges after that edge ({v}x)" for k, v in sorted(lead.items())))
        print(f"values: {n_values} displayed values, all the head of {a.exp}; cycles between updates {dict(sorted(hist.items()))}")
        print(f"cycles: {n_cycles} cycles equal {a.tv} pad for pad, from the edge that takes resetn in")
    for e in errors:
        print("FAIL " + e)
    print("FREE RUN " + ("PASS" if not errors else "FAIL"))
    sys.exit(1 if errors else 0)


if __name__ == "__main__":
    main()
