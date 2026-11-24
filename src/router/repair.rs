//! Post-hard-pass targeted sink repair (AGNI_SINK_REPAIR=1, off by default).
//!
//! For each failed sink, a soft search (foreign ordinary wires passable at a
//! cost) finds the cheapest path; the branches it crosses are the victims.
//! They are ripped (with every later branch of the same net that uses their
//! cells), the soft path is committed, and the ripped sinks are re-routed
//! under the hard rules, recursively to a bounded depth. The whole attempt is
//! one transaction: it commits only if EVERY ripped sink is routed again (so
//! the failed-sink count falls by exactly one and no complete net becomes
//! incomplete); otherwise the grid words and the touched nets' paths are
//! restored exactly. Tree state (strengths, stage ids, repeater directions)
//! is always rebuilt from the stored paths, so it needs no restoring.
//!
//! Never ripped: frozen nets (AGNI_REPAIR_FREEZE cells, default 2000), pin /
//! pad reservations, and the branches this transaction itself routed.
use super::*;
use par::JournalGrid;
use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// Unused soft penalty value: `SoftGrid` prices crossings itself, but the
/// search must run in soft mode (`Some`).
const SOFT: Option<u32> = Some(1);

pub(super) fn enabled() -> bool {
    std::env::var("AGNI_SINK_REPAIR").map(|v| v == "1").unwrap_or(false)
}

#[derive(Clone)]
struct Cfg {
    /// wall-clock budget, whole stage / one sink
    secs: f64,
    sink_secs: f64,
    /// alternatives tried per sink (victim costs rise after each failure)
    tries: usize,
    /// victims of victims: how deep a ripped branch may rip others
    depth: usize,
    /// branches ripped per transaction
    rips: usize,
    /// search cost per foreign cell conflict
    penalty: u32,
    /// nets with more path cells than this are never ripped
    freeze: usize,
    /// passes over the remaining failed sinks
    passes: usize,
    /// hash the full state around every attempt and assert exact restore
    verify: bool,
}

impl Cfg {
    fn from_env() -> Self {
        fn g<T: std::str::FromStr>(k: &str, d: T) -> T {
            std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
        }
        Self {
            secs: g("AGNI_REPAIR_SECS", 600.0),
            sink_secs: g("AGNI_REPAIR_SINK_SECS", 45.0),
            tries: g("AGNI_REPAIR_TRIES", 6),
            depth: g("AGNI_REPAIR_DEPTH", 3),
            rips: g("AGNI_REPAIR_RIPS", 24),
            penalty: g("AGNI_REPAIR_PENALTY", 60),
            freeze: g("AGNI_REPAIR_FREEZE", 2000),
            passes: g("AGNI_REPAIR_PASSES", 3),
            verify: g("AGNI_REPAIR_VERIFY", 0u8) == 1,
        }
    }
}

/// What the soft search may cross (diagnosis of unrepaired sinks uses the
/// wider levels; a transaction always uses `Ordinary`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Relax {
    Ordinary,
    Frozen,
    Pins,
}

/// Read-only search view: foreign ordinary wires, their headroom claims and
/// their supports are passable at a price. Marks are dropped.
struct SoftGrid<'a> {
    g: &'a OccupancyGrid,
    frozen: &'a HashSet<NetId>,
    locked: &'a HashSet<usize>,
    hist: &'a HashMap<NetId, u32>,
    penalty: u32,
    relax: Relax,
}

impl SoftGrid<'_> {
    /// Cost of evicting the foreign net `o` from cell `i`.
    fn cross(&self, i: usize, o: NetId) -> Option<u32> {
        if (self.relax < Relax::Pins && self.g.pin_reserved(i))
            || (self.relax < Relax::Frozen && self.frozen.contains(&o))
            || self.locked.contains(&i)
        {
            return None;
        }
        Some(self.penalty * (1 + self.hist.get(&o).copied().unwrap_or(0)))
    }
    /// Cost of removing the support solid in cell `i` (= ripping the wire
    /// standing on it).
    fn cross_support(&self, i: usize, pos: Pos3, net_id: NetId) -> Option<u32> {
        let (wi, o) = wire_on_support(self.g, pos)?;
        if o == net_id || self.locked.contains(&i) {
            return None;
        }
        self.cross(wi, o)
    }
}

/// The wire resting on the support solid at `pos`.
fn wire_on_support(g: &OccupancyGrid, pos: Pos3) -> Option<(usize, NetId)> {
    let wi = g.index(Pos3::new(pos.x, pos.y + 1, pos.z))?;
    let o = g.net_at_index(wi)?;
    g.is_wire(wi).then_some((wi, o))
}

