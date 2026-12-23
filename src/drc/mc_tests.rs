//! Ground truth for the HARD rules of the deck: each test builds a tiny
//! violating layout and its compliant twin, runs the DRC on both (the
//! rule must fire on the violator only) and runs both in real MCHPRS
//! (rev 8734f72, interpreted engine — same tick loop as `McSim`): the
//! violator must misbehave, the compliant one must work. Tests that
//! REFUTE a rule (it does not matter in MCHPRS) assert the observed
//! behaviour and say so; see docs/rule_deck.md "ground truth".
//!
//! `cargo test --release drc::mc_tests -- --nocapture` prints `GT|` lines.

use super::*;
use crate::sim::mc::{parse_block_string, McSim};
use mchprs_blocks::BlockPos;
use mchprs_world::testing::TestWorld;
use mchprs_world::World;

const WIRE: &str = "minecraft:redstone_wire[east=side,north=side,south=side,west=side]";
const STONE: &str = "minecraft:stone";
const LEVER: &str = "minecraft:lever[face=floor,facing=north,powered=false]";
const OFF: (i32, i32, i32) = (8, 16, 8);

fn p(x: i32, y: i32, z: i32) -> Pos3 {
    Pos3::new(x, y, z)
}

#[derive(Default)]
struct Micro {
    blocks: Vec<(Pos3, String, u32, u32)>,
    pins: Vec<(Pos3, Pin)>,
    nets: Vec<NetSpec>,
    paths: Vec<(u32, Vec<Pos3>)>,
    lever: Option<Pos3>,
}

impl Micro {
    fn put(&mut self, q: Pos3, s: &str, origin: u32, key: u32) {
        self.blocks.retain(|b| b.0 != q);
        self.blocks.push((q, s.to_string(), origin, key));
    }
    /// routed wires along `cells` for `net` (also recorded as a path)
    fn route(&mut self, net: u32, cells: &[Pos3]) {
        for &c in cells {
            self.put(c, WIRE, O_ROUTED, net);
        }
        self.paths.push((net, cells.to_vec()));
    }
    fn lever(&mut self, q: Pos3, net: u32) {
        self.put(q, LEVER, O_ROUTED, net);
        self.lever = Some(q);
    }
    fn solid(&mut self, q: Pos3, origin: u32) {
        self.put(q, STONE, origin, KEY_NONE);
    }
    /// celllib cell `ty` at `at` as cell index `ci`; `nets` binds ports
    /// (the classic cells: these ground-truth cases were drawn for them)
    fn cell(&mut self, ty: &str, at: Pos3, ci: usize, nets: &[(&str, u32)]) {
        let lib = CellLibrary::with_alternates(false, false);
        let def = lib.get(ty).unwrap();
        for b in &def.blocks {
            self.put(at + b.pos, &b.block, o_cell(ci), KEY_NONE);
        }
        for (name, net) in nets {
            let port = def.ports.iter().find(|q| q.name == *name).unwrap();
            let input = port.direction == PortDirection::Input;
            self.pins.push((
                at + port.position,
                Pin {
                    net: *net,
                    origin: o_cell(ci),
                    input,
                    strength: if input { port.min_strength } else { port.drive_strength },
                },
            ));
        }
    }
    fn net(&mut self, net: u32, driver: Option<(Pos3, i32)>, sinks: &[(Pos3, i32)]) {
        self.nets.push(NetSpec { net, driver, sinks: sinks.to_vec() });
    }
    /// exporter rule: stone under every wire/repeater whose support is empty
    fn with_supports(&self) -> Vec<(Pos3, String, u32, u32)> {
        let mut v = self.blocks.clone();
        let occ: std::collections::HashSet<Pos3> = v.iter().map(|b| b.0).collect();
        let mut add = Vec::new();
        for b in &v {
            let needs = b.1.contains("redstone_wire") || b.1.contains("repeater") || b.1.contains("lever");
            let below = down(b.0);
            if needs && !occ.contains(&below) && !add.iter().any(|a: &(Pos3, String, u32, u32)| a.0 == below) {
                add.push((below, STONE.to_string(), O_SUPPORT, KEY_NONE));
            }
        }
        v.extend(add);
        v
    }
    fn drc(&self) -> Report {
        let mut lay = Layout::new();
        for (q, s, o, k) in self.with_supports() {
            lay.put(q, &s, o, k);
        }
        for (q, pin) in &self.pins {
            lay.add_pin(*q, *pin);
        }
        lay.nets = self.nets.clone();
        lay.paths = self.paths.clone();
        lay.finalize();
        let opts = Opts { levers: true, stub_depth: 2, max_examples: 20 };
        check(&lay, &opts)
    }
    /// Build in MCHPRS; returns (probe power with lever off, after lever on,
    /// after lever back off).
    fn mc(&self, probe: Pos3) -> (u8, u8, u8) {
        let mut world = TestWorld::new(4, 3, 4);
        let w = |q: Pos3| BlockPos::new(q.x + OFF.0, q.y + OFF.1, q.z + OFF.2);
        let blocks = self.with_supports();
        // solids first so attachments resolve
        for pass in 0..2 {
            for (q, s, _, _) in &blocks {
                let b = parse_block_string(s).unwrap_or_else(|| panic!("bad block {s}"));
                if (pass == 0) == b.is_solid() {
                    world.set_block(w(*q), b);
                }
            }
        }
        for (q, _, _, _) in &blocks {
            let b = world.get_block(w(*q));
            mchprs_redstone::update(b, &mut world, w(*q));
        }
        let mut inputs = HashMap::new();
        if let Some(l) = self.lever {
            inputs.insert("a".to_string(), w(l));
        }
        let mut sim = McSim {
            world,
            inputs,
            outputs: HashMap::from([("y".to_string(), w(probe))]),
            clock_pins: Vec::new(),
            now: 0,
            burn: Default::default(),
            consts: Default::default(), lamps: Default::default(),
        };
        sim.settle(300);
        let off = sim.read_output("y").unwrap();
        if self.lever.is_none() {
            return (off, off, off);
        }
        sim.set_input("a", true).unwrap();
        sim.settle(300);
        let on = sim.read_output("y").unwrap();
        sim.set_input("a", false).unwrap();
        sim.settle(300);
        let back = sim.read_output("y").unwrap();
        (off, on, back)
    }
}

