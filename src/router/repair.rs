//! Post-hard-pass targeted sink repair (on by default for
//! large designs; AGNI_SINK_REPAIR overrides).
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
//! Escalation (`TIERS`): protected big nets and pin stubs first, then
//! branch-wise ripping of big nets with a full-state search, then unused stub
//! tips, then rebuilding the failed net's own branches round the sink. Most
//! sinks left by tier 0 were not blocked at all: the one-state-per-cell search
//! had pruned the legal path. Never ripped: spines, pin cores, and the branches
//! the transaction itself routed.
use super::*;
use par::JournalGrid;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Instant;

/// Unused soft penalty value: `SoftGrid` prices crossings itself, but the
/// search must run in soft mode (`Some`).
const SOFT: Option<u32> = Some(1);

/// On by default for large designs; AGNI_SINK_REPAIR=0/1 forces it.
pub(super) fn enabled(large: bool) -> bool {
    crate::config::get().route.repair.enable.unwrap_or(large)
}

/// Work budgets are counted in search pops (A* + guide), never in seconds:
/// the same input gives the same repair on any machine under any load.
#[derive(Clone)]
struct Cfg {
    /// pop budget, whole stage / one sink
    stage_pops: u64,
    sink_pops: u64,
    /// alternatives tried per sink (victim costs rise after each failure)
    tries: usize,
    /// search cost per foreign cell conflict
    penalty: u32,
    /// tier 0 only: nets with more path cells than this are never ripped
    freeze: usize,
    /// branches ripped per transaction (scaled by `Tier::rip_mult`)
    rips: usize,
    /// passes over the remaining failed sinks, all tiers together
    passes: usize,
    /// highest tier used
    max_tier: usize,
    /// hash the full state around every attempt and assert exact restore
    verify: bool,
}

impl Cfg {
    fn from_env() -> Self {
        let r = &crate::config::get().route.repair;
        Self {
            stage_pops: r.pops,
            sink_pops: r.sink_pops,
            tries: r.tries,
            penalty: r.penalty,
            freeze: r.freeze,
            rips: r.rips,
            passes: r.passes,
            max_tier: r.tier.unwrap_or(TIERS.len() - 1),
            verify: r.verify,
        }
    }
}

/// One escalation level. A sink gets to a higher tier only after a whole pass
/// at the lower tier recovered nothing, so cheap and least invasive repairs
/// always come first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tier {
    /// big trees are protected (nets over `freeze` cells)
    frozen: bool,
    /// only the irreducible pin cells are protected, not the whole stub
    core_pins: bool,
    /// retry a failed soft search with one state per (strength, direction)
    full_state: bool,
    /// guide pops per unit distance, + flat part
    guide: (usize, usize),
    /// victims of victims
    depth: usize,
    rip_mult: usize,
    /// rip the failed net's own branches within this x/z radius of the sink
    /// before routing it (`i32::MAX` = the whole tree)
    own_radius: Option<i32>,
}

const NARROW: (usize, usize) = (256, 200_000);
const WIDE: (usize, usize) = (4096, 4_000_000);
const T0: Tier = Tier {
    frozen: true,
    core_pins: false,
    full_state: false,
    guide: NARROW,
    depth: 3,
    rip_mult: 1,
    own_radius: None,
};
const T1: Tier = Tier { frozen: false, guide: WIDE, full_state: true, rip_mult: 4, ..T0 };
const T2: Tier = Tier { core_pins: true, depth: 4, ..T1 };
const TIERS: [Tier; 6] = [
    T0,
    T1,
    T2,
    Tier { own_radius: Some(12), ..T2 },
    Tier { own_radius: Some(64), rip_mult: 8, ..T2 },
    Tier { own_radius: Some(i32::MAX), rip_mult: 40, ..T2 },
];

/// What the soft search may cross beyond ordinary foreign wires.
#[derive(Clone, Copy)]
struct Relax<'a> {
    frozen: &'a HashSet<NetId>,
    /// None: every pin reservation is a wall; Some: only these cells are
    core: Option<&'a HashSet<usize>>,
}

/// Read-only search view: foreign ordinary wires, their headroom claims and
/// their supports are passable at a price. Marks are dropped.
struct SoftGrid<'a> {
    g: &'a OccupancyGrid,
    locked: &'a HashSet<usize>,
    hist: &'a HashMap<NetId, u32>,
    penalty: u32,
    relax: Relax<'a>,
}

