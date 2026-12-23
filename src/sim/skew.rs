//! Useful-skew clock schedule (`route.tree.skew`, docs/clock_tree.md).
//!
//! After routing, every repeater on the clock net may run at any delay 1..4
//! rt without moving a block. A flop's clock arrival is the sum of the
//! delays of the repeaters between the clock port and its C pin, so the
//! repeater delays ARE the clock schedule. This module picks them to
//! minimise the raw sign-off period (`StaReport::suggested_cpu_period`),
//! with the same timing model as the sign-off STA and hold plan:
//!
//! * per launch/capture pair: setup (max path, library gate delays) and
//!   hold (min path, 1 rt per gate, the planned hold margin);
//! * per flop: clk->out (register-launched output paths, sampled 1 rt
//!   before the edge) and the input paths (in2reg after the input delay,
//!   and the input delay itself from the input hold bound);
//! * the clock high time H (falling-edge launch: every launch moves by H,
//!   and hold gains H).
//!
//! For a fixed H and period T these are difference constraints
//! (Fishburn, "Clock skew optimization", IEEE Trans. Computers 1990) on the
//! arrivals. Arrivals are not free: they live on a tree. With `x_r` = the
//! extra delay (above 1 rt per repeater) summed from the port to repeater
//! `r`, a flop's arrival is `m + x_last` (`m` = repeaters on its path,
//! `last` = the last one) and every repeater adds `0 <= x_r - x_parent <= 3`.
//! Those are difference constraints too, so the whole schedule, tree
//! included, is one system: feasible iff its constraint graph has no
//! negative cycle (Bellman-Ford), and its earliest solution gives every
//! repeater delay directly (`1 + x_r - x_parent`). The period is the
//! smallest feasible T (binary search) over a scan of H; delays only go up,
//! so the tree's own arrivals are the floor.
//!
//! Sources: J. P. Fishburn 1990 (LP / difference-constraint skew
//! scheduling); R. B. Deokar, S. S. Sapatnekar, "A graph-theoretic approach
//! to clock skew optimization", ISCAS 1994 (Bellman-Ford formulation);
//! B. V. Cherkassky, A. V. Goldberg, "Negative-cycle detection algorithms",
//! Math. Programming 1999 (walk-to-root cycle checks in Bellman-Ford);
//! OpenROAD CTS (TritonCTS) latency balancing / useful-skew documentation.

use super::clocked::{net_cell_arrivals, MIN_HIGH, MIN_LOW, SETUP};
use crate::celllib::{CellLibrary, PortDirection, Pos3};
use crate::netlist::{NetId, Netlist};
use crate::placer::Placement;
use crate::router::RoutingResult;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

const NEG: i32 = i32::MIN / 4;
const POS: i32 = i32::MAX / 4;

/// Extra delay one repeater can add (delay 1 -> 4).
const REP_SPAN: i32 = 3;

/// One constraint x_v - x_u <= c.
#[derive(Clone, Copy)]
struct Con {
    u: usize,
    v: usize,
    c: i32,
}

/// A timing element (flop or macro): its clock node, offset (repeaters on
/// its clock path at 1 rt each) and launch parameters.
struct Elem {
    node: usize,
    m: i32,
    /// clk->Q (max), clk->Q lower bound (hold), launches on the fall
    c2q: i32,
    c2q_min: i32,
    fall: bool,
}

/// Capture pin: element, setup, hold.
struct Cap {
    elem: usize,
    setup: i32,
    hold: i32,
    /// pulsed-latch flop pin: `pad_pulse` can add up to PULSE_PAD_MAX rt of hold
    padded: bool,
}

#[derive(Clone)]
/// The schedule's view of the design: constraints that do not depend on
/// (H, T), and the (H, T)-dependent ones as constant + coefficients.
struct Model {
    n_nodes: usize,
    /// the I/O frame's edge (`signoff.port_clock`): pinned to Z with `pad`,
    /// else at most the earliest element arrival
    p: usize,
    /// (node, offset) per element: x_P - x_node <= offset (tree port clock)
    lead_caps: Vec<(usize, i32)>,
    /// output hold of the I/O frame (diagnostic): x_P - x_node <= c + kh H
    /// for every element that reaches an output port
    out_caps: Vec<(usize, i32, i8)>,
    /// tree constraints
    fixed: Vec<Con>,
    /// x_v - x_u <= c0 + kt * T + kh * H
    var: Vec<(usize, usize, i32, i8, i8)>,
    /// period floors: T >= floor_h + H, T >= floor
    floor_h: i32,
    floor: i32,
    h_min: i32,
}

