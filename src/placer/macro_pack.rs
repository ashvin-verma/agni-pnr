//! Macro packing: legal macro origins as close to the placer's as the die allows.
//!
//! One plane of macros (those under the stack, or those inside it; the planes
//! do not see each other, `macro_layers`). Legal: x in [xlo, xhi], z on a row
//! start, and two footprints at least one spacing apart, which for a pair
//! means one of
//!
//! ```text
//! west-of:   x_b >= x_a + w_a + sx        north-of:   z_b >= z_a + d_a + sz
//! ```
//!
//! The slot search (`slots`, the legalizer's first rule) places one macro at a
//! time, the largest first, each later one at the nearest free slot. The first
//! macros then decide where the free room is, and a later one can find none
//! in a die that holds them all; the die grew by 10% per side for that on
//! pico_tdma8n_rf (docs/routing_3d.md section 5.8). Here every pair gets its
//! relation first, from the placer's positions (the axis on which the two are
//! further apart, the one to the west or north first), which gives one
//! constraint graph per axis. While a graph is longer than the die, a pair on
//! its longest chain goes to the other axis. Then the origins are those of
//! the least weighted squared displacement under the relations (a small QP
//! per axis, Hildreth's method), rounded onto the grid, and pairs that hold
//! each other are tried on the other axis while that lowers the displacement.
//!
//! So the macros keep the placer's arrangement (who is beside whom) and all of
//! them give way a little instead of one jumping across the die: the cells
//! placed between them stay where the placer put them.
//!
//! When the placer's arrangement cannot be repaired, the relations come from a
//! legal arrangement built without it (the slot search if it finds one, else
//! shelves filled north to south), and the same least-displacement step pulls
//! that towards the targets. The slot search's own result is always a
//! candidate, so the packing never moves the macros further (in weighted
//! squared displacement) than the slots did.
//!
//! `tools/gpl/pack.py` is the same algorithm for gpl (`--macro-place pack`).

pub const H: usize = 0;
pub const V: usize = 1;
/// Limits of the search, so a plane of a hundred macros still packs in seconds:
/// pairs turned by the repair, and pairs tried on the other axis afterwards.
const MAX_TURNS: usize = 6000;
const MAX_TRIES: usize = 200;

/// One macro of a plane.
#[derive(Clone, Debug)]
pub struct Item {
    pub w: i32,
    pub d: i32,
    /// the placer's origin
    pub tx: f64,
    pub tz: f64,
    /// the legal origin nearest the target (the slot search's first choice)
    pub near: (i32, i32),
    /// legal x: xlo..=xhi
    pub xlo: i32,
    pub xhi: i32,
    /// legal row starts, ascending
    pub zs: Vec<i32>,
}

pub struct Plane {
    it: Vec<Item>,
    sx: i32,
    sz: i32,
    /// weight of a macro's displacement: its area over the mean area
    m: Vec<f64>,
    /// every row start a multiple of one pitch (0: no such pitch)
    pitch: i32,
    order: [Vec<usize>; 2],
    rank: [Vec<usize>; 2],
}

struct Bounds {
    l: Vec<i32>,
    u: Vec<i32>,
    pred: Vec<Option<usize>>,
    succ: Vec<Option<usize>>,
    /// total by which an earliest coordinate is past the latest, in blocks
    /// (0 = the axis fits the die; a chain that runs off the grid keeps its length)
    bad: i64,
}

type Rel = Vec<u8>;

impl Plane {
    pub fn new(it: Vec<Item>, sx: i32, sz: i32) -> Self {
        let k = it.len();
        let area: Vec<f64> = it.iter().map(|i| f64::from(i.w) * f64::from(i.d)).collect();
        let mean = (area.iter().sum::<f64>() / k.max(1) as f64).max(1.0);
        let m = area.iter().map(|a| (a / mean).max(1e-6)).collect();
        let mut pitch = 0;
        if k > 0 && it.iter().all(|i| !i.zs.is_empty()) {
            let z = &it[0].zs;
            let p = if z.len() == 1 { z[0] } else { z[1] - z[0] };
            if p > 0 && it.iter().all(|i| i.zs.iter().all(|v| v % p == 0)) {
                pitch = p;
            }
        }
        let mut pl = Plane { it, sx, sz, m, pitch, order: [Vec::new(), Vec::new()], rank: [Vec::new(), Vec::new()] };
        let (tx, tz): (Vec<f64>, Vec<f64>) = pl.it.iter().map(|i| (i.tx, i.tz)).unzip();
        pl.set_order(&tx, &tz);
        pl
    }

