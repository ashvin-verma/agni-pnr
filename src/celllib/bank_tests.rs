//! MCHPRS proofs of the tape bank (`bank.rs`). Run with `--nocapture` for
//! the `BANK|...` lines quoted in docs/dense_rom.md.

use super::bank::*;
use super::wave_tests::bbox;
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

fn spec(bits: i32, slots: i32, stacks: i32, planes: i32, latency: i32, tier: i32) -> BankSpec {
    BankSpec { bits, slots, stacks, planes, latency, tier, early: false }
}

/// The same with the fast line to the output row (`macros.tape_out: early`).
fn early(s: BankSpec) -> BankSpec {
    BankSpec { early: true, ..s }
}

fn contents(spec: &BankSpec, kind: &str) -> Vec<u64> {
    let m = mask(spec.bits);
    let mut r = Xs(0x9E37_79B9_7F4A_7C15 ^ spec.words() as u64);
    (0..spec.words())
        .map(|a| match kind {
            "random" => r.next() & m,
            // ternary weights, 2 bits each (00 = 0, 01 = +1, 11 = -1), 40% zero
            "ternary" => (0..(spec.bits + 1) / 2).fold(0, |v, i| v | [0, 0, 0, 0, 1, 1, 1, 3, 3, 3][(r.next() >> 9) as usize % 10] << (2 * i)) & m,
            "ones" => m,
            "zeros" => 0,
            "lone1" => 1u64 << (a as i32 % spec.bits),
            "lone0" => m ^ 1u64 << (a as i32 % spec.bits),
            "checker" => if a % 2 == 0 { 0x5555_5555_5555_5555 & m } else { 0xAAAA_AAAA_AAAA_AAAA & m },
            _ => panic!("{}", kind),
        })
        .collect()
}

fn name(s: &BankSpec) -> String {
    format!(
        "{}x{} (slots {}, stacks {}, planes {}, latency {}{}, tier {})",
        s.words(), s.bits, s.slots, s.stacks, s.planes, s.latency, if s.early { " early" } else { "" }, s.tier
    )
}

/// Every address, a hold and a rewind (`proof_ops`) at the raw floor, both
/// rows looked at every rt; the numbers seen are inside the claimed windows.
fn prove(s: &BankSpec, kind: &str, backend: Backend) -> Run {
    let data = contents(s, kind);
    let (def, meta, info) = build(s, &data);
    let t = timing_of(&def, &meta, &info).unwrap_or_else(|e| panic!("{}: {:#}", name(s), e));
    let ops = proof_ops(s);
    let period = proof_period(&t);
    let r = run(&def, &meta, &info, &t, backend, &ops, period, Look::EveryRt).unwrap_or_else(|e| panic!("{}: {:#}", name(s), e));
    println!(
        "BANK|proof|{}|{}|{:?}|period {} rt|{} clocks, {} wrong|first row changes {:?} (claimed {}..{})|D changes {:?} (claimed {}..{})|ticks per rt max {} (bound {}), {} per clock|{:.1}s{}",
        name(s), kind, backend, period, r.clocks, r.wrong,
        r.row1.unwrap_or_default(), t.row1_min, t.row1_ready, r.d.unwrap_or_default(), t.d_min, t.rf.access,
        r.ticks, t.tick_peak, r.ticks_sum / r.clocks as u64, r.secs,
        r.first.as_ref().map_or(String::new(), |m| format!("|{}", m))
    );
    if r.wrong == 0 {
        if let Some((lo, hi)) = r.row1 {
            assert!(lo >= t.row1_min && hi <= t.row1_ready, "{}: first row window", name(s));
        }
        if let Some((lo, hi)) = r.d {
            assert!(lo >= t.d_min && hi <= t.rf.access, "{}: D window", name(s));
        }
        assert!(r.ticks as u32 <= t.tick_peak, "{}: {} ticks in one rt, bound {}", name(s), r.ticks, t.tick_peak);
    }
    r
}

const KINDS: [&str; 7] = ["random", "ternary", "ones", "zeros", "lone1", "lone0", "checker"];

fn small() -> Vec<BankSpec> {
    vec![
        spec(4, 16, 1, 1, 2, 0),
        spec(4, 16, 2, 2, 1, 0),
        spec(3, 16, 2, 3, 2, 0),
        spec(5, 16, 4, 2, 2, 0),
        spec(4, 32, 2, 2, 2, 0),
        spec(3, 16, 2, 7, 2, 0),
        spec(3, 32, 1, 7, 2, 0),
        // more than 8 bits: the fast lock line has repeaters, bits lag by different rt
        early(spec(11, 16, 2, 3, 2, 0)),
        early(spec(6, 32, 4, 2, 2, 0)),
    ]
}

