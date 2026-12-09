//! Vertical-interconnect characterisation for docs/routing_3d.md (section 2),
//! in real MCHPRS (fork rev f5cd320), in both parity modes. Each structure is
//! built block by block, driven by levers and measured; run with
//! `--nocapture` for the `R3D|...` lines the document quotes.
//!
//! What is measured here (the staircase, the 2x2 helix, torch towers and
//! ladders are in `prim_tests`):
//!  * the glass / top-slab zigzag riser: 2x1 columns, one level per dust,
//!    0 rt, upward only;
//!  * its keep-out (one clear column on every side);
//!  * a riser of any height in 5x1 columns: zigzag segments joined by a
//!    repeater that fires into a solid with dust on top (13 levels per rt);
//!  * a bidirectional helix of any height on solid supports only: a 3x2
//!    racetrack with a flat repeater every second turn (8 levels per rt).

use mchprs_blocks::blocks::{Block, LeverFace, RedstoneWire, Repeater, SlabType};
use mchprs_blocks::{BlockDirection as Dir, BlockPos};
use mchprs_world::testing::TestWorld;
use mchprs_world::World;

const OX: i32 = 8;
const OY: i32 = 3;
const OZ: i32 = 8;
fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x + OX, y + OY, z + OZ)
}

struct Rig {
    w: TestWorld,
    wires: Vec<BlockPos>,
    all: Vec<BlockPos>,
}

impl Rig {
    fn new(vanilla: bool) -> Self {
        let mut w = TestWorld::new(3, 7, 2);
        w.redstone.parity = if vanilla { mchprs_world::Parity::VANILLA } else { mchprs_world::Parity::LEGACY };
        Rig { w, wires: vec![], all: vec![] }
    }
    fn put(&mut self, x: i32, y: i32, z: i32, b: Block) {
        let pos = p(x, y, z);
        assert!(matches!(self.w.get_block(pos), Block::Air {}), "block clash at ({x},{y},{z})");
        if matches!(b, Block::RedstoneWire(_)) {
            self.wires.push(pos);
        }
        self.w.set_block(pos, b);
        self.all.push(pos);
    }
    fn solid(&mut self, x: i32, y: i32, z: i32) {
        self.put(x, y, z, Block::Sandstone {});
    }
    /// dust on `sup` (placed under it unless something is there already)
    fn wire_on(&mut self, x: i32, y: i32, z: i32, sup: Block) {
        if matches!(self.w.get_block(p(x, y - 1, z)), Block::Air {}) {
            self.put(x, y - 1, z, sup);
        }
        self.put(x, y, z, Block::RedstoneWire(RedstoneWire::default()));
    }
    fn wire(&mut self, x: i32, y: i32, z: i32) {
        self.wire_on(x, y, z, Block::Sandstone {});
    }
    fn lever(&mut self, x: i32, y: i32, z: i32) -> BlockPos {
        self.solid(x, y - 1, z);
        self.put(x, y, z, Block::Lever { face: LeverFace::Floor, facing: Dir::North, powered: false });
        p(x, y, z)
    }
    /// `facing` = the input side
    fn rep(&mut self, x: i32, y: i32, z: i32, facing: Dir) {
        if matches!(self.w.get_block(p(x, y - 1, z)), Block::Air {}) {
            self.solid(x, y - 1, z);
        }
        self.put(x, y, z, Block::Repeater(Repeater { delay: 1, facing, locked: false, powered: false }));
    }
    fn tick(&mut self) {
        mchprs_redstone::tick_world(&mut self.w);
    }
    fn settle(&mut self) {
        for _ in 0..600 {
            if !crate::sim::mc::has_pending(&self.w) {
                return;
            }
            self.tick();
        }
        panic!("did not settle");
    }
    fn finish(&mut self) {
        for _ in 0..2 {
            for &pos in &self.wires.clone() {
                let n = mchprs_redstone::wire::get_state_for_placement(&self.w, pos);
                self.w.set_block(pos, Block::RedstoneWire(n));
            }
        }
        for pos in self.all.clone() {
            let b = self.w.get_block(pos);
            mchprs_redstone::update(b, &mut self.w, pos);
        }
        self.settle();
    }
    fn read(&self, pos: BlockPos) -> u8 {
        match self.w.get_block(pos) {
            Block::RedstoneWire(w) => w.power,
            _ => panic!("not a wire at {pos:?}"),
        }
    }
    fn lev(&mut self, lever: BlockPos, on: bool) {
        let b = self.w.get_block(lever);
        match b {
            Block::Lever { powered, .. } => {
                if powered != on {
                    mchprs_redstone::on_use(b, &mut self.w, lever);
                }
            }
            _ => panic!("not a lever"),
        }
    }
    /// flip the lever, count redstone ticks until `out` is on/off as asked
    fn drive(&mut self, lever: BlockPos, on: bool, out: BlockPos) -> u32 {
        self.lev(lever, on);
        let mut t = 0;
        while (self.read(out) > 0) != on {
            assert!(t < 400, "output never followed the lever");
            self.tick();
            t += 1;
        }
        self.settle();
        t
    }
}