    fn k(&self) -> usize {
        self.it.len()
    }

    /// The order of the relations on each axis: by the centre at (x, z), index
    /// on ties. A pair's west / north macro is the earlier one, so both
    /// constraint graphs are acyclic whatever the relations.
    fn set_order(&mut self, x: &[f64], z: &[f64]) {
        let k = self.k();
        for ax in [H, V] {
            let c: Vec<f64> = (0..k)
                .map(|i| if ax == H { x[i] + f64::from(self.it[i].w) / 2.0 } else { z[i] + f64::from(self.it[i].d) / 2.0 })
                .collect();
            let mut o: Vec<usize> = (0..k).collect();
            o.sort_by(|&a, &b| c[a].partial_cmp(&c[b]).unwrap().then(a.cmp(&b)));
            let mut r = vec![0; k];
            for (p, &i) in o.iter().enumerate() {
                r[i] = p;
            }
            self.order[ax] = o;
            self.rank[ax] = r;
        }
    }

    fn pair(&self, i: usize, j: usize) -> usize {
        i.min(j) * self.k() + i.max(j)
    }

    /// (a, b): a is west (H) or north (V) of b.
    fn first(&self, ax: usize, i: usize, j: usize) -> (usize, usize) {
        if self.rank[ax][i] < self.rank[ax][j] {
            (i, j)
        } else {
            (j, i)
        }
    }

    /// What the pair's second macro keeps from the origin of the first, a.
    fn gap(&self, ax: usize, a: usize) -> i32 {
        if ax == H {
            return self.it[a].w + self.sx;
        }
        let g = self.it[a].d + self.sz;
        if self.pitch > 0 {
            (g + self.pitch - 1) / self.pitch * self.pitch
        } else {
            g
        }
    }

    /// Free blocks between the two on an axis at (x, z); negative: they overlap on it.
    fn room(&self, ax: usize, i: usize, j: usize, x: &[f64], z: &[f64]) -> f64 {
        let (a, b) = self.first(ax, i, j);
        let t = if ax == H { x } else { z };
        t[b] - t[a] - f64::from(self.gap(ax, a))
    }

    fn lo(&self, ax: usize, i: usize) -> i32 {
        if ax == H {
            self.it[i].xlo
        } else {
            self.it[i].zs[0]
        }
    }

    fn hi(&self, ax: usize, i: usize) -> i32 {
        if ax == H {
            self.it[i].xhi
        } else {
            *self.it[i].zs.last().unwrap()
        }
    }

    /// A coordinate off the grid, for the length of a chain that does not
    /// fit: v itself, on the row pitch where there is one.
    fn past(&self, ax: usize, v: i32, up: bool) -> i32 {
        if ax == V && self.pitch > 0 {
            let p = self.pitch;
            if up {
                -((-v).div_euclid(p)) * p
            } else {
                v.div_euclid(p) * p
            }
        } else {
            v
        }
    }

    /// Smallest legal coordinate >= v.
    fn up(&self, ax: usize, i: usize, v: i32) -> Option<i32> {
        if ax == H {
            let v = v.max(self.it[i].xlo);
            return (v <= self.it[i].xhi).then_some(v);
        }
        let z = &self.it[i].zs;
        z.get(z.partition_point(|&u| u < v)).copied()
    }

    /// Largest legal coordinate <= v.
    fn down(&self, ax: usize, i: usize, v: i32) -> Option<i32> {
        if ax == H {
            let v = v.min(self.it[i].xhi);
            return (v >= self.it[i].xlo).then_some(v);
        }
        let z = &self.it[i].zs;
        let p = z.partition_point(|&u| u <= v);
        (p > 0).then(|| z[p - 1])
    }

    /// The legal coordinate nearest v (the lower one on a tie).
    fn nearest(&self, ax: usize, i: usize, v: f64) -> i32 {
        if ax == H {
            return (v.round() as i32).clamp(self.it[i].xlo, self.it[i].xhi);
        }
        let z = &self.it[i].zs;
        let p = z.partition_point(|&u| f64::from(u) < v);
        let mut best = z[p.min(z.len() - 1)];
        if p > 0 && (f64::from(z[p - 1]) - v).abs() <= (f64::from(best) - v).abs() {
            best = z[p - 1];
        }
        best
    }

