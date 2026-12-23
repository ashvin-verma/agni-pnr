//! Vanilla torch burnout (rule VAN.BURN.1): a static bound on how often each
//! redstone torch can turn off.
//!
//! Vanilla Minecraft burns a torch out when it is forced to turn off more
//! than eight times in 60 game ticks (Minecraft Wiki, Redstone_Torch,
//! Behavior; we use the stricter 8 turn-offs in 30 rt). It then stays off
//! until its recent turn-offs drop below that: the circuit is wrong. MCHPRS has no burnout, so sign-off in MCHPRS cannot
//! see it.
//!
//! The bound is an event-time analysis over one clock period, built from
//! the STA's delay model:
//! - every net carries the set of redstone ticks (mod the period) at which
//!   it can change: flop Q at clock arrival + clk->Q (+ high time for
//!   falling-edge launch), primary inputs at the input apply time, the clock
//!   at its rise (0) and fall (high);
//! - a sink pin sees its net's set shifted by the routed wire delay to that
//!   pin (repeater delays, `net_cell_arrivals`);
//! - inside a cell, every path from an input pin to a torch or an output pin
//!   shifts the set by that path's delay (`macro_sta::Graph::delay_sets`, all
//!   distinct path delays, not only min and max). Reconvergent paths of
//!   different lengths are exactly where glitches come from.
//!
//! A torch toggles at most once per event slot, so in any 31-slot window
//! (30 rt) with n slots it turns off at most ceil(n/2) times; burnout needs
//! 8, so n <= 14 is safe. The bound is conservative: it ignores logical
//! masking (a slot where the input cannot actually change the torch) and
//! counts the weak-power relay of dust that does not point into a solid.
//! Macros are modelled as registered: every data pin changes once per
//! cycle at the falling edge, C at both edges.
//!
//! `TorchMonitor` is the measured counterpart: the exact vanilla rule
//! applied to every torch turn-off in an MCHPRS run. The turn-offs come from
//! redpiler's own log (`Engine::with_torch_log`, the MCHPRS fork's
//! `Compiler::log_torch_offs`) or, where the backend cannot log, from the
//! interpreted engine (`McSim::tick`); both give the same events.

use super::clocked::net_cell_arrivals;
use crate::celllib::macro_sta::Graph as CellGraph;
use crate::celllib::{CellDef, CellLibrary, PortDirection, Pos3};
use crate::netlist::{NetId, Netlist};
use crate::placer::Placement;
use crate::router::RoutingResult;
use std::collections::{HashMap, HashSet, VecDeque};

/// Vanilla's window: 60 game ticks = 30 rt (inclusive span).
pub const WINDOW_RT: usize = 30;
/// Vanilla burns a torch out at its 8th turn-off within the window.
pub const BURN_OFFS: usize = 8;
/// Most event slots in a window that cannot reach BURN_OFFS turn-offs.
pub const MAX_SAFE_SLOTS: usize = 2 * BURN_OFFS - 2;
/// Longest internal path delay considered (macros: up to ~130 rt access).
const CAP: usize = 512;
/// Event horizon when there is no clock period (combinational vectors).
const LINEAR: usize = 8192;

#[derive(Debug, Clone, Copy)]
pub struct BurnCfg {
    /// clock period in rt; None = one input event, no wrap
    pub period: Option<u32>,
    /// clock high time (falling-edge launch offset)
    pub high: u32,
    /// rt after the rise at which primary inputs change
    pub apply: u32,
}

#[derive(Debug, Clone)]
pub struct BurnHit {
    pub cell: u32,
    pub cell_type: String,
    pub torch: Pos3,
    /// event slots in the worst 30-rt window
    pub slots: usize,
}

#[derive(Debug, Default, Clone)]
pub struct BurnReport {
    pub torches: usize,
    pub cells: usize,
    /// worst window over all torches
    pub worst: Option<BurnHit>,
    /// torches whose bound reaches BURN_OFFS turn-offs (slots > MAX_SAFE_SLOTS)
    pub violations: Vec<BurnHit>,
    /// torches by worst-window slots: 1-2, 3-6, 7-10, 11-14, >14
    pub hist: [usize; 5],
    pub secs: f64,
}

impl BurnReport {
    pub fn line(&self) -> String {
        let w = self.worst.as_ref().map_or("-".to_string(), |h| {
            format!("{} slots ({} turn-offs) at cell {} {} torch {:?}", h.slots, h.slots.div_ceil(2), h.cell, h.cell_type, h.torch)
        });
        format!(
            "VAN.BURN.1 torch burnout bound: {} torches in {} cells, worst window {}, slots/30rt hist [1-2 {}, 3-6 {}, 7-10 {}, 11-14 {}, >14 {}], violations {} (limit {} slots = {} turn-offs), {:.2}s",
            self.torches, self.cells, w, self.hist[0], self.hist[1], self.hist[2], self.hist[3], self.hist[4],
            self.violations.len(), MAX_SAFE_SLOTS, BURN_OFFS - 1, self.secs
        )
    }
}

