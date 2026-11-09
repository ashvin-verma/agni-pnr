//! Complex (multi-input / compound) gates. Redstone gets multi-input OR
//! for free (wire merge) and every torch is a NOR over whatever wires
//! point into its attach solid, so wide and AND-OR-INVERT gates cost far
//! less than trees of 2-input gates (fewer cells, fewer nets to route).
//!
//! Building blocks (all inputs on the z=0 edge at spacing 2, y=0):
//!   * T lane  (inverting):  wire z0 -> solid z1 -> torch z2   (torch feeds row z3)
//!   * R lane  (diode):      wire z0 -> repeater z1 -> wire z2 (wire feeds row z3)
//!   * merge row z3 joins lane outputs (OR of lane outputs); N-S tap wire at z4
//!   * optional inverter stage: tap -> solid -> torch -> output wire
//! Layout rules respected (see celllib/mod.rs): every torch-attach solid is
//! fed by a N-S tap or a wire LINE that ends pointing into it; wire merges
//! are bidirectional so external inputs only enter through repeater diodes
//! or torches (never wired directly to another net's merge).

use super::*;

fn rep_north(x: i32, z: i32) -> BlockPlacement {
    repeater_south_at(x, 0, z)
}

#[derive(Clone, Copy, PartialEq)]
enum Lane {
    T, // torch (inverting)
    R, // repeater (non-inverting)
}

fn lane(blocks: &mut Vec<BlockPlacement>, kind: Lane, x: i32) {
    blocks.push(wire_at(x, 0, 0));
    match kind {
        Lane::T => {
            blocks.push(solid_at(x, 0, 1));
            blocks.push(torch_south_at(x, 0, 2));
        }
        Lane::R => {
            blocks.push(rep_north(x, 1));
            blocks.push(wire_at(x, 0, 2));
        }
    }
}

/// Lanes at x=0,2,4.. + merge row at z3 spanning them. Returns the row's
/// x range end.
fn lanes_and_row(blocks: &mut Vec<BlockPlacement>, kinds: &[Lane], x0: i32) -> i32 {
    for (i, k) in kinds.iter().enumerate() {
        lane(blocks, *k, x0 + 2 * i as i32);
    }
    let end = x0 + 2 * (kinds.len() as i32 - 1);
    for x in x0..=end {
        blocks.push(wire_at(x, 0, 3));
    }
    end
}

const NAMES: [&str; 4] = ["A", "B", "C", "D"];

/// OR-of-lanes cell (optionally inverted by a torch stage).
fn merge_cell(name: &str, kinds: &[Lane], invert: bool) -> CellDef {
    let n = kinds.len() as i32;
    let mut blocks = Vec::new();
    let end = lanes_and_row(&mut blocks, kinds, 0);
    // tap column: centred under the row (between lanes when n is even)
    let xo = if n % 2 == 0 { n - 1 } else { n - 1 };
    let xo = if n == 2 { 1 } else { xo };
    blocks.push(wire_at(xo, 0, 4));
    let (depth, yz) = if invert {
        blocks.push(solid_at(xo, 0, 5));
        blocks.push(torch_south_at(xo, 0, 6));
        blocks.push(wire_at(xo, 0, 7));
        (8, 7)
    } else {
        (5, 4)
    };
    let mut ports: Vec<CellPort> = (0..n)
        .map(|i| in_port(NAMES[i as usize], 2 * i, 0))
        .collect();
    ports.push(out_port("Y", xo, yz));
    let _ = end;
    CellDef {
        name: name.into(),
        width: 2 * n - 1,
        height: 2,
        depth,
        delay_ticks: if invert { 2 } else { 1 },
        ports,
        blocks,
    }
}

/// Final stage: solid S2 at (sx,0,7) fed by wire lines from the left and/or
/// right ending against it, torch below, output wire.
fn final_stage(blocks: &mut Vec<BlockPlacement>, sx: i32) {
    blocks.push(solid_at(sx, 0, 7));
    blocks.push(torch_south_at(sx, 0, 8));
    blocks.push(wire_at(sx, 0, 9));
}

/// AND stage for two T lanes at x0,x0+2: tap x0+1, solid, torch (X = A&B),
/// then a 2-wire line ending against the final solid on the `toward` side.
fn and_half(blocks: &mut Vec<BlockPlacement>, x0: i32, left: bool) {
    lanes_and_row(blocks, &[Lane::T, Lane::T], x0);
    let t = x0 + 1;
    blocks.push(wire_at(t, 0, 4));
    blocks.push(solid_at(t, 0, 5));
    blocks.push(torch_south_at(t, 0, 6));
    // torch powers (t,0,7); line continues toward the final solid at x0+3 (left half)
    // or x0-1 (right half)
    blocks.push(wire_at(t, 0, 7));
    blocks.push(wire_at(if left { t + 1 } else { t - 1 }, 0, 7));
}