    /// The earliest and latest legal coordinate of every macro on an axis
    /// under the relations, and the pair that set each.
    fn bounds(&self, rel: &Rel, ax: usize) -> Bounds {
        let k = self.k();
        let order = &self.order[ax];
        let (mut l, mut u) = (vec![0; k], vec![0; k]);
        let (mut pred, mut succ) = (vec![None; k], vec![None; k]);
        for (pos, &b) in order.iter().enumerate() {
            let (mut v, mut who) = (self.lo(ax, b), None);
            for &a in &order[..pos] {
                if usize::from(rel[self.pair(a, b)]) == ax && l[a] + self.gap(ax, a) > v {
                    v = l[a] + self.gap(ax, a);
                    who = Some(a);
                }
            }
            l[b] = self.up(ax, b, v).unwrap_or_else(|| self.past(ax, v, true));
            pred[b] = who;
        }
        for pos in (0..k).rev() {
            let a = order[pos];
            let (mut v, mut who) = (self.hi(ax, a), None);
            for &b in &order[pos + 1..] {
                if usize::from(rel[self.pair(a, b)]) == ax && u[b] - self.gap(ax, a) < v {
                    v = u[b] - self.gap(ax, a);
                    who = Some(b);
                }
            }
            u[a] = self.down(ax, a, v).unwrap_or_else(|| self.past(ax, v, false));
            succ[a] = who;
        }
        let bad = (0..k).map(|i| (i64::from(l[i]) - i64::from(u[i])).max(0)).sum();
        Bounds { l, u, pred, succ, bad }
    }

    /// Least weighted squared displacement on one axis under the relations
    /// (Hildreth's method on the dual), then onto the grid in the order of the
    /// axis, never past a macro's latest legal coordinate `u`.
    fn solve(&self, rel: &Rel, ax: usize, u: &[i32]) -> Vec<i32> {
        let k = self.k();
        let order = &self.order[ax];
        let t: Vec<f64> = self.it.iter().map(|i| if ax == H { i.tx } else { i.tz }).collect();
        let mut edges: Vec<(usize, usize, f64, f64)> = Vec::new();
        for (pos, &b) in order.iter().enumerate() {
            for &a in &order[..pos] {
                if usize::from(rel[self.pair(a, b)]) == ax {
                    edges.push((a, b, f64::from(self.gap(ax, a)), 1.0 / (1.0 / self.m[a] + 1.0 / self.m[b])));
                }
            }
        }
        let lo: Vec<f64> = (0..k).map(|i| f64::from(self.lo(ax, i))).collect();
        let hi: Vec<f64> = (0..k).map(|i| f64::from(self.hi(ax, i))).collect();
        let mut x: Vec<f64> = (0..k).map(|i| t[i].clamp(lo[i], hi[i].max(lo[i]))).collect();
        let mut lam = vec![0.0f64; edges.len()];
        let (mut ll, mut lh) = (vec![0.0f64; k], vec![0.0f64; k]);
        let inv: Vec<f64> = self.m.iter().map(|v| 1.0 / v).collect();
        for _ in 0..4000 {
            let mut worst = 0.0f64;
            for (e, &(a, b, g, wab)) in edges.iter().enumerate() {
                let dl = (-lam[e]).max((g - (x[b] - x[a])) * wab);
                if dl != 0.0 {
                    lam[e] += dl;
                    x[a] -= dl * inv[a];
                    x[b] += dl * inv[b];
                    worst = worst.max(dl.abs() * (inv[a] + inv[b]));
                }
            }
            for i in 0..k {
                let dl = (-ll[i]).max((lo[i] - x[i]) * self.m[i]);
                if dl != 0.0 {
                    ll[i] += dl;
                    x[i] += dl * inv[i];
                    worst = worst.max(dl.abs() * inv[i]);
                }
                let dl = (-lh[i]).max((x[i] - hi[i]) * self.m[i]);
                if dl != 0.0 {
                    lh[i] += dl;
                    x[i] -= dl * inv[i];
                    worst = worst.max(dl.abs() * inv[i]);
                }
            }
            if worst < 0.01 {
                break;
            }
        }
        let mut out = vec![0; k];
        for (pos, &b) in order.iter().enumerate() {
            let mut v = self.lo(ax, b);
            for &a in &order[..pos] {
                if usize::from(rel[self.pair(a, b)]) == ax {
                    v = v.max(out[a] + self.gap(ax, a));
                }
            }
            // the bounds fit, so a legal coordinate >= v exists and is <= u[b]
            let floor = self.up(ax, b, v).unwrap_or(u[b]);
            out[b] = self.nearest(ax, b, x[b]).max(floor).min(u[b]);
        }
        out
    }