const Z: usize = 0;
const A: usize = 1;

/// Repeater tree of one net: per repeater its parent node (Z for none), and
/// per routed cell (node, repeaters up to and including it).
struct RepTree {
    parent: Vec<usize>,
    pos: Vec<Pos3>,
    at: HashMap<Pos3, (usize, i32)>,
}

fn rep_tree(rt: &RoutingResult, net: NetId) -> RepTree {
    let wires: Vec<&Vec<Pos3>> = rt.wires.iter().filter(|w| w.net_id == net).map(|w| &w.path).collect();
    let net_cells: HashSet<Pos3> = wires.iter().flat_map(|p| p.iter().copied()).collect();
    let reps: HashSet<Pos3> = rt.repeaters.iter().map(|r| r.pos).filter(|p| net_cells.contains(p)).collect();
    let mut t = RepTree { parent: vec![usize::MAX, usize::MAX], pos: vec![Pos3::new(0, 0, 0); 2], at: HashMap::new() };
    let mut done = vec![false; wires.len()];
    loop {
        let mut progress = false;
        for (k, w) in wires.iter().enumerate() {
            if done[k] || w.is_empty() || !t.at.contains_key(&w[0]) {
                continue;
            }
            walk(&mut t, w, &reps);
            done[k] = true;
            progress = true;
        }
        if !progress {
            // a wire whose start is not on the tree yet: the source's own
            match (0..wires.len()).find(|&k| !done[k] && !wires[k].is_empty()) {
                Some(k) => {
                    t.at.entry(wires[k][0]).or_insert((Z, 0));
                }
                None => break,
            }
        }
    }
    t
}

fn walk(t: &mut RepTree, w: &[Pos3], reps: &HashSet<Pos3>) {
    let (mut node, mut m) = t.at[&w[0]];
    for c in w.iter().skip(1) {
        if let Some(&(n2, m2)) = t.at.get(c) {
            // shared cell (should not happen past cell 0): keep the first
            node = n2;
            m = m2;
            continue;
        }
        if reps.contains(c) {
            t.parent.push(node);
            t.pos.push(*c);
            node = t.parent.len() - 1;
            m += 1;
        }
        t.at.insert(*c, (node, m));
    }
}

/// Result of a schedule run (for the log and metrics).
#[derive(Debug, Default, Clone)]
pub struct SkewReport {
    pub before: i32,
    pub after: i32,
    pub high: i32,
    pub changed: usize,
}

