//! Sequential cells beyond the plain posedge DFF: enable and synchronous
//! reset flops. Same master/slave repeater-lock scheme as `$_DFF_P_`
//! (master data rep locked by C, slave data rep locked while its lock
//! line is high; data reps delay=2, lock reps delay=1 so locks win races).
//!
//! Pin convention as everywhere: inputs on the z=0 edge, outputs on
//! z=depth-1, all at y=0.

use super::*;

fn data_rep(x: i32, z: i32) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, 0, z),
        block: "minecraft:repeater[facing=north,delay=2,locked=false,powered=false]".into(),
    }
}

/// Lock repeater whose input is the wire to its EAST; it outputs west into
/// the side of a north-south data repeater at (x-1, z), locking it.
fn lock_rep_from_east(x: i32, z: i32) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, 0, z),
        block: "minecraft:repeater[facing=east,delay=1,locked=false,powered=false]".into(),
    }
}

/// Lock repeater whose input is the wire to its WEST; outputs east.
fn lock_rep_from_west(x: i32, z: i32) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, 0, z),
        block: "minecraft:repeater[facing=west,delay=1,locked=false,powered=false]".into(),
    }
}

/// Positive-edge D flip-flop with enable: Q <= E ? D : Q on rising C.
///
/// The enable is sampled by its OWN master latch (EN rep locked by C, like
/// the data master), so E may change freely while C is high (it normally
/// does — it is produced by flops that just clocked). The slave lock line is
/// L = NOT C OR NOT E_m = NAND(C, E_m): the slave opens only when C is high
/// AND the latched enable was 1; otherwise it stays locked and Q holds. No
/// D mux, no feedback net.
///
/// Columns: E x0, C x2, D x4. The C wire is a T at (2,2) feeding two lock
/// repeaters (one each side). Two torch inverters (NOT C, NOT E_m) drive the
/// merged lock row z6, which a third lock rep (3,6) carries into the slave.
fn dffe_pos() -> CellDef {
    let blocks = vec![
        // enable lane x0: E -> master rep (z2) -> E_m (z3) -> NOT E_m
        wire_at(0, 0, 0),
        wire_at(0, 0, 1),
        data_rep(0, 2),
        wire_at(0, 0, 3),
        solid_at(0, 0, 4),
        torch_south_at(0, 0, 5),
        wire_at(0, 0, 6),
        // clock column x2: T at z2 feeds both master locks, tail -> NOT C
        wire_at(2, 0, 0),
        wire_at(2, 0, 1),
        wire_at(2, 0, 2),
        lock_rep_from_east(1, 2), // locks E master
        lock_rep_from_west(3, 2), // locks D master
        wire_at(2, 0, 3),
        solid_at(2, 0, 4),
        torch_south_at(2, 0, 5),
        // lock row z6: NOT E_m + NOT C merge, slave lock rep at (3,6)
        wire_at(1, 0, 6),
        wire_at(2, 0, 6),
        lock_rep_from_west(3, 6),
        // data lane x4
        wire_at(4, 0, 0),
        wire_at(4, 0, 1),
        data_rep(4, 2),
        wire_at(4, 0, 3),
        wire_at(4, 0, 4),
        wire_at(4, 0, 5),
        data_rep(4, 6),
        wire_at(4, 0, 7),
        wire_at(4, 0, 8),
    ];
    CellDef {
        name: "$_DFFE_PP_".into(),
        width: 5,
        height: 2,
        depth: 9,
        delay_ticks: 4,
        ports: vec![
            in_port("D", 4, 0),
            in_port("C", 2, 0),
            in_port("E", 0, 0),
            out_port("Q", 4, 8),
        ],
        blocks,
    }
}

#[cfg(test)]
#[path = "seq_tests.rs"]
mod tests;

pub(super) fn register(cells: &mut HashMap<String, CellDef>) {
    cells.insert("$_DFFE_PP_".into(), dffe_pos());
}

