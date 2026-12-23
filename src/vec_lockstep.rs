//! `sim-mc-lockstep`: any clocked design, recorded test vectors, full pin
//! lockstep. The routed design runs in MCHPRS on a real clock; every cell
//! pin and output port is compared with the gate-level model 1 rt before
//! every rising edge (two-speed sign-off: the state at speed, every pin at
//! the settled period, docs/signoff.md), and the vectors' expected outputs are checked on the
//! gate-level model and, where the inputs allow it, directly on the MCHPRS
//! output ports.

use crate::clocked_cmds::{
    clock_plan, drive_runs, hold_verdict, prep_hold, prepare_mc, signoff_rounds, BurnPlan, BurnRounds, Check, ClockArgs,
    Cx, McPrep, Worlds,
};
use crate::sim::clocked::{self, ClockCfg, Engine};
use crate::sim::lockstep::{state_verdict, StatePlan};
use crate::sim;
use crate::Cli;
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(clap::Args, Clone)]
pub struct LockstepArgs {
    #[arg(short, long)]
    pub netlist: PathBuf,
    /// Clocked vectors (`clock:` header); vector k's outputs are the values
    /// after edge k with inputs k still applied
    #[arg(short, long)]
    pub testbench: PathBuf,
    #[command(flatten)]
    pub clk: ClockArgs,
    /// Stop after this many vectors
    #[arg(long)]
    pub max_vectors: Option<usize>,
    /// Divergent cycles to list in full
    #[arg(long, default_value = "3")]
    pub verbose: usize,
    #[arg(long)]
    pub anneal: bool,
    /// rt after a rising edge at which the inputs change (default: from the
    /// hold analysis of the input paths, as sim-cpu-mc)
    #[arg(long)]
    pub apply_delay_rt: Option<u32>,
}

pub fn run(a: &LockstepArgs, cli: &Cli) -> Result<()> {
    let t_start = std::time::Instant::now();
    let tb = sim::parse_test_vectors(&a.testbench)?;
    let clk = tb.clock.clone().context("sim-mc-lockstep needs a `clock:` vector file")?;
    let n = a.max_vectors.unwrap_or(usize::MAX).min(tb.vectors.len());
    anyhow::ensure!(n > 0, "no test vectors");
    let prep = prepare_mc(&a.netlist, cli)?;
    println!("pnr + sign-off: {:.1}s", t_start.elapsed().as_secs_f64());
    signoff_rounds(prep, cli, |prep, rounds| signoff(a, &tb, &clk, n, prep, rounds))
}

/// One sign-off of the prepared design: STA, hold plan, clock plan, the runs.
fn signoff(a: &LockstepArgs, tb: &sim::Testbench, clk: &str, n: usize, prep: McPrep, rounds: &BurnRounds) -> Result<()> {
    let mut st = clocked::sta(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, Some(clk));
    let plan = prep_hold(&prep, &a.clk);
    st.launch = plan.high.unwrap_or(0);
    if let Some(l) = st.pulse_line() {
        println!("{}", l);
    }
    let hold = plan.report;
    // one input-delay rule for every harness: the hold plan (as sim-cpu-mc)
    let apply = crate::clocked_cmds::io_apply(&st, a.apply_delay_rt.unwrap_or(plan.apply));
    let raw = st.suggested_cpu_period(apply);
    println!(
        "STA: reg2reg={} in2reg={} clk2out={} clk_arrival={}..{} ({} flops) -> raw period {} rt (apply {})",
        st.reg2reg, st.in2reg, st.clk2out, st.clk_arr_min, st.clk_arr_max, st.flops, raw, apply
    );
    let cp = clock_plan(&st, apply, &a.clk, true)?;
    println!("clock: period={} rt high={} rt apply_delay={} rt", cp.period, cp.high(cp.period), apply);
    crate::run::clock_metrics(st.reg2reg, raw, cp.period, cp.high(cp.period));
    cp.metrics();
    let McPrep { nl, celllib, placement, routing, origin, mc, schem } = prep;
    let cx = Cx { nl: &nl, lib: &celllib, pl: &placement, rt: &routing, origin, hold: &hold };
    let mut worlds = Worlds::new(mc, &schem, Vec::new(), origin).break_lamp(&a.clk.break_lamp);
    // vanilla torch burnout (VAN.BURN) at the published clock: the first sign-off run
    crate::clocked_cmds::burn_check(&nl, &celllib, &placement, &routing, cp.period, cp.high(cp.period), apply)?;
    // VAN.BURN.1 workload over the gate model's cycles; it also places the hot burnout window
    let mut dynb = crate::sim::burnout::BurnDyn::new(&nl, &celllib, &placement, &routing, cp.period, cp.high(cp.period), apply);
    workload(&cx, tb, clk, n, &mut dynb)?;
    let bp = BurnPlan::new(&a.clk, Some(&dynb))?.after(rounds);
    drop(dynb);
    let ok = drive_runs(&cp, apply, &mut worlds, |run, mc| {
        let mut eng = bp.engine(run, mc, &cx)?;
        let ok = run_once(a, &cx, tb, clk, n, &mut eng, run.period, cp.high(run.period), apply, run.check, cp.launch_rt(), cp.port_lead)?;
        bp.verdict(run, &eng, &cx)?;
        Ok(crate::clocked_cmds::lamp_verdict(&eng) && ok)
    })?;
    if !ok {
        println!("CHECK FAIL");
        crate::run::exit(1);
    }
    hold_verdict(&nl, &hold)?;
    println!("CHECK PASS");
    crate::run::metric("check", "PASS");
    Ok(())
}

