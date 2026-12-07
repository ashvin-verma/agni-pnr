//! Low-skew clock and reset distribution (`route.clock_tree: htree`, docs/clock_tree.md).
//!
//! The clock used to be routed like any other net: a 1,300-1,800-sink tree grown
//! nearest-sink-first from the port, whose arrival times span 3..256 rt over a
//! 1,500-block die. In redstone the only delay on a wire is its repeaters (one
//! per <= 15 blocks of dust, 1-4 rt each), so arrival = repeater count along the
//! path. A tree whose root-to-leaf paths carry the same repeater count has zero
//! skew by construction, with no delay model to trust.
//!
//! Construction (all before the hard pass; the net is then frozen):
//!  * a pruned H-tree over the sink bounding box on its own layer `y` above the
//!    routing stack (support at y-1, headroom at y+1; the generic router never
//!    goes above the stack, see `block_above`). Regions are split at the middle
//!    along alternating axes (the longer one first) until a tile is at most
//!    `route.tree.tile` on both sides; empty halves are pruned. Every split adds
//!    one straight half-segment from the region centre to each child centre;
//!    consecutive levels are perpendicular, so the tree is planar and its
//!    junctions are T's;
//!  * repeaters: the same count on every half-segment of a depth, the first one
//!    on the cell after the junction (a fresh 15 whatever the junction carries),
//!    the rest spread evenly with gaps <= 13 so every segment ends with >= 2.
//!    Lengths at a depth differ by at most one block, so every root-to-leaf path
//!    has exactly the same repeaters;
//!  * the feeder enters the root perpendicular to the first split, along the
//!    first split line (no other segment comes near it), from a straight run
//!    outside the bounding box; the source reaches that run through ordinary A*;
//!  * drops: each sink is joined by ordinary A* (same electrical and physical
//!    rules as every net) from the cells of its own leaf segment after that
//!    segment's last repeater, which all carry the leaf arrival;
//!  * balance: a drop that needed fewer repeater delays than the slowest drop
//!    gets its own repeaters' delays raised (1..4 rt) until it matches; drops
//!    with no repeater cannot be slowed, so the residual skew is reported.
//!
//! Sources: H-tree clock distribution (Bakoglu, "Circuits, Interconnections and
//! Packaging for VLSI", 1990, ch. 8); method of means and medians (Jackson,
//! Srinivasan, Kuh, DAC 1990); DME / bounded-skew trees (Chao, Hsu, Ho, Boese,
//! Kahng, TCAS-II 1992; Cong, Kahng, Koh, Tsao, TODAES 1998); OpenROAD
//! TritonCTS 2.0 (H-tree / GH-tree topology, buffers at characterised segment
//! lengths, sink clustering at the leaves, then latency balancing; Han, Kahng,
//! Li, "Optimal Generalized H-Tree Topology and Buffering for High-Performance
//! and Low-Power Clock Distribution", IEEE TCAD 2020; src/cts/README.md).
use super::*;
use std::collections::BTreeMap;

pub(super) fn enabled() -> bool {
    crate::config::get().route.clock_tree != crate::config::ClockTree::Off
}

/// Grid layers one tree takes above the routing stack: support, line, headroom.
pub(super) const LAYERS_PER_TREE: i32 = 3;

/// Repeater gap on tree lines: a repeater every <= 13 cells keeps >= 2 at the
/// end of every line (15 at the repeater, -1 per cell). 14 (>= 1) cost 7% of
/// the drops on SERV: they start from weaker leaf cells.
/// `route.tree.gap` (default 13); at most 14 (a line end must keep >= 1).
fn gap() -> i32 {
    crate::config::get().route.tree.gap.clamp(4, 14)
}

/// A net built as a tree, and the layer its lines run on.
#[derive(Clone, Copy, Debug)]
pub(super) struct TreeNet {
    pub net: NetId,
    pub y: i32,
    pub kind: &'static str,
}

#[derive(Default, Debug)]
pub(super) struct CtReport {
    pub sinks: usize,
    pub leaves: usize,
    pub depth: usize,
    pub skel_cells: usize,
    pub skel_reps: usize,
    pub drop_cells: usize,
    pub drop_reps: usize,
    pub unrouted: usize,
    pub arr_before: (u32, u32),
    pub arr_after: (u32, u32),
    pub padded: usize,
}

/// One straight half-segment of the H-tree: from a junction (already on the
/// tree) to a child centre.
#[derive(Debug, Clone)]
pub(super) struct HalfSeg {
    pub from: Pos3,
    pub to: Pos3,
    pub depth: usize,
    /// leaf id when `to` is a leaf centre
    pub leaf: Option<usize>,
}

#[derive(Debug)]
pub(super) struct Plan {
    pub root: Pos3,
    /// the first split is along x (root segments run east-west)
    pub x_first: bool,
    /// parents before children
    pub segs: Vec<HalfSeg>,
    /// per sink (input order): its leaf
    pub sink_leaf: Vec<usize>,
    pub n_leaves: usize,
    pub depth: usize,
    /// sink bounding box (x0, x1, z0, z1)
    pub bbox: (i32, i32, i32, i32),
}

