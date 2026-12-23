//! MCHPRS proofs of the shift loop macro (`shift.rs`).

use super::shift::*;
use super::{PortDirection, Pos3};
use crate::sim::clocked::Backend;

const BOTH: [Backend; 2] = [Backend::Interp, Backend::Redpiler];

fn built(spec: &ShiftSpec) -> (super::CellDef, ShiftMeta, ShiftTiming, Activity) {
    let (def, meta) = shift(spec);
    let (t, a) = sta(&def, &meta, TICK_BUDGET).unwrap_or_else(|e| panic!("{:?}: {:#}", spec, e));
    (def, meta, t, a)
}

fn describe(spec: &ShiftSpec, def: &super::CellDef, t: &ShiftTiming, a: &Activity) -> String {
    let bits = (spec.bits * spec.len) as f64;
    format!(
        "SHIFT {}x{} in {} layers, seg {}: {} x {} x {} (x, y, z), {} blocks = {:.1} per bit, box {:.1} blocks^3 per bit; access {} D setup {} hold {} ADV setup {} hold {} high {} low {} settle {}, rails {}..{}, race slack {}, peak {} ticks (plateau {}), {} per advance",
        spec.len, spec.bits, spec.layers, spec.seg, def.width, def.height, def.depth, def.blocks.len(),
        def.blocks.len() as f64 / bits, (def.width * def.height * def.depth) as f64 / bits,
        t.rf.access, t.rf.setup, t.rf.hold, t.adv.0, t.adv.1, t.rf.min_high, t.min_low, t.settle, t.rail.0, t.rail.1,
        t.race_slack, t.peak, a.plateau(), a.total()
    )
}

/// Geometry of many shapes: pins on the two faces at y 0, the box `size`
/// promises, no shorts (`Builder::check_nets` runs in `shift`), pin strengths,
/// two riser strips in the logic tier, every stage present once; the static
/// timing passes and its tick profile equals the formula's.
#[test]
fn shift_geometry() {
    let mut shapes = Vec::new();
    for layers in 1..=MAX_LAYERS {
        for (bits, len) in [(1, 16), (2, 15), (4, 23), (9, 37)] {
            shapes.push(ShiftSpec::new(bits, len, layers, [1, 2, 4, 8][(layers + bits) as usize % 4]));
        }
    }
    shapes.push(ShiftSpec::new(32, 64, 3, 8));
    shapes.push(ShiftSpec::new(3, 100, 1, 8));
    for spec in &shapes {
        let (def, meta, t, a) = built(spec);
        for p in &def.ports {
            assert_eq!(p.position.y, 0);
            let z = if p.direction == PortDirection::Input { 0 } else { def.depth - 1 };
            assert_eq!(p.position.z, z, "{}", p.name);
            if p.direction == PortDirection::Input {
                assert_eq!(super::input_min_strength(&def.blocks, p.position), 1, "{}", p.name);
            }
        }
        let (mut lo, mut hi) = (Pos3::new(i32::MAX, i32::MAX, i32::MAX), Pos3::new(i32::MIN, i32::MIN, i32::MIN));
        for b in &def.blocks {
            lo = Pos3::new(lo.x.min(b.pos.x), lo.y.min(b.pos.y), lo.z.min(b.pos.z));
            hi = Pos3::new(hi.x.max(b.pos.x), hi.y.max(b.pos.y), hi.z.max(b.pos.z));
        }
        assert!(lo.x >= 1 && lo.z >= 0 && hi.x < def.width && hi.z < def.depth, "{:?} {:?} {:?}", spec, lo, hi);
        assert_eq!((hi.y - lo.y + 1, lo.y), (def.height, -body_depth(spec.layers) - 1));
        assert_eq!(size(spec), Some((def.width, def.height, def.depth)));
        assert_eq!(super::mem::logic_keepout(&def).len(), 2, "two riser strips");
        assert_eq!(meta.store.len(), spec.len as usize);
        let mut all: Vec<Pos3> = meta.store.iter().flatten().copied().collect();
        all.sort_by_key(|p| (p.x, p.y, p.z));
        all.dedup();
        assert_eq!(all.len(), (spec.bits * spec.len) as usize);
        assert_eq!(activity(spec), a, "{:?}", spec);
        println!("{}", describe(spec, &def, &t, &a));
    }
}

