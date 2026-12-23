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
    let classes = netlist_depth_classes(netlist, celllib);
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
        if !classes.is_empty() && !celllib.macros.contains_key(&c.cell_type) {
            // place.row_classes: the z the legalizer reserves for this cell
            // (its depth class + spacing); gpl's mass is (w + spacing) x pitch
            cj["pitch"] = json!(class_depth(&classes, def.depth) + sz);
        }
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
    let mut out = json!({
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
    });
    if !classes.is_empty() {
        out["row_classes"] = json!(classes);
    }
    Ok(out)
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
    // place.row_classes: the row depth classes (empty = one row pitch)
    let classes = netlist_depth_classes(netlist, celllib);
    let rows = abacus_legalize(&mut state, &target, &macros, &keep, &classes)?;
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
    if refine_temp > 0.0 && row_classes() {
        bail!("--refine-temp > 0 is not supported with place.row_classes (the slot annealer assumes one row pitch)");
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

/// Rows of one layer, north to south: north edge z and depth of each.
#[derive(Clone, Default)]
struct RowPlan {
    z: Vec<i32>,
    depth: Vec<i32>,
}

/// `place.row_classes`: the rows of one layer, one depth class per row.
/// `demand[k]` = (target z, padded width) of the layer's cells of class k.
///
/// Every class gets the rows that hold its cells at one common fill (the
/// die's own utilisation when the rounding allows, never above 97%: macro
/// strips and the legalizer's rounding take the rest). The cells of a class,
/// in z order, are cut into equal shares, one per row, and each row wants to
/// sit at the mean target z of its share. All rows are then put in that
/// order along z without overlap at the least squared displacement (the
/// Abacus cluster rule in one dimension, weighted by the rows' cells). So the
/// rows of a class lie where its cells are, and a cell finds a row of its
/// class near its target.
fn plan_class_rows(classes: &[i32], demand: &mut [Vec<(f64, i32)>], cap: i32, max_z: i32, sz: i32) -> Result<RowPlan> {
    let k = classes.len();
    let pitch: Vec<i64> = classes.iter().map(|&c| i64::from(c + sz)).collect();
    let total: Vec<i64> = demand.iter().map(|d| d.iter().map(|&(_, w)| i64::from(w)).sum()).collect();
    for d in demand.iter_mut() {
        d.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    }
    // a row at z needs z + depth <= max_z: the pitches may sum to max_z + sz
    let usable = i64::from(max_z + sz);
    let mass: i64 = (0..k).map(|i| total[i] * pitch[i]).sum();
    let mut fill = (mass as f64 / (f64::from(cap) * usable as f64)).clamp(0.05, 0.97);
    let nrow: Vec<i64> = loop {
        let n: Vec<i64> = total.iter().map(|&t| (t as f64 / (f64::from(cap) * fill)).ceil() as i64).collect();
        if (0..k).map(|i| n[i] * pitch[i]).sum::<i64>() <= usable {
            break n;
        }
        if fill >= 0.97 {
            return Err(AreaTooSmall("the rows of the depth classes do not fit the die".into()).into());
        }
        fill = (fill + 0.01).min(0.97);
    };
    // (wanted z, class, weight) of every row
    let mut rows: Vec<(f64, usize, f64)> = Vec::new();
    for i in 0..k {
        let share = total[i] as f64 / nrow[i].max(1) as f64;
        let (mut acc, mut j, mut last) = (0f64, 0usize, 0f64);
        for r in 0..nrow[i] {
            let hi = share * (r + 1) as f64;
            let (mut sw, mut swz) = (0f64, 0f64);
            while j < demand[i].len() && (r == nrow[i] - 1 || acc + f64::from(demand[i][j].1) / 2.0 <= hi) {
                let (tz, w) = demand[i][j];
                sw += f64::from(w);
                swz += f64::from(w) * tz;
                acc += f64::from(w);
                j += 1;
            }
            if sw > 0.0 {
                last = swz / sw;
            }
            rows.push((last, i, sw.max(1.0)));
        }
    }
    rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap().then(a.1.cmp(&b.1)));
    // clusters of abutting rows: z of the first, weight, weighted sum, height, first row
    let mut cl: Vec<(f64, f64, f64, i64, usize)> = Vec::new();
    for (ri, &(want, i, wgt)) in rows.iter().enumerate() {
        let mut cur = (0f64, wgt, wgt * want, pitch[i], ri);
        loop {
            cur.0 = (cur.2 / cur.1).clamp(0.0, (usable - cur.3).max(0) as f64);
            match cl.last().copied() {
                Some(p) if p.0 + p.3 as f64 > cur.0 => {
                    cl.pop();
                    cur = (p.0, p.1 + cur.1, p.2 + cur.2 - cur.1 * p.3 as f64, p.3 + cur.3, p.4);
                }
                _ => break,
            }
        }
        cl.push(cur);
    }
    let mut plan = RowPlan::default();
    let mut cursor = 0i64;
    for (ci, c) in cl.iter().enumerate() {
        let end = cl.get(ci + 1).map_or(rows.len(), |n| n.4);
        let mut z = (c.0.round() as i64).max(cursor);
        for &(_, i, _) in &rows[c.4..end] {
            plan.z.push(z as i32);
            plan.depth.push(classes[i]);
            z += pitch[i];
        }
        cursor = z;
    }
    if cursor > usable {
        return Err(AreaTooSmall("the rows of the depth classes do not fit the die".into()).into());
    }
    Ok(plan)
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
    classes: &[i32],
) -> Result<Vec<Vec<usize>>> {
    let n = state.cells.len();
    let mut is_macro = vec![false; n];
    for &m in macros {
        is_macro[m] = true;
    }
    // row pitch from the standard cells only: a macro spans many rows
    let max_depth = (0..n).filter(|&i| !is_macro[i]).map(|i| state.cells[i].depth).max().unwrap_or(1);
    let pitch = max_depth + state.spacing_z;
    // stacked layers: row index r * tiers + t (the slot annealer's order).
    // A macro on layer t closes its riser strips in layer t and, for t >= 1
    // (body inside the stack), its whole footprint in layer t - 1.
    let tiers = state.tiers;
    let cap = state.max_x + state.spacing_x; // last cell needs no trailing spacing
    let sx = state.spacing_x;
    let sz = state.spacing_z;
    // The rows of each layer. One pitch (the deepest standard cell) for all,
    // or with place.row_classes one depth class per row, planned per layer
    // from where its cells are (`plan_class_rows`); a cell then goes to a row
    // of its own class.
    let uniform = classes.is_empty();
    let uniform_plan = || {
        let nr = row_count(state.max_z, max_depth, pitch);
        RowPlan { z: (0..nr as i32).map(|r| r * pitch).collect(), depth: vec![max_depth; nr] }
    };
    let mut plans: Vec<RowPlan> = Vec::with_capacity(tiers);
    for t in 0..tiers {
        if uniform {
            plans.push(uniform_plan());
            continue;
        }
        let mut demand: Vec<Vec<(f64, i32)>> = vec![Vec::new(); classes.len()];
        for i in (0..n).filter(|&i| !is_macro[i] && usize::from(state.tier[i]) == t) {
            let k = classes.iter().position(|&c| c >= state.cells[i].depth).unwrap();
            demand[k].push((target[i].1, state.cells[i].width + sx));
        }
        let p = plan_class_rows(&classes, &mut demand, cap, state.max_z, sz)?;
        // a layer without standard cells keeps plain rows (macros snap to them)
        plans.push(if p.z.is_empty() { uniform_plan() } else { p });
    }
    if !uniform {
        for (t, p) in plans.iter().enumerate() {
            let per: Vec<String> =
                classes.iter().map(|&c| format!("{} x depth {}", p.depth.iter().filter(|&&d| d == c).count(), c)).collect();
            log::info!("placement-init: layer {} rows by depth class: {} ({} rows)", t, per.join(", "), p.z.len());
        }
    }
    let nrows = plans.iter().map(|p| p.z.len()).max().unwrap_or(0);
    if nrows == 0 {
        return Err(AreaTooSmall("placement area has no legal rows".into()).into());
    }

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
    //
    // Where the macros of a plane overlap at their targets there are two
    // rules (`place.macro_legal`). The slot search (`macro_pack::slots`, the
    // default): the largest macro first, a macro that meets an earlier one
    // moves to the nearest free slot; the first macros then decide where the
    // room is and a later one can find none in a die that holds them all, and
    // the die grows. The packing (`macro_pack::Plane::pack`): every macro
    // gives way a little, under the arrangement the placer left. `auto`: the
    // packing in the stack, and on one layer the slot search with the packing
    // where it finds no room.
    let mut blocked: Vec<Vec<(i32, i32)>> = vec![Vec::new(); nrows * tiers];
    let mut by_size: Vec<usize> = (0..macros.len()).collect();
    by_size.sort_by_key(|&mi| {
        let c = state.cells[macros[mi]];
        (std::cmp::Reverse(i64::from(c.width) * i64::from(c.depth)), mi)
    });
    let rule = crate::config::get().place.macro_legal;
    let pack_first = match rule {
        crate::config::MacroLegal::Pack => true,
        crate::config::MacroLegal::Slots => false,
        crate::config::MacroLegal::Auto => tiers > 1,
    };
    let mut at: Vec<(i32, i32)> = vec![(0, 0); macros.len()];
    let mut near: Vec<(i32, i32)> = vec![(0, 0); macros.len()];
    for inside in [false, true] {
        // the plane's macros, the largest first (the slot search's order)
        let members: Vec<usize> = by_size.iter().copied().filter(|&mi| (state.tier[macros[mi]] >= 1) == inside).collect();
        let mut items: Vec<macro_pack::Item> = Vec::with_capacity(members.len());
        for &mi in &members {
            let m = macros[mi];
            let c = state.cells[m];
            let (tx, tz) = target[m];
            let x_hi = (state.max_x - c.width - sx).max(sx);
            let mx = (tx.round() as i32).clamp(sx, x_hi);
            let layer = usize::from(state.tier[m]);
            // the row starts the macro may take, north to south, and the one
            // nearest its target
            let (row_zs, mz): (Vec<i32>, i32) = if uniform {
                let max_r = ((state.max_z - c.depth - sz) / pitch).max(1);
                let mr = ((tz / f64::from(pitch)).round() as i32).clamp(1, max_r);
                ((1..=max_r).map(|r| r * pitch).collect(), mr * pitch)
            } else {
                let v: Vec<i32> =
                    plans[layer].z.iter().skip(1).copied().filter(|&z| z + c.depth + sz <= state.max_z).collect();
                let near = v
                    .iter()
                    .copied()
                    .min_by(|a, b| (f64::from(*a) - tz).abs().partial_cmp(&(f64::from(*b) - tz).abs()).unwrap());
                let Some(near) = near else {
                    return Err(AreaTooSmall(format!("macro {} ({}x{}) does not fit the {}x{} die", m, c.width, c.depth, state.max_x, state.max_z)).into());
                };
                (v, near)
            };
            if mz + c.depth > state.max_z || mx + c.width > state.max_x {
                return Err(AreaTooSmall(format!("macro {} ({}x{}) does not fit the {}x{} die", m, c.width, c.depth, state.max_x, state.max_z)).into());
            }
            near[mi] = (mx, mz);
            let zs = row_zs.into_iter().filter(|&z| z + c.depth <= state.max_z).collect();
            items.push(macro_pack::Item { w: c.width, d: c.depth, tx, tz, near: (mx, mz), xlo: sx, xhi: x_hi, zs });
        }
        if members.is_empty() {
            continue;
        }
        let mut plane = macro_pack::Plane::new(items, sx, sz);
        let no_room = |i: usize| {
            let c = state.cells[macros[members[i]]];
            AreaTooSmall(format!(
                "no room for macro {} ({}x{}) beside the other macros in the {}x{} die",
                macros[members[i]], c.width, c.depth, state.max_x, state.max_z
            ))
        };
        let which = if inside { "inside" } else { "under" };
        let packed = |plane: &mut macro_pack::Plane| {
            let (got, how) = plane.pack()?;
            if how != "at the targets" {
                let d: Vec<i32> =
                    (0..got.len()).map(|i| (got[i].0 - near[members[i]].0).abs() + (got[i].1 - near[members[i]].1).abs()).collect();
                log::info!(
                    "placement-init: macro packing, {} macros {} the stack: {}; {} moved, {} blocks in all, {} at most",
                    got.len(), which, how, d.iter().filter(|&&v| v > 0).count(), d.iter().sum::<i32>(), d.iter().max().unwrap()
                );
            }
            Some(got)
        };
        let got = match (pack_first, macro_pack::slots(&plane)) {
            (false, Ok(got)) => got,
            (false, Err(i)) if rule == crate::config::MacroLegal::Slots => return Err(no_room(i).into()),
            (_, sl) => match packed(&mut plane) {
                Some(got) => {
                    if let (false, Err(i)) = (pack_first, &sl) {
                        let c = state.cells[macros[members[*i]]];
                        log::info!(
                            "placement-init: the slot search found no room for macro {} ({}x{}); the macros {} the stack are packed instead",
                            macros[members[*i]], c.width, c.depth, which
                        );
                    }
                    got
                }
                None => return Err(no_room(sl.err().unwrap_or(0)).into()),
            },
        };
        for (i, &mi) in members.iter().enumerate() {
            at[mi] = got[i];
        }
    }
    for mi in by_size {
        let m = macros[mi];
        let c = state.cells[m];
        let layer = usize::from(state.tier[m]);
        let inside = layer >= 1;
        let (mx, mz) = at[mi];
        if at[mi] != near[mi] {
            log::info!(
                "placement-init: macro {} moved from ({}, {}) to ({}, {}), clear of the other macros",
                m, near[mi].0, near[mi].1, mx, mz
            );
        }
        state.positions[m] = (mx, mz);
        let whole = [[0, 0, c.width - 1, c.depth - 1]];
        let mut close = |rects: &[[i32; 4]], t: usize| {
            for k in rects {
                let (x0, z0, x1, z1) = (mx + k[0], mz + k[1], mx + k[2] + 1, mz + k[3] + 1);
                for r in 0..plans[t].z.len() {
                    let (rz, rd) = (plans[t].z[r], plans[t].depth[r]);
                    if rz < z1 + sz && z0 - sz < rz + rd {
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
            if r >= plans[t].z.len() {
                continue;
            }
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

    let mut spilled = 0usize;
    for &ci in &order {
        let cell = state.cells[ci];
        let w = cell.width + sx;
        let (tx, tz) = target[ci];
        let t = usize::from(state.tier[ci]);
        let pl = &plans[t];
        let nr = pl.z.len() as i64;
        let r0 = if uniform {
            ((tz / f64::from(pitch)).round() as i64).clamp(0, nr - 1) as usize
        } else {
            // the row nearest in z, whatever its class
            let j = pl.z.partition_point(|&z| f64::from(z) < tz);
            if j == 0 {
                0
            } else if j >= pl.z.len() {
                pl.z.len() - 1
            } else if tz - f64::from(pl.z[j - 1]) <= f64::from(pl.z[j]) - tz {
                j - 1
            } else {
                j
            }
        };
        let own = class_depth(&classes, cell.depth);
        let mut best: Option<(usize, f64)> = None;
        // place.row_classes: the rows of the cell's own class first; a deeper
        // row only when none of those has room
        for strict in [true, false] {
            let mut d = 0usize;
            loop {
                let mut any = false;
                for &sgn in &[-1i64, 1] {
                    if d == 0 && sgn == 1 {
                        continue;
                    }
                    let r = r0 as i64 + sgn * d as i64;
                    if r < 0 || r >= nr {
                        continue;
                    }
                    any = true;
                    let r = r as usize;
                    let dz = (f64::from(pl.z[r]) - tz).abs();
                    if let Some((_, bc)) = best {
                        if dz * dz >= bc {
                            continue;
                        }
                    }
                    if !uniform && (if strict { pl.depth[r] != own } else { pl.depth[r] < cell.depth }) {
                        continue;
                    }
                    for &si in &segs_of_row[r * tiers + t] {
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
                    let dzmin = if uniform {
                        (d as f64 - 1.0) * f64::from(pitch)
                    } else {
                        // the nearer of the two rows d away (rows are sorted by z)
                        [r0 as i64 - d as i64, r0 as i64 + d as i64]
                            .iter()
                            .filter(|&&r| r >= 0 && r < nr)
                            .map(|&r| (f64::from(pl.z[r as usize]) - tz).abs())
                            .fold(f64::INFINITY, f64::min)
                    };
                    if dzmin * dzmin >= bc {
                        break;
                    }
                }
            }
            if uniform || best.is_some() {
                break;
            }
            if strict {
                spilled += 1;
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
        // (a layer with fewer rows has no segments at this index)
        let z = plans[ri % tiers].z.get(r).copied().unwrap_or(0);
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
    let std: Vec<usize> = (0..n).filter(|&i| !is_macro[i]).collect();
    let mean = |f: &dyn Fn(usize) -> f64| std.iter().map(|&i| f(i)).sum::<f64>() / std.len().max(1) as f64;
    let dz = |i: usize| (f64::from(state.positions[i].1) - target[i].1).abs();
    log::info!(
        "placement-init: legalizer moved the cells {:.1} in x and {:.1} in z on average (z max {:.0}){}",
        mean(&|i| (f64::from(state.positions[i].0) - target[i].0).abs()),
        mean(&dz),
        std.iter().map(|&i| dz(i)).fold(0.0, f64::max),
        if spilled > 0 { format!("; {} cells in a row of a deeper class", spilled) } else { String::new() }
    );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_classes_join_one_block_apart() {
        assert_eq!(depth_classes([4, 7, 14, 7, 4].into_iter()), vec![4, 7, 14]);
        // the comparator MUX (8) and the 7-deep cells share rows of 8
        assert_eq!(depth_classes([4, 7, 8, 10].into_iter()), vec![4, 8, 10]);
        assert_eq!(class_depth(&[4, 8, 10], 7), 8);
        assert_eq!(class_depth(&[4, 8, 10], 4), 4);
        assert_eq!(class_depth(&[4, 8, 10], 10), 10);
    }

    #[test]
    fn class_rows_lie_where_the_cells_are() {
        // shallow cells everywhere, deep cells only in the south half
        let classes = [4, 14];
        let mut demand: Vec<Vec<(f64, i32)>> = vec![Vec::new(), Vec::new()];
        for i in 0..400 {
            demand[0].push((f64::from(i), 11));
        }
        for i in 0..40 {
            demand[1].push((200.0 + f64::from(i) * 5.0, 17));
        }
        let (cap, max_z, sz) = (208, 400, 8);
        let p = plan_class_rows(&classes, &mut demand, cap, max_z, sz).unwrap();
        for r in 0..p.z.len() {
            assert!(p.z[r] >= 0 && p.z[r] + p.depth[r] <= max_z, "row {} outside the die", r);
            if r > 0 {
                assert!(p.z[r] >= p.z[r - 1] + p.depth[r - 1] + sz, "rows {} and {} too close", r - 1, r);
            }
        }
        // every class can hold its cells
        for (k, &c) in classes.iter().enumerate() {
            let rows = p.depth.iter().filter(|&&d| d == c).count() as i32;
            let width: i32 = demand[k].iter().map(|d| d.1).sum();
            assert!(rows * cap >= width, "class {}: {} rows for {} blocks of cells", c, rows, width);
        }
        // the deep rows are in the south half, the shallow rows over the whole die
        let deep: Vec<i32> = p.z.iter().zip(&p.depth).filter(|(_, &d)| d == 14).map(|(&z, _)| z).collect();
        assert!(deep.iter().all(|&z| z >= 150), "deep rows at {:?}", deep);
        let shallow: Vec<i32> = p.z.iter().zip(&p.depth).filter(|(_, &d)| d == 4).map(|(&z, _)| z).collect();
        assert!(shallow[0] < 30 && *shallow.last().unwrap() > 330, "shallow rows at {:?}", shallow);
        // a die too small for the rows is an error (the caller grows it)
        assert!(plan_class_rows(&classes, &mut demand, cap, 200, sz).is_err());
    }

    #[test]
    fn row_classes_legalize_a_netlist() {
        let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string("examples/tinycpu_seq_synth.json").unwrap()).unwrap();
        let lib = CellLibrary::for_netlist(&nl);
        let cfg = PlacerConfig::default();
        let placement = place(&nl, &lib, &cfg).unwrap();
        let mut state = PlacementState::build(&nl, &lib, &placement, &cfg).unwrap();
        let n = state.cells.len();
        let mut rng = SimpleRng::new(7);
        let target: Vec<(f64, f64)> = (0..n)
            .map(|_| (rng.next_f64() * f64::from(state.max_x - 20), rng.next_f64() * f64::from(state.max_z - 20)))
            .collect();
        let classes = depth_classes(state.cells.iter().map(|c| c.depth));
        assert!(classes.len() >= 2, "the test needs cells of several depths: {:?}", classes);
        abacus_legalize(&mut state, &target, &[], &[], &classes).unwrap();
        assert!(placement_is_legal_fast(&state, &[]));
        // a row holds one depth class, and rows keep spacing_z whatever their depth
        let mut rows: std::collections::BTreeMap<i32, Vec<i32>> = std::collections::BTreeMap::new();
        for (i, &(_, z)) in state.positions.iter().enumerate() {
            rows.entry(z).or_default().push(class_depth(&classes, state.cells[i].depth));
        }
        let rows: Vec<(i32, Vec<i32>)> = rows.into_iter().collect();
        for (z, c) in &rows {
            assert!(c.iter().all(|&d| d == c[0]), "row at z {} mixes classes {:?}", z, c);
        }
        for w in rows.windows(2) {
            assert!(w[1].0 >= w[0].0 + w[0].1[0] + state.spacing_z, "rows at z {} and {} too close", w[0].0, w[1].0);
        }
        assert!(rows.len() >= 2);
        // without classes: one pitch, as before
        let mut plain = PlacementState::build(&nl, &lib, &placement, &cfg).unwrap();
        abacus_legalize(&mut plain, &target, &[], &[], &[]).unwrap();
        let pitch = plain.cells.iter().map(|c| c.depth).max().unwrap() + plain.spacing_z;
        assert!(plain.positions.iter().all(|&(_, z)| z % pitch == 0));
    }
}
