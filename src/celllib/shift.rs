//! Shift loop hard macro (`$__AGNI_SHIFT_{len}x{bits}_`): `len` words of
//! `bits` bits that move one place per advance (pins C, ADV, D[b] -> Q[b];
//! `examples/shift/agni_shift.v` is the behaviour, docs/ram_macro.md
//! section 8 the study). One chain of repeater latches per bit, no address.
//!
//! **Stage** (2 x 4 blocks of floor, layers 2 levels apart: 16 blocks^3 per
//! bit): a master M and a slave S, two repeaters in a row, each locked from
//! its side by a lock repeater that reads a rail. Rail A is the gated clock
//! G, rail B its inverse. A high: masters locked, slaves follow; A low:
//! masters follow, slaves locked. The next stage's M reads S directly.
//!
//! ```text
//!   x:   -2    -1     0     1     2     3     4     5     6
//!        rail  lock   lane  lock  rail  lock  lane  lock  rail
//!        B            a           A           b           B
//!  z=0   .     .      M <-- [<]   ==    [>] -> M    .     .
//!  z=1   ==    [>] -> S     .     ==    .      S <- [<]   ==
//! ```
//!
//! **Passes.** Lane a of the top layer runs south from the D pin; a dust
//! U-turn at the south end brings the chain back north in the other lane; at
//! the north end it steps down one layer in the same lane (dust, one level
//! down on the block that feeds the next master). The lanes swap roles from
//! layer to layer. The last layer has one pass, ends in one more master (the
//! output latch: Q changes after the fall) and climbs to the Q pin on the
//! south face in a 2 x 2 dust spiral.
//!
//! **Clock.** ADV goes through a latch that is transparent while C is low; a
//! repeater R with C on its input is locked while the latched ADV is low, so
//! G has a whole pulse per advancing clock and nothing at all otherwise. G
//! runs down the layers in a dust spiral (no delay), a feed row per layer
//! spreads it along x (one repeater per 16 blocks), a tap per rail makes A
//! (two repeaters) and B (a repeater and a torch), and every rail carries a
//! repeater each `seg` stages: a wave that crosses a layer in `n / seg` rt.
//!
//! **Why a stage is safe.** With `tl(x)` the time a latch's lock repeater
//! switches after an edge at the C pin (`sta` takes it from the blocks):
//! - a rise must lock M(k+1) before S(k), which it opens, can move:
//!   `tl(M(k+1)) <= tl(S(k)) + d_S - 1`;
//! - a fall must lock S(k) before M(k) can move: `tl(S(k)) <= tl(M(k)) + d_M - 1`.
//! Both hold with the order of ticks inside one redstone tick irrelevant,
//! and nothing relies on a scheduled tick being dropped by a lock. With
//! delay-2 latches they allow 1 rt of lag. The geometry never gives more:
//! both rails step between the same two stages, and a feed-row repeater
//! always sits after an A tap and before a B tap.

use super::macro_sta::Graph;
use super::mem::{self, Builder, GUARD};
use super::{CellDef, CellPort, Pos3};
use anyhow::{ensure, Result};
use std::collections::VecDeque;

/// Bumped whenever the geometry changes (timing cache key).
pub const GEOMETRY_VERSION: u32 = 1;
/// Lane a of bit 0.
const X0: i32 = 4;
const PX: i32 = 8;
/// First master row, feed row.
const ZM: i32 = 8;
const ZR: i32 = 5;
/// Component level of the top layer: one air block under the lowest routed
/// support, as the other tier macros.
const Y0: i32 = -6;
/// Most layers: the clock spiral has one dust strength per layer change to
/// spend (15 at the gate, two levels per layer).
pub const MAX_LAYERS: i32 = 8;
/// Longest climb of the Q riser on one repeater.
const CLIMB: i32 = 11;

/// Delays of the master and slave repeaters. Every other repeater of the
/// macro is at delay 1 but the ADV latch, which is a master too.
pub const D_M: i32 = 2;
pub const D_S: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShiftSpec {
    pub bits: i32,
    pub len: i32,
    /// stacked layers (1..=`MAX_LAYERS`)
    pub layers: i32,
    /// stages per rail repeater (1..=8)
    pub seg: i32,
}

impl ShiftSpec {
    pub fn new(bits: i32, len: i32, layers: i32, seg: i32) -> Self {
        ShiftSpec { bits, len, layers, seg }
    }
}

/// One latch of a chain: the data repeater and its lock repeater.
#[derive(Debug, Clone, Copy)]
pub struct Latch {
    pub at: Pos3,
    pub lock: Pos3,
}

#[derive(Debug, Clone)]
pub struct ShiftMeta {
    pub bits: usize,
    pub len: usize,
    pub layers: usize,
    pub seg: usize,
    /// slave repeater of (stage, bit): word i of the loop is stage i, the
    /// word that entered i + 1 advances ago
    pub store: Vec<Vec<Pos3>>,
    /// per bit, along the data: M(0), S(0), M(1), ... S(len-1), output latch
    pub chain: Vec<Vec<Latch>>,
    /// the clock gate: the ADV latch and its lock, the repeater that locks R
    pub en: Latch,
    pub gate_lock: Pos3,
    /// the gate R (input C)
    pub gate: Pos3,
    pub timing: Option<ShiftTiming>,
}

/// Stages per pass: (hairpin layers 0..layers-1, the single pass of the last
/// layer). `2 * sum + last = len`, none longer than `ceil(len / passes)`.
pub fn passes(len: i32, layers: i32) -> Option<(Vec<i32>, i32)> {
    let np = 2 * layers - 1;
    let n = (len + np - 1) / np;
    let mut hair = vec![n; layers as usize - 1];
    let mut last = n;
    let mut over = n * np - len;
    let mut k = 0;
    while over >= 2 && !hair.is_empty() {
        hair[k] -= 1;
        over -= 2;
        k = (k + 1) % (layers as usize - 1);
    }
    last -= over;
    (last >= 1 && hair.iter().all(|&h| h >= 1)).then_some((hair, last))
}

/// x of the clock trunk: ≡ 3 mod 8 (the C pin 11 west of it is then midway
/// between two D pins), as near the middle of the word as the ADV pin, 19
/// west of it, allows.
fn trunk_x(bits: i32) -> i32 {
    let mid = X0 + (PX * bits - 2) / 2;
    let k = ((mid - 3) as f64 / 8.0).round() as i32;
    (8 * k + 3).max(27)
}

/// Feed-row repeaters between the trunk and x: the first 13 east / 7 west of
/// the trunk, then one every 16. East of the trunk they sit at a lane b
/// column, west of it at a lane a column: between an A tap and the B tap
/// behind it, never the other way round.
fn row_reps(xt: i32, x: i32) -> i32 {
    if x > xt + 13 {
        1 + (x - xt - 14) / 16
    } else if x < xt - 7 {
        1 + (xt - 8 - x) / 16
    } else {
        0
    }
}