/// The vectors on the gate model alone, each cycle's settled values into
/// `dynb` (the same instants `run_once` reads: inputs applied, before the edge).
fn workload(cx: &Cx, tb: &sim::Testbench, clk: &str, n: usize, dynb: &mut crate::sim::burnout::BurnDyn) -> Result<()> {
    let t0 = std::time::Instant::now();
    let mut gate = cx.gate()?;
    for k in 0..=n {
        for (name, v) in &tb.vectors[k.min(n - 1)].inputs {
            gate.set_input(name, *v);
        }
        gate.propagate();
        let gv: HashMap<u32, bool> = gate.net_values().into_iter().collect();
        dynb.cycle(&gv);
        if k == n {
            break;
        }
        gate.step_clock(clk)?;
    }
    println!("VAN.BURN.1 workload profile: {} cycles on the gate model in {:.1}s", n + 1, t0.elapsed().as_secs_f64());
    Ok(())
}

/// One MCHPRS run of the vectors at `period`: every pin (`Check::Full`) or
/// the state at speed (`Check::State`) against the gate model, plus the
/// expected outputs. True when clean.
#[allow(clippy::too_many_arguments)]
fn run_once(
    a: &LockstepArgs,
    cx: &Cx,
    tb: &sim::Testbench,
    clk: &str,
    n: usize,
    eng: &mut Engine,
    period: u32,
    high: u32,
    apply: u32,
    check: Check,
    launch: u32,
    port_lead: u32,
) -> Result<bool> {
    anyhow::ensure!(apply + 1 < period + port_lead, "period {} too short for input apply delay {}", period, apply);
    let mut gate = cx.gate()?;
    let pins = cx.pins();
    let const_outs = clocked::const_output_bits(cx.nl);
    ClockCfg { period, high, in_lead: period.saturating_sub(apply) }.validate(true)?;
    let p = period as u64;
    eng.set_clock(clk, period, high, p);
    let state = (check == Check::State).then(|| {
        let s = StatePlan::build(&pins, cx.lib, &cx.hold.clk_arr, &gate, period, launch);
        println!("at-speed state check: {}", s.describe());
        s
    });
    let mut ids: Vec<u32> = pins.cells.keys().copied().collect();
    ids.sort();
    let n_pins = pins.inputs.values().map(|v| v.len()).sum::<usize>() + pins.outputs.values().map(|v| v.len()).sum::<usize>();

    let t0 = std::time::Instant::now();
    let (mut wrong, mut first_wrong, mut gate_ok) = (0usize, None, 0usize);
    let (mut direct, mut direct_bad) = (0usize, 0usize);
    // one extra cycle with the last inputs held, to see the last edge
    for k in 0..=n {
        let tv = &tb.vectors[k.min(n - 1)];
        eng.advance_to(k as u64 * p + apply as u64)?;
        for (name, v) in &tv.inputs {
            eng.set_input(name, *v)?;
            gate.set_input(name, *v);
        }
        gate.propagate();
        // output sample: 1 rt before the I/O frame's next edge, which lags
        // the lever by `port_lead` (signoff.port_clock: tree)
        eng.advance_to_sample((k as u64 + 1) * p + port_lead as u64 - 1)?;

        let gv: HashMap<u32, bool> = gate.net_values().into_iter().collect();
        let g = |n: u32| gv.get(&n).copied().unwrap_or(false);
        // (cell, pin, is an output whose cell inputs are all right)
        let mut bad = Vec::new();
        if state.is_none() {
            for id in &ids {
                let mut in_ok = true;
                for pr in pins.inputs.get(id).map(|v| v.as_slice()).unwrap_or(&[]) {
                    if eng.level_at(pr.pos) != g(pr.net) {
                        in_ok = false;
                        bad.push((*id, pr, false));
                    }
                }
                for pr in pins.outputs.get(id).map(|v| v.as_slice()).unwrap_or(&[]) {
                    if eng.level_at(pr.pos) != g(pr.net) {
                        bad.push((*id, pr, in_ok));
                    }
                }
            }
        }
        let mut bad_ports = Vec::new();
        for (name, net, pos) in &pins.ports {
            if eng.level_at(*pos) != g(*net) {
                bad_ports.push(name.clone());
            }
        }
        if !bad.is_empty() || !bad_ports.is_empty() {
            wrong += 1;
            first_wrong.get_or_insert(k);
            if wrong <= a.verbose {
                println!(
                    "cycle {}: {} pins, {} ports differ {:?}",
                    k,
                    bad.len(),
                    bad_ports.len(),
                    &bad_ports[..bad_ports.len().min(8)]
                );
                let mut show: Vec<_> = bad.iter().filter(|b| b.2).take(8).collect();
                show.extend(bad.iter().filter(|b| !b.2).take(8));
                for (id, pr, root) in show {
                    println!(
                        "  {} {}.{} net {} at {:?} gate={}{}",
                        pins.cells[id].0,
                        pins.cells[id].1,
                        pr.port,
                        pr.net,
                        pr.grid,
                        g(pr.net) as u8,
                        if *root { " (inputs right)" } else { "" }
                    );
                }
            }
        }
        // Known answers straight from the MCHPRS output ports: vector k-1's
        // outputs are still visible when vector k applies the same inputs.
        if k > 0 && tb.vectors[k - 1].inputs == tv.inputs {
            for (name, want) in &tb.vectors[k - 1].expected {
                let got = match const_outs.get(name) {
                    Some(&c) => c,
                    None => eng.read_output(name)?,
                };
                direct += 1;
                if got != *want {
                    direct_bad += 1;
                    if direct_bad <= a.verbose {
                        println!(
                            "  port {} after vector {}: mchprs={} expected={}",
                            name,
                            k - 1,
                            got as u8,
                            *want as u8
                        );
                    }
                }
            }
        }
        if k == n {
            break;
        }
        gate.step_clock(clk)?;
        if let Some(s) = &state {
            s.schedule(eng, &pins, &gate, (k as u64 + 1) * p);
        }
        if tv.expected.iter().all(|(nm, v)| gate.read_output(nm) == Some(*v)) {
            gate_ok += 1;
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    println!("gate-level: {}/{} vectors pass", gate_ok, n);
    println!("mchprs ports vs expected values: {} of {} checks wrong", direct_bad, direct);
    crate::run::metric_add("lockstep_wrong", wrong as i64);
    crate::run::metric("vectors", format!("{}/{}", gate_ok, n));
    let mut ok = gate_ok == n && direct_bad == 0 && wrong == 0 && direct > 0;
    if state.is_some() {
        if let Some(t) = eng.probes.last_time() {
            eng.advance_to(t)?;
        }
        println!("at-speed ports: {} of {} cycles differ, first {:?}", wrong, n + 1, first_wrong);
        ok &= state_verdict(eng, &pins);
    } else {
        println!(
            "lockstep: {} of {} cycles differ ({} pins + {} ports each), first {:?}",
            wrong,
            n + 1,
            n_pins,
            pins.ports.len(),
            first_wrong
        );
    }
    println!("ran {} rt in {:.1}s = {:.0} rt/s", eng.now, secs, eng.now as f64 / secs.max(1e-9));
    Ok(ok)
}
