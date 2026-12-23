mod celllib;
mod clocked_cmds;
mod config;
mod drc;
mod farm;
mod flow;
mod export;
mod lattice;
mod lvs;
mod netlist;
mod placer;
mod router;
mod run;
mod sim;
mod vec_lockstep;
#[cfg(test)]
mod pads_tests;
mod serve_cmd;
mod world_cmd;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "agni-pnr",
    about = "Place-and-route compiler targeting Minecraft redstone"
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Yosys JSON netlist file
    #[arg(short, long)]
    netlist: Option<PathBuf>,

    /// Output .schem file
    #[arg(short, long, default_value = "output.schem")]
    output: PathBuf,

    /// Max chunks in X direction
    #[arg(long, default_value = "4")]
    max_chunks_x: i32,

    /// Max chunks in Z direction
    #[arg(long, default_value = "4")]
    max_chunks_z: i32,

    /// Number of Y-levels for routing
    #[arg(long, default_value = "8")]
    routing_layers: i32,

    /// Use simulated annealing placer
    #[arg(long)]
    anneal: bool,

    /// Annealing temperature
    #[arg(long, default_value = "1000.0")]
    anneal_temp: f64,

    /// Annealing cooling rate (0-1)
    #[arg(long, default_value = "0.995")]
    anneal_cooling: f64,

    /// Continuous GPU global-placement positions (positions.json from
    /// tools/gpl/gpl.py): legalized into the row model instead of annealing.
    #[arg(long, global = true)]
    placement_init: Option<PathBuf>,

    /// Slot-anneal temperature for refining a --placement-init placement
    /// (0 = legalize only)
    #[arg(long, global = true, default_value = "0.5")]
    refine_temp: f64,

    /// Routing fabric: `maze` (free-form A* maze router, default) or
    /// `lattice` (pitch-2 track lattice + PathFinder, src/lattice/)
    #[arg(long, global = true, default_value = "maze")]
    fabric: String,

    /// Run the independent DRC/ERC sign-off checker (src/drc/, rule deck
    /// docs/rule_deck.md) on the final layout after PnR and print a per-rule
    /// summary. Also enabled by AGNI_DRC=1.
    #[arg(long, global = true)]
    drc: bool,

    /// Design configuration (design.yaml, docs/config.md); repeat to layer
    /// several files (later wins). The deprecated AGNI_* env vars override
    /// it, `--set` overrides both.
    #[arg(long = "config", global = true)]
    config: Vec<PathBuf>,

    /// Override one config key: `--set place.seed=3` (repeatable)
    #[arg(long = "set", global = true)]
    sets: Vec<String>,

    /// Run directory for manifest.json and metrics.json (default
    /// runs/<UTC time>-<command>-<pid>)
    #[arg(long, global = true)]
    run_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Commands {
    /// Run PNR pipeline (default)
    Build {
        #[arg(short, long)]
        netlist: PathBuf,
    },
    /// Run post-PNR simulation with test vectors
    Sim {
        /// Yosys JSON netlist
        #[arg(short, long)]
        netlist: PathBuf,

        /// Test vector file
        #[arg(short, long)]
        testbench: PathBuf,

        /// Ticks to wait for signals to settle
        #[arg(long, default_value = "20")]
        settle_ticks: u32,

        /// Max router iterations (reduce to force routing failures)
        #[arg(long, default_value = "500000")]
        max_router_iter: usize,
    },
    /// Simulate a CPU netlist with the picorv32 bus-functional harness
    SimCpu {
        /// Yosys JSON netlist (picorv32 interface: clk/resetn/mem_*)
        #[arg(short, long)]
        netlist: PathBuf,

        /// Reset cycles before execution
        #[arg(long, default_value = "8")]
        reset_cycles: u32,

        /// Execution cycles after reset
        #[arg(long, default_value = "1100")]
        cycles: u32,

        /// Skip PnR: simulate the netlist with ideal routing
        #[arg(long)]
        ideal: bool,

        /// Use simulated annealing placer (when not --ideal)
        #[arg(long)]
        anneal: bool,

        /// Wishbone bus model (LiteX VexRiscv ports) running this word image;
        /// --cycles is then the cycle limit
        #[arg(long)]
        wb_program: Option<PathBuf>,

        /// Expected RESULT store sequence for --wb-program
        #[arg(long)]
        wb_expect: Option<PathBuf>,

        /// Write the bus transaction trace (examples/vexriscv/tb.v format)
        #[arg(long)]
        trace_out: Option<PathBuf>,

        #[command(flatten)]
        prog: sim::cpu_program::ProgArgs,

        /// Inject this many sampled gate-level faults (0 = all) and report
        /// which programs catch them (needs --program, implies --ideal)
        #[arg(long)]
        faults: Option<usize>,

        /// Stop testing a fault at its first detection
        #[arg(long)]
        fault_drop: bool,

        /// Per-fault result file
        #[arg(long)]
        fault_out: Option<PathBuf>,
    },
    /// Run test vectors against the design inside MCHPRS (ground truth)
    /// Place, route and write a VANILLA-ready .schem: input pads as levers,
    /// every block in its settled state (MCHPRS-primed, comparator outputs
    /// as block entities), plus a forceload .mcfunction for the chunks
    ExportVanilla {
        /// Yosys JSON netlist
        #[arg(short, long)]
        netlist: PathBuf,
        /// Output .schem (also writes <out>.forceload.mcfunction)
        #[arg(short, long)]
        out: PathBuf,
        /// Use simulated annealing placer
        #[arg(long)]
        anneal: bool,
        /// Max ticks to settle the primed world
        #[arg(long, default_value = "100000")]
        settle_ticks: u32,
    },
    SimMc {
        /// Yosys JSON netlist
        #[arg(short, long)]
        netlist: PathBuf,

        /// Test vector file
        #[arg(short, long)]
        testbench: PathBuf,

        /// Game ticks to settle after each input change
        #[arg(long, default_value = "24")]
        settle_ticks: u32,

        /// Use simulated annealing placer
        #[arg(long)]
        anneal: bool,
    },
    /// Clocked MCHPRS run (real clock, in-flight sampling, optional
    /// gate-level cycle compare)
    SimMcClocked(clocked_cmds::ClockedArgs),
    /// Clocked vectors in MCHPRS, every cell pin compared with the
    /// gate-level model each cycle
    SimMcLockstep(vec_lockstep::LockstepArgs),
    /// picorv32 bus model driving the routed design inside MCHPRS
    SimCpuMc(clocked_cmds::CpuMcArgs),
    /// Run a schematic as it stands in MCHPRS: scripted lever flips, port
    /// levels recorded; no netlist and no harness clock (a design on its own
    /// clock generator, tools/mc/clockgen.py)
    SimWorld(world_cmd::WorldArgs),
    /// An MCHPRS world behind a line protocol on stdin / stdout, for the
    /// data-pack command interpreter (tools/mc/mcfn.py, docs/mc_selftest.md)
    WorldServe(serve_cmd::ServeArgs),
    /// Route-only benchmark: parse + place + route, print routing stats, no
    /// export/sim. Fast experiment loop for capacity work. Honors the
    /// AGNI_ROUTE_FIRST_N / AGNI_NEG_PROCESS_CAP / AGNI_NEG_MAX_SECS /
    /// AGNI_FAIL_DIAG env knobs read inside the router.
    RouteBench {
        /// Yosys JSON netlist
        #[arg(short, long)]
        netlist: PathBuf,

        /// Use simulated annealing placer
        #[arg(long)]
        anneal: bool,
    },
    /// Layout-vs-schematic on an existing schematic (docs/lvs.md): extract the
    /// netlist from the blocks of SCHEM (+ its .ports.json sidecar) and compare
    /// it with the Yosys netlist. Use the design's --config so the cell library
    /// is the one the layout was built with. Exit 1 on LVS FAIL.
    Lvs {
        /// Yosys JSON netlist (as the flow consumed it)
        #[arg(short, long)]
        netlist: PathBuf,
        /// Schematic to check (sign-off checks <stem>.vanilla.schem)
        #[arg(short, long)]
        schem: PathBuf,
        /// Write the extracted netlist (driver -> sinks reached at full strength)
        #[arg(long)]
        extract_out: Option<PathBuf>,
        /// Fault injection: put BLOCK at schematic position x,y,z before
        /// checking (`--edit 10,0,4=minecraft:air`); repeatable
        #[arg(long)]
        edit: Vec<String>,
    },
    /// Place + route, then run the DRC/ERC sign-off checker on the final
    /// layout and print per-rule counts with example coordinates
    Drc {
        /// Yosys JSON netlist
        #[arg(short, long)]
        netlist: PathBuf,

        /// Use simulated annealing placer
        #[arg(long)]
        anneal: bool,
    },
    /// Dump the placement problem (cells, footprints, pins, nets, rows) as
    /// JSON for the GPU global placer (tools/gpl/gpl.py)
    PlaceExport {
        #[arg(short, long)]
        netlist: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Config-driven flow (docs/config.md): place (gpl, or a saved
    /// place.init) + route + sign-off + the test in test.kind, into a run dir
    Flow(flow::FlowArgs),
    /// Regression farm: a matrix of designs x seeds x configs through
    /// tmp/heavy.sh in parallel, a QoR table and a diff against a baseline
    Farm(farm::FarmArgs),
    /// Print the resolved configuration (YAML) and, with --env-table, the
    /// deprecated env var -> key table
    Config {
        #[arg(long)]
        env_table: bool,
    },
    /// Run full flow: synth check + PNR + post-PNR sim
    Test {
        /// Verilog source file
        #[arg(short, long)]
        verilog: PathBuf,

        /// Testbench Verilog file for pre/post-synth sim
        #[arg(long)]
        testbench_v: Option<PathBuf>,

        /// Test vector file for post-PNR sim
        #[arg(short, long)]
        testbench: Option<PathBuf>,

        /// Use simulated annealing placer
        #[arg(long)]
        anneal: bool,
    },
}

fn main() -> Result<()> {
    env_logger::init();
    let cli = Cli::parse();
    config::install(&cli.config, &cli.sets)?;
    let cmd = command_name(&cli);
    if matches!(cli.command, Some(Commands::Config { .. }) | Some(Commands::Farm(_)) | Some(Commands::WorldServe(_))) {
        return dispatch(cli);
    }
    run::install_panic_hook();
    run::start(&cmd, cli.run_dir.as_deref())?;
    match dispatch(cli) {
        Ok(()) => {
            run::finish("ok", 0);
            Ok(())
        }
        Err(e) => {
            run::metric("error", format!("{:#}", e));
            if run::get_metric("check").is_none() && format!("{:#}", e).contains("SIGN-OFF FAIL") {
                run::metric("check", "FAIL");
            }
            run::finish("error", 1);
            Err(e)
        }
    }
}

fn command_name(cli: &Cli) -> String {
    let s = match &cli.command {
        None | Some(Commands::Build { .. }) => "build",
        Some(Commands::Sim { .. }) => "sim",
        Some(Commands::SimCpu { .. }) => "sim-cpu",
        Some(Commands::SimMc { .. }) => "sim-mc",
        Some(Commands::SimMcClocked(_)) => "sim-mc-clocked",
        Some(Commands::SimMcLockstep(_)) => "sim-mc-lockstep",
        Some(Commands::SimCpuMc(_)) => "sim-cpu-mc",
        Some(Commands::SimWorld(_)) => "sim-world",
        Some(Commands::WorldServe(_)) => "world-serve",
        Some(Commands::RouteBench { .. }) => "route-bench",
        Some(Commands::Drc { .. }) => "drc",
        Some(Commands::Lvs { .. }) => "lvs",
        Some(Commands::PlaceExport { .. }) => "place-export",
        Some(Commands::Flow(_)) => "flow",
        Some(Commands::Farm(_)) => "farm",
        Some(Commands::Config { .. }) => "config",
        Some(Commands::ExportVanilla { .. }) => "export-vanilla",
        Some(Commands::Test { .. }) => "test",
    };
    s.to_string()
}

pub(crate) fn dispatch(cli: Cli) -> Result<()> {
    match cli.command {
        Some(Commands::Flow(a)) => {
            let cli = Cli { command: None, ..cli };
            flow::run(&a, &cli)
        }
        Some(Commands::Farm(a)) => farm::run(&a),
        Some(Commands::Config { env_table }) => {
            print!("{}", serde_yaml_ng::to_string(config::get())?);
            if env_table {
                println!("# deprecated env var -> config key");
                for (e, k) in config::env_table() {
                    println!("# {:<26} {}", e, k);
                }
            }
            Ok(())
        }
        Some(Commands::Sim {
            ref netlist,
            ref testbench,
            settle_ticks,
            max_router_iter,
        }) => run_post_pnr_sim(netlist, testbench, settle_ticks, max_router_iter, &cli),
        Some(Commands::SimCpu {
            netlist,
            reset_cycles,
            cycles,
            ideal,
            anneal,
            wb_program,
            wb_expect,
            trace_out,
            prog,
            faults,
            fault_drop,
            fault_out,
        }) => {
            let cli = Cli {
                anneal,
                command: None,
                netlist: None,
                ..cli
            };
            let wb = wb_program.map(|h| (h, wb_expect, trace_out));
            if !prog.program.is_empty() {
                anyhow::ensure!(wb.is_none(), "--program and --wb-program are exclusive");
                let f = faults.map(|n| (n, fault_drop, fault_out.as_deref()));
                return run_cpu_programs(&netlist, &prog, reset_cycles, ideal, f, &cli);
            }
            run_sim_cpu(&netlist, reset_cycles, cycles, ideal, wb, &cli)
        }
        Some(Commands::SimMc {
            netlist,
            testbench,
            settle_ticks,
            anneal,
        }) => {
            let cli = Cli {
                anneal,
                command: None,
                netlist: None,
                ..cli
            };
            run_sim_mc(&netlist, &testbench, settle_ticks, &cli)
        }
        Some(Commands::ExportVanilla { netlist, out, anneal, settle_ticks }) => {
            let cli = Cli { anneal, command: None, netlist: None, ..cli };
            run_export_vanilla(&netlist, &out, settle_ticks, &cli)
        }
        Some(Commands::SimMcClocked(a)) => {
            let cli = Cli { anneal: a.anneal, command: None, netlist: None, ..cli };
            clocked_cmds::run_sim_mc_clocked(&a, &cli)
        }
        Some(Commands::SimMcLockstep(a)) => {
            let cli = Cli { anneal: a.anneal, command: None, netlist: None, ..cli };
            vec_lockstep::run(&a, &cli)
        }
        Some(Commands::SimCpuMc(a)) => {
            let cli = Cli { anneal: a.anneal, command: None, netlist: None, ..cli };
            clocked_cmds::run_sim_cpu_mc(&a, &cli)
        }
        Some(Commands::SimWorld(a)) => world_cmd::run(&a),
        Some(Commands::WorldServe(a)) => serve_cmd::run(&a),
        Some(Commands::Test {
            verilog,
            testbench_v,
            testbench,
            anneal,
        }) => {
            let cli = Cli {
                anneal,
                command: None,
                netlist: None,
                ..cli
            };
            run_full_test(&verilog, testbench_v.as_deref(), testbench.as_deref(), &cli)
        }
        Some(Commands::RouteBench { netlist, anneal }) => {
            let cli = Cli {
                anneal,
                command: None,
                netlist: None,
                ..cli
            };
            run_route_bench(&netlist, &cli)
        }
        Some(Commands::Lvs { netlist, schem, extract_out, edit }) => run_lvs(&netlist, &schem, extract_out.as_deref(), &edit),
        Some(Commands::Drc { netlist, anneal }) => {
            let cli = Cli {
                anneal,
                command: None,
                netlist: None,
                drc: true,
                ..cli
            };
            run_route_bench(&netlist, &cli)
        }
        Some(Commands::PlaceExport { netlist, out }) => {
            let nl = netlist::parse_yosys_json(&std::fs::read_to_string(&netlist)?)?;
            let lib = celllib::CellLibrary::for_netlist(&nl);
            lib.check_netlist(&nl)?;
            let mut config = placer::PlacerConfig {
                max_chunks_x: cli.max_chunks_x,
                max_chunks_z: cli.max_chunks_z,
                ..Default::default()
            };
            if let Some(z) = config::get().place.spacing_z_override {
                config.cell_spacing_z = z;
            }
            let v = placer::export_problem(&nl, &lib, &config)?;
            std::fs::write(&out, serde_json::to_string(&v)?)?;
            println!("wrote {} ({} cells)", out.display(), nl.cells.len());
            Ok(())
        }
        Some(Commands::Build { ref netlist }) => run_build(netlist, &cli.output, &cli),
        None => {
            let netlist_path = cli
                .netlist
                .as_ref()
                .expect("--netlist is required for build mode");
            run_build(netlist_path, &cli.output, &cli)
        }
    }
}

/// Place + route, auto-selecting cell spacing.
///
/// Under the physical isolation rules a routed wire reserves a 3-wide
/// corridor, and the best cell spacing is design-dependent: high fan-out
/// designs (shift registers, clock trees) route best packed tight (short
/// trunk nets), while congested combinational logic needs wide channels.
/// No single spacing wins for every design, so try a small ladder of
/// spacings, keep the placement+routing with the fewest unrouted nets, and
/// stop as soon as one routes cleanly. Large designs (picorv32-scale) skip
/// the sweep — re-placing 11k cells five times is not worth it and they
/// already route at the default spacing.
pub(crate) fn pnr_best_spacing(
    netlist: &netlist::Netlist,
    celllib: &celllib::CellLibrary,
    cli: &Cli,
    anneal: bool,
    router_config: &router::RouterConfig,
) -> Result<(placer::Placement, router::RoutingResult)> {
    // Diagnostic hook: AGNI_ONLY_SPACING=N restricts the ladder to a single
    // spacing so a design's routing can be studied in isolation under debug
    // logging. Never set in normal runs.
    let only_spacing: Option<i32> = config::get().place.only_spacing;
    let single;
    let spacings: &[i32] = if let Some(sp) = only_spacing {
        single = [sp];
        &single
    } else if netlist.cells.len() > 1000 {
        &[8]
    } else {
        // 14/16 exist for saturation-adjacent designs (mult4's 69 cells
        // under the electrical arrival-strength rules); the ladder stops at
        // the first clean route, so designs that route at tighter spacings
        // never see them.
        &[4, 5, 6, 8, 10, 12, 14, 16]
    };

    // Diagnostic/lever hook: AGNI_SPACING_Z_OVERRIDE widens the inter-row
    // routing channel (z spacing) independently of the in-row (x) spacing.
    // The picorv32 capacity wall is pin-APPROACH congestion at y=0 (pins are
    // entered from the north, so a wider z-channel north of each row gives the
    // straight-flat approach room that sealed/strength-starved sinks need)
    // while the chip is only ~4% full — widening z costs abundant z-area, not
    // x. Left unset (None) keeps square spacing, so the suite is untouched.
    let spacing_z_override: Option<i32> = config::get().place.spacing_z_override;

    celllib.check_netlist(netlist)?;
    let mut best: Option<(placer::Placement, router::RoutingResult)> = None;
    for &sp in spacings {
        let placer_config = placer::PlacerConfig {
            max_chunks_x: cli.max_chunks_x,
            max_chunks_z: cli.max_chunks_z,
            cell_spacing_x: sp,
            cell_spacing_z: spacing_z_override.unwrap_or(sp),
            ..Default::default()
        };
        let placement = if let Some(init) = &cli.placement_init {
            placer::place_from_init(
                netlist,
                celllib,
                &placer_config,
                init,
                cli.refine_temp,
                &placer::AnnealConfig::default(),
            )?
        } else if anneal {
            let anneal_config = placer::AnnealConfig {
                initial_temp: cli.anneal_temp,
                cooling_rate: cli.anneal_cooling,
                ..Default::default()
            };
            placer::place_annealing(netlist, celllib, &placer_config, &anneal_config)?
        } else {
            placer::place(netlist, celllib, &placer_config)?
        };
        if placer::tiers() > 1 {
            let (per, crossing) = placer::layer_stats(netlist, &placement);
            log::info!("3D: cells per layer {:?}, {} nets cross layers (pitch {})", per, crossing, placer::TIER_PITCH);
            println!("3D: cells per layer {:?}, {} nets cross layers", per, crossing);
        }
        let routing = router::route(netlist, celllib, &placement, router_config)?;
        let failed = routing.stats.failed_nets;
        log::info!(
            "pnr spacing {}: {} wire blocks, {} repeaters, {} failed nets",
            sp,
            routing.stats.total_wire_blocks,
            routing.stats.total_repeaters,
            failed,
        );
        if !routing.violations.is_empty() {
            eprintln!(
                "ROUTER INVARIANT VIOLATIONS (spacing {}): {} committed paths break the physical rules:",
                sp,
                routing.violations.len()
            );
            for msg in &routing.violations {
                eprintln!("  VIOLATION: {}", msg);
            }
        }
        let improved = best
            .as_ref()
            .map_or(true, |(_, r)| failed < r.stats.failed_nets);
        if improved {
            best = Some((placement, routing));
        }
        if failed == 0 {
            break;
        }
    }

    let best = best.expect("spacing ladder is never empty");
    record_pnr_metrics(netlist, &best.0, &best.1);
    Ok(best)
}

/// QoR of the chosen placement and route (run::metric).
fn record_pnr_metrics(nl: &netlist::Netlist, pl: &placer::Placement, rt: &router::RoutingResult) {
    use run::metric;
    metric("top", nl.top_module.clone());
    metric("cells", nl.cells.len());
    metric("nets", nl.nets.len());
    metric("failed_nets", rt.stats.failed_nets);
    metric("router_violations", rt.violations.len());
    metric("wire_blocks", rt.stats.total_wire_blocks);
    metric("repeaters", rt.stats.total_repeaters);
    metric("route_hash", format!("{:016x}", route_hash(nl, pl, rt)));
    let (mut lo, mut hi) = ((i32::MAX, i32::MAX, i32::MAX), (i32::MIN, i32::MIN, i32::MIN));
    let mut see = |p: &celllib::Pos3| {
        lo = (lo.0.min(p.x), lo.1.min(p.y), lo.2.min(p.z));
        hi = (hi.0.max(p.x), hi.1.max(p.y), hi.2.max(p.z));
    };
    pl.cell_positions.values().for_each(&mut see);
    rt.wires.iter().flat_map(|w| w.path.iter()).for_each(&mut see);
    if lo.0 <= hi.0 {
        metric("extent", format!("{}x{}x{}", hi.0 - lo.0 + 1, hi.1 - lo.1 + 1, hi.2 - lo.2 + 1));
    }
}

/// Order-independent hash of the routed layout: the sorted lines of
/// `dump_routes` (the suite's bit-identity check), FNV-1a 64.
pub(crate) fn route_hash(nl: &netlist::Netlist, pl: &placer::Placement, rt: &router::RoutingResult) -> u64 {
    let mut lines: Vec<String> = dump_routes_text(nl, pl, rt).lines().map(|s| s.to_string()).collect();
    lines.sort_unstable();
    config::fnv(lines.join("\n").as_bytes())
}

pub(crate) fn do_pnr(
    netlist: &netlist::Netlist,
    cli: &Cli,
) -> Result<(placer::Placement, router::RoutingResult)> {
    let celllib = celllib::CellLibrary::for_netlist(netlist);
    // Diagnostic overrides for the capacity fast loop (never set in normal
    // runs). AGNI_VIA_PENALTY tunes the A* staircase cost — lowering it lets
    // routes spread into the empty upper layers instead of jamming y=0.
    let mut router_config = router::RouterConfig {
        routing_layers: cli.routing_layers,
        ..Default::default()
    };
    if let Some(v) = config::get().route.via_penalty {
        router_config.via_penalty = v;
    }
    if let Some(v) = config::get().route.bend_penalty {
        router_config.bend_penalty = v;
    }
    let (pl, mut rt) = pnr_best_spacing(netlist, &celllib, cli, cli.anneal, &router_config)?;
    // useful skew: clock repeater delays from the timing constraints (docs/clock_tree.md)
    if config::get().route.tree.skew && rt.stats.failed_nets == 0 {
        if let Some(r) = sim::skew::schedule(netlist, &celllib, &pl, &mut rt, sim::hold::MARGIN) {
            run::metric("skew_model_before", r.before);
            run::metric("skew_model_after", r.after);
            run::metric("skew_repeaters_changed", r.changed);
            run::metric("route_hash", format!("{:016x}", route_hash(netlist, &pl, &rt)));
        }
    }
    // hold repair on the data wires: the clock high time comes down (docs/hold_pad.md)
    if config::get().signoff.hold_pad && rt.stats.failed_nets == 0 {
        if let Some(r) = sim::pad::pad_wires(netlist, &celllib, &pl, &mut rt, config::get().signoff.period.hold_margin_rt) {
            run::metric("hold_pad_high_before", r.high_before);
            run::metric("hold_pad_high_after", r.high_after);
            run::metric("hold_pad_pins", r.pins);
            run::metric("hold_pad_repeaters", r.repeaters);
            run::metric("hold_pad_rt", r.added_rt);
            run::metric("hold_pad_short", r.short);
        }
    }
    // pulsed-latch flops: min-delay padding before sign-off and export
    if celllib.dff_pulse && rt.stats.failed_nets == 0 {
        sim::hold::pad_pulse(netlist, &celllib, &pl, &mut rt);
    }
    Ok((pl, rt))
}

/// Lattice fabric PnR (`--fabric lattice`): annealer row order, lattice
/// packing, PathFinder, repeater planning. Prints per-iteration PathFinder
/// stats and a one-line summary.
pub(crate) fn lattice_pnr(
    nl: &netlist::Netlist,
    celllib: &celllib::CellLibrary,
    cli: &Cli,
) -> Result<lattice::flow::FlowResult> {
    anyhow::ensure!(
        config::get().place.pads.is_none() && !export::ExportOpts::from_config().any(),
        "place.pads and the export.*_lamps keys are for the maze fabric: the lattice fabric places its own pads"
    );
    let cfg = lattice::flow::FlowConfig { anneal: cli.anneal, ..Default::default() };
    let r = lattice::flow::run(nl, celllib, &cfg)?;
    println!("{}", r.summary());
    Ok(r)
}

fn run_route_bench(netlist_path: &std::path::Path, cli: &Cli) -> Result<()> {
    let t0 = std::time::Instant::now();
    let json_str = std::fs::read_to_string(netlist_path)?;
    let nl = netlist::parse_yosys_json(&json_str)?;
    println!(
        "netlist '{}': {} cells, {} nets (parse+load {:.1}s)",
        nl.top_module,
        nl.cells.len(),
        nl.nets.len(),
        t0.elapsed().as_secs_f64()
    );
    if cli.fabric == "lattice" {
        let celllib = celllib::CellLibrary::new();
        let r = lattice_pnr(&nl, &celllib, cli)?;
        println!("{} ({:.1}s total)", r.summary(), t0.elapsed().as_secs_f64());
        return Ok(());
    }
    let (placement, routing) = do_pnr(&nl, cli)?;
    println!(
        "route-bench: {} wires, {} repeaters, {} failed nets, {} cells placed ({:.1}s total)",
        routing.wires.len(),
        routing.stats.total_repeaters,
        routing.stats.failed_nets,
        placement.cell_positions.len(),
        t0.elapsed().as_secs_f64()
    );
    if !routing.violations.is_empty() {
        println!("VIOLATIONS: {}", routing.violations.len());
    }
    maybe_drc(&nl, &placement, &routing, cli);
    if config::get().diag.wall_report {
        sim::walls::report(&nl, &celllib::CellLibrary::for_netlist(&nl), &placement, &routing, 10);
    }
    if let Some(path) = &config::get().diag.hold_dump {
        sim::hold::dump(&nl, &celllib::CellLibrary::for_netlist(&nl), &placement, &routing, path)?;
        println!("hold problem written to {}", path);
    }
    clocked_cmds::hold_signoff(&nl, &placement, &routing)
}

/// On for large designs, `--drc` or AGNI_DRC=1; AGNI_DRC=0 turns it off.
fn drc_enabled(nl: &netlist::Netlist, cli: &Cli) -> bool {
    use config::Auto3;
    cli.drc
        || match config::get().signoff.drc {
            Auto3::On => true,
            Auto3::Off => false,
            Auto3::Auto => celllib::is_large(nl.nets.len()),
        }
}

/// Independent sign-off check of the final layout; returns the HARD count.
pub(crate) fn maybe_drc(
    nl: &netlist::Netlist,
    placement: &placer::Placement,
    routing: &router::RoutingResult,
    cli: &Cli,
) -> usize {
    if !drc_enabled(nl, cli) {
        return 0;
    }
    let celllib = celllib::CellLibrary::for_netlist(nl);
    let rep = drc::run_flow(nl, &celllib, placement, routing);
    print!("{}", rep.summary());
    run::metric("drc_hard", rep.hard());
    rep.hard()
}

/// The schematic sign-off simulates (and LVS checks): the settled vanilla
/// file `McSim::load` writes next to a raw export, or the raw export itself
/// with vanilla rules off.
pub(crate) fn lvs_target(raw: &std::path::Path) -> std::path::PathBuf {
    if drc::vanilla_rules() {
        raw.with_extension("vanilla.schem")
    } else {
        raw.to_path_buf()
    }
}

fn run_lvs(
    netlist_path: &std::path::Path,
    schem: &std::path::Path,
    extract_out: Option<&std::path::Path>,
    edit: &[String],
) -> Result<()> {
    let nl = netlist::parse_yosys_json(&std::fs::read_to_string(netlist_path)?)?;
    let lib = celllib::CellLibrary::for_netlist(&nl);
    let mut edits = Vec::new();
    for e in edit {
        let (p, b) = e.split_once('=').context("--edit wants x,y,z=block")?;
        let v: Vec<i32> = p.split(',').map(|x| x.trim().parse()).collect::<Result<_, _>>().context("--edit position")?;
        anyhow::ensure!(v.len() == 3, "--edit position wants x,y,z");
        edits.push((celllib::Pos3::new(v[0], v[1], v[2]), b.to_string()));
    }
    let opts = lvs::Opts { max_examples: config::get().signoff.drc_examples, extract: extract_out.is_some(), edits };
    let rep = lvs::check_file(&nl, &lib, schem, &opts)?;
    print!("{}", rep.summary());
    if let Some(p) = extract_out {
        let mut s = String::new();
        for (d, sinks) in &rep.extracted {
            s += &format!("{} -> {}
", d, sinks.join(" "));
        }
        std::fs::write(p, s)?;
        println!("wrote {}", p.display());
    }
    run::metric("lvs", if rep.pass() { "PASS" } else { "FAIL" });
    run::metric("lvs_errors", rep.errors());
    run::metric("lvs_s", (rep.secs * 100.0).round() / 100.0);
    if !rep.pass() {
        run::exit(1);
    }
    Ok(())
}

fn run_build(netlist_path: &std::path::Path, output: &std::path::Path, cli: &Cli) -> Result<()> {
    let json_str = std::fs::read_to_string(netlist_path)?;
    let nl = netlist::parse_yosys_json(&json_str)?;
    log::info!(
        "parsed netlist '{}': {} cells, {} nets, {} ports",
        nl.top_module,
        nl.cells.len(),
        nl.nets.len(),
        nl.ports.len()
    );

    let celllib = celllib::CellLibrary::for_netlist(&nl);
    if cli.fabric == "lattice" {
        let r = lattice_pnr(&nl, &celllib::CellLibrary::new(), cli)?;
        anyhow::ensure!(r.pf.converged, "lattice routing did not converge");
        r.export(output)?;
        println!("wrote {}", output.display());
        return Ok(());
    }
    let (placement, routing) = do_pnr(&nl, cli)?;
    maybe_drc(&nl, &placement, &routing, cli);

    export::export_schem(output, &nl, &celllib, &placement, &routing)?;
    println!("wrote {}", output.display());
    if drc::vanilla_rules() {
        let v = output.with_extension("vanilla.schem");
        let (size, n, c) = write_settled(&nl, &celllib, &placement, &routing, &v, 100_000)?;
        println!("AGNI_VANILLA=1: wrote settled {} ({}x{}x{}, {} blocks, {} comparators)", v.display(), size.0, size.1, size.2, n, c);
    }

    if !placement.probe_positions.is_empty() {
        println!("probes:");
        for (name, pos) in &placement.probe_positions {
            println!("  {} @ ({}, {}, {})", name, pos.x, pos.y, pos.z);
        }
    }

    clocked_cmds::hold_signoff(&nl, &placement, &routing)
}

fn run_post_pnr_sim(
    netlist_path: &std::path::Path,
    testbench_path: &std::path::Path,
    settle_ticks: u32,
    max_router_iter: usize,
    cli: &Cli,
) -> Result<()> {
    let json_str = std::fs::read_to_string(netlist_path)?;
    let nl = netlist::parse_yosys_json(&json_str)?;
    let celllib = celllib::CellLibrary::for_netlist(&nl);

    // negotiation stays enabled unless the caller crippled the iteration
    // budget on purpose (used by tests that force routing failures)
    let crippled = max_router_iter < 100_000;
    let router_config = router::RouterConfig {
        routing_layers: cli.routing_layers,
        max_iterations: max_router_iter,
        rip_up_rounds: if crippled { 0 } else { 8 },
        ..Default::default()
    };
    // Anneal (deterministic seed) and auto-select spacing: minimizing HPWL
    // plus the right channel width is what makes a design routable under
    // the physical isolation rules.
    let (placement, routing) = pnr_best_spacing(&nl, &celllib, cli, true, &router_config)?;
    println!(
        "routed {} wires, {} failed nets",
        routing.wires.len(),
        routing.stats.failed_nets
    );

    println!("=== Post-PNR simulation ===");
    let tb = sim::parse_test_vectors(testbench_path)?;
    let mut post_pnr = sim::redstone::PostPnrSim::new(&nl, &celllib, &placement, &routing)?;

    let failures = post_pnr.routing_failures();
    if !failures.is_empty() {
        println!(
            "  WARNING: {} nets with failed routes: {:?}",
            failures.len(),
            failures
        );
    }

    let _ = settle_ticks; // levelized sim needs no settle budget
    run_test_vectors(&mut post_pnr, &tb)?;
    Ok(())
}

/// AGNI_DUMP_ROUTES=<path>: text dump of every routed branch
/// ("W <net> x,y,z ..."), repeater ("R x,y,z <facing>") and placed cell
/// ("C <id> <type> x,y,z <name>") for diffing layouts and offline congestion stats.
pub(crate) fn dump_routes(
    path: &str,
    nl: &netlist::Netlist,
    placement: &placer::Placement,
    routing: &router::RoutingResult,
) -> Result<()> {
    std::fs::write(path, dump_routes_text(nl, placement, routing))?;
    Ok(())
}

fn dump_routes_text(
    nl: &netlist::Netlist,
    placement: &placer::Placement,
    routing: &router::RoutingResult,
) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    for w in &routing.wires {
        let _ = write!(s, "W {}", w.net_id);
        for p in &w.path {
            let _ = write!(s, " {},{},{}", p.x, p.y, p.z);
        }
        s.push('\n');
    }
    for r in &routing.repeaters {
        let _ = writeln!(s, "R {},{},{} {:?}", r.pos.x, r.pos.y, r.pos.z, r.facing);
    }
    for c in &nl.cells {
        if let Some(p) = placement.cell_positions.get(&c.id) {
            let _ = writeln!(s, "C {} {} {},{},{} {}", c.id, c.cell_type, p.x, p.y, p.z, c.name);
        }
    }
    s
}

/// Loaded programs on the gate-level model (plus fault injection).
fn run_cpu_programs(
    netlist_path: &std::path::Path,
    prog: &sim::cpu_program::ProgArgs,
    reset_cycles: u32,
    ideal: bool,
    faults: Option<(usize, bool, Option<&std::path::Path>)>,
    cli: &Cli,
) -> Result<()> {
    let nl = netlist::parse_yosys_json(&std::fs::read_to_string(netlist_path)?)?;
    let celllib = celllib::CellLibrary::for_netlist(&nl);
    let progs = prog.load()?;
    let mut g = if ideal || faults.is_some() {
        sim::redstone::PostPnrSim::new_ideal(&nl, &celllib)?
    } else {
        let (placement, routing) = do_pnr(&nl, cli)?;
        sim::redstone::PostPnrSim::new(&nl, &celllib, &placement, &routing)?
    };
    if let Some((n, drop, out)) = faults {
        return sim::fault::campaign(&nl, &g, &progs, prog.cfg(), reset_cycles, n, drop, out);
    }
    g.track_toggles();
    let reports = prog.run_all(&mut sim::cpu_harness::GatePort(&mut g), &progs, reset_cycles)?;
    let is_flop: std::collections::HashSet<u32> =
        nl.cells.iter().filter(|c| c.cell_type.contains("DFF")).map(|c| c.id).collect();
    for (kind, flops) in [("flop outputs", true), ("gate outputs", false)] {
        let of_kind = |id: &u32| *id != u32::MAX && is_flop.contains(id) == flops;
        let seen: Vec<(String, u8)> = nl
            .nets
            .iter()
            .filter(|n| n.driver.as_ref().is_some_and(|(id, _)| of_kind(id)))
            .map(|n| (format!("net {} {}", n.id, n.name.as_deref().unwrap_or("")), g.toggles_of(n.id)))
            .collect();
        sim::cpu_program::toggle_summary(kind, &seen, prog.toggle_out.as_deref())?;
    }
    let pass = reports.iter().filter(|r| r.verdict == sim::cpu_program::Verdict::Pass).count();
    let cycles: u32 = reports.iter().map(|r| r.cycles).sum();
    println!("{} of {} programs pass, {} cycles", pass, progs.len(), cycles);
    if pass < progs.len() {
        println!("CHECK FAIL");
        run::exit(1);
    }
    println!("CHECK PASS: {} programs", pass);
    Ok(())
}

fn run_sim_cpu(
    netlist_path: &std::path::Path,
    reset_cycles: u32,
    cycles: u32,
    ideal: bool,
    wb: Option<(PathBuf, Option<PathBuf>, Option<PathBuf>)>,
    cli: &Cli,
) -> Result<()> {
    let json_str = std::fs::read_to_string(netlist_path)?;
    let nl = netlist::parse_yosys_json(&json_str)?;
    let celllib = celllib::CellLibrary::for_netlist(&nl);
    println!(
        "netlist '{}': {} cells, {} nets",
        nl.top_module,
        nl.cells.len(),
        nl.nets.len()
    );

    let mut cpu_sim = if ideal {
        println!("mode: ideal routing (netlist-level simulation, no PnR)");
        sim::redstone::PostPnrSim::new_ideal(&nl, &celllib)?
    } else {
        let (placement, routing) = do_pnr(&nl, cli)?;
        println!(
            "PnR: {} wires, {} failed nets",
            routing.wires.len(),
            routing.stats.failed_nets
        );
        sim::redstone::PostPnrSim::new(&nl, &celllib, &placement, &routing)?
    };

    if let Some((hex, exp, trace_out)) = wb {
        let exp = exp.ok_or_else(|| anyhow::anyhow!("--wb-program needs --wb-expect"))?;
        let prog = sim::wishbone_harness::Program::load(&hex, &exp)?;
        let t0 = std::time::Instant::now();
        let (r, _) = sim::wishbone_harness::run(
            &mut sim::cpu_harness::GatePort(&mut cpu_sim),
            &prog,
            reset_cycles,
            cycles,
        )?;
        println!("sim {:.1}s", t0.elapsed().as_secs_f64());
        clocked_cmds::wb_verdict(&r, trace_out.as_deref())?;
        if r.pass() {
            println!("CHECK PASS: wishbone program verified");
            return Ok(());
        }
        println!("CHECK FAIL");
        run::exit(1);
    }
    let report = sim::cpu_harness::run(&mut cpu_sim, reset_cycles, cycles)?;
    println!(
        "ran {} cycles, {} writes to 0x3fc, trap={}",
        report.cycles_run,
        report.writes_to_3fc.len(),
        report.trap
    );
    if let (Some(first), Some(last)) = (report.writes_to_3fc.first(), report.writes_to_3fc.last())
    {
        println!("write sequence: {:#x} .. {:#x}", first, last);
    }

    if report.pass() {
        println!("CHECK PASS: incrementing write sequence verified");
        Ok(())
    } else {
        println!("CHECK FAIL");
        run::exit(1);
    }
}

/// Settled vanilla schem (+ ports sidecar): export, load primed in MCHPRS,
/// settle, dump every block state. Returns (size, blocks, comparators).
pub(crate) fn write_settled(
    nl: &netlist::Netlist,
    celllib: &celllib::CellLibrary,
    placement: &placer::Placement,
    routing: &router::RoutingResult,
    out: &std::path::Path,
    settle_ticks: u32,
) -> Result<((i32, i32, i32), usize, usize)> {
    let raw = out.with_extension("raw.schem");
    export::export_schem(&raw, nl, celllib, placement, routing)?;
    sim::mc::settle_to_vanilla(&raw, out, settle_ticks)
}

/// `export-vanilla`: see the subcommand doc. All inputs are levers at 0.
fn run_export_vanilla(netlist_path: &std::path::Path, out: &std::path::Path, settle_ticks: u32, cli: &Cli) -> Result<()> {
    let nl = netlist::parse_yosys_json(&std::fs::read_to_string(netlist_path)?)?;
    let celllib = celllib::CellLibrary::for_netlist(&nl);
    let (placement, routing) = do_pnr(&nl, cli)?;
    let rep = drc::run_flow(&nl, &celllib, &placement, &routing);
    print!("{}", rep.summary());
    let hard = rep.hard();
    anyhow::ensure!(routing.stats.failed_nets == 0, "{} nets failed to route", routing.stats.failed_nets);
    if hard > 0 {
        println!("WARNING: {} HARD DRC violations (see above)", hard);
    }
    let (size, nblocks, ncmp) = write_settled(&nl, &celllib, &placement, &routing, out, settle_ticks)?;
    lvs::signoff(&nl, &celllib, out)?;
    // forceload: rectangles of 240 blocks a side, relative to the paste point (schem min
    // corner = ~ ~). Vanilla's per-command limit is 256 chunks, and 240 blocks are at most
    // 16 chunks wherever the paste point lies in its chunk (256 blocks from a point that is
    // not on a chunk border are 17, and the command fails)
    let mut f = String::from("# agni-pnr: force-load every chunk of the build. Run positioned at the paste
# point (the schematic's minimum corner): execute positioned X Y Z run function <ns>:<this>
");
    // index of the last chunk column on each axis (paste corner = chunk-aligned or not, +1 margin)
    let (cx, cz) = (size.0 / 16 + 1, size.2 / 16 + 1);
    let mut n = 0;
    for tz in (0..=cz).step_by(15) {
        for tx in (0..=cx).step_by(15) {
            let (x1, z1) = (tx * 16, tz * 16);
            let (x2, z2) = (((tx + 14).min(cx)) * 16 + 15, ((tz + 14).min(cz)) * 16 + 15);
            f += &format!("forceload add ~{} ~{} ~{} ~{}
", x1, z1, x2, z2);
            n += 1;
        }
    }
    let mcf = out.with_extension("forceload.mcfunction");
    std::fs::write(&mcf, f)?;
    println!(
        "wrote {} ({}x{}x{}, {} blocks, {} comparator entities, settled), {} ({} forceload commands, {} chunks), {}",
        out.display(), size.0, size.1, size.2, nblocks, ncmp, mcf.display(), n, (cx + 1) * (cz + 1),
        out.with_extension("ports.json").display()
    );
    println!("vanilla: paste with WorldEdit (//schem load, //paste), force-load the chunks, then flip the input levers; nothing needs a block update first");
    Ok(())
}

fn run_sim_mc(
    netlist_path: &std::path::Path,
    testbench_path: &std::path::Path,
    settle_ticks: u32,
    cli: &Cli,
) -> Result<()> {
    let json_str = std::fs::read_to_string(netlist_path)?;
    let nl = netlist::parse_yosys_json(&json_str)?;
    let celllib = celllib::CellLibrary::for_netlist(&nl);
    let schem_path = std::env::temp_dir().join(format!(
        "{}_{}_simmc.schem",
        nl.top_module.replace(|c: char| !c.is_alphanumeric(), "_"),
        cli.fabric
    ));
    let mut mc = if cli.fabric == "lattice" {
        let r = lattice_pnr(&nl, &celllib::CellLibrary::new(), cli)?;
        if !r.pf.converged {
            anyhow::bail!("lattice routing did not converge, refusing to simulate a broken schematic");
        }
        r.export(&schem_path)?;
        println!("exported {} for MCHPRS", schem_path.display());
        sim::mc::McSim::load(&schem_path)?
    } else {
        let (placement, routing) = do_pnr(&nl, cli)?;
        maybe_drc(&nl, &placement, &routing, cli);
        if routing.stats.failed_nets > 0 {
            anyhow::bail!(
                "{} nets failed to route, refusing to simulate a broken schematic",
                routing.stats.failed_nets
            );
        }
        let schem_origin = export::export_schem(&schem_path, &nl, &celllib, &placement, &routing)?;
        println!("exported {} for MCHPRS", schem_path.display());
        // AGNI_DUMP_ROUTES=<path>: text dump of every routed branch
        // ("W <net> x,y,z ...") and repeater ("R x,y,z <facing>") for diffing
        // two layouts of the same design.
        if let Some(dump) = config::get().diag.dump_routes.clone() {
            dump_routes(&dump, &nl, &placement, &routing)?;
        }
        let mc = sim::mc::McSim::load(&schem_path)?;
        lvs::signoff(&nl, &celllib, &lvs_target(&schem_path))?;
        let violations = sim::mc::verify_physical(&mc, &routing, schem_origin);
        if violations > 0 {
            println!("WARNING: {} physical violations in routed paths", violations);
        }
        mc
    };
    println!(
        "MCHPRS world loaded: {} inputs, {} outputs",
        mc.input_names().len(),
        mc.output_names().len()
    );

    let tb = sim::parse_test_vectors(testbench_path)?;
    let mut total = 0;
    let mut passed = 0;
    // pad lamps (export.output_lamps / input_lamps): wrong states, and which
    // lamps the vectors showed lit and dark
    let mut lamp_wrong = 0usize;
    let mut lamp_seen: std::collections::BTreeMap<String, (bool, bool)> = Default::default();

    for (i, tv) in tb.vectors.iter().enumerate() {
        let inputs: Vec<(&str, bool)> = tv.inputs.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        let expected: Vec<(&str, bool)> =
            tv.expected.iter().map(|(n, v)| (n.as_str(), *v)).collect();

        let (pass, results) =
            mc.run_test_vector(&inputs, &expected, tb.clock.as_deref(), settle_ticks)?;
        total += 1;
        if pass {
            passed += 1;
        }
        for (name, on, lit) in mc.lamp_states() {
            lamp_wrong += (on != lit) as usize;
            let e = lamp_seen.entry(name).or_insert((false, false));
            e.0 |= lit;
            e.1 |= !lit;
        }

        let status = if pass { "PASS" } else { "FAIL" };
        let in_str: Vec<String> = tv
            .inputs
            .iter()
            .map(|(n, v)| format!("{}={}", n, *v as u8))
            .collect();
        let out_str: Vec<String> = results
            .iter()
            .map(|(n, exp, act)| {
                if exp == act {
                    format!("{}={}", n, *act as u8)
                } else {
                    format!("{}={} (expected {})", n, *act as u8, *exp as u8)
                }
            })
            .collect();
        println!(
            "  [{}] #{}: {} -> {}",
            status,
            i,
            in_str.join(" "),
            out_str.join(" ")
        );
    }

    println!("{}", mc.burn.line("sim-mc run, interpreted engine"));
    println!("{}/{} passed (in MCHPRS)", passed, total);
    if !lamp_seen.is_empty() {
        let both = lamp_seen.values().filter(|v| v.0 && v.1).count();
        println!(
            "pad lamps: {} lamps, {} wrong states over {} vectors (a wrong lamp fails its vector); {} seen both lit and dark",
            lamp_seen.len(),
            lamp_wrong,
            total,
            both
        );
        run::metric("lamps", lamp_seen.len());
        run::metric("lamp_errors", lamp_wrong);
        run::metric("lamps_toggled", both);
    }
    run::metric("vectors", format!("{}/{}", passed, total));
    run::metric("burnouts", mc.burn.burnouts);
    if mc.burn.burnouts > 0 {
        println!("SIGN-OFF FAIL: VAN.BURN.2: {} torch turn-offs would burn out in vanilla", mc.burn.burnouts);
        run::exit(1);
    }
    if sim::mc::vanilla_parity() {
        let races = mc.races();
        println!("{} tick-order races (parity mode)", races.len());
        run::metric("races", races.len());
        for r in races.iter().take(20) {
            println!("  race at game tick {} ({:?}): {:?}", r.game_tick, r.priority, r.positions);
        }
        if !races.is_empty() {
            run::exit(1);
        }
    }
    if passed < total {
        run::exit(1);
    }
    Ok(())
}

fn run_test_vectors(post_pnr: &mut sim::redstone::PostPnrSim, tb: &sim::Testbench) -> Result<()> {
    let mut total = 0;
    let mut passed = 0;

    for (i, tv) in tb.vectors.iter().enumerate() {
        let inputs: Vec<(&str, bool)> = tv.inputs.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        let expected: Vec<(&str, bool)> =
            tv.expected.iter().map(|(n, v)| (n.as_str(), *v)).collect();

        let (pass, results) = post_pnr.run_test_vector(&inputs, &expected, tb.clock.as_deref())?;
        total += 1;
        if pass {
            passed += 1;
        }

        let status = if pass { "PASS" } else { "FAIL" };
        let in_str: Vec<String> = tv
            .inputs
            .iter()
            .map(|(n, v)| format!("{}={}", n, *v as u8))
            .collect();
        let out_str: Vec<String> = results
            .iter()
            .map(|(n, exp, act)| {
                if exp == act {
                    format!("{}={}", n, *act as u8)
                } else {
                    format!("{}={} (expected {})", n, *act as u8, *exp as u8)
                }
            })
            .collect();
        println!(
            "  [{}] #{}: {} -> {}",
            status,
            i,
            in_str.join(" "),
            out_str.join(" ")
        );
    }

    println!("{}/{} passed", passed, total);
    if passed < total {
        run::exit(1);
    }
    Ok(())
}

fn run_full_test(
    verilog_path: &std::path::Path,
    testbench_v: Option<&std::path::Path>,
    testbench_tv: Option<&std::path::Path>,
    cli: &Cli,
) -> Result<()> {
    let dir = verilog_path.parent().unwrap_or(std::path::Path::new("."));
    let stem = verilog_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("design");

    // 1. Pre-synth simulation
    if let Some(tb) = testbench_v {
        println!("=== Stage 1: Pre-synth simulation ===");
        let status = std::process::Command::new("iverilog")
            .args(["-o", &format!("{}/{}_pre", dir.display(), stem)])
            .arg(verilog_path)
            .arg(tb)
            .status()?;
        if !status.success() {
            anyhow::bail!("iverilog compilation failed");
        }
        let output = std::process::Command::new("vvp")
            .arg(format!("{}/{}_pre", dir.display(), stem))
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        print!("{}", stdout);
        if stdout.contains("FAIL") || !output.status.success() {
            anyhow::bail!("pre-synth simulation failed");
        }
    } else {
        println!("=== Stage 1: Pre-synth simulation (skipped, no --testbench-v) ===");
    }

    // 2. Synthesis
    println!("\n=== Stage 2: Synthesis ===");
    let synth_json = format!("{}/{}_synth.json", dir.display(), stem);
    let synth_v = format!("{}/{}_synth.v", dir.display(), stem);
    let yosys_cmd = format!(
        "read_verilog {}; synth -top {}; dfflegalize -cell $_DFF_P_ 01; abc -g AND,NAND,OR,NOR,XOR,MUX; clean; write_json {}; write_verilog -noattr {}",
        verilog_path.display(), stem, synth_json, synth_v
    );
    let status = std::process::Command::new("yosys")
        .args(["-p", &yosys_cmd])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if !status.success() {
        anyhow::bail!("yosys synthesis failed");
    }
    println!("synthesized -> {}", synth_json);

    // 3. Post-synth simulation
    if let Some(tb) = testbench_v {
        println!("\n=== Stage 3: Post-synth simulation ===");
        let status = std::process::Command::new("iverilog")
            .args(["-o", &format!("{}/{}_post", dir.display(), stem)])
            .arg(&synth_v)
            .arg(tb)
            .status()?;
        if !status.success() {
            anyhow::bail!("post-synth iverilog compilation failed");
        }
        let output = std::process::Command::new("vvp")
            .arg(format!("{}/{}_post", dir.display(), stem))
            .output()?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        print!("{}", stdout);
        if stdout.contains("FAIL") || !output.status.success() {
            anyhow::bail!("post-synth simulation failed");
        }
    } else {
        println!("\n=== Stage 3: Post-synth simulation (skipped) ===");
    }

    // 4. PNR
    println!("\n=== Stage 4: Place and Route ===");
    let json_str = std::fs::read_to_string(&synth_json)?;
    let nl = netlist::parse_yosys_json(&json_str)?;
    println!("netlist: {} cells, {} nets", nl.cells.len(), nl.nets.len());

    let celllib = celllib::CellLibrary::for_netlist(&nl);
    let (placement, routing) = do_pnr(&nl, cli)?;
    println!(
        "placed {} cells, routed {} wires ({} failed)",
        placement.cell_positions.len(),
        routing.wires.len(),
        routing.stats.failed_nets
    );

    let schem_path = format!("{}/{}.schem", dir.display(), stem);
    export::export_schem(
        std::path::Path::new(&schem_path),
        &nl,
        &celllib,
        &placement,
        &routing,
    )?;
    println!("wrote {}", schem_path);

    // 5. Post-PNR simulation
    if let Some(tb_path) = testbench_tv {
        println!("\n=== Stage 5: Post-PNR simulation ===");
        let tb = sim::parse_test_vectors(tb_path)?;
        let mut post_pnr = sim::redstone::PostPnrSim::new(&nl, &celllib, &placement, &routing)?;

        let failures = post_pnr.routing_failures();
        if !failures.is_empty() {
            println!(
                "  WARNING: {} nets with failed routes: {:?}",
                failures.len(),
                failures
            );
        }

        run_test_vectors(&mut post_pnr, &tb)?;
    } else {
        println!("\n=== Stage 5: Post-PNR simulation (skipped, no --testbench) ===");
    }

    println!("\n=== All stages complete ===");
    Ok(())
}