fn is_row_rep(xt: i32, x: i32) -> bool {
    (x >= xt + 13 && (x - xt - 13) % 16 == 0) || (x <= xt - 7 && (xt - 7 - x) % 16 == 0)
}

/// First and last tap of a layer's feed row: every rail, or in the last
/// layer, whose one pass runs in lane a or b, those next to that lane.
fn row_span(bits: i32, layer: i32, layers: i32) -> (i32, i32) {
    let (lo, hi) = (X0 - 2, X0 + PX * (bits - 1) + 6);
    match (layer == layers - 1, layer % 2 == 0) {
        (false, _) => (lo, hi),
        (true, true) => (lo, hi - 4),
        (true, false) => (lo + 4, hi),
    }
}

/// Dust spiral positions (x, z offsets) in climbing order.
const SPIRAL: [(i32, i32); 4] = [(0, 0), (1, 0), (1, 1), (0, 1)];

/// How the Q riser climbs `h` levels: (start column, columns climbed before
/// the repeater, or 0 for none, columns after it). It has to end in the
/// south half of the spiral. The repeater runs east, from column 1 or 2 into
/// column 0 or 3 of a second spiral 3 blocks east, on one level.
fn riser_plan(h: i32) -> (usize, i32, i32) {
    let ends_south = |c: i32| (c.rem_euclid(4)) >= 2;
    let mut best: Option<(i32, (usize, i32, i32))> = None;
    for r in 0..2i32 {
        // one spiral: columns r, r+1, ... r+h-1
        if h <= CLIMB && ends_south(r + h - 1) {
            let key = r;
            if best.map_or(true, |b| key < b.0) {
                best = Some((key, (r as usize, h, 0)));
            }
        }
        for k in 1..h {
            let c = (r + k - 1).rem_euclid(4);
            if c != 1 && c != 2 {
                continue;
            }
            // the repeater's output lands on column 0 (from 1) or 3 (from 2)
            // at the same level, then climbs h - k more
            let c2 = if c == 1 { 0 } else { 3 };
            if k > CLIMB || h - k + 1 > CLIMB || !ends_south(c2 + h - k) {
                continue;
            }
            let key = 10 + 4 * (2 * k - h).abs() + r;
            if best.map_or(true, |b| key < b.0) {
                best = Some((key, (r as usize, k, h - k)));
            }
        }
    }
    best.unwrap_or_else(|| panic!("shift loop: no Q riser of {} levels", h)).1
}