    pub fn cost(&self, at: &[(i32, i32)]) -> f64 {
        (0..self.k())
            .map(|i| self.m[i] * ((f64::from(at[i].0) - self.it[i].tx).powi(2) + (f64::from(at[i].1) - self.it[i].tz).powi(2)))
            .sum()
    }

    pub fn clear(&self, i: usize, at: (i32, i32), j: usize, bt: (i32, i32)) -> bool {
        let (a, b) = (&self.it[i], &self.it[j]);
        !(at.0 < bt.0 + b.w + self.sx && bt.0 < at.0 + a.w + self.sx && at.1 < bt.1 + b.d + self.sz && bt.1 < at.1 + a.d + self.sz)
    }

    pub fn legal(&self, at: &[(i32, i32)]) -> bool {
        let k = self.k();
        (0..k).all(|i| {
            let m = &self.it[i];
            (m.xlo..=m.xhi).contains(&at[i].0)
                && m.zs.binary_search(&at[i].1).is_ok()
                && (i + 1..k).all(|j| self.clear(i, at[i], j, at[j]))
        })
    }

    /// Origins under the relations, or None when an axis does not fit.
    fn place(&self, rel: &Rel) -> Option<Vec<(i32, i32)>> {
        let bx = self.bounds(rel, H);
        let bz = self.bounds(rel, V);
        if bx.bad != 0 || bz.bad != 0 {
            return None;
        }
        let x = self.solve(rel, H, &bx.u);
        let z = self.solve(rel, V, &bz.u);
        Some(x.into_iter().zip(z).collect())
    }

    /// The relation of every pair at (x, z): the axis with more room.
    fn relations(&self, x: &[f64], z: &[f64]) -> Rel {
        let k = self.k();
        let mut rel = vec![H as u8; k * k];
        for i in 0..k {
            for j in i + 1..k {
                if self.room(H, i, j, x, z) < self.room(V, i, j, x, z) {
                    rel[i * k + j] = V as u8;
                }
            }
        }
        rel
    }

    /// While an axis is longer than the die, a pair of its longest chain goes
    /// to the other axis (the flip that leaves the least excess). The number
    /// of flips, or None when it does not end.
    fn repair(&self, rel: &mut Rel) -> Option<usize> {
        let k = self.k();
        let (tx, tz): (Vec<f64>, Vec<f64>) = self.it.iter().map(|i| (i.tx, i.tz)).unzip();
        let mut tabu = vec![-1i64; k * k];
        let mut flips = 0;
        for step in 0..(8 * k * k + 8).min(MAX_TURNS) as i64 {
            let b = [self.bounds(rel, H), self.bounds(rel, V)];
            if b[H].bad + b[V].bad == 0 {
                return Some(flips);
            }
            let ax = if b[H].bad >= b[V].bad { H } else { V };
            let bb = &b[ax];
            // the macro furthest past its latest coordinate (the lowest index on a tie)
            let mut v = 0;
            for i in 1..k {
                if i64::from(bb.l[i]) - i64::from(bb.u[i]) > i64::from(bb.l[v]) - i64::from(bb.u[v]) {
                    v = i;
                }
            }
            let mut chain: Vec<(usize, usize)> = Vec::new();
            let mut c = v;
            while let Some(p) = bb.pred[c] {
                chain.push((p, c));
                c = p;
            }
            c = v;
            while let Some(s) = bb.succ[c] {
                chain.push((c, s));
                c = s;
            }
            // a pair turned in the last few steps only when the rest of the
            // chain was too (then the one turned longest ago)
            let mut best: Option<((i64, i64, f64, usize), usize)> = None;
            for &(a, c2) in &chain {
                let p = self.pair(a, c2);
                rel[p] = (1 - ax) as u8;
                let t2 = self.bounds(rel, H).bad + self.bounds(rel, V).bad;
                rel[p] = ax as u8;
                let recent = if tabu[p] >= step { tabu[p] + 1 } else { 0 };
                let key = (recent, t2, -self.room(1 - ax, a, c2, &tx, &tz), p);
                let less = best.as_ref().map_or(true, |(bk, _)| {
                    (key.0, key.1) < (bk.0, bk.1)
                        || ((key.0, key.1) == (bk.0, bk.1) && (key.2 < bk.2 || (key.2 == bk.2 && key.3 < bk.3)))
                });
                if less {
                    best = Some((key, p));
                }
            }
            let (_, p) = best?;
            rel[p] = (1 - ax) as u8;
            tabu[p] = step + 6; // not straight back
            flips += 1;
        }
        None
    }