fn glass() -> Block {
    Block::Glass {}
}
fn top_slab() -> Block {
    Block::SmoothStoneSlab { ty: SlabType::Top, waterlogged: false }
}

/// `n` dust above the dust at (x0, y0, z): dust k at (x0 + dir * (k % 2), y0 + k, z)
/// on `sup`. Two columns, one level per dust. Returns the top dust.
fn zigzag(r: &mut Rig, x0: i32, y0: i32, z: i32, dir: i32, n: i32, sup: &dyn Fn() -> Block) -> (i32, i32) {
    for k in 1..=n {
        r.wire_on(x0 + dir * (k % 2), y0 + k, z, sup());
    }
    (x0 + dir * (n % 2), y0 + n)
}

/// lever (0,0,z), dust (1,0,z), then a zigzag of `h` levels in columns 1 and 2
fn riser(r: &mut Rig, z: i32, h: i32, sup: &dyn Fn() -> Block) -> (BlockPos, BlockPos) {
    let lever = r.lever(0, 0, z);
    r.wire(1, 0, z);
    let (x, y) = zigzag(r, 1, 0, z, 1, h, sup);
    (lever, p(x, y, z))
}

#[test]
fn riser_zigzag_up() {
    let kinds: [(&str, &dyn Fn() -> Block, bool); 3] =
        [("glass", &glass, true), ("top_slab", &top_slab, true), ("sandstone", &|| Block::Sandstone {}, false)];
    for (name, sup, works) in kinds {
        for vanilla in [false, true] {
            for h in [4, 13, 14, 15] {
                let mut r = Rig::new(vanilla);
                let (lever, out) = riser(&mut r, 0, h, sup);
                r.finish();
                assert_eq!(r.read(out), 0);
                r.lev(lever, true);
                // dust only: the whole column settles inside the lever's own update
                let on = r.read(out);
                assert!(!crate::sim::mc::has_pending(&r.w), "no scheduled tick in a dust-only riser");
                r.lev(lever, false);
                let off = r.read(out);
                println!("R3D|zigzag_up|{name}|parity={}|h={h}|out(1)={on}|out(0)={off}|rt=0", if vanilla { "vanilla" } else { "legacy" });
                assert_eq!(on, if works { (15 - h).max(0) as u8 } else { 0 }, "{name} h={h}");
                assert_eq!(off, 0);
            }
        }
    }
}

/// A lever beside the TOP dust: nothing below it lights (dust on a transparent
/// block is not read from below).
#[test]
fn riser_zigzag_is_one_way() {
    let kinds: [(&str, &dyn Fn() -> Block); 2] = [("glass", &glass), ("top_slab", &top_slab)];
    for (name, sup) in kinds {
        for vanilla in [false, true] {
            let mut r = Rig::new(vanilla);
            r.wire(1, 0, 0);
            let h = 6;
            let (x, y) = zigzag(&mut r, 1, 0, 0, 1, h, sup);
            assert_eq!(x, 1);
            let lever = r.lever(0, y, 0);
            r.finish();
            r.lev(lever, true);
            r.settle();
            let top = r.read(p(x, y, 0));
            let below: Vec<u8> = (0..h).map(|k| r.read(p(1 + k % 2, k, 0))).collect();
            println!("R3D|zigzag_down|{name}|parity={}|top={top}|below={below:?}", if vanilla { "vanilla" } else { "legacy" });
            assert_eq!(top, 15);
            assert!(below.iter().all(|&v| v == 0), "{name}: the signal must not travel down");
        }
    }
}

fn independent(r: &mut Rig, a: (BlockPos, BlockPos), b: (BlockPos, BlockPos)) -> Result<(), String> {
    r.finish();
    for (ia, ib) in [(false, false), (true, false), (false, true), (true, true)] {
        r.lev(a.0, ia);
        r.lev(b.0, ib);
        r.settle();
        let (oa, ob) = (r.read(a.1) > 0, r.read(b.1) > 0);
        if oa != ia || ob != ib {
            return Err(format!("in=({ia},{ib}) out=({oa},{ob})"));
        }
    }
    Ok(())
}