/// Circular event set over `p` slots.
#[derive(Clone)]
struct Ev {
    w: Vec<u64>,
}

impl Ev {
    fn new(p: usize) -> Self {
        Ev { w: vec![0; p.div_ceil(64)] }
    }
    fn set(&mut self, t: i64, p: usize) {
        let t = t.rem_euclid(p as i64) as usize;
        self.w[t / 64] |= 1 << (t % 64);
    }
    fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.w.iter().enumerate().flat_map(|(i, &x)| {
            let mut x = x;
            std::iter::from_fn(move || {
                if x == 0 {
                    return None;
                }
                let b = x.trailing_zeros() as usize;
                x &= x - 1;
                Some(i * 64 + b)
            })
        })
    }
    /// self |= src shifted by every delay in `ds`
    fn or_shift(&mut self, src: &Ev, shift: i64, ds: &[u16], p: usize) {
        for t in src.iter() {
            for &d in ds {
                self.set(t as i64 + shift + d as i64, p);
            }
        }
    }
    fn is_empty(&self) -> bool {
        self.w.iter().all(|&x| x == 0)
    }
    /// most set slots in any WINDOW_RT+1 consecutive slots (circular)
    fn max_window(&self, p: usize, circular: bool) -> usize {
        let pts: Vec<usize> = self.iter().collect();
        if pts.is_empty() {
            return 0;
        }
        let span = WINDOW_RT;
        let mut all = pts.clone();
        if circular {
            all.extend(pts.iter().map(|t| t + p));
        }
        let (mut best, mut j) = (0, 0);
        for i in 0..all.len() {
            while all[i] - all[j] > span {
                j += 1;
            }
            best = best.max(i - j + 1);
        }
        best.min(pts.len())
    }
}

/// Internal delay sets of one cell type: per input pin, to each torch and
/// to each output pin.
pub(super) struct CellSets {
    pub(super) torches: Vec<Pos3>,
    /// pin name -> per torch: distinct path delays
    pub(super) to_torch: HashMap<String, Vec<Vec<u16>>>,
    /// pin name -> per output pin name: distinct path delays
    to_out: HashMap<String, Vec<(String, Vec<u16>)>>,
}

fn bits(v: &[u64]) -> Vec<u16> {
    let mut out = Vec::new();
    for (i, &x) in v.iter().enumerate() {
        let mut x = x;
        while x != 0 {
            out.push((i * 64 + x.trailing_zeros() as usize) as u16);
            x &= x - 1;
        }
    }
    out
}

pub(super) fn cell_sets(def: &CellDef) -> CellSets {
    let g = CellGraph::build(&def.blocks);
    let torches: Vec<Pos3> = def.blocks.iter().filter(|b| b.block.contains("torch")).map(|b| b.pos).collect();
    let tn: Vec<Option<usize>> = torches.iter().map(|p| g.node_at(*p)).collect();
    let outs: Vec<(&str, Option<usize>)> = def
        .ports
        .iter()
        .filter(|p| p.direction == PortDirection::Output)
        .map(|p| (p.name.as_str(), g.node_at(p.position)))
        .collect();
    let mut to_torch = HashMap::new();
    let mut to_out = HashMap::new();
    for p in def.ports.iter().filter(|p| p.direction == PortDirection::Input) {
        let Some(sets) = g.delay_sets(p.position, CAP) else { continue };
        let torch_d = tn.iter().map(|n| n.map_or(Vec::new(), |n| bits(&sets[n]))).collect();
        let out_d = outs.iter().map(|(name, n)| (name.to_string(), n.map_or(Vec::new(), |n| bits(&sets[n])))).collect();
        to_torch.insert(p.name.clone(), torch_d);
        to_out.insert(p.name.clone(), out_d);
    }
    CellSets { torches, to_torch, to_out }
}

