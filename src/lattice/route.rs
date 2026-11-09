//! PathFinder on the G1 lattice.
//!
//! Resources are block positions. Static requirements (cells, pins, ports)
//! are hard; requirements of routed nets are soft between nets and priced by
//! PathFinder's present-congestion and history costs. A move is legal for a
//! net iff its template is compatible with the static claims and with the
//! net's own tree; it costs extra for every other net whose claims at a
//! position are incompatible with it. Overuse = positions where two nets'
//! claims are incompatible. When overuse reaches zero, every route is
//! electrically legal by the fuzzed template argument.

use super::geom::*;
use super::strength;
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap, HashSet};

/// Block-space box: x in [x0, x0+sx), y in [y0, y0+sy), z in [z0, z0+sz).
pub struct Grid {
    pub ni: i32,
    pub nj: i32,
    pub nk: i32,
    x0: i32,
    y0: i32,
    z0: i32,
    sx: i32,
    sy: i32,
    sz: i32,
    pub stat: Vec<Vec<Req>>,
    dynm: Vec<Vec<(u32, Req, u16)>>,
    pub hist: Vec<f32>,
}

impl Grid {
    pub fn new(ni: i32, nj: i32, nk: i32) -> Self {
        let (x0, y0, z0) = (-4, -2, -4);
        let (sx, sy, sz) = (2 * ni + 8, 2 * nk + 4, 2 * nj + 8);
        let n = (sx * sy * sz) as usize;
        Grid {
            ni,
            nj,
            nk,
            x0,
            y0,
            z0,
            sx,
            sy,
            sz,
            stat: vec![Vec::new(); n],
            dynm: vec![Vec::new(); n],
            hist: vec![0.0; n],
        }
    }
    #[inline]
    pub fn idx(&self, p: P3) -> Option<usize> {
        let (x, y, z) = (p.0 - self.x0, p.1 - self.y0, p.2 - self.z0);
        if x < 0 || y < 0 || z < 0 || x >= self.sx || y >= self.sy || z >= self.sz {
            return None;
        }
        Some(((y * self.sz + z) * self.sx + x) as usize)
    }
    pub fn pos_of(&self, i: usize) -> P3 {
        let i = i as i32;
        let x = i % self.sx;
        let z = (i / self.sx) % self.sz;
        let y = i / (self.sx * self.sz);
        (x + self.x0, y + self.y0, z + self.z0)
    }
    pub fn len(&self) -> usize {
        self.stat.len()
    }
    pub fn in_lattice(&self, n: N) -> bool {
        n.0 >= 0 && n.0 < self.ni && n.1 >= 0 && n.1 < self.nj && n.2 >= 0 && n.2 < self.nk
    }
    /// Can static claim `r` be added at `p`? (out-of-grid positions accept
    /// non-wire claims silently)
    pub fn stat_ok(&self, p: P3, r: Req) -> bool {
        match self.idx(p) {
            Some(i) => compatible(&self.stat[i], r),
            None => !matches!(r, Req::Wire(_)),
        }
    }
    pub fn add_stat(&mut self, p: P3, r: Req) {
        if let Some(i) = self.idx(p) {
            self.stat[i].push(r);
        }
    }
    fn add_dyn(&mut self, i: usize, net: u32, r: Req) {
        let v = &mut self.dynm[i];
        if let Some(e) = v.iter_mut().find(|e| e.0 == net && e.1 == r) {
            e.2 += 1;
        } else {
            v.push((net, r, 1));
        }
    }
    fn del_dyn(&mut self, i: usize, net: u32, r: Req) {
        let v = &mut self.dynm[i];
        if let Some(k) = v.iter().position(|e| e.0 == net && e.1 == r) {
            v[k].2 -= 1;
            if v[k].2 == 0 {
                v.swap_remove(k);
            }
        }
    }
    /// All requirements at p (static + dynamic), for emission.
    pub fn reqs_at(&self, i: usize) -> Vec<Req> {
        let mut v = self.stat[i].clone();
        v.extend(self.dynm[i].iter().map(|e| e.1));
        v
    }
    pub fn dyn_at(&self, i: usize) -> &[(u32, Req, u16)] {
        &self.dynm[i]
    }
    /// Nets in conflict at position i (empty = no overuse).
    fn conflicts_at(&self, i: usize, out: &mut Vec<u32>) {
        let v = &self.dynm[i];
        for a in 0..v.len() {
            for b in a + 1..v.len() {
                if v[a].0 != v[b].0 && !pair_ok(v[a].1, v[b].1) {
                    out.push(v[a].0);
                    out.push(v[b].0);
                }
            }
        }
    }
}

