"""Area-balanced Fiduccia-Mattheyses bipartition for stacked logic layers.

partition_k(n, nets, mass, fixed, k, ...) -> list of 0..k-1 per cell, any k >= 2:
recursive bisection (floor(k / 2) layers against the rest, mass in that ratio),
then the layers are put in the order with the least total layer span of the nets
(every order is tried; layers holding fixed cells keep their place)
(docs/routing_3d.md, phases 1 and 2).

partition(n, nets, mass, fixed, tol, seed, ratio) -> list of 0/1 per cell
  nets  : list of lists of cell indices (ports already dropped)
  mass  : padded footprint per cell (what the legalizer reserves)
  fixed : dict cell -> layer (hard macros)
  tol   : allowed imbalance / total
  ratio : share of the mass that goes to side 0 (0.5 = halves)
Cut = number of nets with cells on both layers. Huge nets (clock, resets)
are cut whatever the split and are ignored.
"""
import heapq
import random
from collections import deque


def partition(n, nets, mass, fixed, tol=0.02, seed=0, passes=12, max_net=64, log=print, ratio=0.5):
    rng = random.Random(seed)
    nets = [list(dict.fromkeys(c)) for c in nets]
    nets = [c for c in nets if 2 <= len(c) <= max_net]
    cell_nets = [[] for _ in range(n)]
    for ni, cs in enumerate(nets):
        for c in cs:
            cell_nets[c].append(ni)
    total = float(sum(mass))
    slack = tol * total

    def imb(mm):
        # |m0 - m1| at ratio 0.5; in general twice the distance from the target split
        return abs(mm[0] * (1.0 - ratio) - mm[1] * ratio) * 2.0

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
        if m0 >= total * ratio:
            break
        if seen[s]:
            continue
        q = deque([s])
        seen[s] = True
        while q and m0 < total * ratio:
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
                if imb(nm) <= slack or imb(nm) < imb(m):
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
            if run > best and imb(m) <= slack:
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


def best_order(k, masks, pinned, log=print):
    """Order of k layers with the least total span. masks: {bitmask of the layers a
    net touches: number of such nets}. pinned: layers that keep their index.
    Returns pos (old layer -> new layer). Every order of the free layers is tried
    (k <= 8: at most 40,320)."""
    import itertools

    import numpy as np

    free = [l for l in range(k) if l not in pinned]
    items = [(m, c) for m, c in masks.items() if bin(m).count("1") >= 2 and c > 0]
    if len(free) < 2 or not items:
        return list(range(k))
    perms = np.array(list(itertools.permutations(free)), dtype=np.int16)  # row: free[j] -> new index
    pos = np.empty((len(perms), k), dtype=np.int16)
    for l in pinned:
        pos[:, l] = l
    for j, l in enumerate(free):
        pos[:, l] = perms[:, j]
    cost = np.zeros(len(perms), dtype=np.int64)
    for m, c in items:
        bits = [l for l in range(k) if m >> l & 1]
        sub = pos[:, bits]
        cost += c * (sub.max(1) - sub.min(1)).astype(np.int64)
    b = int(cost.argmin())
    if cost[b] >= cost[0]:
        b = 0  # the identity is the first permutation
    log(f"[fm] layer order: total span {int(cost[0])} -> {int(cost[b])} (best of {len(perms)} orders), "
        f"old -> new {[int(x) for x in pos[b]]}")
    return [int(x) for x in pos[b]]


def partition_k(n, nets, mass, fixed, k, tol=0.02, seed=0, log=print, order=True, terminals=False):
    """k layers by recursive bisection: floor(kk / 2) layers against the rest, mass
    in that ratio. `fixed` cells (hard macros) keep the layer they name. With
    `order`, the layers are then put in the order with the least total span.

    `terminals` (terminal propagation, gpl --wall-w): when a group of layers is split
    again, a net that also has cells in the layers below (above) the group pulls its
    cells to the group's lower (upper) side, through a fixed zero-mass terminal. A
    net cut by an earlier split then spans adjacent layers where it can, instead of
    landing anywhere in the two groups: fewer nets skip a layer, and only a net that
    skips a layer can have a macro body between its ends."""
    if k < 2:
        raise ValueError(f"layers = {k}")
    nets = [list(dict.fromkeys(c)) for c in nets]
    cell_nets = [[] for _ in range(n)]
    for ni, cs in enumerate(nets):
        if 2 <= len(cs) <= 64:
            for c in cs:
                cell_nets[c].append(ni)
    layer = [0] * n
    # terminals: the lowest layer each cell can still get (its group's base)
    low = [0] * n

    def split(cells, base, kk):
        if kk == 1:
            for c in cells:
                layer[c] = base
            return
        h = kk // 2
        idx = {c: i for i, c in enumerate(cells)}
        sub = []
        m_sub = [mass[c] for c in cells]
        fx = {idx[c]: (0 if fixed[c] < base + h else 1) for c in fixed if c in idx}
        if terminals:
            t_lo, t_hi = len(cells), len(cells) + 1
            m_sub += [0.0, 0.0]
            fx[t_lo], fx[t_hi] = 0, 1
        for ni in sorted({ni for c in cells for ni in cell_nets[c]}):
            cs = [idx[c] for c in nets[ni] if c in idx]
            if terminals and len(cs) < len(nets[ni]):
                below = any(c not in idx and low[c] < base for c in nets[ni])
                above = any(c not in idx and low[c] >= base + kk for c in nets[ni])
                if below != above:  # cells on both sides: cut whatever this split does
                    cs.append(t_lo if below else t_hi)
            if len(cs) >= 2:
                sub.append(cs)
        part = partition(len(m_sub), sub, m_sub, fx, tol=tol, seed=seed + base, log=log, ratio=h / kk)
        for c in cells:
            if part[idx[c]] == 1:
                low[c] = base + h
        split([c for c in cells if part[idx[c]] == 0], base, h)
        split([c for c in cells if part[idx[c]] == 1], base + h, kk - h)

    split(list(range(n)), 0, k)

    def stats():
        cut = sum(1 for cs in nets if 2 <= len(cs) <= 64 and len({layer[c] for c in cs}) > 1)
        span = sum(max(layer[c] for c in cs) - min(layer[c] for c in cs) for cs in nets if 2 <= len(cs) <= 64)
        return cut, span

    if order and k > 2:
        masks = {}
        for cs in nets:
            if 2 <= len(cs) <= 64:
                m = 0
                for c in cs:
                    m |= 1 << layer[c]
                masks[m] = masks.get(m, 0) + 1
        pos = best_order(k, masks, {fixed[c] for c in fixed}, log=log)
        layer = [pos[l] for l in layer]
    cut, span = stats()
    m = [0.0] * k
    for c in range(n):
        m[layer[c]] += mass[c]
    log(f"[fm] {k} layers: {cut} nets cross layers, total layer span {span}, mass " + "/".join(f"{x:.0f}" for x in m))
    return layer