/// Static burnout bound of a routed design. `cfg.period` None analyses one
/// input change with no wrap (sim-mc's settle-per-vector use).
pub fn analyze(nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &RoutingResult, cfg: BurnCfg) -> BurnReport {
    let t0 = std::time::Instant::now();
    let p = cfg.period.map_or(LINEAR, |v| (v as usize).max(1));
    let circular = cfg.period.is_some();
    // without a period (sim-mc: settle after every change) the input
    // change, the clock rise and the clock fall are far apart
    let (rise, high, apply) = if circular {
        (0i64, cfg.high as i64, cfg.apply as i64)
    } else {
        (p as i64 / 3, p as i64 / 3, 0)
    };
    let arr = net_cell_arrivals(rt);
    let pin_pos = |cid: u32, ctype: &str, port: &str| -> Option<Pos3> {
        let q = lib.get(ctype)?.ports.iter().find(|x| x.name == port)?.position;
        Some(*pl.cell_positions.get(&cid)? + q)
    };
    let wire = |net: NetId, at: Option<Pos3>| -> i64 {
        at.and_then(|q| arr.get(&net).and_then(|m| m.get(&q)).copied()).unwrap_or(0) as i64
    };
    // internal delay sets per cell type that has torches or is combinational
    let mut sets: HashMap<&str, CellSets> = HashMap::new();
    for c in &nl.cells {
        if !sets.contains_key(c.cell_type.as_str()) {
            if let Some(def) = lib.get(&c.cell_type) {
                sets.insert(c.cell_type.as_str(), cell_sets(def));
            }
        }
    }
    // clock nets: driven by a top-level input and feeding a C pin
    let mut clock_nets: HashSet<NetId> = HashSet::new();
    for c in &nl.cells {
        if lib.capture_pins(&c.cell_type).is_some() {
            if let Some(&n) = c.connections.get("C").and_then(|v| v.first()) {
                clock_nets.insert(n);
            }
        }
    }
    let mut ev: HashMap<NetId, Ev> = HashMap::new();
    for n in &nl.nets {
        if let Some((cid, _)) = &n.driver {
            if *cid == u32::MAX {
                let mut e = Ev::new(p);
                if clock_nets.contains(&n.id) {
                    e.set(rise, p);
                    e.set(rise + high, p);
                } else {
                    e.set(apply, p);
                }
                ev.insert(n.id, e);
            }
        }
    }
    let conn = |c: &crate::netlist::Cell, port: &str| c.connections.get(port).and_then(|v| v.first()).copied();
    // sequential sources
    let mut seq_cells = Vec::new();
    let mut comb = Vec::new();
    for (i, c) in nl.cells.iter().enumerate() {
        let Some(def) = lib.get(&c.cell_type) else { continue };
        if lib.capture_pins(&c.cell_type).is_none() {
            comb.push(i);
            continue;
        }
        seq_cells.push(i);
        let clk = rise + conn(c, "C").map_or(0, |n| wire(n, pin_pos(c.id, &c.cell_type, "C")));
        let is_macro = lib.macros.contains_key(&c.cell_type);
        if is_macro {
            // registered model: data pins move once at the fall, C at both edges
            let cs = &sets[c.cell_type.as_str()];
            let mut outs: HashMap<String, Ev> = HashMap::new();
            for (pin, per_out) in &cs.to_out {
                let mut src = Ev::new(p);
                src.set(clk + high, p);
                if pin == "C" {
                    src.set(clk, p);
                }
                for (o, ds) in per_out {
                    outs.entry(o.clone()).or_insert_with(|| Ev::new(p)).or_shift(&src, 0, ds, p);
                }
            }
            for (o, e) in outs {
                if let Some(n) = conn(c, &o) {
                    ev.entry(n).or_insert_with(|| Ev::new(p)).w.iter_mut().zip(e.w).for_each(|(a, b)| *a |= b);
                }
            }
        } else {
            let fall = lib.dff_fall && matches!(c.cell_type.as_str(), "$_DFF_P_" | "$_DFFE_PP_");
            for q in def.ports.iter().filter(|x| x.direction == PortDirection::Output) {
                if let Some(n) = conn(c, &q.name) {
                    let t = clk + def.delay_ticks as i64 + if fall { high } else { 0 };
                    ev.entry(n).or_insert_with(|| Ev::new(p)).set(t, p);
                }
            }
        }
    }
    // combinational cells in topological order (DFS over input nets)
    let by_out: HashMap<NetId, usize> = comb
        .iter()
        .filter_map(|&i| {
            let c = &nl.cells[i];
            let def = lib.get(&c.cell_type)?;
            let o = def.ports.iter().find(|x| x.direction == PortDirection::Output)?;
            Some((conn(c, &o.name)?, i))
        })
        .collect();
    let mut order = Vec::new();
    let mut state: HashMap<usize, u8> = HashMap::new();
    for &r in &comb {
        if state.contains_key(&r) {
            continue;
        }
        let mut st = vec![(r, 0usize)];
        state.insert(r, 1);
        while let Some((i, k)) = st.pop() {
            let c = &nl.cells[i];
            let ins: Vec<NetId> = c.connections.values().filter_map(|v| v.first().copied()).collect();
            if k >= ins.len() {
                order.push(i);
                state.insert(i, 2);
                continue;
            }
            st.push((i, k + 1));
            if let Some(&j) = by_out.get(&ins[k]) {
                if !state.contains_key(&j) {
                    state.insert(j, 1);
                    st.push((j, 0));
                }
            }
        }
    }
    // pin event sets of one cell
    let pin_events = |c: &crate::netlist::Cell, ev: &HashMap<NetId, Ev>| -> Vec<(String, Ev)> {
        let Some(def) = lib.get(&c.cell_type) else { return Vec::new() };
        def.ports
            .iter()
            .filter(|x| x.direction == PortDirection::Input)
            .filter_map(|x| {
                let n = conn(c, &x.name)?;
                let src = ev.get(&n)?;
                let mut e = Ev::new(p);
                e.or_shift(src, wire(n, pin_pos(c.id, &c.cell_type, &x.name)), &[0], p);
                Some((x.name.clone(), e))
            })
            .collect()
    };
    for &i in &order {
        let c = &nl.cells[i];
        let cs = &sets[c.cell_type.as_str()];
        let pins = pin_events(c, &ev);
        let mut outs: HashMap<&str, Ev> = HashMap::new();
        for (pin, e) in &pins {
            for (o, ds) in cs.to_out.get(pin).into_iter().flatten() {
                outs.entry(o.as_str()).or_insert_with(|| Ev::new(p)).or_shift(e, 0, ds, p);
            }
        }
        for (o, e) in outs {
            if let Some(n) = conn(c, o) {
                if !e.is_empty() {
                    ev.insert(n, e);
                }
            }
        }
    }
    // every torch of every cell
    let mut rep = BurnReport::default();
    for c in &nl.cells {
        let Some(cs) = sets.get(c.cell_type.as_str()) else { continue };
        if cs.torches.is_empty() {
            continue;
        }
        rep.cells += 1;
        let is_macro = lib.macros.contains_key(&c.cell_type);
        let pins: Vec<(String, Ev)> = if is_macro {
            let clk = rise + conn(c, "C").map_or(0, |n| wire(n, pin_pos(c.id, &c.cell_type, "C")));
            cs.to_torch
                .keys()
                .map(|pin| {
                    let mut e = Ev::new(p);
                    e.set(clk + high, p);
                    if pin == "C" {
                        e.set(clk, p);
                    }
                    (pin.clone(), e)
                })
                .collect()
        } else {
            pin_events(c, &ev)
        };
        for (k, tp) in cs.torches.iter().enumerate() {
            let mut s = Ev::new(p);
            for (pin, e) in &pins {
                if let Some(ds) = cs.to_torch.get(pin).map(|v| &v[k]) {
                    s.or_shift(e, 0, ds, p);
                }
            }
            rep.torches += 1;
            let n = s.max_window(p, circular);
            let b = match n {
                0..=2 => 0,
                3..=6 => 1,
                7..=10 => 2,
                11..=MAX_SAFE_SLOTS => 3,
                _ => 4,
            };
            rep.hist[b] += 1;
            let hit = || BurnHit { cell: c.id, cell_type: c.cell_type.clone(), torch: *tp, slots: n };
            if rep.worst.as_ref().map_or(true, |w| n > w.slots) {
                rep.worst = Some(hit());
            }
            if n > MAX_SAFE_SLOTS {
                rep.violations.push(hit());
            }
        }
    }
    rep.violations.sort_by_key(|h| std::cmp::Reverse(h.slots));
    let _ = seq_cells;
    rep.secs = t0.elapsed().as_secs_f64();
    rep
}