#[test]
fn shift_passes() {
    for len in 1..200 {
        for layers in 1..=MAX_LAYERS {
            if let Some((h, l)) = passes(len, layers) {
                assert_eq!(h.len() as i32, layers - 1);
                assert_eq!(2 * h.iter().sum::<i32>() + l, len);
                assert!(l >= 1 && h.iter().all(|&x| x >= 1));
            } else {
                assert!(len < 4 * layers, "{} words in {} layers", len, layers);
            }
        }
    }
}

/// Random words with random stops: runs of back-to-back advances, single
/// steps, and stops of 1 to 40 clocks with D wandering, for `clocks` clocks
/// after the loop has been filled once.
fn random_run(b: &mut Bench, seed: u64, clocks: usize) -> anyhow::Result<()> {
    let mut r = Xs(seed);
    let (mut left, mut adv) = (b.spec.len as usize + 3, true);
    for _ in 0..clocks + b.spec.len as usize {
        if left == 0 {
            adv = !adv;
            let x = r.next();
            left = match (adv, x % 4) {
                (true, 0) => 1,
                (true, _) => 1 + (x >> 8) as usize % (2 * b.spec.len as usize),
                (false, 0) => 1 + (x >> 8) as usize % 40,
                (false, _) => 1 + (x >> 8) as usize % 3,
            };
        }
        left -= 1;
        let d = match r.next() % 8 {
            0 => 0,
            1 => u64::MAX,
            2 => 0x5555_5555_5555_5555,
            3 => 0xAAAA_AAAA_AAAA_AAAA,
            _ => r.next(),
        };
        b.cycle(adv, d)?;
    }
    Ok(())
}

/// The interpreted engine as close to the game as the fork gets, with every
/// group of ticks that share a tick and a priority run in both orders
/// (`Race`): the outcome must not depend on it.
fn vanilla(b: &mut Bench) {
    b.eng.mc.world.redstone.parity = mchprs_world::Parity::VANILLA;
    b.eng.mc.world.redstone.check_races = true;
}

/// Every stage and bit of small shapes at exactly the static timing, every
/// stored word compared after every clock, on both engines.
#[test]
fn shift_every_stage_small() {
    for (bits, len, layers, seg) in [(4, 8, 1, 1), (4, 16, 2, 1), (3, 13, 2, 2), (4, 15, 3, 1), (2, 16, 4, 1), (2, 40, 1, 8)] {
        let spec = ShiftSpec::new(bits, len, layers, seg);
        let (def, meta, t, a) = built(&spec);
        println!("{}", describe(&spec, &def, &t, &a));
        for be in BOTH {
            let mut b = Bench::on(&def, &meta, &spec, &t, be).unwrap();
            if be == Backend::Interp {
                vanilla(&mut b);
            }
            random_run(&mut b, 0x9E37_79B9 + bits as u64, 250).unwrap_or_else(|e| panic!("{:?} {:?}: {:#}", spec, be, e));
            assert!(b.eng.mc.races().is_empty(), "{:?}: the order of ticks matters: {:?}", spec, b.eng.mc.races()[0]);
            println!("  {:?}: {} clocks, worst access {} (static {})", be, b.cycles, b.worst_access, t.rf.access);
        }
    }
}

