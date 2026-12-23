"""The hold padding pass of src/sim/pad.rs in Python, on a full-route hold dump (`diag.hold_dump`), with
what-if variants (docs/hold_pad.md section 3.2). One pass over the nets in topological order with running
earliest / latest arrivals: every wire on a path that is too early for an endpoint is slowed by what the
path lacks (MODE=max, the pass; MODE=min: only what every endpoint below wants), within the setup slack of
everything it feeds. EXACT=1: exact per-net assignment for the capture pins instead of the greedy one.
python tools/hold/padplan.py dump.json [...]
python tools/hold/padplan.py --size dump.json [...]   how much delay of its own each capture pin needs (section 3.3)"""
import heapq, json, os, sys
from collections import defaultdict
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import holdlib as H

INF = 10**9
STRETCH = 3
EXACT = os.environ.get("EXACT", "0") == "1"
MODE = os.environ.get("MODE", "max")   # what a gate input wants: the most (max) or the least (min) any endpoint below it wants


def tree_assign(parent, cap, pins):
    """parent/cap per local repeater; pins = [(last local repeater or -1, want, allow)].
    Returns (x per repeater, pad per pin)."""
    n = len(parent)
    kids = [[] for _ in range(n)]
    at = [[] for _ in range(n)]
    order, stack = [], []
    for i in range(n):
        (kids[parent[i]].append(i) if parent[i] >= 0 else stack.append(i))
    for k, p in enumerate(pins):
        if p[0] >= 0:
            at[p[0]].append(k)
    while stack:
        i = stack.pop(); order.append(i); stack.extend(kids[i])
    mn = [INF] * n; ml = [INF] * n
    for i in reversed(order):
        a = b = INF
        for k in at[i]:
            a = min(a, max(pins[k][1], 0)); b = min(b, pins[k][2])
        for j in kids[i]:
            a = min(a, mn[j]); b = min(b, ml[j])
        mn[i], ml[i] = a, b
    x = [0] * n; given = [0] * n
    exact = None
    if EXACT:
        # hard wants (pins flagged hard): path sums S with want <= S <= allow at every pin, 0 <= S_i - S_parent <= cap_i.
        # L/U = the feasible interval of S at each repeater for everything below it.
        hard = [len(p) > 3 and p[3] for p in pins]
        ok = all(not (hard[k] and pins[k][0] < 0 and pins[k][1] > 0) for k in range(len(pins)))
        L = [0] * n; U = [INF] * n
        for i in reversed(order):
            lo, hi = 0, INF
            for k in at[i]:
                if hard[k]:
                    lo = max(lo, pins[k][1])
                hi = min(hi, pins[k][2])
            for j in kids[i]:
                lo = max(lo, L[j] - cap[j]); hi = min(hi, U[j])
            L[i], U[i] = lo, hi
            if lo > hi:
                ok = False
        if ok:
            for i in order:
                g = given[parent[i]] if parent[i] >= 0 else 0
                v = max(L[i], g)
                if v > g + cap[i] or v > U[i]:
                    ok = False; break
                given[i] = v; x[i] = v - g
        if ok:
            exact = True
        else:
            x = [0] * n; given = [0] * n
    if not exact:
      for i in order:
        g = given[parent[i]] if parent[i] >= 0 else 0
        if cap[i] > 0 and mn[i] < INF:
            x[i] = max(0, min(cap[i], mn[i] - g, ml[i] - g))
        given[i] = g + x[i]
    pad = [given[p[0]] if p[0] >= 0 else 0 for p in pins]
    short = sorted((k for k in range(len(pins)) if pins[k][1] > pad[k]), key=lambda k: (-(pins[k][1] - pad[k]), k))
    for k in short:
        i = pins[k][0]
        while i >= 0 and pins[k][1] > pad[k]:
            if cap[i] > x[i]:
                sub, st = [], [i]
                while st:
                    j = st.pop(); sub.extend(at[j]); st.extend(kids[j])
                room = min((pins[q][2] - pad[q] for q in sub), default=0)
                e = min(cap[i] - x[i], pins[k][1] - pad[k], room)
                if e > 0:
                    x[i] += e
                    for q in sub:
                        pad[q] += e
            i = parent[i]
    return x, pad


