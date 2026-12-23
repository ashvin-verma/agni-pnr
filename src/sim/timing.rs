//! Setup-path breakdown of the routed design (`AGNI_TIMING=N`): the worst N
//! endpoints split into skew, clk->Q, gates and wire repeaters, plus the
//! period floor of removing each part. Same model as `clocked::sta`.

use super::clocked::{net_cell_arrivals_late, SETUP};
use crate::celllib::{CellLibrary, PortDirection, Pos3};
use crate::netlist::{NetId, Netlist};
use crate::placer::Placement;
use crate::router::RoutingResult;
use std::collections::HashMap;

const NONE: i32 = i32::MIN / 4;
/// Cells one repeater can span: 15 dust + the repeater itself.
const SPAN: i32 = 16;

#[derive(Clone, Copy, PartialEq)]
enum WireModel {
    Routed,
    /// Manhattan distance / SPAN (floor of any route at this placement)
    Ideal,
    Zero,
}

struct Arc {
    net: NetId,
    sink: Option<Pos3>,
    /// the driver's pin
    src: Option<Pos3>,
    routed: i32,
    dist: i32,
}

struct Node {
    delay: i32,
    out: NetId,
    ins: Vec<Arc>,
}

struct End {
    cell: u32,
    arc: Arc,
    clk: i32,
}

/// Breakdown of one endpoint's worst path (rt).
#[derive(Debug, Clone)]
pub struct Path {
    pub total: i32,
    pub from: u32,
    /// `u32::MAX` for an output port
    pub to: u32,
    pub clk_from: i32,
    pub clk_to: i32,
    pub gates: i32,
    pub n_gates: usize,
    pub wire: i32,
    pub dist: i32,
    /// (net, wire delay, distance) from the endpoint back to the flop
    pub nets: Vec<(NetId, i32, i32)>,
    /// (driver pin, sink pin) of each entry of `nets`
    pub pins: Vec<(Option<Pos3>, Option<Pos3>)>,
}

fn setup(cell: u32) -> i32 {
    if cell == u32::MAX { 1 } else { SETUP }
}

impl Path {
    fn setup(&self) -> i32 {
        setup(self.to)
    }
}

impl End {
    fn setup(&self) -> i32 {
        setup(self.cell)
    }
}

pub struct Graph {
    /// topological order
    nodes: Vec<Node>,
    ends: Vec<End>,
    /// flop id, Q net, clk->Q, clock arrival
    flops: Vec<(u32, NetId, i32, i32)>,
    missing: usize,
    /// driver of every net: "type#cell id" (report only)
    driver_name: HashMap<NetId, String>,
}

