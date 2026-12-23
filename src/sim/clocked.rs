//! Clocked MCHPRS harness: a real clock lever toggled with a configurable
//! period/duty in redstone-tick (rt) time, inputs applied a setup margin
//! before the rising edge, outputs sampled just before inputs change, and
//! cycle-by-cycle comparison against the zero-delay gate-level simulator.
//! Because nothing is "settled to quiescence" between events, a period
//! shorter than the real critical path produces genuinely wrong captures.
//!
//! Also provides:
//!  * `Engine`: McSim plus an optional in-process redpiler (compiled
//!    "direct" backend) for much faster ticking;
//!  * a repeater-aware static timing estimate (`sta`);
//!  * `McCpuPort`: picorv32 bus-functional model on top of the engine.

use super::cpu_harness::{BusSample, CpuPort};
use super::mc::{McSim, PASTE_ORIGIN};
use super::redstone::PostPnrSim;
use super::Testbench;
use crate::celllib::{CellLibrary, PortDirection, Pos3};
use crate::netlist::{NetId, Netlist, CONST0_NET, CONST1_NET};
use crate::placer::Placement;
use crate::router::RoutingResult;
use anyhow::{bail, Context, Result};
use mchprs_blocks::blocks::Block;
use mchprs_blocks::BlockPos;
use mchprs_redpiler::{Compiler, CompilerOptions, TaskMonitor};
use mchprs_world::World;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

// ---------------------------------------------------------------- engine

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backend {
    /// MCHPRS interpreted engine (`mchprs_redstone::tick` over the world)
    Interp,
    /// MCHPRS redpiler "direct" backend (compiled graph), un-optimized so
    /// wires stay nodes (exact signal strengths, readable port wires)
    Redpiler,
}

pub struct Engine {
    pub mc: McSim,
    rp: Option<Compiler>,
    levers: HashMap<String, bool>,
    dirty: bool,
    /// redstone ticks executed since construction
    pub now: u64,
    clk: Option<ClockDrv>,
    /// scheduled state samples (at-speed sign-off), read at their exact tick
    pub probes: StateProbes,
    /// rt ranges [start, end) run on the interpreted engine, the rest on
    /// redpiler (torch-burnout windows, `signoff.burnout`); sorted, disjoint
    interp_windows: Vec<(u64, u64)>,
    /// rt ticked on the interpreted engine and the wall time it took
    pub interp_rt: u64,
    pub interp_secs: f64,
    /// redpiler compiles (the initial one included) and their wall time
    pub compiles: u32,
    pub compile_secs: f64,
    /// `mc.now` at construction (the torch monitor's clock runs on from it)
    mc_off: u64,
    /// redpiler options of every compile. The default keeps wires as nodes
    /// (ports and nets readable); `optimize` drops them (`sim-world --optimize`)
    rp_opts: CompilerOptions,
    /// VAN.BURN.2 from redpiler's torch turn-off log (`with_torch_log`): the rt
    /// ranges [start, end) whose turn-offs go to `mc.burn` (sorted, disjoint);
    /// None = the log is off
    torch_log: Option<Vec<(u64, u64)>>,
    /// rt measured through the log
    pub logged_rt: u64,
    /// `now` at the last compile: redpiler counts its ticks from the compile
    rp_t0: u64,
    /// scheduled ticks redpiler had run at the last tick (VAN.TICK.1 counts the difference)
    rp_ticks: u64,
    offs_buf: Vec<(BlockPos, u64)>,
    /// when the engine was built (wall time of a run, for the burnout report)
    pub born: Instant,
    /// the last output sample instant at which the pad lamps were judged
    /// (`advance_to_sample`; a harness may ask for one instant several times)
    lamp_t: Option<u64>,
}

/// Level checks scheduled at exact ticks: `advance_to` reads every probe
/// whose time has come before it ticks past it, so the harness need not
/// stop at each sample time itself.
#[derive(Default)]
pub struct StateProbes {
    /// time -> (world position, expected level, tag)
    pub at: std::collections::BTreeMap<u64, Vec<(BlockPos, bool, u32)>>,
    pub checks: u64,
    pub samples: u64,
    /// probe times that were already in the past when reached (a harness bug)
    pub late: u64,
    /// (time, tag, position) of wrong levels, the first `keep`
    pub wrong: Vec<(u64, u32, BlockPos)>,
    pub wrong_n: u64,
    pub keep: usize,
}

impl StateProbes {
    pub fn add(&mut self, t: u64, pos: BlockPos, want: bool, tag: u32) {
        self.at.entry(t).or_default().push((pos, want, tag));
    }
    pub fn last_time(&self) -> Option<u64> {
        self.at.keys().next_back().copied()
    }
}

struct ClockDrv {
    name: String,
    period: u64,
    high: u64,
    first_rise: u64,
    next_t: u64,
    next_level: bool,
}

impl Engine {
    pub fn new(mc: McSim, backend: Backend) -> Result<Self> {
        Self::with_compiler(mc, backend, CompilerOptions::default())
    }

    /// `new` with the redpiler options of every compile. With `optimize` only
    /// repeaters, torches, comparators, lamps and levers keep their state in
    /// the world: wires read stale.
    pub fn with_compiler(mc: McSim, backend: Backend, rp_opts: CompilerOptions) -> Result<Self> {
        let mut e = Self {
            mc,
            rp: None,
            levers: HashMap::new(),
            dirty: false,
            now: 0,
            clk: None,
            probes: StateProbes { keep: 64, ..Default::default() },
            interp_windows: Vec::new(),
            interp_rt: 0,
            interp_secs: 0.0,
            compiles: 0,
            compile_secs: 0.0,
            mc_off: 0,
            rp_opts,
            torch_log: None,
            logged_rt: 0,
            rp_t0: 0,
            rp_ticks: 0,
            offs_buf: Vec::new(),
            born: Instant::now(),
            lamp_t: None,
        };
        e.mc_off = e.mc.now;
        for n in e.mc.input_names() {
            e.levers.insert(n, false);
        }
        if backend == Backend::Redpiler {
            e.to_redpiler();
        }
        Ok(e)
    }

    /// Like `new` with `backend` redpiler, but the rt ranges `windows`
    /// ([start, end), sorted, disjoint) run on the interpreted engine, which
    /// sees every torch turn-off (VAN.BURN.2); state moves between the two
    /// engines at the window edges (`Compiler::reset` writes redpiler's
    /// blocks and scheduled ticks back into the world; a compile takes them).
    pub fn with_interp_windows(mc: McSim, windows: Vec<(u64, u64)>) -> Result<Self> {
        let start_interp = windows.first().map_or(false, |w| w.0 == 0 && w.1 > 0);
        let mut e = Self::new(mc, if start_interp { Backend::Interp } else { Backend::Redpiler })?;
        e.interp_windows = windows.into_iter().filter(|w| w.1 > w.0).collect();
        Ok(e)
    }

