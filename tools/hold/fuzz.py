"""Random hold problems for tools/hold/padplan.py: the padded design, measured again from scratch, must reach the
high the sweep reported and keep reg2reg, in2reg, clk2out and in2out."""
import os, random, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import padplan as pad2


def instance(rng, nflop=12, ngate=30, nin=2, nout=2):
    D = {"consts": {"margin": 16, "min_high": 5, "macro_min_high": 0, "setup": 2, "hold": -1}}
    net = 0
    def new():
        nonlocal net
        net += 1
        return net
    clk = {}; launch = []; seq = []
    qnets = []
    for f in range(nflop):
        c = 1000 + f
        clk[c] = rng.randrange(0, 120)
        q = new(); qnets.append(q)
        launch.append([c, q, 2, True, 2])
        seq.append([c, "$_DFF_P_", clk[c], True, 0, 0, 0, 0, -1])
    in_nets = [new() for _ in range(nin)]
    avail = qnets + in_nets
    edges = []; reps = []; caps = []; outs = []
    sinks = {}          # net -> list of ("cap"|"gate"|"out", row)
    for g in range(ngate):
        out = new()
        for i in rng.sample(avail, k=min(len(avail), rng.choice([1, 2, 2, 3]))):
            row = [i, out, rng.choice([1, 2, 3]), 0, True, 0, 0, 2000 + g, -1]
            edges.append(row); sinks.setdefault(i, []).append(("gate", row))
        avail.append(out)
    for f in range(nflop):
        for port in ("D", "E"):
            if port == "E" and rng.random() < 0.5:
                continue
            n = rng.choice(avail)
            row = [1000 + f, port, n, -1, 0, True, 0, 0, 2, -1]
            caps.append(row); sinks.setdefault(n, []).append(("cap", row))
    for o in range(nout):
        n = rng.choice(avail)
        row = [n, f"o{o}", 0, True, -1]
        outs.append(row); sinks.setdefault(n, []).append(("out", row))
    # a random repeater tree per net; every sink hangs off a random node (or the driver)
    for n, ss in sinks.items():
        k = rng.randrange(0, 9)
        base = len(reps)
        for i in range(k):
            reps.append([n, (base + rng.randrange(0, i)) if i and rng.random() < 0.8 else -1, 1])
        for kind, row in ss:
            last = base + rng.randrange(0, k) if k and rng.random() < 0.9 else -1
            w = 0
            i = last
            while i >= 0:
                w += 1
                i = reps[i][1]
            if kind == "cap":
                row[9] = last; row[4] = w
            elif kind == "gate":
                row[8] = last; row[3] = w
            else:
                row[4] = last; row[2] = w
    D.update(clk=clk, launch=launch, seq=seq, in_nets=in_nets, edges=edges, reps=reps, caps=caps, outs=outs, clock_nets=[])
    return D


bad = 0; gains = []; gains1 = []; gp = {}
for seed in range(int(sys.argv[1]) if len(sys.argv) > 1 else 300):
    rng = random.Random(seed)
    D = instance(rng, nflop=rng.randrange(4, 30), ngate=rng.randrange(5, 80))
    d = pad2.Design(D)
    top = max(d.need0, d.floor)
    for co in (True, False):
        ht, got, pads, xs, _ = d.best(co)
        need, R, I, C, O = d.check(pads)
        hi = max(need, d.floor)
        ok = hi == got and hi <= top and R <= d.R0 and I <= d.I0 and C <= d.C0 and O <= d.O0
        if not ok:
            bad += 1
            print(f"seed {seed} caps_only {co}: high {top} -> reported {got}, measured {hi}; R {d.R0}->{R} I {d.I0}->{I} C {d.C0}->{C} O {d.O0}->{O}")
        (gains1 if co else gains).append(top - hi)
    # delay of its own before every capture pin (padplan.py --size): the same checks
    room = {f"{r[0]}:{r[1]}": 4 * rng.choice([0, 0, 1, 1, 2, 5]) for r in D["caps"]}
    for name, kw in (("4", dict(priv_rt=4)), ("16", dict(priv_rt=16)), ("400", dict(priv_rt=400)), ("400g", dict(priv_rt=400, priv_gate=True)),
                     ("room", dict(priv_caps=room))):
        d = pad2.Design(D, **kw)
        ht, got, pads, xs, _ = d.best()
        need, R, I, C, O = d.check(pads)
        hi = max(need, d.floor)
        if not (hi == got and hi <= top and R <= d.R0 and I <= d.I0 and C <= d.C0 and O <= d.O0):
            bad += 1
            print(f"seed {seed} private {name}: high {top} -> reported {got}, measured {hi}; R {d.R0}->{R} I {d.I0}->{I} C {d.C0}->{C} O {d.O0}->{O}")
        gp.setdefault(name, []).append(top - hi)
print(f"{len(gains)} instances, {bad} failures; mean high gain: capture pins only {sum(gains1) / len(gains1):.1f} rt, gate inputs too {sum(gains) / len(gains):.1f} rt; "
      f"gate inputs at least as good in {sum(1 for a, b in zip(gains, gains1) if a >= b)} of {len(gains)}")
print("mean high gain with delay of its own per capture pin: " + ", ".join(f"up to {k} rt {sum(v) / len(v):.1f}" for k, v in gp.items())
      + f" (400g: gate inputs too; room: 0-20 rt per pin at random); never worse than the pass in {sum(1 for a, b in zip(gp['400'], gains) if a >= b)} of {len(gains)}")
