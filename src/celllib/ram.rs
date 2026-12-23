//! Parameterised RAM hard macro (`$__AGNI_RAM_{words}x{bits}_`): `2^abits`
//! words of `bits` bits, one synchronous write port (WE, WA, WD) and one
//! synchronous read port (RA -> RD), write-first. Study, measurements and
//! the choices made here: docs/ram_macro.md.
//!
//! The bit cell, the row decoders and the write window are the register
//! file's (`mem.rs`: repeater-lock latch S, lock L on the word's LK row,
//! read gate C/P on the word's RSN row, 8 x 6 blocks per bit). What is new:
//!
//! - **One plane per bank, banks stacked in y.** The words are split over
//!   `P = 2^planes` identical 1W1R planes (`mem::plane`) of `words / P` rows,
//!   4 levels apart, plane 0 on top (component layer 2, with the input flops)
//!   and plane p at component layer 2 - 4p. A row taps the mismatch literals
//!   of the WHOLE address, so the plane (bank) select costs no logic: only
//!   the addressed word of the addressed plane opens its lock or its read
//!   gate. Depth costs height, not footprint or bit-line length.
//! - **Trunks.** Every literal column (address, write enable + window) and
//!   every write bit line runs along z at level -4p of each plane. Plane 0's
//!   is the register file's; a trunk one block east of it steps down 4
//!   levels per plane (a 4-step staircase, a repeater, the branch west into
//!   that plane's column), so a line's dust never runs more than 12 blocks.
//! - **Read combiner.** Only the addressed plane's read bit line can be
//!   high. South of the array each plane's line ends in a diode into a trunk
//!   that climbs from the lowest plane to the output pin: a wired OR.
//!
//! Slots along x (pitch 8, one `dff_fall` each): WE, WA[0..], WD[0..]
//! (over their array columns), RA[0..]. Pins: inputs and C on the north
//! face, RD[b] on the south face at x = the bit's slot + 2.
//!
//! Timing (relative to the C pin, `sta`): every input is captured on C's
//! rise and launched after the fall. The write window opens after the fall,
//! behind the address (the window signal `cd` leaves the far west end of
//! the clock spine and passes a delay chain, then travels the same columns
//! as the address literals), and closes after the next rise. The clock must
//! stay high until every lock has closed again before new data can reach its
//! cell: that is `min_high`, the one number that grows with the word width.

use super::mem::{self, Builder, PlaneIo, PlaneSpec, PX, PZ};
use super::{CellDef, CellPort, Pos3};

const ZF: i32 = 5; // flop row
const W0: i32 = 4; // west margin (window chain at x = 2)
/// Body depth below the pin layer: plane 0's top (y 2, the clock spine)
/// lands at -6, one air block under the lowest routed support.
pub const RAM_TIER_D: i32 = 8;
/// Bumped whenever the geometry changes (timing cache key).
pub const GEOMETRY_VERSION: u32 = 1;
/// Longest dust run between two repeaters on a line built here.
const MAX_RUN: i32 = 12;
/// delay-4 repeaters in the write-window delay chain (as the register file)
pub const DELAY_REPS: i32 = 3;

#[derive(Debug, Clone)]
pub struct RamSpec {
    pub abits: i32,
    pub bits: i32,
    /// log2 of the number of stacked planes (banks); each holds
    /// `2^(abits - planes)` words
    pub planes: i32,
    /// 0 = flat, D > 0 = plane 0 sits D blocks below the pin layer
    /// (`mem::tierize`)
    pub tier: i32,
}

#[derive(Debug, Clone)]
pub struct RamMeta {
    pub words: usize,
    pub bits: usize,
    pub planes: usize,
    /// storage repeater S of (word, bit), cell-relative
    pub store: Vec<Vec<Pos3>>,
    /// input flops by pin name: (name, C pin, D pin, Q pin), cell-relative
    pub flops: Vec<(String, Pos3, Pos3, Pos3)>,
    /// first dust of the write-window delay chain
    pub cd0: Pos3,
}

impl RamMeta {
    /// lock repeater L of (word, bit): north of S
    pub fn lock(&self, w: usize, b: usize) -> Pos3 {
        self.store[w][b] + Pos3::new(0, 0, -1)
    }
}

/// Repeater positions on the lead-in of a column (before the array at
/// `z0`): one at z0 - 4 and one every `MAX_RUN` before it, none before
/// `first`.
fn pre_reps(first: i32, z0: i32) -> Vec<i32> {
    let mut v = Vec::new();
    let mut z = z0 - 4;
    while z >= first {
        v.push(z);
        z -= MAX_RUN;
    }
    v
}

