//! LVS: positive checks on small designs and fault injection into the built
//! world (the routing result is used only to pick fault sites).

use super::*;
use crate::celllib::Pos3;
use crate::router::RoutingResult;

struct Built {
    nl: Netlist,
    lib: CellLibrary,
    world: World,
    sidecar: PortsSidecar,
    rt: RoutingResult,
    /// schem origin in placement coordinates
    min: Pos3,
}

fn build(design: &str) -> Built {
    build_with(design, |_, _| {})
}

/// `edit` may change the placement before routing (stacked layers).
fn build_with(design: &str, edit: impl FnOnce(&Netlist, &mut crate::placer::Placement)) -> Built {
    let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string(format!("examples/{design}_synth.json")).unwrap())
        .unwrap();
    let lib = CellLibrary::for_netlist(&nl);
    let mut pl = crate::placer::place(&nl, &lib, &Default::default()).unwrap();
    edit(&nl, &mut pl);
    let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
    assert_eq!(rt.stats.failed_nets, 0);
    let dir = std::env::temp_dir();
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let k = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let settled = dir.join(format!("agni_lvs_{design}_{}_{k}.schem", std::process::id()));
    crate::write_settled(&nl, &lib, &pl, &rt, &settled, 20000).unwrap();
    let raw = settled.with_extension("raw.schem");
    let min = crate::export::export_schem(&raw, &nl, &lib, &pl, &rt).unwrap();
    let sidecar: PortsSidecar =
        serde_json::from_str(&std::fs::read_to_string(settled.with_extension("ports.json")).unwrap()).unwrap();
    let world = World::read(&settled).unwrap();
    for f in [settled.clone(), raw.clone(), settled.with_extension("ports.json"), raw.with_extension("ports.json")] {
        let _ = std::fs::remove_file(f);
    }
    Built { nl, lib, world, sidecar, rt, min }
}

impl Built {
    fn run(&self, world: &World) -> Report {
        let r = check(&self.nl, &self.lib, world, &self.sidecar, &Opts { max_examples: 4, ..Default::default() });
        print!("{}", r.summary());
        r
    }
    fn owned(&self) -> std::collections::HashSet<Pos3> {
        let mut s = std::collections::HashSet::new();
        for cell in &self.nl.cells {
            let o = self.sidecar.cells[&cell.name];
            for b in &self.lib.get(&cell.cell_type).unwrap().blocks {
                s.insert(Pos3::new(o[0], o[1], o[2]) + b.pos);
            }
        }
        s
    }
    fn rel(&self, p: Pos3) -> Pos3 {
        Pos3::new(p.x - self.min.x, p.y - self.min.y, p.z - self.min.z)
    }
    fn wire_net(&self) -> HashMap<Pos3, NetId> {
        let mut m = HashMap::new();
        for w in &self.rt.wires {
            for &p in &w.path {
                m.entry(self.rel(p)).or_insert(w.net_id);
            }
        }
        m
    }
}

#[test]
fn lvs_pass_small_designs() {
    for d in ["xor_gate", "adder4", "counter4"] {
        let b = build(d);
        let r = b.run(&b.world);
        assert!(r.pass(), "{d}: {}", r.summary());
        assert!(r.matched > 0 && r.matched == r.expected, "{d}");
    }
}

#[test]
fn lvs_raw_export_passes_too() {
    // the raw (unsettled, wire-on-pad) export is the same circuit
    let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string("examples/xor_gate_synth.json").unwrap()).unwrap();
    let lib = CellLibrary::for_netlist(&nl);
    let pl = crate::placer::place(&nl, &lib, &Default::default()).unwrap();
    let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
    let raw = std::env::temp_dir().join(format!("agni_lvs_rawx_{}.schem", std::process::id()));
    crate::export::export_schem(&raw, &nl, &lib, &pl, &rt).unwrap();
    let r = check_file(&nl, &lib, &raw, &Opts::default()).unwrap();
    let _ = std::fs::remove_file(raw.with_extension("ports.json"));
    let _ = std::fs::remove_file(&raw);
    assert!(r.pass(), "{}", r.summary());
}

/// Remove the routing dust right in front of a cell input pin -> open.
#[test]
fn lvs_fault_removed_wire_is_open() {
    let b = build("adder4");
    let nets = b.wire_net();
    let mut done = 0;
    for (ci, cell) in b.nl.cells.iter().enumerate() {
        let def = b.lib.get(&cell.cell_type).unwrap();
        let o = b.sidecar.cells[&cell.name];
        let o = Pos3::new(o[0], o[1], o[2]);
        for port in def.ports.iter().filter(|p| p.direction == PortDirection::Input) {
            let pin = o + port.position;
            let n = Pos3::new(pin.x, pin.y, pin.z - 1);
            if !nets.contains_key(&n) || done > 0 {
                continue;
            }
            let mut w = World { blocks: b.world.blocks.clone(), palette: b.world.palette.clone() };
            w.set(n, "minecraft:air");
            let r = b.run(&w);
            assert!(r.count("LVS.OPEN") > 0, "{} {}: {}", ci, port.name, r.summary());
            assert!(!r.pass());
            done += 1;
        }
    }
    assert_eq!(done, 1, "no pin stub found");
}

