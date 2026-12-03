//! `sim-mc-lockstep`: any clocked design, recorded test vectors, full pin
//! lockstep. The routed design runs in MCHPRS on a real clock; every cell
//! pin and output port is compared with the gate-level model 1 rt before
//! every rising edge, and the vectors' expected outputs are checked on the
//! gate-level model and, where the inputs allow it, directly on the MCHPRS
//! output ports.

use crate::clocked_cmds::{
    hold_verdict, parse_backend, prep_hold, prepare_mc, ClockArgs,
};
use crate::sim::clocked::{self, ClockCfg, Engine};
use crate::sim::lockstep::PinMap;
use crate::sim::{self, redstone::PostPnrSim};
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
}

pub fn run(a: &LockstepArgs, cli: &Cli) -> Result<()> {
    let t_start = std::time::Instant::now();
    let tb = sim::parse_test_vectors(&a.testbench)?;
    let clk = tb.clock.clone().context("sim-mc-lockstep needs a `clock:` vector file")?;
    let n = a.max_vectors.unwrap_or(usize::MAX).min(tb.vectors.len());
    anyhow::ensure!(n > 0, "no test vectors");
    let prep = prepare_mc(&a.netlist, cli)?;
    println!("pnr + sign-off: {:.1}s", t_start.elapsed().as_secs_f64());

    let mut st = clocked::sta(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, Some(&clk));
    let plan = prep_hold(&prep, &a.clk);
    st.launch = plan.high.unwrap_or(0);
    let hold = plan.report;
    // inputs move once every flop has captured, and no earlier than the hold plan allows
    let apply = ((st.clk_arr_max + 2).max(2) as u32).max(plan.apply);
    let raw = st.suggested_cpu_period(apply);
    let period = match (a.clk.period_rt, a.clk.sta) {
        (Some(p), _) => p,
        // as sim-cpu-mc: every pin must be settled at the one compare instant
        (None, true) => ((raw as f64 * a.clk.sta_margin).ceil() as u32).max(st.observe_period(apply)),
        (None, false) => anyhow::bail!("give --period-rt N or --sta"),
    };
    let launch = (st.launch > 0).then_some(st.launch);
    let high = a.clk.high_rt.or(launch).unwrap_or((period / 2).max(1));
    anyhow::ensure!(
        apply + 1 < period,
        "period {} too short for input apply delay {}",
        period,
        apply
    );
    println!(
        "STA: reg2reg={} in2reg={} clk2out={} clk_arrival={}..{} ({} flops) -> raw period {} rt; run period={} high={} apply={} (settled from {}: register paths {}, input paths {})",
        st.reg2reg, st.in2reg, st.clk2out, st.clk_arr_min, st.clk_arr_max, st.flops, raw,
        period, high, apply, st.observe_period(apply), st.settle + st.launch as i32 + 2,
        apply as i32 + st.in_settle + 2
    );

    crate::run::clock_metrics(st.reg2reg, raw, period, high);
    crate::clocked_cmds::burn_check(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, period, high, apply)?;
    let interp = a.clk.backend == "interp";
    let mut dynb = crate::sim::burnout::BurnDyn::new(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, period, high, apply);
    let mut gate = PostPnrSim::new(&prep.nl, &prep.celllib, &prep.placement, &prep.routing)?;
    let pins =
        PinMap::build(&prep.nl, &prep.celllib, &prep.placement, &prep.routing, prep.origin);
    let const_outs = clocked::const_output_bits(&prep.nl);
    let mut eng = Engine::new(prep.mc, parse_backend(&a.clk.backend)?)?;
    ClockCfg { period, high, in_lead: period - apply }.validate(true)?;
    let p = period as u64;
    eng.set_clock(&clk, period, high, p);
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
        eng.advance_to((k as u64 + 1) * p - 1)?;

        let gv: HashMap<u32, bool> = gate.net_values().into_iter().collect();
        dynb.cycle(&gv);
        let g = |n: u32| gv.get(&n).copied().unwrap_or(false);
        // (cell, pin, is an output whose cell inputs are all right)
        let mut bad = Vec::new();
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
        gate.step_clock(&clk)?;
        if tv.expected.iter().all(|(nm, v)| gate.read_output(nm) == Some(*v)) {
            gate_ok += 1;
        }
    }
    let secs = t0.elapsed().as_secs_f64();
    println!("gate-level: {}/{} vectors pass", gate_ok, n);
    println!("mchprs ports vs expected values: {} of {} checks wrong", direct_bad, direct);
    println!(
        "lockstep: {} of {} cycles differ ({} pins + {} ports each), first {:?}",
        wrong,
        n + 1,
        n_pins,
        pins.ports.len(),
        first_wrong
    );
    println!("ran {} rt in {:.1}s = {:.0} rt/s", eng.now, secs, eng.now as f64 / secs.max(1e-9));
    crate::run::metric("lockstep_wrong", wrong);
    crate::run::metric("vectors", format!("{}/{}", gate_ok, n));
    if gate_ok < n || direct_bad > 0 || wrong > 0 || direct == 0 {
        println!("CHECK FAIL");
        crate::run::exit(1);
    }
    hold_verdict(&prep.nl, &hold)?;
    let measured = crate::clocked_cmds::burn_measured(&eng.mc.burn, interp);
    crate::clocked_cmds::burn_dynamic(&dynb)?;
    measured?;
    println!("CHECK PASS");
    crate::run::metric("check", "PASS");
    Ok(())
}
