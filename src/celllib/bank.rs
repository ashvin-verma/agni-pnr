//! Tape bank: the macro of the sequential weight store (docs/dense_rom.md,
//! section 7). A wide-word synchronous ROM built from wave ROM stacks
//! (`wave.rs`: the cell, the planes and the latch row are the proven ones)
//! with a read-enable pin and, for LATENCY 2, an output row.
//!
//! Pins: `C`, `EN`, `A[i]`, `D[b]`. A and EN are taken by falling-launch
//! flops inside the macro (as the ROM's address is).
//!
//!   first row   word <= EN ? image[A] : word      at every rise of C
//!   output row  D    <= word                      at every rise of C (LATENCY 2)
//!   LATENCY 1:  D = word
//!
//! The address is plain binary: slot (low bits), stack, plane (top bits).
//! `slots * stacks` is a power of two, so the valid range 0..words is
//! contiguous; an address at or past `words` reads 0.
//!
//! LATENCY 2: the read launched by one fall of C is captured by the output
//! row at the next fall. That inner path is a register-to-register path of
//! the design: `BankTiming::period_floor` is its raw length and the STA
//! applies the usual margin to it.
//!
//! # Layout (flat: pin level y 0, stack roof level `YR` = 2)
//!
//! ```text
//!   z 0      pins, flops (x >= W0), pulse generators (x 4..11)
//!            head: EN gate, stack-address rows, plane decoder, delay band
//!   z zh0    stack 0, stack 1, ... (pitch 2 n + 4), all of them alike
//!   zl1      first latch row     zl2   output row      D pins (south face)
//! ```
//!
//! **Stacks.** A stack is `planes` planes of `bits` groups x `slots / 2`
//! cells (`wave::planes`, the plane gates on the north side of the launch
//! row). The stacks stand one behind the other along z. Their select strip
//! is columns 0..7:
//!
//! ```text
//!   x 0   lines along z, one above the other: LT (launch pulse) at YR, LK
//!         (lock of the first row) at YR-2, rail i (stack address bit i) at
//!         YR-4-2i, LK2 (lock of the output row) below the last rail
//!   x 1   tap repeaters      x 2  glass OR ladder of the rails' mismatches
//!   x 3   roof gate: LT passes if no rail mismatches this stack's number
//!   x 4   plane lines ("plane p not selected") at the plane levels
//!   x 5   repeater           x 6  staircase down to the launch ladder
//!   x 7   plane gates -> launch lines
//! ```
//!
//! **One latency for all.** Every line along z (LT, LK, the rails, the
//! plane lines, and the exit lines of the groups on the roof) carries its
//! repeaters on the same rows (`Lines`). The launch pulse walks south to its
//! stack and the word walks the rest of the way south on the exit lines, so
//! every stack's word 0 is at the first latch row at the same rt, and the
//! lock pulse that walks the whole way needs no knowledge of the stack.
//!
//! **Head.** The wave ROM's: C's fall makes a 4 rt pulse, a chain delays it
//! until the levels it meets are in place, and the EN gate lets it through
//! or not (EN low: no launch, no strobe, the first row keeps its word). The
//! pulse X1 then goes to the launch line and through the delay band (3 rt
//! per slot, chosen by the slot bits) to the lock line of the first row. A
//! second edge detector on C's fall, not gated by EN, makes the lock pulse
//! of the output row.
//!
//! **D late or early** (`BankSpec::early`). The output row is at the D pins
//! (south face), C at the north face. By default its lock pulse walks south
//! on the shared repeater rows like the word: shortest inner path, D late.
//! `early` gives the pulse its own line, with a repeater only every 16 rows
//! and every 4 groups, and starts it one repeater after C: D is final about
//! 40 rt earlier (3,584 words) and the inner path that much longer.
use super::mem::{self, Builder, RfTiming, GUARD};
use super::wave::{stage_plan, GLASS, LEVEL_LEAD, LOCK_LEAD, LOCK_LOW, TOKEN, TW_MIN, XB, XC, ZF};
use super::{CellDef, Pos3};
use crate::sim::clocked::{Backend, Engine};
use anyhow::{ensure, Result};
use std::collections::{BTreeMap, HashMap, VecDeque};

/// Bumped whenever the geometry changes (timing cache key).
pub const GEOMETRY_VERSION: u32 = 1;
/// first array column (0..7 is the select strip)
const X0: i32 = 8;
/// stack roof level: two levels over the pins, so that the first row and the
/// lock lines fit under the lines that pass over the stacks
const YR: i32 = 2;
/// rt from the rise of a stack's launch-ladder base to word 0 at the
/// stack's own ladder top, group 0
const KC: i32 = 9;
/// longest pitch between two repeaters of a line along z
const LINE_EVERY: i32 = 14;
/// more stacks need more rail levels than a dust ladder can climb
const MAX_STACKS: i32 = 32;
/// first flop column and flop pitch: 13 flops (EN and 12 address bits) are
/// as wide as 32 bits of array
const W0: i32 = 13;
const SLOT_X: i32 = 7;
/// the head's rows (y 2) follow each other at this pitch: the row and the
/// two rows of its taps, one free
const ROW_Z: i32 = 4;

fn slot_x(s: i32) -> i32 {
    W0 + SLOT_X * s
}

/// Does a y 2 row of the head carry a repeater at column x? Over the true
/// literal of every address bit, and once before the delay band's columns
/// (at XB + 3 the band needs the row's dust).
fn row_rep(x: i32) -> bool {
    x == W0 + 2 || (x > W0 && (x - W0) % SLOT_X == 0)
}

