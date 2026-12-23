//! Vanilla paste model: a settled export (`export-vanilla`) must work when
//! loaded WITHOUT the harness's priming pass, because vanilla never
//! re-evaluates a pasted region by itself. The plain export is checked the
//! same way to show why the settled one exists.

use super::mc::McSim;
use crate::celllib::CellLibrary;

fn run(schem: &std::path::Path, tb: &crate::sim::Testbench, primed: bool) -> (usize, usize) {
    let mut sim = if primed { McSim::load_primed(schem).unwrap() } else { McSim::load_unprimed(schem).unwrap() };
    // no initial settle: the first vector's lever flips are the only updates
    let (mut ok, mut n) = (0, 0);
    for tv in &tb.vectors {
        let inputs: Vec<(&str, bool)> = tv.inputs.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let exp: Vec<(&str, bool)> = tv.expected.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        let (pass, _) = sim.run_test_vector(&inputs, &exp, tb.clock.as_deref(), 128).unwrap();
        n += 1;
        ok += pass as usize;
    }
    assert_eq!(sim.burn.burnouts, 0, "{}", sim.burn.line("vanilla paste test"));
    (ok, n)
}

fn check(design: &str) {
    let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string(format!("examples/{design}_synth.json")).unwrap()).unwrap();
    let tb = crate::sim::parse_test_vectors(std::path::Path::new(&format!("examples/{design}.tv"))).unwrap();
    let lib = CellLibrary::for_netlist(&nl);
    let pl = crate::placer::place(&nl, &lib, &Default::default()).unwrap();
    let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
    assert_eq!(rt.stats.failed_nets, 0);
    let dir = std::env::temp_dir();
    let raw = dir.join(format!("agni_van_{design}.schem"));
    crate::export::export_schem(&raw, &nl, &lib, &pl, &rt).unwrap();
    let settled = dir.join(format!("agni_van_{design}_settled.schem"));
    crate::write_settled(&nl, &lib, &pl, &rt, &settled, 20000).unwrap();
    let (a, n) = run(&raw, &tb, true);
    let (b, _) = run(&settled, &tb, false);
    let (c, _) = run(&raw, &tb, false);
    println!("VANILLA| {design}: harness-primed raw {a}/{n}, unprimed settled {b}/{n}, unprimed raw {c}/{n}");
    assert_eq!(a, n);
    assert_eq!(b, n, "settled export must work with no priming (vanilla paste)");
}

#[test]
fn vanilla_paste_settled_xor() {
    check("xor_gate");
}

#[test]
fn vanilla_paste_settled_counter4() {
    check("counter4");
}

/// Torch-burnout windows (`signoff.burnout`): the engine hands the world from the
/// interpreted engine to redpiler and back mid-run, mid-cycle; the outputs must
/// equal a run on the interpreted engine alone, cycle by cycle.
#[test]
fn engine_switch_matches_interp() {
    use super::clocked::{Backend, Engine};
    let design = "counter4";
    let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string(format!("examples/{design}_synth.json")).unwrap()).unwrap();
    let tb = crate::sim::parse_test_vectors(std::path::Path::new(&format!("examples/{design}.tv"))).unwrap();
    let lib = CellLibrary::for_netlist(&nl);
    let pl = crate::placer::place(&nl, &lib, &Default::default()).unwrap();
    let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
    let schem = std::env::temp_dir().join("agni_switch_counter4_settled.schem");
    crate::write_settled(&nl, &lib, &pl, &rt, &schem, 20000).unwrap();
    let p = 60u64;
    let trace = |mut e: Engine| {
        e.set_clock("clk", p as u32, (p / 2) as u32, p);
        let mut outs = e.mc.output_names();
        outs.sort();
        let mut t = Vec::new();
        for k in 0..3 * tb.vectors.len() as u64 {
            let tv = &tb.vectors[k as usize % tb.vectors.len()];
            e.advance_to(k * p + 5).unwrap();
            for (n, v) in &tv.inputs {
                e.set_input(n, *v).unwrap();
            }
            e.advance_to((k + 1) * p - 1).unwrap();
            t.push(outs.iter().map(|o| e.read_output(o).unwrap()).collect::<Vec<_>>());
        }
        (t, e.compiles, e.interp_rt)
    };
    let (want, _, _) = trace(Engine::new(McSim::load(&schem).unwrap(), Backend::Interp).unwrap());
    let windows = vec![(0, 3 * p + 17), (7 * p + 31, 12 * p + 2), (20 * p, 21 * p)];
    let (got, compiles, irt) = trace(Engine::with_interp_windows(McSim::load(&schem).unwrap(), windows).unwrap());
    assert_eq!(compiles, 3, "one compile after each window");
    assert_eq!(irt, 3 * p + 17 + 5 * p - 29 + p);
    assert_eq!(got, want, "engine switches must not change the outputs");
    let (rp, _, _) = trace(Engine::new(McSim::load(&schem).unwrap(), Backend::Redpiler).unwrap());
    assert_eq!(rp, want);
}

