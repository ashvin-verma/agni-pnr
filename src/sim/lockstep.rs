//! Pin-level lockstep comparison of the routed CPU in MCHPRS against the
//! gate-level model, every clock cycle from the start of reset.

use super::clocked::{Engine, McCpuPort};
use super::cpu_harness::{BusSample, CpuPort, GatePort, PinPort};
use super::mc::PASTE_ORIGIN;
use super::redstone::PostPnrSim;
use crate::celllib::{CellLibrary, PortDirection, Pos3};
use crate::netlist::{NetId, Netlist};
use crate::placer::Placement;
use crate::router::RoutingResult;
use anyhow::Result;
use mchprs_blocks::blocks::Block;
use mchprs_blocks::BlockPos;
use mchprs_world::World;
use std::collections::HashMap;

/// One cell pin.
pub struct PinRef {
    pub port: String,
    pub net: NetId,
    pub pos: BlockPos,
    /// grid position (same frame as the routed paths)
    pub grid: Pos3,
}

/// What the design says about every cell pin.
pub struct PinMap {
    pub inputs: HashMap<u32, Vec<PinRef>>,
    /// cell id -> output pins (one for gates and flops, RD1/RD2 bits for macros)
    pub outputs: HashMap<u32, Vec<PinRef>>,
    /// cell id -> (name, type)
    pub cells: HashMap<u32, (String, String)>,
    pub net_names: HashMap<NetId, String>,
    /// output ports: (name, net, pos)
    pub ports: Vec<(String, NetId, BlockPos)>,
    pub paths: HashMap<NetId, Vec<Vec<Pos3>>>,
    pub origin: Pos3,
    /// register-file macros: (cell id, per plane per word per bit the
    /// world position of the storage repeater)
    pub mems: Vec<(u32, [Vec<Vec<BlockPos>>; 2])>,
    /// tape banks with an output row: (cell id, the world position of every
    /// bit of the first row). The output row is the cell's D pins.
    pub tapes: Vec<(u32, Vec<BlockPos>)>,
}

fn to_world(p: Pos3, origin: Pos3) -> BlockPos {
    BlockPos::new(
        p.x - origin.x + PASTE_ORIGIN.0,
        p.y - origin.y + PASTE_ORIGIN.1,
        p.z - origin.z + PASTE_ORIGIN.2,
    )
}

impl PinMap {
    pub fn build(
        nl: &Netlist,
        lib: &CellLibrary,
        pl: &Placement,
        routing: &RoutingResult,
        origin: Pos3,
    ) -> Self {
        let mut m = PinMap {
            inputs: HashMap::new(),
            outputs: HashMap::new(),
            mems: Vec::new(),
            tapes: Vec::new(),
            cells: HashMap::new(),
            net_names: HashMap::new(),
            ports: Vec::new(),
            paths: HashMap::new(),
            origin,
        };
        for w in &routing.wires {
            m.paths.entry(w.net_id).or_default().push(w.path.clone());
        }
        for n in &nl.nets {
            if let Some(nm) = &n.name {
                m.net_names.insert(n.id, nm.clone());
            }
            if !m.paths.contains_key(&n.id) {
                continue;
            }
            for (cid, port) in &n.sinks {
                if *cid == u32::MAX {
                    if let Some(p) = pl.port_positions.get(port) {
                        m.ports.push((port.clone(), n.id, to_world(*p, origin)));
                    }
                }
            }
        }
        for c in &nl.cells {
            let (Some(d), Some(at)) = (lib.get(&c.cell_type), pl.cell_positions.get(&c.id)) else {
                continue;
            };
            if let Some(crate::celllib::mem::MacroKind::Rf(meta)) = lib.macros.get(&c.cell_type).map(|i| &i.kind) {
                let plane = |p: usize| -> Vec<Vec<BlockPos>> {
                    meta.planes[p]
                        .store
                        .iter()
                        .map(|w| w.iter().map(|q| to_world(*at + *q, origin)).collect())
                        .collect()
                };
                m.mems.push((c.id, [plane(0), plane(1)]));
            }
            if let Some(crate::celllib::mem::MacroKind::Tape(meta, _)) = lib.macros.get(&c.cell_type).map(|i| &i.kind) {
                if meta.spec.latency >= 2 {
                    m.tapes.push((c.id, meta.row1.iter().map(|q| to_world(*at + *q, origin)).collect()));
                }
            }
            if let Some(crate::celllib::mem::MacroKind::Ram(meta)) = lib.macros.get(&c.cell_type).map(|i| &i.kind) {
                // one copy of every word (the second "plane" stays empty)
                let store: Vec<Vec<BlockPos>> =
                    meta.store.iter().map(|w| w.iter().map(|q| to_world(*at + *q, origin)).collect()).collect();
                m.mems.push((c.id, [store, Vec::new()]));
            }
            if let Some(crate::celllib::mem::MacroKind::Shift(meta)) = lib.macros.get(&c.cell_type).map(|i| &i.kind) {
                // word i is what stage i holds: the gate model moves its
                // words along with the loop, so the map stays the same
                let store: Vec<Vec<BlockPos>> =
                    meta.store.iter().map(|w| w.iter().map(|q| to_world(*at + *q, origin)).collect()).collect();
                m.mems.push((c.id, [store, Vec::new()]));
            }
            m.cells.insert(c.id, (c.name.clone(), c.cell_type.clone()));
            for p in &d.ports {
                let Some(&net) = c.connections.get(&p.name).and_then(|v| v.first()) else { continue };
                let grid = *at + p.position;
                let r = PinRef { port: p.name.clone(), net, pos: to_world(grid, origin), grid };
                match p.direction {
                    PortDirection::Input => m.inputs.entry(c.id).or_default().push(r),
                    PortDirection::Output => {
                        m.outputs.entry(c.id).or_default().push(r);
                    }
                }
            }
        }
        m
    }
    /// Every first-row bit of the tape banks: (cell, bit, world position, the
    /// gate model's value).
    pub fn tape_bits(&self, gate: &PostPnrSim) -> Vec<(u32, usize, BlockPos, bool)> {
        if self.tapes.is_empty() {
            return Vec::new();
        }
        let rows: HashMap<u32, u64> = gate.tape_rows().into_iter().map(|(c, r1, _)| (c, r1)).collect();
        self.tapes
            .iter()
            .flat_map(|(cid, row)| {
                let want = rows.get(cid).copied().unwrap_or(0);
                row.iter().enumerate().map(move |(b, pos)| (*cid, b, *pos, want >> b & 1 == 1))
            })
            .collect()
    }
    fn is_dff(&self, id: u32) -> bool {
        crate::celllib::is_seq_type(&self.cells[&id].1)
    }
    fn name(&self, net: NetId) -> &str {
        self.net_names.get(&net).map(|s| s.as_str()).unwrap_or("")
    }
}