/// Row at y 2 flowing west from `x_from` down to `x_to`.
fn row_west(b: &mut Builder, x_from: i32, x_to: i32, z: i32, net: &str) {
    for x in x_to..=x_from {
        if row_rep(x) && x < x_from {
            b.rep(x, 2, z, "east", 1);
        } else {
            b.wn(x, 2, z, net);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankSpec {
    /// word width, 1..=64
    pub bits: i32,
    /// words per plane of one stack (2 per cell row): 16 or 32
    pub slots: i32,
    /// stacks in a row; `slots * stacks` is a power of two
    pub stacks: i32,
    /// planes per stack, 1..=7
    pub planes: i32,
    /// 1 = D is the first row, 2 = D is the output row
    pub latency: i32,
    /// 0 = flat (pins on the roof), D > 0 = roof D blocks below the pin layer
    pub tier: i32,
    /// LATENCY 2: when the output row takes its word. false: its lock pulse
    /// walks to the row on the data's repeater grid, so the inner path is
    /// short and D is late. true: the pulse takes the fastest line there is,
    /// D is early and the inner path longer by as much
    pub early: bool,
}

/// rt the output row's lock line is behind its first dust at bit `g`: 1 rt
/// per group on the walking line (as everywhere else), 1 rt per 4 groups on
/// the fast one.
pub(crate) fn row2_lag(spec: &BankSpec, g: i32) -> i32 {
    if spec.early {
        (g + 1) / 4
    } else {
        g
    }
}

impl BankSpec {
    /// address bits below the plane field
    pub fn low_bits(&self) -> i32 {
        (self.slots * self.stacks).trailing_zeros() as i32
    }
    pub fn plane_bits(&self) -> i32 {
        (32 - (self.planes as u32 - 1).leading_zeros()) as i32
    }
    /// address pins
    pub fn abits(&self) -> i32 {
        self.low_bits() + self.plane_bits()
    }
    /// stored words: 0..words is the valid address range
    pub fn words(&self) -> usize {
        (self.planes * self.stacks * self.slots) as usize
    }
    /// (plane, stack, slot) of an address, None past the last word (reads 0)
    pub fn locate(&self, addr: u64) -> Option<(i32, i32, i32)> {
        if addr as usize >= self.words() {
            return None;
        }
        let a = addr as i32;
        Some((a >> self.low_bits(), (a / self.slots) % self.stacks, a % self.slots))
    }
    fn index(&self, plane: i32, stack: i32, slot: i32) -> usize {
        ((plane * self.stacks + stack) * self.slots + slot) as usize
    }
    /// parts level of plane `p`
    fn f(&self, p: i32) -> i32 {
        YR - 2 * (self.planes - p)
    }
    /// chain A's column of group `g` (the bus is at +1, chain B at +2)
    fn xa(&self, g: i32) -> i32 {
        X0 + 3 * g
    }
    fn slot_bits(&self) -> i32 {
        self.slots.trailing_zeros() as i32
    }
    fn stack_bits(&self) -> i32 {
        self.stacks.trailing_zeros() as i32
    }
    fn y_rail(&self, i: i32) -> i32 {
        YR - 4 - 2 * i
    }
    fn y_lk2(&self) -> i32 {
        YR - 4 - 2 * self.stack_bits()
    }
}

/// Is this a shape the generator builds?
pub fn fits(spec: &BankSpec) -> bool {
    (1..=64).contains(&spec.bits)
        && matches!(spec.slots, 16 | 32)
        && (1..=MAX_STACKS).contains(&spec.stacks)
        && (spec.slots * spec.stacks).count_ones() == 1
        && (1..=7).contains(&spec.planes)
        // the launch staircase of a stack ends north of the next stack
        && 2 * spec.planes + 2 <= spec.slots
        && matches!(spec.latency, 1 | 2)
        && (spec.latency == 2 || !spec.early)
}

/// The shape for a bank of `depth` words of `bits` bits: the fewest planes
/// that hold it on 7 x 2^k words, with `slots` words per plane and stack.
pub fn shape(depth: usize, bits: i32, slots: i32, latency: i32, tier: i32, early: bool) -> Option<BankSpec> {
    let mut per_plane = slots as usize;
    while 7 * per_plane < depth {
        per_plane *= 2;
    }
    let planes = depth.div_ceil(per_plane).max(1) as i32;
    let spec = BankSpec { bits, slots, stacks: (per_plane / slots as usize) as i32, planes, latency, tier, early: early && latency == 2 };
    fits(&spec).then_some(spec)
}

/// Raw (no margin) period floor of a LATENCY 2 shape in rt, from the
/// generator's own bookkeeping (no blocks of the stacks, no simulation):
/// exactly the `BankTiming::period_floor` of the built macro. For a LATENCY
/// 1 shape: the floor it would have with an output row.
pub fn floor_of(spec: &BankSpec) -> i32 {
    let two = BankSpec { latency: 2, ..spec.clone() };
    settle(&two).times().inner + GUARD
}

/// What the flow needs to know about a built bank besides its blocks.
#[derive(Debug, Clone)]
pub struct BankMeta {
    pub spec: BankSpec,
    /// `spec.words()` words
    pub data: Vec<u64>,
    /// clock pin of every input flop (cell-relative)
    pub flop_c: Vec<(String, Pos3)>,
    /// Q and D pins of the input flops (cell-relative): A[0..abits], then EN
    pub flop_q: Vec<Pos3>,
    pub flop_d: Vec<Pos3>,
    /// the first row's output block of every bit (cell-relative): powered = 1
    pub row1: Vec<Pos3>,
    /// the block that is word 0, bit 0 (`BankMeta::cell`)
    pub cell0: Pos3,
}

impl BankMeta {
    /// The block that stores one bit: a solid is a 1, a repeater a 0.
    pub fn cell(&self, word: usize, bit: usize) -> Option<Pos3> {
        let (p, k, s) = self.spec.locate(word as u64)?;
        if bit >= self.spec.bits as usize {
            return None;
        }
        Some(self.cell0 + Pos3::new(3 * bit as i32 + 2 * (s & 1), 2 * p, (self.spec.slots + 4) * k - 2 * (s >> 1)))
    }
}

/// Timing of a built bank, all in rt after C falls at the macro's C pin
/// (the flops inside launch on the fall): the generator's numbers, checked
/// in MCHPRS, with `GUARD` on every edge.
#[derive(Debug, Clone, Copy)]
pub struct BankTiming {
    /// `access`: D final. `setup`/`hold`: A and EN around the rise of C.
    /// `min_high`: shortest proven clock high time.
    pub rf: RfTiming,
    /// earliest change of a D pin
    pub d_min: i32,
    /// the first row is final (the read launched by this fall, EN high)
    pub row1_ready: i32,
    /// earliest change of the first row
    pub row1_min: i32,
    /// LATENCY 2: bit 0's output latch is open within [out_open, out_close)
    /// (bit g is `row2_lag` rt later). No guard
    pub out_open: i32,
    pub out_close: i32,
    /// LATENCY 2: least period, before the STA's margin, at which the output
    /// row takes the word of the read before (0 with LATENCY 1)
    pub period_floor: i32,
    /// LATENCY 2: rt between the output row's close and the first row's
    /// earliest change (the hold of the inner path). No guard
    pub out_hold: i32,
    /// bound on scheduled block ticks of this bank in one game tick
    pub tick_peak: u32,
}

/// Row map of one layout.
#[derive(Clone, Copy)]
struct Rows {
    /// heads row of stack 0
    zh0: i32,
    pitch: i32,
    planes: i32,
    stacks: i32,
}

impl Rows {
    fn zh(&self, k: i32) -> i32 {
        self.zh0 + k * self.pitch
    }
    /// launch row of stack k
    fn zl(&self, k: i32) -> i32 {
        self.zh(k) + 3
    }
    /// roof gate row of stack k
    fn zg(&self, k: i32) -> i32 {
        self.zl(k) + 2 * self.planes + 2
    }
    /// "heads row" of the first latch row (`wave::roof_latches`)
    fn zl1(&self) -> i32 {
        self.zg(self.stacks - 1) + 1
    }
    /// the same for the output row
    fn zl2(&self) -> i32 {
        self.zl1() + 6
    }
}

/// The repeater rows shared by all lines along z.
struct Lines {
    /// one row that carries repeaters (each stack's exit repeater)
    z0: i32,
    pitch: i32,
    offs: Vec<i32>,
}

impl Lines {
    fn new(zh0: i32, pitch: i32) -> Lines {
        let k = (pitch + LINE_EVERY - 1) / LINE_EVERY;
        Lines { z0: zh0 + 4, pitch, offs: (0..k).map(|j| j * pitch / k).collect() }
    }
    fn is_rep(&self, z: i32) -> bool {
        self.offs.contains(&(z - self.z0).rem_euclid(self.pitch))
    }
    /// A line along z flowing south, a repeater on every shared row but
    /// never on its first or last; returns their number. Dust after the
    /// n-th repeater is net `net.n`.
    fn lay(&self, b: &mut Builder, x: i32, y: i32, z_a: i32, z_b: i32, net: &str) -> i32 {
        let mut n = 0;
        for z in z_a..=z_b {
            if z > z_a && z < z_b && self.is_rep(z) {
                b.rep(x, y, z, "north", 1);
                n += 1;
            } else {
                b.wn(x, y, z, &seg(net, n));
            }
        }
        n
    }
    /// shared rows strictly between two rows
    fn between(&self, z_a: i32, z_b: i32) -> i32 {
        ((z_a + 1)..z_b).filter(|&z| self.is_rep(z)).count() as i32
    }
}

fn seg(net: &str, n: i32) -> String {
    if n == 0 {
        net.to_string()
    } else {
        format!("{}.{}", net, n)
    }
}

/// One layout: blocks and the generator's own timing (flat, rt after C falls
/// at the C pin).
struct Layout {
    b: Builder,
    ports: Vec<super::CellPort>,
    flop_c: Vec<(String, Pos3)>,
    flop_q: Vec<Pos3>,
    flop_d: Vec<Pos3>,
    rows: Rows,
    spec: BankSpec,
    /// word 0 of any stack at the first row's input, group 0
    t_din: i32,
    /// the first row's lock line falls (its first dust), slot 0
    t_lock: i32,
    /// the output row's lock line falls
    t_lock2: i32,
    /// least lead of an address-decoded level over the pulse it gates
    lead: i32,
    tw: i32,
    pad: i32,
    trim: i32,
}

/// The windows of a layout (flat, no guard), all from `t_lock`, `t_lock2`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Times {
    /// first row: earliest and latest change of any bit after a fall
    pub row1_first: i32,
    pub row1_last: i32,
    /// output row, the same
    pub row2_first: i32,
    pub row2_last: i32,
    /// bit 0's output latch: unlocked and locked again
    pub out_open: i32,
    pub out_close: i32,
    /// the inner path: the period at which the last slot's bit is at the
    /// output latch's input just as that unlocks
    pub inner: i32,
}

impl Layout {
    /// A latch follows its lock line's dust by the lock repeater (1 rt) and
    /// its own delay (1 rt); a 0 after a 1 comes 1 rt later still.
    fn times(&self) -> Times {
        let (last, g) = (3 * (self.spec.slots - 1), self.spec.bits - 1);
        let (t1, t2) = (self.t_lock, self.t_lock2);
        let lag = |g: i32| row2_lag(&self.spec, g);
        // the bit whose latch opens the longest before its word is there
        let behind = (0..=g).map(|g| g - lag(g)).max().unwrap();
        Times {
            row1_first: t1 + 2,
            row1_last: t1 + last + g + 3,
            row2_first: t2 + 2,
            row2_last: t2 + lag(g) + 3,
            out_open: t2 + 1,
            out_close: t2 + LOCK_LOW + 1,
            // bit g: (t1 + last + g + 3) - (t2 + lag(g) + 1)
            inner: t1 + last + 3 + behind - (t2 + 1),
        }
    }
}

/// From the dust at (x, 0, z) one level down per row southwards to level
/// `y_to`, then a repeater; returns the row after it.
fn descend(b: &mut Builder, x: i32, z: i32, y_to: i32, net: &str) -> i32 {
    for k in 1..=(-y_to) {
        b.wn(x, -k, z + k, net);
    }
    b.rep(x, y_to, z - y_to + 1, "north", 1);
    z - y_to + 2
}

/// Stack `k`: planes, ladders, plane gates, roof gate, exit lines.
fn stack(b: &mut Builder, spec: &BankSpec, rows: &Rows, lines: &Lines, k: i32, data: &[u64]) {
    let (zh, zl, zg) = (rows.zh(k), rows.zl(k), rows.zg(k));
    let planes = spec.planes;
    for p in 0..planes {
        let f = spec.f(p);
        for g in 0..spec.bits {
            let xa = spec.xa(g);
            let (xb, xc) = (xa + 1, xa + 2);
            for i in 0..(spec.slots / 2) {
                let z = zh - 2 * i;
                for (ch, x) in [(0, xa), (1, xc)] {
                    if data[spec.index(p, k, 2 * i + ch)] >> g & 1 == 1 {
                        b.rep(x, f, z, "south", 4);
                        b.solid(x, f, z - 1);
                    } else {
                        b.rep(x, f, z, "south", 2);
                        b.rep(x, f, z - 1, "south", 2);
                    }
                }
                b.rep(xb, f, z, "north", 2);
                b.wn(xb, f, z - 1, &format!("b{}_{}_{}_{}", k, p, g, i));
            }
            // taps: B is 1 rt later on the launch line and 2 rt slower here (3 in all)
            for (x, d) in [(xa, 1), (xc, 2)] {
                b.rep(x, f, zh + 1, "south", d);
                b.rep(x, f, zh + 2, "south", d);
            }
            // launch line
            b.wn(xa, f, zl, &format!("ln{}_{}_{}", k, p, g));
            b.rep(xb, f, zl, "west", 1);
            b.wn(xc, f, zl, &format!("ln{}_{}_{}", k, p, g + 1));
            // data ladder
            let net = format!("dl{}_{}", k, g);
            b.put(Pos3::new(xb, f - 1, zh + 1), GLASS);
            b.wn(xb, f, zh + 1, &net);
            b.put(Pos3::new(xb, f, zh + 2), GLASS);
            b.wn(xb, f + 1, zh + 2, &net);
        }
        // plane gate: launch ladder -> subtract comparator (side: the plane
        // line's "not selected" level) -> the launch line's first dust
        let lad = format!("lad{}", k);
        if p > 0 {
            b.put(Pos3::new(6, f - 1, zl), GLASS);
        }
        b.wn(6, f, zl, &lad);
        if p + 1 < planes {
            b.put(Pos3::new(6, f, zl - 1), GLASS);
            b.wn(6, f + 1, zl - 1, &lad);
        }
        b.cmp(7, f, zl, "west");
        if planes > 1 {
            b.rep(7, f, zl - 1, "north", 1);
            b.wire(7, f, zl - 2);
            for x in 5..=7 {
                b.wire(x, f, zl - 3);
            }
        }
    }
    // roof gate -> staircase down column 6 -> repeater -> launch ladder
    b.rep(6, spec.f(0), zl + 1, "south", 1);
    for j in 0..=(2 * planes) {
        b.wn(6, YR - j, zg - j, &format!("ls{}", k));
    }
    b.rep(5, YR, zg, "west", 1);
    b.wn(4, YR, zg, &format!("rg{}", k));
    b.cmp(3, YR, zg, "west");
    b.wn(2, YR, zg, &format!("lt{}", k));
    b.rep(1, YR, zg, "west", 1);
    assert!(!lines.is_rep(zg) && !lines.is_rep(zg - 2) && !lines.is_rep(zl - 3), "tape bank: a tap meets a line repeater");
    let sb = spec.stack_bits();
    if sb > 0 {
        // "some rail mismatches": a glass ladder in column 2, tapped straight
        // where the stack's bit is 0 and through a torch where it is 1
        let net = format!("mm{}", k);
        b.rep(3, YR, zg - 1, "north", 1);
        b.wn(3, YR, zg - 2, &net);
        for y in (spec.y_rail(sb - 1)..=YR).step_by(2) {
            b.put(Pos3::new(2, y - 1, zg - 2), GLASS);
            b.wn(2, y, zg - 2, &net);
            if y < YR {
                b.put(Pos3::new(2, y, zg - 3), GLASS);
                b.wn(2, y + 1, zg - 3, &net);
            }
        }
        for i in 0..sb {
            let y = spec.y_rail(i);
            if k >> i & 1 == 1 {
                b.rep(1, y, zg, "west", 1);
                b.solid(2, y, zg);
                b.wall_torch(2, y, zg - 1, "north");
            } else {
                b.rep(1, y, zg - 2, "west", 1);
            }
        }
    }
    // exit: ladder top -> repeater -> the line to the next stack, which goes
    // around that stack's ladder top by column xa and joins it there
    for g in 0..spec.bits {
        let xa = spec.xa(g);
        let xb = xa + 1;
        b.wn(xb, YR, zh + 3, &format!("dl{}_{}", k, g));
        b.rep(xb, YR, zh + 4, "north", 1);
        let net = format!("ex{}_{}", k, g);
        if k + 1 < spec.stacks {
            let z_to = rows.zh(k + 1);
            let next = format!("dl{}_{}", k + 1, g);
            // the last run of the line is the next stack's ladder-top net
            let reps = lines.between(zh + 5, z_to);
            let mut n = 0;
            for z in (zh + 5)..=z_to {
                if z > zh + 5 && z < z_to && lines.is_rep(z) {
                    b.rep(xb, YR, z, "north", 1);
                    n += 1;
                } else if n == reps {
                    b.wn(xb, YR, z, &next);
                } else {
                    b.wn(xb, YR, z, &seg(&net, n));
                }
            }
            for z in z_to..=(z_to + 3) {
                b.wn(xa, YR, z, &next);
            }
        } else {
            // down to the first latch row's input, under its lock line
            let z1 = rows.zl1();
            let n = lines.lay(b, xb, YR, zh + 5, z1 - 3, &net);
            let tail = seg(&net, n);
            b.wn(xb, 1, z1 - 2, &tail);
            b.wn(xb, 0, z1 - 1, &tail);
            for z in z1..=(z1 + 2) {
                b.wn(xb, -1, z, &tail);
            }
            b.wn(xb, 0, z1 + 3, &tail);
        }
    }
}

/// A row of latches (`wave::roof_latches`) at "heads row" `zh`: the lock
/// line at y 1 (its first dust at x 7), the data at (xb, 0, zh+3), the
/// outputs at (xb, 0, zh+5) labelled `out`. `fast`: a repeater on the lock
/// line every fourth group (2, 6, ...) instead of every group.
fn latch_row(b: &mut Builder, spec: &BankSpec, zh: i32, fast: bool, lock: &str, out: &dyn Fn(i32) -> String) {
    let rep = |g: i32| !fast || g % 4 == 2;
    let mut n = 0; // repeaters so far = the segment's number
    let tap = |b: &mut Builder, x: i32, net: &str| {
        b.wn(x, 1, zh + 2, net);
        b.wn(x, 1, zh + 3, net);
        b.wn(x, 0, zh + 4, net);
    };
    let l0 = format!("{}0", lock);
    b.wn(X0 - 1, 1, zh + 1, &l0);
    tap(b, X0 - 1, &l0);
    for g in 0..spec.bits {
        let xa = spec.xa(g);
        let (xb, xc) = (xa + 1, xa + 2);
        b.wn(xa, 1, zh + 1, &format!("{}{}", lock, n));
        b.solid(xb, 0, zh + 1);
        if rep(g) {
            b.rep(xb, 1, zh + 1, "west", 1);
            n += 1;
        } else {
            b.wn(xb, 1, zh + 1, &format!("{}{}", lock, n));
        }
        let next = format!("{}{}", lock, n);
        b.wn(xc, 1, zh + 1, &next);
        if g + 1 < spec.bits {
            tap(b, xc, &next);
        }
        b.solid(xb, 1, zh + 3);
        b.rep(xb, 0, zh + 4, "north", 1);
        b.rep(xa, 0, zh + 4, "west", 1);
        b.wn(xb, 0, zh + 5, &out(g));
    }
}

/// `data` None: the head and the lines only (all that `Layout::times`
/// needs). `tw`: delay-3 steps before X1 (the last one is the EN gate).
/// `pad`: extra rt between the band and the first row's lock pulse. `trim`:
/// rt on the launch line before the stacks.
fn layout(spec: &BankSpec, data: Option<&[u64]>, tw: i32, pad: i32, trim: i32) -> Layout {
    let (planes, sb, nsb, ab) = (spec.planes, spec.stack_bits(), spec.slot_bits(), spec.abits());
    let two = spec.latency == 2;
    let mut b = Builder::default();
    let ff = super::seq::dff_fall();
    let c2q = ff.delay_ticks as i32;
    let zq = ZF + 6;
    let xr = 9 + tw; // row of X1
    // C's fall to X1's rise: repeater, torch, comparator, the chain, the EN gate
    let t_x1 = 3 + 3 * (tw - 1) + 1;
    // flop slot 0 is EN, slot 1 + i is A[i]
    let slot = |a: i32| 1 + a;
    let t_q = |s: i32| 1 + (s + 1) + c2q;
    let lit = |s: i32, inv: bool| slot_x(s) + if inv { 4 } else { 0 };

    // ---- rows
    let z_lk2 = 12;
    // the rows pass over the X1 chain (y 0): they start behind LK2's crossing
    let zr0 = z_lk2 + 3;
    let rail_row = |i: i32| zr0 + ROW_Z * (sb - 1 - i);
    let zd = zr0 + ROW_Z * sb;
    // the band's stages, and the rows free over their repeater chains (after
    // a stage's own row), counted from the band's first row
    let plans: Vec<(Vec<bool>, Vec<u32>)> = (0..nsb).map(stage_plan).collect();
    let mut stage_z = Vec::new();
    let mut free = Vec::new();
    let mut zs = 0;
    for (k, (direct, _)) in plans.iter().enumerate() {
        stage_z.push(zs);
        let next = zs + 2 + direct.len() as i32;
        let end = if k + 1 < plans.len() { next + 2 - ROW_Z } else { next + 1 };
        free.extend(((zs + 2 + ROW_Z)..=end).step_by(ROW_Z as usize));
        zs = next;
    }
    // plane decoder rows: the deepest plane first (its line passes under the
    // others), the last ones over the band
    let n_dec = if planes > 1 { planes } else { 0 };
    let late = n_dec.min(free.len() as i32);
    let zlt = (zd + ROW_Z * (n_dec - late) - 1).max(xr + 1); // the launch line's crossing to column 0
    let zs0 = zlt + 1;
    for z in stage_z.iter_mut() {
        *z += zs0;
    }
    let dec_row = |p: i32| if p < n_dec - late { zd + ROW_Z * p } else { zs0 + free[(p - (n_dec - late)) as usize] };
    let zm = zs0 + zs; // the band's last row
    let np = (pad + 3) / 4;
    let ze = if np > 0 { zm + np + 1 } else { zm };
    let zlk = ze + 5; // the lock line's crossing to column 0
    let rows = Rows { zh0: zlk + 5 + spec.slots - 1, pitch: spec.slots + 4, planes, stacks: spec.stacks };
    let lines = Lines::new(rows.zh0, rows.pitch);
    let last = spec.stacks - 1;
    let (zl1, zl2) = (rows.zl1(), rows.zl2());

    // ---- pins, flops, clock spine
    let mut ports: Vec<super::CellPort> = Vec::new();
    let (mut flop_c, mut flop_q, mut flop_d) = (Vec::new(), Vec::new(), Vec::new());
    let name = |s: i32| if s == 0 { "EN".to_string() } else { format!("A[{}]", s - 1) };
    for s in 0..=ab {
        let x = slot_x(s);
        for z in 0..ZF {
            b.wn(x + 1, 0, z, &format!("d:{}", name(s)));
        }
        ports.push(mem::in_port_at(&name(s), x + 1, 0));
        b.add_blocks(Pos3::new(x, 0, ZF), &ff.blocks);
        b.wn(x + 5, 1, 3, "clk");
        b.wn(x + 5, 0, 4, "clk");
        flop_c.push((name(s), Pos3::new(x + 5, 0, ZF)));
        flop_q.push(Pos3::new(x + 1, 0, zq));
        flop_d.push(Pos3::new(x + 1, 0, ZF));
    }
    // metadata order: A[0..], then EN
    flop_c.rotate_left(1);
    flop_q.rotate_left(1);
    flop_d.rotate_left(1);
    for x in XC..=(slot_x(ab) + 5) {
        if x == XC + 1 || (x >= W0 && (x - W0) % SLOT_X == 3) {
            b.rep(x, 2, 2, "west", 1);
        } else {
            b.wn(x, 2, 2, "clk");
        }
    }
    b.wn(XC, 0, 0, "clk");
    b.wn(XC, 1, 1, "clk");
    ports.push(mem::in_port_at("C", XC, 0));

    // ---- C's fall -> 4 rt pulse -> the chain -> the EN gate -> X1
    b.wn(XB, 0, 0, "clk");
    b.wn(XB, 0, 1, "clk");
    b.rep(XB, 0, 2, "north", 1);
    b.wn(XB, 0, 3, "c1");
    b.solid(XB, 0, 4);
    b.wall_torch(XB, 0, 5, "south");
    for (x, z) in [(XB, 6), (XB, 7), (XB - 1, 6), (XB - 2, 6), (XB - 2, 7), (XB - 2, 8)] {
        b.wn(x, 0, z, "nc");
    }
    b.rep(XB - 1, 0, 8, "west", TOKEN as u32);
    b.cmp(XB, 0, 8, "north");
    for i in 0..(tw - 1) {
        b.rep(XB, 0, 9 + i, "north", 3);
    }
    b.cmp(XB, 0, xr - 1, "north");
    b.rep(XB + 1, 0, xr - 1, "east", 1);
    for x in (XB + 2)..=lit(0, true) {
        b.wn(x, 0, xr - 1, "nEN");
    }
    assert!((xr - 1 - (zq + 3)) + (lit(0, true) - XB - 1) <= 14, "tape bank: NOT EN does not reach its gate");
    b.wn(XB, 0, xr, "x1");
    // NOT EN at the gate's side: the flop, its torch, the side repeater
    let mut lead = 3 + 3 * (tw - 1) - (t_q(0) + 2);

    // ---- the output row's lock pulse (every fall of C) and its line
    let mut t_lock2 = 0;
    if two {
        let y2 = spec.y_lk2();
        let zc = zl2 + 1;
        // C's fall to the end of the line along z
        let t_far = if spec.early {
            // C itself holds the line high; when it falls, NOT C takes over 3 rt later
            // (torch, delay 2): a `LOCK_LOW` rt gap 1 rt after the fall
            b.wn(XB - 1, 0, 0, "clk");
            b.wn(XB - 2, 0, 0, "clk");
            b.rep(XB - 3, 0, 0, "east", 1);
            b.rep(XB - 3, 0, 6, "east", LOCK_LOW as u32 - 1);
            for z in 0..=6 {
                b.wn(XB - 4, 0, z, "lk2a");
            }
            b.wn(5, 0, 0, "lk2a");
            b.wn(4, 0, 0, "lk2a");
            b.rep(3, 0, 0, "east", 1);
            for x in 0..=2 {
                b.wn(x, 0, 0, "lk2b");
            }
            let z_next = descend(&mut b, 0, 0, y2, "lk2b");
            // the longest runs dust carries: 15, then a repeater
            let mut n = 0;
            for z in z_next..=(zc - 2) {
                if (z - z_next) % 16 == 15 {
                    b.rep(0, y2, z, "north", 1);
                    n += 1;
                } else {
                    b.wn(0, y2, z, &seg("lk2", n));
                }
            }
            1 + 2 + n
        } else {
            for (x, z) in [(XB - 3, 6), (XB - 4, 6), (XB - 4, 7), (XB - 5, 6), (XB - 6, 6), (XB - 6, 7), (XB - 6, 8)] {
                b.wn(x, 0, z, "nc");
            }
            b.rep(XB - 5, 0, 8, "west", LOCK_LOW as u32);
            b.cmp(XB - 4, 0, 8, "north");
            b.wn(XB - 4, 0, 9, "p2");
            b.solid(XB - 4, 0, 10);
            b.wall_torch(XB - 4, 0, 11, "south");
            for x in 4..=6 {
                b.wn(x, 0, z_lk2, "lk2a");
            }
            b.rep(3, 0, z_lk2, "east", 1);
            for x in 0..=2 {
                b.wn(x, 0, z_lk2, "lk2b");
            }
            let z_next = descend(&mut b, 0, z_lk2, y2, "lk2b");
            // repeater, torch, comparator, torch; the crossing's and the descent's repeater
            4 + 2 + lines.lay(&mut b, 0, y2, z_next, zc - 2, "lk2")
        };
        b.rep(0, y2, zc - 1, "north", 1);
        b.wn(0, y2, zc, "lk2d");
        for j in 1..=(-y2) {
            b.put(Pos3::new(0, y2 + j - 1, zc + j % 2), GLASS);
            b.wn(0, y2 + j, zc + j % 2, "lk2d");
        }
        b.wn(1, 1, zc, "lk2d");
        b.rep(2, 1, zc, "west", 1);
        for x in 3..(X0 - 1) {
            b.wn(x, 1, zc, "lkb0");
        }
        t_lock2 = t_far + 2; // the repeaters at its end
    }

    // ---- literal columns: which rows tap which column, and when
    let mut taps: BTreeMap<i32, Vec<i32>> = Default::default();
    for k in 0..nsb {
        taps.entry(lit(slot(k), false)).or_default().push(stage_z[k as usize] + 2);
    }
    for i in 0..sb {
        taps.entry(lit(slot(nsb + i), false)).or_default().push(rail_row(i));
    }
    if planes > 1 {
        for p in 0..planes {
            for j in 0..spec.plane_bits() {
                taps.entry(lit(slot(nsb + sb + j), p >> j & 1 == 1)).or_default().push(dec_row(p));
            }
        }
    }
    let mut lit_at: HashMap<(i32, i32), i32> = Default::default();
    for s in 0..=ab {
        let x = slot_x(s);
        let q = format!("q:{}", name(s));
        for dx in 0..4 {
            b.wn(x + dx, 0, zq + 1, &q);
        }
        for inv in [false, true] {
            let xl = lit(s, inv);
            let tapped = taps.get(&xl);
            // slot 0 is EN: only its complement is used, by the EN gate
            if inv && (s == 0 || tapped.is_some()) {
                b.solid(x + 4, 0, zq + 1);
                b.wall_torch(x + 4, 0, zq + 2, "south");
            }
            if inv && s == 0 {
                for z in (zq + 3)..xr {
                    b.wn(xl, 0, z, "nEN");
                }
            }
            let Some(tapped) = tapped else { continue };
            let net = if inv { format!("n{}", q) } else { q.clone() };
            let z_start = if inv { zq + 3 } else { zq + 2 };
            let z_stop = tapped.iter().max().unwrap() + 2;
            let (mut run, mut t) = (0, t_q(s) + inv as i32);
            for z in z_start..=z_stop {
                run += 1;
                if run >= 9 && !tapped.contains(&(z - 2)) && !tapped.contains(&(z - 1)) && z < z_stop {
                    b.rep(xl, 0, z, "north", 1);
                    run = 0;
                    t += 1;
                } else {
                    b.wn(xl, 0, z, &net);
                }
                if tapped.contains(&(z - 2)) {
                    lit_at.insert((xl, z - 2), t);
                }
            }
            for &zb in tapped {
                mem::row_tap(&mut b, xl, 2, zb, true, &net);
            }
        }
    }
    // repeaters of a y 2 row west of a tap that enters it at x_e
    let reps_west = |x_e: i32| (0..x_e).filter(|&x| row_rep(x)).count() as i32;

    // ---- X1 -> the band, and the branch to the launch line (column 0)
    let mut pre = 0;
    for z in (xr + 1)..zs0 {
        if (z - xr) % 8 == 0 && z + 2 < zs0 {
            b.rep(XB, 0, z, "north", 1);
            pre += 1;
        } else {
            b.wn(XB, 0, z, &seg("x1", pre));
        }
    }
    b.wn(XB - 1, 0, zlt, &seg("x1", pre));
    b.rep(XB - 2, 0, zlt, "east", 1);
    b.wn(7, 0, zlt, "lta");
    b.wn(6, 1, zlt, "lta");
    for x in 0..=5 {
        b.wn(x, YR, zlt, "lta");
    }
    let nt = ((trim + 2) / 3).max(1);
    let mut left = trim;
    for i in 0..nt {
        let d = (left - 3 * (nt - 1 - i)).clamp(1, 3);
        left -= d;
        b.rep(0, YR, zlt + 1 + i, "north", d as u32);
    }
    assert_eq!(left, 0, "tape bank: launch trim {}", trim);
    let z_lt0 = zlt + nt + 1;
    lines.lay(&mut b, 0, YR, z_lt0, rows.zg(last), "lt");
    // LT at stack k's tap: X1, its repeaters, the crossing, the trim, the line
    let t_lt = |k: i32| t_x1 + pre + 1 + trim + lines.between(z_lt0, rows.zg(k));

    // ---- stack address rails: (rt at the line's first row, that row)
    let mut rail_at: Vec<(i32, i32)> = Vec::new();
    for i in 0..sb {
        let r = rail_row(i);
        let xl = lit(slot(nsb + i), false);
        let net = format!("ra{}", i);
        row_west(&mut b, xl + 2, 6, r, &net);
        b.wn(5, 1, r, &net);
        b.wn(4, 0, r, &net);
        b.rep(3, 0, r, "east", 1);
        let net = format!("rb{}", i);
        for x in 0..=2 {
            b.wn(x, 0, r, &net);
        }
        let z_next = descend(&mut b, 0, r, spec.y_rail(i), &net);
        lines.lay(&mut b, 0, spec.y_rail(i), z_next, rows.zg(last), &format!("rail{}", i));
        // tap diode, the row, the repeater at x 3, the descent's
        rail_at.push((lit_at[&(xl, r)] + 1 + reps_west(xl + 2) + 2, z_next));
    }

    // ---- plane decoder and the plane lines (column 4)
    let mut nsel_at: Vec<(i32, i32)> = Vec::new();
    if planes > 1 {
        for p in 0..planes {
            let zb = dec_row(p);
            let cols: Vec<i32> = (0..spec.plane_bits()).map(|j| lit(slot(nsb + sb + j), p >> j & 1 == 1)).collect();
            row_west(&mut b, cols.iter().max().unwrap() + 2, 7, zb, &format!("na{}", p));
            b.rep(6, 2, zb, "east", 1);
            let net = format!("nb{}", p);
            b.wn(5, 2, zb, &net);
            b.wn(4, 1, zb, &net);
            b.wn(4, 0, zb + 1, &net);
            let z_next = descend(&mut b, 4, zb + 1, spec.f(p), &net);
            lines.lay(&mut b, 4, spec.f(p), z_next, rows.zl(last) - 3, &format!("ns{}", p));
            let t_row = cols.iter().map(|&xl| lit_at[&(xl, zb)] + 1 + reps_west(xl + 2)).max().unwrap();
            nsel_at.push((t_row + 2, z_next));
        }
    }

    // ---- the delay band: 3 rt per slot (`wave.rs`)
    let mut t_m = 0;
    for k in 0..nsb {
        let zs = stage_z[k as usize];
        let (direct, chain) = &plans[k as usize];
        for dx in 0..3 {
            b.wire(XB + dx, 0, zs);
        }
        b.cmp(XB, 0, zs + 1, "north");
        b.cmp(XB + 2, 0, zs + 1, "north");
        let s = format!("s{}", k);
        b.rep(XB - 1, 0, zs + 1, "west", 1);
        b.wn(XB - 2, 0, zs + 1, &s);
        b.solid(XB - 3, 0, zs + 1);
        b.wn(XB - 3, 1, zs + 1, &s);
        b.wn(XB + 3, 0, zs + 1, &format!("nq{}", k));
        b.wall_torch(XB + 3, 1, zs + 1, "north");
        b.solid(XB + 3, 1, zs + 2);
        let xs = lit(slot(k), false);
        row_west(&mut b, xs + 2, XB - 3, zs + 2, &s);
        let t_lit = lit_at[&(xs, zs + 2)] + 1 + reps_west(xs + 2) + 1;
        lead = lead.min(t_x1 + pre + t_m - t_lit);
        let mut dd = 0;
        for (j, (&rep, &d)) in direct.iter().zip(chain.iter()).enumerate() {
            let z = zs + 2 + j as i32;
            if rep {
                b.rep(XB, 0, z, "north", 1);
                dd += 1;
            } else {
                b.wire(XB, 0, z);
            }
            b.rep(XB + 2, 0, z, "north", d);
        }
        assert_eq!(chain.iter().sum::<u32>() as i32, dd + 3 * (1 << k));
        t_m += 1 + dd;
    }

    // ---- strobe -> pad -> `LOCK_LOW` rt pulse -> inverted onto the lock line
    for x in XB..=(XB + 2) {
        b.wn(x, 0, zm, "m");
    }
    let me = if np > 0 { "m2" } else { "m" };
    let mut left = pad;
    for i in 0..np {
        let d = left.min(4);
        left -= d;
        b.rep(XB, 0, zm + 1 + i, "north", d as u32);
    }
    for (x, z) in [(XB, ze), (XB - 1, ze), (XB - 2, ze), (XB - 2, ze + 1)] {
        b.wn(x, 0, z, me);
    }
    b.rep(XB - 1, 0, ze + 1, "west", LOCK_LOW as u32);
    b.cmp(XB, 0, ze + 1, "north");
    b.wn(XB, 0, ze + 2, "e2");
    b.solid(XB, 0, ze + 3);
    b.wall_torch(XB, 0, ze + 4, "south");
    // over the plane lines (x 4) at y 2, down to column 0
    for (x, y) in [(XB, 0), (XB - 1, 0), (XB - 2, 0), (7, 0), (6, 1), (5, 2), (4, 2), (3, 2), (2, 1), (1, 0), (0, 0)] {
        b.wn(x, y, zlk, "lkf");
    }
    b.rep(0, 0, zlk + 1, "north", 1);
    let n_lk = 1 + lines.lay(&mut b, 0, 0, zlk + 2, zl1 - 1, "lk") + 1;
    b.rep(0, 0, zl1, "north", 1);
    b.wn(0, 0, zl1 + 1, "lka0");
    for x in 1..(X0 - 1) {
        b.wn(x, 1, zl1 + 1, "lka0");
    }
    let t_lock = t_x1 + pre + t_m + pad + 2 + n_lk;

    // ---- stacks and latch rows
    if let Some(data) = data {
        for k in 0..spec.stacks {
            stack(&mut b, spec, &rows, &lines, k, data);
        }
    }
    let row1_net = |g: i32| if two { format!("r1_{}", g) } else { format!("o:D[{}]", g) };
    latch_row(&mut b, spec, zl1, false, "lka", &row1_net);
    if two {
        for g in 0..spec.bits {
            let xb = spec.xa(g) + 1;
            for z in (zl1 + 6)..=(zl1 + 8) {
                b.wn(xb, -1, z, &row1_net(g));
            }
            b.wn(xb, 0, zl2 + 3, &row1_net(g));
        }
        latch_row(&mut b, spec, zl2, spec.early, "lkb", &|g| format!("o:D[{}]", g));
    }
    let z_out = if two { zl2 } else { zl1 } + 5;
    for g in 0..spec.bits {
        ports.push(mem::out_port_at(&format!("D[{}]", g), spec.xa(g) + 1, z_out));
    }

    // ---- word 0 at the first row's input, and the levels against the pulses
    // LT at the tap, tap repeater, comparator, repeater, base repeater, the
    // stack, its exit repeater, the exit line
    let t_din = |k: i32| t_lt(k) + 4 + KC + 1 + lines.between(rows.zh(k) + 4, zl1 - 3);
    for k in 0..spec.stacks {
        assert_eq!(t_din(k), t_din(0), "tape bank: launch plus exit transport differs between stacks");
        for &(t0, z0) in &rail_at {
            assert!(z0 < rows.zg(k) - 2, "tape bank: a rail is not down yet at stack {}", k);
            // at most 3 more: the tap repeater, a torch, the gate's side repeater
            lead = lead.min(t_lt(k) + 1 - (t0 + lines.between(z0, rows.zg(k) + 1) + 3));
        }
        for &(t0, z0) in &nsel_at {
            assert!(z0 < rows.zl(k) - 3, "tape bank: a plane line is not down yet at stack {}", k);
            lead = lead.min(t_lt(k) + 4 - (t0 + lines.between(z0, rows.zl(k) - 2) + 1));
        }
    }
    let t_din = t_din(0);
    Layout { b, ports, flop_c, flop_q, flop_d, rows, spec: spec.clone(), t_din, t_lock, t_lock2, lead, tw, pad, trim }
}

/// The head's free lengths of a shape, found without building the stacks:
/// the X1 chain until every decoded level leads its pulse by `LEVEL_LEAD`,
/// the strobe pad or the launch trim until slot 0's lock pulse meets word 0.
fn settle(spec: &BankSpec) -> Layout {
    let (mut tw, mut pad, mut trim) = (TW_MIN, 0, 1);
    for _ in 0..64 {
        let lay = layout(spec, None, tw, pad, trim);
        // > 0: the lock line falls too early
        let want = lay.t_din + LOCK_LEAD - lay.t_lock;
        if lay.lead < LEVEL_LEAD {
            tw += (LEVEL_LEAD - lay.lead + 2) / 3;
        } else if want > 0 {
            pad += want;
        } else if want < 0 {
            trim -= want;
        } else {
            return lay;
        }
    }
    panic!("tape bank {:?}: the launch and lock paths do not settle", spec);
}

/// What the generator knows about the bank it built (flat rt; a tier adds
/// `riser_in` to C and every input and `riser_out` to D).
#[derive(Debug, Clone, Copy)]
pub(crate) struct BankInfo {
    pub times: Times,
    pub t_lock: i32,
    pub t_lock2: i32,
    pub riser_in: i32,
    pub riser_out: i32,
    pub tw: i32,
    pub pad: i32,
    pub trim: i32,
    /// rows before the first stack
    pub z_head: i32,
}

/// The macro, its metadata and the generator's own timing.
/// `data`: `spec.words()` words.
pub(crate) fn build(spec: &BankSpec, data: &[u64]) -> (CellDef, BankMeta, BankInfo) {
    assert!(fits(spec), "tape bank shape {:?}", spec);
    assert_eq!(data.len(), spec.words(), "tape bank contents");
    let s = settle(spec);
    let lay = layout(spec, Some(data), s.tw, s.pad, s.trim);
    let mut info = BankInfo {
        times: lay.times(),
        t_lock: lay.t_lock,
        t_lock2: lay.t_lock2,
        riser_in: 0,
        riser_out: 0,
        tw: lay.tw,
        pad: lay.pad,
        trim: lay.trim,
        z_head: lay.rows.zh0 - spec.slots + 1,
    };
    let Layout { mut b, mut ports, mut flop_c, mut flop_q, mut flop_d, rows, .. } = lay;
    let two = spec.latency == 2;
    let outs = |zl: i32| -> Vec<Pos3> { (0..spec.bits).map(|g| Pos3::new(spec.xa(g) + 1, 0, zl + 5)).collect() };
    let mut row1 = outs(rows.zl1());
    let mut cell0 = Pos3::new(spec.xa(0), spec.f(0), rows.zh(0) - 1);
    let width = (X0 + 3 * spec.bits).max(slot_x(spec.abits()) + 7);
    let mut depth = if two { rows.zl2() } else { rows.zl1() } + 6;
    if spec.tier > 0 {
        let mut no_planes: Vec<mem::PlaneIo> = Vec::new();
        let (nb, d_new) = mem::tierize(&b, &mut ports, &mut no_planes, &mut flop_c, spec.tier, depth);
        let sh = Pos3::new(0, -spec.tier, spec.tier + 4);
        for q in flop_q.iter_mut().chain(flop_d.iter_mut()).chain(row1.iter_mut()) {
            *q = *q + sh;
        }
        cell0 = cell0 + sh;
        b = nb;
        depth = d_new;
        // `tierize`: two repeaters on C and every input, one on every output
        (info.riser_in, info.riser_out) = (2, 1);
    }
    let blocks = b.finish();
    let (lo, hi) = blocks.iter().fold((i32::MAX, i32::MIN), |(l, h), p| (l.min(p.pos.y), h.max(p.pos.y)));
    let def = CellDef { name: String::new(), width, height: hi - lo + 1, depth, delay_ticks: 0, ports, blocks };
    let meta = BankMeta { spec: spec.clone(), data: data.to_vec(), flop_c, flop_q, flop_d, row1, cell0 };
    (def, meta, info)
}

/// Lowest parts level of the body below the pin layer: what
/// `MacroInfo::tier` carries (a body deeper than the register file's 12
/// does not fit a layer of the stack).
pub fn body_depth(def: &CellDef) -> i32 {
    -def.blocks.iter().map(|b| b.pos.y).min().unwrap_or(0) - 1
}

/// Bound on the scheduled block ticks of one bank in one game tick, for any
/// contents. A line that carries the symbol stream (the bus of the plane
/// read, the exit line) has one repeater per group and position; symbols
/// start every 3 rt and last 4, so a repeater can turn on only in one rt of
/// three and off only in the next one. All other parts carry single pulses
/// or levels: at most one rising and one falling front each.
pub fn tick_peak(spec: &BankSpec) -> u32 {
    let lines = Lines::new(0, spec.slots + 4);
    let on_exit = 1 + lines.offs.len() as i32 * spec.stacks;
    let n = spec.slots / 2;
    let mut worst = 0;
    for r in 0..3 {
        let mut c = 0;
        for g in 0..spec.bits {
            // (rt of a symbol start at the repeater) mod 3, relative
            let bus = (0..n).map(|i| g + 2 * i);
            let exit = (0..on_exit).map(|j| g + j + 2);
            c += bus.chain(exit).filter(|t| t % 3 == r || (t + 1) % 3 == r).count() as i32;
        }
        worst = worst.max(c);
    }
    // two fronts on each chain; the head: flops, literals, rows, lines, rails' taps
    let head = 8 * (spec.abits() + 1) + 4 * (spec.stack_bits() + spec.planes) + 4 * spec.stacks + 32;
    (worst + 4 * spec.bits + head) as u32
}

/// Setup, hold and least high time of the input section, from the blocks of
/// the head (`macro_sta`, as `rom::sta`): (setup, hold, min_high), no guard.
fn input_sta(def: &CellDef, meta: &BankMeta) -> Result<(i32, i32, i32)> {
    let z_end = meta.flop_q.iter().map(|p| p.z).max().unwrap_or(0) + 2;
    let head: Vec<super::BlockPlacement> = def.blocks.iter().filter(|b| b.pos.z <= z_end).cloned().collect();
    let g = super::macro_sta::Graph::build(&head);
    let pin = |name: &str| -> Pos3 { def.ports.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("tape bank pin {}", name)).position };
    let (ff_setup, ff_hold) = (2, -1);
    let c = pin("C");
    let (mut setup, mut hold) = (i32::MIN, i32::MIN);
    let (mut clk_lo, mut clk_hi) = (i32::MAX, i32::MIN);
    for (i, (name, ff_c)) in meta.flop_c.iter().enumerate() {
        let none = |what: &str| anyhow::anyhow!("tape bank STA: {} does not reach the flop of {}", what, name);
        let (cl, ch) = g.delays(c, &[*ff_c])?.ok_or_else(|| none("C"))?;
        let (dl, dh) = g.delays(pin(name), &[meta.flop_d[i]])?.ok_or_else(|| none("the pin"))?;
        clk_lo = clk_lo.min(cl);
        clk_hi = clk_hi.max(ch);
        setup = setup.max(ff_setup + dh - cl);
        hold = hold.max(ff_hold + ch - dl);
    }
    // as the wave ROM's: a master latch needs its clock spread plus 12 rt
    Ok((setup, hold, clk_hi - clk_lo + 12))
}

/// The timing of a built bank: the generator's windows, the input section's
/// STA, `GUARD` on every edge. Fails if the output row is not closed before
/// the first row can change (`out_hold`).
pub(crate) fn timing_of(def: &CellDef, meta: &BankMeta, info: &BankInfo) -> Result<BankTiming> {
    let spec = &meta.spec;
    let two = spec.latency == 2;
    let (setup, hold, min_high) = input_sta(def, meta)?;
    let t = &info.times;
    let (i, d) = (info.riser_in, info.riser_in + info.riser_out);
    let (d_first, d_last) = if two { (t.row2_first, t.row2_last) } else { (t.row1_first, t.row1_last) };
    let r1 = if two { i } else { d }; // LATENCY 1: the first row is seen at D
    // (bit 0 decides: the other bits of the first row are later than the output row's)
    let out_hold = t.row1_first - t.out_close;
    if two {
        ensure!(
            out_hold >= GUARD,
            "tape bank {:?}: the first row may change {} rt after the output row closes (need {})",
            spec, out_hold, GUARD
        );
    }
    Ok(BankTiming {
        rf: RfTiming { access: d_last + d + GUARD, setup: setup + GUARD, hold: hold + GUARD, min_high: min_high + GUARD },
        d_min: (d_first + d - GUARD).max(1),
        row1_ready: t.row1_last + r1 + GUARD,
        row1_min: t.row1_first + r1 - GUARD,
        out_open: if two { t.out_open + i } else { 0 },
        out_close: if two { t.out_close + i } else { 0 },
        period_floor: if two { t.inner + GUARD } else { 0 },
        out_hold: if two { out_hold } else { 0 },
        tick_peak: tick_peak(spec),
    })
}

// ------------------------------------------------------------------- proof

/// How much of a run is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    /// both rows at every rt: every change must be at its bit's own rt
    EveryRt,
    /// both rows as they must be final and just before they may change again
    Ends,
}