/// A copy of `def` with other repeater delays: `f(pos, now) -> delay`.
fn with_delays(def: &super::CellDef, f: impl Fn(Pos3, u32) -> u32) -> super::CellDef {
    let mut d = def.clone();
    for b in d.blocks.iter_mut() {
        let Some(i) = b.block.find("delay=") else { continue };
        let now: u32 = b.block[i + 6..i + 7].parse().unwrap();
        let to = f(b.pos, now);
        b.block.replace_range(i + 6..i + 7, &to.to_string());
    }
    d
}

/// One point of the window map: every word right on the interpreted engine,
/// on redpiler, and whether the interpreted engine in vanilla parity found a
/// group of ticks whose order matters.
fn window_point(def: &super::CellDef, meta: &ShiftMeta, spec: &ShiftSpec, t: &ShiftTiming, high: u64, low: u64) -> (bool, bool, bool) {
    let mut res = [false; 2];
    let mut race = false;
    for (i, be) in BOTH.into_iter().enumerate() {
        let mut b = Bench::on(def, meta, spec, t, be).unwrap();
        b.high = high;
        b.low = low;
        if be == Backend::Interp {
            vanilla(&mut b);
        }
        res[i] = random_run(&mut b, 0x1234_5678_9ABC, 60).is_ok();
        race |= !b.eng.mc.races().is_empty();
    }
    (res[0], res[1], race)
}

/// The working window of the lock timing, on a loop with a rail repeater
/// between every two stages (the largest lag at every stage), both passes and
/// both kinds of turn. Two numbers decide it: how much later rail B's locks
/// switch than rail A's in the same stage (`skew`, set here with the delays
/// of the lock repeaters and the taps), and how much later the next stage
/// south is clocked (`lag`, the delay of the rail repeaters).
///
/// Along a south pass the next latch's lock is later than this latch's by
/// skew and lag - skew in turn, along a north pass by -skew and skew - lag.
/// The rule of `sta` is that none exceeds 1. At 2 the latch's input changes in
/// the tick that locks it: whether its own tick is still scheduled depends on
/// the order, but the lock drops it either way. At 3 it is scheduled and
/// dropped. At 4 it falls into the tick of the lock and the order decides the
/// word, and above 4 a latch must fail.
#[test]
fn shift_window() {
    let spec = ShiftSpec::new(2, 15, 2, 1);
    let (def, meta, mut t, _) = built(&spec);
    let m_lock: Vec<Pos3> = meta.chain.iter().flat_map(|c| c.iter().step_by(2).map(|l| l.lock)).collect();
    let s_lock: Vec<Pos3> = meta.chain.iter().flat_map(|c| c.iter().skip(1).step_by(2).map(|l| l.lock)).collect();
    let first_z = meta.chain[0][0].at.z;
    // generous clock and pins: only the order of the locks is under test
    t.rf.access = 90;
    t.rf.setup = 14;
    t.adv.0 = 14;
    t.rf.hold = 40;
    println!("| skew of B, rt | {} |", (1..=4).map(|l| format!("lag {}", l)).collect::<Vec<_>>().join(" | "));
    println!("|---|---|---|---|---|");
    for skew in -5i32..=5 {
        let mut row = Vec::new();
        for lag in 1..=4u32 {
            let split = |s: i32| ((1 + s.clamp(0, 3)) as u32, (s - 3).clamp(0, 2) as u32); // (lock delay, more in the tap)
            let ((lb, eb), (la, ea)) = (split(skew), split(-skew));
            let d = with_delays(&def, |p, now| {
                let rail = p.y <= -6 && (p.x - 4).rem_euclid(4) == 2; // x of the rails, taps in front
                if m_lock.contains(&p) {
                    la
                } else if s_lock.contains(&p) {
                    lb
                } else if rail && p.z >= first_z {
                    lag
                } else if rail && p.z == first_z - 2 {
                    // taps at 3 rt each; the rail at x = 2 is behind one more
                    // feed-row repeater than the others and gets one less
                    match (p.x - 4).rem_euclid(8) {
                        2 => 2 + ea,
                        _ => 2 + eb - (p.x == 2) as u32,
                    }
                } else {
                    now
                }
            });
            let l = lag as i32;
            let late = [skew, l - skew, skew - l, -skew];
            let worst = late.into_iter().max().unwrap();
            let seen = lock_times(&d, &meta).unwrap().iter().flat_map(|c| c.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>()).max();
            assert_eq!(seen, Some(worst), "skew {} lag {}", skew, lag);
            let (i, r, race) = window_point(&d, &meta, &spec, &t, 40, 160);
            let cell = match (i && r, i || r, race) {
                (true, _, false) => "ok",
                (true, _, true) if worst < 4 => "ok, ticks meet",
                (true, _, true) => "ok by order",
                (false, true, _) => "engines differ",
                (false, false, _) => "FAIL",
            };
            row.push(format!("{} ({:+})", cell, worst));
            if worst <= 3 {
                assert!(i && r, "skew {} lag {}", skew, lag);
                assert!(!race || late.contains(&2), "skew {} lag {}: a race where no two ticks should meet", skew, lag);
            }
            if worst >= 5 {
                assert_eq!(cell, "FAIL", "skew {} lag {}", skew, lag);
            }
        }
        println!("| {:+} | {} |", skew, row.join(" | "));
    }
}

