//! Hold repair on the routed data wires (`signoff.hold_pad`, docs/hold_pad.md).
//!
//! Falling-edge-launch flops meet hold through the clock high time H: Q moves
//! H rt after the edge, the capture pin with the least slack sets H, and H is
//! part of the period (period >= H + reg2reg). On the large designs H is
//! 40-110 rt, because a few hundred pins see their data early against a late
//! clock.
//!
//! This pass delays those paths instead. A routed wire's repeaters run at 1 rt
//! and each may run at up to 4 rt without moving a block. A path that is too
//! early for a capture pin is slowed on the wires along it, from its launch
//! flop on: each wire by what the path still lacks, and never by more than the
//! setup slack of every pin below the repeater allows at the present reg2reg,
//! in2reg, clk2out and in2out. So those four stay as they are and only H comes
//! down. Clock nets, glitch filters and the wires into output ports are left
//! alone.
//!
//! Timing of a raised repeater (delay D): the earliest change passes D rt
//! later (hold). The latest answer of one repeater is 2D - 1 rt (a 1 rt glitch
//! before the final edge is stretched to D rt first, as for the glitch filters
//! of `burn_repair`). Along one wire the stretch happens once: a pulse that
//! left a D-repeater is D wide and passes a repeater of delay <= D unchanged.
//! So the late delay of a wire is the sum of its delays plus (largest raised
//! delay - 1): `clocked::net_cell_arrivals_late`, measured in MCHPRS by
//! `prim_tests::slowed_chain_settles_within_sum_plus_max`. The plan charges
//! every slowed wire the full 3 rt.
//!
//! Both bounds are for a repeater at rest. One that still has a tick pending
//! from the last glitch of the cycle before reads its input when the tick
//! fires, and the old value never shows (`prim_tests::slowed_chain_not_at_rest`).
//! It is at rest whenever a capture pin behind it has its delay as hold slack,
//! so the hold analysis asks that of every such pin (`hold::HoldPair::rest`),
//! and this pass does nothing at a hold margin below 4 rt.

use super::clocked::{net_cell_arrivals, net_cell_arrivals_late, MIN_HIGH, SETUP};
use super::hold::{pad_of, rep_chains};
use crate::celllib::{CellLibrary, PortDirection, Pos3};
use crate::netlist::{NetId, Netlist};
use crate::placer::Placement;
use crate::router::RoutingResult;
use std::cmp::Reverse;
use std::collections::HashMap;

const NEG: i32 = i32::MIN / 4;
const BIG: i32 = 1 << 20;
/// Longest delay of a repeater.
const MAX_DELAY: i32 = 4;
/// Longest stretch of the last glitch on a wire with raised repeaters.
const STRETCH: i32 = MAX_DELAY - 1;

#[derive(Debug, Clone, Default)]
pub struct PadReport {
    /// clock high time the routed design needs (hold margin, macro minimum)
    pub high_before: i32,
    pub high_after: i32,
    /// the least any design may have (MIN_HIGH, macro minimum)
    pub floor: i32,
    pub reg2reg: i32,
    /// pins delayed (capture pins and gate inputs), repeaters raised, rt added over all of them
    pub pins: usize,
    pub repeaters: usize,
    pub added_rt: i64,
    /// capture pins that still need more than the floor
    pub short: usize,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    /// capture pin of a sequential cell (index into `Graph::caps`)
    Cap(u32),
    /// input of a gate: the net of its output, its library delay, and whether the hold
    /// analysis follows it (`hold::analyze` follows the first output of a cell only)
    Gate { out: u32, lib: i32, early: bool },
    /// top-level output port
    Out,
    /// any other pin of a sequential cell: never delayed
    Fixed,
}

/// One pin on a net.
#[derive(Debug, Clone, Copy)]
struct Sink {
    kind: Kind,
    /// wire delay from the driver pin at the earliest and at the latest
    we: i32,
    wl: i32,
    /// last repeater on the way (index into `rt.repeaters`, -1: none)
    last: i32,
}

#[derive(Debug, Clone, Copy)]
struct Cap {
    /// clock arrival at the cell at the earliest and at the latest
    ce: i32,
    cl: i32,
    hold: i32,
    setup: i32,
}

/// The timing graph of the routed design. Nets are indexed as in `Netlist::nets`.
struct Graph {
    ids: Vec<NetId>,
    sinks: Vec<Vec<Sink>>,
    caps: Vec<Cap>,
    /// every gate's input nets before its output net (shorter than `sinks` on a combinational loop)
    order: Vec<u32>,
    /// launch at the driver pin: earliest falling-edge launch (BIG: none), latest register
    /// launch and input change (NEG: none)
    e0: Vec<i32>,
    r0: Vec<i32>,
    i0: Vec<i32>,
    /// clock nets: never touched
    frozen: Vec<bool>,
}

