//! MCHPRS-verified behaviour of the sequential cells in `seq.rs`.

use super::*;
use crate::sim::mc::{place_cell_blocks, McSim};
use mchprs_blocks::blocks::{Block, LeverFace};
use mchprs_blocks::{BlockDirection, BlockPos};
use mchprs_world::testing::TestWorld;
use mchprs_world::World;

/// Build one cell in a fresh MCHPRS world, with a lever one block north of
/// every input pin (mimicking an arriving routed wire).
fn cell_sim(cell_type: &str) -> McSim {
    let lib = CellLibrary::new();
    def_sim(lib.get(cell_type).unwrap())
}

fn def_sim(def: &CellDef) -> McSim {
    let mut world = TestWorld::new(4, 2, 4);
    let origin = BlockPos::new(16, 8, 16);
    assert!(place_cell_blocks(&mut world, &def.blocks, origin));
    let mut in_map = HashMap::new();
    let mut out_map = HashMap::new();
    for port in &def.ports {
        let wp = BlockPos::new(origin.x + port.position.x, origin.y, origin.z + port.position.z);
        match port.direction {
            PortDirection::Input => {
                let lever = BlockPos::new(wp.x, wp.y, wp.z - 1);
                world.set_block(BlockPos::new(lever.x, lever.y - 1, lever.z), Block::Sandstone {});
                world.set_block(
                    lever,
                    Block::Lever {
                        face: LeverFace::Floor,
                        facing: BlockDirection::North,
                        powered: false,
                    },
                );
                in_map.insert(port.name.clone(), lever);
            }
            PortDirection::Output => {
                out_map.insert(port.name.clone(), wp);
            }
        }
    }
    for bp in &def.blocks {
        let p = BlockPos::new(origin.x + bp.pos.x, origin.y + bp.pos.y, origin.z + bp.pos.z);
        mchprs_redstone::update(world.get_block(p), &mut world, p);
    }
    let mut sim = McSim { world, inputs: in_map, outputs: out_map, clock_pins: Vec::new(), now: 0, burn: Default::default(), consts: Default::default(), lamps: Default::default() };
    sim.settle(64);
    sim
}

/// Drive `cell_type` through an exhaustive cycle sequence and compare Q with
/// `model(q, ins) -> q'` after every phase. `names` are the non-clock inputs
/// (bit i of a vector = names[i]). The sequence visits every triple of
/// consecutive input vectors (so every (previous, current, next) combination
/// occurs), in two timing modes: new inputs applied while C is LOW (setup
/// before the edge), and applied while C is HIGH right after the edge (the
/// realistic case: inputs come from flops that just clocked, so they change
/// during the high phase and must be sampled by the master phase only).
fn check_seq(cell_type: &str, names: &[&str], model: impl Fn(bool, &[bool]) -> bool) {
    let vecs = 1usize << names.len();
    let mut seq: Vec<usize> = Vec::new();
    for a in 0..vecs {
        for b in 0..vecs {
            for c in 0..vecs {
                seq.extend([a, b, c]);
            }
        }
    }
    let ins = |v: usize| -> Vec<bool> { (0..names.len()).map(|i| v & (1 << i) != 0).collect() };
    let q = |s: &McSim| s.read_output("Q").unwrap() > 0;

    for mode_high in [false, true] {
        let mut sim = cell_sim(cell_type);
        let apply = |s: &mut McSim, v: usize| {
            for (i, nm) in names.iter().enumerate() {
                s.set_input(nm, v & (1 << i) != 0).unwrap();
            }
        };
        let tag = if mode_high { "inputs-change-while-C-high" } else { "inputs-change-while-C-low" };
        assert!(!q(&sim), "{} Q must power up low", cell_type);
        let mut model_q = false;
        for (i, &cur) in seq.iter().enumerate() {
            if !mode_high || i == 0 {
                apply(&mut sim, cur);
                sim.settle(64);
                assert_eq!(q(&sim), model_q, "{} {}: Q moved before the edge (cycle {})", cell_type, tag, i);
            }
            let expect = model(model_q, &ins(cur));
            sim.set_input("C", true).unwrap();
            sim.settle(64);
            assert_eq!(
                q(&sim),
                expect,
                "{} {}: wrong Q after rising edge; q_before={} ins={:?} cycle {}",
                cell_type, tag, model_q, ins(cur), i
            );
            model_q = expect;
            if mode_high {
                apply(&mut sim, seq[(i + 1) % seq.len()]);
                sim.settle(64);
                assert_eq!(q(&sim), model_q, "{} {}: Q moved when inputs changed while C high (cycle {})", cell_type, tag, i);
            }
            sim.set_input("C", false).unwrap();
            sim.settle(64);
            assert_eq!(q(&sim), model_q, "{} {}: Q moved on falling edge (cycle {})", cell_type, tag, i);
        }
    }
}

