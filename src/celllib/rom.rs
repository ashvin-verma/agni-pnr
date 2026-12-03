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
pub const GEOMETRY_VERSION: u32 = 1;

#[derive(Debug, Clone)]
pub struct RomSpec {
    pub abits: i32,
    pub bits: i32,
    /// 0 = flat, D > 0 = body D blocks below the pin layer (`mem::tierize`)
    pub tier: i32,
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

/// Build the ROM. `data[w]` bit b = word w, bit b (bits <= 64).
pub fn rom(spec: &RomSpec, data: &[u64]) -> (CellDef, RomMeta) {
    let (ab, bits) = (spec.abits, spec.bits);
    assert!(ab >= 1 && ab <= 12, "ROM abits {}", ab);
    assert!(bits >= 1 && bits <= 64, "ROM bits {}", bits);
    let words = 1i32 << ab;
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
    let x_last = x0 + bits * PXB - 1;
    let zb_last = z0 + (words - 1) * PZ;
    let z_end = zb_last + PZ - 1;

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

    // ---- literals: true at slot x, inverted (torch) at slot x+4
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
        for inv in [false, true] {
            let xl = lit(s, inv);
            let net = lit_net(s, inv);
            let z_start = if inv { zq + 3 } else { zq + 2 };
            for z in z_start..=(zb_last + 2) {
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

    // ---- rows
    for r in 0..words {
        let zb = z0 + r * PZ;
        for i in 0..ab {
            let inv = (r >> i) & 1 == 1;
            mem::row_tap(&mut b, lit(i, inv), C, zb, true, &lit_net(i, inv));
        }
        let rsn = format!("rsn{}", r);
        for x in (slot_x(0) + 2)..=(x_t - 2) {
            let off = (x - W0).rem_euclid(8);
            if x == x_t - 2 || off == 7 {
                b.rep(x, C, zb, "west", 1);
            } else {
                b.wn(x, C, zb, &rsn);
            }
        }
        b.solid(x_t - 1, C, zb);
        b.wall_torch(x_t, C, zb, "east");
        let wl = format!("wl{}", r);
        for x in (x_t + 1)..=x_last {
            let rel = x - x0;
            if rel >= 0 && rel % PXB == 2 && (rel / PXB) % WL_REP_EVERY == WL_REP_EVERY - 1 {
                b.rep(x, C, zb, "west", 1);
            } else {
                b.wn(x, C, zb, &wl);
            }
        }
        for bit in 0..bits {
            if data[r as usize] >> bit & 1 == 0 {
                continue;
            }
            let xh = x0 + PXB * bit;
            b.rep(xh, C, zb + 1, "north", 1);
            b.solid(xh, C, zb + 2);
            b.wn(xh, C - 1, zb + 2, &format!("bl{}", bit));
        }
    }

    // ---- bit lines and outputs (south face)
    let zs = z_end + 1;
    let depth = zs + 2;
    for bit in 0..bits {
        let x = x0 + PXB * bit + 1;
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
        b.rep(x, C - 2, zs, "north", 1);
        b.wn(x, C - 2, zs + 1, &format!("o:D[{}]", bit));
        ports.push(mem::out_port_at(&format!("D[{}]", bit), x, depth - 1));
    }

    let width = x_last + 2;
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
pub fn sta(abits: i32, bits: i32, tier: i32) -> anyhow::Result<mem::RfTiming> {
    let words = 1usize << abits;
    let ones = vec![u64::MAX; words];
    let (def, meta) = rom(&RomSpec { abits, bits, tier }, &ones);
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
/// every one-hot and its complement) are applied exactly `setup` rt before
/// the rise and replaced by their complement exactly `hold` rt after it;
/// the clock is high `min_high` rt. The outputs must not move while C is
/// high and must hold the addressed word from `access` rt after the fall.
/// Returns the worst measured access.
pub fn spot_check(abits: i32, bits: i32, tier: i32, t: &mem::RfTiming) -> anyhow::Result<i32> {
    use crate::sim::clocked::{Backend, Engine};
    let words = 1usize << abits;
    let data = spot_data(words, bits as usize);
    let (def, _) = rom(&RomSpec { abits, bits, tier }, &data);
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
pub fn timing(abits: i32, bits: i32, tier: i32) -> anyhow::Result<mem::RfTiming> {
    let key = format!("rom-v{}-{}x{}-t{}", GEOMETRY_VERSION, 1 << abits, bits, tier);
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
    let t = sta(abits, bits, tier)?;
    let worst = spot_check(abits, bits, tier, &t)?;
    log::info!(
        "macro timing {}: STA access {} setup {} hold {} min high {}; redpiler spot check worst access {} rt ({:.1}s)",
        key, t.access, t.setup, t.hold, t.min_high, worst, t0.elapsed().as_secs_f64()
    );
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&file, format!("{} {} {} {}\n", t.access, t.setup, t.hold, t.min_high));
    Ok(t)
}