/// Arrival at every net's driver pin: earliest falling-launched change (BIG: none), latest
/// register-launched and input-launched change (NEG: none).
struct Arr {
    e: Vec<i32>,
    r: Vec<i32>,
    i: Vec<i32>,
}

/// What the period is made of: the clock high the hold margin needs and the four setup terms
/// (NEG: no such path).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Meas {
    need: i32,
    r2r: i32,
    i2r: i32,
    c2o: i32,
    i2o: i32,
}

/// One assignment: the worst clock high still needed, extra rt per repeater (index into
/// `rt.repeaters`) and per sink of every net (empty: none).
struct Plan {
    worst: i32,
    x: Vec<(u32, i32)>,
    pads: Vec<Vec<i32>>,
}

/// One gate input with `p` rt more on its wire: what it passes on to the gate's output net.
fn pass(a: &mut Arr, at: (i32, i32, i32), s: &Sink, p: i32, out: u32, lib: i32, early: bool) {
    let st = if p > 0 { STRETCH } else { 0 };
    let o = out as usize;
    if early && at.0 < BIG / 2 {
        a.e[o] = a.e[o].min(at.0 + s.we + p + 1);
    }
    if at.1 > NEG / 2 {
        a.r[o] = a.r[o].max(at.1 + s.wl + p + st + lib);
    }
    if at.2 > NEG / 2 {
        a.i[o] = a.i[o].max(at.2 + s.wl + p + st + lib);
    }
}

