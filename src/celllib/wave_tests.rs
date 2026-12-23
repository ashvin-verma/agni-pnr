//! MCHPRS proofs of the wave ROM (`wave.rs`). Run with `--nocapture` for the
//! `WAVE|...` lines quoted in docs/dense_rom.md.

use super::mem::Builder;
use super::wave::*;
use super::{BlockPlacement, Pos3};
use crate::sim::clocked::{Backend, Engine};
use crate::sim::mc::McSim;
use mchprs_blocks::BlockPos;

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

/// (width, height, depth) of the bounding box of `blocks`
pub(crate) fn bbox(blocks: &[BlockPlacement]) -> (i64, i64, i64) {
    let mut lo = (i32::MAX, i32::MAX, i32::MAX);
    let mut hi = (i32::MIN, i32::MIN, i32::MIN);
    for b in blocks {
        lo = (lo.0.min(b.pos.x), lo.1.min(b.pos.y), lo.2.min(b.pos.z));
        hi = (hi.0.max(b.pos.x), hi.1.max(b.pos.y), hi.2.max(b.pos.z));
    }
    ((hi.0 - lo.0 + 1) as i64, (hi.1 - lo.1 + 1) as i64, (hi.2 - lo.2 + 1) as i64)
}

fn core_blocks(geo: &Geo, data: &[u64]) -> Vec<BlockPlacement> {
    let mut b = Builder::default();
    core(&mut b, geo, data);
    b.wn(X0 - 2, 1, geo.zh + 1, "lock0");
    b.finish()
}

/// The core (array, south periphery, plane gates, roof latches) with test
/// levers: "L" launch, "NS{p}" plane p not selected, "LK" the lock line.
struct CoreRig {
    eng: Engine,
    geo: Geo,
    origin: BlockPos,
}

impl CoreRig {
    fn new(geo: Geo, data: &[u64], backend: Backend) -> CoreRig {
        let blocks = core_blocks(&geo, data);
        let mut ins = vec![("L".to_string(), geo.launch_in()), ("LK".to_string(), Pos3::new(X0 - 2, 1, geo.zh + 1))];
        for p in 0..geo.p {
            ins.push((format!("NS{}", p), geo.nsel_in(p)));
        }
        let outs: Vec<(String, Pos3)> = (0..geo.g).map(|g| (format!("D[{}]", g), geo.dout(g))).collect();
        let origin = BlockPos::new(8, 2 * geo.p + 8, 8);
        let mc = McSim::from_blocks(&blocks, origin, &ins, &outs).unwrap();
        let mut eng = Engine::new(mc, backend).unwrap();
        eng.set_input("LK", true).unwrap();
        for p in 0..geo.p {
            eng.set_input(&format!("NS{}", p), true).unwrap();
        }
        eng.settle(200);
        CoreRig { eng, geo, origin }
    }
    fn at(&self, p: Pos3) -> BlockPos {
        BlockPos::new(self.origin.x + p.x, self.origin.y + p.y, self.origin.z + p.z)
    }
    fn level(&mut self, p: Pos3) -> bool {
        let q = self.at(p);
        self.eng.level_at(q)
    }
    fn select(&mut self, plane: i32) {
        for p in 0..self.geo.p {
            self.eng.set_input(&format!("NS{}", p), p != plane).unwrap();
        }
        let t = self.eng.now + 12;
        self.eng.advance_to(t).unwrap();
    }
    fn outputs(&mut self) -> u64 {
        (0..self.geo.g).fold(0u64, |v, g| v | (self.level(self.geo.dout(g)) as u64) << g)
    }
    fn dins(&mut self) -> u64 {
        (0..self.geo.g).fold(0u64, |v, g| v | (self.level(self.geo.din(g)) as u64) << g)
    }
    /// Launch now (a `TOKEN` rt pulse on "L"); returns the rt at which the
    /// launch ladder's base dust rises (the t = 0 of `SLOT0`). Leaves the
    /// clock `TOKEN` rt on.
    fn launch(&mut self) -> u64 {
        let t = self.eng.now;
        self.eng.set_input("L", true).unwrap();
        self.eng.advance_to(t + TOKEN as u64).unwrap();
        self.eng.set_input("L", false).unwrap();
        t + 1
    }
}

fn datasets(geo: &Geo, seed: u64) -> Vec<(&'static str, Vec<u64>)> {
    let m = mask(geo.g);
    let words = geo.words() as usize;
    let mut r = Xs(seed);
    let random: Vec<u64> = (0..words).map(|_| r.next() & m).collect();
    let ones = vec![m; words];
    let zeros = vec![0u64; words];
    // one 1 among zeros and one 0 among ones, moved through every position
    let lone1: Vec<u64> = (0..words).map(|a| 1u64 << (a as i32 % geo.g) & m).collect();
    let lone0: Vec<u64> = lone1.iter().map(|v| !v & m).collect();
    let checker: Vec<u64> = (0..words).map(|a| if a % 2 == 0 { 0x5555_5555_5555_5555 & m } else { 0xAAAA_AAAA_AAAA_AAAA & m }).collect();
    vec![("random", random), ("ones", ones), ("zeros", zeros), ("lone1", lone1), ("lone0", lone0), ("checker", checker)]
}