    /// Redpiler for the whole run, and VAN.BURN.2 measured by redpiler itself:
    /// the backend logs every torch turn-off (MCHPRS fork,
    /// `Compiler::log_torch_offs`) and the turn-offs of the ticks in `measure`
    /// (rt ranges [start, end), sorted, disjoint) go to `mc.burn`, in the order
    /// the interpreted engine reports them (by tick, then position). The log
    /// only records: the run is the plain redpiler run.
    ///
    /// When the backend cannot report every torch (it says so: a region with
    /// pistons, an optimized compile), the world goes back to the interpreted
    /// engine as it was and `fallback` is measured there
    /// (`with_interp_windows`); `torch_log_on` tells which one runs.
    pub fn with_torch_log(mc: McSim, measure: Vec<(u64, u64)>, fallback: Vec<(u64, u64)>) -> Result<Self> {
        let mut e = Self::new(mc, Backend::Redpiler)?;
        if !e.rp.as_mut().map_or(false, |c| c.log_torch_offs(true)) {
            e.to_interp();
            return Self::with_interp_windows(e.mc, fallback);
        }
        e.torch_log = Some(measure.into_iter().filter(|w| w.1 > w.0).collect());
        Ok(e)
    }

    /// Redstone ticks into this engine's run at the monitor's time `t`.
    pub fn run_rt(&self, t: u64) -> u64 {
        t.saturating_sub(self.mc_off)
    }

    /// Whether VAN.BURN.2 comes from redpiler's turn-off log (`with_torch_log`).
    pub fn torch_log_on(&self) -> bool {
        self.torch_log.is_some()
    }

    fn bounds(&self) -> (BlockPos, BlockPos) {
        let w = &self.mc.world;
        (BlockPos::new(0, 0, 0), BlockPos::new(w.x_size * 16 - 1, w.y_size * 16 - 1, w.z_size * 16 - 1))
    }

    /// Compile the world (and its scheduled ticks, which redpiler takes
    /// over) and tick redpiler from now on.
    fn to_redpiler(&mut self) {
        if self.rp.is_some() {
            return;
        }
        let t0 = Instant::now();
        let bounds = self.bounds();
        // redpiler owns the scheduled ticks from here; `reset` hands them back
        let ticks = std::mem::take(&mut self.mc.world.to_be_ticked);
        let mut c = Compiler::default();
        c.compile(&self.mc.world, bounds, self.rp_opts.clone(), ticks, Arc::new(TaskMonitor::default()));
        if self.torch_log.is_some() {
            // the same world compiled the same way logged before
            assert!(c.log_torch_offs(true), "redpiler stopped logging torch turn-offs");
        }
        self.rp_t0 = self.now;
        self.rp_ticks = c.scheduled_ticks_run();
        self.rp = Some(c);
        self.dirty = false;
        self.compiles += 1;
        self.compile_secs += t0.elapsed().as_secs_f64();
    }

    /// Write redpiler's state (blocks, scheduled ticks) back into the world
    /// and tick the interpreted engine from now on.
    fn to_interp(&mut self) {
        let bounds = self.bounds();
        if let Some(mut c) = self.rp.take() {
            // `reset` hands back the scheduled ticks and comparator entities but writes blocks
            // only in io_only mode: the blocks come from a flush (every node changed since the
            // compile, which started from this world)
            c.flush(&mut self.mc.world);
            c.reset(&mut self.mc.world, bounds);
        }
        self.dirty = false;
        // the torch monitor's clock follows the engine's (redpiler does not advance it)
        self.mc.now = self.mc_off + self.now;
    }

    /// Switch engines at the interpreted windows' edges (before the tick of `now`).
    fn follow_windows(&mut self) {
        if self.interp_windows.is_empty() {
            return;
        }
        let now = self.now;
        while self.interp_windows.first().map_or(false, |w| w.1 <= now) {
            self.interp_windows.remove(0);
            if self.interp_windows.first().map_or(true, |w| w.0 > now) {
                self.to_redpiler();
            }
        }
        if self.rp.is_some() && self.interp_windows.first().map_or(false, |w| w.0 <= now) {
            self.to_interp();
        }
    }

    pub fn backend(&self) -> Backend {
        if self.rp.is_some() {
            Backend::Redpiler
        } else {
            Backend::Interp
        }
    }

    /// Install a free-running clock on lever `name`: rises at
    /// `first_rise`, high for `high` rt, period `period` rt.
    pub fn set_clock(&mut self, name: &str, period: u32, high: u32, first_rise: u64) {
        self.clk = Some(ClockDrv {
            name: name.to_string(),
            period: period as u64,
            high: high as u64,
            first_rise,
            next_t: first_rise,
            next_level: true,
        });
    }

    fn tick(&mut self) {
        self.follow_windows();
        match &mut self.rp {
            Some(c) => {
                c.tick();
                self.dirty = true;
                // VAN.TICK.1: the scheduled ticks of this redstone tick
                let ran = c.scheduled_ticks_run();
                self.mc.burn.sched.note(ran - self.rp_ticks, self.mc_off + self.now);
                self.rp_ticks = ran;
                if let Some(ranges) = &mut self.torch_log {
                    // this tick's turn-offs, as `McSim::tick` reports them: by position
                    let now = self.now;
                    while ranges.first().map_or(false, |w| w.1 <= now) {
                        ranges.remove(0);
                    }
                    self.offs_buf.clear();
                    c.drain_torch_offs(&mut self.offs_buf);
                    if ranges.first().map_or(false, |w| w.0 <= now) {
                        self.logged_rt += 1;
                        self.offs_buf.sort_unstable_by_key(|(p, _)| (p.x, p.y, p.z));
                        for &(p, t) in &self.offs_buf {
                            assert_eq!(t, now - self.rp_t0, "redpiler's turn-off log is not on the engine's clock");
                            self.mc.burn.off((p.x, p.y, p.z), self.mc_off + now);
                        }
                    }
                }
            }
            None => {
                let t0 = Instant::now();
                self.mc.tick();
                self.interp_rt += 1;
                self.interp_secs += t0.elapsed().as_secs_f64();
            }
        }
    }

    pub fn set_input(&mut self, name: &str, value: bool) -> Result<()> {
        let cur = *self
            .levers
            .get(name)
            .with_context(|| format!("unknown input '{}'", name))?;
        if cur == value {
            return Ok(());
        }
        self.levers.insert(name.to_string(), value);
        match &mut self.rp {
            Some(c) => {
                let pos = self.mc.input_pos(name).unwrap();
                c.on_use_block(pos);
                self.dirty = true;
            }
            None => self.mc.set_input(name, value)?,
        }
        Ok(())
    }

    /// Push compiled-backend state back into the world so ports/nets can
    /// be read from it.
    pub fn sync(&mut self) {
        if self.dirty {
            if let Some(c) = &mut self.rp {
                c.flush(&mut self.mc.world);
            }
            self.dirty = false;
        }
    }