/// A column line along z at (x, y) from z_a to z_b: inline repeaters (input
/// north) at word offset 4 of every `COL_REP_EVERY`-th word inside the
/// array (the rule of `mem::plane`'s own lines) and at every z in `extra`.
fn col(b: &mut Builder, x: i32, y: i32, z_a: i32, z_b: i32, z0: i32, words: i32, net: &str, extra: &[i32]) {
    for z in z_a..=z_b {
        let word = (z - z0).div_euclid(PZ);
        let off = (z - z0).rem_euclid(PZ);
        let in_array = z >= z0 && off == 4 && word % mem::COL_REP_EVERY == mem::COL_REP_EVERY - 1 && word < words;
        if extra.contains(&z) || in_array {
            b.rep(x, y, z, "north", 1);
        } else {
            b.wn(x, y, z, net);
        }
    }
}

/// Build the RAM macro.
pub fn ram(spec: &RamSpec) -> (CellDef, RamMeta) {
    let (ab, bits) = (spec.abits, spec.bits);
    assert!((1..=12).contains(&ab), "RAM abits {}", ab);
    assert!((1..=64).contains(&bits), "RAM bits {}", bits);
    assert!(spec.planes >= 0 && spec.planes < ab, "RAM planes 2^{} for abits {}", spec.planes, ab);
    let words = 1i32 << ab;
    let np = 1i32 << spec.planes;
    let wp = words >> spec.planes; // rows per plane
    let mut b = Builder::default();
    let mut ports: Vec<CellPort> = Vec::new();
    let mut flops: Vec<(String, Pos3, Pos3, Pos3)> = Vec::new();
    let slot_x = |s: i32| W0 + PX * s;
    // slots: 0 = WE, 1..=ab = WA, then the bits (WD), then RA
    let s_arr = 1 + ab;
    let s_ra = s_arr + bits;
    let n_slots = s_ra + ab;
    let x0 = slot_x(s_arr);
    let zq = ZF + 6; // flop Q z
    let zr = zq + 6; // literal trunk branch
    let z0 = (18 + 6 * np).max(30); // word 0's LK row
    let z_arr_end = z0 + wp * PZ - 1;
    let ff = super::seq::dff_fall();
    let slot_name = |s: i32| -> String {
        if s == 0 {
            "WE".into()
        } else if s <= ab {
            format!("WA[{}]", s - 1)
        } else if s < s_ra {
            format!("WD[{}]", s - s_arr)
        } else {
            format!("RA[{}]", s - s_ra)
        }
    };
    let is_wd = |s: i32| s >= s_arr && s < s_ra;

    // ---- input pins, flops, clock spine (as the register file)
    let xc = slot_x(s_arr + bits / 2) + 3;
    for s in 0..n_slots {
        let x = slot_x(s);
        let name = slot_name(s);
        let d = format!("d:{}", name);
        for z in 0..ZF {
            b.wn(x + 1, 0, z, &d);
        }
        ports.push(mem::in_port_at(&name, x + 1, 0));
        b.add_blocks(Pos3::new(x, 0, ZF), &ff.blocks);
        b.wn(x + 5, 1, 3, "clk");
        b.wn(x + 5, 0, 4, "clk");
        flops.push((name, Pos3::new(x + 5, 0, ZF), Pos3::new(x + 1, 0, ZF), Pos3::new(x + 1, 0, zq)));
    }
    let x_last = slot_x(n_slots - 1) + 5;
    for x in 2..=x_last {
        let off = (x - W0).rem_euclid(PX);
        if (x >= W0 && off == 3 && x != xc) || x == xc - 1 || x == xc + 1 {
            b.rep(x, 2, 2, if x < xc { "east" } else { "west" }, 1);
        } else {
            b.wn(x, 2, 2, "clk");
        }
    }
    b.wn(xc, 0, 0, "clk");
    b.wn(xc, 1, 1, "clk");
    ports.push(mem::in_port_at("C", xc, 0));

    // ---- literals: true at slot x, inverted (torch) at slot x + 4; plane
    // 0's column at y 0, the trunk at x + 1 down to the other planes
    let lit = |s: i32, inv: bool| slot_x(s) + if inv { 4 } else { 0 };
    let lit_net = |s: i32, inv: bool| format!("{}{}", if inv { "n" } else { "" }, slot_name(s));
    for s in 0..n_slots {
        let x = slot_x(s);
        let name = slot_name(s);
        let q = if is_wd(s) { format!("q:{}", name) } else { name.clone() };
        b.wn(x + 1, 0, zq + 1, &q);
        if is_wd(s) {
            continue;
        }
        if s != 0 {
            b.wn(x, 0, zq + 1, &q);
        }
        b.wn(x + 2, 0, zq + 1, &q);
        b.wn(x + 3, 0, zq + 1, &q);
        b.solid(x + 4, 0, zq + 1);
        b.wall_torch(x + 4, 0, zq + 2, "south");
        for inv in [false, true] {
            if s == 0 && !inv {
                continue; // WE: only the inverted literal (the window line nwen)
            }
            let xl = lit(s, inv);
            let net = lit_net(s, inv);
            let z_start = if inv { zq + 3 } else { zq + 2 };
            let mut reps = pre_reps(zr + 1, z0);
            reps.push(zq + 4);
            col(&mut b, xl, 0, z_start, z_arr_end, z0, wp, &net, &reps);
            if np > 1 {
                b.wn(xl + 1, 0, zr, &net);
            }
            for p in 1..np {
                let (y, za) = (-4 * p, zr + 4 + 6 * (p - 1));
                for k in 1..=4 {
                    b.wn(xl + 1, y + 4 - k, za - 4 + k, &net);
                }
                b.rep(xl + 1, y, za + 1, "north", 1);
                b.wn(xl + 1, y, za + 2, &net);
                b.wn(xl, y, za + 2, &net);
                col(&mut b, xl, y, za + 3, z_arr_end, z0, wp, &net, &pre_reps(za + 4, z0));
            }
        }
    }
    // write window: clock -> stair down at x = 2 -> delay chain south -> diode
    // into the nwen line at z = zq + 5 (after that line's first repeater,
    // before its trunk branch)
    b.wn(2, 1, 3, "clk");
    b.wn(2, 0, 4, "clk");
    let zw = zq + 5;
    let mut reps = 0;
    for z in 5..zw {
        if reps < DELAY_REPS && z % 2 == 1 {
            b.rep(2, 0, z, "north", 4);
            reps += 1;
        } else {
            b.wn(2, 0, z, "cd");
        }
    }
    assert_eq!(reps, DELAY_REPS, "delay chain too short");
    b.wn(2, 0, zw, "cd");
    for x in 3..lit(0, true) - 1 {
        b.wn(x, 0, zw, "cd");
    }
    b.rep(lit(0, true) - 1, 0, zw, "west", 1);

    // ---- write bit lines: WD flop Q -> plane 0's WBL (y 0) and a trunk at
    // x + 2 down to the other planes
    for bit in 0..bits {
        let s = s_arr + bit;
        let xb = slot_x(s);
        let q = format!("q:{}", slot_name(s));
        b.wn(xb, 0, zq + 1, &q);
        b.rep(xb, 0, zq + 2, "north", 1);
        col(&mut b, xb, 0, zq + 3, z0 - 1, z0, wp, &format!("p0WBL{}", bit), &pre_reps(zq + 4, z0));
        if np == 1 {
            continue;
        }
        b.wn(xb + 2, 0, zq + 1, &q);
        b.rep(xb + 2, 0, zq + 2, "north", 1);
        let mut prev = format!("t0WBL{}", bit);
        b.wn(xb + 2, 0, zq + 3, &prev);
        for p in 1..np {
            let (y, za) = (-4 * p, zq + 7 + 6 * (p - 1));
            for k in 1..=4 {
                b.wn(xb + 2, y + 4 - k, za - 4 + k, &prev);
            }
            b.rep(xb + 2, y, za + 1, "north", 1);
            let n = format!("p{}WBL{}", p, bit);
            b.wn(xb + 2, y, za + 2, &n);
            b.wn(xb + 1, y, za + 2, &n);
            b.wn(xb, y, za + 2, &n);
            col(&mut b, xb, y, za + 3, z0 - 1, z0, wp, &n, &pre_reps(za + 4, z0));
            prev = n;
        }
    }

    // ---- planes and decoder taps
    let east_end = slot_x(n_slots - 1) + 6;
    let mut planes: Vec<PlaneIo> = Vec::new();
    for p in 0..np {
        let c = 2 - 4 * p;
        let sp = PlaneSpec {
            tag: format!("p{}", p),
            x0,
            c,
            z0,
            words: wp,
            bits,
            lk_west: slot_x(0) + 2,
            rsn_east: Some(east_end),
            lk_reps: (0..s_arr).map(|s| slot_x(s) + 7).collect(),
            rsn_reps: (s_ra..n_slots).map(|s| slot_x(s) + 3).collect(),
        };
        let io = mem::plane(&mut b, &sp);
        for r in 0..wp {
            let zb = z0 + r * PZ;
            let w = p * wp + r;
            mem::row_tap(&mut b, lit(0, true), c, zb, true, &lit_net(0, true));
            for i in 0..ab {
                let inv = (w >> i) & 1 == 1;
                mem::row_tap(&mut b, lit(1 + i, inv), c, zb, true, &lit_net(1 + i, inv));
                mem::row_tap(&mut b, lit(s_ra + i, inv), c, zb, false, &lit_net(s_ra + i, inv));
            }
        }
        planes.push(io);
    }

    // ---- read combiner and outputs (south face). Plane p's read bit line
    // (x + 6, level -4p) runs on to z = zj(p), turns west through a diode
    // into the trunk at x + 2; the trunk climbs from the lowest plane, 4
    // levels and one repeater per plane, to the output pin.
    let zs = z_arr_end + 1;
    let zj = |p: i32| zs + 6 * (np - 1 - p);
    let depth = zj(0) + 3;
    for bit in 0..bits {
        let xb = slot_x(s_arr + bit);
        for p in 0..np {
            let y = -4 * p;
            let n = format!("p{}RBL{}", p, bit);
            for z in zs..=zj(p) {
                if (z - z_arr_end) % MAX_RUN == 0 {
                    b.rep(xb + 6, y, z, "north", 1);
                } else {
                    b.wn(xb + 6, y, z, &n);
                }
            }
            b.wn(xb + 5, y, zj(p), &n);
            b.wn(xb + 4, y, zj(p), &n);
            b.rep(xb + 3, y, zj(p), "east", 1);
            let o = format!("o{}:RD[{}]", p, bit);
            b.wn(xb + 2, y, zj(p), &o);
            if p > 0 {
                for k in 1..=4 {
                    b.wn(xb + 2, y + k, zj(p) + k, &o);
                }
                b.rep(xb + 2, y + 4, zj(p) + 5, "north", 1);
            }
        }
        b.rep(xb + 2, 0, zj(0) + 1, "north", 1);
        b.wn(xb + 2, 0, zj(0) + 2, &format!("o:RD[{}]", bit));
        ports.push(mem::out_port_at(&format!("RD[{}]", bit), xb + 2, depth - 1));
    }

    let width = east_end + 2;
    let mut height = 3 + 4 * np; // y 2 down to the lowest column supports
    let mut depth = depth;
    let mut cd0 = Pos3::new(2, 0, 4);
    if spec.tier > 0 {
        let mut no_flops: Vec<(String, Pos3)> = Vec::new();
        let (nb, d_new) = mem::tierize(&b, &mut ports, &mut planes, &mut no_flops, spec.tier, depth);
        let sh = Pos3::new(0, -spec.tier, spec.tier + 4);
        for f in flops.iter_mut() {
            f.1 = f.1 + sh;
            f.2 = f.2 + sh;
            f.3 = f.3 + sh;
        }
        cd0 = cd0 + sh;
        b = nb;
        depth = d_new;
        height += spec.tier;
    }
    let blocks = b.finish();
    let def = CellDef {
        name: format!("$__AGNI_RAM_{}x{}_", words, bits),
        width,
        height,
        depth,
        delay_ticks: 0,
        ports,
        blocks,
    };
    let mut store = Vec::with_capacity(words as usize);
    for pl in &planes {
        store.extend(pl.store.iter().cloned());
    }
    (def, RamMeta { words: words as usize, bits: bits as usize, planes: np as usize, store, flops, cd0 })
}