impl Graph {
    /// Hold at 1 rt per gate and launch offset 0 as `hold::analyze`, setup as `clocked::sta`.
    fn build(nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &RoutingResult) -> Graph {
        let early = net_cell_arrivals(rt);
        let late = net_cell_arrivals_late(rt);
        let (last_rep, _) = rep_chains(rt);
        let n = nl.nets.len();
        let idx: HashMap<NetId, u32> = nl.nets.iter().enumerate().map(|(i, x)| (x.id, i as u32)).collect();
        let mut g = Graph {
            ids: nl.nets.iter().map(|x| x.id).collect(),
            sinks: vec![Vec::new(); n],
            caps: Vec::new(),
            order: Vec::with_capacity(n),
            e0: vec![BIG; n],
            r0: vec![NEG; n],
            i0: vec![NEG; n],
            frozen: vec![false; n],
        };
        let ctype: HashMap<u32, &str> = nl.cells.iter().map(|c| (c.id, c.cell_type.as_str())).collect();
        let pin = |cid: u32, port: &str| -> Option<Pos3> {
            let t: &str = ctype.get(&cid).copied()?;
            let p = lib.get(t)?.ports.iter().find(|p| p.name == port)?.position;
            Some(*pl.cell_positions.get(&cid)? + p)
        };
        // (earliest wire delay, latest wire delay, last repeater) of a net at a pin
        let at = |net: NetId, p: Option<Pos3>| -> (i32, i32, i32) {
            let f = |m: &HashMap<NetId, HashMap<Pos3, i32>>, d: i32| -> i32 {
                match p {
                    Some(p) => m.get(&net).and_then(|x| x.get(&p)).copied().unwrap_or(d),
                    None => d,
                }
            };
            (f(&early, 0), f(&late, 0), f(&last_rep, -1))
        };
        let c2q = lib.get("$_DFF_P_").map_or(1, |d| d.delay_ticks as i32);
        for c in &nl.cells {
            let Some(def) = lib.get(&c.cell_type) else { continue };
            // (net, its index) on a port
            let conn = |p: &str| -> Option<(NetId, u32)> {
                let net = c.connections.get(p).and_then(|v| v.first()).copied()?;
                idx.get(&net).map(|&i| (net, i))
            };
            let delay = def.delay_ticks as i32;
            if let Some(cp) = lib.capture_pins(&c.cell_type) {
                let (mut ce, mut cl) = (0, 0);
                if let Some((net, i)) = conn("C") {
                    g.frozen[i as usize] = true;
                    let (a, b, _) = at(net, pin(c.id, "C"));
                    ce = a;
                    cl = b;
                }
                let cell_pad = rt.cell_pad.get(&c.id).copied().unwrap_or([0, 0]);
                let mut captured: Vec<String> = Vec::new();
                for (port, setup, hold) in cp {
                    if let Some((net, i)) = conn(port.as_str()) {
                        let p = pad_of(&cell_pad, port.as_str());
                        let (we, wl, last) = at(net, pin(c.id, port.as_str()));
                        let k = g.caps.len() as u32;
                        g.caps.push(Cap { ce, cl, hold: hold - p, setup: setup.max(SETUP) + p });
                        g.sinks[i as usize].push(Sink { kind: Kind::Cap(k), we, wl, last });
                    }
                    captured.push(port);
                }
                for p in def.ports.iter().filter(|p| p.direction == PortDirection::Input) {
                    if p.name == "C" || captured.contains(&p.name) {
                        continue;
                    }
                    if let Some((net, i)) = conn(p.name.as_str()) {
                        let (we, wl, last) = at(net, pin(c.id, p.name.as_str()));
                        g.sinks[i as usize].push(Sink { kind: Kind::Fixed, we, wl, last });
                    }
                }
                let mac = lib.macros.contains_key(&c.cell_type);
                let fall = lib.dff_fall && matches!(c.cell_type.as_str(), "$_DFF_P_" | "$_DFFE_PP_");
                for p in def.ports.iter().filter(|p| p.direction == PortDirection::Output) {
                    if let Some((_, q)) = conn(p.name.as_str()) {
                        let q = q as usize;
                        g.r0[q] = g.r0[q].max(cl + delay);
                        if mac {
                            // a macro's outputs move after the fall, no earlier than its input flops' clock-to-Q
                            g.e0[q] = g.e0[q].min(ce + c2q.max(lib.macro_out_min(&c.cell_type)));
                        } else if fall && p.name == "Q" {
                            g.e0[q] = g.e0[q].min(ce + delay);
                        }
                    }
                }
                continue;
            }
            let ins: Vec<(NetId, u32, Option<Pos3>)> = def
                .ports
                .iter()
                .filter(|p| p.direction == PortDirection::Input)
                .filter_map(|p| conn(p.name.as_str()).map(|(net, i)| (net, i, pin(c.id, p.name.as_str()))))
                .collect();
            let outs: Vec<u32> = def
                .ports
                .iter()
                .filter(|p| p.direction == PortDirection::Output)
                .filter_map(|p| conn(p.name.as_str()).map(|(_, i)| i))
                .collect();
            for (k, &out) in outs.iter().enumerate() {
                for &(net, i, p) in &ins {
                    let (we, wl, last) = at(net, p);
                    g.sinks[i as usize].push(Sink { kind: Kind::Gate { out, lib: delay, early: k == 0 }, we, wl, last });
                }
            }
        }
        for (i, net) in nl.nets.iter().enumerate() {
            for (_, port) in net.sinks.iter().filter(|s| s.0 == u32::MAX) {
                let (we, wl, last) = at(net.id, pl.port_positions.get(port).copied());
                g.sinks[i].push(Sink { kind: Kind::Out, we, wl, last });
            }
            if net.driver.as_ref().map_or(false, |d| d.0 == u32::MAX) && !g.frozen[i] {
                g.i0[i] = 0;
            }
        }
        let mut indeg = vec![0u32; n];
        for s in g.sinks.iter().flatten() {
            if let Kind::Gate { out, .. } = s.kind {
                indeg[out as usize] += 1;
            }
        }
        let mut stack: Vec<u32> = (0..n as u32).filter(|&i| indeg[i as usize] == 0).collect();
        let mut order: Vec<u32> = Vec::with_capacity(n);
        while let Some(i) = stack.pop() {
            order.push(i);
            for s in &g.sinks[i as usize] {
                if let Kind::Gate { out, .. } = s.kind {
                    indeg[out as usize] -= 1;
                    if indeg[out as usize] == 0 {
                        stack.push(out);
                    }
                }
            }
        }
        g.order = order;
        g
    }

    /// Arrivals with `pads[net][sink]` rt more on the wire to each sink (empty: none).
    fn arrive(&self, pads: &[Vec<i32>]) -> Arr {
        let mut a = Arr { e: self.e0.clone(), r: self.r0.clone(), i: self.i0.clone() };
        for &net in &self.order {
            let net = net as usize;
            let at = (a.e[net], a.r[net], a.i[net]);
            for (k, s) in self.sinks[net].iter().enumerate() {
                if let Kind::Gate { out, lib, early } = s.kind {
                    let p = pads[net].get(k).copied().unwrap_or(0);
                    pass(&mut a, at, s, p, out, lib, early);
                }
            }
        }
        a
    }

