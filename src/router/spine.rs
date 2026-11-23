//! Structured "spine" pre-routing for very-high-fanout nets (the clock).
//!
//! The generic maze router grows a 1601-sink clock as one multi-source tree
//! interleaved with ~11k other nets: it is the slowest net of the hard pass
//! and fails ~98% of the time because it is routed LAST. Real chips route the
//! clock FIRST on dedicated resources. This module does that:
//!
//!  * a dedicated plane at y = SPINE_Y (default `max_y-1` = 6, above every cell
//!    body (height <= 4) and above where ordinary routing lives);
//!  * source -> feeder (stair up beside the source, flat run along z_f) ->
//!    vertical TRUNK at x_t -> per-row-cluster horizontal BRANCHES (both
//!    directions off the trunk) at z_b = row pin z - 1 - Y - 2;
//!  * every line is a straight, flat run; repeaters every `rep` cells (never
//!    on junction cells, facing = input side);
//!  * each sink gets a short DROP (staircase down to y=0, flat entry from due
//!    north into the pin) found by the ordinary A* with ONLY the spine cells
//!    as seeds, so electrical/physical rules are enforced by the same code
//!    that routes everything else;
//!  * the net is frozen; other nets route around it.
//!
//! Gated by AGNI_CLOCK_SPINE=1 (default off: the router is untouched).
use super::*;
use std::collections::BTreeMap;

pub(super) fn enabled() -> bool {
    std::env::var("AGNI_CLOCK_SPINE").map(|v| v == "1").unwrap_or(false)
}

