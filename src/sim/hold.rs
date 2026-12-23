//! Hold (min-path) analysis of the routed design: the earliest tick a
//! flop-to-flop change can reach a D/E pin, against the capturing flop's
//! clock arrival.

use super::clocked::net_cell_arrivals;
use crate::celllib::{CellLibrary, PortDirection, Pos3};
use crate::netlist::{NetId, Netlist};
use crate::placer::Placement;
use crate::router::RoutingResult;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

/// Earliest safe data change relative to C rising at the pin, as measured
/// in MCHPRS by `dff_capture_window` (celllib/seq_tests.rs)`.
pub const HOLD: i32 = -1;

#[derive(Debug, Clone)]
pub struct HoldPair {
    pub from: u32,
    pub to: u32,
    pub port: &'static str,
    /// data arrival - clock arrival - HOLD; below `rest` = violation
    pub slack: i32,
    /// the slack the pair needs: 0, or the delay of the slowest slowed repeater (a glitch filter,
    /// hold padding) upstream of the pin, which must be at rest when the new data reaches it
    /// (docs/hold_pad.md section 2.2)
    pub rest: i32,
    pub data_delay: i32,
    pub gates: u32,
}

#[derive(Debug, Default, Clone)]
pub struct HoldReport {
    pub clk_arr: HashMap<u32, i32>,
    /// all flop pairs with a combinational path (min path each)
    pub pairs: usize,
    pub violating: Vec<HoldPair>,
    pub endpoints: usize,
    pub violating_endpoints: usize,
    /// pair with the smallest slack, violating or not
    pub worst: Option<HoldPair>,
    /// pairs by slack: <0, <8, <16, <32, <64, rest
    pub near: [usize; 6],
    /// worst slack of the pairs launched on the falling / rising edge
    pub worst_fall: Option<i32>,
    pub worst_rise: Option<i32>,
    /// earliest safe input change after the clock lever rises: max over
    /// input-port paths of (capture arrival + HOLD - min path)
    pub in_need: i32,
    /// every analysed pair (for padding)
    pub all_pairs: Vec<HoldPair>,
    /// clock high time the falling-launched pairs behind slowed repeaters need for their `rest`
    /// (largest rest - slack at launch offset 0; 0 without slowed repeaters)
    pub rest_fall: i32,
    /// the same for the input delay: largest (capture arrival + HOLD - min path + rest)
    pub in_rest: i32,
}

/// Guard on top of the hold bound when choosing the clock high time and the
/// input delay. The bound (1 rt per gate, exact repeater counts) is already
/// a lower bound on every data delay.
pub const MARGIN: i32 = 16;

impl HoldReport {
    /// Smallest clock high time that leaves `margin` hold slack on every
    /// pair it can help. `self` must be an analysis at launch_offset 0.
    pub fn high_for(&self, margin: i32) -> i32 {
        self.worst_fall.map_or(0, |s| margin - s).max(self.rest_fall).max(super::clocked::MIN_HIGH)
    }
    pub fn apply_for(&self, margin: i32) -> i32 {
        (self.in_need + margin).max(self.in_rest).max(2)
    }
}