/// A routed suite design as the settled schematic sign-off simulates.
fn routed(design: &str, tag: &str) -> std::path::PathBuf {
    let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string(format!("examples/{design}_synth.json")).unwrap()).unwrap();
    let lib = CellLibrary::for_netlist(&nl);
    let pl = crate::placer::place(&nl, &lib, &Default::default()).unwrap();
    let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
    let schem = std::env::temp_dir().join(format!("agni_{tag}_{design}_{}.schem", std::process::id()));
    crate::write_settled(&nl, &lib, &pl, &rt, &schem, 20000).unwrap();
    schem
}

/// Drive every input far faster than the design settles (the clock flips every
/// 2 rt, each data bit at random every other rt): glitch trains everywhere, and
/// torches past the vanilla limit. The burnout monitor, the outputs at the end
/// and whether the turn-offs came from redpiler's log.
fn hammer(mut e: super::clocked::Engine, steps: u64) -> (crate::sim::burnout::TorchMonitor, Vec<bool>, bool) {
    let mut ins = e.mc.input_names();
    ins.sort();
    let mut outs = e.mc.output_names();
    outs.sort();
    let mut level = vec![false; ins.len()];
    e.mc.burn.trace = Some(Vec::new());
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    for t in 0..steps {
        e.advance_to(t).unwrap();
        for (i, n) in ins.iter().enumerate() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // quiet stretches in between, so that windows also start and end on idle torches
            let flip = if t % 400 >= 300 {
                false
            } else if n == "clk" {
                t % 2 == 0
            } else {
                x & 1 == 0
            };
            if flip {
                level[i] = !level[i];
                e.set_input(n, level[i]).unwrap();
            }
        }
    }
    e.advance_to(steps).unwrap();
    let o = outs.iter().map(|o| e.read_output(o).unwrap()).collect();
    let log = e.torch_log_on();
    (e.mc.burn.clone(), o, log)
}

/// Where two turn-off lists part (for a failed comparison).
fn parted(got: &crate::sim::burnout::TorchMonitor, want: &crate::sim::burnout::TorchMonitor) -> String {
    let (a, b) = (got.trace.as_ref().unwrap(), want.trace.as_ref().unwrap());
    let i = a.iter().zip(b.iter()).position(|(x, y)| x != y).unwrap_or(a.len().min(b.len()));
    let cut = |v: &[((i32, i32, i32), u64)]| format!("{:?}", &v[i.saturating_sub(2).min(v.len())..(i + 6).min(v.len())]);
    format!("{} / {} turn-offs, they part at entry {}: log {} interp {}", a.len(), b.len(), i, cut(a), cut(b))
}

