//! ROM hard macro (`$__AGNI_ROM_{words}x{bits}_{hash}`): `2^abits` words of
//! `bits` bits, contents fixed in the geometry. One synchronous read port:
//! the address is captured by `dff_fall` cells on C's rise (Q changes after
//! the fall) and D shows the addressed word `access` rt after the fall.
//! Study and measurements: docs/mem_rom.md.
//!
//! Layers (component layer c = 2, as plane 0 of the register file):
//!   c    word rows (RSN over the decoder, WL over the array), cell
//!        repeaters and hubs, row torches
//!   c-1  row supports, stub wires under the hubs, tap staircases
//!   c-2  column lines: address literals and bit lines BL (along z)
//! Word r's row is at z = Z0 + 4r. Bit cell (pitch 3 in x, 4 in z), with
//! xh = x0 + 3*bit:
//!   1-bit: repeater (xh, c, zb+1) reading WL from the north, hub solid
//!          (xh, c, zb+2) it strong-powers, stub wire (xh, c-1, zb+2) under
//!          the hub stepping down-east onto BL (xh+1, c-2)
//!   0-bit: nothing (the cell is reserved, so the footprint does not depend
//!          on the contents)
//! Decoder: per address bit a true and an inverted literal column (slot
//! pitch 8, as the register file); row r's RSN is the wired OR, through diode
//! taps (`mem::row_tap`), of the literals that MISMATCH r, so RSN is low only
//! for the addressed word. RSN ends in a repeater into a solid with a wall
//! torch on its far side: WL = !RSN. Bit lines are wired ORs sensed at the
//! south edge (inline repeaters every 3 rows, one before each output pin).

use super::mem::{self, Builder};
use super::{CellDef, CellPort, Pos3};

const C: i32 = 2;
const PZ: i32 = 4;
const PXB: i32 = 3;
const WL_REP_EVERY: i32 = 4; // bits
const REP_EVERY_ROWS: i32 = 3;
const ZF: i32 = 5; // flop row
const W0: i32 = 4;
/// Body depth below the pin layer: the body's top (y 2) lands at -6, one
/// air block under the lowest routed support (`LOGIC_TIER_MIN_Y` - 1).
pub const ROM_TIER_D: i32 = 8;
/// Bumped whenever the geometry changes (timing cache key).
pub const GEOMETRY_VERSION: u32 = 2;

#[derive(Debug, Clone)]
pub struct RomSpec {
    pub abits: i32,
    pub bits: i32,
    /// 0 = flat, D > 0 = body D blocks below the pin layer (`mem::tierize`)
    pub tier: i32,
    /// log2 of the words per row (column mux ratio); 0 = 1-D (one word
    /// per row, no mux: the original geometry)
    pub mux: i32,
}

#[derive(Debug, Clone)]
pub struct RomMeta {
    pub words: usize,
    pub bits: usize,
    pub data: Vec<u64>,
    /// clock pin of every address flop (cell-relative)
    pub flop_c: Vec<(String, Pos3)>,
    /// Q pin of every address flop (cell-relative), by address bit
    pub flop_q: Vec<Pos3>,
    /// D pin of every address flop (cell-relative), by address bit
    pub flop_d: Vec<Pos3>,
}

fn slot_x(s: i32) -> i32 {
    W0 + 8 * s
}

/// Repeater positions for a line made of the positions `allowed` (in order
/// along the signal) that must end in a repeater at `end`: greedy, as late
/// as possible, so no dust run between two repeaters (or from `start`)
/// exceeds `MAX_RUN` blocks.
const MAX_RUN: i32 = 11;
/// Positions in `forced` always get a repeater.
fn line_reps(start: i32, allowed: &[i32], forced: &[i32], end: i32) -> Vec<i32> {
    let mut all: Vec<i32> = allowed.iter().chain(forced.iter()).copied().collect();
    all.sort();
    all.dedup();
    let mut reps = Vec::new();
    let mut last = start - 1;
    for (i, &z) in all.iter().enumerate() {
        let next = all.get(i + 1).copied().unwrap_or(end);
        if forced.contains(&z) || next - last - 1 > MAX_RUN {
            reps.push(z);
            last = z;
        }
    }
    reps.push(end);
    reps
}

