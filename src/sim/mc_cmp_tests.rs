// Real-engine (MCHPRS) verification of the comparator cells: exhaustive
// truth tables AND all-pairs input transitions, swept over input strengths
// (each input driven through a wire chain so the pin sees exactly
// `strength`), plus measured output strength vs the declared drive.
use super::*;
use crate::celllib::{CellDef, CellLibrary, PortDirection};
use mchprs_blocks::blocks::LeverFace;
use mchprs_blocks::BlockDirection;

fn wire() -> Block {
    parse_block_string("minecraft:redstone_wire[east=side,north=side,south=side,west=side]").unwrap()
}

/// Returns (min output strength seen when high).
fn sweep(def: &CellDef, inputs: &[&str], output: &str, f: &dyn Fn(u8) -> bool, strengths: &[Vec<i32>]) -> i32 {
    let mut min_high = 99;
    let n = inputs.len();
    // cartesian product of per-input strengths
    let mut idx = vec![0usize; n];
    loop {
        let st: Vec<i32> = (0..n).map(|i| strengths[i][idx[i]]).collect();
        let mut world = TestWorld::new(4, 2, 4);
        let origin = BlockPos::new(16, 8, 16);
        assert!(place_cell_blocks(&mut world, &def.blocks, origin));
        let mut in_map = HashMap::new();
        let mut out_map = HashMap::new();
        for port in &def.ports {
            let wp = BlockPos::new(origin.x + port.position.x, origin.y, origin.z + port.position.z);
            match port.direction {
                PortDirection::Input => {
                    let i = inputs.iter().position(|s| *s == port.name).unwrap();
                    let chain = 15 - st[i]; // wires between lever and pin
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
        // prime everything incl. chains
        for y in 6..12 {
            for z in 0..30 {
                for x in 10..26 {
                    let p = BlockPos::new(x, y, z);
                    let b = world.get_block(p);
                    if !matches!(b, Block::Air {}) {
                        mchprs_redstone::update(b, &mut world, p);
                    }
                }
            }
        }
        let mut sim = McSim { world, inputs: in_map, outputs: out_map, clock_pins: Vec::new(), now: 0, burn: Default::default(), consts: Default::default(), lamps: Default::default() };
        sim.settle(128);
        let nm = 1u8 << n;
        let mut cur = 0u8;
        let mut check = |sim: &mut McSim, mask: u8, cur: &mut u8| {
            for (i, name) in inputs.iter().enumerate() {
                sim.set_input(name, mask & (1 << i) != 0).unwrap();
            }
            sim.settle(128);
            *cur = mask;
            let got = sim.read_output(output).unwrap();
            assert_eq!(
                got > 0,
                f(mask),
                "{} mask={:03b} strengths={:?}: out={}",
                def.name, mask, st, got
            );
            if got > 0 {
                min_high = min_high.min(got as i32);
            }
        };
        // initial state check (all zero), then every ordered pair
        check(&mut sim, 0, &mut cur);
        for a in 0..nm {
            for b in 0..nm {
                check(&mut sim, a, &mut cur);
                check(&mut sim, b, &mut cur);
            }
        }
        // odometer
        let mut k = 0;
        loop {
            if k == n {
                return min_high;
            }
            idx[k] += 1;
            if idx[k] < strengths[k].len() {
                break;
            }
            idx[k] = 0;
            k += 1;
        }
    }
}

fn min_of(def: &CellDef, name: &str) -> i32 {
    def.ports.iter().find(|p| p.name == name).unwrap().min_strength
}

fn drive_of(def: &CellDef, name: &str) -> i32 {
    def.ports.iter().find(|p| p.name == name).unwrap().drive_strength
}

fn levels(min: i32) -> Vec<i32> {
    let mut v = vec![min, min + 1, 8, 12, 14, 15];
    v.retain(|&s| s >= min && s <= 15);
    v.sort();
    v.dedup();
    v
}

#[test]
fn cmp_xor_sweep() {
    let lib = CellLibrary::with_alternates(true, true);
    let def = lib.get("$_XOR_").unwrap();
    assert!(def.blocks.iter().any(|b| b.block.contains("comparator")));
    let s = vec![levels(min_of(def, "A")), levels(min_of(def, "B"))];
    let m = sweep(def, &["A", "B"], "Y", &|m| (m & 1) ^ (m >> 1) == 1, &s);
    println!("cmp XOR: min high output {} (declared drive {})", m, drive_of(def, "Y"));
    assert!(m >= drive_of(def, "Y"));
}

#[test]
fn cmp_mux_sweep() {
    let lib = CellLibrary::with_alternates(true, true);
    let def = lib.get("$_MUX_").unwrap();
    assert!(def.blocks.iter().any(|b| b.block.contains("comparator")));
    // bit order A=1 B=2 S=4
    let s = vec![levels(min_of(def, "A")), levels(min_of(def, "B")), levels(min_of(def, "S"))];
    let m = sweep(def, &["A", "B", "S"], "Y", &|m| if m & 4 != 0 { m & 2 != 0 } else { m & 1 != 0 }, &s);
    println!("cmp MUX: min high output {} (declared drive {})", m, drive_of(def, "Y"));
    assert!(m >= drive_of(def, "Y"));
}