/// Build the shift loop macro.
pub fn shift(spec: &ShiftSpec) -> (CellDef, ShiftMeta) {
    let (w, nl, seg) = (spec.bits, spec.layers, spec.seg);
    assert!((1..=64).contains(&w), "shift loop bits {}", w);
    assert!((1..=MAX_LAYERS).contains(&nl), "shift loop layers {}", nl);
    assert!((1..=8).contains(&seg), "shift loop rail segment {}", seg);
    let (hair, last) =
        passes(spec.len, nl).unwrap_or_else(|| panic!("shift loop: {} words do not fill {} layers", spec.len, nl));
    let n = hair.iter().copied().chain([last]).max().unwrap();
    let stages = |i: i32| if i < nl - 1 { hair[i as usize] } else { last };
    let y = |i: i32| Y0 - 2 * i;
    let xb = |b: i32| X0 + PX * b;
    let xt = trunk_x(w);
    let mut b = Builder::default();
    let mut ports: Vec<CellPort> = Vec::new();

    // ---- clock gate, level Y0, rows z 1..3 under the D stairs.
    // C: pin, repeater, stair east along z = 3 to R's input
    let (xc, g) = (xt - 11, xt - 5);
    ports.push(mem::in_port_at("C", xc, 0));
    b.wn(xc, 0, 0, "C");
    b.rep(xc, 0, 1, "north", 1);
    b.wn(xc, 0, 2, "c");
    b.wn(xc, 0, 3, "c");
    for k in 1..=6 {
        b.wn(xc + k, -k, 3, "c");
    }
    for x in g + 1..g + 4 {
        b.wn(x, Y0, 3, "c");
    }
    let gate = Pos3::new(g + 4, Y0, 3);
    b.rep(gate.x, Y0, 3, "west", 1);
    // ADV: pin, repeater, stair along z = 2, then row z = 1
    let xe = xc - 8;
    ports.push(mem::in_port_at("ADV", xe, 0));
    b.wn(xe, 0, 0, "ADV");
    b.rep(xe, 0, 1, "north", 1);
    b.wn(xe, 0, 2, "adv");
    for k in 1..=6 {
        b.wn(xe + k, -k, 2, "adv");
    }
    b.wn(xe + 6, Y0, 1, "adv");
    b.rep(xe + 7, Y0, 1, "west", 1);
    for x in xe + 8..=g {
        b.wn(x, Y0, 1, "adv2");
    }
    // the ADV latch, locked by C; its inverse locks R
    let en = Latch { at: Pos3::new(g + 1, Y0, 1), lock: Pos3::new(g + 1, Y0, 2) };
    b.rep(en.at.x, Y0, 1, "west", D_M as u32);
    b.rep(en.lock.x, Y0, 2, "south", 1);
    b.solid(g + 2, Y0, 1);
    b.wall_torch(g + 3, Y0, 1, "east");
    b.wn(g + 4, Y0, 1, "nen");
    let gate_lock = Pos3::new(g + 4, Y0, 2);
    b.rep(gate_lock.x, Y0, 2, "north", 1);

    // ---- clock trunk: a dust spiral one level down per step, columns
    // (xt, 3), (xt+1, 3), (xt+1, 2), (xt, 2). Even layers leave it south at
    // (xt, 3), odd layers east at (xt+1, 2).
    for k in 0..=2 * (nl - 1) {
        let (dx, z) = [(0, 3), (1, 3), (1, 2), (0, 2)][(k % 4) as usize];
        b.wn(xt + dx, Y0 - k, z, "g");
    }
    let x_hi = xb(w - 1) + 6;
    for i in 0..nl {
        let yi = y(i);
        let (x_lo, x_hi) = row_span(w, i, nl);
        let net = |k: i32| format!("row{}:{}", i, k);
        let x_in = if i % 2 == 0 {
            b.rep(xt, yi, 4, "north", 1);
            xt
        } else {
            b.rep(xt + 2, yi, 2, "west", 1);
            for z in 2..ZR {
                b.wn(xt + 3, yi, z, &net(0));
            }
            xt + 3
        };
        // ---- feed row and rail taps
        for x in x_lo.min(x_in)..=x_hi.max(x_in) {
            if is_row_rep(xt, x) {
                b.rep(x, yi, ZR, if x > xt { "west" } else { "east" }, 1);
            } else {
                let j = row_reps(xt, x);
                b.wn(x, yi, ZR, &net(if x < xt { -j } else { j }));
            }
        }
        let rows = 2 * stages(i);
        let single = i == nl - 1;
        // lane that runs south in this layer: a in even layers, b in odd
        let a_south = i % 2 == 0;
        for bit in -1..w {
            // rail B east of the bit (bit -1: the one west of bit 0)
            let x = xb(bit) + 6;
            let used = if single { if a_south { bit < w - 1 } else { bit >= 0 } } else { true };
            if used {
                b.rep(x, yi, ZR + 1, "north", 1);
                b.solid(x, yi, ZR + 2);
                b.wall_torch(x, yi, ZR + 3, "south");
                for z in 1..rows {
                    if z % (2 * seg) == 0 {
                        b.rep(x, yi, ZM + z, "north", 1);
                    } else {
                        b.wn(x, yi, ZM + z, &format!("B{}.{}:{}", i, bit, z / (2 * seg)));
                    }
                }
            }
            if bit < 0 {
                continue;
            }
            // rail A between the bit's two lanes
            let x = xb(bit) + 2;
            b.rep(x, yi, ZR + 1, "north", 1);
            b.rep(x, yi, ZR + 2, "north", 1);
            for z in 0..=rows {
                if (z + 1) % (2 * seg) == 0 {
                    b.rep(x, yi, ZM + z, "north", 1);
                } else {
                    b.wn(x, yi, ZM + z, &format!("A{}.{}:{}", i, bit, (z + 1) / (2 * seg)));
                }
            }
        }
    }

    // ---- chains
    let mut chain: Vec<Vec<Latch>> = Vec::new();
    let mut out_x = 0;
    for bit in 0..w {
        let x = xb(bit);
        let mut c: Vec<Latch> = Vec::with_capacity(2 * spec.len as usize + 1);
        // a latch of lane `x` (a at xb, b at xb + 4) in row `z`: masters read
        // rail A, slaves rail B, from the side the rail is on
        let mut latch = |b: &mut Builder, lx: i32, yi: i32, z: i32, facing: &str, master: bool| {
            let lane_a = lx == x;
            let west = lane_a != master; // the lock is west of the lane
            let lock = Pos3::new(if west { lx - 1 } else { lx + 1 }, yi, ZM + z);
            b.rep(lock.x, yi, lock.z, if west { "west" } else { "east" }, 1);
            b.rep(lx, yi, ZM + z, facing, if master { D_M } else { D_S } as u32);
            c.push(Latch { at: Pos3::new(lx, yi, ZM + z), lock });
        };
        // D: pin, repeater, stair down to the block in front of M(0)
        let name = format!("D[{}]", bit);
        ports.push(mem::in_port_at(&name, x, 0));
        b.wn(x, 0, 0, &name);
        b.rep(x, 0, 1, "north", 1);
        let d = format!("d{}", bit);
        b.wn(x, 0, 2, &d);
        for k in 1..=5 {
            b.wn(x, -k, 2 + k, &d);
        }
        b.solid(x, Y0, ZM - 1);
        for i in 0..nl {
            let (yi, m) = (y(i), stages(i));
            let (xs, xn) = if i % 2 == 0 { (x, x + 4) } else { (x + 4, x) };
            for k in 0..m {
                latch(&mut b, xs, yi, 2 * k, "north", true);
                latch(&mut b, xs, yi, 2 * k + 1, "north", false);
            }
            if i == nl - 1 {
                latch(&mut b, xs, yi, 2 * m, "north", true);
                out_x = xs - x;
                break;
            }
            // U-turn, clear of rail A's last dust in row 2m
            let u = format!("u{}.{}", i, bit);
            for z in 0..3 {
                b.wn(xs, yi, ZM + 2 * m + z, &u);
            }
            for lx in x..=x + 4 {
                b.wn(lx, yi, ZM + 2 * m + 2, &u);
            }
            b.wn(xn, yi, ZM + 2 * m + 1, &u);
            for k in (0..m).rev() {
                latch(&mut b, xn, yi, 2 * k + 2, "south", true);
                latch(&mut b, xn, yi, 2 * k + 1, "south", false);
            }
            // step down: the lower dust sits on the block that feeds M
            let s = format!("s{}.{}", i, bit);
            b.wn(xn, yi, ZM, &s);
            b.wn(xn, yi - 1, ZM - 1, &s);
            b.solid(xn, yi - 2, ZM - 1);
        }
        chain.push(c);
    }

    // ---- Q: from the output latch south past the U-turns, then up
    let y_last = y(nl - 1);
    let z_up = ZM + 2 * n + 4;
    let (r, k1, k2) = riser_plan(-y_last);
    let mut depth = 0;
    for bit in 0..w {
        let x = xb(bit) + out_x;
        let q = |k: i32| format!("q{}:{}", bit, k);
        let z_first = ZM + 2 * last + 1;
        // one repeater in front of the climb
        for z in z_first..z_up {
            if z == z_up - 2 {
                b.rep(x, y_last, z, "north", 1);
            } else {
                b.wn(x, y_last, z, &q(if z < z_up - 2 { 0 } else { 1 }));
            }
        }
        if r == 1 {
            b.wn(x + 1, y_last, z_up - 1, &q(1));
        }
        let (mut x0, mut c, mut yy) = (x, r as i32, y_last);
        for _ in 0..k1 {
            yy += 1;
            let (dx, dz) = SPIRAL[(c % 4) as usize];
            b.wn(x0 + dx, yy, z_up + dz, &q(1));
            c += 1;
        }
        if k2 > 0 {
            let from = SPIRAL[((c - 1) % 4) as usize];
            b.rep(x0 + 2, yy, z_up + from.1, "west", 1);
            x0 += 3;
            c = if from.1 == 0 { 0 } else { 3 };
            b.wn(x0, yy, z_up + from.1, &q(2));
            c += 1;
            for _ in 0..k2 {
                yy += 1;
                let (dx, dz) = SPIRAL[(c % 4) as usize];
                b.wn(x0 + dx, yy, z_up + dz, &q(2));
                c += 1;
            }
        }
        assert_eq!(yy, 0, "the Q riser ends at the pin layer");
        let (dx, dz) = SPIRAL[((c - 1) % 4) as usize];
        assert_eq!(dz, 1, "the Q riser ends in its south half");
        let (px, pz) = (x0 + dx, z_up + 2);
        b.rep(px, 0, pz, "north", 1);
        let name = format!("Q[{}]", bit);
        b.wn(px, 0, pz + 1, &name);
        ports.push(mem::out_port_at(&name, px, pz + 1));
        depth = pz + 2;
    }

    let width = (x_hi + 4).max(xt + 5);
    let blocks = b.finish();
    let def = CellDef {
        name: format!("$__AGNI_SHIFT_{}x{}_", spec.len, w),
        width,
        height: 2 - y_last,
        depth,
        delay_ticks: 0,
        ports,
        blocks,
    };
    let store = (0..spec.len as usize).map(|k| chain.iter().map(|c| c[2 * k + 1].at).collect()).collect();
    let meta = ShiftMeta {
        bits: w as usize,
        len: spec.len as usize,
        layers: nl as usize,
        seg: seg as usize,
        store,
        chain,
        en,
        gate_lock,
        gate,
        timing: None,
    };
    (def, meta)
}