impl SoftGrid<'_> {
    /// Cost of evicting the foreign net `o` from cell `i`.
    fn cross(&self, i: usize, o: NetId) -> Option<u32> {
        let walled = match self.relax.core {
            None => self.g.pin_reserved(i),
            Some(core) => core.contains(&i),
        };
        if walled || self.relax.frozen.contains(&o) || self.locked.contains(&i) {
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
        // a cell block below is no support (see `GridView::passability`)
        if self.g.cell_top_guard && self.cell_wire_hazard(bidx) && !self.cell_ports(idx) {
            return None;
        }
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
        let own_pin =
            self.g.strict_hazard && self.cell_ports(idx) && self.net_at_index(idx) == Some(net_id);
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in -1..=1 {
                let n = Pos3::new(pos.x + dx, pos.y + dy, pos.z + dz);
                let Some(ni) = self.index(n) else { continue };
                let owner = self.net_at_index(ni);
                if self.cell_wire_hazard(ni)
                    && owner != Some(net_id)
                    && self.hazard_owner(ni) != net_to_occ(net_id)
                    && !own_pin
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
    let owner = |p: Pos3| g.index(p).and_then(|i| g.net_at_index(i));
    let mut add = |p: Pos3, o: NetId| {
        if o != net_id {
            // a pin reservation under a wire is that wire's support solid
            let wire = g.index(p).is_some_and(|i| g.is_wire(i));
            match (wire, wire_on_support(g, p)) {
                (false, Some((_, w))) if w == o => out.insert((p.x, p.y + 1, p.z), o),
                _ => out.insert((p.x, p.y, p.z), o),
            };
        }
    };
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
    /// pop budget of the sink used up
    Budget,
    /// the ripped grid still refuses the soft path (model mismatch)
    Illegal,
}

impl Reject {
    fn label(&self) -> &'static str {
        match self {
            Reject::NoSoftPath => "no-soft-path",
            Reject::VictimStuck(..) => "victim-stuck",
            Reject::RipCap => "rip-cap",
            Reject::Budget => "budget",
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
    /// nets over `cfg.freeze` cells + the grid's frozen nets (tier 0)
    frozen: HashSet<NetId>,
    /// the grid's frozen nets only (spines): never ripped at any tier
    hard_frozen: HashSet<NetId>,
    /// irreducible pin cells, see `pin_core`
    core: HashSet<usize>,
    bounded: bool,
}

impl Ctx<'_> {
    fn relax(&self, t: &Tier) -> Relax<'_> {
        Relax {
            frozen: if t.frozen { &self.frozen } else { &self.hard_frozen },
            core: t.core_pins.then_some(&self.core),
        }
    }
}

/// Cells no other net may ever take: every pin, the one cell it is entered /
/// left through, their supports, and the air guards. The rest of a pin's
/// reservation (stub tips, unused lanes) only exists to keep access open and
/// may be taken in a transaction that proves every net still routes.
fn pin_core(
    g: &OccupancyGrid,
    nets: &[NetEndpoints],
    ports: &HashSet<Pos3>,
) -> HashSet<usize> {
    let mut out = HashSet::new();
    let mut add = |p: Pos3| out.extend(g.index(p));
    for ne in nets {
        for p in std::iter::once(ne.source).chain(ne.sinks.iter().map(|s| s.0)) {
            let sink = p != ne.source;
            for dz in [-1, 0, 1] {
                // the interior side of a cell pin is a blocker anyway
                if dz == 0 || ports.contains(&p) || dz == if sink { -1 } else { 1 } {
                    add(Pos3::new(p.x, p.y, p.z + dz));
                    add(Pos3::new(p.x, p.y - 1, p.z + dz));
                }
            }
            if sink {
                for dx in [-1, 1] {
                    add(Pos3::new(p.x + dx, p.y, p.z));
                    add(Pos3::new(p.x + dx, p.y - 1, p.z));
                }
            }
        }
    }
    out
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
    tier: &Tier,
) -> Option<RoutedPath> {
    let relax = cx.relax(tier);
    let mut sg = SoftGrid { g, locked, hist, penalty: cx.cfg.penalty, relax };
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
    // a macro body inside the stack in the way: guide + tube in a window that
    // goes round it, whatever the distance (as in the hard pass)
    let round_body =
        !g.bodies.is_empty() && SearchWindow::between(nearest, sink, WINDOW_MARGIN_SMALL, bounds).meets_body(&g.bodies);
    if dist < tc.min_dist && !round_body {
        for m in [WINDOW_MARGIN_SMALL, WINDOW_MARGIN_LARGE] {
            let w = SearchWindow::between(nearest, sink, m, bounds);
            if let Some(p) = search(&mut sg, astar, nearest, w, None) {
                return Some(p);
            }
        }
        if !tier.full_state {
            return None;
        }
        let w = SearchWindow::between(nearest, sink, WINDOW_MARGIN_SMALL, bounds);
        return with_full_state(|| search(&mut sg, astar, nearest, w, None));
    }
    // long connection: soft guide, then a tube around it (as in the hard pass)
    let limit = SearchWindow::between(nearest, sink, WINDOW_MARGIN_LARGE, bounds);
    let budget = tier.guide.0 * dist as usize + tier.guide.1 + limit.body_budget(&g.bodies);
    let limit = limit.around_bodies(&g.bodies, bounds);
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
        let (min_y, max_y) = super::confine_y(gpath[0].y, sink.y, bounds.y0, bounds.max_y());
        let window = SearchWindow {
            min_x: (x0 - pad).max(bounds.x0),
            max_x: (x1 + pad).min(bounds.max_x()),
            min_y,
            max_y,
            min_z: (z0 - pad).max(bounds.z0),
            max_z: (z1 + pad).min(bounds.max_z()),
        };
        if let Some(p) = search(&mut sg, astar, gpath[0], window, Some(&mask)) {
            return Some(p);
        }
        if tier.full_state {
            let r = with_full_state(|| search(&mut sg, astar, gpath[0], window, Some(&mask)));
            if r.is_some() {
                return r;
            }
        }
    }
    None
}

