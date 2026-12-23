//! CLI drivers for the clocked MCHPRS harness (`sim-mc-clocked`,
//! `sim-cpu-mc`). Thin glue over `sim::clocked`.

use crate::sim::clocked::{self, Backend, ClockCfg, Engine, GateRef};
use crate::sim::{self, cpu_harness};
use crate::{celllib, do_pnr, export, netlist, placer, router, Cli};
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(clap::Args, Clone)]
pub struct ClockArgs {
    /// Clock period in redstone ticks (1 rt = one MCHPRS tick). Omit with
    /// --sta to derive it from static timing.
    #[arg(long)]
    pub period_rt: Option<u32>,
    /// Clock high time in rt (default period/2)
    #[arg(long)]
    pub high_rt: Option<u32>,
    /// rt before the rising edge at which inputs change (default: from
    /// STA, min 3 = setup 2 + 1)
    #[arg(long)]
    pub in_lead_rt: Option<u32>,
    /// Derive the period from repeater-aware STA of the routed design
    #[arg(long)]
    pub sta: bool,
    /// Multiplier applied to the raw STA period (docs/signoff.md section 2:
    /// MCHPRS failed at most at 0.975 x raw over 6 designs; 1.10 leaves a
    /// guard for vanilla timing and paths the vectors do not exercise)
    #[arg(long, default_value = "1.10")]
    pub sta_margin: f64,
    /// Hold slack (rt) the chosen clock high time and input delay must leave
    #[arg(long, default_value_t = sim::hold::MARGIN)]
    pub hold_margin_rt: i32,
    /// Engine: "redpiler" (compiled direct backend) or "interp"
    #[arg(long, default_value = "redpiler")]
    pub backend: String,
    /// Sign-off contract (docs/signoff.md): "two-speed" = state, macro
    /// contents and ports at the STA period, every pin at the slower period
    /// where all have settled; "lockstep" = every pin at one period,
    /// max(STA x margin, settled) (the rule before 2026-12-03)
    #[arg(long, default_value = "two-speed")]
    pub signoff: String,
    /// After the sign-off runs, repeat the at-speed check at these fractions
    /// of the raw STA period on fresh worlds (evidence for the margin; never
    /// changes the verdict; stops after two failures in a row)
    #[arg(long, value_delimiter = ',')]
    pub sweep_frac: Vec<f64>,
    /// Torch-burnout sign-off (VAN.BURN.2, `signoff.burnout`), measured on the
    /// published-period run. Redpiler's turn-off log measures every cycle in "window"
    /// and "full" alike; where the interpreted engine measures instead
    /// (`signoff.burnout.engine: interp`, or a world redpiler cannot log), "window" =
    /// --burnout-window cycles on it (from reset, and with --burnout-hot half of them at
    /// the busiest stretch of the VAN.BURN.1 workload), the rest on --backend; "full" =
    /// that whole run on it. "off" = not measured (UNVERIFIED)
    #[arg(long, default_value = "window")]
    pub burnout: String,
    /// Cycles the interpreted engine measures in --burnout window mode (with --burnout-hot:
    /// half from reset, half hot)
    #[arg(long, default_value_t = 200)]
    pub burnout_window: u32,
    /// Spend half of --burnout-window at the busiest stretch of the workload
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    pub burnout_hot: bool,
    /// Fault injection: the lamp under this port bit (`export.output_lamps` /
    /// `input_lamps`) is a plain solid block in the simulated world. It
    /// conducts as before and never lights, so the run must fail its lamp
    /// check (docs/pads.md)
    #[arg(long)]
    pub break_lamp: Option<String>,
}

#[derive(clap::Args, Clone)]
pub struct ClockedArgs {
    #[arg(short, long)]
    pub netlist: PathBuf,
    #[arg(short, long)]
    pub testbench: PathBuf,
    #[command(flatten)]
    pub clk: ClockArgs,
    /// Compare every cycle against the zero-delay gate-level model and
    /// report the first divergent cycle and differing nets/flops
    #[arg(long)]
    pub compare_gate_level: bool,
    /// Print every vector, not just failures
    #[arg(long)]
    pub verbose: bool,
    /// Extra periods (comma separated rt) to run first on freshly loaded
    /// worlds; prints a one-line verdict each (period-vs-pass sweep)
    #[arg(long, value_delimiter = ',')]
    pub sweep_rt: Vec<u32>,
    /// After the run, benchmark both engines (random inputs, clock free-
    /// running at the chosen period) for this many seconds each and print
    /// rt/s plus world size
    #[arg(long)]
    pub bench_secs: Option<f64>,
    #[arg(long)]
    pub anneal: bool,
}

#[derive(clap::Args, Clone)]
pub struct CpuMcArgs {
    #[arg(short, long)]
    pub netlist: PathBuf,
    #[command(flatten)]
    pub clk: ClockArgs,
    #[arg(long, default_value = "8")]
    pub reset_cycles: u32,
    #[arg(long, default_value = "1100")]
    pub cycles: u32,
    /// Gate-level trace comparison (first divergent cycle)
    #[arg(long)]
    pub compare_gate_level: bool,
    /// rt after a rising edge at which mem_ready/mem_rdata change
    /// (default: from the hold analysis of the input paths)
    #[arg(long)]
    pub apply_delay_rt: Option<u32>,
    /// Run the gate-level model in lockstep and compare every cell pin
    /// before every clock edge (reset included); dump this many divergent
    /// cycles in full
    #[arg(long)]
    pub lockstep: Option<usize>,
    #[command(flatten)]
    pub prog: sim::cpu_program::ProgArgs,
    /// Fault injection: remove the middle block of this net's longest wire
    #[arg(long)]
    pub break_net: Option<u32>,
    /// Fault injection: remove one torch of this cell
    #[arg(long)]
    pub break_cell: Option<u32>,
    /// Run the programs at each of these periods (rt), each on a fresh
    /// world, instead of the chosen one
    #[arg(long, value_delimiter = ',')]
    pub sweep_rt: Vec<u32>,
    #[arg(long)]
    pub anneal: bool,
    /// Wishbone bus model (two masters, LiteX VexRiscv port names) running
    /// this word image instead of the picorv32 harness; needs --wb-expect.
    /// --cycles is then the cycle limit.
    #[arg(long)]
    pub wb_program: Option<PathBuf>,
    /// Expected RESULT store sequence for --wb-program
    #[arg(long)]
    pub wb_expect: Option<PathBuf>,
    /// Write the bus transaction trace (examples/vexriscv/tb.v format)
    #[arg(long)]
    pub trace_out: Option<PathBuf>,
}

/// A routed design loaded for sign-off. The design is shared (`Rc`) so that
/// `signoff_rounds` keeps it across sign-off rounds.
pub struct McPrep {
    pub nl: Rc<netlist::Netlist>,
    pub celllib: Rc<celllib::CellLibrary>,
    pub placement: Rc<placer::Placement>,
    pub routing: Rc<router::RoutingResult>,
    pub origin: celllib::Pos3,
    pub mc: sim::mc::McSim,
    pub schem: PathBuf,
}

pub(crate) fn prepare_mc(netlist_path: &Path, cli: &Cli) -> Result<McPrep> {
    let json_str = std::fs::read_to_string(netlist_path)?;
    let nl = netlist::parse_yosys_json_at(&json_str, netlist_path)?;
    let celllib = if cli.fabric == "lattice" {
        celllib::CellLibrary::new()
    } else {
        celllib::CellLibrary::for_netlist(&nl)
    };
    let schem_path = std::env::temp_dir().join(format!(
        "{}_{}_clocked.schem",
        nl.top_module.replace(|c: char| !c.is_alphanumeric(), "_"),
        cli.fabric
    ));
    if cli.fabric == "lattice" {
        let r = crate::lattice_pnr(&nl, &celllib, cli)?;
        anyhow::ensure!(r.pf.converged, "lattice routing did not converge");
        let origin = r.export(&schem_path)?;
        let (placement, routing) = r.to_routing();
        let mc = sim::mc::McSim::load(&schem_path)?;
        return Ok(McPrep {
            nl: Rc::new(nl),
            celllib: Rc::new(celllib),
            placement: Rc::new(placement),
            routing: Rc::new(routing),
            origin,
            mc,
            schem: schem_path,
        });
    }
    let t_pnr = std::time::Instant::now();
    let (placement, routing) = do_pnr(&nl, cli)?;
    // legalisation + routing + repair, without sign-off
    crate::run::metric("pnr_s", (t_pnr.elapsed().as_secs_f64() * 10.0).round() / 10.0);
    if let Some(dump) = crate::config::get().diag.dump_routes.clone() {
        crate::dump_routes(&dump, &nl, &placement, &routing)?;
    }
    if crate::config::get().diag.wall_report {
        sim::walls::report(&nl, &celllib, &placement, &routing, 10);
    }
    if routing.stats.failed_nets > 0 {
        anyhow::bail!("{} nets failed to route", routing.stats.failed_nets);
    }
    let (origin, mc) = mc_stage(&nl, &celllib, &placement, &routing, &schem_path, cli)?;
    Ok(McPrep {
        nl: Rc::new(nl),
        celllib: Rc::new(celllib),
        placement: Rc::new(placement),
        routing: Rc::new(routing),
        origin,
        mc,
        schem: schem_path,
    })
}

/// The checks and the world of a routed design: DRC, export, the vanilla
/// load, LVS and the physical link check. Also run on a routing edited after
/// routing (`signoff_rounds`): everything downstream of the router is redone.
fn mc_stage(
    nl: &netlist::Netlist,
    celllib: &celllib::CellLibrary,
    placement: &placer::Placement,
    routing: &router::RoutingResult,
    schem_path: &Path,
    cli: &Cli,
) -> Result<(celllib::Pos3, sim::mc::McSim)> {
    let hard = crate::maybe_drc(nl, placement, routing, cli);
    println!("router violations: {}", routing.violations.len());
    if hard > 0 || !routing.violations.is_empty() {
        anyhow::bail!(
            "SIGN-OFF FAIL: DRC: {} HARD violations, {} router violations",
            hard,
            routing.violations.len()
        );
    }
    let origin = export::export_schem(schem_path, nl, celllib, placement, routing)?;
    let mc = sim::mc::McSim::load(schem_path)?;
    crate::lvs::signoff(nl, celllib, &crate::lvs_target(schem_path))?;
    let v = sim::mc::verify_physical(&mc, routing, origin);
    if v > 0 {
        println!("WARNING: {} physical violations in routed paths", v);
    }
    Ok((origin, mc))
}

/// What the earlier sign-off rounds of a design leave for the next one.
#[derive(Default)]
pub(crate) struct BurnRounds {
    /// repair rounds done
    pub done: u32,
    /// cycle windows [start, end) the earlier rounds measured torch burnout
    /// over: measured again, so a repair is judged on the cycles that burned
    pub windows: Vec<(u64, u64)>,
}