fn power(eng: &mut Engine, pos: BlockPos) -> u8 {
    let on = eng.level_at(pos);
    match eng.mc.world.get_block(pos) {
        Block::RedstoneWire(w) => w.power,
        _ => 15 * on as u8,
    }
}

/// Measured tick behaviour of one flop around one rising clock edge,
/// relative to the clock lever edge.
#[derive(Default, Clone)]
struct EdgeTrace {
    c_rise: Option<u32>,
    d_changes: Vec<u32>,
}

/// Drives `McCpuPort` and the gate-level model with the same inputs
/// (MCHPRS closes the bus loop) and compares every pin before each edge.
pub struct LockstepPort<'a> {
    pub mc: McCpuPort<'a>,
    pub gate: PostPnrSim,
    pub pins: PinMap,
    /// predicted clock arrival per flop (STA), for the measured check
    pub clk_arr: HashMap<u32, i32>,
    /// predicted worst hold slack of violating flops
    pub hold_slack: HashMap<u32, i32>,
    /// divergent cycles still to be dumped in full; ticks are traced
    /// around every edge while this is non-zero
    pub verbose_left: usize,
    pub abs_cycle: usize,
    pub first_wrong: Option<usize>,
    pub wrong_cycles: usize,
    /// samples at which a macro's stored contents differed from the gate model
    pub mem_wrong_cycles: usize,
    mem_checks: usize,
    tape_checks: usize,
    /// the current sample's content check failed
    mem_bad: bool,
    prev_pin: HashMap<(u32, String), bool>,
    prev_gate: HashMap<NetId, bool>,
    trace: HashMap<u32, EdgeTrace>,
    compared: bool,
    checked_clk: bool,
    fast: Vec<PinCheck>,
    /// pins wrong at the last sample, followed tick by tick until the next
    /// sample (AGNI_LOCKSTEP_SETTLE=1)
    watch: Vec<Watch>,
    watch_edge: u64,
    watch_on: bool,
    mc_next_edge_hint: u64,
    /// totals over all followed pins
    pub settle_summary: SettleSummary,
    /// at-speed mode: state reads per cell window, ports at the sample;
    /// no every-pin comparison
    pub state: Option<StatePlan>,
}

/// One pin that was wrong at the sample point.
struct Watch {
    cell: u32,
    port: String,
    pos: BlockPos,
    want: bool,
    /// C pin of the flop when this is a D pin
    clk: Option<BlockPos>,
    /// first tick (rel. to the lever rise) at which the pin equals the gate
    /// value, and whether it left that value again before the flop's C rose
    first_ok: Option<i64>,
    flipped: bool,
    c_rise: Option<i64>,
    c_was: bool,
}

#[derive(Default, Debug)]
pub struct SettleSummary {
    pub pins: usize,
    pub d_pins: usize,
    /// D pins that were wrong at the flop's measured C rise (minus SETUP)
    pub d_late: usize,
    /// smallest C rise - settle over D pins
    pub d_min_margin: Option<i64>,
    pub never: usize,
    pub latest: i64,
    pub q_wrong_cycles: usize,
}

/// One pin of the non-verbose comparison.
struct PinCheck {
    pos: BlockPos,
    /// dense gate-level net
    dense: Option<usize>,
    kind: PinKind,
    cell: u32,
    net: NetId,
    /// in-world values seen (bit 0 low, bit 1 high)
    seen: u8,
}

#[derive(Clone, Copy, PartialEq)]
enum PinKind {
    Input,
    Output,
    Flop,
    Port,
}