/// Back-to-back advances at every clock down to 1 rt high and 1 rt low: which
/// widths the latches themselves need, on both engines.
#[test]
fn shift_widths() {
    let spec = ShiftSpec::new(2, 15, 2, 1);
    let (def, meta, t, _) = built(&spec);
    let lock = (t.rf.hold - super::mem::GUARD) as u64; // both first masters lock at once
    let mut r = Xs(77);
    let words: Vec<u64> = (0..40).map(|k| if k < 15 { [1, 2, 0, 3][k % 4] } else { r.next() & 3 }).collect();
    println!("| high \\ low | {} |", (1..=8).map(|l| l.to_string()).collect::<Vec<_>>().join(" | "));
    println!("|---{}|", "|---".repeat(8));
    for high in 1..=8u64 {
        let mut row = Vec::new();
        for low in 1..=8u64 {
            let ok: Vec<bool> = BOTH
                .iter()
                .map(|&be| Bench::on(&def, &meta, &spec, &t, be).unwrap().burst(&words, lock, high, low).is_ok())
                .collect();
            row.push(match (ok[0], ok[1]) {
                (true, true) => "ok",
                (false, false) => "FAIL",
                _ => "engines differ",
            });
            // what `sta` derives before its guard
            if high as i32 >= t.rf.min_high - super::mem::GUARD && low as i32 >= t.min_low - super::mem::GUARD {
                assert_eq!(*row.last().unwrap(), "ok", "high {} low {}", high, low);
            }
        }
        println!("| {} | {} |", high, row.join(" | "));
    }
    println!("static: high >= {} and low >= {}, {} rt of guard included", t.rf.min_high, t.min_low, super::mem::GUARD);
}

/// The scheduled ticks of an advancing clock on the interpreted engine, rt by
/// rt, against the static profile: equal when every latch changes (with C high
/// until every first master is locked and D has moved on: at a shorter high the
/// first masters of the near bits wait for D). At the shortest high time, where
/// the two edges overlap most, the peak is within `ShiftTiming::peak`.
#[test]
fn shift_tick_profile() {
    for (bits, len, layers, seg) in [(4, 16, 2, 1), (8, 40, 3, 2), (24, 33, 2, 8)] {
        measure_ticks(&ShiftSpec::new(bits, len, layers, seg));
    }
}

