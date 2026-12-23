//! Device characterisation of the redstone "process" as MCHPRS (rev 8734f72)
//! implements it: delays, quirks, memory primitives, analog arithmetic and
//! pulse logic. Results are written up in docs/primitives.md; run with
//! `--nocapture` to see the `PRIM|...` lines quoted there.
//!
//! Every structure is built block by block in a `TestWorld` and run on three
//! engines:
//!  * `Interp`: MCHPRS's interpreted engine (`mchprs_redstone::tick`), as the
//!    celllib/mem tests use it;
//!  * `Rp`: redpiler direct backend, un-optimised (what `sim-mc-clocked`,
//!    lockstep and the macro spot checks use: wires stay nodes);
//!  * `RpOpt`: redpiler with `optimize: true` (what a real MCHPRS server
//!    runs with `/redpiler compile -o`; wires are folded into weighted edges,
//!    so only diodes/torches/lamps can be read).
//! Coordinates: x east, y up, z south. A repeater/comparator is given by its
//! INPUT side (codebase convention).

use mchprs_blocks::block_entities::{BlockEntity, ContainerType};
use mchprs_blocks::blocks::{Block, Comparator, ComparatorMode, LeverFace, RedstoneWire, Repeater};
use mchprs_blocks::{BlockDirection as D, BlockFacing, BlockPos};
use mchprs_redpiler::{Compiler, CompilerOptions, TaskMonitor};
use mchprs_world::testing::TestWorld;
use mchprs_world::{Parity, World};
use std::sync::Arc;

const OX: i32 = 48;
const OY: i32 = 20;
const OZ: i32 = 48;
fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x + OX, y + OY, z + OZ)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Interp,
    Rp,
    RpOpt,
}
const ALL: [Mode; 3] = [Mode::Interp, Mode::Rp, Mode::RpOpt];
/// modes in which wires (and so analog levels) can be read
const UNOPT: [Mode; 2] = [Mode::Interp, Mode::Rp];

fn off(d: D) -> (i32, i32) {
    match d {
        D::North => (0, -1),
        D::South => (0, 1),
        D::East => (1, 0),
        D::West => (-1, 0),
    }
}

/// A world under construction.
pub(crate) struct Proto {
    w: TestWorld,
    placed: Vec<BlockPos>,
    levers: Vec<BlockPos>,
}

impl Proto {
    fn new() -> Self {
        Self::sized(8, 8)
    }
    fn sized(cx: i32, cz: i32) -> Self {
        Proto { w: TestWorld::new(cx, 3, cz), placed: vec![], levers: vec![] }
    }
    fn put(&mut self, x: i32, y: i32, z: i32, b: Block) {
        let pos = p(x, y, z);
        let old = self.w.get_block(pos);
        assert!(
            matches!(old, Block::Air {}) || old == b,
            "proto clash at ({},{},{}): {:?} vs {:?}",
            x,
            y,
            z,
            old,
            b
        );
        self.w.set_block(pos, b);
        self.placed.push(pos);
    }
    fn sup(&mut self, x: i32, y: i32, z: i32) {
        if matches!(self.w.get_block(p(x, y - 1, z)), Block::Air {}) {
            self.put(x, y - 1, z, Block::Sandstone {});
        }
    }
    fn solid(&mut self, x: i32, y: i32, z: i32) {
        self.put(x, y, z, Block::Sandstone {});
    }
    fn wire(&mut self, x: i32, y: i32, z: i32) {
        self.sup(x, y, z);
        self.put(x, y, z, Block::RedstoneWire(RedstoneWire::default()));
    }
    fn rep(&mut self, x: i32, y: i32, z: i32, input: D, delay: u8) {
        self.sup(x, y, z);
        self.put(x, y, z, Block::Repeater(Repeater { delay, facing: input, locked: false, powered: false }));
    }
    fn cmp(&mut self, x: i32, y: i32, z: i32, input: D, subtract: bool) {
        self.sup(x, y, z);
        let mode = if subtract { ComparatorMode::Subtract } else { ComparatorMode::Compare };
        self.put(x, y, z, Block::Comparator(Comparator { facing: input, mode, powered: false }));
    }
    /// wall torch; `facing` points away from the block it hangs on
    fn wtorch(&mut self, x: i32, y: i32, z: i32, facing: D) {
        self.put(x, y, z, Block::RedstoneWallTorch { lit: true, facing });
    }
    fn lamp(&mut self, x: i32, y: i32, z: i32) {
        self.put(x, y, z, Block::RedstoneLamp { lit: false });
    }
    fn rblock(&mut self, x: i32, y: i32, z: i32) {
        self.put(x, y, z, Block::RedstoneBlock {});
    }
    /// barrel whose comparator override is `ss` (as if filled with items)
    fn barrel(&mut self, x: i32, y: i32, z: i32, ss: u8) {
        self.put(x, y, z, Block::Barrel { facing: BlockFacing::Up, open: false });
        self.w.set_block_entity(
            p(x, y, z),
            BlockEntity::Container { comparator_override: ss, inventory: vec![], ty: ContainerType::Barrel },
        );
    }
    /// floor lever (on a support it strongly powers); returns its index
    fn lever(&mut self, x: i32, y: i32, z: i32) -> usize {
        self.sup(x, y, z);
        self.put(x, y, z, Block::Lever { face: LeverFace::Floor, facing: D::North, powered: false });
        self.levers.push(p(x, y, z));
        self.levers.len() - 1
    }
    /// Analog source: a buffer comparator at `at` (input side `dir`) reading
    /// a 15-wire line that runs from `at` towards `dir`, with a lever beside
    /// every wire on side `side`. Lever k-1 (k = 1..15) alone gives level k
    /// at the buffer output, 1 rt later. Returns the 15 lever indices.
    fn dac(&mut self, at: (i32, i32, i32), dir: D, side: D) -> Vec<usize> {
        let (x, y, z) = at;
        self.cmp(x, y, z, dir, false);
        let (dx, dz) = off(dir);
        let (sx, sz) = off(side);
        let mut lv = vec![0; 15];
        for j in 0..15 {
            let (wx, wz) = (x + dx * (j + 1), z + dz * (j + 1));
            self.wire(wx, y, wz);
            // lever j gives 15 - j at the wire next to the buffer
            lv[(14 - j) as usize] = self.lever(wx + sx, y, wz + sz);
        }
        lv
    }
    fn build(&self, mode: Mode) -> Dut {
        self.build_with(mode, None)
    }
    /// `parity: Some(..)` sets the world's parity mode (agni-parity fork) and drives the
    /// interpreted engine with `mchprs_redstone::tick_world`, which keeps the clock that
    /// torch burnout needs and runs piston block events.
    fn build_with(&self, mode: Mode, parity: Option<Parity>) -> Dut {
        // TestWorld is not Clone: rebuild from the placed list
        let mut w = TestWorld::new(self.w.x_size, self.w.y_size, self.w.z_size);
        if let Some(parity) = parity {
            w.redstone.parity = parity;
        }
        for &pos in &self.placed {
            w.set_block(pos, self.w.get_block(pos));
            if let Some(be) = self.w.get_block_entity(pos) {
                w.set_block_entity(pos, be.clone());
            }
        }
        for &pos in &self.placed {
            mchprs_redstone::update(w.get_block(pos), &mut w, pos);
        }
        let mut d = Dut {
            w,
            rp: None,
            levers: self.levers.clone(),
            lv: vec![false; self.levers.len()],
            now: 0,
            world_tick: parity.is_some(),
        };
        d.settle(2000);
        if mode != Mode::Interp {
            let bounds = (
                BlockPos::new(0, 0, 0),
                BlockPos::new(d.w.x_size * 16 - 1, d.w.y_size * 16 - 1, d.w.z_size * 16 - 1),
            );
            let opts = CompilerOptions { optimize: mode == Mode::RpOpt, ..Default::default() };
            let mut c = Compiler::default();
            c.compile(&d.w, bounds, opts, d.w.to_be_ticked.clone(), Arc::new(TaskMonitor::default()));
            d.rp = Some(c);
        }
        d
    }
}