#[test]
fn gate_dffe() {
    // inputs: D = bit0, E = bit1
    check_seq("$_DFFE_PP_", &["D", "E"], |q, i| if i[1] { i[0] } else { q });
}

fn tick(s: &mut McSim, n: u32) {
    for _ in 0..n {
        s.tick();
    }
}

/// D goes `!new -> new` at `off` rt relative to the C lever edge; returns
/// the value that edge captured.
fn capture(def: &CellDef, new: bool, off: i32) -> bool {
    let mut s = def_sim(def);
    s.set_input("D", !new).unwrap();
    s.settle(64);
    // two clean cycles so the old value is in Q
    for _ in 0..2 {
        s.set_input("C", true).unwrap();
        s.settle(64);
        s.set_input("C", false).unwrap();
        s.settle(64);
    }
    for t in -10..40 {
        if t == off {
            s.set_input("D", new).unwrap();
        }
        if t == 0 {
            s.set_input("C", true).unwrap();
        }
        if t == 30 {
            s.set_input("C", false).unwrap();
        }
        s.tick();
    }
    tick(&mut s, 40);
    s.read_output("Q").unwrap() > 0
}

/// Measured capture window of the DFFs: D changes at or before -2 (setup)
/// must be captured, changes at or after HOLD must not be.
#[test]
fn dff_capture_window() {
    for (name, def) in [("classic", super::super::dff_pos()), ("fall", dff_fall())] {
        for new in [true, false] {
            let r: Vec<(i32, bool)> =
                (-5..=5).map(|o| (o, capture(&def, new, o) == new)).collect();
            println!("{} D->{}: captured new value at offsets {:?}", name, new as u8, r);
            for (o, got_new) in r {
                if o <= -2 {
                    assert!(got_new, "{} setup 2 violated at {}", name, o);
                }
                if o >= crate::sim::hold::HOLD {
                    assert!(!got_new, "{} hold violated at {}", name, o);
                }
            }
        }
    }
}

#[test]
fn gate_dff_fall() {
    let mut s = def_sim(&dff_fall());
    let q = |s: &McSim| s.read_output("Q").unwrap() > 0;
    assert!(!q(&s));
    let mut held = false;
    let mut rng = 0x9e3779b97f4a7c15u64;
    for cyc in 0..64 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let (d, d2) = (rng & 1 == 1, rng & 2 == 2);
        s.set_input("D", d).unwrap();
        s.settle(64);
        assert_eq!(q(&s), held, "Q moved with C low, cycle {}", cyc);
        s.set_input("C", true).unwrap();
        for _ in 0..20 {
            s.tick();
            assert_eq!(q(&s), held, "Q moved while C high, cycle {}", cyc);
        }
        s.set_input("D", d2).unwrap();
        for _ in 0..20 {
            s.tick();
            assert_eq!(q(&s), held, "Q followed D while C high, cycle {}", cyc);
        }
        s.set_input("C", false).unwrap();
        tick(&mut s, 4);
        assert_eq!(q(&s), d, "Q must be the captured D 4 rt after the fall, cycle {}", cyc);
        held = d;
        for _ in 0..20 {
            s.tick();
            assert_eq!(q(&s), held, "Q glitched after the fall, cycle {}", cyc);
        }
    }
}