/// A net to route on the lattice.
#[derive(Debug, Clone)]
pub struct LNet {
    pub id: u32,
    pub name: String,
    pub src: N,
    /// a lever source cannot drive a staircase: first hop must be flat
    pub src_lever: bool,
    /// strength at the source node (lever: 16 = its first dust reads 15)
    pub src_strength: i32,
    /// (sink node, minimum arrival strength)
    pub sinks: Vec<(N, i32)>,
    /// route as an equal-repeater-count tree (zero skew)
    pub clock: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub parent: HashMap<N, (N, Mv)>,
    pub nodes: Vec<N>,
    pub claims: Vec<(P3, Req)>,
    /// flat edges (u -> v) that carry a repeater
    pub reps: Vec<(N, N, u8)>,
    pub routed: bool,
}

pub struct PfConfig {
    pub max_iters: usize,
    pub via_cost: f32,
    pub pres_fac0: f32,
    pub pres_mult: f32,
    pub hist_inc: f32,
    pub verbose: bool,
}

impl Default for PfConfig {
    fn default() -> Self {
        PfConfig { max_iters: 100, via_cost: 2.0, pres_fac0: 0.6, pres_mult: 1.6, hist_inc: 0.6, verbose: true }
    }
}

#[derive(Debug, Clone, Default)]
pub struct IterStat {
    pub iter: usize,
    pub nets_routed: usize,
    pub overused_positions: usize,
    pub conflicting_nets: usize,
    pub strength_fail_nets: usize,
    pub unroutable_nets: usize,
    pub secs: f64,
}

#[derive(Debug, Clone, Default)]
pub struct PfResult {
    pub iters: Vec<IterStat>,
    pub converged: bool,
    pub failed: Vec<u32>,
    pub secs: f64,
}

#[derive(Clone, Copy)]
struct HeapE {
    f: f32,
    g: f32,
    n: u32,
}
impl PartialEq for HeapE {
    fn eq(&self, o: &Self) -> bool {
        self.f == o.f
    }
}
impl Eq for HeapE {}
impl PartialOrd for HeapE {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for HeapE {
    fn cmp(&self, o: &Self) -> Ordering {
        o.f.partial_cmp(&self.f).unwrap_or(Ordering::Equal).then(o.g.partial_cmp(&self.g).unwrap_or(Ordering::Equal))
    }
}

pub struct Router<'a> {
    pub g: &'a mut Grid,
    pub nets: Vec<LNet>,
    pub trees: Vec<Tree>,
    pub cfg: PfConfig,
    pres_fac: f32,
    /// per-net multiplier on via cost (raised when a net fails strength)
    via_mult: Vec<f32>,
    // A* scratch (indexed by lattice node)
    gcost: Vec<f32>,
    stamp: Vec<u32>,
    from: Vec<(u32, Mv)>,
    closed: Vec<u32>,
    epoch: u32,
}