impl Graph {
    pub fn build(nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &RoutingResult) -> Graph {
        let arr = net_cell_arrivals_late(rt);
        let mut missing = 0;
        let drivers: HashMap<NetId, &(u32, String)> =
            nl.nets.iter().filter_map(|n| n.driver.as_ref().map(|d| (n.id, d))).collect();
        let cells: HashMap<u32, &crate::netlist::Cell> = nl.cells.iter().map(|c| (c.id, c)).collect();
        let pin = |cid: u32, port: &str| -> Option<Pos3> {
            if cid == u32::MAX {
                return pl.port_positions.get(port).copied();
            }
            let p = lib.get(&cells.get(&cid)?.cell_type)?.ports.iter().find(|p| p.name == port)?.position;
            Some(*pl.cell_positions.get(&cid)? + p)
        };
        let mut arc = |net: NetId, cid: u32, port: &str| -> Arc {
            let at = pin(cid, port);
            let src = drivers.get(&net).and_then(|(c, p)| pin(*c, p));
            let routed = at.and_then(|p| arr.get(&net)?.get(&p).copied());
            missing += routed.is_none() as usize;
            let dist = match (src, at) {
                (Some(a), Some(b)) => (a.x - b.x).abs() + (a.z - b.z).abs(),
                _ => 0,
            };
            Arc { net, sink: at, src, routed: routed.unwrap_or(0), dist }
        };
        let (mut nodes, mut ends, mut flops) = (Vec::new(), Vec::new(), Vec::new());
        for c in &nl.cells {
            let Some(def) = lib.get(&c.cell_type) else { continue };
            let conn = |p: &str| c.connections.get(p).and_then(|v| v.first()).copied();
            if let Some(caps) = lib.capture_pins(&c.cell_type) {
                let clk = conn("C").map_or(0, |n| arc(n, c.id, "C").routed);
                for (port, _, _) in caps {
                    if let Some(n) = conn(&port) {
                        ends.push(End { cell: c.id, arc: arc(n, c.id, &port), clk });
                    }
                }
                // flops: Q; macros: every RD output (delay = access)
                for p in def.ports.iter().filter(|p| p.direction == PortDirection::Output) {
                    if let Some(q) = conn(&p.name) {
                        flops.push((c.id, q, def.delay_ticks as i32, clk));
                    }
                }
                continue;
            }
            let out = def.ports.iter().find(|p| p.direction == PortDirection::Output).and_then(|p| conn(&p.name));
            let Some(out) = out else { continue };
            let ins = def
                .ports
                .iter()
                .filter(|p| p.direction == PortDirection::Input)
                .filter_map(|p| conn(&p.name).map(|n| arc(n, c.id, &p.name)))
                .collect();
            nodes.push(Node { delay: def.delay_ticks as i32, out, ins });
        }
        for n in &nl.nets {
            for (cid, port) in &n.sinks {
                if *cid == u32::MAX {
                    ends.push(End { cell: u32::MAX, arc: arc(n.id, *cid, port), clk: 0 });
                }
            }
        }
        // topological order
        let by_out: HashMap<NetId, usize> = nodes.iter().enumerate().map(|(i, n): (usize, &Node)| (n.out, i)).collect();
        let mut seen = vec![false; nodes.len()];
        let mut order = Vec::new();
        for r in 0..nodes.len() {
            if std::mem::replace(&mut seen[r], true) {
                continue;
            }
            let mut st = vec![(r, 0usize)];
            while let Some((i, k)) = st.pop() {
                let Some(a) = nodes[i].ins.get(k) else {
                    order.push(i);
                    continue;
                };
                st.push((i, k + 1));
                if let Some(&j) = by_out.get(&a.net) {
                    if !std::mem::replace(&mut seen[j], true) {
                        st.push((j, 0));
                    }
                }
            }
        }
        let mut slots: Vec<Option<Node>> = nodes.into_iter().map(Some).collect();
        let nodes = order.into_iter().filter_map(|i| slots[i].take()).collect();
        let driver_name = nl
            .nets
            .iter()
            .filter_map(|n| {
                let (cid, port) = n.driver.as_ref()?;
                let t = if *cid == u32::MAX { format!("port {}", port) } else { format!("{}#{}", cells.get(cid)?.cell_type, cid) };
                Some((n.id, t))
            })
            .collect();
        Graph { nodes, ends, flops, missing, driver_name }
    }

    /// Worst register-launched path per endpoint, worst first. `total` =
    /// clk_from - clk_to + clk->Q + gates + wires + setup; output ports
    /// count the sample lead (1) as setup and have no capture clock.
    fn run(&self, wire: WireModel, skew: bool, gate: bool) -> Vec<Path> {
        self.run_w(
            &|a: &Arc| match wire {
                WireModel::Routed => a.routed,
                WireModel::Ideal => a.dist / SPAN,
                WireModel::Zero => 0,
            },
            skew,
            gate,
        )
    }

    /// Worst paths with the routed wire delays (skew and gate delays
    /// included), each arc's delay passed through `f(net, sink pin, routed
    /// delay)`: what the period would be with some arcs routed differently
    /// (`sim::walls`).
    pub fn paths_with(&self, f: &dyn Fn(NetId, Option<Pos3>, i32) -> i32) -> Vec<Path> {
        self.run_w(&|a: &Arc| f(a.net, a.sink, a.routed), true, true)
    }

    fn run_w(&self, w: &dyn Fn(&Arc) -> i32, skew: bool, gate: bool) -> Vec<Path> {
        // net -> (arrival, driving node or None for a flop, flop index)
        let mut at: HashMap<NetId, (i32, Option<usize>, usize)> = HashMap::new();
        for (i, (_, q, c2q, clk)) in self.flops.iter().enumerate() {
            at.insert(*q, (c2q + if skew { *clk } else { 0 }, None, i));
        }
        let mut pred = vec![usize::MAX; self.nodes.len()];
        for (i, n) in self.nodes.iter().enumerate() {
            let mut best = NONE;
            for (k, a) in n.ins.iter().enumerate() {
                if let Some(v) = at.get(&a.net) {
                    if v.0 + w(a) > best {
                        best = v.0 + w(a);
                        pred[i] = k;
                    }
                }
            }
            if best > NONE {
                at.insert(n.out, (best + if gate { n.delay } else { 0 }, Some(i), 0));
            }
        }
        let mut out = Vec::new();
        for e in &self.ends {
            let Some(v) = at.get(&e.arc.net) else { continue };
            let clk_to = if skew { e.clk } else { 0 };
            let mut p = Path {
                total: 0,
                from: 0,
                to: e.cell,
                clk_from: 0,
                clk_to,
                gates: 0,
                n_gates: 0,
                wire: w(&e.arc),
                dist: e.arc.dist,
                nets: vec![(e.arc.net, w(&e.arc), e.arc.dist)],
                pins: vec![(e.arc.src, e.arc.sink)],
            };
            p.total = v.0 + w(&e.arc) + p.setup() - clk_to;
            let mut net = e.arc.net;
            loop {
                let (_, node, fi) = at[&net];
                let Some(i) = node else {
                    p.from = self.flops[fi].0;
                    p.clk_from = if skew { self.flops[fi].3 } else { 0 };
                    break;
                };
                let a = &self.nodes[i].ins[pred[i]];
                p.gates += if gate { self.nodes[i].delay } else { 0 };
                p.n_gates += 1;
                p.wire += w(a);
                p.dist += a.dist;
                p.nets.push((a.net, w(a), a.dist));
                p.pins.push((a.src, a.sink));
                net = a.net;
            }
            out.push(p);
        }
        out.sort_by_key(|p| (-p.total, p.to, p.from));
        out
    }