/// Y = !((A&B) | C)
fn aoi3() -> CellDef {
    let mut blocks = Vec::new();
    and_half(&mut blocks, 0, true);
    final_stage(&mut blocks, 3);
    // C: pin x5 -> diode -> column -> corner (5,7) -> (4,7) ends against S2
    blocks.push(wire_at(5, 0, 0));
    blocks.push(rep_north(5, 1));
    for z in 2..=7 {
        blocks.push(wire_at(5, 0, z));
    }
    blocks.push(wire_at(4, 0, 7));
    CellDef {
        name: "$_AOI3_".into(),
        width: 6,
        height: 2,
        depth: 10,
        delay_ticks: 3,
        ports: vec![
            in_port("A", 0, 0),
            in_port("B", 2, 0),
            in_port("C", 5, 0),
            out_port("Y", 3, 9),
        ],
        blocks,
    }
}

/// Y = !((A&B) | (C&D))
fn aoi4() -> CellDef {
    let mut blocks = Vec::new();
    and_half(&mut blocks, 0, true);
    and_half(&mut blocks, 4, false);
    final_stage(&mut blocks, 3);
    CellDef {
        name: "$_AOI4_".into(),
        width: 7,
        height: 2,
        depth: 10,
        delay_ticks: 3,
        ports: vec![
            in_port("A", 0, 0),
            in_port("B", 2, 0),
            in_port("C", 4, 0),
            in_port("D", 6, 0),
            out_port("Y", 3, 9),
        ],
        blocks,
    }
}

/// NOR half: two R lanes at x0,x0+2, tap at x0+2, torch (X = !(A|B)) -> (x0+2,0,7)
fn nor_half(blocks: &mut Vec<BlockPlacement>, x0: i32, t: i32) {
    lanes_and_row(blocks, &[Lane::R, Lane::R], x0);
    blocks.push(wire_at(t, 0, 4));
    blocks.push(solid_at(t, 0, 5));
    blocks.push(torch_south_at(t, 0, 6));
}

/// Y = !((A|B) & C)  = NOR(A,B) | !C
fn oai3() -> CellDef {
    let mut blocks = Vec::new();
    nor_half(&mut blocks, 0, 2);
    // !C lane with a refresh repeater, joining the z7 merge row at x4
    blocks.push(wire_at(4, 0, 0));
    blocks.push(solid_at(4, 0, 1));
    blocks.push(torch_south_at(4, 0, 2));
    for z in 3..=5 {
        blocks.push(wire_at(4, 0, z));
    }
    blocks.push(rep_north(4, 6));
    for x in 2..=4 {
        blocks.push(wire_at(x, 0, 7));
    }
    blocks.push(wire_at(3, 0, 8));
    CellDef {
        name: "$_OAI3_".into(),
        width: 5,
        height: 2,
        depth: 9,
        delay_ticks: 3,
        ports: vec![
            in_port("A", 0, 0),
            in_port("B", 2, 0),
            in_port("C", 4, 0),
            out_port("Y", 3, 8),
        ],
        blocks,
    }
}

/// Y = !((A|B) & (C|D))
fn oai4() -> CellDef {
    let mut blocks = Vec::new();
    nor_half(&mut blocks, 0, 2);
    nor_half(&mut blocks, 4, 4);
    for x in 2..=4 {
        blocks.push(wire_at(x, 0, 7));
    }
    blocks.push(wire_at(3, 0, 8));
    CellDef {
        name: "$_OAI4_".into(),
        width: 7,
        height: 2,
        depth: 9,
        delay_ticks: 3,
        ports: vec![
            in_port("A", 0, 0),
            in_port("B", 2, 0),
            in_port("C", 4, 0),
            in_port("D", 6, 0),
            out_port("Y", 3, 8),
        ],
        blocks,
    }
}

/// XNOR = NAND-lane/OR-lane AND-stage minus its final inverter: the two
/// inverted lane outputs merge on (2,0,13) and (2,0,14) is Y.
fn xnor() -> CellDef {
    let x = xor_gate();
    let blocks: Vec<BlockPlacement> = x.blocks.into_iter().filter(|b| b.pos.z <= 14).collect();
    CellDef {
        name: "$_XNOR_".into(),
        width: 7,
        height: 4,
        depth: 15,
        delay_ticks: 3,
        ports: vec![in_port("A", 1, 0), in_port("B", 5, 0), out_port("Y", 2, 14)],
        blocks,
    }
}