impl GridView for SoftGrid<'_> {
    #[inline(always)]
    fn base(&self) -> &OccupancyGrid {
        self.g
    }
    #[inline(always)]
    fn word(&self, i: usize) -> u32 {
        self.g.cells[i]
    }
    fn mark(&mut self, _pos: Pos3, _net_id: NetId) {}
    fn mark_claim(&mut self, _pos: Pos3, _net_id: NetId) {}

    fn headroom(&self, hidx: usize, net_id: NetId, _soft: Option<u32>) -> Option<u32> {
        let occ = self.occ(hidx);
        if occ == CELL_BLOCKER {
            return None;
        }
        if occ == SUPPORT_BLOCKER {
            return self.cross_support(hidx, self.g.pos_from_index(hidx as u32), net_id);
        }
        match occ_to_net(occ) {
            Some(o) if o == net_id => self.claimed(hidx).then_some(0),
            Some(o) => self.cross(hidx, o),
            None => Some(0),
        }
    }

    /// `GridView::passability` with evictable conflicts priced per cell.
    fn passability(
        &self,
        pos: &Pos3,
        net_id: NetId,
        _gap: i32,
        is_endpoint: bool,
        _soft: Option<u32>,
    ) -> Option<u32> {
        let idx = self.index(*pos)?;
        let occ = self.occ(idx);
        if occ == CELL_BLOCKER && !self.cell_ports(idx) {
            return None;
        }
        if self.cell_input_pin(idx) && !is_endpoint {
            return None;
        }
        let mut extra = 0u32;
        if occ == SUPPORT_BLOCKER && !self.cell_ports(idx) {
            extra = extra.max(self.cross_support(idx, *pos, net_id)?);
        }
        if let Some(o) = occ_to_net(occ) {
            if o == net_id {
                if self.claimed(idx) {
                    return None;
                }
            } else if !is_endpoint {
                extra = extra.max(self.cross(idx, o)?);
            }
        }
        let bidx = self.index(Pos3::new(pos.x, pos.y - 1, pos.z))?;
        if let Some(o) = self.net_at_index(bidx) {
            if o == net_id {
                if self.is_wire(bidx) || self.claimed(bidx) {
                    return None;
                }
            } else {
                extra = extra.max(self.cross(bidx, o)?);
            }
        }
        if let Some(t) = self.index(Pos3::new(pos.x, pos.y - 2, pos.z)) {
            if self.cell_torch(t) {
                return None;
            }
        }
        if let Some(l) = self.index(Pos3::new(pos.x, pos.y + 2, pos.z)) {
            if self.g.lever_guard && self.lever_bm(l) && self.net_at_index(l) != Some(net_id) {
                return None;
            }
        }
        if let Some(a) = self.index(Pos3::new(pos.x, pos.y + 1, pos.z)) {
            if !self.claimed(a) {
                if let Some(o) = self.net_at_index(a) {
                    if o == net_id {
                        return None;
                    }
                    extra = extra.max(self.cross(a, o)?);
                }
            }
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in -1..=1 {
                let n = Pos3::new(pos.x + dx, pos.y + dy, pos.z + dz);
                let Some(ni) = self.index(n) else { continue };
                let owner = self.net_at_index(ni);
                if self.cell_wire_hazard(ni)
                    && owner != Some(net_id)
                    && self.hazard_owner(ni) != net_to_occ(net_id)
                {
                    return None;
                }
                if let Some(o) = owner {
                    if o != net_id {
                        extra = extra.max(self.cross(ni, o)?);
                    }
                }
            }
        }
        Some(extra)
    }
}

/// Grid cells that make `path` illegal under the hard rules, with the net
/// that must go (a support solid maps to the wire standing on it).
fn conflicts(g: &OccupancyGrid, path: &RoutedPath, net_id: NetId) -> Vec<(Pos3, NetId)> {
    let mut out: BTreeMap<(i32, i32, i32), NetId> = BTreeMap::new();
    let mut add = |p: Pos3, o: NetId| {
        if o != net_id {
            out.insert((p.x, p.y, p.z), o);
        }
    };
    let owner = |p: Pos3| g.index(p).and_then(|i| g.net_at_index(i));
    let support = |p: Pos3| -> Option<NetId> {
        let i = g.index(p)?;
        (g.occ(i) == SUPPORT_BLOCKER && !g.cell_ports(i))
            .then(|| wire_on_support(g, p).map(|w| w.1))
            .flatten()
    };
    for p in path.cells.iter().skip(1) {
        let up = Pos3::new(p.x, p.y + 1, p.z);
        if let Some(o) = owner(*p) {
            add(*p, o);
        } else if let Some(o) = support(*p) {
            add(up, o);
        }
        let below = Pos3::new(p.x, p.y - 1, p.z);
        if let Some(o) = owner(below) {
            add(below, o);
        }
        if let (Some(o), Some(i)) = (owner(up), g.index(up)) {
            if !g.claimed(i) {
                add(up, o);
            }
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in -1..=1 {
                let n = Pos3::new(p.x + dx, p.y + dy, p.z + dz);
                if let Some(o) = owner(n) {
                    add(n, o);
                }
            }
        }
    }
    for c in &path.claims {
        if let Some(o) = owner(*c) {
            add(*c, o);
        } else if let Some(o) = support(*c) {
            add(Pos3::new(c.x, c.y + 1, c.z), o);
        }
    }
    out.into_iter().map(|((x, y, z), o)| (Pos3::new(x, y, z), o)).collect()
}