    /// Pairs that hold each other: the other axis, while the displacement
    /// falls. Returns the number tried.
    fn improve(&self, rel: &mut Rel, at: &mut Vec<(i32, i32)>) -> usize {
        let k = self.k();
        let mut best = self.cost(at);
        let mut tried = 0;
        for _ in 0..3 {
            let mut better = false;
            let mut tight: Vec<(usize, usize)> = Vec::new();
            for i in 0..k {
                for j in i + 1..k {
                    let ax = usize::from(rel[i * k + j]);
                    let (a, b) = self.first(ax, i, j);
                    let (ca, cb) = if ax == H { (at[a].0, at[b].0) } else { (at[a].1, at[b].1) };
                    if cb - ca == self.gap(ax, a) {
                        tight.push((i, j));
                    }
                }
            }
            for (i, j) in tight {
                if tried >= MAX_TRIES {
                    return tried;
                }
                let ax = rel[i * k + j];
                rel[i * k + j] = 1 - ax;
                tried += 1;
                if let Some(got) = self.place(rel) {
                    let c = self.cost(&got);
                    if c < best - 1e-6 {
                        best = c;
                        *at = got;
                        better = true;
                        continue;
                    }
                }
                rel[i * k + j] = ax;
            }
            if !better {
                break;
            }
        }
        tried
    }

    /// A legal arrangement, nearer the targets with every state legal: macros
    /// of one size change places, and a macro moves to a free slot (the slot
    /// search's candidates), while the displacement falls.
    fn settle(&self, at: &mut [(i32, i32)]) {
        let k = self.k();
        let own = |i: usize, p: (i32, i32)| {
            self.m[i] * ((f64::from(p.0) - self.it[i].tx).powi(2) + (f64::from(p.1) - self.it[i].tz).powi(2))
        };
        let same = |i: usize, j: usize| {
            let (a, b) = (&self.it[i], &self.it[j]);
            (a.w, a.d, a.xlo, a.xhi) == (b.w, b.d, b.xlo, b.xhi) && a.zs == b.zs
        };
        let mut by_size: Vec<usize> = (0..k).collect();
        by_size.sort_by_key(|&i| (std::cmp::Reverse(i64::from(self.it[i].w) * i64::from(self.it[i].d)), i));
        for _ in 0..8 {
            let mut moved = false;
            for i in 0..k {
                for j in i + 1..k {
                    if same(i, j) && own(i, at[j]) + own(j, at[i]) < own(i, at[i]) + own(j, at[j]) - 1e-9 {
                        at.swap(i, j);
                        moved = true;
                    }
                }
            }
            for &i in &by_size {
                let m = &self.it[i];
                let mut xs = vec![m.near.0, m.xlo, m.xhi];
                for j in (0..k).filter(|&j| j != i) {
                    xs.push(at[j].0 - m.w - self.sx);
                    xs.push(at[j].0 + self.it[j].w + self.sx);
                }
                xs.retain(|x| (m.xlo..=m.xhi).contains(x));
                xs.sort_unstable();
                xs.dedup();
                let mut best = (own(i, at[i]) - 1e-9, at[i]);
                for &z in &m.zs {
                    if self.m[i] * (f64::from(z) - m.tz).powi(2) >= best.0 {
                        continue;
                    }
                    for &x in &xs {
                        let c = own(i, (x, z));
                        if c < best.0 && (0..k).all(|j| j == i || self.clear(i, (x, z), j, at[j])) {
                            best = (c, (x, z));
                        }
                    }
                }
                if best.1 != at[i] {
                    at[i] = best.1;
                    moved = true;
                }
            }
            if !moved {
                break;
            }
        }
    }