/// A running world on one engine.
pub(crate) struct Dut {
    w: TestWorld,
    rp: Option<Compiler>,
    levers: Vec<BlockPos>,
    lv: Vec<bool>,
    now: u64,
    /// interpreted engine: tick with `mchprs_redstone::tick_world` instead of the classic loop
    world_tick: bool,
}

impl Dut {
    fn set(&mut self, i: usize, v: bool) {
        if self.lv[i] == v {
            return;
        }
        self.lv[i] = v;
        let pos = self.levers[i];
        match &mut self.rp {
            Some(c) => c.on_use_block(pos),
            None => {
                let b = self.w.get_block(pos);
                mchprs_redstone::on_use(b, &mut self.w, pos);
            }
        }
    }
    fn use_block(&mut self, x: i32, y: i32, z: i32) {
        let pos = p(x, y, z);
        match &mut self.rp {
            Some(c) => c.on_use_block(pos),
            None => {
                let b = self.w.get_block(pos);
                mchprs_redstone::on_use(b, &mut self.w, pos);
            }
        }
    }
    fn tick(&mut self) {
        self.now += 1;
        match &mut self.rp {
            Some(c) => c.tick(),
            None if self.world_tick => mchprs_redstone::tick_world(&mut self.w),
            None => {
                let w = &mut self.w;
                w.to_be_ticked.sort_by_key(|e| (e.ticks_left, e.tick_priority));
                for e in &mut w.to_be_ticked {
                    e.ticks_left = e.ticks_left.saturating_sub(1);
                }
                while w.to_be_ticked.first().map_or(1, |e| e.ticks_left) == 0 {
                    let e = w.to_be_ticked.remove(0);
                    mchprs_redstone::tick(w.get_block(e.pos), w, e.pos);
                }
            }
        }
    }
    fn run(&mut self, n: u32) {
        for _ in 0..n {
            self.tick();
        }
    }
    fn pending(&mut self) -> bool {
        match &mut self.rp {
            Some(c) => c.has_pending_ticks(),
            None => {
                let r = &self.w.redstone;
                !self.w.to_be_ticked.is_empty() || !r.block_events.is_empty() || !r.moving_blocks.is_empty()
            }
        }
    }
    fn settle(&mut self, max: u32) -> u32 {
        for t in 0..max {
            if !self.pending() {
                return t;
            }
            self.tick();
        }
        max
    }
    /// wire power; 15/0 for diodes, torches, lamps, levers. In the interpreted
    /// engine a comparator reads its exact output strength; under redpiler
    /// only its powered flag is flushed.
    fn read(&mut self, x: i32, y: i32, z: i32) -> u8 {
        let pos = p(x, y, z);
        if let Some(c) = &mut self.rp {
            c.flush(&mut self.w);
        }
        let b15 = |b: bool| if b { 15 } else { 0 };
        match self.w.get_block(pos) {
            Block::RedstoneWire(w) => w.power,
            Block::Repeater(r) => b15(r.powered),
            Block::Comparator(c) => {
                if self.rp.is_none() {
                    match self.w.get_block_entity(pos) {
                        Some(BlockEntity::Comparator { output_strength }) => *output_strength,
                        _ => 0,
                    }
                } else {
                    b15(c.powered)
                }
            }
            Block::RedstoneTorch { lit } | Block::RedstoneWallTorch { lit, .. } => b15(lit),
            Block::RedstoneLamp { lit } => b15(lit),
            Block::Lever { powered, .. } => b15(powered),
            Block::Observer { powered, .. } => b15(powered),
            other => panic!("read at ({},{},{}): {:?}", x, y, z, other),
        }
    }
    fn on(&mut self, x: i32, y: i32, z: i32) -> bool {
        self.read(x, y, z) > 0
    }
    /// Trace of `read(out)` for `n` ticks; element 0 is read before any tick.
    fn trace(&mut self, out: (i32, i32, i32), n: u32) -> Vec<u8> {
        let mut v = vec![self.read(out.0, out.1, out.2)];
        for _ in 0..n {
            self.tick();
            v.push(self.read(out.0, out.1, out.2));
        }
        v
    }
}

fn first_change(tr: &[u8]) -> Option<usize> {
    tr.iter().position(|&s| (s > 0) != (tr[0] > 0))
}
fn high_count(tr: &[u8]) -> usize {
    tr.iter().filter(|&&s| s > 0).count()
}

/// Ticks from a lever edge until `out` changes (0 = in the same tick).
fn edge_delay(d: &mut Dut, out: (i32, i32, i32), to: bool) -> usize {
    let before = d.on(out.0, out.1, out.2);
    d.set(0, to);
    let mut t = 0;
    while d.on(out.0, out.1, out.2) == before && t < 30 {
        d.tick();
        t += 1;
    }
    t
}

/// Output width (rt high, or low if `inverting`) for a `w`-rt input pulse.
fn pulse_width(d: &mut Dut, out: (i32, i32, i32), w: u32, inverting: bool) -> usize {
    d.settle(50);
    let mut n = 0;
    d.set(0, true);
    for t in 0..w + 25 {
        if t == w {
            d.set(0, false);
        }
        d.tick();
        if d.on(out.0, out.1, out.2) != inverting {
            n += 1;
        }
    }
    n
}

/// rise delay, fall delay and output widths for 1-rt and 2-rt input
/// pulses, for an element driven by lever 0 and read at `out`
fn edge_profile(proto: &Proto, mode: Mode, out: (i32, i32, i32), inverting: bool) -> (usize, usize, usize, usize) {
    let mut d = proto.build(mode);
    let a = edge_delay(&mut d, out, true);
    d.settle(50);
    let b = edge_delay(&mut d, out, false);
    let w1 = pulse_width(&mut d, out, 1, inverting);
    let w2 = pulse_width(&mut d, out, 2, inverting);
    (a, b, w1, w2)
}

