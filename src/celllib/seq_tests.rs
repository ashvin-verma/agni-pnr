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
    let def = lib.get(cell_type).unwrap();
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