/// Small shapes of every kind, all contents, every rt; the interpreted
/// engine on the first three with the busiest contents.
#[test]
fn bank_small() {
    let mut bad = 0;
    for (i, s) in small().iter().enumerate() {
        for kind in KINDS {
            bad += prove(s, kind, Backend::Redpiler).wrong;
        }
        if i < 3 {
            bad += prove(s, "checker", Backend::Interp).wrong;
        }
    }
    assert_eq!(bad, 0, "see the BANK|proof lines");
}

#[test]
#[ignore = "every small shape and content on the interpreted engine: 5 minutes"]
fn bank_small_interp() {
    let bad: usize = small().iter().flat_map(|s| KINDS.iter().map(move |k| prove(s, k, Backend::Interp).wrong)).sum();
    assert_eq!(bad, 0, "see the BANK|proof lines");
}

/// The contents can be read off the blocks (`BankMeta::cell`): what
/// `--break-mem` breaks and what a reader of the schematic sees.
#[test]
fn bank_contents_are_in_the_blocks() {
    for s in [spec(5, 16, 4, 3, 2, 8), spec(3, 32, 2, 7, 1, 0)] {
        let data = contents(&s, "random");
        let (def, meta, _) = build(&s, &data);
        let at: std::collections::HashMap<_, _> = def.blocks.iter().map(|b| (b.pos, b.block.as_str())).collect();
        for (w, v) in data.iter().enumerate() {
            for b in 0..s.bits as usize {
                let block = at[&meta.cell(w, b).unwrap()];
                assert_eq!(block.contains("sandstone"), v >> b & 1 == 1, "{} word {} bit {}: {}", name(&s), w, b, block);
                assert!(block.contains("sandstone") || block.contains("repeater"), "{}", block);
            }
        }
        assert!(meta.cell(s.words(), 0).is_none() && meta.cell(0, s.bits as usize).is_none());
    }
}

/// Below the pin layer, with the risers.
#[test]
fn bank_tier() {
    let mut bad = 0;
    for s in [spec(4, 16, 2, 3, 2, 8), spec(4, 16, 2, 3, 1, 8), early(spec(9, 16, 2, 3, 2, 8))] {
        for backend in [Backend::Interp, Backend::Redpiler] {
            bad += prove(&s, "random", backend).wrong;
        }
    }
    assert_eq!(bad, 0);
}

/// Where the inner path really fails: wrong clocks at periods around the
/// generator's floor (which carries `GUARD` rt), on contents whose last
/// slots differ from word to word.
fn sweep(s: &BankSpec, kind: &str, offs: &[i32]) -> Vec<(i32, usize)> {
    let data = contents(s, kind);
    let (def, meta, info) = build(s, &data);
    let t = timing_of(&def, &meta, &info).unwrap();
    let ops = proof_ops(s);
    offs.iter()
        .map(|&o| (o, run(&def, &meta, &info, &t, Backend::Redpiler, &ops, t.period_floor + o, Look::Ends).unwrap().wrong))
        .collect()
}

#[test]
fn bank_floor_sweep() {
    for s in [spec(3, 16, 2, 3, 2, 0), spec(4, 32, 2, 2, 2, 0), early(spec(11, 16, 2, 3, 2, 0))] {
        let r = sweep(&s, "checker", &[-9, -8, -7, -6, -5, -4, -3, -2, 0, 40]);
        println!("BANK|floor|{}|floor {} rt|offset:wrong clocks {:?}", name(&s), floor_of(&s), r);
        for (o, wrong) in r {
            if o >= -4 {
                assert_eq!(wrong, 0, "{} at floor {:+}", name(&s), o);
            }
        }
    }
}

/// The built numbers of the useful shapes (no simulation). ROM tier 8.
#[test]
fn bank_shapes() {
    for (bits, slots, stacks, planes, latency) in [
        (32, 32, 16, 7, -2i32),
        (32, 32, 8, 7, -2),
        (32, 32, 32, 7, -2),
        (64, 32, 16, 7, -2),
        (32, 32, 16, 7, 2),
        (32, 16, 32, 7, 2),
        (32, 32, 8, 7, 2),
        (32, 16, 16, 7, 2),
        (32, 32, 32, 7, 2),
        (64, 32, 16, 7, 2),
        (64, 32, 8, 7, 2),
        (32, 32, 16, 4, 2),
        (32, 16, 16, 7, 1),
        (32, 16, 8, 7, 1),
    ] {
        for tier in [0, 8] {
            // -2: LATENCY 2 with the fast line
            let s = BankSpec { early: latency < 0, ..spec(bits, slots, stacks, planes, latency.abs(), tier) };
            let data = contents(&s, "ternary");
            let (def, meta, info) = build(&s, &data);
            let t = timing_of(&def, &meta, &info).unwrap();
            let (w, h, d) = bbox(&def.blocks);
            assert!(w <= def.width as i64 && d <= def.depth as i64 && h == def.height as i64);
            if s.latency == 2 {
                assert_eq!(t.period_floor, floor_of(&s));
            }
            let nb = (s.words() as i64) * bits as i64;
            println!(
                "BANK|shape|{}|tw {} pad {} trim {}|bits {}|box {}x{}x{}|{:.2} blocks3 per bit|placed {} ({:.2} per bit)|head {} rows|access {} setup {} hold {} high {}|d_min {}|first row {}..{}|output row open {}..{}, hold {}|floor {} raw, x 1.10 = {}|ticks per game tick <= {}",
                name(&s), info.tw, info.pad, info.trim, nb, w, h, d, (w * h * d) as f64 / nb as f64, def.blocks.len(), def.blocks.len() as f64 / nb as f64, info.z_head,
                t.rf.access, t.rf.setup, t.rf.hold, t.rf.min_high, t.d_min, t.row1_min, t.row1_ready, t.out_open, t.out_close, t.out_hold,
                t.period_floor, (t.period_floor as f64 * 1.10).ceil(), t.tick_peak
            );
        }
    }
}

