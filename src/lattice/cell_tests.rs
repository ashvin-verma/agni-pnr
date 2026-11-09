//! Per-cell MCHPRS tests: one wrapped cell in the middle of a lattice, its
//! pins wired to lever ports / sink nodes by PathFinder, plus random foreign
//! lattice nets crowding every free neighbour position. Checks, in the real
//! engine, for every input vector (or clocked sequence):
//!   - the cell computes its function;
//!   - every dust block of every net is lit iff that net's value is 1;
//!   - driving each foreign net alone lights exactly that net and leaves the
//!     cell and every other net unchanged, and releasing it restores all.

use super::cells::wrap_library;
use super::fabric::Fabric;
use super::fuzz_tests::Rng;
use super::geom::*;
use super::route::{tree_wires, LNet, PfConfig, Router};
use crate::celllib::{CellLibrary, PortDirection};
use std::collections::HashSet;

struct Rig {
    f: Fabric,
    /// net index for each cell pin, by pin name
    pin_net: Vec<(String, usize)>,
    /// lever node of each lever-driven net (cell inputs + foreign)
    lever: Vec<Option<N>>,
    foreign: Vec<usize>,
    wires: Vec<Vec<P3>>,
}

fn build_rig(ty: &str, seed: u64, n_foreign: usize) -> Option<Rig> {
    let lib = CellLibrary::new();
    let wraps = wrap_library(&lib);
    let (ni, nj, nk) = (20, 22, 3);
    let mut f = Fabric::new(ni, nj, nk, wraps);
    let w = f.wraps[ty].clone();
    let ox = ((2 * ni - (w.max.0 - w.min.0 + 1)) / 2 - w.min.0) & !1;
    let oz = ((2 * nj - (w.max.1 - w.min.1 + 1)) / 2 - w.min.1) & !1;
    assert!(f.cell_fits(ty, ox, oz), "{ty} does not fit at {ox},{oz}");
    f.place_cell("dut", ty, ox, oz);
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut taken: HashSet<N> = HashSet::new();
    let pick = |f: &Fabric, rng: &mut Rng, layer: Option<i32>, taken: &mut HashSet<N>| -> N {
        loop {
            let k = layer.unwrap_or_else(|| rng.range(nk as usize) as i32);
            let n = (rng.range(ni as usize) as i32, rng.range(nj as usize) as i32, k);
            // keep terminals a step away from each other so pins stay escapable
            let near = taken.iter().any(|t| (t.0 - n.0).abs() <= 1 && (t.1 - n.1).abs() <= 1 && t.2 == n.2);
            if !near && f.terminal_free(n) {
                taken.insert(n);
                return n;
            }
        }
    };
    let mut nets: Vec<LNet> = vec![];
    let mut lever = vec![];
    let mut pin_net = vec![];
    for p in w.pins.iter() {
        let pn = f.pin_node(0, &p.name);
        taken.insert(pn);
    }
    for p in w.pins.clone() {
        let pn = f.pin_node(0, &p.name);
        let id = nets.len() as u32;
        match p.dir {
            PortDirection::Input => {
                let src = pick(&f, &mut rng, Some(0), &mut taken);
                f.add_terminal(src, id, true);
                f.add_terminal(pn, id, true);
                nets.push(LNet {
                    id,
                    name: p.name.clone(),
                    src,
                    src_lever: true,
                    src_strength: 16,
                    sinks: vec![(pn, p.min_strength)],
                    clock: false,
                });
                lever.push(Some(src));
            }
            PortDirection::Output => {
                f.add_terminal(pn, id, true);
                let mut sinks = vec![];
                for _ in 0..1 + rng.range(2) {
                    let s = pick(&f, &mut rng, None, &mut taken);
                    f.add_terminal(s, id, false);
                    sinks.push((s, 1));
                }
                nets.push(LNet {
                    id,
                    name: p.name.clone(),
                    src: pn,
                    src_lever: false,
                    src_strength: p.drive_strength,
                    sinks,
                    clock: false,
                });
                lever.push(None);
            }
        }
        pin_net.push((p.name.clone(), nets.len() - 1));
    }
    let mut foreign = vec![];
    for _ in 0..n_foreign {
        let id = nets.len() as u32;
        let src = pick(&f, &mut rng, Some(0), &mut taken);
        f.add_terminal(src, id, true);
        let mut sinks = vec![];
        for _ in 0..1 + rng.range(3) {
            let s = pick(&f, &mut rng, None, &mut taken);
            f.add_terminal(s, id, false);
            sinks.push((s, 1));
        }
        foreign.push(nets.len());
        nets.push(LNet { id, name: format!("f{id}"), src, src_lever: true, src_strength: 16, sinks, clock: false });
        lever.push(Some(src));
    }
    let cfg = PfConfig { verbose: std::env::var("AGNI_LATTICE_VERBOSE").is_ok(), ..Default::default() };
    let mut r = Router::new(&mut f.grid, nets, cfg);
    let res = r.run();
    if !res.converged {
        println!("CELL {ty} seed {seed}: PathFinder did not converge ({} iters)", res.iters.len());
        return None;
    }
    let (nets, trees) = (r.nets.clone(), r.trees.clone());
    drop(r);
    f.nets = nets;
    f.trees = trees;
    for (i, n) in f.nets.iter().enumerate() {
        if n.src_lever {
            f.in_ports.push((n.name.clone(), n.src));
        }
        let _ = i;
    }
    let bad = f.audit();
    assert!(bad.is_empty(), "{ty}: incompatible claims after routing: {:?}", &bad[..bad.len().min(5)]);
    let wires = f.nets.iter().zip(&f.trees).map(|(n, t)| tree_wires(n, t)).collect();
    Some(Rig { f, pin_net, lever, foreign, wires })
}