/// Dust between two different nets' wires -> short / contention.
#[test]
fn lvs_fault_bridge_is_short() {
    let b = build("adder4");
    let nets = b.wire_net();
    let mut ps: Vec<(&Pos3, &NetId)> = nets.iter().collect();
    ps.sort_by_key(|(p, _)| (p.x, p.y, p.z));
    for (p, na) in &ps {
        for (dx, dz) in [(2, 0), (0, 2)] {
            let q = Pos3::new(p.x + dx, p.y, p.z + dz);
            let mid = Pos3::new(p.x + dx / 2, p.y, p.z + dz / 2);
            let Some(nb) = nets.get(&q) else { continue };
            if nb == *na || b.world.get(mid).is_some() || b.world.get(Pos3::new(mid.x, mid.y + 1, mid.z)).is_some() {
                continue;
            }
            let mut w = World { blocks: b.world.blocks.clone(), palette: b.world.palette.clone() };
            w.set(mid, "minecraft:redstone_wire");
            let below = Pos3::new(mid.x, mid.y - 1, mid.z);
            if w.get(below).is_none() {
                w.set(below, "minecraft:stone");
            }
            let r = b.run(&w);
            assert!(
                r.count("LVS.SHORT") + r.count("LVS.CONTENTION") > 0,
                "bridge {:?} nets {} / {}: {}",
                mid,
                na,
                nb,
                r.summary()
            );
            return;
        }
    }
    panic!("no bridge site found");
}

/// Turn a routing repeater around -> its downstream sinks open.
#[test]
fn lvs_fault_flipped_repeater_is_open() {
    let b = build("adder4");
    let rep = b.rt.repeaters.first().expect("adder4 has routing repeaters");
    let p = b.rel(rep.pos);
    let s = b.world.get(p).unwrap().to_string();
    assert!(s.contains("repeater"), "{s}");
    let flipped = ["north", "south", "east", "west"]
        .iter()
        .find_map(|f| {
            let opp = match *f {
                "north" => "south",
                "south" => "north",
                "east" => "west",
                _ => "east",
            };
            s.contains(&format!("facing={f}")).then(|| s.replace(&format!("facing={f}"), &format!("facing={opp}")))
        })
        .unwrap();
    let mut w = World { blocks: b.world.blocks.clone(), palette: b.world.palette.clone() };
    w.set(p, &flipped);
    let r = b.run(&w);
    assert!(r.count("LVS.OPEN") > 0, "{}", r.summary());
}

/// Replace a cell's torch with a lever / remove it -> cell mismatch.
#[test]
fn lvs_fault_swapped_torch_is_cell_mismatch() {
    let b = build("adder4");
    for cell in &b.nl.cells {
        let def = b.lib.get(&cell.cell_type).unwrap();
        let Some(t) = def.blocks.iter().find(|x| x.block.contains("torch")) else { continue };
        let o = b.sidecar.cells[&cell.name];
        let p = Pos3::new(o[0], o[1], o[2]) + t.pos;
        for repl in ["minecraft:air", "minecraft:redstone_block"] {
            let mut w = World { blocks: b.world.blocks.clone(), palette: b.world.palette.clone() };
            w.set(p, repl);
            let r = b.run(&w);
            assert!(r.count("LVS.CELL.MISMATCH") > 0, "{repl}: {}", r.summary());
        }
        // a wall torch turned to another face: still a torch, wrong object
        if t.block.contains("wall_torch") {
            let s = b.world.get(p).unwrap().to_string();
            let f = ["north", "south", "east", "west"].iter().find(|f| s.contains(&format!("facing={f}"))).unwrap();
            let g = if *f == "north" { "south" } else { "north" };
            let mut w = World { blocks: b.world.blocks.clone(), palette: b.world.palette.clone() };
            w.set(p, &s.replace(&format!("facing={f}"), &format!("facing={g}")));
            assert!(b.run(&w).count("LVS.CELL.MISMATCH") > 0);
        }
        return;
    }
    panic!("no torch cell");
}

