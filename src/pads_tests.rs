//! Pinned pads (`place.pads`) and pad lamps (`export.output_lamps`,
//! `export.input_lamps`), docs/pads.md: the placement rules, one digit end to
//! end (route, DRC, export, LVS, MCHPRS), fault injection into the lamp checks,
//! and what MCHPRS does with a lamp.

use crate::celllib::{BlockPlacement, CellLibrary, Pos3};
use crate::drc::{Blk, DCell, Layout, KEY_NONE, O_ROUTED, O_SUPPORT};
use crate::export::{ExportOpts, Placed, PortsSidecar};
use crate::netlist::Netlist;
use crate::placer::{place, place_with_pads, PinnedPad, Placement, PORT_ROW_Z};
use crate::router::RoutingResult;
use std::collections::BTreeMap;
use std::sync::OnceLock;

const LAMPS: ExportOpts = ExportOpts { output_lamps: true, input_lamps: true };
/// The four sides of a block: (dx, dz, the DRC direction index, the facing of a
/// repeater there whose output points back at the block).
const SIDES: [(i32, i32, u8, &str); 4] = [(1, 0, 2, "east"), (-1, 0, 3, "west"), (0, 1, 1, "south"), (0, -1, 0, "north")];

fn netlist(path: &str) -> Netlist {
    crate::netlist::parse_yosys_json(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn pads(list: &[(&str, i32, i32)]) -> BTreeMap<String, (i32, i32)> {
    list.iter().map(|&(n, x, z)| (n.to_string(), (x, z))).collect()
}

/// sevenseg as one digit: one lamp per segment (the middle block of each
/// three-block segment of the calc demo's digit), the four levers in a row
/// south of it, most significant bit on the west.
fn digit() -> BTreeMap<String, (i32, i32)> {
    let (x0, z0) = (20, -26);
    // a b c d e f g
    let seg = [(2, 0), (4, 2), (4, 8), (2, 10), (0, 8), (0, 2), (2, 5)];
    let mut p = BTreeMap::new();
    for (i, (dx, dz)) in seg.iter().enumerate() {
        p.insert(format!("seg[{i}]"), (x0 + dx, z0 + dz));
    }
    for i in 0..4 {
        p.insert(format!("d[{i}]"), (16 + 4 * (3 - i), PORT_ROW_Z));
    }
    p
}

#[test]
fn row_closes_up_and_no_pads_is_the_old_placement() {
    let nl = netlist("examples/sevenseg_synth.json");
    let lib = CellLibrary::for_netlist(&nl);
    let base = place(&nl, &lib, &Default::default()).unwrap();
    let none = place_with_pads(&nl, &lib, &Default::default(), &BTreeMap::new()).unwrap();
    assert_eq!(base.port_positions, none.port_positions);
    assert_eq!(base.cell_positions, none.cell_positions);
    assert!(base.pinned.is_empty() && none.pinned.is_empty());

    let pl = place_with_pads(&nl, &lib, &Default::default(), &pads(&[("seg[3]", 30, -12), ("d[1]", 60, -5)])).unwrap();
    assert_eq!(pl.port_positions["seg[3]"], Pos3::new(30, 0, -12));
    assert_eq!(pl.port_positions["d[1]"], Pos3::new(60, 0, -5));
    assert_eq!(pl.pinned["seg[3]"], PinnedPad::Output);
    assert_eq!(pl.pinned["d[1]"], PinnedPad::Input);
    assert_eq!(pl.pinned.len(), 2);
    // the other nine pads: on the row, in the old order, with no gap where the pinned ones were
    let mut row: Vec<(i32, &str)> = Vec::new();
    for (n, p) in &pl.port_positions {
        if !pl.pinned.contains_key(n) {
            assert_eq!((p.y, p.z), (0, PORT_ROW_Z), "{n}");
            row.push((p.x, n.as_str()));
        }
    }
    row.sort();
    let pitch = crate::config::get().place.port_pitch;
    assert_eq!(row.iter().map(|r| r.0).collect::<Vec<_>>(), (0..9).map(|i| i * pitch).collect::<Vec<_>>());
    let mut old: Vec<(i32, &str)> = base
        .port_positions
        .iter()
        .filter(|(n, _)| !pl.pinned.contains_key(*n))
        .map(|(n, p)| (p.x, n.as_str()))
        .collect();
    old.sort();
    assert_eq!(row.iter().map(|r| r.1).collect::<Vec<_>>(), old.iter().map(|r| r.1).collect::<Vec<_>>());
    // open sky: the columns within the clearance of the output pad, the lever's own column
    let sky = pl.open_sky(2);
    assert_eq!(sky.len(), 25 + 1);
    assert_eq!(sky[&(32, -14)], 0);
    assert_eq!(sky[&(60, -5)], 0);
    assert!(!sky.contains_key(&(61, -5)) && !sky.contains_key(&(33, -12)));
    assert_eq!(pl.open_sky(0).len(), 2);
}

#[test]
fn pad_rules() {
    let nl = netlist("examples/demo/calc_synth.json");
    let lib = CellLibrary::for_netlist(&nl);
    let try_pads = |list: &[(&str, i32, i32)]| place_with_pads(&nl, &lib, &Default::default(), &pads(list));
    let err = |list: &[(&str, i32, i32)]| format!("{:#}", try_pads(list).err().expect("must be refused"));
    // far north of the row and of each other: fine
    let far = -40;
    assert!(try_pads(&[("ones_a[0]", 40, far), ("ones_b[0]", 44, far)]).is_ok());
    assert!(err(&[("ones_q[0]", 40, far)]).contains("not a port bit"));
    assert!(err(&[("ones_a", 40, far)]).contains("not a port bit"), "a bus needs its bit index");
    assert!(err(&[("ones_a[0]", 40, PORT_ROW_Z + 1)]).contains("z must be"));
    assert!(err(&[("ones_a[0]", 40, far), ("ones_b[0]", 40, far)]).contains("both at"));
    // output pads of different nets: not neighbours, a diagonal is fine
    assert!(err(&[("ones_a[0]", 40, far), ("ones_b[0]", 41, far)]).contains("too close"));
    assert!(err(&[("ones_a[0]", 40, far), ("ones_b[0]", 40, far - 1)]).contains("too close"));
    assert!(try_pads(&[("ones_a[0]", 40, far), ("ones_b[0]", 41, far - 1)]).is_ok());
    // one net (three ports of one segment; tens a, d and g are one signal): may touch
    let pl = try_pads(&[("tens_a[0]", 40, far), ("tens_a[1]", 41, far), ("tens_a[2]", 42, far), ("tens_d[0]", 40, far - 1)])
        .unwrap();
    assert_eq!(pl.pinned.len(), 4);
    // an input pad keeps the lane z-2..z+1 of its column
    assert!(err(&[("a[0]", 40, far), ("a[1]", 41, far)]).contains("too close"));
    assert!(err(&[("a[0]", 40, far), ("a[1]", 40, far - 4)]).contains("too close"));
    assert!(err(&[("a[0]", 40, far), ("ones_a[0]", 41, far - 2)]).contains("too close"));
    assert!(try_pads(&[("a[0]", 40, far), ("a[1]", 42, far), ("a[2]", 40, far - 5), ("ones_a[0]", 41, far - 3)]).is_ok());
    // a pad left on the port row keeps its lane as well (the first row pad is at x 0)
    assert!(err(&[("ones_a[0]", 1, PORT_ROW_Z - 2)]).contains("port-row pad"));
    assert!(try_pads(&[("ones_a[0]", 2, PORT_ROW_Z - 2)]).is_ok());
}

/// One digit, placed, routed and exported with lamps.
struct Digit {
    nl: Netlist,
    lib: CellLibrary,
    pl: Placement,
    rt: RoutingResult,
    /// settled vanilla schematic (its `.ports.json` next to it)
    schem: std::path::PathBuf,
    sidecar: PortsSidecar,
}

fn built() -> &'static Digit {
    static B: OnceLock<Digit> = OnceLock::new();
    B.get_or_init(|| {
        let nl = netlist("examples/sevenseg_synth.json");
        let lib = CellLibrary::for_netlist(&nl);
        let pl = place_with_pads(&nl, &lib, &Default::default(), &digit()).unwrap();
        assert_eq!(pl.pinned.len(), 11);
        let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
        assert_eq!(rt.stats.failed_nets, 0);
        let schem = std::env::temp_dir().join(format!("agni_pads_digit_{}.schem", std::process::id()));
        let raw = schem.with_extension("raw.schem");
        crate::export::export_schem_with(&raw, &nl, &lib, &pl, &rt, LAMPS).unwrap();
        crate::sim::mc::settle_to_vanilla(&raw, &schem, 20_000).unwrap();
        let sidecar: PortsSidecar =
            serde_json::from_str(&std::fs::read_to_string(schem.with_extension("ports.json")).unwrap()).unwrap();
        Digit { nl, lib, pl, rt, schem, sidecar }
    })
}

#[test]
fn default_export_has_no_lamps() {
    let b = built();
    let placed = crate::export::assemble_layout_with(&b.nl, &b.lib, &b.pl, &b.rt, ExportOpts::default());
    assert!(!placed.values().any(|p| matches!(p, Placed::Lamp)));
    assert!(crate::export::lamp_blocks(&b.nl, &b.pl, &placed, ExportOpts::default()).is_empty());
    // and the sidecar of a design without lamps has no `lamps` key (old files read the same)
    let mut s: PortsSidecar = serde_json::from_str(&serde_json::to_string(&b.sidecar).unwrap()).unwrap();
    assert_eq!(s.lamps.len(), 11);
    s.lamps.clear();
    let json = serde_json::to_string(&s).unwrap();
    assert!(!json.contains("lamps"), "{json}");
    assert!(serde_json::from_str::<PortsSidecar>(&json).unwrap().lamps.is_empty());
    // output lamps only: the seven segments
    let out_only = ExportOpts { output_lamps: true, input_lamps: false };
    let placed = crate::export::assemble_layout_with(&b.nl, &b.lib, &b.pl, &b.rt, out_only);
    assert_eq!(placed.values().filter(|p| matches!(p, Placed::Lamp)).count(), 7);
}

#[test]
fn digit_export_and_sidecar() {
    let b = built();
    assert_eq!(b.sidecar.lamps.len(), 11);
    let world = crate::lvs::World::read(&b.schem).unwrap();
    for (name, lamp) in &b.sidecar.lamps {
        let pad = b.sidecar.inputs.get(name).or_else(|| b.sidecar.outputs.get(name)).unwrap();
        assert_eq!([pad[0], pad[1] - 1, pad[2]], *lamp, "{name}");
        let l = Pos3::new(lamp[0], lamp[1], lamp[2]);
        assert!(world.get(l).unwrap().starts_with("minecraft:redstone_lamp"), "{name}: {:?}", world.get(l));
        let above = world.get(Pos3::new(pad[0], pad[1], pad[2])).unwrap();
        let want = if b.sidecar.inputs.contains_key(name) { "minecraft:lever" } else { "minecraft:redstone_wire" };
        assert!(above.starts_with(want), "{name}: {above}");
    }
    // nothing but lamps where the palette says lamp
    let n = world.blocks.values().filter(|&&i| world.palette[i as usize].starts_with("minecraft:redstone_lamp")).count();
    assert_eq!(n, 11);
}

#[test]
fn digit_drc_and_faults() {
    let b = built();
    let opts = crate::drc::Opts::default();
    let lay = || Layout::from_flow_with(&b.nl, &b.lib, &b.pl, &b.rt, &opts, LAMPS);
    let l0 = lay();
    assert_eq!(l0.lamps.len(), 11);
    let rep = crate::drc::check(&l0, &opts);
    assert_eq!(rep.hard(), 0, "{}", rep.summary());
    assert_eq!(rep.count("ERC.LAMP.1"), 0);
    assert_eq!(rep.count("DRC.PAD.1"), 0);

    // a repeater of another net facing a lamp (dust beside the lamp would join the pad's own
    // dust up the staircase and be a short): ERC.LAMP.1
    let mut done = false;
    'site: for &(l, net) in &l0.lamps {
        for (dx, dz, d, _) in SIDES {
            let q1 = Pos3::new(l.x + dx, l.y, l.z + dz);
            let q2 = Pos3::new(l.x + 2 * dx, l.y, l.z + 2 * dz);
            let free = |p: Pos3| (-1..=1).all(|dy| !l0.cells.contains_key(&Pos3::new(p.x, p.y + dy, p.z)));
            if !free(q1) || !free(q2) {
                continue;
            }
            let other = l0.lamps.iter().map(|x| x.1).find(|n| *n != net).unwrap();
            let mut f = lay();
            f.cells.insert(q1, DCell { blk: Blk::Repeater(d), origin: O_ROUTED, key: other });
            f.cells.insert(q2, DCell { blk: Blk::Wire, origin: O_ROUTED, key: other });
            for q in [q1, q2] {
                f.cells.insert(Pos3::new(q.x, q.y - 1, q.z), DCell { blk: Blk::Solid, origin: O_SUPPORT, key: KEY_NONE });
            }
            let rep = crate::drc::check(&f, &opts);
            assert_eq!(rep.count("ERC.LAMP.1"), 1, "{}", rep.summary());
            assert!(rep.hard() > 0);
            done = true;
            break 'site;
        }
    }
    assert!(done, "no free site next to a lamp");

    // a block over a pinned pad, and one over the clearance of an output pad: DRC.PAD.1
    let lever = b.pl.port_positions["d[0]"];
    let seg = b.pl.port_positions["seg[6]"];
    let r = crate::config::get().place.pad_clearance;
    for p in [Pos3::new(lever.x, lever.y + 2, lever.z), Pos3::new(seg.x + r, seg.y + 1, seg.z - r)] {
        let mut f = lay();
        assert!(!f.cells.contains_key(&p));
        f.cells.insert(p, DCell { blk: Blk::Solid, origin: O_SUPPORT, key: KEY_NONE });
        assert_eq!(crate::drc::check(&f, &opts).count("DRC.PAD.1"), 1, "{p:?}");
    }
    // one block outside the lever's column is not its sky
    let mut f = lay();
    f.cells.insert(Pos3::new(lever.x + 1, lever.y + 3, lever.z), DCell { blk: Blk::Solid, origin: O_SUPPORT, key: KEY_NONE });
    assert_eq!(crate::drc::check(&f, &opts).count("DRC.PAD.1"), 0);
}