fn gt(rule: &str, case: &str, drc: &Report, mc: (u8, u8, u8)) {
    println!("GT|{rule}|{case}|drc={}|mc off/on/off={:?}", drc.count(rule), mc);
}

fn line(x0: i32, x1: i32, y: i32, z: i32) -> Vec<Pos3> {
    (x0..=x1).map(|x| p(x, y, z)).collect()
}

// ---------------------------------------------------------------- shorts

/// ERC.SHORT.1: net 2 runs flat beside net 1 (z+1) -> lit by net 1's lever.
/// Compliant: one air gap (z+2).
#[test]
fn gt_short_flat() {
    for gap in [1, 2] {
        let mut m = Micro::default();
        m.lever(p(0, 1, 0), 1);
        m.route(1, &line(1, 4, 1, 0));
        m.route(2, &line(1, 4, 1, gap));
        m.net(1, Some((p(0, 1, 0), 15)), &[(p(4, 1, 0), 1)]);
        let r = m.drc();
        let mc = m.mc(p(4, 1, gap));
        gt("ERC.SHORT.1", if gap == 1 { "violating" } else { "compliant" }, &r, mc);
        if gap == 1 {
            assert!(r.count("ERC.SHORT.1") > 0);
            assert!(mc.1 > 0, "adjacent foreign wire must be lit (short)");
        } else {
            assert_eq!(r.count("ERC.SHORT.1"), 0);
            assert_eq!(r.count("DRC.SP.1") + r.count("DRC.SP.2"), 0);
            assert_eq!(mc.1, 0);
        }
    }
}