    fn measure(&self, a: &Arr, pads: &[Vec<i32>], margin: i32) -> Meas {
        let mut m = Meas { need: NEG, r2r: NEG, i2r: NEG, c2o: NEG, i2o: NEG };
        for (net, sinks) in self.sinks.iter().enumerate() {
            for (k, s) in sinks.iter().enumerate() {
                let p = pads[net].get(k).copied().unwrap_or(0);
                let st = if p > 0 { STRETCH } else { 0 };
                match s.kind {
                    Kind::Cap(c) => {
                        let c = &self.caps[c as usize];
                        if a.e[net] < BIG / 2 {
                            m.need = m.need.max(margin - (a.e[net] + s.we + p - c.ce - c.hold));
                        }
                        if a.r[net] > NEG / 2 {
                            m.r2r = m.r2r.max(a.r[net] + s.wl + p + st + c.setup - c.cl);
                        }
                        if a.i[net] > NEG / 2 {
                            m.i2r = m.i2r.max(a.i[net] + s.wl + p + st + c.setup - c.cl);
                        }
                    }
                    Kind::Out => {
                        if a.r[net] > NEG / 2 {
                            m.c2o = m.c2o.max(a.r[net] + s.wl + p + st);
                        }
                        if a.i[net] > NEG / 2 {
                            m.i2o = m.i2o.max(a.i[net] + s.wl + p + st);
                        }
                    }
                    _ => {}
                }
            }
        }
        m
    }

    /// Capture pins that need a clock high above `floor`.
    fn short(&self, a: &Arr, margin: i32, floor: i32) -> usize {
        let mut n = 0;
        for (net, sinks) in self.sinks.iter().enumerate() {
            for s in sinks {
                if let Kind::Cap(c) = s.kind {
                    let c = &self.caps[c as usize];
                    if a.e[net] < BIG / 2 && margin - (a.e[net] + s.we - c.ce - c.hold) > floor {
                        n += 1;
                    }
                }
            }
        }
        n
    }

    /// The latest every net's driver pin may change (register-launched, input-launched) with
    /// none of the four setup terms of `m` growing.
    fn required(&self, a: &Arr, m: &Meas) -> (Vec<i32>, Vec<i32>) {
        let n = self.sinks.len();
        let (mut qr, mut qi) = (vec![BIG; n], vec![BIG; n]);
        for &net in self.order.iter().rev() {
            let net = net as usize;
            let (mut r, mut i) = (BIG, BIG);
            for s in &self.sinks[net] {
                match s.kind {
                    Kind::Cap(c) => {
                        let c = &self.caps[c as usize];
                        r = r.min(m.r2r + c.cl - c.setup - s.wl);
                        i = i.min(m.i2r + c.cl - c.setup - s.wl);
                    }
                    Kind::Out => {
                        r = r.min(m.c2o - s.wl);
                        i = i.min(m.i2o - s.wl);
                    }
                    Kind::Gate { out, lib, .. } => {
                        r = r.min(qr[out as usize] - lib - s.wl);
                        i = i.min(qi[out as usize] - lib - s.wl);
                    }
                    Kind::Fixed => {
                        r = r.min(a.r[net]);
                        i = i.min(a.i[net]);
                    }
                }
            }
            qr[net] = r;
            qi[net] = i;
        }
        (qr, qi)
    }

    /// The repeaters of every net as the assignment sees them. None for clock nets and for
    /// nets without a repeater.
    fn trees(&self, rt: &RoutingResult) -> Vec<Option<Tree>> {
        let (_, chain) = rep_chains(rt);
        let idx: HashMap<NetId, usize> = self.ids.iter().enumerate().map(|(i, &x)| (x, i)).collect();
        let mut by_net: Vec<Vec<u32>> = vec![Vec::new(); self.sinks.len()];
        for (i, c) in chain.iter().enumerate() {
            if c[0] >= 0 {
                if let Some(&n) = idx.get(&(c[0] as NetId)) {
                    by_net[n].push(i as u32);
                }
            }
        }
        let mut local = vec![-1i32; chain.len()];
        let mut out: Vec<Option<Tree>> = Vec::with_capacity(by_net.len());
        for (n, ids) in by_net.into_iter().enumerate() {
            if ids.is_empty() || self.frozen[n] {
                out.push(None);
                continue;
            }
            let net = self.ids[n] as i64;
            for (l, &i) in ids.iter().enumerate() {
                local[i as usize] = l as i32;
            }
            // a repeater of this net as its index in `ids` (-1: none, or not of this net)
            let loc = |i: i64| -> i32 {
                if i >= 0 && (i as usize) < chain.len() && chain[i as usize][0] == net {
                    local[i as usize]
                } else {
                    -1
                }
            };
            let parent: Vec<i32> = ids.iter().map(|&i| loc(chain[i as usize][1])).collect();
            let cap: Vec<i32> = ids
                .iter()
                .map(|&i| {
                    let r = &rt.repeaters[i as usize];
                    if rt.filters.contains(&r.pos) {
                        0
                    } else {
                        (MAX_DELAY - r.delay as i32).max(0)
                    }
                })
                .collect();
            let last: Vec<i32> = self.sinks[n].iter().map(|s| loc(s.last as i64)).collect();
            out.push(Some(Tree::new(ids, parent, cap, last)));
        }
        out
    }