#[test]
fn digit_lvs_and_faults() {
    let b = built();
    let opts = crate::lvs::Opts { max_examples: 4, ..Default::default() };
    let world = crate::lvs::World::read(&b.schem).unwrap();
    let run = |w: &crate::lvs::World, s: &PortsSidecar| crate::lvs::check(&b.nl, &b.lib, w, s, &opts);
    let edit = || crate::lvs::World { blocks: world.blocks.clone(), palette: world.palette.clone() };
    let rep = run(&world, &b.sidecar);
    assert!(rep.pass(), "{}", rep.summary());
    assert!(rep.matched > 0 && rep.matched == rep.expected);

    let lamp = |name: &str| {
        let l = b.sidecar.lamps[name];
        Pos3::new(l[0], l[1], l[2])
    };
    // the lamp is not there
    let mut w = edit();
    w.set(lamp("seg[0]"), "minecraft:stone");
    let rep = run(&w, &b.sidecar);
    assert!(rep.count("LVS.PORT") > 0 && !rep.pass(), "{}", rep.summary());

    // lamps the sidecar does not list
    let mut s: PortsSidecar = serde_json::from_str(&serde_json::to_string(&b.sidecar).unwrap()).unwrap();
    s.lamps.clear();
    let rep = run(&world, &s);
    assert_eq!(rep.count("LVS.BLOCK.UNEXPLAINED"), 11, "{}", rep.summary());

    // a lamp listed under the wrong pad
    let mut s: PortsSidecar = serde_json::from_str(&serde_json::to_string(&b.sidecar).unwrap()).unwrap();
    let (l0, l1) = (s.lamps["seg[0]"], s.lamps["seg[1]"]);
    s.lamps.insert("seg[0]".into(), l1);
    s.lamps.insert("seg[1]".into(), l0);
    let rep = run(&world, &s);
    assert!(rep.count("LVS.PORT") >= 2 && !rep.pass(), "{}", rep.summary());

    // a lamp somewhere else: under a routing wire, in place of its support stone
    let mut w = edit();
    let stray = world
        .blocks
        .keys()
        .copied()
        .filter(|p| {
            world.get(*p) == Some("minecraft:stone")
                && world.get(Pos3::new(p.x, p.y + 1, p.z)).is_some_and(|s| s.starts_with("minecraft:redstone_wire"))
        })
        .min_by_key(|p| (p.y, p.z, p.x))
        .unwrap();
    w.set(stray, "minecraft:redstone_lamp[lit=false]");
    let rep = run(&w, &b.sidecar);
    assert_eq!(rep.count("LVS.BLOCK.UNEXPLAINED"), 1, "{}", rep.summary());

    // a repeater nobody drives, facing a lamp: it can light the lamp, and the pad's net does
    // not drive it. (Dust beside the lamp of an output joins the pad's own dust up the
    // staircase; beside a lever's lamp it is on the lever's net, the lever powers its block
    // strongly. Both are the pad's net, and LVS passes them.)
    let mut done = false;
    'site: for name in b.sidecar.lamps.keys() {
        let l = lamp(name);
        for (dx, dz, _, facing) in SIDES {
            let q1 = Pos3::new(l.x + dx, l.y, l.z + dz);
            let q2 = Pos3::new(l.x + 2 * dx, l.y, l.z + 2 * dz);
            let free = |p: Pos3| p.y >= 1 && (-1..=1).all(|dy| world.get(Pos3::new(p.x, p.y + dy, p.z)).is_none());
            if !free(q1) || !free(q2) || q2.x < 0 || q2.z < 0 {
                continue;
            }
            // the harmless one first: dust in the same two places
            let mut w = edit();
            for q in [q1, q2] {
                w.set(Pos3::new(q.x, q.y - 1, q.z), "minecraft:stone");
                w.set(q, "minecraft:redstone_wire");
            }
            let rep = run(&w, &b.sidecar);
            assert_eq!(rep.count("LVS.LAMP"), 0, "{name}: {}", rep.summary());
            w.set(q1, &format!("minecraft:repeater[delay=1,facing={facing},locked=false,powered=false]"));
            let rep = run(&w, &b.sidecar);
            assert_eq!(rep.count("LVS.LAMP"), 1, "{name}: {}", rep.summary());
            assert!(!rep.pass());
            done = true;
            break 'site;
        }
    }
    assert!(done, "no free site next to a lamp");
}

