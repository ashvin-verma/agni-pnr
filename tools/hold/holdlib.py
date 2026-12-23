"""Hold plan from a hold-problem dump (`diag.hold_dump`): the clock high time the flow would plan,
for any choice of clock arrivals and wire-delay model. Mirrors src/sim/hold.rs `analyze` at 1 rt per
gate and launch offset 0, as one multi-source shortest-path pass (min over the launching flops)."""
import heapq, json
from collections import defaultdict


def load(path):
    D = json.load(open(path))
    D["clk"] = {r[0]: r[2] for r in D["seq"]}
    D["cdist"] = {r[0]: r[7] for r in D["seq"]}
    D["pos"] = {r[0]: (r[4], r[5], r[6]) for r in D["seq"]}
    D["type"] = {r[0]: r[1] for r in D["seq"]}
    return D


def wire_routed(rec, i):
    return rec[i]


def plan(D, clk=None, wire=None, gate=1, detail=False):
    """clk: {cell: arrival} (default: the dump's own); wire(rec, kind) -> delay of one connection, with
    rec = a `caps` or `edges` row and kind in ("cap", "edge") (default: the routed delay in the dump).
    Returns (high, worst_fall slack at high 0, worst pair info)."""
    C = D["consts"]
    clk = D["clk"] if clk is None else clk
    if wire is None:
        wire = lambda rec, kind: rec[4] if kind == "cap" else rec[3]
    fwd = defaultdict(list)
    for e in D["edges"]:
        fwd[e[0]].append((e[1], wire(e, "edge") + (gate if gate is not None else e[2])))
    ends = defaultdict(list)
    for c in D["caps"]:
        ends[c[2]].append((c[0], c[1], wire(c, "cap"), c[3]))
    dist, src, heap = {}, {}, []
    for row in D["launch"]:
        cell, q, c2q, fall = row[:4]
        if not fall:
            continue
        t = clk.get(cell, 0) + c2q
        if q not in dist or t < dist[q]:
            dist[q] = t
            src[q] = cell
            heapq.heappush(heap, (t, q))
    worst = None
    per_pin = {}
    while heap:
        t, n = heapq.heappop(heap)
        if dist[n] < t:
            continue
        for to, port, w, h in ends.get(n, ()):
            slack = t + w - clk.get(to, 0) - h
            if (to, port) not in per_pin or slack < per_pin[(to, port)][0]:
                per_pin[(to, port)] = (slack, src[n], n)
            if worst is None or slack < worst[0]:
                worst = (slack, src[n], to, port)
        for m, d in fwd.get(n, ()):
            nt = t + d
            if m not in dist or nt < dist[m]:
                dist[m] = nt
                src[m] = src[n]
                heapq.heappush(heap, (nt, m))
    wf = worst[0] if worst else None
    high = max(C["margin"] - wf if wf is not None else 0, C["min_high"], C["macro_min_high"])
    if detail:
        return high, wf, worst, per_pin
    return high, wf, worst


NEG = -10**9


def setup(D, clk=None, wire=None, detail=False):
    """reg2reg as src/sim/clocked.rs `sta`: the latest register-launched arrival at every capture pin,
    plus its wire and setup, less the capturing clock (launch offset not included)."""
    C = D["consts"]
    clk = D["clk"] if clk is None else clk
    if wire is None:
        wire = lambda rec, kind: rec[4] if kind == "cap" else rec[3]
    rev = defaultdict(list)
    for e in D["edges"]:
        rev[e[1]].append((e[0], wire(e, "edge"), e[2]))
    arr = {}
    for row in D["launch"]:
        cell, q, late = row[0], row[1], row[4] if len(row) > 4 else row[2]
        arr[q] = max(arr.get(q, NEG), clk.get(cell, 0) + late)
    seqnets = set(arr)
    state = {}
    def drv(n0):
        stack = [n0]
        while stack:
            n = stack[-1]
            if n in arr:
                stack.pop(); continue
            ins = rev.get(n)
            if not ins:
                arr[n] = NEG; stack.pop(); continue
            if state.get(n) == 1:
                best = NEG
                for i, w, d in ins:
                    a = arr.get(i, NEG)
                    if a > NEG // 2:
                        best = max(best, a + w + d)
                arr[n] = best; state[n] = 2; stack.pop(); continue
            state[n] = 1
            for i, w, d in ins:
                if i not in arr and state.get(i) != 1:
                    stack.append(i)
                elif state.get(i) == 1 and i not in arr:
                    arr[i] = NEG  # combinational loop
        return arr[n0]
    worst = None
    per_pin = {}
    for c in D["caps"]:
        a = drv(c[2])
        if a <= NEG // 2:
            continue
        v = a + wire(c, "cap") + max(c[8] if len(c) > 8 else C.get("setup", 2), C.get("setup", 2)) - clk.get(c[0], 0)
        per_pin[(c[0], c[1])] = v
        if worst is None or v > worst[0]:
            worst = (v, c[0], c[1])
    if detail:
        return (worst[0] if worst else 0), worst, per_pin
    return worst[0] if worst else 0