/// Depth of the lowest layer below the pin layer: what `MacroInfo::tier`
/// carries (4 layers = the register file's 12).
pub fn body_depth(layers: i32) -> i32 {
    -Y0 + 2 * (layers - 1)
}

/// `$__AGNI_SHIFT_{len}x{bits}_` -> (len, bits)
pub fn parse_name(t: &str) -> Option<(i32, i32)> {
    let s = t.strip_prefix("$__AGNI_SHIFT_")?.strip_suffix('_')?;
    let (l, b) = s.split_once('x')?;
    let (l, b): (i32, i32) = (l.parse().ok()?, b.parse().ok()?);
    (l >= 1 && (1..=64).contains(&b)).then_some((l, b))
}

// ------------------------------------------------------------------ timing

/// Scheduled block ticks per rt after an edge at the C pin (index = rt).
pub type Profile = Vec<u32>;

/// Static timing of a shape, relative to the C pin.
#[derive(Debug, Clone)]
pub struct ShiftTiming {
    /// access: Q final after the fall. setup / hold: of the D pins.
    /// min_high: see `sta`.
    pub rf: mem::RfTiming,
    /// setup and hold of ADV
    pub adv: (i32, i32),
    /// every slave holds its new word this long after the rise
    pub settle: i32,
    /// shortest clock low time (never above `access`: the period floor of
    /// the flow, launch + access, covers it)
    pub min_low: i32,
    /// smallest slack of the lock races over every latch pair, in rt beyond
    /// what makes the order of ticks irrelevant (>= 0)
    pub race_slack: i32,
    /// first and last time a rail edge reaches a lock repeater's output
    pub rail: (i32, i32),
    /// most scheduled ticks in one game tick that an advancing clock causes
    /// in the macro, for any clock with high >= min_high and low >= access
    pub peak: u32,
}

/// Ticks per rt of an advancing clock's two edges with every bit changing
/// (the worst case: a clock whose word equals the next one moves no latch).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Activity {
    pub rise: Profile,
    pub fall: Profile,
}

impl Activity {
    fn add(p: &mut Profile, t: i32, n: u32) {
        let t = t.max(0) as usize;
        if p.len() <= t {
            p.resize(t + 1, 0);
        }
        p[t] += n;
    }
    /// highest single-edge count
    pub fn plateau(&self) -> u32 {
        self.rise.iter().chain(&self.fall).copied().max().unwrap_or(0)
    }
    /// highest count with the fall `high` rt after the rise
    pub fn peak_at(&self, high: i32) -> u32 {
        let h = high.max(0) as usize;
        let mut sum = self.rise.clone();
        sum.resize(sum.len().max(self.fall.len() + h), 0);
        for (t, &c) in self.fall.iter().enumerate() {
            sum[t + h] += c;
        }
        sum.into_iter().max().unwrap_or(0)
    }
    pub fn total(&self) -> u64 {
        self.rise.iter().chain(&self.fall).map(|&c| c as u64).sum()
    }
    /// smallest high time >= `floor` from which on the two edges' fronts
    /// never add up to more than `limit` (they no longer overlap at the
    /// latest when the rise has run out), and the highest count from there on
    pub fn min_high(&self, floor: i32, limit: u32) -> (i32, u32) {
        let mut h = (self.rise.len() as i32).max(floor);
        let mut worst = self.peak_at(h);
        while h > floor {
            let p = self.peak_at(h - 1);
            if p > limit.max(self.plateau()) {
                break;
            }
            h -= 1;
            worst = worst.max(p);
        }
        (h, worst)
    }
}

/// The activity of a shape from the generator's own formulas (cheap: used to
/// pick layers and segment). `shift_tests` holds it equal to the profile that
/// `sta` counts on the blocks and to the ticks the interpreted engine runs.
pub fn activity(spec: &ShiftSpec) -> Activity {
    let mut a = Activity::default();
    let (w, nl, seg) = (spec.bits, spec.layers, spec.seg);
    let Some((hair, last)) = passes(spec.len, nl) else { return a };
    let xt = trunk_x(w);
    let mut clk = Profile::new(); // both edges
    let (mut masters, mut slaves) = (Profile::new(), Profile::new());
    // C riser, gate, lock of the ADV latch
    Activity::add(&mut clk, 1, 1);
    Activity::add(&mut clk, 2, 2);
    for i in 0..nl {
        Activity::add(&mut clk, 3, 1); // the layer's take-off
        let (x_lo, x_hi) = row_span(w, i, nl);
        for x in x_lo..=x_hi.max(xt) {
            if is_row_rep(xt, x) {
                Activity::add(&mut clk, 4 + row_reps(xt, x), 1);
            }
        }
        let single = i == nl - 1;
        let m = if single { last } else { hair[i as usize] };
        let a_south = i % 2 == 0;
        for bit in -1..w {
            let tb0 = 3 + row_reps(xt, X0 + PX * bit + 6);
            if !single || (if a_south { bit < w - 1 } else { bit >= 0 }) {
                Activity::add(&mut clk, tb0 + 1, 1);
                for k in 0..=(2 * m - 1) / (2 * seg) {
                    Activity::add(&mut clk, tb0 + 2 + k, 1); // the torch, the rail
                }
            }
            if bit < 0 {
                continue;
            }
            let ta0 = 3 + row_reps(xt, X0 + PX * bit + 2);
            Activity::add(&mut clk, ta0 + 1, 1);
            for k in 0..=(2 * m + 1) / (2 * seg) {
                Activity::add(&mut clk, ta0 + 2 + k, 1);
            }
            // latches: (rail row, master) of the lanes in use
            let mut lane = |rows: std::ops::Range<i32>, lane_a: bool| {
                let tb1 = 3 + row_reps(xt, X0 + PX * bit + if lane_a { -2 } else { 6 });
                for z in rows {
                    let master = z % 2 == 0;
                    // tap (2), rail repeaters passed, the lock repeater
                    let tl = if master { ta0 + (z + 1) / (2 * seg) } else { tb1 + z / (2 * seg) } + 3;
                    Activity::add(&mut clk, tl, 1);
                    if master {
                        Activity::add(&mut masters, tl + D_M, 1);
                    } else {
                        Activity::add(&mut slaves, tl + D_S, 1);
                    }
                    if single && z == 2 * m {
                        // the Q riser's repeaters
                        let (_, _, k2) = riser_plan(-(Y0 - 2 * (nl - 1)));
                        for k in 1..=2 + (k2 > 0) as i32 {
                            Activity::add(&mut masters, tl + D_M + k, 1);
                        }
                    }
                }
            };
            if single {
                lane(0..2 * m + 1, a_south);
            } else {
                lane(0..2 * m, a_south);
                lane(1..2 * m + 1, !a_south);
            }
        }
    }
    let sum = |p: &Profile| -> Profile {
        let mut v = clk.clone();
        v.resize(v.len().max(p.len()), 0);
        for (t, &c) in p.iter().enumerate() {
            v[t] += c;
        }
        v
    };
    a.rise = sum(&slaves);
    a.fall = sum(&masters);
    a
}