    /// A legal arrangement pulled towards the targets under its own relations.
    fn from_seed(&mut self, mut seed: Vec<(i32, i32)>) -> (Vec<(i32, i32)>, usize) {
        self.settle(&mut seed);
        let (x, z): (Vec<f64>, Vec<f64>) = seed.iter().map(|&(x, z)| (f64::from(x), f64::from(z))).unzip();
        self.set_order(&x, &z);
        let mut rel = self.relations(&x, &z);
        match self.place(&rel) {
            Some(mut got) if self.legal(&got) => {
                let tried = self.improve(&mut rel, &mut got);
                if self.legal(&got) && self.cost(&got) <= self.cost(&seed) {
                    (got, tried)
                } else {
                    (seed, 0)
                }
            }
            _ => (seed, 0),
        }
    }

    /// Legal origins and how they were found, or None when no arrangement was
    /// found. A plane whose macros are all clear at `near` stays there.
    pub fn pack(&mut self) -> Option<(Vec<(i32, i32)>, String)> {
        let k = self.k();
        if k == 0 {
            return Some((Vec::new(), String::new()));
        }
        if self.it.iter().any(|i| i.xhi < i.xlo || i.zs.is_empty()) {
            return None;
        }
        let near: Vec<(i32, i32)> = self.it.iter().map(|i| i.near).collect();
        if self.legal(&near) {
            return Some((near, "at the targets".into()));
        }
        let mut best: Option<(f64, Vec<(i32, i32)>, String)> = None;
        let offer = |pl: &Plane, at: Vec<(i32, i32)>, how: String, best: &mut Option<(f64, Vec<(i32, i32)>, String)>| {
            if !pl.legal(&at) {
                return;
            }
            let c = pl.cost(&at);
            if best.as_ref().map_or(true, |b| c < b.0) {
                *best = Some((c, at, how));
            }
        };
        // 1. the placer's arrangement, repaired
        let (tx, tz): (Vec<f64>, Vec<f64>) = self.it.iter().map(|i| (i.tx, i.tz)).unzip();
        self.set_order(&tx, &tz);
        let mut rel = self.relations(&tx, &tz);
        if let Some(flips) = self.repair(&mut rel) {
            if let Some(mut got) = self.place(&rel) {
                let tried = self.improve(&mut rel, &mut got);
                offer(self, got, format!("the placer's arrangement, {flips} pairs turned, {tried} tried on the other axis"), &mut best);
            }
        }
        // 2. the slot search's arrangement, pulled towards the targets
        if let Ok(seed) = slots(self) {
            let (got, tried) = self.from_seed(seed);
            offer(self, got, format!("the slot search's arrangement, {tried} tried on the other axis"), &mut best);
        }
        // 3. shelves, when neither holds the macros
        if best.is_none() {
            if let Some(seed) = shelves(self) {
                let (got, tried) = self.from_seed(seed);
                offer(self, got, format!("shelves, {tried} tried on the other axis"), &mut best);
            }
        }
        best.map(|(_, at, how)| (at, how))
    }
}

/// The slot search: the largest macro first at its nearest legal origin; a
/// macro that meets an earlier one goes to the nearest free slot (x at the
/// target, at a die edge or abutting an earlier macro; any row). Err: the
/// macro that found no slot. `abacus_legalize`'s first rule, per plane.
pub fn slots(pl: &Plane) -> Result<Vec<(i32, i32)>, usize> {
    let k = pl.k();
    let mut order: Vec<usize> = (0..k).collect();
    order.sort_by_key(|&i| (std::cmp::Reverse(i64::from(pl.it[i].w) * i64::from(pl.it[i].d)), i));
    let mut at = vec![(0, 0); k];
    let mut done: Vec<usize> = Vec::new();
    for i in order {
        let m = &pl.it[i];
        let clear = |p: (i32, i32)| done.iter().all(|&j| pl.clear(i, p, j, at[j]));
        let mut p = m.near;
        if !clear(p) {
            let mut xs = vec![m.near.0, m.xlo, m.xhi];
            for &j in &done {
                xs.push(at[j].0 - m.w - pl.sx);
                xs.push(at[j].0 + pl.it[j].w + pl.sx);
            }
            xs.retain(|x| (m.xlo..=m.xhi).contains(x));
            xs.sort_unstable();
            xs.dedup();
            let mut best: Option<(f64, (i32, i32))> = None;
            for &z in &m.zs {
                for &x in xs.iter().filter(|&&x| clear((x, z))) {
                    let c = (f64::from(x) - m.tx).powi(2) + (f64::from(z) - m.tz).powi(2);
                    if best.map_or(true, |(bc, _)| c < bc) {
                        best = Some((c, (x, z)));
                    }
                }
            }
            p = best.ok_or(i)?.1;
        }
        at[i] = p;
        done.push(i);
    }
    Ok(at)
}