impl<'a> Router<'a> {
    pub fn new(g: &'a mut Grid, nets: Vec<LNet>, cfg: PfConfig) -> Self {
        let nn = (g.ni * g.nj * g.nk) as usize;
        let n = nets.len();
        let pres_fac = cfg.pres_fac0;
        Router {
            g,
            trees: vec![Tree::default(); n],
            via_mult: nets.iter().map(|n| if n.clock { 3.0 } else { 1.0 }).collect(),
            nets,
            cfg,
            pres_fac,
            gcost: vec![0.0; nn],
            stamp: vec![0; nn],
            from: vec![(u32::MAX, Mv::Flat); nn],
            closed: vec![0; nn],
            epoch: 0,
        }
    }
    fn nid(&self, n: N) -> u32 {
        ((n.2 * self.g.nj + n.1) * self.g.ni + n.0) as u32
    }
    fn node(&self, id: u32) -> N {
        let id = id as i32;
        let i = id % self.g.ni;
        let j = (id / self.g.ni) % self.g.nj;
        let k = id / (self.g.ni * self.g.nj);
        (i, j, k)
    }

    /// Cost of a template for `net`, or None if it breaks a hard rule
    /// (static claims, the net's own tree, or the extra `ban` set).
    fn tpl_cost(&self, net: u32, tpl: &[(P3, Req)]) -> Option<f32> {
        let mut c = 0.0;
        for &(p, r) in tpl {
            let i = self.g.idx(p)?;
            if !compatible(&self.g.stat[i], r) {
                return None;
            }
            let mut others = 0u32;
            for &(m, q, _) in &self.g.dynm[i] {
                if !pair_ok(q, r) {
                    if m == net {
                        return None;
                    }
                    others += 1;
                }
            }
            c += self.g.hist[i] + self.pres_fac * others as f32;
        }
        Some(c)
    }

    fn rip(&mut self, ni: usize) {
        let t = std::mem::take(&mut self.trees[ni]);
        let net = self.nets[ni].id;
        for &(p, r) in &t.claims {
            if let Some(i) = self.g.idx(p) {
                self.g.del_dyn(i, net, r);
            }
        }
    }

    fn commit(&mut self, ni: usize, tpl: &[(P3, Req)]) {
        let net = self.nets[ni].id;
        for &(p, r) in tpl {
            if let Some(i) = self.g.idx(p) {
                self.g.add_dyn(i, net, r);
            }
        }
        self.trees[ni].claims.extend_from_slice(tpl);
    }