impl<'a> LockstepPort<'a> {
    pub fn new(
        mc: McCpuPort<'a>,
        gate: PostPnrSim,
        pins: PinMap,
        hold: &super::hold::HoldReport,
        verbose: usize,
    ) -> Self {
        let mut hold_slack: HashMap<u32, i32> = HashMap::new();
        for v in &hold.violating {
            let e = hold_slack.entry(v.to).or_insert(v.slack);
            *e = (*e).min(v.slack);
        }
        Self {
            mc,
            gate,
            pins,
            clk_arr: hold.clk_arr.clone(),
            hold_slack,
            verbose_left: verbose,
            abs_cycle: 0,
            first_wrong: None,
            wrong_cycles: 0,
            mem_wrong_cycles: 0,
            mem_checks: 0,
            tape_checks: 0,
            mem_bad: false,
            prev_pin: HashMap::new(),
            prev_gate: HashMap::new(),
            trace: HashMap::new(),
            compared: false,
            checked_clk: false,
            fast: Vec::new(),
            watch: Vec::new(),
            watch_edge: 0,
            mc_next_edge_hint: 0,
            watch_on: crate::config::get().signoff.lockstep.settle_watch,
            settle_summary: SettleSummary::default(),
            state: None,
        }
    }

    /// Switch to the at-speed state check (see `StatePlan`).
    pub fn at_speed(mut self, plan: StatePlan) -> Self {
        println!("at-speed state check: {}", plan.describe());
        self.state = Some(plan);
        self.verbose_left = 0;
        self.watch_on = false;
        self
    }

    /// Read the state samples still pending after the last edge.
    pub fn finish_state(&mut self) -> Result<()> {
        if let Some(t) = self.mc.eng.probes.last_time() {
            self.mc.eng.advance_to(t)?;
        }
        Ok(())
    }

    fn build_fast(&mut self) {
        let pm = &self.pins;
        let mut ids: Vec<u32> = pm.cells.keys().copied().collect();
        ids.sort();
        let mut v = Vec::new();
        let mut add = |pos, net, kind, cell| {
            v.push(PinCheck { pos, dense: self.gate.dense_net(net), kind, cell, net, seen: 0 })
        };
        for id in ids {
            for p in pm.inputs.get(&id).map(|v| v.as_slice()).unwrap_or(&[]) {
                add(p.pos, p.net, PinKind::Input, id);
            }
            for o in pm.outputs.get(&id).map(|v| v.as_slice()).unwrap_or(&[]) {
                add(o.pos, o.net, if pm.is_dff(id) { PinKind::Flop } else { PinKind::Output }, id);
            }
        }
        for (_, n, p) in &pm.ports {
            add(*p, *n, PinKind::Port, u32::MAX);
        }
        self.fast = v;
    }

    /// Content check: every storage repeater of every register-file macro
    /// (both planes) against the gate model's memory. A mismatch counts as
    /// a wrong cycle.
    fn check_mems(&mut self) {
        self.mem_bad = false;
        self.check_tapes();
        if self.pins.mems.is_empty() {
            return;
        }
        let gate: HashMap<u32, Vec<u64>> =
            self.gate.mem_contents().into_iter().map(|(c, d)| (c, d.to_vec())).collect();
        let eng = &mut *self.mc.eng;
        let mut bad = Vec::new();
        let mut bits = 0usize;
        for (cid, planes) in &self.pins.mems {
            let data = &gate[cid];
            for (p, plane) in planes.iter().enumerate() {
                for (w, word) in plane.iter().enumerate() {
                    for (b, pos) in word.iter().enumerate() {
                        bits += 1;
                        let want = data[w] >> b & 1 == 1;
                        if eng.level_at(*pos) != want {
                            bad.push((*cid, p, w, b, want));
                        }
                    }
                }
            }
        }
        if self.mem_checks == 0 {
            println!("lockstep: register-file content check on {} storage bits per sample", bits);
        }
        self.mem_checks += 1;
        if !bad.is_empty() {
            self.mem_wrong_cycles += 1;
            if self.mem_wrong_cycles <= 3 {
                println!(
                    "lockstep cycle {}: {} macro storage bits differ from the gate model, first (cell, plane, word, bit, want) {:?}",
                    self.abs_cycle,
                    bad.len(),
                    &bad[..bad.len().min(8)]
                );
            }
        }
        self.mem_bad |= !bad.is_empty();
    }

    /// The first row of every tape bank with an output row against the gate
    /// model's (the output row is the bank's D pins, compared as pins). A
    /// mismatch counts as a wrong cycle.
    fn check_tapes(&mut self) {
        if self.pins.tapes.is_empty() {
            return;
        }
        let row_bits = self.pins.tape_bits(&self.gate);
        let bits = row_bits.len();
        let eng = &mut *self.mc.eng;
        let bad: Vec<(u32, usize, bool)> =
            row_bits.into_iter().filter(|&(_, _, pos, want)| eng.level_at(pos) != want).map(|(c, b, _, want)| (c, b, want)).collect();
        if self.tape_checks == 0 {
            println!("lockstep: tape bank first-row check on {} bits per sample", bits);
        }
        self.tape_checks += 1;
        if !bad.is_empty() {
            self.mem_wrong_cycles += 1;
            if self.mem_wrong_cycles <= 3 {
                println!(
                    "lockstep cycle {}: {} tape first-row bits differ from the gate model, first (cell, bit, want) {:?}",
                    self.abs_cycle,
                    bad.len(),
                    &bad[..bad.len().min(8)]
                );
            }
        }
        self.mem_bad |= !bad.is_empty();
    }