/// Sorted union of cycle windows.
fn merge_windows(mut w: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    w.sort();
    let mut out: Vec<(u64, u64)> = Vec::new();
    for (a, b) in w {
        match out.last_mut() {
            Some(l) if a <= l.1 => l.1 = l.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Sign-off with the measured-burnout repair around it (`signoff.burnout.repair`,
/// docs/vanilla_compat.md section 3.2). `signoff` is one complete sign-off of
/// the prepared design. When it stops on VAN.BURN.2 burnouts
/// (`sim::burn_repair::BurnRetry`) and rounds are left, the pins into the
/// burning torches get glitch filters, the design is exported, checked and
/// loaded again (`mc_stage`), and `signoff` runs from the start: STA, hold
/// plan, clock plan, both runs, and the burnout measurement over this
/// round's windows plus every earlier round's. A design without a measured
/// burnout goes through `signoff` once, untouched.
pub(crate) fn signoff_rounds(
    prep: McPrep,
    cli: &Cli,
    mut signoff: impl FnMut(McPrep, &BurnRounds) -> Result<()>,
) -> Result<()> {
    use sim::burn_repair::{self, BurnRetry};
    let max = crate::config::get().signoff.burnout.repair;
    let (nl, lib, pl, schem) = (prep.nl.clone(), prep.celllib.clone(), prep.placement.clone(), prep.schem.clone());
    let mut rt = prep.routing.clone();
    let mut rounds = BurnRounds::default();
    let (mut filters, mut added, mut first) = (0usize, 0usize, 0u64);
    let mut prep = Some(prep);
    if let Some(spec) = crate::config::get().signoff.burn_torches.as_deref() {
        // torches measured on other runs of this route (other programs): filtered before the first
        // round; the rounds then measure, and repair, the edited design
        let origin = prep.take().expect("the prepared design").origin;
        let list = burn_repair::read_torches(spec, origin)?;
        let rtm = Rc::get_mut(&mut rt).context("signoff.burn_torches: the routing is still in use")?;
        let cap = crate::config::get().signoff.burn_period;
        prep = Some(pre_filter(&nl, &lib, &pl, rtm, &list, cap, &schem, cli)?.done(&nl, &lib, &pl, &rt, &schem));
    }
    loop {
        let err = match signoff(prep.take().expect("a prepared design per round"), &rounds) {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        let retry = match err.downcast::<BurnRetry>() {
            Ok(r) => r,
            Err(e) => return Err(e),
        };
        if rounds.done >= max || cli.fabric == "lattice" {
            if rounds.done > 0 {
                println!("VAN.BURN.2 repair: {} burnouts left after {} rounds", retry.burnouts, rounds.done);
            }
            return Err(retry.into());
        }
        let t0 = std::time::Instant::now();
        // the round is over: nothing else holds the routing
        let Some(rtm) = Rc::get_mut(&mut rt) else { return Err(retry.into()) };
        let fixes = match burn_repair::apply(&nl, &lib, &pl, rtm, &retry.torches) {
            Ok(f) => f,
            Err(why) => {
                println!("VAN.BURN.2 repair: {}", why);
                return Err(retry.into());
            }
        };
        rounds.done += 1;
        if rounds.done == 1 {
            first = retry.burnouts;
        }
        filters += fixes.len();
        added += fixes.iter().filter(|f| f.was == 0).count();
        println!(
            "VAN.BURN.2 repair, round {} of at most {}: {} burnouts on {} torches; {} glitch filters (repeater delay {} rt) on the pins into their cells, {} of them new repeaters, {:.1}s",
            rounds.done,
            max,
            retry.burnouts,
            retry.torches.len(),
            fixes.len(),
            burn_repair::FILTER_RT,
            fixes.iter().filter(|f| f.was == 0).count(),
            t0.elapsed().as_secs_f64()
        );
        for f in &fixes {
            println!(
                "  cell {} pin {} (net {}): repeater at ({},{},{}) {}",
                f.cell,
                f.pin,
                f.net,
                f.at.x,
                f.at.y,
                f.at.z,
                if f.was == 0 { "new".to_string() } else { format!("delay {} -> {}", f.was, burn_repair::FILTER_RT.max(f.was)) }
            );
        }
        crate::run::metric(
            "burn_repair",
            serde_json::json!({"rounds": rounds.done, "filters": filters, "new_repeaters": added, "burnouts_before": first}),
        );
        rounds.windows = merge_windows(rounds.windows.iter().chain(retry.windows.iter()).copied().collect());
        // the next round's runs record these afresh
        for k in SIGNOFF_METRICS {
            crate::run::metric_restore(k, None);
        }
        let (origin, mc) = mc_stage(&nl, &lib, &pl, &rt, &schem, cli)?;
        prep = Some(McPrep {
            nl: nl.clone(),
            celllib: lib.clone(),
            placement: pl.clone(),
            routing: rt.clone(),
            origin,
            mc,
            schem: schem.clone(),
        });
    }
}

/// A design whose routing was edited, exported, checked and loaded again (`mc_stage`).
struct Reloaded(celllib::Pos3, sim::mc::McSim);

impl Reloaded {
    fn done(
        self,
        nl: &Rc<netlist::Netlist>,
        lib: &Rc<celllib::CellLibrary>,
        pl: &Rc<placer::Placement>,
        rt: &Rc<router::RoutingResult>,
        schem: &Path,
    ) -> McPrep {
        McPrep {
            nl: nl.clone(),
            celllib: lib.clone(),
            placement: pl.clone(),
            routing: rt.clone(),
            origin: self.0,
            mc: self.1,
            schem: schem.to_path_buf(),
        }
    }
}

/// The period sign-off will publish for a routing, and what it rests on: the clock high time and the
/// input delay of its hold plan (`hold_plan`, without the report).
fn planned_period(nl: &netlist::Netlist, lib: &celllib::CellLibrary, pl: &placer::Placement, rt: &router::RoutingResult) -> (u32, u32, u32) {
    let p = &crate::config::get().signoff.period;
    let zero = sim::hold::analyze(nl, lib, pl, rt, Some(1), 0);
    let high = (lib.dff_fall || (lib.dff_pulse && !lib.macros.is_empty()))
        .then(|| p.high_rt.unwrap_or(zero.high_for(p.hold_margin_rt).max(lib.macro_min_high()) as u32))
        .unwrap_or(0);
    let apply = p.apply_delay_rt.unwrap_or(zero.apply_for(p.hold_margin_rt) as u32);
    (period_with(nl, lib, pl, rt, high, apply), high, apply)
}

/// The published period of a routing at a given clock high time and input delay.
fn period_with(nl: &netlist::Netlist, lib: &celllib::CellLibrary, pl: &placer::Placement, rt: &router::RoutingResult, high: u32, apply: u32) -> u32 {
    let cfg = crate::config::get();
    let mut st = clocked::sta(nl, lib, pl, rt, Some(cfg.design.clock.as_str()));
    st.launch = high;
    let apply = io_apply(&st, apply);
    (st.suggested_cpu_period(apply) as f64 * cfg.signoff.period.margin).ceil() as u32
}

/// `signoff.burn_torches` under `signoff.burn_period`: the filters the period has room for, and a
/// line for every listed torch.
fn filter_within(
    nl: &netlist::Netlist,
    lib: &celllib::CellLibrary,
    pl: &placer::Placement,
    rt: &mut router::RoutingResult,
    torches: &[(celllib::Pos3, usize)],
    cap: u32,
) -> Result<Vec<sim::burn_repair::Filter>> {
    use sim::burn_repair::Fate;
    let t0 = std::time::Instant::now();
    let (before, high, apply) = planned_period(nl, lib, pl, rt);
    anyhow::ensure!(before <= cap, "signoff.burn_period {}: the design needs {} rt before any filter", cap, before);
    let (fixes, judged) = sim::burn_repair::apply_within(nl, lib, pl, rt, torches, |r| period_with(nl, lib, pl, r, high, apply) <= cap)?;
    let (after, high1, _) = planned_period(nl, lib, pl, rt);
    let n = |f: Fate| judged.iter().filter(|j| j.fate == f).count();
    let at8 = |f: Fate| judged.iter().filter(|j| j.fate == f && j.offs >= sim::burnout::BURN_OFFS).count();
    println!(
        "VAN.BURN.2 repair within {} rt (signoff.burn_period): {} torches: {} filtered, {} behind a filter already, {} without room, {} without a place for one ({} / {} / {} / {} of them at {} turn-offs); period {} -> {} rt, clock high {} -> {} rt, {:.1}s",
        cap,
        judged.len(),
        n(Fate::Filtered),
        n(Fate::Already),
        n(Fate::NoRoom),
        n(Fate::NoFilter),
        at8(Fate::Filtered),
        at8(Fate::Already),
        at8(Fate::NoRoom),
        at8(Fate::NoFilter),
        sim::burnout::BURN_OFFS,
        before,
        after,
        high,
        high1,
        t0.elapsed().as_secs_f64()
    );
    for j in &judged {
        println!(
            "  burn torch {:?}: {} turn-offs, slack {} rt against the slowest path, {} listed pins in series, route ({},{},{}), {}",
            j.fate,
            j.offs,
            j.slack.map_or("-".to_string(), |s| s.to_string()),
            j.series,
            j.torch.x,
            j.torch.y,
            j.torch.z,
            j.pins
        );
    }
    anyhow::ensure!(after <= cap, "signoff.burn_period {}: the filtered design needs {} rt (clock high {} -> {})", cap, after, high, high1);
    crate::run::metric(
        "burn_within",
        serde_json::json!({"torches": judged.len(), "filtered": n(Fate::Filtered), "already": n(Fate::Already), "no_room": n(Fate::NoRoom), "no_filter": n(Fate::NoFilter), "period": [before, after]}),
    );
    Ok(fixes)
}

/// `signoff.burn_torches`: glitch filters on the pins into the listed torches, then the checks and
/// the world of the edited design. `cap`: `signoff.burn_period`.
#[allow(clippy::too_many_arguments)]
fn pre_filter(
    nl: &netlist::Netlist,
    lib: &celllib::CellLibrary,
    pl: &placer::Placement,
    rt: &mut router::RoutingResult,
    torches: &[(celllib::Pos3, usize)],
    cap: Option<u32>,
    schem: &Path,
    cli: &Cli,
) -> Result<Reloaded> {
    anyhow::ensure!(!torches.is_empty(), "signoff.burn_torches: the lists name no torch");
    let fixes = match cap {
        Some(cap) => filter_within(nl, lib, pl, rt, torches, cap)?,
        None => sim::burn_repair::apply(nl, lib, pl, rt, torches)?,
    };
    let new = fixes.iter().filter(|f| f.was == 0).count();
    println!(
        "VAN.BURN.2 repair before the first round (signoff.burn_torches): {} torches; {} glitch filters (repeater delay {} rt) on the pins into their cells, {} of them new repeaters",
        torches.len(),
        fixes.len(),
        sim::burn_repair::FILTER_RT,
        new
    );
    crate::run::metric("burn_torches", serde_json::json!({"torches": torches.len(), "filters": fixes.len(), "new_repeaters": new}));
    let (origin, mc) = mc_stage(nl, lib, pl, rt, schem, cli)?;
    Ok(Reloaded(origin, mc))
}

/// Clock high time and input delay from the min-delay (hold) analysis, plus
/// the hold report at the high time in use.
pub(crate) struct HoldPlan {
    /// smallest high with slack >= margin (falling-edge launch only)
    pub high: Option<u32>,
    pub apply: u32,
    pub report: sim::hold::HoldReport,
}

fn hold_plan(
    nl: &netlist::Netlist,
    lib: &celllib::CellLibrary,
    pl: &placer::Placement,
    rt: &router::RoutingResult,
    margin: i32,
    high_override: Option<u32>,
    label: &str,
) -> HoldPlan {
    let an = |gate, launch| sim::hold::analyze(nl, lib, pl, rt, gate, launch);
    let zero = an(Some(1), 0);
    // register-file macros have a proven minimum clock high time
    // pulsed latches launch on the rise; only macro outputs launch on the
    // fall, so the high time is planned for them (worst_fall = macro pairs)
    let high = (lib.dff_fall || (lib.dff_pulse && !lib.macros.is_empty()))
        .then(|| high_override.unwrap_or((zero.high_for(margin).max(lib.macro_min_high())) as u32));
    if let Some(h) = high.filter(|&h| (h as i32) < lib.macro_min_high()) {
        println!("WARNING: clock high {} rt is below the register-file macro minimum {} rt", h, lib.macro_min_high());
    }
    let h = high.unwrap_or(0) as i32;
    let lower = if h == 0 { zero.clone() } else { an(Some(1), h) };
    let nominal = an(None, h);
    sim::hold::print(&lower, &format!("{}1 rt per gate, high {}", label, h));
    sim::hold::print(&nominal, &format!("{}library gate delays, high {}", label, h));
    println!(
        "HOLD plan: margin {} -> high >= {} (worst slack at high 0: {:?} falling-launch, {:?} rising-launch), input delay >= {} (bound {})",
        margin,
        if lib.dff_fall || lib.dff_pulse { zero.high_for(margin) } else { 0 },
        zero.worst_fall,
        zero.worst_rise,
        zero.apply_for(margin),
        zero.in_need
    );
    if zero.rest_fall > zero.worst_fall.map_or(0, |s| margin - s) || zero.in_rest > zero.in_need + margin {
        println!(
            "HOLD plan: pins behind slowed repeaters ask more than the margin {}: high >= {}, input delay >= {} (each needs the repeater's delay as slack, docs/hold_pad.md section 2.2)",
            margin, zero.rest_fall, zero.in_rest
        );
    }
    if let Some(n) = crate::config::get().signoff.timing_report {
        let g = sim::timing::Graph::build(nl, lib, pl, rt);
        g.report(h, n);
        println!("TIMING reg2reg {} (sta {})", g.reg2reg(), clocked::sta(nl, lib, pl, rt, Some("clk")).reg2reg);
    }
    // the planned high is only as good as the bound it came from: sign off
    // on that bound; rising-launch designs keep the library delays
    // pulsed latches have a positive hold, so they sign off on the bound too
    let report = if lib.dff_fall || lib.dff_pulse { lower } else { nominal };
    HoldPlan { high, apply: zero.apply_for(margin) as u32, report }
}

pub(crate) fn prep_hold(prep: &McPrep, clk: &ClockArgs) -> HoldPlan {
    hold_plan(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, clk.hold_margin_rt, clk.high_rt, "")
}

/// Hold sign-off outside the clocked harness (build, route-bench): the same
/// analysis at the planned clock high time. An error, never a warning.
pub fn hold_signoff(
    nl: &netlist::Netlist,
    pl: &placer::Placement,
    rt: &router::RoutingResult,
) -> Result<()> {
    if rt.stats.failed_nets > 0 || !nl.cells.iter().any(|c| c.cell_type.contains("DFF")) {
        return Ok(());
    }
    let lib = celllib::CellLibrary::for_netlist(nl);
    let p = hold_plan(nl, &lib, pl, rt, sim::hold::MARGIN, None, "sign-off, ");
    hold_verdict(nl, &p.report)
}

/// The VAN.BURN.1 workload model at the plan's published clock, when the
/// burnout policy needs it to place the hot window.
fn workload_model(clk: &ClockArgs, cx: &Cx, cp: &ClockPlan, apply: u32) -> Option<sim::burnout::BurnDyn> {
    BurnPlan::wants_profile(clk)
        .then(|| sim::burnout::BurnDyn::new(cx.nl, cx.lib, cx.pl, cx.rt, cp.period, cp.high(cp.period), apply))
}

/// Hold violations fail sign-off: no clock period can fix them.
/// VAN.BURN.1 static bound at the run's real clock (period, high, input
/// apply delay): printed only; it ignores logical masking (see BurnDyn).
pub(crate) fn burn_check(
    nl: &netlist::Netlist,
    lib: &celllib::CellLibrary,
    pl: &placer::Placement,
    rt: &router::RoutingResult,
    period: u32,
    high: u32,
    apply: u32,
) -> Result<()> {
    let b = sim::burnout::analyze(nl, lib, pl, rt, sim::burnout::BurnCfg { period: Some(period), high, apply });
    println!("{} (period {} high {} apply {})", b.line(), period, high, apply);
    Ok(())
}

/// VAN.BURN.1 per-cycle bound over the run's actual toggles (`BurnDyn`).
pub(crate) fn burn_dynamic(d: &sim::burnout::BurnDyn) -> Result<()> {
    let r = d.report();
    println!("{} over {} cycles (per-cycle, value-aware)", r.line().replacen("bound", "bound (workload)", 1), d.cycles);
    for h in r.violations.iter().take(5) {
        println!("  VAN.BURN.1 workload: cell {} {} torch {:?}: {} slots in 30 rt", h.cell, h.cell_type, h.torch, h.slots);
    }
    // Report only: on pico_soc the per-cycle bound equals the static one
    // (each torch's small fan-in cone fully toggles in some cycle, and the
    // slots come from path-delay multiplicity, not from values), while
    // the measured maximum is 2 turn-offs per 30 rt. VAN.BURN.2 decides.
    Ok(())
}

/// VAN.BURN.2 policy for one sign-off (`signoff.burnout`, docs/vanilla_compat.md
/// section 3): how the torch-burnout run (`Run::burn`, the first sign-off run,
/// at the published period) counts the torch turn-offs the exact vanilla rule
/// is applied to. `signoff.burnout.engine: redpiler` (default): redpiler logs
/// them itself and every cycle is measured. `interp`, or a backend that cannot
/// log: the cycles of `windows` go on the interpreted engine. Function is
/// checked by the run itself either way; this only adds the measurement.
pub(crate) struct BurnPlan {
    mode: crate::config::BurnMode,
    backend: Backend,
    /// cycle ranges [start, end) the interpreted engine measures (window mode)
    windows: Vec<(u64, u64)>,
    /// the hot window's workload score (torch-cycles over the safe bound, slots)
    hot: Option<(u64, u64)>,
    /// its first cycle
    hot_at: Option<u64>,
    /// windows of earlier sign-off rounds are merged in (`after`)
    kept: bool,
    /// count on redpiler's turn-off log (`signoff.burnout.engine`; not with
    /// `diag.burn_probe`, which reads the world every interpreted tick)
    log: bool,
    /// `windows` were given by `diag.burn_cycles`: the log measures them only too
    explicit: bool,
    /// `diag.burn_compare`: what the first run of the pair (the log) saw
    first: std::cell::RefCell<Option<BurnSeen>>,
}

/// Where one torch-burnout run counts its turn-offs (`diag.burn_compare` runs
/// it both ways; otherwise `BurnPlan` decides).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BurnVia {
    /// redpiler's turn-off log
    Log,
    /// the interpreted engine
    Interp,
}

/// One burnout measurement, kept for the engine check.
struct BurnSeen {
    mon: sim::burnout::TorchMonitor,
    wins: Vec<(u64, u64)>,
    run_s: f64,
}

impl BurnPlan {
    pub fn new(clk: &ClockArgs, profile: Option<&sim::burnout::BurnDyn>) -> Result<Self> {
        use crate::config::BurnMode;
        let mode = match clk.burnout.as_str() {
            "window" => BurnMode::Window,
            "full" => BurnMode::Full,
            "off" => BurnMode::Off,
            o => anyhow::bail!("unknown --burnout '{}' (window|full|off)", o),
        };
        let backend = parse_backend(&clk.backend)?;
        if let Some(d) = profile {
            burn_dynamic(d)?;
        }
        let w = clk.burnout_window as u64;
        anyhow::ensure!(mode != BurnMode::Window || w > 0, "--burnout-window 0: use --burnout off");
        // `w` cycles in all: with a hot window, the first half from reset, the second half where
        // the workload is heaviest (after the first); without one (or if none fits) all from reset
        let mut windows = vec![(0, w)];
        let mut hot = None;
        if mode == BurnMode::Window && clk.burnout_hot && w >= 2 {
            let (w1, w2) = ((w + 1) / 2, w / 2);
            if let Some((s, score)) = profile.and_then(|d| sim::burnout::hot_window(&d.per_cycle, w1 as usize, w2 as usize)) {
                windows = vec![(0, w1), (s as u64, s as u64 + w2)];
                hot = Some(score);
            }
        }
        // diag.burn_cycles: explicit windows (diagnosis of one stretch)
        if let Some(spec) = crate::config::get().diag.burn_cycles.as_deref().filter(|_| mode == BurnMode::Window) {
            windows.clear();
            for part in spec.split(',') {
                let (a, b) = part.trim().split_once('-').with_context(|| format!("diag.burn_cycles '{}': expected a-b", part))?;
                let (a, b): (u64, u64) = (a.trim().parse()?, b.trim().parse()?);
                anyhow::ensure!(
                    a < b && windows.last().map_or(true, |l: &(u64, u64)| l.1 <= a),
                    "diag.burn_cycles '{}': windows must be ascending and disjoint",
                    spec
                );
                windows.push((a, b));
            }
            hot = None;
        }
        let hot_at = windows.get(1).map(|w: &(u64, u64)| w.0).filter(|_| hot.is_some());
        let cfg = crate::config::get();
        let log = cfg.signoff.burnout.engine == crate::config::BurnEngine::Redpiler && cfg.diag.burn_probe.is_none();
        let explicit = mode == BurnMode::Window && cfg.diag.burn_cycles.is_some();
        Ok(Self { mode, backend, windows, hot, hot_at, kept: false, log, explicit, first: Default::default() })
    }

    /// Measure the windows of the earlier sign-off rounds too (`signoff_rounds`).
    pub fn after(mut self, rounds: &BurnRounds) -> Self {
        if !rounds.windows.is_empty() {
            self.hot_at = self.windows.get(1).map(|w| w.0).filter(|_| self.hot.is_some());
            self.windows = merge_windows(self.windows.iter().chain(rounds.windows.iter()).copied().collect());
            self.kept = true;
        }
        self
    }

    /// Whether the workload profile is needed (to place the hot window).
    pub fn wants_profile(clk: &ClockArgs) -> bool {
        clk.burnout == "window" && clk.burnout_hot && clk.backend != "interp"
    }

    fn measured(&self) -> bool {
        self.mode != crate::config::BurnMode::Off || self.backend == Backend::Interp
    }

    /// Whether the burnout run is to be measured both ways (`diag.burn_compare`).
    pub fn compares(&self) -> bool {
        crate::config::get().diag.burn_compare && self.mode != crate::config::BurnMode::Off && self.backend != Backend::Interp
    }

    /// The cycle ranges `run` measures when it counts through the log (`log`)
    /// or on the interpreted engine; None = every cycle. The log costs nothing
    /// per cycle, so it measures them all; it keeps to the windows when they
    /// were asked for (`diag.burn_cycles`) or when the interpreted engine is
    /// to be checked against it (`diag.burn_compare`).
    fn measured_cycles(&self, run: &Run, log: bool) -> Option<&[(u64, u64)]> {
        use crate::config::BurnMode;
        match self.mode {
            BurnMode::Window if !log || self.explicit || run.burn_via.is_some() => Some(self.windows.as_slice()),
            _ => None,
        }
    }

    /// The engine for `run`: the burnout run gets redpiler's turn-off log, or
    /// its interpreted windows.
    pub fn engine(&self, run: &Run, mut mc: sim::mc::McSim, cx: &Cx) -> Result<Engine> {
        use crate::config::BurnMode;
        if run.burn {
            mc.burn.probe = burn_probe(cx)?.into_iter().map(|(p, _)| (p, u8::MAX)).collect();
            mc.burn.limit = crate::config::get().signoff.burnout.limit as usize;
            if run.burn_via.is_some() {
                // the engine check shows where two measurements part
                mc.burn.trace = Some(Vec::new());
            }
        }
        if !run.burn || self.backend == Backend::Interp || self.mode == BurnMode::Off {
            return Engine::new(mc, self.backend);
        }
        let p = run.period as u64;
        // 30 rt of lead-in so the monitor sees the turn-offs a window's first cycle adds to
        let lead = sim::burnout::WINDOW_RT as u64;
        let rt = |w: Option<&[(u64, u64)]>| -> Vec<(u64, u64)> {
            match w {
                Some(w) => w.iter().map(|&(a, b)| ((a * p).saturating_sub(lead), b * p)).collect(),
                None => vec![(0, u64::MAX)],
            }
        };
        let log = match run.burn_via {
            Some(v) => v == BurnVia::Log,
            None => self.log,
        };
        match (log, self.mode) {
            // the interpreted ranges are also what a backend without the log falls back to
            (true, _) => Engine::with_torch_log(mc, rt(self.measured_cycles(run, true)), rt(self.measured_cycles(run, false))),
            (false, BurnMode::Full) => Engine::new(mc, Backend::Interp),
            (false, _) => Engine::with_interp_windows(mc, rt(self.measured_cycles(run, false))),
        }
    }

    /// The vanilla measurements of the burnout run (`Run::burn`): VAN.BURN.2
    /// (`burn_verdict`) and VAN.TICK.1, the scheduled ticks per redstone tick,
    /// counted on every tick of the run on whichever engine ran it. Vanilla's
    /// maximum per game tick fails sign-off, and no repair round helps it.
    pub fn verdict(&self, run: &Run, eng: &Engine, cx: &Cx) -> Result<()> {
        if !run.burn {
            return Ok(());
        }
        let burn = self.burn_verdict(run, eng, cx);
        if run.burn_via != Some(BurnVia::Log) {
            let sched = eng.mc.burn.sched;
            let p = (run.period as u64).max(1);
            sched.verdict(&format!("first sign-off run, the peak in cycle {} of {} at {} rt", eng.run_rt(sched.at) / p, eng.now / p, p))?;
        }
        burn
    }

    /// VAN.BURN.2 verdict after the burnout run: prints the measurement,
    /// records `burnouts` and `burnout_window`, fails sign-off on a burnout.
    fn burn_verdict(&self, run: &Run, eng: &Engine, cx: &Cx) -> Result<()> {
        use crate::config::BurnMode;
        let p = run.period as u64;
        let cycles = eng.now / p.max(1);
        let mode = if self.backend == Backend::Interp { BurnMode::Full } else { self.mode };
        if !self.measured() {
            if crate::drc::vanilla_rules() {
                println!("VAN.BURN.2 not measured (signoff.burnout = off): torch burnout is UNVERIFIED for vanilla");
            }
            crate::run::metric("burnout_window", serde_json::json!({"mode": "off"}));
            return Ok(());
        }
        let log = eng.torch_log_on();
        if self.log && !log && run.burn_via.is_none() && self.backend != Backend::Interp {
            println!("VAN.BURN.2: redpiler cannot log every torch of this world (it has pistons): measured on the interpreted engine");
        }
        let wins: Vec<(u64, u64)> = match self.measured_cycles(run, log).filter(|_| mode == BurnMode::Window) {
            Some(w) => w.iter().filter(|w| w.0 < cycles).map(|&(a, b)| (a, b.min(cycles))).collect(),
            None => vec![(0, cycles)],
        };
        // the log claims every cycle of the run: every tick must have gone through it
        anyhow::ensure!(
            !log || self.measured_cycles(run, log).is_some() || eng.logged_rt == eng.now,
            "VAN.BURN.2: the turn-off log saw {} of the run's {} rt",
            eng.logged_rt,
            eng.now
        );
        let run_s = eng.born.elapsed().as_secs_f64();
        let measured: u64 = wins.iter().map(|w| w.1 - w.0).sum();
        let desc = wins
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let hot = if self.kept { self.hot_at == Some(w.0) } else { i == 1 };
                format!("{}-{}{}", w.0, w.1.saturating_sub(1), if hot { " (hot)" } else { "" })
            })
            .collect::<Vec<_>>()
            .join(", ");
        let tag = format!(
            "{} {}, cycles {} of {} at {} rt, {}",
            mode.as_str(),
            if mode == BurnMode::Window { "mode" } else { "run" },
            desc,
            cycles,
            p,
            if log {
                format!("redpiler turn-off log over {} rt, run {:.0}s", eng.logged_rt, run_s)
            } else {
                format!(
                    "interpreted engine {} rt in {:.0}s, {} redpiler compiles in {:.0}s",
                    eng.interp_rt, eng.interp_secs, eng.compiles, eng.compile_secs
                )
            }
        );
        let mon = &eng.mc.burn;
        println!("{}", mon.line(&tag));
        if run.burn_via == Some(BurnVia::Log) {
            // first of the engine-check pair: the interpreted run that follows gives the verdict
            anyhow::ensure!(log, "diag.burn_compare: redpiler cannot log this world's torch turn-offs, nothing to compare");
            *self.first.borrow_mut() = Some(BurnSeen { mon: mon.clone(), wins, run_s });
            return Ok(());
        }
        burn_hot_report(mon, cx)?;
        if mode == BurnMode::Window && measured < cycles {
            println!("VAN.BURN.2: {} of {} cycles measured (signoff.burnout: full measures all)", measured, cycles);
        }
        if let Some(first) = self.first.borrow_mut().take() {
            let same = first.mon.same_as(mon) && first.wins == wins;
            println!(
                "VAN.BURN.2 engine check: redpiler's turn-off log {} the interpreted engine over cycles {}: {} / {} turn-offs, max {} / {} per torch in 30 rt, {} / {} burnouts, {} / {} torches at {} or more, digest {:016x} / {:016x}; scheduled ticks of the whole run {} / {}, peak {} / {}; the run took {:.1}s with the log, {:.1}s interpreted",
                if same { "EQUALS" } else { "DIFFERS FROM" },
                desc,
                first.mon.offs,
                mon.offs,
                first.mon.max_in_window,
                mon.max_in_window,
                first.mon.burnouts,
                mon.burnouts,
                first.mon.hot.len(),
                mon.hot.len(),
                sim::burnout::HOT_OFFS.min(mon.limit()),
                first.mon.sig,
                mon.sig,
                first.mon.sched.total,
                mon.sched.total,
                first.mon.sched.peak,
                mon.sched.peak,
                first.run_s,
                run_s
            );
            crate::run::metric(
                "burn_compare",
                serde_json::json!({
                    "equal": same,
                    "torch_offs": [first.mon.offs, mon.offs],
                    "max_offs_30rt": [first.mon.max_in_window, mon.max_in_window],
                    "burnouts": [first.mon.burnouts, mon.burnouts],
                    "hot_torches": [first.mon.hot.len(), mon.hot.len()],
                    "offs_sig": [format!("{:016x}", first.mon.sig), format!("{:016x}", mon.sig)],
                    "sched_ticks": [first.mon.sched.total, mon.sched.total],
                    "sched_ticks_peak": [first.mon.sched.peak, mon.sched.peak],
                    "log_run_s": (first.run_s * 10.0).round() / 10.0,
                    "interp_run_s": (run_s * 10.0).round() / 10.0,
                }),
            );
            if !same {
                burn_diff(&first.mon, mon, cx);
            }
            anyhow::ensure!(same, "SIGN-OFF FAIL: VAN.BURN.2 engine check: redpiler's turn-off log and the interpreted engine disagree");
            // VAN.TICK.1 is counted by each engine on its own ticks. A lit lamp that lost its power
            // asks for a tick at every block update on the interpreted engine and at every input
            // change on redpiler, so the counts can differ by the pad lamps; nothing else may
            let (a, b) = (first.mon.sched, mon.sched);
            if a != b {
                println!("VAN.TICK.1 engine check: scheduled ticks differ, {:?} with the log, {:?} interpreted", a, b);
            }
            anyhow::ensure!(
                a == b || !eng.mc.lamps.is_empty(),
                "SIGN-OFF FAIL: VAN.TICK.1 engine check: the engines ran different numbers of scheduled ticks, and the world has no pad lamps"
            );
        }
        crate::run::metric("burnouts", mon.burnouts);
        crate::run::metric(
            "burnout_window",
            serde_json::json!({
                "mode": mode.as_str(),
                "windows": wins.iter().map(|w| [w.0, w.1]).collect::<Vec<_>>(),
                "hot_score": self.hot.map(|h| [h.0, h.1]),
                "cycles_measured": measured,
                "cycles": cycles,
                "period": p,
                "torch_offs": mon.offs,
                "max_offs_30rt": mon.max_in_window,
                "engine": if log { "redpiler" } else { "interp" },
                "offs_sig": format!("{:016x}", mon.sig),
                "logged_rt": eng.logged_rt,
                "run_s": (run_s * 10.0).round() / 10.0,
                "interp_rt": eng.interp_rt,
                "interp_s": (eng.interp_secs * 10.0).round() / 10.0,
                "compiles": eng.compiles,
                "compile_s": (eng.compile_secs * 10.0).round() / 10.0,
            }),
        );
        if mon.burnouts > 0 {
            // the torches at the limit, for the repair (`signoff_rounds`); the error reads as before
            let mut torches: Vec<(celllib::Pos3, usize)> = mon
                .hot
                .iter()
                .filter(|(_, h)| h.0 >= mon.limit())
                .map(|(w, h)| (world_to_route(*w, cx.origin), h.0))
                .collect();
            torches.sort_by_key(|(p, n)| (std::cmp::Reverse(*n), p.x, p.y, p.z));
            return Err(sim::burn_repair::BurnRetry { torches, burnouts: mon.burnouts, windows: wins }.into());
        }
        Ok(())
    }
}

/// `diag.burn_compare` found a difference: where the two turn-off lists part,
/// and the torches whose counts differ.
fn burn_diff(log: &sim::burnout::TorchMonitor, interp: &sim::burnout::TorchMonitor, cx: &Cx) {
    let (Some(a), Some(b)) = (&log.trace, &interp.trace) else {
        return;
    };
    let i = a.iter().zip(b.iter()).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
    println!("VAN.BURN.2 engine check: the turn-off lists (log {}, interpreted {}) part at entry {}:", a.len(), b.len(), i);
    let show = |name: &str, v: &[((i32, i32, i32), u64)]| {
        for (k, (p, t)) in v.iter().enumerate().skip(i.saturating_sub(3)).take(12) {
            let r = world_to_route(*p, cx.origin);
            println!("  {} [{}] rt {} torch at route ({}, {}, {})", name, k, t, r.x, r.y, r.z);
        }
    };
    show("log        ", a);
    show("interpreted", b);
    let mut n: std::collections::HashMap<(i32, i32, i32), (u64, u64)> = Default::default();
    for (p, _) in a {
        n.entry(*p).or_default().0 += 1;
    }
    for (p, _) in b {
        n.entry(*p).or_default().1 += 1;
    }
    let mut d: Vec<_> = n.into_iter().filter(|(_, c)| c.0 != c.1).collect();
    d.sort();
    println!("VAN.BURN.2 engine check: {} torches with different turn-off counts (the first 20):", d.len());
    for (p, c) in d.iter().take(20) {
        let r = world_to_route(*p, cx.origin);
        println!("  torch at route ({}, {}, {}): log {}, interpreted {}", r.x, r.y, r.z, c.0, c.1);
    }
}

/// Route coordinates of a block of the sign-off world.
fn world_to_route(p: (i32, i32, i32), origin: celllib::Pos3) -> celllib::Pos3 {
    let o = sim::mc::PASTE_ORIGIN;
    celllib::Pos3::new(p.0 - o.0 + origin.x, p.1 - o.1 + origin.y, p.2 - o.2 + origin.z)
}

fn route_to_world(p: celllib::Pos3, origin: celllib::Pos3) -> (i32, i32, i32) {
    let o = sim::mc::PASTE_ORIGIN;
    (p.x - origin.x + o.0, p.y - origin.y + o.1, p.z - origin.z + o.2)
}

/// The cell (netlist index) with a block at route position `p`, and that block.
fn cell_block_at<'a>(cx: &'a Cx, p: celllib::Pos3) -> Option<(usize, &'a celllib::BlockPlacement)> {
    cx.nl.cells.iter().enumerate().find_map(|(i, c)| {
        let def = cx.lib.get(&c.cell_type)?;
        let o = *cx.pl.cell_positions.get(&c.id)?;
        let r = celllib::Pos3::new(p.x - o.x, p.y - o.y, p.z - o.z);
        if r.x < 0 || r.z < 0 || r.x >= def.width || r.z >= def.depth {
            return None;
        }
        def.blocks.iter().find(|b| b.pos == r).map(|b| (i, b))
    })
}

fn short_block(b: &str) -> &str {
    let b = b.strip_prefix("minecraft:").unwrap_or(b);
    b.split('[').next().unwrap_or(b)
}

/// `diag.burn_probe`: the redstone components (world position, label) of the
/// cells holding the given route positions; a position outside every cell is
/// traced alone.
fn burn_probe(cx: &Cx) -> Result<Vec<((i32, i32, i32), String)>> {
    let Some(spec) = crate::config::get().diag.burn_probe.clone() else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for part in spec.split(';') {
        let v: Vec<i32> = part
            .split(',')
            .map(|x| x.trim().parse())
            .collect::<Result<_, _>>()
            .with_context(|| format!("diag.burn_probe '{}'", part))?;
        anyhow::ensure!(v.len() == 3, "diag.burn_probe '{}': expected x,y,z", part);
        let p = celllib::Pos3::new(v[0], v[1], v[2]);
        match cell_block_at(cx, p) {
            Some((i, _)) => {
                let c = &cx.nl.cells[i];
                let def = cx.lib.get(&c.cell_type).unwrap();
                let o = cx.pl.cell_positions[&c.id];
                for b in &def.blocks {
                    let n = short_block(&b.block);
                    if !(n.contains("wire") || n.contains("torch") || n.contains("repeater") || n.contains("comparator")) {
                        continue;
                    }
                    let pin = def.ports.iter().find(|q| q.position == b.pos).map_or(String::new(), |q| format!(" pin {}", q.name));
                    out.push((
                        route_to_world(celllib::Pos3::new(o.x + b.pos.x, o.y + b.pos.y, o.z + b.pos.z), cx.origin),
                        format!("c{} {} ({},{},{}){}", c.id, n.replace("redstone_", ""), b.pos.x, b.pos.y, b.pos.z, pin),
                    ));
                }
            }
            None => out.push((route_to_world(p, cx.origin), format!("({},{},{})", p.x, p.y, p.z))),
        }
    }
    Ok(out)
}

/// VAN.BURN.2 detail: the torches with the most turn-offs in a window (which
/// cell, which torch, when), and the `diag.burn_probe` trace around them.
fn burn_hot_report(mon: &sim::burnout::TorchMonitor, cx: &Cx) -> Result<()> {
    let Some(line) = mon.hot_line() else { return Ok(()) };
    println!("{}", line);
    let mut hot: Vec<_> = mon.hot.iter().collect();
    hot.sort_by_key(|(p, (n, t))| (std::cmp::Reverse(*n), t[0], **p));
    for (w, (n, times)) in hot.iter().take(12) {
        let p = world_to_route(**w, cx.origin);
        let what = match cell_block_at(cx, p) {
            Some((i, b)) => {
                let c = &cx.nl.cells[i];
                let nets: Vec<String> = cx
                    .lib
                    .get(&c.cell_type)
                    .map(|d| d.ports.as_slice())
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|q| Some(format!("{}={}", q.name, c.connections.get(&q.name)?.first()?)))
                    .collect();
                format!(
                    "cell {} {} torch ({},{},{}) at {:?}, nets {}",
                    c.id,
                    c.cell_type,
                    b.pos.x,
                    b.pos.y,
                    b.pos.z,
                    cx.pl.cell_positions[&c.id],
                    nets.join(" ")
                )
            }
            None => "not in a cell".to_string(),
        };
        println!("  {} turn-offs at rt {:?}: route ({},{},{}) {}", n, times, p.x, p.y, p.z, what);
    }
    // the probe trace: every change from 40 rt before to 4 rt after a hot window of a probed torch
    if mon.probe.is_empty() {
        return Ok(());
    }
    let labels = burn_probe(cx)?;
    let probed: std::collections::HashSet<(i32, i32, i32)> = mon.probe.iter().map(|x| x.0).collect();
    let mut spans: Vec<(u64, u64)> = hot
        .iter()
        .filter(|(w, _)| probed.contains(w))
        .map(|(_, (_, t))| (t[0].saturating_sub(40), t[t.len() - 1] + 4))
        .collect();
    spans.sort();
    spans.truncate(6);
    println!(
        "diag.burn_probe: {} blocks, {} level changes; trace of {} hot windows",
        mon.probe.len(),
        mon.probe_log.len(),
        spans.len()
    );
    for (i, (_, l)) in labels.iter().enumerate() {
        println!("  [{}] {}", i, l);
    }
    for (a, b) in spans {
        println!("  window rt {}..{}", a, b);
        let mut cur: Option<u64> = None;
        let mut line = String::new();
        for &(t, i, lv) in mon.probe_log.iter().filter(|e| e.0 >= a && e.0 <= b) {
            if cur != Some(t) {
                if !line.is_empty() {
                    println!("{}", line);
                }
                line = format!("    rt {}:", t);
                cur = Some(t);
            }
            line += &format!(" [{}]={}", i, lv);
        }
        if !line.is_empty() {
            println!("{}", line);
        }
    }
    Ok(())
}

