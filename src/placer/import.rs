//! GPU-placer interchange: dump the placement problem as JSON
//! (`place-export`) and legalize externally computed continuous positions
//! (`--placement-init`) into the row/slot model, optionally refining with
//! the existing slot annealer.
//!
//! Coordinates: x east, z south, positions are the footprint ORIGIN
//! (min-x, min-z corner) of each cell. Pin offsets are relative to it.

use std::collections::HashMap;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use super::*;

/// Dump the placement problem for an external (GPU) global placer.
pub fn export_problem(
    netlist: &Netlist,
    celllib: &CellLibrary,
    config: &PlacerConfig,
) -> Result<Value> {
    let placement = place(netlist, celllib, config)?;
    let (max_x, max_z) = effective_area(netlist, celllib, config);
    let sx = config.cell_spacing_x.max(MIN_CELL_SPACING);
    let sz = config.cell_spacing_z.max(MIN_CELL_SPACING);
    let max_depth = netlist
        .cells
        .iter()
        .map(|c| cell_def_for(celllib, &c.cell_type).depth)
        .max()
        .unwrap_or(1);
    let row_pitch = max_depth + sz;
    let num_rows = row_count(max_z, max_depth, row_pitch);

    let mut idx_by_id = HashMap::new();
    let mut cells = Vec::with_capacity(netlist.cells.len());
    let mut cell_area: i64 = 0;
    for (i, c) in netlist.cells.iter().enumerate() {
        idx_by_id.insert(c.id, i);
        let def = cell_def_for(celllib, &c.cell_type);
        cell_area += i64::from(def.width) * i64::from(def.depth);
        let pins: Vec<Value> = def
            .ports
            .iter()
            .map(|p| {
                json!({
                    "name": p.name,
                    "x": p.position.x,
                    "z": p.position.z,
                    "dir": if p.direction == crate::celllib::PortDirection::Input { "in" } else { "out" },
                })
            })
            .collect();
        cells.push(json!({
            "name": c.name, "type": c.cell_type,
            "w": def.width, "d": def.depth, "pins": pins,
        }));
    }

    // top-level ports (fixed terminals), in the placer's order
    let mut ports = Vec::new();
    let mut port_idx: HashMap<String, usize> = HashMap::new();
    let mut names: Vec<(&String, &Pos3)> = placement.port_positions.iter().collect();
    names.sort_by_key(|(n, p)| (p.x, (*n).clone()));
    for (n, p) in names {
        port_idx.insert(n.clone(), ports.len());
        ports.push(json!({"name": n, "x": p.x, "z": p.z}));
    }

    let mut nets = Vec::with_capacity(netlist.nets.len());
    for net in &netlist.nets {
        let mut eps: Vec<Value> = Vec::new();
        for (cid, pname) in net.driver.iter().chain(net.sinks.iter()) {
            if *cid == TOP_LEVEL_PORT_CELL_ID {
                if let Some(&pi) = port_idx.get(pname) {
                    eps.push(json!([-1, pi]));
                }
            } else if let Some(&ci) = idx_by_id.get(cid) {
                let def = cell_def_for(celllib, &netlist.cells[ci].cell_type);
                if let Some(pi) = def.ports.iter().position(|p| p.name == *pname) {
                    eps.push(json!([ci, pi]));
                }
            }
        }
        if eps.len() >= 2 {
            nets.push(json!({"name": net.name, "eps": eps}));
        }
    }

    let footprint_area = i64::from(max_x) * i64::from(max_z);
    Ok(json!({
        "version": 1,
        "top": netlist.top_module,
        "area": {"x": max_x, "z": max_z},
        "spacing": {"x": sx, "z": sz},
        "row_pitch": row_pitch,
        "max_depth": max_depth,
        "num_rows": num_rows,
        "port_row_z": port_row_z(),
        "target_utilization": 0.3,
        "cell_area_fraction": cell_area as f64 / footprint_area.max(1) as f64,
        "cells": cells,
        "ports": ports,
        "nets": nets,
    }))
}