    pub fn read_output(&mut self, name: &str) -> Result<bool> {
        self.sync();
        Ok(self.mc.read_output(name)? > 0)
    }

    /// Electrical level of the block at `pos` (wire/repeater/torch/lever).
    pub fn level_at(&mut self, pos: BlockPos) -> bool {
        self.sync();
        match self.mc.world.get_block(pos) {
            Block::RedstoneWire(w) => w.power > 0,
            Block::Repeater(r) => r.powered,
            Block::Lever { powered, .. } => powered,
            Block::RedstoneTorch { lit } => lit,
            Block::RedstoneWallTorch { lit, .. } => lit,
            _ => false,
        }
    }

    fn clock_events(&mut self) -> Result<()> {
        let now = self.now;
        loop {
            let (name, level) = match &mut self.clk {
                Some(c) if c.next_t <= now => {
                    let lvl = c.next_level;
                    if lvl {
                        // currently going high; schedule the fall
                        c.next_t += c.high;
                    } else {
                        c.next_t += c.period - c.high;
                    }
                    c.next_level = !lvl;
                    (c.name.clone(), lvl)
                }
                _ => return Ok(()),
            };
            self.set_input(&name, level)?;
        }
    }

    /// Run (applying clock edges at their exact tick) until `now == t`.
    pub fn advance_to(&mut self, t: u64) -> Result<()> {
        loop {
            self.clock_events()?;
            self.run_probes();
            if self.now >= t {
                return Ok(());
            }
            self.tick();
            self.now += 1;
        }
    }

    /// `advance_to(t)` for an output sample instant. With pad lamps in the
    /// world (`export.output_lamps` / `input_lamps`) their pads are also read
    /// 2 rt and 1 rt before `t`, and at `t` every lamp is judged against its
    /// pad (`McSim::judge_lamps`: a lamp goes dark 2 rt after its pad, so a
    /// dark pad counts only if it was dark at all three instants). The result
    /// adds up in `mc.lamps`. Without lamps this is `advance_to`.
    pub fn advance_to_sample(&mut self, t: u64) -> Result<()> {
        if self.mc.lamps.is_empty() || self.lamp_t == Some(t) {
            return self.advance_to(t);
        }
        self.lamp_t = Some(t);
        let mut before: Vec<Vec<bool>> = Vec::new();
        for back in [2u64, 1] {
            if t >= back && self.now <= t - back {
                self.advance_to(t - back)?;
                self.sync();
                before.push(self.mc.pad_levels());
            }
        }
        self.advance_to(t)?;
        self.sync();
        self.mc.judge_lamps_at(self.now, false, &before);
        Ok(())
    }

    /// Read the probes due now (state after the clock events of `now`,
    /// before its tick: the same instant `level_at` sees after
    /// `advance_to(now)`).
    fn run_probes(&mut self) {
        while let Some((&t, _)) = self.probes.at.first_key_value() {
            if t > self.now {
                return;
            }
            let v = self.probes.at.remove(&t).unwrap();
            if t < self.now {
                self.probes.late += 1;
            }
            self.probes.samples += 1;
            for (pos, want, tag) in v {
                self.probes.checks += 1;
                if self.level_at(pos) != want {
                    self.probes.wrong_n += 1;
                    if self.probes.wrong.len() < self.probes.keep {
                        self.probes.wrong.push((t, tag, pos));
                    }
                }
            }
        }
    }

    pub fn pending(&mut self) -> bool {
        match &mut self.rp {
            Some(c) => c.has_pending_ticks(),
            None => crate::sim::mc::has_pending(&self.mc.world),
        }
    }

    /// Run until no pending ticks (or `max`), no clock; returns ticks used.
    pub fn settle(&mut self, max: u32) -> u32 {
        for t in 0..max {
            if !self.pending() {
                return t;
            }
            self.tick();
            self.now += 1;
        }
        max
    }
}

// ---------------------------------------------------------- configuration

#[derive(Clone, Copy, Debug)]
pub struct ClockCfg {
    pub period: u32,
    pub high: u32,
    /// rt before the rising edge at which new inputs are applied (and at
    /// which the previous cycle's outputs are sampled, just before)
    pub in_lead: u32,
}

impl ClockCfg {
    pub fn validate(&self, clocked: bool) -> Result<()> {
        if self.period == 0 {
            bail!("period must be > 0");
        }
        if clocked {
            if self.high == 0 || self.high >= self.period {
                bail!("high-rt must be in 1..period");
            }
            if self.in_lead >= self.period {
                bail!("input lead ({}) must be < period ({})", self.in_lead, self.period);
            }
        }
        Ok(())
    }
}

// ----------------------------------------------------- gate-level compare

pub struct NetProbe {
    pub label: String,
    pub net: NetId,
    pub pos: BlockPos,
    /// driver cell name when the net is a flop Q
    pub flop: Option<String>,
}

pub struct GateRef {
    pub sim: PostPnrSim,
    pub probes: Vec<NetProbe>,
    /// output-port name -> routed cells (world coords) from driver to port,
    /// for localizing where a diverging output's signal stops
    pub port_paths: HashMap<String, Vec<BlockPos>>,
}

/// Routed driver->port cell lists (world coords) per top-level port.
pub fn build_port_paths(
    pl: &Placement,
    routing: &RoutingResult,
    origin: Pos3,
) -> HashMap<String, Vec<BlockPos>> {
    let by_pos: HashMap<Pos3, &String> = pl.port_positions.iter().map(|(n, p)| (*p, n)).collect();
    let mut out = HashMap::new();
    for w in &routing.wires {
        if let Some(name) = w.path.last().and_then(|p| by_pos.get(p)) {
            out.insert(
                (*name).clone(),
                w.path
                    .iter()
                    .map(|p| {
                        BlockPos::new(
                            p.x - origin.x + PASTE_ORIGIN.0,
                            p.y - origin.y + PASTE_ORIGIN.1,
                            p.z - origin.z + PASTE_ORIGIN.2,
                        )
                    })
                    .collect(),
            );
        }
    }
    out
}