    /// Route one net from scratch (A* per sink onto the growing tree).
    fn route_net(&mut self, ni: usize) -> bool {
        self.rip(ni);
        let net = self.nets[ni].clone();
        let id = net.id;
        let mut tree = Tree::default();
        tree.nodes.push(net.src);
        let mut in_tree: HashSet<N> = HashSet::from([net.src]);
        // terminal claims are static (pins/ports); the tree's own claims
        // start empty
        self.trees[ni] = tree;
        let sink_set: HashSet<N> = net.sinks.iter().map(|s| s.0).collect();
        // nearest sinks first
        let mut order: Vec<(N, i32)> = net.sinks.clone();
        let d = |a: N, b: N| (a.0 - b.0).abs() + (a.1 - b.1).abs() + (a.2 - b.2).abs();
        order.sort_by_key(|s| d(s.0, net.src));
        let via_cost = self.cfg.via_cost * self.via_mult[ni];
        let mut tpl = Vec::with_capacity(16);
        for &(s, _) in &order {
            if in_tree.contains(&s) {
                continue;
            }
            let mut banned: HashSet<(N, N)> = HashSet::new();
            let mut ok = false;
            for _attempt in 0..12 {
                let Some(path) = self.astar(ni, &in_tree, &sink_set, s, via_cost, &banned) else {
                    if std::env::var("AGNI_LATTICE_DIAG").is_ok() {
                        eprintln!("DIAG2 net {} no A* path to {:?} (banned {})", id, s, banned.len());
                    }
                    break;
                };
                // commit move by move; an intra-path self-conflict bans that
                // move and retries
                let mut committed: Vec<(P3, Req)> = vec![];
                let mut bad = None;
                for (mi, &(u, v, k)) in path.iter().enumerate() {
                    tpl.clear();
                    move_tpl(u, v, k, id, &mut tpl);
                    if self.tpl_cost(id, &tpl).is_none() {
                        // blame the earlier move of this path whose template
                        // clashes (A* cannot see its own path's claims); fall
                        // back to this move if the clash is with the tree
                        let mut blame = (u, v);
                        let mut t2 = vec![];
                        for &(a, b, kk) in &path[..mi] {
                            t2.clear();
                            move_tpl(a, b, kk, id, &mut t2);
                            if t2.iter().any(|&(p, r)| tpl.iter().any(|&(q, s2)| p == q && !pair_ok(r, s2))) {
                                blame = (a, b);
                            }
                        }
                        bad = Some(blame);
                        break;
                    }
                    self.commit(ni, &tpl);
                    committed.extend_from_slice(&tpl);
                }
                if let Some(b) = bad {
                    // undo this path's claims
                    for &(p, r) in &committed {
                        if let Some(i) = self.g.idx(p) {
                            self.g.del_dyn(i, id, r);
                        }
                    }
                    let n = self.trees[ni].claims.len() - committed.len();
                    self.trees[ni].claims.truncate(n);
                    if std::env::var("AGNI_LATTICE_DIAG").is_ok() {
                        eprintln!("DIAG2 net {} self-conflict on move {:?} (path len {})", id, b, path.len());
                    }
                    banned.insert(b);
                    continue;
                }
                for &(u, v, k) in &path {
                    self.trees[ni].parent.insert(v, (u, k));
                    self.trees[ni].nodes.push(v);
                    in_tree.insert(v);
                }
                ok = true;
                break;
            }
            if !ok {
                if std::env::var("AGNI_LATTICE_DIAG").is_ok() {
                    let mut esc = vec![];
                    for (di, dj) in DIRS {
                        for (dk, k) in [(0, Mv::Flat), (1, Mv::Up)] {
                            let v = (s.0 + di, s.1 + dj, s.2 + dk);
                            let mut t = vec![];
                            move_tpl(v, s, if k == Mv::Up { Mv::Down } else { Mv::Flat }, id, &mut t);
                            let bad: Vec<String> = t
                                .iter()
                                .filter(|(p, r)| self.g.idx(*p).map_or(true, |i| !compatible(&self.g.stat[i], *r)))
                                .map(|(p, r)| format!("{:?}{:?}vs{:?}", p, r, self.g.idx(*p).map(|i| self.g.stat[i].clone())))
                                .collect();
                            esc.push(format!("from{:?}:{}", v, if bad.is_empty() { "ok".into() } else { bad.join(",") }));
                        }
                    }
                    eprintln!("DIAG net {} ({}) src {:?} cannot reach sink {:?}: {}", id, net.name, net.src, s, esc.join(" | "));
                }
                self.rip(ni);
                return false;
            }
        }
        self.trees[ni].routed = true;
        true
    }