/// Is `path` legal under the hard rules on the current grid?
fn path_legal(g: &OccupancyGrid, path: &RoutedPath, net_id: NetId, sink: Pos3) -> bool {
    path.cells
        .iter()
        .skip(1)
        .all(|p| g.passability(p, net_id, 0, *p == sink, None).is_some())
        && path.claims.iter().all(|c| {
            g.index(*c).is_some_and(|h| g.headroom(h, net_id, None).is_some())
        })
}

/// Path indices (ascending) that must go if every branch using one of `cells`
/// (as wire or headroom claim) goes: those branches plus every later branch
/// that uses a cell a ripped branch was first to lay.
fn rip_closure(paths: &[RoutedPath], cells: &HashSet<Pos3>) -> Vec<usize> {
    let mut seen: HashSet<Pos3> = HashSet::new();
    let mut gone: HashSet<Pos3> = HashSet::new();
    let mut out = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        let hit = p.cells.iter().chain(&p.claims).any(|c| cells.contains(c))
            || p.cells.iter().any(|c| gone.contains(c));
        if hit {
            gone.extend(p.cells.iter().filter(|c| !seen.contains(*c)));
            out.push(i);
        } else {
            seen.extend(p.cells.iter().copied());
        }
    }
    out
}

/// The net's routed-tree state, rebuilt from its stored paths.
struct Tree {
    strength_at: HashMap<Pos3, i32>,
    seeds: Vec<Pos3>,
    reps: TreeReps,
}

impl Tree {
    fn build(g: &OccupancyGrid, ne: &NetEndpoints, paths: &[RoutedPath]) -> Self {
        let mut t = Self {
            strength_at: HashMap::from([(ne.source, ne.source_strength)]),
            seeds: vec![ne.source],
            reps: TreeReps::new(),
        };
        for p in paths {
            absorb_branch(g, p, &mut t.strength_at, &mut t.seeds, &mut t.reps);
        }
        t
    }
}

/// Why one repair attempt was rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Reject {
    /// no path even with ordinary foreign wires crossable
    NoSoftPath,
    /// a ripped branch could not be re-routed (net, sink, depth)
    VictimStuck(NetId, (i32, i32, i32), usize),
    RipCap,
    Timeout,
    /// the ripped grid still refuses the soft path (model mismatch)
    Illegal,
}

impl Reject {
    fn label(&self) -> &'static str {
        match self {
            Reject::NoSoftPath => "no-soft-path",
            Reject::VictimStuck(..) => "victim-stuck",
            Reject::RipCap => "rip-cap",
            Reject::Timeout => "timeout",
            Reject::Illegal => "illegal",
        }
    }
}

/// Immutable context of the repair stage.
struct Ctx<'a> {
    nets: &'a [NetEndpoints],
    index_by_net: &'a HashMap<NetId, usize>,
    ports: &'a HashSet<Pos3>,
    config: &'a RouterConfig,
    cfg: Cfg,
    frozen: HashSet<NetId>,
    bounded: bool,
}

#[allow(clippy::too_many_arguments)]
fn soft_route(
    cx: &Ctx,
    g: &OccupancyGrid,
    astar: &mut AstarScratch,
    net_id: NetId,
    tree: &Tree,
    sink: Pos3,
    sink_min: i32,
    locked: &HashSet<usize>,
    hist: &HashMap<NetId, u32>,
    relax: Relax,
) -> Option<RoutedPath> {
    let mut sg = SoftGrid { g, frozen: &cx.frozen, locked, hist, penalty: cx.cfg.penalty, relax };
    let nearest = tree.seeds.iter().copied().min_by_key(|s| manhattan(s, &sink))?;
    let bounds = g.bounds;
    let tc = tube_cfg();
    let search = |sg: &mut SoftGrid,
                  astar: &mut AstarScratch,
                  start: Pos3,
                  window: SearchWindow,
                  tube: Option<&TileMask>| {
        route_net_astar_attempt(
            sg, astar, net_id, &tree.seeds, &tree.strength_at, &tree.reps, start, sink, sink_min,
            cx.config, window, SOFT, cx.bounded, tube,
        )
        .ok()
        .map(|r| r.0)
    };
    let dist = manhattan(&nearest, &sink);
    if dist < tc.min_dist {
        for m in [WINDOW_MARGIN_SMALL, WINDOW_MARGIN_LARGE] {
            let w = SearchWindow::between(nearest, sink, m, bounds);
            if let Some(p) = search(&mut sg, astar, nearest, w, None) {
                return Some(p);
            }
        }
        return None;
    }
    // long connection: soft guide, then a tube around it (as in the hard pass)
    let limit = SearchWindow::between(nearest, sink, WINDOW_MARGIN_LARGE, bounds);
    let budget = 256 * dist as usize + 200_000;
    let guide = guide_path(
        &mut sg, astar, net_id, sink, nearest, &tree.strength_at, &tree.reps, limit, budget,
        cx.config.via_penalty, SOFT,
    );
    let Guide::Found(gpath) = guide else { return None };
    for d in [tc.dilate, 3 * tc.dilate] {
        let mask = TileMask::around_path(bounds, tc.tile, &gpath, d);
        let pad = tc.tile * (d + 1);
        let (mut x0, mut x1, mut z0, mut z1) = (sink.x, sink.x, sink.z, sink.z);
        for p in &gpath {
            x0 = x0.min(p.x);
            x1 = x1.max(p.x);
            z0 = z0.min(p.z);
            z1 = z1.max(p.z);
        }
        let window = SearchWindow {
            min_x: (x0 - pad).max(bounds.x0),
            max_x: (x1 + pad).min(bounds.max_x()),
            min_y: bounds.y0,
            max_y: bounds.max_y(),
            min_z: (z0 - pad).max(bounds.z0),
            max_z: (z1 + pad).min(bounds.max_z()),
        };
        if let Some(p) = search(&mut sg, astar, gpath[0], window, Some(&mask)) {
            return Some(p);
        }
    }
    None
}