/// The H-tree geometry for `sinks` (only x/z are used) on layer `y`.
pub(super) fn plan(sinks: &[Pos3], y: i32, tile: i32) -> Plan {
    let x0 = sinks.iter().map(|p| p.x).min().unwrap_or(0);
    let x1 = sinks.iter().map(|p| p.x).max().unwrap_or(0);
    let z0 = sinks.iter().map(|p| p.z).min().unwrap_or(0);
    let z1 = sinks.iter().map(|p| p.z).max().unwrap_or(0);
    plan_axis(sinks, y, tile, x1 - x0 >= z1 - z0)
}

/// `plan` with the first split's axis given (longer axis first is the
/// default; the feeder decides between the two in `htree_skel`).
pub(super) fn plan_axis(sinks: &[Pos3], y: i32, tile: i32, x_first: bool) -> Plan {
    let tile = tile.max(16);
    let x0 = sinks.iter().map(|p| p.x).min().unwrap_or(0);
    let x1 = sinks.iter().map(|p| p.x).max().unwrap_or(0);
    let z0 = sinks.iter().map(|p| p.z).min().unwrap_or(0);
    let z1 = sinks.iter().map(|p| p.z).max().unwrap_or(0);
    // leaf depth: the same for every region (sizes at a depth differ by <= 1)
    let (mut w, mut h, mut d, mut ax) = (x1 - x0 + 1, z1 - z0 + 1, 0usize, x_first);
    while d == 0 || w > tile || h > tile {
        if ax {
            w = (w + 1) / 2;
        } else {
            h = (h + 1) / 2;
        }
        d += 1;
        ax = !ax;
    }
    let root = Pos3::new((x0 + x1) / 2, y, (z0 + z1) / 2);
    let mut p = Plan {
        root,
        x_first,
        depth: d,
        sink_leaf: vec![usize::MAX; sinks.len()],
        bbox: (x0, x1, z0, z1),
        segs: Vec::new(),
        n_leaves: 0,
    };
    let idx: Vec<usize> = (0..sinks.len()).collect();
    rec(&mut p, sinks, (x0, x1, z0, z1), 0, x_first, &idx, root);
    p
}

fn rec(p: &mut Plan, sinks: &[Pos3], r: (i32, i32, i32, i32), d: usize, ax: bool, idx: &[usize], c: Pos3) -> Option<usize> {
    if d == p.depth {
        let id = p.n_leaves;
        p.n_leaves += 1;
        for &i in idx {
            p.sink_leaf[i] = id;
        }
        return Some(id);
    }
    let (x0, x1, z0, z1) = r;
    let halves: [(i32, i32, i32, i32); 2] = if ax {
        let m = (x0 + x1) / 2;
        [(x0, m, z0, z1), (m + 1, x1, z0, z1)]
    } else {
        let m = (z0 + z1) / 2;
        [(x0, x1, z0, m), (x0, x1, m + 1, z1)]
    };
    for (k, hr) in halves.iter().enumerate() {
        if hr.0 > hr.1 || hr.2 > hr.3 {
            continue;
        }
        let sub: Vec<usize> = idx
            .iter()
            .copied()
            .filter(|&i| {
                let s = sinks[i];
                if ax {
                    if k == 0 { s.x <= hr.1 } else { s.x >= hr.0 }
                } else if k == 0 {
                    s.z <= hr.3
                } else {
                    s.z >= hr.2
                }
            })
            .collect();
        if sub.is_empty() {
            continue;
        }
        let cc = if ax {
            Pos3::new((hr.0 + hr.1) / 2, c.y, c.z)
        } else {
            Pos3::new(c.x, c.y, (hr.2 + hr.3) / 2)
        };
        let si = p.segs.len();
        p.segs.push(HalfSeg { from: c, to: cc, depth: d, leaf: None });
        let leaf = rec(p, sinks, *hr, d + 1, !ax, &sub, cc);
        if d + 1 == p.depth {
            p.segs[si].leaf = leaf;
        }
    }
    None
}

/// Repeater indices on a straight line of `n` + 1 cells (index 0 = the
/// junction it starts on, n = its end): `c` of them, the first at 1, gaps
/// spread evenly. `c` must keep every gap and the tail <= GAP.
pub(super) fn rep_positions(n: i32, c: i32) -> Vec<i32> {
    if n < 2 || c < 1 {
        return Vec::new();
    }
    (0..c).map(|k| 1 + (k * (n - 1)) / c).collect()
}

