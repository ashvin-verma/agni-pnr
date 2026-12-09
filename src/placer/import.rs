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
        .filter(|c| !celllib.macros.contains_key(&c.cell_type))
        .map(|c| cell_def_for(celllib, &c.cell_type).depth)
        .max()
        .unwrap_or(1);
    let row_pitch = max_depth + sz;
    let num_rows = row_count(max_z, max_depth, row_pitch);

    let mut idx_by_id = HashMap::new();
    let mut cells = Vec::with_capacity(netlist.cells.len());
    let mut cell_area: i64 = 0;
    let mac_layers = macro_layers(netlist, celllib, sx, sz);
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
        let mut cj = json!({
            "name": c.name, "type": c.cell_type,
            "w": def.width, "d": def.depth, "pins": pins,
        });
        if let Some(m) = celllib.macros.get(&c.cell_type) {
            // sequential; outputs `delay` rt after the launch edge
            cj["macro"] = json!({"seq": true, "delay": m.timing.access});
            if m.tier > 0 {
                // body under the logic tier: gpl gives it density only on
                // the riser strips and never snaps it to a die edge
                cj["macro"]["tier"] = json!(m.tier);
                cj["macro"]["keepout"] = json!(m.keepout);
                // stacked layers: the layer of its pins (its body fills the layer below)
                cj["macro"]["layer"] = json!(mac_layers.get(&c.id).copied().unwrap_or(0));
            }
        }
        cells.push(cj);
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
        "port_row_z": PORT_ROW_Z,
        "padded_util": padded_mass(netlist, celllib, sx, sz) as f64 / tiers() as f64 / footprint_area.max(1) as f64,
        "tiers": tiers(),
        "tier_pitch": TIER_PITCH,
        "cell_area_fraction": cell_area as f64 / footprint_area.max(1) as f64,
        "cells": cells,
        "ports": ports,
        "nets": nets,
    }))
}

/// Legalize continuous positions (cell name -> origin [x, z], in an area of
/// `area` stored in the file; rescaled if the current area differs) into
/// the row/slot model; then optionally refine with the slot annealer.
/// If the die is too small to legalize, it grows 10% per side and the
/// (rescaled) positions are legalized again.
pub fn place_from_init(
    netlist: &Netlist,
    celllib: &CellLibrary,
    config: &PlacerConfig,
    init_path: &std::path::Path,
    refine_temp: f64,
    anneal: &AnnealConfig,
) -> Result<Placement> {
    with_die_growth(|| place_from_init_once(netlist, celllib, config, init_path, refine_temp, anneal))
}

fn place_from_init_once(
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
    // stacked layers: gpl writes "tiers": {cell name: layer}
    if state.tiers > 1 {
        let tv = v["tiers"]
            .as_object()
            .context("AGNI_3D=1: positions file has no 'tiers' (run gpl on a problem exported with AGNI_3D=1)")?;
        for (i, c) in netlist.cells.iter().enumerate() {
            let t = tv.get(&c.name).and_then(|t| t.as_u64()).unwrap_or(0);
            if t as usize >= state.tiers {
                bail!("cell {} on layer {} (only {} layers)", c.name, t, state.tiers);
            }
            state.tier[i] = t as u8;
        }
    } else if v.get("tiers").is_some() {
        bail!("positions file has layers ('tiers') but AGNI_3D is not set");
    }

    let macros: Vec<usize> = netlist
        .cells
        .iter()
        .enumerate()
        .filter(|(_, c)| celllib.macros.contains_key(&c.cell_type))
        .map(|(i, _)| i)
        .collect();
    // per macro, the footprint rectangles closed to standard cells: the
    // whole body for a flat macro, the riser strips for a tier macro
    let keep: Vec<Vec<[i32; 4]>> = macros
        .iter()
        .map(|&i| {
            let t = &netlist.cells[i].cell_type;
            let m = &celllib.macros[t];
            if m.tier > 0 {
                m.keepout.clone()
            } else {
                let c = state.cells[i];
                vec![[0, 0, c.width - 1, c.depth - 1]]
            }
        })
        .collect();
    // macros: the layer `macro_layers` plans (0 = body under the stack), as exported
    let mac_layers = macro_layers(netlist, celllib, state.spacing_x, state.spacing_z);
    for &m in &macros {
        state.tier[m] = mac_layers.get(&netlist.cells[m].id).copied().unwrap_or(0);
    }
    let rows = abacus_legalize(&mut state, &target, &macros, &keep)?;
    state.recompute_all_hpwl();
    if !placement_is_legal_fast(&state, &macros) || !macros_clear(&state, &macros, &keep) {
        bail!("abacus legalizer produced an illegal placement");
    }
    log::info!(
        "placement-init: legalized {} cells in {:.2}s, hpwl = {}",
        n,
        t0.elapsed().as_secs_f64(),
        state.total_hpwl
    );

    if refine_temp > 0.0 && !macros.is_empty() {
        bail!("--refine-temp > 0 is not supported with hard macros (the slot annealer assumes one row pitch)");
    }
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
    deal_port_layers(netlist, &mut placement);
    rebuild_probe_positions(
        netlist,
        &placement.cell_positions,
        &mut placement.probe_positions,
    );
    Ok(placement)
}