/// Every stored value, its neighbours and the stacked planes, by the raw
/// slot stream: for each plane, one launch; at every rt of the wave the roof
/// inputs of all groups must show exactly the word of the slot they are in
/// (from `SLOT0 + g + 3 w`, `TOKEN` rt each, so two 1s overlap by 1 rt) and
/// nothing outside; the unselected planes stay silent because all groups'
/// ladders are checked.
#[test]
fn wave_core_slots() {
    let geo = Geo { g: 5, n: 6, p: 3, zh: 2 * 6 + 1 };
    let mut bad = 0u64;
    for backend in [Backend::Interp, Backend::Redpiler] {
        let mut checks = 0u64;
        for (name, data) in datasets(&geo, 0x1234_5678_9ABC_DEF1) {
            let mut rig = CoreRig::new(geo, &data, backend);
            for plane in 0..geo.p {
                rig.select(plane);
                let t0 = rig.launch();
                let last = t0 + (SLOT0 + geo.g + 3 * 2 * geo.n + 8) as u64;
                let (mut gots, mut wants) = (Vec::new(), Vec::new());
                while rig.eng.now < last {
                    let t = rig.eng.now + 1;
                    rig.eng.advance_to(t).unwrap();
                    let rel = t as i64 - t0 as i64;
                    let got = rig.dins();
                    let mut want = 0u64;
                    for g in 0..geo.g {
                        // word w is on during [3 w, 3 w + TOKEN)
                        let s = rel - (SLOT0 + g) as i64;
                        for w in 0..2 * geo.n {
                            if s >= 3 * w as i64 && s < (3 * w + TOKEN) as i64 {
                                want |= (data[(plane * 2 * geo.n + w) as usize] >> g & 1) << g;
                            }
                        }
                    }
                    gots.push((rel, got));
                    wants.push(want);
                    checks += geo.g as u64;
                }
                let wrong = gots.iter().zip(&wants).filter(|((_, g), w)| g != *w).count() as u64;
                if wrong > 0 && bad < 6 {
                    // one line per group: the stream it showed and the one expected
                    println!("WAVE|slots|MISMATCH {:?} {} plane {}: {} rt differ; from rt {} after the launch", backend, name, plane, wrong, gots[0].0);
                    for g in 0..geo.g {
                        let s = |v: &mut dyn Iterator<Item = u64>| v.map(|x| if x >> g & 1 == 1 { '1' } else { '.' }).collect::<String>();
                        println!("  g{} got  {}", g, s(&mut gots.iter().map(|x| x.1)));
                        println!("  g{} want {}", g, s(&mut wants.iter().copied()));
                    }
                }
                bad += wrong;
                let t = rig.eng.now + 20;
                rig.eng.advance_to(t).unwrap();
                if rig.eng.pending() {
                    println!("WAVE|slots|MISMATCH {:?} {} plane {}: events left after the wave", backend, name, plane);
                    bad += 1;
                }
            }
        }
        println!(
            "WAVE|slots|{:?}|{} groups x {} rows x {} planes, 6 data sets: {} roof-input samples (word w on group g during [{} + g + 3w, +{}) rt after the launch), {} wrong so far",
            backend, geo.g, geo.n, geo.p, checks, SLOT0, TOKEN, bad
        );
    }
    assert_eq!(bad, 0, "roof-input samples differ (see the MISMATCH lines)");
}