/// Build the ROM. `data[w]` bit b = word w, bit b (bits <= 64).
///
/// With `mux` = m > 0 (2-D), row r holds the M = 2^m words r*M .. r*M+M-1
/// and the low m address bits pick the column. Columns are bit-major:
/// array column b*M + j holds bit b of word j of every row, so the M
/// columns of one output bit are adjacent. South of the last row, M mux
/// bands (pitch 4, built like word rows) each hold a select row SELN_j at
/// layer c, decoded from the low address bits exactly like a word row's RSN
/// (low = selected), and one gate per output bit for column j, at layer c-2
/// (x = the column's BL, zs = the band's row):
///   zs+1  BL repeater (x, c-2) into the gate's rear;
///         P (x+2, c) reads SELN north and strong-powers the hub below
///   zs+2  gate: subtract comparator (x, c-2, rear north); P2 (x+1, c-2,
///         input east) into its side; P2 reads a solid (x+2, c-2) powered
///         by the stub wire (x+2, c-1) under the hub (x+2, c); a cap solid
///         (x+3, c-1) over the next column's line keeps it off the stub
///         the line at x+3 (next column's BL, or the next bit's output
///         line) has a repeater here, so no dust touches that solid
///   zs+3  gate output; band 0's output runs south as bit b's output line,
///         band j's runs west along z = zs+3 (over columns 1..j-1, which
///         ended in earlier bands) into it
/// SELN high (unselected): P2 = 15 on the side, gate out 0; low: out = BL.
pub fn rom(spec: &RomSpec, data: &[u64]) -> (CellDef, RomMeta) {
    let (ab, bits, m) = (spec.abits, spec.bits, spec.mux);
    assert!(ab >= 1 && ab <= 12, "ROM abits {}", ab);
    assert!(bits >= 1 && bits <= 64, "ROM bits {}", bits);
    assert!(m >= 0 && m < ab, "ROM mux {} for abits {}", m, ab);
    let words = 1i32 << ab;
    let mm = 1i32 << m; // words per row
    let rows = words >> m;
    let ncols = bits * mm;
    assert_eq!(data.len(), words as usize);
    let mut b = Builder::default();
    let mut ports: Vec<CellPort> = Vec::new();
    let mut flop_c = Vec::new();
    let mut flop_q = Vec::new();
    let mut flop_d = Vec::new();
    let ff = super::seq::dff_fall();
    let zq = ZF + 6; // flop Q z
    let z0 = zq + 8; // row 0
    let xc = slot_x(ab) + 1; // clock pin
    let x_t = slot_x(ab) + 2; // row torch
    let x0 = x_t + 2; // first hub column
    let x_last = x0 + ncols * PXB - 1;
    let zb_last = z0 + (rows - 1) * PZ;
    let zm = zb_last + PZ; // first mux band (2-D)
    let band = |j: i32| zm + PZ * j;
    let z_end = if m == 0 { zb_last + PZ - 1 } else { band(mm) - 1 };

    // ---- address pins, flops, clock spine
    for s in 0..ab {
        let x = slot_x(s);
        let name = format!("A[{}]", s);
        let d = format!("d:{}", name);
        for z in 0..ZF {
            b.wn(x + 1, 0, z, &d);
        }
        ports.push(mem::in_port_at(&name, x + 1, 0));
        b.add_blocks(Pos3::new(x, 0, ZF), &ff.blocks);
        b.wn(x + 5, 1, 3, "clk");
        b.wn(x + 5, 0, 4, "clk");
        flop_c.push((name, Pos3::new(x + 5, 0, ZF)));
        flop_q.push(Pos3::new(x + 1, 0, zq));
        flop_d.push(Pos3::new(x + 1, 0, ZF));
    }
    // spine along x at (.., 2, 2) from the first drop to the clock pin,
    // driven from the east end; inline repeaters (input east) at every
    // slot's x+3 and right next to the pin
    for x in (slot_x(0) + 5)..=xc {
        let off = (x - W0).rem_euclid(8);
        if (off == 3 && x < xc) || x == xc - 1 {
            b.rep(x, 2, 2, "east", 1);
        } else {
            b.wn(x, 2, 2, "clk");
        }
    }
    b.wn(xc, 0, 0, "clk");
    b.wn(xc, 1, 1, "clk");
    ports.push(mem::in_port_at("C", xc, 0));

    // ---- literals: true at slot x, inverted (torch) at slot x+4. The low
    // m (column) bits run on through the mux bands.
    let lit = |s: i32, inv: bool| slot_x(s) + if inv { 4 } else { 0 };
    let lit_net = |s: i32, inv: bool| format!("{}A{}", if inv { "n" } else { "" }, s);
    for s in 0..ab {
        let x = slot_x(s);
        let q = format!("A{}", s);
        b.wn(x + 1, 0, zq + 1, &q);
        b.wn(x, 0, zq + 1, &q);
        b.wn(x + 2, 0, zq + 1, &q);
        b.wn(x + 3, 0, zq + 1, &q);
        b.solid(x + 4, 0, zq + 1);
        b.wall_torch(x + 4, 0, zq + 2, "south");
        let z_stop = if s < m { band(mm - 1) + 2 } else { zb_last + 2 };
        for inv in [false, true] {
            let xl = lit(s, inv);
            let net = lit_net(s, inv);
            let z_start = if inv { zq + 3 } else { zq + 2 };
            for z in z_start..=z_stop {
                let r = (z - z0).div_euclid(PZ);
                let off = (z - z0).rem_euclid(PZ);
                if z == z0 - 2 || (z >= z0 && off == 3 && r % REP_EVERY_ROWS == REP_EVERY_ROWS - 1) {
                    b.rep(xl, C - 2, z, "north", 1);
                } else {
                    b.wn(xl, C - 2, z, &net);
                }
            }
        }
    }

    // a decoded row at zb: taps from the literals of address bits `abit0..`
    // that MISMATCH `code`, RSN along x to the decoder's east end
    let decode_row = |b: &mut Builder, zb: i32, abit0: i32, nbits: i32, code: i32, net: &str| {
        for i in 0..nbits {
            let inv = (code >> i) & 1 == 1;
            mem::row_tap(b, lit(abit0 + i, inv), C, zb, true, &lit_net(abit0 + i, inv));
        }
        for x in (slot_x(0) + 2)..=(x_t - 2) {
            let off = (x - W0).rem_euclid(8);
            if x == x_t - 2 || off == 7 {
                b.rep(x, C, zb, "west", 1);
            } else {
                b.wn(x, C, zb, net);
            }
        }
    };
    // a row line over the array (x_from..=x_last), driven from the west
    let array_row = |b: &mut Builder, zb: i32, x_from: i32, net: &str| {
        for x in x_from..=x_last {
            let rel = x - x0;
            if rel >= 0 && rel % PXB == 2 && (rel / PXB) % WL_REP_EVERY == WL_REP_EVERY - 1 {
                b.rep(x, C, zb, "west", 1);
            } else {
                b.wn(x, C, zb, net);
            }
        }
    };

    // ---- rows
    for r in 0..rows {
        let zb = z0 + r * PZ;
        decode_row(&mut b, zb, m, ab - m, r, &format!("rsn{}", r));
        b.solid(x_t - 1, C, zb);
        b.wall_torch(x_t, C, zb, "east");
        array_row(&mut b, zb, x_t + 1, &format!("wl{}", r));
        for col in 0..ncols {
            let (bit, j) = (col / mm, col % mm);
            let w = (r * mm + j) as usize;
            if data[w] >> bit & 1 == 0 {
                continue;
            }
            let xh = x0 + PXB * col;
            b.rep(xh, C, zb + 1, "north", 1);
            b.solid(xh, C, zb + 2);
            b.wn(xh, C - 1, zb + 2, &format!("bl{}", col));
        }
    }

    // ---- bit lines, column mux and outputs (south face)
    let zs = z_end + 1;
    let depth = zs + 2;
    let bl_x = |col: i32| x0 + PXB * col + 1;
    if m == 0 {
        for bit in 0..bits {
            let x = bl_x(bit);
            let net = format!("bl{}", bit);
            for z in z0..=z_end {
                let r = (z - z0).div_euclid(PZ);
                let off = (z - z0).rem_euclid(PZ);
                if off == 3 && r % REP_EVERY_ROWS == REP_EVERY_ROWS - 1 {
                    b.rep(x, C - 2, z, "north", 1);
                } else {
                    b.wn(x, C - 2, z, &net);
                }
            }
        }
    } else {
        // select rows
        for j in 0..mm {
            let net = format!("seln{}", j);
            decode_row(&mut b, band(j), 0, m, j, &net);
            array_row(&mut b, band(j), x_t - 1, &net);
            // the last column's select repeater reads one past the array
            b.wn(x_last + 1, C, band(j), &net);
        }
        let row_slots: Vec<i32> = (0..rows).map(|r| z0 + PZ * r + 3).collect();
        for col in 0..ncols {
            let (bit, j) = (col / mm, col % mm);
            let x = bl_x(col);
            let zs_j = band(j);
            // BL from row 0 down to the gate's rear repeater
            let allowed: Vec<i32> = row_slots.iter().copied().chain((0..j).map(|k| band(k) + 1)).collect();
            // beside the previous column's gate, a repeater (not dust) keeps
            // this line from (even conservatively) powering that gate's
            // select solid
            let forced: Vec<i32> = if j > 0 { vec![band(j - 1) + 2] } else { vec![] };
            let reps = line_reps(z0, &allowed, &forced, zs_j + 1);
            let net = format!("bl{}", col);
            for z in z0..=(zs_j + 1) {
                if reps.contains(&z) {
                    b.rep(x, C - 2, z, "north", 1);
                } else {
                    b.wn(x, C - 2, z, &net);
                }
            }
            // gate
            let g = format!("cs{}_{}", j, bit);
            b.cmp(x, C - 2, zs_j + 2, "north");
            b.rep(x + 1, C - 2, zs_j + 2, "east", 1);
            b.solid(x + 2, C - 2, zs_j + 2);
            b.wn(x + 2, C - 1, zs_j + 2, &g);
            b.solid(x + 2, C, zs_j + 2);
            b.rep(x + 2, C, zs_j + 1, "north", 1);
            b.solid(x + 3, C - 1, zs_j + 2);
            let out = format!("o:D[{}]", bit);
            b.wn(x, C - 2, zs_j + 3, &out);
            if j > 0 {
                // west into the output line at bl_x(bit * mm)
                let x_out = bl_x(bit * mm);
                for xx in (x_out + 1)..x {
                    if (xx - (x_out + 1)) % (MAX_RUN + 1) == 0 {
                        b.rep(xx, C - 2, zs_j + 3, "east", 1);
                    } else {
                        b.wn(xx, C - 2, zs_j + 3, &out);
                    }
                }
            }
        }
        // output lines: from band 0's gate output to the pin repeater
        for bit in 0..bits {
            let x = bl_x(bit * mm);
            let allowed: Vec<i32> = (1..mm).map(|k| band(k) + 1).collect();
            // beside the previous bit's last gate (as for the bit lines)
            let forced: Vec<i32> = if bit > 0 { vec![band(mm - 1) + 2] } else { vec![] };
            let reps = line_reps(band(0) + 3, &allowed, &forced, zs);
            let out = format!("o:D[{}]", bit);
            for z in (band(0) + 4)..zs {
                if reps.contains(&z) {
                    b.rep(x, C - 2, z, "north", 1);
                } else {
                    b.wn(x, C - 2, z, &out);
                }
            }
        }
    }
    for bit in 0..bits {
        let x = bl_x(bit * mm);
        b.rep(x, C - 2, zs, "north", 1);
        b.wn(x, C - 2, zs + 1, &format!("o:D[{}]", bit));
        ports.push(mem::out_port_at(&format!("D[{}]", bit), x, depth - 1));
    }

    // 2-D: the last gate's cap sits at x_last + 2
    let width = if m == 0 { x_last + 2 } else { x_last + 3 };
    let mut height = C + 1;
    let mut depth = depth;
    if spec.tier > 0 {
        let mut no_planes: Vec<mem::PlaneIo> = Vec::new();
        let (nb, d_new) = mem::tierize(&b, &mut ports, &mut no_planes, &mut flop_c, spec.tier, depth);
        let sh = Pos3::new(0, -spec.tier, spec.tier + 4);
        for q in flop_q.iter_mut().chain(flop_d.iter_mut()) {
            *q = *q + sh;
        }
        b = nb;
        depth = d_new;
        height = spec.tier + C + 1;
    }
    let blocks = b.finish();
    let def = CellDef {
        name: String::new(),
        width,
        height,
        depth,
        delay_ticks: 0,
        ports,
        blocks,
    };
    (def, RomMeta { words: words as usize, bits: bits as usize, data: data.to_vec(), flop_c, flop_q, flop_d })
}

