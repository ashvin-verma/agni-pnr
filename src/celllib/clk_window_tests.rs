//! Measured minimum clock high / low widths of the falling-edge-launch flop
//! and its exact clk->Q, with worst-case data: D is valid only in a
//! short window from -SETUP around the rise and inverted everywhere else.
//! (The static HOLD bound alone does not cover such a D pulse; the margin does.)

use super::*;
use crate::sim::clocked::{MIN_HIGH, MIN_LOW, SETUP};
use crate::sim::hold::HOLD;
use crate::sim::mc::{place_cell_blocks, McSim};
use mchprs_blocks::blocks::{Block, LeverFace};
use mchprs_blocks::{BlockDirection, BlockPos};
use mchprs_world::testing::TestWorld;
use mchprs_world::World;

/// `def` alone, with a lever at every input pin.
fn sim_of(def: &CellDef) -> McSim {
    let mut world = TestWorld::new(4, 2, 4);
    let o = BlockPos::new(16, 8, 16);
    assert!(place_cell_blocks(&mut world, &def.blocks, o));
    let (mut inputs, mut outputs) = (HashMap::new(), HashMap::new());
    for port in &def.ports {
        let p = BlockPos::new(o.x + port.position.x, o.y, o.z + port.position.z);
        if port.direction == PortDirection::Output {
            outputs.insert(port.name.clone(), p);
            continue;
        }
        let lever = BlockPos::new(p.x, p.y, p.z - 1);
        world.set_block(BlockPos::new(lever.x, lever.y - 1, lever.z), Block::Sandstone {});
        let block = Block::Lever { face: LeverFace::Floor, facing: BlockDirection::North, powered: false };
        world.set_block(lever, block);
        inputs.insert(port.name.clone(), lever);
    }
    for b in &def.blocks {
        let p = BlockPos::new(o.x + b.pos.x, o.y + b.pos.y, o.z + b.pos.z);
        mchprs_redstone::update(world.get_block(p), &mut world, p);
    }
    let mut sim = McSim { world, inputs, outputs, clock_pins: Vec::new(), now: 0, burn: Default::default(), consts: Default::default(), lamps: Default::default() };
    sim.settle(64);
    sim
}

/// 200 cycles of random data, D valid in [-SETUP, until); true if Q is the captured D from `launch` +
/// `c2q` after every rise until `launch` + `stay` after the next one.
fn works(def: &CellDef, high: i32, low: i32, launch: i32, c2q: i32, stay: i32, until: i32) -> bool {
    let mut s = sim_of(def);
    let mut rng = 0x9e3779b97f4a7c15u64;
    let period = high + low;
    let n = 200;
    let mut d = Vec::new();
    for _ in 0..n {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        d.push(rng & 1 == 1);
    }
    s.set_input("D", !d[0]).unwrap();
    s.settle(64);
    // rises at k * period (first at `period`), events before the tick
    for t in 0..period * (n as i32 + 1) {
        for (off, what) in [(-SETUP, 0), (until, 1), (0, 2), (high, 3)] {
            let e = t - off;
            let k = e.div_euclid(period) - 1;
            if e.rem_euclid(period) != 0 || k < 0 || k >= n as i32 {
                continue;
            }
            let v = d[k as usize];
            match what {
                0 => s.set_input("D", v).unwrap(),
                1 => s.set_input("D", !v).unwrap(),
                2 => s.set_input("C", true).unwrap(),
                _ => s.set_input("C", false).unwrap(),
            }
        }
        s.tick();
        let now = t + 1;
        let q = s.read_output("Q").unwrap() > 0;
        let k = (now - launch - c2q).div_euclid(period) - 1;
        let since = now - (k + 1) * period;
        if k < 0 || since >= period + launch + stay {
            continue;
        }
        if q != d[k as usize] {
            return false;
        }
    }
    true
}