    /// Same check as the verbose path, without the diagnosis.
    fn compare_fast(&mut self) {
        if self.fast.is_empty() {
            self.build_fast();
        }
        let eng = &mut *self.mc.eng;
        let mut any = false;
        let ports_only = self.state.is_some();
        for p in &mut self.fast {
            if ports_only && p.kind != PinKind::Port {
                continue;
            }
            let mv = eng.level_at(p.pos);
            p.seen |= 1 << mv as u8;
            any |= mv != p.dense.map_or(false, |d| self.gate.value_at(d));
        }
        if any || self.mem_bad {
            self.wrong_cycles += 1;
            self.first_wrong.get_or_insert(self.abs_cycle);
        }
    }

    /// In-world toggle coverage at the sample points (non-verbose cycles).
    pub fn toggle_report(&self, out: Option<&std::path::Path>) -> Result<()> {
        for (kind, k) in [
            ("flop outputs", PinKind::Flop),
            ("gate outputs", PinKind::Output),
            ("input pins", PinKind::Input),
            ("output ports", PinKind::Port),
        ] {
            let l: Vec<(String, u8)> = self
                .fast
                .iter()
                .filter(|p| p.kind == k)
                .map(|p| {
                    let c = self.pins.cells.get(&p.cell).map_or("port", |c| c.0.as_str());
                    (format!("{} net {} {}", c, p.net, self.pins.name(p.net)), p.seen)
                })
                .collect();
            super::cpu_program::toggle_summary(kind, &l, out)?;
        }
        Ok(())
    }