/// Run a search with one state per (cell, strength, arrival direction).
fn with_full_state<T>(f: impl FnOnce() -> T) -> T {
    FULL_STATE.with(|c| c.set(true));
    let r = f();
    FULL_STATE.with(|c| c.set(false));
    r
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

    /// Free the unused, non-core reservation cells in the way of `path`.
    fn release(&mut self, cx: &Ctx, path: &RoutedPath, net: NetId) {
        for (c, _) in conflicts(self.j.g, path, net) {
            let free = self.j.g.index(c).is_some_and(|i| {
                let g = &*self.j.g;
                g.pin_reserved(i) && !g.is_wire(i) && !g.claimed(i) && !cx.core.contains(&i)
            }) && wire_on_support(self.j.g, c).is_none();
            if free {
                self.edit(c, |g, i| g.set_occ(i, 0));
            }
        }
    }

    /// Lay a found path (already marked when `marked`) and lock its cells.
    fn commit(
        &mut self,
        ne: &NetEndpoints,
        mut path: RoutedPath,
        sink_min: i32,
        mut tree: Tree,
        marked: bool,
    ) -> Tree {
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
        tree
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
    tier: &Tier,
    max_pops: u64,
) -> Result<(), Reject> {
    let pops0 = search_pops();
    let mut own = Vec::new();
    if let Some(r) = tier.own_radius {
        // the net's own tree may be the wall (isolation, support and
        // repeater-stage rules all apply to own wires): rebuild it round the
        // sink, the failed sink first
        let ne = &cx.nets[root];
        let near: HashSet<Pos3> = t
            .paths(ne.net_id)
            .iter()
            .flat_map(|p| &p.cells)
            .filter(|c| (c.x - sink.0.x).abs() <= r && (c.z - sink.0.z).abs() <= r)
            .copied()
            .collect();
        let idxs = rip_closure(t.paths(ne.net_id), &near);
        if idxs.is_empty() {
            return Err(Reject::NoSoftPath);
        }
        log::debug!("net {}: own rip of {} branches", ne.net_id, idxs.len());
        own = t.rip(cx, ne, &idxs);
        // the net's own branches are not victims: only the pop budget and
        // the all-or-nothing commit bound them
        t.ripped = 0;
    }
    // trees of the nets in work: rebuilding a 1600-branch clock tree from its
    // paths for every sink would dominate
    let mut trees: HashMap<NetId, Tree> = HashMap::new();
    let mut work: VecDeque<(usize, (Pos3, i32), usize)> = VecDeque::from([(root, sink, 0)]);
    work.extend(own.into_iter().map(|s| (root, s, 1)));
    while let Some((ni, (s, smin), level)) = work.pop_front() {
        if search_pops() - pops0 >= max_pops {
            return Err(Reject::Budget);
        }
        let ne = &cx.nets[ni];
        let net = ne.net_id;
        let tree =
            trees.remove(&net).unwrap_or_else(|| Tree::build(t.j.g, ne, t.paths(net)));
        if level > 0 {
            // hard rules first: most victims just detour
            let sealed = cx.bounded && sink_pocket_sealed(&mut t.j, astar, net, s);
            if !sealed {
                if let Some((p, _)) = route_net_astar(
                    &mut t.j, astar, net, &tree.seeds, &tree.strength_at, &tree.reps, s, smin,
                    cx.config, None, cx.bounded,
                ) {
                    trees.insert(net, t.commit(ne, p, smin, tree, true));
                    continue;
                }
            }
        }
        let stuck = if level == 0 {
            Reject::NoSoftPath
        } else {
            Reject::VictimStuck(net, (s.x, s.y, s.z), level)
        };
        if level > tier.depth {
            return Err(stuck);
        }
        let Some(path) =
            soft_route(cx, t.j.g, astar, net, &tree, s, smin, &t.locked, hist, tier)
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
                // only unused reservation cells are in the way
                Some(_) if tier.core_pins => {}
                _ => return Err(Reject::Illegal),
            }
        }
        if level == 0 {
            t.first_victims = by_net.keys().copied().collect();
        }
        if t.ripped + rips.iter().map(|r| r.1.len()).sum::<usize>()
            > cx.cfg.rips * tier.rip_mult
        {
            return Err(Reject::RipCap);
        }
        for (vi, idxs) in &rips {
            trees.remove(&cx.nets[*vi].net_id);
            for v in t.rip(cx, &cx.nets[*vi], idxs) {
                work.push_back((*vi, v, level + 1));
            }
        }
        if tier.core_pins {
            t.release(cx, &path, net);
        }
        if !path_legal(t.j.g, &path, net, s) {
            return Err(Reject::Illegal);
        }
        trees.insert(net, t.commit(ne, path, smin, tree, false));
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

/// Counters of the repair stage, over every round of the tiers.
struct Stats {
    start: Instant,
    pops0: u64,
    logs: HashMap<Pos3, SinkLog>,
    rejects: BTreeMap<&'static str, usize>,
    accepted: usize,
    ripped_ok: usize,
    verified: usize,
    /// passes run so far (the log numbers them through the rounds)
    pass: usize,
}

/// (failed nets, failed sinks)
fn count_failed(
    nets: &[NetEndpoints],
    routes: &HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: &[bool],
) -> (usize, usize) {
    let failed: Vec<usize> = (0..nets.len()).filter(|&i| !fully_routed[i]).collect();
    (failed.len(), failed.iter().map(|&i| missing_sinks(&nets[i], routes).len()).sum())
}

/// One round of the tiers: passes over the failed sinks, a tier up whenever a
/// whole pass recovers nothing.
fn tiers(
    cx: &Ctx,
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: &mut [bool],
    st: &mut Stats,
) {
    let nets = cx.nets;
    let first_round = st.pass == 0;
    // costs learnt from failed attempts, per failed sink
    let mut hists: HashMap<Pos3, HashMap<NetId, u32>> = HashMap::new();
    let mut tier_i = 0usize;
    'stage: for _ in 0..cx.cfg.passes {
        let pass = st.pass;
        st.pass += 1;
        let tier = &TIERS[tier_i];
        let accepted_before = st.accepted;
        for ni in 0..nets.len() {
            if fully_routed[ni] {
                continue;
            }
            for sink in missing_sinks(&nets[ni], routes) {
                let hist = hists.entry(sink.0).or_default();
                let slog = st.logs.entry(sink.0).or_default();
                let sink_pops0 = search_pops();
                for _ in 0..cx.cfg.tries {
                    let left =
                        cx.cfg.sink_pops.saturating_sub(search_pops() - sink_pops0);
                    if left == 0 {
                        break;
                    }
                    slog.tries += 1;
                    let h0 = cx.cfg.verify.then(|| state_hash(grid, routes));
                    let mut t = Txn::new(grid, routes);
                    let r = attempt(cx, &mut t, astar, ni, sink, hist, tier, left);
                    let Err(why) = r else {
                        st.ripped_ok += t.ripped;
                        st.accepted += 1;
                        log::info!(
                            "repair OK pass {} tier {} net {} sink {:?}: {} branches ripped, {:.1}s",
                            pass,
                            tier_i,
                            nets[ni].net_id,
                            sink.0,
                            t.ripped,
                            st.start.elapsed().as_secs_f64()
                        );
                        if stack_audit_on() {
                            let mut touched: Vec<NetId> = t.saved.keys().copied().collect();
                            touched.sort_unstable();
                            for l in stack_audit_nets(t.j.g, t.routes, &touched) {
                                log::warn!("STACK-AUDIT repair net {} sink {:?} tier {}: {}", nets[ni].net_id, sink.0, tier_i, l);
                            }
                        }
                        slog.last = None;
                        break;
                    };
                    let first = std::mem::take(&mut t.first_victims);
                    t.rollback();
                    if let Some(h0) = h0 {
                        assert_eq!(h0, state_hash(grid, routes), "sink repair: inexact restore");
                        st.verified += 1;
                    }
                    log::debug!(
                        "repair reject tier {} net {} sink {:?}: {:?}",
                        tier_i,
                        nets[ni].net_id,
                        sink.0,
                        why
                    );
                    *st.rejects.entry(why.label()).or_default() += 1;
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
                if search_pops() - st.pops0 >= cx.cfg.stage_pops {
                    fully_routed[ni] = missing_sinks(&nets[ni], routes).is_empty();
                    log::info!("sink repair: stage pop budget reached");
                    break 'stage;
                }
            }
            fully_routed[ni] = missing_sinks(&nets[ni], routes).is_empty();
        }
        log::info!(
            "sink repair pass {} (tier {}): {} accepted so far, {} M pops, {:.0}s",
            pass,
            tier_i,
            st.accepted,
            (search_pops() - st.pops0) / 1_000_000,
            st.start.elapsed().as_secs_f64()
        );
        if fully_routed.iter().all(|&f| f) {
            break;
        }
        if st.accepted == accepted_before {
            if tier_i >= cx.cfg.max_tier.min(TIERS.len() - 1) {
                break;
            }
            if tier_i == 0 && first_round {
                report_left(cx, grid, astar, routes, fully_routed, &st.logs);
            }
            tier_i += 1;
            hists.clear();
        }
    }
}

/// The cells of `path` that are through traffic in `strip`: strip cells out of
/// reach of both ends of the branch (what a search with the strip set pays for).
fn through_cells(strip: Strip, path: &RoutedPath) -> impl Iterator<Item = Pos3> + '_ {
    let (a, b) = (path.cells[0], path.cells[path.cells.len() - 1]);
    let cx = StripCtx { s: strip, xa: a.x, xb: b.x };
    path.cells.iter().copied().filter(move |c| cx.extra(*c) > 0)
}

