//! Tape bank, flow side, without the built macro: lowering of the
//! `agni_tape_bank` black box (image read by the lowering), the gate model
//! against the RTL's vectors, the two rows in the lockstep plan, the inner
//! path in the STA. The macro itself is proven in `celllib::bank`.
use crate::celllib::bank::{BankSpec, BankTiming};
use crate::celllib::mem::RfTiming;
use crate::celllib::CellLibrary;
use crate::netlist::{self, tape};
use crate::sim::clocked::StaReport;
use crate::sim::lockstep::{PinMap, PinRef, StatePlan, STATE_GUARD};
use crate::sim::redstone::PostPnrSim;
use std::collections::HashMap;

const DESIGN: &str = "examples/tape/tapesum_synth.json";

/// Made-up numbers of a slow bank: a long inner path and a first row that is
/// ready only just before the next fall, the hard case for the windows.
fn timing() -> BankTiming {
    BankTiming {
        rf: RfTiming { access: 49, setup: 4, hold: 10, min_high: 25 },
        d_min: 12,
        row1_ready: 228,
        row1_min: 44,
        out_open: 7,
        out_close: 10,
        period_floor: 221,
        out_hold: 20,
        tick_peak: 128,
    }
}

fn image_lane(lane: usize) -> Vec<u64> {
    std::fs::read_to_string("examples/tape/tapesum.hex")
        .unwrap()
        .split_whitespace()
        .map(|w| u64::from_str_radix(w, 16).unwrap() >> (4 * lane) & 15)
        .collect()
}

#[test]
fn tape_lowering_reads_the_image() {
    let nl = netlist::load(DESIGN).unwrap();
    let banks: Vec<_> = nl.cells.iter().filter(|c| c.cell_type.starts_with(tape::PREFIX)).collect();
    assert_eq!(banks.len(), 4, "two lanes of a 64-word bank and a 32-word last bank");
    assert!(nl.cells.iter().all(|c| c.cell_type != tape::MODULE));
    let (mut full, mut last) = (0, 0);
    for c in &banks {
        let n = tape::parse_name(&c.cell_type).unwrap_or_else(|| panic!("name {}", c.cell_type));
        assert_eq!((n.bits, n.latency), (4, 2), "{}", c.cell_type);
        // which lane and bank: the instance name says
        let lane = if c.name.contains("g_lane[1]") { 1 } else { 0 };
        let offset = if c.name.contains("g_bank[1]") { 64 } else { 0 };
        assert_eq!(n.depth, if offset == 0 { 64 } else { 32 }, "{}", c.name);
        if offset == 0 { full += 1 } else { last += 1 }
        let words = crate::celllib::rom::contents_from_init(&c.parameters["INIT"], n.depth, 4);
        assert_eq!(words, image_lane(lane)[offset..offset + n.depth], "{}: words differ from the image", c.name);
        assert_eq!(c.cell_type, tape::cell_type(n.depth, 4, 2, crate::celllib::rom::contents_hash(&c.parameters["INIT"])));
        let pins = tape::addr_bits(n.depth);
        for p in ["C".to_string(), "EN".to_string()]
            .into_iter()
            .chain((0..pins).map(|i| format!("A[{}]", i)))
            .chain((0..4).map(|b| format!("D[{}]", b)))
        {
            assert_eq!(c.connections.get(&p).map(|v| v.len()), Some(1), "{} pin {}", c.name, p);
        }
        assert_eq!(c.connections.len(), 2 + pins + 4, "{}", c.name);
        // D bits are driven by the bank, its inputs are sinks
        let d0 = c.connections["D[0]"][0];
        assert_eq!(nl.nets.iter().find(|x| x.id == d0).unwrap().driver.as_ref().map(|d| d.0), Some(c.id));
        assert!(c.parameters["IMAGE"].replace('\\', "/").ends_with("examples/tape/tapesum.hex"));
    }
    assert_eq!((full, last), (2, 2));
    // the two lanes hold different words: different macros
    let types: std::collections::HashSet<_> = banks.iter().map(|c| c.cell_type.clone()).collect();
    assert_eq!(types.len(), 4);
    // without the file's place a relative image cannot be found
    let text = std::fs::read_to_string(DESIGN).unwrap();
    let e = netlist::parse_yosys_json(&text).err().expect("no path, relative image").to_string();
    let e = format!("{:#}", netlist::parse_yosys_json(&text).err().unwrap()) + &e;
    assert!(e.contains("relative"), "{}", e);
    // a netlist somewhere else does not find the image
    let e = format!("{:#}", netlist::parse_yosys_json_at(&text, "examples/rom/tapesum_synth.json").err().unwrap());
    assert!(e.contains("tapesum.hex"), "{}", e);
    // designs without a tape bank are read as before, with or without the path
    let rom = "examples/rom/romseq_synth.json";
    let (a, b) = (netlist::load(rom).unwrap(), netlist::parse_yosys_json(&std::fs::read_to_string(rom).unwrap()).unwrap());
    let key = |n: &netlist::Netlist| n.cells.iter().map(|c| (c.name.clone(), c.cell_type.clone())).collect::<Vec<_>>();
    assert_eq!(key(&a), key(&b));
}