    /// One pass from the launch flops on for the target clock high `ht`: every wire on a path
    /// that is too early for an endpoint is slowed by what the path lacks there, within the
    /// setup slack (`req`, `base`) of all it feeds. `gates`: gate inputs too, not capture pins only.
    fn sweep(&self, trees: &[Option<Tree>], base: &Meas, req: &(Vec<i32>, Vec<i32>), ht: i32, margin: i32, gates: bool) -> Plan {
        let n = self.sinks.len();
        // the earliest change at each net's driver pin that suits every endpoint below it
        let mut h = vec![NEG; n];
        for &net in self.order.iter().rev() {
            let net = net as usize;
            let mut v = NEG;
            for s in &self.sinks[net] {
                match s.kind {
                    Kind::Cap(c) => {
                        let c = &self.caps[c as usize];
                        v = v.max(c.ce + c.hold + margin - ht - s.we);
                    }
                    Kind::Gate { out, early, .. } => {
                        if early {
                            v = v.max(h[out as usize] - 1 - s.we);
                        }
                    }
                    _ => {}
                }
            }
            h[net] = v;
        }
        let mut a = Arr { e: self.e0.clone(), r: self.r0.clone(), i: self.i0.clone() };
        let mut plan = Plan { worst: NEG, x: Vec::new(), pads: vec![Vec::new(); n] };
        let mut want: Vec<i32> = Vec::new();
        let mut allow: Vec<i32> = Vec::new();
        let mut x: Vec<i32> = Vec::new();
        let mut pad: Vec<i32> = Vec::new();
        let room = |q: i32, t: i32| -> i32 {
            if t > NEG / 2 {
                q - t
            } else {
                BIG
            }
        };
        for &net in &self.order {
            let net = net as usize;
            let sinks = &self.sinks[net];
            let at = (a.e[net], a.r[net], a.i[net]);
            pad.clear();
            let tree = if at.0 < BIG / 2 { trees[net].as_ref() } else { None };
            if let Some(tree) = tree {
                want.clear();
                allow.clear();
                for s in sinks {
                    let (w, al): (i32, i32) = match s.kind {
                        Kind::Cap(c) => {
                            let c = &self.caps[c as usize];
                            let late = s.wl + c.setup - c.cl;
                            (
                                c.ce + c.hold + margin - ht - (at.0 + s.we),
                                room(base.r2r, at.1 + late).min(room(base.i2r, at.2 + late)),
                            )
                        }
                        Kind::Gate { out, lib, early } if gates => (
                            if early { h[out as usize] - 1 - (at.0 + s.we) } else { 0 },
                            room(req.0[out as usize], at.1 + s.wl + lib).min(room(req.1[out as usize], at.2 + s.wl + lib)),
                        ),
                        _ => (0, STRETCH),
                    };
                    want.push(w.max(0));
                    allow.push((al - STRETCH).max(0));
                }
                if want.iter().any(|&w| w > 0) {
                    tree.assign(&want, &allow, &mut x, &mut pad);
                    for (l, &v) in x.iter().enumerate() {
                        if v > 0 {
                            plan.x.push((tree.id[l], v));
                        }
                    }
                }
            }
            for (k, s) in sinks.iter().enumerate() {
                let p = pad.get(k).copied().unwrap_or(0);
                match s.kind {
                    Kind::Cap(c) => {
                        let c = &self.caps[c as usize];
                        if at.0 < BIG / 2 {
                            plan.worst = plan.worst.max(margin - (at.0 + s.we + p - c.ce - c.hold));
                        }
                    }
                    Kind::Gate { out, lib, early } => pass(&mut a, at, s, p, out, lib, early),
                    _ => {}
                }
            }
            if pad.iter().any(|&p| p > 0) {
                plan.pads[net] = pad.clone();
            }
        }
        plan
    }

    /// The lowest clock high in `floor..high` the wires can reach, with its plan. None when
    /// nothing is gained.
    fn solve(&self, trees: &[Option<Tree>], base: &Meas, floor: i32, high: i32, margin: i32, gates: bool) -> Option<(i32, Plan)> {
        let none: Vec<Vec<i32>> = vec![Vec::new(); self.sinks.len()];
        let a = self.arrive(&none);
        let req = self.required(&a, base);
        let (mut lo, mut hi) = (floor, high);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.sweep(trees, base, &req, mid, margin, gates).worst <= mid {
                hi = mid;
            } else {
                lo = mid + 1;
            }
        }
        if hi >= high {
            return None;
        }
        let plan = self.sweep(trees, base, &req, hi, margin, gates);
        if plan.worst > hi || plan.x.is_empty() {
            return None;
        }
        Some((hi, plan))
    }
}