/// One transaction over the live grid and route store.
struct Txn<'a> {
    j: JournalGrid<'a>,
    routes: &'a mut HashMap<NetId, Vec<RoutedPath>>,
    /// paths of every touched net as they were (None = no entry)
    saved: HashMap<NetId, Option<Vec<RoutedPath>>>,
    locked: HashSet<usize>,
    ripped: usize,
    /// nets ripped by the root search (for the history cost)
    first_victims: Vec<NetId>,
}

impl<'a> Txn<'a> {
    fn new(
        grid: &'a mut OccupancyGrid,
        routes: &'a mut HashMap<NetId, Vec<RoutedPath>>,
    ) -> Self {
        Self {
            j: JournalGrid { g: grid, log: Vec::new() },
            routes,
            saved: HashMap::new(),
            locked: HashSet::new(),
            ripped: 0,
            first_victims: Vec::new(),
        }
    }

    fn touch(&mut self, net: NetId) {
        let routes = &*self.routes;
        self.saved.entry(net).or_insert_with(|| routes.get(&net).cloned());
    }

    fn rollback(mut self) {
        self.j.rollback();
        for (net, paths) in self.saved.drain() {
            match paths {
                Some(p) => self.routes.insert(net, p),
                None => self.routes.remove(&net),
            };
        }
    }

    fn paths(&self, net: NetId) -> &[RoutedPath] {
        self.routes.get(&net).map(|v| v.as_slice()).unwrap_or(&[])
    }

    fn edit(&mut self, pos: Pos3, f: impl Fn(&mut OccupancyGrid, usize)) {
        if let Some(i) = self.j.g.index(pos) {
            self.j.save(pos);
            f(&mut *self.j.g, i);
        }
    }

    /// Remove the given branches (ascending indices) of `ne`; returns their
    /// sinks in routing order.
    fn rip(&mut self, cx: &Ctx, ne: &NetEndpoints, idxs: &[usize]) -> Vec<(Pos3, i32)> {
        self.touch(ne.net_id);
        self.ripped += idxs.len();
        let all = self.routes.remove(&ne.net_id).unwrap_or_default();
        let (mut keep, mut gone) = (Vec::new(), Vec::new());
        for (i, p) in all.into_iter().enumerate() {
            if idxs.binary_search(&i).is_ok() {
                gone.push(p)
            } else {
                keep.push(p)
            }
        }
        let kept: HashSet<Pos3> =
            keep.iter().flat_map(|p| p.cells.iter().chain(&p.claims)).copied().collect();
        let enc = net_to_occ(ne.net_id);
        for p in &gone {
            for (k, &c) in p.cells.iter().chain(&p.claims).enumerate() {
                if kept.contains(&c) {
                    continue;
                }
                self.edit(c, |g, i| {
                    if g.occ(i) == enc {
                        g.set_occ(i, 0);
                        g.set_claimed(i, false);
                        g.set_is_wire(i, false);
                    }
                });
                if k < p.cells.len() {
                    // the support solid carried this wire only
                    self.edit(Pos3::new(c.x, c.y - 1, c.z), |g, i| {
                        if g.occ(i) == SUPPORT_BLOCKER {
                            g.set_occ(i, 0);
                        }
                    });
                }
            }
        }
        if !keep.is_empty() {
            self.routes.insert(ne.net_id, keep);
        }
        // the net's own pin reservations under the ripped wires come back
        let claims = pin_claim_cells(self.j.g, ne, cx.ports);
        for (c, _) in claims {
            self.j.save(c);
        }
        claim_pin_access(self.j.g, ne, cx.ports);
        gone.iter().filter_map(|p| p.cells.last().map(|c| (*c, p.sink_min))).collect()
    }

    /// Lay a found path (already marked when `marked`) and lock its cells.
    fn commit(
        &mut self,
        ne: &NetEndpoints,
        mut path: RoutedPath,
        sink_min: i32,
        mut tree: Tree,
        marked: bool,
    ) {
        self.touch(ne.net_id);
        if !marked {
            for c in &path.cells {
                self.j.mark(*c, ne.net_id);
            }
            for c in &path.claims {
                self.j.mark_claim(*c, ne.net_id);
            }
        }
        commit_branch(
            &self.j,
            &mut path,
            sink_min,
            ne.source_strength,
            &mut tree.strength_at,
            &mut tree.seeds,
            &mut tree.reps,
        );
        for c in path.cells.iter().chain(&path.claims) {
            self.locked.extend(self.j.g.index(*c));
        }
        for c in &path.cells {
            self.locked.extend(self.j.g.index(Pos3::new(c.x, c.y - 1, c.z)));
        }
        self.routes.entry(ne.net_id).or_default().push(path);
    }
}