/// Pick the clock repeater delays that minimise the raw period (module doc).
/// Only for falling-edge-launch or pulsed-latch libraries; returns None
/// when there is nothing to schedule.
pub fn schedule(nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &mut RoutingResult, margin: i32) -> Option<SkewReport> {
    if !(lib.dff_fall || lib.dff_pulse) {
        println!("SKEW: skipped (classic flops)");
        return None;
    }
    let t0 = std::time::Instant::now();
    // the clock: the net with the most sequential C sinks
    let ctype: HashMap<u32, &str> = nl.cells.iter().map(|c| (c.id, c.cell_type.as_str())).collect();
    let clk = nl
        .nets
        .iter()
        .max_by_key(|n| {
            n.sinks
                .iter()
                .filter(|(c, p)| p == "C" && ctype.get(c).map_or(false, |t| lib.is_seq(t)))
                .count()
        })?
        .id;
    let tree = rep_tree(rt, clk);
    let n_rep = tree.parent.len() - 2;
    if n_rep == 0 {
        return None;
    }
    // current delays (to compare the model against the sign-off STA)
    let delay_at: HashMap<Pos3, i32> = rt.repeaters.iter().map(|r| (r.pos, r.delay as i32)).collect();
    let mut model = build_model(nl, lib, pl, rt, clk, &tree, margin);
    let mut x_now = vec![0i32; model.n_nodes];
    for r in 2..tree.parent.len() {
        // parents precede children
        let p = tree.parent[r];
        x_now[r] = x_now[p] + delay_at.get(&tree.pos[r]).copied().unwrap_or(1) - 1;
    }
    x_now[model.p] = model.lead_of(&x_now);
    // the model's raw period at the current delays and the planned high
    let h_now = model.min_high(&x_now);
    // a hold constraint the current delays already break (pulsed-latch
    // capture at a macro pin: no in-cell pad) would make every schedule
    // infeasible: hold it at its current value instead (never worse; the
    // hold sign-off still reports it)
    let mut relaxed = 0usize;
    for k in 0..model.var.len() {
        let (u, v, c, kt, kh) = model.var[k];
        if kt != 0 || [u, v].iter().any(|&n| n == A || n == model.p) {
            continue;
        }
        let need = x_now[v] - x_now[u] - kh as i32 * h_now;
        if need > c {
            model.var[k].2 = need;
            relaxed += 1;
        }
    }
    if relaxed > 0 {
        println!("SKEW: {} hold constraints already broken at the current delays, kept at their current slack", relaxed);
    }
    let before = model.period(&x_now, h_now);
    // scan H, binary-search T
    let h_hi = h_now.max(model.h_min) + 64;
    let (best, feas_calls) = search(&model, before, h_hi);
    // diagnostics: the same search with unlimited delay per repeater (the
    // tree's capacity is not binding) and with no tree at all (Fishburn's
    // bound: arrivals free, even below the tree's own)
    let free = Model { fixed: model.fixed.iter().map(|c| Con { c: if c.c == REP_SPAN { POS / 4 } else { c.c }, ..*c }).collect(), ..model.clone() };
    let unc = search(&free, before, h_hi).0.map(|b| b.0);
    let nofloor = Model { fixed: Vec::new(), ..model.clone() };
    let fish = search(&nofloor, before, h_hi).0.map(|b| b.0);
    println!(
        "SKEW bounds: tree capacity unlimited -> {:?} rt, no tree floor (Fishburn) -> {:?} rt; class at the current delays: {}",
        unc,
        fish,
        model.classes(&x_now, h_now)
    );
    // which cycle class sets Fishburn's bound: drop the I/O constraints
    // (input / output / apply), the element-to-element hold constraints, or both
    let io = |u: usize, v: usize| [u, v].iter().any(|&n| n == A || n == model.p);
    let keep = |f: &dyn Fn(&(usize, usize, i32, i8, i8)) -> bool| Model {
        fixed: Vec::new(),
        var: model.var.iter().copied().filter(|e| f(e)).collect(),
        ..model.clone()
    };
    let no_io = search(&keep(&|e| !io(e.0, e.1)), before, h_hi).0.map(|b| b.0);
    let no_hold = search(&keep(&|e| io(e.0, e.1) || e.3 != 0), before, h_hi).0.map(|b| b.0);
    let setup_only = search(&keep(&|e| !io(e.0, e.1) && e.3 != 0), before, h_hi).0.map(|b| b.0);
    // the I/O frame capped by output hold only, instead of by every element's arrival
    let p = model.p;
    let mut oh = keep(&|e| !(e.1 == p && e.3 == 0 && e.0 != A && e.0 != Z));
    oh.var.extend(model.out_caps.iter().map(|&(u, c, kh)| (u, p, c, 0i8, kh)));
    let out_hold = search(&oh, before, h_hi).0.map(|b| b.0);
    println!(
        "SKEW Fishburn without I/O -> {:?} rt, without element hold -> {:?} rt, setup cycles only -> {:?} rt, frame capped by output hold only -> {:?} rt",
        no_io, no_hold, setup_only, out_hold
    );
    let Some((t_best, h_best, x)) = best else {
        println!("SKEW: no feasible schedule found (model period {}, {:.1}s)", before, t0.elapsed().as_secs_f64());
        return None;
    };
    if t_best >= before {
        println!(
            "SKEW: current schedule kept (model period {} at high {}; best {} at high {}; {} solves, {:.1}s)",
            before, h_now, t_best, h_best, feas_calls, t0.elapsed().as_secs_f64()
        );
        return Some(SkewReport { before, after: before, high: h_now, changed: 0 });
    }
    // realise: delay = 1 + x_r - x_parent
    let mut new_delay: HashMap<Pos3, u8> = HashMap::new();
    for r in 2..tree.parent.len() {
        let d = 1 + x[r] - x[tree.parent[r]];
        assert!((1..=4).contains(&d), "skew: repeater delay {} out of range", d);
        new_delay.insert(tree.pos[r], d as u8);
    }
    let mut changed = 0;
    for rp in rt.repeaters.iter_mut() {
        if let Some(&d) = new_delay.get(&rp.pos) {
            if rp.delay != d {
                rp.delay = d;
                changed += 1;
            }
        }
    }
    let arr: Vec<i32> = (2..tree.parent.len()).map(|r| x[r]).collect();
    println!("SKEW class at the new delays: {}", model.classes(&x, h_best));
    println!(
        "SKEW: useful-skew schedule: model raw period {} -> {} rt (high {} -> {}), {} of {} clock repeaters changed, extra delay up to {} rt; {} solves, {:.1}s",
        before,
        t_best,
        h_now,
        h_best,
        changed,
        n_rep,
        arr.iter().copied().max().unwrap_or(0),
        feas_calls,
        t0.elapsed().as_secs_f64()
    );
    Some(SkewReport { before, after: t_best, high: h_best, changed })
}