/// Shelves north to south: the macros by depth (the deepest first) and
/// target z; a shelf holds macros while they fit the width, and inside a
/// shelf they stand in the order of their target x. None when the shelves
/// run past the die.
pub fn shelves(pl: &Plane) -> Option<Vec<(i32, i32)>> {
    let k = pl.k();
    let mut order: Vec<usize> = (0..k).collect();
    order.sort_by(|&a, &b| {
        pl.it[b].d.cmp(&pl.it[a].d).then(pl.it[a].tz.partial_cmp(&pl.it[b].tz).unwrap()).then(a.cmp(&b))
    });
    let lo = pl.it.iter().map(|i| i.xlo).min()?;
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let (mut cur, mut x): (Vec<usize>, i32) = (Vec::new(), lo);
    for i in order {
        if !cur.is_empty() && x > pl.it[i].xhi {
            rows.push(std::mem::take(&mut cur));
            x = lo;
        }
        cur.push(i);
        x += pl.it[i].w + pl.sx;
    }
    if !cur.is_empty() {
        rows.push(cur);
    }
    let mut at = vec![(0, 0); k];
    let mut z = 0;
    for mut sh in rows {
        // one row start for the shelf: the first every member can take
        let mut zz = z;
        for &i in &sh {
            zz = zz.max(pl.up(V, i, z)?);
        }
        sh.sort_by(|&a, &b| pl.it[a].tx.partial_cmp(&pl.it[b].tx).unwrap().then(a.cmp(&b)));
        let mut x = lo;
        for &i in &sh {
            at[i] = (x.max(pl.it[i].xlo), pl.up(V, i, zz)?);
            x = at[i].0 + pl.it[i].w + pl.sx;
        }
        z = sh.iter().map(|&i| at[i].1 + pl.it[i].d + pl.sz).max().unwrap();
    }
    pl.legal(&at).then_some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SX: i32 = 8;
    const SZ: i32 = 8;
    const PITCH: i32 = 22;

    fn rows(zdie: i32, d: i32) -> Vec<i32> {
        let max_r = ((zdie - d - SZ) / PITCH).max(1);
        (1..=max_r).map(|r| r * PITCH).filter(|z| z + d <= zdie).collect()
    }

    fn item(w: i32, d: i32, tx: f64, tz: f64, die: (i32, i32)) -> Item {
        let xhi = (die.0 - w - SX).max(SX);
        let zs = rows(die.1, d);
        let mx = (tx.round() as i32).clamp(SX, xhi);
        let mr = ((tz / f64::from(PITCH)).round() as i32).clamp(1, (zs.len() as i32).max(1));
        Item { w, d, tx, tz, near: (mx, mr * PITCH), xlo: SX, xhi, zs }
    }

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 11) as f64) / ((1u64 << 53) as f64)
        }
        /// roughly normal, sigma 1
        fn gauss(&mut self) -> f64 {
            (0..12).map(|_| self.next()).sum::<f64>() - 6.0
        }
    }

    /// pico_tdma8n_rf's plane under the stack at place.macro_pack 0.8: ten
    /// register files and eight small ROMs in 1232x1232, which only holds
    /// them as a 3 x 4 grid of register-file slots. Targets: that grid in a
    /// random order with noise (what a placer that pushes macros apart leaves).
    fn tdma_plane(seed: u64, sigma: f64) -> Plane {
        let die = (1232, 1232);
        let mut rng = Lcg(seed.wrapping_mul(0x9E3779B97F4A7C15) ^ 0xD1B54A32D192ED03);
        let mut slots: Vec<(f64, f64)> =
            (0..4).flat_map(|r| (0..3).map(move |c| (f64::from(c * 410 + 8), f64::from(r * 290 + 22)))).collect();
        for i in (1..slots.len()).rev() {
            let j = (rng.next() * (i + 1) as f64) as usize;
            slots.swap(i, j.min(i));
        }
        let mut it = Vec::new();
        for i in 0..18 {
            let (w, d) = if i < 10 { (388, 259) } else { (89, 107) };
            let (mut bx, mut bz) = if i < 10 { slots[i] } else { slots[10 + (i - 10) / 4] };
            if i >= 10 {
                bx += f64::from(((i - 10) % 4 % 2) as i32 * 100);
                bz += f64::from(((i - 10) % 4 / 2) as i32 * 120);
            }
            it.push(item(w, d, bx + sigma * rng.gauss(), bz + sigma * rng.gauss(), die));
        }
        Plane::new(it, SX, SZ)
    }

    #[test]
    fn clear_targets_stay() {
        let die = (1000, 1000);
        let mut pl = Plane::new(vec![item(100, 100, 50.0, 44.0, die), item(100, 100, 400.0, 44.0, die), item(50, 60, 60.0, 500.0, die)], SX, SZ);
        let near: Vec<(i32, i32)> = pl.it.iter().map(|i| i.near).collect();
        let (at, how) = pl.pack().unwrap();
        assert_eq!(at, near);
        assert_eq!(how, "at the targets");
        assert_eq!(slots(&pl).unwrap(), near);
    }

    #[test]
    fn overlapping_pair_shares_the_move() {
        // two equal macros on top of each other: each gives way by half
        let die = (1000, 1000);
        let mut pl = Plane::new(vec![item(100, 100, 400.0, 440.0, die), item(100, 100, 440.0, 440.0, die)], SX, SZ);
        let (at, _) = pl.pack().unwrap();
        assert!(pl.legal(&at));
        assert_eq!(at[1].0 - at[0].0, 108);
        assert!((at[0].0 - 400).abs() <= 35 && (at[1].0 - 440).abs() <= 35, "{at:?}");
        // the slot search moves one of them the whole way
        let s = slots(&pl).unwrap();
        assert!(pl.cost(&at) < pl.cost(&s));
    }

    #[test]
    fn tight_plane_packs_where_the_slots_run_out() {
        let (mut slot_fail, mut closer) = (0, 0);
        for seed in 0..24 {
            let mut pl = tdma_plane(seed, 40.0);
            let (at, how) = pl.pack().unwrap_or_else(|| panic!("seed {seed}: no packing"));
            assert!(pl.legal(&at), "seed {seed}: {how}");
            match slots(&pl) {
                Err(_) => slot_fail += 1,
                Ok(s) => {
                    assert!(pl.cost(&at) <= pl.cost(&s) + 1e-6, "seed {seed}: packing moved further than the slots");
                    if pl.cost(&at) < pl.cost(&s) - 1e-6 {
                        closer += 1;
                    }
                }
            }
        }
        assert!(slot_fail > 0, "the slot search held every plane: the test no longer shows the difference");
        assert!(closer > 0);
    }

    #[test]
    fn scattered_targets_still_pack() {
        // targets with no arrangement in them: the fallbacks hold the macros
        for seed in 0..12 {
            let mut pl = tdma_plane(seed, 400.0);
            let (at, how) = pl.pack().unwrap_or_else(|| panic!("seed {seed}: no packing"));
            assert!(pl.legal(&at), "seed {seed}: {how}");
        }
    }

    #[test]
    fn too_small_a_die_is_none() {
        let die = (500, 300);
        let mut pl = Plane::new((0..4).map(|i| item(200, 200, 50.0 * f64::from(i), 22.0, die)).collect(), SX, SZ);
        assert!(pl.pack().is_none());
        assert!(slots(&pl).is_err());
    }

    #[test]
    fn rows_of_several_depths() {
        // place.row_classes: row starts on no common pitch
        let zs = vec![16, 30, 52, 66, 88, 110, 124, 146, 300, 322, 500];
        let mk = |tx: f64, tz: f64| {
            let near_z = *zs.iter().min_by(|a, b| (f64::from(**a) - tz).abs().partial_cmp(&(f64::from(**b) - tz).abs()).unwrap()).unwrap();
            Item { w: 120, d: 90, tx, tz, near: ((tx.round() as i32).clamp(SX, 472), near_z), xlo: SX, xhi: 472, zs: zs.clone() }
        };
        let mut pl = Plane::new(vec![mk(100.0, 30.0), mk(150.0, 60.0), mk(180.0, 100.0), mk(120.0, 140.0)], SX, SZ);
        assert_eq!(pl.pitch, 0);
        let (at, how) = pl.pack().unwrap();
        assert!(pl.legal(&at), "{how}: {at:?}");
    }
}