/// Strip evacuation (`route.strip.repair_cost`; see `Strip`). The tiers move one
/// sink at a time and every victim must come back in the same transaction; a
/// pad walled in by the long runs of other pads' nets has no such move, because
/// each of those nets comes back through the strip and walls in the next pad.
/// Here every branch with through traffic in the strip is ripped at once (with
/// the later branches of its net that hang off it), the strip is priced, and the
/// sinks are routed again under the hard rules: the failed ones first, then the
/// ripped ones in routing order. Sinks that do not come back are left to the
/// next round of the tiers. Returns (branches ripped, sinks routed, sinks left).
fn evacuate(
    cx: &Ctx,
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: &mut [bool],
    strip: Strip,
) -> (usize, usize, usize) {
    grid.strip = Some(strip);
    let nets = cx.nets;
    let mut work: Vec<(usize, (Pos3, i32))> = Vec::new();
    for (ni, ne) in nets.iter().enumerate() {
        if !fully_routed[ni] {
            work.extend(missing_sinks(ne, routes).into_iter().map(|s| (ni, s)));
        }
    }
    let mut t = Txn::new(grid, routes);
    let mut ripped = 0usize;
    for (ni, ne) in nets.iter().enumerate() {
        if cx.hard_frozen.contains(&ne.net_id) {
            continue;
        }
        let through: HashSet<Pos3> =
            t.paths(ne.net_id).iter().flat_map(|p| through_cells(strip, p)).collect();
        if through.is_empty() {
            continue;
        }
        let idxs = rip_closure(t.paths(ne.net_id), &through);
        ripped += idxs.len();
        work.extend(t.rip(cx, ne, &idxs).into_iter().map(|s| (ni, s)));
    }
    let mut trees: HashMap<NetId, Tree> = HashMap::new();
    let (mut ok, mut left) = (0usize, 0usize);
    let touched: BTreeSet<usize> = work.iter().map(|w| w.0).collect();
    for (ni, (s, smin)) in work {
        let ne = &nets[ni];
        let net = ne.net_id;
        let tree = trees.remove(&net).unwrap_or_else(|| Tree::build(t.j.g, ne, t.paths(net)));
        let sealed = cx.bounded && sink_pocket_sealed(&mut t.j, astar, net, s);
        let found = (!sealed)
            .then(|| {
                route_net_astar(
                    &mut t.j, astar, net, &tree.seeds, &tree.strength_at, &tree.reps, s, smin,
                    cx.config, None, cx.bounded,
                )
            })
            .flatten();
        match found {
            Some((p, _)) => {
                ok += 1;
                trees.insert(net, t.commit(ne, p, smin, tree, true));
            }
            None => {
                left += 1;
                trees.insert(net, tree);
            }
        }
    }
    drop(t);
    for ni in touched {
        fully_routed[ni] = missing_sinks(&nets[ni], routes).is_empty();
    }
    (ripped, ok, left)
}

/// Run-length copy of the grid words (mostly zero) + the route store: the state
/// the repair stage changes, to undo a round that did not help.
struct Snapshot {
    cells: Vec<(u32, u32)>,
    routes: HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: Vec<bool>,
}

impl Snapshot {
    fn take(grid: &OccupancyGrid, routes: &HashMap<NetId, Vec<RoutedPath>>, fully_routed: &[bool]) -> Self {
        let mut cells: Vec<(u32, u32)> = Vec::new();
        for &w in &grid.cells {
            match cells.last_mut() {
                Some((v, n)) if *v == w && *n < u32::MAX => *n += 1,
                _ => cells.push((w, 1)),
            }
        }
        Self { cells, routes: routes.clone(), fully_routed: fully_routed.to_vec() }
    }