fn build_model(
    nl: &Netlist,
    lib: &CellLibrary,
    pl: &Placement,
    rt: &RoutingResult,
    clk: NetId,
    tree: &RepTree,
    margin: i32,
) -> Model {
    let arr = net_cell_arrivals(rt);
    let cellpin = |c: &crate::netlist::Cell, port: &str| -> Option<Pos3> {
        let p = lib.get(&c.cell_type)?.ports.iter().find(|p| p.name == port)?.position;
        Some(*pl.cell_positions.get(&c.id)? + p)
    };
    let wd = |net: NetId, at: Option<Pos3>| -> i32 {
        at.and_then(|p| arr.get(&net).and_then(|m| m.get(&p)).copied()).unwrap_or(0)
    };
    let p_node = tree.parent.len();
    let n_nodes = p_node + 1;
    let tree_port = crate::config::get().signoff.port_clock == crate::config::PortClock::Tree;
    let c2q_dff = lib.get("$_DFF_P_").map_or(1, |d| d.delay_ticks as i32);
    // elements, capture pins, launch nets, combinational graph
    let mut elems: Vec<Elem> = Vec::new();
    let mut caps: Vec<Cap> = Vec::new();
    // net -> [(capture id, wire)]
    let mut ends: HashMap<NetId, Vec<(usize, i32)>> = HashMap::new();
    // launch net -> element
    let mut launch: Vec<(NetId, usize, i32)> = Vec::new();
    // net -> [(next net, max delay, min delay)]
    let mut fwd: HashMap<NetId, Vec<(NetId, i32, i32)>> = HashMap::new();
    let mut comb_out: Vec<NetId> = Vec::new();
    let mut comb_in: HashMap<NetId, Vec<NetId>> = HashMap::new();
    for c in &nl.cells {
        let Some(def) = lib.get(&c.cell_type) else { continue };
        let conn = |p: &str| c.connections.get(p).and_then(|v| v.first()).copied();
        if let Some(cps) = lib.capture_pins(&c.cell_type) {
            let cpos = cellpin(c, "C");
            let (node, m) = match (conn("C"), cpos) {
                (Some(n), Some(p)) if n == clk => tree.at.get(&p).copied().unwrap_or((Z, 0)),
                (Some(n), p) => (Z, wd(n, p)),
                _ => (Z, 0),
            };
            let mac = lib.macros.contains_key(&c.cell_type);
            let fall = mac || (lib.dff_fall && matches!(c.cell_type.as_str(), "$_DFF_P_" | "$_DFFE_PP_"));
            let e = elems.len();
            elems.push(Elem {
                node,
                m,
                c2q: def.delay_ticks as i32,
                c2q_min: if mac { c2q_dff.max(lib.macro_out_min(&c.cell_type)) } else { def.delay_ticks as i32 },
                fall,
            });
            for (port, setup, hold) in cps {
                if let Some(n) = conn(&port) {
                    let w = wd(n, cellpin(c, &port));
                    ends.entry(n).or_default().push((caps.len(), w));
                    let padded = lib.dff_pulse && !mac;
                    caps.push(Cap { elem: e, setup: setup.max(SETUP), hold, padded });
                }
            }
            for p in def.ports.iter().filter(|p| p.direction == PortDirection::Output) {
                if let Some(q) = conn(&p.name) {
                    launch.push((q, e, 0));
                }
            }
            continue;
        }
        let Some(out) = def.ports.iter().find(|p| p.direction == PortDirection::Output).and_then(|p| conn(&p.name)) else {
            continue;
        };
        comb_out.push(out);
        for p in def.ports.iter().filter(|p| p.direction == PortDirection::Input) {
            if let Some(n) = conn(&p.name) {
                let w = wd(n, cellpin(c, &p.name));
                fwd.entry(n).or_default().push((out, w + def.delay_ticks as i32, w + 1));
                comb_in.entry(out).or_default().push(n);
            }
        }
    }
    // output port sinks: net -> wire
    let clock_port = nl.nets.iter().find(|n| n.id == clk).and_then(|n| n.driver.as_ref()).filter(|d| d.0 == u32::MAX).map(|d| d.1.clone());
    let mut outs: HashMap<NetId, i32> = HashMap::new();
    for n in &nl.nets {
        for (cid, port) in &n.sinks {
            if *cid == u32::MAX && clock_port.as_deref() != Some(port.as_str()) {
                let w = wd(n.id, pl.port_positions.get(port).copied());
                let e = outs.entry(n.id).or_insert(NEG);
                *e = (*e).max(w);
            }
        }
    }
    let inputs: Vec<NetId> = nl
        .nets
        .iter()
        .filter(|n| n.id != clk && n.driver.as_ref().map_or(false, |d| d.0 == u32::MAX))
        .map(|n| n.id)
        .collect();
    // topological index of every net (sources -1)
    let mut topo: HashMap<NetId, i32> = HashMap::new();
    {
        let mut seen: HashSet<NetId> = HashSet::new();
        let mut k = 0;
        for &r in &comb_out {
            if seen.contains(&r) {
                continue;
            }
            let mut st = vec![(r, 0usize)];
            seen.insert(r);
            while let Some((n, i)) = st.pop() {
                let ins = comb_in.get(&n).map(|v| v.as_slice()).unwrap_or(&[]);
                if i < ins.len() {
                    st.push((n, i + 1));
                    let m = ins[i];
                    if comb_in.contains_key(&m) && seen.insert(m) {
                        st.push((m, 0));
                    }
                } else {
                    topo.insert(n, k);
                    k += 1;
                }
            }
        }
    }
    // per source: max / min arrival at every reachable capture pin and output
    let prop = |srcs: &[NetId]| -> (HashMap<usize, (i32, i32)>, (i32, i32)) {
        let mut mx: HashMap<NetId, i32> = HashMap::new();
        let mut mn: HashMap<NetId, i32> = HashMap::new();
        let mut heap: BinaryHeap<std::cmp::Reverse<(i32, NetId)>> = BinaryHeap::new();
        for &s in srcs {
            mx.insert(s, 0);
            mn.insert(s, 0);
            heap.push(std::cmp::Reverse((-1, s)));
        }
        let mut seen: HashSet<NetId> = HashSet::new();
        let mut capd: HashMap<usize, (i32, i32)> = HashMap::new();
        let mut out = (NEG, POS);
        while let Some(std::cmp::Reverse((ti, n))) = heap.pop() {
            if !seen.insert(n) {
                continue;
            }
            let (a, b) = (mx[&n], mn[&n]);
            for &(k, w) in ends.get(&n).map(|v| v.as_slice()).unwrap_or(&[]) {
                let e = capd.entry(k).or_insert((NEG, POS));
                e.0 = e.0.max(a + w);
                e.1 = e.1.min(b + w);
            }
            if let Some(&w) = outs.get(&n) {
                out.0 = out.0.max(a + w);
                out.1 = out.1.min(b + w);
            }
            for &(m, dmax, dmin) in fwd.get(&n).map(|v| v.as_slice()).unwrap_or(&[]) {
                let tm = topo.get(&m).copied().unwrap_or(i32::MAX);
                if tm <= ti || seen.contains(&m) {
                    continue; // combinational loop edge
                }
                let e = mx.entry(m).or_insert(NEG);
                *e = (*e).max(a + dmax);
                let e = mn.entry(m).or_insert(POS);
                *e = (*e).min(b + dmin);
                heap.push(std::cmp::Reverse((tm, m)));
            }
        }
        (capd, out)
    };
    let mut fixed: Vec<Con> = Vec::new();
    for r in 2..p_node {
        let p = tree.parent[r];
        fixed.push(Con { u: p, v: r, c: REP_SPAN });
        fixed.push(Con { u: r, v: p, c: 0 });
    }
    // (u, v, c0, kt, kh): x_v - x_u <= c0 + kt T + kh H; dedup by (u, v, kt, kh)
    let mut var: HashMap<(usize, usize, i8, i8), i32> = HashMap::new();
    let mut add = |u: usize, v: usize, c: i32, kt: i8, kh: i8| {
        let e = var.entry((u, v, kt, kh)).or_insert(POS);
        *e = (*e).min(c);
    };
    let mut pairs = 0usize;
    let mut out_caps: Vec<(usize, i32, i8)> = Vec::new();
    let mut srcs_by_elem: HashMap<usize, Vec<NetId>> = HashMap::new();
    for &(q, e, _) in &launch {
        srcs_by_elem.entry(e).or_default().push(q);
    }
    let mut ekeys: Vec<usize> = srcs_by_elem.keys().copied().collect();
    ekeys.sort_unstable();
    for e in ekeys {
        let (capd, out) = prop(&srcs_by_elem[&e]);
        let li = &elems[e];
        let kh: i8 = if li.fall { 1 } else { 0 };
        for (k, (dmax, dmin)) in capd {
            pairs += 1;
            let cp = &caps[k];
            let lj = &elems[cp.elem];
            // setup: a_i + L_i + c2q + dmax + su - a_j <= T
            add(lj.node, li.node, -li.c2q - dmax - cp.setup - li.m + lj.m, 1, -kh);
            // hold: a_j - a_i <= [H] + c2q_min + dmin - hold - margin (fall), - 0 (rise)
            // rising launches (pulsed latches) need slack >= 0; a pulsed-latch
            // capture pin's padding (set after this, up to PULSE_PAD_MAX, aiming
            // at PAD_TARGET) covers a shortfall of up to PULSE_PAD_MAX - PAD_TARGET
            let pad = if cp.padded {
                crate::celllib::seq::PULSE_PAD_MAX as i32 - super::hold::PAD_TARGET
            } else {
                0
            };
            let hm = if li.fall { margin } else { -pad };
            add(li.node, lj.node, li.c2q_min + dmin - cp.hold - hm + li.m - lj.m, 0, kh);
        }
        if out.0 > NEG / 2 {
            // output hold: the sample at P - 1 comes before the earliest
            // output change, a_i + L_i + [H] + c2q_min + dout_min, with margin
            out_caps.push((li.node, li.c2q_min + out.1 + li.m - margin + 1, kh));
            // clk2out: a_i + L_i + c2q + dout + 1 <= T + P (sampled 1 rt
            // before the I/O frame's next edge)
            add(p_node, li.node, -li.c2q - out.0 - 1 - li.m, 1, -kh);
        }
    }
    let (capd, out) = prop(&inputs);
    for (k, (dmax, dmin)) in capd {
        let cp = &caps[k];
        let lj = &elems[cp.elem];
        // in2reg: A + dmax + su - a_j <= T
        add(lj.node, A, -dmax - cp.setup + lj.m, 1, 0);
        // input hold: a_j + hold - dmin + margin <= A
        add(A, lj.node, dmin - cp.hold - margin - lj.m, 0, 0);
    }
    // A >= 2, A + 2 <= T + P, in2out: A + in2out + 1 <= T + P
    add(A, Z, -2, 0, 0);
    add(p_node, A, -2, 1, 0);
    if out.0 > NEG / 2 {
        add(p_node, A, -out.0 - 1, 1, 0);
    }
    // the I/O frame: P = 0 (pad), or 0 <= P <= every element's arrival and
    // A >= P + 2 (tree; StaReport::port_lead, clocked_cmds::io_apply)
    let mut lead_caps: Vec<(usize, i32)> = Vec::new();
    add(p_node, Z, 0, 0, 0);
    if tree_port {
        add(A, p_node, -2, 0, 0);
        for e in &elems {
            add(e.node, p_node, e.m, 0, 0);
            lead_caps.push((e.node, e.m));
        }
    } else {
        add(Z, p_node, 0, 0, 0);
    }
    let fall_any = elems.iter().any(|e| e.fall);
    let macro_access = lib.macros.values().map(|m| m.timing.access).max().unwrap_or(0);
    let pulse_half = if lib.dff_pulse { 2 * crate::celllib::seq::PULSE_MIN_HALF } else { 0 };
    let model = Model {
        n_nodes,
        p: p_node,
        lead_caps,
        out_caps,
        fixed,
        var: var.into_iter().map(|((u, v, kt, kh), c)| (u, v, c, kt, kh)).collect(),
        floor_h: if fall_any { MIN_LOW.max(macro_access) } else { NEG },
        floor: 6.max(pulse_half).max(lib.macro_period_floor()),
        h_min: MIN_HIGH.max(lib.macro_min_high()),
    };
    let mut var_sorted = model.var.clone();
    var_sorted.sort_unstable();
    println!(
        "SKEW model: {} clock repeaters, {} elements, {} launch/capture pairs, {} constraints (+{} tree)",
        n_nodes - 2,
        elems.len(),
        pairs,
        model.var.len(),
        model.fixed.len()
    );
    Model { var: var_sorted, ..model }
}