/// [W: Tick#Scheduled_tick]: "In Java Edition, the maximum number of scheduled
/// ticks per game tick is 65,536."
pub const SCHED_TICKS_MAX: u64 = 65_536;

/// VAN.TICK.1: the scheduled ticks an MCHPRS run executes per redstone tick.
/// Vanilla runs at most `SCHED_TICKS_MAX` per game tick and the Wiki does not
/// say what becomes of the rest; MCHPRS has no limit, so a design over it
/// would pass here and misbehave in the game. One redstone tick is two game
/// ticks, and every component here waits an even number of game ticks
/// (repeater 2-8, torch 2, comparator 2, lamp 4), so with inputs that change on
/// redstone ticks all the scheduled ticks of a redstone tick fall in ONE game
/// tick: the count per redstone tick is the count per game tick.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SchedPeak {
    /// most scheduled ticks in one redstone tick, and that tick (rt)
    pub peak: u64,
    pub at: u64,
    /// redstone ticks counted, and the scheduled ticks run in them
    pub rt: u64,
    pub total: u64,
}

impl SchedPeak {
    pub fn note(&mut self, n: u64, now: u64) {
        self.rt += 1;
        self.total += n;
        if n > self.peak {
            self.peak = n;
            self.at = now;
        }
    }
    pub fn line(&self, tag: &str) -> String {
        format!(
            "VAN.TICK.1 measured ({}): at most {} scheduled ticks in one redstone tick (rt {}), {} in {} rt (vanilla runs at most {} per game tick)",
            tag, self.peak, self.at, self.total, self.rt, SCHED_TICKS_MAX
        )
    }
    /// Prints the line, records `sched_ticks_peak` / `sched_ticks`, and fails
    /// at or above the vanilla maximum.
    pub fn verdict(&self, tag: &str) -> anyhow::Result<()> {
        println!("{}", self.line(tag));
        crate::run::metric("sched_ticks_peak", self.peak);
        crate::run::metric(
            "sched_ticks",
            serde_json::json!({"peak_rt": self.at, "counted_rt": self.rt, "total": self.total, "limit": SCHED_TICKS_MAX}),
        );
        anyhow::ensure!(
            self.peak < SCHED_TICKS_MAX,
            "SIGN-OFF FAIL: VAN.TICK.1: {} scheduled ticks in one redstone tick (rt {}); vanilla runs at most {} per game tick",
            self.peak,
            self.at,
            SCHED_TICKS_MAX
        );
        Ok(())
    }
}