fn eval(ty: &str, v: &dyn Fn(&str) -> bool) -> bool {
    match ty {
        "$_NOT_" => !v("A"),
        "$_AND_" => v("A") && v("B"),
        "$_OR_" => v("A") || v("B"),
        "$_NAND_" => !(v("A") && v("B")),
        "$_NOR_" => !(v("A") || v("B")),
        "$_XOR_" => v("A") ^ v("B"),
        "$_MUX_" => {
            if v("S") {
                v("B")
            } else {
                v("A")
            }
        }
        _ => unreachable!(),
    }
}

/// Assert every net's dust is lit iff its expected value; returns failures.
fn check_all(rig: &Rig, w: &super::world::LatWorld, val: &[bool], ctx: &str, fails: &mut Vec<String>) {
    for (i, ws) in rig.wires.iter().enumerate() {
        for &p in ws {
            let pw = w.power_at(p);
            let lit = pw > 0;
            if lit != val[i] {
                fails.push(format!("{ctx}: net {} ({}) at {:?} power {} expected {}", i, rig.f.nets[i].name, p, pw, val[i] as u8));
            }
        }
    }
}

fn run_comb(ty: &str, seed: u64) -> usize {
    let Some(rig) = build_rig(ty, seed, 10) else { return usize::MAX };
    let mut w = rig.f.build_world();
    let inputs: Vec<(String, usize)> =
        rig.pin_net.iter().filter(|(_, i)| rig.lever[*i].is_some()).cloned().collect();
    let out = rig.pin_net.iter().find(|(_, i)| rig.lever[*i].is_none()).unwrap().1;
    let mut fails = vec![];
    let mut checks = 0;
    for mask in 0..(1u32 << inputs.len()) {
        let mut val = vec![false; rig.f.nets.len()];
        for (b, (_, ni)) in inputs.iter().enumerate() {
            let on = mask >> b & 1 == 1;
            val[*ni] = on;
            w.lever(pos(rig.lever[*ni].unwrap()), on);
        }
        let get = |name: &str| val[inputs.iter().find(|(n, _)| n == name).unwrap().1];
        val[out] = eval(ty, &get);
        check_all(&rig, &w, &val, &format!("{ty} mask {mask:b}"), &mut fails);
        checks += 1;
        // each foreign net alone, on top of this input vector
        for &fi in &rig.foreign {
            w.lever(pos(rig.lever[fi].unwrap()), true);
            val[fi] = true;
            check_all(&rig, &w, &val, &format!("{ty} mask {mask:b} +{}", rig.f.nets[fi].name), &mut fails);
            w.lever(pos(rig.lever[fi].unwrap()), false);
            val[fi] = false;
            checks += 1;
        }
        check_all(&rig, &w, &val, &format!("{ty} mask {mask:b} released"), &mut fails);
    }
    let nw: usize = rig.wires.iter().map(|v| v.len()).sum();
    println!("CELL {ty} seed {seed}: {} nets, {} wire blocks, {} vectors x foreign checks, {} failures", rig.f.nets.len(), nw, checks, fails.len());
    for f in fails.iter().take(8) {
        println!("  {f}");
    }
    fails.len()
}