// ------------------------------------------------------------------ Part A

/// Device delays and pulse behaviour: repeater 1-4, comparator, wall torch,
/// lamp, button, wire decay.
#[test]
fn prim_device_delays() {
    for mode in ALL {
        for d in 1..=4u8 {
            let mut pr = Proto::new();
            pr.lever(0, 0, 0);
            pr.rep(1, 0, 0, D::West, d);
            let (r, f, w1, w2) = edge_profile(&pr, mode, (1, 0, 0), false);
            println!("PRIM|delay|{:?}|repeater d={}|rise {} fall {}|1rt pulse -> {} rt|2rt -> {} rt", mode, d, r, f, w1, w2);
            assert_eq!((r, f), (d as usize, d as usize));
            assert_eq!(w1, d.max(1) as usize, "repeater extends a short pulse to its delay");
        }
        for sub in [false, true] {
            let mut pr = Proto::new();
            pr.lever(0, 0, 0);
            pr.cmp(1, 0, 0, D::West, sub);
            let (r, f, w1, w2) = edge_profile(&pr, mode, (1, 0, 0), false);
            println!("PRIM|delay|{:?}|comparator sub={}|rise {} fall {}|1rt pulse -> {} rt|2rt -> {} rt", mode, sub, r, f, w1, w2);
            assert_eq!((r, f, w1), (1, 1, 1));
        }
        // wall torch on a block powered by a lever on top of it
        let mut pr = Proto::new();
        pr.lever(1, 1, 0); // support (1,0,0) is the torch's block
        pr.wtorch(2, 0, 0, D::East);
        let (r, f, w1, w2) = edge_profile(&pr, mode, (2, 0, 0), true);
        println!("PRIM|delay|{:?}|wall torch|off {} on {}|1rt low pulse -> {} rt|2rt -> {} rt", mode, r, f, w1, w2);
        assert_eq!((r, f), (1, 1));
        // lamp beside a lever
        let mut pr = Proto::new();
        pr.lever(0, 0, 0);
        pr.lamp(1, 0, 0);
        let (r, f, w1, w2) = edge_profile(&pr, mode, (1, 0, 0), false);
        println!("PRIM|delay|{:?}|lamp|on {} off {}|1rt pulse -> {} rt|2rt -> {} rt", mode, r, f, w1, w2);
        // button (10 rt) read through a repeater
        let mut pr = Proto::new();
        pr.sup(0, 0, 0);
        pr.put(0, 0, 0, Block::StoneButton { face: LeverFace::Floor, facing: D::North, powered: false });
        pr.rep(1, 0, 0, D::West, 1);
        let mut dut = pr.build(mode);
        dut.use_block(0, 0, 0);
        let tr = dut.trace((1, 0, 0), 20);
        println!("PRIM|delay|{:?}|stone button|pulse {} rt (through a d=1 repeater)", mode, high_count(&tr));
        assert_eq!(high_count(&tr), 10);
    }
    // wire decay (wires are only readable un-optimised)
    for mode in UNOPT {
        let mut pr = Proto::new();
        pr.lever(0, 0, 0);
        for x in 1..=17 {
            pr.wire(x, 0, 0);
        }
        let mut d = pr.build(mode);
        d.set(0, true);
        let levels: Vec<u8> = (1..=17).map(|x| d.read(x, 0, 0)).collect();
        println!("PRIM|wire|{:?}|lever + 17 wires, same tick: {:?}", mode, levels);
        assert_eq!(levels, (0..17).map(|i| 15u8.saturating_sub(i)).collect::<Vec<_>>());
    }
}

/// What MCHPRS does NOT implement, and comparator/lock input rules.
#[test]
fn prim_engine_quirks() {
    // blocks that do not exist or are inert
    for name in ["minecraft:piston", "minecraft:sticky_piston", "minecraft:dropper", "minecraft:daylight_detector", "minecraft:sculk_sensor"] {
        let known = Block::from_name(name).is_some();
        println!("PRIM|quirk|block {} known to MCHPRS: {}", name, known);
        // the agni-parity fork adds pistons (interpreted engine only; redpiler refuses them)
        assert_eq!(known, name.ends_with("piston"), "{name}");
    }
    // observer: upstream MCHPRS had no behaviour for it; the agni-parity fork makes it pulse
    // for 1 rt whenever the watched block changes, on every engine
    for mode in ALL {
        let mut pr = Proto::new();
        pr.lever(0, 0, 0);
        pr.wire(1, 0, 0);
        pr.put(2, 0, 0, Block::Observer { facing: BlockFacing::West, powered: false });
        pr.rep(3, 0, 0, D::West, 1);
        let mut d = pr.build(mode);
        let mut seen = 0;
        for k in 0..10 {
            d.set(0, k % 2 == 0);
            for _ in 0..3 {
                d.tick();
                seen += (d.read(3, 0, 0) > 0) as u32;
            }
        }
        println!("PRIM|quirk|{:?}|observer watching a toggling wire: output seen {} times", mode, seen);
        assert_eq!(seen, 10, "one 1 rt pulse per toggle");
    }
    // no torch burnout: a torch toggled every rt for 400 rt keeps following
    for mode in ALL {
        let mut pr = Proto::new();
        pr.lever(1, 1, 0);
        pr.wtorch(2, 0, 0, D::East);
        let mut d = pr.build(mode);
        let mut ok = 0;
        for k in 0..400u32 {
            d.set(0, k % 2 == 0);
            d.tick();
            if d.on(2, 0, 0) == (k % 2 == 1) {
                ok += 1;
            }
        }
        println!("PRIM|quirk|{:?}|torch toggled each rt for 400 rt: {} / 400 correct (vanilla burns out after 8 in 60 gt)", mode, ok);
        assert_eq!(ok, 400);
    }
    // repeater lock only by a diode on the side; a powered wire on the side neither locks nor powers
    for mode in ALL {
        let mut pr = Proto::new();
        let dl = pr.lever(0, 0, 1); // data
        pr.rep(1, 0, 1, D::West, 1); // S, sides north/south
        let wl = pr.lever(1, 0, 3); // wire on S's south side
        pr.wire(1, 0, 2);
        let mut d = pr.build(mode);
        d.set(wl, true);
        d.settle(20);
        d.set(dl, true);
        d.settle(20);
        let follows = d.on(1, 0, 1);
        println!("PRIM|quirk|{:?}|repeater with a powered wire on its side still follows its input: {}", mode, follows);
        assert!(follows);
    }
    // comparator side inputs: wire / diode / redstone block count; a lever or
    // a strongly powered solid on the side do not
    for mode in UNOPT {
        let cases: Vec<(&str, Box<dyn Fn(&mut Proto)>)> = vec![
            ("wire", Box::new(|pr: &mut Proto| { pr.wire(1, 0, 1); pr.lever(1, 0, 2); })),
            ("repeater", Box::new(|pr: &mut Proto| { pr.rep(1, 0, 1, D::South, 1); pr.lever(1, 0, 2); })),
            ("lever", Box::new(|pr: &mut Proto| { pr.lever(1, 0, 1); })),
            ("lever-powered solid", Box::new(|pr: &mut Proto| { pr.solid(1, 0, 1); pr.lever(1, 1, 1); })),
        ];
        for (name, f) in cases {
            let mut pr = Proto::new();
            pr.rblock(0, 0, 0);
            pr.cmp(1, 0, 0, D::West, true);
            pr.wire(2, 0, 0);
            f(&mut pr);
            let mut d = pr.build(mode);
            let before = d.read(2, 0, 0);
            let last = d.levers.len() - 1;
            d.set(last, true);
            d.settle(20);
            let after = d.read(2, 0, 0);
            println!("PRIM|quirk|{:?}|subtract comparator (back 15) side={}: out {} -> {}", mode, name, before, after);
        }
    }
    // comparator overrides: composter levels, cake, water cauldron
    for mode in UNOPT {
        let mut res = vec![];
        for lvl in 0..=8u8 {
            let mut pr = Proto::new();
            pr.put(0, 0, 0, Block::Composter { level: lvl });
            pr.cmp(1, 0, 0, D::West, false);
            pr.wire(2, 0, 0);
            res.push(pr.build(mode).read(2, 0, 0));
        }
        println!("PRIM|quirk|{:?}|composter level 0..8 -> comparator {:?}", mode, res);
        assert_eq!(res, (0..=8).collect::<Vec<u8>>());
        let mut pr = Proto::new();
        pr.put(0, 0, 0, Block::WaterCauldron { level: 3 });
        pr.cmp(1, 0, 0, D::West, false);
        pr.wire(2, 0, 0);
        let wc = pr.build(mode).read(2, 0, 0);
        println!("PRIM|quirk|{:?}|water cauldron level 3 -> comparator {} (vanilla 3)", mode, wc);
    }
    // an EMPTY cauldron behind a comparator: upstream MCHPRS panicked (it listed
    // the cauldron as readable but had no value for it); the agni-parity fork reads 0
    let r = std::panic::catch_unwind(|| {
        let mut pr = Proto::new();
        pr.put(0, 0, 0, Block::Cauldron {});
        pr.cmp(1, 0, 0, D::West, false);
        pr.build(Mode::Interp);
    });
    println!("PRIM|quirk|empty cauldron behind a comparator panics MCHPRS: {}", r.is_err());
    assert!(r.is_ok());
}