/// The repeaters of one net: a forest from the driver pin on, with the net's sinks hanging off it.
struct Tree {
    /// each repeater as an index into `rt.repeaters`
    id: Vec<u32>,
    /// the repeater before each on the way from the driver (-1: none)
    parent: Vec<i32>,
    /// rt each may be raised by
    cap: Vec<i32>,
    kids: Vec<Vec<u32>>,
    /// the sinks whose last repeater each is
    pins_at: Vec<Vec<u32>>,
    /// last repeater before each sink of the net (-1: none)
    last: Vec<i32>,
    /// parents before children
    order: Vec<u32>,
}

impl Tree {
    fn new(id: Vec<u32>, parent: Vec<i32>, mut cap: Vec<i32>, last: Vec<i32>) -> Tree {
        let n = parent.len();
        let mut kids: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut pins_at: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut stack: Vec<u32> = Vec::new();
        for i in 0..n {
            if parent[i] >= 0 && (parent[i] as usize) < n {
                kids[parent[i] as usize].push(i as u32);
            } else {
                stack.push(i as u32);
            }
        }
        for (k, &l) in last.iter().enumerate() {
            if l >= 0 && (l as usize) < n {
                pins_at[l as usize].push(k as u32);
            }
        }
        let mut order: Vec<u32> = Vec::with_capacity(n);
        let mut seen = vec![false; n];
        while let Some(i) = stack.pop() {
            order.push(i);
            seen[i as usize] = true;
            stack.extend(kids[i as usize].iter().copied());
        }
        // a repeater that does not hang off the driver (never seen in practice) stays as it is
        for i in 0..n {
            if !seen[i] {
                cap[i] = 0;
            }
        }
        Tree { id, parent, cap, kids, pins_at, last, order }
    }

    /// Extra rt per repeater (`x`) and per sink (`pad`), given how much later each sink wants
    /// its signal and how much later its setup allows it (both >= 0).
    fn assign(&self, want: &[i32], allow: &[i32], x: &mut Vec<i32>, pad: &mut Vec<i32>) {
        let n = self.parent.len();
        x.clear();
        x.resize(n, 0);
        pad.clear();
        pad.resize(want.len(), 0);
        // from the driver down: what every sink below a repeater wants and allows
        let mut mn = vec![BIG; n];
        let mut ml = vec![BIG; n];
        for &i in self.order.iter().rev() {
            let i = i as usize;
            let (mut a, mut b) = (BIG, BIG);
            for &k in &self.pins_at[i] {
                a = a.min(want[k as usize]);
                b = b.min(allow[k as usize]);
            }
            for &j in &self.kids[i] {
                a = a.min(mn[j as usize]);
                b = b.min(ml[j as usize]);
            }
            mn[i] = a;
            ml[i] = b;
        }
        let mut given = vec![0i32; n];
        for &i in &self.order {
            let i = i as usize;
            let p = self.parent[i];
            let g = if p >= 0 && (p as usize) < n { given[p as usize] } else { 0 };
            if self.cap[i] > 0 && mn[i] < BIG {
                x[i] = self.cap[i].min(mn[i] - g).min(ml[i] - g).max(0);
            }
            given[i] = g + x[i];
        }
        for (k, &l) in self.last.iter().enumerate() {
            pad[k] = if l >= 0 && (l as usize) < n { given[l as usize] } else { 0 };
        }
        // from the sink up: a sink still short takes more from the repeaters above it; the
        // other sinks below such a repeater move too, within what their setup allows
        let mut short: Vec<usize> = (0..want.len()).filter(|&k| want[k] > pad[k]).collect();
        short.sort_by_key(|&k| (Reverse(want[k] - pad[k]), k));
        let mut sub: Vec<u32> = Vec::new();
        let mut st: Vec<u32> = Vec::new();
        for k in short {
            let mut i = self.last[k];
            let mut steps = 0;
            while i >= 0 && (i as usize) < n && want[k] > pad[k] && steps <= n {
                let iu = i as usize;
                steps += 1;
                if self.cap[iu] > x[iu] {
                    sub.clear();
                    st.clear();
                    st.push(iu as u32);
                    while let Some(j) = st.pop() {
                        sub.extend(self.pins_at[j as usize].iter().copied());
                        st.extend(self.kids[j as usize].iter().copied());
                    }
                    let room = sub.iter().map(|&q| allow[q as usize] - pad[q as usize]).min().unwrap_or(0);
                    let e = (self.cap[iu] - x[iu]).min(want[k] - pad[k]).min(room);
                    if e > 0 {
                        x[iu] += e;
                        for &q in &sub {
                            pad[q as usize] += e;
                        }
                    }
                }
                i = self.parent[iu];
            }
        }
    }
}