/// Keep-out of a glass riser: a second riser or a foreign flat wire one column
/// away shorts (glass caps nothing); with one clear column it is independent.
#[test]
fn riser_spacing() {
    for vanilla in [false, true] {
        let par = if vanilla { "vanilla" } else { "legacy" };
        // two risers side by side (z apart)
        for d in [1, 2, 3] {
            let mut r = Rig::new(vanilla);
            let a = riser(&mut r, 0, 8, &glass);
            let b = riser(&mut r, d, 8, &glass);
            let res = independent(&mut r, a, b);
            println!("R3D|riser_pair_z|parity={par}|pitch={d}|{res:?}");
            assert_eq!(res.is_ok(), d >= 2);
        }
        // two risers end to end (x): `gap` clear columns between them
        for gap in [0, 1] {
            let mut r = Rig::new(vanilla);
            let a = riser(&mut r, 0, 8, &glass);
            let xb = 3 + gap;
            let lb = r.lever(xb, 0, -1);
            r.wire(xb, 0, 0);
            let (x, y) = zigzag(&mut r, xb, 0, 0, 1, 8, &glass);
            let res = independent(&mut r, a, (lb, p(x, y, 0)));
            println!("R3D|riser_pair_x|parity={par}|gap={gap}|{res:?}");
            assert_eq!(res.is_ok(), gap >= 1);
        }
        // a foreign flat wire passing the riser (along x, z apart), with and without a solid cap
        for (d, cap) in [(1, false), (1, true), (2, false)] {
            let mut r = Rig::new(vanilla);
            let a = riser(&mut r, 0, 8, &glass);
            let lb = r.lever(-2, 5, d);
            for x in -1..=4 {
                r.wire(x, 5, d);
                if cap {
                    r.solid(x, 6, d);
                }
            }
            let res = independent(&mut r, a, (lb, p(4, 5, d)));
            println!("R3D|riser_vs_flat|parity={par}|pitch={d}|cap={cap}|{res:?}");
            assert_eq!(res.is_ok(), d >= 2);
        }
    }
}

/// A riser of any height in 5 columns (x 1..5): zigzag segments in columns
/// (1,2) and (4,5) alternately, joined in the middle column by a repeater that
/// fires into a solid with dust on top (one level, 1 rt, back to 15).
#[test]
fn riser_regen_up() {
    for vanilla in [false, true] {
        let mut r = Rig::new(vanilla);
        let lever = r.lever(0, 0, 0);
        r.wire(1, 0, 0);
        let (mut x, mut y) = zigzag(&mut r, 1, 0, 0, 1, 13, &glass);
        let mut reps = 0;
        for seg in 0..5 {
            // the segment below ended beside the middle column
            let east = x == 2;
            assert!(x == 2 || x == 4);
            let (sx, facing) = if east { (4, Dir::West) } else { (2, Dir::East) };
            r.rep(3, y, 0, facing);
            r.solid(sx, y, 0);
            r.put(sx, y + 1, 0, Block::RedstoneWire(RedstoneWire::default()));
            reps += 1;
            let dir = if east { 1 } else { -1 };
            let n = if seg == 4 { 10 } else { 12 };
            let t = zigzag(&mut r, sx, y + 1, 0, dir, n, &glass);
            (x, y) = t;
        }
        let out = p(x, y, 0);
        r.finish();
        assert_eq!(r.read(out), 0);
        let rise = r.drive(lever, true, out);
        let on = r.read(out);
        let fall = r.drive(lever, false, out);
        println!(
            "R3D|riser_regen_up|parity={}|levels={y}|columns=5x1|repeaters={reps}|rise={rise}|fall={fall}|out={on}",
            if vanilla { "vanilla" } else { "legacy" }
        );
        assert_eq!(y, 13 + 4 * 13 + 11);
        assert_eq!((rise, fall), (reps, reps));
        assert_eq!(on, 15 - 10);
    }
}

/// Bidirectional helix of any height on solid supports only (today's palette
/// and router moves): dust walks round a 3x2 racetrack, two flat steps along
/// one long side and four climbing steps, so every turn gains 4 levels and
/// has one straight-flat cell; a repeater sits there on every second turn.
fn racetrack(r: &mut Rig, turns: i32, up: bool) -> (BlockPos, BlockPos, u32) {
    const C: [(i32, i32); 6] = [(0, 0), (1, 0), (2, 0), (2, 1), (1, 1), (0, 1)];
    let n = 6 * turns;
    let level = |i: i32| 4 * (i / 6) + (i % 6 - 2).max(0);
    let mut reps = 0;
    for i in 0..=n {
        let (x, z) = C[(i % 6) as usize];
        if i % 12 == 1 {
            r.rep(x, level(i), z, if up { Dir::West } else { Dir::East });
            reps += 1;
        } else {
            r.wire(x, level(i), z);
        }
    }
    let (bottom, top) = (p(0, 0, 0), p(0, level(n), 0));
    if up {
        (r.lever(-1, 0, 0), top, reps)
    } else {
        (r.lever(-1, level(n), 0), bottom, reps)
    }
}

#[test]
fn helix_racetrack_regen() {
    for vanilla in [false, true] {
        for up in [true, false] {
            let mut r = Rig::new(vanilla);
            let turns = 8;
            let (lever, out, reps) = racetrack(&mut r, turns, up);
            r.finish();
            assert_eq!(r.read(out), 0);
            let rise = r.drive(lever, true, out);
            let on = r.read(out);
            let fall = r.drive(lever, false, out);
            println!(
                "R3D|helix_racetrack|parity={}|{}|levels={}|columns=3x2|repeaters={reps}|rise={rise}|fall={fall}|out={on}",
                if vanilla { "vanilla" } else { "legacy" },
                if up { "up" } else { "down" },
                4 * turns
            );
            assert_eq!((rise, fall), (reps, reps));
            assert!(on >= 4);
        }
    }
}