/// Stacked layers (3 or more): the port bits that share an x column of the
/// port rows (one per layer, dealt by bit number in `place`) are dealt again
/// so that each sits on the layer nearest the cells of its net. The columns,
/// and so the die width and gpl's (x, z) terminals, do not change. Without
/// this a port lands up to layers - 1 layers from its cells: a staircase of
/// 12 levels per layer (docs/routing_3d.md).
fn deal_port_layers(netlist: &Netlist, placement: &mut Placement) {
    let n = tiers();
    if n < 3 {
        return;
    }
    let layer_of = |y: i32| (y / TIER_PITCH).max(0) as usize;
    let nets: HashMap<crate::netlist::NetId, &crate::netlist::Net> = netlist.nets.iter().map(|x| (x.id, x)).collect();
    // per port bit: cost of each layer = layers crossed to every cell of its net
    let mut cols: HashMap<(i32, i32), Vec<(String, Vec<u64>)>> = HashMap::new();
    for port in &netlist.ports {
        let multi = port.net_ids.len() > 1;
        for (bit, id) in port.net_ids.iter().enumerate() {
            let name = if multi { format!("{}[{}]", port.name, bit) } else { port.name.clone() };
            let Some(pos) = placement.port_positions.get(&name) else { continue };
            let mut cost = vec![0u64; n];
            if let Some(net) = nets.get(id) {
                for (cid, _) in net.driver.iter().chain(net.sinks.iter()) {
                    if let Some(c) = placement.cell_positions.get(cid) {
                        let lc = layer_of(c.y);
                        for (t, v) in cost.iter_mut().enumerate() {
                            *v += lc.abs_diff(t) as u64;
                        }
                    }
                }
            }
            cols.entry((pos.x, pos.z)).or_default().push((name, cost));
        }
    }
    let (mut before, mut after, mut moved) = (0u64, 0u64, 0usize);
    let mut keys: Vec<(i32, i32)> = cols.keys().copied().collect();
    keys.sort_unstable();
    for key in keys {
        let mut col = cols.remove(&key).unwrap();
        col.sort_by(|a, b| a.0.cmp(&b.0));
        // the layers this column holds, in the order of its ports
        let held: Vec<usize> = col.iter().map(|(nm, _)| layer_of(placement.port_positions[nm].y)).collect();
        before += col.iter().zip(&held).map(|((_, c), &t)| c[t]).sum::<u64>();
        // best assignment of the held layers to the ports: every order (at most 8!)
        let k = col.len();
        let mut perm: Vec<usize> = (0..k).collect();
        let mut best = (u64::MAX, perm.clone());
        let mut c = vec![0usize; k];
        let cost_of = |perm: &[usize]| -> u64 { perm.iter().enumerate().map(|(i, &j)| col[i].1[held[j]]).sum() };
        let first = cost_of(&perm);
        best = if first < best.0 { (first, perm.clone()) } else { best };
        // Heap's algorithm
        let mut i = 0;
        while i < k {
            if c[i] < i {
                if i % 2 == 0 {
                    perm.swap(0, i);
                } else {
                    perm.swap(c[i], i);
                }
                let v = cost_of(&perm);
                if v < best.0 {
                    best = (v, perm.clone());
                }
                c[i] += 1;
                i = 0;
            } else {
                c[i] = 0;
                i += 1;
            }
        }
        after += best.0;
        for (i, (nm, _)) in col.drain(..).enumerate() {
            let t = held[best.1[i]];
            let p = placement.port_positions.get_mut(&nm).unwrap();
            if layer_of(p.y) != t {
                moved += 1;
                p.y = t as i32 * TIER_PITCH;
            }
        }
    }
    log::info!("port layers: {} port bits moved within their columns, layers crossed to their cells {} -> {}", moved, before, after);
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
    /// free x segment of the row (rows are split around fixed macros)
    lo: i32,
    hi: i32,
}

