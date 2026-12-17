//! `agni-pnr flow --config design.yaml [--set k=v] [--run-dir D]`: one
//! config-driven run (docs/config.md). Placement (gpl through Python, or a
//! saved `place.init`), then the sign-off command that `test.kind` names, run
//! in this process with arguments built from the config. Everything lands in
//! the run directory: problem/positions files, gpl log, manifest.json,
//! metrics.json, the schematic (TEMP points there, as in examples/rom/flow.sh).

use crate::config::{self, PeriodPolicy, PlaceEngine, TestKind};
use crate::{run, Cli};
use anyhow::{bail, Context, Result};
use clap::Parser;
use std::path::{Path, PathBuf};

#[derive(clap::Args, Clone)]
pub struct FlowArgs {
    /// Print the sign-off command line and stop after placement
    #[arg(long)]
    pub dry_run: bool,
}

fn s(p: &Path) -> String {
    p.display().to_string()
}

/// The sign-off command line for the config (without the program name).
pub fn signoff_args(c: &config::Config, netlist: &str, init: Option<&str>) -> Result<Vec<String>> {
    let mut a: Vec<String> = Vec::new();
    let push = |a: &mut Vec<String>, k: &str, v: String| {
        a.push(k.to_string());
        a.push(v);
    };
    let t = &c.test;
    let sub = match t.kind {
        TestKind::None => "route-bench",
        TestKind::Settle => "sim-mc",
        TestKind::Vectors => "sim-mc-lockstep",
        TestKind::Cpu | TestKind::Wishbone => "sim-cpu-mc",
    };
    a.push(sub.into());
    push(&mut a, "--netlist", netlist.into());
    if let Some(n) = c.place.max_chunks {
        push(&mut a, "--max-chunks-x", n.to_string());
        push(&mut a, "--max-chunks-z", n.to_string());
    }
    match (init, c.place.engine) {
        (Some(p), _) => {
            push(&mut a, "--placement-init", p.into());
            push(&mut a, "--refine-temp", c.place.refine_temp.to_string());
        }
        (None, PlaceEngine::Anneal) => a.push("--anneal".into()),
        (None, PlaceEngine::Rows) => {}
        (None, PlaceEngine::Gpl) => bail!("place.engine gpl without a positions file"),
    }
    if !matches!(t.kind, TestKind::None | TestKind::Settle) {
        let p = &c.signoff.period;
        match p.policy {
            PeriodPolicy::Sta => {
                a.push("--sta".into());
                push(&mut a, "--sta-margin", p.margin.to_string());
            }
            PeriodPolicy::Fixed => push(&mut a, "--period-rt", p.period_rt.unwrap().to_string()),
        }
        push(&mut a, "--hold-margin-rt", p.hold_margin_rt.to_string());
        if let Some(h) = p.high_rt {
            push(&mut a, "--high-rt", h.to_string());
        }
        push(&mut a, "--backend", c.signoff.engine.backend()?.into());
        push(&mut a, "--signoff", c.signoff.contract.as_str().into());
        let b = &c.signoff.burnout;
        push(&mut a, "--burnout", b.mode.as_str().into());
        push(&mut a, "--burnout-window", b.window.to_string());
        push(&mut a, "--burnout-hot", b.hot.to_string());
        if !p.sweep_frac.is_empty() {
            let v: Vec<String> = p.sweep_frac.iter().map(|x| x.to_string()).collect();
            push(&mut a, "--sweep-frac", v.join(","));
        }
    }
    match t.kind {
        TestKind::None => {}
        TestKind::Settle => {
            push(&mut a, "--testbench", t.vectors.clone().context("test.kind settle needs test.vectors")?);
            if let Some(n) = t.settle_ticks {
                push(&mut a, "--settle-ticks", n.to_string());
            }
        }
        TestKind::Vectors => {
            push(&mut a, "--testbench", t.vectors.clone().context("test.kind vectors needs test.vectors")?);
            if let Some(n) = t.max_vectors {
                push(&mut a, "--max-vectors", n.to_string());
            }
            push(&mut a, "--verbose", c.signoff.lockstep.dump.to_string());
            if !c.signoff.lockstep.enable {
                bail!("test.kind vectors always runs the full-pin lockstep (signoff.lockstep.enable = false is not supported)");
            }
        }
        TestKind::Cpu | TestKind::Wishbone => {
            a.push("--compare-gate-level".into());
            if c.signoff.lockstep.enable {
                push(&mut a, "--lockstep", c.signoff.lockstep.dump.to_string());
            }
            if let Some(d) = c.signoff.period.apply_delay_rt {
                push(&mut a, "--apply-delay-rt", d.to_string());
            }
            if let Some(n) = t.cycles {
                push(&mut a, "--cycles", n.to_string());
            }
            if let Some(n) = t.reset_cycles {
                push(&mut a, "--reset-cycles", n.to_string());
            }
            if !c.signoff.period.sweep_rt.is_empty() {
                let v: Vec<String> = c.signoff.period.sweep_rt.iter().map(|x| x.to_string()).collect();
                push(&mut a, "--sweep-rt", v.join(","));
            }
            if t.kind == TestKind::Wishbone {
                push(&mut a, "--wb-program", t.wb_program.clone().context("test.kind wishbone needs test.wb_program")?);
                push(&mut a, "--wb-expect", t.wb_expect.clone().context("test.kind wishbone needs test.wb_expect")?);
            } else if !t.programs.is_empty() {
                push(&mut a, "--program", t.programs.join(","));
            }
        }
    }
    if t.kind == TestKind::Vectors {
        if let Some(l) = c.signoff.period.in_lead_rt {
            bail!("signoff.period.in_lead_rt = {} applies to sim-mc-clocked only; sim-mc-lockstep derives the input delay", l);
        }
    }
    a.extend(t.extra_args.iter().cloned());
    Ok(a)
}