/// Legalize continuous positions (cell name -> origin [x, z], in an area of
/// `area` stored in the file; rescaled if the current area differs) into
/// the row/slot model; then optionally refine with the slot annealer.
pub fn place_from_init(
    netlist: &Netlist,
    celllib: &CellLibrary,
    config: &PlacerConfig,
    init_path: &std::path::Path,
    refine_temp: f64,
    anneal: &AnnealConfig,
) -> Result<Placement> {
    let t0 = std::time::Instant::now();
    let txt = std::fs::read_to_string(init_path)
        .with_context(|| format!("reading {}", init_path.display()))?;
    let v: Value = serde_json::from_str(&txt)?;
    let cells_v = v["cells"]
        .as_object()
        .context("positions.json: missing 'cells' object")?;
    let sa_x = v["area"]["x"].as_f64().unwrap_or(0.0);
    let sa_z = v["area"]["z"].as_f64().unwrap_or(0.0);

    let mut placement = place(netlist, celllib, config)?;
    let mut state = PlacementState::build(netlist, celllib, &placement, config)?;
    let n = state.cells.len();
    let scale_x = if sa_x > 0.0 { f64::from(state.max_x) / sa_x } else { 1.0 };
    let scale_z = if sa_z > 0.0 { f64::from(state.max_z) / sa_z } else { 1.0 };
    let mut target = vec![(0f64, 0f64); n];
    let mut missing = 0usize;
    for (i, c) in netlist.cells.iter().enumerate() {
        match cells_v
            .get(&c.name)
            .and_then(|p| Some((p[0].as_f64()?, p[1].as_f64()?)))
        {
            Some((x, z)) => target[i] = (x * scale_x, z * scale_z),
            None => {
                missing += 1;
                target[i] = (f64::from(state.max_x) / 2.0, f64::from(state.max_z) / 2.0);
            }
        }
    }
    if missing > 0 {
        log::warn!("placement-init: {} cells missing from positions file", missing);
    }

    let rows = abacus_legalize(&mut state, &target)?;
    state.recompute_all_hpwl();
    if !placement_is_legal_fast(&state) {
        bail!("abacus legalizer produced an illegal placement");
    }
    log::info!(
        "placement-init: legalized {} cells in {:.2}s, hpwl = {}",
        n,
        t0.elapsed().as_secs_f64(),
        state.total_hpwl
    );

    if refine_temp > 0.0 {
        let mut rows = rows;
        let max_depth = state.cells.iter().map(|c| c.depth).max().unwrap_or(1);
        let row_pitch = max_depth + state.spacing_z;
        let cfg = AnnealConfig {
            initial_temp: refine_temp,
            cooling_rate: anneal.cooling_rate,
            min_temp: anneal.min_temp,
            moves_per_step: anneal.moves_per_step,
            max_displacement: anneal.max_displacement,
            seed: anneal.seed,
        };
        let mut rng = SimpleRng::new(cfg.seed);
        run_slot_anneal(&mut state, &mut rows, row_pitch, &cfg, &mut rng);
        log::info!("placement-init: post-refine hpwl = {}", state.total_hpwl);
        detail_place(&mut state, &mut rows);
        log::info!("placement-init: post-detail hpwl = {}", state.total_hpwl);
    }

    placement.cell_positions = state.to_cell_position_map();
    rebuild_probe_positions(
        netlist,
        &placement.cell_positions,
        &mut placement.probe_positions,
    );
    Ok(placement)
}

#[derive(Clone, Copy)]
struct Cluster {
    /// optimal (clamped) x of the cluster's first cell
    x: f64,
    /// total weight, weighted sum q, total width (incl. spacing)
    e: f64,
    q: f64,
    w: i32,
    /// number of cells in the cluster
    n: usize,
}

struct RowState {
    cells: Vec<usize>,
    clusters: Vec<Cluster>,
    used: i32, // sum of (width + spacing_x)
}