// ------------------------------------------------------------------ Part B

/// B1: one locked repeater as a 1-bit latch (S + its lock repeater L).
/// Data lever -> S (input west) -> Q; lock lever -> L (input north, d=1) ->
/// S's north side.
fn replatch(pr: &mut Proto, sdelay: u8) -> (usize, usize) {
    let d = pr.lever(0, 0, 1);
    pr.rep(1, 0, 1, D::West, sdelay);
    let lk = pr.lever(1, 0, -1);
    pr.rep(1, 0, 0, D::North, 1);
    (d, lk)
}

#[test]
fn prim_mem_repeater_latch() {
    for mode in ALL {
        for sd in [1u8, 2] {
            let mut pr = Proto::new();
            let (dl, lk) = replatch(&mut pr, sd);
            // capture window: D goes 0->1 at time k relative to the lock lever at 0
            let mut win = vec![];
            for k in -4i32..=4 {
                let mut d = pr.build(mode);
                let t0 = 10i32;
                for t in 0..40i32 {
                    if t == t0 {
                        d.set(lk, true);
                    }
                    if t == t0 + k {
                        d.set(dl, true);
                    }
                    d.tick();
                }
                win.push((k, d.on(1, 0, 1)));
            }
            let captured: Vec<i32> = win.iter().filter(|w| w.1).map(|w| w.0).collect();
            println!("PRIM|latch|{:?}|S d={}: D edge at k rt vs lock lever (k<0 = before): new value captured for k in {:?}", mode, sd, captured);
            // retention: locked, D toggled randomly for 10k rt
            let mut d = pr.build(mode);
            d.set(dl, true);
            d.settle(10);
            d.set(lk, true);
            d.settle(10);
            let mut x = 0x9e3779b97f4a7c15u64;
            let mut bad = 0;
            for _ in 0..10_000 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                d.set(dl, x & 1 == 1);
                d.tick();
                if !d.on(1, 0, 1) {
                    bad += 1;
                }
            }
            println!("PRIM|latch|{:?}|S d={}: held 1 under 10k rt of random D churn: {} bad reads", mode, sd, bad);
            assert_eq!(bad, 0);
            // transparent D -> Q, and unlock -> Q (D already changed)
            let mut d = pr.build(mode);
            d.set(dl, true);
            let tr = d.trace((1, 0, 1), 8);
            let dq = first_change(&tr).unwrap();
            d.set(lk, true);
            d.settle(10);
            d.set(dl, false);
            d.settle(10);
            d.set(lk, false);
            let tr = d.trace((1, 0, 1), 8);
            let uq = first_change(&tr).unwrap();
            println!("PRIM|latch|{:?}|S d={}: D->Q {} rt transparent, unlock->Q {} rt", mode, sd, dq, uq);
            assert_eq!(dq, sd as usize);
        }
    }
    // state survives a redpiler compile of the world it was written in (the
    // latch's state is block state, saved with the world)
    let mut pr = Proto::new();
    let (dl, lk) = replatch(&mut pr, 1);
    let mut d = pr.build(Mode::Interp);
    d.set(dl, true);
    d.settle(10);
    d.set(lk, true);
    d.settle(10);
    d.set(dl, false);
    d.settle(10);
    let bounds = (BlockPos::new(0, 0, 0), BlockPos::new(127, 47, 127));
    let mut c = Compiler::default();
    c.compile(&d.w, bounds, CompilerOptions::default(), d.w.to_be_ticked.clone(), Arc::new(TaskMonitor::default()));
    d.rp = Some(c);
    d.run(100);
    let q = d.on(1, 0, 1);
    println!("PRIM|latch|locked 1 written in the interpreter, then redpiler-compiled and run 100 rt: Q = {}", q);
    assert!(q);
}

/// B2: cross-coupled torch RS latch. Q = T1. Lever "R" on B1 resets, lever
/// "S" on B2 sets.
fn torch_rs(pr: &mut Proto) -> (usize, usize) {
    // B1 (0,0,0), T1 east of it; T1 -> W (2,0,0) -> B2 (3,0,0)
    let r = pr.lever(0, 1, 0); // support = B1
    pr.wtorch(1, 0, 0, D::East);
    pr.wire(2, 0, 0);
    let s = pr.lever(3, 1, 0); // support = B2
    // T2 on B2's south face, loop wire back to B1's south face
    pr.wtorch(3, 0, 1, D::South);
    for x in (0..=3).rev() {
        pr.wire(x, 0, 2);
    }
    pr.wire(0, 0, 1);
    (r, s)
}

