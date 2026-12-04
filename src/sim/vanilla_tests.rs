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