/// (width, height, depth) of the macro without building it.
pub fn size(spec: &ShiftSpec) -> Option<(i32, i32, i32)> {
    let (hair, last) = passes(spec.len, spec.layers)?;
    let n = hair.iter().copied().chain([last]).max().unwrap();
    let xt = trunk_x(spec.bits);
    let x_hi = X0 + PX * (spec.bits - 1) + 6;
    Some(((x_hi + 4).max(xt + 5), 2 + body_depth(spec.layers), ZM + 2 * n + 8))
}

/// Budget of scheduled ticks per game tick for one loop
/// (`macros.shift_ticks`): 1/16 of what Java Edition runs per game tick in
/// the whole world.
pub const TICK_BUDGET: u32 = 4096;

/// Layers and rail segment: the smallest bounding box whose activity stays
/// within the budget per edge; of equal boxes the faster one. A shape that no
/// combination keeps within the budget takes the quietest.
/// `layers` fixes the layers (`macros.shift_layers`, as far as the loop is
/// long enough for them).
pub fn pick(bits: i32, len: i32, budget: u32, layers: Option<i32>) -> ShiftSpec {
    let mut best: Option<((bool, i64, i32), ShiftSpec)> = None;
    let fixed = layers.map(|n| (1..=n.clamp(1, MAX_LAYERS)).rev().find(|&n| passes(len, n).is_some()).unwrap());
    for layers in 1..=MAX_LAYERS {
        if fixed.map_or(false, |f| f != layers) {
            continue;
        }
        for seg in [8, 4, 2, 1] {
            let spec = ShiftSpec::new(bits, len, layers, seg);
            let Some((x, y, z)) = size(&spec) else { continue };
            let p = activity(&spec).plateau();
            let over = p > budget;
            let key = (over, if over { p as i64 } else { x as i64 * y as i64 * z as i64 }, -seg);
            if best.as_ref().map_or(true, |b| key < b.0) {
                best = Some((key, spec));
            }
        }
    }
    best.expect("one layer always fits").1
}

fn pin(def: &CellDef, name: &str) -> Pos3 {
    def.ports.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("shift loop pin {}", name)).position
}

/// Clock arrivals at the C pin's edge, as (shortest, longest) per node of `g`,
/// over every path to a lock repeater or the gate.
fn clock_arrivals(g: &Graph, def: &CellDef, meta: &ShiftMeta) -> Result<(Vec<i32>, Vec<i32>)> {
    let mut targets: Vec<Pos3> = meta.chain.iter().flatten().map(|l| l.lock).collect();
    targets.extend([meta.en.lock, meta.gate]);
    g.arrivals(pin(def, "C"), &targets)
}

/// `tl` of every latch, per bit along the chain.
pub fn lock_times(def: &CellDef, meta: &ShiftMeta) -> Result<Vec<Vec<i32>>> {
    let g = Graph::build(&def.blocks);
    let (_, hi) = clock_arrivals(&g, def, meta)?;
    let at = |p: Pos3| g.node_at(p).map(|k| hi[k]).filter(|&t| t != i32::MIN);
    meta.chain
        .iter()
        .map(|c| c.iter().map(|l| at(l.lock).ok_or_else(|| anyhow::anyhow!("no clock at {:?}", l.lock))).collect())
        .collect()
}