/// ERC.SHORT.2 vs DRC.SP.2: a foreign wire one level up on the next
/// column shorts only when the cell above the LOWER wire is not solid. With
/// a solid cap the pair is isolated in MCHPRS — DRC.SP.2's dy=±1 band is
/// therefore PRACTICE (over-conservative), not HARD.
#[test]
fn gt_short_diagonal_and_cap() {
    for cap in [false, true] {
        let mut m = Micro::default();
        m.lever(p(0, 1, 0), 1);
        m.route(1, &line(1, 4, 1, 0));
        m.route(2, &line(1, 4, 2, 1));
        for x in 1..=4 {
            m.solid(p(x, 1, 1), O_SUPPORT);
            if cap {
                m.solid(p(x, 2, 0), O_SUPPORT);
            }
        }
        m.net(1, Some((p(0, 1, 0), 15)), &[(p(4, 1, 0), 1)]);
        let r = m.drc();
        let mc = m.mc(p(4, 2, 1));
        gt("ERC.SHORT.2", if cap { "capped(compliant)" } else { "violating" }, &r, mc);
        gt("DRC.SP.2", if cap { "capped" } else { "uncapped" }, &r, mc);
        assert!(r.count("DRC.SP.2") > 0, "router spacing rule flags both");
        if cap {
            assert_eq!(r.count("ERC.SHORT.2"), 0);
            assert_eq!(mc.1, 0, "solid cap isolates the diagonal");
        } else {
            assert!(r.count("ERC.SHORT.2") > 0);
            assert!(mc.1 > 0, "uncapped diagonal shorts");
        }
    }
}

// ---------------------------------------------------------------- staircase

/// DRC.HR.1: a solid on the head of the lower step cuts the
/// staircase (open); air conducts.
#[test]
fn gt_headroom() {
    for blocked in [true, false] {
        let mut m = Micro::default();
        m.lever(p(0, 1, 0), 1);
        let path = vec![p(0, 1, 0), p(1, 1, 0), p(2, 2, 0), p(3, 2, 0), p(4, 2, 0)];
        m.route(1, &path[1..]);
        m.paths[0].1 = path.clone();
        m.solid(p(2, 1, 0), O_SUPPORT);
        if blocked {
            m.solid(p(1, 2, 0), O_SUPPORT);
        }
        m.net(1, Some((p(0, 1, 0), 15)), &[(p(4, 2, 0), 1)]);
        let r = m.drc();
        let mc = m.mc(p(4, 2, 0));
        gt("DRC.HR.1", if blocked { "violating" } else { "compliant" }, &r, mc);
        if blocked {
            assert!(r.count("DRC.HR.1") > 0 && r.count("ERC.OPEN.1") > 0);
            assert_eq!(mc.1, 0);
        } else {
            assert_eq!(r.count("DRC.HR.1") + r.count("ERC.OPEN.1"), 0);
            assert!(mc.1 > 0);
        }
    }
}

/// ERC.DRV.1: a lever does not power a staircase diagonal.
#[test]
fn gt_lever_first_hop() {
    for diag in [true, false] {
        let mut m = Micro::default();
        m.lever(p(0, 1, 0), 1);
        let path = if diag {
            vec![p(0, 1, 0), p(1, 2, 0), p(2, 2, 0)]
        } else {
            vec![p(0, 1, 0), p(1, 1, 0), p(2, 2, 0), p(3, 2, 0)]
        };
        m.route(1, &path[1..]);
        m.paths[0].1 = path.clone();
        if !diag {
            m.solid(p(2, 1, 0), O_SUPPORT);
        }
        let sink = *path.last().unwrap();
        m.net(1, Some((p(0, 1, 0), 15)), &[(sink, 1)]);
        let r = m.drc();
        let mc = m.mc(sink);
        gt("ERC.DRV.1", if diag { "violating" } else { "compliant" }, &r, mc);
        if diag {
            assert!(r.count("ERC.DRV.1") > 0 && r.count("ERC.OPEN.1") > 0);
            assert_eq!(mc.1, 0, "lever must not power a diagonal");
        } else {
            assert_eq!(r.count("ERC.DRV.1") + r.count("ERC.OPEN.1"), 0);
            assert!(mc.1 > 0);
        }
    }
}

