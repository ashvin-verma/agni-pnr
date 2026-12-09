"""Area-balanced Fiduccia-Mattheyses bipartition for stacked logic layers.

partition_k(n, nets, mass, fixed, k, ...) -> list of 0..k-1 per cell, k a power
of two: recursive bisection, each pair of halves ordered so that the half with
more nets to the layers above ends up on top (docs/routing_3d.md, phase 1).

partition(n, nets, mass, fixed, tol, seed) -> list of 0/1 per cell
  nets  : list of lists of cell indices (ports already dropped)
  mass  : padded footprint per cell (what the legalizer reserves)
  fixed : dict cell -> layer (hard macros stay on layer 0)
  tol   : allowed |mass0 - mass1| / total
Cut = number of nets with cells on both layers. Huge nets (clock, resets)
are cut whatever the split and are ignored.
"""
import heapq
import random
from collections import deque


def partition(n, nets, mass, fixed, tol=0.02, seed=0, passes=12, max_net=64, log=print):
    rng = random.Random(seed)
    nets = [list(dict.fromkeys(c)) for c in nets]
    nets = [c for c in nets if 2 <= len(c) <= max_net]
    cell_nets = [[] for _ in range(n)]
    for ni, cs in enumerate(nets):
        for c in cs:
            cell_nets[c].append(ni)
    total = float(sum(mass))
    slack = tol * total

    # initial split: BFS from a random cell over the net graph, so side 0 is
    # a connected blob of half the mass (much lower cut than random)
    part = [1] * n
    m0 = 0.0
    for c, t in fixed.items():
        part[c] = t
        if t == 0:
            m0 += mass[c]
    seen = [False] * n
    for c in fixed:
        seen[c] = True
    order = list(range(n))
    rng.shuffle(order)
    for s in order:
        if m0 >= total / 2:
            break
        if seen[s]:
            continue
        q = deque([s])
        seen[s] = True
        while q and m0 < total / 2:
            c = q.popleft()
            part[c] = 0
            m0 += mass[c]
            for ni in cell_nets[c]:
                for d in nets[ni]:
                    if not seen[d]:
                        seen[d] = True
                        q.append(d)

    def cut_of(p):
        return sum(1 for cs in nets if len({p[c] for c in cs}) == 2)

    cnt = [[0, 0] for _ in nets]
    for ni, cs in enumerate(nets):
        for c in cs:
            cnt[ni][part[c]] += 1
    m = [0.0, 0.0]
    for c in range(n):
        m[part[c]] += mass[c]
    cut = cut_of(part)
    log(f"[fm] init cut {cut} of {len(nets)} nets, mass {m[0]:.0f}/{m[1]:.0f}")

    for ps in range(passes):
        gain = [0] * n
        for c in range(n):
            f = part[c]
            g = 0
            for ni in cell_nets[c]:
                if cnt[ni][f] == 1:
                    g += 1
                if cnt[ni][1 - f] == 0:
                    g -= 1
            gain[c] = g
        locked = [False] * n
        for c in fixed:
            locked[c] = True
        heaps = [[], []]  # by source side
        ver = [0] * n
        for c in range(n):
            if not locked[c]:
                heapq.heappush(heaps[part[c]], (-gain[c], rng.random(), c, 0))

        def top(side):
            h = heaps[side]
            while h:
                g, _, c, v = h[0]
                if locked[c] or v != ver[c] or part[c] != side:
                    heapq.heappop(h)
                    continue
                return h[0]
            return None

        def bump(c, dg):
            gain[c] += dg
            ver[c] += 1
            heapq.heappush(heaps[part[c]], (-gain[c], rng.random(), c, ver[c]))

        moves = []
        run = 0
        best = 0
        best_k = 0
        while True:
            cand = []
            for side in (0, 1):
                e = top(side)
                if e is None:
                    continue
                c = e[2]
                # moving c from side to 1-side keeps |m0 - m1| within slack?
                nm = list(m)
                nm[side] -= mass[c]
                nm[1 - side] += mass[c]
                if abs(nm[0] - nm[1]) <= slack or abs(nm[0] - nm[1]) < abs(m[0] - m[1]):
                    cand.append((e[0], side, c))
            if not cand:
                break
            _, f, c = min(cand)
            t = 1 - f
            heapq.heappop(heaps[f]) if heaps[f] and heaps[f][0][2] == c else None
            locked[c] = True
            run += gain[c]
            for ni in cell_nets[c]:
                cs = nets[ni]
                if cnt[ni][t] == 0:
                    for d in cs:
                        if not locked[d]:
                            bump(d, 1)
                elif cnt[ni][t] == 1:
                    for d in cs:
                        if part[d] == t and not locked[d]:
                            bump(d, -1)
                cnt[ni][f] -= 1
                cnt[ni][t] += 1
                if cnt[ni][f] == 0:
                    for d in cs:
                        if not locked[d]:
                            bump(d, -1)
                elif cnt[ni][f] == 1:
                    for d in cs:
                        if part[d] == f and not locked[d] and d != c:
                            bump(d, 1)
            part[c] = t
            m[f] -= mass[c]
            m[t] += mass[c]
            moves.append(c)
            if run > best and abs(m[0] - m[1]) <= slack:
                best, best_k = run, len(moves)
        # roll back past the best prefix
        for c in reversed(moves[best_k:]):
            f = part[c]
            t = 1 - f
            for ni in cell_nets[c]:
                cnt[ni][f] -= 1
                cnt[ni][t] += 1
            part[c] = t
            m[f] -= mass[c]
            m[t] += mass[c]
        cut = cut_of(part)
        log(f"[fm] pass {ps}: gain {best}, cut {cut}, mass {m[0]:.0f}/{m[1]:.0f}")
        if best <= 0:
            break
    return part