/// Static timing from the macro's own blocks (`macro_sta`), relative to the
/// C pin, and the activity counted on them.
///
/// `tl(x)` = when latch x's lock repeater switches after an edge at the pin
/// (one path each: checked). Checked for every latch of every chain, never
/// tuned, a shape that fails is rejected:
/// - the chain is what it should be: D(b) reaches latch j of bit b through
///   exactly the j latches before it, and no other bit's latches;
/// - the lock races: `tl(j+1) <= tl(j) + d(j) - 1` along the chain;
/// - ADV: the latch closes before the ADV of the next clock can reach it, R
///   is locked or free before the edge arrives, and it is not locked again
///   before the fall has passed it.
///
/// Derived: access, setup, hold, the widths. `min_high` is the larger of
/// what the latches need (a slave's new word is closed in before the next
/// master opens) and what keeps the ticks of the two edges within `budget`
/// (`Activity::min_high`).
pub fn sta(def: &CellDef, meta: &ShiftMeta, budget: u32) -> Result<(ShiftTiming, Activity)> {
    let g = Graph::build(&def.blocks);
    let d = |j: usize| if j % 2 == 0 { D_M } else { D_S };
    let node = |p: Pos3| g.node_at(p).expect("shift loop STA: block");
    let (clo, chi) = clock_arrivals(&g, def, meta)?;
    let arr = |p: Pos3| -> Result<i32> {
        let k = node(p);
        ensure!(clo[k] != i32::MAX && clo[k] == chi[k], "shift loop STA: clock at {:?} is {}..{}", p, clo[k], chi[k]);
        Ok(chi[k])
    };
    let mut act = Activity::default();
    for bp in &def.blocks {
        if bp.block.contains("repeater") || bp.block.contains("torch") {
            let k = node(bp.pos);
            if clo[k] != i32::MAX {
                Activity::add(&mut act.rise, clo[k], 1);
                Activity::add(&mut act.fall, clo[k], 1);
            }
        }
    }
    let ends: Vec<Pos3> = meta.chain.iter().map(|c| c.last().unwrap().at).collect();
    let (mut access, mut setup, mut hold) = (0, i32::MIN, i32::MIN);
    let (mut slack, mut high, mut low) = (i32::MAX, D_S + 1, D_M + 1);
    let (mut settle, mut rail) = (0, (i32::MAX, i32::MIN));
    for (bit, chain) in meta.chain.iter().enumerate() {
        let dpin = pin(def, &format!("D[{}]", bit));
        let (dlo, dhi) = g.arrivals(dpin, &ends)?;
        let first = dhi[node(chain[0].at)];
        let mut want = first;
        for (j, l) in chain.iter().enumerate() {
            let k = node(l.at);
            if j > 0 {
                want += d(j);
            }
            ensure!(
                dlo[k] == want && dhi[k] == want,
                "shift loop STA: D[{}] reaches latch {} at {:?} after {}..{} rt, want {}",
                bit, j, l.at, dlo[k], dhi[k], want
            );
        }
        for (o, e) in ends.iter().enumerate() {
            ensure!(o == bit || dhi[node(*e)] == i32::MIN, "shift loop STA: D[{}] reaches bit {}", bit, o);
        }
        let tl: Vec<i32> = chain.iter().map(|l| arr(l.lock)).collect::<Result<_>>()?;
        for j in 0..chain.len() {
            rail = (rail.0.min(tl[j]), rail.1.max(tl[j]));
            if j % 2 == 0 {
                Activity::add(&mut act.fall, tl[j] + D_M, 1);
            } else {
                Activity::add(&mut act.rise, tl[j] + D_S, 1);
                settle = settle.max(tl[j] + D_S);
            }
            if j + 1 == chain.len() {
                continue;
            }
            slack = slack.min(tl[j] + d(j) - 1 - tl[j + 1]);
            // what j moves to is closed in before j + 1 opens onto it
            let width = tl[j] - tl[j + 1] + d(j) + 1;
            if j % 2 == 0 {
                low = low.max(width);
            } else {
                high = high.max(width);
            }
        }
        setup = setup.max(first - tl[0] + 1);
        hold = hold.max(tl[0] - (first - D_M) + 1);
        let (end, t_end) = (chain.last().unwrap().at, *tl.last().unwrap());
        let (qlo, qhi) = g.arrivals(end, &[pin(def, &format!("Q[{}]", bit))])?;
        access = access.max(t_end + qhi[node(pin(def, &format!("Q[{}]", bit)))]);
        for bp in &def.blocks {
            if bp.pos.z > end.z && bp.block.contains("repeater") {
                let k = node(bp.pos);
                if qlo[k] != i32::MAX {
                    Activity::add(&mut act.fall, t_end + qlo[k], 1);
                }
            }
        }
    }
    // the ADV latch and the gate
    let (elo, ehi) = g.arrivals(pin(def, "ADV"), &[meta.gate_lock])?;
    let (en, gl) = (node(meta.en.at), node(meta.gate_lock));
    ensure!(ehi[en] != i32::MIN && ehi[gl] != i32::MIN, "shift loop STA: ADV does not reach the gate");
    let (t_close, t_gate) = (arr(meta.en.lock)?, arr(meta.gate)? - 1);
    let adv_setup = (ehi[en] - t_close + 1).max(ehi[gl] - t_gate + 1);
    let adv_hold = t_close - (elo[en] - D_M) + 1;
    ensure!(
        t_close + ehi[gl] - (elo[en] - D_M) > t_gate + 1,
        "shift loop STA: the gate can lock before the fall has passed it"
    );
    ensure!(slack >= 0, "shift loop {}x{}: a lock race has {} rt of slack", meta.len, meta.bits, slack);
    let (min_high, peak) = act.min_high(high + GUARD, budget);
    let t = ShiftTiming {
        rf: mem::RfTiming { access: access + GUARD, setup: setup + GUARD, hold: hold + GUARD, min_high },
        adv: (adv_setup + GUARD, adv_hold + GUARD),
        settle: settle + GUARD,
        min_low: low + GUARD,
        race_slack: slack,
        rail,
        peak,
    };
    ensure!(t.min_low <= t.rf.access, "shift loop {}x{}: low {} above the access {}", meta.len, meta.bits, t.min_low, t.rf.access);
    Ok((t, act))
}

impl ShiftTiming {
    /// The numbers the flow keeps per macro: setup and hold cover every pin
    /// (`CellLibrary::capture_pins` knows ADV and D apart).
    pub fn flow(&self) -> mem::RfTiming {
        mem::RfTiming { setup: self.rf.setup.max(self.adv.0), hold: self.rf.hold.max(self.adv.1), ..self.rf }
    }

    fn numbers(&self) -> [i32; 11] {
        let r = &self.rf;
        [
            r.access, r.setup, r.hold, r.min_high, self.adv.0, self.adv.1, self.settle, self.min_low, self.race_slack,
            self.peak as i32, self.rail.1,
        ]
    }

    fn from_numbers(v: &[i32]) -> Option<ShiftTiming> {
        let [access, setup, hold, min_high, a0, a1, settle, min_low, race_slack, peak, last] = *v else { return None };
        Some(ShiftTiming {
            rf: mem::RfTiming { access, setup, hold, min_high },
            adv: (a0, a1),
            settle,
            min_low,
            race_slack,
            rail: (0, last),
            peak: peak as u32,
        })
    }
}

/// The loop module as Yosys leaves it in a netlist (a black box keeps the
/// plain name, a derived module gets a `$paramod` one).
pub fn is_module(t: &str) -> bool {
    t == "agni_shift" || t.starts_with("$paramod\\agni_shift\\") || (t.starts_with("$paramod$") && t.ends_with("\\agni_shift"))
}

/// The shape's layers and segment under the run's config.
pub fn configured(bits: i32, len: i32) -> ShiftSpec {
    let m = &crate::config::get().macros;
    pick(bits, len, m.shift_ticks, m.shift_layers)
}

/// Spot check of one shape in redpiler at exactly its static timing: the
/// loop is filled with random words and checkerboards, stops of several
/// lengths are put into the turn, and then every word is read out by one more
/// turn. C is high for the shortest time, but in every third clock until D has
/// changed under it (else nothing would need the first masters' locks: at the
/// shortest high D only moves after the fall). Every stored word is compared after every clock up to 4 kbit, above
/// that at eight points of the run (each compare reads every cell). Returns
/// the worst access.
pub fn spot_check(def: &CellDef, meta: &ShiftMeta, spec: &ShiftSpec, t: &ShiftTiming) -> Result<i32> {
    let mut b = Bench::on(def, meta, spec, t, crate::sim::clocked::Backend::Redpiler)?;
    let len = spec.len as usize;
    let all = spec.bits as usize * len <= 4096;
    let mut r = Xs(0xC0FF_EE00_1234_5679 ^ (spec.len as u64) << 32 ^ spec.bits as u64);
    let (mut fed, turns) = (0usize, 2 * len + 2);
    let mut stop = 0usize;
    while fed < turns {
        // a stop of 1, 2 or 7 clocks about eight times a turn
        if stop == 0 && fed > 0 && r.next() % len.max(24) as u64 <= 8 {
            stop = [1, 2, 7][(r.next() % 3) as usize];
        }
        let adv = stop == 0;
        let word = match fed % 5 {
            0 => 0x5555_5555_5555_5555,
            1 => 0xAAAA_AAAA_AAAA_AAAA,
            2 => u64::MAX,
            3 => 0,
            _ => r.next(),
        };
        b.check_store = all || (adv && fed % (len / 4).max(1) == 0);
        b.high = if b.cycles % 3 == 2 { t.rf.min_high.max(t.rf.hold + 6) } else { t.rf.min_high } as u64;
        b.cycle(adv, word)?;
        if adv {
            fed += 1;
        } else {
            stop -= 1;
        }
    }
    b.compare_store()?;
    Ok(b.worst_access)
}

