//! Netlist -> lattice placement -> PathFinder -> blocks.
//!
//! Placement: the existing slot annealer orders cells into rows; each row is
//! re-packed left to right with lattice-legal (even) wrapper origins, rows
//! stacked in z with a routing channel between them. Input ports sit on a
//! row north of the cells, output ports on a row south, each ordered by the
//! mean x of the pins it connects to.

use super::cells::wrap_library;
use super::fabric::Fabric;
use super::geom::*;
use super::route::{LNet, PfConfig, PfResult, Router};
use super::strength;
use crate::celllib::{CellLibrary, PortDirection};
use crate::netlist::{Netlist, PortDir, CONST0_NET, CONST1_NET};
use anyhow::{bail, Result};
use std::collections::HashMap;

pub struct FlowConfig {
    pub layers: i32,
    /// blocks between wrapper bounding boxes in a row
    pub gap_x: i32,
    /// blocks between rows (routing channel)
    pub gap_z: i32,
    pub anneal: bool,
}

impl Default for FlowConfig {
    fn default() -> Self {
        let envi = |k: &str, d: i32| std::env::var(k).ok().and_then(|s| s.parse().ok()).unwrap_or(d);
        FlowConfig {
            layers: envi("AGNI_LATTICE_LAYERS", 5),
            gap_x: envi("AGNI_LATTICE_GAP_X", 2),
            gap_z: envi("AGNI_LATTICE_GAP_Z", 6),
            anneal: true,
        }
    }
}

pub struct FlowResult {
    pub fabric: Fabric,
    pub pf: PfResult,
    pub inputs: Vec<(String, N)>,
    pub outputs: Vec<(String, N)>,
    pub clock_pins: Vec<N>,
    pub place_secs: f64,
    /// netlist net id of each lattice net (same order as fabric.nets)
    pub nl_net: Vec<u32>,
    /// netlist cell id of each placed cell (same order as fabric.cells)
    pub nl_cell: Vec<u32>,
    /// per lattice net: driver pin chain, and (sink node, sink pin chain)
    pin_chains: Vec<(Option<Vec<P3>>, Vec<(N, Vec<P3>)>)>,
}

fn endpoint_names(p: &crate::netlist::Port) -> Vec<String> {
    let multi = p.net_ids.len() > 1;
    (0..p.net_ids.len().max(1)).map(|i| if multi { format!("{}[{}]", p.name, i) } else { p.name.clone() }).collect()
}