    /// Replace the wire delays of one (non-clock) net after a re-route.
    pub fn set_net(&mut self, net: NetId, arr: &HashMap<Pos3, i32>) {
        let arcs = self.nodes.iter_mut().flat_map(|n| n.ins.iter_mut());
        for a in arcs.chain(self.ends.iter_mut().map(|e| &mut e.arc)) {
            if a.net == net {
                if let Some(v) = a.sink.and_then(|p| arr.get(&p)) {
                    a.routed = *v;
                }
            }
        }
    }

    /// Worst total, the sum of squared endpoint totals above `floor`, and
    /// every register-launched (net, sink pin) arc as (slack against the
    /// worst total, wire delay, distance).
    pub fn eval(&self, floor: i32) -> (i32, f64, HashMap<(NetId, Pos3), (i32, i32, i32)>) {
        let mut at: HashMap<NetId, i32> = HashMap::new();
        for (_, q, c2q, clk) in &self.flops {
            at.insert(*q, c2q + clk);
        }
        for n in &self.nodes {
            if let Some(b) = n.ins.iter().filter_map(|a| at.get(&a.net).map(|v| v + a.routed)).max() {
                at.insert(n.out, b + n.delay);
            }
        }
        let (mut worst, mut cost) = (0, 0.0);
        for e in &self.ends {
            let Some(v) = at.get(&e.arc.net) else { continue };
            let t = v + e.arc.routed + e.setup() - e.clk;
            worst = worst.max(t);
            cost += (t - floor).max(0) as f64 * (t - floor).max(0) as f64;
        }
        let mut req: HashMap<NetId, i32> = HashMap::new();
        let mut out = HashMap::new();
        let mut arc = |a: &Arc, r: i32, req: &mut HashMap<NetId, i32>| {
            let Some(v) = at.get(&a.net) else { return };
            let m = req.entry(a.net).or_insert(i32::MAX);
            *m = (*m).min(r - a.routed);
            if let Some(p) = a.sink {
                out.insert((a.net, p), (r - a.routed - v, a.routed, a.dist));
            }
        };
        for e in &self.ends {
            arc(&e.arc, worst + e.clk - e.setup(), &mut req);
        }
        for n in self.nodes.iter().rev() {
            if let Some(&r) = req.get(&n.out) {
                for a in &n.ins {
                    arc(a, r - n.delay, &mut req);
                }
            }
        }
        (worst, cost, out)
    }

    /// For every marked (net, sink pin): the most marked pins on one combinational path through it,
    /// itself included.
    pub fn chains(&self, marked: &std::collections::HashSet<(NetId, Pos3)>) -> HashMap<(NetId, Pos3), usize> {
        let on = |a: &Arc| a.sink.map_or(false, |p| marked.contains(&(a.net, p))) as usize;
        // most marked pins on a path from a register to the net, and from the net to a register
        let (mut up, mut down): (HashMap<NetId, usize>, HashMap<NetId, usize>) = Default::default();
        for n in &self.nodes {
            let m = n.ins.iter().map(|a| up.get(&a.net).copied().unwrap_or(0) + on(a)).max().unwrap_or(0);
            up.insert(n.out, m);
        }
        let mut out = HashMap::new();
        for e in &self.ends {
            let d = down.entry(e.arc.net).or_insert(0);
            *d = (*d).max(on(&e.arc));
        }
        for n in self.nodes.iter().rev() {
            let below = down.get(&n.out).copied().unwrap_or(0);
            for a in &n.ins {
                let d = down.entry(a.net).or_insert(0);
                *d = (*d).max(below + on(a));
                if on(a) == 1 {
                    out.insert((a.net, a.sink.unwrap()), up.get(&a.net).copied().unwrap_or(0) + 1 + below);
                }
            }
        }
        for e in self.ends.iter().filter(|e| on(&e.arc) == 1) {
            out.insert((e.arc.net, e.arc.sink.unwrap()), up.get(&e.arc.net).copied().unwrap_or(0) + 1);
        }
        out
    }