/// Depth of the lowest plane's component layer below the pin layer: what
/// `MacroInfo::tier` carries for a RAM (2 planes = the register file's 12).
pub fn body_depth(planes: i32) -> i32 {
    RAM_TIER_D + 4 * ((1 << planes) - 1)
}

/// Estimated access (rt, without the flops) of a shape from its geometry:
/// one repeater per 12 blocks of literal column + bit line (the macro's
/// depth, counted once) and of row (its width), one per plane on the
/// trunks. Only used to rank the plane counts of one shape.
pub fn est_access(abits: i32, bits: i32, planes: i32) -> i32 {
    let np = 1 << planes;
    let rows = (1 << abits) >> planes;
    let z = (18 + 6 * np).max(30) + PZ * rows + 6 * np + 2 * RAM_TIER_D;
    let x = PX * (1 + 2 * abits + bits) + 10;
    (z + x + 11) / 12 + np
}

/// Number of planes (log2) for a shape. `macros.ram_planes: n` forces n
/// planes (rounded down to a power of two, clamped to the shape). Auto: the
/// plane count with the lowest estimated access, at most 2 planes while that
/// leaves at most 64 rows per plane (a 2-plane body is as deep as the
/// register file's, so it fits a layer of the stack), else at most 16.
pub fn pick_planes(abits: i32, bits: i32) -> i32 {
    let max_p = (abits - 1).max(0);
    if let Some(n) = crate::config::get().macros.ram_planes {
        let lg = (31 - (n.max(1) as u32).leading_zeros()) as i32;
        return lg.clamp(0, max_p);
    }
    let cap = if abits <= 7 { 1 } else { 4 };
    (0..=cap.min(max_p)).min_by_key(|&p| (est_access(abits, bits, p), p)).unwrap()
}