pub fn run(nl: &Netlist, lib: &CellLibrary, cfg: &FlowConfig) -> Result<FlowResult> {
    let t0 = std::time::Instant::now();
    let wraps = wrap_library(lib);
    for c in &nl.cells {
        if !wraps.contains_key(&c.cell_type) {
            bail!("lattice fabric: no wrapper for cell type {}", c.cell_type);
        }
    }
    // ---- row order from the slot annealer ----
    let pcfg = crate::placer::PlacerConfig::default();
    let pl = if cfg.anneal {
        crate::placer::place_annealing(nl, lib, &pcfg, &crate::placer::AnnealConfig::default())?
    } else {
        crate::placer::place(nl, lib, &pcfg)?
    };
    let mut rows: std::collections::BTreeMap<i32, Vec<(i32, usize)>> = Default::default();
    for (ci, c) in nl.cells.iter().enumerate() {
        let p = pl.cell_positions[&c.id];
        rows.entry(p.z).or_default().push((p.x, ci));
    }
    // ---- lattice packing ----
    let port_z0 = 0; // input port row at block z = 0
    let mut oz = 8; // first cell row (wrapper bbox top)
    let mut origin: Vec<(i32, i32)> = vec![(0, 0); nl.cells.len()];
    let mut max_x = 0;
    for (_, row) in rows.iter_mut() {
        row.sort();
        let mut x = 4;
        let mut depth = 0;
        let row_top = row.iter().map(|&(_, ci)| wraps[&nl.cells[ci].cell_type].min.1).min().unwrap_or(0);
        for &(_, ci) in row.iter() {
            let w = &wraps[&nl.cells[ci].cell_type];
            let ox = (x - w.min.0 + 1) & !1;
            let zz = (oz - row_top + 1) & !1;
            origin[ci] = (ox, zz);
            x = ox + w.max.0 + 1 + cfg.gap_x;
            depth = depth.max(zz + w.max.1 - oz);
        }
        max_x = max_x.max(x);
        oz += depth + 1 + cfg.gap_z;
    }
    let out_z = oz + 2;
    // ---- ports ----
    let mut in_eps: Vec<(String, u32)> = vec![];
    let mut out_eps: Vec<(String, u32)> = vec![];
    for p in &nl.ports {
        for (name, &nid) in endpoint_names(p).into_iter().zip(&p.net_ids) {
            match p.direction {
                PortDir::Input => in_eps.push((name, nid)),
                PortDir::Output => out_eps.push((name, nid)),
                PortDir::InOut => bail!("lattice fabric: inout port {}", p.name),
            }
        }
    }
    let net_by_id: HashMap<u32, &crate::netlist::Net> = nl.nets.iter().map(|n| (n.id, n)).collect();
    let cell_idx: HashMap<u32, usize> = nl.cells.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
    let pin_x = |ci: usize, pin: &str| -> i32 {
        let w = &wraps[&nl.cells[ci].cell_type];
        origin[ci].0 + w.pin(pin).at.0
    };
    let mean_x = |nid: u32| -> f64 {
        let Some(n) = net_by_id.get(&nid) else { return 0.0 };
        let mut xs: Vec<i32> = n.sinks.iter().filter(|s| s.0 != u32::MAX).map(|s| pin_x(cell_idx[&s.0], &s.1)).collect();
        if let Some(d) = &n.driver {
            if d.0 != u32::MAX {
                xs.push(pin_x(cell_idx[&d.0], &d.1));
            }
        }
        if xs.is_empty() {
            0.0
        } else {
            xs.iter().sum::<i32>() as f64 / xs.len() as f64
        }
    };
    let spread = |eps: &mut Vec<(String, u32)>| -> Vec<(String, u32, i32)> {
        eps.sort_by(|a, b| mean_x(a.1).partial_cmp(&mean_x(b.1)).unwrap());
        let mut out = vec![];
        let mut last = -1000;
        for (n, id) in eps.iter() {
            let want = ((mean_x(*id) as i32) & !3).max(last + 4).max(4);
            out.push((n.clone(), *id, want));
            last = want;
        }
        out
    };
    let ins = spread(&mut in_eps);
    let outs = spread(&mut out_eps);
    let max_x = max_x.max(ins.last().map_or(0, |p| p.2 + 4)).max(outs.last().map_or(0, |p| p.2 + 4));
    let ni = max_x / 2 + 3;
    let nj = out_z / 2 + 3;
    let mut f = Fabric::new(ni, nj, cfg.layers, wraps);
    for (ci, c) in nl.cells.iter().enumerate() {
        let (ox, oz) = origin[ci];
        if !f.cell_fits(&c.cell_type, ox, oz) {
            bail!("lattice placement: cell {} ({}) does not fit at ({},{})", c.name, c.cell_type, ox, oz);
        }
        f.place_cell(&c.name, &c.cell_type, ox, oz);
    }
    let place_secs = t0.elapsed().as_secs_f64();
    // ---- nets ----
    let mut nets: Vec<LNet> = vec![];
    let mut inputs = vec![];
    let mut outputs = vec![];
    let mut clock_pins = vec![];
    let in_node: HashMap<String, N> = ins.iter().map(|(n, _, x)| (n.clone(), (x / 2, port_z0 / 2, 0))).collect();
    let out_node: HashMap<String, N> = outs.iter().map(|(n, _, x)| (n.clone(), (x / 2, out_z / 2, 0))).collect();
    for (n, _, _) in &ins {
        inputs.push((n.clone(), in_node[n]));
    }
    for (n, _, _) in &outs {
        outputs.push((n.clone(), out_node[n]));
    }
    let mut lid = 0u32;
    let mut nl_net = vec![];
    let mut pin_chains = vec![];
    let mut sorted_nets: Vec<&crate::netlist::Net> = nl.nets.iter().collect();
    sorted_nets.sort_by_key(|n| n.id);
    for net in sorted_nets {
        if net.id == CONST0_NET || net.id == CONST1_NET {
            if !net.sinks.is_empty() {
                log::warn!("lattice: constant net {} with {} sinks left unrouted", net.id, net.sinks.len());
            }
            continue;
        }
        let Some((dc, dp)) = &net.driver else { continue };
        if net.sinks.is_empty() {
            continue;
        }
        let chain_of = |f: &Fabric, ci: usize, pin: &str| -> Vec<P3> {
            let c = &f.cells[ci];
            f.wraps[&c.cell_type].pin(pin).chain.iter().map(|p| (p.0 + c.ox, p.1, p.2 + c.oz)).collect()
        };
        let mut src_chain = None;
        let mut sink_chains = vec![];
        let (src, lever, strength) = if *dc == u32::MAX {
            (in_node[dp], true, 16)
        } else {
            let ci = cell_idx[dc];
            let w = &f.wraps[&nl.cells[ci].cell_type];
            src_chain = Some(chain_of(&f, ci, dp));
            (f.pin_node(ci, dp), false, w.pin(dp).drive_strength)
        };
        let mut sinks = vec![];
        let mut clock = false;
        for (sc, sp) in &net.sinks {
            if *sc == u32::MAX {
                sinks.push((out_node[sp], 1));
            } else {
                let ci = cell_idx[sc];
                let c = &nl.cells[ci];
                let w = &f.wraps[&c.cell_type];
                let pin = w.pin(sp);
                debug_assert_eq!(pin.dir, PortDirection::Input);
                let n = f.pin_node(ci, sp);
                if c.cell_type.contains("DFF") && sp == "C" {
                    clock = true;
                    clock_pins.push(n);
                }
                sinks.push((n, pin.min_strength));
                sink_chains.push((n, chain_of(&f, ci, sp)));
            }
        }
        let id = lid;
        lid += 1;
        f.add_terminal(src, id, true);
        for &(s, _) in &sinks {
            if s != src {
                f.add_terminal(s, id, true);
            }
        }
        let name = net.name.clone().unwrap_or_else(|| format!("n{}", net.id));
        nets.push(LNet { id, name, src, src_lever: lever, src_strength: strength, sinks, clock });
        nl_net.push(net.id);
        pin_chains.push((src_chain, sink_chains));
    }
    // ports without nets (unconnected) still get their pin so the sidecar is complete
    for (_, n) in inputs.iter().chain(outputs.iter()) {
        if f.terminal_free(*n) {
            f.add_terminal(*n, u32::MAX - 3, true);
        }
    }
    println!(
        "lattice: {} cells, {} nets ({} clock), grid {}x{}x{} nodes ({}x{} blocks), placed in {:.2}s",
        nl.cells.len(),
        nets.len(),
        nets.iter().filter(|n| n.clock).count(),
        ni,
        nj,
        cfg.layers,
        2 * ni,
        2 * nj,
        place_secs
    );
    let mut r = Router::new(&mut f.grid, nets, PfConfig::default());
    let pf = r.run();
    let (nets, trees) = (std::mem::take(&mut r.nets), std::mem::take(&mut r.trees));
    drop(r);
    f.nets = nets;
    f.trees = trees;
    f.in_ports = inputs.clone();
    f.out_ports = outputs.clone();
    if pf.converged {
        let bad = f.audit();
        if !bad.is_empty() {
            bail!("lattice: {} positions with incompatible claims after convergence, e.g. {:?}", bad.len(), bad[0]);
        }
        for (n, t) in f.nets.iter().zip(&f.trees) {
            if n.clock {
                let c = strength::path_rep_counts(n, t);
                let (lo, hi) = (c.iter().map(|x| x.1).min().unwrap_or(0), c.iter().map(|x| x.1).max().unwrap_or(0));
                let (dlo, dhi) = (c.iter().map(|x| x.2).min().unwrap_or(0), c.iter().map(|x| x.2).max().unwrap_or(0));
                println!("lattice: clock net {} -> {} sinks, repeaters per path {}..{}, delay per path {}..{} rt (skew {} rt)", n.name, c.len(), lo, hi, dlo, dhi, dhi - dlo);
            }
        }
    }
    let nl_cell = nl.cells.iter().map(|c| c.id).collect();
    Ok(FlowResult { fabric: f, pf, inputs, outputs, clock_pins, place_secs, nl_net, nl_cell, pin_chains })
}

