"""Macro packing: legal macro origins as close to the placer's as the die allows.

The same algorithm as src/placer/macro_pack.rs (the flow's legalizer); here it is
gpl's own macro legalizer (tools/gpl/macro.py, `--macro-place pack` / `sa`).

One plane of macros (those under the stack, or those inside it; the planes do
not see each other). Legal: x in [sx, W - w - sx], z on a row start, and two
footprints at least one spacing apart, which for a pair means one of

    west-of:   x_b >= x_a + w_a + sx        north-of:   z_b >= z_a + d_a + sz

The slot search (`place.macro_legal: slots`) places one macro at a time (the largest first, each
later one at the nearest free slot), so the first macros decide where the free
room is and a later one can find none in a die that holds them all. Here
every pair gets its relation first, from the placer's positions (the axis on
which the two are further apart, the one to the west or north first), which
gives two constraint graphs. While a graph is longer than the die, a pair on its
longest chain goes to the other axis. Then the origins are those of the least
weighted squared displacement under the relations (a small QP per axis, Hildreth's
method), rounded onto the grid, and pairs that hold each other are tried on the
other axis while that lowers the displacement.

So the macros keep the placer's arrangement (who is beside whom), and all of them
give way a little instead of one jumping across the die: the cells and the
free area between the macros stay where the placer put them.

When the placer's arrangement cannot be repaired, the relations come from a
legal arrangement built without it (the slot search if it finds one, and
shelves filled north to south in the order of the targets), and the same
least-displacement step and pair moves pull that towards the targets.

CLI (scratch check of a saved placement):
    python tools/gpl/pack.py problem.json positions.json
"""
import bisect
import json
import sys
import time

H, V = 0, 1
# limits of the search, so a plane of a hundred macros still packs in seconds: pairs
# turned by the repair, and pairs tried on the other axis afterwards
MAX_TURNS = 6000
MAX_TRIES = 200