/// Two flops in a chain (Q of A wired to D of B); B's clock arrives `skew`
/// rt after A's. Returns B's output sequence, which is right when it lags
/// the D sequence by one cycle.
fn chain(def: &CellDef, skew: u32, data: &[bool]) -> Vec<bool> {
    let dz = def.depth + 3;
    let mut blocks = def.blocks.clone();
    for z in def.depth..dz {
        blocks.push(wire_at(1, 0, z));
    }
    for b in &def.blocks {
        let mut b = b.clone();
        b.pos = Pos3::new(b.pos.x, b.pos.y, b.pos.z + dz);
        blocks.push(b);
    }
    let two = CellDef {
        name: "chain".into(),
        width: def.width,
        height: 2,
        depth: dz + def.depth,
        delay_ticks: 8,
        ports: vec![
            in_port("D", 1, 0),
            in_port("CA", 5, 0),
            in_port("CB", 5, dz),
            out_port("Q", 1, dz + def.depth - 1),
        ],
        blocks,
    };
    let mut s = def_sim(&two);
    let (high, period) = (skew + 40, 2 * skew + 120);
    let mut out = Vec::new();
    for &d in data {
        for t in 0..period {
            if t == 0 {
                s.set_input("D", d).unwrap();
            }
            for (c, at) in [("CA", 30), ("CB", 30 + skew)] {
                if t == at {
                    s.set_input(c, true).unwrap();
                }
                if t == at + high {
                    s.set_input(c, false).unwrap();
                }
            }
            s.tick();
        }
        out.push(s.read_output("Q").unwrap() > 0);
    }
    out
}

/// Hold failure in two flops: the classic DFF shoots through when the
/// receiving clock is late, the falling-edge-launch DFF does not.
#[test]
fn dff_hold_under_clock_skew() {
    let data = [true, false, true, true, false, false, true, false, false, true];
    let mut want = vec![false];
    want.extend_from_slice(&data[..data.len() - 1]);
    let classic = super::super::dff_pos();
    let fall = dff_fall();
    assert_eq!(chain(&classic, 0, &data), want, "classic, no skew");
    assert_eq!(chain(&classic, 40, &data), data.to_vec(), "classic: data shoots through");
    for skew in [0, 2, 4, 5, 10, 40, 200] {
        assert_eq!(chain(&fall, skew, &data), want, "fall-launch, skew {}", skew);
    }
}

/// Same footprint and pins as the classic DFF, no stronger pin demands.
#[test]
fn dff_fall_fits_dff_placements() {
    let (a, b) = (super::super::dff_pos(), dff_fall());
    assert_eq!((a.width, a.height, a.depth), (b.width, b.height, b.depth));
    for (p, q) in a.ports.iter().zip(&b.ports) {
        assert_eq!((&p.name, p.position, p.direction), (&q.name, q.position, q.direction));
        match p.direction {
            PortDirection::Input => assert!(
                input_min_strength(&b.blocks, p.position) <= input_min_strength(&a.blocks, p.position)
            ),
            PortDirection::Output => assert!(
                output_drive_strength(&b.blocks, p.position) >= output_drive_strength(&a.blocks, p.position)
            ),
        }
    }
}

/// Like `capture`, for an enable flop: `port` ("D" or "E") moves to `new` at
/// `off`. Q holds 0 before; returns whether the edge loaded a 1.
fn capture_e(def: &CellDef, port: &str, new: bool, off: i32) -> bool {
    let mut s = def_sim(def);
    let (d0, e0) = if port == "D" { (!new, true) } else { (true, !new) };
    s.set_input("D", false).unwrap();
    s.set_input("E", true).unwrap();
    s.settle(64);
    for _ in 0..2 {
        s.set_input("C", true).unwrap();
        s.settle(64);
        s.set_input("C", false).unwrap();
        s.settle(64);
    }
    s.set_input("D", d0).unwrap();
    s.set_input("E", e0).unwrap();
    s.settle(64);
    for t in -10..40 {
        if t == off {
            s.set_input(port, new).unwrap();
        }
        if t == 0 {
            s.set_input("C", true).unwrap();
        }
        if t == 30 {
            s.set_input("C", false).unwrap();
        }
        s.tick();
    }
    tick(&mut s, 40);
    s.read_output("Q").unwrap() > 0
}