    fn astar(
        &mut self,
        ni: usize,
        in_tree: &HashSet<N>,
        sinks: &HashSet<N>,
        target: N,
        via_cost: f32,
        banned: &HashSet<(N, N)>,
    ) -> Option<Vec<(N, N, Mv)>> {
        let net = &self.nets[ni];
        let id = net.id;
        let (src, lever, clock) = (net.src, net.src_lever, net.clock);
        self.epoch = self.epoch.wrapping_add(1);
        let ep = self.epoch;
        let h = |n: N| ((n.0 - target.0).abs() + (n.1 - target.1).abs()) as f32 + (n.2 - target.2).abs() as f32;
        let mut heap = BinaryHeap::new();
        let seeds: Vec<N> = self.trees[ni].nodes.clone(); // deterministic order
        debug_assert_eq!(seeds.len(), in_tree.len());
        for &t in &seeds {
            // clock trees branch only off non-sink nodes (sinks stay leaves,
            // so every sink's repeater count can be padded independently)
            if clock && sinks.contains(&t) {
                continue;
            }
            let i = self.nid(t) as usize;
            self.stamp[i] = ep;
            self.gcost[i] = 0.0;
            self.from[i] = (u32::MAX, Mv::Flat);
            heap.push(HeapE { f: h(t), g: 0.0, n: i as u32 });
        }
        let mut tpl = Vec::with_capacity(16);
        let mut found = false;
        while let Some(HeapE { g, n, .. }) = heap.pop() {
            let ui = n as usize;
            if self.closed[ui] == ep {
                continue;
            }
            if g > self.gcost[ui] {
                continue;
            }
            self.closed[ui] = ep;
            let u = self.node(n);
            if u == target {
                found = true;
                break;
            }
            // don't route through other sinks or the source (they are
            // static Wire claims of this net, but passing through a pin is
            // only allowed for non-clock nets)
            if u != src && !in_tree.contains(&u) && sinks.contains(&u) && clock {
                continue;
            }
            for (di, dj) in DIRS {
                for (dk, k) in [(0, Mv::Flat), (1, Mv::Up), (-1, Mv::Down)] {
                    if k != Mv::Flat && lever && u == src {
                        continue;
                    }
                    // clock sinks are entered flat, so every leaf chain has a
                    // flat edge where equal-count padding can go
                    if k != Mv::Flat && clock && (u.0 + di, u.1 + dj, u.2 + dk) == target {
                        continue;
                    }
                    let v = (u.0 + di, u.1 + dj, u.2 + dk);
                    if !self.g.in_lattice(v) || in_tree.contains(&v) || banned.contains(&(u, v)) {
                        continue;
                    }
                    let vi = self.nid(v) as usize;
                    if self.closed[vi] == ep {
                        continue;
                    }
                    tpl.clear();
                    move_tpl(u, v, k, id, &mut tpl);
                    let Some(c) = self.tpl_cost(id, &tpl) else { continue };
                    let base = if k == Mv::Flat { 1.0 } else { via_cost };
                    let ng = g + base + c;
                    if self.stamp[vi] != ep || ng < self.gcost[vi] {
                        self.stamp[vi] = ep;
                        self.gcost[vi] = ng;
                        self.from[vi] = (n, k);
                        heap.push(HeapE { f: ng + h(v), g: ng, n: vi as u32 });
                    }
                }
            }
        }
        if !found {
            return None;
        }
        let mut path = vec![];
        let mut vi = self.nid(target) as usize;
        loop {
            let (pu, k) = self.from[vi];
            if pu == u32::MAX {
                break;
            }
            path.push((self.node(pu), self.node(vi as u32), k));
            vi = pu as usize;
        }
        path.reverse();
        Some(path)
    }

    fn overuse(&self) -> (usize, HashSet<u32>, Vec<usize>) {
        let mut nets = HashSet::new();
        let mut pos = vec![];
        let mut tmp = vec![];
        for i in 0..self.g.len() {
            if self.g.dynm[i].len() < 2 {
                continue;
            }
            tmp.clear();
            self.g.conflicts_at(i, &mut tmp);
            if !tmp.is_empty() {
                pos.push(i);
                nets.extend(tmp.iter().copied());
            }
        }
        (pos.len(), nets, pos)
    }