impl Model {
    /// The I/O frame's edge for repeater solution `x`: the earliest element
    /// arrival (tree port clock), else 0.
    fn lead_of(&self, x: &[i32]) -> i32 {
        self.lead_caps.iter().map(|&(n, m)| x[n] + m).min().unwrap_or(0).max(0)
    }
    /// Smallest high time the hold plan would pick for `x`.
    fn min_high(&self, x: &[i32]) -> i32 {
        let mut h = self.h_min;
        for &(u, v, c, kt, kh) in &self.var {
            if kt == 0 && kh == 1 {
                // x_v - x_u <= c + H
                h = h.max(x[v] - x[u] - c);
            }
        }
        h
    }
    /// Which constraint class sets the period of `x` at high `h`.
    fn classes(&self, x: &[i32], h: i32) -> String {
        let mut a = NEG;
        for &(u, v, c, kt, kh) in &self.var {
            if kt == 0 && kh == 0 && u == A {
                a = a.max(x[v] - c);
            }
        }
        let mut xx = x.to_vec();
        xx[A] = a;
        // reg2reg (element -> element), clk2out (Z -> element), in2reg (element -> A), A-only (Z -> A)
        let mut m = [NEG; 4];
        for &(u, v, c, kt, kh) in &self.var {
            if kt == 1 {
                let io = u == Z || u == self.p;
                let k = if io && v == A { 3 } else if v == A { 2 } else if io { 1 } else { 0 };
                m[k] = m[k].max(xx[v] - xx[u] - c - kh as i32 * h);
            }
        }
        format!("reg2reg {} clk2out {} input {} in2out/apply {} (apply {})", m[0], m[1], m[2], m[3], a)
    }
    /// Raw period of `x` at high `h` (smallest T meeting every constraint).
    fn period(&self, x: &[i32], h: i32) -> i32 {
        let mut t = (self.floor_h + h).max(self.floor);
        // the input delay is the hold plan's: the smallest A meeting its lower bounds
        let mut a = NEG;
        for &(u, v, c, kt, kh) in &self.var {
            if kt == 0 && kh == 0 && u == A {
                // x_v - A <= c -> A >= x_v - c
                a = a.max(x[v] - c);
            }
        }
        let mut xx = x.to_vec();
        xx[A] = a;
        for &(u, v, c, kt, kh) in &self.var {
            if kt == 1 {
                // x_v - x_u <= c + T + kh H  ->  T >= x_v - x_u - c - kh H
                t = t.max(xx[v] - xx[u] - c - kh as i32 * h);
            }
        }
        t
    }
}