/// `$__AGNI_RAM_{words}x{bits}_` -> (abits, bits)
pub fn parse_name(t: &str) -> Option<(i32, i32)> {
    let s = t.strip_prefix("$__AGNI_RAM_")?.strip_suffix('_')?;
    let (w, b) = s.split_once('x')?;
    let (w, b): (i32, i32) = (w.parse().ok()?, b.parse().ok()?);
    if w < 2 || w & (w - 1) != 0 {
        return None;
    }
    Some((w.trailing_zeros() as i32, b))
}

// ------------------------------------------------------------------ timing

fn pin(def: &CellDef, name: &str) -> Pos3 {
    def.ports.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("RAM pin {}", name)).position
}

/// What `sta` derives besides the four numbers the flow uses.
#[derive(Debug, Clone, Copy)]
pub struct StaDetail {
    pub timing: mem::RfTiming,
    /// internal clock arrival at the input flops (rt after the C pin)
    pub clk: (i32, i32),
    /// worst read path (RA -> RD) and worst write-through path (the window
    /// opening -> the cell -> RD), rt after the fall, guard included
    pub read: i32,
    pub write_through: i32,
    /// smallest margin by which the window opens after the address has
    /// settled, over every lock (must be positive: a structural race)
    pub open_margin: i32,
    /// shortest clock low time a write needs (the window open at the cell)
    pub min_low: i32,
}