fn measure_ticks(spec: &ShiftSpec) {
    let (def, meta, t, act) = built(spec);
    let fill = spec.len as u64 + 1;
    let mut b = Bench::switching(&def, &meta, spec, &t, fill).unwrap();
    b.check_store = false;
    let m = b.mask();
    // all ones, all zeros, ...: every latch changes at every advance. ADV
    // stays high and D takes the next word at its hold time.
    let word = |k: u64| if k % 2 == 0 { m } else { 0 };
    for k in 0..fill {
        b.cycle_with(true, word(k), Some((true, word(k + 1)))).unwrap();
    }
    for k in fill..fill + 4 {
        b.count = Some(Vec::new());
        b.check_store = k == fill + 3;
        // two clocks at the shortest high (the engines change over in the
        // first of them), then two where every latch follows at once
        let exact = k >= fill + 2;
        if exact {
            b.high = t.rf.min_high.max(t.rf.hold + 2) as u64;
        }
        b.cycle_with(true, word(k), Some((true, word(k + 1)))).unwrap();
        if k == fill {
            continue; // the clock the engines changed over in
        }
        // the D risers' repeaters (row 1, the C pin's aside) are the word's own
        let c_x = def.ports.iter().find(|p| p.name == "C").unwrap().position.x;
        let own = b.ticked.iter().filter(|p| { let r = b.rel(**p); r.z == 1 && r.y == 0 && r.x != c_x }).count();
        let mut got = b.count.clone().unwrap();
        let at = t.rf.hold as usize + 1;
        assert_eq!(own as i32, spec.bits, "D changes once per clock");
        got[at] -= own as u32;
        let mut want = act.rise.clone();
        want.resize(got.len().max(act.fall.len() + b.high as usize), 0);
        for (i, &c) in act.fall.iter().enumerate() {
            want[i + b.high as usize] += c;
        }
        got.resize(want.len(), 0);
        assert_eq!(got.iter().sum::<u32>(), want.iter().sum::<u32>(), "{:?}: ticks per advance", spec);
        if exact {
            assert_eq!(got, want, "{:?}: ticks per rt", spec);
        }
        let peak = *got.iter().max().unwrap();
        assert!(peak <= t.peak, "{} ticks, static peak {}", peak, t.peak);
        if k != fill + 2 {
            println!(
                "SHIFT {}x{} in {} layers, seg {}: {} ticks per advance measured (static {}), at most {} in one rt at high {} (static bound {}; {} with one edge alone)",
                spec.len, spec.bits, spec.layers, spec.seg, got.iter().sum::<u32>(), act.total(), peak, b.high, t.peak, act.plateau()
            );
        }
    }
}

/// A held loop is still: with ADV low, clocks and D wandering for 60 clocks,
/// nothing ticks past the clock gate and the first masters, and every word
/// stays.
#[test]
fn shift_hold_is_still() {
    let spec = ShiftSpec::new(4, 16, 2, 1);
    let (def, meta, t, _) = built(&spec);
    let mut b = Bench::on(&def, &meta, &spec, &t, Backend::Interp).unwrap();
    let mut r = Xs(5);
    for _ in 0..20 {
        let d = r.next();
        b.cycle(true, d).unwrap();
    }
    let first: Vec<Pos3> = meta.chain.iter().map(|c| c[0].at).collect();
    b.count = Some(Vec::new());
    let mut most = 0;
    for _ in 0..60 {
        let d = r.next();
        b.cycle(false, d).unwrap();
        let ticked = std::mem::take(&mut b.ticked);
        for p in &ticked {
            let q = b.rel(*p);
            let gate = q.z == 1 || q.z <= 3 && q.x < meta.gate.x || q == meta.gate_lock;
            assert!(gate || first.contains(&q), "held loop: a tick at {:?}", q);
        }
        most = most.max(ticked.len());
    }
    // and with the inputs still, only the gate's two repeaters see the clock
    let d = r.next() & b.mask();
    b.cycle_with(false, d, Some((false, d))).unwrap();
    b.cycle_with(false, d, Some((false, d))).unwrap();
    println!("held clock: at most {} ticks with ADV and D moving, {} with them still", most, b.ticked.len());
    assert_eq!(b.ticked.len(), 4, "the C riser and the lock of the ADV latch, up and down");
}