/// One probe per routed net, at the first cell of its first routed wire
/// (the driver pin). Flop-driven nets are tagged with the flop's name.
pub fn build_probes(
    nl: &Netlist,
    routing: &RoutingResult,
    origin: Pos3,
    clock: Option<&str>,
) -> Vec<NetProbe> {
    let by_id: HashMap<NetId, &crate::netlist::Net> = nl.nets.iter().map(|n| (n.id, n)).collect();
    let cell_by_id: HashMap<u32, &crate::netlist::Cell> = nl.cells.iter().map(|c| (c.id, c)).collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for w in &routing.wires {
        if w.net_id == CONST0_NET || w.net_id == CONST1_NET || !seen.insert(w.net_id) {
            continue;
        }
        let Some(p) = w.path.first() else { continue };
        let pos = BlockPos::new(
            p.x - origin.x + PASTE_ORIGIN.0,
            p.y - origin.y + PASTE_ORIGIN.1,
            p.z - origin.z + PASTE_ORIGIN.2,
        );
        let net = by_id.get(&w.net_id);
        // the clock net is driven by the harness itself and is high/low at
        // sample time depending on duty; it is not state under test
        if let (Some(n), Some(ck)) = (net, clock) {
            if matches!(&n.driver, Some((cid, port)) if *cid == u32::MAX && port == ck) {
                continue;
            }
        }
        let (label, flop) = match net {
            Some(n) => {
                let drv = n.driver.as_ref().and_then(|(cid, port)| {
                    cell_by_id.get(cid).map(|c| (c.name.clone(), c.cell_type.clone(), port.clone()))
                });
                let flop = drv
                    .as_ref()
                    .filter(|(_, t, _)| crate::celllib::is_seq_type(t))
                    .map(|(name, _, _)| name.clone());
                let label = match (&n.name, &drv) {
                    (Some(nm), _) => nm.clone(),
                    (None, Some((cn, _, pn))) => format!("{}.{}", cn, pn),
                    _ => format!("net{}", w.net_id),
                };
                (label, flop)
            }
            None => (format!("net{}", w.net_id), None),
        };
        out.push(NetProbe {
            label,
            net: w.net_id,
            pos,
            flop,
        });
    }
    out
}

// ------------------------------------------------------ clocked vectors

#[derive(Default)]
pub struct Divergence {
    pub cycle: usize,
    pub out_diffs: Vec<(String, bool, bool)>, // (port, gate, mc)
    pub net_diffs: Vec<(String, bool, bool)>,
    pub flop_diffs: Vec<(String, bool, bool)>,
    /// per diverging output: index of the last powered cell along its
    /// routed path ("signal stops here")
    pub trace: Vec<String>,
}

pub struct ClockedReport {
    pub passed: usize,
    pub total: usize,
    pub first_div: Option<Divergence>,
    pub div_cycles: usize,
    pub ticks: u64,
    pub secs: f64,
}

/// Run .tv vectors in real time. With a `clock`, vector k is: apply
/// inputs at `E_k - in_lead`, rise at `E_k = (k+1)*period`, fall at
/// `E_k + high`; vector k's outputs are sampled at `E_{k+1} - in_lead`
/// (immediately before vector k+1's inputs change). Without a clock the
/// vector is applied at `k*period` and sampled at `(k+1)*period`.
pub fn run_clocked_vectors(
    eng: &mut Engine,
    tb: &Testbench,
    cfg: ClockCfg,
    mut gate: Option<&mut GateRef>,
    max_report: usize,
    verbose: bool,
) -> Result<ClockedReport> {
    let clocked = tb.clock.is_some();
    cfg.validate(clocked)?;
    let p = cfg.period as u64;
    let lead = if clocked { cfg.in_lead as u64 } else { 0 };
    let n = tb.vectors.len();
    let t0 = Instant::now();
    let tick0 = eng.now;
    if let Some(clk) = &tb.clock {
        eng.set_clock(clk, cfg.period, cfg.high, eng.now + p);
    }
    // edge/apply time of vector k, relative to start
    let start = eng.now;
    let apply_t = |k: usize| -> u64 {
        if clocked {
            start + p * (k as u64 + 1) - lead
        } else {
            start + p * k as u64
        }
    };

    let mut passed = 0usize;
    let mut first_div: Option<Divergence> = None;
    let mut div_cycles = 0usize;
    // gate-level snapshot for the vector awaiting sampling
    let mut gate_outs: HashMap<String, bool> = HashMap::new();
    let mut gate_nets: HashMap<NetId, bool> = HashMap::new();

    let mut sample = |eng: &mut Engine,
                      k: usize,
                      gate: &mut Option<&mut GateRef>,
                      gate_outs: &HashMap<String, bool>,
                      gate_nets: &HashMap<NetId, bool>|
     -> Result<()> {
        let tv = &tb.vectors[k];
        let mut ok = true;
        let mut desc = Vec::new();
        for (name, exp) in &tv.expected {
            let act = eng.read_output(name)?;
            if act != *exp {
                ok = false;
                desc.push(format!("{}={} (expected {})", name, act as u8, *exp as u8));
            } else {
                desc.push(format!("{}={}", name, act as u8));
            }
        }
        if ok {
            passed += 1;
        }
        if verbose || (!ok && max_report > 0) {
            let ins: Vec<String> = tv.inputs.iter().map(|(n, v)| format!("{}={}", n, *v as u8)).collect();
            println!(
                "  [{}] #{}: {} -> {}",
                if ok { "PASS" } else { "FAIL" },
                k,
                ins.join(" "),
                desc.join(" ")
            );
        }
        if let Some(g) = gate.as_deref_mut() {
            let mut d = Divergence {
                cycle: k,
                ..Default::default()
            };
            for (name, gv) in gate_outs {
                let mv = eng.read_output(name)?;
                if mv != *gv {
                    d.out_diffs.push((name.clone(), *gv, mv));
                    if let Some(path) = g.port_paths.get(name) {
                        let mut lv = Vec::new();
                        for &c in path {
                            lv.push(eng.level_at(c));
                        }
                        let last_on = lv.iter().rposition(|&b| b);
                        d.trace.push(format!(
                            "{}: path {} cells, powered {}/{}, last powered idx {:?} (gate={}, port reads {})",
                            name, path.len(), lv.iter().filter(|&&b| b).count(), path.len(),
                            last_on, *gv as u8, mv as u8
                        ));
                    }
                }
            }
            for pr in &g.probes {
                let Some(&gv) = gate_nets.get(&pr.net) else { continue };
                let mv = eng.level_at(pr.pos);
                if mv != gv {
                    d.net_diffs.push((pr.label.clone(), gv, mv));
                    if let Some(f) = &pr.flop {
                        d.flop_diffs.push((f.clone(), gv, mv));
                    }
                }
            }
            d.out_diffs.sort();
            d.net_diffs.sort();
            d.flop_diffs.sort();
            if !d.out_diffs.is_empty() || !d.net_diffs.is_empty() {
                div_cycles += 1;
                if first_div.is_none() {
                    first_div = Some(d);
                }
            }
        }
        Ok(())
    };

    for k in 0..n {
        // sample previous vector right before this one's inputs change
        if k > 0 {
            eng.advance_to_sample(apply_t(k))?;
            sample(eng, k - 1, &mut gate, &gate_outs, &gate_nets)?;
        } else {
            eng.advance_to(apply_t(k))?;
        }
        let tv = &tb.vectors[k];
        for (name, v) in &tv.inputs {
            eng.set_input(name, *v)?;
        }
        if let Some(g) = gate.as_deref_mut() {
            for (name, v) in &tv.inputs {
                g.sim.set_input(name, *v);
            }
            match &tb.clock {
                Some(c) => g.sim.step_clock(c)?,
                None => g.sim.propagate(),
            }
            gate_outs.clear();
            for (name, _) in &tv.expected {
                gate_outs.insert(name.clone(), g.sim.read_output(name).unwrap_or(false));
            }
            gate_nets = g.sim.net_values().into_iter().collect();
        }
    }
    if n > 0 {
        let end = if clocked {
            start + p * (n as u64 + 1) - lead
        } else {
            start + p * n as u64
        };
        eng.advance_to_sample(end)?;
        sample(eng, n - 1, &mut gate, &gate_outs, &gate_nets)?;
    }

    Ok(ClockedReport {
        passed,
        total: n,
        first_div,
        div_cycles,
        ticks: eng.now - tick0,
        secs: t0.elapsed().as_secs_f64(),
    })
}

