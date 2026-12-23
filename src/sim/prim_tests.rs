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

// ---------------------------------------------------------------- glitch filter
//
// A repeater as a glitch filter (`sim::burn_repair`, docs/vanilla_compat.md
// section 3.2): the facts the measured-burnout repair and its timing rest on,
// measured in the engine.

/// lever, dust, repeater (`delay`, travelling east), dust, solid with a torch on top
fn filter_rig(delay: u8) -> (Rig, BlockPos, BlockPos, BlockPos) {
    let mut r = Rig::new();
    let lever = r.lever(0, 0, 0);
    r.wire(1, 0, 0);
    r.support(2, 0, 0);
    r.put(2, 0, 0, Block::Repeater(Repeater { delay, facing: Dir::West, locked: false, powered: false }));
    r.wire(3, 0, 0);
    r.solid(4, 0, 0);
    r.put(4, 1, 0, Block::RedstoneTorch { lit: true });
    r.finish();
    assert!(!r.clash && r.read(p(4, 1, 0)) == 15 && r.read(p(3, 0, 0)) == 0);
    (r, lever, p(3, 0, 0), p(4, 1, 0))
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

/// Drive the levers by `pat(rt, lever)` for `steps` rt; the vanilla burnout rule on the torch.
fn glitch_run(
    r: &mut Rig,
    levers: &[BlockPos],
    torch: BlockPos,
    steps: u64,
    mut pat: impl FnMut(u64, usize) -> bool,
) -> crate::sim::burnout::TorchMonitor {
    let mut mon = crate::sim::burnout::TorchMonitor::default();
    let mut lit = r.read(torch) > 0;
    for t in 0..steps {
        for (i, l) in levers.iter().enumerate() {
            r.lev(*l, pat(t, i));
        }
        r.tick();
        let now = r.read(torch) > 0;
        if lit && !now {
            mon.off((0, 0, 0), t);
        }
        lit = now;
    }
    mon
}

#[test]
fn repeater_delay_4_filters_glitch_trains() {
    // 2 rt on, 2 rt off (a carry chain's glitch train): through a delay-1 repeater the torch
    // turns off every 4 rt and burns; through delay 4 it cannot
    let square = |t: u64, _: usize| t % 4 < 2;
    let (mut r, lv, _, torch) = filter_rig(1);
    let m = glitch_run(&mut r, &[lv], torch, 200, square);
    assert!(m.burnouts > 0 && m.max_in_window >= 8, "delay 1: {}", m.line("square"));
    let (mut r, lv, _, torch) = filter_rig(4);
    let m = glitch_run(&mut r, &[lv], torch, 200, square);
    assert!(m.offs > 0 && m.max_in_window <= 4 && m.burnouts == 0, "delay 4: {}", m.line("square"));
    // any input: at most one rise per 8 rt, so at most 4 turn-offs in 30 rt
    for seed in 1..=20u64 {
        let mut g = Lcg(seed);
        let (mut r, lv, _, torch) = filter_rig(4);
        let mut on = false;
        let m = glitch_run(&mut r, &[lv], torch, 3000, |_, _| {
            // runs of 1-3 rt, as the measured trains, and now and then a long one
            if g.next(if on { 2 } else { 3 }) == 0 || g.next(40) == 0 {
                on = !on;
            }
            on
        });
        assert!(m.offs > 50 && m.max_in_window <= 4 && m.burnouts == 0, "seed {}: {}", seed, m.line("random"));
    }
}

/// One rt of the filter rig: lever to `on`, tick; output changes are logged at the rt they show.
fn filter_step(r: &mut Rig, lv: BlockPos, out: BlockPos, on: bool, t: &mut u64, last: &mut bool, changes: &mut Vec<u64>) {
    r.lev(lv, on);
    r.tick();
    *t += 1;
    let now = r.read(out) > 0;
    if now != *last {
        changes.push(*t);
        *last = now;
    }
}

#[test]
fn repeater_filter_delay_bounds() {
    // the timing the hold analysis and the STA use for a filter at delay D = 4: no answer
    // earlier than D rt after an input change (hold), and the last answer at most 2D - 1 rt
    // after the last input change (setup)
    const D: u64 = 4;
    let (mut r, lv, out, _) = filter_rig(D as u8);
    let (mut t, mut last, mut changes) = (0u64, false, Vec::new());
    // the worst case itself: a 1-rt pulse (up at rt 0, down at rt 1) is stretched to D rt
    filter_step(&mut r, lv, out, true, &mut t, &mut last, &mut changes);
    for _ in 0..20 {
        filter_step(&mut r, lv, out, false, &mut t, &mut last, &mut changes);
    }
    assert_eq!(changes, vec![D, 2 * D], "1-rt pulse: on at D, off at 2D, which is 2D - 1 after the fall");

    let mut g = Lcg(7);
    let mut on = false;
    let (mut worst, mut swallowed) = (0, 0);
    for trial in 0..400 {
        assert_eq!(last, on, "trial {} starts at rest", trial);
        let (mut first_in, mut last_in) = (None, 0);
        changes.clear();
        for _ in 0..1 + g.next(14) {
            if g.next(2) == 0 {
                on = !on;
                first_in.get_or_insert(t);
                last_in = t;
            }
            filter_step(&mut r, lv, out, on, &mut t, &mut last, &mut changes);
        }
        for _ in 0..3 * D {
            filter_step(&mut r, lv, out, on, &mut t, &mut last, &mut changes);
        }
        let Some(first_in) = first_in else { continue };
        assert_eq!(last, on, "trial {}: the output ends at the input's value", trial);
        match (changes.first(), changes.last()) {
            (Some(&a), Some(&b)) => {
                assert!(a - first_in >= D, "trial {}: first answer {} rt after the first input change", trial, a - first_in);
                // the last answer may come before the last input change (later glitches swallowed)
                let late = b.saturating_sub(last_in);
                assert!(late <= 2 * D - 1, "trial {}: last answer {} rt after the last input change", trial, late);
                assert!(changes.windows(2).all(|w| w[1] - w[0] >= D), "trial {}: an output run shorter than D: {:?}", trial, changes);
                worst = worst.max(late);
            }
            _ => swallowed += 1,
        }
    }
    println!("PRIM|filter delay 4|latest answer {} rt after the last input change|{} of 400 trains swallowed whole", worst, swallowed);
}

// ---------------------------------------------------------------- slowed wire
//
// Hold repair slows the repeaters of a data wire (`sim::pad`, docs/hold_pad.md). The timing
// it and the STA rest on, measured in the engine: a wire whose repeaters have delays D1..Dn
// answers no earlier than their sum, and its last answer comes at most (largest D - 1) rt
// later than that. The stretch of the last glitch happens once per wire, not at every repeater.

/// lever, then per delay: dust, repeater (travelling east); dust at the end
fn chain_rig(delays: &[u8]) -> (Rig, BlockPos, BlockPos) {
    let mut r = Rig::new();
    let lever = r.lever(0, 0, 0);
    let mut x = 1;
    for &delay in delays {
        r.wire(x, 0, 0);
        r.support(x + 1, 0, 0);
        r.put(x + 1, 0, 0, Block::Repeater(Repeater { delay, facing: Dir::West, locked: false, powered: false }));
        x += 2;
    }
    r.wire(x, 0, 0);
    r.finish();
    assert!(!r.clash && r.read(p(x, 0, 0)) == 0);
    (r, lever, p(x, 0, 0))
}

#[test]
fn slowed_chain_settles_within_sum_plus_max() {
    let chains: [&[u8]; 9] = [&[2], &[3], &[2, 4, 1, 3], &[4, 4, 4], &[3, 1, 2], &[1, 1, 4], &[2, 2], &[4, 1, 1, 2, 3], &[1, 2, 3, 4]];
    for delays in chains {
        let sum: u64 = delays.iter().map(|&d| d as u64).sum();
        let max: u64 = delays.iter().map(|&d| d as u64).max().unwrap();
        // the worst case itself: a 1-rt pulse comes out `max` rt wide, `sum` rt later
        let (mut r, lv, out) = chain_rig(delays);
        let (mut t, mut last, mut changes) = (0u64, false, Vec::new());
        filter_step(&mut r, lv, out, true, &mut t, &mut last, &mut changes);
        for _ in 0..2 * sum + 8 {
            filter_step(&mut r, lv, out, false, &mut t, &mut last, &mut changes);
        }
        assert_eq!(changes, vec![sum, sum + max], "{:?}: 1-rt pulse", delays);

        let mut g = Lcg(11 + sum);
        let mut on = false;
        let (mut worst, mut earliest) = (0, u64::MAX);
        for trial in 0..300 {
            assert_eq!(last, on, "{:?} trial {} starts at rest", delays, trial);
            let (mut first_in, mut last_in) = (None, 0);
            changes.clear();
            for _ in 0..1 + g.next(14) {
                if g.next(2) == 0 {
                    on = !on;
                    first_in.get_or_insert(t);
                    last_in = t;
                }
                filter_step(&mut r, lv, out, on, &mut t, &mut last, &mut changes);
            }
            for _ in 0..2 * sum + 8 {
                filter_step(&mut r, lv, out, on, &mut t, &mut last, &mut changes);
            }
            let Some(first_in) = first_in else { continue };
            assert_eq!(last, on, "{:?} trial {}: the output ends at the input's value", delays, trial);
            if let (Some(&a), Some(&b)) = (changes.first(), changes.last()) {
                assert!(a - first_in >= sum, "{:?} trial {}: first answer {} rt after the first input change", delays, trial, a - first_in);
                let late = b.saturating_sub(last_in);
                assert!(late <= sum + max - 1, "{:?} trial {}: last answer {} rt after the last input change", delays, trial, late);
                worst = worst.max(late);
                earliest = earliest.min(a - first_in);
            }
        }
        assert_eq!(earliest, sum, "{:?}: the earliest answer is the sum of the delays", delays);
        assert_eq!(worst, sum + max - 1, "{:?}: the bound is reached", delays);
        println!("PRIM|slowed wire {:?}|earliest answer {} rt, latest {} rt = sum {} + max {} - 1", delays, earliest, worst, sum, max);
    }
}

#[test]
fn two_filtered_inputs_cannot_burn_a_torch() {
    // an AND cell's output torch sees the merge of both pins: two repeaters into one dust,
    // the dust into the torch's block. With both at delay 4 the merge rises at most once per
    // 5 rt: 7 turn-offs in 30 rt at most, whatever the inputs do
    let rig = |delay: u8| {
        let mut r = Rig::new();
        let a = r.lever(2, 0, 0);
        r.wire(3, 0, 0);
        r.support(4, 0, 0);
        r.put(4, 0, 0, Block::Repeater(Repeater { delay, facing: Dir::West, locked: false, powered: false }));
        let b = r.lever(5, 0, -3);
        r.wire(5, 0, -2);
        r.support(5, 0, -1);
        r.put(5, 0, -1, Block::Repeater(Repeater { delay, facing: Dir::North, locked: false, powered: false }));
        r.wire(5, 0, 0);
        r.wire(5, 0, 1);
        r.solid(5, 0, 2);
        r.put(5, 1, 2, Block::RedstoneTorch { lit: true });
        r.finish();
        assert!(!r.clash && r.read(p(5, 1, 2)) == 15);
        (r, [a, b], p(5, 1, 2))
    };
    // each lever alone reaches the torch
    for i in 0..2 {
        let (mut r, lv, torch) = rig(1);
        r.lev(lv[i], true);
        r.settle();
        assert_eq!(r.read(torch), 0, "lever {}", i);
    }
    // unfiltered, one pin's glitch train is enough to burn it
    let (mut r, lv, torch) = rig(1);
    let m = glitch_run(&mut r, &lv, torch, 200, |t, i| i == 0 && t % 4 < 2);
    assert!(m.burnouts > 0, "delay 1: {}", m.line("square on one pin"));
    let mut worst = 0;
    for seed in 1..=20u64 {
        let mut g = Lcg(seed);
        let mut on = [false; 2];
        let (mut r, lv, torch) = rig(4);
        let m = glitch_run(&mut r, &lv, torch, 3000, |_, i| {
            if g.next(2) == 0 {
                on[i] = !on[i];
            }
            on[i]
        });
        assert!(m.offs > 50 && m.burnouts == 0 && m.max_in_window <= 7, "seed {}: {}", seed, m.line("two pins"));
        worst = worst.max(m.max_in_window);
    }
    // two trains out of phase, the worst the bound allows for
    for shift in 0..8u64 {
        let (mut r, lv, torch) = rig(4);
        let m = glitch_run(&mut r, &lv, torch, 600, |t, i| (t + shift * i as u64) % 4 < 2);
        assert!(m.burnouts == 0 && m.max_in_window <= 7, "shift {}: {}", shift, m.line("two trains"));
        worst = worst.max(m.max_in_window);
    }
    println!("PRIM|two-pin merge behind delay-4 filters|max {} turn-offs in 30 rt", worst);
}

// ---------------------------------------------------------------- slowed wire, not at rest
//
// The two bounds above are measured from rest. A clocked design drives a wire again while the
// last glitch of the cycle before may still be in it. Here that glitch (1 rt wide, the worst
// case: it is stretched to the largest delay) falls at L and the first edge of the next cycle
// arrives at F = L + gap. By the model the old value is settled from L + sum + max - 1 on and
// the new one shows no earlier than F + sum; a capture pin samples between the two.
//
// When the gap is short the old value never shows: a repeater's pending tick reads the input
// when it fires, so the stretched glitch and the new edge merge. Measured here: the model's
// window is then at most `max` rt wide (`max - 1` on a routed wire, where dust lies between the
// repeaters; `max` when a repeater feeds the slowed one directly, because its tick comes first
// within an rt). A capture pin with S rt of hold slack has a window of at least S + 1 rt
// (setup 2, hold -1), so with S >= max it cannot sit in such a window: `hold::analyze` asks
// that slack of every pin behind a slowed repeater (`HoldPair::rest`, docs/hold_pad.md
// section 2.2). In a window wider than `max` both bounds hold as from rest, and the late bound
// holds whatever the gap. Times are the rt `filter_step` logs, as in the test from rest: an
// answer to a lever change at t shows at t + delay (a window taken one rt later counts the rt in
// which the new edge shows on time).

/// as `chain_rig` with the repeaters back to back: each feeds the next one directly
fn tight_rig(delays: &[u8]) -> (Rig, BlockPos, BlockPos) {
    let mut r = Rig::new();
    let lever = r.lever(0, 0, 0);
    r.wire(1, 0, 0);
    let mut x = 2;
    for &delay in delays {
        r.support(x, 0, 0);
        r.put(x, 0, 0, Block::Repeater(Repeater { delay, facing: Dir::West, locked: false, powered: false }));
        x += 1;
    }
    r.wire(x, 0, 0);
    r.finish();
    assert!(!r.clash && r.read(p(x, 0, 0)) == 0);
    (r, lever, p(x, 0, 0))
}

/// The widest window of the model in which the old value never shows, and the gaps where it does not.
fn not_at_rest(delays: &[u8], tight: bool) -> (u64, Vec<u64>) {
    let rig = |d: &[u8]| if tight { tight_rig(d) } else { chain_rig(d) };
    let sum: u64 = delays.iter().map(|&d| d as u64).sum();
    let max: u64 = delays.iter().map(|&d| d as u64).max().unwrap();
    // the worst case itself, every gap
    let (mut widest, mut bad_gaps) = (0u64, Vec::new());
    for gap in 1..=3 * max + 4 {
        let (mut r, lv, out) = rig(delays);
        let (mut t, mut last, mut changes) = (0u64, false, Vec::new());
        filter_step(&mut r, lv, out, true, &mut t, &mut last, &mut changes);
        let l_in = t; // the lever falls in the step that starts now
        let mut trace: Vec<(u64, bool)> = Vec::new();
        for _ in 0..gap {
            filter_step(&mut r, lv, out, false, &mut t, &mut last, &mut changes);
            trace.push((t, last));
        }
        let f_in = t; // the lever rises (new data) in the step that starts now
        for _ in 0..3 * sum + 12 {
            filter_step(&mut r, lv, out, true, &mut t, &mut last, &mut changes);
            trace.push((t, last));
        }
        assert!(last, "{:?} gap {}: the output ends at the new value", delays, gap);
        // in the rt `filter_step` logs, as the tests above: an answer to a lever change at t shows at t + delay
        let (settled_old, new_earliest) = (l_in + sum + max - 1, f_in + sum);
        let wrong = trace.iter().any(|&(tt, v)| tt >= settled_old && tt < new_earliest && v);
        if wrong {
            bad_gaps.push(gap);
            widest = widest.max(new_earliest - settled_old);
        }
        if new_earliest > settled_old + max {
            assert!(!wrong, "{:?} gap {}: the old value is missing in a window of {} rt: {:?}", delays, gap, new_earliest - settled_old, changes);
            assert_eq!(changes.last(), Some(&new_earliest), "{:?} gap {}: the new edge shows sum rt after it", delays, gap);
        }
    }

    // random trains: an old one, a quiet gap, a new one
    let (mut r, lv, out) = rig(delays);
    let (mut t, mut last, mut changes) = (0u64, false, Vec::new());
    let mut g = Lcg(23 + sum + tight as u64);
    let mut on = false;
    let (mut wide, mut narrow_wrong, mut latest) = (0, 0, 0u64);
    for trial in 0..400 {
        assert_eq!(last, on, "{:?} trial {} starts at rest", delays, trial);
        changes.clear();
        let mut trace: Vec<(u64, bool)> = Vec::new();
        let mut l_in = None;
        for _ in 0..1 + g.next(10) {
            if g.next(2) == 0 {
                on = !on;
                l_in = Some(t);
            }
            filter_step(&mut r, lv, out, on, &mut t, &mut last, &mut changes);
            trace.push((t, last));
        }
        let old = on;
        for _ in 0..g.next(3 * max + 3) {
            filter_step(&mut r, lv, out, on, &mut t, &mut last, &mut changes);
            trace.push((t, last));
        }
        // the new train starts with a change
        let f_in = t;
        let mut last_in = t;
        on = !on;
        filter_step(&mut r, lv, out, on, &mut t, &mut last, &mut changes);
        trace.push((t, last));
        for _ in 0..g.next(10) {
            if g.next(2) == 0 {
                on = !on;
                last_in = t;
            }
            filter_step(&mut r, lv, out, on, &mut t, &mut last, &mut changes);
            trace.push((t, last));
        }
        for _ in 0..3 * sum + 12 {
            filter_step(&mut r, lv, out, on, &mut t, &mut last, &mut changes);
            trace.push((t, last));
        }
        assert_eq!(last, on, "{:?} trial {}: the output ends at the input's value", delays, trial);
        if let Some(&b) = changes.last() {
            assert!(b <= last_in + sum + max - 1, "{:?} trial {}: last answer {} rt after the last input change", delays, trial, b - last_in);
            latest = latest.max(b.saturating_sub(last_in));
        }
        let Some(l_in) = l_in else { continue };
        let (settled_old, new_earliest) = (l_in + sum + max - 1, f_in + sum);
        if new_earliest <= settled_old {
            continue;
        }
        let wrong = trace.iter().any(|&(tt, v)| tt >= settled_old && tt < new_earliest && v != old);
        if new_earliest - settled_old > max {
            assert!(!wrong, "{:?} trial {}: the old value is missing in a window of {} rt", delays, trial, new_earliest - settled_old);
            wide += 1;
        } else if wrong {
            narrow_wrong += 1;
            widest = widest.max(new_earliest - settled_old);
        }
    }
    println!(
        "PRIM|slowed wire {:?}{} not at rest|the old value is missing in windows of up to {} rt (after a 1-rt glitch: gaps {:?}); random trains: {} windows wider than {} rt all hold, {} narrower ones do not; latest answer {} rt after the last input change (bound {})",
        delays,
        if tight { ", repeaters back to back," } else { "" },
        widest,
        bad_gaps,
        wide,
        max,
        narrow_wrong,
        latest,
        sum + max - 1
    );
    (widest, bad_gaps)
}

#[test]
fn slowed_chain_not_at_rest() {
    let chains: [&[u8]; 10] = [&[4], &[4, 4], &[4, 4, 4], &[2, 4, 1, 3], &[3], &[2], &[1, 4], &[4, 1], &[3, 4], &[4, 2]];
    for delays in chains {
        let max: u64 = delays.iter().map(|&d| d as u64).max().unwrap();
        // a routed wire, dust between the repeaters: the old value is missing in windows of up to max - 1 rt
        let (widest, bad) = not_at_rest(delays, false);
        assert_eq!((widest, bad), (max - 1, (max..=2 * max - 2).collect::<Vec<u64>>()), "{:?}", delays);
        // back to back, a repeater that feeds a slowest one ticks before it within an rt: one rt more
        let fed = delays.iter().enumerate().any(|(i, &d)| d as u64 == max && i > 0);
        let want = if fed { max } else { max - 1 };
        let (widest, bad) = not_at_rest(delays, true);
        assert_eq!((widest, bad), (want, (max..=max + want - 1).collect::<Vec<u64>>()), "{:?} back to back", delays);
    }
}