    /// Negotiated-congestion routing; then repeater planning. Nets whose
    /// trees cannot be buffered (strength) get a higher via cost and are
    /// rerouted inside the same loop.
    pub fn run(&mut self) -> PfResult {
        let t0 = std::time::Instant::now();
        let mut res = PfResult::default();
        let n = self.nets.len();
        let id2idx: HashMap<u32, usize> = self.nets.iter().enumerate().map(|(i, n)| (n.id, i)).collect();
        // big nets first
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(self.nets[i].sinks.len()));
        let mut todo: Vec<usize> = order.clone();
        let mut stuck = 0;
        for it in 0..self.cfg.max_iters {
            let ti = std::time::Instant::now();
            let mut unroutable = 0;
            for &i in &todo {
                if !self.route_net(i) {
                    unroutable += 1;
                }
            }
            let (over, cnets, cpos) = self.overuse();
            for &p in &cpos {
                self.g.hist[p] += self.cfg.hist_inc;
            }
            // strength planning on conflict-free nets
            let mut sfail: Vec<usize> = vec![];
            if over == 0 {
                for i in 0..n {
                    if !self.trees[i].routed {
                        continue;
                    }
                    match strength::plan(&self.nets[i], &self.trees[i]) {
                        Some(r) => self.trees[i].reps = r,
                        None => sfail.push(i),
                    }
                }
            }
            let st = IterStat {
                iter: it + 1,
                nets_routed: todo.len() - unroutable,
                overused_positions: over,
                conflicting_nets: cnets.len(),
                strength_fail_nets: sfail.len(),
                unroutable_nets: (0..n).filter(|&i| !self.trees[i].routed).count(),
                secs: ti.elapsed().as_secs_f64(),
            };
            if self.cfg.verbose {
                println!(
                    "  pathfinder iter {:2}: rerouted {:4} nets, overused positions {:5}, nets in conflict {:4}, strength-fail {:3}, unroutable {:3} ({:.2}s)",
                    st.iter, todo.len(), st.overused_positions, st.conflicting_nets, st.strength_fail_nets, st.unroutable_nets, st.secs
                );
            }
            res.iters.push(st);
            let unrouted: Vec<usize> = (0..n).filter(|&i| !self.trees[i].routed).collect();
            if over == 0 && sfail.is_empty() && unrouted.is_empty() {
                res.converged = true;
                break;
            }
            // nets with no path even through congestion are blocked by
            // static claims; negotiation cannot help them
            if over == 0 && sfail.is_empty() {
                stuck += 1;
                if stuck >= 3 {
                    break;
                }
            } else {
                stuck = 0;
            }
            for &i in &sfail {
                // clock trees fail when a branch has too few flat edges to
                // pad; push them hard toward flat routing
                self.via_mult[i] *= if self.nets[i].clock { 4.0 } else { 2.0 };
                // make the net's current nodes slightly expensive so it moves
                for &(p, r) in &self.trees[i].claims {
                    if matches!(r, Req::Wire(_)) {
                        if let Some(pi) = self.g.idx(p) {
                            self.g.hist[pi] += 0.2;
                        }
                    }
                }
            }
            self.pres_fac *= self.cfg.pres_mult;
            let mut next: Vec<usize> = cnets.iter().filter_map(|id| id2idx.get(id).copied()).collect();
            next.extend(sfail);
            next.extend(unrouted);
            next.sort_by_key(|&i| (std::cmp::Reverse(self.nets[i].sinks.len()), i));
            next.dedup();
            todo = next;
        }
        res.failed = (0..n).filter(|&i| !self.trees[i].routed || (!res.converged)).map(|i| self.nets[i].id).collect();
        if res.converged {
            res.failed.clear();
        }
        res.secs = t0.elapsed().as_secs_f64();
        res
    }
}

/// Wire block positions of a routed tree (dust and repeaters), excluding a
/// lever source node.
pub fn tree_wires(net: &LNet, t: &Tree) -> Vec<P3> {
    let mut v: Vec<P3> = t.claims.iter().filter(|c| matches!(c.1, Req::Wire(_))).map(|c| c.0).collect();
    for s in &net.sinks {
        v.push(pos(s.0));
    }
    if !net.src_lever {
        v.push(pos(net.src));
    }
    v.sort();
    v.dedup();
    v
}