/// Result of `run`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Run {
    pub clocks: usize,
    /// clocks after which a row was wrong at some looked-at rt
    pub wrong: usize,
    pub first: Option<String>,
    /// earliest and latest change seen of the first row and of D, rt after
    /// the fall (`Look::EveryRt`)
    pub row1: Option<(i32, i32)>,
    pub d: Option<(i32, i32)>,
    /// most scheduled ticks in one rt (interpreted engine only)
    pub ticks: usize,
    pub ticks_sum: u64,
    pub secs: f64,
}

/// Clock the bank through `ops` = (EN, address) at `period`, each op applied
/// exactly `setup` before C's rise and replaced by its complement `hold`
/// after it, C high for `min_high`, and compare both rows with the model
/// (first row: the word read last; output row: the first row a clock
/// before). One more rt in the period now and then, so that the clock meets
/// every phase of 3 rt.
pub(crate) fn run(
    def: &CellDef,
    meta: &BankMeta,
    info: &BankInfo,
    t: &BankTiming,
    backend: Backend,
    ops: &[(bool, u64)],
    period: i32,
    look: Look,
) -> Result<Run> {
    use mchprs_blocks::BlockPos;
    let t0 = std::time::Instant::now();
    let spec = &meta.spec;
    let two = spec.latency == 2;
    let dir = |d: super::PortDirection| -> Vec<(String, Pos3)> {
        def.ports.iter().filter(|p| p.direction == d).map(|p| (p.name.clone(), p.position)).collect()
    };
    let origin = BlockPos::new(8, body_depth(def) + 8, 8);
    let mc = crate::sim::mc::McSim::from_blocks(&def.blocks, origin, &dir(super::PortDirection::Input), &dir(super::PortDirection::Output))?;
    let world = |p: Pos3| BlockPos::new(origin.x + p.x, origin.y + p.y, origin.z + p.z);
    let pin = |name: String| -> BlockPos { world(def.ports.iter().find(|p| p.name == name).unwrap().position) };
    let d_pos: Vec<BlockPos> = (0..spec.bits).map(|b| pin(format!("D[{}]", b))).collect();
    let r_pos: Vec<BlockPos> = if two { meta.row1.iter().map(|p| world(*p)).collect() } else { d_pos.clone() };
    let mut eng = Engine::new(mc, backend)?;
    let read = |eng: &mut Engine, pos: &[BlockPos]| -> u64 { pos.iter().enumerate().fold(0, |v, (i, p)| v | (eng.level_at(*p) as u64) << i) };

    // a row's bit g takes `val`'s at `at` + its lag or 1 rt later (the lag: g in the first
    // row, `row2_lag` in the output row)
    #[derive(Clone, Copy)]
    struct Step {
        at: i64,
        fall: i64,
        clock: usize,
        val: u64,
    }
    let mask = if spec.bits == 64 { u64::MAX } else { (1u64 << spec.bits) - 1 };
    let lag = |first: bool, g: i32| if first { g } else { row2_lag(spec, g) } as i64;
    let step_of = |q: &VecDeque<Step>, first: bool, g: i32, t: i64| (0..q.len()).rev().find(|&i| t >= q[i].at + lag(first, g)).unwrap_or(0);
    // the value a row must show at rt `t`: (bits that must match, value). In the first rt of
    // its window a bit of the output row is the old or the new one; a bit of the first row
    // may show a 1 in between: the slot before can still be on the latch's input in the rt
    // in which it unlocks
    let expect = |q: &VecDeque<Step>, t: i64, first: bool| -> (u64, u64) {
        let (mut sure, mut val) = (0u64, 0u64);
        for g in 0..spec.bits {
            let i = step_of(q, first, g, t);
            let bit = q[i].val >> g & 1;
            val |= bit << g;
            let first_rt = i > 0 && t == q[i].at + lag(first, g);
            if !first_rt || (!first && q[i - 1].val >> g & 1 == bit) {
                sure |= 1 << g;
            }
        }
        (sure, val)
    };
    let (rin, rout) = (info.riser_in as i64, info.riser_out as i64);
    let base1 = rin + if two { 0 } else { rout } + info.t_lock as i64 + 2;
    let base2 = rin + rout + info.t_lock2 as i64 + 2;
    // the state before any clock
    let zero = Step { at: i64::MIN / 2, fall: 0, clock: usize::MAX - 1, val: 0 };
    let mut q1: VecDeque<Step> = VecDeque::from([zero]);
    let mut q2: VecDeque<Step> = VecDeque::from([zero]);
    let (mut word, mut out) = (0u64, 0u64);

    enum Ev {
        Apply(usize),
        Rise,
        Swap(usize),
        Fall(usize),
        Look,
    }
    let mut evs: BTreeMap<i64, Vec<Ev>> = BTreeMap::new();
    let amask = (1u64 << spec.abits()) - 1;
    let (setup, hold, high) = (t.rf.setup.max(1) as i64, t.rf.hold.max(1) as i64, t.rf.min_high as i64);
    let last_change = (info.times.row1_last + 8) as i64 + rin + rout;
    let mut rise = eng.now as i64 + period as i64;
    for k in 0..ops.len() {
        evs.entry(rise - setup).or_default().push(Ev::Apply(k));
        evs.entry(rise).or_default().push(Ev::Rise);
        evs.entry(rise + hold).or_default().push(Ev::Swap(k));
        evs.entry(rise + high).or_default().push(Ev::Fall(k));
        rise += period as i64 + i64::from(k % 7 == 3);
    }
    let end = rise + high - period as i64 + last_change;
    let set = |eng: &mut Engine, en: bool, a: u64| -> Result<()> {
        eng.set_input("EN", en)?;
        for i in 0..spec.abits() {
            eng.set_input(&format!("A[{}]", i), a >> i & 1 == 1)?;
        }
        Ok(())
    };
    let mut r = Run { clocks: ops.len(), ..Default::default() };
    let mut bad_clock = usize::MAX;
    let (mut p1, mut p2) = (read(&mut eng, &r_pos), read(&mut eng, &d_pos));
    ensure!(p1 == 0 && p2 == 0, "tape bank: the rows do not power up at 0 ({:x}, {:x})", p1, p2);
    while (eng.now as i64) < end {
        let now = eng.now as i64;
        let mut sample = look == Look::EveryRt;
        for ev in evs.remove(&now).unwrap_or_default() {
            match ev {
                Ev::Apply(k) => set(&mut eng, ops[k].0, ops[k].1 & amask)?,
                Ev::Swap(k) => set(&mut eng, !ops[k].0, !ops[k].1 & amask)?,
                Ev::Rise => eng.set_input("C", true)?,
                Ev::Fall(k) => {
                    eng.set_input("C", false)?;
                    if two {
                        out = word;
                        q2.push_back(Step { at: now + base2, fall: now, clock: k, val: out });
                    }
                    if ops[k].0 {
                        let a = ops[k].1 & amask;
                        word = meta.data.get(a as usize).copied().unwrap_or(0) & mask;
                        q1.push_back(Step { at: now + base1 + 3 * (a as i64 % spec.slots as i64), fall: now, clock: k, val: word });
                    }
                    while q1.len() > 3 {
                        q1.pop_front();
                    }
                    while q2.len() > 3 {
                        q2.pop_front();
                    }
                    if look == Look::Ends {
                        // before the rows may change, and when they are final
                        for at in [base1 - 1, base2 - 1, base2 + spec.bits as i64, info.times.row1_last as i64 + base1 - info.t_lock as i64 - 2] {
                            evs.entry(now + at.max(1)).or_default().push(Ev::Look);
                        }
                    }
                }
                Ev::Look => sample = true,
            }
        }
        // the state `now` rt is read before the next tick
        if sample {
            let (v1, v2) = (read(&mut eng, &r_pos), if two { read(&mut eng, &d_pos) } else { 0 });
            for (row, v, q, p, seen, first) in [("first row", v1, &q1, &mut p1, &mut r.row1, true), ("output row", v2, &q2, &mut p2, &mut r.d, false)] {
                if row == "output row" && !two {
                    continue;
                }
                if look == Look::EveryRt {
                    for g in (0..spec.bits).filter(|g| (v ^ *p) >> g & 1 == 1) {
                        // counted from the fall that launched it
                        let dt = (now - q[step_of(q, first, g, now)].fall) as i32;
                        let e = seen.get_or_insert((dt, dt));
                        *e = (e.0.min(dt), e.1.max(dt));
                    }
                    *p = v;
                }
                let (sure, val) = expect(q, now, first);
                let bad = (v ^ val) & sure;
                if bad != 0 {
                    let from = q[step_of(q, first, bad.trailing_zeros() as i32, now)];
                    if from.clock != bad_clock {
                        bad_clock = from.clock;
                        r.wrong += 1;
                    }
                    if r.first.is_none() {
                        let (en, a) = ops.get(from.clock).copied().unwrap_or((false, 0));
                        r.first = Some(format!(
                            "{} at {} rt after the fall of clock {} (EN {}, address {} = {:?}): {:x}, want {:x} (wrong bits {:x})",
                            row, now - from.fall, from.clock as i64, en, a, spec.locate(a), v, val, bad
                        ));
                    }
                }
            }
        }
        if backend == Backend::Interp {
            let due = eng.mc.world.to_be_ticked.iter().filter(|e| e.ticks_left <= 1).count();
            r.ticks = r.ticks.max(due);
            r.ticks_sum += due as u64;
        }
        eng.advance_to(now as u64 + 1)?;
    }
    let _ = out;
    if !two {
        r.d = r.row1;
    }
    r.secs = t0.elapsed().as_secs_f64();
    Ok(r)
}