pub(crate) fn hold_verdict(nl: &netlist::Netlist, h: &sim::hold::HoldReport) -> Result<()> {
    crate::run::metric("hold_violations", h.violating.len());
    if h.violating.is_empty() {
        return Ok(());
    }
    let ids: std::collections::HashSet<u32> = h.violating.iter().map(|v| v.from).collect();
    let dffe = nl
        .cells
        .iter()
        .filter(|c| ids.contains(&c.id) && c.cell_type.contains("DFFE"))
        .count();
    // a pin behind a slowed repeater needs that repeater's delay as slack (`HoldPair::rest`)
    let rest = h.violating.iter().filter(|v| v.slack >= 0).count();
    anyhow::bail!(
        "SIGN-OFF FAIL: HOLD: {} flop pairs violate at {} flops (worst slack {} rt){}; {} of the launching flops are enable flops",
        h.violating.len(),
        h.violating_endpoints,
        h.violating.iter().map(|v| v.slack).min().unwrap_or(0),
        if rest > 0 {
            format!("; {} of them have slack >= 0 but less than the delay of a slowed repeater upstream (docs/hold_pad.md section 2.2)", rest)
        } else {
            String::new()
        },
        dffe
    )
}

/// Print a Wishbone run's verdict; optionally save its trace.
pub fn wb_verdict(r: &sim::wishbone_harness::WbReport, trace_out: Option<&Path>) -> Result<()> {
    println!(
        "wishbone: {} cycles, {} results, {}",
        r.cycles,
        r.results,
        r.fail.as_deref().unwrap_or("PASS")
    );
    if let Some(p) = trace_out {
        std::fs::write(p, r.log.join("\n") + "\n")?;
    }
    Ok(())
}