/// Build a shape with its timing: static analysis plus the spot check, cached
/// on disk by shape (`macros.cache`, default the temp dir). The cache holds
/// numbers only; the macro is generated every time.
pub fn timed(spec: &ShiftSpec) -> Result<(CellDef, ShiftMeta, ShiftTiming)> {
    let (def, meta) = shift(spec);
    let budget = crate::config::get().macros.shift_ticks;
    let key = format!("shift-v{}-{}x{}-n{}-s{}-b{}", GEOMETRY_VERSION, spec.len, spec.bits, spec.layers, spec.seg, budget);
    let dir = crate::config::get()
        .macros
        .cache
        .as_ref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("agni_macro_cache"));
    let file = dir.join(format!("{}.txt", key));
    if let Ok(s) = std::fs::read_to_string(&file) {
        let v: Vec<i32> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        if let Some(t) = ShiftTiming::from_numbers(&v) {
            log::info!("macro timing {}: cached ({})", key, file.display());
            return Ok((def, meta, t));
        }
    }
    let t0 = std::time::Instant::now();
    let (t, act) = sta(&def, &meta, budget)?;
    let worst = spot_check(&def, &meta, spec, &t)?;
    log::info!(
        "macro timing {}: STA access {} D setup {} hold {} ADV setup {} hold {} min high {}, rail edges {}..{} rt after the pin, race slack {} rt, peak {} scheduled ticks per game tick (one edge {}); redpiler spot check worst access {} rt ({:.1}s)",
        key, t.rf.access, t.rf.setup, t.rf.hold, t.adv.0, t.adv.1, t.rf.min_high, t.rail.0, t.rail.1, t.race_slack, t.peak,
        act.plateau(), worst, t0.elapsed().as_secs_f64()
    );
    let _ = std::fs::create_dir_all(&dir);
    let line: Vec<String> = t.numbers().iter().map(|x| x.to_string()).collect();
    let _ = std::fs::write(&file, line.join(" ") + "\n");
    Ok((def, meta, t))
}

// ------------------------------------------------------------------- bench

/// xorshift, for stimulus
pub struct Xs(pub u64);
impl Xs {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// The macro alone in an MCHPRS engine, driven at exact times relative to
/// the C pin: ADV and D applied their setup before the rise and replaced by
/// their complements their hold after it, C high for `high` rt and low for
/// `low`. Every clock the outputs, and every stored word, are compared with a
/// model of the loop.
pub struct Bench {
    pub eng: crate::sim::clocked::Engine,
    pub spec: ShiftSpec,
    out_pos: Vec<mchprs_blocks::BlockPos>,
    store: Vec<Vec<mchprs_blocks::BlockPos>>,
    /// words by stage: `model[0]` entered last, `model[len - 1]` is on Q
    pub model: VecDeque<u64>,
    pub t: ShiftTiming,
    pub high: u64,
    pub low: u64,
    rise: u64,
    pub cycles: usize,
    /// worst time after the fall at which an output last moved
    pub worst_access: i32,
    /// compare every stored word after every clock (else only the outputs)
    pub check_store: bool,
    /// interpreted engine: scheduled ticks run per rt since the last rise
    /// (index = rt at which their effect is there), if set
    pub count: Option<Profile>,
    /// where ticks ran in the last clock, its setup time included (with `count`)
    pub ticked: Vec<mchprs_blocks::BlockPos>,
    origin: mchprs_blocks::BlockPos,
}

impl Bench {
    pub fn on(
        def: &CellDef,
        meta: &ShiftMeta,
        spec: &ShiftSpec,
        t: &ShiftTiming,
        backend: crate::sim::clocked::Backend,
    ) -> Result<Bench> {
        Self::on_engine(def, meta, spec, t, |mc, _| crate::sim::clocked::Engine::new(mc, backend))
    }

    /// `clocks` clocks on redpiler, the interpreted engine from there on (it
    /// takes redpiler's state over): the tick count of a filled large loop.
    pub fn switching(def: &CellDef, meta: &ShiftMeta, spec: &ShiftSpec, t: &ShiftTiming, clocks: u64) -> Result<Bench> {
        Self::on_engine(def, meta, spec, t, |mc, (start, period)| {
            crate::sim::clocked::Engine::with_interp_windows(mc, vec![(start + clocks * period, u64::MAX)])
        })
    }

    /// `make` gets the world and (the start of the first clock, the period).
    fn on_engine(
        def: &CellDef,
        meta: &ShiftMeta,
        spec: &ShiftSpec,
        t: &ShiftTiming,
        make: impl FnOnce(crate::sim::mc::McSim, (u64, u64)) -> Result<crate::sim::clocked::Engine>,
    ) -> Result<Bench> {
        let ports = |d: super::PortDirection| -> Vec<(String, Pos3)> {
            def.ports.iter().filter(|p| p.direction == d).map(|p| (p.name.clone(), p.position)).collect()
        };
        let min_y = def.blocks.iter().map(|b| b.pos.y).min().unwrap_or(0);
        let origin = mchprs_blocks::BlockPos::new(8, 8 - min_y, 8);
        let mc = crate::sim::mc::McSim::from_blocks(
            &def.blocks,
            origin,
            &ports(super::PortDirection::Input),
            &ports(super::PortDirection::Output),
        )?;
        let at = |p: Pos3| mchprs_blocks::BlockPos::new(origin.x + p.x, origin.y + p.y, origin.z + p.z);
        let out_pos = (0..spec.bits).map(|b| at(pin(def, &format!("Q[{}]", b)))).collect();
        let store = meta.store.iter().map(|w| w.iter().map(|p| at(*p)).collect()).collect();
        let lead = t.adv.0.max(t.rf.setup).max(1);
        let (high, low, first) = (t.rf.min_high.max(1) as u64, (t.rf.access + lead) as u64, 40);
        Ok(Bench {
            eng: make(mc, (first, high + low))?,
            spec: *spec,
            out_pos,
            store,
            model: vec![0; spec.len as usize].into(),
            t: t.clone(),
            high,
            low,
            rise: first + lead as u64,
            cycles: 0,
            worst_access: 0,
            check_store: true,
            count: None,
            ticked: Vec::new(),
            origin,
        })
    }