    fn restore(self, grid: &mut OccupancyGrid, routes: &mut HashMap<NetId, Vec<RoutedPath>>, fully_routed: &mut [bool]) {
        let mut i = 0usize;
        for (w, n) in self.cells {
            grid.cells[i..i + n as usize].fill(w);
            i += n as usize;
        }
        *routes = self.routes;
        fully_routed.copy_from_slice(&self.fully_routed);
    }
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
    // `diag.repair_ckpt`: (file, fingerprint of the run)
    ckpt: Option<(&str, &str)>,
) {
    let cfg = Cfg::from_env();
    let mut frozen = grid.frozen.clone();
    let hard_frozen = frozen.clone();
    frozen.extend(routes.iter().filter_map(|(n, ps)| {
        (ps.iter().map(|p| p.cells.len()).sum::<usize>() > cfg.freeze).then_some(*n)
    }));
    let core = pin_core(grid, nets, ports);
    let cx = Ctx { nets, index_by_net, ports, config, cfg, frozen, hard_frozen, core, bounded };
    let mut st = Stats {
        start: Instant::now(),
        pops0: search_pops(),
        logs: HashMap::new(),
        rejects: BTreeMap::new(),
        accepted: 0,
        ripped_ok: 0,
        verified: 0,
        pass: 0,
    };
    let before = count_failed(nets, routes, fully_routed);
    log::info!(
        "sink repair: {} failed nets, {} failed sinks, {} frozen nets (> {} cells)",
        before.0,
        before.1,
        cx.frozen.len(),
        cx.cfg.freeze
    );
    let loaded = ckpt.filter(|(path, _)| std::path::Path::new(path).exists()).map(|(path, fp)| {
        let mut fr = fully_routed.to_vec();
        match ckpt::load(path, fp, grid, routes, &mut fr, &mut VecDeque::new()) {
            Ok(_) => log::info!("loaded sink-repair checkpoint {} (the first round of the tiers is skipped)", path),
            Err(e) => panic!("diag.repair_ckpt: {}", e),
        }
        fully_routed.copy_from_slice(&fr);
        st.pass = 1;
    });
    if loaded.is_none() {
        tiers(&cx, grid, astar, routes, fully_routed, &mut st);
        if let Some((path, fp)) = ckpt.filter(|_| !fully_routed.iter().all(|&f| f)) {
            match ckpt::save(path, fp, grid, routes, fully_routed, &VecDeque::new(), 0) {
                Ok(n) => log::info!("saved sink-repair checkpoint {} ({} bytes)", path, n),
                Err(e) => log::warn!("diag.repair_ckpt: {}", e),
            }
        }
    }
    // strip evacuation: only when the tiers leave a pad or a first-row pin
    // unrouted, so a design the tiers close is routed exactly as before
    let sc = &crate::config::get().route.strip;
    let mid = count_failed(nets, routes, fully_routed);
    let stuck_in_strip = |z_end: i32| {
        nets.iter().zip(fully_routed.iter()).any(|(ne, ok)| {
            !*ok && missing_sinks(ne, routes).iter().any(|(s, _)| s.z <= z_end)
        })
    };
    let zone = grid
        .strip_z
        .filter(|z| sc.repair_cost > 0 && grid.strip.is_none() && mid.1 > 0 && stuck_in_strip(*z));
    if let Some(z_end) = zone {
        let strip = Strip { z_end, reach: sc.reach, cost: sc.repair_cost };
        let snap = Snapshot::take(grid, routes, fully_routed);
        let t0 = Instant::now();
        let (ripped, ok, left) = evacuate(&cx, grid, astar, routes, fully_routed, strip);
        log::info!(
            "strip evacuation (z < {}, reach {}, cost {}): {} failed sinks; {} branches with through traffic ripped, {} sinks routed again, {} left to the tiers, {:.1}s",
            z_end, strip.reach, strip.cost, mid.1, ripped, ok, left, t0.elapsed().as_secs_f64()
        );
        tiers(&cx, grid, astar, routes, fully_routed, &mut st);
        let now = count_failed(nets, routes, fully_routed);
        crate::run::metric("strip_evacuated", ripped);
        if now.1 < mid.1 {
            log::info!("strip evacuation: failed sinks {} -> {}, kept", mid.1, now.1);
        } else {
            log::info!(
                "strip evacuation: failed sinks {} -> {}, no gain: the routing before it is restored",
                mid.1, now.1
            );
            snap.restore(grid, routes, fully_routed);
            grid.strip = None;
        }
    }
    let after = count_failed(nets, routes, fully_routed);
    log::info!(
        "sink repair: failed nets {} -> {}, failed sinks {} -> {}; {} accepted ({} branches ripped and re-routed), rejected {:?}, {} restores verified, {:.1}s",
        before.0, after.0, before.1, after.1, st.accepted, st.ripped_ok, st.rejects, st.verified,
        st.start.elapsed().as_secs_f64()
    );
    let sh = state_hash(grid, routes);
    log::info!("route state hash {:016x}", sh);
    crate::run::metric("route_state_hash", format!("{:016x}", sh));
    crate::run::metric("repair_failed_before", before.0);
    report_left(&cx, grid, astar, routes, fully_routed, &st.logs);
}

/// Path length (cells) from the driver along the routed tree.
fn tree_lengths(source: Pos3, paths: &[RoutedPath]) -> HashMap<Pos3, i32> {
    let mut len = HashMap::from([(source, 0)]);
    for p in paths {
        let base = p.cells.first().and_then(|c| len.get(c)).copied().unwrap_or(0);
        for (i, c) in p.cells.iter().enumerate() {
            len.entry(*c).or_insert(base + i as i32);
        }
    }
    len
}