/// Estimated access (rt, without the flops) of a shape from its geometry:
/// one repeater per 12 blocks along the address literals and the bit line
/// (the array depth, counted once), along the word row and the select row
/// (the array width), the mux bands and the gate's horizontal, plus the
/// decoder. Only used to rank the mux ratios of one shape (`pick_mux`).
pub fn est_access(abits: i32, bits: i32, mux: i32) -> i32 {
    let mm = 1 << mux;
    let rows = (1 << abits) >> mux;
    let z = PZ * rows + if mux > 0 { PZ * mm } else { 0 };
    let x = 8 * abits + 6 + PXB * bits * mm + if mux > 0 { PXB * mm } else { 0 };
    (z + x + 11) / 12 + abits + if mux > 0 { 3 } else { 0 }
}

/// Words per row (log2) for a shape: the mux ratio with the lowest
/// estimated access; ties go to the narrower array.
/// `macros.rom_mux: m` (AGNI_ROM_MUX=m) forces m for every ROM (clamped to the shape; 0 = the
/// 1-D layout), for comparisons.
pub fn pick_mux(abits: i32, bits: i32) -> i32 {
    if let Some(m) = crate::config::get().macros.rom_mux {
        return m.clamp(0, abits - 1);
    }
    (0..abits).min_by_key(|&m| (est_access(abits, bits, m), m)).unwrap()
}