/// DRC.SUP.1: REFUTED in MCHPRS — a wire floating on air still
/// conducts (MCHPRS never pops unsupported dust). Vanilla breaks it, so
/// the rule stays HARD for vanilla worlds.
#[test]
fn gt_support_mchprs_insensitive() {
    let mut m = Micro::default();
    m.lever(p(0, 1, 0), 1);
    m.route(1, &line(1, 4, 1, 0));
    // replace the support under x=2 by explicit air: put the wire on a
    // custom layout without the exporter support
    let mut r_lay = Layout::new();
    for (q, s, o, k) in m.with_supports() {
        if q == p(2, 0, 0) {
            continue;
        }
        r_lay.put(q, &s, o, k);
    }
    r_lay.finalize();
    let r = check(&r_lay, &Opts { levers: true, stub_depth: 2, max_examples: 4 });
    // MCHPRS: build the same without support at (2,0,0)
    let mut world = TestWorld::new(2, 3, 2);
    let w = |q: Pos3| BlockPos::new(q.x + OFF.0, q.y + OFF.1, q.z + OFF.2);
    for (q, s, _, _) in m.with_supports() {
        if q != p(2, 0, 0) {
            world.set_block(w(q), parse_block_string(&s).unwrap());
        }
    }
    let mut sim = McSim {
        world,
        inputs: HashMap::from([("a".to_string(), w(p(0, 1, 0)))]),
        outputs: HashMap::from([("y".to_string(), w(p(4, 1, 0)))]),
        clock_pins: Vec::new(),
        now: 0,
        burn: Default::default(),
        consts: Default::default(), lamps: Default::default(),
    };
    sim.set_input("a", true).unwrap();
    sim.settle(100);
    let on = sim.read_output("y").unwrap();
    println!("GT|DRC.SUP.1|floating wire|drc={}|mc on={on}", r.count("DRC.SUP.1"));
    assert!(r.count("DRC.SUP.1") > 0);
    assert!(on > 0, "MCHPRS conducts through an unsupported wire (rule is vanilla-only)");
}

// ---------------------------------------------------------------- power

/// ERC.HOT.1: a wire on the block above a torch reads 15.
#[test]
fn gt_strongpower_torch() {
    for above in [true, false] {
        let mut m = Micro::default();
        m.solid(p(0, 0, 0), o_cell(0));
        m.put(p(0, 1, 0), "minecraft:redstone_torch[lit=true]", o_cell(0), KEY_NONE);
        let wx = if above { 0 } else { 2 };
        m.solid(p(wx, 2, 0), O_SUPPORT);
        m.route(5, &line(wx, wx + 2, 3, 0));
        let r = m.drc();
        let mc = m.mc(p(wx, 3, 0));
        gt("ERC.HOT.1", if above { "violating" } else { "compliant" }, &r, mc);
        if above {
            assert!(r.count("ERC.HOT.1") > 0);
            assert_eq!(mc.0, 15);
        } else {
            assert_eq!(r.count("ERC.HOT.1"), 0);
            assert_eq!(mc.0, 0);
        }
    }
}

/// ERC.DRV.2: a torch powers a foreign wire beside it.
#[test]
fn gt_torch_adjacent() {
    for adj in [true, false] {
        let mut m = Micro::default();
        m.solid(p(0, 0, 0), o_cell(0));
        m.put(p(0, 1, 0), "minecraft:redstone_torch[lit=true]", o_cell(0), KEY_NONE);
        let wx = if adj { 1 } else { 2 };
        m.route(5, &line(wx, wx + 2, 1, 0));
        let r = m.drc();
        let mc = m.mc(p(wx + 2, 1, 0));
        gt("ERC.DRV.2", if adj { "violating" } else { "compliant" }, &r, mc);
        assert_eq!(r.count("ERC.DRV.2") > 0, adj);
        assert_eq!(mc.0 > 0, adj);
    }
}

/// ERC.HOT.2: a foreign wire directly under a lever's support
/// is driven by the lever (mult4 a[3]/b[0]).
#[test]
fn gt_strongpower_lever() {
    for under in [true, false] {
        let mut m = Micro::default();
        m.lever(p(0, 2, 0), 1);
        m.route(1, &line(1, 3, 2, 0));
        let y = if under { 0 } else { -1 };
        m.route(2, &line(0, 2, y, 0));
        m.net(1, Some((p(0, 2, 0), 15)), &[(p(3, 2, 0), 1)]);
        let r = m.drc();
        let mc = m.mc(p(2, y, 0));
        gt("ERC.HOT.2", if under { "violating" } else { "compliant" }, &r, mc);
        assert_eq!(r.count("ERC.HOT.2") > 0, under);
        assert_eq!(mc.1 > 0, under);
    }
}