/// Measured capture window of the enable flops, D and E pins.
#[test]
fn dffe_capture_window() {
    for (name, def) in [("classic", dffe_pos()), ("fall", dffe_fall())] {
        for port in ["D", "E"] {
            for new in [true, false] {
                let r: Vec<(i32, bool)> =
                    (-5..=5).map(|o| (o, capture_e(&def, port, new, o) == new)).collect();
                println!("{} {}->{}: captured new value at offsets {:?}", name, port, new as u8, r);
                for (o, got_new) in r {
                    if o <= -2 {
                        assert!(got_new, "{} {} setup 2 violated at {}", name, port, o);
                    }
                    if o >= crate::sim::hold::HOLD {
                        assert!(!got_new, "{} {} hold violated at {}", name, port, o);
                    }
                }
            }
        }
    }
}

/// Random D/E, also moving while C is high: Q changes only `delay_ticks`
/// after the fall and never glitches.
#[test]
fn gate_dffe_fall() {
    let def = dffe_fall();
    let mut s = def_sim(&def);
    let q = |s: &McSim| s.read_output("Q").unwrap() > 0;
    assert!(!q(&s));
    let mut held = false;
    let mut rng = 0x9e3779b97f4a7c15u64;
    for cyc in 0..256 {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        let b = |i: u32| rng >> i & 1 == 1;
        // last change before the edge: settled, or exactly at setup
        s.set_input("D", !b(0)).unwrap();
        s.set_input("E", b(5)).unwrap();
        s.settle(64);
        s.set_input("D", b(0)).unwrap();
        s.set_input("E", b(1)).unwrap();
        for _ in 0..if b(4) { 2 } else { 30 } {
            s.tick();
            assert_eq!(q(&s), held, "Q moved with C low, cycle {}", cyc);
        }
        s.set_input("C", true).unwrap();
        for t in 0..40 {
            if t == 20 {
                s.set_input("D", b(2)).unwrap();
                s.set_input("E", b(3)).unwrap();
            }
            s.tick();
            assert_eq!(q(&s), held, "Q moved while C high, cycle {} rt {}", cyc, t);
        }
        s.set_input("C", false).unwrap();
        let want = if b(1) { b(0) } else { held };
        let mut at = 0;
        for t in 1..=30u32 {
            s.tick();
            if q(&s) != held && at == 0 {
                at = t;
            }
            if t >= def.delay_ticks as u32 {
                assert_eq!(q(&s), want, "wrong Q {} rt after the fall, cycle {}", t, cyc);
            }
        }
        if cyc < 16 {
            println!("cycle {}: Q moved {} rt after the fall", cyc, at);
        }
        held = want;
    }
}

/// Shortest clock high time the fall-launch flops work at (STA's minimum
/// high time is the skew plus 8).
#[test]
fn fall_flop_min_pulse() {
    for (name, def, has_e) in [("dff_fall", dff_fall(), false), ("dffe_fall", dffe_fall(), true)] {
        let ok = |high: u32| {
            let mut s = def_sim(&def);
            if has_e {
                s.set_input("E", true).unwrap();
            }
            s.settle(64);
            let mut rng = 0x2545F4914F6CDD1Du64;
            for _ in 0..64 {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let d = rng & 1 == 1;
                s.set_input("D", d).unwrap();
                tick(&mut s, 20);
                s.set_input("C", true).unwrap();
                tick(&mut s, high);
                s.set_input("C", false).unwrap();
                tick(&mut s, 12);
                if (s.read_output("Q").unwrap() > 0) != d {
                    return false;
                }
            }
            true
        };
        let h = (1..20).find(|&h| (h..20).all(&ok));
        println!("{}: min high {:?}", name, h);
        assert!(h.unwrap() <= 8);
    }
}

