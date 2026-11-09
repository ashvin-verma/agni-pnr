//! Comparator-based alternate cells (opt-in: AGNI_CELL_XOR=cmp, AGNI_CELL_MUX=cmp).
//!
//! Redstone comparator facts used (MCHPRS rev 8734f72, verified by tests):
//! - `facing` = input (rear) side, like a repeater; output is the opposite
//!   side, 1 redstone-tick latency.
//! - subtract mode: out = rear - max(side inputs). Side inputs are read ONLY
//!   from redstone wire / repeater / comparator facing into the side (or a
//!   redstone block) -- NOT from torches or solid blocks. The rear reads
//!   wire power directly.
//! - Because subtract is strength-sensitive and our nets arrive at any
//!   strength >= the pin minimum, every operand used as a SIDE input is first
//!   normalised to 15 by a repeater whose output cell is the comparator's
//!   side (a diode output powers a neighbouring comparator side directly, so
//!   no wire is needed there). REAR operands only need to be non-zero when
//!   on (the difference rear-0 is then just >0), and every comparator output
//!   is renormalised to 15 by a repeater (XOR: one final repeater).
//!
//! XOR: M = A|B (A' and B' repeater outputs merged onto a wire row);
//!      Y = (M - A') | (M - B'). 7x7 instead of 7x18 (no signal crossing
//!      needed: the side operands come straight from dedicated repeaters).
//! MUX: Y = (A - S') | (B - nS); S' = repeater(S), nS = torch(S') on a
//!      repeater-powered solid. 5x8 instead of 9x14.

use super::{
    in_port, out_port, repeater_south_at, solid_at, torch_south_at, wire_at, BlockPlacement,
    CellDef, Pos3,
};

fn comparator_at(x: i32, y: i32, z: i32, facing: &str) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, y, z),
        block: format!(
            "minecraft:comparator[facing={},mode=subtract,powered=false]",
            facing
        ),
    }
}

/// Repeater whose INPUT side is `facing` (east: conducts east -> west).
fn repeater_facing(x: i32, y: i32, z: i32, facing: &str) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, y, z),
        block: format!(
            "minecraft:repeater[facing={},delay=1,locked=false,powered=false]",
            facing
        ),
    }
}

pub fn xor_cmp() -> CellDef {
    let mut b = vec![
        // pins and the branch wire feeding the merge-side repeater
        wire_at(1, 0, 0),
        wire_at(2, 0, 0),
        wire_at(4, 0, 0),
        wire_at(5, 0, 0),
        // side-operand repeaters (feed the comparators' north sides) ...
        repeater_south_at(1, 0, 1),
        repeater_south_at(5, 0, 1),
        // ... and merge repeaters onto the M row
        repeater_south_at(2, 0, 1),
        repeater_south_at(4, 0, 1),
        wire_at(2, 0, 2),
        wire_at(3, 0, 2),
        wire_at(4, 0, 2),
        // C1 = M - A' (rear east, output west); C2 = M - B' (rear west, output east)
        comparator_at(1, 0, 2, "east"),
        comparator_at(5, 0, 2, "west"),
    ];
    // output merge row, kept off the comparators' south sides (z=3 empty)
    for z in 2..=4 {
        b.push(wire_at(0, 0, z));
        b.push(wire_at(6, 0, z));
    }
    for x in 1..=5 {
        b.push(wire_at(x, 0, 4));
    }
    b.push(repeater_south_at(3, 0, 5));
    b.push(wire_at(3, 0, 6));
    CellDef {
        name: "$_XOR_".into(),
        width: 7,
        height: 2,
        depth: 7,
        delay_ticks: 3,
        ports: vec![in_port("A", 1, 0), in_port("B", 5, 0), out_port("Y", 3, 6)],
        blocks: b,
    }
}

pub fn mux_cmp() -> CellDef {
    let mut b = vec![
        // ports: A x0, S x2, B x4
        wire_at(0, 0, 0),
        wire_at(2, 0, 0),
        wire_at(4, 0, 0),
        // C1 = A - S' (rear A pin wire; side E = S' repeater RSa)
        comparator_at(0, 0, 1, "north"),
        repeater_facing(1, 0, 1, "east"),
        wire_at(2, 0, 1),
        // S' -> solid -> torch = nS (wire at (3,0,4) is C2's west side)
        repeater_south_at(2, 0, 2),
        solid_at(2, 0, 3),
        torch_south_at(2, 0, 4),
        wire_at(3, 0, 4),
        // B column -> C2 = B - nS
        wire_at(4, 0, 1),
        wire_at(4, 0, 2),
        wire_at(4, 0, 3),
        comparator_at(4, 0, 4, "north"),
        // output normalisers
        repeater_south_at(0, 0, 2),
        repeater_south_at(4, 0, 5),
        wire_at(4, 0, 6),
        wire_at(2, 0, 7),
    ];
    for z in 3..=6 {
        b.push(wire_at(0, 0, z));
    }
    for x in 1..=3 {
        b.push(wire_at(x, 0, 6));
    }
    CellDef {
        name: "$_MUX_".into(),
        width: 5,
        height: 2,
        depth: 8,
        delay_ticks: 5,
        ports: vec![
            in_port("A", 0, 0),
            in_port("B", 4, 0),
            in_port("S", 2, 0),
            out_port("Y", 2, 7),
        ],
        blocks: b,
    }
}

/// Port-model corrections the generic wire-BFS cannot derive (it does not
/// model comparators). The values are checked against the real engine by
/// the sweep tests in `sim::mc_cmp_tests`.
pub fn apply_port_overrides(def: &mut CellDef) {
    let is_cmp = def.blocks.iter().any(|b| b.block.contains("comparator"));
    if !is_cmp {
        return;
    }
    if def.name == "$_MUX_" {
        for p in def.ports.iter_mut() {
            if p.name == "Y" {
                // weakest source: C1 via repeater R1 at (0,0,3), 6 wire hops
                // to Y (the BFS would report the stronger east source)
                p.drive_strength = 9;
            }
        }
    }
}