/// ERC.HOT.4: a routed wire pointing into a cell's torch-attach
/// solid weakly powers it and kills the torch.
#[test]
fn gt_weakpower_cell_hazard() {
    for touch in [true, false] {
        let mut m = Micro::default();
        // "cell": solid S (3,1,0) with a wall torch south of it feeding a wire
        m.solid(p(3, 1, 0), o_cell(0));
        m.solid(p(3, 0, 1), o_cell(0));
        m.put(p(3, 1, 1), "minecraft:redstone_wall_torch[facing=south,lit=true]", o_cell(0), KEY_NONE);
        m.put(p(3, 1, 2), WIRE, o_cell(0), KEY_NONE);
        m.lever(p(0, 1, 0), 1);
        let end = if touch { 2 } else { 1 };
        m.route(1, &line(1, end, 1, 0));
        m.net(1, Some((p(0, 1, 0), 15)), &[(p(end, 1, 0), 1)]);
        let r = m.drc();
        let mc = m.mc(p(3, 1, 2));
        gt("ERC.HOT.4", if touch { "violating" } else { "compliant" }, &r, mc);
        assert_eq!(r.count("ERC.HOT.4") > 0, touch);
        assert!(mc.0 > 0);
        assert_eq!(mc.1 == 0, touch, "foreign wire into the attach solid turns the torch off");
    }
}

// ---------------------------------------------------------------- diodes

/// ERC.LOOP.1: the post-repeater wire returns beside the pre-repeater
/// wire; the net stays on after the lever is released.
#[test]
fn gt_latch_bypass() {
    for bypass in [true, false] {
        let mut m = Micro::default();
        m.lever(p(0, 1, 0), 1);
        // one branch: x=1..5 at z=0 (repeater at x=3), then back west
        let zr = if bypass { 1 } else { 2 };
        let mut path = line(1, 5, 1, 0);
        path.push(p(5, 1, 1));
        if zr == 2 {
            path.push(p(5, 1, 2));
        }
        for x in (2..=4).rev() {
            path.push(p(x, 1, zr));
        }
        m.route(1, &path);
        m.put(p(3, 1, 0), "minecraft:repeater[facing=west,delay=1]", O_ROUTED, 1);
        let probe = p(2, 1, zr);
        m.net(1, Some((p(0, 1, 0), 15)), &[(probe, 1)]);
        let r = m.drc();
        let mc = m.mc(probe);
        gt("ERC.LOOP.1", if bypass { "violating" } else { "compliant" }, &r, mc);
        assert_eq!(r.count("ERC.LOOP.1") > 0, bypass);
        assert_eq!(r.count("ERC.LOOP.2"), 0);
        assert!(mc.1 > 0);
        assert_eq!(mc.2 > 0, bypass, "bypassed diode self-latches");
    }
}

/// ERC.LOOP.2 (audit C1): the loop is closed by a SECOND branch of the
/// same net — invisible to the per-path [repeater-bypass] checker.
#[test]
fn gt_latch_cross_branch() {
    for bypass in [true, false] {
        let mut m = Micro::default();
        m.lever(p(0, 1, 0), 1);
        m.route(1, &line(1, 7, 1, 0));
        m.put(p(4, 1, 0), "minecraft:repeater[facing=west,delay=1]", O_ROUTED, 1);
        let zb = if bypass { 1 } else { 2 };
        let mut b = vec![p(6, 1, 0), p(6, 1, 1)];
        if zb == 2 {
            b.push(p(6, 1, 2));
        }
        for x in (3..=5).rev() {
            b.push(p(x, 1, zb));
        }
        m.route(1, &b);
        m.net(1, Some((p(0, 1, 0), 15)), &[(p(7, 1, 0), 1), (p(3, 1, zb), 1)]);
        let r = m.drc();
        let mc = m.mc(p(7, 1, 0));
        gt("ERC.LOOP.2", if bypass { "violating" } else { "compliant" }, &r, mc);
        assert_eq!(r.count("ERC.LOOP.2") > 0, bypass);
        assert!(mc.1 > 0);
        assert_eq!(mc.2 > 0, bypass, "cross-branch bypass self-latches");
    }
}