pub fn run(args: &FlowArgs, cli: &Cli) -> Result<()> {
    let c = config::get();
    let dir = run::dir().context("flow needs a run directory")?;
    let netlist = c.design.netlist.clone().context("flow needs design.netlist")?;
    anyhow::ensure!(Path::new(&netlist).is_file(), "design.netlist {} not found", netlist);
    // schematics and other temp files of this run go into the run directory
    let abs = std::fs::canonicalize(&dir)?;
    std::env::set_var("TEMP", &abs);
    std::env::set_var("TMP", &abs);
    run::metric("place_engine", c.place.engine.as_str());

    let init: Option<String> = match (&c.place.init, c.place.engine) {
        (Some(p), _) => {
            run::metric("placement", format!("init {}", p));
            Some(p.clone())
        }
        (None, PlaceEngine::Gpl) => {
            run::metric("seed", c.place.seed);
            Some(s(&gpl(c, &netlist, &dir, cli)?))
        }
        (None, _) => None,
    };
    if let Some(p) = &init {
        run::metric("positions_hash", run::fnv_file(Path::new(p)));
    }
    let mut argv = vec!["agni-pnr".to_string()];
    argv.extend(signoff_args(c, &netlist, init.as_deref())?);
    println!("flow: {}", argv[1..].join(" "));
    run::metric("signoff_argv", argv[1..].join(" "));
    if args.dry_run {
        return Ok(());
    }
    let mut sub = Cli::try_parse_from(&argv).context("flow: building the sign-off command")?;
    // keep the global flags of this invocation that the config does not set
    sub.drc |= cli.drc;
    sub.fabric = cli.fabric.clone();
    sub.routing_layers = cli.routing_layers;
    let r = crate::dispatch(sub);
    if r.is_ok() && c.test.kind != TestKind::None && run::get_metric("check").is_none() {
        run::metric("check", "PASS");
    }
    r
}

