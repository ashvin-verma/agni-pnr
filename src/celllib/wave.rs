//! Wave ROM: a dense ROM body for `$__AGNI_ROM_*` (opt-in, `macros.rom_wave`).
//! Study, measurements and what was ruled out: docs/dense_rom.md.
//!
//! The word line of a classic ROM is replaced by a travelling pulse. A lane
//! is a chain of cells along z; a 4 rt pulse (the token) walks the chain at
//! 4 rt per cell, whatever the contents. A 1-cell holds a solid block the
//! token strong-powers for 4 rt; a bus beside the chain picks that up and
//! carries it back to the head of the lane at 2 rt per cell, so the bits of
//! one chain leave 6 rt apart. Two chains (A and B) share one bus; B is
//! launched 3 rt after A, so the bus shows A0 B0 A1 B1 ... as symbols that
//! start every 3 rt. A word is one symbol slot of every group, so the row
//! address is a time: the output latch of every group is opened for exactly
//! one slot.
//!
//! Symbols are 4 rt long in 3 rt slots on purpose. Two neighbouring 1s
//! from different sources (chain A's solid, chain B's solid, the bus
//! repeater upstream) overlap by 1 rt, so the bus dust never dips at a
//! hand-over and no repeater ever sees two input edges in one tick. The
//! bus repeaters (delay 2) see highs of 4 rt or more and lows of 2 rt or
//! more; the one tie left (a low of exactly 2 rt) is settled by the
//! scheduled-tick priority of repeaters (turning off before turning on),
//! which is documented vanilla behaviour and what MCHPRS implements.
//!
//! Group (3 columns, x): chain A, bus, chain B. Cell i of a chain (2 rows,
//! heads at the south; row z = ZH - 2i and the one north of it):
//!   1-bit: repeater (delay 4, flows north) and a solid
//!   0-bit: repeater (delay 2) and a repeater (delay 2)
//! Bus: a dust beside the solid/second repeater, and a repeater (delay 2,
//! flows south) beside the first. Planes are 2 levels (parts and supports)
//! and stack with no gap: plane p's parts are at y = -2 (P - p).
//!
//! South of the heads, per plane: two tap repeaters per chain (rows ZH+1,
//! ZH+2) and the launch line along x (row ZH+3: dust over the chains, a
//! repeater over the bus, 1 rt per group). Per group, in the bus column, a
//! glass ladder (dust on glass, rows ZH+1/ZH+2) collects the bus exits of
//! all planes and climbs to the roof; dust on glass does not feed the dust
//! below it, so a plane never drives another plane's bus.
//!
//! Roof (y = 0, the pin level): per group a data repeater locked by a lock
//! repeater; the lock line (y = 1, row ZH+1, normally high, the same 1 rt
//! per group as the launch line) goes low for 3 rt (`LOCK_LOW`), so that
//! the data repeater is unlocked as the word's slot starts and locked
//! again before the next symbol can reach it. Nothing the latch depends on
//! changes in the same tick as its lock; the window is measured in
//! `wave_core_window` (a 2 rt pulse one position later also reads every
//! word, by the tick priority of a repeater that turns off).

use super::mem::Builder;
use super::Pos3;

/// first chain column (west strip: launch ladder, plane gates, descents)
pub(crate) const X0: i32 = 6;

/// Geometry of one shape.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Geo {
    /// groups = bits per word
    pub g: i32,
    /// rows per chain (cells); a plane holds 2 n words
    pub n: i32,
    /// planes
    pub p: i32,
    /// z of the heads (cell 0's first repeater)
    pub zh: i32,
}

impl Geo {
    /// parts level of plane `p`
    pub fn f(&self, p: i32) -> i32 {
        -2 * (self.p - p)
    }
    pub fn xa(&self, g: i32) -> i32 {
        X0 + 3 * g
    }
    /// launch row
    pub fn zl(&self) -> i32 {
        self.zh + 3
    }
    /// first array row (tails)
    pub fn zt(&self) -> i32 {
        self.zh - 2 * self.n + 1
    }
    pub fn words(&self) -> i32 {
        2 * self.n * self.p
    }
    /// (plane, chain 0 = A / 1 = B, row) of word `a`
    pub fn locate(&self, a: i32) -> (i32, i32, i32) {
        let w = a % (2 * self.n);
        (a / (2 * self.n), w & 1, w >> 1)
    }
    /// roof data input of group `g` (top of its ladder)
    pub fn din(&self, g: i32) -> Pos3 {
        Pos3::new(self.xa(g) + 1, 0, self.zh + 3)
    }
    /// output wire of group `g` (roof, south face)
    pub fn dout(&self, g: i32) -> Pos3 {
        Pos3::new(self.xa(g) + 1, 0, self.zh + 5)
    }
    /// first dust of the lock line
    pub fn lock0(&self) -> Pos3 {
        Pos3::new(X0 - 1, 1, self.zh + 1)
    }
    /// dust the launch ladder's base repeater reads (plane 0 level)
    pub fn launch_in(&self) -> Pos3 {
        Pos3::new(X0 - 5, self.f(0), self.zl())
    }
    /// dust the "not selected" repeater of plane `p`'s gate reads
    pub fn nsel_in(&self, p: i32) -> Pos3 {
        Pos3::new(X0 - 2, self.f(p), self.zl() - 2)
    }
}