/// Repeaters a line of `n` + 1 cells needs (first one right after the junction).
pub(super) fn rep_count(n: i32) -> i32 {
    ((n - 1 + gap() - 1) / gap()).max(1)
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

struct Tree {
    strength_at: HashMap<Pos3, i32>,
    rep_dirs: TreeReps,
}

/// Mark and register one straight line whose cell 0 is on the tree, with
/// repeaters (delay 1) at the given indices. False if a cell is taken.
fn commit_line(
    grid: &mut OccupancyGrid,
    net: NetId,
    cells: Vec<Pos3>,
    reps_at: &[i32],
    t: &mut Tree,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
) -> Result<(), String> {
    if cells.len() < 2 {
        return Ok(());
    }
    for c in cells.iter().skip(1) {
        if t.strength_at.contains_key(c) {
            return Err(format!("line cell {:?} already on the tree", c));
        }
        match grid.passability(c, net, 0, false, None) {
            Some(0) => {}
            _ => return Err(format!("line cell {:?} not free", c)),
        }
    }
    let s0 = t.strength_at.get(&cells[0]).copied().unwrap_or(1);
    let mut reps: Vec<RepeaterPlacement> = Vec::new();
    for &i in reps_at {
        let i = i as usize;
        let d = (cells[i].x - cells[i - 1].x, cells[i].z - cells[i - 1].z);
        reps.push(RepeaterPlacement { pos: cells[i], facing: facing_for(d), delay: 1 });
        t.rep_dirs.dirs.insert(cells[i], d);
    }
    for c in &cells {
        grid.mark(*c, net);
    }
    let rep_cells: Vec<Pos3> = reps.iter().map(|r| r.pos).collect();
    t.rep_dirs.assign_stages(&cells, &rep_cells);
    let mut s = s0;
    for (i, c) in cells.iter().enumerate().skip(1) {
        s -= 1;
        if rep_cells.contains(c) {
            s = MAX_SIGNAL_STRENGTH;
        }
        if s < 1 {
            return Err(format!("signal starved at {:?} (index {})", c, i));
        }
        t.strength_at.insert(*c, s);
    }
    routes.entry(net).or_default().push(RoutedPath {
        cells,
        claims: Vec::new(),
        start_strength: s0,
        sink_min: 1,
        repeaters: reps,
    });
    Ok(())
}

/// Repeater delay from the source to every cell of the net's paths.
fn arrivals(paths: &[RoutedPath], src: Pos3) -> HashMap<Pos3, u32> {
    let mut lat: HashMap<Pos3, u32> = HashMap::new();
    lat.insert(src, 0);
    let rep: HashMap<Pos3, u32> =
        paths.iter().flat_map(|p| p.repeaters.iter().map(|r| (r.pos, r.delay as u32))).collect();
    for _ in 0..=paths.len() {
        let mut changed = false;
        for p in paths {
            let Some(&l0) = lat.get(&p.cells[0]) else { continue };
            let mut l = l0;
            for c in p.cells.iter().skip(1) {
                l += rep.get(c).copied().unwrap_or(0);
                let e = lat.entry(*c).or_insert(0);
                if *e < l {
                    *e = l;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    lat
}

/// A tree's planned lines and, per sink, the tree cells its drop may start from.
struct Skel {
    /// straight lines (cells, repeater indices), each starting on the tree
    lines: Vec<(Vec<Pos3>, Vec<i32>)>,
    /// where the source's A* feed joins the lines
    e: Pos3,
    sink_seeds: Vec<Vec<Pos3>>,
    /// equalise drop arrivals afterwards (H-tree only)
    balance: bool,
    desc: String,
    leaves: usize,
    depth: usize,
}

/// H-tree skeleton (see the module doc).
fn htree_skel(sinks: &[Pos3], src: Pos3, y: i32, tile: i32, b: GridBounds) -> Result<Skel, String> {
    // F: just outside the bounding box on the first split line, on the
    // source's side; E: the end of a straight run from F towards the source
    let feed = |pl: &Plan| -> (Pos3, Pos3) {
        let (bx0, bx1, bz0, bz1) = pl.bbox;
        let root = pl.root;
        if pl.x_first {
            let zf = if src.z <= root.z { bz0 - 2 } else { bz1 + 2 };
            let zf = zf.clamp(b.z0 + 2, b.max_z() - 2);
            let ex = src.x.clamp(b.x0 + 2, b.max_x() - 2);
            (Pos3::new(root.x, y, zf), Pos3::new(ex, y, zf))
        } else {
            let xf = if src.x <= root.x { bx0 - 2 } else { bx1 + 2 };
            let xf = xf.clamp(b.x0 + 2, b.max_x() - 2);
            let ez = src.z.clamp(b.z0 + 2, b.max_z() - 2);
            (Pos3::new(xf, y, root.z), Pos3::new(xf, y, ez))
        }
    };
    // first split axis: the one with the shorter source -> leaf path (feeder
    // + the longest segment per depth). Longer axis first gives the shorter
    // tree, but on a near-square die a pad on the north edge reaches the root
    // in half the die height only if the root segments run east-west.
    let insertion = |pl: &Plan| -> u32 {
        let (f, e) = feed(pl);
        let mut per_depth: Vec<u32> = vec![0; pl.depth + 1];
        for sg in &pl.segs {
            per_depth[sg.depth] = per_depth[sg.depth].max(manhattan(&sg.from, &sg.to));
        }
        manhattan(&src, &e) + manhattan(&e, &f) + manhattan(&f, &pl.root) + per_depth.iter().sum::<u32>()
    };
    let pl = {
        let a = plan(sinks, y, tile);
        let bp = plan_axis(sinks, y, tile, !a.x_first);
        let (ia, ib) = (insertion(&a), insertion(&bp));
        if ib < ia {
            println!("ctree: H-tree first split {} (source -> leaf {} blocks, {} the other way)", if bp.x_first { "x" } else { "z" }, ib, ia);
            bp
        } else {
            a
        }
    };
    let root = pl.root;
    let (f, e) = feed(&pl);
    let mut lines: Vec<(Vec<Pos3>, Vec<i32>)> = Vec::new();
    for (a, z) in [(e, f), (f, root)] {
        if a != z {
            let cells = line(a, z);
            let n = cells.len() as i32 - 1;
            lines.push((cells, rep_positions(n, rep_count(n))));
        }
    }
    // one repeater count per depth
    let mut cnt: Vec<i32> = vec![1; pl.depth + 1];
    for sg in &pl.segs {
        let n = manhattan(&sg.from, &sg.to) as i32;
        cnt[sg.depth] = cnt[sg.depth].max(rep_count(n));
    }
    let mut leaf_seeds: Vec<Vec<Pos3>> = vec![Vec::new(); pl.n_leaves];
    for sg in &pl.segs {
        let cells = line(sg.from, sg.to);
        let n = cells.len() as i32 - 1;
        if n < 2 {
            return Err(format!("degenerate segment {:?}->{:?}", sg.from, sg.to));
        }
        let reps = rep_positions(n, cnt[sg.depth]);
        if let Some(l) = sg.leaf {
            let last = *reps.last().unwrap_or(&0) as usize;
            leaf_seeds[l] = cells[last + 1..].to_vec();
        }
        lines.push((cells, reps));
    }
    let sink_seeds = pl.sink_leaf.iter().map(|&l| leaf_seeds[l].clone()).collect();
    Ok(Skel {
        lines,
        e,
        sink_seeds,
        balance: true,
        desc: format!("H-tree root {:?}, feeder {:?}->{:?}", root, e, f),
        leaves: pl.n_leaves,
        depth: pl.depth,
    })
}

/// Repeater indices on a line of cells whose cell 0 carries `s0` (unknown: 1),
/// greedy: a repeater where the signal would fall to `floor`, never on a
/// `junction` cell (one before it instead), the first one at index 1 when the
/// start is unknown.
fn greedy_reps(cells: &[Pos3], s0: Option<i32>, floor: i32, junction: &HashSet<Pos3>) -> Vec<i32> {
    let mut reps = Vec::new();
    let mut s = s0.unwrap_or(1);
    let n = cells.len();
    for i in 1..n {
        s -= 1;
        let last = i + 1 == n;
        let next_j = i + 1 < n && junction.contains(&cells[i + 1]);
        let need = s <= floor || (next_j && s <= floor + 1) || (i == 1 && s0.is_none());
        if need && !last && !junction.contains(&cells[i]) {
            reps.push(i as i32);
            s = MAX_SIGNAL_STRENGTH;
        }
    }
    reps
}

/// Fishbone (spine and ribs) skeleton: a trunk perpendicular to the die edge
/// the source sits on, at the source's coordinate, and ribs across it every
/// `rib` blocks. Every source-to-sink path is monotone (trunk, then rib), so
/// a sink's arrival is its Manhattan distance from the source / ~14 plus a
/// constant: no zero skew, but a smooth gradient with local skew bounded by
/// distance / 14 between any two sinks — no faster than a data wire between
/// them — and no insertion delay near the source.
fn fishbone_skel(sinks: &[Pos3], src: Pos3, y: i32, rib: i32, b: GridBounds) -> Result<Skel, String> {
    let rib = rib.max(8);
    let bx0 = sinks.iter().map(|p| p.x).min().unwrap_or(0);
    let bx1 = sinks.iter().map(|p| p.x).max().unwrap_or(0);
    let bz0 = sinks.iter().map(|p| p.z).min().unwrap_or(0);
    let bz1 = sinks.iter().map(|p| p.z).max().unwrap_or(0);
    // the source's side: the largest overhang beyond the sink box
    let over = [(bz0 - src.z, 0), (src.z - bz1, 1), (bx0 - src.x, 2), (src.x - bx1, 3)];
    let side = over.iter().max_by_key(|o| o.0).unwrap().1;
    // local frame: u along the trunk, v across it
    let trunk_z = side <= 1;
    let uv = |p: Pos3| if trunk_z { (p.z, p.x) } else { (p.x, p.z) };
    let at = |u: i32, v: i32| if trunk_z { Pos3::new(v, y, u) } else { Pos3::new(u, y, v) };
    let (su, sv) = uv(src);
    let (bu0, bu1, bv0, bv1) = if trunk_z { (bz0, bz1, bx0, bx1) } else { (bx0, bx1, bz0, bz1) };
    let (gu0, gu1, gv0, gv1) = if trunk_z {
        (b.z0 + 2, b.max_z() - 2, b.x0 + 2, b.max_x() - 2)
    } else {
        (b.x0 + 2, b.max_x() - 2, b.z0 + 2, b.max_z() - 2)
    };
    let vt = sv.clamp(bv0, bv1).clamp(gv0, gv1);
    let uj = su.clamp(bu0 - 2, bu1 + 2).clamp(gu0, gu1);
    // ribs: u = bu0 + rib/2 + k*rib; each sink on the nearest
    // ribs at bu0 + rib/2 + k rib, all inside the box (sinks past the last one
    // take it: a drop of < rib blocks)
    let nrib = ((bu1 - bu0 - rib / 2) / rib + 1).max(1);
    let rib_u = |k: i32| (bu0 + rib / 2 + k * rib).min(bu1);
    let mut lo: Vec<Option<i32>> = vec![None; nrib as usize];
    let mut hi: Vec<Option<i32>> = vec![None; nrib as usize];
    let mut sink_rib: Vec<usize> = Vec::with_capacity(sinks.len());
    for p in sinks {
        let (u, v) = uv(*p);
        let k = ((u - bu0 - rib / 2 + rib / 2).div_euclid(rib)).clamp(0, nrib - 1) as usize;
        sink_rib.push(k);
        if v < vt {
            lo[k] = Some(lo[k].map_or(v, |x| x.min(v)));
        } else {
            hi[k] = Some(hi[k].map_or(v, |x| x.max(v)));
        }
    }
    let used: Vec<i32> = (0..nrib).filter(|&k| lo[k as usize].is_some() || hi[k as usize].is_some()).collect();
    let junctions: HashSet<Pos3> = used.iter().map(|&k| at(rib_u(k), vt)).chain(std::iter::once(at(uj, vt))).collect();
    let e = at(uj, vt);
    let mut lines: Vec<(Vec<Pos3>, Vec<i32>)> = Vec::new();
    // trunk: from E towards both ends (a repeater right after E: its strength is unknown)
    let umin = used.iter().map(|&k| rib_u(k)).min().unwrap_or(uj).min(uj);
    let umax = used.iter().map(|&k| rib_u(k)).max().unwrap_or(uj).max(uj);
    let mut strength: HashMap<Pos3, i32> = HashMap::new();
    for end in [umin, umax] {
        if end == uj {
            continue;
        }
        let cells = line(e, at(end, vt));
        let reps = greedy_reps(&cells, None, 2, &junctions);
        let mut s = 1;
        for (i, c) in cells.iter().enumerate().skip(1) {
            s -= 1;
            if reps.contains(&(i as i32)) {
                s = MAX_SIGNAL_STRENGTH;
            }
            strength.insert(*c, s);
        }
        lines.push((cells, reps));
    }
    strength.insert(e, 1);
    // ribs, each side of the trunk; at least 3 cells so a drop has room
    for &k in &used {
        let u = rib_u(k);
        let j = at(u, vt);
        let sj = strength.get(&j).copied().unwrap_or(1);
        for (end, dir) in [(lo[k as usize], -1), (hi[k as usize], 1)] {
            let Some(end) = end else { continue };
            let end = if dir < 0 { end.min(vt - 3) } else { end.max(vt + 3) }.clamp(gv0, gv1);
            if end == vt {
                continue;
            }
            let cells = line(j, at(u, end));
            let reps = greedy_reps(&cells, Some(sj), 2, &HashSet::new());
            lines.push((cells, reps));
        }
    }
    // seeds: rib (or trunk junction) cells within 16 of the sink across the trunk
    let mut by_rib: HashMap<i32, Vec<Pos3>> = HashMap::new();
    for (cells, reps) in &lines {
        for (i, c) in cells.iter().enumerate() {
            if reps.contains(&(i as i32)) {
                continue;
            }
            let (u, _) = uv(*c);
            by_rib.entry(u).or_default().push(*c);
        }
    }
    let mut sink_seeds = Vec::with_capacity(sinks.len());
    for (i, p) in sinks.iter().enumerate() {
        let u = rib_u(sink_rib[i] as i32);
        let (_, v) = uv(*p);
        let mut sd: Vec<Pos3> = by_rib
            .get(&u)
            .map(|cs| cs.iter().copied().filter(|c| (uv(*c).1 - v).abs() <= 16).collect())
            .unwrap_or_default();
        if sd.is_empty() {
            sd.push(at(u, vt));
        }
        sink_seeds.push(sd);
    }
    Ok(Skel {
        lines,
        e,
        sink_seeds,
        balance: false,
        desc: format!(
            "fishbone trunk along {} at {} from {:?}, {} ribs every {}",
            if trunk_z { "z" } else { "x" },
            vt,
            e,
            used.len(),
            rib
        ),
        leaves: used.len(),
        depth: 0,
    })
}

/// Build `ne` as a tree on layer `y` (H-tree or fishbone, `route.clock_tree`).
/// On success the paths are in `routes`, the cells marked and the net frozen;
/// the report's `unrouted` counts drops that failed (sink repair then tries
/// them). On a skeleton failure the net is ripped and None is returned (the
/// caller routes it normally).
pub(super) fn build(
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    ne: &NetEndpoints,
    tn: &TreeNet,
    config: &RouterConfig,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    bounded_fallback: bool,
) -> Option<CtReport> {
    let t0 = std::time::Instant::now();
    let net = ne.net_id;
    let y = tn.y;
    let gc = crate::config::get();
    let cfg = &gc.route.tree;
    let b = grid.bounds;
    if ne.sinks.is_empty() || y + 1 > b.max_y() {
        return None;
    }
    let sinks: Vec<Pos3> = ne.sinks.iter().map(|s| s.0).collect();
    let src = ne.source;
    let fail = |grid: &mut OccupancyGrid, routes: &mut HashMap<NetId, Vec<RoutedPath>>, why: &str| {
        println!("WARNING ctree: {} net {} falls back to ordinary routing: {}", tn.kind, net, why);
        rip_net(grid, routes, net);
        None
    };
    let sk = match gc.route.clock_tree {
        crate::config::ClockTree::Fishbone => fishbone_skel(&sinks, src, y, cfg.rib, b),
        _ => htree_skel(&sinks, src, y, cfg.tile, b),
    };
    let sk = match sk {
        Ok(s) => s,
        Err(why) => return fail(grid, routes, &why),
    };
    let e = sk.e;
    let mut rep = CtReport { sinks: ne.sinks.len(), leaves: sk.leaves, depth: sk.depth, ..Default::default() };

    // ---- source -> E first (ordinary A*): the skeleton and its isolation
    // ring are closed meanwhile so the feed cannot wander into them ----
    let mut closed: Vec<usize> = Vec::new();
    for (cells, _) in &sk.lines {
        for c in cells {
            for (dx, dz) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
                for dy in -1..=1 {
                    let q = Pos3::new(c.x + dx, c.y + dy, c.z + dz);
                    if manhattan(&q, &e) <= 2 {
                        continue;
                    }
                    if let Some(i) = grid.index(q) {
                        if grid.occ(i) == 0 {
                            grid.set_occ(i, CELL_BLOCKER);
                            closed.push(i);
                        }
                    }
                }
            }
        }
    }
    let mut t = Tree { strength_at: HashMap::new(), rep_dirs: TreeReps::new() };
    t.strength_at.insert(src, ne.source_strength);
    let mut scratch: Vec<Pos3> = vec![src];
    let feed = route_net_astar(grid, astar, net, &[src], &t.strength_at, &t.rep_dirs, e, 1, config, None, bounded_fallback);
    for i in closed {
        grid.set_occ(i, 0);
    }
    match feed {
        Some((mut routed, _)) => {
            commit_branch(grid, &mut routed, 1, ne.source_strength, &mut t.strength_at, &mut scratch, &mut t.rep_dirs);
            rep.skel_cells += routed.cells.len();
            rep.skel_reps += routed.repeaters.len();
            routes.entry(net).or_default().push(routed);
        }
        None => return fail(grid, routes, "source -> tree feeder unroutable"),
    }
    for (cells, reps) in sk.lines {
        rep.skel_cells += cells.len() - 1;
        rep.skel_reps += reps.len();
        if let Err(why) = commit_line(grid, net, cells, &reps, &mut t, routes) {
            return fail(grid, routes, &why);
        }
    }
    println!(
        "ctree: {} net {} skeleton: {} sinks, {} ({} leaves/ribs, depth {}), {} cells, {} repeaters ({:.1}s)",
        tn.kind, net, rep.sinks, sk.desc, sk.leaves, sk.depth, rep.skel_cells, rep.skel_reps,
        t0.elapsed().as_secs_f64()
    );

    // ---- drops ----
    let mut order: Vec<usize> = (0..ne.sinks.len()).collect();
    order.sort_by_key(|&i| (sk.sink_seeds[i].first().copied().map(|c| (c.z, c.x)), ne.sinks[i].0.z, ne.sinks[i].0.x));
    let all_seeds: Vec<Pos3> = {
        let mut v: Vec<Pos3> = sk.sink_seeds.iter().flatten().copied().collect();
        v.sort_by_key(|c| (c.z, c.x));
        v.dedup();
        v
    };
    let mut drop_path: Vec<Option<usize>> = vec![None; ne.sinks.len()];
    let mut failed: Vec<usize> = Vec::new();
    let mut pass_fail: Vec<usize> = Vec::new();
    let mut rejected = 0usize;
    for pass in 0..3 {
        let todo: Vec<usize> = if pass == 0 { order.clone() } else { std::mem::take(&mut failed) };
        for i in todo {
            let (sink, smin) = ne.sinks[i];
            let seeds: Vec<Pos3> = if pass == 0 {
                sk.sink_seeds[i].clone()
            } else {
                // second chance: any drop seed within reach
                let reach = 2 * cfg.tile.max(16) as u32 + 12;
                all_seeds.iter().copied().filter(|c| manhattan(c, &sink) <= reach).collect()
            };
            // third pass: one search state per (cell, strength, direction)
            if pass == 2 {
                FULL_STATE.with(|c| c.set(true));
            }
            let r = route_net_astar(grid, astar, net, &seeds, &t.strength_at, &t.rep_dirs, sink, smin, config, None, bounded_fallback);
            FULL_STATE.with(|c| c.set(false));
            match r {
                Some((mut routed, _)) => {
                    let mut sc: Vec<Pos3> = Vec::new();
                    // the repeater plan is made here; a full-state path can
                    // admit none that obeys the rules (repeater off a
                    // straight-flat run): such a drop is taken back
                    let (s_bak, r_bak) = if pass == 2 { (Some(t.strength_at.clone()), Some(t.rep_dirs.clone())) } else { (None, None) };
                    commit_branch(grid, &mut routed, smin, ne.source_strength, &mut t.strength_at, &mut sc, &mut t.rep_dirs);
                    let bad = if pass == 2 { check_path_invariants(grid, net, &routed) } else { Vec::new() };
                    if !bad.is_empty() {
                        println!("ctree: full-state drop to {:?} rejected: {}", sink, bad[..bad.len().min(3)].join("; "));
                        grid.unmark_net(net, &[&routed.cells[1..], routed.claims.as_slice()]);
                        t.strength_at = s_bak.unwrap();
                        t.rep_dirs = r_bak.unwrap();
                        rejected += 1;
                        failed.push(i);
                        continue;
                    }
                    rep.drop_cells += routed.cells.len() - 1;
                    rep.drop_reps += routed.repeaters.len();
                    let v = routes.entry(net).or_default();
                    drop_path[i] = Some(v.len());
                    v.push(routed);
                }
                None => failed.push(i),
            }
        }
        pass_fail.push(failed.len());
        if failed.is_empty() {
            break;
        }
    }
    println!(
        "ctree: {} net {} drops failed after each pass: {:?} ({} full-state drops rejected by the rule check)",
        tn.kind, net, pass_fail, rejected
    );
    rep.unrouted = failed.len();
    if rep.unrouted > 0 {
        let ex: Vec<String> = failed
            .iter()
            .take(8)
            .map(|&i| {
                let s = ne.sinks[i];
                let near = sk.sink_seeds[i].iter().map(|c| manhattan(c, &s.0)).min().unwrap_or(0);
                let st = sk.sink_seeds[i].iter().filter_map(|c| t.strength_at.get(c)).max().copied().unwrap_or(0);
                format!("{:?} min {} (seeds {} away, best strength {})", s.0, s.1, near, st)
            })
            .collect();
        println!(
            "WARNING ctree: {} net {}: {} of {} drops unrouted (sink repair will try them), e.g. {}",
            tn.kind, net, rep.unrouted, ne.sinks.len(), ex.join("; ")
        );
    }

    // ---- balance (H-tree): raise drop repeater delays up to the slowest drop ----
    let paths = routes.get_mut(&net).unwrap();
    let lat = arrivals(paths, src);
    let sink_arr: Vec<Option<u32>> = ne.sinks.iter().map(|s| lat.get(&s.0).copied()).collect();
    let live: Vec<u32> = sink_arr.iter().flatten().copied().collect();
    let (mn, mx) = (live.iter().copied().min().unwrap_or(0), live.iter().copied().max().unwrap_or(0));
    rep.arr_before = (mn, mx);
    if sk.balance && cfg.balance && mx > mn {
        // other drops may share only a drop's pre-repeater cells (same stage),
        // so raising its own repeaters delays this sink only
        let mut owner: HashMap<Pos3, usize> = HashMap::new();
        let mut shared: HashSet<Pos3> = HashSet::new();
        for (k, p) in paths.iter().enumerate() {
            for c in &p.cells {
                if let Some(o) = owner.insert(*c, k) {
                    if o != k {
                        shared.insert(*c);
                    }
                }
            }
        }
        for (i, dp) in drop_path.iter().enumerate() {
            let (Some(k), Some(a)) = (*dp, sink_arr[i]) else { continue };
            let mut need = mx - a;
            if need == 0 {
                continue;
            }
            let mut touched = false;
            for r in paths[k].repeaters.iter_mut() {
                if need == 0 {
                    break;
                }
                if shared.contains(&r.pos) {
                    continue;
                }
                let add = need.min(4 - r.delay as u32);
                if add > 0 {
                    r.delay += add as u8;
                    need -= add;
                    touched = true;
                }
            }
            if touched {
                rep.padded += 1;
            }
        }
        let lat = arrivals(paths, src);
        let live: Vec<u32> = ne.sinks.iter().filter_map(|s| lat.get(&s.0).copied()).collect();
        rep.arr_after = (live.iter().copied().min().unwrap_or(0), live.iter().copied().max().unwrap_or(0));
    } else {
        rep.arr_after = rep.arr_before;
    }
    let mut hist: BTreeMap<u32, usize> = BTreeMap::new();
    {
        let lat = arrivals(routes.get(&net).unwrap(), src);
        for s in &ne.sinks {
            if let Some(a) = lat.get(&s.0) {
                *hist.entry(*a / 10 * 10).or_default() += 1;
            }
        }
    }
    println!(
        "ctree: {} net {} DONE in {:.1}s: {} sinks, skeleton {} cells / {} repeaters, drops {} cells / {} repeaters, \
         {} unrouted; sink arrival (rt) {}..{} (spread {}) -> after balance {}..{} (spread {}), {} drops padded; arrival histogram (10 rt bins) {:?}",
        tn.kind, net, t0.elapsed().as_secs_f64(), rep.sinks, rep.skel_cells, rep.skel_reps, rep.drop_cells, rep.drop_reps,
        rep.unrouted, rep.arr_before.0, rep.arr_before.1, rep.arr_before.1 - rep.arr_before.0, rep.arr_after.0,
        rep.arr_after.1, rep.arr_after.1 - rep.arr_after.0, rep.padded, hist
    );
    grid.freeze(net);
    Some(rep)
}

/// Close every free cell above the routing stack (y > `top`): the generic
/// router stays where it always was, the tree layers belong to the trees.
pub(super) fn block_above(grid: &mut OccupancyGrid, top: i32) {
    let b = grid.bounds;
    for y in top + 1..=b.max_y() {
        for z in b.z0..=b.max_z() {
            for x in b.x0..=b.max_x() {
                if let Some(i) = grid.index(Pos3::new(x, y, z)) {
                    if grid.occ(i) == 0 {
                        grid.set_occ(i, CELL_BLOCKER);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rep_pattern_gaps() {
        for n in 2..200 {
            let c = rep_count(n);
            for m in [n, n - 1] {
                if m < 2 {
                    continue;
                }
                let r = rep_positions(m, c);
                assert_eq!(r.len() as i32, c);
                assert_eq!(r[0], 1);
                assert!(*r.last().unwrap() < m, "n {n} m {m} {r:?}");
                for w in r.windows(2) {
                    assert!(w[1] > w[0] && w[1] - w[0] <= gap(), "n {n} m {m} {r:?}");
                }
                assert!(m - r.last().unwrap() <= gap(), "n {n} m {m} {r:?}");
            }
        }
    }

    #[test]
    fn htree_paths_have_equal_repeaters() {
        // pseudo-random sinks on a 700 x 500 die
        let mut s = 12345u64;
        let mut sinks = Vec::new();
        for _ in 0..800 {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let x = ((s >> 33) % 700) as i32;
            let z = ((s >> 13) % 500) as i32;
            sinks.push(Pos3::new(x, 0, z));
        }
        let p = plan(&sinks, 9, 32);
        assert!(p.sink_leaf.iter().all(|&l| l < p.n_leaves));
        let mut cnt = vec![1; p.depth + 1];
        for sg in &p.segs {
            cnt[sg.depth] = cnt[sg.depth].max(rep_count(manhattan(&sg.from, &sg.to) as i32));
            // straight, non-degenerate
            assert!(sg.from.x == sg.to.x || sg.from.z == sg.to.z);
            assert!(manhattan(&sg.from, &sg.to) >= 2);
        }
        // every half-segment of a depth fits that depth's count
        for sg in &p.segs {
            let n = manhattan(&sg.from, &sg.to) as i32;
            assert!(n - 1 >= cnt[sg.depth], "depth {} n {}", sg.depth, n);
            assert!((n - 1) <= gap() * cnt[sg.depth] , "depth {} n {} c {}", sg.depth, n, cnt[sg.depth]);
        }
        // every leaf is at the full depth: same repeater total on every path
        let leaves: Vec<&HalfSeg> = p.segs.iter().filter(|s| s.leaf.is_some()).collect();
        assert_eq!(leaves.len(), p.n_leaves);
        assert!(leaves.iter().all(|s| s.depth + 1 == p.depth));
        // planar: no two segments share a cell except at junctions
        let mut seen: HashMap<Pos3, usize> = HashMap::new();
        for (k, sg) in p.segs.iter().enumerate() {
            for c in line(sg.from, sg.to).into_iter().skip(1) {
                assert!(seen.insert(c, k).is_none(), "cell {:?} on two segments", c);
            }
        }
        // the feeder column (first split line) meets the tree only at the root:
        // no segment cell within one block of it, on either side of the root
        let root_seg: HashSet<Pos3> = p
            .segs
            .iter()
            .filter(|sg| sg.depth == 0)
            .flat_map(|sg| line(sg.from, sg.to))
            .collect();
        for c in seen.keys() {
            if root_seg.contains(c) {
                continue;
            }
            let (along, across) = if p.x_first { (c.z - p.root.z, c.x - p.root.x) } else { (c.x - p.root.x, c.z - p.root.z) };
            assert!(across.abs() > 1 || along.abs() <= 1, "cell {:?} next to the feeder column", c);
        }
    }
}