/// ERC.LOOP.3 (picorv32 seed 14, clock pin of a flop at (2026,0,988)): the
/// wire BEFORE the last repeater touches, by a staircase diagonal, the cell
/// dust behind the pin that the repeater feeds. Same net, so no rule on
/// foreign contact sees it; the pin latches on.
#[test]
fn gt_latch_through_cell() {
    for touch in [true, false] {
        let mut m = Micro::default();
        // cell: pin and the dust behind it
        let (pin, inner) = (p(0, 2, 2), p(0, 2, 3));
        for q in [pin, inner] {
            m.put(q, WIRE, o_cell(0), KEY_NONE);
        }
        m.pins.push((pin, Pin { net: 1, origin: o_cell(0), input: true, strength: 1 }));
        // repeater at (2,1,2) conducting north, fed at (2,1,3)
        let mut path = if touch {
            vec![p(1, 1, 6), p(1, 1, 5), p(1, 1, 4), p(1, 1, 3), p(2, 1, 3)]
        } else {
            vec![p(2, 1, 6), p(2, 1, 5), p(2, 1, 4), p(2, 1, 3)]
        };
        let lever = Pos3 { z: 7, ..path[0] };
        path.extend([p(2, 1, 2), p(2, 1, 1), p(1, 1, 1), p(0, 2, 1)]);
        m.lever(lever, 1);
        m.route(1, &path);
        m.put(p(2, 1, 2), "minecraft:repeater[facing=south,delay=1]", O_ROUTED, 1);
        m.paths[0].1.push(pin);
        m.net(1, Some((lever, 15)), &[(pin, 1)]);
        let r = m.drc();
        let mc = m.mc(pin);
        gt("ERC.LOOP.3", if touch { "violating" } else { "compliant" }, &r, mc);
        assert_eq!(r.count("ERC.LOOP.3") > 0, touch);
        assert!(mc.1 > 0);
        assert_eq!(mc.2 > 0, touch, "contact behind the pin self-latches");
    }
}

/// Audit R1 down-in: VERIFIED legal — a repeater whose input block is the
/// support of the previous (higher) wire fires (dust on top powers the
/// solid for diodes). DRC.REP.1 flags it: PRACTICE / over-conservative.
#[test]
fn gt_repeater_down_in() {
    let mut m = Micro::default();
    m.lever(p(0, 2, 0), 1);
    m.route(1, &line(1, 2, 2, 0));
    m.put(p(3, 1, 0), "minecraft:repeater[facing=west,delay=1]", O_ROUTED, 1);
    m.solid(p(2, 1, 0), O_SUPPORT);
    m.route(1, &line(4, 5, 1, 0));
    m.net(1, Some((p(0, 2, 0), 15)), &[(p(5, 1, 0), 1)]);
    let r = m.drc();
    let mc = m.mc(p(5, 1, 0));
    gt("DRC.REP.1", "down-in (R1)", &r, mc);
    assert!(r.count("DRC.REP.1") > 0);
    assert_eq!(r.count("ERC.OPEN.1"), 0);
    assert_eq!(mc.1, 14, "repeater fires from the solid under the upper wire");
    assert_eq!(mc.2, 0);
}

/// Audit R8: a down-diagonal first hop off a lever is LIVE (the wire
/// touches the lever's strongly powered support). The router forbids it
/// too (lever_cells): over-conservative. ERC.DRV.1 only flags climbing.
#[test]
fn gt_lever_down_diagonal() {
    let mut m = Micro::default();
    m.lever(p(0, 2, 0), 1);
    let path = vec![p(0, 2, 0), p(1, 1, 0), p(2, 1, 0)];
    m.route(1, &path[1..]);
    m.paths[0].1 = path;
    m.net(1, Some((p(0, 2, 0), 15)), &[(p(2, 1, 0), 1)]);
    let r = m.drc();
    let mc = m.mc(p(2, 1, 0));
    gt("ERC.DRV.1", "down-diagonal off lever (R8)", &r, mc);
    assert_eq!(r.count("ERC.DRV.1") + r.count("ERC.OPEN.1"), 0);
    assert!(mc.1 > 0);
}