/// `$_DFFE_PP_` that captures D and E on the RISING edge and changes Q on
/// the FALLING edge, the enable counterpart of `dff_fall`: the scheme of
/// `dffe_pos` plus a third latch on Q. Pins are at pitch 4, as on `dff_fall`:
/// at `dffe_pos`'s pitch 2 the approach columns of D and E wall in C.
///
/// The output latch must be closed exactly while the slave can open, which
/// is when the slave lock line L = NAND(C, E_m) is low. So its lock is
/// NOT L, taken from the lock row by the torch at (6,8); no clock wire has
/// to cross the lock row. L low at t: slave opens t+1 and moves at t+3 or
/// later; the output latch is locked at t+2.
pub(super) fn dffe_fall() -> CellDef {
    let mut blocks = vec![
        // enable lane x0: E -> master rep (z2) -> E_m (z3) -> NOT E_m
        wire_at(0, 0, 0),
        wire_at(0, 0, 1),
        data_rep(0, 2),
        wire_at(0, 0, 3),
        solid_at(0, 0, 4),
        torch_south_at(0, 0, 5),
        // clock column x4: cross at z2 feeds both master locks, tail -> NOT C
        wire_at(4, 0, 0),
        wire_at(4, 0, 1),
        wire_at(4, 0, 2),
        wire_at(3, 0, 2),
        wire_at(2, 0, 2),
        lock_rep_from_east(1, 2),
        wire_at(5, 0, 2),
        wire_at(6, 0, 2),
        lock_rep_from_west(7, 2),
        wire_at(4, 0, 3),
        solid_at(4, 0, 4),
        torch_south_at(4, 0, 5),
        // slave lock (from the lock row z6)
        lock_rep_from_west(7, 6),
        // NOT L -> output latch lock
        wire_at(5, 0, 7),
        solid_at(5, 0, 8),
        BlockPlacement {
            pos: Pos3::new(6, 0, 8),
            block: "minecraft:redstone_wall_torch[facing=east,lit=true]".into(),
        },
        lock_rep_from_west(7, 8),
        // data lane x8: master z2, slave z6, output latch z8
        wire_at(8, 0, 0),
        wire_at(8, 0, 1),
        data_rep(8, 2),
        wire_at(8, 0, 3),
        wire_at(8, 0, 4),
        wire_at(8, 0, 5),
        data_rep(8, 6),
        wire_at(8, 0, 7),
        data_rep(8, 8),
        wire_at(8, 0, 9),
    ];
    // lock row z6: NOT E_m + NOT C merge
    blocks.extend((0..=6).map(|x| wire_at(x, 0, 6)));
    CellDef {
        name: "$_DFFE_PP_".into(),
        width: 9,
        height: 2,
        depth: 10,
        delay_ticks: 5,
        ports: vec![
            in_port("D", 8, 0),
            in_port("C", 4, 0),
            in_port("E", 0, 0),
            out_port("Q", 8, 9),
        ],
        blocks,
    }
}

/// Drop-in `$_DFF_P_` that captures D on the RISING edge but changes Q only
/// on the FALLING edge (`AGNI_DFF=fall`). A third latch, locked while C is
/// high, follows the slave, so a flop whose clock arrives late can never
/// see the new Q of an early flop: hold slack grows by the clock high time
/// and any skew < high is safe. Footprint and pins equal `dff_pos`, so a
/// placement fits both; routes do not carry over, because the y=1 wire and
/// the torch forbid wires at y=2 that `dff_pos` allows.
///
/// Lane x1: master z1 (locked by C), slave z3 (locked by NOT C), output
/// latch z5 (locked by C through the rail repeater (5,4)). After C rises
/// the output latch locks at +2; the slave's new value appears at +4.
/// NOT C: a staircase wire on top of the solid (4,0,3) drives its torch.
pub(super) fn dff_fall() -> CellDef {
    let blocks = vec![
        wire_at(1, 0, 0),
        data_rep(1, 1),
        wire_at(1, 0, 2),
        data_rep(1, 3),
        wire_at(1, 0, 4),
        data_rep(1, 5),
        wire_at(1, 0, 6),
        // clock rail
        wire_at(5, 0, 0),
        wire_at(5, 0, 1),
        wire_at(5, 0, 2),
        wire_at(5, 0, 3),
        repeater_south_at(5, 0, 4),
        wire_at(5, 0, 5),
        // C -> master lock
        wire_at(4, 0, 1),
        wire_at(3, 0, 1),
        lock_rep_from_east(2, 1),
        // NOT C -> slave lock
        solid_at(4, 0, 3),
        wire_at(4, 1, 3),
        BlockPlacement {
            pos: Pos3::new(3, 0, 3),
            block: "minecraft:redstone_wall_torch[facing=west,lit=true]".into(),
        },
        lock_rep_from_east(2, 3),
        // C -> output latch lock
        wire_at(4, 0, 5),
        wire_at(3, 0, 5),
        lock_rep_from_east(2, 5),
    ];
    CellDef {
        name: "$_DFF_P_".into(),
        width: 6,
        height: 2,
        depth: 7,
        delay_ticks: 4,
        ports: vec![in_port("D", 1, 0), in_port("C", 5, 0), out_port("Q", 1, 6)],
        blocks,
    }
}

/// Delay of the pulse generator's repeater in the pulsed-latch flops: the
/// latch is open for `PULSE_REP_DELAY - 1` rt (2) after C rises.
pub const PULSE_REP_DELAY: u32 = 3;
/// Pulsed-latch capture window relative to C rising at the C pin, padding
/// repeaters at delay 1 (MCHPRS, `pulse_capture_window`): a D/E change at
/// or before -PULSE_SETUP is captured, one at or after PULSE_HOLD is not.
/// A pad of p rt moves both p rt earlier (setup + p, hold - p).
/// Measured: D is captured up to 0 and not from +1 (setup 2 and hold 2
/// keep 2 and 1 rt of margin); E (it acts through its torch) up to -2
/// (rising) / -1 (falling) and not from 0, hence E setup 3.
pub const PULSE_SETUP: i32 = 2;
pub const PULSE_SETUP_E: i32 = 3;
pub const PULSE_HOLD: i32 = 2;
/// Shortest C high and low time the pulse generator needs (`pulse_min_widths`).
pub const PULSE_MIN_HALF: i32 = 6;