    fn compare(&mut self) -> Result<()> {
        if self.compared {
            return Ok(());
        }
        self.compared = true;
        self.step_watch_to_sample()?;
        self.mc.to_sample()?;
        self.mc_next_edge_hint = self.mc.next_edge();
        self.watch_done();
        if self.state.is_none() {
            self.check_mems();
        }
        if self.verbose_left == 0 && !self.watch_on {
            self.compare_fast();
            return Ok(());
        }
        let gate: HashMap<NetId, bool> = self.gate.net_values().into_iter().collect();
        let gv_of = |n: NetId| gate.get(&n).copied().unwrap_or(false);
        let mut pin: HashMap<(u32, String), bool> = HashMap::new();
        let mut ids: Vec<u32> = self.pins.cells.keys().copied().collect();
        ids.sort();
        let pm = &self.pins;
        let eng = &mut *self.mc.eng;
        let mut flop_wrong = Vec::new();
        let mut flop_total = 0;
        let mut gate_root = Vec::new(); // inputs right, output wrong
        let mut wire_root = Vec::new(); // driver right, sink pin wrong
        let (mut outs_wrong, mut ins_wrong) = (0, 0);
        for id in &ids {
            let dff = pm.is_dff(*id);
            let mut in_ok = true;
            for p in pm.inputs.get(id).map(|v| v.as_slice()).unwrap_or(&[]) {
                let mv = eng.level_at(p.pos);
                pin.insert((*id, p.port.clone()), mv);
                // (the clock is low in the gate model at every sample)
                let gv = gv_of(p.net);
                if mv != gv {
                    in_ok = false;
                    ins_wrong += 1;
                    let src = pm.paths.get(&p.net).and_then(|w| w.first()).and_then(|w| w.first());
                    if src.map_or(false, |c| eng.level_at(to_world(*c, pm.origin)) == gv) {
                        wire_root.push((*id, p.port.clone(), p.net, gv));
                    }
                }
            }
            for o in pm.outputs.get(id).map(|v| v.as_slice()).unwrap_or(&[]) {
                let mv = eng.level_at(o.pos);
                pin.insert((*id, o.port.clone()), mv);
                let gv = gv_of(o.net);
                if mv != gv {
                    outs_wrong += 1;
                    if dff {
                        flop_total += 1;
                        // root flops: those that did not just inherit a wrong D
                        // (macros have no single D: always reported)
                        let d_ok = match pm.inputs[id].iter().find(|p| p.port == "D") {
                            Some(d) => self.prev_pin.get(&(*id, "D".to_string())) == self.prev_gate.get(&d.net),
                            None => true,
                        };
                        if d_ok {
                            flop_wrong.push((*id, o.net, gv));
                        }
                    } else if in_ok {
                        gate_root.push((*id, o.net, gv));
                    }
                }
            }
        }
        let ports_wrong: Vec<&str> = pm
            .ports
            .iter()
            .filter(|(_, n, p)| eng.level_at(*p) != gv_of(*n))
            .map(|(s, _, _)| s.as_str())
            .collect();
        if self.watch_on {
            let mut w = Vec::new();
            for id in &ids {
                let clk = pm.inputs.get(id).and_then(|v| v.iter().find(|p| p.port == "C")).map(|p| p.pos);
                let dff = pm.is_dff(*id);
                for p in pm.inputs.get(id).map(|v| v.as_slice()).unwrap_or(&[]) {
                    let gv = gv_of(p.net);
                    if pin.get(&(*id, p.port.clone())) != Some(&gv) {
                        let c = if dff && p.port != "C" { clk } else { None };
                        w.push(Watch {
                            cell: *id, port: p.port.clone(), pos: p.pos, want: gv, clk: c,
                            first_ok: None, flipped: false, c_rise: None, c_was: false,
                        });
                    }
                }
                for o in pm.outputs.get(id).map(|v| v.as_slice()).unwrap_or(&[]) {
                    let gv = gv_of(o.net);
                    if pin.get(&(*id, o.port.clone())) != Some(&gv) {
                        w.push(Watch {
                            cell: *id, port: o.port.clone(), pos: o.pos, want: gv, clk: None,
                            first_ok: None, flipped: false, c_rise: None, c_was: false,
                        });
                    }
                }
            }
            if flop_total > 0 {
                self.settle_summary.q_wrong_cycles += 1;
            }
            for x in w.iter_mut() {
                if let Some(c) = x.clk {
                    x.c_was = eng.level_at(c);
                }
            }
            self.watch = w;
            self.watch_edge = self.mc_next_edge_hint;
        }
        let any = outs_wrong + ins_wrong + ports_wrong.len() > 0 || self.mem_bad;
        if any {
            self.wrong_cycles += 1;
        }
        if self.verbose_left > 0 {
            println!(
                "lockstep cycle {}: outputs wrong {} (flops {}, with a right D before the edge: {}), input pins wrong {}, ports wrong {}; roots: gate {} wire {}",
                self.abs_cycle, outs_wrong, flop_total, flop_wrong.len(), ins_wrong, ports_wrong.len(),
                gate_root.len(), wire_root.len()
            );
        }
        if any && self.first_wrong.is_none() {
            self.first_wrong = Some(self.abs_cycle);
        }
        if any && self.verbose_left > 0 {
            self.verbose_left -= 1;
            let lim = 30;
            let early = flop_wrong
                .iter()
                .filter(|(id, _, _)| {
                    self.trace.get(id).map_or(false, |t| match t.c_rise {
                        Some(c) => t.d_changes.iter().any(|&d| d <= c),
                        None => true,
                    })
                })
                .count();
            println!(
                "  root flops whose D pin changed at or before their own C rise: {} of {}",
                early,
                flop_wrong.len()
            );
            for (id, net, gv) in flop_wrong.iter().take(lim) {
                let t = self.trace.get(id).cloned().unwrap_or_default();
                let at = pm.outputs[id].iter().find(|o| o.net == *net).map(|o| o.grid);
                let Some(d) = pm.inputs[id].iter().find(|p| p.port == "D") else {
                    println!("  macro {} {} output net {} '{}' at {:?}: gate={} mc={}", id, pm.cells[id].1, net, pm.name(*net), at, *gv as u8, !*gv as u8);
                    continue;
                };
                println!(
                    "  flop {} net {} '{}' at {:?}: Q gate={} mc={} | D net {} '{}' before edge={:?} now={:?} | C rise +{:?} (sta {:?}), D changes +{:?}, predicted hold slack {:?}",
                    id, net, pm.name(*net), at, *gv as u8, !*gv as u8,
                    d.net, pm.name(d.net),
                    self.prev_pin.get(&(*id, "D".into())), pin.get(&(*id, "D".into())),
                    t.c_rise, self.clk_arr.get(id), t.d_changes, self.hold_slack.get(id)
                );
            }
            for (id, net, gv) in gate_root.iter().take(lim) {
                println!(
                    "  gate-root {} {} net {} '{}' gate={} at {:?}; inputs (port, net, strength) {:?}",
                    id, pm.cells[id].1, net, pm.name(*net), *gv as u8, pm.outputs[id][0].grid,
                    pm.inputs[id].iter().map(|p| (p.port.as_str(), p.net, power(eng, p.pos))).collect::<Vec<_>>()
                );
            }
            for (id, port, net, gv) in wire_root.iter().take(lim) {
                let pr = pm.inputs[id].iter().find(|p| &p.port == port).unwrap();
                print!(
                    "  wire-root net {} '{}' gate={} sink {} {}.{} at {:?}:",
                    net, pm.name(*net), *gv as u8, id, pm.cells[id].1, port, pr.grid
                );
                let mut at = pr.grid;
                for _ in 0..12 {
                    let Some(p) = pm.paths[net].iter().find(|p| p.last() == Some(&at)) else { break };
                    let s: Vec<String> = p
                        .iter()
                        .rev()
                        .map(|c| {
                            let w = to_world(*c, pm.origin);
                            let r = matches!(eng.mc.world.get_block(w), Block::Repeater(_));
                            format!("{},{},{}={}{}", c.x, c.y, c.z, power(eng, w), if r { "R" } else { "" })
                        })
                        .collect();
                    print!(" [{}]", s.join(" "));
                    if p[0] == at {
                        break;
                    }
                    at = p[0];
                }
                println!();
            }
        }
        self.prev_pin = pin;
        self.prev_gate = gate;
        Ok(())
    }

    /// Follow the watched pins tick by tick up to `t` (absolute).
    fn step_watch(&mut self, t: u64) -> Result<()> {
        if self.watch.is_empty() {
            return Ok(());
        }
        let edge = self.watch_edge as i64;
        let eng = &mut *self.mc.eng;
        while eng.now < t {
            let n = eng.now + 1;
            eng.advance_to(n)?;
            let rel = n as i64 - edge;
            for w in self.watch.iter_mut() {
                let v = eng.level_at(w.pos);
                if let Some(c) = w.clk {
                    let cv = eng.level_at(c);
                    if cv && !w.c_was && w.c_rise.is_none() {
                        w.c_rise = Some(rel);
                    }
                    w.c_was = cv;
                }
                let before_c = w.c_rise.is_none();
                if v == w.want && w.first_ok.is_none() {
                    w.first_ok = Some(rel);
                } else if v != w.want && w.first_ok.is_some() && w.clk.is_some() && before_c {
                    w.flipped = true;
                }
            }
        }
        Ok(())
    }

    fn step_watch_to_sample(&mut self) -> Result<()> {
        let t = self.mc.sample_time();
        self.step_watch(t)
    }