pub(crate) const GLASS: &str = "minecraft:glass";

/// Slot timing, in rt after the launch ladder's base dust rises: word `w`
/// of the selected plane is on group g's roof input during
/// `[SLOT0 + g + 3 w, +4)` (its slot is the first 3 rt), and the lock
/// line's first dust must be low during `[SLOT0 + LOCK_LEAD + 3 w, +LOCK_LOW)`
/// (the line adds the same g).
pub(crate) const SLOT0: i32 = 10;
pub(crate) const LOCK_LEAD: i32 = -1;
/// rt the lock line stays low
pub(crate) const LOCK_LOW: i32 = 3;
/// length of the launch pulse (the token)
pub(crate) const TOKEN: i32 = 4;

/// The array, the south periphery of every plane, the plane gates and the
/// roof latches. `data[a]` bit g = word a, bit g.
pub(crate) fn core(b: &mut Builder, geo: &Geo, data: &[u64]) {
    planes(b, geo, data);
    roof_latches(b, geo);
}

/// `core` without the roof: the array, the south periphery of every plane,
/// the plane gates and the ladders (the top of group g's data ladder is the
/// dust below `Geo::din(g)`).
pub(crate) fn planes(b: &mut Builder, geo: &Geo, data: &[u64]) {
    assert_eq!(data.len() as i32, geo.words());
    assert!(geo.p >= 1 && geo.p <= 7, "wave ROM: 1..7 planes (ladder strength)");
    let (zh, zl) = (geo.zh, geo.zl());
    for p in 0..geo.p {
        let f = geo.f(p);
        let base = p * 2 * geo.n;
        for g in 0..geo.g {
            let xa = geo.xa(g);
            let (xb, xc) = (xa + 1, xa + 2);
            for i in 0..geo.n {
                let z = zh - 2 * i;
                for (ch, x) in [(0, xa), (1, xc)] {
                    let one = data[(base + 2 * i + ch) as usize] >> g & 1 == 1;
                    if one {
                        b.rep(x, f, z, "south", 4);
                        b.solid(x, f, z - 1);
                    } else {
                        b.rep(x, f, z, "south", 2);
                        b.rep(x, f, z - 1, "south", 2);
                    }
                }
                b.rep(xb, f, z, "north", 2);
                b.wn(xb, f, z - 1, &format!("b{}_{}_{}", p, g, i));
            }
            // taps: B is 1 rt later on the launch line and 2 rt slower here (3 in all)
            for (x, d) in [(xa, 1), (xc, 2)] {
                b.rep(x, f, zh + 1, "south", d);
                b.rep(x, f, zh + 2, "south", d);
            }
            // launch line
            b.wn(xa, f, zl, &format!("ln{}_{}", p, g));
            b.rep(xb, f, zl, "west", 1);
            b.wn(xc, f, zl, &format!("ln{}_{}", p, g + 1));
            // ladder
            let net = format!("dl{}", g);
            b.put(Pos3::new(xb, f - 1, zh + 1), GLASS);
            b.wn(xb, f, zh + 1, &net);
            b.put(Pos3::new(xb, f, zh + 2), GLASS);
            b.wn(xb, f + 1, zh + 2, &net);
        }
        // plane gate: launch ladder dust -> subtract comparator (side: the
        // plane's "not selected" level) -> repeater -> launch line
        let lad = "launch";
        if p > 0 {
            b.put(Pos3::new(X0 - 3, f - 1, zl), GLASS);
        }
        b.wn(X0 - 3, f, zl, lad);
        if p + 1 < geo.p {
            b.put(Pos3::new(X0 - 3, f, zl + 1), GLASS);
            b.wn(X0 - 3, f + 1, zl + 1, lad);
        }
        b.cmp(X0 - 2, f, zl, "west");
        b.rep(X0 - 2, f, zl - 1, "north", 1);
        b.wn(X0 - 2, f, zl - 2, &format!("nsel{}", p));
        b.rep(X0 - 1, f, zl, "west", 1);
    }
    b.rep(X0 - 4, geo.f(0), zl, "west", 1);
    b.wn(X0 - 5, geo.f(0), zl, "launch_in");
}