/// Pulse generator + lock repeater shared by `dff_pulse` and `dffe_pulse`:
/// C pin at (4,0,0), lock repeater L at (1,0,3) facing into the side of the
/// latch S at (0,0,3). The lock line (dust z3, x2..4) is NOT C (torch (2,0,2)
/// on the solid (2,0,1) that the C spur points into) OR C delayed by the
/// repeater (4,0,2). C rises at 0: torch off at 1, delayed C on at d, so the
/// lock line is low for [1, d) and S is open for [2, d+1). On the fall the
/// torch relights at +1 before delayed C drops at +d: no second pulse.
fn pulse_gen(d: u32) -> Vec<BlockPlacement> {
    vec![
        wire_at(4, 0, 0),
        wire_at(4, 0, 1),
        wire_at(3, 0, 1),
        solid_at(2, 0, 1),
        torch_south_at(2, 0, 2),
        BlockPlacement {
            pos: Pos3::new(4, 0, 2),
            block: format!("minecraft:repeater[facing=north,delay={},locked=false,powered=false]", d),
        },
        wire_at(4, 0, 3),
        wire_at(3, 0, 3),
        wire_at(2, 0, 3),
        lock_rep_from_east(1, 3),
    ]
}

/// Hold-padding repeaters of the pulsed-latch flops, per capture pin:
/// cell-relative positions. Built at delay 1; `pad` (0..=6 rt) is spread
/// over the two after routing (`sim::hold::pad_pulse`, exporter).
pub const PULSE_PADS: [(&str, [(i32, i32, i32); 2]); 2] = [("D", [(0, 0, 1), (0, 0, 2)]), ("E", [(8, 0, 1), (8, 0, 2)])];
pub const PULSE_PAD_MAX: u32 = 6;

/// Delays of the two padding repeaters for `pad` extra rt.
pub fn pad_delays(pad: u32) -> [u32; 2] {
    let p = pad.min(PULSE_PAD_MAX);
    [1 + p.min(3), 1 + p.saturating_sub(3)]
}

fn rep_n(x: i32, z: i32) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, 0, z),
        block: "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]".into(),
    }
}

/// The latch S (delay 1) on lane x0: D pin (0,0,0), two padding repeaters,
/// S (0,0,3), Q (0,0,4).
fn pulse_latch_lane() -> Vec<BlockPlacement> {
    vec![
        wire_at(0, 0, 0),
        rep_n(0, 1),
        rep_n(0, 2),
        BlockPlacement {
            pos: Pos3::new(0, 0, 3),
            block: "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]".into(),
        },
        wire_at(0, 0, 4),
    ]
}

/// Pulsed-latch `$_DFF_P_` (`AGNI_DFF=pulse`): one repeater-lock latch S
/// plus its own pulse generator (docs/primitives.md, docs/cell_lib.md).
/// Captures D in the pulse after C rises and launches Q at once (clk->Q 3);
/// it is transparent while open, so hold is positive (a change of D must
/// reach S after the pulse ends). 5 x 5 instead of 6 x 7.
pub(super) fn dff_pulse() -> CellDef {
    dff_pulse_d(PULSE_REP_DELAY)
}

pub(super) fn dff_pulse_d(d: u32) -> CellDef {
    let mut blocks = pulse_gen(d);
    blocks.extend(pulse_latch_lane());
    CellDef {
        name: "$_DFF_P_".into(),
        width: 5,
        height: 2,
        depth: 5,
        delay_ticks: 3,
        ports: vec![in_port("D", 0, 0), in_port("C", 4, 0), out_port("Q", 0, 4)],
        blocks,
    }
}

/// Pulsed-latch `$_DFFE_PP_`: `dff_pulse` with a third lock source, NOT E:
/// E pin (8,0,0), two padding repeaters, a spur pointing west into the
/// solid (6,0,3), whose torch (5,0,3) drives the lock line end (4,0,3).
/// With E low the latch never opens. 9 x 5 instead of 9 x 10.
pub(super) fn dffe_pulse() -> CellDef {
    dffe_pulse_d(PULSE_REP_DELAY)
}

pub(super) fn dffe_pulse_d(d: u32) -> CellDef {
    let mut blocks = pulse_gen(d);
    blocks.extend(pulse_latch_lane());
    blocks.extend([
        wire_at(8, 0, 0),
        rep_n(8, 1),
        rep_n(8, 2),
        wire_at(8, 0, 3),
        wire_at(7, 0, 3),
        solid_at(6, 0, 3),
        BlockPlacement {
            pos: Pos3::new(5, 0, 3),
            block: "minecraft:redstone_wall_torch[facing=west,lit=true]".into(),
        },
    ]);
    CellDef {
        name: "$_DFFE_PP_".into(),
        width: 9,
        height: 2,
        depth: 5,
        delay_ticks: 3,
        ports: vec![
            in_port("D", 0, 0),
            in_port("C", 4, 0),
            in_port("E", 8, 0),
            out_port("Q", 0, 4),
        ],
        blocks,
    }
}
