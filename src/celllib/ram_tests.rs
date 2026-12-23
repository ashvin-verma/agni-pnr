//! MCHPRS proofs of the RAM macro (`ram.rs`).

use super::ram::*;
use super::{PortDirection, Pos3};
use crate::sim::clocked::Backend;

struct Xs(u64);
impl Xs {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn mask(bits: i32) -> u64 {
    if bits == 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

fn spec(abits: i32, bits: i32, planes: i32) -> RamSpec {
    RamSpec { abits, bits, planes, tier: RAM_TIER_D }
}

/// Tier geometry: pins at y 0 on the north / south faces, the body under
/// the logic, the lowest plane where `body_depth` says, no shorted nets
/// (`Builder::check_nets` runs inside `ram`), pin strengths reachable.
#[test]
fn ram_geometry() {
    for (ab, bits, pl) in [(3, 4, 0), (4, 4, 1), (4, 4, 2), (5, 8, 3), (6, 32, 1), (8, 32, 3), (8, 64, 4)] {
        let (def, meta) = ram(&spec(ab, bits, pl));
        for p in &def.ports {
            assert_eq!(p.position.y, 0);
            let z = if p.direction == PortDirection::Input { 0 } else { def.depth - 1 };
            assert_eq!(p.position.z, z, "{}", p.name);
            if p.direction == PortDirection::Input {
                let s = super::input_min_strength(&def.blocks, p.position);
                assert!(s <= 8, "pin {} needs strength {}", p.name, s);
            }
        }
        let (mut lo, mut hi) = (Pos3::new(i32::MAX, i32::MAX, i32::MAX), Pos3::new(i32::MIN, i32::MIN, i32::MIN));
        for b in &def.blocks {
            lo = Pos3::new(lo.x.min(b.pos.x), lo.y.min(b.pos.y), lo.z.min(b.pos.z));
            hi = Pos3::new(hi.x.max(b.pos.x), hi.y.max(b.pos.y), hi.z.max(b.pos.z));
        }
        // lowest plane: components at -body_depth + 2, its column supports 3 below
        assert_eq!(lo.y, -(body_depth(pl) + 1), "{}x{} planes {}", 1 << ab, bits, 1 << pl);
        assert!(lo.x >= 0 && lo.z >= 0 && hi.x < def.width && hi.z < def.depth);
        assert_eq!(meta.store.len(), 1 << ab);
        let keep = super::mem::logic_keepout(&def);
        assert_eq!(keep.len(), 2, "two riser strips");
        let kbit = (bits as f64) * (1 << ab) as f64;
        println!(
            "RAM {}x{} in {} planes: {} x {} x {} (x, y, z), {} blocks = {:.1} per bit, footprint {:.1} blocks^2 per bit, box {:.0} blocks^3 per bit",
            1 << ab, bits, 1 << pl, def.width, hi.y - lo.y + 1, def.depth, def.blocks.len(),
            def.blocks.len() as f64 / kbit, (def.width * def.depth) as f64 / kbit,
            (def.width * def.depth * (hi.y - lo.y + 1)) as f64 / kbit
        );
    }
}

fn timing_check(abits: i32, bits: i32, planes: i32) {
    let d = sta_detail(abits, bits, planes, RAM_TIER_D).unwrap();
    let t = d.timing;
    let t0 = std::time::Instant::now();
    let worst = spot_check(abits, bits, planes, RAM_TIER_D, &t).unwrap();
    println!(
        "RAM {}x{} in {} planes: STA access {} (read {}, write-through {}) setup {} hold {} min high {} min low {}, clock {}..{}, window opens {} rt after the address; redpiler worst access {} ({} cycles, {:.1}s)",
        1 << abits, bits, 1 << planes, t.access, d.read, d.write_through, t.setup, t.hold, t.min_high, d.min_low, d.clk.0, d.clk.1,
        d.open_margin, worst, spot_ops(abits, bits, planes).len(), t0.elapsed().as_secs_f64()
    );
    assert!(worst <= t.access);
}

/// Static timing from the blocks, checked in redpiler at its own corners.
#[test]
fn ram_timing_8x4() {
    timing_check(3, 4, 0);
}

#[test]
fn ram_timing_16x4_planes() {
    timing_check(4, 4, 1);
    timing_check(4, 4, 2);
}

#[test]
fn ram_timing_32x8_p8() {
    timing_check(5, 8, 3);
}

#[test]
#[ignore] // ~1 min
fn ram_timing_64x32() {
    timing_check(6, 32, 1);
}

#[test]
#[ignore] // minutes
fn ram_timing_128x32() {
    timing_check(7, 32, 1);
}

#[test]
#[ignore] // minutes
fn ram_timing_1024x32() {
    timing_check(10, 32, 4);
}

/// Write-then-read of every cell with both checkerboards and their
/// complements, every storage bit compared after every cycle (so a write
/// that disturbs any other word fails), the word being written read at the
/// same edge (new data), on both engines.
fn every_cell(abits: i32, bits: i32, planes: i32, backend: Backend) {
    let t = sta(abits, bits, planes, RAM_TIER_D).unwrap();
    let mut bench = Bench::new(&spec(abits, bits, planes), &t, backend).unwrap();
    let words = 1u64 << abits;
    let m = mask(bits);
    let pat = |w: u64, k: u64| -> u64 {
        let base = if (w + k) % 2 == 0 { 0x5555_5555_5555_5555u64 } else { 0xAAAA_AAAA_AAAA_AAAAu64 };
        let base = if k >= 2 { !base } else { base };
        (base ^ (w.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 7)) & m
    };
    for k in 0..4u64 {
        // ascending, then descending, with the read on the written word
        for i in 0..words {
            let w = if k % 2 == 0 { i } else { words - 1 - i };
            let got = bench.cycle(&Op { we: true, wa: w, wd: pat(w, k), ra: w }).unwrap();
            assert_eq!(got, pat(w, k), "read during write of word {}", w);
        }
        // read everything back while a blocked write aims at the word read
        for w in 0..words {
            let got = bench.cycle(&Op { we: false, wa: w, wd: !pat(w, k) & m, ra: w }).unwrap();
            assert_eq!(got, pat(w, k));
        }
    }
    println!(
        "RAM {}x{} in {} planes ({:?}): {} cycles, every cell written 4 times, {} storage bits compared per cycle, worst access {} (STA {})",
        words, bits, 1 << planes, backend_name(backend), bench.cycles(), words * bits as u64, bench.worst_access, t.access
    );
}

fn backend_name(b: Backend) -> &'static str {
    match b {
        Backend::Interp => "interpreted",
        Backend::Redpiler => "redpiler",
    }
}

#[test]
fn ram_every_cell_8x4() {
    every_cell(3, 4, 0, Backend::Interp);
    every_cell(3, 4, 0, Backend::Redpiler);
}

#[test]
fn ram_every_cell_16x4_planes() {
    every_cell(4, 4, 1, Backend::Redpiler);
    every_cell(4, 4, 2, Backend::Interp);
    every_cell(4, 4, 2, Backend::Redpiler);
}

#[test]
#[ignore] // ~1 min
fn ram_every_cell_64x8_p8() {
    every_cell(6, 8, 3, Backend::Redpiler);
}

/// Random traffic at the STA timing: any mix of writes, blocked writes and
/// reads, the read address often on or next to the write address.
fn random_ops(abits: i32, bits: i32, planes: i32, cycles: usize, seed: u64) {
    let t = sta(abits, bits, planes, RAM_TIER_D).unwrap();
    let mut bench = Bench::new(&spec(abits, bits, planes), &t, Backend::Redpiler).unwrap();
    let (am, m) = ((1u64 << abits) - 1, mask(bits));
    let mut r = Xs(seed);
    for _ in 0..cycles {
        let wa = r.next() & am;
        let ra = match r.next() % 4 {
            0 => wa,
            1 => wa ^ 1,
            _ => r.next() & am,
        };
        bench.cycle(&Op { we: r.next() % 3 != 0, wa, wd: r.next() & m, ra }).unwrap();
    }
    println!("RAM {}x{} in {} planes: {} random cycles OK, worst access {} (STA {})", 1 << abits, bits, 1 << planes, cycles, bench.worst_access, t.access);
}

#[test]
fn ram_random_16x4() {
    random_ops(4, 4, 1, 300, 0x5EED_0001);
    random_ops(4, 4, 2, 300, 0x5EED_0002);
}

#[test]
#[ignore] // ~1 min
fn ram_random_64x32() {
    random_ops(6, 32, 1, 400, 0x5EED_0003);
}

/// Unselected words hold: fill the memory, then many clocks with WE low
/// (and others writing one word over and over) while both addresses and
/// the data wander; every storage bit is compared after every cycle.
#[test]
fn ram_hold_many_clocks() {
    for (ab, bits, pl) in [(4, 4, 1), (4, 4, 2)] {
        let t = sta(ab, bits, pl, RAM_TIER_D).unwrap();
        let mut bench = Bench::new(&spec(ab, bits, pl), &t, Backend::Redpiler).unwrap();
        let (am, m) = ((1u64 << ab) - 1, mask(bits));
        let mut r = Xs(0xC0FFEE ^ pl as u64);
        for w in 0..=am {
            bench.cycle(&Op { we: true, wa: w, wd: r.next() & m, ra: w }).unwrap();
        }
        for k in 0..400 {
            // every fourth clock rewrites word 5 (all ones / all zeros in turn)
            let hit = k % 4 == 3;
            let op = Op { we: hit, wa: if hit { 5 } else { r.next() & am }, wd: if hit && k % 8 == 3 { m } else if hit { 0 } else { r.next() & m }, ra: r.next() & am };
            bench.cycle(&op).unwrap();
        }
        println!("RAM {}x{} in {} planes: contents held over 400 clocks", 1 << ab, bits, 1 << pl);
    }
}

/// The spot check must catch a timing that is too optimistic.
#[test]
fn ram_spot_check_rejects_bad_timing() {
    for pl in [0, 1] {
        let t = sta(4, 4, pl, RAM_TIER_D).unwrap();
        let mut a = t;
        a.access /= 2;
        assert!(spot_check(4, 4, pl, RAM_TIER_D, &a).is_err(), "half the access must fail");
        let mut h = t;
        h.hold = 0; // inputs replaced at the rise, inside the real hold window
        assert!(spot_check(4, 4, pl, RAM_TIER_D, &h).is_err(), "hold 0 must fail");
        let mut m = t;
        m.min_high = 8; // the clock falls before the write window has closed
        assert!(spot_check(4, 4, pl, RAM_TIER_D, &m).is_err(), "a short high time must fail");
    }
}

/// How much of the STA min high is margin: the shortest clock high time at
/// which the spot check still passes (other numbers from STA).
#[test]
#[ignore]
fn ram_min_high_sweep() {
    for (ab, bits, pl) in [(4, 4, 1), (5, 8, 1), (6, 32, 1)] {
        let t = sta(ab, bits, pl, RAM_TIER_D).unwrap();
        let mut lowest = t.min_high;
        for h in (t.hold.max(1)..=t.min_high).rev() {
            let mut x = t;
            x.min_high = h;
            if spot_check(ab, bits, pl, RAM_TIER_D, &x).is_err() {
                break;
            }
            lowest = h;
        }
        println!("RAM {}x{} in {} planes: STA min high {}, the spot check passes down to {}", 1 << ab, bits, 1 << pl, t.min_high, lowest);
    }
}

/// Shapes for docs/ram_macro.md: size, blocks and STA timing against depth,
/// width and plane count (no engine run). Up to about 3.5 M blocks a shape.
#[test]
#[ignore]
fn ram_sweep() {
    let mut v = Vec::new();
    for ab in 5..=9 {
        for pl in 0..=4 {
            v.push((ab, 32, pl));
        }
    }
    v.extend([(10, 32, 3), (10, 32, 4), (8, 64, 2), (8, 64, 3)]);
    sweep(&v);
}

/// 1024 x 64 (about 6 M blocks: about 3 GB while it is built).
#[test]
#[ignore]
fn ram_sweep_1024x64() {
    sweep(&[(10, 64, 4)]);
}

/// 4096 words (about 10 M blocks and more per shape: several GB).
#[test]
#[ignore]
fn ram_sweep_4096() {
    sweep(&[(12, 32, 4), (12, 64, 4)]);
}

fn sweep(shapes: &[(i32, i32, i32)]) {
    println!("| words x bits | planes | rows per plane | x | y | z | blocks | blocks per bit | footprint per bit | box per bit | access | read | write-through | setup | hold | min high |");
    for &(ab, bits, pl) in shapes {
        {
            if pl >= ab || (1 << ab >> pl) > 256 || (1 << ab >> pl) < 16 {
                continue;
            }
            // sizes first, in a scope of their own: the blocks of a large
            // shape are freed before the STA builds its copy
            let (width, depth, n, h) = {
                let (def, _) = ram(&spec(ab, bits, pl));
                let lo = def.blocks.iter().map(|b| b.pos.y).min().unwrap();
                (def.width, def.depth, def.blocks.len(), 1 - lo)
            };
            let kbit = (bits as f64) * (1 << ab) as f64;
            let size = format!(
                "| {} x {} | {} | {} | {} | {} | {} | {} | {:.1} | {:.1} | {:.0} |",
                1 << ab, bits, 1 << pl, 1 << ab >> pl, width, h, depth, n,
                n as f64 / kbit, (width * depth) as f64 / kbit, (width as f64 * depth as f64 * h as f64) / kbit,
            );
            // a shape the STA rejects keeps its row, with the reason
            match sta_detail(ab, bits, pl, RAM_TIER_D) {
                Ok(d) => println!(
                    "{} {} | {} | {} | {} | {} | {} |",
                    size, d.timing.access, d.read, d.write_through, d.timing.setup, d.timing.hold, d.timing.min_high
                ),
                Err(e) => println!("{} rejected: {} |", size, e),
            }
        }
    }
}