def partition_k(n, nets, mass, fixed, k, tol=0.02, seed=0, log=print):
    """k layers (a power of two) by recursive bisection. `fixed` cells (hard
    macros) stay on layer 0. Layer order: a group's two halves are swapped when
    that puts more of their nets next to the groups already above / below."""
    if k < 2 or k & (k - 1):
        raise ValueError(f"layers = {k}: a power of two")
    nets = [list(dict.fromkeys(c)) for c in nets]
    cell_nets = [[] for _ in range(n)]
    for ni, cs in enumerate(nets):
        if 2 <= len(cs) <= 64:
            for c in cs:
                cell_nets[c].append(ni)
    lo = [0] * n  # lowest layer of the cell's group so far
    layer = [0] * n

    def split(cells, base, kk):
        if kk == 1:
            for c in cells:
                layer[c] = base
            return
        idx = {c: i for i, c in enumerate(cells)}
        sub = []
        for ni in sorted({ni for c in cells for ni in cell_nets[c]}):
            cs = [idx[c] for c in nets[ni] if c in idx]
            if len(cs) >= 2:
                sub.append(cs)
        fx = {idx[c]: 0 for c in fixed if c in idx}
        part = partition(len(cells), sub, [mass[c] for c in cells], fx, tol=tol, seed=seed + base, log=log)
        # nets of each half to cells of groups above (lo >= base + kk) and below (lo < base)
        up, down = [0, 0], [0, 0]
        for c in cells:
            for ni in cell_nets[c]:
                for d in nets[ni]:
                    if d not in idx:
                        if lo[d] >= base + kk:
                            up[part[idx[c]]] += 1
                        elif lo[d] < base:
                            down[part[idx[c]]] += 1
        if not fx and up[0] + down[1] > up[1] + down[0]:
            part = [1 - p for p in part]
            log(f"[fm] layers {base}..{base + kk - 1}: halves swapped (up {up}, down {down})")
        h = kk // 2
        halves = ([c for c in cells if part[idx[c]] == 0], [c for c in cells if part[idx[c]] == 1])
        for c in halves[1]:
            lo[c] = base + h
        split(halves[0], base, h)
        split(halves[1], base + h, h)

    split(list(range(n)), 0, k)
    cut = sum(1 for cs in nets if 2 <= len(cs) <= 64 and len({layer[c] for c in cs}) > 1)
    span = sum(max(layer[c] for c in cs) - min(layer[c] for c in cs) for cs in nets if 2 <= len(cs) <= 64)
    m = [0.0] * k
    for c in range(n):
        m[layer[c]] += mass[c]
    log(f"[fm] {k} layers: {cut} nets cross layers, total layer span {span}, mass " + "/".join(f"{x:.0f}" for x in m))
    return layer
