//! MCHPRS proofs of the register-file macro geometry (`mem.rs`).

use super::mem::*;
use super::{BlockPlacement, Pos3};
use crate::sim::mc::place_cell_blocks;
use mchprs_blocks::blocks::{Block, LeverFace};
use mchprs_blocks::{BlockDirection, BlockPos};
use mchprs_world::testing::TestWorld;
use mchprs_world::World;

/// Minimal lever-driven world around a block list.
pub(crate) struct Rig {
    pub world: TestWorld,
    origin: BlockPos,
    levers: Vec<BlockPos>,
}

impl Rig {
    pub fn new(blocks: &[BlockPlacement], lever_at: &[Pos3]) -> Rig {
        let (mut mx, mut mz) = (0, 0);
        for b in blocks {
            mx = mx.max(b.pos.x);
            mz = mz.max(b.pos.z);
        }
        let origin = BlockPos::new(24, 16, 24);
        let cx = (origin.x + mx + 24) / 16 + 1;
        let cz = (origin.z + mz + 24) / 16 + 1;
        let mut world = TestWorld::new(cx, 3, cz);
        assert!(place_cell_blocks(&mut world, blocks, origin));
        let mut levers = Vec::new();
        for p in lever_at {
            let lp = BlockPos::new(origin.x + p.x, origin.y + p.y, origin.z + p.z);
            world.set_block(BlockPos::new(lp.x, lp.y - 1, lp.z), Block::Sandstone {});
            world.set_block(
                lp,
                Block::Lever { face: LeverFace::Floor, facing: BlockDirection::North, powered: false },
            );
            levers.push(lp);
        }
        for b in blocks {
            let p = BlockPos::new(origin.x + b.pos.x, origin.y + b.pos.y, origin.z + b.pos.z);
            mchprs_redstone::update(world.get_block(p), &mut world, p);
        }
        let mut r = Rig { world, origin, levers };
        r.settle(400);
        r
    }
    pub fn lever_pos(&self, i: usize) -> BlockPos {
        self.levers[i]
    }
    fn wp(&self, p: Pos3) -> BlockPos {
        BlockPos::new(self.origin.x + p.x, self.origin.y + p.y, self.origin.z + p.z)
    }
    pub fn set(&mut self, i: usize, v: bool) {
        let pos = self.levers[i];
        let b = self.world.get_block(pos);
        if let Block::Lever { powered, .. } = b {
            if powered != v {
                mchprs_redstone::on_use(b, &mut self.world, pos);
            }
        } else {
            panic!("lever {} missing", i);
        }
    }
    pub fn tick(&mut self) {
        let w = &mut self.world;
        w.to_be_ticked.sort_by_key(|e| (e.ticks_left, e.tick_priority));
        for e in &mut w.to_be_ticked {
            e.ticks_left = e.ticks_left.saturating_sub(1);
        }
        while w.to_be_ticked.first().map_or(1, |e| e.ticks_left) == 0 {
            let e = w.to_be_ticked.remove(0);
            mchprs_redstone::tick(w.get_block(e.pos), w, e.pos);
        }
    }
    pub fn settle(&mut self, max: u32) -> u32 {
        for t in 0..max {
            if self.world.to_be_ticked.is_empty() {
                return t;
            }
            self.tick();
        }
        max
    }
    /// wire power, or 15/0 for a repeater/comparator's powered flag
    pub fn level(&self, p: Pos3) -> u8 {
        match self.world.get_block(self.wp(p)) {
            Block::RedstoneWire(w) => w.power,
            Block::Repeater(r) => 15 * r.powered as u8,
            Block::Comparator(c) => 15 * c.powered as u8,
            other => panic!("level at {:?}: {:?}", p, other),
        }
    }
}