/// Scan H (step 1) and binary-search the smallest feasible T at each, never
/// above `start`. Returns the best (T, H, earliest x) and the solver calls.
fn search(model: &Model, start: i32, h_hi: i32) -> (Option<(i32, i32, Vec<i32>)>, usize) {
    let mut best: Option<(i32, i32, Vec<i32>)> = None;
    let mut solver = Solver::new(model.n_nodes);
    let mut calls = 0usize;
    for h in model.h_min..=h_hi {
        let lo0 = (model.floor_h + h).max(model.floor);
        let hi0 = best.as_ref().map_or(start.max(lo0), |b| b.0 - 1);
        if hi0 < lo0 {
            continue;
        }
        calls += 1;
        let Some(x) = solver.solve(model, h, hi0) else { continue };
        let (mut lo, mut hi, mut xb) = (lo0, hi0, x);
        while lo < hi {
            let mid = (lo + hi) / 2;
            calls += 1;
            match solver.solve(model, h, mid) {
                Some(x) => {
                    hi = mid;
                    xb = x;
                }
                None => lo = mid + 1,
            }
        }
        best = Some((hi, h, xb));
    }
    (best, calls)
}

/// Bellman-Ford (queue-based) on the reversed constraint graph: the earliest
/// solution with x_Z = 0, or None on a negative cycle. Cycles are found by
/// walking the parent pointers every `n` relaxations (Cherkassky-Goldberg).
struct Solver {
    n: usize,
    adj_start: Vec<usize>,
    adj: Vec<(usize, i32, u32)>,
}