/// The roof latches: every word of every plane is read by pulling the lock
/// line low for `LOCK_LOW` rt, `LOCK_LEAD` rt from the start of its slot; the outputs must hold
/// the previous word until then and the new word afterwards (checked every
/// rt).
#[test]
fn wave_core_latch() {
    let geo = Geo { g: 5, n: 6, p: 3, zh: 2 * 6 + 1 };
    let mut bad = 0u64;
    for backend in [Backend::Interp, Backend::Redpiler] {
        let mut reads = 0;
        for (name, data) in datasets(&geo, 0xFEED_F00D_1234_5678) {
            let mut rig = CoreRig::new(geo, &data, backend);
            let mut order: Vec<i32> = (0..geo.words()).collect();
            // every word, then every word again in a scrambled order
            let mut r = Xs(77);
            let mut more: Vec<i32> = (0..geo.words()).collect();
            for i in (1..more.len()).rev() {
                more.swap(i, (r.next() % (i as u64 + 1)) as usize);
            }
            order.extend(more);
            let mut held = rig.outputs();
            let mut plane_now = -1;
            for a in order {
                let (plane, ch, row) = geo.locate(a);
                if plane != plane_now {
                    rig.select(plane);
                    plane_now = plane;
                }
                let w = 2 * row + ch;
                let t0 = rig.launch();
                let open = t0 + (SLOT0 + LOCK_LEAD + 3 * w) as u64;
                let end = t0 + (SLOT0 + geo.g + 3 * 2 * geo.n + 12) as u64;
                let want = data[a as usize];
                let mut first: Option<String> = None;
                while rig.eng.now < end {
                    let t = rig.eng.now;
                    if t == open {
                        rig.eng.set_input("LK", false).unwrap();
                    }
                    if t == open + LOCK_LOW as u64 {
                        rig.eng.set_input("LK", true).unwrap();
                    }
                    rig.eng.advance_to(t + 1).unwrap();
                    let got = rig.outputs();
                    // group g's latch moves at open + g + 2
                    for g in 0..geo.g {
                        let bit = got >> g & 1;
                        let tg = open + g as u64;
                        let exp = if t + 1 <= tg + 1 {
                            Some(held >> g & 1)
                        } else if t + 1 >= tg + 3 {
                            Some(want >> g & 1)
                        } else {
                            None
                        };
                        if exp.is_some_and(|e| e != bit) && first.is_none() {
                            first = Some(format!("bit {} is {} at rt {} after the launch (lock falls at {}, held {:x}, want {:x})", g, bit, t + 1 - t0, open - t0, held, want));
                        }
                    }
                }
                if let Some(msg) = first {
                    if bad < 12 {
                        println!("WAVE|latch|MISMATCH {:?} {} word {} (plane {} slot {}): {}", backend, name, a, plane, w, msg);
                    }
                    bad += 1;
                }
                held = rig.outputs();
                reads += 1;
            }
        }
        println!(
            "WAVE|latch|{:?}|{} groups x {} rows x {} planes, 6 data sets: {} word reads, {} wrong so far (outputs steady except in the 2 rt after the lock opens)",
            backend, geo.g, geo.n, geo.p, reads, bad
        );
    }
    assert_eq!(bad, 0, "latch reads differ (see the MISMATCH lines)");
}

/// One read of word `a`: the lock line is pulled low for `width` rt from
/// `SLOT0 + lead + 3 w` after the launch. Returns the outputs afterwards.
fn read_word(rig: &mut CoreRig, a: i32, plane_now: &mut i32, lead: i32, width: i32) -> u64 {
    let geo = rig.geo;
    let (plane, ch, row) = geo.locate(a);
    if plane != *plane_now {
        rig.select(plane);
        *plane_now = plane;
    }
    let w = 2 * row + ch;
    let t0 = rig.launch();
    let open = t0 + (SLOT0 + lead + 3 * w) as u64;
    let end = t0 + (SLOT0 + geo.g + 3 * 2 * geo.n + 14) as u64;
    while rig.eng.now < end {
        let t = rig.eng.now;
        if t == open {
            rig.eng.set_input("LK", false).unwrap();
        }
        if t == open + width as u64 {
            rig.eng.set_input("LK", true).unwrap();
        }
        rig.eng.advance_to(t + 1).unwrap();
    }
    rig.outputs()
}