/// Static timing from the macro's blocks (`macro_sta`), relative to the C
/// pin, with the lock of every cell as an edge (L -> S). Input flops:
/// `dff_fall` (Q changes `c2q` after its C falls; D setup 2 / hold -1).
///
/// - access: the latest of the read path (RA flop -> RSN -> gate -> bit line
///   -> combiner) and the write-through paths (window, WA, WE -> LK -> L -> S
///   and WD -> S, then the same read path): a read of the word being written
///   returns the new data.
/// - open_margin: at every lock, the window (through nwen) must open after
///   the write enable and every address literal have arrived, or a row
///   would open while its literals are still moving. Checked, not tuned: a
///   shape that fails is rejected.
/// - min_high: at every cell, the lock must have closed (C rise -> window
///   -> LK -> L) before the next data (C fall -> WD flop -> S), the next
///   address or the next write enable can arrive.
pub fn sta_detail(abits: i32, bits: i32, planes: i32, tier: i32) -> anyhow::Result<StaDetail> {
    let (def, meta) = ram(&RamSpec { abits, bits, planes, tier });
    let mut g = super::macro_sta::Graph::build(&def.blocks);
    for w in 0..meta.words {
        for b in 0..meta.bits {
            anyhow::ensure!(g.add_edge(meta.lock(w, b), meta.store[w][b]), "RAM STA: no lock at word {} bit {}", w, b);
        }
    }
    let c2q = super::seq::dff_fall().delay_ticks as i32;
    let c2q_min = 2;
    let (ff_setup, ff_hold) = (2, -1);
    let outs: Vec<Pos3> = (0..bits).map(|b| pin(&def, &format!("RD[{}]", b))).collect();
    let c = pin(&def, "C");
    let (mut setup, mut hold) = (i32::MIN, i32::MIN);
    let (mut clk_lo, mut clk_hi) = (i32::MAX, i32::MIN);
    let (mut read, mut wt) = (i32::MIN, i32::MIN);
    let mut clk_of: Vec<(i32, i32)> = Vec::new();
    for (name, fc, fd, fq) in &meta.flops {
        let (cl, ch) =
            g.delays(c, &[*fc])?.ok_or_else(|| anyhow::anyhow!("RAM STA: C does not reach the flop of {}", name))?;
        let (dl, dh) = g
            .delays(pin(&def, name), &[*fd])?
            .ok_or_else(|| anyhow::anyhow!("RAM STA: {} does not reach its flop", name))?;
        let (_, qh) =
            g.delays(*fq, &outs)?.ok_or_else(|| anyhow::anyhow!("RAM STA: the flop of {} reaches no output", name))?;
        log::debug!("RAM STA {}: clock {}..{}, data {}..{}, Q->RD {}", name, cl, ch, dl, dh, qh);
        clk_lo = clk_lo.min(cl);
        clk_hi = clk_hi.max(ch);
        if name.starts_with("RA") {
            read = read.max(ch + c2q + qh);
        } else {
            wt = wt.max(ch + c2q + qh);
        }
        setup = setup.max(ff_setup + dh - cl);
        hold = hold.max(ff_hold + ch - dl);
        clk_of.push((cl, ch));
    }
    // the write window
    let (cdl, cdh) = g.delays(c, &[meta.cd0])?.ok_or_else(|| anyhow::anyhow!("RAM STA: C does not reach the window chain"))?;
    let (_, cd_out) = g.delays(meta.cd0, &outs)?.ok_or_else(|| anyhow::anyhow!("RAM STA: the window reaches no output"))?;
    wt = wt.max(cdh + cd_out);
    let locks: Vec<Pos3> = (0..meta.words).flat_map(|w| (0..meta.bits).map(move |b| (w, b))).map(|(w, b)| meta.lock(w, b)).collect();
    let (cd_lo, cd_hi) = g.arrivals(meta.cd0, &locks)?;
    let node = |p: Pos3| g.node_at(p).expect("RAM STA: cell block");
    // the window against the write enable and the address, per lock: it
    // opens (the delayed clock falls) after the literal has settled, and it
    // has closed again (the delayed clock rose) before the literal's next
    // change can arrive, so no row sees its literals move while open
    let mut open_margin = i32::MAX;
    let mut min_low = 0;
    let mut high = (clk_hi - clk_lo) + 12;
    for (k, (name, _, _, fq)) in meta.flops.iter().enumerate() {
        if !(name == "WE" || name.starts_with("WA")) {
            continue;
        }
        let (a_lo, a_hi) = g.arrivals(*fq, &locks)?;
        for (i, lp) in locks.iter().enumerate() {
            let l = node(*lp);
            if a_hi[l] == i32::MIN {
                continue;
            }
            anyhow::ensure!(cd_lo[l] != i32::MAX, "RAM STA: the window does not reach lock {} ({:?})", i, lp);
            open_margin = open_margin.min(cdl + cd_lo[l] - (clk_of[k].1 + c2q + a_hi[l]));
            high = high.max(cdh + cd_hi[l] - (clk_of[k].0 + c2q_min + a_lo[l]) + 1);
        }
    }
    // the lock closes before the next data: per cell, against its WD flop
    for (k, (name, _, _, fq)) in meta.flops.iter().enumerate() {
        let Some(bit) = name.strip_prefix("WD[").and_then(|s| s.strip_suffix(']')).and_then(|s| s.parse::<usize>().ok()) else {
            continue;
        };
        let cells: Vec<Pos3> = (0..meta.words).map(|w| meta.store[w][bit]).collect();
        let (d_lo, d_hi) = g.arrivals(*fq, &cells)?;
        for w in 0..meta.words {
            let (l, s) = (node(meta.lock(w, bit)), node(meta.store[w][bit]));
            anyhow::ensure!(d_lo[s] != i32::MAX && cd_hi[l] != i32::MIN, "RAM STA: word {} bit {} is not reached", w, bit);
            // S's input changes at fall + cl + c2q_min + d_lo - 1 at the
            // earliest; L is on from rise + cdh + cd_hi
            high = high.max(cdh + cd_hi[l] - (clk_of[k].0 + c2q_min + d_lo[s] - 1) + 1);
            // the write itself: the data and the open lock must both be at
            // the cell before the lock closes at the next rise
            let ready = (clk_of[k].1 + c2q + d_hi[s]).max(cdh + cd_hi[l] + 1);
            min_low = min_low.max(ready - (cdl + cd_lo[l]) + 2);
        }
    }
    anyhow::ensure!(
        open_margin >= 2,
        "RAM {}x{} ({} planes): the write window opens {} rt after the address settles (need >= 2)",
        1 << abits, bits, 1 << planes, open_margin
    );
    let access = read.max(wt) + mem::GUARD;
    anyhow::ensure!(
        min_low + mem::GUARD <= access,
        "RAM {}x{}: a write needs the clock low for {} rt, more than the access {}",
        1 << abits, bits, min_low + mem::GUARD, access
    );
    Ok(StaDetail {
        timing: mem::RfTiming { access, setup: setup + mem::GUARD, hold: hold + mem::GUARD, min_high: high + mem::GUARD },
        clk: (clk_lo, clk_hi),
        read: read + mem::GUARD,
        write_through: wt + mem::GUARD,
        open_margin,
        min_low: min_low + mem::GUARD,
    })
}

