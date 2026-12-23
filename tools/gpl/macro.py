"""Macro legalization and refinement for gpl (docs/macro_placement.md).

Called once global placement has converged, with two or more tier macros:
  1. legalize: every macro to a legal slot with the legalizer's rules
     (src/placer/import.rs abacus_legalize): integer x in [sx, W - w - sx],
     z on a standard-cell row r * pitch (r >= 1), footprints (body + riser
     strips) one spacing apart. Largest macro first, at its gpl position if
     clear, else the free candidate slot with the least squared displacement.
  2. refine: simulated annealing over the legal macro positions (shift,
     swap, jump; every state legal) with the standard cells held at their
     gpl positions. Cost = HPWL of the nets that touch a macro + timing_w x
     the criticality-weighted Manhattan length of the timing arcs that touch
     a macro (gpl's Timing weights). The best state seen is kept.
gpl then pins the macros there and keeps placing the standard cells, so
they follow the macros (mixed-size flow of DREAMPlace / RePlAce: macro
legalization, then fixed-macro cell placement).
"""
import math
import random
import time

import numpy as np

import pack as packing


class MacroPlacer:
    def __init__(self, P, mac, W, Z, sx, sz, pitch, log=print, plane=None):
        self.P, self.mac = P, list(mac)
        self.k = len(self.mac)
        cells = P["cells"]
        self.w = np.array([cells[i]["w"] for i in self.mac], int)
        self.d = np.array([cells[i]["d"] for i in self.mac], int)
        self.W, self.Z = int(W), int(Z)
        self.sx, self.sz, self.pitch = int(sx), int(sz), int(pitch)
        self.x_lo = self.sx
        self.x_hi = np.maximum(self.W - self.w - self.sx, self.sx)
        self.r_hi = np.maximum((self.Z - self.d - self.sz) // self.pitch, 1)
        self.log = log
        # macros inside the stack are a second plane: only macros of the same
        # plane have to stay apart (None: all in one, the 2D rule)
        self.plane = np.zeros(self.k, int) if plane is None else np.array(plane, int)

    # ---- legality (same test as abacus_legalize's `clear`)
    def fits(self, i, x, r):
        z = r * self.pitch
        return self.x_lo <= x <= self.x_hi[i] and 1 <= r <= self.r_hi[i] and z + self.d[i] <= self.Z

    def clear(self, i, x, r, X, R, skip=()):
        z = r * self.pitch
        oz = R * self.pitch
        hit = (x < X + self.w + self.sx) & (X < x + self.w[i] + self.sx) & \
              (z < oz + self.d + self.sz) & (oz < z + self.d[i] + self.sz)
        hit &= self.plane == self.plane[i]
        hit[i] = False
        for j in skip:
            hit[j] = False
        return not hit.any()

    def legal(self, X, R):
        for i in range(self.k):
            if not self.fits(i, X[i], R[i]):
                return False
            if not self.clear(i, X[i], R[i], X, R):
                return False
        return True

    # ---- 1. greedy legalization (the Rust rule, run here so gpl sees it)
    def pack(self, ox, oz):
        """Legal origins by macro packing (tools/gpl/pack.py, the flow's own
        rule in the stack: src/placer/macro_pack.rs), plane by plane: every
        macro gives way a little under the arrangement gpl left. Returns
        (X, R) int arrays or None."""
        X, R = np.zeros(self.k, int), np.zeros(self.k, int)
        for pv in sorted(set(self.plane.tolist())):
            idx = [i for i in range(self.k) if self.plane[i] == pv]
            pl = packing.Plane([self.w[i] for i in idx], [self.d[i] for i in idx], [ox[i] for i in idx],
                               [oz[i] for i in idx], [self.x_lo] * len(idx), [self.x_hi[i] for i in idx],
                               [packing.uniform_rows(self.Z, self.d[i], self.sz, self.pitch) for i in idx],
                               self.sx, self.sz)
            got = pl.pack(log=lambda m: self.log("[gpl] " + m))
            if got is None:
                return None
            for j, i in enumerate(idx):
                X[i], R[i] = got[0][j], got[1][j] // self.pitch
        return X, R

    def legalize(self, ox, oz):
        """ox, oz: macro origins (float). Greedy from three orders (largest
        first, west first, north first), the least total squared
        displacement wins; if none fits, a shelf packing. Returns (X, R) int
        arrays or None."""
        orders = [
            sorted(range(self.k), key=lambda i: (-int(self.w[i]) * int(self.d[i]), i)),
            sorted(range(self.k), key=lambda i: (ox[i], i)),
            sorted(range(self.k), key=lambda i: (oz[i], i)),
        ]
        best = None
        for order in orders:
            r = self._greedy(ox, oz, order)
            if r is None:
                continue
            c = float(((r[0] - ox) ** 2 + (r[1] * self.pitch - oz) ** 2).sum())
            if best is None or c < best[0]:
                best = (c, r)
        if best is not None:
            return best[1]
        r = self._shelf(ox, oz)
        if r is not None:
            self.log("[gpl] macro legalization: greedy found no slot, shelf packing used")
        return r

    def _shelf(self, ox, oz):
        """Shelves: macros by depth (deepest first) left to right; a shelf
        holds macros while they fit the die width, the next shelf starts one
        spacing below its deepest macro (row-snapped). Within the shelves
        the macros keep their gpl x order."""
        k = self.k
        order = sorted(range(k), key=lambda i: (-int(self.d[i]), i))
        shelves, cur, wsum = [], [], self.sx
        for i in order:
            if cur and wsum + self.w[i] + self.sx > self.W - self.sx:
                shelves.append(cur)
                cur, wsum = [], self.sx
            cur.append(i)
            wsum += self.w[i] + self.sx
        if cur:
            shelves.append(cur)
        X = np.zeros(k, int)
        R = np.zeros(k, int)
        r = 1
        for sh in shelves:
            sh = sorted(sh, key=lambda i: (ox[i], i))
            x = self.sx
            for i in sh:
                X[i], R[i] = x, r
                x += self.w[i] + self.sx
            deep = max(self.d[i] for i in sh)
            r += -(-(deep + self.sz) // self.pitch)
        return (X, R) if self.legal(X, R) else None

    def _greedy(self, ox, oz, order):
        k = self.k
        X = np.full(k, -10**9, int)
        R = np.full(k, -10**6, int)
        done = []
        for i in order:
            x0 = int(min(max(round(ox[i]), self.x_lo), self.x_hi[i]))
            r0 = int(min(max(round(oz[i] / self.pitch), 1), self.r_hi[i]))
            if self.fits(i, x0, r0) and self.clear(i, x0, r0, X, R):
                X[i], R[i] = x0, r0
            else:
                xs = {x0, self.x_lo, int(self.x_hi[i])}
                for j in done:
                    xs.add(int(X[j] - self.w[i] - self.sx))
                    xs.add(int(X[j] + self.w[j] + self.sx))
                xs = [x for x in xs if self.x_lo <= x <= self.x_hi[i]]
                best = None
                for r in range(1, int(self.r_hi[i]) + 1):
                    if not self.fits(i, xs[0], r):
                        continue
                    dz = (r * self.pitch - oz[i]) ** 2
                    if best is not None and dz >= best[0]:
                        continue
                    for x in xs:
                        c = (x - ox[i]) ** 2 + dz
                        if (best is None or c < best[0]) and self.clear(i, x, r, X, R):
                            best = (c, x, r)
                if best is None:
                    return None
                X[i], R[i] = best[1], best[2]
            done.append(i)
        return X, R

    # ---- 2. cost model: nets and timing arcs that touch a macro
    def build_cost(self, pin_cell, pin_off, pin_net, n_nets, px, pz, arcs=None, timing_w=0.0):
        """pin_* numpy (pin_cell -1 = fixed port); px, pz: current absolute
        pin positions (standard cells at their gpl positions). arcs: (src
        pin, dst pin, weight) numpy arrays, or None."""
        mi = {c: j for j, c in enumerate(self.mac)}
        owner = np.array([mi.get(int(c), -1) for c in pin_cell])
        is_m = owner >= 0
        nets = np.unique(pin_net[is_m])
        self.nets = nets
        nid = {int(n): j for j, n in enumerate(nets)}
        m = len(nets)
        # fixed bbox per macro net (all non-macro pins); empty = +-inf
        fl = np.full((m, 2), np.inf)
        fh = np.full((m, 2), -np.inf)
        sel = np.isin(pin_net, nets) & ~is_m
        jn = np.array([nid[int(n)] for n in pin_net[sel]], int)
        np.minimum.at(fl[:, 0], jn, px[sel])
        np.minimum.at(fl[:, 1], jn, pz[sel])
        np.maximum.at(fh[:, 0], jn, px[sel])
        np.maximum.at(fh[:, 1], jn, pz[sel])
        self.fl, self.fh = fl, fh
        # macro pin entries: (net j, macro, offset bbox) per (net, macro)
        ent = {}
        for p in np.nonzero(is_m)[0]:
            key = (nid[int(pin_net[p])], int(owner[p]))
            ox, oz = float(pin_off[p, 0]), float(pin_off[p, 1])
            e = ent.get(key)
            ent[key] = [ox, ox, oz, oz] if e is None else [min(e[0], ox), max(e[1], ox), min(e[2], oz), max(e[3], oz)]
        keys = sorted(ent)
        self.e_net = np.array([a for a, _ in keys], int)
        self.e_mac = np.array([b for _, b in keys], int)
        self.e_off = np.array([ent[t] for t in keys], float)
        # per macro: its nets, and every entry on those nets
        self.nets_of = [np.unique(self.e_net[self.e_mac == i]) for i in range(self.k)]
        self.ents_of = [np.nonzero(np.isin(self.e_net, self.nets_of[i]))[0] for i in range(self.k)]
        # timing arcs with a macro end: other end fixed (or another macro)
        self.timing_w = timing_w
        self.a_w = None
        if arcs is not None and timing_w > 0:
            s, t, wt = arcs
            ms, mt = owner[s], owner[t]
            keep = ((ms >= 0) | (mt >= 0)) & (wt > 1e-3)
            s, t, wt, ms, mt = s[keep], t[keep], wt[keep], ms[keep], mt[keep]
            self.a_w = wt
            self.a_ms, self.a_mt = ms, mt
            # absolute position for non-macro ends, offset for macro ends
            self.a_s = np.where(ms[:, None] >= 0, pin_off[s], np.stack([px[s], pz[s]], 1))
            self.a_t = np.where(mt[:, None] >= 0, pin_off[t], np.stack([px[t], pz[t]], 1))
            self.arcs_of = [np.nonzero((ms == i) | (mt == i))[0] for i in range(self.k)]

    def build_hold(self, sc, dc, flop, cell_x, cell_z, clk_xy, hold_w, margin_rt=16.0, depth=6, bpr=13.5):
        """Clock-skew (hold) proxy. gpl models a cell's clock arrival as its
        Manhattan distance from the clock port / `bpr`. A macro whose clock
        arrives much earlier than a flop it feeds through a short path (or
        much later than a flop that feeds it) forces a longer hold-planned
        clock high time. For each macro: the flops within `depth` comb levels
        downstream (out) and upstream (in); cost = hold_w x bpr x the worst
        excess skew beyond `margin_rt` (only the worst pair sets the high).
        sc, dc: timing arcs as source / sink cell (sink -1 = output port,
        source n = input port); flop: per cell (+ virtual input cell n)."""
        self.hold_w = hold_w
        if hold_w <= 0 or clk_xy is None:
            return
        n = len(cell_x)
        out_adj, in_adj = {}, {}
        for a, b in zip(sc.tolist(), dc.tolist()):
            if b < 0 or a >= n:
                continue
            out_adj.setdefault(a, []).append(b)
            in_adj.setdefault(b, []).append(a)

        def reach(start, adj):
            seen, front, hit = {start}, [start], set()
            for _ in range(depth):
                nxt = []
                for c in front:
                    for d in adj.get(c, ()):
                        if d in seen:
                            continue
                        seen.add(d)
                        if flop[d]:
                            hit.add(d)
                        else:
                            nxt.append(d)
                front = nxt
            hit.discard(start)
            return np.array(sorted(hit), int)

        cx, cz = clk_xy
        clk = (np.abs(cell_x - cx) + np.abs(cell_z - cz)) / bpr
        self.clk_xy, self.bpr, self.hmargin = clk_xy, bpr, margin_rt
        self.h_out = [clk[reach(m, out_adj)] for m in self.mac]
        self.h_in = [clk[reach(m, in_adj)] for m in self.mac]

    def _hold_cost(self, idx, X, Z):
        if getattr(self, "hold_w", 0) <= 0 or not hasattr(self, "h_out"):
            return 0.0
        c = 0.0
        cx, cz = self.clk_xy
        for i in idx:
            cm = (abs(X[i] + self.w[i] / 2.0 - cx) + abs(Z[i] + self.d[i] / 2.0 - cz)) / self.bpr
            e = 0.0
            if len(self.h_out[i]):
                e = max(e, float(self.h_out[i].max()) - cm - self.hmargin)
            if len(self.h_in[i]):
                e = max(e, cm - float(self.h_in[i].min()) - self.hmargin)
            c += max(0.0, e)
        return self.hold_w * self.bpr * c

    def _net_cost(self, js, ents, X, Z):
        """HPWL of nets js (sorted unique) with macro entries `ents`."""
        lo = self.fl[js].copy()
        hi = self.fh[js].copy()
        loc = np.searchsorted(js, self.e_net[ents])
        mx = X[self.e_mac[ents]]
        mz = Z[self.e_mac[ents]]
        o = self.e_off[ents]
        np.minimum.at(lo[:, 0], loc, mx + o[:, 0])
        np.maximum.at(hi[:, 0], loc, mx + o[:, 1])
        np.minimum.at(lo[:, 1], loc, mz + o[:, 2])
        np.maximum.at(hi[:, 1], loc, mz + o[:, 3])
        return float((hi - lo).sum())

    def _arc_cost(self, a, X, Z):
        if self.a_w is None or len(a) == 0:
            return 0.0
        ms, mt = self.a_ms[a], self.a_mt[a]
        sp = self.a_s[a].copy()
        tp = self.a_t[a].copy()
        h = ms >= 0
        sp[h, 0] += X[ms[h]]
        sp[h, 1] += Z[ms[h]]
        h = mt >= 0
        tp[h, 0] += X[mt[h]]
        tp[h, 1] += Z[mt[h]]
        return self.timing_w * float((self.a_w[a] * np.abs(sp - tp).sum(1)).sum())

    def cost_of(self, idx, X, R):
        """Cost of every net / arc that touches the macros in idx."""
        Z = R * self.pitch
        js = np.unique(np.concatenate([self.nets_of[i] for i in idx]))
        ents = np.unique(np.concatenate([self.ents_of[i] for i in idx]))
        c = self._net_cost(js, ents, X.astype(float), Z.astype(float))
        if self.a_w is not None:
            a = np.unique(np.concatenate([self.arcs_of[i] for i in idx]))
            c += self._arc_cost(a, X.astype(float), Z.astype(float))
        c += self._hold_cost(idx, X.astype(float), Z.astype(float))
        return c

    def total(self, X, R):
        return self.cost_of(range(self.k), X, R)

    # ---- simulated annealing over legal states
    def anneal(self, X, R, seed=0, moves=None, budget_s=60.0):
        rng = random.Random(seed)
        k = self.k
        X, R = X.copy(), R.copy()
        cur = self.total(X, R)
        best = (cur, X.copy(), R.copy())
        start = cur
        moves = moves or max(4000, 800 * k)
        nrows = int(self.r_hi.max())

        def propose(scale):
            t = rng.random()
            if t < 0.6:  # shift one macro
                i = rng.randrange(k)
                s = max(1.0, scale * self.W)
                x = int(round(X[i] + rng.gauss(0, s)))
                r = int(round(R[i] + rng.gauss(0, max(0.5, scale * nrows))))
                x = min(max(x, self.x_lo), int(self.x_hi[i]))
                r = min(max(r, 1), int(self.r_hi[i]))
                return [(i, x, r)]
            if t < 0.85 and k >= 2:  # swap two macros (centres, then snapped)
                i, j = rng.sample(range(k), 2)
                ci = (X[i] + self.w[i] / 2, R[i] * self.pitch + self.d[i] / 2)
                cj = (X[j] + self.w[j] / 2, R[j] * self.pitch + self.d[j] / 2)
                out = []
                for a, c in ((i, cj), (j, ci)):
                    x = int(round(c[0] - self.w[a] / 2))
                    r = int(round((c[1] - self.d[a] / 2) / self.pitch))
                    out.append((a, min(max(x, self.x_lo), int(self.x_hi[a])), min(max(r, 1), int(self.r_hi[a]))))
                return out
            i = rng.randrange(k)  # jump anywhere
            return [(i, rng.randint(self.x_lo, int(self.x_hi[i])), rng.randint(1, int(self.r_hi[i])))]

        def try_move(mv):
            idx = [m[0] for m in mv]
            for (i, x, r) in mv:
                if not self.fits(i, x, r):
                    return None
            old = [(i, X[i], R[i]) for i in idx]
            for (i, x, r) in mv:
                X[i], R[i] = x, r
            ok = all(self.clear(i, X[i], R[i], X, R) for i in idx)
            if not ok:
                for (i, x, r) in old:
                    X[i], R[i] = x, r
                return None
            new_c = self.cost_of(idx, X, R)
            for (i, x, r) in old:
                X[i], R[i] = x, r
            old_c = self.cost_of(idx, X, R)
            return new_c - old_c

        # initial temperature: mean |delta| of a few legal random moves
        ds = []
        for _ in range(200):
            mv = propose(0.05)
            dlt = try_move(mv)
            if dlt is not None:
                ds.append(abs(dlt))
        T0 = (np.mean(ds) if ds else 1.0) * 0.5 + 1e-9
        T = T0
        t0 = time.time()
        acc = 0
        n_done = 0
        alpha = (1e-3) ** (1.0 / moves)
        for n_done in range(moves):
            frac = T / T0
            scale = max(0.003, 0.25 * frac)
            mv = propose(scale)
            dlt = try_move(mv)
            if dlt is not None and (dlt <= 0 or rng.random() < math.exp(-dlt / T)):
                for (i, x, r) in mv:
                    X[i], R[i] = x, r
                cur += dlt
                acc += 1
                if cur < best[0] - 1e-9:
                    best = (cur, X.copy(), R.copy())
            T *= alpha
            if n_done % 1000 == 0 and time.time() - t0 > budget_s:
                break
        bc, bX, bR = best
        exact = self.total(bX, bR)
        self.log(f"[gpl] macro SA: {n_done + 1} moves, {acc} accepted, cost {start:.0f} -> {exact:.0f} "
                 f"({100 * (exact - start) / max(start, 1):+.1f}%), {time.time() - t0:.1f}s")
        assert self.legal(bX, bR)
        return bX, bR