/// Clocked cells: a random D/E/C sequence against a behavioural model.
fn run_seq(ty: &str, seed: u64) -> usize {
    let Some(rig) = build_rig(ty, seed, 10) else { return usize::MAX };
    let mut w = rig.f.build_world();
    let net_of = |n: &str| rig.pin_net.iter().find(|(p, _)| p == n).map(|x| x.1);
    let (d, c, e, q) = (net_of("D").unwrap(), net_of("C").unwrap(), net_of("E"), net_of("Q").unwrap());
    let mut val = vec![false; rig.f.nets.len()];
    let mut rng = Rng(seed + 99);
    let mut fails = vec![];
    let mut state = false;
    check_all(&rig, &w, &val, &format!("{ty} power-up"), &mut fails);
    for step in 0..24 {
        // change D (and E) while C is low, then pulse C
        val[d] = rng.range(2) == 1;
        w.lever(pos(rig.lever[d].unwrap()), val[d]);
        if let Some(e) = e {
            val[e] = rng.range(3) != 0;
            w.lever(pos(rig.lever[e].unwrap()), val[e]);
        }
        val[q] = state;
        check_all(&rig, &w, &val, &format!("{ty} step {step} setup"), &mut fails);
        val[c] = true;
        w.lever(pos(rig.lever[c].unwrap()), true);
        if e.map_or(true, |e| val[e]) {
            state = val[d];
        }
        val[q] = state;
        check_all(&rig, &w, &val, &format!("{ty} step {step} C high"), &mut fails);
        // foreign nets must not disturb the flop
        let fi = rig.foreign[step % rig.foreign.len()];
        w.lever(pos(rig.lever[fi].unwrap()), true);
        val[fi] = true;
        check_all(&rig, &w, &val, &format!("{ty} step {step} +{}", rig.f.nets[fi].name), &mut fails);
        w.lever(pos(rig.lever[fi].unwrap()), false);
        val[fi] = false;
        val[c] = false;
        w.lever(pos(rig.lever[c].unwrap()), false);
        check_all(&rig, &w, &val, &format!("{ty} step {step} C low"), &mut fails);
    }
    println!("CELL {ty} seed {seed}: {} nets, 24 clocked steps, {} failures", rig.f.nets.len(), fails.len());
    for f in fails.iter().take(8) {
        println!("  {f}");
    }
    fails.len()
}

fn cell_test(ty: &str, seq: bool) {
    let mut ok_seeds = 0;
    let mut total_fail = 0;
    for seed in 1..=6u64 {
        let f = if seq { run_seq(ty, seed) } else { run_comb(ty, seed) };
        if f == usize::MAX {
            continue;
        }
        ok_seeds += 1;
        total_fail += f;
        if ok_seeds >= 3 {
            break;
        }
    }
    assert!(ok_seeds >= 3, "{ty}: PathFinder failed to route the rig");
    assert_eq!(total_fail, 0, "{ty}: wrapped cell misbehaves in MCHPRS");
}

#[test]
fn lattice_cell_not() {
    cell_test("$_NOT_", false);
}
#[test]
fn lattice_cell_and() {
    cell_test("$_AND_", false);
}
#[test]
fn lattice_cell_or() {
    cell_test("$_OR_", false);
}
#[test]
fn lattice_cell_nand() {
    cell_test("$_NAND_", false);
}
#[test]
fn lattice_cell_nor() {
    cell_test("$_NOR_", false);
}
#[test]
fn lattice_cell_xor() {
    cell_test("$_XOR_", false);
}
#[test]
fn lattice_cell_mux() {
    cell_test("$_MUX_", false);
}
#[test]
fn lattice_cell_dff() {
    cell_test("$_DFF_P_", true);
}
#[test]
fn lattice_cell_dffe() {
    cell_test("$_DFFE_PP_", true);
}