pub fn sta(abits: i32, bits: i32, planes: i32, tier: i32) -> anyhow::Result<mem::RfTiming> {
    Ok(sta_detail(abits, bits, planes, tier)?.timing)
}

struct Xs(u64);
impl Xs {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// One clock cycle's inputs.
#[derive(Debug, Clone, Copy)]
pub struct Op {
    pub we: bool,
    pub wa: u64,
    pub wd: u64,
    pub ra: u64,
}

/// The macro alone in an MCHPRS engine, driven at exact times relative to
/// the C pin: inputs applied `setup` rt before the rise and replaced by
/// their complement `hold` rt after it, the clock high for `high` rt. After
/// every cycle the outputs and every storage repeater are compared with a
/// write-first model.
pub struct Bench {
    pub eng: crate::sim::clocked::Engine,
    pub abits: i32,
    pub bits: i32,
    out_pos: Vec<mchprs_blocks::BlockPos>,
    store: Vec<Vec<mchprs_blocks::BlockPos>>,
    pub model: Vec<u64>,
    pub t: mem::RfTiming,
    pub low: u64,
    rise: u64,
    cycle: usize,
    /// worst time after the fall at which an output last moved
    pub worst_access: i32,
    /// check every storage bit after every cycle (else only the outputs)
    pub check_store: bool,
}

impl Bench {
    pub fn new(spec: &RamSpec, t: &mem::RfTiming, backend: crate::sim::clocked::Backend) -> anyhow::Result<Bench> {
        let (def, meta) = ram(spec);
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
        let out_pos = (0..spec.bits).map(|b| at(pin(&def, &format!("RD[{}]", b)))).collect();
        let store = meta.store.iter().map(|w| w.iter().map(|p| at(*p)).collect()).collect();
        let eng = crate::sim::clocked::Engine::new(mc, backend)?;
        let low = (t.access + t.setup.max(1) + 24) as u64;
        Ok(Bench {
            eng,
            abits: spec.abits,
            bits: spec.bits,
            out_pos,
            store,
            model: vec![0; 1usize << spec.abits],
            t: *t,
            low,
            rise: (t.access + t.setup.max(1) + 40) as u64,
            cycle: 0,
            worst_access: 0,
            check_store: true,
        })
    }