/// The roof of `core`: the lock line (y 1) and one latch per group.
pub(crate) fn roof_latches(b: &mut Builder, geo: &Geo) {
    let zh = geo.zh;
    b.wn(X0 - 1, 1, zh + 1, "lock0");
    let lock_tap = |b: &mut Builder, x: i32, net: &str| {
        b.wn(x, 1, zh + 2, net);
        b.wn(x, 1, zh + 3, net);
        b.wn(x, 0, zh + 4, net);
    };
    lock_tap(b, X0 - 1, "lock0");
    for g in 0..geo.g {
        let xa = geo.xa(g);
        let (xb, xc) = (xa + 1, xa + 2);
        b.wn(xa, 1, zh + 1, &format!("lock{}", g));
        b.solid(xb, 0, zh + 1);
        b.rep(xb, 1, zh + 1, "west", 1);
        b.wn(xc, 1, zh + 1, &format!("lock{}", g + 1));
        if g + 1 < geo.g {
            lock_tap(b, xc, &format!("lock{}", g + 1));
        }
        // latch
        b.wn(xb, 0, zh + 3, &format!("dl{}", g));
        b.solid(xb, 1, zh + 3);
        b.rep(xb, 0, zh + 4, "north", 1);
        b.rep(xa, 0, zh + 4, "west", 1);
        b.wn(xb, 0, zh + 5, &format!("o:D[{}]", g));
    }
}

// ------------------------------------------------------------------ macro
//
// Roof logic (y 0..2, over the array), all of it north of the heads:
//   * address pins and `dff_fall` flops as the classic ROM (slot pitch 8
//     from W0; the clock spine at y 2 runs east from the C pin);
//   * pulse generator (column XB): C -> repeater -> torch (NOT C) -> edge
//     detector (subtract comparator, its side fed through a delay-4
//     repeater): a 4 rt pulse 3 rt after C falls, then delay-3 repeaters
//     until every address-decoded level is in place ahead of the pulse
//     that it gates (`LEVEL_LEAD`, checked by construction). X1 = that
//     pulse;
//   * launch: X1 -> trim repeaters -> staircase down the west strip (x 1)
//     to plane 0's level -> the launch ladder (`core`);
//   * strobe: X1 -> the delay band (column XB, flowing south). Stage k:
//     the pulse goes through a 3-dust row into two subtract comparators.
//     The direct one is blocked by address bit k (repeater into its side),
//     the delayed one by NOT bit k (a torch over the dust at its side); the
//     delayed path is 3 * 2^k rt longer. Both end in a repeater into the
//     next stage's row. After the last stage an edge detector makes a 3 rt
//     pulse and a torch inverts it onto the lock line;
//   * plane decode (2 or 4 planes): one row per plane at y 2, the wired OR
//     of the plane-bit literals that mismatch it, down the west strip (x 4)
//     to the plane's gate.
// The band's word delay is 3 rt per word, so the lock opens for slot w.

/// Bumped whenever the geometry changes (timing cache key).
pub const GEOMETRY_VERSION: u32 = 2;
pub(crate) const ZF: i32 = 5;
/// band column (direct path; the delayed path is at XB + 2)
pub(crate) const XB: i32 = 10;
pub(crate) const XC: i32 = 11;
pub(crate) const W0: i32 = 16;
/// fewest delay-3 repeaters between the edge detector and X1
pub(crate) const TW_MIN: i32 = 6;
/// repeater spacing of the launch line down the west strip: sparser than
/// the band's direct path (one per 8 rows), so the strobe is never early
const LAUNCH_EVERY: i32 = 13;
/// repeater spacing of the plane-select lines
const NSEL_EVERY: i32 = 11;
/// rt an address-decoded level is in place before the pulse it gates
pub(crate) const LEVEL_LEAD: i32 = 2;

pub(crate) fn slot_x(s: i32) -> i32 {
    W0 + 8 * s
}

/// What the generator knows about the shape it built.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WaveInfo {
    pub geo: Geo,
    /// outputs final this long after C falls at the roof's C pin
    pub access: i32,
    /// C's fall to X1's rise, and to the lock line's fall for word 0
    pub t_x1: i32,
    pub t_open: i32,
    /// the X1 dust (flat coordinates)
    pub x1: Pos3,
}

#[derive(Debug, Clone)]
pub struct WaveSpec {
    pub abits: i32,
    pub bits: i32,
    /// planes: 1, 2 or 4
    pub planes: i32,
    /// 0 = flat (pins on the roof), D > 0 = roof D blocks below the pin layer
    pub tier: i32,
}

/// Can this ROM shape be built as a wave ROM with `planes` planes?
pub fn fits(abits: i32, bits: i32, planes: i32) -> bool {
    matches!(planes, 1 | 2 | 4) && bits >= 1 && bits <= 64 && abits - planes.trailing_zeros() as i32 >= 2 && abits <= 12
}