/// Abacus legalization (Spindler et al.): cells sorted by x are inserted
/// into the row with minimum quadratic displacement; each row keeps
/// clusters of abutting cells whose x is the weighted optimum, clamped to
/// the row. Cell "width" includes the mandatory x-spacing, so abutting
/// clusters satisfy the spacing rule. Rows that cannot hold the cell
/// (capacity) are skipped, spilling to neighbouring rows.
fn abacus_legalize(state: &mut PlacementState, target: &[(f64, f64)]) -> Result<Vec<Vec<usize>>> {
    let n = state.cells.len();
    let max_depth = state.cells.iter().map(|c| c.depth).max().unwrap_or(1);
    let pitch = max_depth + state.spacing_z;
    let nrows = row_count(state.max_z, max_depth, pitch);
    if nrows == 0 {
        bail!("placement area has no legal rows");
    }
    let cap = state.max_x + state.spacing_x; // last cell needs no trailing spacing
    let sx = state.spacing_x;
    let mut rows: Vec<RowState> = (0..nrows)
        .map(|_| RowState {
            cells: Vec::new(),
            clusters: Vec::new(),
            used: 0,
        })
        .collect();

    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| target[a].0.partial_cmp(&target[b].0).unwrap().then(a.cmp(&b)));

    // x of the appended cell after collapse, without mutating the row
    let trial = |row: &RowState, tx: f64, w: i32| -> f64 {
        let mut cur = Cluster { x: tx, e: 1.0, q: tx, w, n: 1 };
        let mut j = row.clusters.len();
        let mut x;
        loop {
            x = (cur.q / cur.e).clamp(0.0, f64::from((cap - cur.w).max(0)));
            if j == 0 {
                break;
            }
            let prev = row.clusters[j - 1];
            if prev.x + f64::from(prev.w) > x {
                cur = Cluster {
                    x: prev.x,
                    e: prev.e + cur.e,
                    q: prev.q + cur.q - cur.e * f64::from(prev.w),
                    w: prev.w + cur.w,
                    n: prev.n + cur.n,
                };
                j -= 1;
            } else {
                break;
            }
        }
        x + f64::from(cur.w - w)
    };

    for &ci in &order {
        let cell = state.cells[ci];
        let w = cell.width + sx;
        let (tx, tz) = target[ci];
        let r0 = ((tz / f64::from(pitch)).round() as i64).clamp(0, nrows as i64 - 1) as usize;
        let mut best: Option<(usize, f64)> = None;
        let mut d = 0usize;
        loop {
            let mut any = false;
            for &sgn in &[-1i64, 1] {
                if d == 0 && sgn == 1 {
                    continue;
                }
                let r = r0 as i64 + sgn * d as i64;
                if r < 0 || r >= nrows as i64 {
                    continue;
                }
                any = true;
                let r = r as usize;
                let dz = (r as f64 * f64::from(pitch) - tz).abs();
                if let Some((_, bc)) = best {
                    if dz * dz >= bc {
                        continue;
                    }
                }
                let row = &rows[r];
                if row.used + w > cap {
                    continue;
                }
                let x = trial(row, tx, w);
                let cost = (x - tx) * (x - tx) + dz * dz;
                if best.map_or(true, |(_, bc)| cost < bc) {
                    best = Some((r, cost));
                }
            }
            if !any {
                break;
            }
            d += 1;
            if let Some((_, bc)) = best {
                let dzmin = (d as f64 - 1.0) * f64::from(pitch);
                if dzmin * dzmin >= bc {
                    break;
                }
            }
        }
        let Some((r, _)) = best else {
            bail!("abacus: no row can hold cell {} (area too small)", ci);
        };
        let row = &mut rows[r];
        row.cells.push(ci);
        row.used += w;
        let mut cur = Cluster { x: tx, e: 1.0, q: tx, w, n: 1 };
        loop {
            cur.x = (cur.q / cur.e).clamp(0.0, f64::from((cap - cur.w).max(0)));
            match row.clusters.last().copied() {
                Some(prev) if prev.x + f64::from(prev.w) > cur.x => {
                    row.clusters.pop();
                    cur = Cluster {
                        x: prev.x,
                        e: prev.e + cur.e,
                        q: prev.q + cur.q - cur.e * f64::from(prev.w),
                        w: prev.w + cur.w,
                        n: prev.n + cur.n,
                    };
                }
                _ => break,
            }
        }
        row.clusters.push(cur);
    }

    let mut out = Vec::with_capacity(nrows);
    for (r, row) in rows.iter().enumerate() {
        let z = r as i32 * pitch;
        let mut k = 0usize;
        for cl in &row.clusters {
            let mut x = (cl.x.round() as i32).max(0);
            for _ in 0..cl.n {
                let ci = row.cells[k];
                state.positions[ci] = (x, z);
                x += state.cells[ci].width + sx;
                k += 1;
            }
        }
        // guard against rounding-induced overlap between clusters
        let mut cursor = 0;
        for &ci in &row.cells {
            let x = state.positions[ci].0.max(cursor);
            state.positions[ci] = (x, z);
            cursor = x + state.cells[ci].width + sx;
        }
        out.push(row.cells.clone());
    }
    Ok(out)
}

/// O(n log n) legality check (rows are disjoint in z by construction, so
/// only bounds and same-row x spacing need checking).
fn placement_is_legal_fast(state: &PlacementState) -> bool {
    let mut by_row: HashMap<i32, Vec<usize>> = HashMap::new();
    for (i, &(x, z)) in state.positions.iter().enumerate() {
        let c = state.cells[i];
        if x < 0 || z < 0 || x + c.width > state.max_x || z + c.depth > state.max_z {
            log::warn!("cell {} out of bounds at ({}, {})", i, x, z);
            return false;
        }
        by_row.entry(z).or_default().push(i);
    }
    for (_, mut v) in by_row {
        v.sort_by_key(|&i| state.positions[i].0);
        for w in v.windows(2) {
            let a = state.positions[w[0]].0 + state.cells[w[0]].width + state.spacing_x;
            if a > state.positions[w[1]].0 {
                return false;
            }
        }
    }
    true
}