/// Route `sink` of net `root`, ripping and re-routing what is in the way.
/// Err leaves the transaction to be rolled back by the caller.
fn attempt(
    cx: &Ctx,
    t: &mut Txn,
    astar: &mut AstarScratch,
    root: usize,
    sink: (Pos3, i32),
    hist: &HashMap<NetId, u32>,
    deadline: Instant,
) -> Result<(), Reject> {
    let mut work: VecDeque<(usize, (Pos3, i32), usize)> = VecDeque::from([(root, sink, 0)]);
    while let Some((ni, (s, smin), level)) = work.pop_front() {
        if Instant::now() >= deadline {
            return Err(Reject::Timeout);
        }
        let ne = &cx.nets[ni];
        let net = ne.net_id;
        let tree = Tree::build(t.j.g, ne, t.paths(net));
        if level > 0 {
            // hard rules first: most victims just detour
            let sealed = cx.bounded && sink_pocket_sealed(&mut t.j, astar, net, s);
            if !sealed {
                if let Some((p, _)) = route_net_astar(
                    &mut t.j, astar, net, &tree.seeds, &tree.strength_at, &tree.reps, s, smin,
                    cx.config, None, cx.bounded,
                ) {
                    t.commit(ne, p, smin, tree, true);
                    continue;
                }
            }
        }
        let stuck = if level == 0 {
            Reject::NoSoftPath
        } else {
            Reject::VictimStuck(net, (s.x, s.y, s.z), level)
        };
        if level > cx.cfg.depth {
            return Err(stuck);
        }
        let Some(path) =
            soft_route(cx, t.j.g, astar, net, &tree, s, smin, &t.locked, hist, Relax::Ordinary)
        else {
            return Err(stuck);
        };
        let mut by_net: BTreeMap<NetId, HashSet<Pos3>> = BTreeMap::new();
        for (c, o) in conflicts(t.j.g, &path, net) {
            by_net.entry(o).or_default().insert(c);
        }
        let mut rips: Vec<(usize, Vec<usize>)> = Vec::new();
        for (o, cells) in &by_net {
            let idxs = rip_closure(t.paths(*o), cells);
            match cx.index_by_net.get(o) {
                Some(&vi) if !idxs.is_empty() => rips.push((vi, idxs)),
                _ => return Err(Reject::Illegal),
            }
        }
        if level == 0 {
            t.first_victims = by_net.keys().copied().collect();
        }
        if t.ripped + rips.iter().map(|r| r.1.len()).sum::<usize>() > cx.cfg.rips {
            return Err(Reject::RipCap);
        }
        for (vi, idxs) in &rips {
            for v in t.rip(cx, &cx.nets[*vi], idxs) {
                work.push_back((*vi, v, level + 1));
            }
        }
        if !path_legal(t.j.g, &path, net, s) {
            return Err(Reject::Illegal);
        }
        t.commit(ne, path, smin, tree, false);
    }
    Ok(())
}

/// Sinks of `ne` that no stored path ends on.
fn missing_sinks(ne: &NetEndpoints, routes: &HashMap<NetId, Vec<RoutedPath>>) -> Vec<(Pos3, i32)> {
    let ends: HashSet<Pos3> = routes
        .get(&ne.net_id)
        .into_iter()
        .flatten()
        .filter_map(|p| p.cells.last().copied())
        .collect();
    let mut v: Vec<(Pos3, i32)> =
        ne.sinks.iter().copied().filter(|s| !ends.contains(&s.0)).collect();
    v.sort_by_key(|s| (manhattan(&ne.source, &s.0), s.0.x, s.0.z));
    v
}

/// Hash of the whole mutable router state (grid words + stored paths).
fn state_hash(grid: &OccupancyGrid, routes: &HashMap<NetId, Vec<RoutedPath>>) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for w in &grid.cells {
        h = (h ^ *w as u64).wrapping_mul(0x100000001b3);
    }
    let mut ids: Vec<NetId> = routes.keys().copied().collect();
    ids.sort_unstable();
    for id in ids {
        h = (h ^ id as u64).wrapping_mul(0x100000001b3);
        for p in &routes[&id] {
            h = ckpt::fnv(h, format!("{p:?}").as_bytes());
        }
    }
    h
}