// ------------------------------------------------------- sign-off contract

/// What one MCHPRS run compares against the gate model.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Check {
    /// output ports (bus, vectors) only
    Ports,
    /// at speed: every sequential output and macro storage bit in its own
    /// stable window, output ports at the sample (`sim::lockstep::StatePlan`)
    State,
    /// structural: every cell pin and port at one instant before each edge
    Full,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Run {
    pub period: u32,
    pub check: Check,
    /// fraction of the raw STA period (period sweeps)
    pub frac: Option<f64>,
    /// the torch-burnout run (VAN.BURN.2): the first sign-off run, at the
    /// published period
    pub burn: bool,
    /// `diag.burn_compare`: count this burnout run's turn-offs this way, over
    /// the plan's windows (None: as `BurnPlan` decides)
    pub burn_via: Option<BurnVia>,
}

/// The periods of one sign-off (docs/signoff.md).
pub(crate) struct ClockPlan {
    pub raw: u32,
    /// the published (at-speed) period
    pub period: u32,
    pub runs: Vec<Run>,
    pub sweeps: Vec<Run>,
    launch: u32,
    high_rt: Option<u32>,
    /// I/O frame lag behind the clock lever (`StaReport::port_lead`)
    pub port_lead: u32,
}

/// Input apply delay (rt after the lever's rise): the hold plan's, and with
/// `signoff.port_clock: tree` never before the I/O frame's own edge (+2, as
/// the lever-referenced rule's minimum).
pub(crate) fn io_apply(st: &clocked::StaReport, apply: u32) -> u32 {
    if st.port_lead > 0 {
        apply.max(st.port_lead as u32 + 2)
    } else {
        apply
    }
}

impl ClockPlan {
    /// The contract's runs in metrics.json (`period` is the published one).
    pub fn metrics(&self) {
        let runs: Vec<_> = self
            .runs
            .iter()
            .map(|r| serde_json::json!({"period": r.period, "check": format!("{:?}", r.check)}))
            .collect();
        crate::run::metric("signoff_runs", runs);
    }
    pub fn launch_rt(&self) -> u32 {
        self.launch
    }
    pub fn high(&self, period: u32) -> u32 {
        self.high_rt
            .or((self.launch > 0).then_some(self.launch))
            .unwrap_or((period / 2).max(1))
            .min(period.saturating_sub(1).max(1))
    }
}