#[test]
fn prim_mem_torch_rs_latch() {
    for mode in ALL {
        let mut pr = Proto::new();
        let (r, s) = torch_rs(&mut pr);
        let mut d = pr.build(mode);
        let q0 = d.on(1, 0, 0);
        // set with a 1-rt pulse
        let mut res = vec![];
        for (name, lever, want) in [("set", s, true), ("reset", r, false), ("set", s, true)] {
            let mut minw = None;
            for w in 1..=3u32 {
                let mut dd = pr.build(mode);
                if want {
                    // start from Q=0
                    dd.set(r, true);
                    dd.settle(20);
                    dd.set(r, false);
                    dd.settle(20);
                } else {
                    dd.set(s, true);
                    dd.settle(20);
                    dd.set(s, false);
                    dd.settle(20);
                }
                dd.set(lever, true);
                dd.run(w);
                dd.set(lever, false);
                dd.run(30);
                if dd.on(1, 0, 0) == want && dd.settle(50) < 50 {
                    minw = Some(w);
                    break;
                }
            }
            d.set(lever, true);
            let tr = d.trace((1, 0, 0), 10);
            let lat = first_change(&tr);
            d.settle(20);
            d.set(lever, false);
            d.run(5000);
            let held = d.on(1, 0, 0) == want && !d.pending();
            res.push(format!("{} latency {:?} rt, min pulse {:?} rt, held 5000 rt idle: {}", name, lat, minw, held));
            assert!(held);
        }
        println!("PRIM|rs|{:?}|power-up Q={} | {}", mode, q0, res.join(" | "));
    }
}

/// B3: 4-comparator analog ring (3x3). Corner solids X0..X3, comparators
/// A (subtract, clear side), B, C, D. Injector I writes into X0 (max with
/// the ring), reader R taps X1.
struct Ring {
    dac: Vec<usize>,
    clear: usize,
}
fn cmp_ring(pr: &mut Proto) -> Ring {
    for (x, z) in [(0, 0), (2, 0), (2, 2), (0, 2)] {
        pr.solid(x, 0, z);
    }
    pr.cmp(1, 0, 0, D::West, true); // A
    pr.cmp(2, 0, 1, D::North, false); // B
    pr.cmp(1, 0, 2, D::East, false); // C
    pr.cmp(0, 0, 1, D::South, false); // D
    pr.wire(1, 0, -1); // clear line on A's north side
    let clear = pr.lever(1, 0, -2);
    let dac = pr.dac((-1, 0, 0), D::West, D::North); // I
    pr.cmp(3, 0, 0, D::West, false); // R
    pr.wire(4, 0, 0);
    Ring { dac, clear }
}

#[test]
fn prim_mem_comparator_ring() {
    for mode in UNOPT {
        let mut pr = Proto::new();
        let ring = cmp_ring(&mut pr);
        let rd = (4, 0, 0);
        // static: every level, written once, held 2000 rt
        let mut d = pr.build(mode);
        let mut held = vec![];
        for v in 1..=15u8 {
            d.set(ring.clear, true);
            d.run(6);
            d.set(ring.clear, false);
            d.run(2);
            d.set(ring.dac[v as usize - 1], true);
            d.run(6); // fill the whole 4-rt loop
            d.set(ring.dac[v as usize - 1], false);
            let t_w = d.trace(rd, 8);
            let mut ok = true;
            for _ in 0..20 {
                d.run(100);
                ok &= d.read(rd.0, rd.1, rd.2) == v;
            }
            held.push((v, ok, t_w.iter().position(|&s| s == v)));
        }
        println!("PRIM|ring|{:?}|static level held 2000 rt (level, ok, rt from inject-end to reader): {:?}", mode, held);
        assert!(held.iter().all(|h| h.1));
        // clear time
        d.set(ring.clear, true);
        let tr = d.trace(rd, 8);
        println!("PRIM|ring|{:?}|clear -> reader 0 after {:?} rt", mode, tr.iter().position(|&s| s == 0));
        d.run(6);
        d.set(ring.clear, false);
        d.run(4);
        // dynamic: 4 different symbols, w rt each, circulating
        for w in [1u32, 2] {
            let syms: Vec<u8> = if w == 1 { vec![13, 4, 9, 7] } else { vec![11, 5] };
            d.set(ring.clear, true);
            d.run(6);
            d.set(ring.clear, false);
            d.run(2);
            for &s in &syms {
                d.set(ring.dac[s as usize - 1], true);
                d.run(w);
                d.set(ring.dac[s as usize - 1], false);
            }
            d.run(8);
            let tr = d.trace(rd, 4000);
            // expect period 4 with each symbol repeated w times
            let mut want: Vec<u8> = vec![];
            for &s in &syms {
                for _ in 0..w {
                    want.push(s);
                }
            }
            let ph = (0..4).find(|&ph| (0..4).all(|i| tr[i] == want[(i + ph) % 4]));
            let ok = ph.map_or(false, |ph| tr.iter().enumerate().all(|(i, &s)| s == want[(i + ph) % 4]));
            println!(
                "PRIM|ring|{:?}|dynamic {} symbols x {} rt: first 8 reads {:?}; exact for 4000 rt: {}",
                mode,
                syms.len(),
                w,
                &tr[..8],
                ok
            );
        }
    }
}