#[derive(Default)]
struct SinkLog {
    tries: usize,
    last: Option<Reject>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    nets: &[NetEndpoints],
    index_by_net: &HashMap<NetId, usize>,
    ports: &HashSet<Pos3>,
    config: &RouterConfig,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: &mut [bool],
    bounded: bool,
) {
    let cfg = Cfg::from_env();
    let mut frozen = grid.frozen.clone();
    frozen.extend(routes.iter().filter_map(|(n, ps)| {
        (ps.iter().map(|p| p.cells.len()).sum::<usize>() > cfg.freeze).then_some(*n)
    }));
    let cx = Ctx { nets, index_by_net, ports, config, cfg, frozen, bounded };
    let start = Instant::now();
    let stage_end = start + Duration::from_secs_f64(cx.cfg.secs);
    let count = |routes: &HashMap<NetId, Vec<RoutedPath>>, fr: &[bool]| -> (usize, usize) {
        let failed: Vec<usize> = (0..nets.len()).filter(|&i| !fr[i]).collect();
        (failed.len(), failed.iter().map(|&i| missing_sinks(&nets[i], routes).len()).sum())
    };
    let before = count(routes, fully_routed);
    log::info!(
        "sink repair: {} failed nets, {} failed sinks, {} frozen nets (> {} cells)",
        before.0,
        before.1,
        cx.frozen.len(),
        cx.cfg.freeze
    );
    let mut logs: HashMap<Pos3, SinkLog> = HashMap::new();
    let mut rejects: BTreeMap<&'static str, usize> = BTreeMap::new();
    let (mut accepted, mut ripped_ok, mut verified) = (0usize, 0usize, 0usize);
    // costs learnt from failed attempts, per failed sink
    let mut hists: HashMap<Pos3, HashMap<NetId, u32>> = HashMap::new();
    'stage: for pass in 0..cx.cfg.passes {
        let accepted_before = accepted;
        for ni in 0..nets.len() {
            if fully_routed[ni] {
                continue;
            }
            for sink in missing_sinks(&nets[ni], routes) {
                let hist = hists.entry(sink.0).or_default();
                let slog = logs.entry(sink.0).or_default();
                let sink_end =
                    (Instant::now() + Duration::from_secs_f64(cx.cfg.sink_secs)).min(stage_end);
                for _ in 0..cx.cfg.tries {
                    if Instant::now() >= sink_end {
                        break;
                    }
                    slog.tries += 1;
                    let h0 = cx.cfg.verify.then(|| state_hash(grid, routes));
                    let mut t = Txn::new(grid, routes);
                    let r = attempt(&cx, &mut t, astar, ni, sink, hist, sink_end);
                    let Err(why) = r else {
                        ripped_ok += t.ripped;
                        accepted += 1;
                        log::info!(
                            "repair OK pass {} net {} sink {:?}: {} branches ripped, {:.1}s",
                            pass,
                            nets[ni].net_id,
                            sink.0,
                            t.ripped,
                            start.elapsed().as_secs_f64()
                        );
                        slog.last = None;
                        break;
                    };
                    let first = std::mem::take(&mut t.first_victims);
                    t.rollback();
                    if let Some(h0) = h0 {
                        assert_eq!(h0, state_hash(grid, routes), "sink repair: inexact restore");
                        verified += 1;
                    }
                    log::debug!(
                        "repair reject net {} sink {:?}: {:?}",
                        nets[ni].net_id,
                        sink.0,
                        why
                    );
                    *rejects.entry(why.label()).or_default() += 1;
                    let stop = matches!(why, Reject::NoSoftPath);
                    // steer the next try away from what did not work
                    match &why {
                        Reject::VictimStuck(n, _, 1) => *hist.entry(*n).or_default() += 3,
                        _ => {
                            for n in first {
                                *hist.entry(n).or_default() += 1;
                            }
                        }
                    }
                    slog.last = Some(why);
                    if stop {
                        break;
                    }
                }
                if Instant::now() >= stage_end {
                    fully_routed[ni] = missing_sinks(&nets[ni], routes).is_empty();
                    log::info!("sink repair: stage time budget reached");
                    break 'stage;
                }
            }
            fully_routed[ni] = missing_sinks(&nets[ni], routes).is_empty();
        }
        log::info!(
            "sink repair pass {}: {} accepted so far, {:.0}s",
            pass,
            accepted,
            start.elapsed().as_secs_f64()
        );
        if accepted == accepted_before {
            break;
        }
    }
    let after = count(routes, fully_routed);
    log::info!(
        "sink repair: failed nets {} -> {}, failed sinks {} -> {}; {} accepted ({} branches ripped and re-routed), rejected {:?}, {} restores verified, {:.1}s",
        before.0, after.0, before.1, after.1, accepted, ripped_ok, rejects, verified,
        start.elapsed().as_secs_f64()
    );
    report_left(&cx, grid, astar, routes, fully_routed, &logs);
}

/// ASCII map around a driver, one block per y level. `.` free, `#` cell,
/// `s` support, `o` own cell; foreign cells print their net id with `'` for a
/// pin reservation, `^` for a headroom claim (bare = wire).
fn enclosure(g: &OccupancyGrid, p: Pos3, net: NetId) -> String {
    let mut out = String::new();
    for y in (p.y - 2..=p.y + 2).rev() {
        out.push_str(&format!("  y={y}\n"));
        for z in p.z - 7..=p.z + 4 {
            out.push_str(&format!("   z{z:>4} "));
            for x in p.x - 7..=p.x + 7 {
                let c = match g.index(Pos3::new(x, y, z)) {
                    None => "|".into(),
                    Some(i) => match (g.occ(i), g.net_at_index(i)) {
                        (0, _) => ".".into(),
                        (SUPPORT_BLOCKER, _) => "s".into(),
                        (_, None) => "#".into(),
                        (_, Some(o)) => {
                            let n = if o == net { "o".into() } else { o.to_string() };
                            let t = if g.is_wire(i) {
                                ""
                            } else if g.claimed(i) {
                                "^"
                            } else {
                                "'"
                            };
                            format!("{n}{t}")
                        }
                    },
                };
                out.push_str(&format!("{c:>7}"));
            }
            out.push('\n');
        }
    }
    out
}