/// `gate_delay`: None = `delay_ticks` from the cell library; Some(n) = n
/// ticks for every combinational cell (lower bound). `launch_offset`: rt
/// after the rising edge at which Q starts to move (the clock high time for
/// falling-edge-launch flops).
pub fn analyze(
    nl: &Netlist,
    lib: &CellLibrary,
    pl: &Placement,
    rt: &RoutingResult,
    gate_delay: Option<i32>,
    launch_offset: i32,
) -> HoldReport {
    let arr = net_cell_arrivals(rt);
    let pin = |cid: u32, ctype: &str, port: &str| -> Option<Pos3> {
        let p = lib.get(ctype)?.ports.iter().find(|p| p.name == port)?.position;
        Some(*pl.cell_positions.get(&cid)? + p)
    };
    let wd = |net: NetId, at: Option<Pos3>| -> i32 {
        at.and_then(|p| arr.get(&net).and_then(|m| m.get(&p)).copied()).unwrap_or(0)
    };
    // A repeater slowed to D rt (a glitch filter, hold padding) answers D rt after its input changes
    // only when it is at rest: a tick left pending by the last glitch of the cycle before reads the
    // input when it fires, and the new value is out at once. It is at rest whenever every capture pin
    // behind it has D rt of hold slack (docs/hold_pad.md section 2.2), so such a pin needs that much.
    let slow = slowed_upstream(rt);
    let sq = |net: NetId, at: Option<Pos3>| -> i32 {
        at.and_then(|p| slow.get(&net).and_then(|m| m.get(&p)).copied()).unwrap_or(0)
    };
    // net -> [(next net, slowest slowed repeater on the wire into that gate)]; (flop, port) -> (net, the same)
    let mut fwd_slow: HashMap<NetId, Vec<(NetId, i32)>> = HashMap::new();
    let mut end_slow: HashMap<(u32, &'static str), (NetId, i32)> = HashMap::new();
    let mut rep = HoldReport::default();
    // net -> [(next net, delay)], net -> [(flop, port, wire delay)]
    let mut fwd: HashMap<NetId, Vec<(NetId, i32)>> = HashMap::new();
    let mut ends: Ends = HashMap::new();
    let mut flops: Vec<(u32, NetId, i32, bool)> = Vec::new();
    let mut clocks: HashSet<NetId> = HashSet::new();
    // hold requirement per capture pin (flops: HOLD; macros: measured)
    let mut hold_of: HashMap<(u32, &'static str), i32> = HashMap::new();
    for c in &nl.cells {
        let Some(def) = lib.get(&c.cell_type) else { continue };
        let conn = |p: &str| c.connections.get(p).and_then(|v| v.first()).copied();
        if let Some(caps) = lib.capture_pins(&c.cell_type) {
            if let Some(n) = conn("C") {
                clocks.insert(n);
                rep.clk_arr.insert(c.id, wd(n, pin(c.id, &c.cell_type, "C")));
            }
            let pad = rt.cell_pad.get(&c.id).copied().unwrap_or([0, 0]);
            for (port, _, hold) in caps {
                // pulsed-latch padding repeaters delay the pin by `pad` rt
                let hold = hold - pad_of(&pad, &port);
                if let Some(n) = conn(&port) {
                    let port = intern(&port);
                    let at = pin(c.id, &c.cell_type, port);
                    let w = wd(n, at);
                    ends.entry(n).or_default().push((c.id, port, w));
                    hold_of.insert((c.id, port), hold);
                    if !slow.is_empty() {
                        end_slow.insert((c.id, port), (n, sq(n, at)));
                    }
                }
            }
            if let Some(q) = conn("Q") {
                // both flop types have a falling-edge-launch variant (`dff_fall`, `dffe_fall`)
                let fall = lib.dff_fall && matches!(c.cell_type.as_str(), "$_DFF_P_" | "$_DFFE_PP_");
                let off = if fall { launch_offset } else { 0 };
                flops.push((c.id, q, def.delay_ticks as i32 + off, fall));
            }
            if lib.macros.contains_key(&c.cell_type) {
                // outputs launch after the fall; the earliest possible change
                // is bounded below by the input flop's clock-to-Q (the macro
                // registers its inputs in falling-launch flops)
                // (a tape bank states the earliest change itself, `BankTiming::d_min`)
                let c2q = lib.macro_out_min(&c.cell_type);
                for p in def.ports.iter().filter(|p| p.direction == PortDirection::Output) {
                    if let Some(q) = conn(&p.name) {
                        flops.push((c.id, q, c2q + launch_offset, true));
                    }
                }
            }
            continue;
        }
        let Some(out) = def
            .ports
            .iter()
            .find(|p| p.direction == PortDirection::Output)
            .and_then(|p| conn(&p.name))
        else {
            continue;
        };
        let d = gate_delay.unwrap_or(def.delay_ticks as i32);
        for p in def.ports.iter().filter(|p| p.direction == PortDirection::Input) {
            if let Some(n) = conn(&p.name) {
                let at = pin(c.id, &c.cell_type, &p.name);
                let w = wd(n, at);
                fwd.entry(n).or_default().push((out, w + d));
                if !slow.is_empty() {
                    fwd_slow.entry(n).or_default().push((out, sq(n, at)));
                }
            }
        }
    }
    // the slowest slowed repeater anywhere upstream of each net, through the gates
    let mut up: HashMap<NetId, i32> = HashMap::new();
    let mut work: Vec<NetId> = fwd_slow.keys().copied().collect();
    while let Some(n) = work.pop() {
        let here = up.get(&n).copied().unwrap_or(0);
        for &(out, q) in fwd_slow.get(&n).into_iter().flatten() {
            let v = here.max(q);
            if v > up.get(&out).copied().unwrap_or(0) {
                up.insert(out, v);
                work.push(out);
            }
        }
    }
    let rest_of = |to: u32, port: &'static str| -> i32 {
        end_slow.get(&(to, port)).map_or(0, |&(n, q)| q.max(up.get(&n).copied().unwrap_or(0)))
    };
    rep.endpoints = flops.len();
    for (fid, q, c2q, fall) in &flops {
        let launch = rep.clk_arr.get(fid).copied().unwrap_or(0) + c2q;
        let best = min_paths(std::iter::once(*q), &fwd, &ends);
        rep.pairs += best.len();
        for ((to, port), (t, g)) in best {
            let h = hold_of.get(&(to, port)).copied().unwrap_or(HOLD);
            let slack = launch + t - rep.clk_arr.get(&to).copied().unwrap_or(0) - h;
            let rest = rest_of(to, port);
            let pair = HoldPair { from: *fid, to, port, slack, rest, data_delay: t, gates: g };
            rep.near[[0, 8, 16, 32, 64].iter().position(|&b| slack < b).unwrap_or(5)] += 1;
            let w = if *fall { &mut rep.worst_fall } else { &mut rep.worst_rise };
            *w = Some(w.map_or(slack, |x| x.min(slack)));
            if rep.worst.as_ref().map_or(true, |x| (slack, *fid, to) < (x.slack, x.from, x.to)) {
                rep.worst = Some(pair.clone());
            }
            if *fall && rest > 0 {
                rep.rest_fall = rep.rest_fall.max(rest - (slack - launch_offset));
            }
            if slack < rest {
                rep.violating.push(pair.clone());
            }
            rep.all_pairs.push(pair);
        }
    }
    let ports = nl.nets.iter().filter(|n| {
        n.driver.as_ref().map_or(false, |d| d.0 == u32::MAX) && !clocks.contains(&n.id)
    });
    for ((to, port), (t, _)) in min_paths(ports.map(|n| n.id), &fwd, &ends) {
        let h = hold_of.get(&(to, port)).copied().unwrap_or(HOLD);
        let need = rep.clk_arr.get(&to).copied().unwrap_or(0) + h - t;
        rep.in_need = rep.in_need.max(need);
        let rest = rest_of(to, port);
        if rest > 0 {
            rep.in_rest = rep.in_rest.max(need + rest);
        }
    }
    rep.violating_endpoints = rep.violating.iter().map(|v| v.to).collect::<HashSet<_>>().len();
    rep.violating.sort_by_key(|p| (p.slack - p.rest, p.from, p.to));
    rep
}

/// Per net: the largest delay of a slowed repeater (a glitch filter, `RoutingResult::filters`, or
/// one hold padding raised, `RoutingResult::pads`) between the driver pin and every routed cell.
/// Empty without filters and pads; only the nets that have one.
fn slowed_upstream(rt: &RoutingResult) -> HashMap<NetId, HashMap<Pos3, i32>> {
    let slow: HashMap<Pos3, i32> = rt
        .repeaters
        .iter()
        .filter(|r| r.delay > 1 && (rt.pads.contains(&r.pos) || rt.filters.contains(&r.pos)))
        .map(|r| (r.pos, r.delay as i32))
        .collect();
    let mut out: HashMap<NetId, HashMap<Pos3, i32>> = HashMap::new();
    if slow.is_empty() {
        return out;
    }
    let mut by_net: HashMap<NetId, Vec<&crate::router::Wire>> = HashMap::new();
    for w in &rt.wires {
        by_net.entry(w.net_id).or_default().push(w);
    }
    for (net, wires) in &by_net {
        if !wires.iter().any(|w| w.path.iter().any(|c| slow.contains_key(c))) {
            continue;
        }
        let mut m: HashMap<Pos3, i32> = HashMap::new();
        // branches may precede their parents: repeat to a fixpoint
        for _ in 0..=wires.len() {
            let mut changed = false;
            for w in wires {
                let mut q = w.path.first().and_then(|p| m.get(p)).copied().unwrap_or(0);
                for (i, c) in w.path.iter().enumerate() {
                    if i > 0 {
                        q = q.max(slow.get(c).copied().unwrap_or(0));
                    }
                    let e = m.entry(*c).or_insert(-1);
                    if *e < q {
                        *e = q;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        out.insert(*net, m);
    }
    out
}

type Ends = HashMap<NetId, Vec<(u32, &'static str, i32)>>;

/// Extra delay of a capture pin's padding repeaters (pulsed latches).
pub fn pad_of(pad: &[u32; 2], port: &str) -> i32 {
    match port {
        "D" => pad[0] as i32,
        "E" => pad[1] as i32,
        _ => 0,
    }
}

/// Hold slack the pulsed-latch padding aims for (on the 1-rt-per-gate bound):
/// keeps every capture off the exact window edge, where only the tick
/// priority order would decide it.
pub const PAD_TARGET: i32 = 2;

/// Min-delay padding for pulsed-latch flops (`AGNI_DFF=pulse`): set each
/// flop's D/E padding repeaters so every flop-launched pair into it has
/// slack >= PAD_TARGET (1 rt per gate), up to PULSE_PAD_MAX. Macro-launched
/// pairs are left to the clock high time (they launch on the fall), and
/// macro capture pins have no padding: both stay in the hold sign-off.
pub fn pad_pulse(nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &mut RoutingResult) {
    if !lib.dff_pulse {
        return;
    }
    rt.cell_pad.clear();
    // macro outputs launch on the fall: far away, so only flop pairs count
    let r = analyze(nl, lib, pl, rt, Some(1), 1 << 20);
    let mut need: HashMap<(u32, &'static str), i32> = HashMap::new();
    let mut all: HashMap<(u32, &'static str), i32> = HashMap::new();
    for p in &r.all_pairs {
        let e = all.entry((p.to, p.port)).or_insert(i32::MAX);
        *e = (*e).min(p.slack);
    }
    for (k, slack) in &all {
        if *slack < PAD_TARGET {
            need.insert(*k, PAD_TARGET - slack);
        }
    }
    let types: HashMap<u32, &str> = nl.cells.iter().map(|c| (c.id, c.cell_type.as_str())).collect();
    let max = crate::celllib::seq::PULSE_PAD_MAX as i32;
    let (mut padded, mut short, mut sum, mut macro_pins) = (0, 0, 0i64, 0);
    for ((to, port), n) in need {
        if !types.get(&to).map_or(false, |t| t.contains("DFF")) {
            macro_pins += 1;
            continue;
        }
        let k = if port == "E" { 1 } else { 0 };
        let v = n.min(max);
        rt.cell_pad.entry(to).or_insert([0, 0])[k] = v as u32;
        padded += 1;
        sum += v as i64;
        if n > max {
            short += 1;
        }
    }
    let after = analyze(nl, lib, pl, rt, Some(1), 1 << 20);
    println!(
        "PAD (pulsed latches): {} capture pins padded ({} rt total), {} need more than {} rt, {} macro capture pins below target; flop-launched pairs: worst slack {} -> {}, violating {} -> {}",
        padded,
        sum,
        short,
        max,
        macro_pins,
        r.worst.as_ref().map_or(0, |w| w.slack),
        after.worst.as_ref().map_or(0, |w| w.slack),
        r.violating.len(),
        after.violating.len()
    );
}

/// The hold problem of a routed (or partly routed) design as JSON
/// (`diag.hold_dump`): what `analyze` works on, with the routed wire delay and
/// the pin-to-pin distance of every connection, so that wire-delay models and
/// clock routes can be compared offline (docs/hold_pad.md).
///
/// * `seq`: [cell, type, clock arrival, C pin routed, x, y, z, distance of the C pin from the clock driver]
/// * `launch`: [cell, Q net, earliest clock-to-Q (hold), launches on the fall, clock-to-Q (setup)]
/// * `caps`: [cell, port, net, hold, wire delay, routed, |dx|+|dz| from the net's driver pin, |dy|, setup]
/// * `edges`: [input net, output net, library delay, wire delay, routed, |dx|+|dz|, |dy|, cell]
/// * `nets`: [net, sinks, half perimeter of its pins]
/// * `reps`: per routed repeater [net, the repeater before it on the way from the driver or -1, delay]
/// * `outs`: per output-port sink [net, port, wire delay, routed, last repeater]
///
/// The last field of a `seq`, `caps`, `edges` and `outs` row is the last repeater on the way to that pin
/// (an index into `reps`, -1 for none): the chain of parents is the pin's whole wire.
pub fn dump(nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &RoutingResult, path: &str) -> std::io::Result<()> {
    use serde_json::json;
    let arr = net_cell_arrivals(rt);
    let (last_rep, reps) = rep_chains(rt);
    let ctype: HashMap<u32, &str> = nl.cells.iter().map(|c| (c.id, c.cell_type.as_str())).collect();
    let pin = |cid: u32, port: &str| -> Option<Pos3> {
        let p = lib.get(ctype.get(&cid)?)?.ports.iter().find(|p| p.name == port)?.position;
        Some(*pl.cell_positions.get(&cid)? + p)
    };
    let end = |cid: u32, port: &str| -> Option<Pos3> {
        if cid == u32::MAX {
            pl.port_positions.get(port).copied()
        } else {
            pin(cid, port)
        }
    };
    let mut drv: HashMap<NetId, Pos3> = HashMap::new();
    let mut nets = Vec::new();
    for n in &nl.nets {
        let d = n.driver.as_ref().and_then(|(c, p)| end(*c, p));
        if let Some(d) = d {
            drv.insert(n.id, d);
        }
        let pts: Vec<Pos3> = d.into_iter().chain(n.sinks.iter().filter_map(|(c, p)| end(*c, p))).collect();
        let span = |f: fn(&Pos3) -> i32| pts.iter().map(f).max().unwrap_or(0) - pts.iter().map(f).min().unwrap_or(0);
        nets.push(json!([n.id, n.sinks.len(), span(|p| p.x) + span(|p| p.z)]));
    }
    // routed wire delay, whether the pin is on a routed wire, distance from the driver pin
    let conn = |net: NetId, at: Option<Pos3>| -> (i32, bool, i32, i32, i32) {
        let w = at.and_then(|p| arr.get(&net).and_then(|m| m.get(&p)).copied());
        let (dxz, dy) = match (drv.get(&net), at) {
            (Some(d), Some(p)) => ((d.x - p.x).abs() + (d.z - p.z).abs(), (d.y - p.y).abs()),
            _ => (0, 0),
        };
        let last = at.and_then(|p| last_rep.get(&net).and_then(|m| m.get(&p)).copied()).unwrap_or(-1);
        (w.unwrap_or(0), w.is_some(), dxz, dy, last)
    };
    let (mut seq, mut launch, mut caps_out, mut edges) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut clocks: HashSet<NetId> = HashSet::new();
    for c in &nl.cells {
        let Some(def) = lib.get(&c.cell_type) else { continue };
        let net = |p: &str| c.connections.get(p).and_then(|v| v.first()).copied();
        if let Some(caps) = lib.capture_pins(&c.cell_type) {
            if let Some(n) = net("C") {
                clocks.insert(n);
                let at = pin(c.id, "C");
                let (w, routed, dxz, dy, last) = conn(n, at);
                let o = pl.cell_positions.get(&c.id).copied().unwrap_or(Pos3::new(0, 0, 0));
                seq.push(json!([c.id, c.cell_type, w, routed, o.x, o.y, o.z, dxz + dy, last]));
            }
            let pad = rt.cell_pad.get(&c.id).copied().unwrap_or([0, 0]);
            for (port, setup, hold) in caps {
                if let Some(n) = net(&port) {
                    let (w, routed, dxz, dy, last) = conn(n, pin(c.id, &port));
                    caps_out.push(json!([c.id, port, n, hold - pad_of(&pad, &port), w, routed, dxz, dy, setup, last]));
                }
            }
            if let Some(q) = net("Q") {
                let fall = lib.dff_fall && matches!(c.cell_type.as_str(), "$_DFF_P_" | "$_DFFE_PP_");
                launch.push(json!([c.id, q, def.delay_ticks, fall, def.delay_ticks]));
            }
            if lib.macros.contains_key(&c.cell_type) {
                let c2q = lib.macro_out_min(&c.cell_type);
                for p in def.ports.iter().filter(|p| p.direction == PortDirection::Output) {
                    if let Some(q) = net(&p.name) {
                        launch.push(json!([c.id, q, c2q, true, def.delay_ticks]));
                    }
                }
            }
            continue;
        }
        let Some(out) = def.ports.iter().find(|p| p.direction == PortDirection::Output).and_then(|p| net(&p.name)) else {
            continue;
        };
        for p in def.ports.iter().filter(|p| p.direction == PortDirection::Input) {
            if let Some(n) = net(&p.name) {
                let (w, routed, dxz, dy, last) = conn(n, pin(c.id, &p.name));
                edges.push(json!([n, out, def.delay_ticks, w, routed, dxz, dy, c.id, last]));
            }
        }
    }
    let in_nets: Vec<NetId> = nl
        .nets
        .iter()
        .filter(|n| n.driver.as_ref().map_or(false, |d| d.0 == u32::MAX) && !clocks.contains(&n.id))
        .map(|n| n.id)
        .collect();
    let mut outs = Vec::new();
    for n in &nl.nets {
        for (cid, port) in n.sinks.iter().filter(|s| s.0 == u32::MAX) {
            let (w, routed, _, _, last) = conn(n.id, end(*cid, port));
            outs.push(json!([n.id, port, w, routed, last]));
        }
    }
    let mut clock_nets: Vec<NetId> = clocks.into_iter().collect();
    clock_nets.sort_unstable();
    let v = json!({
        "consts": {
            "hold": HOLD, "margin": MARGIN, "min_high": super::clocked::MIN_HIGH, "setup": super::clocked::SETUP,
            "macro_min_high": lib.macro_min_high(), "dff_fall": lib.dff_fall, "dff_pulse": lib.dff_pulse,
            "macros": lib.macros.len(),
        },
        "route": { "wires": rt.wires.len(), "repeaters": rt.repeaters.len(), "failed_nets": rt.stats.failed_nets },
        "clock_nets": clock_nets,
        "seq": seq, "launch": launch, "caps": caps_out, "edges": edges, "in_nets": in_nets, "nets": nets,
        "reps": reps, "outs": outs,
    });
    std::fs::write(path, serde_json::to_string(&v)?)
}

/// Per net, the last repeater on the way from the driver to every routed cell (an index into
/// `rt.repeaters`, -1 before the first), and per repeater [net, the repeater before it, delay].
/// Walks the wires as `net_cell_arrivals` does, so a cell reached two ways keeps the later one.
pub(crate) fn rep_chains(rt: &RoutingResult) -> (HashMap<NetId, HashMap<Pos3, i32>>, Vec<[i64; 3]>) {
    let idx: HashMap<Pos3, usize> = rt.repeaters.iter().enumerate().map(|(i, r)| (r.pos, i)).collect();
    let mut reps: Vec<[i64; 3]> = rt.repeaters.iter().map(|r| [-1, -1, r.delay as i64]).collect();
    let mut by_net: HashMap<NetId, Vec<&crate::router::Wire>> = HashMap::new();
    for w in &rt.wires {
        by_net.entry(w.net_id).or_default().push(w);
    }
    let mut out: HashMap<NetId, HashMap<Pos3, i32>> = HashMap::new();
    for (net, wires) in &by_net {
        // cell -> (arrival, last repeater)
        let mut m: HashMap<Pos3, (i32, i32)> = HashMap::new();
        for _ in 0..=wires.len() {
            let mut changed = false;
            for w in wires {
                let (mut t, mut last) = w.path.first().and_then(|p| m.get(p)).copied().unwrap_or((0, -1));
                for (i, c) in w.path.iter().enumerate() {
                    let r = if i > 0 { idx.get(c).copied() } else { None };
                    if let Some(r) = r {
                        t += rt.repeaters[r].delay as i32;
                    }
                    let e = m.entry(*c).or_insert((-1, -1));
                    if e.0 < t {
                        if let Some(r) = r {
                            reps[r] = [*net as i64, last as i64, rt.repeaters[r].delay as i64];
                        }
                        *e = (t, r.map_or(last, |r| r as i32));
                        changed = true;
                    }
                    if let Some(r) = r {
                        last = r as i32;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        out.insert(*net, m.into_iter().map(|(p, (_, l))| (p, l)).collect());
    }
    (out, reps)
}

/// Pin names as `&'static str` (flops use literals; macro pin names are
/// interned once per distinct name).
fn intern(s: &str) -> &'static str {
    use std::sync::{Mutex, OnceLock};
    static SET: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut set = SET.get_or_init(|| Mutex::new(HashSet::new())).lock().unwrap();
    if let Some(v) = set.get(s) {
        return v;
    }
    let v: &'static str = Box::leak(s.to_string().into_boxed_str());
    set.insert(v);
    v
}

/// Shortest path from any source net to every flop D/E pin: (delay, gates).
fn min_paths(
    src: impl Iterator<Item = NetId>,
    fwd: &HashMap<NetId, Vec<(NetId, i32)>>,
    ends: &Ends,
) -> HashMap<(u32, &'static str), (i32, u32)> {
    let mut dist: HashMap<NetId, i32> = HashMap::new();
    let mut heap = BinaryHeap::new();
    for q in src {
        dist.insert(q, 0);
        heap.push(Reverse((0i32, 0u32, q)));
    }
    let mut best: HashMap<(u32, &'static str), (i32, u32)> = HashMap::new();
    while let Some(Reverse((t, g, n))) = heap.pop() {
        if dist[&n] < t {
            continue;
        }
        for (to, port, w) in ends.get(&n).map(|v| v.as_slice()).unwrap_or(&[]) {
            let e = best.entry((*to, *port)).or_insert((i32::MAX, 0));
            if t + w < e.0 {
                *e = (t + w, g);
            }
        }
        for (m, d) in fwd.get(&n).map(|v| v.as_slice()).unwrap_or(&[]) {
            let nt = t + d;
            if dist.get(m).map_or(true, |x| nt < *x) {
                dist.insert(*m, nt);
                heap.push(Reverse((nt, g + 1, *m)));
            }
        }
    }
    best
}

pub fn print(r: &HoldReport, label: &str) {
    let mut h = [0usize; 6];
    for v in &r.violating {
        h[[-10, -50, -100, -200, -300].iter().position(|&b| v.slack >= b).unwrap_or(5)] += 1;
    }
    println!(
        "HOLD ({}): {} of {} flop pairs violate; {} of {} capturing flops; worst slack {}; violating by slack 0..-10/-50/-100/-200/-300/worse: {:?}; all by slack <0/8/16/32/64/more: {:?}; worst pair {}",
        label,
        r.violating.len(),
        r.pairs,
        r.violating_endpoints,
        r.endpoints,
        r.worst.as_ref().map_or("n/a".into(), |v| v.slack.to_string()),
        h,
        r.near,
        r.worst.as_ref().map_or(String::new(), |v| format!(
            "{}->{}.{} path {} rt ({} gates), clk {}->{}",
            v.from,
            v.to,
            v.port,
            v.data_delay,
            v.gates,
            r.clk_arr.get(&v.from).copied().unwrap_or(0),
            r.clk_arr.get(&v.to).copied().unwrap_or(0)
        ))
    );
    let rest = r.violating.iter().filter(|v| v.slack >= 0).count();
    if rest > 0 {
        println!(
            "HOLD ({}): {} of the violating pairs have slack >= 0 but less than the delay of a slowed repeater upstream of the pin, which must be at rest when new data reaches it (docs/hold_pad.md section 2.2)",
            label, rest
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// counter4 with the falling-edge-launch flops, placed and routed on defaults.
    fn built() -> (Netlist, CellLibrary, Placement, RoutingResult) {
        let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string("examples/counter4_synth.json").unwrap()).unwrap();
        let lib = CellLibrary::for_netlist(&nl).with_dff_fall();
        let pl = crate::placer::place(&nl, &lib, &Default::default()).unwrap();
        let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
        assert_eq!(rt.stats.failed_nets, 0);
        (nl, lib, pl, rt)
    }

    /// Each data repeater of a real route in turn is slowed to 4 rt, as a glitch filter. Every
    /// pin whose slack that moves is behind it and needs 4 rt of slack (`HoldPair::rest`); a pair
    /// with less violates although its slack is not negative, and the planned high time and
    /// input delay clear it at any margin. At the default margin the plan is what it was.
    #[test]
    fn a_pin_behind_a_slowed_repeater_needs_its_delay_as_slack() {
        let (nl, lib, pl, mut rt) = built();
        let clocks: HashSet<NetId> = nl
            .cells
            .iter()
            .filter(|c| lib.is_seq(&c.cell_type))
            .filter_map(|c| c.connections.get("C").and_then(|v| v.first()).copied())
            .collect();
        let plain = analyze(&nl, &lib, &pl, &rt, Some(1), 0);
        assert!(plain.pairs > 0 && plain.all_pairs.iter().all(|p| p.rest == 0));
        assert_eq!((plain.rest_fall, plain.in_rest), (0, 0));
        let slack = |r: &HoldReport| -> HashMap<(u32, u32, &'static str), i32> {
            r.all_pairs.iter().map(|p| ((p.from, p.to, p.port), p.slack)).collect()
        };
        let s0 = slack(&plain);
        let (mut tried, mut behind, mut short, mut bound) = (0, 0, 0, 0);
        for i in 0..rt.repeaters.len() {
            let pos = rt.repeaters[i].pos;
            if rt.wires.iter().any(|w| clocks.contains(&w.net_id) && w.path.contains(&pos)) {
                continue;
            }
            tried += 1;
            rt.repeaters[i].delay = 4;
            rt.filters.insert(pos);
            let r = analyze(&nl, &lib, &pl, &rt, Some(1), 0);
            for p in &r.all_pairs {
                assert!(p.rest == 0 || p.rest == 4, "repeater {}: rest {}", i, p.rest);
                // a pair whose shortest path crosses the repeater is behind it
                if p.slack != s0[&(p.from, p.to, p.port)] {
                    assert_eq!(p.rest, 4, "repeater {}: pair {}->{}.{} moved without a rest", i, p.from, p.to, p.port);
                }
                assert_eq!(r.violating.iter().any(|v| (v.from, v.to, v.port) == (p.from, p.to, p.port)), p.slack < p.rest);
                behind += (p.rest > 0) as usize;
                short += (p.slack >= 0 && p.slack < p.rest) as usize;
            }
            let need = r.all_pairs.iter().filter(|p| p.rest > 0).map(|p| p.rest - p.slack).max().unwrap_or(0);
            assert_eq!(r.rest_fall, need.max(0), "repeater {}", i);
            // the least high time that leaves no pair short, and no less
            let high = r.worst_fall.map_or(0, |s| -s).max(r.rest_fall);
            assert!(r.high_for(0) >= high && r.apply_for(0) >= r.in_rest);
            assert!(analyze(&nl, &lib, &pl, &rt, Some(1), high).violating.is_empty(), "repeater {}: high {}", i, high);
            if high > 0 {
                assert!(!analyze(&nl, &lib, &pl, &rt, Some(1), high - 1).violating.is_empty(), "repeater {}: high {}", i, high - 1);
            }
            bound += (r.rest_fall > r.worst_fall.map_or(0, |s| -s)) as usize;
            // the default margin already leaves more than any repeater's delay
            assert_eq!(r.high_for(MARGIN), r.worst_fall.map_or(0, |s| MARGIN - s).max(crate::sim::clocked::MIN_HIGH));
            rt.repeaters[i].delay = 1;
            rt.filters.remove(&pos);
        }
        assert!(tried > 0 && behind > 0, "{} data repeaters, {} pairs behind one", tried, behind);
        println!(
            "HOLD|rest|{} data repeaters slowed in turn: {} pairs behind one, {} of them short of 4 rt with slack >= 0 at high 0; the rest sets the high time in {} cases",
            tried, behind, short, bound
        );
    }
}