    pub fn report(&self, high: i32, n: usize) {
        let worst = self.run(WireModel::Routed, true, true);
        println!(
            "TIMING: {} gates, {} endpoints, {} pins without a routed arrival; high {}",
            self.nodes.len(),
            worst.len(),
            self.missing,
            high
        );
        for (i, p) in worst.iter().take(n).enumerate() {
            let mut big = p.nets.clone();
            big.sort_by_key(|x| -x.1);
            let big: Vec<String> = big.iter().take(4).map(|(n, w, d)| format!("{}:{}rt/{}b", n, w, d)).collect();
            println!(
                "TIMING #{:2} {:4} = high {} + skew {} ({}-{}) + c2q {} + gates {} ({}) + wire {} (dist {}, {:.1} b/rt) + setup {}; cells {}->{}; big nets {}",
                i,
                p.total + high,
                high,
                p.clk_from - p.clk_to,
                p.clk_from,
                p.clk_to,
                p.total - (p.clk_from - p.clk_to) - p.gates - p.wire - p.setup(),
                p.gates,
                p.n_gates,
                p.wire,
                p.dist,
                p.dist as f64 / p.wire.max(1) as f64,
                p.setup(),
                p.from,
                p.to as i32,
                big.join(" ")
            );
        }
        // the worst path hop by hop, launch first: driver, pins, wire
        if let Some(p) = worst.first() {
            let (mut zero, mut one) = (0, 0);
            for ((net, w, d), (src, sink)) in p.nets.iter().zip(&p.pins).rev() {
                zero += (*w == 0) as usize;
                one += (*w == 1) as usize;
                let xz = |q: &Option<Pos3>| q.map_or("?".to_string(), |q| format!("{},{},{}", q.x, q.y, q.z));
                let (dx, dz) = match (src, sink) {
                    (Some(a), Some(b)) => (b.x - a.x, b.z - a.z),
                    _ => (0, 0),
                };
                println!(
                    "TIMING hop net {:5} {:16} {} -> {}  dx {:4} dz {:4}  dist {:3}  wire {} rt",
                    net,
                    self.driver_name.get(net).map_or("?", |s| s.as_str()),
                    xz(src),
                    xz(sink),
                    dx,
                    dz,
                    d,
                    w
                );
            }
            println!("TIMING worst path: {} hops, {} with 0 rt of wire, {} with 1 rt", p.nets.len(), zero, one);
        }
        let k = worst.len().min(n).max(1);
        let mean = |f: &dyn Fn(&Path) -> i32| worst.iter().take(k).map(|p| f(p) as f64).sum::<f64>() / k as f64;
        println!(
            "TIMING mean of worst {}: high {} skew {:.1} gates {:.1} ({:.1}) wire {:.1} (dist {:.0})",
            k,
            high,
            mean(&|p| p.clk_from - p.clk_to),
            mean(&|p| p.gates),
            mean(&|p| p.n_gates as i32),
            mean(&|p| p.wire),
            mean(&|p| p.dist)
        );
        let m = |w, s, g| self.run(w, s, g).first().map_or(0, |p| p.total);
        use WireModel::*;
        println!(
            "TIMING floors (raw period over all endpoints): now {} | high=0 {} | zero skew {} | zero skew, high=0 {} | wire at dist/{} {} | wire at dist/{}, zero skew, high=0 {} | zero wire {} | zero gate delay {} | gates only {}",
            m(Routed, true, true) + high,
            m(Routed, true, true),
            m(Routed, false, true) + high,
            m(Routed, false, true),
            SPAN,
            m(Ideal, true, true) + high,
            SPAN,
            m(Ideal, false, true),
            m(Zero, true, true) + high,
            m(Routed, true, false) + high,
            m(Zero, false, true)
        );
    }

    /// Worst flop-to-flop requirement; must equal `sta().reg2reg`.
    pub fn reg2reg(&self) -> i32 {
        let w = self.run(WireModel::Routed, true, true);
        w.iter().filter(|p| p.to != u32::MAX).map(|p| p.total).max().unwrap_or(0)
    }
}