/// Rip all of `root` and route it again: critical sinks first (farthest
/// first), each branching only where its whole driver-to-sink path stays
/// close to the Manhattan distance; then the others as usual.
fn reroute(
    cx: &Ctx,
    t: &mut Txn,
    astar: &mut AstarScratch,
    root: usize,
    crit: &HashSet<Pos3>,
    ratio: f64,
    tier: &Tier,
    max_pops: u64,
) -> Result<(), Reject> {
    let pops0 = search_pops();
    let ne = &cx.nets[root];
    let all: Vec<usize> = (0..t.paths(ne.net_id).len()).collect();
    t.rip(cx, ne, &all);
    t.ripped = 0;
    let mut sinks = ne.sinks.clone();
    sinks.sort_by_key(|(s, _)| {
        let d = manhattan(&ne.source, s) as i64;
        let c = crit.contains(s);
        (!c, if c { -d } else { d }, s.x, s.z)
    });
    let mut tree = Tree::build(t.j.g, ne, t.paths(ne.net_id));
    let mut left = Vec::new();
    for (s, smin) in sinks {
        if search_pops() - pops0 >= max_pops {
            return Err(Reject::Budget);
        }
        let seeds: Vec<Pos3> = if crit.contains(&s) {
            let len = tree_lengths(ne.source, t.paths(ne.net_id));
            let cap = (manhattan(&ne.source, &s) as f64 * ratio) as i32 + 24;
            let near = |c: &&Pos3| len.get(*c).map_or(false, |l| l + manhattan(c, &s) as i32 <= cap);
            tree.seeds.iter().filter(near).copied().collect()
        } else {
            tree.seeds.clone()
        };
        let found = (!seeds.is_empty())
            .then(|| {
                route_net_astar(
                    &mut t.j, astar, ne.net_id, &seeds, &tree.strength_at, &tree.reps, s, smin,
                    cx.config, None, cx.bounded,
                )
            })
            .flatten();
        match found {
            Some((p, _)) => tree = t.commit(ne, p, smin, tree, true),
            None => left.push((s, smin)),
        }
    }
    for s in left {
        let used = search_pops() - pops0;
        if used >= max_pops {
            return Err(Reject::Budget);
        }
        attempt(cx, t, astar, root, s, &HashMap::new(), tier, max_pops - used)?;
    }
    Ok(())
}

fn net_arrivals(net: NetId, paths: &[RoutedPath]) -> HashMap<Pos3, i32> {
    let rt = RoutingResult {
        wires: paths.iter().map(|p| Wire { net_id: net, path: p.cells.clone() }).collect(),
        repeaters: paths.iter().flat_map(|p| p.repeaters.iter().cloned()).collect(),
        stats: RoutingStats::default(),
        violations: Vec::new(),
        analog: Vec::new(),
        cell_pad: Default::default(),
        filters: Default::default(),
        pads: Default::default(),
    };
    crate::sim::clocked::net_cell_arrivals(&rt).remove(&net).unwrap_or_default()
}