fn simple_spec(x0: i32, c: i32, z0: i32, words: i32, bits: i32) -> PlaneSpec {
    PlaneSpec {
        tag: "t".into(),
        x0,
        c,
        z0,
        words,
        bits,
        lk_west: x0 - 1,
        rsn_east: None,
        lk_reps: vec![],
        rsn_reps: vec![],
    }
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

/// Step 1a: one 1W1R plane, every line on a lever. Random writes (data set
/// while locked, then the word unlocked and relocked), random data churn
/// while locked (must hold), and reads (one RSN low at a time).
fn plane_random(words: i32, bits: i32, ops: usize) {
    let mut b = Builder::default();
    let c = 2;
    let io = plane(&mut b, &simple_spec(2, c, 2, words, bits));
    let blocks = b.finish();
    let mut lever_pos = Vec::new();
    for p in &io.wbl_in {
        lever_pos.push(Pos3::new(p.x, p.y, p.z - 1));
    }
    for p in io.lk_in.iter().chain(io.rsn_in.iter()) {
        lever_pos.push(Pos3::new(p.x - 1, p.y, p.z));
    }
    let nb = bits as usize;
    let nw = words as usize;
    let (wbl, lk, rsn) = (0usize, nb, nb + nw);
    let mut rig = Rig::new(&blocks, &lever_pos);
    for r in 0..nw {
        rig.set(lk + r, true);
        rig.set(rsn + r, true);
    }
    rig.settle(400);
    let mut model = vec![0u64; nw];
    let check_store = |rig: &Rig, model: &[u64], what: &str| {
        for r in 0..nw {
            for bit in 0..nb {
                let got = rig.level(io.store[r][bit]) > 0;
                assert_eq!(got, model[r] >> bit & 1 == 1, "{}: S[{}][{}]", what, r, bit);
            }
        }
    };
    check_store(&rig, &model, "power-up");
    let mut rng = Xs(0x2545F4914F6CDD1D);
    for op in 0..ops {
        let k = rng.next() % 3;
        let r = (rng.next() % nw as u64) as usize;
        let data = rng.next() & ((1 << nb) - 1);
        match k {
            0 => {
                for bit in 0..nb {
                    rig.set(wbl + bit, data >> bit & 1 == 1);
                }
                rig.settle(400);
                rig.set(lk + r, false);
                rig.settle(400);
                rig.set(lk + r, true);
                rig.settle(400);
                model[r] = data;
                check_store(&rig, &model, &format!("op {} write w{}={:x}", op, r, data));
            }
            1 => {
                for bit in 0..nb {
                    rig.set(wbl + bit, data >> bit & 1 == 1);
                }
                rig.settle(400);
                check_store(&rig, &model, &format!("op {} churn", op));
            }
            _ => {
                rig.set(rsn + r, false);
                rig.settle(400);
                let mut got = 0u64;
                for bit in 0..nb {
                    if rig.level(io.rbl_out[bit]) > 0 {
                        got |= 1 << bit;
                    }
                }
                assert_eq!(got, model[r], "op {} read w{}", op, r);
                rig.set(rsn + r, true);
                rig.settle(400);
                for bit in 0..nb {
                    assert_eq!(rig.level(io.rbl_out[bit]), 0, "op {} RBL{} idle", op, bit);
                }
            }
        }
    }
}

#[test]
fn mem_plane_4x4() {
    plane_random(4, 4, 300);
}

#[test]
fn mem_probe_write_path() {
    let mut b = Builder::default();
    let (x0, c, z0) = (2, 2, 2);
    let io = plane(&mut b, &simple_spec(x0, c, z0, 2, 2));
    let blocks = b.finish();
    let lev = vec![
        Pos3::new(io.wbl_in[0].x, io.wbl_in[0].y, io.wbl_in[0].z - 1),
        Pos3::new(io.lk_in[0].x - 1, io.lk_in[0].y, io.lk_in[0].z),
        Pos3::new(io.lk_in[1].x - 1, io.lk_in[1].y, io.lk_in[1].z),
    ];
    let mut rig = Rig::new(&blocks, &lev);
    let pts = [
        ("wbl z0-1", Pos3::new(x0, c - 2, z0 - 1)),
        ("wbl z0+1", Pos3::new(x0, c - 2, z0 + 1)),
        ("tap lo", Pos3::new(x0 + 1, c - 1, z0 + 2)),
        ("tap hi", Pos3::new(x0 + 2, c, z0 + 2)),
        ("LK at L", Pos3::new(x0 + 3, c, z0)),
        ("L", Pos3::new(x0 + 3, c, z0 + 1)),
        ("S", Pos3::new(x0 + 3, c, z0 + 2)),
    ];
    let show = |rig: &Rig, tag: &str| {
        let s: Vec<String> = pts.iter().map(|(n, p)| format!("{}={}", n, rig.level(*p))).collect();
        println!("{:>14}: {}", tag, s.join("  "));
    };
    show(&rig, "power-up");
    rig.set(1, true);
    rig.set(2, true);
    rig.settle(400);
    show(&rig, "locked");
    rig.set(0, true);
    rig.settle(400);
    show(&rig, "WBL0=1");
    rig.set(1, false);
    rig.settle(400);
    show(&rig, "LK0=0");
    for (p, s) in blocks.iter().map(|b| (b.pos, &b.block)) {
        if p.x <= x0 + 2 && p.z >= z0 - 1 && p.z <= z0 + 2 {
            println!("  {:?} {}", (p.x, p.y, p.z), s);
        }
    }
}

/// Full macro rig: a lever one block north of every input pin.
struct RfRig {
    rig: Rig,
    lever: std::collections::HashMap<String, usize>,
    outs: Vec<(String, Pos3)>,
    def: super::CellDef,
    meta: RfMeta,
}

fn rf_rig(spec: &RfSpec) -> RfRig {
    let (def, meta) = regfile(spec);
    let mut lever = std::collections::HashMap::new();
    let mut lp = Vec::new();
    let mut outs = Vec::new();
    for p in &def.ports {
        match p.direction {
            super::PortDirection::Input => {
                lever.insert(p.name.clone(), lp.len());
                lp.push(Pos3::new(p.position.x, 0, p.position.z - 1));
            }
            super::PortDirection::Output => outs.push((p.name.clone(), p.position)),
        }
    }
    let rig = Rig::new(&def.blocks, &lp);
    RfRig { rig, lever, outs, def, meta }
}

impl RfRig {
    fn set(&mut self, name: &str, v: bool) {
        let i = self.lever[name];
        self.rig.set(i, v);
    }
    fn set_bus(&mut self, name: &str, n: i32, v: u64) {
        for i in 0..n {
            self.set(&format!("{}[{}]", name, i), v >> i & 1 == 1);
        }
    }
    fn read_bus(&self, name: &str, n: i32) -> u64 {
        let mut v = 0;
        for i in 0..n {
            let nm = format!("{}[{}]", name, i);
            let p = self.outs.iter().find(|o| o.0 == nm).unwrap().1;
            if self.rig.level(p) > 0 {
                v |= 1 << i;
            }
        }
        v
    }
}

/// Random 1W2R traffic, settle-based (functional), against a write-first
/// model; also checks that no output moves while C is high.
fn rf_random(abits: i32, bits: i32, cycles: usize, seed: u64, tier: i32) {
    let spec = RfSpec { abits, bits, delay_reps: 3, tier };
    let mut r = rf_rig(&spec);
    println!(
        "macro {}: {} x {} x {} blocks, {} blocks placed",
        r.def.name, r.def.width, r.def.height, r.def.depth, r.def.blocks.len()
    );
    let words = 1usize << abits;
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let mut mem = vec![0u64; words];
    let mut rng = Xs(seed);
    let (mut o1, mut o2) = (0u64, 0u64);
    for cyc in 0..cycles {
        let we = rng.next() % 3 != 0;
        let wa = rng.next() % words as u64;
        let wd = rng.next() & mask;
        let ra1 = if rng.next() % 4 == 0 { wa } else { rng.next() % words as u64 };
        let ra2 = if rng.next() % 4 == 0 { wa } else { rng.next() % words as u64 };
        r.set("WE", we);
        r.set_bus("WA", abits, wa);
        r.set_bus("WD", bits, wd);
        r.set_bus("RA1", abits, ra1);
        r.set_bus("RA2", abits, ra2);
        r.rig.settle(4000);
        assert_eq!((r.read_bus("RD1", bits), r.read_bus("RD2", bits)), (o1, o2), "cycle {}: outputs moved with C low", cyc);
        r.set("C", true);
        r.rig.settle(4000);
        assert_eq!((r.read_bus("RD1", bits), r.read_bus("RD2", bits)), (o1, o2), "cycle {}: outputs moved while C high", cyc);
        r.set("C", false);
        r.rig.settle(4000);
        if we {
            mem[wa as usize] = wd;
        }
        o1 = mem[ra1 as usize];
        o2 = mem[ra2 as usize];
        let got = (r.read_bus("RD1", bits), r.read_bus("RD2", bits));
        assert_eq!(got, (o1, o2), "cycle {}: we={} wa={} wd={:x} ra1={} ra2={}", cyc, we, wa, wd, ra1, ra2);
        for (w, s) in r.meta.planes[0].store.iter().enumerate() {
            for (bit, p) in s.iter().enumerate() {
                for pl in 0..2 {
                    let q = r.meta.planes[pl].store[w][bit];
                    let _ = p;
                    assert_eq!(r.rig.level(q) > 0, mem[w] >> bit & 1 == 1, "cycle {}: plane {} S[{}][{}]", cyc, pl, w, bit);
                }
            }
        }
    }
}

#[test]
fn mem_rf_4x4() {
    rf_random(2, 4, 200, 0x9E3779B97F4A7C15, 0);
}

/// One tick-accurate clock edge: C rises at t=0, falls at t=`high`; `ev`
/// are (tick, pin, value) input changes. Returns, per tick from the fall,
/// the (RD1, RD2) values, and the rise-relative tick at which each flop's C
/// pin first powered.
fn timed_edge(
    r: &mut RfRig,
    ev: &[(i32, String, bool)],
    high: i32,
    bits: i32,
) -> (Vec<(u64, u64)>, Vec<(String, i32)>) {
    let mut trace = Vec::new();
    let mut arr: Vec<(String, i32)> = Vec::new();
    let mut seen = vec![false; r.meta.flop_c.len()];
    for t in -12..high + 200 {
        for (te, pin, v) in ev {
            if *te == t {
                r.set(pin, *v);
            }
        }
        if t == 0 {
            r.set("C", true);
        }
        if t == high {
            r.set("C", false);
        }
        r.rig.tick();
        if t >= 0 {
            for (i, (name, p)) in r.meta.flop_c.iter().enumerate() {
                if !seen[i] && r.rig.level(*p) > 0 {
                    seen[i] = true;
                    arr.push((name.clone(), t + 1));
                }
            }
        }
        if t >= high {
            trace.push((r.read_bus("RD1", bits), r.read_bus("RD2", bits)));
        }
    }
    (trace, arr)
}

fn settle_cycle(r: &mut RfRig) {
    r.rig.settle(4000);
    r.set("C", true);
    r.rig.settle(4000);
    r.set("C", false);
    r.rig.settle(4000);
}

/// last tick after the fall at which the trace changed
fn last_change(tr: &[(u64, u64)]) -> usize {
    (1..tr.len()).filter(|&i| tr[i] != tr[i - 1]).last().unwrap_or(0)
}

fn rf_timing(abits: i32, bits: i32, high: i32, only: Option<&[&str]>, tier: i32) {
    let spec = RfSpec { abits, bits, delay_reps: 3, tier };
    let mut r = rf_rig(&spec);
    let words = 1u64 << abits;
    let mask = (1u64 << bits) - 1;
    // fill: word w = pattern
    let pat = |w: u64| ((w + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 17) & mask;
    for w in 0..words {
        r.set("WE", true);
        r.set_bus("WA", abits, w);
        r.set_bus("WD", bits, pat(w));
        settle_cycle(&mut r);
    }
    r.set("WE", false);
    // clock arrival and read access: RA1 0 -> words-1, RA2 words-1 -> 0
    r.set_bus("RA1", abits, 0);
    r.set_bus("RA2", abits, words - 1);
    settle_cycle(&mut r);
    r.set_bus("RA1", abits, words - 1);
    r.set_bus("RA2", abits, 0);
    let (tr, arr) = timed_edge(&mut r, &[], high, bits);
    let (amin, amax) = (arr.iter().map(|a| a.1).min().unwrap(), arr.iter().map(|a| a.1).max().unwrap());
    assert_eq!(arr.len(), r.meta.flop_c.len(), "a flop clock pin never powered");
    let acc = last_change(&tr);
    assert_eq!(*tr.last().unwrap(), (pat(words - 1), pat(0)));
    println!("clock arrival at input flops: {}..{} rt after the C pin rises", amin, amax);
    println!("read access (address change): outputs final {} rt after the fall", acc);
    // write-first: write the word both ports read
    r.set("WE", true);
    r.set_bus("WA", abits, words - 1);
    r.set_bus("WD", bits, !pat(words - 1) & mask);
    let (tr, _) = timed_edge(&mut r, &[], high, bits);
    assert_eq!(tr.last().unwrap().0, !pat(words - 1) & mask, "write-first read");
    println!("write-first read: output final {} rt after the fall", last_change(&tr));
    r.set("WE", false);
    settle_cycle(&mut r);

    // capture windows: per input pin, toggle at rise + off; a separate
    // settle-based read checks what was captured
    let mut report: Vec<(String, i32, i32)> = Vec::new();
    let pins: Vec<String> = r
        .def
        .ports
        .iter()
        .filter(|p| p.name != "C" && p.direction == super::PortDirection::Input)
        .filter(|p| only.map_or(true, |o| o.contains(&p.name.as_str())))
        .map(|p| p.name.clone())
        .collect();
    let read = |r: &mut RfRig, w: u64| -> u64 {
        r.set("WE", false);
        r.set_bus("RA1", abits, w);
        settle_cycle(r);
        r.read_bus("RD1", bits)
    };
    let write = |r: &mut RfRig, w: u64, d: u64| {
        r.set("WE", true);
        r.set_bus("WA", abits, w);
        r.set_bus("WD", bits, d);
        settle_cycle(r);
        r.set("WE", false);
        settle_cycle(r);
    };
    // a data value no word holds (so a write is always visible)
    let marker = (0..=mask).map(|m| (!pat(1) ^ m) & mask).find(|m| (0..words).all(|w| pat(w) != *m)).unwrap();
    for pin in &pins {
        let bit_of = |p: &str| -> u64 { p[p.find('[').unwrap() + 1..p.len() - 1].parse().unwrap() };
        let mut new_at = Vec::new();
        for off in -8..=(amax as i32 + 8) {
            // known state: every word = pat(w), WE=0, all addresses 1
            for w in [0u64, 1, 2, 3, 1 ^ (1 << 4.min(abits as u64 - 1)), 1 ^ 16 % words] {
                if w < words {
                    write(&mut r, w, pat(w));
                }
            }
            r.set_bus("WA", abits, 1);
            r.set_bus("RA1", abits, 1);
            r.set_bus("RA2", abits, 1);
            r.set_bus("WD", bits, pat(1));
            settle_cycle(&mut r);
            let mut ev: Vec<(i32, String, bool)> = Vec::new();
            let captured;
            if pin.starts_with("RA") {
                let i = bit_of(pin);
                let alt = 1 ^ (1 << i);
                assert_ne!(pat(alt), pat(1));
                ev.push((off, pin.clone(), !(1 >> i & 1 == 1)));
                let (tr, _) = timed_edge(&mut r, &ev, high, bits);
                let v = if pin.starts_with("RA1") { tr.last().unwrap().0 } else { tr.last().unwrap().1 };
                assert!(v == pat(alt) || v == pat(1), "{} off {}: read {:x}", pin, off, v);
                captured = v == pat(alt);
            } else if pin.starts_with("WA") {
                let i = bit_of(pin);
                let alt = 1 ^ (1 << i);
                ev.push((-12, "WE".into(), true));
                for k in 0..bits {
                    ev.push((-12, format!("WD[{}]", k), marker >> k & 1 == 1));
                }
                ev.push((off, pin.clone(), !(1 >> i & 1 == 1)));
                timed_edge(&mut r, &ev, high, bits);
                r.set_bus("WA", abits, 1);
                let (a, o) = (read(&mut r, alt), read(&mut r, 1));
                assert!((a == marker) != (o == marker), "{} off {}: alt {:x} one {:x}", pin, off, a, o);
                captured = a == marker;
            } else if pin.starts_with("WD") {
                let i = bit_of(pin);
                ev.push((-12, "WE".into(), true));
                ev.push((off, pin.clone(), !(pat(1) >> i & 1 == 1)));
                timed_edge(&mut r, &ev, high, bits);
                let v = read(&mut r, 1);
                captured = v == pat(1) ^ (1 << i);
                assert!(captured || v == pat(1), "{} off {}: {:x}", pin, off, v);
            } else {
                // WE: data = marker, toggled WE decides whether word 1 changes
                for k in 0..bits {
                    ev.push((-12, format!("WD[{}]", k), marker >> k & 1 == 1));
                }
                ev.push((off, "WE".into(), true));
                timed_edge(&mut r, &ev, high, bits);
                let v = read(&mut r, 1);
                captured = v == marker;
                assert!(captured || v == pat(1), "WE off {}: {:x}", off, v);
            }
            new_at.push((off, captured));
        }
        let setup = new_at.iter().filter(|(_, c)| *c).map(|(o, _)| *o).max();
        let hold = new_at.iter().filter(|(_, c)| !*c).map(|(o, _)| *o).min();
        // window must be clean: all new up to the last new point, all old after
        let s = setup.unwrap_or(-99);
        let h = hold.unwrap_or(99);
        assert!(new_at.iter().all(|(o, c)| (*o <= s) == *c), "{}: ragged window {:?}", pin, new_at);
        report.push((pin.clone(), s, h));
    }
    let worst_setup = report.iter().map(|r| r.1).min().unwrap();
    let worst_hold = report.iter().map(|r| r.2).max().unwrap();
    for (p, s, h) in &report {
        println!("  {:8} captured if changed at <= {:3}, not if >= {:3}", p, s, h);
    }
    println!("capture window over all pins: setup {} rt before rise, hold {} rt after", -worst_setup, worst_hold);
}

fn current_level(r: &RfRig, pin: &str) -> bool {
    let i = r.lever[pin];
    match r.rig.world.get_block(r.rig.lever_pos(i)) {
        mchprs_blocks::blocks::Block::Lever { powered, .. } => powered,
        _ => false,
    }
}

#[test]
fn mem_rf_4x4_timing() {
    rf_timing(2, 4, 60, None, 0);
}

#[test]
#[ignore] // ~minutes in the interpreted engine
fn mem_rf_32x32() {
    rf_random(5, 32, 60, 0xD1B54A32D192ED03, 0);
}

#[test]
#[ignore] // ~minutes in the interpreted engine
fn mem_rf_32x32_tier() {
    rf_random(5, 32, 60, 0xD1B54A32D192ED03, TIER_D);
}

#[test]
#[ignore]
fn mem_rf_32x32_timing() {
    let pins = ["WD[0]", "WD[16]", "WD[31]", "WA[0]", "WA[4]", "WE", "RA1[0]", "RA1[4]", "RA2[0]", "RA2[4]"];
    rf_timing(5, 32, 80, Some(&pins), 0);
}

#[test]
#[ignore]
fn mem_rf_32x32_tier_timing() {
    let pins = ["WD[0]", "WD[16]", "WD[31]", "WA[0]", "WA[4]", "WE", "RA1[0]", "RA1[4]", "RA2[0]", "RA2[4]"];
    rf_timing(5, 32, 80, Some(&pins), TIER_D);
}

#[test]
fn mem_rf_4x4_tier() {
    rf_random(2, 4, 200, 0x9E3779B97F4A7C15, TIER_D);
}

#[test]
fn mem_rf_4x4_tier_timing() {
    rf_timing(2, 4, 60, None, TIER_D);
}

/// Tier geometry: pins at y = 0 on the north / south faces, the body under
/// `LOGIC_TIER_MIN_Y`, and the logic tier loses only two riser strips.
#[test]
fn mem_rf_tier_geometry() {
    for (ab, bits) in [(2, 4), (5, 32)] {
        let (flat, _) = regfile(&RfSpec { abits: ab, bits, delay_reps: 3, tier: 0 });
        let (def, _) = regfile(&RfSpec { abits: ab, bits, delay_reps: 3, tier: TIER_D });
        let kf = logic_keepout(&flat);
        assert!(kf.len() == 1 && kf[0][1] == 0 && kf[0][3] == flat.depth - 1, "flat keep-out {:?}", kf);
        for p in &def.ports {
            assert_eq!(p.position.y, 0);
            let z = if p.direction == super::PortDirection::Input { 0 } else { def.depth - 1 };
            assert_eq!(p.position.z, z, "{}", p.name);
        }
        let ko = logic_keepout(&def);
        println!("{}: tier {}x{}x{} (flat {}x{}x{}), keep-out {:?}", def.name, def.width, def.height, def.depth,
            flat.width, flat.height, flat.depth, ko);
        assert_eq!(ko.len(), 2, "{:?}", ko);
        assert_eq!(ko[0][1], 0);
        assert_eq!(ko[1][3], def.depth - 1);
        for r in &ko {
            assert!(r[3] - r[1] < 8, "strip too deep: {:?}", r);
        }
        let ymax = def.blocks.iter().filter(|b| b.pos.z > ko[0][3] && b.pos.z < ko[1][1]).map(|b| b.pos.y).max();
        assert!(ymax.unwrap() < LOGIC_TIER_MIN_Y);
    }
}

#[test]
#[ignore]
fn mem_debug_wa_edge() {
    let (abits, bits, high) = (2, 4, 60);
    let mut r = rf_rig(&RfSpec { abits, bits, delay_reps: 3, tier: 0 });
    let off: i32 = std::env::var("OFF").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    let x0 = 4 + 8 * (1 + abits);
    let z0 = 30;
    let probes: Vec<(String, Pos3)> = vec![
        ("wa0".into(), Pos3::new(12, 0, z0)),
        ("nwa0".into(), Pos3::new(16, 0, z0)),
        ("nwen".into(), Pos3::new(8, 0, z0)),
        ("cd".into(), Pos3::new(2, 0, 16)),
        ("LK0".into(), Pos3::new(x0, 2, z0)),
        ("LK1".into(), Pos3::new(x0, 2, z0 + 6)),
        ("LK2".into(), Pos3::new(x0, 2, z0 + 12)),
        ("LK3".into(), Pos3::new(x0, 2, z0 + 18)),
    ];
    for w in 0..4u64 {
        r.set("WE", true);
        r.set_bus("WA", abits, w);
        r.set_bus("WD", bits, w + 1);
        settle_cycle(&mut r);
    }
    r.set("WE", false);
    r.set_bus("WA", abits, 1);
    settle_cycle(&mut r);
    settle_cycle(&mut r);
    r.set("WE", true);
    r.set_bus("WD", bits, 0xA);
    let mut last = String::new();
    for t in -12..high + 80 {
        if t == off {
            r.set("WA[0]", false);
        }
        if t == 0 {
            r.set("C", true);
        }
        if t == high {
            r.set("C", false);
        }
        r.rig.tick();
        let s: Vec<String> = probes.iter().map(|(n, p)| format!("{}={:2}", n, r.rig.level(*p))).collect();
        let line = s.join(" ");
        if line != last {
            println!("t={:3} {}", t + 1, line);
            last = line;
        }
    }
    r.set("WE", false);
    for w in 0..4u64 {
        r.set_bus("RA1", abits, w);
        settle_cycle(&mut r);
        println!("word {} = {:x}", w, r.read_bus("RD1", bits));
    }
}

/// Random 1W2R traffic at a fixed clock: C rises every `period` rt and is
/// high for `high` rt; inputs change `in_delay` rt after the fall (as from
/// falling-launch flops); outputs are sampled 1 rt before each rise and must
/// equal the write-first model of the previous edge. Returns the first
/// failing cycle, if any.
fn rf_clocked(r: &mut RfRig, cycles: usize, seed: u64, high: i32, period: i32, in_delay: i32) -> Option<usize> {
    let (abits, bits) = (r.meta.planes[0].store.len().trailing_zeros() as i32, r.meta.planes[0].store[0].len() as i32);
    let words = 1usize << abits;
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    // start from a known state: every word written, settle-based
    let mut mem = vec![0u64; words];
    let mut rng = Xs(seed);
    for w in 0..words {
        mem[w] = rng.next() & mask;
        r.set("WE", true);
        r.set_bus("WA", abits, w as u64);
        r.set_bus("WD", bits, mem[w]);
        settle_cycle(r);
    }
    r.set("WE", false);
    settle_cycle(r);
    let mut gen = |rng: &mut Xs| {
        let we = rng.next() % 3 != 0;
        let wa = rng.next() % words as u64;
        let wd = rng.next() & mask;
        let ra1 = if rng.next() % 4 == 0 { wa } else { rng.next() % words as u64 };
        let ra2 = if rng.next() % 4 == 0 { wa } else { rng.next() % words as u64 };
        (we, wa, wd, ra1, ra2)
    };
    let apply = |r: &mut RfRig, v: (bool, u64, u64, u64, u64)| {
        r.set("WE", v.0);
        r.set_bus("WA", abits, v.1);
        r.set_bus("WD", bits, v.2);
        r.set_bus("RA1", abits, v.3);
        r.set_bus("RA2", abits, v.4);
    };
    let mut cur = gen(&mut rng);
    apply(r, cur);
    r.rig.settle(4000);
    for cyc in 0..cycles {
        // edge at t = 0
        let next = gen(&mut rng);
        let mut expect = None;
        for t in 0..period {
            if t == 0 {
                r.set("C", true);
                let (we, wa, wd, ra1, ra2) = cur;
                if we {
                    mem[wa as usize] = wd;
                }
                expect = Some((mem[ra1 as usize], mem[ra2 as usize]));
            }
            if t == high {
                r.set("C", false);
            }
            if t == high + in_delay {
                apply(r, next);
            }
            r.rig.tick();
        }
        cur = next;
        // sampled 1 rt before the next rise
        if (r.read_bus("RD1", bits), r.read_bus("RD2", bits)) != expect.unwrap() {
            return Some(cyc);
        }
    }
    None
}

/// MCHPRS operating-point sweep: env RF_AB/RF_BITS (default 2/4),
/// RF_POINTS="high:period,high:period,..." (default a small grid).
#[test]
#[ignore]
fn mem_rf_clocked_sweep() {
    let ev = |k: &str, d: i32| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
    let (abits, bits) = (ev("RF_AB", 2), ev("RF_BITS", 4));
    let pts: Vec<(i32, i32)> = std::env::var("RF_POINTS")
        .unwrap_or_else(|_| "60:120,40:100,30:90,20:80,60:80,60:70".into())
        .split(',')
        .map(|s| {
            let (h, p) = s.split_once(':').unwrap();
            (h.parse().unwrap(), p.parse().unwrap())
        })
        .collect();
    let cycles = ev("RF_CYCLES", 60) as usize;
    let tier = ev("RF_TIER", 0);
    let mut r = rf_rig(&RfSpec { abits, bits, delay_reps: 3, tier });
    for (h, p) in pts {
        let res = rf_clocked(&mut r, cycles, 0x5EED ^ (h as u64) << 8 ^ p as u64, h, p, 4);
        println!("{}x{} high {:3} period {:3}: {}", 1 << abits, bits, h, p,
            match res { None => format!("PASS {} cycles", cycles), Some(c) => format!("FAIL at cycle {}", c) });
    }
}

/// Every macro input pin must be reachable by a routed net: its internal
/// wire tree needs strength <= 15 at the pin (the router's sink minimum).
#[test]
fn mem_rf_pin_strengths() {
    for (ab, bits, tier) in [(2, 4, 0), (5, 32, 0), (2, 4, TIER_D), (5, 32, TIER_D)] {
        let (def, _) = regfile(&RfSpec { abits: ab, bits, delay_reps: 3, tier });
        let worst = def
            .ports
            .iter()
            .filter(|p| p.direction == super::PortDirection::Input)
            .map(|p| (super::input_min_strength(&def.blocks, p.position), p.name.clone()))
            .max()
            .unwrap();
        println!("{}: worst input pin min strength {} ({})", def.name, worst.0, worst.1);
        assert!(worst.0 <= 8, "{}: pin {} needs strength {}", def.name, worst.1, worst.0);
    }
}