/// Abacus legalization (Spindler et al.): cells sorted by x are inserted
/// into the row with minimum quadratic displacement; each row keeps
/// clusters of abutting cells whose x is the weighted optimum, clamped to
/// the row. Cell "width" includes the mandatory x-spacing, so abutting
/// clusters satisfy the spacing rule. Rows that cannot hold the cell
/// (capacity) are skipped, spilling to neighbouring rows.
fn abacus_legalize(
    state: &mut PlacementState,
    target: &[(f64, f64)],
    macros: &[usize],
    keep: &[Vec<[i32; 4]>],
) -> Result<Vec<Vec<usize>>> {
    let n = state.cells.len();
    let mut is_macro = vec![false; n];
    for &m in macros {
        is_macro[m] = true;
    }
    // row pitch from the standard cells only: a macro spans many rows
    let max_depth = (0..n).filter(|&i| !is_macro[i]).map(|i| state.cells[i].depth).max().unwrap_or(1);
    let pitch = max_depth + state.spacing_z;
    let nrows = row_count(state.max_z, max_depth, pitch);
    if nrows == 0 {
        return Err(AreaTooSmall("placement area has no legal rows".into()).into());
    }
    // stacked layers: row index r * tiers + t (the slot annealer's order).
    // A macro on layer t closes its riser strips in layer t and, for t >= 1
    // (body inside the stack), its whole footprint in layer t - 1.
    let tiers = state.tiers;
    let cap = state.max_x + state.spacing_x; // last cell needs no trailing spacing
    let sx = state.spacing_x;
    let sz = state.spacing_z;

    // Fixed macros: at their global-placement target, x clamped into the die
    // with one spacing of margin, z snapped to a row start (never row 0, so
    // the north-facing input pins keep a routing channel). Every row whose
    // band meets the macro (plus spacing) is split around it.
    //
    // Several macros: their whole footprints (body and riser strips) stay
    // apart by one spacing, tier macros included. A riser strip runs from
    // the pins at y 0 down to its own body, so it would pass through a
    // neighbour's body, and two bodies on the macro tiers would collide
    // (docs/multi_macro.md). Standard cells may still sit over any body.
    // The largest macro goes first; a macro that meets an earlier one moves
    // to the nearest free slot. With one macro this is the old rule exactly.
    // Macros inside the stack (layer >= 1) are a second plane: only macros of
    // the same plane have to stay apart (`macro_layers`).
    let mut blocked: Vec<Vec<(i32, i32)>> = vec![Vec::new(); nrows * tiers];
    let mut placed: Vec<(i32, i32, i32, i32, bool)> = Vec::new();
    let mut by_size: Vec<usize> = (0..macros.len()).collect();
    by_size.sort_by_key(|&mi| {
        let c = state.cells[macros[mi]];
        (std::cmp::Reverse(i64::from(c.width) * i64::from(c.depth)), mi)
    });
    for mi in by_size {
        let m = macros[mi];
        let c = state.cells[m];
        let (tx, tz) = target[m];
        let x_hi = (state.max_x - c.width - sx).max(sx);
        let mx = (tx.round() as i32).clamp(sx, x_hi);
        let max_r = ((state.max_z - c.depth - sz) / pitch).max(1);
        let mr = ((tz / f64::from(pitch)).round() as i32).clamp(1, max_r);
        let mz = mr * pitch;
        if mz + c.depth > state.max_z || mx + c.width > state.max_x {
            return Err(AreaTooSmall(format!("macro {} ({}x{}) does not fit the {}x{} die", m, c.width, c.depth, state.max_x, state.max_z)).into());
        }
        let layer = usize::from(state.tier[m]);
        let inside = layer >= 1;
        let clear = |x: i32, z: i32| {
            placed.iter().all(|&(ox, oz, ow, od, oin)| {
                oin != inside || !(x < ox + ow + sx && ox < x + c.width + sx && z < oz + od + sz && oz < z + c.depth + sz)
            })
        };
        let (mx, mz) = if clear(mx, mz) {
            (mx, mz)
        } else {
            // nearest free slot: x at the target, abutting an earlier macro
            // on either side, or at a die edge; any row
            let mut xs = vec![mx, sx, x_hi];
            for &(ox, _, ow, _, oin) in &placed {
                if oin == inside {
                    xs.push(ox - c.width - sx);
                    xs.push(ox + ow + sx);
                }
            }
            xs.retain(|&x| (sx..=x_hi).contains(&x));
            xs.sort_unstable();
            xs.dedup();
            let mut best: Option<(f64, i32, i32)> = None;
            for r in 1..=max_r {
                let z = r * pitch;
                if z + c.depth > state.max_z {
                    break;
                }
                for &x in xs.iter().filter(|&&x| clear(x, z)) {
                    let cost = (f64::from(x) - tx).powi(2) + (f64::from(z) - tz).powi(2);
                    if best.map_or(true, |(bc, _, _)| cost < bc) {
                        best = Some((cost, x, z));
                    }
                }
            }
            let Some((_, x, z)) = best else {
                return Err(AreaTooSmall(format!(
                    "no room for macro {} ({}x{}) beside the other macros in the {}x{} die",
                    m, c.width, c.depth, state.max_x, state.max_z
                ))
                .into());
            };
            log::info!("placement-init: macro {} moved from ({}, {}) to ({}, {}), clear of the other macros", m, mx, mz, x, z);
            (x, z)
        };
        placed.push((mx, mz, c.width, c.depth, inside));
        state.positions[m] = (mx, mz);
        let whole = [[0, 0, c.width - 1, c.depth - 1]];
        let mut close = |rects: &[[i32; 4]], t: usize| {
            for k in rects {
                let (x0, z0, x1, z1) = (mx + k[0], mz + k[1], mx + k[2] + 1, mz + k[3] + 1);
                for r in 0..nrows {
                    let rz = r as i32 * pitch;
                    if rz < z1 + sz && z0 - sz < rz + max_depth {
                        // left cells need x + width + sx <= x0; right cells x >= x1 + sx
                        blocked[r * tiers + t].push((x0, x1 + sx));
                    }
                }
            }
        };
        close(&keep[mi], layer);
        if inside {
            close(&whole, layer - 1);
        }
        log::info!(
            "placement-init: macro {} fixed at ({}, {}), {}x{}, rows closed over {:?}",
            m, mx, mz, c.width, c.depth, keep[mi]
        );
    }

    // free segments per row: [lo, hi); a cell of padded width w at x is
    // legal iff lo <= x and x + w <= hi
    let mut rows: Vec<RowState> = Vec::new();
    let mut segs_of_row: Vec<Vec<usize>> = vec![Vec::new(); nrows * tiers];
    for r in 0..nrows {
        for t in 0..tiers {
            let mut b = blocked[r * tiers + t].clone();
            b.sort();
            let mut lo = 0;
            for (a, e) in b.into_iter().chain(std::iter::once((cap, cap))) {
                if a > lo {
                    segs_of_row[r * tiers + t].push(rows.len());
                    rows.push(RowState { cells: Vec::new(), clusters: Vec::new(), used: 0, lo, hi: a });
                }
                lo = lo.max(e);
            }
        }
    }

    let mut order: Vec<usize> = (0..n).filter(|&i| !is_macro[i]).collect();
    order.sort_by(|&a, &b| target[a].0.partial_cmp(&target[b].0).unwrap().then(a.cmp(&b)));

    // x of the appended cell after collapse, without mutating the row
    let trial = |row: &RowState, tx: f64, w: i32| -> f64 {
        let mut cur = Cluster { x: tx, e: 1.0, q: tx, w, n: 1 };
        let mut j = row.clusters.len();
        let mut x;
        loop {
            x = (cur.q / cur.e).clamp(f64::from(row.lo), f64::from((row.hi - cur.w).max(row.lo)));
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
                for &si in &segs_of_row[r * tiers + usize::from(state.tier[ci])] {
                    let row = &rows[si];
                    if row.used + w > row.hi - row.lo {
                        continue;
                    }
                    let x = trial(row, tx, w);
                    let cost = (x - tx) * (x - tx) + dz * dz;
                    if best.map_or(true, |(_, bc)| cost < bc) {
                        best = Some((si, cost));
                    }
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
        let Some((si, _)) = best else {
            return Err(AreaTooSmall(format!("abacus: no row can hold cell {} (area too small)", ci)).into());
        };
        let row = &mut rows[si];
        row.cells.push(ci);
        row.used += w;
        let mut cur = Cluster { x: tx, e: 1.0, q: tx, w, n: 1 };
        loop {
            cur.x = (cur.q / cur.e).clamp(f64::from(row.lo), f64::from((row.hi - cur.w).max(row.lo)));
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

    let mut out = Vec::with_capacity(nrows * tiers);
    for (ri, segs) in segs_of_row.iter().enumerate() {
        let r = ri / tiers;
        let z = r as i32 * pitch;
        let mut all = Vec::new();
        for &si in segs {
            let row = &rows[si];
            let mut k = 0usize;
            for cl in &row.clusters {
                let mut x = (cl.x.round() as i32).max(row.lo);
                for _ in 0..cl.n {
                    let ci = row.cells[k];
                    state.positions[ci] = (x, z);
                    x += state.cells[ci].width + sx;
                    k += 1;
                }
            }
            // guard against rounding-induced overlap between clusters
            let mut cursor = row.lo;
            for &ci in &row.cells {
                let x = state.positions[ci].0.max(cursor);
                state.positions[ci] = (x, z);
                cursor = x + state.cells[ci].width + sx;
            }
            if cursor > row.hi {
                return Err(AreaTooSmall(format!("abacus: row {} segment [{}, {}) overfull after rounding", r, row.lo, row.hi)).into());
            }
            all.extend(row.cells.iter().copied());
        }
        out.push(all);
    }
    Ok(out)
}

/// Fixed macros must keep one spacing from every other cell: standard cells
/// from the keep-out, other macros from the whole footprint.
fn macros_clear(state: &PlacementState, macros: &[usize], keep: &[Vec<[i32; 4]>]) -> bool {
    for (k, &a) in macros.iter().enumerate() {
        for &b in &macros[k + 1..] {
            let ((ax, az), (bx, bz)) = (state.positions[a], state.positions[b]);
            let (ca, cb) = (state.cells[a], state.cells[b]);
            // under the stack / inside it: two planes
            if (state.tier[a] >= 1) == (state.tier[b] >= 1)
                && ax < bx + cb.width + state.spacing_x
                && bx < ax + ca.width + state.spacing_x
                && az < bz + cb.depth + state.spacing_z
                && bz < az + ca.depth + state.spacing_z
            {
                log::warn!("macro {} at ({}, {}) overlaps macro {} at ({}, {})", a, ax, az, b, bx, bz);
                return false;
            }
        }
    }
    for (mi, &m) in macros.iter().enumerate() {
        let (mx, mz) = state.positions[m];
        let ml = state.tier[m];
        let whole = [[0, 0, state.cells[m].width - 1, state.cells[m].depth - 1]];
        for (i, &(x, z)) in state.positions.iter().enumerate() {
            // stacked layers: the keep-out closes the macro's own layer, and
            // the whole footprint the layer below a macro inside the stack
            let rects: &[[i32; 4]] = if i == m {
                continue;
            } else if state.tier[i] == ml {
                &keep[mi]
            } else if ml >= 1 && state.tier[i] == ml - 1 {
                &whole
            } else {
                continue;
            };
            let c = state.cells[i];
            let hit = rects.iter().any(|k| {
                let (x0, z0, x1, z1) = (mx + k[0], mz + k[1], mx + k[2] + 1, mz + k[3] + 1);
                x < x1 + state.spacing_x && x0 < x + c.width + state.spacing_x
                    && z < z1 + state.spacing_z && z0 < z + c.depth + state.spacing_z
            });
            if hit && !macros.contains(&i) {
                log::warn!("cell {} at ({}, {}) overlaps macro {} at ({}, {})", i, x, z, m, mx, mz);
                return false;
            }
        }
    }
    true
}

/// O(n log n) legality check (rows are disjoint in z by construction, so
/// only bounds and same-row x spacing need checking).
fn placement_is_legal_fast(state: &PlacementState, macros: &[usize]) -> bool {
    let mut by_row: HashMap<(i32, u8), Vec<usize>> = HashMap::new();
    for (i, &(x, z)) in state.positions.iter().enumerate() {
        if macros.contains(&i) {
            let c = state.cells[i];
            if x < 0 || z < 0 || x + c.width > state.max_x || z + c.depth > state.max_z {
                return false;
            }
            continue;
        }
        let c = state.cells[i];
        if x < 0 || z < 0 || x + c.width > state.max_x || z + c.depth > state.max_z {
            log::warn!("cell {} out of bounds at ({}, {})", i, x, z);
            return false;
        }
        by_row.entry((z, state.tier[i])).or_default().push(i);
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