    pub fn mask(&self) -> u64 {
        u64::MAX >> (64 - self.spec.bits)
    }

    /// world position -> cell-relative
    pub fn rel(&self, p: mchprs_blocks::BlockPos) -> Pos3 {
        Pos3::new(p.x - self.origin.x, p.y - self.origin.y, p.z - self.origin.z)
    }

    fn set_d(&mut self, v: u64) -> Result<()> {
        for b in 0..self.spec.bits {
            self.eng.set_input(&format!("D[{}]", b), v >> b & 1 == 1)?;
        }
        Ok(())
    }

    pub fn read(&mut self) -> u64 {
        let eng = &mut self.eng;
        self.out_pos.iter().enumerate().fold(0u64, |v, (i, p)| v | (eng.level_at(*p) as u64) << i)
    }

    /// Word of stage `w` as the engine has it now.
    pub fn stored(&mut self, w: usize) -> u64 {
        let eng = &mut self.eng;
        self.store[w].iter().enumerate().fold(0u64, |v, (i, p)| v | (eng.level_at(*p) as u64) << i)
    }

    pub fn compare_store(&mut self) -> Result<()> {
        for w in 0..self.model.len() {
            let got = self.stored(w);
            ensure!(got == self.model[w], "clock {}: stage {} holds {:x}, want {:x}", self.cycles, w, got, self.model[w]);
        }
        Ok(())
    }

    /// One clock. Errors name it and what differed.
    pub fn cycle(&mut self, adv: bool, d: u64) -> Result<u64> {
        self.cycle_with(adv, d, None)
    }

    /// `idle`: what is on ADV and D outside their setup / hold windows (default:
    /// the complements of `adv` and `d`).
    pub fn cycle_with(&mut self, adv: bool, d: u64, idle: Option<(bool, u64)>) -> Result<u64> {
        let (k, rise, t) = (self.cycles, self.rise, self.t.clone());
        let d = d & self.mask();
        let (adv_idle, other) = idle.unwrap_or((!adv, !d));
        let other = other & self.mask();
        let fall = rise + self.high;
        let next = fall + self.low;
        let lead = t.adv.0.max(t.rf.setup).max(1) as u64;
        let end = next - lead;
        let ev = |r: i32| (rise as i64 + r as i64).max(0) as u64;
        let (adv_on, d_on) = (ev(-t.adv.0), ev(-t.rf.setup));
        let (adv_off, d_off) = (ev(t.adv.1), ev(t.rf.hold));
        ensure!(adv_off < end && d_off < end, "clock {}: the hold times do not fit the period", k);
        if adv {
            self.model.pop_back();
            self.model.push_front(d);
        }
        let want = *self.model.back().unwrap();
        let before = self.read();
        let (mut v, mut last) = (before, 0i32);
        let mut now = rise - lead;
        self.eng.advance_to(now)?;
        if let Some(c) = &mut self.count {
            c.clear();
            self.ticked.clear();
        }
        loop {
            if now > fall || now <= rise {
                let nv = if now <= rise { before } else { self.read() };
                if nv != v {
                    last = (now - fall) as i32;
                    v = nv;
                }
            } else {
                let nv = self.read();
                ensure!(nv == before, "clock {}: outputs moved while C is high ({:x} -> {:x})", k, before, nv);
            }
            if now == adv_on {
                self.eng.set_input("ADV", adv)?;
            }
            if now == d_on {
                self.set_d(d)?;
            }
            if now == rise {
                self.eng.set_input("C", true)?;
            }
            if now == adv_off {
                self.eng.set_input("ADV", adv_idle)?;
            }
            if now == d_off {
                self.set_d(other)?;
            }
            if now == fall {
                self.eng.set_input("C", false)?;
            }
            if now >= end {
                break;
            }
            if self.count.is_some() && self.eng.backend() == crate::sim::clocked::Backend::Interp {
                let due: Vec<_> = self.eng.mc.world.to_be_ticked.iter().filter(|e| e.ticks_left <= 1).map(|e| e.pos).collect();
                if now >= rise {
                    Activity::add(self.count.as_mut().unwrap(), (now + 1 - rise) as i32, due.len() as u32);
                }
                self.ticked.extend(due);
            }
            now += 1;
            self.eng.advance_to(now)?;
        }
        ensure!(v == want, "clock {} (adv {} d {:x}): Q is {:x}, want {:x}", k, adv, d, v, want);
        ensure!(last <= t.rf.access, "clock {}: Q settled {} rt after the fall, access {}", k, last, t.rf.access);
        self.worst_access = self.worst_access.max(last);
        self.cycles += 1;
        if self.check_store {
            self.compare_store()?;
        }
        self.rise = next;
        Ok(v)
    }

    /// Back-to-back advances with C high for `high` and low for `low` rt,
    /// however short, ADV high throughout and each word put on D as soon as the
    /// first master is locked on the one before it (only for words narrow
    /// enough to lock all their first masters at once: `lock` rt after the
    /// rise). The loop is compared after the burst has run out.
    pub fn burst(&mut self, words: &[u64], lock: u64, high: u64, low: u64) -> Result<()> {
        let mut rise = self.rise;
        self.eng.advance_to(rise - self.t.adv.0 as u64)?;
        self.eng.set_input("ADV", true)?;
        self.set_d(words[0])?;
        // (time, order, what): the next word, C up, C down
        let mut ev: Vec<(u64, u8, usize)> = Vec::new();
        for k in 0..words.len() {
            ev.push((rise, 1, k));
            ev.push((rise + high, 0, k));
            if k + 1 < words.len() {
                ev.push((rise + lock, 2, k + 1));
            }
            self.model.pop_back();
            self.model.push_front(words[k] & self.mask());
            rise += high + low;
        }
        ev.sort();
        for (t, what, k) in ev {
            self.eng.advance_to(t)?;
            match what {
                0 => self.eng.set_input("C", false)?,
                1 => self.eng.set_input("C", true)?,
                _ => self.set_d(words[k])?,
            }
        }
        let quiet = rise + (self.t.rf.access + self.t.settle) as u64;
        self.eng.advance_to(quiet)?;
        self.rise = quiet + self.low;
        self.compare_store()?;
        let (q, want) = (self.read(), *self.model.back().unwrap());
        ensure!(q == want, "after the burst: Q is {:x}, want {:x}", q, want);
        Ok(())
    }
}