/// The proof's clocks: every address once in a scrambled order (past the
/// last word: reads 0), then the tape as it is used: from word 0 up over a
/// stack border, a stop of `HOLD` clocks with the address moving, on to a
/// plane border, and the same words again (the rewind).
pub(crate) fn proof_ops(spec: &BankSpec) -> Vec<(bool, u64)> {
    const HOLD: u64 = 40;
    let n = 1u64 << spec.abits();
    let mut ops = Vec::new();
    let mut a = 0u64;
    for _ in 0..n {
        a = (a * 5 + 1) & (n - 1);
        ops.push((true, a));
    }
    let words = spec.words() as u64;
    let pass: Vec<u64> = (0..words.min(2 * spec.slots as u64 + 5)).collect();
    let stop = pass.len() / 2;
    for (i, &a) in pass.iter().enumerate() {
        if i == stop {
            ops.extend((0..HOLD).map(|j| (false, j * 7 + 3)));
        }
        ops.push((true, a));
    }
    ops.push((false, 1)); // the rewind's own clock
    ops.extend(pass.iter().map(|&a| (true, a)));
    // over the last plane border, up to the last word and past it
    let from = (words - 1) & !((1 << spec.low_bits()) - 1);
    ops.extend((from.saturating_sub(3)..(from + 3).min(n)).map(|a| (true, a)));
    ops.extend((words - 3..(words + 2).min(n)).map(|a| (true, a)));
    ops.extend([(false, 0), (false, 0)]);
    ops
}