/// Sign-off periods from the STA report. `two-speed` (default): the design's
/// state is checked at raw STA x margin, every pin at the slower period where
/// every pin has settled before the edge (`observe_period`). `lockstep`: one
/// every-pin run at max(raw x margin, observe_period), the rule before
/// 2026-12-03. Without `lockstep_gate` (no gate model in the loop) the run
/// checks ports only.
pub(crate) fn clock_plan(
    st: &clocked::StaReport,
    apply: u32,
    clk: &ClockArgs,
    lockstep_gate: bool,
) -> Result<ClockPlan> {
    let raw = st.suggested_cpu_period(apply);
    let obs = st.observe_period(apply);
    let classic = ((raw as f64 * 1.25).ceil() as u32).max(obs);
    let two = match clk.signoff.as_str() {
        "two-speed" => true,
        "lockstep" => false,
        o => anyhow::bail!("unknown --signoff '{}' (two-speed|lockstep)", o),
    };
    let period = match (clk.period_rt, clk.sta) {
        (Some(p), _) => p,
        (None, true) => {
            let p = (raw as f64 * clk.sta_margin).ceil() as u32;
            if two { p } else { p.max(obs) }
        }
        (None, false) => anyhow::bail!("give --period-rt N or --sta"),
    };
    st.check_macro_floor(period, clk.sta_margin)?;
    let structural = period.max(obs);
    let run = |period, check| Run { period, check, frac: None, burn: false, burn_via: None };
    let mut runs = if !lockstep_gate {
        vec![run(period, Check::Ports)]
    } else if two && structural > period {
        vec![run(period, Check::State), run(structural, Check::Full)]
    } else {
        vec![run(period, Check::Full)]
    };
    runs[0].burn = true;
    let mut fr = clk.sweep_frac.clone();
    fr.sort_by(|a, b| b.partial_cmp(a).unwrap());
    let sweeps = fr
        .iter()
        .map(|&f| Run {
            period: (raw as f64 * f).round() as u32,
            check: if lockstep_gate { Check::State } else { Check::Ports },
            frac: Some(f),
            burn: false,
            burn_via: None,
        })
        .collect();
    println!(
        "CLOCK: raw STA {} rt (reg2reg {} + launch {}, in2reg {} + apply {}, clk2out {}, in2out {}{}) x margin {} -> sign-off period {} rt ({}); every pin settled from {} rt (register paths {}, input paths {}){}; rule before 2026-12-03: max(raw x 1.25, settled) = {} rt",
        raw, st.reg2reg, st.launch, st.in2reg, apply, st.clk2out, st.in2out, st.macro_floor_note(raw), clk.sta_margin, period,
        if two { "state, macro contents and ports at speed" } else { "every pin" },
        obs, st.settle_l() + 2, apply as i32 + st.in_settle + 2,
        if lockstep_gate && two && structural > period { format!(", checked at {} rt", structural) } else { String::new() },
        classic
    );
    if st.port_lead > 0 {
        println!(
            "PORT clock: tree (source-synchronous I/O): inputs apply {} rt and outputs are sampled at {} rt after each lever rise (the I/O frame lags the lever by the earliest clock arrival, {} rt = the port latency)",
            apply,
            period as i32 + st.port_lead - 1,
            st.port_lead
        );
        crate::run::metric("port_lead", st.port_lead);
    }
    Ok(ClockPlan { raw, period, runs, sweeps, launch: st.launch, high_rt: clk.high_rt, port_lead: st.port_lead.max(0) as u32 })
}

/// Fresh worlds for successive runs (the first is the one already loaded),
/// with the fault injections of `--break-net/--break-cell` applied.
pub(crate) struct Worlds {
    first: Option<sim::mc::McSim>,
    schem: PathBuf,
    breaks: Vec<celllib::Pos3>,
    origin: celllib::Pos3,
    lamp: Option<String>,
}

/// `--break-lamp`: turn the lamp under port bit `name` into a plain solid. The
/// world was loaded and checked with the lamp in place; from here on the block
/// conducts as before and never lights.
pub(crate) fn break_lamp(mc: &mut sim::mc::McSim, name: Option<&str>) -> Result<()> {
    use mchprs_world::World;
    let Some(name) = name else { return Ok(()) };
    let Some(&pos) = mc.lamps.at.get(name) else {
        anyhow::bail!(
            "--break-lamp {}: no lamp under that port bit (lamps: {})",
            name,
            mc.lamps.at.keys().map(|k| k.as_str()).collect::<Vec<_>>().join(" ")
        );
    };
    println!("FAULT INJECTED: the lamp of {} at {:?} is now {:?}", name, pos, mchprs_blocks::blocks::Block::Sandstone {});
    mc.world.set_block(pos, mchprs_blocks::blocks::Block::Sandstone {});
    Ok(())
}

impl Worlds {
    pub fn new(mc: sim::mc::McSim, schem: &Path, breaks: Vec<celllib::Pos3>, origin: celllib::Pos3) -> Self {
        Self { first: Some(mc), schem: schem.to_path_buf(), breaks, origin, lamp: None }
    }
    /// `--break-lamp` for every world handed out.
    pub fn break_lamp(mut self, name: &Option<String>) -> Self {
        self.lamp = name.clone();
        self
    }
    pub fn next(&mut self) -> Result<sim::mc::McSim> {
        use mchprs_world::World;
        let mut mc = match self.first.take() {
            Some(m) => m,
            None => sim::mc::McSim::load(&self.schem)?,
        };
        for p in &self.breaks {
            let o = sim::mc::PASTE_ORIGIN;
            let at = mchprs_blocks::BlockPos::new(
                p.x - self.origin.x + o.0,
                p.y - self.origin.y + o.1,
                p.z - self.origin.z + o.2,
            );
            println!("FAULT INJECTED: removed {:?} at {:?}", mc.world.get_block(at), p);
            mc.world.set_block(at, mchprs_blocks::blocks::Block::Air);
            // as breaking a block in the game: its neighbours re-evaluate. Without it the world
            // starts in a state no run reaches (a torch lit on a block that lost its power), which
            // the interpreted engine corrects at some later block update nearby and redpiler only
            // when an input changes: the two then differ, turn-offs included
            mchprs_redstone::update_surrounding_blocks(&mut mc.world, at);
        }
        break_lamp(&mut mc, self.lamp.as_deref())?;
        Ok(mc)
    }
}

/// Metrics the sign-off runs record; a sweep run leaves them as they were.
const SIGNOFF_METRICS: &[&str] =
    &["lockstep_wrong", "state_wrong", "vectors", "burnouts", "lamps", "lamp_errors", "lamp_samples", "lamps_toggled"];

/// Pad lamps over a clocked run (`export.output_lamps` / `input_lamps`): every
/// lamp was judged against its pad at each output sample
/// (`Engine::advance_to_sample`). Prints the count, records the metrics
/// `lamps`, `lamp_errors`, `lamp_samples`, `lamps_toggled`, and returns whether
/// every judged lamp was right (true without lamps). A wrong lamp fails the run.
pub fn lamp_verdict(eng: &Engine) -> bool {
    let l = &eng.mc.lamps;
    let Some(line) = l.line("output samples") else { return true };
    println!("{}", line);
    l.metrics();
    if l.samples == 0 {
        println!("SIGN-OFF FAIL: pad lamps: the run took no output sample, so no lamp was checked");
        return false;
    }
    if l.wrong_n > 0 {
        println!("SIGN-OFF FAIL: pad lamps: {} lamp states differ from their pad", l.wrong_n);
    }
    l.wrong_n == 0
}

/// Run the sign-off runs, then the sweeps (each on a fresh world). `once`
/// returns whether a run passed. The sweeps never change the verdict; a
/// sweep stops after two failing periods in a row. `burn_pair`
/// (`BurnPlan::compares`, `diag.burn_compare`): the torch-burnout run goes
/// twice, on redpiler with its turn-off log and then on the interpreted
/// engine, which gives the verdict and must have seen the same turn-offs.
pub(crate) fn drive_runs(
    plan: &ClockPlan,
    apply: u32,
    worlds: &mut Worlds,
    burn_pair: bool,
    mut once: impl FnMut(&Run, sim::mc::McSim) -> Result<bool>,
) -> Result<bool> {
    let mut ok = true;
    for r in &plan.runs {
        let mut r = *r;
        if r.burn && burn_pair {
            println!("-- VAN.BURN.2 engine check: the next run on redpiler with the torch turn-off log, then again on the interpreted engine");
            let saved: Vec<_> = SIGNOFF_METRICS.iter().map(|k| (*k, crate::run::get_metric(k))).collect();
            once(&Run { burn_via: Some(BurnVia::Log), ..r }, worlds.next()?)?;
            for (k, v) in saved {
                crate::run::metric_restore(k, v);
            }
            r.burn_via = Some(BurnVia::Interp);
        }
        let r = &r;
        println!(
            "-- {} run: period {} rt, high {} rt, apply {} rt",
            match r.check {
                Check::State => "at-speed",
                Check::Full => "every-pin",
                Check::Ports => "port",
            },
            r.period,
            plan.high(r.period),
            apply
        );
        let pass = once(r, worlds.next()?)?;
        println!("RUN {:?} period {} rt: {}", r.check, r.period, if pass { "PASS" } else { "FAIL" });
        ok &= pass;
    }
    // the sweeps are evidence only: they must not change the sign-off metrics
    let saved: Vec<_> = SIGNOFF_METRICS.iter().map(|k| (*k, crate::run::get_metric(k))).collect();
    let mut fails = 0;
    let mut sweep = Vec::new();
    for r in &plan.sweeps {
        if r.period <= apply + 1 || r.period <= plan.high(r.period) {
            println!("SWEEP period {} rt ({:.3} x raw {}): skipped (apply {} / high must fit)", r.period, r.frac.unwrap_or(0.0), plan.raw, apply);
            continue;
        }
        println!("-- sweep run: period {} rt ({:.3} x raw)", r.period, r.frac.unwrap_or(0.0));
        let pass = once(r, worlds.next()?)?;
        println!(
            "SWEEP period {} rt ({:.3} x raw {}): {}",
            r.period,
            r.frac.unwrap_or(0.0),
            plan.raw,
            if pass { "PASS" } else { "FAIL" }
        );
        sweep.push(serde_json::json!({"period": r.period, "frac": r.frac, "pass": pass}));
        fails = if pass { 0 } else { fails + 1 };
        if fails >= 2 {
            break;
        }
    }
    for (k, v) in saved {
        crate::run::metric_restore(k, v);
    }
    if !sweep.is_empty() {
        crate::run::metric("sweep", sweep);
    }
    Ok(ok)
}

/// Borrowed design data for building the gate model and pin map per run.
pub(crate) struct Cx<'a> {
    pub nl: &'a netlist::Netlist,
    pub lib: &'a celllib::CellLibrary,
    pub pl: &'a placer::Placement,
    pub rt: &'a router::RoutingResult,
    pub origin: celllib::Pos3,
    pub hold: &'a sim::hold::HoldReport,
}

impl Cx<'_> {
    pub fn gate(&self) -> Result<sim::redstone::PostPnrSim> {
        sim::redstone::PostPnrSim::new(self.nl, self.lib, self.pl, self.rt)
    }
    pub fn pins(&self) -> sim::lockstep::PinMap {
        sim::lockstep::PinMap::build(self.nl, self.lib, self.pl, self.rt, self.origin)
    }
    /// A lockstep port for one run: at-speed state check or every pin.
    pub fn lockstep<'e>(
        &self,
        port: clocked::McCpuPort<'e>,
        check: Check,
        launch: u32,
        verbose: usize,
    ) -> Result<sim::lockstep::LockstepPort<'e>> {
        let period = port.period as u32;
        let ls = sim::lockstep::LockstepPort::new(port, self.gate()?, self.pins(), self.hold, verbose);
        Ok(if check == Check::State {
            let plan = sim::lockstep::StatePlan::build(&ls.pins, self.lib, &self.hold.clk_arr, &ls.gate, period, launch);
            ls.at_speed(plan)
        } else {
            ls
        })
    }
}

/// Print a lockstep run's verdict lines; true when clean.
pub(crate) fn lockstep_verdict(ls: &mut sim::lockstep::LockstepPort) -> Result<bool> {
    if ls.state.is_some() {
        ls.finish_state()?;
        println!(
            "at-speed ports: {} of {} cycles differ, first (from reset start) {:?}",
            ls.wrong_cycles, ls.abs_cycle, ls.first_wrong
        );
        let st = sim::lockstep::state_verdict(ls.mc.eng, &ls.pins);
        crate::run::metric_add("lockstep_wrong", ls.wrong_cycles as i64);
        return Ok(st && ls.wrong_cycles == 0);
    }
    println!(
        "lockstep: {} of {} cycles differ, first (from reset start) {:?}{}",
        ls.wrong_cycles,
        ls.abs_cycle,
        ls.first_wrong,
        if ls.pins.mems.is_empty() {
            String::new()
        } else {
            format!("; macro contents differ in {} samples", ls.mem_wrong_cycles)
        }
    );
    if ls.watch_enabled() {
        ls.finish_watch();
        println!("lockstep settle summary: {:?}", ls.settle_summary);
    }
    crate::run::metric_add("lockstep_wrong", ls.wrong_cycles as i64);
    Ok(ls.wrong_cycles == 0)
}

/// One harness run on `port` (plain or lockstep): `$body` runs with `$p`
/// bound to `&mut` the port; evaluates to (body result, lockstep clean).
macro_rules! with_port {
    ($cx:expr, $port:expr, $run:expr, $launch:expr, $verbose:expr, |$p:ident| $body:expr) => {{
        let mut port = $port;
        match $run.check {
            Check::Ports => {
                let $p = &mut port;
                ($body, true)
            }
            check => {
                let mut ls = $cx.lockstep(port, check, $launch, $verbose)?;
                let r = {
                    let $p = &mut ls;
                    $body
                };
                let ok = lockstep_verdict(&mut ls)?;
                (r, ok)
            }
        }
    }};
}