/// Enable flop chain under clock skew: hold is broken for the classic cell
/// and safe for the fall-launch one.
#[test]
fn dffe_hold_under_clock_skew() {
    let data = [true, false, true, true, false, false, true, false, false, true];
    let mut want = vec![false];
    want.extend_from_slice(&data[..data.len() - 1]);
    let run = |def: &CellDef, skew: u32| {
        let dz = def.depth + 3;
        let px = |n: &str| def.ports.iter().find(|p| p.name == n).unwrap().position.x;
        let mut blocks = def.blocks.clone();
        for z in def.depth..dz {
            blocks.push(wire_at(px("D"), 0, z));
        }
        for b in &def.blocks {
            let mut b = b.clone();
            b.pos = Pos3::new(b.pos.x, b.pos.y, b.pos.z + dz);
            blocks.push(b);
        }
        let two = CellDef {
            name: "chain".into(),
            width: def.width,
            height: 2,
            depth: dz + def.depth,
            delay_ticks: 8,
            ports: vec![
                in_port("D", px("D"), 0),
                in_port("CA", px("C"), 0),
                in_port("EA", px("E"), 0),
                in_port("CB", px("C"), dz),
                in_port("EB", px("E"), dz),
                out_port("Q", px("Q"), dz + def.depth - 1),
            ],
            blocks,
        };
        let mut s = def_sim(&two);
        s.set_input("EA", true).unwrap();
        s.set_input("EB", true).unwrap();
        let (high, period) = (skew + 40, 2 * skew + 120);
        let mut out = Vec::new();
        for &d in &data {
            for t in 0..period {
                if t == 0 {
                    s.set_input("D", d).unwrap();
                }
                for (c, at) in [("CA", 30), ("CB", 30 + skew)] {
                    if t == at {
                        s.set_input(c, true).unwrap();
                    }
                    if t == at + high {
                        s.set_input(c, false).unwrap();
                    }
                }
                s.tick();
            }
            out.push(s.read_output("Q").unwrap() > 0);
        }
        out
    };
    assert_eq!(run(&dffe_pos(), 0), want, "classic, no skew");
    assert_eq!(run(&dffe_pos(), 40), data.to_vec(), "classic: data shoots through");
    for skew in [0, 2, 4, 5, 10, 40, 200] {
        assert_eq!(run(&dffe_fall(), skew), want, "fall-launch, skew {}", skew);
    }
}

/// Pins of the fall-launch enable flop: pitch 4, C no stronger than `dff_pos`.
#[test]
fn dffe_fall_pins() {
    let d = dffe_fall();
    let s = |n: &str| {
        let p = d.ports.iter().find(|p| p.name == n).unwrap();
        (p.position.x, input_min_strength(&d.blocks, p.position))
    };
    assert_eq!([s("E"), s("C"), s("D")], [(0, 2), (4, 5), (8, 2)]);
    assert!(output_drive_strength(&d.blocks, Pos3::new(8, 0, 9)) >= 14);
}

// ---------------------------------------------------------------- pulsed latches

/// `def_sim` with every input pin driven through a wire chain so the pin
/// sees exactly `strength[name]` (default 15) when its lever is on.
fn def_sim_strength(def: &CellDef, strength: &HashMap<&str, i32>) -> McSim {
    let mut world = TestWorld::new(4, 2, 4);
    let origin = BlockPos::new(16, 8, 24);
    assert!(place_cell_blocks(&mut world, &def.blocks, origin));
    let wire = || {
        crate::sim::mc::parse_block_string("minecraft:redstone_wire[east=side,north=side,south=side,west=side]").unwrap()
    };
    let (mut in_map, mut out_map) = (HashMap::new(), HashMap::new());
    for port in &def.ports {
        let wp = BlockPos::new(origin.x + port.position.x, origin.y, origin.z + port.position.z);
        match port.direction {
            PortDirection::Input => {
                let chain = 15 - strength.get(port.name.as_str()).copied().unwrap_or(15);
                for k in 1..=chain {
                    let p = BlockPos::new(wp.x, wp.y, wp.z - k);
                    world.set_block(BlockPos::new(p.x, p.y - 1, p.z), Block::Sandstone {});
                    world.set_block(p, wire());
                }
                let lever = BlockPos::new(wp.x, wp.y, wp.z - 1 - chain);
                world.set_block(BlockPos::new(lever.x, lever.y - 1, lever.z), Block::Sandstone {});
                world.set_block(
                    lever,
                    Block::Lever { face: LeverFace::Floor, facing: BlockDirection::North, powered: false },
                );
                in_map.insert(port.name.clone(), lever);
            }
            PortDirection::Output => {
                out_map.insert(port.name.clone(), wp);
            }
        }
    }
    for y in 6..12 {
        for z in 0..40 {
            for x in 10..30 {
                let p = BlockPos::new(x, y, z);
                let b = world.get_block(p);
                if !matches!(b, Block::Air {}) {
                    mchprs_redstone::update(b, &mut world, p);
                }
            }
        }
    }
    let mut sim = McSim { world, inputs: in_map, outputs: out_map, clock_pins: Vec::new(), now: 0, burn: Default::default(), consts: Default::default(), lamps: Default::default() };
    sim.settle(64);
    sim
}