pub fn print_divergence(d: &Divergence, max: usize) {
    println!("FIRST DIVERGENCE vs gate-level at vector/cycle #{}", d.cycle);
    for (n, g, m) in d.out_diffs.iter().take(max) {
        println!("  output {}: gate={} mchprs={}", n, *g as u8, *m as u8);
    }
    if !d.flop_diffs.is_empty() {
        println!("  differing flops ({}):", d.flop_diffs.len());
        for (n, g, m) in d.flop_diffs.iter().take(max) {
            println!("    {}: gate={} mchprs={}", n, *g as u8, *m as u8);
        }
    }
    for t in d.trace.iter().take(max) {
        println!("  trace {}", t);
    }
    println!("  differing nets ({}):", d.net_diffs.len());
    for (n, g, m) in d.net_diffs.iter().take(max) {
        println!("    {}: gate={} mchprs={}", n, *g as u8, *m as u8);
    }
}

// ------------------------------------------------------------------ STA

pub const SETUP: i32 = 2;
/// Shortest clock high / low time at a falling-launch flop's C pin that
/// still captures and launches (MCHPRS: `fall_min_pulse_widths`).
pub const MIN_HIGH: i32 = 5;
pub const MIN_LOW: i32 = 12;
const NEG: i32 = i32::MIN / 4;

#[derive(Debug, Clone, Default)]
pub struct StaReport {
    pub reg2reg: i32,
    /// input-port -> flop D/E requirement, setup included (rt before edge)
    pub in2reg: i32,
    pub clk2out: i32,
    pub in2out: i32,
    /// latest register-launched arrival at any pin, after the rising edge at
    /// the clock lever. May exceed the period: a flop with a late clock may
    /// legally be fed after the next edge.
    pub settle: i32,
    /// latest input-launched arrival at any pin, after the input change. May
    /// exceed the period minus the input delay for the same reason.
    pub in_settle: i32,
    pub clk_arr_min: i32,
    pub clk_arr_max: i32,
    pub flops: usize,
    /// rt after the rising edge at which flops launch Q (the clock high
    /// time when they launch on the falling edge, else 0)
    pub launch: u32,
    /// longest register-file macro access after the fall (the clock low
    /// time must cover it even for unread outputs); 0 without macros
    pub macro_access: i32,
    /// longest inner register-to-register path of a macro, raw: a tape bank
    /// with an output row takes the word one fall of C launched at the next
    /// fall (`celllib::bank::BankTiming::period_floor`). A path of the
    /// design like `reg2reg`: it is part of the raw period and gets the same
    /// margin. 0 without such macros
    pub macro_floor: i32,
    /// pulsed-latch flops (`AGNI_DFF=pulse`): flops launch on the rise and
    /// only macro outputs launch `launch` rt later, on the fall. The three
    /// fields above that start with reg2reg/clk2out/settle then cover the
    /// flop-launched paths and these the macro-launched ones (NEG if none).
    pub pulse: bool,
    pub reg2reg_mac: i32,
    pub clk2out_mac: i32,
    pub settle_mac: i32,
    /// `signoff.port_clock: tree`: rt by which the I/O frame (input apply,
    /// output sample) lags the clock lever = the earliest clock arrival at
    /// any sink of the clock net (0 with `pad`). Outputs are sampled at
    /// `E_{k+1} + port_lead - 1`: after the lever's next rise but before any
    /// sink has seen it, so no output can have moved yet.
    pub port_lead: i32,
}