#[allow(clippy::too_many_arguments)]
fn run_wb_mc(
    a: &CpuMcArgs,
    prep: McPrep,
    hold: &sim::hold::HoldReport,
    hex: &Path,
    plan: &ClockPlan,
    apply: u32,
    rounds: &BurnRounds,
) -> Result<()> {
    use sim::wishbone_harness as wb;
    let exp = a.wb_expect.as_ref().ok_or_else(|| anyhow::anyhow!("--wb-program needs --wb-expect"))?;
    let prog = wb::Program::load(hex, exp)?;
    let McPrep { nl, celllib, placement, routing, origin, mc, schem } = prep;
    let cx = Cx { nl: &nl, lib: &celllib, pl: &placement, rt: &routing, origin, hold };
    let mut dynb = workload_model(&a.clk, &cx, plan, apply);
    let gate_trace = if a.compare_gate_level || dynb.is_some() {
        let mut g = cx.gate()?;
        let (r, t) = wb::run(&mut cpu_harness::ProfiledGate { sim: &mut g, dynb: dynb.as_mut() }, &prog, a.reset_cycles, a.cycles)?;
        if a.compare_gate_level {
            print!("gate-level (routed) ");
            wb_verdict(&r, None)?;
        }
        a.compare_gate_level.then_some(t)
    } else {
        None
    };
    let bp = BurnPlan::new(&a.clk, dynb.as_ref())?.after(rounds);
    drop(dynb);
    let backend = parse_backend(&a.clk.backend)?;
    let mut worlds =
        Worlds::new(mc, &schem, break_positions(a, &nl, &celllib, &placement, &routing)?, origin).break_lamp(&a.clk.break_lamp);
    let ok = drive_runs(plan, apply, &mut worlds, bp.compares(), |run, mc| {
        let mut eng = bp.engine(run, mc, &cx)?;
        let cfg = ClockCfg { period: run.period, high: plan.high(run.period), in_lead: run.period.saturating_sub(apply) };
        let t0 = std::time::Instant::now();
        let mut port = clocked::McCpuPort::new(&mut eng, cfg, apply, 1, plan.port_lead)?;
        port.const_outputs = clocked::const_output_bits(&nl);
        let ((report, trace), ls_ok) = with_port!(cx, port, run, plan.launch, a.lockstep.unwrap_or(0), |p| wb::run(
            p,
            &prog,
            a.reset_cycles,
            a.cycles
        )?);
        let secs = t0.elapsed().as_secs_f64();
        println!("ran {} rt ({:?}) in {:.2}s = {:.0} rt/s", eng.now, backend, secs, eng.now as f64 / secs.max(1e-9));
        print!("MCHPRS ");
        wb_verdict(&report, if run.frac.is_none() { a.trace_out.as_deref() } else { None })?;
        let mut same = true;
        if let Some(gt) = &gate_trace {
            match (0..gt.len().min(trace.len())).find(|&i| gt[i] != trace[i]) {
                Some(i) => {
                    same = false;
                    println!("gate-level compare: FIRST DIVERGENCE at cycle {}", i);
                    println!("  gate:   {:x?}", gt[i]);
                    println!("  mchprs: {:x?}", trace[i]);
                }
                None if gt.len() != trace.len() => {
                    same = false;
                    println!("gate-level compare: trace lengths differ ({} vs {})", gt.len(), trace.len());
                }
                None => println!("gate-level compare: all {} cycles match", gt.len()),
            }
        }
        bp.verdict(run, &eng, &cx)?;
        Ok(lamp_verdict(&eng) && report.pass() && same && ls_ok)
    })?;
    if ok {
        hold_verdict(&nl, hold)?;
        println!("CHECK PASS: wishbone program verified");
        crate::run::metric("check", "PASS");
        Ok(())
    } else {
        println!("CHECK FAIL");
        crate::run::exit(1);
    }
}

pub(crate) fn parse_backend(s: &str) -> Result<Backend> {
    match s {
        "redpiler" => Ok(Backend::Redpiler),
        "interp" => Ok(Backend::Interp),
        o => anyhow::bail!("unknown backend '{}' (redpiler|interp)", o),
    }
}

pub fn run_sim_mc_clocked(a: &ClockedArgs, cli: &Cli) -> Result<()> {
    let prep = prepare_mc(&a.netlist, cli)?;
    let tb = sim::parse_test_vectors(&a.testbench)?;
    let mut st = clocked::sta(
        &prep.nl,
        &prep.celllib,
        &prep.placement,
        &prep.routing,
        tb.clock.as_deref(),
    );
    println!(
        "STA: reg2reg={} in2reg={} clk2out={} in2out={} clk_arrival={}..{} ({} flops) -> raw period {} rt",
        st.reg2reg,
        st.in2reg,
        st.clk2out,
        st.in2out,
        st.clk_arr_min,
        st.clk_arr_max,
        st.flops,
        st.suggested_period()
    );
    let plan = prep_hold(&prep, &a.clk);
    st.launch = plan.high.unwrap_or(0);
    if let Some(l) = st.pulse_line() {
        println!("{}", l);
    }
    let hold = plan.report;
    let period = match (a.clk.period_rt, a.clk.sta) {
        (Some(p), _) => p,
        (None, true) => {
            let p = (st.suggested_period() as f64 * a.clk.sta_margin).ceil() as u32;
            // --compare-gate-level reads every probed net at the output sample
            // (just before the next inputs change), so every net must have
            // settled by then, as for the every-pin run of the two-speed
            // sign-off (docs/signoff.md)
            let lead = a.clk.in_lead_rt.unwrap_or(st.suggested_in_lead()) as i32;
            let settled = (st.settle_l() + lead + 2).max(st.in_settle + 2).max(0) as u32;
            if a.compare_gate_level && settled > p {
                println!("STA: period {} raised to {} so that every net has settled at the sample", p, settled);
            }
            if a.compare_gate_level { p.max(settled) } else { p }
        }
        (None, false) => anyhow::bail!("give --period-rt N or --sta"),
    };
    st.check_macro_floor(period, a.clk.sta_margin)?;
    if st.macro_floor > 0 {
        println!("CLOCK: raw STA {} rt (paths{})", st.suggested_period(), st.macro_floor_note(st.suggested_period()));
    }
    let in_lead = a.clk.in_lead_rt.unwrap_or(st.suggested_in_lead());
    let high = a
        .clk
        .high_rt
        .or((st.launch > 0).then_some(st.launch))
        .unwrap_or((period / 2).max(1));
    let cfg = ClockCfg {
        period,
        high,
        in_lead,
    };
    println!(
        "clock: period={} rt high={} rt in_lead={} rt",
        period, high, in_lead
    );
    crate::run::clock_metrics(st.reg2reg, st.suggested_period(), period, high);
    burn_check(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, period, high, period.saturating_sub(in_lead))?;

    let backend = parse_backend(&a.clk.backend)?;
    if let Some(secs) = a.bench_secs {
        bench_engines(&prep, &tb, cfg, secs)?;
    }
    for &sp in &a.sweep_rt {
        let scfg = ClockCfg {
            period: sp,
            high: if st.launch > 0 { st.launch.min(sp - 1) } else { (sp / 2).max(1) },
            in_lead: a.clk.in_lead_rt.unwrap_or(st.suggested_in_lead()).min(sp.saturating_sub(1)),
        };
        let mut sgate = GateRef {
            sim: sim::redstone::PostPnrSim::new(&prep.nl, &prep.celllib, &prep.placement, &prep.routing)?,
            probes: clocked::build_probes(&prep.nl, &prep.routing, prep.origin, tb.clock.as_deref()),
            port_paths: clocked::build_port_paths(&prep.placement, &prep.routing, prep.origin),
        };
        let mut e = Engine::new(sim::mc::McSim::load(&prep.schem)?, backend)?;
        let r = clocked::run_clocked_vectors(&mut e, &tb, scfg, Some(&mut sgate), 0, false)?;
        println!(
            "sweep period={:4} rt high={} lead={}: {}/{} vectors pass, gate-level divergent cycles={}{}",
            sp, scfg.high, scfg.in_lead, r.passed, r.total, r.div_cycles,
            r.first_div.as_ref().map(|d| format!(" (first at #{}: {} flops differ)", d.cycle, d.flop_diffs.len())).unwrap_or_default()
        );
    }
    let mut gate = if a.compare_gate_level {
        Some(GateRef {
            sim: sim::redstone::PostPnrSim::new(
                &prep.nl,
                &prep.celllib,
                &prep.placement,
                &prep.routing,
            )?,
            probes: clocked::build_probes(&prep.nl, &prep.routing, prep.origin, tb.clock.as_deref()),
            port_paths: clocked::build_port_paths(&prep.placement, &prep.routing, prep.origin),
        })
    } else {
        None
    };
    let mut mc = prep.mc;
    break_lamp(&mut mc, a.clk.break_lamp.as_deref())?;
    let mut eng = Engine::new(mc, backend)?;
    let rep = clocked::run_clocked_vectors(&mut eng, &tb, cfg, gate.as_mut(), 24, a.verbose)?;
    println!(
        "{}/{} passed (clocked, {:?}, {} rt in {:.2}s = {:.0} rt/s)",
        rep.passed,
        rep.total,
        backend,
        rep.ticks,
        rep.secs,
        rep.ticks as f64 / rep.secs.max(1e-9)
    );
    if a.compare_gate_level {
        match &rep.first_div {
            Some(d) => {
                println!("gate-level compare: {} divergent cycles", rep.div_cycles);
                clocked::print_divergence(d, 24);
            }
            None => println!(
                "gate-level compare: all {} cycles match (outputs + {} nets)",
                rep.total,
                gate.as_ref().map(|g| g.probes.len()).unwrap_or(0)
            ),
        }
    }
    let lamps_ok = lamp_verdict(&eng);
    if rep.passed < rep.total || rep.first_div.is_some() || !lamps_ok {
        crate::run::exit(1);
    }
    hold_verdict(&prep.nl, &hold)
}

pub fn run_sim_cpu_mc(a: &CpuMcArgs, cli: &Cli) -> Result<()> {
    let prep = prepare_mc(&a.netlist, cli)?;
    signoff_rounds(prep, cli, |prep, rounds| cpu_mc_signoff(a, prep, rounds))
}

/// One sign-off of sim-cpu-mc's prepared design.
fn cpu_mc_signoff(a: &CpuMcArgs, prep: McPrep, rounds: &BurnRounds) -> Result<()> {
    let mut st = clocked::sta(
        &prep.nl,
        &prep.celllib,
        &prep.placement,
        &prep.routing,
        Some("clk"),
    );
    let plan = prep_hold(&prep, &a.clk);
    st.launch = plan.high.unwrap_or(0);
    if let Some(l) = st.pulse_line() {
        println!("{}", l);
    }
    let hold = plan.report;
    let apply = io_apply(&st, a.apply_delay_rt.unwrap_or(plan.apply));
    println!(
        "STA: reg2reg={} in2reg={} clk2out={} clk_arrival={}..{} ({} flops) -> raw cpu period {} rt (apply-delay {})",
        st.reg2reg,
        st.in2reg,
        st.clk2out,
        st.clk_arr_min,
        st.clk_arr_max,
        st.flops,
        st.suggested_cpu_period(apply),
        apply
    );
    let cp = clock_plan(&st, apply, &a.clk, a.lockstep.is_some())?;
    println!(
        "clock: period={} rt high={} rt apply_delay={} rt",
        cp.period,
        cp.high(cp.period),
        apply
    );
    crate::run::clock_metrics(st.reg2reg, st.suggested_cpu_period(apply), cp.period, cp.high(cp.period));
    cp.metrics();
    burn_check(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, cp.period, cp.high(cp.period), apply)?;
    if let Some(hex) = &a.wb_program {
        return run_wb_mc(a, prep, &hold, hex, &cp, apply, rounds);
    }
    let progs = a.prog.load()?;
    if !progs.is_empty() {
        return run_cpu_programs(a, prep, &cp, apply, &hold, &progs, rounds);
    }
    let McPrep { nl, celllib, placement, routing, origin, mc, schem } = prep;
    let cx = Cx { nl: &nl, lib: &celllib, pl: &placement, rt: &routing, origin, hold: &hold };
    let mut dynb = workload_model(&a.clk, &cx, &cp, apply);
    let gate_trace = if a.compare_gate_level || dynb.is_some() {
        let mut g = cx.gate()?;
        let mut port = cpu_harness::ProfiledGate { sim: &mut g, dynb: dynb.as_mut() };
        let t = cpu_harness::run_port(&mut port, a.reset_cycles, a.cycles)?.1;
        a.compare_gate_level.then_some(t)
    } else {
        None
    };
    let bp = BurnPlan::new(&a.clk, dynb.as_ref())?.after(rounds);
    drop(dynb);
    let backend = parse_backend(&a.clk.backend)?;
    let mut worlds =
        Worlds::new(mc, &schem, break_positions(a, &nl, &celllib, &placement, &routing)?, origin).break_lamp(&a.clk.break_lamp);
    let ok = drive_runs(&cp, apply, &mut worlds, bp.compares(), |run, mc| {
        let mut eng = bp.engine(run, mc, &cx)?;
        let cfg = ClockCfg { period: run.period, high: cp.high(run.period), in_lead: run.period.saturating_sub(apply) };
        let t0 = std::time::Instant::now();
        let mut port = clocked::McCpuPort::new(&mut eng, cfg, apply, 1, cp.port_lead)?;
        port.const_outputs = clocked::const_output_bits(&nl);
        let ((report, trace), ls_ok) = with_port!(cx, port, run, cp.launch, a.lockstep.unwrap_or(0), |p| {
            cpu_harness::run_port(p, a.reset_cycles, a.cycles)?
        });
        let secs = t0.elapsed().as_secs_f64();
        println!(
            "ran {} cycles ({} rt, {:?}) in {:.2}s = {:.0} rt/s; {} writes to 0x3fc, trap={}",
            report.cycles_run,
            eng.now,
            backend,
            secs,
            eng.now as f64 / secs.max(1e-9),
            report.writes_to_3fc.len(),
            report.trap
        );
        let mut same = true;
        if let Some(gt) = &gate_trace {
            let n = gt.len().min(trace.len());
            match (0..n).find(|&i| gt[i] != trace[i]) {
                Some(i) => {
                    same = false;
                    println!("gate-level compare: FIRST DIVERGENCE at cycle {}", i);
                    println!("  gate:    ready={} {:?}", gt[i].0, gt[i].1);
                    println!("  mchprs:  ready={} {:?}", trace[i].0, trace[i].1);
                }
                None if gt.len() != trace.len() => {
                    same = false;
                    println!("gate-level compare: trace lengths differ ({} vs {})", gt.len(), trace.len());
                }
                None => println!("gate-level compare: all {} cycles match", n),
            }
        }
        bp.verdict(run, &eng, &cx)?;
        Ok(lamp_verdict(&eng) && report.pass() && same && ls_ok)
    })?;
    if ok {
        hold_verdict(&nl, &hold)?;
        println!("CHECK PASS: incrementing write sequence verified");
        crate::run::metric("check", "PASS");
        Ok(())
    } else {
        println!("CHECK FAIL");
        crate::run::exit(1);
    }
}