/// One stage of the delay band: rows, the direct path (true = repeater,
/// delay 1) and the delays of the delayed path's repeaters.
pub(crate) fn stage_plan(k: i32) -> (Vec<bool>, Vec<u32>) {
    let diff = 3 * (1 << k);
    let mut nc = 4;
    loop {
        let direct: Vec<bool> = (0..nc).map(|j| j % 8 == 0 || j == nc - 1).collect();
        let dd = direct.iter().filter(|&&r| r).count() as i32;
        let total = dd + diff;
        if total <= 4 * nc {
            let mut extra = total - nc;
            let chain: Vec<u32> = (0..nc)
                .map(|_| {
                    let e = extra.min(3);
                    extra -= e;
                    1 + e as u32
                })
                .collect();
            return (direct, chain);
        }
        nc += 1;
    }
}

/// A dust line along z at (x, y) from z_a to z_b (flowing south) with a
/// delay-1 repeater every `every`-th cell (at most 13), never in the last
/// two, so behind a repeater the last dust keeps a strength of 15 - every
/// or more; returns the number of repeaters.
fn line_south(b: &mut Builder, x: i32, y: i32, z_a: i32, z_b: i32, every: i32) -> i32 {
    let mut n = 0;
    let mut run = 0;
    for z in z_a..=z_b {
        run += 1;
        if run >= every && z + 2 <= z_b {
            b.rep(x, y, z, "north", 1);
            run = 0;
            n += 1;
        } else {
            b.wire(x, y, z);
        }
    }
    n
}

/// Row at y 2 flowing west from `x_from` down to `x_to`, with a repeater
/// over every slot's true literal column.
pub(crate) fn row_west(b: &mut Builder, x_from: i32, x_to: i32, z: i32, net: &str) {
    for x in x_to..=x_from {
        if x >= W0 && (x - W0) % 8 == 0 && x < x_from {
            b.rep(x, 2, z, "east", 1);
        } else {
            b.wn(x, 2, z, net);
        }
    }
}

/// The flat macro for one length of the X1 delay chain.
struct Layout {
    b: Builder,
    ports: Vec<super::CellPort>,
    flop_c: Vec<(String, Pos3)>,
    flop_q: Vec<Pos3>,
    flop_d: Vec<Pos3>,
    geo: Geo,
    /// C's fall (roof C pin) to X1's rise and to the lock line's fall, word 0
    t_x1: i32,
    t_open: i32,
    x1: Pos3,
    /// least lead of an address-decoded level over the pulse it gates
    lead: i32,
    /// rt the strobe path is still too short for the launch path (0 = fits)
    short: i32,
}