/// `read_verilog -defer` (as the transformer's scripts do): every bank is a
/// module of its own, `$paramod$...\\agni_tape_bank`, and the parameters are
/// the module's.
#[test]
fn tape_lowering_takes_derived_modules() {
    let text = std::fs::read_to_string(DESIGN).unwrap();
    let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let mut derived = Vec::new();
    for (i, c) in v["modules"]["tapesum"]["cells"].as_object_mut().unwrap().values_mut().enumerate() {
        if c["type"] == tape::MODULE {
            let name = format!("$paramod$28f63c32eb1e1be5{:04}\\agni_tape_bank", i);
            derived.push((name.clone(), c["parameters"].take()));
            c["type"] = name.into();
            c["parameters"] = serde_json::json!({});
        }
    }
    assert_eq!(derived.len(), 4);
    for (name, p) in derived {
        v["modules"][name] = serde_json::json!({ "parameter_default_values": p, "ports": {}, "cells": {}, "netnames": {} });
    }
    let key = |n: &netlist::Netlist| n.cells.iter().map(|c| (c.name.clone(), c.cell_type.clone(), c.parameters.get("INIT").cloned())).collect::<Vec<_>>();
    let (a, b) = (netlist::load(DESIGN).unwrap(), netlist::parse_yosys_json_at(&v.to_string(), DESIGN).unwrap());
    assert_eq!(key(&a), key(&b));
    assert!(tape::is_module("$paramod\\agni_tape_bank\\WIDTH=s32'00000100") && !tape::is_module("agni_tape") && !tape::is_module("$paramod$12\\agni_tape"));
}

#[test]
fn tape_lowering_rejects_what_the_macro_cannot_do() {
    let text = std::fs::read_to_string(DESIGN).unwrap();
    let bin = |v: u32| format!("{:032b}", v);
    let with = |param: &str, from: u32, to: u32| text.replace(&format!("\"{}\": \"{}\"", param, bin(from)), &format!("\"{}\": \"{}\"", param, bin(to)));
    let err = |t: String| format!("{:#}", netlist::parse_yosys_json_at(&t, DESIGN).err().expect("must be rejected"));
    assert!(err(with("LATENCY", 2, 3)).contains("LATENCY 3"));
    assert!(err(with("LINES", 96, 97)).contains("LINES = 97"));
    assert!(err(with("LINE_BITS", 8, 6)).contains("LINE_BITS"));
    assert!(err(with("WIDTH", 4, 5)).contains("WIDTH"), "port widths no longer match");
    // a 16-word bank has fewer address pins than the macro
    assert!(err(with("DEPTH", 32, 16)).contains("DEPTH 16"));
}