/// B5: delay lines. A straight chain of n delay-1 repeaters (digital) or n
/// comparators (analog, 16 levels) carries a random stream with symbols w rt
/// wide; check the output equals the input n rt later. Two lanes side by
/// side (pitch 1) check that parallel lines do not couple.
fn line_errors(mode: Mode, analog: bool, n: i32, w: u32, rd: u8) -> (usize, usize, usize) {
    let mut pr = Proto::sized(10, 4);
    let mut drv: Vec<Vec<usize>> = vec![];
    // the n line elements sit at x = 2 .. n+1 in lanes z = 0 and z = 1
    let outs: [(i32, i32, i32); 2];
    if analog {
        // lane 0: DAC buffer (0,0,0), extra stage (1,0,0)
        drv.push(pr.dac((0, 0, 0), D::West, D::North));
        pr.cmp(1, 0, 0, D::West, false);
        // lane 1: DAC buffer (0,0,3) -> hub (1,0,3) -> cmp (1,0,2) -> hub (1,0,1)
        drv.push(pr.dac((0, 0, 3), D::West, D::South));
        pr.solid(1, 0, 3);
        pr.cmp(1, 0, 2, D::South, false);
        pr.solid(1, 0, 1);
        for lane in 0..2 {
            for i in 2..n + 2 {
                pr.cmp(i, 0, lane, D::West, false);
            }
            pr.solid(n + 2, 0, lane);
        }
        // read-outs turn away from each other (one more comparator each)
        pr.cmp(n + 2, 0, -1, D::South, false);
        pr.wire(n + 2, 0, -2);
        pr.cmp(n + 2, 0, 2, D::North, false);
        pr.wire(n + 2, 0, 3);
        outs = [(n + 2, 0, -2), (n + 2, 0, 3)];
    } else {
        for lane in 0..2 {
            drv.push(vec![pr.lever(1, 0, lane)]);
            for i in 2..n + 2 {
                pr.rep(i, 0, lane, D::West, rd);
            }
        }
        outs = [(n + 1, 0, 0), (n + 1, 0, 1)];
    }
    let mut d = pr.build(mode);
    let mut x = 0x2545f4914f6cdd1du64 ^ (n as u64) ^ ((w as u64) << 20) ^ ((rd as u64) << 30);
    let mut rng = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let steps = 600usize;
    let mut inp: Vec<[u8; 2]> = vec![];
    let mut out: Vec<[u8; 2]> = vec![];
    let mut cur = [0u8; 2];
    for t in 0..steps {
        if t % w as usize == 0 && t < steps - 100 {
            for lane in 0..2 {
                let v = if analog { (rng() % 16) as u8 } else { 15 * (rng() & 1) as u8 };
                if analog {
                    if cur[lane] > 0 {
                        d.set(drv[lane][cur[lane] as usize - 1], false);
                    }
                    if v > 0 {
                        d.set(drv[lane][v as usize - 1], true);
                    }
                } else {
                    d.set(drv[lane][0], v > 0);
                }
                cur[lane] = v;
            }
        }
        inp.push(cur);
        d.tick();
        out.push([d.read(outs[0].0, outs[0].1, outs[0].2), d.read(outs[1].0, outs[1].1, outs[1].2)]);
    }
    // best lag (input applied before tick t, seen in out[t + lag])
    let mut best = (usize::MAX, usize::MAX, 0usize);
    for lag in 0..(n as usize * rd as usize + 8) {
        let mut errs = [0usize; 2];
        for t in 0..(steps - n as usize * rd as usize - 10) {
            for lane in 0..2 {
                let want = inp[t][lane];
                let got = out[t + lag][lane];
                if (analog && got != want) || (!analog && (got > 0) != (want > 0)) {
                    errs[lane] += 1;
                }
            }
        }
        if errs[0] + errs[1] < best.0.saturating_add(best.1) {
            best = (errs[0], errs[1], lag + 1);
        }
    }
    best
}

#[test]
fn prim_delay_lines() {
    for mode in UNOPT {
        for (rd, ws) in [(1u8, vec![1u32, 2, 3]), (2, vec![1, 2, 3]), (4, vec![2, 3, 4, 5])] {
            for w in ws {
                let (a, b, lat) = line_errors(mode, false, 32, w, rd);
                println!(
                    "PRIM|dline|{:?}|32 repeaters d={}, 2 lanes at pitch 1, random bits {} rt wide: errors {} / {} of ~490 rt, latency {} rt",
                    mode, rd, w, a, b, lat
                );
            }
        }
        for w in 1..=3u32 {
            let (a, b, lat) = line_errors(mode, true, 16, w, 1);
            println!(
                "PRIM|dline|{:?}|16 comparators, 2 lanes at pitch 1, random 0-15 levels {} rt wide: errors {} / {} of ~490 rt, latency {} rt",
                mode, w, a, b, lat
            );
        }
        // the working points used in docs/primitives.md
        assert_eq!(line_errors(mode, false, 32, 2, 1).0, 0);
        assert_eq!(line_errors(mode, true, 16, 2, 1).0, 0);
    }
}

/// B4: container + comparator as an analog ROM cell. Single cell: every
/// level; column: 4 cells on a dust bitline under a hub row, values
/// pre-compensated for the bitline's decay, selected one at a time.
#[test]
fn prim_mem_container_rom() {
    for mode in ALL {
        let mut got = vec![];
        for v in 0..=15u8 {
            let mut pr = Proto::new();
            pr.barrel(0, 0, 0, v);
            pr.cmp(1, 0, 0, D::West, false);
            pr.wire(2, 0, 0);
            pr.rep(3, 0, 0, D::West, 1);
            let mut d = pr.build(mode);
            got.push(if mode == Mode::RpOpt { d.read(3, 0, 0) } else { d.read(2, 0, 0) });
        }
        println!("PRIM|crom|{:?}|barrel override 0..15 -> comparator read {:?}", mode, got);
        if mode != Mode::RpOpt {
            assert_eq!(got, (0..=15).collect::<Vec<u8>>());
        }
    }
    // a column of 4 cells, pitch 3 in z
    let rows = 4i32;
    let zend = 3 * (rows - 1);
    for mode in UNOPT {
        let mut worst = 0;
        let mut x = 0x1234_5678u64;
        let mut trials = 0;
        for _trial in 0..8 {
            let mut pr = Proto::new();
            let mut vals = vec![];
            let mut sel = vec![];
            for r in 0..rows {
                let z = 3 * r;
                let dist = (zend - z) as u8;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let v = (x % (16 - dist as u64)) as u8;
                vals.push(v);
                pr.barrel(2, 0, z, v + dist); // stored pre-compensated
                pr.cmp(1, 0, z, D::East, true); // gate G (subtract), sides N/S
                pr.solid(0, 0, z); // hub over the bitline
                pr.solid(0, 0, z + 1); // fillers stop the select wire reaching the bitline
                pr.solid(0, 0, z + 2);
                pr.wire(1, 0, z + 1); // select line on G's south side
                sel.push(pr.lever(2, 0, z + 1));
            }
            for z in 0..=zend {
                pr.wire(0, -1, z); // bitline under the hub row
            }
            pr.cmp(0, -1, zend + 1, D::North, false); // sense
            pr.wire(0, -1, zend + 2);
            let mut d = pr.build(mode);
            for &s in &sel {
                d.set(s, true); // deselect all (side 15 > any value -> 0)
            }
            d.settle(20);
            let idle = d.read(0, -1, zend + 2);
            for r in 0..rows as usize {
                d.set(sel[r], false);
                let tr = d.trace((0, -1, zend + 2), 6);
                let lat = tr.iter().position(|&s| s == vals[r]);
                assert_eq!(*tr.last().unwrap(), vals[r], "{:?} row {} vals {:?} idle {}", mode, r, vals, idle);
                worst = worst.max(lat.unwrap_or(99));
                d.set(sel[r], true);
                d.settle(20);
                trials += 1;
            }
            assert_eq!(idle, 0, "{:?} deselected column must read 0 (vals {:?})", mode, vals);
        }
        println!(
            "PRIM|crom|{:?}|4-cell column, pitch 3, dust bitline 0..{} under a hub row, pre-compensated values: {} reads exact, select->sense {} rt",
            mode, zend, trials, worst
        );
    }
}