    fn mask(&self) -> u64 {
        if self.bits == 64 {
            u64::MAX
        } else {
            (1u64 << self.bits) - 1
        }
    }

    fn apply(&mut self, op: &Op) -> anyhow::Result<()> {
        self.eng.set_input("WE", op.we)?;
        for i in 0..self.abits {
            self.eng.set_input(&format!("WA[{}]", i), op.wa >> i & 1 == 1)?;
            self.eng.set_input(&format!("RA[{}]", i), op.ra >> i & 1 == 1)?;
        }
        for b in 0..self.bits {
            self.eng.set_input(&format!("WD[{}]", b), op.wd >> b & 1 == 1)?;
        }
        Ok(())
    }

    pub fn read(&mut self) -> u64 {
        let eng = &mut self.eng;
        self.out_pos.iter().enumerate().fold(0u64, |v, (i, p)| v | (eng.level_at(*p) as u64) << i)
    }

    /// Storage repeaters of word `w` as the engine has them now.
    pub fn stored(&mut self, w: usize) -> u64 {
        let eng = &mut self.eng;
        self.store[w].iter().enumerate().fold(0u64, |v, (i, p)| v | (eng.level_at(*p) as u64) << i)
    }

    /// Run one cycle; errors name the cycle and what differed.
    pub fn cycle(&mut self, op: &Op) -> anyhow::Result<u64> {
        let (t, k) = (self.t, self.cycle);
        let rise = self.rise;
        let amask = (1u64 << self.abits) - 1;
        let anti = Op { we: !op.we, wa: !op.wa & amask, wd: !op.wd & self.mask(), ra: !op.ra & amask };
        self.eng.advance_to(rise - t.setup.max(1) as u64)?;
        self.apply(op)?;
        self.eng.advance_to(rise)?;
        let before = self.read();
        self.eng.set_input("C", true)?;
        let hold_at = t.hold.max(0) as u64;
        if hold_at == 0 {
            self.apply(&anti)?;
        }
        let high = t.min_high.max(1) as u64;
        let fall = rise + high;
        let next_rise = fall + self.low;
        let end = next_rise - t.setup.max(1) as u64;
        anyhow::ensure!(rise + hold_at < end, "RAM check: hold {} rt does not fit the cycle", hold_at);
        if op.we {
            self.model[op.wa as usize] = op.wd;
        }
        let want = self.model[op.ra as usize];
        let mut v = before;
        let mut last = 0i32;
        for tt in (rise + 1)..end {
            self.eng.advance_to(tt)?;
            if tt == rise + hold_at {
                self.apply(&anti)?;
            }
            let nv = self.read();
            if tt <= fall {
                anyhow::ensure!(nv == before, "RAM check cycle {}: outputs moved while C high ({:?})", k, op);
                if tt == fall {
                    self.eng.set_input("C", false)?;
                }
            } else if nv != v {
                last = (tt - fall) as i32;
                v = nv;
            }
        }
        anyhow::ensure!(v == want, "RAM check cycle {} {:?}: read {:x}, want {:x}", k, op, v, want);
        anyhow::ensure!(
            last <= t.access,
            "RAM check cycle {} {:?}: outputs settled {} rt after the fall, access {}",
            k, op, last, t.access
        );
        self.worst_access = self.worst_access.max(last);
        if self.check_store {
            for w in 0..self.model.len() {
                let got = self.stored(w);
                anyhow::ensure!(
                    got == self.model[w],
                    "RAM check cycle {} {:?}: word {} holds {:x}, want {:x}",
                    k, op, w, got, self.model[w]
                );
            }
        }
        self.rise = next_rise;
        self.cycle += 1;
        Ok(v)
    }