/// The period the proof runs at: the raw floor itself (LATENCY 2), or the
/// shortest period a LATENCY 1 reader can use (its word must be at D before
/// the next fall's change; the STA of the design asks for more).
pub(crate) fn proof_period(t: &BankTiming) -> i32 {
    let low = t.rf.setup.max(1) + t.rf.hold.max(1) + t.rf.min_high + 8;
    if t.period_floor > 0 { t.period_floor } else { t.rf.access }.max(low)
}

/// Build the macro with the timing the flow may use. The contents are read
/// back in MCHPRS (redpiler) through the pins, every word, at the raw period
/// floor with inputs at exactly setup and hold, a hold and a rewind included
/// (`proof_ops`); a proof is remembered on disk by shape and contents
/// (`macros.cache`).
pub fn bank(spec: &BankSpec, data: &[u64]) -> Result<(CellDef, BankMeta, BankTiming)> {
    let (def, meta, info) = build(spec, data);
    let t = timing_of(&def, &meta, &info)?;
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for byte in data.iter().flat_map(|w| w.to_le_bytes()) {
        h = (h ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let key = format!(
        "bank-v{}-{}x{}-s{}-l{}{}-t{}-{:016x}",
        GEOMETRY_VERSION, spec.words(), spec.bits, spec.slots, spec.latency, if spec.early { "e" } else { "" }, spec.tier, h
    );
    let dir = crate::config::get()
        .macros
        .cache
        .as_ref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("agni_macro_cache"));
    let file = dir.join(format!("{}.txt", key));
    // the timing itself is recomputed every time; the file must agree with it
    let mark = format!("{:?}\n", t);
    if std::fs::read_to_string(&file).is_ok_and(|s| s == mark) {
        log::info!("tape bank {}: proof cached ({})", key, file.display());
        return Ok((def, meta, t));
    }
    let ops = proof_ops(spec);
    let r = run(&def, &meta, &info, &t, Backend::Redpiler, &ops, proof_period(&t), Look::Ends)?;
    ensure!(
        r.wrong == 0,
        "tape bank {}: {} of {} clocks wrong in MCHPRS at {} rt; {}",
        key, r.wrong, r.clocks, proof_period(&t), r.first.unwrap_or_default()
    );
    log::info!("tape bank {}: every word read in redpiler at {} rt, {} clocks ({:.1}s)", key, proof_period(&t), r.clocks, r.secs);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&file, mark);
    Ok((def, meta, t))
}