/// `tw`: delay-3 repeaters before X1. `pad`: extra rt between the band and
/// the strobe's edge detector (small shapes: the launch path has a fixed
/// length the strobe path must not undercut).
fn layout(spec: &WaveSpec, data: &[u64], tw: i32, pad: i32) -> Layout {
    use super::mem;
    let (ab, bits, planes) = (spec.abits, spec.bits, spec.planes);
    let pb = planes.trailing_zeros() as i32;
    let nw = ab - pb; // word bits per plane
    let n = 1 << (nw - 1);
    let mut b = Builder::default();
    let mut ports: Vec<super::CellPort> = Vec::new();
    let mut flop_c = Vec::new();
    let mut flop_q = Vec::new();
    let mut flop_d = Vec::new();
    let ff = super::seq::dff_fall();
    let c2q = ff.delay_ticks as i32;
    let zq = ZF + 6;
    let xr = 9 + tw; // row of X1
    let t_x1 = 3 + 3 * tw; // C's fall to X1's rise: repeater, torch, comparator, the chain
    let zd = xr + 3; // first decoder row
    let dec_row = |p: i32| zd + 5 * p;

    // ---- the delay band: plan, then place
    let zs0 = if planes > 1 { dec_row(planes - 1) + 3 } else { xr + 1 };
    let plans: Vec<(Vec<bool>, Vec<u32>)> = (0..nw).map(stage_plan).collect();
    let mut stage_z = Vec::new();
    let mut zs = zs0;
    for (direct, _) in &plans {
        stage_z.push(zs);
        zs += 2 + direct.len() as i32;
    }
    let zm = zs; // the band's last row (raw strobe)
    // pad repeaters (delay 4, the last one the rest) and the detector's row
    let np = (pad + 3) / 4;
    let ze = if np > 0 { zm + np + 1 } else { zm };
    let zh = (2 * n - 1).max(ze + 8);
    let geo = Geo { g: bits, n, p: planes, zh };
    let zl = geo.zl();
    core(&mut b, &geo, data);

    // ---- address pins, flops, clock spine (driven from the west)
    let x_last_drop = slot_x(ab - 1) + 5;
    for s in 0..ab {
        let x = slot_x(s);
        let name = format!("A[{}]", s);
        for z in 0..ZF {
            b.wn(x + 1, 0, z, &format!("d:{}", name));
        }
        ports.push(mem::in_port_at(&name, x + 1, 0));
        b.add_blocks(Pos3::new(x, 0, ZF), &ff.blocks);
        b.wn(x + 5, 1, 3, "clk");
        b.wn(x + 5, 0, 4, "clk");
        flop_c.push((name, Pos3::new(x + 5, 0, ZF)));
        flop_q.push(Pos3::new(x + 1, 0, zq));
        flop_d.push(Pos3::new(x + 1, 0, ZF));
    }
    for x in XC..=x_last_drop {
        if x == XC + 1 || (x >= W0 && (x - W0) % 8 == 3) {
            b.rep(x, 2, 2, "west", 1);
        } else {
            b.wn(x, 2, 2, "clk");
        }
    }
    b.wn(XC, 0, 0, "clk");
    b.wn(XC, 1, 1, "clk");
    ports.push(mem::in_port_at("C", XC, 0));
    // flop s: one spine repeater beside the pin and one per slot up to its own
    let t_q = |s: i32| 1 + (s + 1) + c2q;

    // ---- pulse generator and X1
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
    for i in 0..tw {
        b.rep(XB, 0, 9 + i, "north", 3);
    }
    b.wn(XB, 0, xr, "x1");

    // ---- literals: which rows tap which column, and when the level is there
    let lit = |s: i32, inv: bool| slot_x(s) + if inv { 4 } else { 0 };
    let mut taps: std::collections::BTreeMap<i32, Vec<i32>> = Default::default(); // column x -> tapped rows
    for k in 0..nw {
        taps.entry(lit(k, false)).or_default().push(stage_z[k as usize] + 2);
    }
    for p in 0..planes {
        for j in 0..pb {
            taps.entry(lit(nw + j, p >> j & 1 == 1)).or_default().push(dec_row(p));
        }
    }
    // (column, row) -> rt after C's fall at which the literal is at the tap
    let mut lit_at: std::collections::HashMap<(i32, i32), i32> = Default::default();
    for s in 0..ab {
        let x = slot_x(s);
        let q = format!("A{}", s);
        for dx in 0..4 {
            b.wn(x + dx, 0, zq + 1, &q);
        }
        for inv in [false, true] {
            let xl = lit(s, inv);
            let Some(rows) = taps.get(&xl) else { continue };
            let net = if inv { format!("nA{}", s) } else { q.clone() };
            if inv {
                b.solid(x + 4, 0, zq + 1);
                b.wall_torch(x + 4, 0, zq + 2, "south");
            }
            let z_start = if inv { zq + 3 } else { zq + 2 };
            let z_stop = rows.iter().max().unwrap() + 2;
            let mut run = 0;
            let mut t = t_q(s) + inv as i32;
            for z in z_start..=z_stop {
                run += 1;
                if run >= 9 && !rows.contains(&(z - 2)) && z < z_stop {
                    b.rep(xl, 0, z, "north", 1);
                    run = 0;
                    t += 1;
                } else {
                    b.wn(xl, 0, z, &net);
                }
                if rows.contains(&(z - 2)) {
                    lit_at.insert((xl, z - 2), t);
                }
            }
            for &zb in rows {
                mem::row_tap(&mut b, xl, 2, zb, true, &net);
            }
        }
    }
    // repeaters of a y 2 row west of a tap that enters it at x_e
    let reps_west = |x_e: i32| (0..ab).filter(|&s| slot_x(s) < x_e).count() as i32;

    // ---- plane decode rows and the west strip lines to the gates
    let mut nsel_at: Vec<i32> = Vec::new(); // "not selected" at the gate's side
    for p in 0..planes {
        if planes == 1 {
            break;
        }
        let zb = dec_row(p);
        let net = format!("nsel{}", p);
        let cols: Vec<i32> = (0..pb).map(|j| lit(nw + j, p >> j & 1 == 1)).collect();
        let x_from = cols.iter().max().unwrap() + 2;
        row_west(&mut b, x_from, X0, zb, &net);
        b.wn(X0 - 1, 1, zb, &net);
        b.wn(X0 - 2, 0, zb, &net);
        b.rep(X0 - 2, 0, zb + 1, "north", 1);
        b.wn(X0 - 2, 0, zb + 2, &net);
        let f = geo.f(p);
        for k in 1..=(-f) {
            b.wn(X0 - 2, -k, zb + 2 + k, &net);
        }
        let zf = zb + 2 - f;
        b.rep(X0 - 2, f, zf + 1, "north", 1);
        let reps = line_south(&mut b, X0 - 2, f, zf + 2, zl - 3, NSEL_EVERY);
        // tap diode, the row, two repeaters, the line, the gate's side repeater
        let t_row = cols.iter().map(|&xl| lit_at[&(xl, zb)] + 1 + reps_west(xl + 2)).max().unwrap();
        nsel_at.push(t_row + 2 + reps + 1);
    }

    // ---- the delay band
    let mut lead = i32::MAX;
    let mut pre = 0;
    if zs0 > xr + 1 {
        pre = line_south(&mut b, XB, 0, xr + 1, zs0 - 1, 8);
    }
    let mut t_m = pre; // rt from X1's rise to the raw strobe's, word 0
    for k in 0..nw {
        let zs = stage_z[k as usize];
        let (direct, chain) = &plans[k as usize];
        for dx in 0..3 {
            b.wire(XB + dx, 0, zs);
        }
        b.cmp(XB, 0, zs + 1, "north");
        b.cmp(XB + 2, 0, zs + 1, "north");
        // direct gate: blocked by the address bit
        let s = format!("s{}", k);
        b.rep(XB - 1, 0, zs + 1, "west", 1);
        b.wn(XB - 2, 0, zs + 1, &s);
        b.solid(XB - 3, 0, zs + 1);
        b.wn(XB - 3, 1, zs + 1, &s);
        // delayed gate: blocked by a torch on the row's support (NOT bit)
        b.wn(XB + 3, 0, zs + 1, &format!("nq{}", k));
        b.wall_torch(XB + 3, 1, zs + 1, "north");
        b.solid(XB + 3, 1, zs + 2);
        row_west(&mut b, slot_x(k) + 2, XB - 3, zs + 2, &s);
        // the bit at both gates (tap diode, the row, the side repeater or
        // the torch) against the pulse at this stage's row at the earliest
        let t_lit = lit_at[&(slot_x(k), zs + 2)] + 1 + reps_west(slot_x(k) + 2) + 1;
        lead = lead.min(t_x1 + t_m - t_lit);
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
    // raw strobe -> pad -> `LOCK_LOW` rt pulse -> inverted onto the lock feed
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
    for x in (X0 - 2)..=XB {
        b.wn(x, 0, ze + 5, "lkf");
    }
    b.rep(X0 - 2, 0, ze + 6, "north", 1);
    let n_f = 1 + line_south(&mut b, X0 - 2, 0, ze + 7, zh + 1, 8);
    // the lock line's first dust falls t_lock after X1's rise (word 0):
    // the pad, comparator, torch, the feed's repeaters
    let t_lock = t_m + pad + 2 + n_f;

    // ---- launch: trim so the ladder base rises SLOT0 + LOCK_LEAD before the lock line falls
    for x in 1..XB {
        b.wn(x, 0, xr, "x1");
    }
    let f0 = geo.f(0);
    let mut nt = 1;
    let mut tries = 0;
    let mut short = 0;
    let (trim, flat_from) = loop {
        tries += 1;
        assert!(tries < 64, "wave ROM: launch trim does not settle");
        // rows: trim repeaters xr+1..xr+nt, a dust, the staircase, a repeater
        let z_land = xr + nt + 1 - f0;
        let flat_from = z_land + 2;
        assert!(flat_from + 2 <= zl, "wave ROM: launch line does not fit");
        // repeaters `line_south` will place on the flat run
        let mut probe = Builder::default();
        let reps = line_south(&mut probe, 0, 0, flat_from, zl, LAUNCH_EVERY);
        // the repeater at the foot of the staircase and the ladder's feed
        let trim = t_lock - (SLOT0 + LOCK_LEAD) - 1 - 1 - reps;
        if trim < nt {
            // nt repeaters delay at least nt: the caller pads the strobe path
            short = nt - trim;
            break (nt, flat_from);
        }
        // nt repeaters of delay 1..3 make any trim in nt..=3 nt
        let need = (trim + 2) / 3;
        if need <= nt {
            break (trim, flat_from);
        }
        nt = need;
    };
    let mut left = trim;
    for i in 0..nt {
        let d = (left - 3 * (nt - 1 - i)).clamp(1, 3);
        left -= d;
        b.rep(1, 0, xr + 1 + i, "north", d as u32);
    }
    assert_eq!(left, 0);
    b.wn(1, 0, xr + nt + 1, "launch_in");
    for k in 1..=(-f0) {
        b.wn(1, -k, xr + nt + 1 + k, "launch_in");
    }
    b.rep(1, f0, flat_from - 1, "north", 1);
    line_south(&mut b, 1, f0, flat_from, zl, LAUNCH_EVERY);
    // the token is at every plane's gate SLOT0 + LOCK_LEAD before the lock line falls
    let t_gate = t_x1 + t_lock - (SLOT0 + LOCK_LEAD);
    for a in &nsel_at {
        lead = lead.min(t_gate - a);
    }

    // ---- outputs
    for g in 0..bits {
        ports.push(mem::out_port_at(&format!("D[{}]", g), geo.xa(g) + 1, zh + 5));
    }
    Layout { b, ports, flop_c, flop_q, flop_d, geo, t_x1, t_open: t_x1 + t_lock, x1: Pos3::new(XB, 0, xr), lead, short }
}

/// Build the wave ROM. `data[w]` bit b = word w, bit b. Address bit 0 picks
/// the chain, the next bits the row, the top bits the plane.
pub(crate) fn rom(spec: &WaveSpec, data: &[u64]) -> (super::CellDef, super::rom::RomMeta, WaveInfo) {
    use super::mem;
    let (ab, bits, planes) = (spec.abits, spec.bits, spec.planes);
    assert!(fits(ab, bits, planes), "wave ROM shape {}x{} with {} planes", 1 << ab, bits, planes);
    assert_eq!(data.len(), 1usize << ab);
    // pad the strobe path until the launch path fits under it, and lengthen
    // the X1 chain until every decoded level leads its pulse
    let (mut tw, mut pad) = (TW_MIN, 0);
    let lay = loop {
        let lay = layout(spec, data, tw, pad);
        if lay.short > 0 {
            pad += lay.short;
        } else if lay.lead < LEVEL_LEAD {
            tw += (LEVEL_LEAD - lay.lead + 2) / 3;
        } else {
            break lay;
        }
        assert!(tw < 256 && pad < 256, "wave ROM: the launch and strobe paths do not settle");
    };
    let Layout { mut b, mut ports, mut flop_c, mut flop_q, mut flop_d, geo, t_x1, t_open, x1, .. } = lay;
    let width = (X0 + 3 * bits).max(slot_x(ab - 1) + 7);
    let mut depth = geo.zh + 6;
    let mut height = 2 * planes + 4;
    if spec.tier > 0 {
        let mut no_planes: Vec<mem::PlaneIo> = Vec::new();
        let (nb, d_new) = mem::tierize(&b, &mut ports, &mut no_planes, &mut flop_c, spec.tier, depth);
        let sh = Pos3::new(0, -spec.tier, spec.tier + 4);
        for q in flop_q.iter_mut().chain(flop_d.iter_mut()) {
            *q = *q + sh;
        }
        b = nb;
        depth = d_new;
        height += spec.tier;
    }
    let blocks = b.finish();
    let def = super::CellDef { name: String::new(), width, height, depth, delay_ticks: 0, ports, blocks };
    let meta = super::rom::RomMeta { words: 1usize << ab, bits: bits as usize, data: data.to_vec(), flop_c, flop_q, flop_d };
    // the lock line falls t_open + 3 w after C falls at the pin, 1 rt
    // later per group, and a latch has its new value 3 rt after that (a
    // 0 after a 1: unlocked, the input falls 1 rt later, then its delay)
    let access = t_open + 3 * (2 * geo.n - 1) + (bits - 1) + 3;
    (def, meta, WaveInfo { geo, access, t_x1, t_open, x1 })
}

/// Timing and its proof. Setup, hold and the high time come from the
/// macro's blocks as for the classic ROM (`rom::sta`: the address section
/// is the same). The access is fixed by construction (`WaveInfo::access`);
/// the proof reads every word once in MCHPRS (redpiler) with the real
/// contents, in a scrambled order, with the address applied exactly `setup`
/// before the rise and replaced by its complement `hold` after it. Every
/// read must end on the stored word no later than the access, and the
/// outputs must not move while C is high. Returns the worst measured access.
pub(crate) fn prove(spec: &WaveSpec, data: &[u64], backend: crate::sim::clocked::Backend) -> anyhow::Result<(super::mem::RfTiming, i32)> {
    use super::mem;
    use crate::sim::clocked::Engine;
    let (def, meta, info) = rom(spec, data);
    let pin = |name: &str| -> Pos3 { def.ports.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("wave ROM pin {}", name)).position };
    let g = super::macro_sta::Graph::build(&def.blocks);
    let (ff_setup, ff_hold) = (2, -1);
    let c = pin("C");
    let (mut setup, mut hold) = (i32::MIN, i32::MIN);
    let (mut clk_lo, mut clk_hi) = (i32::MAX, i32::MIN);
    for s in 0..spec.abits as usize {
        let (cl, ch) = g
            .delays(c, &[meta.flop_c[s].1])?
            .ok_or_else(|| anyhow::anyhow!("wave ROM STA: C does not reach flop {}", s))?;
        let (dl, dh) = g
            .delays(pin(&format!("A[{}]", s)), &[meta.flop_d[s]])?
            .ok_or_else(|| anyhow::anyhow!("wave ROM STA: A[{}] does not reach its flop", s))?;
        clk_lo = clk_lo.min(cl);
        clk_hi = clk_hi.max(ch);
        setup = setup.max(ff_setup + dh - cl);
        hold = hold.max(ff_hold + ch - dl);
    }
    // a tier's risers: two repeaters on C, one on every output (`tierize`)
    let risers = if spec.tier > 0 { 3 } else { 0 };
    let t = mem::RfTiming {
        access: info.access + risers + mem::GUARD,
        setup: setup + mem::GUARD,
        hold: hold + mem::GUARD,
        min_high: (clk_hi - clk_lo) + 12 + mem::GUARD,
    };

    let dir = |d: super::PortDirection| -> Vec<(String, Pos3)> {
        def.ports.iter().filter(|p| p.direction == d).map(|p| (p.name.clone(), p.position)).collect()
    };
    let origin = mchprs_blocks::BlockPos::new(8, spec.tier + 2 * spec.planes + 8, 8);
    let mc = crate::sim::mc::McSim::from_blocks(&def.blocks, origin, &dir(super::PortDirection::Input), &dir(super::PortDirection::Output))?;
    let out_pos: Vec<mchprs_blocks::BlockPos> = (0..spec.bits)
        .map(|b| {
            let p = pin(&format!("D[{}]", b));
            mchprs_blocks::BlockPos::new(origin.x + p.x, origin.y + p.y, origin.z + p.z)
        })
        .collect();
    let mut eng = Engine::new(mc, backend)?;
    let words = 1u64 << spec.abits;
    let amask = words - 1;
    let set_addr = |eng: &mut Engine, a: u64| -> anyhow::Result<()> {
        for i in 0..spec.abits {
            eng.set_input(&format!("A[{}]", i), a >> i & 1 == 1)?;
        }
        Ok(())
    };
    let read = |eng: &mut Engine| -> u64 { out_pos.iter().enumerate().fold(0u64, |v, (i, p)| v | (eng.level_at(*p) as u64) << i) };
    let high = t.min_high as u64;
    let period = (t.setup.max(0) + t.hold.max(0) + t.min_high + t.access + 40) as u64;
    let mut rise = period;
    let mut worst = 0i32;
    let mut a = 0u64;
    // every word once (a full-period LCG), then word 0 again
    for k in 0..=words {
        a = if k == words { 0 } else { (a * 5 + 1) & amask };
        eng.advance_to(rise - t.setup.max(1) as u64)?;
        set_addr(&mut eng, a)?;
        eng.advance_to(rise)?;
        let before = read(&mut eng);
        eng.set_input("C", true)?;
        let hold_at = t.hold.max(0) as u64;
        if hold_at == 0 {
            set_addr(&mut eng, !a & amask)?;
        }
        for dt in 1..=high {
            eng.advance_to(rise + dt)?;
            if dt == hold_at {
                set_addr(&mut eng, !a & amask)?;
            }
            anyhow::ensure!(read(&mut eng) == before, "wave ROM proof: outputs moved while C high (address {})", a);
        }
        eng.set_input("C", false)?;
        let fall = rise + high;
        // not always the same period: successive reads start at every phase of 3 rt
        let next_rise = fall + (period - high) + k % 3;
        let mut v = read(&mut eng);
        let mut last = 0i32;
        for tt in (fall + 1)..(next_rise - t.setup.max(1) as u64) {
            eng.advance_to(tt)?;
            let nv = read(&mut eng);
            if nv != v {
                last = (tt - fall) as i32;
                v = nv;
            }
        }
        anyhow::ensure!(
            v == data[a as usize],
            "wave ROM proof {}x{} ({} planes): step {} address {} read {:x}, want {:x}",
            words, spec.bits, spec.planes, k, a, v, data[a as usize]
        );
        anyhow::ensure!(
            last <= t.access,
            "wave ROM proof {}x{}: address {} settled {} rt after the fall, access {}",
            words, spec.bits, a, last, t.access
        );
        worst = worst.max(last);
        rise = next_rise;
    }
    Ok((t, worst))
}