/// `check_seq` for a cell definition at given pin strengths: every triple of
/// input vectors, inputs applied with C low and right after the rise.
/// Q must change only `delay_ticks` after a rise and never otherwise.
fn check_seq_def(def: &CellDef, st: &HashMap<&str, i32>, names: &[&str], model: impl Fn(bool, &[bool]) -> bool) {
    let vecs = 1usize << names.len();
    let mut seq: Vec<usize> = Vec::new();
    for a in 0..vecs {
        for b in 0..vecs {
            for c in 0..vecs {
                seq.extend([a, b, c]);
            }
        }
    }
    let ins = |v: usize| -> Vec<bool> { (0..names.len()).map(|i| v & (1 << i) != 0).collect() };
    let q = |s: &McSim| s.read_output("Q").unwrap() > 0;
    let c2q = def.delay_ticks;
    for mode_high in [false, true] {
        let mut sim = def_sim_strength(def, st);
        let apply = |s: &mut McSim, v: usize| {
            for (i, nm) in names.iter().enumerate() {
                s.set_input(nm, v & (1 << i) != 0).unwrap();
            }
        };
        assert!(!q(&sim), "Q must power up low");
        let mut model_q = false;
        for (i, &cur) in seq.iter().enumerate() {
            if !mode_high || i == 0 {
                apply(&mut sim, cur);
                tick(&mut sim, 12);
            }
            let expect = model(model_q, &ins(cur));
            sim.set_input("C", true).unwrap();
            for t in 1..=12u32 {
                sim.tick();
                let want = if t < c2q { model_q } else { expect };
                assert_eq!(
                    q(&sim),
                    want,
                    "{} {:?} high={} cycle {} t={}: q_before={} ins={:?}",
                    def.name, st, mode_high, i, t, model_q, ins(cur)
                );
            }
            model_q = expect;
            if mode_high {
                apply(&mut sim, seq[(i + 1) % seq.len()]);
            }
            for _ in 0..12 {
                sim.tick();
                assert_eq!(q(&sim), model_q, "{} {:?}: Q moved while C high (cycle {})", def.name, st, i);
            }
            sim.set_input("C", false).unwrap();
            for _ in 0..12 {
                sim.tick();
                assert_eq!(q(&sim), model_q, "{} {:?}: Q moved after the fall (cycle {})", def.name, st, i);
            }
        }
    }
}

