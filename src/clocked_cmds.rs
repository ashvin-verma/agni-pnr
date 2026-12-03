//! CLI drivers for the clocked MCHPRS harness (`sim-mc-clocked`,
//! `sim-cpu-mc`). Thin glue over `sim::clocked`.

use crate::sim::clocked::{self, Backend, ClockCfg, Engine, GateRef};
use crate::sim::{self, cpu_harness};
use crate::{celllib, do_pnr, export, netlist, placer, router, Cli};
use anyhow::Result;
use std::path::{Path, PathBuf};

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
    /// Multiplier applied to the STA period
    #[arg(long, default_value = "1.25")]
    pub sta_margin: f64,
    /// Hold slack (rt) the chosen clock high time and input delay must leave
    #[arg(long, default_value_t = sim::hold::MARGIN)]
    pub hold_margin_rt: i32,
    /// Engine: "redpiler" (compiled direct backend) or "interp"
    #[arg(long, default_value = "redpiler")]
    pub backend: String,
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

pub(crate) struct McPrep {
    pub nl: netlist::Netlist,
    pub celllib: celllib::CellLibrary,
    pub placement: placer::Placement,
    pub routing: router::RoutingResult,
    pub origin: celllib::Pos3,
    pub mc: sim::mc::McSim,
    pub schem: PathBuf,
}

pub(crate) fn prepare_mc(netlist_path: &Path, cli: &Cli) -> Result<McPrep> {
    let json_str = std::fs::read_to_string(netlist_path)?;
    let nl = netlist::parse_yosys_json(&json_str)?;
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
        return Ok(McPrep { nl, celllib, placement, routing, origin, mc, schem: schem_path });
    }
    let (placement, routing) = do_pnr(&nl, cli)?;
    if let Some(dump) = crate::config::get().diag.dump_routes.clone() {
        crate::dump_routes(&dump, &nl, &placement, &routing)?;
    }
    if routing.stats.failed_nets > 0 {
        anyhow::bail!("{} nets failed to route", routing.stats.failed_nets);
    }
    let hard = crate::maybe_drc(&nl, &placement, &routing, cli);
    println!("router violations: {}", routing.violations.len());
    if hard > 0 || !routing.violations.is_empty() {
        anyhow::bail!(
            "SIGN-OFF FAIL: DRC: {} HARD violations, {} router violations",
            hard,
            routing.violations.len()
        );
    }
    let origin = export::export_schem(&schem_path, &nl, &celllib, &placement, &routing)?;
    let mc = sim::mc::McSim::load(&schem_path)?;
    let v = sim::mc::verify_physical(&mc, &routing, origin);
    if v > 0 {
        println!("WARNING: {} physical violations in routed paths", v);
    }
    Ok(McPrep {
        nl,
        celllib,
        placement,
        routing,
        origin,
        mc,
        schem: schem_path,
    })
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
    let high = lib
        .dff_fall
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
        if lib.dff_fall { zero.high_for(margin) } else { 0 },
        zero.worst_fall,
        zero.worst_rise,
        zero.apply_for(margin),
        zero.in_need
    );
    if let Some(n) = crate::config::get().signoff.timing_report {
        let g = sim::timing::Graph::build(nl, lib, pl, rt);
        g.report(h, n);
        println!("TIMING reg2reg {} (sta {})", g.reg2reg(), clocked::sta(nl, lib, pl, rt, Some("clk")).reg2reg);
    }
    // the planned high is only as good as the bound it came from: sign off
    // on that bound; rising-launch designs keep the library delays
    let report = if lib.dff_fall { lower } else { nominal };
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