impl Solver {
    fn new(n: usize) -> Self {
        Solver { n, adj_start: Vec::new(), adj: Vec::new() }
    }

    fn solve(&mut self, m: &Model, h: i32, t: i32) -> Option<Vec<i32>> {
        let n = self.n;
        // reversed: constraint x_v - x_u <= c  ->  y_u <= y_v + c, edge v -> u
        let mut deg = vec![0usize; n + 1];
        let cons = m.fixed.iter().map(|c| (c.u, c.v, c.c)).chain(
            m.var.iter().map(|&(u, v, c, kt, kh)| (u, v, c.saturating_add(kt as i32 * t).saturating_add(kh as i32 * h))),
        );
        let all: Vec<(usize, usize, i32)> = cons.collect();
        for &(u, v, c) in &all {
            if u == v {
                if c < 0 {
                    return None;
                }
                continue;
            }
            deg[v] += 1;
        }
        self.adj_start = vec![0; n + 1];
        for i in 0..n {
            self.adj_start[i + 1] = self.adj_start[i] + deg[i];
        }
        let mut fill = self.adj_start.clone();
        self.adj = vec![(0, 0, 0); self.adj_start[n]];
        for &(u, v, c) in &all {
            if u == v {
                continue;
            }
            self.adj[fill[v]] = (u, c, 0);
            fill[v] += 1;
        }
        let mut y = vec![POS; n];
        let mut par = vec![usize::MAX; n];
        let mut inq = vec![false; n];
        let mut q: VecDeque<usize> = VecDeque::new();
        y[Z] = 0;
        q.push_back(Z);
        inq[Z] = true;
        let mut relax = 0usize;
        let mut next_check = n;
        while let Some(v) = q.pop_front() {
            inq[v] = false;
            let yv = y[v];
            for k in self.adj_start[v]..self.adj_start[v + 1] {
                let (u, c, _) = self.adj[k];
                let nu = yv + c;
                if nu < y[u] {
                    y[u] = nu;
                    par[u] = v;
                    relax += 1;
                    if !inq[u] {
                        inq[u] = true;
                        q.push_back(u);
                    }
                }
            }
            if relax >= next_check {
                next_check = relax + n;
                if has_cycle(&par) {
                    return None;
                }
            }
            if y[Z] < 0 {
                return None;
            }
        }
        // unreachable nodes: no lower bound from the tree root; keep at 0
        Some(y.iter().map(|&v| if v >= POS / 2 { 0 } else { -v }).collect())
    }
}