/// Blocks nobody placed, and a support taken away.
#[test]
fn lvs_fault_unexplained_and_unsupported() {
    let b = build("xor_gate");
    let nets = b.wire_net();
    let mut w = World { blocks: b.world.blocks.clone(), palette: b.world.palette.clone() };
    let far = Pos3::new(-5, 0, -5);
    w.set(far, "minecraft:redstone_torch");
    let r = b.run(&w);
    assert!(r.count("LVS.BLOCK.UNEXPLAINED") > 0, "{}", r.summary());

    let owned = b.owned();
    let mut ps: Vec<&Pos3> = nets
        .keys()
        .filter(|p| {
            !owned.contains(p)
                && b.world.get(**p).map_or(false, |s| s.contains("redstone_wire"))
                && b.world.get(Pos3::new(p.x, p.y - 1, p.z)) == Some("minecraft:stone")
                && !owned.contains(&Pos3::new(p.x, p.y - 1, p.z))
        })
        .collect();
    ps.sort_by_key(|p| (p.x, p.y, p.z));
    let p = ps[ps.len() / 2];
    let mut w = World { blocks: b.world.blocks.clone(), palette: b.world.palette.clone() };
    w.set(Pos3::new(p.x, p.y - 1, p.z), "minecraft:air");
    let r = b.run(&w);
    assert!(r.count("LVS.BLOCK.UNSUPPORTED") > 0, "{}", r.summary());
}

/// Dust beside an input pin re-shapes the pin dust so it no longer points
/// into the cell's torch block: the cell is broken although every one of its
/// blocks is intact (the pin air-guard bug class). Only the context check
/// sees it.
#[test]
fn lvs_fault_context_pin_flank() {
    let b = build("adder4");
    let owned = b.owned();
    for cell in &b.nl.cells {
        let def = b.lib.get(&cell.cell_type).unwrap();
        let o = b.sidecar.cells[&cell.name];
        let o = Pos3::new(o[0], o[1], o[2]);
        for port in def.ports.iter().filter(|p| p.direction == PortDirection::Input) {
            let pin = o + port.position;
            for dx in [-1, 1] {
                let side = Pos3::new(pin.x + dx, pin.y, pin.z);
                let below = Pos3::new(side.x, side.y - 1, side.z);
                if b.world.get(side).is_some() || (owned.contains(&below) && b.world.get(below) != Some("minecraft:stone")) {
                    continue;
                }
                let mut w = World { blocks: b.world.blocks.clone(), palette: b.world.palette.clone() };
                w.set(side, "minecraft:redstone_wire");
                if w.get(below).is_none() {
                    w.set(below, "minecraft:stone");
                }
                let r = b.run(&w);
                assert!(r.count("LVS.CELL.CTX") > 0, "{}.{}: {}", cell.name, port.name, r.summary());
                return;
            }
        }
    }
    panic!("no free pin flank in adder4");
}

/// Outputs tied to a constant have no pad: the sidecar lists them with their
/// value instead of a position (picorv32's eoi/trace_data pads used to be
/// advertised at spots other nets' wires crossed).
#[test]
fn lvs_const_outputs_have_no_pad() {
    let b = build("tinycpu_seq");
    assert!(!b.sidecar.const_outputs.is_empty());
    for n in b.sidecar.const_outputs.keys() {
        assert!(!b.sidecar.outputs.contains_key(n), "{n}");
    }
    let r = b.run(&b.world);
    assert!(r.pass(), "{}", r.summary());
}

/// Stacked layers (docs/routing_3d.md): every second cell one tier up, so the
/// nets between the tiers climb 12-level staircases. LVS passes on the stacked
/// world, and a staircase with one dust removed half way between the tiers is
/// an open.
#[test]
fn lvs_fault_broken_inter_tier_via_is_open() {
    let pitch = crate::placer::TIER_PITCH;
    let b = build_with("adder4", |nl, pl| {
        for c in nl.cells.iter().skip(1).step_by(2) {
            pl.cell_positions.get_mut(&c.id).unwrap().y += pitch;
        }
    });
    let r = b.run(&b.world);
    assert!(r.pass(), "{}", r.summary());
    assert!(r.matched > 0 && r.matched == r.expected);
    // a routed path with cells on both tiers' pin levels: cut it half way up
    let mut cut = 0;
    for w in &b.rt.wires {
        let (lo, hi) = (w.path.iter().map(|p| p.y).min().unwrap(), w.path.iter().map(|p| p.y).max().unwrap());
        if lo > 1 || hi < pitch - 1 {
            continue;
        }
        let p = b.rel(*w.path.iter().find(|p| p.y == pitch / 2).expect("a staircase passes every level"));
        assert!(b.world.get(p).unwrap().contains("redstone_wire"), "{:?}", b.world.get(p));
        let mut world = World { blocks: b.world.blocks.clone(), palette: b.world.palette.clone() };
        world.set(p, "minecraft:air");
        let r = b.run(&world);
        assert!(r.count("LVS.OPEN") > 0, "via of net {} cut at {:?}: {}", w.net_id, p, r.summary());
        assert!(!r.pass());
        cut += 1;
    }
    assert!(cut > 0, "no inter-tier path in the stacked placement");
    println!("LVS3D|inter-tier vias cut: {cut}, every one an LVS.OPEN");
}