#[test]
fn digit_in_mchprs() {
    let b = built();
    let mut sim = crate::sim::mc::McSim::load_unprimed(&b.schem).unwrap();
    assert_eq!(sim.lamps.len(), 11);
    // examples/sevenseg.v: digit -> gfedcba
    let table: [u8; 16] = [
        0b0111111, 0b0000110, 0b1011011, 0b1001111, 0b1100110, 0b1101101, 0b1111101, 0b0000111, 0b1111111, 0b1101111,
        0b1110111, 0b1111100, 0b0111001, 0b1011110, 0b1111001, 0b1110001,
    ];
    let mut lit: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    // every digit, then back down, so that every lamp is also seen going dark
    for d in (0..16usize).chain((0..16).rev()) {
        let ins: Vec<(String, bool)> = (0..4).map(|i| (format!("d[{i}]"), d >> i & 1 == 1)).collect();
        let outs: Vec<(String, bool)> = (0..7).map(|i| (format!("seg[{i}]"), table[d] >> i & 1 == 1)).collect();
        let ins: Vec<(&str, bool)> = ins.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        let outs: Vec<(&str, bool)> = outs.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        let (pass, res) = sim.run_test_vector(&ins, &outs, None, 128).unwrap();
        assert!(pass, "digit {d}: {res:?}");
        assert!(sim.lamp_mismatches().is_empty());
        for (name, on, is_lit) in sim.lamp_states() {
            assert_eq!(on, is_lit, "{name} at digit {d}");
            // a lamp shows its port: the segment, or the lever
            let want = match name.strip_prefix("seg[") {
                Some(i) => table[d] >> i.trim_end_matches(']').parse::<usize>().unwrap() & 1 == 1,
                None => d >> name[2..3].parse::<usize>().unwrap() & 1 == 1,
            };
            assert_eq!(is_lit, want, "{name} at digit {d}");
            let e = lit.entry(name).or_insert((false, false));
            e.0 |= is_lit;
            e.1 |= !is_lit;
        }
    }
    assert!(lit.len() == 11 && lit.values().all(|v| v.0 && v.1), "{lit:?}");
    assert_eq!(sim.burn.burnouts, 0);

    // a lamp that disagrees with its pad fails the vector
    let (name, &pos) = sim.lamps.iter().find(|(n, _)| n.starts_with("seg")).unwrap();
    let name = name.clone();
    let was = matches!(sim.world.get_block(pos), mchprs_blocks::blocks::Block::RedstoneLamp { lit: true });
    use mchprs_world::World as _;
    sim.world.set_block(pos, mchprs_blocks::blocks::Block::RedstoneLamp { lit: !was });
    let wrong = sim.lamp_mismatches();
    assert_eq!(wrong.len(), 1);
    assert_eq!(wrong[0].0, name);
}