class Plane:
    """The macros of one plane. w, d: size; tx, tz: target origins (float);
    xlo, xhi: legal x per macro; zs: legal row starts per macro (ascending);
    sx, sz: spacing; m: weight per macro (None = area)."""

    def __init__(self, w, d, tx, tz, xlo, xhi, zs, sx, sz, m=None):
        self.k = len(w)
        self.w, self.d = [int(v) for v in w], [int(v) for v in d]
        self.tx, self.tz = [float(v) for v in tx], [float(v) for v in tz]
        self.xlo, self.xhi = [int(v) for v in xlo], [int(v) for v in xhi]
        self.zs = [list(z) for z in zs]
        self.sx, self.sz = int(sx), int(sz)
        if m is None:
            a = [self.w[i] * self.d[i] for i in range(self.k)]
            mean = sum(a) / max(1, self.k)
            m = [v / mean for v in a]
        self.m = [float(v) for v in m]
        # every row grid a multiple of one pitch: gaps in z round up to it (exact)
        self.pitch = 0
        if self.k and all(len(z) for z in self.zs):
            p = self.zs[0][0] if len(self.zs[0]) == 1 else self.zs[0][1] - self.zs[0][0]
            if p > 0 and all(v % p == 0 for z in self.zs for v in z):
                self.pitch = p
        self.set_order(self.tx, self.tz)

    def set_order(self, X, Z):
        """The order of the relations on each axis: by the centre at (X, Z),
        index on ties. A pair's west / north macro is the earlier one, so
        both constraint graphs are acyclic whatever the relations."""
        cx = [X[i] + self.w[i] / 2.0 for i in range(self.k)]
        cz = [Z[i] + self.d[i] / 2.0 for i in range(self.k)]
        self.order = [sorted(range(self.k), key=lambda i: (cx[i], i)), sorted(range(self.k), key=lambda i: (cz[i], i))]
        self.rank = [[0] * self.k, [0] * self.k]
        for ax in (H, V):
            for r, i in enumerate(self.order[ax]):
                self.rank[ax][i] = r

    # -- pairs
    def first(self, ax, i, j):
        """(a, b): a is west (ax H) or north (ax V) of b."""
        return (i, j) if self.rank[ax][i] < self.rank[ax][j] else (j, i)

    def gap(self, ax, a):
        """What the pair's second macro keeps from the origin of the first, a."""
        if ax == H:
            return self.w[a] + self.sx
        g = self.d[a] + self.sz
        return -(-g // self.pitch) * self.pitch if self.pitch else g

    def room(self, ax, i, j, X=None, Z=None):
        """Free blocks between the two on an axis at (X, Z), default the
        targets (negative: they overlap on it)."""
        a, b = self.first(ax, i, j)
        t = (X or self.tx) if ax == H else (Z or self.tz)
        return t[b] - t[a] - self.gap(ax, a)

    # -- the grid
    def lo(self, ax, i):
        return self.xlo[i] if ax == H else self.zs[i][0]

    def hi(self, ax, i):
        return self.xhi[i] if ax == H else self.zs[i][-1]

    def past(self, ax, v, sign):
        """A coordinate off the grid, for the length of a chain that does not
        fit: v itself, on the row pitch where there is one."""
        if ax == V and self.pitch:
            return -(-v // self.pitch) * self.pitch if sign > 0 else v // self.pitch * self.pitch
        return int(v)

    def up(self, ax, i, v):
        """Smallest legal coordinate >= v (None: none)."""
        if ax == H:
            v = max(int(-(-v // 1)), self.xlo[i])
            return v if v <= self.xhi[i] else None
        z = self.zs[i]
        p = bisect.bisect_left(z, v)
        return z[p] if p < len(z) else None

    def down(self, ax, i, v):
        if ax == H:
            v = min(int(v // 1), self.xhi[i])
            return v if v >= self.xlo[i] else None
        z = self.zs[i]
        p = bisect.bisect_right(z, v)
        return z[p - 1] if p > 0 else None

    def near(self, ax, i, v):
        if ax == H:
            return min(max(int(round(v)), self.xlo[i]), self.xhi[i])
        z = self.zs[i]
        p = bisect.bisect_left(z, v)
        c = [z[q] for q in (p - 1, p) if 0 <= q < len(z)]
        return min(c, key=lambda u: (abs(u - v), u))

    # -- bounds of an axis under the relations rel[(i, j)] (i < j) -> H / V
    def bounds(self, rel, ax):
        """(L, U, pred, succ, bad): the earliest and latest legal coordinate of
        every macro, the pair that set each, and the total by which a macro's
        earliest is past its latest, in blocks (0 = the axis fits the die; a
        chain that runs off the grid keeps its length)."""
        k = self.k
        L, U = [0] * k, [0] * k
        pred, succ = [-1] * k, [-1] * k
        order = self.order[ax]
        for pos, b in enumerate(order):
            v, who = self.lo(ax, b), -1
            for a in order[:pos]:
                if rel[(a, b) if a < b else (b, a)] == ax and L[a] + self.gap(ax, a) > v:
                    v, who = L[a] + self.gap(ax, a), a
            u = self.up(ax, b, v)
            L[b], pred[b] = (self.past(ax, v, 1) if u is None else u), who
        for pos in range(k - 1, -1, -1):
            a = order[pos]
            v, who = self.hi(ax, a), -1
            for b in order[pos + 1:]:
                if rel[(a, b) if a < b else (b, a)] == ax and U[b] - self.gap(ax, a) < v:
                    v, who = U[b] - self.gap(ax, a), b
            u = self.down(ax, a, v)
            U[a], succ[a] = (self.past(ax, v, -1) if u is None else u), who
        bad = sum(max(0, L[i] - U[i]) for i in range(k))
        return L, U, pred, succ, bad

    # -- least displacement on one axis under the relations
    def solve(self, rel, ax, U):
        k = self.k
        t = self.tx if ax == H else self.tz
        order = self.order[ax]
        edges = []
        for pos, b in enumerate(order):
            for a in order[:pos]:
                if rel[(a, b) if a < b else (b, a)] == ax:
                    edges.append((a, b, float(self.gap(ax, a)), 1.0 / (1.0 / self.m[a] + 1.0 / self.m[b])))
        lo = [float(self.lo(ax, i)) for i in range(k)]
        hi = [float(self.hi(ax, i)) for i in range(k)]
        x = [min(max(t[i], lo[i]), hi[i]) for i in range(k)]
        lam = [0.0] * len(edges)
        ll, lh = [0.0] * k, [0.0] * k
        inv = [1.0 / v for v in self.m]
        for _ in range(4000):
            worst = 0.0
            for e, (a, b, g, wab) in enumerate(edges):
                viol = g - (x[b] - x[a])
                dl = max(-lam[e], viol * wab)
                if dl:
                    lam[e] += dl
                    x[a] -= dl * inv[a]
                    x[b] += dl * inv[b]
                    worst = max(worst, abs(dl) * (inv[a] + inv[b]))
            for i in range(k):
                dl = max(-ll[i], (lo[i] - x[i]) * self.m[i])
                if dl:
                    ll[i] += dl
                    x[i] += dl * inv[i]
                    worst = max(worst, abs(dl) * inv[i])
                dl = max(-lh[i], (x[i] - hi[i]) * self.m[i])
                if dl:
                    lh[i] += dl
                    x[i] -= dl * inv[i]
                    worst = max(worst, abs(dl) * inv[i])
            if worst < 0.01:
                break
        # onto the grid, west to east / north to south, never past the latest legal
        out = [0] * k
        for pos, b in enumerate(order):
            v = self.lo(ax, b)
            for a in order[:pos]:
                if rel[(a, b) if a < b else (b, a)] == ax:
                    v = max(v, out[a] + self.gap(ax, a))
            floor = self.up(ax, b, v)
            out[b] = min(max(self.near(ax, b, x[b]), floor), U[b])
        return out

    def cost(self, X, Z):
        return sum(self.m[i] * ((X[i] - self.tx[i]) ** 2 + (Z[i] - self.tz[i]) ** 2) for i in range(self.k))

    def legal(self, X, Z):
        for i in range(self.k):
            if not (self.xlo[i] <= X[i] <= self.xhi[i]) or Z[i] not in self.zs[i]:
                return False
            for j in range(i + 1, self.k):
                if (X[i] < X[j] + self.w[j] + self.sx and X[j] < X[i] + self.w[i] + self.sx
                        and Z[i] < Z[j] + self.d[j] + self.sz and Z[j] < Z[i] + self.d[i] + self.sz):
                    return False
        return True

    def place(self, rel):
        """Origins under the relations, or None when an axis does not fit."""
        bx = self.bounds(rel, H)
        bz = self.bounds(rel, V)
        if bx[4] or bz[4]:
            return None
        X = self.solve(rel, H, bx[1])
        Z = self.solve(rel, V, bz[1])
        return X, Z

    def repair(self, rel):
        """While an axis is longer than the die, a pair of its longest chain
        goes to the other axis (the flip that leaves the least excess).
        Returns the number of flips, or None when it does not end."""
        k = self.k
        flips = 0
        tabu = {}
        for step in range(min(8 * k * k + 8, MAX_TURNS)):
            b = [self.bounds(rel, H), self.bounds(rel, V)]
            if b[H][4] + b[V][4] == 0:
                return flips
            ax = H if b[H][4] >= b[V][4] else V
            L, U, pred, succ, _ = b[ax]
            v = max(range(k), key=lambda i: (L[i] - U[i], -i))
            chain = []
            c = v
            while pred[c] >= 0:
                chain.append((pred[c], c))
                c = pred[c]
            c = v
            while succ[c] >= 0:
                chain.append((c, succ[c]))
                c = succ[c]
            best = None
            for (a, c2) in chain:
                p = (a, c2) if a < c2 else (c2, a)
                rel[p] = 1 - ax
                t2 = self.bounds(rel, H)[4] + self.bounds(rel, V)[4]
                rel[p] = ax
                # a pair turned in the last few steps only when the rest of the chain was too
                key = (tabu.get(p, -1) >= step, tabu.get(p, -1) if tabu.get(p, -1) >= step else 0,
                       t2, -self.room(1 - ax, *p), p)
                if best is None or key < best[0]:
                    best = (key, p)
            if best is None:
                return None
            rel[best[1]] = 1 - ax
            tabu[best[1]] = step + 6  # not straight back
            flips += 1
        return None

    def improve(self, rel, X, Z):
        """Pairs that hold each other: the other axis, while the displacement
        falls. Returns (X, Z, tried)."""
        pairs = [(i, j) for i in range(self.k) for j in range(i + 1, self.k)]
        best = self.cost(X, Z)
        tried = 0
        for _ in range(3):
            better = False
            tight = []
            for (i, j) in pairs:
                ax = rel[(i, j)]
                a, b2 = self.first(ax, i, j)
                c = X if ax == H else Z
                if c[b2] - c[a] == self.gap(ax, a):
                    tight.append((i, j))
            for p in tight:
                if tried >= MAX_TRIES:
                    return X, Z, tried
                ax = rel[p]
                rel[p] = 1 - ax
                got = self.place(rel)
                tried += 1
                if got is not None:
                    c = self.cost(*got)
                    if c < best - 1e-6:
                        best, (X, Z) = c, got
                        better = True
                        continue
                rel[p] = ax
            if not better:
                break
        return X, Z, tried

    def settle(self, X, Z):
        """A legal arrangement, nearer the targets with every state legal:
        macros of one size change places, and a macro moves to a free slot
        (the slot search's candidates), while the displacement falls."""
        k = self.k
        X, Z = list(X), list(Z)

        def own(i, x, z):
            return self.m[i] * ((x - self.tx[i]) ** 2 + (z - self.tz[i]) ** 2)

        def clear(i, x, z):
            return all(j == i or not (x < X[j] + self.w[j] + self.sx and X[j] < x + self.w[i] + self.sx
                                      and z < Z[j] + self.d[j] + self.sz and Z[j] < z + self.d[i] + self.sz)
                       for j in range(k))

        same = [[j for j in range(i + 1, k) if (self.w[i], self.d[i], self.xlo[i], self.xhi[i]) ==
                 (self.w[j], self.d[j], self.xlo[j], self.xhi[j]) and self.zs[i] == self.zs[j]] for i in range(k)]
        for _ in range(8):
            moved = False
            for i in range(k):
                for j in same[i]:
                    if own(i, X[j], Z[j]) + own(j, X[i], Z[i]) < own(i, X[i], Z[i]) + own(j, X[j], Z[j]) - 1e-9:
                        X[i], X[j], Z[i], Z[j] = X[j], X[i], Z[j], Z[i]
                        moved = True
            for i in sorted(range(k), key=lambda i: (-self.w[i] * self.d[i], i)):
                xs = {self.near(H, i, self.tx[i]), self.xlo[i], self.xhi[i]}
                for j in range(k):
                    if j != i:
                        xs.add(X[j] - self.w[i] - self.sx)
                        xs.add(X[j] + self.w[j] + self.sx)
                best = (own(i, X[i], Z[i]) - 1e-9, X[i], Z[i])
                for z in self.zs[i]:
                    dz = self.m[i] * (z - self.tz[i]) ** 2
                    if dz >= best[0]:
                        continue
                    for x in sorted(v for v in xs if self.xlo[i] <= v <= self.xhi[i]):
                        c = own(i, x, z)
                        if c < best[0] and clear(i, x, z):
                            best = (c, x, z)
                if (best[1], best[2]) != (X[i], Z[i]):
                    X[i], Z[i] = best[1], best[2]
                    moved = True
            if not moved:
                break
        return X, Z

    def pack(self, log=None):
        """(X, Z) legal origins, or None when no arrangement was found."""
        k = self.k
        if k == 0:
            return [], []
        if any(self.xhi[i] < self.xlo[i] or not self.zs[i] for i in range(k)):
            return None
        X0 = [self.near(H, i, self.tx[i]) for i in range(k)]
        Z0 = [self.near(V, i, self.tz[i]) for i in range(k)]
        if self.legal(X0, Z0):
            return X0, Z0
        pairs = [(i, j) for i in range(k) for j in range(i + 1, k)]
        # 1. the placer's arrangement, repaired
        self.set_order(self.tx, self.tz)
        rel = {p: (H if self.room(H, *p) >= self.room(V, *p) else V) for p in pairs}
        flips = self.repair(rel)
        best = None
        if flips is not None:
            got = self.place(rel)
            if got is not None:
                X, Z, tried = self.improve(rel, *got)
                if self.legal(X, Z):
                    best = (self.cost(X, Z), X, Z, f"the placer's arrangement, {flips} pairs turned, {tried} tried on the other axis")
        # 2. the slot search's arrangement pulled towards the targets (always a
        # candidate: the packing never moves the macros further than the slots),
        # 3. shelves when neither holds the macros
        for name, make in (("the slot search's arrangement", greedy), ("shelves", shelves)):
            if name == "shelves" and best is not None:
                break
            seed = make(self)
            if seed is None:
                continue
            seed = self.settle(*seed)
            self.set_order(*seed)
            rel = {p: (H if self.room(H, *p, X=seed[0], Z=seed[1]) >= self.room(V, *p, X=seed[0], Z=seed[1]) else V)
                   for p in pairs}
            got = self.place(rel)
            tried = 0
            if got is None or not self.legal(*got):
                got = seed
            else:
                X, Z, tried = self.improve(rel, *got)
                got = (X, Z) if self.legal(X, Z) and self.cost(X, Z) <= self.cost(*seed) else seed
            c = self.cost(*got)
            if best is None or c < best[0]:
                best = (c, got[0], got[1], f"{name}, {tried} tried on the other axis")
        if best is None:
            return None
        _, X, Z, how = best
        if not self.legal(X, Z):
            return None
        if log:
            dist = [abs(X[i] - X0[i]) + abs(Z[i] - Z0[i]) for i in range(k)]
            log(f"macro packing: {k} macros, {how}; {sum(1 for v in dist if v)} moved, {sum(dist)} blocks in all, "
                f"{max(dist)} at most")
        return X, Z


def uniform_rows(Zdie, d, sz, pitch):
    """The row starts a macro of depth d may take: r * pitch, r >= 1 (never row
    0: the north-facing pins keep a routing channel), as abacus_legalize."""
    max_r = max((int(Zdie) - int(d) - int(sz)) // int(pitch), 1)
    return [r * int(pitch) for r in range(1, max_r + 1) if r * int(pitch) + int(d) <= int(Zdie)]


def greedy(pl, order=None):
    """The slot search of abacus_legalize (largest first; a macro that meets
    an earlier one goes to the nearest free slot). (X, Z) or None."""
    k = pl.k
    order = order or sorted(range(k), key=lambda i: (-pl.w[i] * pl.d[i], i))
    X, Z, done = [None] * k, [None] * k, []

    def clear(i, x, z):
        return all(not (x < X[j] + pl.w[j] + pl.sx and X[j] < x + pl.w[i] + pl.sx
                        and z < Z[j] + pl.d[j] + pl.sz and Z[j] < z + pl.d[i] + pl.sz) for j in done)

    for i in order:
        x0, z0 = pl.near(H, i, pl.tx[i]), pl.near(V, i, pl.tz[i])
        if not clear(i, x0, z0):
            xs = {x0, pl.xlo[i], pl.xhi[i]}
            for j in done:
                xs.add(X[j] - pl.w[i] - pl.sx)
                xs.add(X[j] + pl.w[j] + pl.sx)
            best = None
            for z in pl.zs[i]:
                for x in sorted(v for v in xs if pl.xlo[i] <= v <= pl.xhi[i]):
                    c = (x - pl.tx[i]) ** 2 + (z - pl.tz[i]) ** 2
                    if (best is None or c < best[0]) and clear(i, x, z):
                        best = (c, x, z)
            if best is None:
                return None
            x0, z0 = best[1], best[2]
        X[i], Z[i] = x0, z0
        done.append(i)
    return X, Z


def shelves(pl):
    """Shelves north to south: the macros by depth class (the deepest first)
    and target z, a shelf holds macros while they fit the width, inside a
    shelf they stand in the order of their target x. (X, Z) or None."""
    k = pl.k
    order = sorted(range(k), key=lambda i: (-pl.d[i], pl.tz[i], i))
    W = max(pl.xhi[i] + pl.w[i] + pl.sx for i in range(k))
    rows, cur, used = [], [], pl.sx
    for i in order:
        if cur and used + pl.w[i] + pl.sx > W:
            rows.append(cur)
            cur, used = [], pl.sx
        cur.append(i)
        used += pl.w[i] + pl.sx
    if cur:
        rows.append(cur)
    X, Z = [0] * k, [0] * k
    z = 0
    for sh in rows:
        zz = max(pl.up(V, i, z) if pl.up(V, i, z) is not None else 10 ** 9 for i in sh)
        x = pl.sx
        for i in sorted(sh, key=lambda i: (pl.tx[i], i)):
            X[i], Z[i] = x, pl.up(V, i, zz)
            if Z[i] is None:
                return None
            x += pl.w[i] + pl.sx
        z = max(Z[i] + pl.d[i] + pl.sz for i in sh)
    return (X, Z) if pl.legal(X, Z) else None


def planes_of(P, pos):
    """The planes of a problem at a placement: [(name, macro indices, Plane)]."""
    W, Zd = int(P["area"]["x"]), int(P["area"]["z"])
    sx, sz = int(P["spacing"]["x"]), int(P["spacing"]["z"])
    pitch = int(P["row_pitch"])
    out = []
    mac = [i for i, c in enumerate(P["cells"]) if "macro" in c]
    for name, want in (("under the stack", 0), ("inside the stack", 1)):
        idx = [i for i in mac if min(int(P["cells"][i]["macro"].get("layer", 0)), 1) == want]
        if not idx:
            continue
        c = [P["cells"][i] for i in idx]
        pl = Plane([v["w"] for v in c], [v["d"] for v in c],
                   [pos[v["name"]][0] for v in c], [pos[v["name"]][1] for v in c],
                   [sx] * len(c), [max(W - v["w"] - sx, sx) for v in c],
                   [uniform_rows(Zd, v["d"], sz, pitch) for v in c], sx, sz)
        out.append((name, idx, pl))
    return out


def main():
    P = json.load(open(sys.argv[1]))
    S = json.load(open(sys.argv[2]))
    for name, idx, pl in planes_of(P, S["cells"]):
        X0 = [pl.near(H, i, pl.tx[i]) for i in range(pl.k)]
        Z0 = [pl.near(V, i, pl.tz[i]) for i in range(pl.k)]
        g = greedy(pl)
        t0 = time.time()
        r = pl.pack(log=print)
        dt = time.time() - t0
        for tag, got in (("slots", g), ("packed", r)):
            if got is None:
                print(f"{name}: {pl.k} macros, {tag}: no room")
                continue
            dist = [abs(got[0][i] - X0[i]) + abs(got[1][i] - Z0[i]) for i in range(pl.k)]
            print(f"{name}: {pl.k} macros, {tag}: legal {pl.legal(*got)}, moved {sum(1 for v in dist if v)}, "
                  f"blocks {sum(dist)}, max {max(dist)}, cost {pl.cost(*got):.0f}" + (f", {dt:.2f}s" if tag == "packed" else ""))


if __name__ == "__main__":
    main()