/// `prove`, cached on disk by shape and contents (`macros.cache`).
pub(crate) fn timing(spec: &WaveSpec, data: &[u64]) -> anyhow::Result<super::mem::RfTiming> {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for w in data {
        for byte in w.to_le_bytes() {
            h = (h ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    let key = format!("wave-v{}-{}x{}-p{}-t{}-{:016x}", GEOMETRY_VERSION, 1 << spec.abits, spec.bits, spec.planes, spec.tier, h);
    let dir = crate::config::get()
        .macros
        .cache
        .as_ref()
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("agni_macro_cache"));
    let file = dir.join(format!("{}.txt", key));
    if let Ok(s) = std::fs::read_to_string(&file) {
        let v: Vec<i32> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
        if v.len() == 4 {
            log::info!("macro timing {}: cached ({})", key, file.display());
            return Ok(super::mem::RfTiming { access: v[0], setup: v[1], hold: v[2], min_high: v[3] });
        }
    }
    let t0 = std::time::Instant::now();
    let (t, worst) = prove(spec, data, crate::sim::clocked::Backend::Redpiler)?;
    log::info!(
        "macro timing {}: access {} setup {} hold {} min high {}; every word read in redpiler, worst access {} rt ({:.1}s)",
        key, t.access, t.setup, t.hold, t.min_high, worst, t0.elapsed().as_secs_f64()
    );
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&file, format!("{} {} {} {}\n", t.access, t.setup, t.hold, t.min_high));
    Ok(t)
}