/// Audit R8: a foreign wire beside a repeater's SIDE does nothing (dust
/// does not connect to repeater sides). DRC.SP.1 flags it: over-conservative.
#[test]
fn gt_repeater_side_pitch1() {
    let mut m = Micro::default();
    m.lever(p(0, 1, 0), 1);
    m.route(1, &line(1, 5, 1, 0));
    m.put(p(3, 1, 0), "minecraft:repeater[facing=west,delay=1]", O_ROUTED, 1);
    m.route(2, &[p(3, 1, 1), p(3, 1, 2), p(3, 1, 3)]);
    m.net(1, Some((p(0, 1, 0), 15)), &[(p(5, 1, 0), 1)]);
    let r = m.drc();
    let mc = m.mc(p(3, 1, 3));
    let mc1 = m.mc(p(5, 1, 0));
    gt("DRC.SP.1", "foreign wire beside repeater side (R8)", &r, mc);
    assert!(r.count("DRC.SP.1") > 0);
    assert_eq!(r.hard(), 0, "no electrical violation");
    assert_eq!(mc.1, 0, "repeater side does not power the foreign wire");
    assert!(mc1.1 > 0);
}

/// Audit R6: a staircase may start on an output pin (block above the pin
/// is bbox air). Router forbids it (bbox counts as solid): over-conservative.
#[test]
fn gt_output_pin_up_exit() {
    let mut m = Micro::default();
    let at = p(0, 1, 6);
    m.cell("$_NOT_", at, 0, &[("A", 1), ("Y", 2)]);
    m.lever(p(0, 1, 0), 1);
    let mut feed: Vec<Pos3> = (0..6).map(|z| p(0, 1, z)).collect();
    feed.push(at);
    m.route(1, &feed[1..6]);
    m.paths[0].1 = feed;
    let y = at + Pos3::new(0, 0, 3);
    let out = vec![y, p(0, 2, 10), p(0, 2, 11)];
    m.route(2, &out[1..]);
    m.paths[1].1 = out;
    m.net(1, Some((p(0, 1, 0), 15)), &[(at, 1)]);
    m.net(2, Some((y, 15)), &[(p(0, 2, 11), 1)]);
    let r = m.drc();
    let mc = m.mc(p(0, 2, 11));
    gt("DRC.HR.1", "staircase up off an output pin (R6)", &r, mc);
    assert_eq!(r.count("DRC.HR.1") + r.count("ERC.OPEN.1"), 0);
    assert!(mc.0 > 0 && mc.1 == 0, "follows NOT(A) through the up-diagonal");
}

/// DRC.REP.1: REFUTED as a physical rule — a repeater firing into a
/// solid strong-powers the wire on top of it, so a repeater may feed a
/// step UP. The rule stays PRACTICE: the strongly powered solid also
/// drives every other wire on its faces (ERC.HOT.3).
#[test]
fn gt_repeater_into_step() {
    let mut m = Micro::default();
    m.lever(p(0, 1, 0), 1);
    m.route(1, &line(1, 2, 1, 0));
    m.put(p(3, 1, 0), "minecraft:repeater[facing=west,delay=1]", O_ROUTED, 1);
    m.solid(p(4, 1, 0), O_SUPPORT);
    m.route(1, &line(4, 6, 2, 0));
    m.net(1, Some((p(0, 1, 0), 15)), &[(p(6, 2, 0), 1)]);
    let r = m.drc();
    let mc = m.mc(p(6, 2, 0));
    gt("DRC.REP.1", "repeater->solid->wire on top", &r, mc);
    assert!(r.count("DRC.REP.1") > 0);
    assert_eq!(r.count("ERC.OPEN.1"), 0, "DRC models the strong relay");
    assert!(mc.1 > 0, "repeater into a solid powers the wire on top");
    // ... and the same solid shorts a foreign wire on its side
    let mut m2 = Micro::default();
    m2.lever(p(0, 1, 0), 1);
    m2.route(1, &line(1, 2, 1, 0));
    m2.put(p(3, 1, 0), "minecraft:repeater[facing=west,delay=1]", O_ROUTED, 1);
    m2.solid(p(4, 1, 0), O_SUPPORT);
    m2.route(1, &line(4, 6, 2, 0));
    m2.solid(p(4, 2, 1), O_SUPPORT); // cap: isolate the staircase diagonal
    m2.route(2, &[p(4, 1, 1), p(4, 1, 2)]);
    let r2 = m2.drc();
    let mc2 = m2.mc(p(4, 1, 2));
    gt("ERC.HOT.3", "violating (side face)", &r2, mc2);
    assert!(r2.count("ERC.HOT.3") > 0);
    assert!(mc2.1 > 0);
    // audit R1 up-out: the BOTTOM face of the driven solid is hot too
    let mut m3 = Micro::default();
    m3.lever(p(0, 1, 0), 1);
    m3.route(1, &line(1, 2, 1, 0));
    m3.put(p(3, 1, 0), "minecraft:repeater[facing=west,delay=1]", O_ROUTED, 1);
    m3.solid(p(4, 1, 0), O_SUPPORT);
    m3.route(1, &line(4, 6, 2, 0));
    m3.route(2, &[p(4, 0, 0), p(4, 0, 1), p(4, 0, 2)]);
    let r3 = m3.drc();
    let mc3 = m3.mc(p(4, 0, 2));
    gt("ERC.HOT.3", "violating (bottom face, R1 up-out guard)", &r3, mc3);
    assert!(r3.count("ERC.HOT.3") > 0);
    assert!(mc3.1 > 0);
}