/// Deliberate physical defects (--break-net / --break-cell).
fn break_positions(
    a: &CpuMcArgs,
    nl: &netlist::Netlist,
    lib: &celllib::CellLibrary,
    pl: &placer::Placement,
    routing: &router::RoutingResult,
) -> Result<Vec<celllib::Pos3>> {
    let mut hit = Vec::new();
    if let Some(n) = a.break_net {
        let w = routing
            .wires
            .iter()
            .filter(|w| w.net_id == n)
            .max_by_key(|w| w.path.len())
            .ok_or_else(|| anyhow::anyhow!("net {} has no wire", n))?;
        hit.push(w.path[w.path.len() / 2]);
    }
    if let Some(id) = a.break_cell {
        let c = nl.cells.iter().find(|c| c.id == id);
        let c = c.ok_or_else(|| anyhow::anyhow!("no cell {}", id))?;
        let p0 = pl.cell_positions[&id];
        let d = lib.get(&c.cell_type).unwrap();
        let t = d.blocks.iter().find(|b| b.block.contains("torch"));
        let t = t.ok_or_else(|| anyhow::anyhow!("cell {} ({}) has no torch", id, c.cell_type))?;
        println!("FAULT INJECTED: cell {} {} {}", id, c.cell_type, c.name);
        hit.push(p0 + t.pos);
    }
    Ok(hit)
}

/// Loaded programs inside MCHPRS: every program must reach its verdict, and
/// the bus trace (and with --lockstep the state at speed, every pin slow)
/// must equal gate level. `--sweep-rt` replaces the sign-off runs by
/// at-speed runs at the given periods.
#[allow(clippy::too_many_arguments)]
fn run_cpu_programs(
    a: &CpuMcArgs,
    prep: McPrep,
    cp: &ClockPlan,
    apply: u32,
    hold: &sim::hold::HoldReport,
    progs: &[sim::cpu_program::Program],
    rounds: &BurnRounds,
) -> Result<()> {
    let McPrep { nl, celllib, placement, routing, origin, mc, schem } = prep;
    let cx = Cx { nl: &nl, lib: &celllib, pl: &placement, rt: &routing, origin, hold };
    let mut dynb = if a.sweep_rt.is_empty() { workload_model(&a.clk, &cx, cp, apply) } else { None };
    let gate_reports = if a.compare_gate_level || dynb.is_some() {
        let mut g = cx.gate()?;
        println!("-- gate level");
        let r = a.prog.run_all(&mut cpu_harness::ProfiledGate { sim: &mut g, dynb: dynb.as_mut() }, progs, a.reset_cycles)?;
        a.compare_gate_level.then_some(r)
    } else {
        None
    };
    let bp = BurnPlan::new(&a.clk, dynb.as_ref())?.after(rounds);
    drop(dynb);
    let mut worlds =
        Worlds::new(mc, &schem, break_positions(a, &nl, &celllib, &placement, &routing)?, origin).break_lamp(&a.clk.break_lamp);
    let swept;
    let cp = if a.sweep_rt.is_empty() {
        cp
    } else {
        let check = if a.lockstep.is_some() { Check::State } else { Check::Ports };
        swept = ClockPlan {
            raw: cp.raw,
            period: cp.period,
            runs: a.sweep_rt.iter().map(|&p| Run { period: p, check, frac: None, burn: false, burn_via: None }).collect(),
            sweeps: Vec::new(),
            launch: cp.launch,
            high_rt: cp.high_rt,
            port_lead: cp.port_lead,
        };
        &swept
    };
    let ok_all = drive_runs(cp, apply, &mut worlds, bp.compares(), |run, mc| {
        let mut eng = bp.engine(run, mc, &cx)?;
        let cfg = ClockCfg { period: run.period, high: cp.high(run.period), in_lead: run.period.saturating_sub(apply) };
        let t0 = std::time::Instant::now();
        let mut port = clocked::McCpuPort::new(&mut eng, cfg, apply, 1, cp.port_lead)?;
        port.const_outputs = clocked::const_output_bits(&nl);
        let mut ok = true;
        let reports = match run.check {
            Check::Ports => a.prog.run_all(&mut port, progs, a.reset_cycles)?,
            check => {
                let mut ls = cx.lockstep(port, check, cp.launch, a.lockstep.unwrap_or(0))?;
                let r = a.prog.run_all(&mut ls, progs, a.reset_cycles)?;
                ok &= lockstep_verdict(&mut ls)?;
                if check == Check::Full {
                    ls.toggle_report(a.prog.toggle_out.as_deref())?;
                }
                r
            }
        };
        let secs = t0.elapsed().as_secs_f64();
        println!(
            "ran {} programs, {} cycles ({} rt) in {:.1}s = {:.0} rt/s",
            reports.len(),
            reports.iter().map(|r| r.cycles).sum::<u32>(),
            eng.now,
            secs,
            eng.now as f64 / secs.max(1e-9)
        );
        if let Some(gr) = &gate_reports {
            let mut same = 0;
            for ((g, m), p) in gr.iter().zip(&reports).zip(progs) {
                if g.trace == m.trace && g.verdict == m.verdict {
                    same += 1;
                } else {
                    let n = g.trace.iter().zip(&m.trace).position(|(x, y)| x != y);
                    println!("gate-level compare: {} FIRST DIVERGENCE at cycle {:?}", p.name, n);
                    ok = false;
                }
            }
            println!("gate-level compare: {} of {} bus traces equal", same, progs.len());
        }
        let pass = reports.iter().filter(|r| r.verdict == sim::cpu_program::Verdict::Pass).count();
        ok &= pass == progs.len();
        println!(
            "PERIOD {} rt: {} of {} programs pass; {}",
            run.period,
            pass,
            progs.len(),
            if ok { "OK" } else { "FAIL" }
        );
        bp.verdict(run, &eng, &cx)?;
        Ok(lamp_verdict(&eng) && ok)
    })?;
    if ok_all {
        hold_verdict(&nl, hold)?;
        println!("CHECK PASS: {} programs", progs.len());
        crate::run::metric("check", "PASS");
        Ok(())
    } else {
        println!("CHECK FAIL");
        crate::run::exit(1);
    }
}