/// What a redstone lamp does in MCHPRS (the fork the sign-off runs): docs/pads.md
/// section "The lamp". Vanilla, from the Minecraft Wiki ("Redstone Lamp"): a lamp
/// is an opaque block, lights at once when it is powered or next to a powered
/// block, and goes dark 2 redstone ticks after the power is gone.
#[test]
fn lamp_in_mchprs() {
    use mchprs_blocks::BlockPos;
    let bp = |x: i32, y: i32, z: i32, b: &str| BlockPlacement { pos: Pos3::new(x, y, z), block: b.to_string() };
    let lamp = "minecraft:redstone_lamp[lit=false]";
    let blocks = vec![
        // lever "in" -> dust -> dust on the lamp L (a pad on its lamp)
        bp(0, 0, 0, "minecraft:stone"),
        bp(1, 1, 0, "minecraft:redstone_wire"),
        bp(2, 1, 0, "minecraft:redstone_wire"),
        bp(2, 0, 0, lamp), // L: under the dust
        bp(3, 0, 0, lamp), // N: face to face with L
        bp(3, 0, 1, lamp), // D: diagonal to L, next to N
        bp(1, 0, -1, lamp), // S: next to the stone under the first dust
        bp(2, 0, -2, lamp), // F: two blocks from L, touching nothing powered
        // lever "sw" on a lamp K, dust next to K
        bp(0, 0, 4, lamp),
        bp(1, 0, 4, "minecraft:redstone_wire"),
    ];
    let p = |x: i32, y: i32, z: i32| Pos3::new(x, y, z);
    let ins = vec![("in".to_string(), p(0, 1, 0)), ("sw".to_string(), p(0, 1, 4))];
    let outs: Vec<(String, Pos3)> = [("L", p(2, 0, 0)), ("N", p(3, 0, 0)), ("D", p(3, 0, 1)), ("S", p(1, 0, -1)), ("F", p(2, 0, -2)), ("K", p(0, 0, 4)), ("o", p(1, 0, 4))]
        .iter()
        .map(|(n, q)| (n.to_string(), *q))
        .collect();
    let mut sim = crate::sim::mc::McSim::from_blocks(&blocks, BlockPos::new(4, 4, 4), &ins, &outs).unwrap();
    let lit = |sim: &crate::sim::mc::McSim, n: &str| sim.read_output(n).unwrap() > 0;
    for n in ["L", "N", "D", "S", "F", "K", "o"] {
        assert!(!lit(&sim, n), "{n} at rest");
    }
    sim.set_input("in", true).unwrap();
    sim.settle(100);
    assert!(lit(&sim, "L"), "dust on top lights the lamp");
    assert!(lit(&sim, "N"), "a lamp face to face with a dust-powered lamp lights too: lamps of two nets must not touch");
    assert!(lit(&sim, "S"), "so does a lamp next to any block with powered dust on it");
    assert!(!lit(&sim, "D"), "a lit lamp is not a power source: its neighbour stays dark");
    assert!(!lit(&sim, "F"));
    assert!(!lit(&sim, "K") && !lit(&sim, "o"));
    // off: the lamp stays lit for 2 redstone ticks
    sim.set_input("in", false).unwrap();
    assert!(lit(&sim, "L"), "turn-off is delayed");
    sim.tick();
    assert!(lit(&sim, "L"));
    sim.settle(100);
    for n in ["L", "N", "S"] {
        assert!(!lit(&sim, n), "{n} after the lever is off");
    }
    // a lever on a lamp: the lamp is its attach block, strongly powered like stone would be
    sim.set_input("sw", true).unwrap();
    sim.settle(100);
    assert!(lit(&sim, "K"));
    assert_eq!(sim.read_output("o").unwrap(), 15, "dust next to the lever's lamp is powered as next to stone");
    assert!(!lit(&sim, "L"));
    sim.set_input("sw", false).unwrap();
    sim.settle(100);
    assert!(!lit(&sim, "K") && !lit(&sim, "o"));
}