/// True if the parent-pointer graph has a cycle (= a negative cycle).
fn has_cycle(par: &[usize]) -> bool {
    let n = par.len();
    let mut state = vec![0u8; n]; // 0 new, 1 on current walk, 2 done
    let mut walk: Vec<usize> = Vec::new();
    for s in 0..n {
        if state[s] != 0 {
            continue;
        }
        let mut v = s;
        walk.clear();
        while v != usize::MAX && state[v] == 0 {
            state[v] = 1;
            walk.push(v);
            v = par[v];
        }
        if v != usize::MAX && state[v] == 1 {
            return true;
        }
        for &w in &walk {
            state[w] = 2;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two flops on sibling branches of a 3-repeater tree, a 10 rt path
    /// i -> j and nothing back: delaying j's clock shortens the period.
    #[test]
    fn schedule_two_flops() {
        // nodes: Z, A, r2 (root rep), r3 (i's rep, child of r2), r4 (j's rep, child of r2)
        let fixed = vec![
            Con { u: Z, v: 2, c: REP_SPAN },
            Con { u: 2, v: Z, c: 0 },
            Con { u: 2, v: 3, c: REP_SPAN },
            Con { u: 3, v: 2, c: 0 },
            Con { u: 2, v: 4, c: REP_SPAN },
            Con { u: 4, v: 2, c: 0 },
        ];
        // a_i = 2 + x3, a_j = 2 + x4; setup: a_i + H + 1 + 10 + 2 - a_j <= T
        // hold: a_j - a_i <= H + 1 + 1 - (-1) - 16
        let var = vec![(4, 3, -13, 1, -1), (3, 4, 3 - 16, 0, 1), (A, Z, -2, 0, 0), (Z, A, -2, 1, 0)];
        let m = Model { n_nodes: 5, p: Z, lead_caps: Vec::new(), out_caps: Vec::new(), fixed, var, floor_h: 12, floor: 6, h_min: 5 };
        let mut s = Solver::new(5);
        // H = 16: hold allows a_j - a_i <= 3; best T = 13 + 16 - 3 = 26
        assert!(s.solve(&m, 16, 25).is_none());
        let x = s.solve(&m, 16, 26).expect("feasible");
        assert_eq!(x[4] - x[3], 3);
        assert_eq!(x[Z], 0);
        // the zero-skew period
        assert_eq!(m.period(&[0, 2, 0, 0, 0], 16), 29);
        assert_eq!(m.min_high(&[0, 2, 0, 0, 3]), 16);
    }

    #[test]
    fn cycle_walk() {
        assert!(!has_cycle(&[usize::MAX, 0, 1, 1]));
        assert!(has_cycle(&[usize::MAX, 2, 3, 1]));
    }
}