impl StaReport {
    /// Period floor from the clock pulse widths (falling-launch flops,
    /// macros; pulsed latches need C high and low long enough for their
    /// pulse generator).
    fn pulse_floor(&self) -> i32 {
        let p = if self.pulse { 2 * crate::celllib::seq::PULSE_MIN_HALF } else { 0 };
        p.max(if self.launch > 0 { self.launch as i32 + MIN_LOW.max(self.macro_access) } else { 0 }).max(self.macro_floor)
    }
    /// For the CLOCK line's list of paths: the macros' inner path, and
    /// whether it is what sets the raw period `raw`. Empty without one.
    pub fn macro_floor_note(&self, raw: u32) -> String {
        if self.macro_floor <= 0 {
            return String::new();
        }
        format!(
            ", tape first row to output row {}{}",
            self.macro_floor,
            if raw as i32 <= self.macro_floor { " = the raw period (the tape sets the clock)" } else { "" }
        )
    }
    /// Sign-off rule for a run at `period`: it must cover the macros' inner
    /// path with the margin every path gets (true by construction when the
    /// period is raw STA x margin; a period given by hand can be below).
    pub fn check_macro_floor(&self, period: u32, margin: f64) -> anyhow::Result<()> {
        let need = (self.macro_floor as f64 * margin).ceil() as u32;
        if self.macro_floor > 0 && period < need {
            anyhow::bail!(
                "SIGN-OFF FAIL: period {} rt is below the tape bank's inner path (first row to output row): {} rt raw x margin {} = {} rt",
                period, self.macro_floor, margin, need
            );
        }
        Ok(())
    }
    /// One line for pulsed-latch runs (after `launch` is set), else None.
    pub fn pulse_line(&self) -> Option<String> {
        self.pulse.then(|| {
            format!(
                "STA (pulsed latches): flops launch on the rise; macro-launched reg2reg {} clk2out {} settle {} (+ high {}); effective reg2reg {} settle {}",
                self.reg2reg_mac.max(-1), self.clk2out_mac.max(-1), self.settle_mac.max(-1), self.launch, self.r2r(), self.settle_l()
            )
        })
    }
    /// rt after the rising edge at which flops launch Q
    fn flop_launch(&self) -> i32 {
        if self.pulse { 0 } else { self.launch as i32 }
    }
    /// latest register-launched arrival at a capture pin, with the launch
    /// offsets (setup included, minus the capture clock arrival)
    pub fn r2r(&self) -> i32 {
        (self.reg2reg + self.flop_launch()).max(self.reg2reg_mac + self.launch as i32)
    }
    fn c2o(&self) -> i32 {
        (self.clk2out + self.flop_launch()).max(self.clk2out_mac + self.launch as i32)
    }
    /// latest register-launched arrival at any pin after the clock lever rises
    pub fn settle_l(&self) -> i32 {
        (self.settle + self.flop_launch()).max(self.settle_mac + self.launch as i32)
    }
    /// Input lead for the generic clocked harness (>= setup, +1 margin).
    pub fn suggested_in_lead(&self) -> u32 {
        (self.in2reg.max(SETUP) + 1).max(3) as u32
    }
    /// Period from which every pin has settled before the next edge: needed
    /// to COMPARE every pin at one instant (lockstep), not to work. Inputs
    /// change `apply` rt after the rising edge; their paths count too (an
    /// input-fed pin of a late-clocked flop may legally settle after the
    /// next edge, like a register-fed one).
    pub fn observe_period(&self, apply: u32) -> u32 {
        (self.settle_l() + 2 - self.port_lead)
            .max(apply as i32 + self.in_settle + 2 - self.port_lead)
            .max(apply as i32 + 2 - self.port_lead)
            .max(0) as u32
    }
    /// Raw (no margin) minimum period for `run_clocked_vectors`.
    pub fn suggested_period(&self) -> u32 {
        let lead = self.suggested_in_lead() as i32;
        self.r2r()
            .max(self.c2o() + lead)
            .max(self.in2out)
            .max(self.pulse_floor())
            .max(6)
            .max(lead + 1) as u32
    }
    /// Raw minimum period for the CPU bus model (inputs applied `delay`
    /// rt after the previous rising edge, outputs sampled 1 rt before).
    pub fn suggested_cpu_period(&self, apply_delay: u32) -> u32 {
        // outputs are sampled 1 rt before the next edge of the I/O frame,
        // which lags the lever by `port_lead` (0 unless port_clock: tree)
        self.r2r()
            .max(self.c2o() + 1 - self.port_lead)
            .max(self.in2reg + apply_delay as i32)
            // an input -> output path must reach the port by the sample
            .max(self.in2out + apply_delay as i32 + 1 - self.port_lead)
            .max(self.pulse_floor())
            .max(6)
            // the inputs change `apply` rt after the lever's rise, before the
            // I/O frame's next edge (`port_lead` later than the lever's)
            .max(apply_delay as i32 + 2 - self.port_lead) as u32
    }
}

/// Per net: repeater delay from the driver pin to every routed cell.
pub fn net_cell_arrivals(rt: &RoutingResult) -> HashMap<NetId, HashMap<Pos3, i32>> {
    arrivals(rt, false)
}

/// The same at the latest (setup, settling). A glitch filter
/// (`RoutingResult::filters`, `sim::burn_repair`) at delay D answers the last
/// edge of a glitch train up to 2D - 1 rt after it: a glitch that rose 1 rt
/// before the final fall is first stretched to D rt. Repeaters slowed for hold
/// (`RoutingResult::pads`, `sim::pad`) stretch the same way, but only once per
/// wire: a pulse that left a D-repeater is D wide and passes any repeater of
/// delay <= D as it is, so a wire pays its delays plus (its largest slowed
/// delay - 1). Without filters and pads this is `net_cell_arrivals`.
pub fn net_cell_arrivals_late(rt: &RoutingResult) -> HashMap<NetId, HashMap<Pos3, i32>> {
    arrivals(rt, true)
}