/// VAN.BURN.2 from redpiler's torch turn-off log (`Engine::with_torch_log`)
/// against the interpreted engine (`McSim::tick`), on routed designs driven
/// hard enough to burn torches: the same turn-offs at the same ticks (counts,
/// burnouts, the first burnout, the digest, every hot torch's worst window),
/// over the whole run and over windows that start and end mid-burst.
#[test]
fn torch_log_matches_interp() {
    use super::clocked::{Backend, Engine};
    let steps = 2400u64;
    let all = vec![(0, u64::MAX)];
    let windows = vec![(0, 217), (391, 1033), (1300, 1301), (1650, 2400)];
    let mut burned = 0;
    for design in ["counter4", "shift8", "adder4", "alu4"] {
        let schem = routed(design, "torchlog");
        let load = || McSim::load(&schem).unwrap();
        // every tick
        let (want, outs, _) = hammer(Engine::new(load(), Backend::Interp).unwrap(), steps);
        let (got, outs_log, log) = hammer(Engine::with_torch_log(load(), all.clone(), all.clone()).unwrap(), steps);
        assert!(log, "{design}: an agni world has no pistons, redpiler logs it");
        println!("TORCHLOG| {design}: {}", want.line("interpreted, every tick"));
        println!("TORCHLOG| {design}: {}", got.line("redpiler log, every tick"));
        assert!(want.offs > 500 && want.max_in_window >= 6, "{design}: the stimulus must work the torches hard: {}", want.line("interp"));
        burned += want.burnouts;
        assert!(got.same_as(&want), "{design}: {} vs {}; {}", got.line("log"), want.line("interp"), parted(&got, &want));
        assert_eq!((got.sig, &got.hot), (want.sig, &want.hot));
        // VAN.TICK.1: redpiler runs the scheduled ticks the interpreted engine has due, tick by tick
        println!("TORCHLOG| {design}: {}", want.sched.line("interpreted, every tick"));
        assert!(want.sched.rt == steps && want.sched.peak >= 4 && want.sched.total > want.offs, "{design}: {:?}", want.sched);
        assert_eq!(got.sched, want.sched, "{design}: scheduled ticks per redstone tick");
        assert_eq!(outs_log, outs, "{design}: the log must not change the run");
        // the same windows on both engines
        let (want, _, _) = hammer(Engine::with_interp_windows(load(), windows.clone()).unwrap(), steps);
        let (got, _, log) = hammer(Engine::with_torch_log(load(), windows.clone(), Vec::new()).unwrap(), steps);
        assert!(log);
        println!("TORCHLOG| {design}: {}", got.line("redpiler log, windows"));
        assert!(want.offs > 200, "{design} windows: {}", want.line("interp"));
        assert!(got.same_as(&want), "{design} windows: {} vs {}; {}", got.line("log"), want.line("interp"), parted(&got, &want));
        assert_eq!(got.sched, want.sched, "{design} windows: every tick is counted on either engine");
        // a lower limit (`signoff.burnout.limit`) is the monitor's, on either engine
        let five = |mut mc: McSim| {
            mc.burn.limit = 5;
            mc
        };
        let (want, _, _) = hammer(Engine::new(five(load()), Backend::Interp).unwrap(), steps);
        let (got, _, _) = hammer(Engine::with_torch_log(five(load()), all.clone(), all.clone()).unwrap(), steps);
        assert!(got.same_as(&want) && got.burnouts > 0, "{design} limit 5: {} vs {}", got.line("log"), want.line("interp"));
        let _ = std::fs::remove_file(&schem);
    }
    assert!(burned > 1000, "torches must burn at the vanilla limit too: {burned} burnouts");
}