pub fn register(cells: &mut HashMap<String, CellDef>) {
    use Lane::*;
    let mut add = |c: CellDef| {
        cells.insert(c.name.clone(), c);
    };
    add(merge_cell("$_NAND3_", &[T, T, T], false));
    add(merge_cell("$_NAND4_", &[T, T, T, T], false));
    add(merge_cell("$_AND3_", &[T, T, T], true));
    add(merge_cell("$_AND4_", &[T, T, T, T], true));
    add(merge_cell("$_OR3_", &[R, R, R], false));
    add(merge_cell("$_OR4_", &[R, R, R, R], false));
    add(merge_cell("$_NOR3_", &[R, R, R], true));
    add(merge_cell("$_NOR4_", &[R, R, R, R], true));
    // Y = A & !B  (yosys $_ANDNOT_), Y = A | !B ($_ORNOT_)
    add(merge_cell("$_ANDNOT_", &[T, R], true));
    add(merge_cell("$_ORNOT_", &[R, T], false));
    add(aoi3());
    add(aoi4());
    add(oai3());
    add(oai4());
    add(xnor());
}

/// Worst-case output drive: the weakest strength the output pin can see
/// when only ONE power injector (torch/repeater) feeding it is active.
/// The shared BFS takes the best injector, which overstates multi-lane
/// merge cells (e.g. OR4 where only the far lane is high).
fn worst_drive(blocks: &[BlockPlacement], pin: Pos3) -> i32 {
    use std::collections::{HashMap, HashSet, VecDeque};
    let wires: HashSet<Pos3> = blocks
        .iter()
        .filter(|b| b.block.contains("redstone_wire"))
        .map(|b| b.pos)
        .collect();
    let mut worst = i32::MAX;
    for b in blocks {
        let seeds: Vec<Pos3> = if b.block.contains("torch") {
            [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .map(|&(dx, dz)| Pos3::new(b.pos.x + dx, b.pos.y, b.pos.z + dz))
                .collect()
        } else if b.block.contains("repeater") {
            vec![if b.block.contains("facing=north") {
                Pos3::new(b.pos.x, b.pos.y, b.pos.z + 1)
            } else if b.block.contains("facing=south") {
                Pos3::new(b.pos.x, b.pos.y, b.pos.z - 1)
            } else if b.block.contains("facing=east") {
                Pos3::new(b.pos.x - 1, b.pos.y, b.pos.z)
            } else {
                Pos3::new(b.pos.x + 1, b.pos.y, b.pos.z)
            }]
        } else {
            continue;
        };
        let mut s: HashMap<Pos3, i32> = HashMap::new();
        let mut q = VecDeque::new();
        for p in seeds {
            if wires.contains(&p) && !s.contains_key(&p) {
                s.insert(p, 15);
                q.push_back(p);
            }
        }
        while let Some(p) = q.pop_front() {
            let v = s[&p];
            if v <= 1 {
                continue;
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                for dy in [0, 1, -1] {
                    let n = Pos3::new(p.x + dx, p.y + dy, p.z + dz);
                    if wires.contains(&n) && !s.contains_key(&n) {
                        s.insert(n, v - 1);
                        q.push_back(n);
                    }
                }
            }
        }
        if let Some(&v) = s.get(&pin) {
            worst = worst.min(v);
        }
    }
    if worst == i32::MAX {
        14
    } else {
        worst
    }
}

/// Replace the best-injector drive strength of complex cells' outputs with
/// the worst-case one (the router must work for the weakest lane).
pub fn finalize_drive(cells: &mut HashMap<String, CellDef>, names: &[&str]) {
    for n in names {
        if let Some(def) = cells.get_mut(*n) {
            let blocks = def.blocks.clone();
            for p in def.ports.iter_mut() {
                if p.direction == PortDirection::Output {
                    p.drive_strength = worst_drive(&blocks, p.position);
                }
            }
        }
    }
}

pub const NAMES_ALL: [&str; 15] = [
    "$_NAND3_", "$_NAND4_", "$_AND3_", "$_AND4_", "$_OR3_", "$_OR4_", "$_NOR3_", "$_NOR4_",
    "$_ANDNOT_", "$_ORNOT_", "$_AOI3_", "$_AOI4_", "$_OAI3_", "$_OAI4_", "$_XNOR_",
];
