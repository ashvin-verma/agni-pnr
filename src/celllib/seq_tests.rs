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
    let mut sim = McSim { world, inputs: in_map, outputs: out_map, clock_pins: Vec::new() };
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