/// Exact vanilla burnout rule on measured torch turn-offs (rt timestamps).
#[derive(Debug, Default, Clone)]
pub struct TorchMonitor {
    recent: HashMap<(i32, i32, i32), VecDeque<u64>>,
    pub offs: u64,
    /// most turn-offs of one torch within any 30-rt window
    pub max_in_window: usize,
    /// turn-offs that would burn the torch out in vanilla
    pub burnouts: u64,
    pub first_burn: Option<((i32, i32, i32), u64)>,
    /// turn-offs in a window that count as a burnout (`signoff.burnout.limit`);
    /// 0 = vanilla's `BURN_OFFS`
    pub limit: usize,
    /// per torch that reached `HOT_OFFS` turn-offs (or the limit, if lower) in a window: the most it
    /// reached and the turn-off times of that window (the first such window)
    pub hot: HashMap<(i32, i32, i32), (usize, Vec<u64>)>,
    /// `diag.burn_probe`: traced blocks (world position, last level seen) and
    /// their level changes (rt, index into `probe`, new level) on the
    /// interpreted engine
    pub probe: Vec<((i32, i32, i32), u8)>,
    pub probe_log: Vec<(u64, u32, u8)>,
    /// digest of every turn-off given to `off`, in order (position and rt): two
    /// measurements with equal digests saw the same turn-offs at the same ticks
    /// (the interpreted engine against redpiler's turn-off log)
    pub sig: u64,
    /// `diag.burn_compare`: every turn-off given to `off`, in order, so that a
    /// difference between the two engines can be shown (None: not kept)
    pub trace: Option<Vec<((i32, i32, i32), u64)>>,
    /// VAN.TICK.1: scheduled ticks per redstone tick of the same run (kept with
    /// the monitor: every engine path carries it and resets it after priming)
    pub sched: SchedPeak,
}

/// Turn-offs in one window from which a torch is listed in `TorchMonitor::hot`.
pub const HOT_OFFS: usize = 5;

