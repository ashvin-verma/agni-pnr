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
    /// data arrival - clock arrival - HOLD; negative = violation
    pub slack: i32,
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
    let mut rep = HoldReport::default();
    // net -> [(next net, delay)], net -> [(flop, port, wire delay)]
    let mut fwd: HashMap<NetId, Vec<(NetId, i32)>> = HashMap::new();
    let mut ends: HashMap<NetId, Vec<(u32, &'static str, i32)>> = HashMap::new();
    let mut flops: Vec<(u32, NetId, i32)> = Vec::new();
    for c in &nl.cells {
        let Some(def) = lib.get(&c.cell_type) else { continue };
        let conn = |p: &str| c.connections.get(p).and_then(|v| v.first()).copied();
        if c.cell_type.contains("DFF") {
            if let Some(n) = conn("C") {
                rep.clk_arr.insert(c.id, wd(n, pin(c.id, &c.cell_type, "C")));
            }
            for port in ["D", "E"] {
                if let Some(n) = conn(port) {
                    let w = wd(n, pin(c.id, &c.cell_type, port));
                    ends.entry(n).or_default().push((c.id, port, w));
                }
            }
            if let Some(q) = conn("Q") {
                // only `$_DFF_P_` has a falling-edge-launch variant
                let off = if c.cell_type == "$_DFF_P_" { launch_offset } else { 0 };
                flops.push((c.id, q, def.delay_ticks as i32 + off));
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
                let w = wd(n, pin(c.id, &c.cell_type, &p.name));
                fwd.entry(n).or_default().push((out, w + d));
            }
        }
    }
    rep.endpoints = flops.len();
    for (fid, q, c2q) in &flops {
        let launch = rep.clk_arr.get(fid).copied().unwrap_or(0) + c2q;
        let mut dist: HashMap<NetId, i32> = HashMap::new();
        let mut heap = BinaryHeap::new();
        dist.insert(*q, 0);
        heap.push(Reverse((0i32, 0u32, *q)));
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
        rep.pairs += best.len();
        for ((to, port), (t, g)) in best {
            let slack = launch + t - rep.clk_arr.get(&to).copied().unwrap_or(0) - HOLD;
            if slack < 0 {
                rep.violating.push(HoldPair { from: *fid, to, port, slack, data_delay: t, gates: g });
            }
        }
    }
    rep.violating_endpoints = rep.violating.iter().map(|v| v.to).collect::<HashSet<_>>().len();
    rep.violating.sort_by_key(|p| (p.slack, p.from, p.to));
    rep
}

pub fn print(r: &HoldReport, label: &str) {
    let mut h = [0usize; 6];
    for v in &r.violating {
        h[[-10, -50, -100, -200, -300].iter().position(|&b| v.slack >= b).unwrap_or(5)] += 1;
    }
    println!(
        "HOLD ({}): {} of {} flop pairs violate; {} of {} capturing flops; worst slack {}; pairs by slack 0..-10/-50/-100/-200/-300/worse: {:?}",
        label,
        r.violating.len(),
        r.pairs,
        r.violating_endpoints,
        r.endpoints,
        r.violating.first().map_or(0, |v| v.slack),
        h
    );
}