#[test]
fn fall_min_pulse_widths() {
    let def = super::seq::dff_fall();
    let hs: Vec<i32> = (1..=20).filter(|&h| works(&def, h, 40, h, 4, 4, HOLD + 8)).collect();
    let ls: Vec<i32> = (4..=40).filter(|&l| works(&def, 40, l, 40, 4, 4, HOLD + 8)).collect();
    let both: Vec<(i32, i32)> = (1..=8)
        .flat_map(|h| (4..=16).map(move |l| (h, l)))
        .filter(|&(h, l)| works(&def, h, l, h, 4, 4, l - SETUP - 1))
        .collect();
    println!("fall flop: high ok {:?} (low 40); low ok {:?} (high 40)", hs, ls);
    println!("fall flop: (high, low) ok {:?}", both);
    let hold: Vec<i32> = (HOLD..=8).filter(|&u| works(&def, 20, 40, 20, 4, 4, u)).collect();
    println!("fall flop: D pulse [-{}, u) captured for u in {:?}", SETUP, hold);
    assert!((HOLD + crate::sim::hold::MARGIN..=HOLD + 20).all(|u| works(&def, 40, 40, 40, 4, 4, u)));
    println!("fall flop: Q valid by fall+3: {}", works(&def, 20, 40, 20, 3, 3, 8));
    println!("fall flop: old Q until fall+4 (exclusive): {}", works(&def, 20, 40, 20, 4, 4, 8));
    assert!((MIN_HIGH..=20).all(|h| hs.contains(&h)), "high {:?}", hs);
    assert!((MIN_LOW..=40).all(|l| ls.contains(&l)), "low {:?}", ls);
    assert!(works(&def, MIN_HIGH, MIN_LOW, MIN_HIGH, 4, 4, HOLD + 8), "both minimal");
    assert!(!works(&def, 20, 40, 20, 3, 3, 8), "clk->Q is not below 4");
}

/// Measured input->output delay of every combinational cell, per input and
/// per transition (all assignments of the other inputs), against the
/// `delay_ticks` that STA uses. STA is optimistic wherever measured > model.
#[test]
fn comb_cell_delays_vs_model() {
    comb_delays(&CellLibrary::with_alternates(false, false), false);
}

/// The same for the comparator alternates (AGNI_CELL_XOR/MUX=cmp), only
/// the cells that differ from the classic library.
#[test]
fn cmp_cell_delays_vs_model() {
    comb_delays(&CellLibrary::with_alternates(true, true), true);
}

fn comb_delays(lib: &CellLibrary, only_cmp: bool) {
    let mut names: Vec<&String> = lib.cells.keys().collect();
    names.sort();
    let mut bad = Vec::new();
    for name in names {
        let def = &lib.cells[name];
        if name.contains("DFF") || name.contains("LATCH") || name.contains("SR") {
            continue;
        }
        if only_cmp && !def.blocks.iter().any(|b| b.block.contains("comparator")) {
            continue;
        }
        let ins: Vec<String> =
            def.ports.iter().filter(|p| p.direction == PortDirection::Input).map(|p| p.name.clone()).collect();
        let outs: Vec<String> =
            def.ports.iter().filter(|p| p.direction == PortDirection::Output).map(|p| p.name.clone()).collect();
        if ins.is_empty() || outs.is_empty() || ins.len() > 5 {
            continue;
        }
        let mut s = sim_of(def);
        let mut per = Vec::new();
        for (i, pin) in ins.iter().enumerate() {
            let mut worst = 0;
            for m in 0..(1u32 << ins.len()) {
                for (j, q) in ins.iter().enumerate() {
                    s.set_input(q, m >> j & 1 == 1).unwrap();
                }
                s.settle(200);
                let before: Vec<u8> = outs.iter().map(|o| s.read_output(o).unwrap()).collect();
                s.set_input(pin, m >> i & 1 == 0).unwrap();
                let mut last = 0;
                let mut prev = before.clone();
                for t in 1..=60 {
                    s.tick();
                    let now: Vec<u8> = outs.iter().map(|o| s.read_output(o).unwrap()).collect();
                    if now.iter().map(|&v| v > 0).ne(prev.iter().map(|&v| v > 0)) {
                        last = t;
                    }
                    prev = now;
                }
                worst = worst.max(last);
            }
            per.push(format!("{}={}", pin, worst));
            if worst > def.delay_ticks as i32 {
                bad.push(format!("{}.{}: {} > model {}", name, pin, worst, def.delay_ticks));
            }
        }
        println!("cell delay {} model {}: {}", name, def.delay_ticks, per.join(" "));
    }
    println!("cell delay: optimistic {:?}", bad);
    assert!(bad.is_empty(), "STA cell delays below measured: {:?}", bad);
}