impl TorchMonitor {
    pub fn off(&mut self, pos: (i32, i32, i32), now: u64) {
        self.offs += 1;
        if let Some(t) = &mut self.trace {
            t.push((pos, now));
        }
        // FNV-1a over the event, chained
        for w in [pos.0 as u32 as u64, pos.1 as u32 as u64, pos.2 as u32 as u64, now] {
            for b in w.to_le_bytes() {
                self.sig = (self.sig ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        let limit = self.limit();
        let q = self.recent.entry(pos).or_default();
        while q.front().map_or(false, |&t| now - t > WINDOW_RT as u64) {
            q.pop_front();
        }
        q.push_back(now);
        self.max_in_window = self.max_in_window.max(q.len());
        if q.len() >= HOT_OFFS.min(limit) {
            let h = self.hot.entry(pos).or_default();
            if q.len() > h.0 {
                *h = (q.len(), q.iter().copied().collect());
            }
        }
        if q.len() >= limit {
            self.burnouts += 1;
            self.first_burn.get_or_insert((pos, now));
        }
    }
    /// What two measurements of the same ticks must agree on: every count, the
    /// first burnout, the turn-off digest and each hot torch's worst window.
    pub fn same_as(&self, o: &TorchMonitor) -> bool {
        (self.offs, self.max_in_window, self.burnouts, self.first_burn, self.sig, self.limit())
            == (o.offs, o.max_in_window, o.burnouts, o.first_burn, o.sig, o.limit())
            && self.hot == o.hot
    }
    /// How many torches reached how many turn-offs in 30 rt, most first (`hot`: from
    /// `HOT_OFFS` on, or the limit if that is lower); None when no torch did.
    pub fn hot_line(&self) -> Option<String> {
        let mut hist = std::collections::BTreeMap::new();
        for (n, _) in self.hot.values() {
            *hist.entry(*n).or_insert(0usize) += 1;
        }
        (!hist.is_empty()).then(|| {
            format!(
                "VAN.BURN.2 torches by most turn-offs in 30 rt: {}",
                hist.iter().rev().map(|(n, k)| format!("{}: {}", n, k)).collect::<Vec<_>>().join(", ")
            )
        })
    }
    /// Turn-offs in 30 rt from which a torch counts as burning.
    pub fn limit(&self) -> usize {
        if self.limit == 0 {
            BURN_OFFS
        } else {
            self.limit
        }
    }
    pub fn line(&self, tag: &str) -> String {
        format!(
            "VAN.BURN.2 measured ({}): {} torch turn-offs, max {} per torch in 30 rt (vanilla burns at {}{}), {} burnouts{}",
            tag,
            self.offs,
            self.max_in_window,
            BURN_OFFS,
            if self.limit() != BURN_OFFS { format!("; signoff.burnout.limit {}", self.limit()) } else { String::new() },
            self.burnouts,
            self.first_burn.map_or(String::new(), |(p, t)| format!(", first at {:?} rt {}", p, t))
        )
    }
}

/// The `len`-cycle stretch, starting at or after `from`, where the workload
/// profile (`BurnDyn::per_cycle`) is heaviest: most torch-cycles over the
/// safe bound, then most slots. None when no such stretch fits.
pub fn hot_window(per_cycle: &[(u32, u64)], from: usize, len: usize) -> Option<(usize, (u64, u64))> {
    if len == 0 || per_cycle.len() < from + len {
        return None;
    }
    let sum = |r: &[(u32, u64)]| r.iter().fold((0u64, 0u64), |a, x| (a.0 + x.0 as u64, a.1 + x.1));
    let mut cur = sum(&per_cycle[from..from + len]);
    let mut best = (from, cur);
    for s in from + 1..=per_cycle.len() - len {
        let (o, i) = (per_cycle[s - 1], per_cycle[s + len - 1]);
        cur = (cur.0 - o.0 as u64 + i.0 as u64, cur.1 - o.1 + i.1);
        if cur > best.1 {
            best = (s, cur);
        }
    }
    Some(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hot_window_picks_busiest_stretch() {
        let mut p = vec![(0u32, 1u64); 20];
        p[12] = (0, 50);
        p[13] = (2, 0);
        assert_eq!(hot_window(&p, 5, 4), Some((10, (2, 52))), "risk first, then slots; earliest best");
        assert_eq!(hot_window(&p, 18, 4), None);
        assert_eq!(hot_window(&p, 16, 4).map(|h| h.0), Some(16));
    }

    #[test]
    fn window_counts() {
        let p = 100;
        let mut e = Ev::new(p);
        for t in [0, 10, 20, 30, 31, 95] {
            e.set(t, p);
        }
        // circular: 95,0,10,20 within 30 rt -> {95,0,10,20} is span 25: 4; {0..30}: 4
        assert_eq!(e.max_window(p, true), 4);
        assert_eq!(e.max_window(p, false), 4);
        let mut m = TorchMonitor::default();
        for k in 0..8 {
            m.off((0, 0, 0), k * 4);
        }
        assert_eq!(m.burnouts, 1, "8 turn-offs in 28 rt burn");
        let mut m = TorchMonitor::default();
        for k in 0..20 {
            m.off((0, 0, 0), k * 5);
        }
        assert_eq!(m.burnouts, 0, "one turn-off per 5 rt never burns (7 per 30 rt)");
    }
}

/// Per-cycle, value-aware version of the bound (`VAN.BURN.1` dynamic):
/// only sources that actually toggle in a cycle launch events (values from
/// the gate-level model), and a combinational output is masked when an
/// input with no event that cycle holds the controlling value (AND/NAND at
/// 0, OR/NOR at 1, MUX select steady: only the selected data pin). Still
/// an upper bound on the slots where each torch can toggle, given the
/// workload; much tighter than the all-sources bound. Windows span cycle
/// boundaries (the previous cycle's late events are kept).
pub struct BurnDyn {
    p: i64,
    high: i64,
    apply: i64,
    nl_cells: Vec<DynCell>,
    order: Vec<usize>,
    sets: HashMap<String, CellSets>,
    clock: HashSet<NetId>,
    inputs: Vec<NetId>,
    /// flop / macro: (cell index, output nets, launch time)
    seqs: Vec<(usize, Vec<NetId>, i64)>,
    /// per torch: (cell index, torch k), last cycle's events, worst slots
    torches: Vec<(usize, usize)>,
    prev: Vec<Vec<i64>>,
    pub worst: Vec<usize>,
    prev_vals: HashMap<NetId, bool>,
    pub cycles: usize,
    /// per `cycle` call: (torches over MAX_SAFE_SLOTS, sum of every torch's
    /// slots) in the 30-rt windows ending in that cycle; the workload profile
    /// that picks the hot burnout window (`signoff.burnout.hot`)
    pub per_cycle: Vec<(u32, u64)>,
}

struct DynCell {
    id: u32,
    ty: String,
    is_macro: bool,
    /// (pin name, net, wire delay)
    pins: Vec<(String, NetId, i64)>,
    outs: Vec<(String, NetId)>,
}

fn merge(dst: &mut Vec<i64>, src: &[i64], shift: i64, ds: &[u16]) {
    for &t in src {
        for &d in ds {
            dst.push(t + shift + d as i64);
        }
    }
}

fn norm(v: &mut Vec<i64>) {
    v.sort_unstable();
    v.dedup();
}

fn window(v: &[i64]) -> usize {
    let (mut best, mut j) = (0, 0);
    for i in 0..v.len() {
        while v[i] - v[j] > WINDOW_RT as i64 {
            j += 1;
        }
        best = best.max(i - j + 1);
    }
    best
}

impl BurnDyn {
    pub fn new(nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &RoutingResult, period: u32, high: u32, apply: u32) -> Self {
        let arr = net_cell_arrivals(rt);
        let mut sets: HashMap<String, CellSets> = HashMap::new();
        let mut cells = Vec::new();
        let mut clock = HashSet::new();
        for c in &nl.cells {
            if lib.capture_pins(&c.cell_type).is_some() {
                if let Some(&n) = c.connections.get("C").and_then(|v| v.first()) {
                    clock.insert(n);
                }
            }
        }
        for c in &nl.cells {
            let def = lib.get(&c.cell_type);
            if let Some(def) = def {
                sets.entry(c.cell_type.clone()).or_insert_with(|| cell_sets(def));
            }
            let base = pl.cell_positions.get(&c.id).copied();
            let mut pins = Vec::new();
            let mut outs = Vec::new();
            for port in def.map(|d| d.ports.as_slice()).unwrap_or(&[]) {
                let Some(&n) = c.connections.get(&port.name).and_then(|v| v.first()) else { continue };
                if port.direction == PortDirection::Input {
                    let w = base
                        .and_then(|b| arr.get(&n).and_then(|m| m.get(&(b + port.position))).copied())
                        .unwrap_or(0) as i64;
                    pins.push((port.name.clone(), n, w));
                } else {
                    outs.push((port.name.clone(), n));
                }
            }
            cells.push(DynCell { id: c.id, ty: c.cell_type.clone(), is_macro: lib.macros.contains_key(&c.cell_type), pins, outs });
        }
        let mut seqs = Vec::new();
        let mut comb = Vec::new();
        for (i, c) in cells.iter().enumerate() {
            if lib.capture_pins(&c.ty).is_some() {
                let clk = c.pins.iter().find(|p| p.0 == "C").map_or(0, |p| p.2);
                let fall = lib.dff_fall && matches!(c.ty.as_str(), "$_DFF_P_" | "$_DFFE_PP_");
                let d = lib.get(&c.ty).map_or(0, |d| d.delay_ticks as i64);
                let t = if c.is_macro { clk + high as i64 } else { clk + d + if fall { high as i64 } else { 0 } };
                seqs.push((i, c.outs.iter().map(|o| o.1).collect(), t));
            } else {
                comb.push(i);
            }
        }
        // topological order of combinational cells
        let by_out: HashMap<NetId, usize> =
            comb.iter().flat_map(|&i| cells[i].outs.iter().map(move |o| (o.1, i))).collect();
        let mut state: HashMap<usize, u8> = HashMap::new();
        let mut order = Vec::new();
        for &r in &comb {
            if state.contains_key(&r) {
                continue;
            }
            state.insert(r, 1);
            let mut st = vec![(r, 0usize)];
            while let Some((i, k)) = st.pop() {
                if k >= cells[i].pins.len() {
                    order.push(i);
                    continue;
                }
                st.push((i, k + 1));
                if let Some(&j) = by_out.get(&cells[i].pins[k].1) {
                    if !state.contains_key(&j) {
                        state.insert(j, 1);
                        st.push((j, 0));
                    }
                }
            }
        }
        let inputs: Vec<NetId> = nl
            .nets
            .iter()
            .filter(|n| matches!(&n.driver, Some((c, _)) if *c == u32::MAX) && !clock.contains(&n.id))
            .map(|n| n.id)
            .collect();
        let mut torches = Vec::new();
        for (i, c) in cells.iter().enumerate() {
            if let Some(cs) = sets.get(&c.ty) {
                for k in 0..cs.torches.len() {
                    torches.push((i, k));
                }
            }
        }
        let n = torches.len();
        BurnDyn {
            p: period as i64,
            high: high as i64,
            apply: apply as i64,
            nl_cells: cells,
            order,
            sets,
            clock,
            inputs,
            seqs,
            torches,
            prev: vec![Vec::new(); n],
            worst: vec![0; n],
            prev_vals: HashMap::new(),
            cycles: 0,
            per_cycle: Vec::new(),
        }
    }

    /// One clock period whose settled gate-level values are `vals` (after
    /// the inputs of this cycle are applied and propagated).
    pub fn cycle(&mut self, vals: &HashMap<NetId, bool>) {
        // the first call only records the starting values: the settled
        // vanilla export starts in that state, nothing toggles to reach it
        if self.prev_vals.is_empty() {
            self.prev_vals = vals.clone();
            self.per_cycle.push((0, 0));
            return;
        }
        let toggled = |n: NetId| self.prev_vals.get(&n) != vals.get(&n);
        let mut ev: HashMap<NetId, Vec<i64>> = HashMap::new();
        for &c in &self.clock {
            ev.insert(c, vec![0, self.high]);
        }
        for &n in &self.inputs {
            if toggled(n) {
                ev.insert(n, vec![self.apply]);
            }
        }
        let mut macro_cells = Vec::new();
        for (i, outs, t) in &self.seqs {
            let c = &self.nl_cells[*i];
            if c.is_macro {
                macro_cells.push(*i);
                // registered model: internal launch at the fall
                let cs = &self.sets[&c.ty];
                for (pin, per_out) in &cs.to_out {
                    let pin_net = c.pins.iter().find(|p| &p.0 == pin).map(|p| p.1);
                    if pin != "C" && !pin_net.map_or(false, |n| toggled(n)) {
                        continue;
                    }
                    let src: Vec<i64> = if pin == "C" { vec![*t - self.high, *t] } else { vec![*t] };
                    for (o, ds) in per_out {
                        if let Some(on) = c.outs.iter().find(|x| &x.0 == o).map(|x| x.1) {
                            if toggled(on) {
                                merge(ev.entry(on).or_default(), &src, 0, ds);
                            }
                        }
                    }
                }
            } else {
                for &o in outs {
                    if toggled(o) {
                        ev.entry(o).or_default().push(*t);
                    }
                }
            }
        }
        for v in ev.values_mut() {
            norm(v);
        }
        let val = |n: NetId| vals.get(&n).copied().unwrap_or(false);
        for &i in &self.order {
            let c = &self.nl_cells[i];
            let Some(cs) = self.sets.get(&c.ty) else { continue };
            let steady = |name: &str| c.pins.iter().find(|p| p.0 == name).map(|p| (!ev.contains_key(&p.1), val(p.1)));
            let any_steady_at = |v: bool| c.pins.iter().any(|p| !ev.contains_key(&p.1) && val(p.1) == v);
            let masked = match c.ty.as_str() {
                "$_AND_" | "$_NAND_" => any_steady_at(false),
                "$_OR_" | "$_NOR_" => any_steady_at(true),
                _ => false,
            };
            if masked {
                continue;
            }
            let only: Option<&str> = match (c.ty.as_str(), steady("S")) {
                ("$_MUX_", Some((true, s))) => Some(if s { "B" } else { "A" }),
                _ => None,
            };
            let mut out: HashMap<NetId, Vec<i64>> = HashMap::new();
            for (pin, net, w) in &c.pins {
                if only.map_or(false, |o| o != pin) {
                    continue;
                }
                let Some(src) = ev.get(net) else { continue };
                for (o, ds) in cs.to_out.get(pin).into_iter().flatten() {
                    if let Some(on) = c.outs.iter().find(|x| &x.0 == o).map(|x| x.1) {
                        merge(out.entry(on).or_default(), src, *w, ds);
                    }
                }
            }
            for (n, mut v) in out {
                norm(&mut v);
                if !v.is_empty() {
                    ev.insert(n, v);
                }
            }
        }
        // torches: every pin event reaches them (no masking inside a cell)
        let (mut risky, mut slots) = (0u32, 0u64);
        for (ti, &(ci, k)) in self.torches.iter().enumerate() {
            let c = &self.nl_cells[ci];
            let cs = &self.sets[&c.ty];
            let mut s: Vec<i64> = Vec::new();
            for (pin, net, w) in &c.pins {
                let Some(ds) = cs.to_torch.get(pin).map(|v| &v[k]) else { continue };
                if c.is_macro {
                    let t0 = self.seqs.iter().find(|x| x.0 == ci).map_or(0, |x| x.2);
                    if pin == "C" {
                        merge(&mut s, &[t0 - self.high, t0], 0, ds);
                    } else if toggled(*net) {
                        merge(&mut s, &[t0], 0, ds);
                    }
                } else if let Some(src) = ev.get(net) {
                    merge(&mut s, src, *w, ds);
                }
            }
            norm(&mut s);
            let mut both: Vec<i64> = self.prev[ti].iter().map(|t| t - self.p).filter(|&t| t > -(2 * WINDOW_RT as i64) - self.p).collect();
            both.extend(s.iter().copied());
            norm(&mut both);
            let w = window(&both);
            if w > self.worst[ti] {
                self.worst[ti] = w;
            }
            risky += (w > MAX_SAFE_SLOTS) as u32;
            slots += w as u64;
            self.prev[ti] = s;
        }
        let _ = macro_cells;
        self.per_cycle.push((risky, slots));
        self.prev_vals = vals.clone();
        self.cycles += 1;
    }

    pub fn report(&self) -> BurnReport {
        let mut rep = BurnReport::default();
        let mut cells = HashSet::new();
        for (ti, &(ci, k)) in self.torches.iter().enumerate() {
            let c = &self.nl_cells[ci];
            cells.insert(ci);
            let n = self.worst[ti];
            rep.torches += 1;
            rep.hist[match n {
                0..=2 => 0,
                3..=6 => 1,
                7..=10 => 2,
                11..=MAX_SAFE_SLOTS => 3,
                _ => 4,
            }] += 1;
            let hit = || BurnHit { cell: c.id, cell_type: c.ty.clone(), torch: self.sets[&c.ty].torches[k], slots: n };
            if rep.worst.as_ref().map_or(true, |w| n > w.slots) {
                rep.worst = Some(hit());
            }
            if n > MAX_SAFE_SLOTS {
                rep.violations.push(hit());
            }
        }
        rep.cells = cells.len();
        rep.violations.sort_by_key(|h| std::cmp::Reverse(h.slots));
        rep
    }
}