/// Free-running tick-rate benchmark on the routed world: clock at `cfg`,
/// all non-clock inputs re-randomized every cycle.
fn bench_engines(prep: &McPrep, tb: &sim::Testbench, cfg: ClockCfg, secs: f64) -> Result<()> {
    use mchprs_blocks::blocks::Block;
    use mchprs_blocks::BlockPos;
    use mchprs_world::World;
    let clk = tb.clock.clone().unwrap_or_else(|| "clk".to_string());
    let w = &prep.mc.world;
    let (mut blocks, mut wires) = (0usize, 0usize);
    for x in 0..w.x_size * 16 {
        for z in 0..w.z_size * 16 {
            for y in 0..w.y_size * 16 {
                match w.get_block(BlockPos::new(x, y, z)) {
                    Block::Air {} => {}
                    Block::RedstoneWire(_) => {
                        blocks += 1;
                        wires += 1;
                    }
                    _ => blocks += 1,
                }
            }
        }
    }
    println!(
        "bench world: {} cells, {} non-air blocks, {} wires, {} inputs",
        prep.nl.cells.len(),
        blocks,
        wires,
        prep.mc.input_names().len()
    );
    // routed blocks on the clock net vs everything, for activity scaling
    let mut clk_cells = std::collections::HashSet::new();
    let mut all_cells = std::collections::HashSet::new();
    let clk_nets: std::collections::HashSet<u32> = prep
        .nl
        .nets
        .iter()
        .filter(|n| matches!(&n.driver, Some((c, p)) if *c == u32::MAX && *p == clk))
        .map(|n| n.id)
        .collect();
    for wr in &prep.routing.wires {
        for c in &wr.path {
            all_cells.insert(*c);
            if clk_nets.contains(&wr.net_id) {
                clk_cells.insert(*c);
            }
        }
    }
    println!("routed path cells: {} total, {} on the clock net", all_cells.len(), clk_cells.len());
    // calibration (redpiler): idle ticks, clock-only, clock + random inputs
    {
        let mut e = Engine::new(sim::mc::McSim::load(&prep.schem)?, Backend::Redpiler)?;
        let n = 2_000_000u64;
        let t0 = std::time::Instant::now();
        e.advance_to(n)?;
        let idle = t0.elapsed().as_secs_f64() / n as f64;
        let mut e = Engine::new(sim::mc::McSim::load(&prep.schem)?, Backend::Redpiler)?;
        e.set_clock(&clk, cfg.period, cfg.high, cfg.period as u64);
        let cycles = 5000u64;
        let t0 = std::time::Instant::now();
        e.advance_to(cfg.period as u64 * cycles)?;
        let per_cycle = t0.elapsed().as_secs_f64() / cycles as f64;
        let toggles = 2.0 * clk_cells.len().max(1) as f64;
        println!(
            "redpiler calibration: idle tick {:.0} ns; clock-only cycle {:.1} us -> {:.0} ns per clock-net block toggle (idle ticks subtracted)",
            idle * 1e9,
            per_cycle * 1e6,
            (per_cycle - idle * cfg.period as f64) / toggles * 1e9
        );
    }
    for backend in [Backend::Redpiler, Backend::Interp] {
        let t_c = std::time::Instant::now();
        let mut e = Engine::new(sim::mc::McSim::load(&prep.schem)?, backend)?;
        let compile = t_c.elapsed().as_secs_f64();
        let names: Vec<String> = e.mc.input_names().into_iter().filter(|n| *n != clk).collect();
        e.set_clock(&clk, cfg.period, cfg.high, e.now + cfg.period as u64);
        let mut rng = 0x9e3779b97f4a7c15u64;
        let t0 = std::time::Instant::now();
        let start = e.now;
        let mut cyc = 0u64;
        while t0.elapsed().as_secs_f64() < secs {
            let t = e.now + cfg.period as u64 - cfg.in_lead as u64;
            e.advance_to(t)?;
            for n in &names {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                e.set_input(n, rng & 1 == 1)?;
            }
            let t = e.now + cfg.in_lead as u64;
            e.advance_to(t)?;
            cyc += 1;
        }
        let dt = t0.elapsed().as_secs_f64();
        e.sync();
        println!(
            "bench {:?}: load+compile {:.2}s; {} cycles / {} rt in {:.2}s = {:.0} rt/s ({:.0} cycles/s)",
            backend,
            compile,
            cyc,
            e.now - start,
            dt,
            (e.now - start) as f64 / dt,
            cyc as f64 / dt
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::burn_repair::BurnRetry;

    /// A routed suite design with everything `BurnPlan` and `drive_runs` borrow.
    struct Routed {
        nl: netlist::Netlist,
        lib: celllib::CellLibrary,
        pl: placer::Placement,
        rt: router::RoutingResult,
        origin: celllib::Pos3,
        hold: sim::hold::HoldReport,
        dir: PathBuf,
    }

    impl Routed {
        fn new(design: &str, tag: &str) -> Self {
            let nl = netlist::parse_yosys_json(&std::fs::read_to_string(format!("examples/{design}_synth.json")).unwrap()).unwrap();
            let lib = celllib::CellLibrary::for_netlist(&nl);
            let pl = placer::place(&nl, &lib, &Default::default()).unwrap();
            let rt = router::route(&nl, &lib, &pl, &Default::default()).unwrap();
            let dir = std::env::temp_dir().join(format!("agni_burnplan_{}_{}", tag, std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let origin = export::export_schem(&dir.join("c.schem"), &nl, &lib, &pl, &rt).unwrap();
            let hold = sim::hold::analyze(&nl, &lib, &pl, &rt, Some(1), 0);
            Self { nl, lib, pl, rt, origin, hold, dir }
        }
        fn cx(&self) -> Cx<'_> {
            Cx { nl: &self.nl, lib: &self.lib, pl: &self.pl, rt: &self.rt, origin: self.origin, hold: &self.hold }
        }
        fn world(&self) -> sim::mc::McSim {
            sim::mc::McSim::load(&self.dir.join("c.schem")).unwrap()
        }
    }

    impl Drop for Routed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn clock_args(extra: &[&str]) -> ClockArgs {
        use clap::Parser;
        let base = ["agni-pnr", "sim-cpu-mc", "--netlist", "n.json", "--sta"];
        let cli = Cli::try_parse_from(base.iter().chain(extra)).unwrap();
        let Some(crate::Commands::SimCpuMc(a)) = cli.command else { panic!("not sim-cpu-mc") };
        a.clk
    }

    const P: u32 = 60;

    fn a_run(burn: bool, burn_via: Option<BurnVia>) -> Run {
        Run { period: P, check: Check::Ports, frac: None, burn, burn_via }
    }

    /// `cycles` cycles of `P` rt: a quiet clock, and from cycle `from` on every input flips
    /// every tick or two, which burns torches.
    fn drive(eng: &mut Engine, cycles: u64, from: u64, seed: u64) {
        let mut ins = eng.mc.input_names();
        ins.sort();
        let mut level = vec![false; ins.len()];
        let mut x = seed;
        for t in 0..cycles * P as u64 {
            eng.advance_to(t).unwrap();
            for (i, n) in ins.iter().enumerate() {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let quiet = t < from * P as u64;
                let flip = if quiet { n == "clk" && t % 30 == 0 } else if n == "clk" { t % 2 == 0 } else { x & 1 == 0 };
                if flip {
                    level[i] = !level[i];
                    eng.set_input(n, level[i]).unwrap();
                }
            }
        }
        eng.advance_to(cycles * P as u64).unwrap();
    }

    /// The default plan measures every cycle through redpiler's log, in `window` and `full`
    /// mode: a burnout outside the interpreted engine's windows reaches the repair loop, which
    /// the windows alone would miss. Runs other than the burnout run, and `off`, do not measure.
    #[test]
    fn burn_plan_measures_every_cycle_through_the_log() {
        let d = Routed::new("counter4", "every");
        let cx = d.cx();
        for mode in ["window", "full"] {
            let bp = BurnPlan::new(&clock_args(&["--burnout", mode, "--burnout-window", "4"]), None).unwrap();
            let run = a_run(true, None);
            let mut eng = bp.engine(&run, d.world(), &cx).unwrap();
            assert!(eng.torch_log_on() && eng.backend() == Backend::Redpiler, "{mode}");
            assert_eq!(eng.mc.burn.limit(), 8);
            drive(&mut eng, 20, 10, 0x9e37_79b9_7f4a_7c15);
            assert_eq!((eng.logged_rt, eng.interp_rt, eng.compiles), (20 * P as u64, 0, 1), "{mode}");
            assert_eq!(eng.mc.burn.sched.rt, 20 * P as u64);
            let e = bp.verdict(&run, &eng, &cx).expect_err("torches burned in cycles 10-19");
            let r = e.downcast::<BurnRetry>().expect("the error the repair loop takes");
            assert_eq!(r.windows, vec![(0, 20)], "{mode}: the repair is judged on every cycle");
            assert!(r.burnouts > 0 && !r.torches.is_empty());
            assert!(r.torches.iter().all(|(p, n)| *n >= 8 && cell_block_at(&cx, *p).is_some()), "{:?}", r.torches);
        }
        // the interpreted windows of the same plan see cycles 0-3 only
        let bp = BurnPlan::new(&clock_args(&["--burnout-window", "4"]), None).unwrap();
        let run = a_run(true, Some(BurnVia::Interp));
        let mut eng = bp.engine(&run, d.world(), &cx).unwrap();
        drive(&mut eng, 20, 10, 0x9e37_79b9_7f4a_7c15);
        assert!(!eng.torch_log_on() && eng.interp_rt == 4 * P as u64);
        bp.verdict(&run, &eng, &cx).unwrap();
        // no measurement: a later run of the plan, and `off`
        for (args, burn) in [(vec!["--burnout-window", "4"], false), (vec!["--burnout", "off"], true)] {
            let bp = BurnPlan::new(&clock_args(&args), None).unwrap();
            let run = a_run(burn, None);
            let mut eng = bp.engine(&run, d.world(), &cx).unwrap();
            assert!(!eng.torch_log_on());
            drive(&mut eng, 20, 10, 0x9e37_79b9_7f4a_7c15);
            assert_eq!(eng.mc.burn.offs, 0);
            bp.verdict(&run, &eng, &cx).unwrap();
        }
    }

    /// `diag.burn_compare` through `drive_runs`, as every clocked harness calls it: the burnout
    /// run goes twice, the later runs once; equal measurements pass, a burnout both engines saw
    /// is the interpreted run's error, and a difference between the engines fails.
    #[test]
    fn burn_compare_runs_both_engines_and_fails_on_a_difference() {
        let d = Routed::new("counter4", "compare");
        let cx = d.cx();
        let clk = clock_args(&["--burnout", "full"]);
        let plan = ClockPlan {
            raw: P,
            period: P,
            runs: vec![a_run(true, None), a_run(false, None)],
            sweeps: Vec::new(),
            launch: 0,
            high_rt: None,
            port_lead: 0,
        };
        // (cycle the inputs start to rattle, seed of the log's run, seed of the interpreted run)
        let go = |from: u64, a: u64, b: u64| {
            let bp = BurnPlan::new(&clk, None).unwrap();
            let mut worlds = Worlds::new(d.world(), &d.dir.join("c.schem"), Vec::new(), d.origin);
            let mut seen = Vec::new();
            let r = drive_runs(&plan, 1, &mut worlds, true, |run, mc| {
                let mut eng = bp.engine(run, mc, &cx)?;
                seen.push((run.burn, eng.torch_log_on(), eng.backend()));
                drive(&mut eng, 8, from, if run.burn_via == Some(BurnVia::Log) { a } else { b });
                bp.verdict(run, &eng, &cx)?;
                Ok(true)
            });
            (r, seen)
        };
        let pair = vec![(true, true, Backend::Redpiler), (true, false, Backend::Interp)];
        let (r, seen) = go(8, 3, 3);
        assert!(r.unwrap());
        assert_eq!(seen, [pair.clone(), vec![(false, false, Backend::Redpiler)]].concat());
        let (r, seen) = go(4, 3, 3);
        assert!(r.unwrap_err().downcast::<BurnRetry>().is_ok(), "equal measurements: the burnouts are the error");
        assert_eq!(seen, pair);
        let (r, _) = go(4, 3, 5);
        let e = r.unwrap_err().to_string();
        assert!(e.contains("engine check") && e.contains("disagree"), "{e}");
    }

    /// `signoff.burn_torches`: a run of the world writes its hot torches (`write_torches`), the lists
    /// are read back as route positions (union, `@N`), and `pre_filter` filters the pins into those
    /// cells and loads a design that passes the checks again and toggles those torches less.
    #[test]
    fn torches_of_another_run_are_filtered_before_the_first_round() {
        let d = Routed::new("adder4", "extra"); // no flops: every torch has a data pin to filter
        let schem = d.dir.join("c.schem");
        let measure = |mc: sim::mc::McSim, seed: u64| {
            let all = vec![(0, u64::MAX)];
            let mut e = Engine::with_torch_log(mc, all.clone(), all).unwrap();
            drive(&mut e, 10, 0, seed);
            e.mc.burn.clone()
        };
        let (a, b) = (measure(d.world(), 3), measure(d.world(), 5));
        let (fa, fb) = (d.dir.join("a.json"), d.dir.join("b.json"));
        sim::burn_repair::write_torches(&fa, &schem, &a).unwrap();
        sim::burn_repair::write_torches(&fb, &schem, &b).unwrap();
        let read = |s: String| sim::burn_repair::read_torches(&s, d.origin);
        let union = read(format!("{},{}", fa.display(), fb.display())).unwrap();
        let mut want: std::collections::BTreeMap<(i32, i32, i32), usize> = Default::default();
        for (p, h) in a.hot.iter().chain(b.hot.iter()) {
            let r = world_to_route(*p, d.origin);
            let e = want.entry((r.x, r.y, r.z)).or_insert(0);
            *e = (*e).max(h.0);
        }
        assert_eq!(union.iter().map(|(p, n)| ((p.x, p.y, p.z), *n)).collect::<std::collections::BTreeMap<_, _>>(), want);
        let top = a.hot.values().map(|h| h.0).max().unwrap();
        let hottest = read(format!("{}@{}", fa.display(), top)).unwrap();
        assert!(!hottest.is_empty() && hottest.iter().all(|t| t.1 == top) && read(format!("{}@99", fa.display())).unwrap().is_empty());
        assert!(read("nothing_here.json".into()).is_err() && read(format!("{}@x", fa.display())).is_err());
        // filter them: the checks of `mc_stage` run on the edited design, and the torches quieten
        let mut rt = d.rt.clone();
        let cli = {
            use clap::Parser;
            Cli::try_parse_from(["agni-pnr", "sim-cpu-mc", "--netlist", "n.json", "--sta"]).unwrap()
        };
        assert!(pre_filter(&d.nl, &d.lib, &d.pl, &mut rt, &[], None, &schem, &cli).is_err());
        let re = pre_filter(&d.nl, &d.lib, &d.pl, &mut rt, &union, None, &schem, &cli).unwrap();
        assert_eq!((re.0.x, re.0.y, re.0.z), (d.origin.x, d.origin.y, d.origin.z));
        let slow = |r: &router::RoutingResult| r.repeaters.iter().filter(|x| x.delay == sim::burn_repair::FILTER_RT).count();
        assert!(slow(&rt) > slow(&d.rt), "filters are repeaters at delay 4");
        let after = measure(re.1, 3);
        let offs = |m: &sim::burnout::TorchMonitor| union.iter().map(|(p, _)| m.hot.get(&route_to_world(*p, d.origin)).map_or(0, |h| h.0)).sum::<usize>();
        println!("BURNTORCHES| {} torches, turn-offs summed over them: {} before, {} after", union.len(), offs(&a), offs(&after));
        assert!(offs(&after) < offs(&a));
    }

    /// `burn_repair::apply_within` (`signoff.burn_period`): with room for all it is `apply`; without
    /// room it leaves the routing as it was; in between the torches at the limit go first, every
    /// filter kept respects the budget, and a refused one leaves no trace.
    #[test]
    fn filters_within_a_budget() {
        use sim::burn_repair::{apply, apply_within, Fate};
        let d = Routed::new("alu4", "within");
        let mut torches: Vec<(celllib::Pos3, usize)> = Vec::new();
        for c in &d.nl.cells {
            let (def, o) = (d.lib.get(&c.cell_type).unwrap(), d.pl.cell_positions[&c.id]);
            for b in def.blocks.iter().filter(|b| b.block.contains("torch")) {
                torches.push((o + b.pos, 5 + torches.len() % 4));
            }
        }
        // a torch behind another torch of its cell has data pins as well; keep those `apply` takes
        torches.retain(|t| apply(&d.nl, &d.lib, &d.pl, &mut d.rt.clone(), &[*t]).is_ok());
        assert!(torches.len() > 40);
        let state = |r: &router::RoutingResult| {
            let mut v: Vec<_> = r.repeaters.iter().map(|x| (x.pos.x, x.pos.y, x.pos.z, x.delay)).collect();
            v.sort();
            let mut f: Vec<_> = r.filters.iter().map(|p| (p.x, p.y, p.z)).collect();
            f.sort();
            (v, f, r.stats.total_repeaters)
        };
        let (mut all, mut whole) = (d.rt.clone(), d.rt.clone());
        apply(&d.nl, &d.lib, &d.pl, &mut all, &torches).unwrap();
        let (f, j) = apply_within(&d.nl, &d.lib, &d.pl, &mut whole, &torches, |_| true).unwrap();
        assert_eq!(state(&whole).1.len(), f.len());
        assert!(j.len() == torches.len() && j.iter().all(|t| matches!(t.fate, Fate::Filtered | Fate::Already)));
        assert_eq!(state(&whole).1.len(), state(&all).1.len(), "the same number of filters as without a budget");
        let mut none = d.rt.clone();
        let (f, j) = apply_within(&d.nl, &d.lib, &d.pl, &mut none, &torches, |_| false).unwrap();
        assert!(f.is_empty() && j.iter().all(|t| t.fate == Fate::NoRoom) && state(&none) == state(&d.rt));
        // the budget of the STA: a tenth above the unfiltered design
        let base = period_with(&d.nl, &d.lib, &d.pl, &d.rt, 0, 0);
        let (full, cap) = (period_with(&d.nl, &d.lib, &d.pl, &all, 0, 0), base + (base / 10).max(1));
        let mut part = d.rt.clone();
        let (f, j) = apply_within(&d.nl, &d.lib, &d.pl, &mut part, &torches, |r| period_with(&d.nl, &d.lib, &d.pl, r, 0, 0) <= cap).unwrap();
        let got = period_with(&d.nl, &d.lib, &d.pl, &part, 0, 0);
        println!("WITHIN| {} torches: {} filters within {} rt ({} without, {} with all {})", torches.len(), f.len(), cap, base, full, state(&all).1.len());
        assert!(full > cap && got <= cap && !f.is_empty() && f.len() < state(&all).1.len());
        assert_eq!(state(&part).1.len(), f.len());
        let first_other = j.iter().position(|t| t.offs < 8).unwrap();
        assert!(j[..first_other].iter().all(|t| t.offs >= 8) && j[first_other..].iter().all(|t| t.offs < 8));
    }

    /// Fault injection (`Worlds::next`) leaves a world both engines run alike. A lit torch feeds,
    /// over one dust, the block of torch T1, which is off; T1 and the lever `b` drive the dust
    /// under torch T2. Without the first dust T1 has to light. Removed without block updates it
    /// stays off: the interpreted engine lights it when the dust beside it next changes, redpiler
    /// never does, and T2 turns off a different number of times.
    #[test]
    fn a_broken_world_measures_the_same_on_both_engines() {
        use mchprs_blocks::blocks::Block;
        use mchprs_world::World;
        let dir = std::env::temp_dir().join(format!("agni_broken_world_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("break.schem");
        let at = |x, y, z| celllib::Pos3::new(x, y, z);
        let mut blocks: std::collections::HashMap<celllib::Pos3, String> = Default::default();
        let mut put = |p: celllib::Pos3, b: &str| {
            blocks.insert(p, format!("minecraft:{b}"));
        };
        let wire = "redstone_wire[east=side,north=side,south=side,west=side]";
        put(at(0, 0, 0), "stone"); // keeps the schematic's corner at (0, 0, 0)
        put(at(1, 0, 0), "stone");
        put(at(1, 1, 0), "redstone_torch[lit=true]");
        put(at(2, 0, 0), "stone");
        put(at(2, 1, 0), wire); // the dust that goes
        put(at(3, 1, 0), "stone");
        put(at(3, 2, 0), "redstone_torch[lit=false]"); // T1
        for p in [at(4, 2, 0), at(5, 2, 0), at(4, 2, 1), at(4, 2, 2)] {
            put(at(p.x, 1, p.z), "stone");
            put(p, wire);
        }
        put(at(6, 2, 0), "stone");
        put(at(6, 3, 0), "redstone_torch[lit=true]"); // T2
        put(at(7, 2, 0), "stone");
        put(at(7, 3, 0), wire);
        export::write_schem_full(&raw, &blocks, &[]).unwrap();
        std::fs::write(raw.with_extension("ports.json"), r#"{"inputs":{"b":[4,2,2]},"outputs":{"y":[7,3,0]},"clock_pins":[]}"#).unwrap();
        let load = || sim::mc::McSim::load(&raw).unwrap();
        let measure = |mc: sim::mc::McSim, log: bool| {
            let all = vec![(0, u64::MAX)];
            let mut e = if log { Engine::with_torch_log(mc, all.clone(), all).unwrap() } else { Engine::new(mc, Backend::Interp).unwrap() };
            for k in 0..40u64 {
                e.advance_to(8 * k).unwrap();
                e.set_input("b", k % 2 == 0).unwrap();
            }
            e.advance_to(320).unwrap();
            e.mc.burn.clone()
        };
        let whole = measure(load(), true);
        assert!(whole.offs == 20 && whole.same_as(&measure(load(), false)), "{}", whole.line("whole"));
        let broken = || Worlds::new(load(), &raw, vec![at(2, 1, 0)], at(0, 0, 0)).next().unwrap();
        let (log, interp) = (measure(broken(), true), measure(broken(), false));
        assert!(log.same_as(&interp) && log.offs == 1, "{} vs {}", log.line("log"), interp.line("interpreted"));
        // the block only taken out: the world contradicts itself, and the engines part
        let bare = || {
            let mut mc = load();
            let o = sim::mc::PASTE_ORIGIN;
            let p = mchprs_blocks::BlockPos::new(o.0 + 2, o.1 + 1, o.2);
            assert!(matches!(mc.world.get_block(p), Block::RedstoneWire(_)));
            mc.world.set_block(p, Block::Air);
            mc
        };
        assert!(bare().stale_ticks() > 0 && load().stale_ticks() == 0);
        assert!(measure(bare(), true).offs != measure(bare(), false).offs, "then Worlds::next needs no updates");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