/// The default bank: 32 bits x 3,584 words, 7 planes x 16 stacks x 32 slots,
/// LATENCY 2, on the macro tier: every word, hold and rewind, every rt.
#[test]
#[ignore = "4,300 clocks of a 114,688-bit bank per run"]
fn bank_default_redpiler() {
    let s = spec(32, 32, 16, 7, 2, 8);
    let bad = prove(&s, "random", Backend::Redpiler).wrong + prove(&s, "ternary", Backend::Redpiler).wrong;
    assert_eq!(bad, 0);
}

#[test]
#[ignore = "the same on the interpreted engine"]
fn bank_default_interp() {
    assert_eq!(prove(&spec(32, 32, 16, 7, 2, 8), "random", Backend::Interp).wrong, 0);
}

/// Events of the default bank: scheduled ticks per clock (what a read costs,
/// and what a clock without one costs) and the most in one rt, interpreted.
#[test]
#[ignore = "400 clocks of the default bank per contents, interpreted"]
fn bank_default_events() {
    let s = spec(32, 32, 16, 7, 2, 8);
    for kind in ["random", "ternary"] {
        let data = contents(&s, kind);
        let (def, meta, info) = build(&s, &data);
        let t = timing_of(&def, &meta, &info).unwrap();
        let mut ops: Vec<(bool, u64)> = proof_ops(&s).into_iter().take(300).collect();
        let reads = run(&def, &meta, &info, &t, Backend::Interp, &ops, t.period_floor, Look::Ends).unwrap();
        ops.iter_mut().for_each(|o| o.0 = false);
        ops.truncate(100);
        let idle = run(&def, &meta, &info, &t, Backend::Interp, &ops, t.period_floor, Look::Ends).unwrap();
        println!(
            "BANK|events|{}|{}|{} scheduled ticks per read clock, {} per clock without a read|most in one rt {} (bound {})|{} wrong",
            name(&s), kind, reads.ticks_sum / reads.clocks as u64, idle.ticks_sum / idle.clocks as u64, reads.ticks, t.tick_peak, reads.wrong + idle.wrong
        );
        assert_eq!(reads.wrong + idle.wrong, 0);
        assert!(reads.ticks as u32 <= t.tick_peak);
    }
}

/// The same bank and half of it with the fast line to the output row.
#[test]
#[ignore = "4,300 and 2,200 clocks per run"]
fn bank_default_early() {
    let bad: usize = [early(spec(32, 32, 16, 7, 2, 8)), early(spec(32, 32, 8, 7, 2, 8))].iter().map(|s| prove(s, "random", Backend::Redpiler).wrong).sum();
    assert_eq!(bad, 0);
}

/// The LATENCY 1 shape: 32 bits x 1,792 words, 16 slots, no output row.
#[test]
#[ignore = "2,200 clocks of a 57,344-bit bank per run"]
fn bank_latency1() {
    let s = spec(32, 16, 16, 7, 1, 8);
    let bad = prove(&s, "random", Backend::Redpiler).wrong + prove(&s, "random", Backend::Interp).wrong;
    assert_eq!(bad, 0);
}

/// Where the default bank's inner path fails.
#[test]
#[ignore = "4,300 clocks per period"]
fn bank_default_floor() {
    let s = spec(32, 32, 16, 7, 2, 8);
    let r = sweep(&s, "checker", &[-6, -5, -4, 0]);
    println!("BANK|floor|{}|floor {} rt|offset:wrong clocks {:?}", name(&s), floor_of(&s), r);
    assert!(r.iter().all(|&(o, w)| o < -4 || w == 0), "{:?}", r);
}