/// `$__AGNI_ROM_{words}x{bits}_{hash}` -> (abits, bits)
pub fn parse_name(t: &str) -> Option<(i32, i32)> {
    let s = t.strip_prefix("$__AGNI_ROM_")?;
    let (shape, _hash) = s.split_once('_')?;
    let (w, b) = shape.split_once('x')?;
    let (w, b): (i32, i32) = (w.parse().ok()?, b.parse().ok()?);
    if w < 2 || w & (w - 1) != 0 {
        return None;
    }
    Some((w.trailing_zeros() as i32, b))
}

/// ROM contents from a `$mem_v2` INIT bit string (MSB first, word w at
/// bits [w*bits, (w+1)*bits) counted from the LSB; x/z read as 0).
pub fn contents_from_init(init: &str, words: usize, bits: usize) -> Vec<u64> {
    let v: Vec<u8> = init.bytes().rev().collect(); // v[i] = bit i
    (0..words)
        .map(|w| {
            (0..bits).fold(0u64, |a, b| {
                let i = w * bits + b;
                a | ((v.get(i).copied() == Some(b'1')) as u64) << b
            })
        })
        .collect()
}

/// FNV-1a 64 of the contents (cell type suffix).
pub fn contents_hash(init: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for c in init.bytes() {
        h ^= c as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

// ------------------------------------------------------------------ timing

/// Contents used by the spot check: two patterns alternating with the
/// address parity, so every single-bit address change flips every output.
/// (The STA graph is built with every cell a 1-bit: every path present.)
fn spot_data(words: usize, bits: usize) -> Vec<u64> {
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    (0..words)
        .map(|w| if (w as u32).count_ones() % 2 == 1 { 0xAAAA_AAAA_AAAA_AAAA & mask } else { 0x5555_5555_5555_5555 & mask })
        .collect()
}

fn pin(def: &CellDef, name: &str) -> Pos3 {
    def.ports.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("ROM pin {}", name)).position
}

/// Static timing from the macro's blocks (`macro_sta`), relative to the C
/// pin. Input flops: `dff_fall` (Q changes `c2q` after its C falls; D setup
/// 2 / hold -1 at its pins, as `CellLibrary::capture_pins`).
pub fn sta(abits: i32, bits: i32, tier: i32, mux: i32) -> anyhow::Result<mem::RfTiming> {
    let words = 1usize << abits;
    let ones = vec![u64::MAX; words];
    let (def, meta) = rom(&RomSpec { abits, bits, tier, mux }, &ones);
    let g = super::macro_sta::Graph::build(&def.blocks);
    let c2q = super::seq::dff_fall().delay_ticks as i32;
    let (ff_setup, ff_hold) = (2, -1);
    let outs: Vec<Pos3> = (0..bits).map(|b| pin(&def, &format!("D[{}]", b))).collect();
    let c = pin(&def, "C");
    let (mut access, mut setup, mut hold) = (i32::MIN, i32::MIN, i32::MIN);
    let (mut clk_lo, mut clk_hi) = (i32::MAX, i32::MIN);
    for s in 0..abits as usize {
        let (cl, ch) = g
            .delays(c, &[meta.flop_c[s].1])?
            .ok_or_else(|| anyhow::anyhow!("ROM STA: C does not reach flop {}", s))?;
        let (dl, dh) = g
            .delays(pin(&def, &format!("A[{}]", s)), &[meta.flop_d[s]])?
            .ok_or_else(|| anyhow::anyhow!("ROM STA: A[{}] does not reach its flop", s))?;
        let (_, qh) = g
            .delays(meta.flop_q[s], &outs)?
            .ok_or_else(|| anyhow::anyhow!("ROM STA: flop {} Q reaches no output", s))?;
        if log::log_enabled!(log::Level::Trace) {
            for (p, t) in g.critical_path(meta.flop_q[s], &outs)? {
                log::trace!("ROM STA flop {} path: {:?} {}", s, p, t);
            }
        }
        log::debug!("ROM STA flop {}: clock {}..{}, data {}..{}, Q->D {}", s, cl, ch, dl, dh, qh);
        clk_lo = clk_lo.min(cl);
        clk_hi = clk_hi.max(ch);
        access = access.max(ch + c2q + qh);
        setup = setup.max(ff_setup + dh - cl);
        hold = hold.max(ff_hold + ch - dl);
    }
    Ok(mem::RfTiming {
        access: access + mem::GUARD,
        setup: setup + mem::GUARD,
        hold: hold + mem::GUARD,
        // every flop must see the high phase (internal skew) with margin
        min_high: (clk_hi - clk_lo) + 12 + mem::GUARD,
    })
}

/// MCHPRS (redpiler) spot check of a timing: corner addresses (0, last,
/// with a column mux also every column of the last row and of row 0,
/// every one-hot and its complement) are applied exactly `setup` rt before
/// the rise and replaced by their complement exactly `hold` rt after it;
/// the clock is high `min_high` rt. The outputs must not move while C is
/// high and must hold the addressed word from `access` rt after the fall.
/// Returns the worst measured access.
pub fn spot_check(abits: i32, bits: i32, tier: i32, mux: i32, t: &mem::RfTiming) -> anyhow::Result<i32> {
    use crate::sim::clocked::{Backend, Engine};
    let words = 1usize << abits;
    let data = spot_data(words, bits as usize);
    let (def, _) = rom(&RomSpec { abits, bits, tier, mux }, &data);
    let ports = |d: super::PortDirection| -> Vec<(String, Pos3)> {
        def.ports.iter().filter(|p| p.direction == d).map(|p| (p.name.clone(), p.position)).collect()
    };
    let origin = mchprs_blocks::BlockPos::new(8, tier + 8, 8);
    let mc = crate::sim::mc::McSim::from_blocks(
        &def.blocks,
        origin,
        &ports(super::PortDirection::Input),
        &ports(super::PortDirection::Output),
    )?;
    let out_pos: Vec<mchprs_blocks::BlockPos> = (0..bits)
        .map(|b| {
            let p = pin(&def, &format!("D[{}]", b));
            mchprs_blocks::BlockPos::new(origin.x + p.x, origin.y + p.y, origin.z + p.z)
        })
        .collect();
    let mut eng = Engine::new(mc, Backend::Redpiler)?;
    let amask = (words - 1) as u64;
    let mut addrs: Vec<u64> = vec![0, amask];
    for i in 0..abits {
        addrs.push(1 << i);
        addrs.push(!(1u64 << i) & amask);
    }
    // 2-D: every column of the far row and of row 0 (each select row, gate
    // and output horizontal switched on and off)
    for j in 0..(1u64 << mux) {
        addrs.push(amask & !((1u64 << mux) - 1) | j);
        addrs.push(j ^ ((1u64 << mux) - 1));
    }
    addrs.push(0);
    let set_addr = |eng: &mut Engine, a: u64| -> anyhow::Result<()> {
        for i in 0..abits {
            eng.set_input(&format!("A[{}]", i), a >> i & 1 == 1)?;
        }
        Ok(())
    };
    let read = |eng: &mut Engine| -> u64 {
        out_pos.iter().enumerate().fold(0u64, |v, (i, p)| v | (eng.level_at(*p) as u64) << i)
    };
    let high = t.min_high as u64;
    let period = (t.setup.max(0) + t.hold.max(0) + t.min_high + t.access + 40) as u64;
    let mut rise = period;
    let mut worst = 0i32;
    for (k, &a) in addrs.iter().enumerate() {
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
            anyhow::ensure!(read(&mut eng) == before, "ROM spot check: outputs moved while C high (address {})", a);
        }
        eng.set_input("C", false)?;
        let fall = rise + high;
        let next_rise = fall + (period - high);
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
            "ROM spot check {}x{}: step {} address {} read {:x}, want {:x}",
            words, bits, k, a, v, data[a as usize]
        );
        anyhow::ensure!(
            last <= t.access,
            "ROM spot check {}x{}: address {} settled {} rt after the fall, STA access {}",
            words, bits, a, last, t.access
        );
        worst = worst.max(last);
        rise = next_rise;
    }
    Ok(worst)
}

/// Timing of a ROM shape: STA from the blocks plus a redpiler spot check,
/// cached on disk by shape (`AGNI_MACRO_CACHE` dir, default the temp dir).
pub fn timing(abits: i32, bits: i32, tier: i32, mux: i32) -> anyhow::Result<mem::RfTiming> {
    let key = format!("rom-v{}-{}x{}-m{}-t{}", GEOMETRY_VERSION, 1 << abits, bits, mux, tier);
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
    let t = sta(abits, bits, tier, mux)?;
    let worst = spot_check(abits, bits, tier, mux, &t)?;
    log::info!(
        "macro timing {}: STA access {} setup {} hold {} min high {}; redpiler spot check worst access {} rt ({:.1}s)",
        key, t.access, t.setup, t.hold, t.min_high, worst, t0.elapsed().as_secs_f64()
    );
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&file, format!("{} {} {} {}\n", t.access, t.setup, t.hold, t.min_high));
    Ok(t)
}