/// Timing-driven re-route of a complete routing. Every step is a transaction
/// kept only if all sinks are routed again, the worst setup path does not get
/// longer and the sum of squared near-critical paths shrinks.
#[allow(clippy::too_many_arguments)]
pub(super) fn timing_pass(
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    nets: &[NetEndpoints],
    index_by_net: &HashMap<NetId, usize>,
    ports: &HashSet<Pos3>,
    config: &RouterConfig,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    bounded: bool,
    mut g: crate::sim::timing::Graph,
) {
    let tr = &crate::config::get().route.timing_route;
    let (tries, rounds) = (tr.nets, tr.rounds);
    let window = tr.window_pct as i32; // % of the worst path
    let cfg = Cfg::from_env();
    let hard_frozen = grid.frozen.clone();
    let core = pin_core(grid, nets, ports);
    let cx = Ctx {
        nets, index_by_net, ports, config, cfg, frozen: hard_frozen.clone(), hard_frozen, core, bounded,
    };
    let start = Instant::now();
    let (t0, _, _) = g.eval(0);
    let mut tried: HashMap<NetId, usize> = HashMap::new();
    let (mut ok, mut bad) = (0, BTreeMap::<&'static str, usize>::new());
    for round in 0..rounds {
        let mut accepted = 0;
        for _ in 0..tries {
            let (worst, _, arcs) = g.eval(0);
            let floor = worst - worst * window / 100;
            let cost0 = g.eval(floor).1;
            // candidate nets by the delay their critical sinks could save
            let mut by_net: BTreeMap<NetId, (i64, Vec<Pos3>)> = BTreeMap::new();
            for (&(net, p), &(slack, wire, dist)) in &arcs {
                let over = wire - dist * 10 / 143 - 4;
                if worst - slack > floor {
                    let e = by_net.entry(net).or_default();
                    e.1.push(p);
                    e.0 += over.max(0) as i64 * (worst - slack - floor) as i64;
                }
            }
            let cand = by_net
                .into_iter()
                .filter(|(n, v)| {
                    v.0 > 0
                        && tried.get(n).copied().unwrap_or(0) <= round
                        && index_by_net.get(n).is_some_and(|i| nets[*i].sinks.len() < 1000)
                })
                .max_by_key(|(n, v)| (v.0, std::cmp::Reverse(*n)));
            let Some((net, (gain, crit))) = cand else { break };
            *tried.entry(net).or_default() = round + 1;
            let ni = index_by_net[&net];
            let crit: HashSet<Pos3> = crit.into_iter().collect();
            let mut t = Txn::new(grid, routes);
            let ratio = [1.03, 1.1, 1.0, 1.06][round % 4];
            let r = reroute(&cx, &mut t, astar, ni, &crit, ratio, &T1, cx.cfg.sink_pops * 4);
            if let Err(why) = r {
                *bad.entry(why.label()).or_default() += 1;
                t.rollback();
                continue;
            }
            let touched: Vec<NetId> = t.saved.keys().copied().collect();
            for n in &touched {
                g.set_net(*n, &net_arrivals(*n, t.paths(*n)));
            }
            let (w1, cost1, _) = g.eval(floor);
            // other big nets ripped on the way (the clock) keep their delays
            let clock = touched.iter().any(|n| nets[index_by_net[n]].sinks.len() >= 1000);
            if w1 <= worst && cost1 < cost0 && !clock {
                ok += 1;
                accepted += 1;
                log::info!(
                    "timing route: round {} net {} ({} sinks, {} critical, gain {}): worst {} -> {}, cost {:.0} -> {:.0}, {} nets touched",
                    round, net, nets[ni].sinks.len(), crit.len(), gain, worst, w1, cost0, cost1, touched.len()
                );
            } else {
                *bad.entry(if clock { "clock" } else { "no gain" }).or_default() += 1;
                t.rollback();
                for n in &touched {
                    g.set_net(*n, &net_arrivals(*n, routes.get(n).map_or(&[][..], |v| v)));
                }
            }
        }
        if accepted == 0 && round > 0 {
            break;
        }
    }
    log::info!(
        "timing route: worst {} -> {}, {} accepted, rejected {:?}, {:.1}s; route state hash {:016x}",
        t0, g.eval(0).0, ok, bad, start.elapsed().as_secs_f64(), state_hash(grid, routes)
    );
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

/// Eight soft searches per sink take seconds: a few sinks are enough.
const REPORT_MAX: usize = 12;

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
    let mut shown = 0;
    for (ne, _) in cx.nets.iter().zip(fully_routed).filter(|(_, ok)| !**ok) {
        for (s, smin) in missing_sinks(ne, routes) {
            shown += 1;
            if shown > REPORT_MAX {
                continue;
            }
            let paths: &[RoutedPath] = routes.get(&ne.net_id).map_or(&[], |v| v);
            let tree = Tree::build(grid, ne, paths);
            let root = Tree::build(grid, ne, &[]);
            let mut probe = |name: &str, tree: &Tree, t: Tier| -> String {
                let Some(p) = soft_route(
                    cx, grid, astar, ne.net_id, tree, s, smin, &nolock, &nohist, &t,
                ) else {
                    return format!("{name}: no");
                };
                let mut d: BTreeMap<(NetId, &str), (usize, Pos3)> = BTreeMap::new();
                for (c, o) in conflicts(grid, &p, ne.net_id) {
                    let (pin, wire) = grid
                        .index(c)
                        .map_or((false, false), |i| (grid.pin_reserved(i), grid.is_wire(i)));
                    let kind = match (pin, wire, cx.frozen.contains(&o)) {
                        (true, false, _) => "pin",
                        (true, true, _) => "pinwire",
                        (false, _, true) => "big",
                        (false, _, false) => "wire",
                    };
                    d.entry((o, kind)).or_insert((0, c)).0 += 1;
                }
                let list: Vec<String> = d
                    .iter()
                    .map(|((o, k), (n, c))| format!("{k} {o} x{n} ({},{},{})", c.x, c.y, c.z))
                    .collect();
                format!("{name}: yes[{}]", list.join("; "))
            };
            // one relaxation at a time, then together
            let all = Tier { own_radius: None, ..T2 };
            let what = [
                probe("base", &tree, T0),
                probe("full-state", &tree, Tier { full_state: true, ..T0 }),
                probe("pop-cap", &tree, Tier { guide: WIDE, ..T0 }),
                probe("big-nets", &tree, Tier { frozen: false, ..T0 }),
                probe("pin-stubs", &tree, Tier { core_pins: true, ..T0 }),
                probe("from-source-only", &root, T0),
                probe("all", &tree, all),
                probe("all+from-source-only", &root, all),
            ];
            let l = logs.get(&s);
            log::info!(
                "REPAIR-LEFT net {} sink ({},{},{}) min {} src ({},{},{}) branches {} nearest_tree {}: {} tries, last {:?}; {}",
                ne.net_id, s.x, s.y, s.z, smin, ne.source.x, ne.source.y, ne.source.z,
                paths.len(),
                tree.seeds.iter().map(|c| manhattan(c, &s)).min().unwrap_or(0),
                l.map_or(0, |l| l.tries),
                l.and_then(|l| l.last.as_ref()),
                what.join(" | ")
            );
            log::info!("sink window\n{}", enclosure(grid, s, ne.net_id));
            if paths.is_empty() {
                log::info!("driver window\n{}", enclosure(grid, ne.source, ne.net_id));
            }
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
            stage_pops: 100_000_000,
            sink_pops: 100_000_000,
            tries: 3,
            penalty: 60,
            freeze: 2000,
            rips: 24,
            passes: 2,
            max_tier: 0,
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
            hard_frozen: HashSet::new(),
            core: HashSet::new(),
            bounded: false,
        };
        let mut astar = AstarScratch::new(w.grid.len());
        let sink = w.nets[1].sinks[0];
        let mut t = Txn::new(&mut w.grid, &mut w.routes);
        let tier = Tier { depth: 2, ..T0 };
        let r = attempt(&cx, &mut t, &mut astar, 1, sink, &HashMap::new(), &tier, u64::MAX);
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

    /// The work budget is counted in pops and exhausting it is a rejection.
    #[test]
    fn pop_budget_rejects() {
        let mut w = world(true);
        let cells = w.grid.cells.clone();
        let config = RouterConfig::default();
        let cx = Ctx {
            nets: &w.nets,
            index_by_net: &w.index,
            ports: &w.ports,
            config: &config,
            cfg: cfg(),
            frozen: HashSet::new(),
            hard_frozen: HashSet::new(),
            core: HashSet::new(),
            bounded: false,
        };
        let mut astar = AstarScratch::new(w.grid.len());
        let sink = w.nets[1].sinks[0];
        let mut t = Txn::new(&mut w.grid, &mut w.routes);
        let r = attempt(&cx, &mut t, &mut astar, 1, sink, &HashMap::new(), &T0, 1);
        assert_eq!(r, Err(Reject::Budget));
        t.rollback();
        assert!(w.grid.cells == cells, "grid words differ");
    }

    /// The failed net's own tree is ripped round the sink and every one of
    /// its sinks is routed again in the same transaction.
    #[test]
    fn own_tree_rebuild_keeps_all_sinks() {
        let mut w = world(true);
        // net 1 gets a second sink; its first branch is already there
        w.nets[0].sinks.push((Pos3::new(2, 0, 20), 1));
        let config = RouterConfig::default();
        let core = pin_core(&w.grid, &w.nets, &w.ports);
        let cx = Ctx {
            nets: &w.nets,
            index_by_net: &w.index,
            ports: &w.ports,
            config: &config,
            cfg: cfg(),
            frozen: HashSet::new(),
            hard_frozen: HashSet::new(),
            core,
            bounded: false,
        };
        let mut astar = AstarScratch::new(w.grid.len());
        let sink = w.nets[0].sinks[1];
        let tier = TIERS[5];
        let mut t = Txn::new(&mut w.grid, &mut w.routes);
        let r = attempt(&cx, &mut t, &mut astar, 0, sink, &HashMap::new(), &tier, u64::MAX);
        assert_eq!(r, Ok(()));
        drop(t);
        assert!(missing_sinks(&w.nets[0], &w.routes).is_empty());
        let v = validate_routes(&w.grid, &w.routes);
        assert!(v.is_empty(), "{v:?}");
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

    /// A port strip (z < 10) in 1-wide tunnels at y=0. Net 1 has both ends
    /// south of the strip, 26 columns apart: its short way is the strip tunnel
    /// (z=6), its long way goes round the south (z=20). Net 2 is a pad at
    /// (15, 2) whose only way to its pin at (15, 14) crosses the strip tunnel.
    fn strip_world() -> World {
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
        carve(2, 28, 6, 6);
        carve(2, 2, 6, 20);
        carve(28, 28, 6, 20);
        carve(2, 28, 20, 20);
        carve(15, 15, 2, 14);
        let ne = |net_id, a: Pos3, b: Pos3| NetEndpoints {
            net_id,
            source: a,
            source_strength: 14,
            sinks: vec![(b, 1)],
            half_perimeter: (a.x - b.x).abs() + (a.z - b.z).abs(),
        };
        let nets = vec![
            ne(1, Pos3::new(2, 0, 12), Pos3::new(28, 0, 12)),
            ne(2, Pos3::new(15, 0, 2), Pos3::new(15, 0, 14)),
        ];
        let ports = HashSet::new();
        for n in &nets {
            claim_pin_access(&mut grid, n, &ports);
        }
        World { grid, index: HashMap::from([(1, 0), (2, 1)]), nets, ports, routes: HashMap::new() }
    }

    const STRIP: Strip = Strip { z_end: 10, reach: 4, cost: 4 };

    fn in_strip(w: &World, net: NetId) -> usize {
        w.routes[&net].iter().flat_map(|p| p.cells.iter()).filter(|c| c.z < STRIP.z_end).count()
    }

    /// Through traffic pays for the strip; a connection with an end near by does not.
    #[test]
    fn strip_cost_sends_through_traffic_round() {
        let cfg = RouterConfig::default();
        // without the cost: the short way, through the strip
        let mut w = strip_world();
        let mut astar = AstarScratch::new(w.grid.len());
        assert!(route_net(&mut w.grid, &mut astar, &w.nets[0], &cfg, &mut w.routes, None, false).0);
        assert_eq!(in_strip(&w, 1), 4 + 25 + 4, "the strip tunnel");
        let through: Vec<Pos3> = through_cells(STRIP, &w.routes[&1][0]).collect();
        assert!(through.iter().all(|c| c.z == 6 && (7..=23).contains(&c.x)) && through.len() == 17, "{through:?}");

        // with it: 17 cells x 4 more than the 4 extra cells of the way round
        let mut w = strip_world();
        w.grid.strip = Some(STRIP);
        assert!(route_net(&mut w.grid, &mut astar, &w.nets[0], &cfg, &mut w.routes, None, false).0);
        assert_eq!(in_strip(&w, 1), 0, "the way round");
        // the pad's own net is local to its column: the strip costs it nothing
        assert!(route_net(&mut w.grid, &mut astar, &w.nets[1], &cfg, &mut w.routes, None, false).0);
        assert_eq!(in_strip(&w, 2), 8);
        assert_eq!(through_cells(STRIP, &w.routes[&2][0]).count(), 0);
        assert!(validate_routes(&w.grid, &w.routes).is_empty());
    }

    /// Strip evacuation: the walled-in pad is routed first, the through net
    /// comes back outside the strip; a snapshot puts the old routing back.
    #[test]
    fn strip_evacuation_frees_a_pad() {
        let mut w = strip_world();
        let config = RouterConfig::default();
        let mut astar = AstarScratch::new(w.grid.len());
        assert!(route_net(&mut w.grid, &mut astar, &w.nets[0], &config, &mut w.routes, None, false).0);
        assert!(!route_net(&mut w.grid, &mut astar, &w.nets[1], &config, &mut w.routes, None, false).0);
        let mut fully = vec![true, false];
        let snap = Snapshot::take(&w.grid, &w.routes, &fully);
        let before = (w.grid.cells.clone(), in_strip(&w, 1));
        let cx = Ctx {
            nets: &w.nets,
            index_by_net: &w.index,
            ports: &w.ports,
            config: &config,
            cfg: cfg(),
            frozen: HashSet::new(),
            hard_frozen: HashSet::new(),
            core: HashSet::new(),
            bounded: false,
        };
        let (ripped, ok, left) = evacuate(&cx, &mut w.grid, &mut astar, &mut w.routes, &mut fully, STRIP);
        assert_eq!((ripped, ok, left), (1, 2, 0));
        assert_eq!(fully, vec![true, true]);
        for n in &w.nets {
            assert!(missing_sinks(n, &w.routes).is_empty(), "net {}", n.net_id);
        }
        assert_eq!(in_strip(&w, 1), 0, "net 1 left the strip");
        let v = validate_routes(&w.grid, &w.routes);
        assert!(v.is_empty(), "{v:?}");
        // every wire cell belongs to a stored path (nothing stale from the rip)
        let live: HashSet<Pos3> = w.routes.values().flatten().flat_map(|p| p.cells.clone()).collect();
        for i in 0..w.grid.len() {
            assert_eq!(w.grid.is_wire(i), live.contains(&w.grid.pos_from_index(i as u32)));
        }

        // no gain -> restore: the routing before, bit for bit
        snap.restore(&mut w.grid, &mut w.routes, &mut fully);
        assert!(w.grid.cells == before.0 && in_strip(&w, 1) == before.1 && fully == vec![true, false]);
        assert!(w.routes.get(&2).map_or(true, |p| p.is_empty()));
    }
}
