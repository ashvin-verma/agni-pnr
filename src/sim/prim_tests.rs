//! Routing-primitive characterisation in real MCHPRS (rev 8734f72).
//! Every structure is built block-by-block in a TestWorld, driven by levers
//! and measured. Run with `--nocapture` to see the `PRIM|...` result lines
//! that are transcribed into docs/routing_primitives.md.
//! Coordinates here are relative: x east, z south, y up.

use mchprs_blocks::blocks::{Block, LeverFace, RedstoneWire, Repeater, SlabType};
use mchprs_blocks::{BlockDirection as Dir, BlockPos};
use mchprs_world::testing::TestWorld;
use mchprs_world::World;

const OX: i32 = 8;
const OY: i32 = 16;
const OZ: i32 = 8;
fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x + OX, y + OY, z + OZ)
}

struct Rig {
    w: TestWorld,
    wires: Vec<BlockPos>,
    all: Vec<BlockPos>,
    clash: bool,
    mark: usize,
}

impl Rig {
    fn new() -> Self {
        Rig { w: TestWorld::new(3, 2, 3), wires: vec![], all: vec![], clash: false, mark: 0 }
    }
    fn put(&mut self, x: i32, y: i32, z: i32, b: Block) {
        let pos = p(x, y, z);
        let old = self.w.get_block(pos);
        if !matches!(old, Block::Air {}) && format!("{:?}", old) != format!("{:?}", b) {
            self.clash = true;
        }
        if matches!(b, Block::RedstoneWire(_)) && !self.wires.contains(&pos) {
            self.wires.push(pos);
        }
        self.w.set_block(pos, b);
        self.all.push(pos);
    }
    fn solid(&mut self, x: i32, y: i32, z: i32) {
        self.put(x, y, z, Block::Sandstone {});
    }
    fn support(&mut self, x: i32, y: i32, z: i32) {
        if matches!(self.w.get_block(p(x, y - 1, z)), Block::Air {}) {
            self.solid(x, y - 1, z);
        }
    }
    fn wire(&mut self, x: i32, y: i32, z: i32) {
        self.support(x, y, z);
        self.put(x, y, z, Block::RedstoneWire(RedstoneWire::default()));
    }
    fn lever(&mut self, x: i32, y: i32, z: i32) -> BlockPos {
        self.support(x, y, z);
        self.put(x, y, z, Block::Lever { face: LeverFace::Floor, facing: Dir::North, powered: false });
        p(x, y, z)
    }
    fn rep(&mut self, x: i32, y: i32, z: i32, facing: Dir) {
        self.support(x, y, z);
        self.put(x, y, z, Block::Repeater(Repeater { delay: 1, facing, locked: false, powered: false }));
    }
    fn mark(&mut self) {
        self.mark = self.all.len();
    }
    /// bounding box (W x H x D) of everything placed since mark()
    fn bbox(&self) -> String {
        let s = &self.all[self.mark..];
        let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
        for q in s {
            for (i, v) in [q.x, q.y, q.z].iter().enumerate() {
                lo[i] = lo[i].min(*v);
                hi[i] = hi[i].max(*v);
            }
        }
        format!("{}x{}x{}", hi[0] - lo[0] + 1, hi[1] - lo[1] + 1, hi[2] - lo[2] + 1)
    }
    fn tick(&mut self) {
        self.w.to_be_ticked.sort_by_key(|e| (e.ticks_left, e.tick_priority));
        for e in &mut self.w.to_be_ticked {
            e.ticks_left = e.ticks_left.saturating_sub(1);
        }
        while self.w.to_be_ticked.first().map_or(1, |e| e.ticks_left) == 0 {
            let e = self.w.to_be_ticked.remove(0);
            mchprs_redstone::tick(self.w.get_block(e.pos), &mut self.w, e.pos);
        }
    }
    fn settle(&mut self) {
        for _ in 0..600 {
            if self.w.to_be_ticked.is_empty() {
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
            Block::RedstoneTorch { lit } | Block::RedstoneWallTorch { lit, .. } => {
                if lit {
                    15
                } else {
                    0
                }
            }
            Block::Repeater(r) => {
                if r.powered {
                    15
                } else {
                    0
                }
            }
            _ => 0,
        }
    }
    fn lev(&mut self, lever: BlockPos, on: bool) {
        let b = self.w.get_block(lever);
        if let Block::Lever { powered, .. } = b {
            if powered != on {
                mchprs_redstone::on_use(b, &mut self.w, lever);
            }
        } else {
            panic!("not a lever");
        }
    }
    /// set lever, count ticks until `out` is (>0)==target (None if never)
    fn drive_until(&mut self, lever: BlockPos, on: bool, out: BlockPos, target: bool) -> Option<u32> {
        self.lev(lever, on);
        let mut t = 0;
        while (self.read(out) > 0) != target {
            if t > 200 {
                return None;
            }
            self.tick();
            t += 1;
        }
        self.settle();
        Some(t)
    }
}

#[derive(Clone, Copy)]
struct Inst {
    lever: BlockPos,
    out: BlockPos,
    inv: bool,
}

fn dxz(d: Dir) -> (i32, i32) {
    match d {
        Dir::East => (1, 0),
        Dir::West => (-1, 0),
        Dir::South => (0, 1),
        Dir::North => (0, -1),
    }
}
fn flip(d: Dir) -> Dir {
    match d {
        Dir::East => Dir::West,
        Dir::West => Dir::East,
        o => o,
    }
}

// ---------------- builders ----------------

fn stairs(r: &mut Rig, up: bool, h: i32, lead: i32, dz: i32) -> Inst {
    let sgn = if up { 1 } else { -1 };
    let y0 = if up { 0 } else { h };
    let lever = r.lever(0, y0, dz);
    for x in 1..=1 + lead {
        r.wire(x, y0, dz);
    }
    r.mark();
    for k in 1..=h {
        r.wire(1 + lead + k, y0 + sgn * k, dz);
    }
    Inst { lever, out: p(1 + lead + h, y0 + sgn * h, dz), inv: false }
}

fn helix(r: &mut Rig, h: i32, lead: i32, dz: i32) -> Inst {
    let lever = r.lever(0, 0, dz);
    for x in 1..=lead {
        r.wire(x, 0, dz);
    }
    r.mark();
    let x0 = lead + 1;
    let c = [(x0, 0), (x0 + 1, 0), (x0 + 1, 1), (x0, 1)];
    for k in 0..=h {
        let (x, z) = c[(k % 4) as usize];
        r.wire(x, k, z + dz);
    }
    let (x, z) = c[(h % 4) as usize];
    Inst { lever, out: p(x, h, z + dz), inv: false }
}

fn tower_up(r: &mut Rig, n: i32, lead: i32, dz: i32, mir: bool) -> Inst {
    assert!(!mir || lead == 0);
    let fx = |x: i32| if mir { 4 - x } else { x };
    let x0 = lead + 2;
    let lever = r.lever(fx(0), 0, dz);
    for x in 1..=lead + 1 {
        r.wire(fx(x), 0, dz);
    }
    r.mark();
    r.solid(fx(x0), 0, dz);
    for i in 0..n {
        r.put(fx(x0), 1 + 2 * i, dz, Block::RedstoneTorch { lit: true });
        r.solid(fx(x0), 2 + 2 * i, dz);
    }
    r.wire(fx(x0), 2 * n + 1, dz);
    Inst { lever, out: p(fx(x0), 2 * n + 1, dz), inv: n % 2 == 1 }
}

fn ladder_down(r: &mut Rig, n: i32, lead: i32, dz: i32, mir: bool) -> Inst {
    assert!(!mir || lead == 0);
    let fx = |x: i32| if mir { 4 - x } else { x };
    let x0 = lead + 2;
    let lever = r.lever(fx(0), 0, dz);
    for x in 1..=lead + 1 {
        r.wire(fx(x), 0, dz);
    }
    r.mark();
    r.solid(fx(x0), 0, dz);
    let dirs = [Dir::East, Dir::South, Dir::North, Dir::West];
    let mut out = p(0, 0, 0);
    for i in 0..n {
        let d = dirs[(i % 4) as usize];
        let d = if mir { flip(d) } else { d };
        let (ddx, ddz) = dxz(d);
        let (tx, tz) = (fx(x0) + ddx, dz + ddz);
        r.put(tx, -i, tz, Block::RedstoneWallTorch { facing: d, lit: true });
        r.wire(tx, -i - 1, tz);
        r.solid(fx(x0), -i - 1, dz);
        out = p(tx, -i - 1, tz);
    }
    Inst { lever, out, inv: n % 2 == 1 }
}

// ---------------- harness ----------------

fn verify(name: &str, param: &str, build: impl Fn(&mut Rig) -> Inst, exp_on: u8) {
    let mut r = Rig::new();
    let i = build(&mut r);
    assert!(!r.clash, "{} {}: block clash in builder", name, param);
    let bbox = r.bbox();
    r.finish();
    let (e_off, e_on) = if i.inv { (exp_on, 0) } else { (0, exp_on) };
    let off0 = r.read(i.out);
    let rise = r.drive_until(i.lever, true, i.out, e_on > 0);
    let on = r.read(i.out);
    let fall = r.drive_until(i.lever, false, i.out, e_off > 0);
    let off = r.read(i.out);
    println!(
        "PRIM|{}|{}|{}|rise={:?}|fall={:?}|out(in=1)={}|out(in=0)={}|exp={}",
        name, param, bbox, rise, fall, on, off, exp_on
    );
    assert_eq!(off0, e_off, "{} {} initial", name, param);
    assert_eq!(on, e_on, "{} {} in=1", name, param);
    assert_eq!(off, e_off, "{} {} in=0", name, param);
}

fn pair_ok(build: impl Fn(&mut Rig) -> (Inst, Inst)) -> Result<(), String> {
    let mut r = Rig::new();
    let (a, b) = build(&mut r);
    if r.clash {
        return Err("block overlap".into());
    }
    r.finish();
    for (ia, ib) in [(false, false), (true, false), (false, true), (true, true)] {
        r.lev(a.lever, ia);
        r.lev(b.lever, ib);
        r.settle();
        let (oa, ob) = (r.read(a.out) > 0, r.read(b.out) > 0);
        if oa != (ia ^ a.inv) || ob != (ib ^ b.inv) {
            return Err(format!("crosstalk at in=({},{}) out=({},{})", ia, ib, oa, ob));
        }
    }
    Ok(())
}

fn pair_report(name: &str, build: impl Fn(&mut Rig, i32) -> (Inst, Inst)) -> Vec<bool> {
    let mut res = vec![];
    for d in 1..=4 {
        let r = pair_ok(|r| build(r, d));
        println!(
            "PAIR|{}|spacing={}|{}",
            name,
            d,
            match &r {
                Ok(_) => "OK".to_string(),
                Err(e) => e.clone(),
            }
        );
        res.push(r.is_ok());
    }
    res
}

// ---------------- 1. vertical transmission ----------------

#[test]
fn vert_staircase_up() {
    for lead in [0, 3, 8] {
        let h = 6;
        verify("stair_up", &format!("h={},lead={}", h, lead), |r| stairs(r, true, h, lead, 0), (15 - lead - h).max(0) as u8);
    }
}
#[test]
fn vert_staircase_down() {
    for lead in [0, 3, 8] {
        let h = 6;
        verify("stair_down", &format!("h={},lead={}", h, lead), |r| stairs(r, false, h, lead, 0), (15 - lead - h).max(0) as u8);
    }
}
#[test]
fn vert_helix_up() {
    for lead in [0, 3, 6] {
        let h = 8;
        verify("helix_up", &format!("h={},lead={}", h, lead), |r| helix(r, h, lead, 0), (15 - lead - h).max(0) as u8);
    }
}
#[test]
fn vert_torch_tower_up() {
    for n in 1..=4 {
        for lead in [0, 7, 14] {
            verify("torch_tower_up", &format!("torches={},lead={}", n, lead), |r| tower_up(r, n, lead, 0, false), 15);
        }
    }
}
#[test]
fn vert_torch_ladder_down() {
    for n in 1..=6 {
        for lead in [0, 14] {
            verify("torch_ladder_down", &format!("stages={},lead={}", n, lead), |r| ladder_down(r, n, lead, 0, false), 15);
        }
    }
}

#[test]
fn vert_pairs() {
    let s = pair_report("stair_up", |r, d| (stairs(r, true, 4, 0, 0), stairs(r, true, 4, 0, d)));
    let h = pair_report("helix_up", |r, d| (helix(r, 8, 0, 0), helix(r, 8, 0, d)));
    let t = pair_report("torch_tower_up(2)", |r, d| (tower_up(r, 2, 0, 0, false), tower_up(r, 2, 0, d, true)));
    let t1 = pair_report("torch_tower_up(1)", |r, d| (tower_up(r, 1, 0, 0, false), tower_up(r, 1, 0, d, true)));
    let l = pair_report("torch_ladder_down(4)", |r, d| (ladder_down(r, 4, 0, 0, false), ladder_down(r, 4, 0, d, true)));
    println!("stair {:?} helix {:?} tower {:?} {:?} ladder {:?}", s, h, t, t1, l);
}

// ---------------- 2. crossings ----------------

struct Net {
    inst: Inst,
    exp: u8,
}

fn check_cross(r: &mut Rig, a: &Net, b: &Net) -> Result<(), String> {
    r.finish();
    for (ia, ib) in [(false, false), (true, false), (false, true), (true, true)] {
        r.lev(a.inst.lever, ia);
        r.lev(b.inst.lever, ib);
        r.settle();
        let (oa, ob) = (r.read(a.inst.out), r.read(b.inst.out));
        let (ea, eb) = (if ia { a.exp } else { 0 }, if ib { b.exp } else { 0 });
        if oa != ea || ob != eb {
            return Err(format!("in=({},{}) out=({},{}) expected ({},{})", ia, ib, oa, ob, ea, eb));
        }
    }
    Ok(())
}

/// kind: 0 same-y plus junction, 1 stair bridge, 2 layered (B at y+2 on cap), 3 wire directly above wire
fn crossing(kind: i32, lead: i32) -> (Result<(), String>, String) {
    let mut r = Rig::new();
    let cx = 4;
    let la = r.lever(-lead - 1, 0, cx);
    for x in -lead..=8 {
        r.wire(x, 0, cx);
    }
    let na = 9 + lead;
    let yb = |z: i32| match kind {
        1 => match z {
            3 | 5 => 1,
            4 => 2,
            _ => 0,
        },
        2 => 2,
        3 => 1,
        _ => 0,
    };
    let lb = r.lever(cx, yb(-lead - 1), -lead - 1);
    let mut nb = 0;
    for z in -lead..=8 {
        nb += 1;
        if kind == 1 && z == 2 {
            r.mark();
        }
        r.wire(cx, yb(z), z);
    }
    let a = Net { inst: Inst { lever: la, out: p(8, 0, cx), inv: false }, exp: (15 - (na - 1)).max(0) as u8 };
    let b = Net { inst: Inst { lever: lb, out: p(cx, yb(8), 8), inv: false }, exp: (15 - (nb - 1)).max(0) as u8 };
    let res = if r.clash { Err("clash".into()) } else { check_cross(&mut r, &a, &b) };
    let bb = if kind == 1 { r.bbox() } else { String::new() };
    (res, format!("expA={} expB={} bridge_bbox={}", a.exp, b.exp, bb))
}

#[test]
fn cross_same_y_negative() {
    let (r, e) = crossing(0, 0);
    println!("CROSS|same_y_plus|{:?}|{}", r, e);
    assert!(r.is_err(), "same-y junction must short the nets");
}
#[test]
fn cross_stair_bridge() {
    for lead in [0, 3, 6] {
        let (r, e) = crossing(1, lead);
        println!("CROSS|stair_bridge|lead={}|{:?}|{}", lead, r, e);
        assert!(r.is_ok(), "{:?}", r);
    }
}
#[test]
fn cross_layered() {
    for lead in [0, 3, 6] {
        let (r, e) = crossing(2, lead);
        println!("CROSS|layered_y+2|lead={}|{:?}|{}", lead, r, e);
        assert!(r.is_ok(), "{:?}", r);
    }
}
#[test]
fn cross_wire_stack_negative() {
    let (r, e) = crossing(3, 0);
    println!("CROSS|wire_directly_above_wire|{:?}|{}", r, e);
}

// ---------------- 3. buses ----------------

fn bus(nets: &[(i32, i32)], cap: bool, len: i32, repeater_at: i32) -> Result<(), String> {
    let mut r = Rig::new();
    let mut ins = vec![];
    for &(z, y) in nets {
        let lv = r.lever(-1, y, z);
        for x in 0..=len {
            if x == repeater_at {
                r.rep(x, y, z, Dir::West);
            } else {
                r.wire(x, y, z);
            }
            if cap {
                r.solid(x, y + 1, z);
            }
        }
        ins.push((lv, p(len, y, z)));
    }
    if r.clash {
        return Err("clash".into());
    }
    r.finish();
    let n = ins.len();
    for i in 0..n {
        for invert in [false, true] {
            for j in 0..n {
                r.lev(ins[j].0, (j == i) != invert);
            }
            r.settle();
            for j in 0..n {
                let want = (j == i) != invert;
                if (r.read(ins[j].1) > 0) != want {
                    return Err(format!("net {} wrong (pattern i={} invert={})", j, i, invert));
                }
            }
        }
    }
    Ok(())
}

#[test]
fn bus_density() {
    let cases: Vec<(&str, Vec<(i32, i32)>, bool)> = vec![
        ("same_y_pitch1", vec![(0, 0), (1, 0), (2, 0)], false),
        ("same_y_pitch2", vec![(0, 0), (2, 0), (4, 0), (6, 0)], false),
        ("zigzag_pitch1_uncapped", vec![(0, 0), (1, 1), (2, 0), (3, 1)], false),
        ("zigzag_pitch1_capped", vec![(0, 0), (1, 1), (2, 0), (3, 1), (4, 0)], true),
        ("same_y_pitch1_capped", vec![(0, 0), (1, 0), (2, 0)], true),
        ("zigzag_pitch1_dy1_down_capped", vec![(0, 1), (1, 0), (2, 1)], true),
        ("lattice_3z_x_2layers_capped", vec![(0, 0), (1, 1), (2, 0), (0, 2), (1, 3), (2, 2)], true),
        (
            "lattice_6z_x_4layers_capped",
            (0..6).flat_map(|z| (0..4).map(move |l| (z, 2 * l + (z & 1)))).collect(),
            true,
        ),
        ("stack_dy2_cap_between", vec![(0, 0), (0, 2), (0, 4)], true),
        ("stack_dy2_no_cap", vec![(0, 0), (0, 2)], false),
        ("stack_dy3", vec![(0, 0), (0, 3)], false),
        ("stack_dy1_direct", vec![(0, 0), (0, 1)], false),
    ];
    let mut ok = std::collections::HashMap::new();
    for (name, nets, cap) in &cases {
        let res = bus(nets, *cap, 16, 8);
        println!("BUS|{}|nets={}|cap={}|{:?}", name, nets.len(), cap, res);
        ok.insert(*name, res.is_ok());
    }
    assert!(!ok["same_y_pitch1"]);
    assert!(ok["same_y_pitch2"]);
    assert!(!ok["zigzag_pitch1_uncapped"]);
    assert!(ok["zigzag_pitch1_capped"]);
    assert!(ok["lattice_3z_x_2layers_capped"]);
}

/// Stacked logic layers (`placer::TIER_PITCH` = 12): layer 0's top routed
/// wire is at y 7 (on a support at 6), layer 1's lowest routed wire at 7 + 2
/// on its support at 8. Every net runs 17 long with a repeater, directly
/// above / diagonally above the other layer's nets; all must stay
/// independent. Negative controls: at pitch 11 (layer-1 wires from y 8) the
/// stack shorts, both straight above (dust on dust) and diagonally.
#[test]
fn stack_pitch() {
    let over = bus(&[(0, 7), (2, 7), (4, 7), (0, 9), (2, 9), (4, 9)], false, 16, 8);
    let diag = bus(&[(0, 7), (2, 7), (4, 7), (1, 9), (3, 9), (5, 9)], false, 16, 8);
    let p11_over = bus(&[(0, 7), (0, 8)], false, 16, 8);
    let p11_diag = bus(&[(0, 7), (1, 8)], false, 16, 8);
    println!("STACK|pitch12_over|{:?}
STACK|pitch12_diag|{:?}
STACK|pitch11_over|{:?}
STACK|pitch11_diag|{:?}",
        over, diag, p11_over, p11_diag);
    assert!(over.is_ok(), "{:?}", over);
    assert!(diag.is_ok(), "{:?}", diag);
    assert!(p11_over.is_err());
    assert!(p11_diag.is_err());
}

// ---------------- 4. isolation / block probes ----------------

fn kinds() -> Vec<(&'static str, Block)> {
    let mut v = vec![
        ("air", Block::Air {}),
        ("sandstone", Block::Sandstone {}),
        ("glass", Block::Glass {}),
        ("stained_glass", Block::WhiteStainedGlass {}),
        ("slab_bottom", Block::SmoothStoneSlab { ty: SlabType::Bottom, waterlogged: false }),
        ("slab_top", Block::SmoothStoneSlab { ty: SlabType::Top, waterlogged: false }),
        ("slab_double", Block::SmoothStoneSlab { ty: SlabType::Double, waterlogged: false }),
        ("glowstone", Block::Glowstone {}),
    ];
    for (n, s) in [
        ("target", "minecraft:target"),
        ("barrel", "minecraft:barrel"),
        ("hopper", "minecraft:hopper"),
        ("lamp", "minecraft:redstone_lamp"),
        ("iron_trapdoor", "minecraft:iron_trapdoor"),
    ] {
        if let Some(b) = crate::sim::mc::parse_block_string(s) {
            v.push((n, b));
        }
    }
    v
}

/// wires A (x=0) and B (x=1); returns (A drives B, B drives A).
/// b_up: A at y0 with `y_block` as cap above A, B at y1 on `x_support`.
/// else: A at y1, B at y0 with `y_block` as filler above B (beside A).
fn diag_pair(b_up: bool, y_block: Block, x_support: Block) -> (bool, bool) {
    let mut res = [false; 2];
    for dir in 0..2 {
        let mut r = Rig::new();
        let (ya, yb) = if b_up { (0, 1) } else { (1, 0) };
        let la = r.lever(-1, ya, 0);
        r.wire(0, ya, 0);
        let lb = r.lever(2, yb, 0);
        r.wire(1, yb, 0);
        if b_up {
            r.w.set_block(p(0, ya + 1, 0), y_block);
            r.w.set_block(p(1, yb - 1, 0), x_support);
        } else {
            r.w.set_block(p(1, yb + 1, 0), y_block);
        }
        r.all.push(p(0, ya + 1, 0));
        r.all.push(p(1, yb - 1, 0));
        r.all.push(p(1, yb + 1, 0));
        r.finish();
        let (src, dst) = if dir == 0 { (la, p(1, yb, 0)) } else { (lb, p(0, ya, 0)) };
        r.lev(src, true);
        r.settle();
        res[dir] = r.read(dst) > 0;
    }
    (res[0], res[1])
}

#[test]
fn isolation_diagonal_matrix() {
    for (name, blk) in kinds() {
        let (a2b_up, b2a_up) = diag_pair(true, blk, Block::Sandstone {});
        let (a2b_dn, b2a_dn) = diag_pair(false, blk, Block::Sandstone {});
        println!(
            "ISO|{}|B-high(cap above A): A->B={} B->A={}|B-low(filler above B): A->B={} B->A={}|solid={} transp={}",
            name, a2b_up, b2a_up, a2b_dn, b2a_dn, blk.is_solid(), blk.is_transparent()
        );
    }
    assert_eq!(diag_pair(true, Block::Sandstone {}, Block::Sandstone {}), (false, false));
    assert_eq!(diag_pair(false, Block::Sandstone {}, Block::Sandstone {}), (false, false));
    println!("ISO|glass_support_for_B(no cap)|{:?}", diag_pair(true, Block::Air {}, Block::Glass {}));
    println!("ISO|control air|{:?}", diag_pair(true, Block::Air {}, Block::Sandstone {}));
}

#[test]
fn isolation_block_strong_power() {
    for (name, blk) in kinds() {
        if matches!(blk, Block::Air {}) {
            continue;
        }
        let mut r = Rig::new();
        let lv = r.lever(-1, 0, 0);
        r.wire(0, 0, 0);
        r.w.set_block(p(1, 0, 0), blk);
        r.all.push(p(1, 0, 0));
        r.put(1, 1, 0, Block::RedstoneTorch { lit: true });
        r.finish();
        let before = r.read(p(1, 1, 0));
        r.lev(lv, true);
        r.settle();
        let after = r.read(p(1, 1, 0));
        println!(
            "BLK|{}|torch before={} after_wire_on={} => conducts_to_torch={}",
            name,
            before,
            after,
            before > 0 && after == 0
        );
    }
}