/// Wrong reads per lock window `(width, lead)` on one engine: every word in
/// order and then scrambled (so each latch held other values before), every
/// data set, launches at every phase of a 5 rt cycle.
fn window_map(geo: Geo, backend: Backend, combos: &[(i32, i32)], sets: &[(&'static str, Vec<u64>)]) -> (Vec<u32>, u32) {
    let mut bad = vec![0u32; combos.len()];
    let mut reads = 0;
    for (_, data) in sets {
        let mut rig = CoreRig::new(geo, data, backend);
        let mut order: Vec<i32> = (0..geo.words()).collect();
        let mut r = Xs(77);
        let mut more: Vec<i32> = (0..geo.words()).collect();
        for i in (1..more.len()).rev() {
            more.swap(i, (r.next() % (i as u64 + 1)) as usize);
        }
        order.extend(more);
        for (c, &(width, lead)) in combos.iter().enumerate() {
            let mut plane_now = -1;
            for (k, &a) in order.iter().enumerate() {
                let t = rig.eng.now + (k % 5) as u64;
                rig.eng.advance_to(t).unwrap();
                if read_word(&mut rig, a, &mut plane_now, lead, width) != data[a as usize] {
                    bad[c] += 1;
                }
            }
            if c == 0 {
                reads += order.len() as u32;
            }
        }
    }
    (bad, reads)
}

/// The lock window, measured: every position from 4 rt early to 3 rt late
/// and widths of 2 to 4 rt. The built window (`LOCK_LOW` rt at `LOCK_LEAD`) must
/// read every word; the line printed is the margin statement of
/// docs/dense_rom.md.
#[test]
fn wave_core_window() {
    let geo = Geo { g: 5, n: 6, p: 3, zh: 2 * 6 + 1 };
    let combos: Vec<(i32, i32)> = (2..=4).flat_map(|w| (-4..=3).map(move |l| (w, l))).collect();
    for backend in [Backend::Interp, Backend::Redpiler] {
        let (bad, reads) = window_map(geo, backend, &combos, &datasets(&geo, 0xFEED_F00D_1234_5678));
        for width in 2..=4 {
            let line: Vec<String> = combos.iter().zip(&bad).filter(|((w, _), _)| *w == width).map(|((_, l), b)| format!("{}:{}", l, b)).collect();
            println!("WAVE|window|{:?}|{} groups x {} rows x {} planes|width {} rt|lead:wrong of {} reads|{}", backend, geo.g, geo.n, geo.p, width, reads, line.join(" "));
        }
        let ok: Vec<(i32, i32)> = combos.iter().zip(&bad).filter(|(_, b)| **b == 0).map(|(c, _)| *c).collect();
        println!("WAVE|window|{:?}|windows (width, lead) with no wrong read: {:?}", backend, ok);
        assert!(ok.contains(&(LOCK_LOW, LOCK_LEAD)), "the built lock window fails on {:?}", backend);
    }
}

/// The same on a 4 kbit core (16 groups, 32 cells per chain, 4 planes) for
/// the windows next to the working ones.
#[test]
#[ignore = "a 4 kbit core, 9 windows, both engines"]
fn wave_core_window_large() {
    let geo = Geo { g: 16, n: 32, p: 4, zh: 2 * 32 + 1 };
    let combos = [(2, 0), (2, 1), (2, 2), (3, -2), (3, -1), (3, 0), (3, 1), (4, -2), (4, -1)];
    let sets: Vec<(&'static str, Vec<u64>)> = datasets(&geo, 0xC0FF_EE11_2233_4455).into_iter().filter(|(n, _)| ["random", "lone0", "checker"].contains(n)).collect();
    for backend in [Backend::Interp, Backend::Redpiler] {
        let t0 = std::time::Instant::now();
        let (bad, reads) = window_map(geo, backend, &combos, &sets);
        let line: Vec<String> = combos.iter().zip(&bad).map(|((w, l), b)| format!("({},{}):{}", w, l, b)).collect();
        println!(
            "WAVE|window|{:?}|{} groups x {} rows x {} planes|(width,lead):wrong of {} reads|{}|seconds={:.1}",
            backend, geo.g, geo.n, geo.p, reads, line.join(" "), t0.elapsed().as_secs_f64()
        );
        let built = combos.iter().position(|c| *c == (LOCK_LOW, LOCK_LEAD)).unwrap();
        assert_eq!(bad[built], 0, "the built lock window fails on {:?}", backend);
    }
}

// ------------------------------------------------------------------- tape
//
// Prototype of the tape read path (docs/dense_rom.md section 7): the lanes
// are the groups, a step is one plane, and one wave delivers 2 n bits per
// lane. Each lane's stream leaves its ladder top, runs to a row of 2 n
// latches and along it (1 rt per latch, flowing east); the lock pulse of
// the row flows west at 2 rt per latch, so latch j opens for slot 2n-1-j.
// Test levers stand in for the launch, the plane select and the lock pulse.

/// rt per latch of a capture row's lock line
const LOCK_D: u32 = 2;
/// width of the lock pulse of a capture row
const CAP_W: i32 = 3;

struct CaptureRow {
    /// rt from the ladder top to the row's first data repeater
    exit: i32,
    /// east end of the lock line (a test lever)
    lever: Pos3,
    /// latch outputs, by latch
    outs: Vec<Pos3>,
}

fn capture_rows(b: &mut Builder, geo: &Geo) -> Vec<CaptureRow> {
    let (lanes, nj, zh) = (geo.g, 2 * geo.n, geo.zh);
    let xs = geo.xa(lanes - 1) + 5;
    let mut rows = Vec::new();
    for g in 0..lanes {
        let xb = geo.xa(g) + 1;
        let r = zh + 5 + 6 * (lanes - 1 - g);
        let rr = r + 1;
        let net = format!("ex{}", g);
        let lk = format!("lk{}", g);
        b.wn(xb, 0, zh + 3, &format!("dl{}", g));
        b.rep(xb, 0, zh + 4, "north", 1);
        let mut exit = 1;
        // south down the lane's own column, then east along the row
        let mut path: Vec<(i32, i32)> = ((zh + 5)..=rr).map(|z| (xb, z)).collect();
        path.extend(((xb + 1)..xs).map(|x| (x, rr)));
        let mut run = 0;
        for (k, &(x, z)) in path.iter().enumerate() {
            run += 1;
            let corner = x == xb && z == rr;
            if run >= 12 && !corner && k + 2 < path.len() {
                b.rep(x, 0, z, if x == xb { "north" } else { "west" }, 1);
                run = 0;
                exit += 1;
            } else {
                b.wn(x, 0, z, &net);
            }
        }
        let mut outs = Vec::new();
        for j in 0..nj {
            let xa = xs + 3 * j;
            let (xl, xc) = (xa + 1, xa + 2);
            // data line: 1 rt per latch
            b.rep(xa, 0, rr, "west", 1);
            b.wn(xl, 0, rr, &net);
            b.wn(xc, 0, rr, &net);
            // buffer into a solid, the latch behind it, its lock, the output
            b.rep(xl, 0, r + 2, "north", 1);
            b.solid(xl, 0, r + 3);
            b.rep(xl, 0, r + 4, "north", 1);
            b.rep(xa, 0, r + 4, "west", 1);
            b.wn(xl, 0, r + 5, &format!("q{}_{}", g, j));
            outs.push(Pos3::new(xl, 0, r + 5));
            // lock line over the solids, flowing west; the node of latch j and its tap
            b.wn(xc, 1, r + 3, &lk);
            b.rep(xl, 1, r + 3, "east", LOCK_D);
            b.wn(xa, 1, r + 3, &lk);
            b.wn(xa - 1, 1, r + 3, &lk);
            b.wn(xa - 1, 0, r + 4, &lk);
        }
        let lever = Pos3::new(xs + 3 * nj, 1, r + 3);
        b.wn(lever.x, lever.y, lever.z, &lk);
        rows.push(CaptureRow { exit, lever, outs });
    }
    rows
}

struct TapeRig {
    eng: Engine,
    geo: Geo,
    origin: BlockPos,
    rows: Vec<CaptureRow>,
}

impl TapeRig {
    fn build(geo: &Geo, data: &[u64]) -> (Vec<BlockPlacement>, Vec<CaptureRow>) {
        let mut b = Builder::default();
        planes(&mut b, geo, data);
        let rows = capture_rows(&mut b, geo);
        (b.finish(), rows)
    }
    fn new(geo: Geo, data: &[u64], backend: Backend) -> TapeRig {
        let (blocks, rows) = TapeRig::build(&geo, data);
        let mut ins = vec![("L".to_string(), geo.launch_in())];
        for p in 0..geo.p {
            ins.push((format!("NS{}", p), geo.nsel_in(p)));
        }
        for (g, row) in rows.iter().enumerate() {
            ins.push((format!("LK{}", g), row.lever));
        }
        let mut outs: Vec<(String, Pos3)> = Vec::new();
        for (g, row) in rows.iter().enumerate() {
            for (j, p) in row.outs.iter().enumerate() {
                outs.push((format!("Q{}_{}", g, j), *p));
            }
        }
        let origin = BlockPos::new(8, 2 * geo.p + 8, 8);
        let mc = McSim::from_blocks(&blocks, origin, &ins, &outs).unwrap();
        let mut eng = Engine::new(mc, backend).unwrap();
        for p in 0..geo.p {
            eng.set_input(&format!("NS{}", p), true).unwrap();
        }
        for g in 0..geo.g {
            eng.set_input(&format!("LK{}", g), true).unwrap();
        }
        eng.settle(400);
        TapeRig { eng, geo, origin, rows }
    }
    /// the latches of lane g as a word, bit i = slot i
    fn lane(&mut self, g: usize) -> u64 {
        let nj = self.rows[g].outs.len();
        let mut v = 0u64;
        for j in 0..nj {
            let p = self.rows[g].outs[j];
            let q = BlockPos::new(self.origin.x + p.x, self.origin.y + p.y, self.origin.z + p.z);
            if self.eng.level_at(q) {
                v |= 1 << (nj - 1 - j);
            }
        }
        v
    }
    /// One step: select the plane, launch, pulse every lane's lock line
    /// `off` rt from its computed time for `width` rt. Returns the rt from
    /// the launch to the last change of any latch.
    fn step(&mut self, plane: i32, off: i32, width: i32) -> i32 {
        let geo = self.geo;
        let nj = 2 * geo.n;
        for p in 0..geo.p {
            self.eng.set_input(&format!("NS{}", p), p != plane).unwrap();
        }
        let t = self.eng.now + 12;
        self.eng.advance_to(t).unwrap();
        self.eng.set_input("L", true).unwrap();
        self.eng.advance_to(t + TOKEN as u64).unwrap();
        self.eng.set_input("L", false).unwrap();
        let t0 = t + 1;
        // slot i is at the row's first repeater from SLOT0 + g + exit + 3 i,
        // at latch j's input 2 + j later; latch j takes slot nj-1-j, and its
        // lock node falls 2 (nj - j) after the lever
        let fall: Vec<u64> = (0..geo.g).map(|g| t0 + (SLOT0 + g + self.rows[g as usize].exit + nj - 2 + off) as u64).collect();
        let end = t0 + (SLOT0 + geo.g + self.rows.iter().map(|r| r.exit).max().unwrap() + 3 * nj + 20) as u64;
        let mut prev: Vec<u64> = (0..geo.g as usize).map(|g| self.lane(g)).collect();
        let mut last = 0;
        while self.eng.now < end {
            let now = self.eng.now;
            for g in 0..geo.g as usize {
                if now == fall[g] {
                    self.eng.set_input(&format!("LK{}", g), false).unwrap();
                }
                if now == fall[g] + width as u64 {
                    self.eng.set_input(&format!("LK{}", g), true).unwrap();
                }
            }
            self.eng.advance_to(now + 1).unwrap();
            let cur: Vec<u64> = (0..geo.g as usize).map(|g| self.lane(g)).collect();
            if cur != prev {
                last = (now + 1 - t0) as i32;
                prev = cur;
            }
        }
        last
    }
}

/// what lane g must hold after a step of `plane`: bit i = slot i
fn lane_word(geo: &Geo, data: &[u64], plane: i32, g: i32) -> u64 {
    (0..2 * geo.n).fold(0u64, |v, i| v | (data[(plane * 2 * geo.n + i) as usize] >> g & 1) << i)
}

fn tape_proof(geo: Geo, tag: &str) {
    let combos: Vec<(i32, i32)> = (2..=4).flat_map(|w| (-3..=3).map(move |o| (w, o))).collect();
    let nominal = combos.iter().position(|c| *c == (CAP_W, 0)).unwrap();
    for backend in [Backend::Interp, Backend::Redpiler] {
        let mut bad = vec![0u32; combos.len()];
        let (mut reads, mut worst) = (0, 0);
        for (name, data) in datasets(&geo, 0xFEED_F00D_1234_5678) {
            let mut rig = TapeRig::new(geo, &data, backend);
            // every plane up, down and up again, so each latch held other values before
            let seq: Vec<i32> = (0..geo.p).chain((0..geo.p).rev()).chain(0..geo.p).collect();
            for (c, &(width, off)) in combos.iter().enumerate() {
                for (k, &plane) in seq.iter().enumerate() {
                    let t = rig.eng.now + (k % 5) as u64;
                    rig.eng.advance_to(t).unwrap();
                    let last = rig.step(plane, off, width);
                    for g in 0..geo.g {
                        let (got, want) = (rig.lane(g as usize), lane_word(&geo, &data, plane, g));
                        if got != want {
                            if c == nominal && bad[c] < 6 {
                                println!("WAVE|tape|MISMATCH {:?} {} plane {} lane {}: got {:x}, want {:x}", backend, name, plane, g, got, want);
                            }
                            bad[c] += 1;
                        }
                        if c == nominal {
                            reads += 1;
                        }
                    }
                    if c == nominal {
                        worst = worst.max(last);
                    }
                }
            }
            let t = rig.eng.now + 40;
            rig.eng.advance_to(t).unwrap();
            assert!(!rig.eng.pending(), "tape {}: events left after the last step", tag);
        }
        for width in 2..=4 {
            let line: Vec<String> = combos.iter().zip(&bad).filter(|((w, _), _)| *w == width).map(|((_, o), b)| format!("{}:{}", o, b)).collect();
            println!("WAVE|tape|{}|{:?}|lock pulse {} rt|offset:wrong of {} lane reads|{}", tag, backend, width, reads, line.join(" "));
        }
        println!(
            "WAVE|tape|{}|{:?}|{} lanes x {} bits per step, {} planes: {} lane reads at the computed lock time, {} wrong; last latch change {} rt after the launch (3 rt per bit + {})",
            tag, backend, geo.g, 2 * geo.n, geo.p, reads, bad[nominal], worst, worst - 3 * 2 * geo.n
        );
        assert_eq!(bad[nominal], 0, "tape {} on {:?}: wrong lane reads (see the MISMATCH lines)", tag, backend);
    }
    // volume: the stack alone (planes, ladders, plane gates) and the capture rows
    let mut r = Xs(5);
    let data: Vec<u64> = (0..geo.words()).map(|_| r.next() & mask(geo.g)).collect();
    let mut b = Builder::default();
    planes(&mut b, &geo, &data);
    let stack = b.finish();
    let (w, h, d) = bbox(&stack);
    let bits = geo.words() as i64 * geo.g as i64;
    let (all, _) = TapeRig::build(&geo, &data);
    println!(
        "WAVE|tape|{}|stack {} x {} x {} = {} blocks^3 for {} bits, {:.2} per bit ({} placed, {:.2} per bit); capture rows: {} latches, 3 x 3 x 6 = 54 blocks^3 each, {} placed blocks in all",
        tag, w, h, d, w * h * d, bits, (w * h * d) as f64 / bits as f64, stack.len(), stack.len() as f64 / bits as f64, geo.g * 2 * geo.n, all.len() - stack.len()
    );
}

#[test]
fn wave_tape_small() {
    tape_proof(Geo { g: 3, n: 4, p: 3, zh: 2 * 4 + 1 }, "3x8x3");
}

/// The proposed organisation at a useful word: 4 lanes of 32 bits, 4 planes.
#[test]
fn wave_tape_32() {
    tape_proof(Geo { g: 4, n: 16, p: 4, zh: 2 * 16 + 1 }, "4x32x4");
}

/// Volume of the core from its blocks.
#[test]
fn wave_core_volume() {
    for (g, n, p) in [(64, 128, 4), (64, 64, 7)] {
        let geo = Geo { g, n, p, zh: 2 * n + 1 };
        let mut r = Xs(5);
        let data: Vec<u64> = (0..geo.words()).map(|_| r.next()).collect();
        let blocks = core_blocks(&geo, &data);
        let (w, h, d) = bbox(&blocks);
        let bits = geo.words() as i64 * g as i64;
        println!(
            "WAVE|volume|core {} x {} bits ({} planes, {} rows): box {} x {} x {} = {} blocks^3, {:.2} per bit; {} placed blocks, {:.2} per bit",
            geo.words(), g, p, n, w, h, d, w * h * d, (w * h * d) as f64 / bits as f64, blocks.len(), blocks.len() as f64 / bits as f64
        );
    }
}

// ------------------------------------------------------------------ macro

fn rom_data(abits: i32, bits: i32, seed: u64) -> Vec<u64> {
    let mut r = Xs(seed);
    (0..1u64 << abits).map(|_| r.next() & mask(bits)).collect()
}

/// Every word of the whole macro (pins C, A[], D[]) on `backend`.
fn macro_proof(abits: i32, bits: i32, planes: i32, tier: i32, data: &[u64], backend: Backend, tag: &str) {
    let spec = WaveSpec { abits, bits, planes, tier };
    let (def, _, info) = rom(&spec, data);
    let (w, h, d) = bbox(&def.blocks);
    assert!(w <= def.width as i64 && d <= def.depth as i64 && h <= def.height as i64, "bbox {:?} vs def {}x{}x{}", (w, h, d), def.width, def.height, def.depth);
    let (t, worst) = prove(&spec, data, backend).unwrap_or_else(|e| panic!("{} {:?}: {:#}", tag, backend_name(backend), e));
    let nbits = (bits as i64) << abits;
    println!(
        "WAVE|macro|{}|{}|{}x{}|planes={}|tier={}|n={}|bbox={}x{}x{}|bits={}|blocks3_per_bit={:.2}|placed_per_bit={:.2}|access={}|worst_measured={}|setup={}|hold={}|min_high={}",
        tag, backend_name(backend), 1 << abits, bits, planes, tier, info.geo.n, w, h, d, nbits,
        (w * h * d) as f64 / nbits as f64, def.blocks.len() as f64 / nbits as f64, t.access, worst, t.setup, t.hold, t.min_high
    );
}

fn backend_name(b: Backend) -> &'static str {
    match b {
        Backend::Interp => "interp",
        Backend::Redpiler => "redpiler",
    }
}

/// Small shapes with 1, 2 and 4 planes, several contents, both engines.
#[test]
fn wave_rom_small() {
    for (abits, bits, planes) in [(3, 3, 1), (5, 4, 2), (6, 5, 4)] {
        let words = 1usize << abits;
        let sets: Vec<(&str, Vec<u64>)> = vec![
            ("random", rom_data(abits, bits, 0x9E37_79B9_7F4A_7C15)),
            ("ones", vec![mask(bits); words]),
            ("zeros", vec![0; words]),
            ("checker", (0..words).map(|w| if w % 2 == 0 { 0x5555_5555_5555_5555 } else { 0xAAAA_AAAA_AAAA_AAAA } & mask(bits)).collect()),
            ("lone1", (0..words).map(|w| if w == words - 2 { 1u64 << (bits - 1) } else { 0 }).collect()),
        ];
        for (name, data) in &sets {
            for backend in [Backend::Interp, Backend::Redpiler] {
                macro_proof(abits, bits, planes, 0, data, backend, name);
            }
        }
    }
}

/// On the macro tier (pins 8 levels above the roof, risers).
#[test]
fn wave_rom_tier() {
    let data = rom_data(5, 4, 77);
    macro_proof(5, 4, 2, 8, &data, Backend::Redpiler, "tier");
}

/// The 64 kbit shape of the brief: 1024 x 64 in 4 planes, every word.
#[test]
#[ignore = "about a minute: 1025 reads of a 64 kbit store"]
fn wave_rom_1024x64() {
    let data = rom_data(10, 64, 0xD1B5_4A32_D192_ED03);
    let t0 = std::time::Instant::now();
    macro_proof(10, 64, 4, 0, &data, Backend::Redpiler, "64kbit");
    println!("WAVE|macro|64kbit|proof_seconds={:.1}", t0.elapsed().as_secs_f64());
}

/// A short-chain shape: 256 x 64 in 4 planes (32 cells per chain).
#[test]
#[ignore = "256 reads of a 16 kbit store"]
fn wave_rom_256x64() {
    let data = rom_data(8, 64, 0xA076_1D64_78BD_642F);
    macro_proof(8, 64, 4, 0, &data, Backend::Redpiler, "16kbit");
}

/// Edge times of the macro's internal nodes over single reads, against the
/// generator's own bookkeeping: X1, the launch ladder's base, the lock
/// line's first dust, group 0's roof input and output. Diagnostic: prints
/// `WAVE|trace|...` and checks only X1 and the lock line.
#[test]
fn wave_rom_trace() {
    for (abits, bits, planes) in [(5, 4, 2), (6, 5, 4)] {
        let data: Vec<u64> = vec![mask(bits); 1 << abits];
        let spec = WaveSpec { abits, bits, planes, tier: 0 };
        let (def, _, info) = rom(&spec, &data);
        let geo = info.geo;
        let dir = |d: super::PortDirection| -> Vec<(String, Pos3)> { def.ports.iter().filter(|p| p.direction == d).map(|p| (p.name.clone(), p.position)).collect() };
        let origin = BlockPos::new(8, 2 * planes + 8, 8);
        let mc = McSim::from_blocks(&def.blocks, origin, &dir(super::PortDirection::Input), &dir(super::PortDirection::Output)).unwrap();
        let mut eng = Engine::new(mc, Backend::Interp).unwrap();
        let at = |p: Pos3| BlockPos::new(origin.x + p.x, origin.y + p.y, origin.z + p.z);
        let mut probes: Vec<(String, BlockPos)> = vec![
            ("x1".into(), at(info.x1)),
            ("base".into(), at(Pos3::new(X0 - 3, geo.f(0), geo.zl()))),
            ("lock0".into(), at(geo.lock0())),
            ("din0".into(), at(geo.din(0))),
            ("out0".into(), at(geo.dout(0))),
        ];
        for p in 0..planes {
            probes.push((format!("nsel{}", p), at(geo.nsel_in(p))));
            probes.push((format!("ln{}", p), at(Pos3::new(geo.xa(0), geo.f(p), geo.zl()))));
        }
        println!("WAVE|trace|{}x{} planes {}: generator says X1 at {}, lock line falls at {} + 3 w, access {}", 1 << abits, bits, planes, info.t_x1, info.t_open, info.access);
        let words = 1u64 << abits;
        let period = (info.access + 80) as u64;
        let mut ok = true;
        for (k, a) in [0u64, 1, 2, words - 1, words / 2, 3].into_iter().enumerate() {
            let rise = period * (k as u64 + 1);
            eng.advance_to(rise - 6).unwrap();
            for i in 0..abits {
                eng.set_input(&format!("A[{}]", i), a >> i & 1 == 1).unwrap();
            }
            eng.advance_to(rise).unwrap();
            eng.set_input("C", true).unwrap();
            eng.advance_to(rise + 30).unwrap();
            eng.set_input("C", false).unwrap();
            let fall = rise + 30;
            let mut prev: Vec<bool> = probes.iter().map(|(_, p)| eng.level_at(*p)).collect();
            let mut edges: Vec<String> = prev.iter().zip(&probes).map(|(v, (n, _))| format!("{}={}", n, *v as u8)).collect();
            edges.push("|".into());
            let (mut x1_rise, mut lock_fall) = (None, None);
            for dt in 1..(period - 40) {
                eng.advance_to(fall + dt).unwrap();
                for (i, (n, p)) in probes.iter().enumerate() {
                    let v = eng.level_at(*p);
                    if v != prev[i] {
                        edges.push(format!("{}{}@{}", n, if v { '+' } else { '-' }, dt));
                        if n == "x1" && v && x1_rise.is_none() {
                            x1_rise = Some(dt as i32);
                        }
                        if n == "lock0" && !v && lock_fall.is_none() {
                            lock_fall = Some(dt as i32);
                        }
                        prev[i] = v;
                    }
                }
            }
            let w = (a & ((2 * geo.n) as u64 - 1)) as i32;
            println!("WAVE|trace|address {} (plane {} slot {}): {}", a, a as i32 / (2 * geo.n), w, edges.join(" "));
            if x1_rise != Some(info.t_x1) || lock_fall != Some(info.t_open + 3 * w) {
                println!("WAVE|trace|MISMATCH address {}: X1 rose at {:?} (want {}), lock line fell at {:?} (want {})", a, x1_rise, info.t_x1, lock_fall, info.t_open + 3 * w);
                ok = false;
            }
        }
        assert!(ok, "internal timing differs from the generator's bookkeeping");
    }
}