/// What blocks each remaining sink: widen the soft search step by step.
fn report_left(
    cx: &Ctx,
    grid: &OccupancyGrid,
    astar: &mut AstarScratch,
    routes: &HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: &[bool],
    logs: &HashMap<Pos3, SinkLog>,
) {
    let (nolock, nohist) = (HashSet::new(), HashMap::new());
    for (ne, _) in cx.nets.iter().zip(fully_routed).filter(|(_, ok)| !**ok) {
        if !routes.contains_key(&ne.net_id) {
            // nothing routed at all: show what encloses the driver
            log::info!(
                "REPAIR-DRIVER net {} at ({},{},{})\n{}",
                ne.net_id, ne.source.x, ne.source.y, ne.source.z,
                enclosure(grid, ne.source, ne.net_id)
            );
        }
        for (s, smin) in missing_sinks(ne, routes) {
            let tree = Tree::build(grid, ne, routes.get(&ne.net_id).map_or(&[], |v| v));
            let mut what = String::from("no path even through frozen nets and pin reservations");
            for (relax, name) in
                [(Relax::Ordinary, "ordinary"), (Relax::Frozen, "frozen"), (Relax::Pins, "pins")]
            {
                let Some(p) = soft_route(
                    cx, grid, astar, ne.net_id, &tree, s, smin, &nolock, &nohist, relax,
                ) else {
                    continue;
                };
                let mut d: BTreeMap<(NetId, &str), (usize, Pos3)> = BTreeMap::new();
                for (c, o) in conflicts(grid, &p, ne.net_id) {
                    let pin = grid.index(c).is_some_and(|i| grid.pin_reserved(i));
                    let kind = match (pin, cx.frozen.contains(&o)) {
                        (true, _) => "pin",
                        (false, true) => "frozen",
                        (false, false) => "wire",
                    };
                    d.entry((o, kind)).or_insert((0, c)).0 += 1;
                }
                let list: Vec<String> = d
                    .iter()
                    .map(|((o, k), (n, c))| format!("{k} net {o} x{n} ({},{},{})", c.x, c.y, c.z))
                    .collect();
                what = format!("reachable at level {name} through [{}]", list.join("; "));
                break;
            }
            let l = logs.get(&s);
            log::info!(
                "REPAIR-LEFT net {} sink ({},{},{}) min {} src ({},{},{}) nearest_tree {}: {} tries, last {:?}; {}",
                ne.net_id, s.x, s.y, s.z, smin, ne.source.x, ne.source.y, ne.source.z,
                tree.seeds.iter().map(|c| manhattan(c, &s)).min().unwrap_or(0),
                l.map_or(0, |l| l.tries),
                l.and_then(|l| l.last.as_ref()),
                what
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct World {
        grid: OccupancyGrid,
        nets: Vec<NetEndpoints>,
        index: HashMap<NetId, usize>,
        ports: HashSet<Pos3>,
        routes: HashMap<NetId, Vec<RoutedPath>>,
    }

    /// Solid except for 1-wide tunnels at y=0: net 1's E-W tunnel (z=10,
    /// x=2..20) crossed by net 2's N-S tunnel (x=11, z=4..16). With `detour`
    /// net 1 also has a loop round net 2's south end (z=22).
    fn world(detour: bool) -> World {
        let mut grid = OccupancyGrid::new(GridBounds::new(0, 30, 0, 30, 4));
        for i in 0..grid.len() {
            grid.set_occ(i, CELL_BLOCKER);
        }
        let mut carve = |x0: i32, x1: i32, z0: i32, z1: i32| {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    for y in [-1, 0] {
                        let i = grid.index(Pos3::new(x, y, z)).unwrap();
                        grid.set_occ(i, 0);
                    }
                }
            }
        };
        carve(2, 20, 10, 10);
        carve(11, 11, 4, 16);
        if detour {
            carve(2, 2, 10, 22);
            carve(2, 20, 22, 22);
            carve(20, 20, 10, 22);
        }
        let ne = |net_id, a: Pos3, b: Pos3| NetEndpoints {
            net_id,
            source: a,
            source_strength: 14,
            sinks: vec![(b, 1)],
            half_perimeter: (a.x - b.x).abs() + (a.z - b.z).abs(),
        };
        let nets = vec![
            ne(1, Pos3::new(2, 0, 10), Pos3::new(20, 0, 10)),
            ne(2, Pos3::new(11, 0, 4), Pos3::new(11, 0, 16)),
        ];
        let ports = HashSet::new();
        for n in &nets {
            claim_pin_access(&mut grid, n, &ports);
        }
        let mut astar = AstarScratch::new(grid.len());
        let mut routes = HashMap::new();
        let cfg = RouterConfig::default();
        assert!(route_net(&mut grid, &mut astar, &nets[0], &cfg, &mut routes, None, false).0);
        assert!(!route_net(&mut grid, &mut astar, &nets[1], &cfg, &mut routes, None, false).0);
        assert!(validate_routes(&grid, &routes).is_empty());
        World { grid, index: HashMap::from([(1, 0), (2, 1)]), nets, ports, routes }
    }

    fn cfg() -> Cfg {
        Cfg {
            secs: 60.0,
            sink_secs: 60.0,
            tries: 3,
            depth: 2,
            rips: 24,
            penalty: 60,
            freeze: 2000,
            passes: 2,
            verify: true,
        }
    }

    /// One transaction for net 2's sink; also the number of journaled writes.
    fn one(w: &mut World, frozen: HashSet<NetId>) -> (Result<(), Reject>, usize) {
        let config = RouterConfig::default();
        let cx = Ctx {
            nets: &w.nets,
            index_by_net: &w.index,
            ports: &w.ports,
            config: &config,
            cfg: cfg(),
            frozen,
            bounded: false,
        };
        let mut astar = AstarScratch::new(w.grid.len());
        let sink = w.nets[1].sinks[0];
        let mut t = Txn::new(&mut w.grid, &mut w.routes);
        let end = Instant::now() + Duration::from_secs(60);
        let r = attempt(&cx, &mut t, &mut astar, 1, sink, &HashMap::new(), end);
        let touched = t.j.log.len();
        if r.is_err() {
            t.rollback();
        }
        (r, touched)
    }

    #[test]
    fn repair_rips_and_reroutes() {
        let mut w = world(true);
        let (r, _) = one(&mut w, HashSet::new());
        assert_eq!(r, Ok(()));
        for n in &w.nets {
            assert!(missing_sinks(n, &w.routes).is_empty(), "net {}", n.net_id);
        }
        let v = validate_routes(&w.grid, &w.routes);
        assert!(v.is_empty(), "{v:?}");
        // no stale cells: every wire-flagged cell belongs to a stored path
        let live: HashSet<Pos3> =
            w.routes.values().flatten().flat_map(|p| p.cells.clone()).collect();
        for i in 0..w.grid.len() {
            let p = w.grid.pos_from_index(i as u32);
            assert_eq!(w.grid.is_wire(i), live.contains(&p), "{p:?}");
            if w.grid.occ(i) == SUPPORT_BLOCKER {
                assert!(live.contains(&Pos3::new(p.x, p.y + 1, p.z)), "stale support {p:?}");
            }
        }
    }

    /// No detour: the victim is ripped and the sink routed, then the victim
    /// cannot come back. Everything must be restored bit for bit.
    #[test]
    fn failed_repair_restores_state_exactly() {
        let mut w = world(false);
        let cells = w.grid.cells.clone();
        let dump = |w: &World| format!("{:?}", w.routes.iter().collect::<BTreeMap<_, _>>());
        let routes = dump(&w);
        let h = state_hash(&w.grid, &w.routes);
        let tree = |w: &World| {
            let t = Tree::build(&w.grid, &w.nets[0], &w.routes[&1]);
            let st: BTreeMap<_, _> =
                t.reps.stage.iter().map(|(p, s)| ((p.x, p.y, p.z), *s)).collect();
            (st, t.reps.n_stages, t.reps.dirs.len(), t.seeds)
        };
        let t0 = tree(&w);
        let (r, touched) = one(&mut w, HashSet::new());
        assert!(matches!(r, Err(Reject::VictimStuck(1, _, _))), "{r:?}");
        assert!(touched > 0, "the attempt must have changed the grid");
        assert!(w.grid.cells == cells, "grid words differ");
        assert_eq!(routes, dump(&w));
        assert_eq!(h, state_hash(&w.grid, &w.routes));
        assert_eq!(t0, tree(&w));
        assert!(t0.1 > 1, "net 1 must carry a repeater for the stage ids to matter");
    }

    #[test]
    fn frozen_nets_are_never_victims() {
        let mut w = world(true);
        let (r, _) = one(&mut w, HashSet::from([1]));
        assert_eq!(r, Err(Reject::NoSoftPath));
    }

    /// A ripped trunk takes along exactly the later branches hanging off it.
    #[test]
    fn closure_follows_dependants() {
        let mk = |cells: Vec<Pos3>| RoutedPath {
            cells,
            claims: vec![],
            start_strength: 15,
            sink_min: 1,
            repeaters: vec![],
        };
        let p = |x, z| Pos3::new(x, 0, z);
        let paths = vec![
            mk(vec![p(0, 0), p(1, 0), p(2, 0)]),
            mk(vec![p(2, 0), p(3, 0)]),
            mk(vec![p(1, 0), p(1, 1), p(1, 2)]),
            mk(vec![p(1, 2), p(1, 3)]),
        ];
        assert_eq!(rip_closure(&paths, &HashSet::from([p(1, 1)])), vec![2, 3]);
        assert_eq!(rip_closure(&paths, &HashSet::from([p(3, 0)])), vec![1]);
        assert_eq!(rip_closure(&paths, &HashSet::from([p(2, 0)])), vec![0, 1, 2, 3]);
    }
}
