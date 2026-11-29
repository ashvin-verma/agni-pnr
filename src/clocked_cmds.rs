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
    /// (default: STA clock-tree max arrival + 2)
    #[arg(long)]
    pub apply_delay_rt: Option<u32>,
    /// Run the gate-level model in lockstep and compare every cell pin
    /// before every clock edge (reset included); dump this many divergent
    /// cycles in full
    #[arg(long)]
    pub lockstep: Option<usize>,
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

struct McPrep {
    nl: netlist::Netlist,
    celllib: celllib::CellLibrary,
    placement: placer::Placement,
    routing: router::RoutingResult,
    origin: celllib::Pos3,
    mc: sim::mc::McSim,
    schem: PathBuf,
}

fn prepare_mc(netlist_path: &Path, cli: &Cli) -> Result<McPrep> {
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
    if let Ok(dump) = std::env::var("AGNI_DUMP_ROUTES") {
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

/// Flops that launch on the falling edge add the clock high time to every
/// launch; returns the high time to use.
fn set_launch(st: &mut clocked::StaReport, prep: &McPrep, clk: &ClockArgs) -> Option<u32> {
    if !prep.celllib.dff_fall {
        return None;
    }
    let h = clk.high_rt.unwrap_or(st.min_high());
    st.launch = h;
    Some(h)
}

fn print_hold(prep: &McPrep, launch: Option<u32>) -> sim::hold::HoldReport {
    let an = |d| {
        sim::hold::analyze(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, d, launch.unwrap_or(0) as i32)
    };
    sim::hold::print(&an(Some(1)), "1 rt per gate");
    let h = an(None);
    sim::hold::print(&h, "library gate delays");
    h
}

/// Hold sign-off outside the clocked harness (build, route-bench): the same
/// analysis at the minimum safe clock high time. An error, never a warning.
pub fn hold_signoff(
    nl: &netlist::Netlist,
    pl: &placer::Placement,
    rt: &router::RoutingResult,
) -> Result<()> {
    if rt.stats.failed_nets > 0 || !nl.cells.iter().any(|c| c.cell_type.contains("DFF")) {
        return Ok(());
    }
    let lib = celllib::CellLibrary::for_netlist(nl);
    let launch =
        if lib.dff_fall { clocked::sta(nl, &lib, pl, rt, None).min_high() as i32 } else { 0 };
    let h = sim::hold::analyze(nl, &lib, pl, rt, None, launch);
    sim::hold::print(&h, "sign-off");
    hold_verdict(nl, &h)
}

/// Hold violations fail sign-off: no clock period can fix them.
fn hold_verdict(nl: &netlist::Netlist, h: &sim::hold::HoldReport) -> Result<()> {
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
        "SIGN-OFF FAIL: HOLD: {} flop pairs violate at {} flops (worst slack {} rt); {} of the launching flops are enable flops, which have no falling-edge-launch variant",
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
                    "lockstep: {} of {} cycles differ, first (from reset start) {:?}",
                    ls.wrong_cycles, ls.abs_cycle, ls.first_wrong
                );
                diverged |= ls.wrong_cycles > 0;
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
        Ok(())
    } else {
        println!("CHECK FAIL");
        std::process::exit(1);
    }
}

fn parse_backend(s: &str) -> Result<Backend> {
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
    let hold = print_hold(&prep, set_launch(&mut st, &prep, &a.clk));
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
        std::process::exit(1);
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
    let hold = print_hold(&prep, set_launch(&mut st, &prep, &a.clk));
    let apply = a
        .apply_delay_rt
        .unwrap_or((st.clk_arr_max + 2).max(2) as u32);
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
        (None, true) => (st.suggested_cpu_period(apply) as f64 * a.clk.sta_margin).ceil() as u32,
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
    if let Some(hex) = &a.wb_program {
        return run_wb_mc(a, prep, &hold, hex, cfg, apply);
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
                    "lockstep: {} of {} cycles differ, first (from reset start) {:?}",
                    ls.wrong_cycles, ls.abs_cycle, ls.first_wrong
                );
                diverged |= ls.wrong_cycles > 0;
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
        Ok(())
    } else {
        println!("CHECK FAIL");
        std::process::exit(1);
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