fn pulse_strength_sets(def: &CellDef, pins: &[&'static str]) -> Vec<HashMap<&'static str, i32>> {
    let min = |n: &str| input_min_strength(&def.blocks, def.ports.iter().find(|p| p.name == n).unwrap().position);
    let mut sets = vec![HashMap::new(), pins.iter().map(|&p| (p, min(p))).collect()];
    for &p in pins {
        for s in min(p)..15 {
            sets.push([(p, s)].into_iter().collect());
        }
    }
    sets
}

/// Pulsed-latch flops in MCHPRS: the exhaustive sequence test at every
/// input strength from the pin minimum to 15 (one pin at a time, and all
/// pins at their minimum), Q exactly `delay_ticks` after the rise.
#[test]
fn gate_dff_pulse() {
    let def = dff_pulse();
    for st in pulse_strength_sets(&def, &["D", "C"]) {
        check_seq_def(&def, &st, &["D"], |_, i| i[0]);
    }
}

#[test]
fn gate_dffe_pulse() {
    let def = dffe_pulse();
    for st in pulse_strength_sets(&def, &["D", "C", "E"]) {
        check_seq_def(&def, &st, &["D", "E"], |q, i| if i[1] { i[0] } else { q });
    }
}

/// Pin model of the pulsed-latch flops (what the router uses), and the
/// measured output strength.
#[test]
fn pulse_pins() {
    let lib = {
        let mut l = CellLibrary::with_alternates(false, false);
        l.use_dff_pulse();
        l
    };
    for t in ["$_DFF_P_", "$_DFFE_PP_"] {
        let d = lib.get(t).unwrap();
        let s: Vec<(String, i32, i32)> =
            d.ports.iter().map(|p| (p.name.clone(), p.min_strength, p.drive_strength)).collect();
        println!("PULSE|pins|{} {}x{}: {:?}", t, d.width, d.depth, s);
        for p in &d.ports {
            match p.direction {
                PortDirection::Input => assert!(p.min_strength <= 3, "{} {}", t, p.name),
                PortDirection::Output => assert_eq!(p.drive_strength, 15),
            }
        }
        // Q read at the pin is 15 whenever it is high
        let mut s = def_sim(d);
        s.set_input("D", true).unwrap();
        if t.contains("DFFE") {
            s.set_input("E", true).unwrap();
        }
        s.settle(32);
        s.set_input("C", true).unwrap();
        s.settle(32);
        assert_eq!(s.read_output("Q").unwrap(), 15);
    }
}

/// Measured capture window: changes at or before -PULSE_SETUP are captured,
/// changes at or after PULSE_HOLD are not; prints the exact boundary, and
/// clk->Q.
#[test]
fn pulse_capture_window() {
    use super::{PULSE_HOLD, PULSE_SETUP};
    for (name, def) in [("dff_pulse", dff_pulse()), ("dffe_pulse", dffe_pulse())] {
        let ports: &[&str] = if name == "dffe_pulse" { &["D", "E"] } else { &["D"] };
        for &port in ports {
            for new in [true, false] {
                let r: Vec<(i32, bool)> = (-6..=8)
                    .map(|o| {
                        let got = if name == "dffe_pulse" { capture_e(&def, port, new, o) } else { capture(&def, new, o) };
                        (o, got == new)
                    })
                    .collect();
                println!("PULSE|window|{} {}->{}: captured new value at {:?}", name, port, new as u8, r);
                let setup = if port == "E" { super::PULSE_SETUP_E } else { PULSE_SETUP };
                for (o, got_new) in r {
                    if o <= -setup {
                        assert!(got_new, "{} {} setup violated at {}", name, port, o);
                    }
                    if o >= PULSE_HOLD {
                        assert!(!got_new, "{} {} hold violated at {}", name, port, o);
                    }
                }
            }
        }
        // clk->Q
        let mut s = def_sim(&def);
        if name == "dffe_pulse" {
            s.set_input("E", true).unwrap();
        }
        s.set_input("D", true).unwrap();
        s.settle(32);
        s.set_input("C", true).unwrap();
        let mut t = 0;
        while s.read_output("Q").unwrap() == 0 {
            s.tick();
            t += 1;
            assert!(t < 20);
        }
        println!("PULSE|c2q|{}: {} rt (delay_ticks {})", name, t, def.delay_ticks);
        assert_eq!(t, def.delay_ticks as i32);
    }
}

/// Two pulsed latches A -> B, `h` rt of repeaters between Q_A and D_B, B's
/// clock `skew` rt after A's: the chain is correct exactly when the hold
/// slack hold.rs computes, c2q + h - skew - PULSE_HOLD, is >= 0 (asserted
/// for slack >= 0; the printed table shows how tight the bound is).
#[test]
fn pulse_chain_hold_rule() {
    let data = [true, false, true, true, false, false, true, false, false, true, true, false];
    let mut want = vec![false];
    want.extend_from_slice(&data[..data.len() - 1]);
    for (name, def) in [("dff_pulse", dff_pulse()), ("dffe_pulse", dffe_pulse())] {
        let px = |n: &str| def.ports.iter().find(|p| p.name == n).map(|p| p.position.x);
        let mut tight = Vec::new();
        for h in [0u32, 1, 2, 3, 4, 6, 8] {
            for skew in 0..=8u32 {
                let dz = def.depth + 3;
                let mut blocks = def.blocks.clone();
                // lane x0, z = depth .. dz-1: two repeaters splitting h, then a wire
                let (r1, r2) = (h.min(4), h.saturating_sub(4));
                for (k, d) in [(0, r1), (1, r2)] {
                    let z = def.depth + k;
                    blocks.push(if d > 0 {
                        BlockPlacement {
                            pos: Pos3::new(0, 0, z),
                            block: format!("minecraft:repeater[facing=north,delay={},locked=false,powered=false]", d),
                        }
                    } else {
                        wire_at(0, 0, z)
                    });
                }
                blocks.push(wire_at(0, 0, def.depth + 2));
                for b in &def.blocks {
                    let mut b = b.clone();
                    b.pos = Pos3::new(b.pos.x, b.pos.y, b.pos.z + dz);
                    blocks.push(b);
                }
                let mut ports = vec![
                    in_port("D", 0, 0),
                    in_port("CA", px("C").unwrap(), 0),
                    in_port("CB", px("C").unwrap(), dz),
                    out_port("Q", 0, dz + def.depth - 1),
                ];
                if let Some(ex) = px("E") {
                    ports.push(in_port("EA", ex, 0));
                    ports.push(in_port("EB", ex, dz));
                }
                let two = CellDef { name: "chain".into(), width: def.width, height: 2, depth: dz + def.depth, delay_ticks: 8, ports, blocks };
                let mut s = def_sim(&two);
                if px("E").is_some() {
                    s.set_input("EA", true).unwrap();
                    s.set_input("EB", true).unwrap();
                    s.settle(16);
                }
                let period = 60;
                let mut out = Vec::new();
                for &d in &data {
                    for t in 0..period {
                        if t == 0 {
                            s.set_input("D", d).unwrap();
                        }
                        for (c, at) in [("CA", 20), ("CB", 20 + skew)] {
                            if t == at {
                                s.set_input(c, true).unwrap();
                            }
                            if t == at + 20 {
                                s.set_input(c, false).unwrap();
                            }
                        }
                        s.tick();
                    }
                    out.push(s.read_output("Q").unwrap() > 0);
                }
                let ok = out == want;
                let slack = def.delay_ticks as i32 + h as i32 - skew as i32 - super::PULSE_HOLD;
                if slack >= 0 {
                    assert!(ok, "{}: h {} skew {} slack {} but the chain failed: {:?}", name, h, skew, slack, out);
                } else if ok {
                    tight.push((h, skew, slack));
                }
            }
        }
        println!("PULSE|chain|{}: correct with negative model slack at (h, skew, slack) {:?}", name, tight);
    }
}

/// Shortest C high / low time the pulse generator works at, random D (and
/// E = 1), Q checked every cycle; PULSE_MIN_HALF must work for both.
#[test]
fn pulse_min_widths() {
    use super::PULSE_MIN_HALF;
    for (name, def) in [("dff_pulse", dff_pulse()), ("dffe_pulse", dffe_pulse())] {
        let ok = |high: u32, low: u32| {
            let mut s = def_sim(&def);
            if name == "dffe_pulse" {
                s.set_input("E", true).unwrap();
            }
            s.settle(64);
            let mut rng = 0x2545F4914F6CDD1Du64;
            for _ in 0..64 {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let d = rng & 1 == 1;
                s.set_input("D", d).unwrap();
                tick(&mut s, low.saturating_sub(2).max(1));
                s.set_input("C", true).unwrap();
                tick(&mut s, high);
                s.set_input("C", false).unwrap();
                tick(&mut s, 2);
                if (s.read_output("Q").unwrap() > 0) != d {
                    return false;
                }
            }
            true
        };
        let h = (1..16).find(|&h| (h..16).all(|x| ok(x, 20)));
        let l = (3..16).find(|&l| (l..16).all(|x| ok(20, x)));
        println!("PULSE|widths|{}: min high {:?}, min low {:?}", name, h, l);
        let m = PULSE_MIN_HALF as u32;
        assert!(ok(m, m), "{} at high = low = {}", name, m);
        assert!(h.unwrap() <= m && l.unwrap() <= m);
    }
}