/// Raise the repeaters of hold-critical data wires so that the clock high time
/// can come down to its floor, or as near as the wires allow. Changes
/// `rt.repeaters[..].delay` and `rt.pads` only. None when the pass does not apply.
pub fn pad_wires(nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &mut RoutingResult, margin: i32) -> Option<PadReport> {
    if !lib.dff_fall || rt.stats.failed_nets > 0 {
        return None;
    }
    if margin < MAX_DELAY {
        // every capture pin behind a slowed repeater needs that repeater's delay as hold slack
        // (`hold::HoldPair::rest`); a margin below it could ask for a longer high than before
        println!("HOLD pad: hold margin {} rt is below the delay of a slowed repeater ({} rt), nothing done", margin, MAX_DELAY);
        return None;
    }
    let t0 = std::time::Instant::now();
    let g = Graph::build(nl, lib, pl, rt);
    if g.order.len() < g.sinks.len() {
        println!("HOLD pad: combinational loop in the netlist, nothing done");
        return None;
    }
    let none: Vec<Vec<i32>> = vec![Vec::new(); g.sinks.len()];
    let m0 = g.measure(&g.arrive(&none), &none, margin);
    let floor = MIN_HIGH.max(lib.macro_min_high());
    let high = m0.need.max(floor);
    let mut rep = PadReport { high_before: high, high_after: high, floor, reg2reg: m0.r2r, ..Default::default() };
    if high <= floor {
        println!("HOLD pad: clock high {} rt is at its floor, nothing to do", high);
        return Some(rep);
    }
    let trees = g.trees(rt);
    let gates = !crate::config::get().diag.hold_pad_caps_only;
    let Some((hi, plan)) = g.solve(&trees, &m0, floor, high, margin, gates) else {
        println!("HOLD pad: clock high {} rt: no wire could be slowed far enough ({:.1}s)", high, t0.elapsed().as_secs_f64());
        return Some(rep);
    };
    let before: Vec<u8> = rt.repeaters.iter().map(|r| r.delay).collect();
    for &(i, v) in &plan.x {
        let pos = rt.repeaters[i as usize].pos;
        rt.repeaters[i as usize].delay += v as u8;
        rt.pads.insert(pos);
    }
    // the design as it is now, measured again: never worse than before
    let g1 = Graph::build(nl, lib, pl, rt);
    let a1 = g1.arrive(&none);
    let m1 = g1.measure(&a1, &none, margin);
    let got = m1.need.max(floor);
    if got > hi || m1.r2r > m0.r2r || m1.i2r > m0.i2r || m1.c2o > m0.c2o || m1.i2o > m0.i2o {
        println!(
            "HOLD pad: WARNING: undone (clock high {} -> {} planned {}, reg2reg {} -> {}, in2reg {} -> {}, clk2out {} -> {}, in2out {} -> {})",
            high, got, hi, m0.r2r, m1.r2r, m0.i2r, m1.i2r, m0.c2o, m1.c2o, m0.i2o, m1.i2o
        );
        for (r, d) in rt.repeaters.iter_mut().zip(before) {
            if r.delay != d {
                rt.pads.remove(&r.pos);
                r.delay = d;
            }
        }
        return Some(rep);
    }
    let (mut caps, mut ins) = (0usize, 0usize);
    for (net, pads) in plan.pads.iter().enumerate() {
        for (k, &p) in pads.iter().enumerate() {
            if p > 0 {
                match g.sinks[net][k].kind {
                    Kind::Cap(_) => caps += 1,
                    _ => ins += 1,
                }
            }
        }
    }
    rep.high_after = got;
    rep.pins = caps + ins;
    rep.repeaters = plan.x.len();
    rep.added_rt = plan.x.iter().map(|&(_, v)| v as i64).sum();
    rep.short = g1.short(&a1, margin, floor);
    println!(
        "HOLD pad: clock high {} -> {} rt (floor {}); {} wire repeaters slowed (+{} rt in all) above {} capture pins and {} gate inputs, {} capture pins still need more than the floor; reg2reg {}, in2reg {}, clk2out {}, in2out {} no later than before ({:.1}s)",
        high,
        got,
        floor,
        rep.repeaters,
        rep.added_rt,
        caps,
        ins,
        rep.short,
        m1.r2r.max(-1),
        m1.i2r.max(-1),
        m1.c2o.max(-1),
        m1.i2o.max(-1),
        t0.elapsed().as_secs_f64()
    );
    Some(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(parent: Vec<i32>, cap: Vec<i32>, last: Vec<i32>) -> Tree {
        let n = parent.len() as u32;
        Tree::new((0..n).collect(), parent, cap, last)
    }

    fn assign(t: &Tree, want: &[i32], allow: &[i32]) -> (Vec<i32>, Vec<i32>) {
        let (mut x, mut pad) = (Vec::new(), Vec::new());
        t.assign(want, allow, &mut x, &mut pad);
        (x, pad)
    }

    #[test]
    fn a_private_wire_gives_three_rt_per_repeater() {
        // driver - r0 - r1 - r2 - pin
        let t = tree(vec![-1, 0, 1], vec![3, 3, 3], vec![2]);
        assert_eq!(assign(&t, &[15], &[100]), (vec![3, 3, 3], vec![9]));
        // a pin that wants less takes no more than it wants
        let (x, pad) = assign(&t, &[4], &[100]);
        assert_eq!(pad, vec![4]);
        assert_eq!(x.iter().sum::<i32>(), 4);
        // and no more than its setup allows
        assert_eq!(assign(&t, &[15], &[2]).1, vec![2]);
    }

    #[test]
    fn a_shared_trunk_moves_every_pin_below_it() {
        // r0 is the trunk; r1 leads to pin a, r2 to pin b
        let t = tree(vec![-1, 0, 0], vec![3, 3, 3], vec![1, 2]);
        // a gets its own 3 and the trunk's 3, and b rides along
        assert_eq!(assign(&t, &[9, 3], &[100, 100]), (vec![3, 3, 0], vec![6, 3]));
        // b has 1 rt of setup to spare: the trunk may give 1
        assert_eq!(assign(&t, &[9, 3], &[100, 1]), (vec![1, 3, 0], vec![4, 1]));
        // a third pin on the trunk with no setup to spare: the trunk stays as it is
        let t = tree(vec![-1, 0, 0], vec![3, 3, 3], vec![1, 2, 0]);
        assert_eq!(assign(&t, &[9, 3, 0], &[100, 100, 0]), (vec![0, 3, 3], vec![3, 3, 0]));
    }

    /// Flop A (clock at 0) - wire with three repeaters - gate - capture pin of a flop whose
    /// clock arrives at 20; a slow second input from flop B sets reg2reg.
    fn two_flops_and_a_gate() -> (Graph, Vec<Option<Tree>>) {
        let gate = |we: i32, last: i32| Sink { kind: Kind::Gate { out: 1, lib: 2, early: true }, we, wl: we, last };
        let g = Graph {
            ids: vec![10, 11, 12],
            sinks: vec![vec![gate(3, 2)], vec![Sink { kind: Kind::Cap(0), we: 0, wl: 0, last: -1 }], vec![gate(0, -1)]],
            caps: vec![Cap { ce: 20, cl: 20, hold: -1, setup: 2 }],
            order: vec![0, 2, 1],
            e0: vec![2, BIG, 40],
            r0: vec![2, NEG, 40],
            i0: vec![NEG; 3],
            frozen: vec![false; 3],
        };
        (g, vec![Some(tree(vec![-1, 0, 1], vec![3, 3, 3], vec![2])), None, None])
    }

    #[test]
    fn a_wire_into_a_gate_is_slowed_for_the_capture_pin_behind_it() {
        let (g, trees) = two_flops_and_a_gate();
        let none = vec![Vec::new(); 3];
        let m0 = g.measure(&g.arrive(&none), &none, 16);
        assert_eq!(m0, Meas { need: 29, r2r: 24, i2r: NEG, c2o: NEG, i2o: NEG });
        // the capture pin's own wire has no repeater: capture pins only gains nothing
        assert!(g.solve(&trees, &m0, 5, 29, 16, false).is_none());
        let (hi, plan) = g.solve(&trees, &m0, 5, 29, 16, true).unwrap();
        let mut x = plan.x.clone();
        x.sort();
        assert_eq!((hi, x), (20, vec![(0, 3), (1, 3), (2, 3)]));
        // measured again with the plan's delays: the high is down, reg2reg is not up
        let m1 = g.measure(&g.arrive(&plan.pads), &plan.pads, 16);
        assert_eq!(m1, Meas { need: 20, r2r: 24, ..m0 });
    }

    #[test]
    fn setup_slack_bounds_the_delay() {
        // flop B is no later than flop A's path: nothing to spare on the wire
        let (mut g, trees) = two_flops_and_a_gate();
        g.r0[2] = 5;
        let none = vec![Vec::new(); 3];
        let m0 = g.measure(&g.arrive(&none), &none, 16);
        assert_eq!(m0.r2r, -11);
        assert!(g.solve(&trees, &m0, 5, 29, 16, true).is_none());
    }
}
