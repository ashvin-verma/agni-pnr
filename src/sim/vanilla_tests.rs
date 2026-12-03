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
