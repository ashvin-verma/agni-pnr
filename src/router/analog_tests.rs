//! Analog nets (`Netlist::analog_nets`): routed with no repeaters inside a
//! dust budget, with the router's predicted sink strength checked against
//! the real engine (MCHPRS) and the DRC's independent propagation.

use crate::celllib::CellLibrary;
use crate::sim::mc::McSim;

/// a -> NOT -> y, where y carries the `agni_analog` attribute with dust
/// budget `budget`. (A second output port on the same net lands 16 blocks
/// from the driver on the I/O row, beyond any analog budget.)
fn netlist(budget: u32) -> String {
    format!(
        r#"{{"modules":{{"ana":{{
  "ports":{{"a":{{"direction":"input","bits":[2]}},
            "y":{{"direction":"output","bits":[3]}}}},
  "cells":{{"n0":{{"type":"$_NOT_","parameters":{{}},
     "port_directions":{{"A":"input","Y":"output"}},
     "connections":{{"A":[2],"Y":[3]}}}}}},
  "netnames":{{"a":{{"bits":[2]}},
               "y":{{"bits":[3],"attributes":{{"agni_analog":"{:032b}"}}}}}}
}}}}}}"#,
        budget
    )
}

#[test]
fn analog_net_exact_strength_in_mchprs() {
    let nl = crate::netlist::parse_yosys_json(&netlist(14)).unwrap();
    assert_eq!(nl.analog_nets.len(), 1, "agni_analog attribute parsed");
    assert_eq!(nl.analog_nets[&3].max_len, 14);
    let lib = CellLibrary::for_netlist(&nl);
    let cli = crate::Cli {
        command: None,
        netlist: None,
        output: "unused.schem".into(),
        max_chunks_x: 4,
        max_chunks_z: 4,
        routing_layers: 8,
        anneal: false,
        anneal_temp: 1000.0,
        anneal_cooling: 0.995,
        fabric: "maze".into(),
        placement_init: None,
        refine_temp: 0.5,
        drc: true,
        config: Vec::new(),
        sets: Vec::new(),
        run_dir: None,
    };
    let rc = crate::router::RouterConfig { routing_layers: 8, ..Default::default() };
    let (pl, rt) = crate::pnr_best_spacing(&nl, &lib, &cli, true, &rc).unwrap();
    for w in rt.wires.iter().filter(|w| w.net_id == 3) {
        println!("ANALOG| wire {:?}", w.path);
    }
    println!("ANALOG| ports {:?} cells {:?} failed {}", pl.port_positions, pl.cell_positions, rt.stats.failed_nets);
    assert_eq!(rt.stats.failed_nets, 0);
    assert!(rt.violations.is_empty(), "router violations: {:?}", rt.violations);
    let on_net: Vec<_> = rt
        .repeaters
        .iter()
        .filter(|r| rt.wires.iter().any(|w| w.net_id == 3 && w.path.contains(&r.pos)))
        .collect();
    assert!(on_net.is_empty(), "repeater on the analog net: {:?}", on_net);
    assert_eq!(rt.analog.len(), 1, "one prediction per sink: {:?}", rt.analog);

    let drc = crate::drc::run_flow(&nl, &lib, &pl, &rt);
    for r in ["ANA.REP.1", "ANA.LEN.1", "ANA.STR.1"] {
        assert_eq!(drc.count(r), 0, "{}\n{}", r, drc.summary());
    }
    assert_eq!(drc.hard(), 0, "{}", drc.summary());

    let schem = std::env::temp_dir().join("agni_analog_test.schem");
    let origin = crate::export::export_schem(&schem, &nl, &lib, &pl, &rt).unwrap();
    let _ = origin;
    let mut sim = McSim::load(&schem).unwrap();
    for (a_in, inverted_high) in [(false, true), (true, false), (false, true)] {
        sim.set_input("a", a_in).unwrap();
        sim.settle(64);
        for (port, pos) in [("y", pl.port_positions["y"])] {
            let want = rt.analog.iter().find(|x| x.sink == pos).unwrap().strength;
            let got = sim.read_output(port).unwrap() as i32;
            println!("ANALOG| a={} {} at {:?}: predicted {} measured {}", a_in as u8, port, pos, want, got);
            assert_eq!(got, if inverted_high { want } else { 0 }, "{} exact strength", port);
        }
    }
    let lens: Vec<i32> = rt.analog.iter().map(|x| 15 - x.strength).collect();
    assert!(lens.iter().all(|&l| l <= 14), "{:?}", lens);
}

#[test]
fn analog_budget_too_small_fails_instead_of_repeating() {
    // a budget of 2 dust blocks cannot reach the I/O row: the router must
    // fail the net, never insert a repeater
    let nl = crate::netlist::parse_yosys_json(&netlist(2)).unwrap();
    assert_eq!(nl.analog_nets[&3].max_len, 2);
    let lib = CellLibrary::for_netlist(&nl);
    let pl = crate::placer::place(&nl, &lib, &Default::default()).unwrap();
    let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
    let reps_on_net = rt.repeaters.iter().filter(|r| rt.wires.iter().any(|w| w.net_id == 3 && w.path.contains(&r.pos))).count();
    assert_eq!(reps_on_net, 0);
    assert!(rt.stats.failed_nets > 0 || rt.analog.iter().all(|x| 15 - x.strength <= 2));
}