/// Negative controls: the spot check must reject a timing that is too short
/// at any pin, and a macro with one lock repeater missing.
#[test]
fn shift_spot_check_rejects() {
    let spec = ShiftSpec::new(4, 16, 2, 1);
    let (def, meta, t, _) = built(&spec);
    let ok = spot_check(&def, &meta, &spec, &t).unwrap();
    assert!(ok <= t.rf.access);
    let bad = |what: &str, f: &dyn Fn(&mut ShiftTiming)| {
        let mut x = t.clone();
        f(&mut x);
        let e = spot_check(&def, &meta, &spec, &x);
        assert!(e.is_err(), "{} was not noticed", what);
        println!("{}: {:#}", what, e.unwrap_err());
    };
    bad("access / 2", &|x| x.rf.access /= 2);
    bad("D hold 0", &|x| x.rf.hold = 0);
    bad("ADV setup 1", &|x| x.adv.0 = 1);
    bad("high 1", &|x| x.rf.min_high = 1);
    for j in [0, 7, 8, meta.chain[0].len() - 1] {
        let mut d = def.clone();
        d.blocks.retain(|b| b.pos != meta.chain[2][j].lock);
        let e = spot_check(&d, &meta, &spec, &t).expect_err("a missing lock was not noticed");
        println!("no lock at latch {}: {:#}", j, e);
    }
}

fn timing_check(spec: &ShiftSpec) {
    let t0 = std::time::Instant::now();
    let (def, meta, t, a) = built(spec);
    println!("{} (static in {:.1}s)", describe(spec, &def, &t, &a), t0.elapsed().as_secs_f64());
    let t0 = std::time::Instant::now();
    let worst = spot_check(&def, &meta, spec, &t).unwrap();
    println!("  redpiler: worst access {} (static {}), {:.1}s", worst, t.rf.access, t0.elapsed().as_secs_f64());
}

#[test]
fn shift_timing_64x8() {
    timing_check(&pick(8, 64, TICK_BUDGET, None));
}

#[test]
#[ignore] // minutes
fn shift_timing_256x32() {
    timing_check(&pick(32, 256, TICK_BUDGET, None));
}

#[test]
#[ignore] // minutes
fn shift_timing_512x64() {
    timing_check(&pick(64, 512, TICK_BUDGET, None));
}

#[test]
#[ignore] // minutes
fn shift_timing_1024x64() {
    timing_check(&pick(64, 1024, TICK_BUDGET, None));
}

#[test]
#[ignore] // minutes: one turn on redpiler, three clocks on the interpreted engine
fn shift_ticks_512x64() {
    measure_ticks(&pick(64, 512, TICK_BUDGET, None));
}

/// Size and static timing of the shapes of docs/ram_macro.md section 8.
#[test]
#[ignore]
fn shift_sweep() {
    println!("| words x bits | layers | seg | x | y | z | placed blocks | blocks per bit | box per bit | access | D hold | min high | race slack | ticks per advance | peak | of 65,536 |");
    println!("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|");
    for (len, bits) in [(16, 8), (64, 16), (128, 32), (256, 32), (512, 32), (1024, 32), (256, 64), (512, 64), (1024, 64)] {
        let spec = pick(bits, len, TICK_BUDGET, None);
        let (def, _, t, a) = built(&spec);
        let n = (len * bits) as f64;
        println!(
            "| {} x {} | {} | {} | {} | {} | {} | {} | {:.1} | {:.1} | {} | {} | {} | {} | {} | {} | {:.1}% |",
            len, bits, spec.layers, spec.seg, def.width, def.height, def.depth, def.blocks.len(), def.blocks.len() as f64 / n,
            (def.width * def.height * def.depth) as f64 / n, t.rf.access, t.rf.hold, t.rf.min_high, t.race_slack, a.total(), t.peak,
            100.0 * t.peak as f64 / 65536.0
        );
    }
}