#[test]
fn tape_shape_choice() {
    let pick = |depth, lat, forced, target| CellLibrary::tape_shape_for(depth, 32, lat, 12, false, forced, target, 1.10).unwrap();
    let s = |slots, stacks, planes, latency| BankSpec { bits: 32, slots, stacks, planes, latency, tier: 12, early: false };
    // the default bank: 7 planes of 16 stacks of 32 words
    let (dense, fast) = (s(32, 16, 7, 2), s(16, 32, 7, 2));
    let need = |b: &BankSpec| (crate::celllib::bank::floor_of(b) as f64 * 1.10).ceil() as u32;
    let (nd, nf) = (need(&dense), need(&fast));
    assert!(nf < nd && nd < 200, "sign-off floors {} and {} rt", nd, nf);
    assert_eq!(pick(3584, 2, None, None), dense);
    assert_eq!(pick(3584, 2, None, Some(263)), dense);
    assert_eq!(pick(3584, 2, None, Some(nd)), dense);
    // a faster target: 16 words per plane
    assert_eq!(pick(3584, 2, None, Some(nd - 1)), fast);
    // no shape meets it: the one with the lower floor
    assert_eq!(pick(3584, 2, None, Some(nf - 1)), fast);
    // too deep for 16 words per plane: the dense one, whatever the target
    assert_eq!(pick(7168, 2, None, Some(50)), s(32, 32, 7, 2));
    // forced, and the bank without an output row
    assert_eq!(pick(3584, 2, Some(16), None), fast);
    assert_eq!(pick(3584, 2, Some(32), Some(100)), dense);
    assert_eq!(pick(1792, 1, None, None), s(16, 16, 7, 1));
    assert_eq!(pick(1792, 1, Some(32), None), s(32, 8, 7, 1));
    // the netlist's address pins (clog2 depth) are the macro's for every depth the lowering takes
    for depth in tape::MIN_DEPTH..=tape::MAX_DEPTH {
        for slots in [16, 32] {
            // 16 words per plane: at most 32 stacks, 3,584 words
            if slots == 16 && depth > 7 << 9 {
                continue;
            }
            let sp = CellLibrary::tape_shape_for(depth, 32, 2, 12, false, Some(slots), None, 1.10).unwrap();
            assert!(sp.words() >= depth && sp.planes <= 7, "{} {:?}", depth, sp);
            assert_eq!(sp.abits() as usize, tape::addr_bits(depth), "{} words, {} per plane: {:?}", depth, slots, sp);
        }
    }
}

/// Step the gate model through the RTL's vectors; the number that fail.
fn run_vectors(nl: &netlist::Netlist, lib: &CellLibrary) -> (usize, usize) {
    let tb = crate::sim::parse_test_vectors(std::path::Path::new("examples/tape/tapesum.tv")).unwrap();
    let mut g = PostPnrSim::new_ideal(nl, lib).unwrap();
    let clock = tb.clock.clone().unwrap();
    let mut bad = 0;
    let mut rows_prev: Vec<(u32, u64, u64)> = g.tape_rows();
    for v in &tb.vectors {
        let ins: Vec<(&str, bool)> = v.inputs.iter().map(|(n, b)| (n.as_str(), *b)).collect();
        let exp: Vec<(&str, bool)> = v.expected.iter().map(|(n, b)| (n.as_str(), *b)).collect();
        let (ok, _) = g.run_test_vector(&ins, &exp, Some(&clock)).unwrap();
        bad += !ok as usize;
        // the output row is the first row of the clock before
        let rows = g.tape_rows();
        for (now, was) in rows.iter().zip(&rows_prev) {
            assert_eq!(now.2, was.1, "output row of cell {}", now.0);
        }
        rows_prev = rows;
    }
    (bad, tb.vectors.len())
}

#[test]
fn tape_gate_model_matches_the_rtl() {
    let nl = netlist::load(DESIGN).unwrap();
    let lib = CellLibrary::with_fake_tapes(&nl, timing());
    lib.check_netlist(&nl).unwrap();
    assert!(lib.dff_fall && lib.macros.len() == 4);
    assert_eq!((lib.macro_period_floor(), lib.macro_min_high()), (221, 25));
    let t0 = nl.cells.iter().find(|c| c.cell_type.starts_with(tape::PREFIX)).unwrap();
    assert_eq!((lib.macro_out_min(&t0.cell_type), lib.macro_tick_peak(&t0.cell_type)), (12, 128));
    assert_eq!(lib.capture_pins(&t0.cell_type).unwrap().iter().filter(|p| p.0 == "EN" && (p.1, p.2) == (4, 10)).count(), 1);
    // 238 vectors: a pass with a hold, a rewind, a pass with gaps, both banks of both lanes
    let (bad, n) = run_vectors(&nl, &lib);
    assert_eq!((bad, n), (0, 238), "gate model against examples/tape/tapesum.tv");
    // the vectors see the contents, the enable and the output row:
    // one wrong word in one bank
    let mut wrong = CellLibrary::with_fake_tapes(&nl, timing());
    let k = t0.cell_type.clone();
    let poke = |lib: &mut CellLibrary, f: &dyn Fn(&mut crate::celllib::bank::BankMeta)| {
        let m = lib.macros.get_mut(&k).unwrap();
        let crate::celllib::mem::MacroKind::Tape(meta, bt) = &m.kind else { panic!() };
        let mut meta = (**meta).clone();
        f(&mut meta);
        m.kind = crate::celllib::mem::MacroKind::Tape(std::sync::Arc::new(meta), *bt);
    };
    poke(&mut wrong, &|m| m.data[9] ^= 1);
    assert!(run_vectors_no_rows(&nl, &wrong) > 0, "a wrong word must show");
    // a bank without its output row in a LATENCY 2 design
    let mut wrong = CellLibrary::with_fake_tapes(&nl, timing());
    poke(&mut wrong, &|m| m.spec.latency = 1);
    assert!(run_vectors_no_rows(&nl, &wrong) > 0, "the output row must show");
}