class Design:
    def __init__(self, D, priv=0, relax=0, priv_rt=0, priv_gate=False, priv_caps=None):
        self.D = D
        C = D["consts"]
        self.M = C["margin"]; self.floor = max(C["min_high"], C["macro_min_high"])
        clk = D["clk"]
        reps = [list(r) for r in D["reps"]]
        self.reps = reps
        self.relax = relax
        self.n0 = len(reps)
        if priv_rt:
            # up to `priv_rt` rt of delay of its own before every capture pin (new repeaters on the pin's own
            # branch, 1-4 rt each); with priv_gate before every gate input too
            D = dict(D); D["caps"] = [list(r) for r in D["caps"]]
            for r in D["caps"]:
                reps.append([r[2], r[9], 4 - priv_rt]); r[9] = len(reps) - 1
            if priv_gate:
                D["edges"] = [list(r) for r in D["edges"]]
                for r in D["edges"]:
                    reps.append([r[0], r[8], 4 - priv_rt]); r[8] = len(reps) - 1
            self.D = D
        if priv_caps is not None:
            # delay of its own per capture pin as the routed design has room for it: {"cell:port": rt}
            D = dict(D); D["caps"] = [list(r) for r in D["caps"]]
            for r in D["caps"]:
                c = priv_caps.get(f"{r[0]}:{r[1]}", 0)
                if c > 0:
                    reps.append([r[2], r[9], 4 - c]); r[9] = len(reps) - 1
            self.D = D
        if priv:
            # `priv` repeaters of its own before every capture pin (what an in-cell pad or a longer stub would give)
            D = dict(D); D["caps"] = [list(r) for r in D["caps"]]
            for r in D["caps"]:
                for _ in range(priv):
                    reps.append([r[2], r[9], 1]); r[9] = len(reps) - 1
            self.D = D
        # pins per net: (kind, w, last, extra)
        pins = defaultdict(list)
        for r in D["caps"]:
            pins[r[2]].append(("cap", r[4], r[9], (r[0], r[1], r[3], max(r[8], C["setup"]))))
        for r in D["edges"]:
            pins[r[0]].append(("gate", r[3], r[8], (r[1], r[2])))
        for r in D["outs"]:
            pins[r[0]].append(("out", r[2], r[4], None))
        for r in D["seq"]:
            pass
        self.clock_nets = set(D["clock_nets"])
        self.pins = pins
        # launchers
        self.e0 = {}; self.a0 = {}
        for cell, q, c2q, fall, late in D["launch"]:
            if fall:
                self.e0[q] = min(self.e0.get(q, INF), clk.get(cell, 0) + c2q)
            self.a0[q] = max(self.a0.get(q, -INF), clk.get(cell, 0) + late)
        self.in_nets = set(D["in_nets"])
        # topological order of nets over the gates
        succ = defaultdict(set); indeg = defaultdict(int)
        nets = set(pins) | set(self.e0) | set(self.a0) | self.in_nets
        for r in D["edges"]:
            nets.add(r[0]); nets.add(r[1])
            if r[1] not in succ[r[0]]:
                succ[r[0]].add(r[1]); indeg[r[1]] += 1
        self.seqdrv = set(self.a0)
        order = []; stack = [n for n in nets if indeg[n] == 0 or n in self.seqdrv or n in self.in_nets]
        seen = set(stack)
        indeg = dict(indeg)
        while stack:
            n = stack.pop(); order.append(n)
            for m in succ[n]:
                if m in seen:
                    continue
                indeg[m] -= 1
                if indeg[m] == 0:
                    seen.add(m); stack.append(m)
        self.order = order + [n for n in nets if n not in seen]      # loops last
        # repeaters per net, local trees
        by_net = defaultdict(list)
        for i, r in enumerate(reps):
            if r[0] >= 0:
                by_net[r[0]].append(i)
        self.by_net = by_net
        self.base()

    def forward(self, pad=None):
        """early (falling-launched, 1 rt per gate) and late (register / input launched, library delays) arrival per net"""
        e, ar, ai = dict(self.e0), dict(self.a0), {n: 0 for n in self.in_nets}
        for n in self.order:
            for k, (kind, w, last, ex) in enumerate(self.pins.get(n, ())):
                if kind != "gate":
                    continue
                p = pad.get((n, k), 0) if pad else 0
                st = STRETCH if p > 0 else 0
                m, lib = ex
                if m in self.seqdrv or m in self.in_nets:
                    continue
                if n in e:
                    e[m] = min(e.get(m, INF), e[n] + w + p + 1)
                if n in ar:
                    ar[m] = max(ar.get(m, -INF), ar[n] + w + p + st + lib)
                if n in ai:
                    ai[m] = max(ai.get(m, -INF), ai[n] + w + p + st + lib)
        return e, ar, ai

    def base(self):
        clk = self.D["clk"]
        e, ar, ai = self.forward()
        self.R0 = max((ar[n] + w + ex[3] - clk.get(ex[0], 0) for n, ps in self.pins.items() if n in ar for kind, w, last, ex in ps if kind == "cap"), default=-INF)
        self.I0 = max((ai[n] + w + ex[3] - clk.get(ex[0], 0) for n, ps in self.pins.items() if n in ai for kind, w, last, ex in ps if kind == "cap"), default=-INF)
        self.R00, self.I00 = self.R0, self.I0
        self.R0 += self.relax; self.I0 += self.relax
        self.C0 = max((ar[n] + w for n, ps in self.pins.items() if n in ar for kind, w, last, ex in ps if kind == "out"), default=-INF)
        self.O0 = max((ai[n] + w for n, ps in self.pins.items() if n in ai for kind, w, last, ex in ps if kind == "out"), default=-INF)
        # required late arrival at every net's driver pin (register-launched, input-launched)
        Qr, Qi = {}, {}
        for n in reversed(self.order):
            qr = qi = INF
            for kind, w, last, ex in self.pins.get(n, ()):
                if kind == "cap":
                    c = clk.get(ex[0], 0) - ex[3]
                    qr = min(qr, self.R0 + c - w); qi = min(qi, self.I0 + c - w)
                elif kind == "out":
                    qr = min(qr, self.C0 - w); qi = min(qi, self.O0 - w)
                else:
                    m, lib = ex
                    if m in self.seqdrv or m in self.in_nets:
                        continue
                    qr = min(qr, Qr.get(m, INF) - lib - w); qi = min(qi, Qi.get(m, INF) - lib - w)
            Qr[n], Qi[n] = qr, qi
        self.Qr, self.Qi = Qr, Qi
        self.need0 = max((self.M - (e[n] + w - clk.get(ex[0], 0) - ex[2]) for n, ps in self.pins.items() if n in e for kind, w, last, ex in ps if kind == "cap"), default=-INF)

    def run(self, Ht, caps_only=False):
        """One sweep at target high Ht. Returns (worst remaining need, pads per (net, pin index), x per repeater)."""
        clk = self.D["clk"]; reps = self.reps
        # what every endpoint downstream wants: earliest acceptable arrival at each net's driver pin (min over sinks)
        Hmin = {}
        for n in reversed(self.order):
            if MODE == "max":
                h = -INF
                for kind, w, last, ex in self.pins.get(n, ()):
                    if kind == "cap":
                        h = max(h, clk.get(ex[0], 0) + ex[2] + self.M - Ht - w)
                    elif kind == "gate":
                        m, lib = ex
                        if not (m in self.seqdrv or m in self.in_nets):
                            h = max(h, Hmin.get(m, -INF) - 1 - w)
                Hmin[n] = h
                continue
            h = INF
            for kind, w, last, ex in self.pins.get(n, ()):
                if kind == "cap":
                    h = min(h, clk.get(ex[0], 0) + ex[2] + self.M - Ht - w)
                elif kind == "out":
                    h = -INF
                else:
                    m, lib = ex
                    h = min(h, (Hmin.get(m, -INF) - 1 - w) if not (m in self.seqdrv or m in self.in_nets) else -INF)
            Hmin[n] = h if h < INF else -INF
        e, ar, ai = dict(self.e0), dict(self.a0), {n: 0 for n in self.in_nets}
        pads = {}; xs = {}
        worst = -INF
        for n in self.order:
            ps = self.pins.get(n, ())
            if not ps:
                continue
            en, arn, ain = e.get(n), ar.get(n), ai.get(n)
            local = self.by_net.get(n, ())
            pad = [0] * len(ps)
            if local and en is not None and n not in self.clock_nets:
                idx = {g: l for l, g in enumerate(local)}
                tp = []
                for kind, w, last, ex in ps:
                    if kind == "cap":
                        want = clk.get(ex[0], 0) + ex[2] + self.M - Ht - (en + w)
                        c = clk.get(ex[0], 0) - ex[3]
                        allow = min(self.R0 + c - (arn + w) if arn is not None else INF, self.I0 + c - (ain + w) if ain is not None else INF) - STRETCH
                    elif kind == "gate" and not caps_only:
                        m, lib = ex
                        feeds_seq = m in self.seqdrv or m in self.in_nets
                        want = (Hmin.get(m, -INF) - 1 - (en + w)) if not feeds_seq else 0
                        allow = min(self.Qr.get(m, INF) - lib - (arn + w) if arn is not None else INF,
                                    self.Qi.get(m, INF) - lib - (ain + w) if ain is not None else INF) - STRETCH
                    else:
                        want, allow = 0, 0
                    tp.append((idx.get(last, -1), max(want, 0) if want > -INF // 2 else 0, max(allow, 0), kind == "cap"))
                parent = [idx.get(reps[g][1], -1) for g in local]
                cap = [4 - reps[g][2] if reps[g][2] < 4 else 0 for g in local]
                if any(t[1] > 0 for t in tp):
                    x, pad = tree_assign(parent, cap, tp)
                    for l, v in enumerate(x):
                        if v:
                            xs[local[l]] = v
            for k, (kind, w, last, ex) in enumerate(ps):
                p = pad[k]
                if p:
                    pads[(n, k)] = p
                st = STRETCH if p > 0 else 0
                if kind == "cap":
                    if en is not None:
                        worst = max(worst, self.M - (en + w + p - clk.get(ex[0], 0) - ex[2]))
                elif kind == "gate":
                    m, lib = ex
                    if m in self.seqdrv or m in self.in_nets:
                        continue
                    if en is not None:
                        e[m] = min(e.get(m, INF), en + w + p + 1)
                    if arn is not None:
                        ar[m] = max(ar.get(m, -INF), arn + w + p + st + lib)
                    if ain is not None:
                        ai[m] = max(ai.get(m, -INF), ain + w + p + st + lib)
        return worst, pads, xs

    def check(self, pads):
        """the padded design measured again from scratch: (high need, reg2reg, in2reg, clk2out, in2out)"""
        clk = self.D["clk"]
        pk = pads
        e, ar, ai = self.forward(pk)
        need = R = I = C = O = -INF
        for n, ps in self.pins.items():
            for k, (kind, w, last, ex) in enumerate(ps):
                p = pk.get((n, k), 0); st = STRETCH if p > 0 else 0
                if kind == "cap":
                    c = clk.get(ex[0], 0)
                    if n in e:
                        need = max(need, self.M - (e[n] + w + p - c - ex[2]))
                    if n in ar:
                        R = max(R, ar[n] + w + p + st + ex[3] - c)
                    if n in ai:
                        I = max(I, ai[n] + w + p + st + ex[3] - c)
                elif kind == "out":
                    if n in ar:
                        C = max(C, ar[n] + w + p + st)
                    if n in ai:
                        O = max(O, ai[n] + w + p + st)
        return need, R, I, C, O

    def best(self, caps_only=False):
        lo, hi = self.floor, max(self.need0, self.floor)
        top = hi
        while lo < hi:
            mid = (lo + hi) // 2
            w, _, _ = self.run(mid, caps_only)
            if w <= mid:
                hi = mid
            else:
                lo = mid + 1
        w, pads, xs = self.run(hi, caps_only)
        return hi, max(w, self.floor), pads, xs, top


def size(f):
    """How much delay of its own each capture pin needs: the pass with up to P rt of private delay per capture
    pin, for a range of P. New repeaters = one per 4 rt of private delay."""
    d = Design(H.load(f))
    top = max(d.need0, d.floor)
    print(f"{f}: high {top}, reg2reg {d.R00}, floor {d.floor}; period {period(d.R00 + top)}")
    print("  private delay per capture pin | high | period (change from no pass) | capture pins with private delay, rt in all, most on one pin, "
          "new repeaters | pins by private rt 1-4 / 5-8 / 9-12 / 13-16 / 17-24 / 25-48 / more | existing repeaters slowed, rt")
    rows = [("none (the pass)", dict())] + [(f"up to {P} rt", dict(priv_rt=P)) for P in (4, 8, 12, 16, 24, 32, 48, 96, 400)]
    rows += [("up to 400 rt, gate inputs too", dict(priv_rt=400, priv_gate=True))]
    sf = os.path.join(os.path.dirname(f), "sites.json")
    if os.path.exists(sf):
        # tools/hold/sites.py: per capture pin [cells that may become a repeater, the same with no two adjacent, ...]
        S = json.load(open(sf))
        rows += [(f"room on the branch, <= {k} new", dict(priv_caps={p: 4 * min(v[1], k) for p, v in S.items()})) for k in (1, 2, 4)]
        rows += [("room on the branch, apart", dict(priv_caps={p: 4 * v[1] for p, v in S.items()})),
                 ("room on the branch, every cell", dict(priv_caps={p: 4 * v[0] for p, v in S.items()}))]
    for name, kw in rows:
        d = Design(H.load(f), **kw)
        ht, got, pads, xs, _ = d.best()
        chk = d.check(pads)
        hi = max(chk[0], d.floor)
        assert chk[1] <= d.R00 and chk[2] <= d.I00 and chk[3] <= d.C0 and chk[4] <= d.O0, (name, chk)
        pr = [v for i, v in xs.items() if i >= d.n0 and v > 0]
        old = [v for i, v in xs.items() if i < d.n0 and v > 0]
        b = [0] * 7
        for v in pr:
            b[0 if v <= 4 else 1 if v <= 8 else 2 if v <= 12 else 3 if v <= 16 else 4 if v <= 24 else 5 if v <= 48 else 6] += 1
        print(f"  {name:30s} | {top} -> {hi} | {period(d.R00 + hi)} ({100 * (period(d.R00 + hi) / period(d.R00 + top) - 1):+.1f}%) | "
              f"{len(pr)}, {sum(pr)}, {max(pr, default=0)}, {sum((v + 3) // 4 for v in pr)} | {' / '.join(map(str, b))} | {len(old)}, {sum(old)}")


def period(raw):
    return -(-raw * 11 // 10)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--size"]:
        for f in sys.argv[2:]:
            size(f)
        sys.exit(0)
    for f in sys.argv[1:]:
        D0 = H.load(f)
        d = Design(D0)
        print(f"{f}: high {max(d.need0, d.floor)}, reg2reg {d.R0}, in2reg {d.I0}, clk2out {d.C0}, in2out {d.O0}, floor {d.floor}; raw reg2reg + high {d.R0 + max(d.need0, d.floor)}")
        variants = [("capture pins only", dict(), True), ("the pass (gate inputs too)", dict(), False)]
        variants += [(f"+ {n} private repeaters per capture pin", dict(priv=n), False) for n in (2, 4, 8, 40)]
        variants += [(f"+ reg2reg may grow by {x}", dict(relax=x), False) for x in (5, 10, 20)]
        for name, kw, co in variants:
            d = Design(H.load(f), **kw)
            ht, got, pads, xs, top = d.best(co)
            chk = d.check(pads)
            hi = max(chk[0], d.floor)
            r = max(chk[1], d.R00)
            print(f"  {name:40s}: high {top} -> {hi}; reg2reg {d.R00} -> {r}; {len(xs)} repeaters +{sum(xs.values())} rt; "
                  f"raw {d.R00 + top} -> {r + hi} ({100 * ((r + hi) / (d.R00 + top) - 1):+.1f}%)")