// ------------------------------------------------------------------ Part C

/// Two buffered DACs into one element; `f` builds the element and returns
/// the output wire; check against `want` for all 16x16 inputs.
fn analog2(
    mode: Mode,
    build: &dyn Fn(&mut Proto) -> ((Vec<usize>, Vec<usize>), (i32, i32, i32)),
    want: &dyn Fn(u8, u8) -> u8,
) -> (usize, usize, u32) {
    let mut pr = Proto::new();
    let ((da, db), out) = build(&mut pr);
    let mut d = pr.build(mode);
    let mut bad = 0;
    let mut worst = 0;
    let mut cnt = 0;
    for a in 0..16u8 {
        for b in 0..16u8 {
            for l in da.iter().chain(db.iter()) {
                d.set(*l, false);
            }
            d.settle(30);
            if a > 0 {
                d.set(da[a as usize - 1], true);
            }
            if b > 0 {
                d.set(db[b as usize - 1], true);
            }
            let tr = d.trace(out, 10);
            let w = want(a, b);
            let got = *tr.last().unwrap();
            if got != w {
                bad += 1;
                if bad <= 4 {
                    println!("PRIM|alu|{:?}|  a={} b={} want {} got {}", mode, a, b, w, got);
                }
            }
            // settle time from the lever (includes the 1 rt input buffer)
            let st = (0..tr.len()).rev().find(|&i| tr[i] != got).map_or(0, |i| i + 1) as u32;
            worst = worst.max(st);
            cnt += 1;
        }
    }
    (bad, cnt, worst)
}

#[test]
fn prim_analog_alu() {
    for mode in UNOPT {
        // subtract and compare: C at origin, back DAC west, side DAC south
        for sub in [true, false] {
            let b = move |pr: &mut Proto| {
                let da = pr.dac((-1, 0, 0), D::West, D::North);
                let db = pr.dac((0, 0, 1), D::South, D::East);
                pr.cmp(0, 0, 0, D::West, sub);
                pr.wire(1, 0, 0);
                ((da, db), (1, 0, 0))
            };
            let (bad, n, st) = if sub {
                analog2(mode, &b, &|a, b| a.saturating_sub(b))
            } else {
                analog2(mode, &b, &|a, b| if a >= b { a } else { 0 })
            };
            println!("PRIM|alu|{:?}|{}: {} / {} wrong, settle <= {} rt from lever", mode, if sub { "subtract a-b" } else { "compare a>=b?a:0" }, bad, n, st);
            assert_eq!(bad, 0);
        }
        // max: two buffers strongly power one hub, a comparator reads it
        let b = |pr: &mut Proto| {
            let da = pr.dac((-1, 0, 0), D::West, D::North);
            let db = pr.dac((0, 0, 1), D::South, D::East);
            pr.solid(0, 0, 0);
            pr.cmp(1, 0, 0, D::West, false);
            pr.wire(2, 0, 0);
            ((da, db), (2, 0, 0))
        };
        let (bad, n, st) = analog2(mode, &b, &|a, b| a.max(b));
        println!("PRIM|alu|{:?}|max via hub: {} / {} wrong, settle <= {} rt", mode, bad, n, st);
        assert_eq!(bad, 0);
        // add: s = 15 - ((15 - a) - b), saturating at 15
        let b = |pr: &mut Proto| {
            pr.rblock(-1, 0, 0);
            pr.cmp(0, 0, 0, D::West, true); // C1 = 15 - a
            let da = pr.dac((0, 0, -1), D::North, D::West); // a on C1's north side
            pr.cmp(1, 0, 0, D::West, true); // C2 = C1 - b, out east into C3's side
            let db = pr.dac((1, 0, 1), D::South, D::West); // b on C2's south side
            // C3 = 15 - C2: back = solid S held at 15 by a repeater from a redstone block
            pr.solid(2, 0, 1);
            pr.rep(3, 0, 1, D::East, 1);
            pr.rblock(4, 0, 1);
            pr.cmp(2, 0, 0, D::South, true);
            pr.wire(2, 0, -1);
            ((da, db), (2, 0, -1))
        };
        let (bad, n, st) = analog2(mode, &b, &|a, b| (a + b).min(15));
        println!("PRIM|alu|{:?}|add min(a+b,15) with 3 subtract comparators: {} / {} wrong, settle <= {} rt", mode, bad, n, st);
    }
}

/// Pulse logic: rising-edge detector = subtract comparator with the signal
/// on its back and the signal delayed by a repeater (delay d) on its side.
#[test]
fn prim_pulse_logic() {
    for mode in ALL {
        for d in 1..=4u8 {
            let mut pr = Proto::new();
            pr.lever(-1, 0, 0);
            pr.cmp(0, 0, 0, D::West, true);
            pr.wire(-1, 0, 1);
            pr.wire(-1, 0, 2);
            pr.wire(0, 0, 2);
            pr.rep(0, 0, 1, D::South, d);
            pr.rep(1, 0, 0, D::West, 1);
            let mut dut = pr.build(mode);
            dut.settle(50);
            dut.set(0, true);
            let tr = dut.trace((1, 0, 0), 15);
            let rise = (first_change(&tr), high_count(&tr));
            dut.settle(30);
            dut.set(0, false);
            let tr = dut.trace((1, 0, 0), 15);
            let fall = high_count(&tr);
            println!("PRIM|pulse|{:?}|rising-edge detector, side repeater d={}: rise -> pulse at {:?} rt, {} rt wide; on fall: {} rt", mode, d, rise.0, rise.1, fall);
            // with d = 1 the side repeater (Highest priority, facing a
            // diode) wins the tick it shares with the comparator: no pulse
            if d == 1 {
                assert_eq!(rise.1, 0);
            } else {
                assert!(rise.1 > 0);
            }
            assert_eq!(fall, 0);
        }
    }
}