fn arrivals(rt: &RoutingResult, late: bool) -> HashMap<NetId, HashMap<Pos3, i32>> {
    // delay, and the stretch a slowed repeater may add at the latest (delay - 1)
    let rep: HashMap<Pos3, (i32, i32)> = rt
        .repeaters
        .iter()
        .map(|r| {
            let d = r.delay as i32;
            let filter = late && rt.filters.contains(&r.pos);
            let stretch = if late && !filter && rt.pads.contains(&r.pos) { d - 1 } else { 0 };
            (r.pos, (if filter { 2 * d - 1 } else { d }, stretch))
        })
        .collect();
    let mut by_net: HashMap<NetId, Vec<&crate::router::Wire>> = HashMap::new();
    for w in &rt.wires {
        by_net.entry(w.net_id).or_default().push(w);
    }
    let mut cell_arr: HashMap<NetId, HashMap<Pos3, i32>> = HashMap::new();
    for (net, wires) in &by_net {
        // cell -> (sum of the delays, largest stretch on the way); its arrival is their sum
        let mut m: HashMap<Pos3, (i32, i32)> = HashMap::new();
        // branches may precede their parents: repeat to a fixpoint
        for _ in 0..=wires.len() {
            let mut changed = false;
            for w in wires {
                let (mut t, mut s) = w.path.first().and_then(|p| m.get(p)).copied().unwrap_or((0, 0));
                for (i, c) in w.path.iter().enumerate() {
                    if i > 0 {
                        let (d, st) = rep.get(c).copied().unwrap_or((0, 0));
                        t += d;
                        s = s.max(st);
                    }
                    let e = m.entry(*c).or_insert((-1, 0));
                    if e.0 + e.1 < t + s {
                        *e = (t, s);
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        cell_arr.insert(*net, m.into_iter().map(|(p, (t, s))| (p, t + s)).collect());
    }
    cell_arr
}

/// Repeater-aware static timing: cell delays from the cell library
/// (`delay_ticks`, DFF = clk->Q), wires 0 delay except each routed
/// repeater adds its delay. Clock arrival at each flop is taken from the
/// routed clock net (skew included).
pub fn sta(
    nl: &Netlist,
    lib: &CellLibrary,
    pl: &Placement,
    rt: &RoutingResult,
    clock: Option<&str>,
) -> StaReport {
    let cell_arr = net_cell_arrivals_late(rt);
    let cells: HashMap<u32, &crate::netlist::Cell> = nl.cells.iter().map(|c| (c.id, c)).collect();
    let nets: HashMap<NetId, &crate::netlist::Net> = nl.nets.iter().map(|n| (n.id, n)).collect();
    let pin = |cid: u32, port: &str| -> Option<Pos3> {
        let c = cells.get(&cid)?;
        let d = lib.get(&c.cell_type)?;
        let p = d.ports.iter().find(|p| p.name == port)?;
        Some(*pl.cell_positions.get(&cid)? + p.position)
    };
    let sink_pos = |cid: u32, port: &str| -> Option<Pos3> {
        if cid == u32::MAX {
            pl.port_positions.get(port).copied()
        } else {
            pin(cid, port)
        }
    };
    let wire_delay = |net: NetId, at: Option<Pos3>| -> i32 {
        at.and_then(|p| cell_arr.get(&net).and_then(|m| m.get(&p)).copied()).unwrap_or(0)
    };
    let is_dff = |c: &crate::netlist::Cell| lib.is_seq(&c.cell_type);

    // clock arrival at each flop's (or macro's) C pin
    let mut clk_arr: HashMap<u32, i32> = HashMap::new();
    for c in &nl.cells {
        if !is_dff(c) {
            continue;
        }
        let Some(cn) = c.connections.get("C").and_then(|v| v.first()) else { continue };
        clk_arr.insert(c.id, wire_delay(*cn, pin(c.id, "C")));
    }

    struct Ctx<'a> {
        nl: &'a Netlist,
        lib: &'a CellLibrary,
        nets: &'a HashMap<NetId, &'a crate::netlist::Net>,
        cells: &'a HashMap<u32, &'a crate::netlist::Cell>,
        clk_arr: &'a HashMap<u32, i32>,
        clock: Option<&'a str>,
        /// 0: every sequential driver; 1: flops only; 2: macros only
        only: u8,
        memo: HashMap<NetId, (i32, i32)>,
        visiting: HashSet<NetId>,
    }
    // (a_reg, a_in) arrival at a net's driver pin
    fn drv(
        cx: &mut Ctx,
        net: NetId,
        wd: &dyn Fn(NetId, Option<Pos3>) -> i32,
        pin: &dyn Fn(u32, &str) -> Option<Pos3>,
    ) -> (i32, i32) {
        if let Some(v) = cx.memo.get(&net) {
            return *v;
        }
        if !cx.visiting.insert(net) {
            return (NEG, NEG); // combinational loop
        }
        let mut res = (NEG, NEG);
        if let Some(n) = cx.nets.get(&net) {
            if let Some((cid, port)) = &n.driver {
                if *cid == u32::MAX {
                    if cx.clock != Some(port.as_str()) {
                        res = (NEG, 0);
                    }
                } else if let Some(c) = cx.cells.get(cid) {
                    let delay = cx.lib.get(&c.cell_type).map(|d| d.delay_ticks as i32).unwrap_or(1);
                    if cx.lib.is_seq(&c.cell_type) {
                        let mac = cx.lib.macros.contains_key(&c.cell_type);
                        if cx.only == 0 || (cx.only == 2) == mac {
                            res = (cx.clk_arr.get(cid).copied().unwrap_or(0) + delay, NEG);
                        }
                    } else if let Some(def) = cx.lib.get(&c.cell_type) {
                        let mut a = (NEG, NEG);
                        for p in def.ports.iter().filter(|p| p.direction == PortDirection::Input) {
                            let Some(inet) = c.connections.get(&p.name).and_then(|v| v.first()) else {
                                continue;
                            };
                            let d = drv(cx, *inet, wd, pin);
                            let w = wd(*inet, pin(*cid, &p.name));
                            a.0 = a.0.max(d.0 + w);
                            a.1 = a.1.max(d.1 + w);
                        }
                        res = (a.0 + delay, a.1 + delay);
                        if a.0 <= NEG / 2 {
                            res.0 = NEG;
                        }
                        if a.1 <= NEG / 2 {
                            res.1 = NEG;
                        }
                    }
                }
            }
        }
        cx.visiting.remove(&net);
        cx.memo.insert(net, res);
        res
    }

    let mut cx = Ctx {
        nl,
        lib,
        nets: &nets,
        cells: &cells,
        clk_arr: &clk_arr,
        clock,
        only: if lib.dff_pulse { 1 } else { 0 },
        memo: HashMap::new(),
        visiting: HashSet::new(),
    };
    let _ = cx.nl;
    let mut r = StaReport {
        reg2reg: 0,
        in2reg: 0,
        clk2out: 0,
        in2out: 0,
        settle: 0,
        in_settle: 0,
        clk_arr_min: clk_arr.values().copied().min().unwrap_or(0),
        clk_arr_max: clk_arr.values().copied().max().unwrap_or(0),
        flops: clk_arr.len(),
        launch: 0,
        macro_access: lib.macros.values().map(|m| m.timing.access).max().unwrap_or(0),
        macro_floor: lib.macro_period_floor(),
        pulse: lib.dff_pulse,
        reg2reg_mac: NEG,
        clk2out_mac: NEG,
        settle_mac: NEG,
        port_lead: 0,
    };
    if crate::config::get().signoff.port_clock == crate::config::PortClock::Tree {
        // earliest clock arrival at any sink of the clock net (and any
        // sequential cell): the I/O frame may lag the lever by this much
        let mut lead = r.clk_arr_min;
        if let Some(cn) = clock.and_then(|c| nl.nets.iter().find(|n| n.driver.as_ref().map_or(false, |d| d.0 == u32::MAX && d.1 == c))) {
            for (cid, port) in &cn.sinks {
                lead = lead.min(wire_delay(cn.id, sink_pos(*cid, port)));
            }
        }
        r.port_lead = lead.max(0);
        // inputs are applied in the I/O frame, `port_lead` or more after the
        // lever, so an input path may need less than the apply delay: keep
        // the true (possibly negative) requirement instead of the 0 floor
        // (which would bound the period at `apply` by itself)
        if r.port_lead > 0 {
            r.in2reg = NEG;
        }
    }
    let wd = &wire_delay;
    let pn = &pin;
    // pulsed latches: flop-launched paths first, then a second pass over
    // the macro-launched ones (`only` = 2)
    let passes: &[u8] = if lib.dff_pulse { &[1, 2] } else { &[0] };
    for &only in passes {
    let flop = (r.reg2reg, r.clk2out, r.settle);
    if only == 2 {
        cx.only = 2;
        cx.memo.clear();
        (r.reg2reg, r.clk2out, r.settle) = (NEG, NEG, NEG);
    }
    for c in &nl.cells {
        if !is_dff(c) {
            continue;
        }
        let ca = clk_arr.get(&c.id).copied().unwrap_or(0);
        // the every-pin run also reads a tape bank's first row, which is final
        // only just before the output row takes it: not a path of the published
        // period (`macro_floor` is), but of the settled one
        if let Some(t) = lib.macros.get(&c.cell_type).and_then(|m| m.tape()) {
            r.settle = r.settle.max(ca + t.row1_ready);
        }
        for (port, setup, _) in lib.capture_pins(&c.cell_type).unwrap_or_default() {
            let Some(inet) = c.connections.get(&port).and_then(|v| v.first()) else { continue };
            let d = drv(&mut cx, *inet, wd, pn);
            let w = wire_delay(*inet, pin(c.id, &port));
            // pulsed latches: the padding repeaters delay the pin
            let pad = rt.cell_pad.get(&c.id).map_or(0, |p| super::hold::pad_of(p, &port));
            let setup = setup.max(SETUP) + pad;
            if d.0 > NEG / 2 {
                r.reg2reg = r.reg2reg.max(d.0 + w + setup - ca);
            }
            if d.1 > NEG / 2 {
                r.in2reg = r.in2reg.max(d.1 + w + setup - ca);
            }
        }
    }
    for n in &nl.nets {
        for (cid, port) in &n.sinks {
            let d = drv(&mut cx, n.id, wd, pn);
            if d.0 > NEG / 2 {
                r.settle = r.settle.max(d.0 + wire_delay(n.id, sink_pos(*cid, port)));
            }
            if d.1 > NEG / 2 {
                r.in_settle = r.in_settle.max(d.1 + wire_delay(n.id, sink_pos(*cid, port)));
            }
            if *cid != u32::MAX || clock == Some(port.as_str()) {
                continue;
            }
            // top-level output port
            let d = drv(&mut cx, n.id, wd, pn);
            let w = wire_delay(n.id, sink_pos(*cid, port));
            if d.0 > NEG / 2 {
                r.clk2out = r.clk2out.max(d.0 + w);
            }
            if d.1 > NEG / 2 {
                r.in2out = r.in2out.max(d.1 + w);
            }
        }
    }
    if only == 2 {
        (r.reg2reg_mac, r.clk2out_mac, r.settle_mac) = (r.reg2reg, r.clk2out, r.settle);
        (r.reg2reg, r.clk2out, r.settle) = flop;
    }
    }
    r
}

// ------------------------------------------------------------ CPU port

/// picorv32 memory-interface backend on McSim time. Cycle k has its
/// rising edge at `E_k = (k+1)*period`; mem_ready/mem_rdata/resetn change
/// `apply_delay` rt after the previous edge (`k*period + apply_delay`)
/// and the CPU outputs are sampled `sample_lead` rt before `E_k`.
pub struct McCpuPort<'a> {
    pub eng: &'a mut Engine,
    pub period: u64,
    pub apply_delay: u64,
    pub sample_lead: u64,
    /// I/O frame lag behind the lever (`StaReport::port_lead`): outputs are
    /// sampled at `E_k + port_lead - sample_lead`
    pub port_lead: u64,
    cycle: u64,
    resetn: bool,
    /// constant-tied output bits (no routed net, so the port wire is not
    /// electrically driven): read from the netlist instead of the world
    pub const_outputs: HashMap<String, bool>,
}

impl<'a> McCpuPort<'a> {
    pub fn new(eng: &'a mut Engine, cfg: ClockCfg, apply_delay: u32, sample_lead: u32, port_lead: u32) -> Result<Self> {
        if apply_delay as u64 + sample_lead as u64 >= cfg.period as u64 + port_lead as u64 {
            bail!("apply-delay + sample-lead must be < period");
        }
        cfg.validate(true)?;
        let start = eng.now;
        eng.set_clock("clk", cfg.period, cfg.high, start + cfg.period as u64);
        Ok(Self {
            period: cfg.period as u64,
            apply_delay: apply_delay as u64,
            sample_lead: sample_lead as u64,
            port_lead: port_lead as u64,
            cycle: 0,
            resetn: false,
            const_outputs: HashMap::new(),
            eng,
        })
    }
    /// Rising edge that ends the current cycle.
    pub fn next_edge(&self) -> u64 {
        self.edge(self.cycle)
    }
    /// Advance to the output sample point of the current cycle (pad lamps are
    /// judged there, `Engine::advance_to_sample`).
    pub fn to_sample(&mut self) -> Result<()> {
        let t = self.sample_time();
        self.eng.advance_to_sample(t)
    }
    /// Output sample instant of the current cycle.
    pub fn sample_time(&self) -> u64 {
        self.next_edge() + self.port_lead - self.sample_lead
    }
    fn edge(&self, k: u64) -> u64 {
        self.period * (k + 1)
    }
    fn set_bus(&mut self, name: &str, width: usize, v: u32) -> Result<()> {
        for b in 0..width {
            let nm = if width > 1 { format!("{}[{}]", name, b) } else { name.to_string() };
            self.eng.set_input(&nm, (v >> b) & 1 == 1)?;
        }
        Ok(())
    }
    fn get_bus(&mut self, name: &str, width: usize) -> Result<u32> {
        let mut v = 0;
        for b in 0..width {
            let nm = if width > 1 { format!("{}[{}]", name, b) } else { name.to_string() };
            let bit = match self.const_outputs.get(&nm) {
                Some(&c) => c,
                None => self.eng.read_output(&nm)?,
            };
            if bit {
                v |= 1 << b;
            }
        }
        Ok(v)
    }
}

impl CpuPort for McCpuPort<'_> {
    fn set_resetn(&mut self, level: bool) -> Result<()> {
        self.resetn = level;
        Ok(())
    }
    fn drive(&mut self, ready: bool, rdata: u32) -> Result<()> {
        let t = self.edge(self.cycle) - self.period + self.apply_delay;
        self.eng.advance_to(t)?;
        self.eng.set_input("resetn", self.resetn)?;
        self.eng.set_input("mem_ready", ready)?;
        self.set_bus("mem_rdata", 32, rdata)
    }
    fn sample(&mut self) -> Result<BusSample> {
        self.to_sample()?;
        Ok(BusSample {
            valid: self.get_bus("mem_valid", 1)? != 0,
            addr: self.get_bus("mem_addr", 32)?,
            wdata: self.get_bus("mem_wdata", 32)?,
            wstrb: self.get_bus("mem_wstrb", 4)?,
            trap: self.get_bus("trap", 1)? != 0,
        })
    }
    fn clock_edge(&mut self) -> Result<()> {
        let t = self.edge(self.cycle) + 1;
        self.eng.advance_to(t)?;
        self.cycle += 1;
        Ok(())
    }
}

impl super::cpu_harness::PinPort for McCpuPort<'_> {
    fn apply(&mut self, inputs: &[(&str, usize, u32)]) -> Result<()> {
        let t = self.edge(self.cycle) - self.period + self.apply_delay;
        self.eng.advance_to(t)?;
        for &(name, width, v) in inputs {
            self.set_bus(name, width, v)?;
        }
        Ok(())
    }
    fn read(&mut self, name: &str, width: usize) -> Result<u32> {
        self.to_sample()?;
        self.get_bus(name, width)
    }
    fn clock_edge(&mut self) -> Result<()> {
        CpuPort::clock_edge(self)
    }
}

/// Output-port bits tied to a constant in the netlist (never routed).
pub fn const_output_bits(nl: &Netlist) -> HashMap<String, bool> {
    let mut m = HashMap::new();
    for p in &nl.ports {
        if p.direction != crate::netlist::PortDir::Output {
            continue;
        }
        let multi = p.net_ids.len() > 1;
        for (i, &n) in p.net_ids.iter().enumerate() {
            if n == CONST0_NET || n == CONST1_NET {
                let name = if multi { format!("{}[{}]", p.name, i) } else { p.name.clone() };
                m.insert(name, n == CONST1_NET);
            }
        }
    }
    m
}