    pub fn cycles(&self) -> usize {
        self.cycle
    }
}

/// Corner words of a shape: the first and last word of every plane (planes
/// are the high address bits), plus one-hot addresses and their complements.
pub fn corner_words(abits: i32, planes: i32) -> Vec<u64> {
    let words = 1u64 << abits;
    let wp = words >> planes;
    let mut v = Vec::new();
    for p in 0..(1u64 << planes) {
        v.push(p * wp);
        v.push(p * wp + wp - 1);
    }
    for i in 0..abits {
        v.push(1 << i);
        v.push(!(1u64 << i) & (words - 1));
    }
    v.sort();
    v.dedup();
    v
}

/// The stimulus of the spot check: write-then-read of the corner words
/// with both checkerboards, a read of the word being written (new data),
/// writes with WE low and adversarial data (nothing may change), back to
/// back writes to addresses one bit apart (the previous word must keep its
/// data while the address literals move), reads next to a write, and idle
/// clocks with the address wandering (unselected words hold).
pub fn spot_ops(abits: i32, bits: i32, planes: i32) -> Vec<Op> {
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let (pa, pb) = (0x5555_5555_5555_5555u64 & mask, 0xAAAA_AAAA_AAAA_AAAAu64 & mask);
    let amask = (1u64 << abits) - 1;
    let cw = corner_words(abits, planes);
    let mut ops = Vec::new();
    // fill the corners; every write is read back in the same cycle
    for (k, &w) in cw.iter().enumerate() {
        ops.push(Op { we: true, wa: w, wd: if k % 2 == 0 { pa } else { pb }, ra: w });
    }
    // read them all back, with a blocked write of the opposite pattern
    for (k, &w) in cw.iter().enumerate() {
        ops.push(Op { we: false, wa: w, wd: if k % 2 == 0 { pb } else { pa }, ra: w });
    }
    // overwrite with the other pattern while reading a different corner
    for (k, &w) in cw.iter().enumerate() {
        ops.push(Op { we: true, wa: w, wd: if k % 2 == 0 { pb } else { pa }, ra: cw[(k + 1) % cw.len()] });
    }
    // back-to-back writes one address bit apart, all ones then all zeros
    for i in 0..abits {
        for base in [0u64, amask] {
            let (a, a2) = (base, base ^ (1 << i));
            ops.push(Op { we: true, wa: a, wd: mask, ra: a2 });
            ops.push(Op { we: true, wa: a2, wd: 0, ra: a });
            ops.push(Op { we: true, wa: a, wd: 0, ra: a2 });
            ops.push(Op { we: true, wa: a2, wd: mask, ra: a });
        }
    }
    // idle clocks: WE low, both addresses wandering
    let mut r = Xs(0x1234_5678_9ABC_DEF1 ^ (abits as u64) << 32 ^ bits as u64);
    for _ in 0..12 {
        ops.push(Op { we: false, wa: r.next() & amask, wd: r.next() & mask, ra: r.next() & amask });
    }
    for &w in &cw {
        ops.push(Op { we: false, wa: !w & amask, wd: mask, ra: w });
    }
    ops
}

/// MCHPRS (redpiler) spot check of a timing at the shape's corners
/// (`Bench`, `spot_ops`): returns the worst measured access.
pub fn spot_check(abits: i32, bits: i32, planes: i32, tier: i32, t: &mem::RfTiming) -> anyhow::Result<i32> {
    let mut bench = Bench::new(&RamSpec { abits, bits, planes, tier }, t, crate::sim::clocked::Backend::Redpiler)?;
    // every storage bit is compared after every cycle on shapes up to 16
    // kbit; above, after the last cycle (each compare reads every cell)
    let all = (bits as usize) << abits <= 16384;
    bench.check_store = all;
    let ops = spot_ops(abits, bits, planes);
    for (k, op) in ops.iter().enumerate() {
        if k + 1 == ops.len() {
            bench.check_store = true;
        }
        bench.cycle(op)?;
    }
    Ok(bench.worst_access)
}

/// Timing of a RAM shape: STA from the blocks plus a redpiler spot check,
/// cached on disk by shape (`macros.cache` dir, default the temp dir).
pub fn timing(abits: i32, bits: i32, planes: i32, tier: i32) -> anyhow::Result<mem::RfTiming> {
    let key = format!("ram-v{}-{}x{}-p{}-t{}", GEOMETRY_VERSION, 1 << abits, bits, 1 << planes, tier);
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
            return Ok(mem::RfTiming { access: v[0], setup: v[1], hold: v[2], min_high: v[3] });
        }
    }
    let t0 = std::time::Instant::now();
    let d = sta_detail(abits, bits, planes, tier)?;
    let t = d.timing;
    let worst = spot_check(abits, bits, planes, tier, &t)?;
    log::info!(
        "macro timing {}: STA access {} (read {}, write-through {}) setup {} hold {} min high {}, window opens {} rt after the address; redpiler spot check worst access {} rt ({:.1}s)",
        key, t.access, d.read, d.write_through, t.setup, t.hold, t.min_high, d.open_margin, worst, t0.elapsed().as_secs_f64()
    );
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&file, format!("{} {} {} {}\n", t.access, t.setup, t.hold, t.min_high));
    Ok(t)
}