// ---------------------------------------------------------------- pins

/// ERC.SHAPE.1 (+ DRC.PIN.2/ENTRY): a same-net wire on the E flank of
/// a NOT gate's input pin bends the pin; the gate stops seeing its input.
#[test]
fn gt_pin_bend() {
    for bend in [true, false] {
        let mut m = Micro::default();
        let at = p(0, 1, 6);
        m.cell("$_NOT_", at, 0, &[("A", 1), ("Y", 2)]);
        m.lever(p(0, 1, 0), 1);
        let mut feed: Vec<Pos3> = (0..6).map(|z| p(0, 1, z)).collect();
        feed.push(at);
        m.route(1, &feed[1..6]);
        m.paths[0].1 = feed.clone();
        if bend {
            m.route(1, &[p(1, 1, 5), p(1, 1, 6)]);
        }
        let y = at + Pos3::new(0, 0, 3);
        m.net(1, Some((p(0, 1, 0), 15)), &[(at, 1)]);
        let r = m.drc();
        let mc = m.mc(y);
        gt("ERC.SHAPE.1", if bend { "violating" } else { "compliant" }, &r, mc);
        assert!(mc.0 > 0, "NOT output high with input off");
        assert_eq!(r.count("ERC.SHAPE.1") > 0, bend);
        assert_eq!(r.count("DRC.PIN.2") > 0, bend);
        assert_eq!(mc.1 > 0, bend, "bent pin: NOT never sees its input");
    }
}

/// ERC.STR.2: XOR input A needs arrival >= 3 (CellPort::min_strength).
/// At 2 the pin wire is "on" but the gate internals starve.
#[test]
fn gt_strength_xor() {
    // the classic XOR (synthesis.cells.xor: std); the comparator XOR's
    // pin minimums are swept in sim/mc_cmp_tests.rs
    let lib = CellLibrary::with_alternates(false, false);
    let def = lib.get("$_XOR_").unwrap();
    let a = def.ports.iter().find(|q| q.name == "A").unwrap();
    let yp = def.ports.iter().find(|q| q.name == "Y").unwrap();
    let min = a.min_strength;
    assert_eq!(min, 3);
    for arrive in [min - 1, min] {
        let mut m = Micro::default();
        let at = p(0, 1, 20);
        let pin = at + a.position;
        m.cell("$_XOR_", at, 0, &[("A", 1), ("Y", 2)]);
        // lever then n wires due north of the pin: first wire reads 15,
        // the pin reads 15 - n
        let n = 15 - arrive;
        let lz = pin.z - n - 1;
        m.lever(p(pin.x, pin.y, lz), 1);
        let mut path: Vec<Pos3> = (lz..pin.z).map(|z| p(pin.x, pin.y, z)).collect();
        m.route(1, &path[1..]);
        path.push(pin);
        m.paths[0].1 = path;
        m.net(1, Some((p(pin.x, pin.y, lz), 15)), &[(pin, min)]);
        let r = m.drc();
        let mc = m.mc(at + yp.position);
        gt("ERC.STR.2", &format!("arrival {arrive} (min {min})"), &r, mc);
        assert_eq!(r.count("ERC.STR.2") > 0, arrive < min);
        assert_eq!(mc.1 > 0, arrive >= min, "XOR(A=1,B=0) must be 1 only when A arrives strong enough");
    }
}
