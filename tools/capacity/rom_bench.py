#!/usr/bin/env python3
"""Lever script and check for a world of ROM macros (capacity bench, docs/capacity.md).

    rom_bench.py events --hex ROM.hex --words W --copies N --check K [--period 544 --high 146]
                        [--idle I --read R --hold H --one O] -o EVENTS [--expect EXPECT]
    rom_bench.py check TRACE EXPECT

The world is N copies of one ROM macro (`agni-pnr rom-schem`, `sim-world --tile`), each with
its own levers C and A[i]. The script clocks them the way a chip would (one read per period)
in four stretches, so one run gives the rate at four activity levels:

    idle   I periods   no lever moves
    read   R periods   every copy is clocked and gets a new address every period
    hold   H periods   every copy is clocked, the addresses stand still
    one    O periods   only copy K is clocked, with a new address every period

EXPECT lists, for copy K, the tick just before each rising edge and the word the outputs must
show there (the word addressed one period earlier); `check` compares a `sim-world
--trace-copy K --sample ...` trace with it. `events` prints the --lap and --sample arguments.
"""
import argparse
import sys


def lfsr_addrs(n, words, seed=0x2545F491):
    """n pseudo-random addresses; consecutive ones differ in about half their bits."""
    x, out = seed, []
    for _ in range(n):
        x ^= (x << 13) & 0xFFFFFFFF
        x ^= x >> 17
        x ^= (x << 5) & 0xFFFFFFFF
        out.append(x % words)
    return out


def cmd_events(a):
    data = [int(w, 16) for w in open(a.hex).read().split()]
    data = [data[i % len(data)] for i in range(a.words)]
    abits = a.words.bit_length() - 1
    P, H, lead = a.period, a.high, a.lead
    t0 = a.idle * P + P                     # first rising edge
    n_read, n_hold, n_one = a.read, a.hold, a.one
    cycles = n_read + n_hold + n_one
    addrs = lfsr_addrs(cycles, a.words)
    ev, expect = [], []
    cur = {c: 0 for c in range(a.copies)}   # address levers, as a number, per copy

    def set_addr(t, copy, addr):
        who = "*" if copy is None else f"c{copy}"
        old = cur[0 if copy is None else copy]
        for i in range(abits):
            if (old ^ addr) >> i & 1:
                ev.append((t, f"{who}.A[{i}]", addr >> i & 1))
        for c in (range(a.copies) if copy is None else [copy]):
            cur[c] = addr

    last = None
    for k in range(cycles):
        rise = t0 + k * P
        phase = "read" if k < n_read else "hold" if k < n_read + n_hold else "one"
        if phase == "read":
            set_addr(rise - lead, None, addrs[k])
        elif phase == "one":
            set_addr(rise - lead, a.check, addrs[k])
        who = f"c{a.check}" if phase == "one" else "*"
        ev.append((rise, f"{who}.C", 1))
        ev.append((rise + H, f"{who}.C", 0))
        if last is not None:
            expect.append((rise - 1, data[last]))
        last = cur[a.check]
    end = t0 + cycles * P
    expect.append((end - 1, data[last]))
    with open(a.out, "w", newline="\n") as f:
        f.write(f"# rom_bench.py: {a.copies} copies, period {P}, high {H}; idle {a.idle}, read {n_read}, "
                f"hold {n_hold}, one {n_one} periods; first rise {t0}\n")
        for t, name, v in sorted(ev, key=lambda e: e[0]):
            f.write(f"{t} {name} {v}\n")
    if a.expect:
        with open(a.expect, "w", newline="\n") as f:
            for t, w in expect:
                f.write(f"{t} {w:x}\n")
    # the stretches, each measured from two periods after it starts
    r_end, h_end = t0 + n_read * P, t0 + (n_read + n_hold) * P
    laps = [a.idle * P, t0 + 2 * P, r_end, r_end + 2 * P, h_end, h_end + 2 * P, end]
    print(f"TICKS={end}")
    print("LAPS=" + ",".join(str(x) for x in laps))
    print(f"SAMPLE={t0 + P - 1}:{P}:{cycles}")
    print("# laps: idle | (skip) | read | (skip) | hold | (skip) | one")


def cmd_check(a):
    want = {int(t): int(w, 16) for t, w in (line.split() for line in open(a.expect))}
    ports, got = [], {}
    for line in open(a.trace):
        f = line.split()
        if f[:1] == ["ports"]:
            ports = f[1:]
        elif f[:1] == ["s"]:
            got[int(f[1])] = f[2]
    col = {n: i for i, n in enumerate(ports)}
    pre = a.prefix
    bits = sum(1 for n in ports if n.startswith(pre + "D["))
    bad = missing = unread = 0
    for t, w in sorted(want.items()):
        if t not in got:
            missing += 1
            continue
        s = got[t]
        if any(s[col[f"{pre}D[{i}]"]] == "x" for i in range(bits)):
            unread += 1
            continue
        v = sum(int(s[col[f"{pre}D[{i}]"]]) << i for i in range(bits))
        if v != w:
            bad += 1
            if bad <= 5:
                print(f"  tick {t}: read {v:x}, want {w:x}")
    n = len(want)
    ok = bad == 0 and missing == 0 and unread == 0 and n > 0
    print(f"ROM reads: {n - bad - missing - unread} of {n} words equal the contents ({bits} bits each)"
          + (f", {missing} not sampled" if missing else "") + (f", {unread} not readable" if unread else ""))
    print("ROM CHECK PASS" if ok else "ROM CHECK FAIL")
    sys.exit(0 if ok else 1)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    e = sub.add_parser("events")
    e.add_argument("--hex", required=True)
    e.add_argument("--words", type=int, required=True)
    e.add_argument("--copies", type=int, required=True)
    e.add_argument("--check", type=int, required=True)
    e.add_argument("--period", type=int, default=544)
    e.add_argument("--high", type=int, default=146)
    e.add_argument("--lead", type=int, default=20, help="address change, rt before the rising edge")
    e.add_argument("--idle", type=int, default=100)
    e.add_argument("--read", type=int, default=100)
    e.add_argument("--hold", type=int, default=100)
    e.add_argument("--one", type=int, default=100)
    e.add_argument("-o", "--out", required=True)
    e.add_argument("--expect")
    c = sub.add_parser("check")
    c.add_argument("trace")
    c.add_argument("expect")
    c.add_argument("--prefix", default="", help="the copy's port prefix in a trace of every copy, e.g. c3.")
    a = ap.parse_args()
    {"events": cmd_events, "check": cmd_check}[a.cmd](a)


if __name__ == "__main__":
    main()