/// place-export + gpl.py; returns the positions file.
fn gpl(c: &config::Config, netlist: &str, dir: &Path, cli: &Cli) -> Result<PathBuf> {
    let prob = dir.join("problem.json");
    let pos = dir.join("positions.json");
    let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string(netlist)?)?;
    let lib = crate::celllib::CellLibrary::for_netlist(&nl);
    lib.check_netlist(&nl)?;
    let mut pc = crate::placer::PlacerConfig {
        max_chunks_x: c.place.max_chunks.unwrap_or(cli.max_chunks_x),
        max_chunks_z: c.place.max_chunks.unwrap_or(cli.max_chunks_z),
        ..Default::default()
    };
    if let Some(z) = c.place.spacing_z_override {
        pc.cell_spacing_z = z;
    }
    let v = crate::placer::export_problem(&nl, &lib, &pc)?;
    std::fs::write(&prob, serde_json::to_string(&v)?)?;
    let mut cmd = std::process::Command::new(&c.tools.python);
    cmd.arg(&c.tools.gpl).arg("--seed").arg(c.place.seed.to_string());
    if let Some(w) = c.place.timing_weight {
        cmd.arg("--timing-w").arg(w.to_string());
    }
    if c.place.macro_place != config::GplMacroPlace::Push {
        cmd.arg("--macro-place").arg(c.place.macro_place.as_str());
    }
    if c.place.wall_weight > 0.0 {
        // macro bodies inside the stack as walls (off: gpl's default path, untouched)
        cmd.arg("--wall-w").arg(c.place.wall_weight.to_string());
    }
    if c.place.starts > 1 {
        cmd.arg("--starts").arg(c.place.starts.to_string());
    }
    if c.place.restarts > 0 {
        cmd.arg("--restarts").arg(c.place.restarts.to_string());
    }
    if c.route.clock_tree == config::ClockTree::Htree && c.route.tree.gpl_uniform_clock {
        // a balanced clock tree arrives at every flop at the same time
        cmd.arg("--clock-model").arg("uniform");
    }
    if c.route.clock_tree == config::ClockTree::Htree && !c.route.tree.gpl_io_timing {
        cmd.arg("--io-untimed");
    }
    if c.route.clock_tree == config::ClockTree::Htree && c.route.tree.gpl_io_slack > 0 {
        cmd.arg(format!("--in-rt={}", 2 - c.route.tree.gpl_io_slack));
    }
    cmd.args(&c.place.gpl_args).arg(&prob).arg(&pos);
    let log = std::fs::File::create(dir.join("gpl.log"))?;
    cmd.stdout(log.try_clone()?).stderr(log);
    println!("flow: gpl seed {} -> {}", c.place.seed, pos.display());
    let t0 = std::time::Instant::now();
    let st = cmd.status().with_context(|| format!("running {} {}", c.tools.python, c.tools.gpl))?;
    run::metric("gpl_s", (t0.elapsed().as_secs_f64() * 10.0).round() / 10.0);
    if !st.success() {
        bail!("gpl failed ({}), see {}", st, dir.join("gpl.log").display());
    }
    // gpl's own numbers for the placement it wrote (docs/gpl.md: placement STA against the routed period)
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&pos)?) {
        for (key, metric) in [("placement_sta", "gpl_sta"), ("hpwl_continuous", "gpl_hpwl")] {
            if let Some(x) = v.get(key).and_then(|x| x.as_f64()) {
                run::metric(metric, x.round());
            }
        }
    }
    Ok(pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signoff_args_cpu_and_settle() {
        let mut c = config::Config::default();
        c.test.kind = TestKind::Cpu;
        c.test.cycles = Some(1100);
        c.signoff.lockstep.dump = 0;
        let a = signoff_args(&c, "n.json", Some("p.json")).unwrap().join(" ");
        assert_eq!(
            a,
            "sim-cpu-mc --netlist n.json --placement-init p.json --refine-temp 0 --sta --sta-margin 1.1 \
             --hold-margin-rt 16 --backend redpiler --signoff two-speed --burnout window --burnout-window 200 --burnout-hot true --compare-gate-level --lockstep 0 --cycles 1100"
        );
        c.test.kind = TestKind::Settle;
        c.test.vectors = Some("x.tv".into());
        c.place.engine = PlaceEngine::Anneal;
        let a = signoff_args(&c, "n.json", None).unwrap().join(" ");
        assert_eq!(a, "sim-mc --netlist n.json --anneal --testbench x.tv");
        // the generated command line parses
        Cli::try_parse_from(std::iter::once("agni-pnr".to_string()).chain(a.split(' ').map(String::from))).unwrap();
    }

    #[test]
    fn clock_cli_defaults_match_config() {
        // a sign-off run outside `flow` uses the CLI defaults: they must be the config's
        let c = config::Config::default();
        let cli = Cli::try_parse_from(["agni-pnr", "sim-cpu-mc", "--netlist", "n.json", "--sta"]).unwrap();
        let Some(crate::Commands::SimCpuMc(a)) = cli.command else { panic!("not sim-cpu-mc") };
        assert_eq!(a.clk.sta_margin, c.signoff.period.margin);
        assert_eq!(a.clk.signoff, c.signoff.contract.as_str());
        assert_eq!(a.clk.hold_margin_rt, c.signoff.period.hold_margin_rt);
        assert!(a.clk.sweep_frac.is_empty() && c.signoff.period.sweep_frac.is_empty());
        let b = c.signoff.burnout;
        assert_eq!((a.clk.burnout.as_str(), a.clk.burnout_window, a.clk.burnout_hot), (b.mode.as_str(), b.window, b.hot));
    }

    #[test]
    fn unknown_cell_type_is_an_error() {
        let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string("examples/counter4_synth.json").unwrap()).unwrap();
        let lib = crate::celllib::CellLibrary::for_netlist(&nl);
        lib.check_netlist(&nl).unwrap();
        let mut bad = nl.clone();
        bad.cells[0].cell_type = "$mem_v2".into();
        let e = lib.check_netlist(&bad).unwrap_err().to_string();
        assert!(e.contains("$mem_v2") && e.contains("synthesis.memories.regfile"), "{}", e);
    }
}