pub(super) fn min_sinks() -> usize {
    std::env::var("AGNI_SPINE_MIN_SINKS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200)
}

/// Balancing mode. DEFAULT (AGNI_SPINE_BALANCE=1): count-only, i.e. equalize arrival
/// with repeater COUNT, every repeater delay 1 (pulse shape preserved).
/// AGNI_SPINE_PAD_DELAYS=1 selects the delay-padded mode (repeater delay settings
/// 2..4). UNSAFE: measured to break shift8e in MCHPRS at 0 skew (6/8) while the
/// count-only mode passes 8/8; mechanism not understood. Experiments only.
pub(super) fn count_only() -> bool {
    std::env::var("AGNI_SPINE_PAD_DELAYS").map(|v| v != "1").unwrap_or(true)
}

pub(super) fn balance_on() -> bool {
    std::env::var("AGNI_SPINE_BALANCE").map(|v| v == "1").unwrap_or(false)
}

fn env_i32(k: &str, d: i32) -> i32 {
    std::env::var(k).ok().and_then(|s| s.parse().ok()).unwrap_or(d)
}

struct Tree {
    strength_at: HashMap<Pos3, i32>,
    seeds: Vec<Pos3>,
    rep_dirs: TreeReps,
}

fn facing_for(d: (i32, i32)) -> crate::celllib::Direction {
    use crate::celllib::Direction::*;
    if d.0 > 0 {
        West
    } else if d.0 < 0 {
        East
    } else if d.1 > 0 {
        North
    } else {
        South
    }
}

/// Mark + register one straight flat line whose cell 0 is already on the
/// tree (or is the very first cell). Repeaters go every `spacing` cells,
/// never on `avoid` cells or the end cells.
fn commit_line(
    grid: &mut OccupancyGrid,
    net: NetId,
    cells: Vec<Pos3>,
    s0: i32,
    avoid: &HashSet<Pos3>,
    force: &HashSet<Pos3>,
    spacing: i32,
    t: &mut Tree,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
) -> bool {
    if cells.len() < 2 {
        return true;
    }
    for c in &cells {
        match grid.passability(c, net, 0, false, None) {
            Some(0) => {}
            _ => {
                log::warn!("spine: line cell {:?} not passable", c);
                return false;
            }
        }
    }
    let n = cells.len();
    let mut s = s0;
    let mut strengths = vec![s0; n];
    let mut reps: Vec<RepeaterPlacement> = Vec::new();
    for i in 1..n {
        s -= 1;
        if i + 1 < n
            && (s <= MAX_SIGNAL_STRENGTH - spacing || force.contains(&cells[i]))
            && !avoid.contains(&cells[i])
        {
            let d = (cells[i].x - cells[i - 1].x, cells[i].z - cells[i - 1].z);
            reps.push(RepeaterPlacement {
                pos: cells[i],
                facing: facing_for(d),
                delay: 1,
            });
            s = MAX_SIGNAL_STRENGTH;
        }
        if s < 1 {
            log::warn!("spine: signal starved on line near {:?}", cells[i]);
            return false;
        }
        strengths[i] = s;
    }
    for c in &cells {
        grid.mark(*c, net);
    }
    for r in &reps {
        let d = match r.facing {
            crate::celllib::Direction::West => (1, 0),
            crate::celllib::Direction::East => (-1, 0),
            crate::celllib::Direction::North => (0, 1),
            _ => (0, -1),
        };
        t.rep_dirs.dirs.insert(r.pos, d);
    }
    let rep_cells: Vec<Pos3> = reps.iter().map(|r| r.pos).collect();
    t.rep_dirs.assign_stages(&cells, &rep_cells);
    for (i, c) in cells.iter().enumerate() {
        if !t.strength_at.contains_key(c) {
            t.strength_at.insert(*c, strengths[i]);
            if !t.rep_dirs.contains_key(c) {
                t.seeds.push(*c);
            }
        }
    }
    routes.entry(net).or_default().push(RoutedPath {
        cells,
        claims: Vec::new(),
        start_strength: s0,
        sink_min: 1,
        repeaters: reps,
    });
    true
}

fn line(from: Pos3, to: Pos3) -> Vec<Pos3> {
    let mut v = vec![from];
    let mut c = from;
    while c != to {
        if c.x != to.x {
            c.x += (to.x - c.x).signum();
        } else {
            c.z += (to.z - c.z).signum();
        }
        v.push(c);
    }
    v
}

#[derive(Default, Debug)]
pub(super) struct SpineReport {
    pub sinks: usize,
    pub skeleton_cells: usize,
    pub skeleton_reps: usize,
    pub drop_cells: usize,
    pub drop_reps: usize,
    pub skew_min: u32,
    pub skew_max: u32,
    pub violations: Vec<String>,
    /// sinks the spine could not reach (net is reported as failed, spine kept)
    pub unrouted: usize,
}

/// Pre-route `ne` as a spine. On success the net's paths are in `routes`, its
/// cells are marked in `grid`, and the net is frozen. On failure everything
/// is ripped and None is returned (caller falls back to the generic router).
pub(super) fn prewire(
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    ne: &NetEndpoints,
    config: &RouterConfig,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    bounded_fallback: bool,
) -> Option<SpineReport> {
    let bal = std::env::var("AGNI_SPINE_BALANCE").map(|v| v == "1").unwrap_or(false);
    let mut m = 0;
    if bal {
        // dry run: skeleton only, to learn the tap-latency spread S
        if let Some(r) = prewire_inner(grid, astar, ne, config, routes, bounded_fallback, 0, true) {
            let sk = r.skew_max - r.skew_min;
            let mut cells: Vec<Pos3> = Vec::new();
            for p in routes.get(&ne.net_id).map(|v| v.as_slice()).unwrap_or(&[]) {
                cells.extend(p.cells.iter().copied());
            }
            rip_net(grid, routes, ne.net_id);
            for c in cells {
                let below = Pos3::new(c.x, c.y - 1, c.z);
                if let Some(i) = grid.index(below) {
                    if grid.occ(i) == SUPPORT_BLOCKER {
                        grid.cells[i] &= !OCC_MASK;
                    }
                }
            }
            let cap = env_i32("AGNI_SPINE_STUB_MAX", 16);
            m = if count_only() { (sk as i32 + 2).min(cap) } else { (((sk as i32 + 3) + 2) / 3 + 1).min(cap) };
            log::info!("spine: net {} balance: tap spread {} ticks -> stub length {}", ne.net_id, sk, m);
        }
    }
    prewire_inner(grid, astar, ne, config, routes, bounded_fallback, m, false)
}

fn prewire_inner(
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    ne: &NetEndpoints,
    config: &RouterConfig,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    bounded_fallback: bool,
    stub_m: i32,
    skel_only: bool,
) -> Option<SpineReport> {
    let t0 = std::time::Instant::now();
    let net = ne.net_id;
    let b = grid.bounds;
    let ys = env_i32("AGNI_SPINE_Y", 6).min(b.max_y() - 1);
    let spacing = env_i32("AGNI_SPINE_REP", 8).clamp(2, 12);
    let slack = 2;
    if ys < 3 || ne.sinks.is_empty() {
        return None;
    }
    let src = ne.source;
    let from_port = grid.lever_cells.contains(&src);

    // ---- geometry ----
    // cluster sinks into rows by pin z
    let mut by_z: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
    for (p, _) in &ne.sinks {
        by_z.entry(p.z).or_default().push(p.x);
    }
    // (z_b, minx, maxx)
    let mut clusters: Vec<(i32, i32, i32)> = Vec::new();
    let mut first_z = i32::MIN;
    let mut z_cluster: HashMap<i32, usize> = HashMap::new();
    for (z, xs) in &by_z {
        let (mn, mx) = (*xs.iter().min().unwrap(), *xs.iter().max().unwrap());
        if let Some(last) = clusters.last_mut() {
            if z - first_z < 8 {
                last.1 = last.1.min(mn);
                last.2 = last.2.max(mx);
                z_cluster.insert(*z, clusters.len() - 1);
                continue;
            }
        }
        first_z = *z;
        clusters.push((z - 1 - ys - slack - stub_m, mn, mx));
        z_cluster.insert(*z, clusters.len() - 1);
    }
    for c in clusters.iter_mut() {
        c.0 = c.0.max(b.z0 + 1);
    }
    let mut xs_all: Vec<i32> = ne.sinks.iter().map(|(p, _)| p.x).collect();
    xs_all.sort_unstable();
    let mut x_t = xs_all[xs_all.len() / 2];
    if (x_t - src.x).abs() < 3 {
        x_t = src.x + 3;
    }
    if stub_m > 0 {
        // stubs hang below every tap: keep the trunk column clear of them
        let sx: HashSet<i32> = xs_all.iter().copied().collect();
        while (-1..=1).any(|d| sx.contains(&(x_t + d))) || (x_t - src.x).abs() < 3 {
            x_t += 1;
        }
    }
    // feeder row z_f: beside the source, ys+1 cells away from its pin
    let mut z_f = if from_port {
        (src.z - 1 - ys).max(b.z0 + 1)
    } else {
        (src.z + 1 + ys).min(b.max_z() - 1)
    };
    // keep the feeder row clear of every branch row (>= 4 cells apart)
    if clusters.iter().any(|c| z_f >= c.0 - 4 && z_f <= c.0 + stub_m + 5) {
        let zmin_b = clusters.iter().map(|c| c.0).min().unwrap();
        let zmax_b = clusters.iter().map(|c| c.0).max().unwrap();
        z_f = if from_port { zmin_b - 4 } else { zmax_b + 4 };
        z_f = z_f.clamp(b.z0 + 1, b.max_z() - 1);
    }
    let s0 = Pos3::new(src.x, ys, z_f);
    let j = Pos3::new(x_t, ys, z_f);

    // ---- source -> S0 via ordinary A* ----
    let mut t = Tree {
        strength_at: HashMap::new(),
        seeds: Vec::new(),
        rep_dirs: TreeReps::new(),
    };
    t.strength_at.insert(src, ne.source_strength);
    let mut net_cells: Vec<Pos3> = vec![src];
    let mut rep_dirs_a = TreeReps::new();
    let mut strength_a = t.strength_at.clone();
    let fail = |grid: &mut OccupancyGrid, routes: &mut HashMap<NetId, Vec<RoutedPath>>, why: &str| {
        log::warn!("spine: net {} falling back to generic routing: {}", net, why);
        rip_net(grid, routes, net);
        None
    };
    match route_net_astar(
        grid,
        astar,
        net,
        &net_cells,
        &strength_a,
        &rep_dirs_a,
        s0,
        1,
        config,
        None,
        bounded_fallback,
    ) {
        Some((mut routed, _)) => {
            commit_branch(
                grid,
                &mut routed,
                1,
                ne.source_strength,
                &mut strength_a,
                &mut net_cells,
                &mut rep_dirs_a,
            );
            routes.entry(net).or_default().push(routed);
        }
        None => return fail(grid, routes, "source->spine stair unroutable"),
    }
    // the feeder / trunk must not overlap the stair we just routed
    t.strength_at = strength_a;
    t.rep_dirs = rep_dirs_a;
    t.seeds = net_cells.into_iter().filter(|c| c.y == ys).collect();
    let s_s0 = *t.strength_at.get(&s0).unwrap_or(&ne.source_strength);

    // ---- skeleton lines ----
    let mut avoid: HashSet<Pos3> = HashSet::new();
    avoid.insert(s0);
    avoid.insert(j);
    for c in &clusters {
        avoid.insert(Pos3::new(x_t, ys, c.0));
    }
    // A* drops tap the branch at the cell above each sink. Put a repeater
    // directly BEFORE every tap (in the branch's travel direction) so the
    // tap carries a fresh 14: with many equal-cost low-strength seeds the
    // A* closed set otherwise locks stair cells at a dead strength.
    let mut force: HashSet<Pos3> = HashSet::new();
    for (p, _) in &ne.sinks {
        let zb = clusters[z_cluster[&p.z]].0.max(b.z0 + 1);
        let d = (p.x - x_t).signum();
        if stub_m > 0 {
            avoid.insert(Pos3::new(p.x, ys, zb));
        } else if d != 0 && (p.x - x_t).abs() >= 2 {
            force.insert(Pos3::new(p.x - d, ys, zb));
        }
    }
    let skel_start_cells = routes.get(&net).map(|v| v.len()).unwrap_or(0);
    if x_t != s0.x {
        let l = line(s0, j);
        if l.len() > 1 && t.strength_at.contains_key(&l[1]) {
            return fail(grid, routes, "feeder overlaps source stair");
        }
        if !commit_line(grid, net, l, s_s0, &avoid, &force, spacing, &mut t, routes) {
            return fail(grid, routes, "feeder");
        }
    }
    let s_j = *t.strength_at.get(&j).unwrap_or(&s_s0);
    // trunk: north half and south half from J
    let zmin = clusters.iter().map(|c| c.0).min().unwrap().min(z_f);
    let zmax = clusters.iter().map(|c| c.0).max().unwrap().max(z_f);
    if zmin < z_f {
        let l = line(j, Pos3::new(x_t, ys, zmin));
        if !commit_line(grid, net, l, s_j, &avoid, &force, spacing, &mut t, routes) {
            return fail(grid, routes, "trunk north");
        }
    }
    if zmax > z_f {
        let l = line(j, Pos3::new(x_t, ys, zmax));
        if !commit_line(grid, net, l, s_j, &avoid, &force, spacing, &mut t, routes) {
            return fail(grid, routes, "trunk south");
        }
    }
    for &(zb, mn, mx) in &clusters {
        let jc = Pos3::new(x_t, ys, zb);
        let sj = match t.strength_at.get(&jc) {
            Some(s) => *s,
            None => return fail(grid, routes, "junction not on trunk"),
        };
        if mx > x_t {
            let l = line(jc, Pos3::new(mx, ys, zb));
            if !commit_line(grid, net, l, sj, &avoid, &force, spacing, &mut t, routes) {
                return fail(grid, routes, "east branch");
            }
        }
        if mn < x_t {
            let l = line(jc, Pos3::new(mn, ys, zb));
            if !commit_line(grid, net, l, sj, &avoid, &force, spacing, &mut t, routes) {
                return fail(grid, routes, "west branch");
            }
        }
    }
    let _ = skel_start_cells;
    let skeleton_seeds = t.seeds.len();
    let mut rep = SpineReport::default();
    rep.skeleton_cells = routes[&net].iter().map(|p| p.cells.len()).sum();
    rep.skeleton_reps = routes[&net].iter().map(|p| p.repeaters.len()).sum();
    log::info!(
        "spine: net {} skeleton built: {} clusters, x_t={}, y={}, {} cells, {} repeaters, {} seeds ({:.1}s)",
        net,
        clusters.len(),
        x_t,
        ys,
        rep.skeleton_cells,
        rep.skeleton_reps,
        skeleton_seeds,
        t0.elapsed().as_secs_f64()
    );

    if skel_only {
        let taps: HashSet<Pos3> = ne
            .sinks
            .iter()
            .map(|(p, _)| Pos3::new(p.x, ys, clusters[z_cluster[&p.z]].0.max(b.z0 + 1)))
            .collect();
        let mut clone = routes[&net].clone();
        let r = balance(&mut clone, src, &taps);
        rep.skew_min = r.0;
        rep.skew_max = r.1;
        return Some(rep);
    }
    let mut stub_end: HashMap<Pos3, Pos3> = HashMap::new();
    if stub_m > 0 {
        // tap latencies of the finished skeleton (used by count-only mode)
        let tap_lat: HashMap<Pos3, u32> = if count_only() {
            let taps: HashSet<Pos3> = ne
                .sinks
                .iter()
                .map(|(p, _)| Pos3::new(p.x, ys, clusters[z_cluster[&p.z]].0.max(b.z0 + 1)))
                .collect();
            tap_latencies(&routes[&net], src, &taps)
        } else {
            HashMap::new()
        };
        let tmax = tap_lat.values().copied().max().unwrap_or(0);
        for (p, _) in &ne.sinks {
            let zb = clusters[z_cluster[&p.z]].0.max(b.z0 + 1);
            let tap = Pos3::new(p.x, ys, zb);
            let e = Pos3::new(p.x, ys, zb + stub_m + 1);
            let l = line(tap, e);
            let st = match t.strength_at.get(&tap) {
                Some(v) => *v,
                None => return fail(grid, routes, "tap not on branch"),
            };
            let (frc, spc): (HashSet<Pos3>, i32) = if count_only() {
                // k repeaters (delay 1 each) at the END of the stub, plain wire before
                let k = (1 + tmax.saturating_sub(tap_lat.get(&tap).copied().unwrap_or(tmax))) as usize;
                let k = k.min(stub_m as usize);
                let interior = &l[1..l.len() - 1];
                (interior[interior.len() - k..].iter().copied().collect(), 14)
            } else {
                (l[1..l.len() - 1].iter().copied().collect(), 12)
            };
            if !commit_line(grid, net, l, st, &HashSet::new(), &frc, spc, &mut t, routes) {
                return fail(grid, routes, "stub");
            }
            stub_end.insert(*p, e);
        }
    }

    // ---- drops ----
    let mut order: Vec<(Pos3, i32)> = ne.sinks.clone();
    order.sort_by_key(|(p, _)| (p.z, p.x));
    let mut failed: Vec<(Pos3, i32)> = Vec::new();
    let mut seeds = t.seeds.clone();
    let mut cl_seeds: Vec<Vec<Pos3>> = vec![Vec::new(); clusters.len()];
    for c in &t.seeds {
        for (i, cl) in clusters.iter().enumerate() {
            if c.z == cl.0 && c.y == ys && c.x != x_t {
                cl_seeds[i].push(*c);
            }
        }
    }
    for &(sink, smin) in &order {
        let own_vec: Vec<Pos3>;
        let own_seeds: &Vec<Pos3> = if stub_m > 0 {
            own_vec = vec![stub_end[&sink]];
            &own_vec
        } else {
            &cl_seeds[z_cluster[&sink.z]]
        };
        match route_net_astar(
            grid,
            astar,
            net,
            own_seeds,
            &t.strength_at,
            &t.rep_dirs,
            sink,
            smin,
            config,
            None,
            bounded_fallback,
        ) {
            Some((mut routed, _)) => {
                let mut scratch: Vec<Pos3> = Vec::new();
                commit_branch(
                    grid,
                    &mut routed,
                    smin,
                    ne.source_strength,
                    &mut t.strength_at,
                    &mut scratch,
                    &mut t.rep_dirs,
                );
                rep.drop_cells += routed.cells.len();
                rep.drop_reps += routed.repeaters.len();
                routes.entry(net).or_default().push(routed);
            }
            None => {
                failed.push((sink, smin))
            }
        }
    }
    if !failed.is_empty() {
        log::info!(
            "spine: net {}: {} of {} drops failed from skeleton seeds; retrying with full tree",
            net,
            failed.len(),
            order.len()
        );
        // second chance: any non-pin, non-repeater tree cell is a seed
        for p in routes[&net].iter() {
            for c in &p.cells {
                if c.y != ys
                    && !t.rep_dirs.contains_key(c)
                    && grid.index(*c).map(|i| !grid.cell_input_pin(i)).unwrap_or(false)
                {
                    seeds.push(*c);
                }
            }
        }
        let mut still = 0usize;
        for &(sink, smin) in &failed {
            match route_net_astar(
                grid,
                astar,
                net,
                &seeds,
                &t.strength_at,
                &t.rep_dirs,
                sink,
                smin,
                config,
                None,
                bounded_fallback,
            ) {
                Some((mut routed, _)) => {
                    let mut scratch: Vec<Pos3> = Vec::new();
                    commit_branch(
                        grid,
                        &mut routed,
                        smin,
                        ne.source_strength,
                        &mut t.strength_at,
                        &mut scratch,
                        &mut t.rep_dirs,
                    );
                    rep.drop_cells += routed.cells.len();
                    rep.drop_reps += routed.repeaters.len();
                    routes.entry(net).or_default().push(routed);
                }
                None => still += 1,
            }
        }
        if still > 0 {
            // a handful of stragglers must not throw away a 1600-sink spine:
            // keep it and let the net count as failed
            if still > 2.max(order.len() / 100) {
                return fail(grid, routes, &format!("{} sinks unroutable", still));
            }
            log::warn!("spine: net {}: {} of {} sinks unrouted (spine kept, net counts as failed)", net, still, order.len());
            rep.unrouted = still;
        }
    }
    rep.sinks = order.len();

    // ---- optional skew balancing (AGNI_SPINE_BALANCE=1) ----
    if std::env::var("AGNI_SPINE_BALANCE").map(|v| v == "1").unwrap_or(false) {
        let sink_set: HashSet<Pos3> = ne.sinks.iter().map(|(p, _)| *p).collect();
        let before = balance(routes.get_mut(&net).unwrap(), src, &sink_set);
        log::info!(
            "spine: net {} balance: arrival ticks min/max {}..{} (skew {}) -> {}..{} (skew {})",
            net, before.0, before.1, before.1 - before.0, before.2, before.3, before.3 - before.2
        );
    }

    // ---- invariants (same checker as every other net) ----
    let paths = &routes[&net];
    for p in paths {
        rep.violations.extend(check_path_invariants(grid, net, p));
    }
    rep.violations.extend(net_repeater_loops(net, paths));
    // cross-branch repeater rule, linear-time
    let mut rep_at: HashMap<Pos3, (i32, i32)> = HashMap::new();
    for p in paths {
        for r in &p.repeaters {
            let d = match r.facing {
                crate::celllib::Direction::West => (1, 0),
                crate::celllib::Direction::East => (-1, 0),
                crate::celllib::Direction::North => (0, 1),
                _ => (0, -1),
            };
            rep_at.insert(r.pos, d);
        }
    }
    for (pi, p) in paths.iter().enumerate() {
        for (i, c) in p.cells.iter().enumerate() {
            let Some(cd) = rep_at.get(c) else { continue };
            if p.repeaters.iter().any(|r| r.pos == *c) {
                continue; // owning path
            }
            let along = |a: Pos3, b: Pos3| b.y == a.y && (b.x - a.x, b.z - a.z) == *cd;
            let interior = i > 0 && i + 1 < p.cells.len();
            if !(interior && along(p.cells[i - 1], *c) && along(*c, p.cells[i + 1])) {
                rep.violations.push(format!(
                    "net {net}: repeater {:?} crossed non-collinearly by path {pi} [repeater-crossing]",
                    c
                ));
            }
        }
    }

    // ---- electrical arrival + skew (1 repeater = 1 redstone tick = 2 game ticks) ----
    let mut lat: HashMap<Pos3, u32> = HashMap::new();
    let mut st: HashMap<Pos3, i32> = HashMap::new();
    lat.insert(src, 0);
    st.insert(src, ne.source_strength);
    let mut sink_lat: Vec<u32> = Vec::new();
    let mut elec_fail = 0usize;
    let sink_set: HashSet<Pos3> = ne.sinks.iter().map(|(p, _)| *p).collect();
    for p in paths {
        let repp: HashMap<Pos3, u8> = p.repeaters.iter().map(|r| (r.pos, r.delay)).collect();
        let mut l = lat.get(&p.cells[0]).copied().unwrap_or(0);
        let mut s = st.get(&p.cells[0]).copied().unwrap_or(0);
        for (i, c) in p.cells.iter().enumerate().skip(1) {
            // a diode needs its input wire alive
            if repp.contains_key(c) && s < 1 {
                elec_fail += 1;
            }
            s -= 1;
            if let Some(d) = repp.get(c) {
                s = MAX_SIGNAL_STRENGTH;
                l += *d as u32;
            }
            if !lat.contains_key(c) {
                lat.insert(*c, l);
                st.insert(*c, s);
            }
            if i + 1 == p.cells.len() && sink_set.contains(c) {
                sink_lat.push(l);
                if s < p.sink_min {
                    elec_fail += 1;
                }
            }
        }
    }
    sink_lat.sort_unstable();
    rep.skew_min = *sink_lat.first().unwrap_or(&0);
    rep.skew_max = *sink_lat.last().unwrap_or(&0);
    let med = sink_lat.get(sink_lat.len() / 2).copied().unwrap_or(0);
    log::info!(
        "spine: net {} DONE in {:.1}s: {} sinks, skeleton {} cells/{} reps, drops {} cells/{} reps; \
         clock arrival (redstone ticks, 1 repeater = 1) min {} med {} max {} (skew {}), \
         electrical failures {}, invariant violations {}",
        net,
        t0.elapsed().as_secs_f64(),
        rep.sinks,
        rep.skeleton_cells,
        rep.skeleton_reps,
        rep.drop_cells,
        rep.drop_reps,
        rep.skew_min,
        med,
        rep.skew_max,
        rep.skew_max - rep.skew_min,
        elec_fail,
        rep.violations.len()
    );
    for v in rep.violations.iter().take(10) {
        log::warn!("spine violation: {}", v);
    }
    grid.freeze(net);
    Some(rep)
}

/// Equalize clock arrival across sinks by raising repeater delay settings
/// (1..=4 redstone ticks each) top-down: every repeater is padded by the
/// smallest remaining slack in its subtree, capped at +3. Returns
/// (min_before, max_before, min_after, max_after) sink arrival ticks.
fn balance(
    paths: &mut Vec<RoutedPath>,
    src: Pos3,
    sinks: &HashSet<Pos3>,
) -> (u32, u32, u32, u32) {
    // tree: parent links in commit order (first path to reach a cell owns it)
    let mut order: Vec<Pos3> = vec![src];
    let mut parent: HashMap<Pos3, Pos3> = HashMap::new();
    let mut known: HashSet<Pos3> = HashSet::new();
    known.insert(src);
    for p in paths.iter() {
        for w in p.cells.windows(2) {
            if known.insert(w[1]) {
                parent.insert(w[1], w[0]);
                order.push(w[1]);
            }
        }
    }
    let mut delay: HashMap<Pos3, u32> = HashMap::new();
    for p in paths.iter() {
        for r in &p.repeaters {
            delay.insert(r.pos, r.delay as u32);
        }
    }
    let lat_of = |delay: &HashMap<Pos3, u32>| {
        let mut lat: HashMap<Pos3, u32> = HashMap::new();
        lat.insert(src, 0);
        for c in order.iter().skip(1) {
            let l = lat[&parent[c]] + delay.get(c).copied().unwrap_or(0);
            lat.insert(*c, l);
        }
        lat
    };
    let minmax = |lat: &HashMap<Pos3, u32>| {
        let v: Vec<u32> = sinks.iter().filter_map(|s| lat.get(s).copied()).collect();
        (*v.iter().min().unwrap_or(&0), *v.iter().max().unwrap_or(&0))
    };
    let lat0 = lat_of(&delay);
    let (mn0, mx0) = minmax(&lat0);
    // subtree minimum slack (reverse order: children before parents)
    let mut sub: HashMap<Pos3, u32> = HashMap::new();
    for c in order.iter().rev() {
        let mut m = sub.get(c).copied().unwrap_or(u32::MAX);
        if sinks.contains(c) {
            m = m.min(mx0 - lat0[c]);
        }
        sub.insert(*c, m);
        if let Some(pp) = parent.get(c) {
            let e = sub.entry(*pp).or_insert(u32::MAX);
            *e = (*e).min(m);
        }
    }
    let mut cum: HashMap<Pos3, u32> = HashMap::new();
    cum.insert(src, 0);
    let mut pad: HashMap<Pos3, u32> = HashMap::new();
    for c in order.iter().skip(1) {
        let cp = cum[&parent[c]];
        let mut cc = cp;
        if delay.contains_key(c) {
            let m = sub[c];
            if m != u32::MAX {
                let eff = m.saturating_sub(cp);
                let pd = if std::env::var("AGNI_SPINE_NOPAD").is_ok() || count_only() { 0 } else { eff.min(3) };
                if pd > 0 {
                    pad.insert(*c, pd);
                    cc += pd;
                }
            }
        }
        cum.insert(*c, cc);
    }
    for p in paths.iter_mut() {
        for r in p.repeaters.iter_mut() {
            if let Some(pd) = pad.get(&r.pos) {
                r.delay = (r.delay as u32 + pd).min(4) as u8;
            }
        }
    }
    for (c, d) in delay.iter_mut() {
        *d += pad.get(c).copied().unwrap_or(0);
    }
    let (mn1, mx1) = minmax(&lat_of(&delay));
    (mn0, mx0, mn1, mx1)
}

/// Latency (in repeater delays) at the requested cells of the current tree.
fn tap_latencies(paths: &[RoutedPath], src: Pos3, taps: &HashSet<Pos3>) -> HashMap<Pos3, u32> {
    let mut lat: HashMap<Pos3, u32> = HashMap::new();
    lat.insert(src, 0);
    let rep: HashMap<Pos3, u32> = paths
        .iter()
        .flat_map(|p| p.repeaters.iter().map(|r| (r.pos, r.delay as u32)))
        .collect();
    for p in paths {
        for w in p.cells.windows(2) {
            if !lat.contains_key(&w[1]) {
                let l = lat[&w[0]] + rep.get(&w[1]).copied().unwrap_or(0);
                lat.insert(w[1], l);
            }
        }
    }
    lat.retain(|c, _| taps.contains(c));
    lat
}