impl FlowResult {
    pub fn summary(&self) -> String {
        let (x, z, y, blocks) = self.fabric.extent();
        let reps: usize = self.fabric.trees.iter().map(|t| t.reps.len()).sum();
        let vias: usize = self.fabric.trees.iter().map(|t| t.parent.values().filter(|p| p.1 != Mv::Flat).count()).sum();
        let wire: usize = self
            .fabric
            .nets
            .iter()
            .zip(&self.fabric.trees)
            .map(|(n, t)| super::route::tree_wires(n, t).len())
            .sum();
        format!(
            "lattice result: converged={} iters={} route {:.2}s | footprint {}x{} = {} blocks^2, height {}, {} blocks total | wire {} repeaters {} vias {}",
            self.pf.converged,
            self.pf.iters.len(),
            self.pf.secs,
            x,
            z,
            x * z,
            y,
            blocks,
            wire,
            reps,
            vias
        )
    }

    /// Express the lattice result as the maze router's Placement and
    /// RoutingResult (STA, gate-level reference and probes in the clocked
    /// harness). Each driver->sink path runs from the original cell pin
    /// through its stub, the lattice blocks, and the sink stub back to the
    /// sink's original pin; repeaters are the planned lattice repeaters.
    pub fn to_routing(&self) -> (crate::placer::Placement, crate::router::RoutingResult) {
        use crate::celllib::Pos3;
        let to = |p: P3| Pos3::new(p.0, p.1, p.2);
        let mut pl = crate::placer::Placement {
            cell_positions: HashMap::new(),
            port_positions: HashMap::new(),
            probe_positions: vec![],
        };
        for (i, c) in self.fabric.cells.iter().enumerate() {
            let sh = self.fabric.wraps[&c.cell_type].shift;
            pl.cell_positions.insert(self.nl_cell[i], Pos3::new(c.ox + sh.0, 0, c.oz + sh.1));
        }
        for (n, v) in self.inputs.iter().chain(self.outputs.iter()) {
            pl.port_positions.insert(n.clone(), to(pos(*v)));
        }
        let mut wires = vec![];
        let mut repeaters = vec![];
        for (ni, (net, t)) in self.fabric.nets.iter().zip(&self.fabric.trees).enumerate() {
            let (src_chain, sink_chains) = &self.pin_chains[ni];
            for &(s, _) in &net.sinks {
                let mut blocks = vec![];
                let mut v = s;
                while let Some(&(u, k)) = t.parent.get(&v) {
                    blocks.push(pos(v));
                    blocks.push(if k == Mv::Flat { edge_block(u, v) } else { step_block(u, v) });
                    v = u;
                }
                let mut path: Vec<P3> = match src_chain {
                    Some(c) => c.clone(),
                    None => vec![pos(net.src)],
                };
                blocks.reverse();
                path.extend(blocks);
                if let Some((_, c)) = sink_chains.iter().find(|(n, _)| *n == s) {
                    path.extend(c.iter().rev().skip(1).copied());
                }
                wires.push(crate::router::Wire { net_id: self.nl_net[ni], path: path.into_iter().map(to).collect() });
            }
            for &(u, v, d) in &t.reps {
                repeaters.push(crate::router::RepeaterPlacement { pos: to(edge_block(u, v)), facing: rep_facing(u, v), delay: d });
            }
        }
        let stats = crate::router::RoutingStats {
            total_wire_blocks: wires.iter().map(|w| w.path.len()).sum(),
            total_repeaters: repeaters.len(),
            failed_nets: if self.pf.converged { 0 } else { self.pf.failed.len().max(1) },
            critical_path_ticks: 0,
        };
        (pl, crate::router::RoutingResult { wires, repeaters, stats, violations: vec![], analog: vec![], cell_pad: Default::default() })
    }

    /// Write `.schem` + `.ports.json` for McSim; returns the schem origin.
    pub fn export(&self, path: &std::path::Path) -> Result<crate::celllib::Pos3> {
        let m = self.fabric.emit();
        let to = |p: P3| crate::celllib::Pos3::new(p.0, p.1, p.2);
        let bm: HashMap<crate::celllib::Pos3, String> = m.into_iter().map(|(p, s)| (to(p), s)).collect();
        let ins: Vec<(String, crate::celllib::Pos3)> = self.inputs.iter().map(|(n, v)| (n.clone(), to(pos(*v)))).collect();
        let outs: Vec<(String, crate::celllib::Pos3)> = self.outputs.iter().map(|(n, v)| (n.clone(), to(pos(*v)))).collect();
        let clk: Vec<crate::celllib::Pos3> = self.clock_pins.iter().map(|v| to(pos(*v))).collect();
        crate::export::export_block_map(path, &bm, &ins, &outs, &clk)
    }
}