fn run_vectors_no_rows(nl: &netlist::Netlist, lib: &CellLibrary) -> usize {
    let tb = crate::sim::parse_test_vectors(std::path::Path::new("examples/tape/tapesum.tv")).unwrap();
    let mut g = PostPnrSim::new_ideal(nl, lib).unwrap();
    let clock = tb.clock.clone().unwrap();
    tb.vectors
        .iter()
        .filter(|v| {
            let ins: Vec<(&str, bool)> = v.inputs.iter().map(|(n, b)| (n.as_str(), *b)).collect();
            let exp: Vec<(&str, bool)> = v.expected.iter().map(|(n, b)| (n.as_str(), *b)).collect();
            !g.run_test_vector(&ins, &exp, Some(&clock)).unwrap().0
        })
        .count()
}

#[test]
fn tape_inner_path_is_in_the_period() {
    // a design whose own paths need 150 rt, with a tape bank whose inner path is 221 rt
    let mut st = StaReport { reg2reg: 130, launch: 20, clk2out: 30, in2reg: 5, macro_access: 49, ..Default::default() };
    let own = st.suggested_cpu_period(8);
    assert_eq!((own, st.suggested_period()), (150, 150));
    assert_eq!(st.macro_floor_note(own), "");
    st.check_macro_floor(1, 1.10).unwrap();
    st.macro_floor = 221;
    assert_eq!((st.suggested_cpu_period(8), st.suggested_period()), (221, 221));
    assert!(st.macro_floor_note(221).contains("221 = the raw period"), "{}", st.macro_floor_note(221));
    // 221 x 1.10 = 243.1 -> 244 rt
    st.check_macro_floor(244, 1.10).unwrap();
    let e = st.check_macro_floor(243, 1.10).unwrap_err().to_string();
    assert!(e.starts_with("SIGN-OFF FAIL") && e.contains("221 rt raw x margin 1.1 = 244 rt"), "{}", e);
    // not binding: listed, the design's own path sets the period
    st.reg2reg = 300;
    assert_eq!(st.suggested_cpu_period(8), 320);
    assert_eq!(st.macro_floor_note(320), ", tape first row to output row 221");
    st.reg2reg = 130;

    // the sign-off plan: the published period covers it, a period by hand below it fails
    use clap::Parser;
    let clk = |extra: &[&str]| {
        let args = ["agni-pnr", "sim-cpu-mc", "--netlist", "n.json"].iter().chain(extra).map(|s| s.to_string());
        let Some(crate::Commands::SimCpuMc(a)) = crate::Cli::try_parse_from(args).unwrap().command else { panic!() };
        a.clk
    };
    let plan = crate::clocked_cmds::clock_plan(&st, 8, &clk(&["--sta"]), false).unwrap();
    assert_eq!(plan.period, 244);
    let e = crate::clocked_cmds::clock_plan(&st, 8, &clk(&["--period-rt", "230"]), false).err().expect("230 < 244").to_string();
    assert!(e.contains("SIGN-OFF FAIL"), "{}", e);
    assert_eq!(crate::clocked_cmds::clock_plan(&st, 8, &clk(&["--period-rt", "260"]), false).unwrap().period, 260);
    st.macro_floor = 0;
    // (150 x 1.10 in floating point is a hair above 165)
    assert_eq!(crate::clocked_cmds::clock_plan(&st, 8, &clk(&["--sta"]), false).unwrap().period, (150f64 * 1.10).ceil() as u32);
}