    /// Fold the followed pins into the summary and print the worst ones.
    fn watch_done(&mut self) {
        if self.watch.is_empty() {
            return;
        }
        let s = &mut self.settle_summary;
        let mut lines = Vec::new();
        for w in &self.watch {
            s.pins += 1;
            match w.first_ok {
                None => s.never += 1,
                Some(t) => s.latest = s.latest.max(t),
            }
            if w.clk.is_some() {
                s.d_pins += 1;
                let late = match (w.first_ok, w.c_rise) {
                    (Some(ok), Some(c)) => {
                        let m = c - ok;
                        s.d_min_margin = Some(s.d_min_margin.map_or(m, |x| x.min(m)));
                        m < super::clocked::SETUP as i64 || w.flipped
                    }
                    _ => true,
                };
                s.d_late += late as usize;
            }
            lines.push((w.first_ok.unwrap_or(i64::MAX), w));
        }
        lines.sort_by_key(|l| std::cmp::Reverse(l.0));
        println!(
            "lockstep settle: {} pins wrong at the sample; settled (rt after lever rise): {:?}",
            self.watch.len(),
            lines
                .iter()
                .take(12)
                .map(|(_, w)| format!(
                    "{} {}.{} ok@{:?} C@{:?}{}",
                    w.cell, self.pins.cells[&w.cell].1, w.port, w.first_ok, w.c_rise,
                    if w.flipped { " FLIPPED" } else { "" }
                ))
                .collect::<Vec<_>>()
        );
        self.watch.clear();
    }

    /// Step tick by tick from the rising edge to the point where inputs
    /// change again, recording C rises and D changes.
    fn trace_edge(&mut self) -> Result<()> {
        let flops: Vec<(u32, BlockPos, BlockPos)> = self
            .pins
            .cells
            .keys()
            .filter(|id| self.pins.is_dff(**id))
            .filter_map(|id| {
                let v = &self.pins.inputs[id];
                let f = |n: &str| v.iter().find(|p| p.port == n).map(|p| p.pos);
                Some((*id, f("C")?, f("D")?))
            })
            .collect();
        let edge = self.mc.next_edge();
        let span = self.mc.apply_delay;
        self.trace.clear();
        let eng = &mut *self.mc.eng;
        let mut last: HashMap<u32, (bool, bool)> = HashMap::new();
        for (id, c, d) in &flops {
            last.insert(*id, (eng.level_at(*c), eng.level_at(*d)));
        }
        for t in 0..=span {
            eng.advance_to(edge + t)?;
            for (id, c, d) in &flops {
                let now = (eng.level_at(*c), eng.level_at(*d));
                let l = last.get_mut(id).unwrap();
                let e = self.trace.entry(*id).or_default();
                if now.0 && !l.0 && e.c_rise.is_none() {
                    e.c_rise = Some(t as u32);
                }
                if now.1 != l.1 {
                    e.d_changes.push(t as u32);
                }
                *l = now;
            }
        }
        if !self.checked_clk {
            self.checked_clk = true;
            let mut diff: HashMap<i32, usize> = HashMap::new();
            let mut never = 0;
            for (id, _, _) in &flops {
                let sta = self.clk_arr.get(id).copied().unwrap_or(0);
                match self.trace[id].c_rise {
                    Some(c) => *diff.entry(c as i32 - sta).or_default() += 1,
                    None => never += 1,
                }
            }
            let mut v: Vec<_> = diff.into_iter().collect();
            v.sort();
            println!(
                "clock arrival measured - STA (rt, flops): {:?}; never rose within {} rt: {}",
                v, span, never
            );
        }
        Ok(())
    }
}

impl LockstepPort<'_> {
    pub fn watch_enabled(&self) -> bool {
        self.watch_on
    }
    pub fn finish_watch(&mut self) {
        self.watch_done();
    }
}

impl CpuPort for LockstepPort<'_> {
    fn set_resetn(&mut self, level: bool) -> Result<()> {
        GatePort(&mut self.gate).set_resetn(level)?;
        self.mc.set_resetn(level)
    }
    fn drive(&mut self, ready: bool, rdata: u32) -> Result<()> {
        self.compared = false;
        let t = self.mc.next_edge() - self.mc.period + self.mc.apply_delay;
        self.step_watch(t)?;
        GatePort(&mut self.gate).drive(ready, rdata)?;
        self.mc.drive(ready, rdata)
    }
    fn sample(&mut self) -> Result<BusSample> {
        let s = self.mc.sample()?;
        self.compare()?;
        Ok(s)
    }
    fn clock_edge(&mut self) -> Result<()> {
        self.compare()?;
        let e = self.mc.next_edge() + 1;
        self.step_watch(e)?;
        CpuPort::clock_edge(&mut GatePort(&mut self.gate))?;
        if let Some(plan) = &self.state {
            let edge = self.mc.next_edge();
            plan.schedule(self.mc.eng, &self.pins, &self.gate, edge);
        }
        if self.verbose_left > 0 {
            self.trace_edge()?;
        }
        CpuPort::clock_edge(&mut self.mc)?;
        self.abs_cycle += 1;
        Ok(())
    }
}