/// A world redpiler cannot log exactly (a piston: pistons move and break
/// torches) falls back to the interpreted engine and still measures.
#[test]
fn torch_log_falls_back_to_interp() {
    use super::clocked::{Backend, Engine};
    use crate::celllib::Pos3;
    let dir = std::env::temp_dir().join(format!("agni_torchlog_fallback_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let raw = dir.join("piston.schem");
    let mut blocks: std::collections::HashMap<Pos3, String> = std::collections::HashMap::new();
    let wire = "minecraft:redstone_wire[east=side,north=side,south=side,west=side]";
    for x in 0..5 {
        for z in [0, 3] {
            blocks.insert(Pos3::new(x, 0, z), "minecraft:stone".into());
        }
    }
    // pad a, dust, a block with a torch on top, dust beside the torch
    blocks.insert(Pos3::new(0, 1, 0), wire.into());
    blocks.insert(Pos3::new(1, 1, 0), wire.into());
    blocks.insert(Pos3::new(2, 1, 0), "minecraft:stone".into());
    blocks.insert(Pos3::new(2, 2, 0), "minecraft:redstone_torch[lit=true]".into());
    blocks.insert(Pos3::new(3, 1, 0), "minecraft:stone".into());
    blocks.insert(Pos3::new(3, 2, 0), wire.into());
    // pad p beside a piston
    blocks.insert(Pos3::new(0, 1, 3), wire.into());
    blocks.insert(Pos3::new(1, 1, 3), "minecraft:piston[extended=false,facing=east]".into());
    crate::export::write_schem_full(&raw, &blocks, &[]).unwrap();
    std::fs::write(raw.with_extension("ports.json"), r#"{"inputs":{"a":[0,1,0],"p":[0,1,3]},"outputs":{"y":[3,2,0]},"clock_pins":[]}"#).unwrap();
    let pulses = |mut e: Engine| {
        for t in 0..200u64 {
            e.advance_to(t).unwrap();
            e.set_input("a", t % 4 < 2).unwrap();
        }
        e.advance_to(200).unwrap();
        (e.mc.burn.clone(), e.torch_log_on(), e.interp_rt)
    };
    let (want, _, _) = pulses(Engine::new(McSim::load_primed(&raw).unwrap(), Backend::Interp).unwrap());
    assert!(want.offs >= 40 && want.burnouts > 0, "{}", want.line("interp"));
    // every tick: the fallback is the whole run interpreted
    let all = vec![(0, u64::MAX)];
    let (got, log, irt) = pulses(Engine::with_torch_log(McSim::load_primed(&raw).unwrap(), all.clone(), all).unwrap());
    assert!(!log && irt == 200, "a piston world is not logged: log {log}, {irt} rt interpreted");
    assert!(got.same_as(&want), "{} vs {}", got.line("fallback"), want.line("interp"));
    // windows: the fallback interprets the fallback windows only
    let w = vec![(40, 100)];
    let (want, _, _) = pulses(Engine::with_interp_windows(McSim::load_primed(&raw).unwrap(), w.clone()).unwrap());
    let (got, log, irt) = pulses(Engine::with_torch_log(McSim::load_primed(&raw).unwrap(), vec![(0, u64::MAX)], w).unwrap());
    assert!(!log && irt == 60, "log {log}, {irt} rt interpreted");
    assert!(got.same_as(&want) && got.offs >= 10 && got.offs < 40, "{} vs {}", got.line("fallback window"), want.line("interp window"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same in vanilla parity mode (`signoff.parity`, `signoff.engine: mchprs-fork-vanilla`):
/// torches burn out in the world itself and come back 80 rt later, and the log still equals the
/// interpreted engine, as do the outputs and the scheduled ticks.
#[test]
fn torch_log_matches_interp_in_parity_mode() {
    use super::clocked::{Backend, Engine};
    let steps = 2400u64;
    let all = vec![(0, u64::MAX)];
    let mut burned = 0;
    for design in ["counter4", "adder4", "alu4"] {
        let schem = routed(design, "torchlog_parity");
        let load = |on: bool| {
            let mut mc = McSim::load(&schem).unwrap();
            if on {
                mc.world.redstone.parity = mchprs_world::Parity::VANILLA;
            }
            mc
        };
        let (want, outs, _) = hammer(Engine::new(load(true), Backend::Interp).unwrap(), steps);
        let (got, outs_log, log) = hammer(Engine::with_torch_log(load(true), all.clone(), all.clone()).unwrap(), steps);
        println!("TORCHLOG| {design} parity: {}", want.line("interpreted, every tick"));
        println!("TORCHLOG| {design} parity: {}", got.line("redpiler log, every tick"));
        assert!(log, "{design}");
        assert!(got.same_as(&want), "{design}: {} vs {}; {}", got.line("log"), want.line("interp"), parted(&got, &want));
        assert_eq!(got.sched, want.sched, "{design}: scheduled ticks per redstone tick");
        assert_eq!(outs_log, outs, "{design}: outputs at the end");
        // a torch that burnt out stays off for 80 rt: no torch passes the limit in the world
        assert!(want.max_in_window <= 8, "{design}: {}", want.line("interp"));
        burned += want.burnouts;
        let _ = std::fs::remove_file(&schem);
    }
    assert!(burned > 10, "torches must burn out in the world for this test: {burned}");
}

/// `McSim::stale_ticks`: nothing in the settled world a sign-off loads, something in the raw
/// export (all torches lit, all dust at 0) and in a world with a torch flipped by hand.
#[test]
fn stale_ticks_finds_an_unsettled_world() {
    use mchprs_blocks::blocks::Block;
    use mchprs_world::World;
    for design in ["counter4", "alu4"] {
        let schem = routed(design, "stale");
        let mut mc = McSim::load(&schem).unwrap();
        assert_eq!(mc.stale_ticks(), 0, "{design}: settled");
        assert!(mc.world.to_be_ticked.is_empty(), "the check runs on a copy");
        let at = mchprs_blocks::BlockPos::new;
        let (first, last) = (at(0, 0, 0), at(mc.world.x_size * 16 - 1, mc.world.y_size * 16 - 1, mc.world.z_size * 16 - 1));
        let mut torch = None;
        mchprs_world::for_each_block_optimized(&mc.world, first, last, |p| {
            match mc.world.get_block(p) {
                Block::RedstoneTorch { lit } => _ = torch.get_or_insert((p, Block::RedstoneTorch { lit: !lit })),
                Block::RedstoneWallTorch { lit, facing } => _ = torch.get_or_insert((p, Block::RedstoneWallTorch { lit: !lit, facing })),
                _ => {}
            }
        });
        let (p, flipped) = torch.expect("a torch");
        mc.world.set_block(p, flipped);
        assert!(mc.stale_ticks() > 0, "{design}: a torch against its input");
        let _ = std::fs::remove_file(&schem);
    }
    let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string("examples/counter4_synth.json").unwrap()).unwrap();
    let lib = CellLibrary::for_netlist(&nl);
    let pl = crate::placer::place(&nl, &lib, &Default::default()).unwrap();
    let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
    let raw = std::env::temp_dir().join(format!("agni_stale_raw_{}.schem", std::process::id()));
    crate::export::export_schem(&raw, &nl, &lib, &pl, &rt).unwrap();
    assert!(McSim::load_unprimed(&raw).unwrap().stale_ticks() > 0, "a raw export is not settled");
    let _ = std::fs::remove_file(&raw);
}

/// The output sample of a run with pad lamps (`Engine::advance_to_sample`, which stops 2 rt and
/// 1 rt early to read the pads) ticks through the log like `advance_to`: every tick is logged,
/// the turn-offs and the lamp checks equal the interpreted engine's. Scheduled ticks are the one
/// count that may differ here: a lit lamp without power asks for a tick at every block update on
/// the interpreted engine and at every input change on redpiler.
#[test]
fn torch_log_runs_inside_the_lamp_sample() {
    use super::clocked::{Backend, Engine};
    use crate::celllib::Pos3;
    let dir = std::env::temp_dir().join(format!("agni_torchlog_lamp_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let raw = dir.join("lamp.schem");
    let wire = "minecraft:redstone_wire[east=side,north=side,south=side,west=side]";
    let mut blocks: std::collections::HashMap<Pos3, String> = std::collections::HashMap::new();
    // pad a, dust, a block with a torch on top, dust, pad y on a lamp
    for x in 0..2 {
        blocks.insert(Pos3::new(x, 0, 0), "minecraft:stone".into());
        blocks.insert(Pos3::new(x, 1, 0), wire.into());
    }
    blocks.insert(Pos3::new(2, 1, 0), "minecraft:stone".into());
    blocks.insert(Pos3::new(2, 2, 0), "minecraft:redstone_torch[lit=true]".into());
    for x in 3..7 {
        blocks.insert(Pos3::new(x, 1, 0), "minecraft:stone".into());
        blocks.insert(Pos3::new(x, 2, 0), wire.into());
    }
    blocks.insert(Pos3::new(5, 1, 0), "minecraft:redstone_lamp[lit=false]".into());
    crate::export::write_schem_full(&raw, &blocks, &[]).unwrap();
    std::fs::write(
        raw.with_extension("ports.json"),
        r#"{"inputs":{"a":[0,1,0]},"outputs":{"y":[5,2,0]},"clock_pins":[],"lamps":{"y":[5,1,0]}}"#,
    )
    .unwrap();
    let run = |mut e: Engine| {
        let (mut x, mut level) = (0x9e37_79b9_7f4a_7c15u64, false);
        for k in 0..400u64 {
            // two edges per 5 rt, then the sample, 1 rt before the next inputs
            for t in [5 * k, 5 * k + 1] {
                e.advance_to(t).unwrap();
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                level ^= x & 3 != 0;
                e.set_input("a", level).unwrap();
            }
            e.advance_to_sample(5 * k + 4).unwrap();
        }
        e
    };
    let load = || McSim::load(&raw).unwrap();
    let all = vec![(0, u64::MAX)];
    let want = run(Engine::new(load(), Backend::Interp).unwrap());
    let got = run(Engine::with_torch_log(load(), all.clone(), all).unwrap());
    assert!(got.torch_log_on() && got.logged_rt == got.now && got.now == 1999, "{} of {} rt logged", got.logged_rt, got.now);
    let (w, g) = (&want.mc.burn, &got.mc.burn);
    println!("TORCHLOG| lamp: {}; {}", w.line("interpreted"), w.sched.line("interpreted"));
    println!("TORCHLOG| lamp: {}; {}", g.line("log"), g.sched.line("log"));
    assert!(w.offs > 100, "{}", w.line("interpreted"));
    assert!(g.same_as(w), "{} vs {}", g.line("log"), w.line("interpreted"));
    let l = |e: &Engine| (e.mc.lamps.samples, e.mc.lamps.checks, e.mc.lamps.wrong_n, e.mc.lamps.toggled());
    assert_eq!(l(&got), l(&want));
    assert_eq!((got.mc.lamps.samples, got.mc.lamps.wrong_n, got.mc.lamps.toggled()), (400, 0, 1));
    assert!(g.sched.rt == w.sched.rt && g.sched.total <= w.sched.total, "{:?} vs {:?}", g.sched, w.sched);
    let _ = std::fs::remove_dir_all(&dir);
}