/// Pins by hand for the lockstep plan: every sequential cell's outputs and
/// every bank's first row; the banks' clock arrives `ca_bank` rt after the
/// lever, the flops' 3 rt after it. Returns (pins, clock arrivals, flops, banks).
fn hand_pins(nl: &netlist::Netlist, lib: &CellLibrary, ca_bank: i32) -> (PinMap, HashMap<u32, i32>, usize, usize) {
    let mut pins = PinMap {
        inputs: HashMap::new(),
        outputs: HashMap::new(),
        cells: HashMap::new(),
        net_names: HashMap::new(),
        ports: Vec::new(),
        paths: HashMap::new(),
        origin: crate::celllib::Pos3::new(0, 0, 0),
        mems: Vec::new(),
        tapes: Vec::new(),
    };
    let mut clk_arr = HashMap::new();
    let (mut flops, mut banks) = (0usize, 0usize);
    for c in &nl.cells {
        let def = lib.get(&c.cell_type).unwrap();
        if !lib.is_seq(&c.cell_type) {
            continue;
        }
        let tape = c.cell_type.starts_with(tape::PREFIX);
        pins.cells.insert(c.id, (c.name.clone(), c.cell_type.clone()));
        clk_arr.insert(c.id, if tape { ca_bank } else { 3 });
        let at = |x: i32| mchprs_blocks::BlockPos::new(x, c.id as i32, 0);
        for (i, p) in def.ports.iter().filter(|p| p.direction == crate::celllib::PortDirection::Output).enumerate() {
            let net = c.connections[&p.name][0];
            let r = PinRef { port: p.name.clone(), net, pos: at(i as i32), grid: crate::celllib::Pos3::new(0, 0, 0) };
            pins.outputs.entry(c.id).or_default().push(r);
        }
        if tape {
            pins.tapes.push((c.id, (0..4).map(|b| at(100 + b)).collect()));
            banks += 1;
        } else {
            flops += 1;
        }
    }
    (pins, clk_arr, flops, banks)
}

#[test]
fn tape_rows_have_their_own_windows() {
    let nl = netlist::load(DESIGN).unwrap();
    let bt = timing();
    let lib = CellLibrary::with_fake_tapes(&nl, bt);
    let gate = PostPnrSim::new_ideal(&nl, &lib).unwrap();
    let (period, high) = (244u32, 25u32);
    let (p, g, l) = (period as i64, STATE_GUARD, high as i64);
    // windows after the lever's rise for a clock arrival `ca`:
    // flop outputs: after clock-to-Q, before the next launch
    let flop_hi = |ca: i64| p + ca + l - 1 - g;
    // the banks' D pins: after the access, until their earliest change after the next fall
    let d = |ca: i64| (ca + l + bt.rf.access as i64 + g, p + ca + l + bt.d_min as i64 - 1 - g);
    // the first row: from row1_ready after the fall until row1_min after the next fall
    let r = |ca: i64| (ca + l + bt.row1_ready as i64 + g, p + ca + l + bt.row1_min as i64 - 1 - g);

    // every clock arrives together: the three windows overlap, one sample reads all
    let (pins, clk_arr, flops, banks) = hand_pins(&nl, &lib, 3);
    assert_eq!((flops, banks), (19, 4));
    let plan = StatePlan::build(&pins, &lib, &clk_arr, &gate, period, high);
    assert_eq!(plan.items, flops + banks * 4 + banks * 4, "flop outputs, D pins, first rows");
    assert_eq!(plan.empty_windows, 0, "{}", plan.describe());
    assert!(r(3).0 > p, "the first row is ready only after the lever's next rise: {} > {}", r(3).0, p);
    let s = plan.samples();
    assert_eq!(s.len(), 1, "{}", plan.describe());
    assert_eq!(s[0].1, plan.items);
    let at = s[0].0 as i64;
    assert!(at >= r(3).0 && at <= flop_hi(3) && at <= d(3).1 && at <= r(3).1, "sample {} outside the common window", at);

    // the banks' clock arrives 57 rt later: the first row's window is past the flops'
    let (pins, clk_arr, ..) = hand_pins(&nl, &lib, 60);
    let plan = StatePlan::build(&pins, &lib, &clk_arr, &gate, period, high);
    assert_eq!(plan.empty_windows, 0, "{}", plan.describe());
    let s = plan.samples();
    assert_eq!(s.len(), 2, "{}", plan.describe());
    assert_eq!((s[0].1, s[1].1), (flops + banks * 4, banks * 4), "{}", plan.describe());
    let (a, b) = (s[0].0 as i64, s[1].0 as i64);
    assert!(a >= d(60).0 && a <= flop_hi(3) && a <= d(60).1, "flop and D sample {} outside its window", a);
    assert!(b >= r(60).0 && b <= r(60).1 && b > p, "first-row sample {} outside {}..{}", b, r(60).0, r(60).1);

    // at a period below the inner path the first rows have no window
    let (pins, clk_arr, ..) = hand_pins(&nl, &lib, 3);
    let short = StatePlan::build(&pins, &lib, &clk_arr, &gate, 180, high);
    assert_eq!(short.empty_windows, banks, "{}", short.describe());
}