impl PinPort for LockstepPort<'_> {
    fn apply(&mut self, inputs: &[(&str, usize, u32)]) -> Result<()> {
        // same order as CpuPort::drive: settle watch up to the apply time
        self.compared = false;
        let t = self.mc.next_edge() - self.mc.period + self.mc.apply_delay;
        self.step_watch(t)?;
        GatePort(&mut self.gate).apply(inputs)?;
        self.mc.apply(inputs)
    }
    fn read(&mut self, name: &str, width: usize) -> Result<u32> {
        let v = self.mc.read(name, width)?;
        self.compare()?;
        Ok(v)
    }
    fn clock_edge(&mut self) -> Result<()> {
        CpuPort::clock_edge(self)
    }
}

// ------------------------------------------------- at-speed state check

/// Guard (rt) kept on both sides of every state sampling window.
pub const STATE_GUARD: i64 = 2;

/// One thing read by the at-speed state check.
#[derive(Clone)]
enum StateItem {
    /// a sequential cell's output pin (flop Q, macro RD bit) and its dense
    /// gate-level net
    Pin { pos: BlockPos, dense: Option<usize>, cell: u32 },
    /// one storage bit of a register-file macro: (index into `PinMap::mems`,
    /// plane, word, bit)
    Mem { m: usize, plane: usize, word: usize, bit: usize, cell: u32 },
    /// one bit of a tape bank's first row: (index into `PinMap::tapes`, bit)
    Row { t: usize, bit: usize, cell: u32 },
}

/// At-speed state sign-off: every sequential cell output and every
/// register-file storage bit is read once per cycle inside its own stable
/// window and compared with the gate model's state after the same edge.
///
/// For a cell whose clock reaches its C pin `ca` rt after the lever rises
/// at E_k, which launches `launch` rt after its own C rise (the clock high
/// time for falling-launch flops and macros, else 0) and whose outputs are
/// final `d` rt after that (clk->Q, or the macro access), the state captured
/// at edge k is visible from E_k + ca + launch + d until the next launch at
/// E_{k+1} + ca + launch. The window keeps `STATE_GUARD` on both sides;
/// cells whose windows overlap share one sample instant (the middle of the
/// common part), which gives 1-3 samples per cycle on the CPUs.
///
/// A wrong capture at edge k (late D, wrong enable, corrupted write) shows
/// as a wrong output or storage bit in the window after edge k, so the
/// check is exact for the design's state; it does not need every
/// combinational pin to have settled at one global instant.
pub struct StatePlan {
    /// (offset after E_k, items)
    groups: Vec<(u64, Vec<StateItem>)>,
    pub items: usize,
    /// cells whose window was empty at this period (sampled at its middle)
    pub empty_windows: usize,
}

impl StatePlan {
    pub fn build(
        pins: &PinMap,
        lib: &CellLibrary,
        clk_arr: &HashMap<u32, i32>,
        gate: &PostPnrSim,
        period: u32,
        launch: u32,
    ) -> Self {
        let p = period as i64;
        let g = STATE_GUARD;
        // (lo, hi, item) relative to E_k
        let mut w: Vec<(i64, i64, StateItem)> = Vec::new();
        let mut empty = 0usize;
        let mut ids: Vec<u32> = pins.cells.keys().copied().filter(|id| pins.is_dff(*id)).collect();
        ids.sort();
        // Q launches `launch` rt after the clock rise (falling-launch flops,
        // macros); pulsed latches (`synthesis.dff: pulse`) launch on the rise
        // and only the macros on the fall (`StaReport::flop_launch`)
        let launch_of = |ty: &str| -> i64 {
            if lib.dff_pulse && !lib.macros.contains_key(ty) { 0 } else { launch as i64 }
        };
        // `keep`: rt after the next launch for which the state is still
        // there (0: it may move at once; a tape bank states its earliest
        // change, `BankTiming::d_min` / `row1_min`)
        let window = |cell: u32, d: i64, keep: i64, empty: &mut usize| -> (i64, i64) {
            let ca = clk_arr.get(&cell).copied().unwrap_or(0) as i64;
            let launch = launch_of(&pins.cells[&cell].1);
            let lo = ca + launch + d + g;
            let hi = p + ca + launch + keep - 1 - g;
            if lo > hi {
                *empty += 1;
                let m = (lo + hi) / 2;
                (m, m)
            } else {
                (lo, hi)
            }
        };
        for id in &ids {
            let ty = &pins.cells[id].1;
            let d = match lib.macros.get(ty) {
                Some(m) => m.timing.access as i64,
                None => lib.get(ty).map_or(1, |c| c.delay_ticks as i64),
            };
            let keep = lib.macros.get(ty).and_then(|m| m.out_min()).map_or(0, |k| k.max(0) as i64);
            let (lo, hi) = window(*id, d, keep, &mut empty);
            for o in pins.outputs.get(id).map(|v| v.as_slice()).unwrap_or(&[]) {
                w.push((lo, hi, StateItem::Pin { pos: o.pos, dense: gate.dense_net(o.net), cell: *id }));
            }
        }
        for (mi, (cid, planes)) in pins.mems.iter().enumerate() {
            let d = lib
                .macros
                .get(&pins.cells[cid].1)
                .map_or(0, |m| m.timing.access as i64);
            // a shift loop's words move after the RISE: stable from `settle`
            // after it to the next one
            let settle = match lib.macros.get(&pins.cells[cid].1).map(|m| &m.kind) {
                Some(crate::celllib::mem::MacroKind::Shift(meta)) => meta.timing.as_ref().map(|t| t.settle as i64),
                _ => None,
            };
            let (lo, hi) = match settle {
                Some(s) => {
                    let ca = clk_arr.get(cid).copied().unwrap_or(0) as i64;
                    let (lo, hi) = (ca + s + g, p + ca - 1 - g);
                    if lo > hi {
                        empty += 1;
                    }
                    (lo.min((lo + hi) / 2), hi.max((lo + hi) / 2))
                }
                None => window(*cid, d, 0, &mut empty),
            };
            for (pl, plane) in planes.iter().enumerate() {
                for (wd, word) in plane.iter().enumerate() {
                    for b in 0..word.len() {
                        w.push((lo, hi, StateItem::Mem { m: mi, plane: pl, word: wd, bit: b, cell: *cid }));
                    }
                }
            }
        }
        // a tape bank's first row holds the word read at edge k from
        // `row1_ready` after that fall until `row1_min` after the next one
        // (its own window: with an output row it may end after the next
        // edge, and the row is ready only just before the next fall)
        for (ti, (cid, row)) in pins.tapes.iter().enumerate() {
            let Some(t) = lib.macros.get(&pins.cells[cid].1).and_then(|m| m.tape()) else { continue };
            let (lo, hi) = window(*cid, t.row1_ready as i64, t.row1_min.max(0) as i64, &mut empty);
            for b in 0..row.len() {
                w.push((lo, hi, StateItem::Row { t: ti, bit: b, cell: *cid }));
            }
        }
        // interval stabbing, sorted by window start
        w.sort_by_key(|x| (x.0, x.1));
        let mut groups: Vec<(u64, Vec<StateItem>)> = Vec::new();
        let (mut glo, mut ghi, mut cur): (i64, i64, Vec<StateItem>) = (0, 0, Vec::new());
        let items = w.len();
        for (lo, hi, it) in w {
            if !cur.is_empty() && lo <= ghi && hi >= glo {
                glo = glo.max(lo);
                ghi = ghi.min(hi);
                cur.push(it);
                continue;
            }
            if !cur.is_empty() {
                groups.push((((glo + ghi) / 2).max(1) as u64, std::mem::take(&mut cur)));
            }
            glo = lo;
            ghi = hi;
            cur.push(it);
        }
        if !cur.is_empty() {
            groups.push((((glo + ghi) / 2).max(1) as u64, cur));
        }
        StatePlan { groups, items, empty_windows: empty }
    }