/// Pulsed latch: k repeater-lock latches S_i chained directly (S_i -> S_i+1,
/// no logic between), each locked by L_i reading one shared lock line. The
/// lock line is held high and dropped for `p` rt per clock (the pulse an
/// edge detector would make). Counts clocks where the chain did not shift
/// exactly one stage (missed capture or race-through), for S delay `ds`.
fn pulsed_shift(mode: Mode, ds: u8, p: u32, k: i32, h: u8) -> (usize, usize) {
    // stage pitch: S, then (if h > 0) a delay-h repeater standing in for the
    // minimum logic delay between latches
    let pitch = if h > 0 { 2 } else { 1 };
    let mut pr = Proto::new();
    let dl = pr.lever(-1, 0, 1);
    for i in 0..k {
        let x = i * pitch;
        pr.rep(x, 0, 1, D::West, ds);
        pr.rep(x, 0, 0, D::North, 1);
        pr.wire(x, 0, -1);
        if h > 0 {
            pr.rep(x + 1, 0, 1, D::West, h);
            pr.wire(x + 1, 0, -1);
        }
    }
    let lk = pr.lever(-1, 0, -1);
    let mut d = pr.build(mode);
    d.set(lk, true);
    d.settle(50);
    let mut model = vec![false; k as usize];
    let mut x = 0xdead_beef_1234_5678u64 ^ ds as u64 ^ (p as u64) << 8;
    let (mut bad, mut cycles) = (0, 0);
    for _ in 0..60 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let bit = x & 1 == 1;
        d.set(dl, bit);
        d.run(8);
        d.set(lk, false);
        d.run(p);
        d.set(lk, true);
        d.run(12);
        for i in (1..k as usize).rev() {
            model[i] = model[i - 1];
        }
        model[0] = bit;
        let got: Vec<bool> = (0..k).map(|i| d.on(i * pitch, 0, 1)).collect();
        if got != model {
            bad += 1;
            model = got; // resync so one race is counted once
        }
        cycles += 1;
    }
    (bad, cycles)
}

#[test]
fn prim_pulsed_latch() {
    for mode in ALL {
        for ds in 1..=2u8 {
            for h in 0..=3u8 {
                let mut row = vec![];
                for p in 1..=5u32 {
                    let (bad, n) = pulsed_shift(mode, ds, p, 6, h);
                    row.push(format!("p={}: {}/{}", p, bad, n));
                }
                println!(
                    "PRIM|plat|{:?}|6 latches, S d={}, latch-to-latch delay h={} rt, lock low for p rt (bad clocks): {}",
                    mode, ds, h, row.join(", ")
                );
            }
        }
        // the working point used in docs/primitives.md
        assert_eq!(pulsed_shift(mode, 1, 1, 6, 1).0, 0);
    }
}

// ---------------------------------------------------------------------------------------
// agni-parity fork: observers, torch burnout, pistons (see the fork's PARITY.md)

/// An observer watching a wire pulses for exactly 1 rt, 1 rt after the wire changes, on
/// every engine; the repeater behind it stretches nothing (delay 1).
#[test]
fn prim_observer_pulse() {
    for mode in ALL {
        let mut pr = Proto::new();
        pr.lever(0, 0, 0);
        pr.wire(1, 0, 0);
        pr.put(2, 0, 0, Block::Observer { facing: BlockFacing::West, powered: false });
        pr.rep(3, 0, 0, D::West, 1);
        let mut d = pr.build(mode);
        d.set(0, true);
        let obs = d.trace((2, 0, 0), 5);
        let mut d = pr.build(mode);
        d.set(0, true);
        let rep = d.trace((3, 0, 0), 5);
        println!("PRIM|observer|{:?}|on edge: observer {:?} repeater {:?}", mode, obs, rep);
        assert_eq!(obs, [0, 15, 0, 0, 0, 0]);
        assert_eq!(rep, [0, 0, 15, 0, 0, 0]);
        // the falling edge pulses too
        d.set(0, false);
        assert_eq!(d.trace((3, 0, 0), 4), [0, 0, 15, 0, 0]);
    }
}

/// Torch burnout (parity mode): a wall torch whose input lever toggles every rt burns out on
/// its 8th turn-off within 30 rt, stays off, and re-checks 80 rt later. Without parity mode
/// it follows forever (see `prim_engine_quirks`). All engines give the same trace.
#[test]
fn prim_torch_burnout_parity() {
    let mut traces = vec![];
    for mode in ALL {
        let mut pr = Proto::new();
        pr.lever(1, 1, 0);
        pr.wtorch(2, 0, 0, D::East);
        let mut d = pr.build_with(mode, Some(Parity::VANILLA));
        let mut tr = vec![];
        for k in 0..200u32 {
            d.set(0, k % 2 == 0 && k < 120);
            d.tick();
            tr.push(d.on(2, 0, 0));
        }
        traces.push(tr);
    }
    assert!(traces.iter().all(|t| t == &traces[0]), "engines disagree: {:?}", traces);
    let tr = &traces[0];
    // follows the lever (off on even k, on on odd k) for its first 8 turn-offs ...
    for (k, &on) in tr.iter().enumerate().take(15) {
        assert_eq!(on, k % 2 == 1, "rt {k}: {tr:?}");
    }
    // ... the 8th turn-off (rt 14) burns it out. The burnout schedules the torch's 80 rt
    // re-check, and while that tick is pending, block updates from the lever cannot schedule
    // another one. So the torch stays off for 80 rt, then relights at the first chance with
    // the lever off (rt 95).
    let off_run = tr.iter().skip(14).take_while(|on| !**on).count();
    println!("PRIM|burnout|torch toggled each rt: off run after the 8th turn-off = {} rt", off_run);
    assert_eq!(off_run, 81, "{tr:?}");
    // lever stops at rt 120: lit again by the end
    assert!(tr[199], "{tr:?}");
}

/// Pistons (interpreted engine and, since fork f5cd320, redpiler): a piston pushes a redstone block
/// next to a lamp. Block events and the 1 rt move need `tick_world` (`build_with`).
#[test]
fn prim_piston_push() {
    use mchprs_blocks::blocks::Block as B;
    let mut pr = Proto::new();
    pr.lever(1, 0, 0);
    pr.put(2, 0, 0, B::Piston { extended: false, facing: BlockFacing::East });
    pr.rblock(3, 0, 0);
    pr.lamp(4, 0, 1);
    let mut d = pr.build_with(Mode::Interp, Some(Parity::LEGACY));
    d.set(0, true);
    // the lever flip queues the push for the next game tick; the block travels 2 game ticks
    // and lands in the first game tick of redstone tick 2
    let lamp = d.trace((4, 0, 1), 3);
    println!("PRIM|piston|push redstone block beside a lamp: lamp {:?}", lamp);
    assert_eq!(lamp, [0, 0, 15, 15]);
    assert_eq!(d.w.get_block(p(4, 0, 0)), B::RedstoneBlock {});
    // retracting leaves the block; the lamp stays on
    d.set(0, false);
    d.run(3);
    assert_eq!(d.w.get_block(p(3, 0, 0)), B::Air {});
    assert!(d.on(4, 0, 1));
    // the fork's redpiler runs pistons since f5cd320 (it refused them at c682eec): same trace
    let bounds = (BlockPos::new(0, 0, 0), BlockPos::new(8 * 16 - 1, 3 * 16 - 1, 8 * 16 - 1));
    assert_eq!(mchprs_redpiler::check_supported(&d.w, bounds), Ok(()));
    let mut r = pr.build_with(Mode::Rp, Some(Parity::LEGACY));
    r.set(0, true);
    assert_eq!(r.trace((4, 0, 1), 3), lamp, "redpiler piston push");
}

// Cell prototypes of the dense weight store study (docs/dense_rom.md).
#[path = "dense_tests.rs"]
mod dense_tests;