/// VAN.BURN.2: measured burnouts (interpreted engine only; redpiler does
/// not expose torch ticks).
pub(crate) fn burn_measured(mon: &sim::burnout::TorchMonitor, interp: bool) -> Result<()> {
    if !interp {
        if crate::drc::vanilla_rules() {
            println!("VAN.BURN.2 not measured: redpiler hides torches; torch burnout is UNVERIFIED for vanilla (rerun with --backend interp)");
        }
        return Ok(());
    }
    println!("{}", mon.line("clocked run, interpreted engine"));
    crate::run::metric("burnouts", mon.burnouts);
    if mon.burnouts > 0 {
        anyhow::bail!("SIGN-OFF FAIL: VAN.BURN.2: {} torch turn-offs would burn out in vanilla", mon.burnouts);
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
    anyhow::bail!(
        "SIGN-OFF FAIL: HOLD: {} flop pairs violate at {} flops (worst slack {} rt); {} of the launching flops are enable flops",
        h.violating.len(),
        h.violating_endpoints,
        h.violating[0].slack,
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

fn run_wb_mc(
    a: &CpuMcArgs,
    prep: McPrep,
    hold: &sim::hold::HoldReport,
    hex: &Path,
    cfg: ClockCfg,
    apply: u32,
) -> Result<()> {
    use sim::wishbone_harness as wb;
    let exp = a.wb_expect.as_ref().ok_or_else(|| anyhow::anyhow!("--wb-program needs --wb-expect"))?;
    let prog = wb::Program::load(hex, exp)?;
    let mut diverged = false;
    let gate_trace = if a.compare_gate_level {
        let mut g = sim::redstone::PostPnrSim::new(&prep.nl, &prep.celllib, &prep.placement, &prep.routing)?;
        let (r, t) = wb::run(&mut cpu_harness::GatePort(&mut g), &prog, a.reset_cycles, a.cycles)?;
        print!("gate-level (routed) ");
        wb_verdict(&r, None)?;
        Some(t)
    } else {
        None
    };
    let backend = parse_backend(&a.clk.backend)?;
    let mut eng = Engine::new(prep.mc, backend)?;
    let t0 = std::time::Instant::now();
    let (report, trace) = {
        let mut port = clocked::McCpuPort::new(&mut eng, cfg, apply, 1)?;
        port.const_outputs = clocked::const_output_bits(&prep.nl);
        match a.lockstep {
            Some(n) => {
                let gate = sim::redstone::PostPnrSim::new(&prep.nl, &prep.celllib, &prep.placement, &prep.routing)?;
                let pins = sim::lockstep::PinMap::build(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, prep.origin);
                let mut ls = sim::lockstep::LockstepPort::new(port, gate, pins, hold, n);
                let r = wb::run(&mut ls, &prog, a.reset_cycles, a.cycles)?;
                println!(
                    "lockstep: {} of {} cycles differ, first (from reset start) {:?}{}",
                    ls.wrong_cycles, ls.abs_cycle, ls.first_wrong,
                    if ls.pins.mems.is_empty() { String::new() } else { format!("; macro contents differ in {} samples", ls.mem_wrong_cycles) }
                );
                if ls.watch_enabled() {
                    ls.finish_watch();
                    println!("lockstep settle summary: {:?}", ls.settle_summary);
                }
                diverged |= ls.wrong_cycles > 0;
                crate::run::metric_add("lockstep_wrong", ls.wrong_cycles as i64);
                r
            }
            None => wb::run(&mut port, &prog, a.reset_cycles, a.cycles)?,
        }
    };
    let secs = t0.elapsed().as_secs_f64();
    println!("ran {} rt ({:?}) in {:.2}s = {:.0} rt/s", eng.now, backend, secs, eng.now as f64 / secs.max(1e-9));
    print!("MCHPRS ");
    wb_verdict(&report, a.trace_out.as_deref())?;
    if let Some(gt) = gate_trace {
        match (0..gt.len().min(trace.len())).find(|&i| gt[i] != trace[i]) {
            Some(i) => {
                diverged = true;
                println!("gate-level compare: FIRST DIVERGENCE at cycle {}", i);
                println!("  gate:   {:x?}", gt[i]);
                println!("  mchprs: {:x?}", trace[i]);
            }
            None if gt.len() != trace.len() => {
                diverged = true;
                println!("gate-level compare: trace lengths differ ({} vs {})", gt.len(), trace.len());
            }
            None => println!("gate-level compare: all {} cycles match", gt.len()),
        }
    }
    if report.pass() && !diverged {
        hold_verdict(&prep.nl, hold)?;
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
    let hold = plan.report;
    let period = match (a.clk.period_rt, a.clk.sta) {
        (Some(p), _) => p,
        (None, true) => (st.suggested_period() as f64 * a.clk.sta_margin).ceil() as u32,
        (None, false) => anyhow::bail!("give --period-rt N or --sta"),
    };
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
    let mut eng = Engine::new(prep.mc, backend)?;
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
    if rep.passed < rep.total || rep.first_div.is_some() {
        crate::run::exit(1);
    }
    hold_verdict(&prep.nl, &hold)
}

pub fn run_sim_cpu_mc(a: &CpuMcArgs, cli: &Cli) -> Result<()> {
    let prep = prepare_mc(&a.netlist, cli)?;
    let mut st = clocked::sta(
        &prep.nl,
        &prep.celllib,
        &prep.placement,
        &prep.routing,
        Some("clk"),
    );
    let plan = prep_hold(&prep, &a.clk);
    st.launch = plan.high.unwrap_or(0);
    let hold = plan.report;
    let apply = a.apply_delay_rt.unwrap_or(plan.apply);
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
    let period = match (a.clk.period_rt, a.clk.sta) {
        (Some(p), _) => p,
        (None, true) => {
            let p = (st.suggested_cpu_period(apply) as f64 * a.clk.sta_margin).ceil() as u32;
            println!(
                "STA: period with margin {}; every pin settled before the next edge from {} (register paths {}, input paths {})",
                p,
                st.observe_period(apply),
                st.settle + st.launch as i32 + 2,
                apply as i32 + st.in_settle + 2
            );
            // Lockstep compares all pins at one instant per cycle, so it needs every pin
            // settled. Use the same bound without lockstep, so the period reported is
            // always one a lockstep run can check.
            p.max(st.observe_period(apply))
        }
        (None, false) => anyhow::bail!("give --period-rt N or --sta"),
    };
    let high = a
        .clk
        .high_rt
        .or((st.launch > 0).then_some(st.launch))
        .unwrap_or((period / 2).max(1));
    let cfg = ClockCfg {
        period,
        high,
        in_lead: period.saturating_sub(apply),
    };
    println!(
        "clock: period={} rt high={} rt apply_delay={} rt",
        period, high, apply
    );
    crate::run::clock_metrics(st.reg2reg, st.suggested_cpu_period(apply), period, high);
    burn_check(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, period, high, apply)?;
    if let Some(hex) = &a.wb_program {
        return run_wb_mc(a, prep, &hold, hex, cfg, apply);
    }


    let progs = a.prog.load()?;
    if !progs.is_empty() {
        return run_cpu_programs(a, prep, cfg, apply, &hold, &progs);
    }
    let gate_trace = if a.compare_gate_level {
        let mut g = sim::redstone::PostPnrSim::new(
            &prep.nl,
            &prep.celllib,
            &prep.placement,
            &prep.routing,
        )?;
        Some(cpu_harness::run_port(&mut cpu_harness::GatePort(&mut g), a.reset_cycles, a.cycles)?.1)
    } else {
        None
    };

    let backend = parse_backend(&a.clk.backend)?;
    let const_outs = clocked::const_output_bits(&prep.nl);
    let mut eng = Engine::new(prep.mc, backend)?;
    let t0 = std::time::Instant::now();
    let mut diverged = false;
    let (report, trace) = {
        let mut port = clocked::McCpuPort::new(&mut eng, cfg, apply, 1)?;
        port.const_outputs = const_outs;
        match a.lockstep {
            Some(n) => {
                let gate = sim::redstone::PostPnrSim::new(
                    &prep.nl,
                    &prep.celllib,
                    &prep.placement,
                    &prep.routing,
                )?;
                let pins = sim::lockstep::PinMap::build(
                    &prep.nl,
                    &prep.celllib,
                    &prep.placement,
                    &prep.routing,
                    prep.origin,
                );
                let mut ls =
                    sim::lockstep::LockstepPort::new(port, gate, pins, &hold, n);
                let r = cpu_harness::run_port(&mut ls, a.reset_cycles, a.cycles)?;
                println!(
                    "lockstep: {} of {} cycles differ, first (from reset start) {:?}{}",
                    ls.wrong_cycles, ls.abs_cycle, ls.first_wrong,
                    if ls.pins.mems.is_empty() { String::new() } else { format!("; macro contents differ in {} samples", ls.mem_wrong_cycles) }
                );
                if ls.watch_enabled() {
                    ls.finish_watch();
                    println!("lockstep settle summary: {:?}", ls.settle_summary);
                }
                diverged |= ls.wrong_cycles > 0;
                crate::run::metric_add("lockstep_wrong", ls.wrong_cycles as i64);
                r
            }
            None => cpu_harness::run_port(&mut port, a.reset_cycles, a.cycles)?,
        }
    };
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
    if let Some(gt) = gate_trace {
        let n = gt.len().min(trace.len());
        match (0..n).find(|&i| gt[i] != trace[i]) {
            Some(i) => {
                diverged = true;
                println!("gate-level compare: FIRST DIVERGENCE at cycle {}", i);
                println!("  gate:    ready={} {:?}", gt[i].0, gt[i].1);
                println!("  mchprs:  ready={} {:?}", trace[i].0, trace[i].1);
            }
            None if gt.len() != trace.len() => {
                diverged = true;
                println!(
                    "gate-level compare: trace lengths differ ({} vs {})",
                    gt.len(),
                    trace.len()
                );
            }
            None => println!("gate-level compare: all {} cycles match", n),
        }
    }
    if report.pass() && !diverged {
        hold_verdict(&prep.nl, &hold)?;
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
/// the bus trace (and with --lockstep every pin) must equal gate level.
fn run_cpu_programs(
    a: &CpuMcArgs,
    prep: McPrep,
    cfg: ClockCfg,
    apply: u32,
    hold: &sim::hold::HoldReport,
    progs: &[sim::cpu_program::Program],
) -> Result<()> {
    use mchprs_world::World;
    let McPrep { nl, celllib, placement, routing, origin, mc, schem } = prep;
    let mut first = Some(mc);
    let new_gate =
        || sim::redstone::PostPnrSim::new(&nl, &celllib, &placement, &routing);
    let breaks = break_positions(a, &nl, &celllib, &placement, &routing)?;
    let gate_reports = if a.compare_gate_level {
        let mut g = new_gate()?;
        println!("-- gate level");
        Some(a.prog.run_all(&mut cpu_harness::GatePort(&mut g), progs, a.reset_cycles)?)
    } else {
        None
    };
    let mut periods = a.sweep_rt.clone();
    if periods.is_empty() {
        periods.push(cfg.period);
    }
    let mut ok_all = true;
    for period in periods {
        let high = cfg.high.min(period - 1);
        let cfg = ClockCfg { period, high, in_lead: period.saturating_sub(apply) };
        println!("-- mchprs, period {} rt high {} rt", period, high);
        let mut mc = match first.take() {
            Some(m) => m,
            None => sim::mc::McSim::load(&schem)?,
        };
        for p in &breaks {
            let o = sim::mc::PASTE_ORIGIN;
            let at = mchprs_blocks::BlockPos::new(
                p.x - origin.x + o.0,
                p.y - origin.y + o.1,
                p.z - origin.z + o.2,
            );
            println!("FAULT INJECTED: removed {:?} at {:?}", mc.world.get_block(at), p);
            mc.world.set_block(at, mchprs_blocks::blocks::Block::Air);
        }
        let mut eng = Engine::new(mc, parse_backend(&a.clk.backend)?)?;
        let t0 = std::time::Instant::now();
        let mut port = clocked::McCpuPort::new(&mut eng, cfg, apply, 1)?;
        port.const_outputs = clocked::const_output_bits(&nl);
        let mut ok = true;
        let reports = match a.lockstep {
            Some(n) => {
                let pins =
                    sim::lockstep::PinMap::build(&nl, &celllib, &placement, &routing, origin);
                let mut ls = sim::lockstep::LockstepPort::new(port, new_gate()?, pins, hold, n);
                let r = a.prog.run_all(&mut ls, progs, a.reset_cycles)?;
                println!(
                    "lockstep: {} of {} cycles differ, first (from reset start) {:?}{}",
                    ls.wrong_cycles, ls.abs_cycle, ls.first_wrong,
                    if ls.pins.mems.is_empty() { String::new() } else { format!("; macro contents differ in {} samples", ls.mem_wrong_cycles) }
                );
                ls.toggle_report(a.prog.toggle_out.as_deref())?;
                ok &= ls.wrong_cycles == 0;
                crate::run::metric_add("lockstep_wrong", ls.wrong_cycles as i64);
                r
            }
            None => a.prog.run_all(&mut port, progs, a.reset_cycles)?,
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
        let pass =
            reports.iter().filter(|r| r.verdict == sim::cpu_program::Verdict::Pass).count();
        ok &= pass == progs.len();
        println!(
            "PERIOD {} rt: {} of {} programs pass; {}",
            period,
            pass,
            progs.len(),
            if ok { "OK" } else { "FAIL" }
        );
        ok_all &= ok;
    }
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