    /// Schedule the reads for the state captured at the edge at `edge`
    /// (absolute rt), with the gate model already stepped past that edge.
    pub fn schedule(&self, eng: &mut Engine, pins: &PinMap, gate: &PostPnrSim, edge: u64) {
        let mems: HashMap<u32, Vec<u64>> = if pins.mems.is_empty() {
            HashMap::new()
        } else {
            gate.mem_contents().into_iter().map(|(c, d)| (c, d.to_vec())).collect()
        };
        let rows: HashMap<u32, u64> = if pins.tapes.is_empty() {
            HashMap::new()
        } else {
            gate.tape_rows().into_iter().map(|(c, r1, _)| (c, r1)).collect()
        };
        for (off, items) in &self.groups {
            let t = edge + off;
            for it in items {
                match it {
                    StateItem::Pin { pos, dense, cell } => {
                        eng.probes.add(t, *pos, dense.map_or(false, |d| gate.value_at(d)), *cell)
                    }
                    StateItem::Mem { m, plane, word, bit, cell } => {
                        let want = mems.get(cell).map_or(false, |d| d[*word] >> *bit & 1 == 1);
                        eng.probes.add(t, pins.mems[*m].1[*plane][*word][*bit], want, *cell)
                    }
                    StateItem::Row { t: ti, bit, cell } => {
                        let want = rows.get(cell).map_or(false, |r| r >> *bit & 1 == 1);
                        eng.probes.add(t, pins.tapes[*ti].1[*bit], want, *cell)
                    }
                }
            }
        }
    }

    /// (offset after the edge, state bits read there) of every sample.
    pub fn samples(&self) -> Vec<(u64, usize)> {
        self.groups.iter().map(|g| (g.0, g.1.len())).collect()
    }

    /// Print the plan once.
    pub fn describe(&self) -> String {
        format!(
            "{} state bits in {} samples per cycle at +{:?} rt after the edge{}",
            self.items,
            self.groups.len(),
            self.groups.iter().map(|g| g.0).collect::<Vec<_>>(),
            if self.empty_windows > 0 {
                format!("; {} cells have no stable window at this period", self.empty_windows)
            } else {
                String::new()
            }
        )
    }
}

/// Summary line for an engine's state probes; true when clean.
pub fn state_verdict(eng: &Engine, pins: &PinMap) -> bool {
    let p = &eng.probes;
    println!(
        "at-speed state: {} of {} state reads wrong over {} samples{}",
        p.wrong_n,
        p.checks,
        p.samples,
        if p.late > 0 { format!(" ({} samples reached late)", p.late) } else { String::new() }
    );
    for (t, cell, pos) in p.wrong.iter().take(8) {
        let c = pins.cells.get(cell).map_or(("?", "?"), |c| (c.0.as_str(), c.1.as_str()));
        println!("  at {} rt: cell {} {} {} reads wrong at {:?}", t, cell, c.1, c.0, pos);
    }
    crate::run::metric_add("state_wrong", (p.wrong_n + p.late) as i64);
    p.wrong_n == 0 && p.late == 0 && p.checks > 0
}
