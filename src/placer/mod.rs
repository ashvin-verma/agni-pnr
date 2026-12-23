use std::collections::{BTreeMap, HashMap};

use anyhow::{bail, Result};

use crate::celllib::{CellDef, CellLibrary, Pos3};
use crate::netlist::{CellId, Netlist};

mod import;
pub mod macro_pack;
pub use import::{export_problem, place_from_init};

const MIN_CELL_SPACING: i32 = 2;
const DETAIL_PASSES: usize = 3;
/// Spacing between top-level port bits on the I/O row. Wider than cell
/// spacing: every port net funnels through this one row, and pitch is
/// the row's routing capacity.
fn port_pitch() -> i32 {
    crate::config::get().place.port_pitch
}
const TOP_LEVEL_PORT_CELL_ID: CellId = u32::MAX;

/// z coordinate of the top-level port row. Must leave enough corridor to
/// the first cell row (z=0) that port pin-access stubs (z±1) and cell pin
/// stubs (z±1) can never sit within cardinal isolation distance of each
/// other.
pub const PORT_ROW_Z: i32 = -5;

/// Vertical pitch between stacked logic layers (`AGNI_3D=1`). One layer uses
/// y -4..7 (supports at -4, wires up to `routing_layers` - 1 = 7), so layer 1
/// at +12 uses 8..19 and the two share no block: the closest pair is a
/// layer-0 wire at 7 under a layer-1 support at 8 under a layer-1 wire at 9
/// (wire / solid / wire, isolated in MCHPRS: `prim_tests::stack_pitch`).
pub const TIER_PITCH: i32 = 12;

/// Number of stacked logic layers: 2 with `AGNI_3D=1`, else 1.
pub fn tiers() -> usize {
    crate::config::get().place.layers as usize
}

/// Stacked layers: (cells per layer, nets with endpoints on more than one
/// layer, top-level ports included).
pub fn layer_stats(netlist: &Netlist, placement: &Placement) -> (Vec<usize>, usize) {
    let layer = |id: &CellId| {
        placement.cell_positions.get(id).map_or(0, |p| (p.y / TIER_PITCH).max(0) as usize)
    };
    let mut per = vec![0usize; 1];
    for c in &netlist.cells {
        let t = layer(&c.id);
        if per.len() <= t {
            per.resize(t + 1, 0);
        }
        per[t] += 1;
    }
    let crossing = netlist
        .nets
        .iter()
        .filter(|n| {
            let mut m = 0u32;
            for (id, name) in n.driver.iter().chain(n.sinks.iter()) {
                m |= 1u32
                    << if *id == TOP_LEVEL_PORT_CELL_ID {
                        placement.port_positions.get(name).map_or(0, |p| (p.y / TIER_PITCH).max(0) as usize)
                    } else {
                        layer(id)
                    };
            }
            m.count_ones() > 1
        })
        .count();
    (per, crossing)
}

/// Placement-time cost (blocks) of a net spanning both layers: a 12-level
/// staircase plus about two repeaters' worth of wire.
const VIA_COST: i32 = 24;

#[derive(Debug, Clone)]
pub struct Placement {
    pub cell_positions: HashMap<CellId, Pos3>,
    pub port_positions: HashMap<String, Pos3>,
    pub probe_positions: Vec<(String, Pos3)>,
    /// port bits whose pad `place.pads` pinned (docs/pads.md) -> what the pad is
    pub pinned: HashMap<String, PinnedPad>,
}

/// A pad pinned by `place.pads` (docs/pads.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinnedPad {
    /// an input pad (a lever in the world): keeps the escape lane of a
    /// port-row pad (x, z-2..z+1), and nothing is routed above it
    Input,
    /// an output pad: reserves itself and its support block only, so pads can
    /// stand close together (the lamps of a display), and nothing is routed
    /// above pad level within `place.pad_clearance` of it
    Output,
}

impl Placement {
    /// Open sky of the pinned pads: column (x, z) -> pad level y. Nothing is
    /// routed above that level in the column (the router closes it, DRC.PAD.1
    /// checks it). `r` is `place.pad_clearance`: the columns within r of an
    /// output pad; an input pad has only its own column.
    pub fn open_sky(&self, r: i32) -> std::collections::BTreeMap<(i32, i32), i32> {
        let mut sky = std::collections::BTreeMap::new();
        for (name, kind) in &self.pinned {
            let Some(p) = self.port_positions.get(name) else { continue };
            let r = if *kind == PinnedPad::Output { r.max(0) } else { 0 };
            for dz in -r..=r {
                for dx in -r..=r {
                    let e = sky.entry((p.x + dx, p.z + dz)).or_insert(p.y);
                    *e = (*e).min(p.y);
                }
            }
        }
        sky
    }
}

/// `place.pads` resolved once per process: port bit -> (x, z). Empty = every
/// pad on the port row. The file was read and parsed when the configuration
/// was resolved (`Config::validate`); names and positions are checked against
/// the netlist in `pin_pads`.
pub fn pinned_pads() -> &'static BTreeMap<String, (i32, i32)> {
    static P: std::sync::OnceLock<BTreeMap<String, (i32, i32)>> = std::sync::OnceLock::new();
    P.get_or_init(|| match &crate::config::get().place.pads {
        None => BTreeMap::new(),
        Some(p) => p.load().unwrap_or_else(|e| panic!("{:#}", e)),
    })
}

/// Endpoint name of bit `bit` of a top-level port ("name[i]" for a bus).
fn port_bit_name(port: &crate::netlist::Port, bit: usize) -> String {
    if port.net_ids.len() > 1 {
        format!("{}[{}]", port.name, bit)
    } else {
        port.name.clone()
    }
}

/// Port bits that stay on the port row (all of them without `place.pads`).
fn row_port_bits(netlist: &Netlist, pads: &BTreeMap<String, (i32, i32)>) -> i64 {
    let all: i64 = netlist.ports.iter().map(|p| p.net_ids.len().max(1) as i64).sum();
    if pads.is_empty() {
        return all;
    }
    let pinned = netlist
        .ports
        .iter()
        .flat_map(|p| (0..p.net_ids.len().max(1)).map(move |b| port_bit_name(p, b)))
        .filter(|n| pads.contains_key(n))
        .count() as i64;
    all - pinned
}

/// Apply `place.pads`: check the pinned pads against the netlist, each other
/// and the pads left on the port row, then put them into `ports` (layer 0).
/// Returns the pinned port bits that have a pad.
///
/// What a pad reserves (`router::pin_claim_cells`): a port-row pad and a pinned
/// input pad keep the lane x, z-2..z+1; a pinned output pad keeps only itself.
///
/// Rules (docs/pads.md), all errors:
/// - the key is a port bit of the netlist;
/// - z <= `PORT_ROW_Z` (on or north of the port row; the cells are south of it);
/// - no two pads on one block;
/// - what two pads of different nets reserve never touches (same block or flat
///   neighbours): their dust would join, their supports (the lamps) would
///   touch, or one would stand in the other's lane. Pads of one net (several
///   output ports on one signal) may touch;
/// - with stacked layers, the open sky of a pinned pad does not reach the lane
///   of a port-row pad of an upper layer;
/// - the open sky of a pinned output pad (`clearance`: `place.pad_clearance`)
///   ends north of the first cell row (z + clearance < 0);
/// - every pad can be reached: a wire keeps one block away from what the pads
///   of other nets reserve, so a pad (with the pads of its net that touch it)
///   needs a block next to it that is free of them, and a second one behind
///   that (the room to step down below pad level).
///
/// A constant output bit reaches this function only when the netlist was not
/// read with `place.pads` set (`netlist::tie_constant_pads` gives a pinned
/// constant a driven net): it has no pad, which is logged.
fn pin_pads(
    netlist: &Netlist,
    pads: &BTreeMap<String, (i32, i32)>,
    ports: &mut HashMap<String, Pos3>,
    clearance: i32,
) -> Result<HashMap<String, PinnedPad>> {
    let mut pinned = HashMap::new();
    if pads.is_empty() {
        return Ok(pinned);
    }
    use crate::netlist::{PortDir, CONST0_NET, CONST1_NET};
    // port bit -> (net, is input); net None: a bit without a net
    let mut bit_of: HashMap<String, (Option<crate::netlist::NetId>, bool)> = HashMap::new();
    for port in &netlist.ports {
        for bit in 0..port.net_ids.len().max(1) {
            bit_of.insert(
                port_bit_name(port, bit),
                (port.net_ids.get(bit).copied(), port.direction == PortDir::Input),
            );
        }
    }
    for (name, &(x, z)) in pads {
        if !bit_of.contains_key(name) {
            let mut known: Vec<&String> = bit_of.keys().collect();
            known.sort();
            bail!(
                "place.pads: '{}' is not a port bit of {} (port bits: {})",
                name,
                netlist.top_module,
                known.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" ")
            );
        }
        if z > PORT_ROW_Z {
            bail!(
                "place.pads: '{}' at ({}, {}): z must be <= {} (on or north of the port row; the cells start at z 0)",
                name, x, z, PORT_ROW_Z
            );
        }
    }
    let is_const = |n: Option<crate::netlist::NetId>| n == Some(CONST0_NET) || n == Some(CONST1_NET);
    struct Pad {
        name: String,
        x: i32,
        z: i32,
        net: Option<crate::netlist::NetId>,
        pinned: bool,
        /// keeps the lane x, z-2..z+1 (a port-row pad, a pinned input)
        lane: bool,
    }
    impl Pad {
        fn cells(&self) -> Vec<(i32, i32)> {
            if self.lane {
                (-2..=1).map(|d| (self.x, self.z + d)).collect()
            } else {
                vec![(self.x, self.z)]
            }
        }
        fn what(&self) -> String {
            let kind = match (self.pinned, self.lane) {
                (false, _) => "port-row pad",
                (true, true) => "input pad",
                (true, false) => "output pad",
            };
            format!("{} '{}' at ({}, {})", kind, self.name, self.x, self.z)
        }
    }
    // every pad on layer 0 that will exist, and the port-row pads of the upper
    // layers (place.layers > 1)
    let mut all: Vec<Pad> = Vec::new();
    let mut upper: Vec<(String, i32, i32)> = Vec::new();
    for (name, pos) in ports.iter() {
        let net = bit_of.get(name).and_then(|b| b.0);
        if is_const(net) {
            continue;
        }
        if pos.y == 0 {
            all.push(Pad { name: name.clone(), x: pos.x, z: pos.z, net, pinned: false, lane: true });
        } else {
            upper.push((name.clone(), pos.x, pos.z));
        }
    }
    for (name, &(x, z)) in pads {
        let (net, input) = bit_of[name];
        if is_const(net) {
            log::warn!(
                "place.pads: '{}' is a constant output of a netlist read without place.pads: it has no pad (and no lamp)",
                name
            );
            continue;
        }
        all.push(Pad { name: name.clone(), x, z, net, pinned: true, lane: input });
    }
    all.sort_by(|a, b| (&a.name, a.pinned).cmp(&(&b.name, b.pinned)));
    upper.sort();
    for (i, a) in all.iter().enumerate() {
        for b in &all[i + 1..] {
            if !a.pinned && !b.pinned {
                continue; // two port-row pads: the row's own pitch
            }
            if (a.x, a.z) == (b.x, b.z) {
                bail!("place.pads: '{}' and '{}' are both at ({}, {})", a.name, b.name, a.x, a.z);
            }
            if a.net.is_some() && a.net == b.net {
                continue; // one net: the pads may touch
            }
            let cb = b.cells();
            let touch = a
                .cells()
                .iter()
                .any(|p| cb.iter().any(|q| (p.0 - q.0).abs() + (p.1 - q.1).abs() <= 1));
            if touch {
                bail!(
                    "place.pads: {} and {} are on different nets and too close: an input pad and a port-row pad keep z-2..z+1 of their column, an output pad its own block, and these must not touch (leave a block between them, or a diagonal)",
                    a.what(),
                    b.what()
                );
            }
        }
    }
    // every pad can be reached
    {
        let same = |i: usize, j: usize| i == j || (all[i].net.is_some() && all[i].net == all[j].net);
        let mut owners: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, a) in all.iter().enumerate() {
            for c in a.cells() {
                owners.entry(c).or_default().push(i);
            }
        }
        const N4: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        // a block the net of pad i may use: not reserved, not next to a block another net reserved
        let open = |c: (i32, i32), i: usize| {
            !owners.contains_key(&c)
                && N4.iter().all(|d| {
                    owners.get(&(c.0 + d.0, c.1 + d.1)).map_or(true, |o| o.iter().all(|&j| same(i, j)))
                })
        };
        let mut grouped = vec![false; all.len()];
        for i in 0..all.len() {
            if grouped[i] {
                continue;
            }
            // pad i and the pads of its net whose reservations touch, one after the other
            grouped[i] = true;
            let mut group = 1usize;
            let mut cells = all[i].cells();
            let mut k = 0;
            while k < cells.len() {
                let c = cells[k];
                k += 1;
                for d in N4 {
                    let Some(o) = owners.get(&(c.0 + d.0, c.1 + d.1)) else { continue };
                    for &j in o {
                        if !grouped[j] && same(i, j) {
                            grouped[j] = true;
                            group += 1;
                            cells.extend(all[j].cells());
                        }
                    }
                }
            }
            let reach = cells.iter().any(|c| {
                N4.iter().any(|d| {
                    let c0 = (c.0 + d.0, c.1 + d.1);
                    open(c0, i) && N4.iter().any(|e| open((c0.0 + e.0, c0.1 + e.1), i))
                })
            });
            if !reach {
                bail!(
                    "place.pads: {}{} cannot be reached: a wire keeps one block away from the pads of other nets, and no block next to it is free of them with a second free block behind it. Leave three free blocks between it and the pads of other nets on one side",
                    all[i].what(),
                    if group > 1 { format!(" (with the {} pads of its net that touch it)", group - 1) } else { String::new() }
                );
            }
        }
    }
    let r = clearance.max(0);
    for pin in all.iter().filter(|a| a.pinned) {
        let r = if pin.lane { 0 } else { r };
        if pin.z + r >= 0 {
            bail!(
                "place.pads: {}: its open sky (place.pad_clearance {}) reaches the cell rows, which start at z 0: put it at z <= {} or lower place.pad_clearance",
                pin.what(),
                r,
                -1 - r
            );
        }
        for up in &upper {
            // open sky x, z +- r against the lane and its ring: x +- 1, z-3..z+2
            if (pin.x - up.1).abs() <= r + 1 && pin.z + r >= up.2 - 3 && pin.z - r <= up.2 + 2 {
                bail!(
                    "place.pads: {}: its open sky (place.pad_clearance {}) covers the port-row pad '{}' of an upper layer at ({}, {})",
                    pin.what(), r, up.0, up.1, up.2
                );
            }
        }
    }
    let (mut x0, mut x1, mut z0, mut z1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    for a in all.iter().filter(|a| a.pinned) {
        ports.insert(a.name.clone(), Pos3::new(a.x, 0, a.z));
        pinned.insert(a.name.clone(), if a.lane { PinnedPad::Input } else { PinnedPad::Output });
        x0 = x0.min(a.x);
        x1 = x1.max(a.x);
        z0 = z0.min(a.z);
        z1 = z1.max(a.z);
    }
    if !pinned.is_empty() {
        log::info!(
            "place.pads: {} pads pinned ({} inputs), x {}..{}, z {}..{}; {} pads on the port row",
            pinned.len(),
            pinned.values().filter(|k| **k == PinnedPad::Input).count(),
            x0, x1, z0, z1,
            all.iter().filter(|a| !a.pinned).count()
        );
    }
    Ok(pinned)
}

pub struct PlacerConfig {
    pub chunk_size: i32,
    pub max_chunks_x: i32,
    pub max_chunks_z: i32,
    pub row_height: i32,
    pub cell_spacing_x: i32,
    pub cell_spacing_z: i32,
}

impl Default for PlacerConfig {
    fn default() -> Self {
        let pc = &crate::config::get().place;
        Self {
            chunk_size: 16,
            max_chunks_x: 4,
            max_chunks_z: 4,
            row_height: 4,
            // Wider than the historical 4: under the physical isolation
            // rules a routed wire reserves a 3-wide corridor, so tight
            // channels saturate and nets flood-fail near the port row.
            // At 8, the 40-70 cell designs route cleanly (see run_suite).
            cell_spacing_x: pc.spacing_x,
            cell_spacing_z: pc.spacing_z,
        }
    }
}

pub struct AnnealConfig {
    pub initial_temp: f64,
    pub cooling_rate: f64,
    pub min_temp: f64,
    pub moves_per_step: usize,
    pub max_displacement: i32,
    pub seed: u64,
}

impl Default for AnnealConfig {
    fn default() -> Self {
        Self {
            initial_temp: 1000.0,
            cooling_rate: 0.995,
            min_temp: 0.01,
            moves_per_step: 10,
            max_displacement: 8,
            seed: 42,
        }
    }
}

/// Default padded utilisation of the die for large designs (see
/// `effective_area`). Measured on picorv32 / VexRiscv with the register-file
/// macro: 0.7-0.96 legalizes and routes, >= 1.16 fails Abacus; the old fixed
/// 10/3 rule gave about 0.5.
pub const DEFAULT_TARGET_UTIL: f64 = 0.8;

/// Times the die has been grown by `DIE_GROW_FACTOR` per side after a
/// legalization ran out of room (`with_die_growth`). Process-wide: one
/// process places one design.
static DIE_GROW_STEPS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const DIE_GROW_FACTOR: f64 = 1.1;
const DIE_GROW_MAX_STEPS: u32 = 8;

/// A legalizer found no room for every cell: the die is too small.
#[derive(Debug)]
pub struct AreaTooSmall(pub String);

impl std::fmt::Display for AreaTooSmall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for AreaTooSmall {}

/// Run a placement step; while it fails with `AreaTooSmall`, grow the die by
/// 10% per side and retry (at most `DIE_GROW_MAX_STEPS` times).
fn with_die_growth<T>(mut f: impl FnMut() -> Result<T>) -> Result<T> {
    use std::sync::atomic::Ordering;
    loop {
        match f() {
            Err(e)
                if e.downcast_ref::<AreaTooSmall>().is_some()
                    && DIE_GROW_STEPS.load(Ordering::Relaxed) < DIE_GROW_MAX_STEPS =>
            {
                let k = DIE_GROW_STEPS.fetch_add(1, Ordering::Relaxed) + 1;
                log::warn!(
                    "legalization failed ({}); growing the die by {:.0}% per side and retrying (grow step {})",
                    e,
                    (DIE_GROW_FACTOR - 1.0) * 100.0,
                    k
                );
            }
            r => return r,
        }
    }
}

/// Target padded utilisation for large designs: `AGNI_TARGET_UTIL` (0 = the
/// old fixed 10/3 rule), default `DEFAULT_TARGET_UTIL`.
fn target_util() -> Option<f64> {
    let u = crate::config::get().place.target_util;
    (u > 0.0).then_some(u)
}

// Packing efficiency assumed for several macro footprints in the die
// (`effective_area`): the footprints with spacing fill at most this share.
// Config key `place.macro_pack` (0.5, was AGNI_MACRO_PACK; docs/macro_placement.md).

/// `place.row_classes`: rows as deep as their own cells (docs/routing_3d.md
/// section 5.6) instead of one pitch from the deepest standard cell.
pub(crate) fn row_classes() -> bool {
    crate::config::get().place.row_classes
}

/// Row depth classes for `place.row_classes`, ascending: one per distinct
/// standard-cell depth, except that a depth one block under a class joins it
/// (7 and 8 share rows of 8: a class of its own would cost more in row
/// displacement than the block saves).
fn depth_classes(depths: impl Iterator<Item = i32>) -> Vec<i32> {
    let mut d: Vec<i32> = depths.collect();
    d.sort_unstable();
    d.dedup();
    let mut out: Vec<i32> = Vec::new();
    for &x in d.iter().rev() {
        if out.last().map_or(true, |&c| c - x > 1) {
            out.push(x);
        }
    }
    out.reverse();
    out
}

/// The class of a cell depth: the shallowest class that holds it.
fn class_depth(classes: &[i32], depth: i32) -> i32 {
    classes.iter().copied().find(|&c| c >= depth).unwrap_or(depth)
}

/// Depth classes of the netlist's standard cells (empty without `place.row_classes`).
fn netlist_depth_classes(netlist: &Netlist, celllib: &CellLibrary) -> Vec<i32> {
    if !row_classes() {
        return Vec::new();
    }
    depth_classes(
        netlist
            .cells
            .iter()
            .filter(|c| !celllib.macros.contains_key(&c.cell_type))
            .map(|c| cell_def_for(celllib, &c.cell_type).depth),
    )
}

/// Row pitch of the standard cells (macros span many rows).
fn std_row_pitch(netlist: &Netlist, celllib: &CellLibrary, sz: i32) -> i32 {
    let max_depth = netlist
        .cells
        .iter()
        .filter(|c| !celllib.macros.contains_key(&c.cell_type))
        .map(|c| cell_def_for(celllib, &c.cell_type).depth)
        .max()
        .unwrap_or(1);
    max_depth + sz
}

/// `macros.stack: auto` wants a real gain, because a body inside the stack is
/// a wall in its layer (routes between the cells over it and under it go
/// round it): a macro moves inside only for a die this much smaller, and none
/// moves unless the die ends `macros.stack_min_gain` smaller. pico_soc_rf at 4 layers
/// with one of its two macros inside for a 0.7% smaller die: period 347-412 rt
/// on three seeds against 335-350 with none inside.
/// Config keys `macros.stack_step_gain` (0.02) and `macros.stack_min_gain` (0.10).
fn stack_gains() -> (f64, f64) {
    let m = &crate::config::get().macros;
    (m.stack_step_gain, m.stack_min_gain)
}

/// Macros in the stack (docs/routing_3d.md, `macros.stack`): the pin layer of
/// every macro cell. Layer 0 = today's tier macro, body under the stack. A
/// macro on layer t >= 2 is the same cell 12 t higher: its body and risers
/// fill layer t - 1 over its whole footprint (closed to cells and routes
/// there), its riser strips close layer t as before. Layer 1 is not used:
/// such a body would sit in layer 0 among the riser strips of the macros
/// under the stack.
///
/// Two planes, each with disjoint footprints at `place.macro_pack`: the macros
/// under the stack and the macros inside it. `auto` moves a macro inside (the
/// largest first) while that makes the die smaller (`macros.stack_step_gain`,
/// `macros.stack_min_gain`): under the stack a body is free but floors the die at
/// footprints / macro_pack; inside it costs its footprint of one layer. Needs
/// 3 layers, tier macros and the utilisation die.
pub fn macro_layers(netlist: &Netlist, celllib: &CellLibrary, sx: i32, sz: i32) -> HashMap<CellId, u8> {
    use crate::config::MacroStack;
    let cfg = crate::config::get();
    let n = tiers() as i64;
    let mut layer: HashMap<CellId, u8> = HashMap::new();
    let mut macros: Vec<(i64, usize)> = Vec::new();
    let mut flat = false;
    for (i, c) in netlist.cells.iter().enumerate() {
        if let Some(m) = celllib.macros.get(&c.cell_type) {
            layer.insert(c.id, 0);
            flat |= m.tier == 0;
            let d = cell_def_for(celllib, &c.cell_type);
            macros.push((i64::from(d.width + sx) * i64::from(d.depth + sz), i));
        }
    }
    let util = target_util()
        .filter(|_| cfg.place.die_scale.filter(|f| *f > 0.0).is_none() && crate::celllib::is_large(netlist.nets.len()));
    let Some(util) = util else { return layer };
    // flat (edge) macros stay where they are
    if flat || n < 3 || macros.is_empty() || cfg.macros.stack == MacroStack::Off {
        return layer;
    }
    macros.sort_by_key(|&(a, i)| (std::cmp::Reverse(a), i));
    let pack = cfg.place.macro_pack;
    let mass = padded_mass(netlist, celllib, sx, sz) as f64;
    // die area per layer with the macros `inside` (a flag per sorted macro)
    let die = |inside: &[bool]| -> f64 {
        let (mut under, mut ins, mut n_under) = (0f64, 0f64, 0);
        for (k, &(a, _)) in macros.iter().enumerate() {
            if inside[k] {
                ins += a as f64;
            } else {
                under += a as f64;
                n_under += 1;
            }
        }
        // one macro under the stack: no floor (the single-macro rule)
        let floor_under = if n_under >= 2 { under / pack } else { 0.0 };
        ((mass + ins) / util / n as f64).max(floor_under).max(ins / pack)
    };
    // a body deeper than the register file's (a RAM of more than 2 planes) does not fit
    // one layer of the stack: it stays under it
    let deep: Vec<bool> = macros
        .iter()
        .map(|&(_, i)| celllib.macros.get(&netlist.cells[i].cell_type).map_or(false, |m| m.tier > crate::celllib::mem::TIER_D))
        .collect();
    let mut inside: Vec<bool> = deep.iter().map(|&d| cfg.macros.stack == MacroStack::All && !d).collect();
    if cfg.macros.stack == MacroStack::Auto {
        if macros.len() < 2 {
            return layer;
        }
        let (step_gain, min_gain) = stack_gains();
        let all_under = die(&inside);
        let mut best = all_under;
        for k in 0..macros.len() {
            if deep[k] {
                continue;
            }
            inside[k] = true;
            let d = die(&inside);
            if d <= best * (1.0 - step_gain) {
                best = d;
            } else {
                inside[k] = false;
            }
        }
        if best > all_under * (1.0 - min_gain) {
            return layer;
        }
    }
    // inside: layers n - 1 down to 2 in turn, the largest first
    let span = (n - 2) as usize;
    let mut j = 0usize;
    for (k, &(_, i)) in macros.iter().enumerate() {
        if inside[k] {
            layer.insert(netlist.cells[i].id, (n as usize - 1 - j % span) as u8);
            j += 1;
        }
    }
    if j > 0 {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            log::info!(
                "macros in the stack: {} of {} (die per layer {:.0} -> {:.0} blocks^2)",
                j,
                macros.len(),
                die(&vec![false; macros.len()]),
                die(&inside)
            );
        });
    }
    layer
}

/// Padded footprint of the macros inside the stack (`macro_layers` >= 1):
/// what their bodies take from the layers, and the die floor of that plane.
fn stacked_macro_area(netlist: &Netlist, celllib: &CellLibrary, sx: i32, sz: i32) -> (i64, usize) {
    let layers = macro_layers(netlist, celllib, sx, sz);
    let mut area = 0i64;
    let mut count = 0usize;
    for c in &netlist.cells {
        if layers.get(&c.id).copied().unwrap_or(0) >= 1 {
            let d = cell_def_for(celllib, &c.cell_type);
            area += i64::from(d.width + sx) * i64::from(d.depth + sz);
            count += 1;
        }
    }
    (area, count)
}

/// Padded mass the legalizer reserves, counted as gpl counts it (its
/// `padded util`): a standard cell takes (width + spacing_x) x row pitch, a
/// flat macro its body plus spacing, a tier macro only its riser strips.
fn padded_mass(netlist: &Netlist, celllib: &CellLibrary, sx: i32, sz: i32) -> i64 {
    let pitch = i64::from(std_row_pitch(netlist, celllib, sz));
    // place.row_classes: a cell takes a row of its own depth class
    let classes = netlist_depth_classes(netlist, celllib);
    netlist
        .cells
        .iter()
        .map(|cell| {
            let def = cell_def_for(celllib, &cell.cell_type);
            match celllib.macros.get(&cell.cell_type) {
                Some(m) if m.tier > 0 => m
                    .keepout
                    .iter()
                    .map(|r| i64::from(r[2] - r[0] + 1 + sx) * i64::from(r[3] - r[1] + 1 + sz))
                    .sum(),
                Some(_) => i64::from(def.width + sx) * i64::from(def.depth + sz),
                None if !classes.is_empty() => {
                    i64::from(def.width + sx) * i64::from(class_depth(&classes, def.depth) + sz)
                }
                None => i64::from(def.width + sx) * pitch,
            }
        })
        .sum()
}

/// Placement area in blocks (per layer).
///
/// Small designs (`celllib::is_large` false): the configured chunk area,
/// auto-grown to 10/3 of the padded cell footprint (~30% utilization).
/// Large designs: sized so the padded mass (`padded_mass`, gpl's measure)
/// fills `AGNI_TARGET_UTIL` (default 0.8) of each layer. Either way the die
/// is never narrower than the port row and sides are rounded up to whole
/// chunks. `AGNI_DIE_SCALE=<f>` scales the old 10/3 die instead (explicit
/// override), and a failed legalization grows the die 10% per side
/// (`with_die_growth`).
pub fn effective_area(netlist: &Netlist, celllib: &CellLibrary, config: &PlacerConfig) -> (i32, i32) {
    let spacing_x = config.cell_spacing_x.max(MIN_CELL_SPACING);
    let spacing_z = config.cell_spacing_z.max(MIN_CELL_SPACING);

    let mut footprint: i64 = 0;
    for cell in &netlist.cells {
        let def = cell_def_for(celllib, &cell.cell_type);
        match celllib.macros.get(&cell.cell_type).filter(|m| m.tier > 0) {
            // tier macro: the logic tier only loses the riser strips
            Some(m) => {
                for r in &m.keepout {
                    footprint += i64::from(r[2] - r[0] + 1 + spacing_x) * i64::from(r[3] - r[1] + 1 + spacing_z);
                }
            }
            None => footprint += i64::from(def.width + spacing_x) * i64::from(def.depth + spacing_z),
        }
    }
    // pinned pads (`place.pads`) are off the port row
    let port_bits: i64 = row_port_bits(netlist, pinned_pads());
    // stacked layers: port bits alternate between the layers' port rows
    let per_row = (port_bits + tiers() as i64 - 1) / tiers() as i64;
    let port_span = (per_row * i64::from(port_pitch()) + 4) as i32;

    let die_scale = crate::config::get().place.die_scale.filter(|f| *f > 0.0);
    let util = if die_scale.is_none() && crate::celllib::is_large(netlist.nets.len()) {
        target_util()
    } else {
        None
    };
    // macros inside the stack: their footprints are mass of the layers
    let (stacked_area, stacked_n) = stacked_macro_area(netlist, celllib, spacing_x, spacing_z);
    let mass = padded_mass(netlist, celllib, spacing_x, spacing_z) + stacked_area;
    let target = match util {
        // padded mass at the target utilisation, per layer
        Some(u) => (mass as f64 / u / tiers() as f64).ceil() as i64,
        // ~30% utilization for routing channels; stacked layers share the die
        None => footprint * 10 / 3 / tiers() as i64,
    };
    // Several macros: their whole footprints must fit side by side (the
    // macro slots in `import::abacus_legalize`), whatever covers the logic
    // tier. Floor: the padded footprints at place.macro_pack, each side at least
    // the largest macro plus margins. One macro: see below.
    let macro_defs: Vec<&CellDef> = netlist
        .cells
        .iter()
        .filter(|c| celllib.macros.contains_key(&c.cell_type))
        .map(|c| cell_def_for(celllib, &c.cell_type))
        .collect();
    let (target, min_x, min_z) = if macro_defs.len() >= 2 {
        let area: i64 = macro_defs
            .iter()
            .map(|d| i64::from(d.width + spacing_x) * i64::from(d.depth + spacing_z))
            .sum();
        let pitch = std_row_pitch(netlist, celllib, spacing_z);
        // two planes with disjoint footprints: under the stack and inside it
        let pack = crate::config::get().place.macro_pack;
        let under = area - stacked_area;
        let floor_under = if macro_defs.len() - stacked_n >= 2 { (under as f64 / pack).ceil() as i64 } else { 0 };
        let floor_inside = if stacked_n > 0 { (stacked_area as f64 / pack).ceil() as i64 } else { 0 };
        (
            target.max(floor_under).max(floor_inside),
            macro_defs.iter().map(|d| d.width + 2 * spacing_x).max().unwrap_or(0),
            macro_defs.iter().map(|d| d.depth + pitch + spacing_z).max().unwrap_or(0),
        )
    } else {
        (target, 0, 0)
    };
    let cfg_x = config.max_chunks_x * config.chunk_size;
    let cfg_z = config.max_chunks_z * config.chunk_size;

    let round_chunk = |v: i32| ((v + config.chunk_size - 1) / config.chunk_size) * config.chunk_size;

    let side = (target as f64).sqrt().ceil() as i32;
    let need_x = round_chunk(side.max(port_span).max(cfg_x).max(min_x));
    let need_z = round_chunk(((target / i64::from(need_x).max(1)) as i32 + 1).max(cfg_z).max(min_z));

    // One macro keeps the rule without a floor, except when it could not fit
    // even after `DIE_GROW_MAX_STEPS` (a full tape bank next to little logic)
    let (need_x, need_z) = match macro_defs.as_slice() {
        [d] => {
            let floor = |need: i32, own: i32| {
                let grown = f64::from(need) * DIE_GROW_FACTOR.powi(DIE_GROW_MAX_STEPS as i32);
                if grown < f64::from(own) { round_chunk(own) } else { need }
            };
            let pitch = std_row_pitch(netlist, celllib, spacing_z);
            (floor(need_x, d.width + 2 * spacing_x), floor(need_z, d.depth + pitch + spacing_z))
        }
        _ => (need_x, need_z),
    };

    // AGNI_DIE_SCALE=<f> scales both sides of the 10/3 die, never below the
    // port row. Same knob as branch die-shrink (039fb87).
    let (need_x, need_z) = match die_scale {
        Some(f) => (
            round_chunk(((f64::from(need_x) * f).ceil() as i32).max(port_span)),
            round_chunk((f64::from(need_z) * f).ceil() as i32),
        ),
        None => (need_x, need_z),
    };

    // grown after a failed legalization
    let grow = DIE_GROW_STEPS.load(std::sync::atomic::Ordering::Relaxed);
    let g = DIE_GROW_FACTOR.powi(grow as i32);
    let (need_x, need_z) = if grow > 0 {
        (
            round_chunk((f64::from(need_x) * g).ceil() as i32),
            round_chunk((f64::from(need_z) * g).ceil() as i32),
        )
    } else {
        (need_x, need_z)
    };

    if need_x > cfg_x || need_z > cfg_z {
        let rule = match (util, die_scale) {
            (Some(u), _) => format!("target {}", u),
            (None, Some(f)) => format!("place.die_scale {}", f),
            (None, None) => "10/3 rule".to_string(),
        };
        log::info!(
            "placement area auto-grown from {}x{} to {}x{} blocks ({} cells, {} port bits); padded util {:.3} per layer ({}{})",
            cfg_x,
            cfg_z,
            need_x,
            need_z,
            netlist.cells.len(),
            port_bits,
            mass as f64 / tiers() as f64 / (f64::from(need_x) * f64::from(need_z)),
            rule,
            if grow > 0 { format!(", grown x{:.2} per side", g) } else { String::new() }
        );
    }
    crate::run::metric("die", format!("{}x{}", need_x, need_z));
    crate::run::metric("die_grow_steps", grow);
    (need_x, need_z)
}

pub fn place(netlist: &Netlist, celllib: &CellLibrary, config: &PlacerConfig) -> Result<Placement> {
    place_with_pads(netlist, celllib, config, pinned_pads())
}

/// `place` with the pinned pads given (`place` passes `place.pads`).
pub(crate) fn place_with_pads(
    netlist: &Netlist,
    celllib: &CellLibrary,
    config: &PlacerConfig,
    pads: &BTreeMap<String, (i32, i32)>,
) -> Result<Placement> {
    place_with_pads_clear(netlist, celllib, config, pads, crate::config::get().place.pad_clearance)
}

/// `place_with_pads` with the clearance of the pinned output pads given
/// (`place.pad_clearance`; here it only decides what `pin_pads` accepts).
pub(crate) fn place_with_pads_clear(
    netlist: &Netlist,
    celllib: &CellLibrary,
    config: &PlacerConfig,
    pads: &BTreeMap<String, (i32, i32)>,
    clearance: i32,
) -> Result<Placement> {
    let mut cell_positions = HashMap::new();
    let mut port_positions = HashMap::new();
    let mut probe_positions = Vec::new();

    let mut cursor_x: i32 = 0;
    let mut cursor_z: i32 = 0;
    let mut row_max_depth: i32 = 0;
    let (max_x, _) = effective_area(netlist, celllib, config);

    for cell in &netlist.cells {
        let celldef = cell_def_for(celllib, &cell.cell_type);

        if cursor_x + celldef.width > max_x {
            cursor_z += row_max_depth + config.cell_spacing_z;
            cursor_x = 0;
            row_max_depth = 0;
        }

        let pos = Pos3::new(cursor_x, 0, cursor_z);
        cell_positions.insert(cell.id, pos);

        if cell.cell_type == "$_PROBE_" {
            probe_positions.push((cell.name.clone(), pos));
        }

        row_max_depth = row_max_depth.max(celldef.depth);
        cursor_x += celldef.width + config.cell_spacing_x;
    }

    // one physical position per port BIT — multi-bit ports use the same
    // "name[i]" endpoint names the netlist parser assigns
    let mut port_x = 0;
    let n_tiers = tiers() as i32;
    let mut port_bit = 0i32;
    for port in &netlist.ports {
        let multi_bit = port.net_ids.len() > 1;
        for bit_idx in 0..port.net_ids.len().max(1) {
            let endpoint_name = if multi_bit {
                format!("{}[{}]", port.name, bit_idx)
            } else {
                port.name.clone()
            };
            // a pinned pad (`place.pads`) is not on the row: the row closes up
            if pads.contains_key(&endpoint_name) {
                continue;
            }
            // Port row sits at z=-5, leaving a 4-row I/O corridor
            // (z=-4..-1) between ports and the first cell row (z=0). The
            // corridor must be wide enough that a port's pin-access stubs
            // (z-1/z+1) can never adjoin a cell pin's stubs — at z=-2 the
            // two stub sets met in the single z=-1 row and either shorted
            // (pre-isolation-fix) or sealed every pin (post-fix).
            // stacked layers: bit k goes to layer k % tiers, so each layer's
            // port row is 1/tiers as wide (the row sets the die width)
            let t = port_bit % n_tiers;
            port_positions.insert(endpoint_name, Pos3::new(port_x, t * TIER_PITCH, PORT_ROW_Z));
            port_bit += 1;
            if t == n_tiers - 1 {
                port_x += port_pitch();
            }
        }
    }

    clock_port_mid(netlist, celllib, &mut port_positions, max_x);
    let pinned = pin_pads(netlist, pads, &mut port_positions, clearance)?;

    log::info!(
        "placed {} cells ({} probes), bounding box: {}x x {}z",
        cell_positions.len(),
        probe_positions.len(),
        cursor_x,
        cursor_z + row_max_depth
    );

    Ok(Placement {
        cell_positions,
        port_positions,
        probe_positions,
        pinned,
    })
}

/// Simulated annealing placer — optimize HPWL globally, then legalize and detail-place.
/// A die too small to legalize grows 10% per side and the placer reruns.
pub fn place_annealing(
    netlist: &Netlist,
    celllib: &CellLibrary,
    config: &PlacerConfig,
    anneal: &AnnealConfig,
) -> Result<Placement> {
    with_die_growth(|| place_annealing_once(netlist, celllib, config, anneal))
}

fn place_annealing_once(
    netlist: &Netlist,
    celllib: &CellLibrary,
    config: &PlacerConfig,
    anneal: &AnnealConfig,
) -> Result<Placement> {
    let mut placement = place(netlist, celllib, config)?;
    let mut state = PlacementState::build(netlist, celllib, &placement, config)?;

    log::info!("placer hpwl: initial = {}", state.total_hpwl);

    // Canonicalize the initial placement into rows, then anneal over
    // row-slot permutations. Every state the annealer visits is legal by
    // construction, so no lossy end-of-flow legalization is needed and
    // the reported HPWL is the HPWL we actually route against.
    let mut rng = SimpleRng::new(anneal.seed);
    let mut rows = legalize_rows(&mut state)?;
    log::info!("placer hpwl: post-initial-legalize = {}", state.total_hpwl);

    let max_depth = state.cells.iter().map(|cell| cell.depth).max().unwrap_or(1);
    let row_pitch = max_depth + state.spacing_z;
    run_slot_anneal(&mut state, &mut rows, row_pitch, anneal, &mut rng);
    log::info!("placer hpwl: post-anneal = {}", state.total_hpwl);

    detail_place(&mut state, &mut rows);
    log::info!("placer hpwl: post-detail = {}", state.total_hpwl);

    placement.cell_positions = state.to_cell_position_map();
    rebuild_probe_positions(
        netlist,
        &placement.cell_positions,
        &mut placement.probe_positions,
    );

    Ok(placement)
}

#[derive(Clone, Copy)]
struct CellData {
    id: CellId,
    width: i32,
    depth: i32,
}

#[derive(Clone, Copy)]
enum NetEndpoint {
    Cell { cell_idx: usize, offset: Pos3 },
    Port { pos: Pos3 },
}

#[derive(Clone, Copy, Default)]
struct NetBBox {
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
    /// bit t set = an endpoint on layer t (ports are on layer 0)
    tmask: u8,
}

impl NetBBox {
    fn hpwl(self) -> i32 {
        let via = if self.tmask == 3 { VIA_COST } else { 0 };
        (self.max_x - self.min_x) + (self.max_z - self.min_z) + via
    }
}

#[derive(Clone, Copy)]
struct NetUpdate {
    net_idx: usize,
    bbox: NetBBox,
    hpwl: i32,
}

struct PlacementState {
    cells: Vec<CellData>,
    anchor_positions: Vec<(i32, i32)>,
    positions: Vec<(i32, i32)>,
    nets: Vec<Vec<NetEndpoint>>,
    cell_to_nets: Vec<Vec<usize>>,
    net_bboxes: Vec<NetBBox>,
    net_hpwl: Vec<i32>,
    total_hpwl: i64,
    net_marks: Vec<u32>,
    mark_epoch: u32,
    /// stacked layers (1 = 2D) and each cell's layer; row r is physical row
    /// r / tiers on layer r % tiers
    tiers: usize,
    tier: Vec<u8>,
    max_x: i32,
    max_z: i32,
    spacing_x: i32,
    spacing_z: i32,
}

impl PlacementState {
    fn build(
        netlist: &Netlist,
        celllib: &CellLibrary,
        placement: &Placement,
        config: &PlacerConfig,
    ) -> Result<Self> {
        let (max_x, max_z) = effective_area(netlist, celllib, config);
        let mut cell_index_by_id = HashMap::new();
        let mut cells = Vec::with_capacity(netlist.cells.len());
        let mut positions = Vec::with_capacity(netlist.cells.len());

        for (cell_idx, cell) in netlist.cells.iter().enumerate() {
            let celldef = cell_def_for(celllib, &cell.cell_type);
            cell_index_by_id.insert(cell.id, cell_idx);
            cells.push(CellData {
                id: cell.id,
                width: celldef.width,
                depth: celldef.depth,
            });

            let pos = placement
                .cell_positions
                .get(&cell.id)
                .copied()
                .unwrap_or_else(|| Pos3::new(0, 0, 0));
            positions.push(clamp_origin(
                (pos.x, pos.z),
                celldef.width,
                celldef.depth,
                max_x,
                max_z,
            ));
        }

        let mut nets = Vec::with_capacity(netlist.nets.len());
        let mut cell_to_nets = vec![Vec::new(); netlist.cells.len()];
        for (net_idx, net) in netlist.nets.iter().enumerate() {
            let mut endpoints = Vec::with_capacity(1 + net.sinks.len());

            if let Some(endpoint) = build_endpoint(
                netlist,
                celllib,
                placement,
                &cell_index_by_id,
                net.driver.as_ref(),
            ) {
                if let NetEndpoint::Cell { cell_idx, .. } = endpoint {
                    cell_to_nets[cell_idx].push(net_idx);
                }
                endpoints.push(endpoint);
            }

            for sink in &net.sinks {
                if let Some(endpoint) =
                    build_endpoint(netlist, celllib, placement, &cell_index_by_id, Some(sink))
                {
                    if let NetEndpoint::Cell { cell_idx, .. } = endpoint {
                        cell_to_nets[cell_idx].push(net_idx);
                    }
                    endpoints.push(endpoint);
                }
            }

            nets.push(endpoints);
        }

        let tier: Vec<u8> = netlist
            .cells
            .iter()
            .map(|c| {
                let y = placement.cell_positions.get(&c.id).map_or(0, |p| p.y);
                (y / TIER_PITCH).max(0) as u8
            })
            .collect();
        let mut state = Self {
            cells,
            tiers: tiers(),
            tier,
            anchor_positions: positions.clone(),
            positions,
            nets,
            cell_to_nets,
            net_bboxes: vec![NetBBox::default(); netlist.nets.len()],
            net_hpwl: vec![0; netlist.nets.len()],
            total_hpwl: 0,
            net_marks: vec![0; netlist.nets.len()],
            mark_epoch: 1,
            max_x,
            max_z,
            spacing_x: config.cell_spacing_x.max(MIN_CELL_SPACING),
            spacing_z: config.cell_spacing_z.max(MIN_CELL_SPACING),
        };
        state.recompute_all_hpwl();
        Ok(state)
    }

    fn recompute_all_hpwl(&mut self) {
        self.total_hpwl = 0;
        for net_idx in 0..self.nets.len() {
            let bbox = compute_net_bbox(&self.nets[net_idx], &self.positions, &self.tier);
            let hpwl = bbox.hpwl();
            self.net_bboxes[net_idx] = bbox;
            self.net_hpwl[net_idx] = hpwl;
            self.total_hpwl += i64::from(hpwl);
        }
    }

    fn collect_affected_nets(&mut self, cell_indices: &[usize], scratch: &mut Vec<usize>) {
        scratch.clear();
        self.mark_epoch = self.mark_epoch.wrapping_add(1);
        if self.mark_epoch == 0 {
            self.net_marks.fill(0);
            self.mark_epoch = 1;
        }

        for &cell_idx in cell_indices {
            for &net_idx in &self.cell_to_nets[cell_idx] {
                if self.net_marks[net_idx] != self.mark_epoch {
                    self.net_marks[net_idx] = self.mark_epoch;
                    scratch.push(net_idx);
                }
            }
        }
    }

    fn evaluate_delta(
        &mut self,
        cell_indices: &[usize],
        affected_nets: &mut Vec<usize>,
        updates: &mut Vec<NetUpdate>,
    ) -> i64 {
        self.collect_affected_nets(cell_indices, affected_nets);
        updates.clear();

        let mut delta = 0i64;
        for &net_idx in affected_nets.iter() {
            let bbox = compute_net_bbox(&self.nets[net_idx], &self.positions, &self.tier);
            let hpwl = bbox.hpwl();
            delta += i64::from(hpwl - self.net_hpwl[net_idx]);
            updates.push(NetUpdate {
                net_idx,
                bbox,
                hpwl,
            });
        }
        delta
    }

    fn commit_updates(&mut self, updates: &[NetUpdate], delta: i64) {
        for update in updates {
            self.net_bboxes[update.net_idx] = update.bbox;
            self.net_hpwl[update.net_idx] = update.hpwl;
        }
        self.total_hpwl += delta;
    }

    fn to_cell_position_map(&self) -> HashMap<CellId, Pos3> {
        let mut positions = HashMap::with_capacity(self.cells.len());
        for (i, (cell, &(x, z))) in self.cells.iter().zip(&self.positions).enumerate() {
            positions.insert(cell.id, Pos3::new(x, i32::from(self.tier[i]) * TIER_PITCH, z));
        }
        positions
    }
}

/// Repack row `r` left-to-right and write the resulting positions (and,
/// with stacked layers, the row's layer).
fn repack_row(state: &mut PlacementState, row: &[usize], r: usize, row_pitch: i32) {
    let row_z = (r / state.tiers) as i32 * row_pitch;
    let t = (r % state.tiers) as u8;
    let mut cursor = 0i32;
    for &cell_idx in row {
        state.positions[cell_idx] = (cursor, row_z);
        state.tier[cell_idx] = t;
        cursor += state.cells[cell_idx].width + state.spacing_x;
    }
}

/// Total packed width of a row (end of last cell, without trailing spacing).
fn row_width(state: &PlacementState, row: &[usize]) -> i32 {
    let mut cursor = 0i32;
    for (i, &cell_idx) in row.iter().enumerate() {
        if i > 0 {
            cursor += state.spacing_x;
        }
        cursor += state.cells[cell_idx].width;
    }
    cursor
}

/// Anneal over row-slot permutations: swap two cells (within or across
/// rows) or relocate a cell to another row position. Rows are repacked
/// left-to-right after each move, so every visited state is legal.
fn run_slot_anneal(
    state: &mut PlacementState,
    rows: &mut Vec<Vec<usize>>,
    row_pitch: i32,
    anneal: &AnnealConfig,
    rng: &mut SimpleRng,
) {
    let n_cells = state.cells.len();
    if n_cells < 2 || rows.is_empty() {
        return;
    }

    // cell index -> (row, slot) lookup, kept in sync with `rows`
    let mut cell_slot: Vec<(usize, usize)> = vec![(0, 0); n_cells];
    for (r, row) in rows.iter().enumerate() {
        for (s, &cell_idx) in row.iter().enumerate() {
            cell_slot[cell_idx] = (r, s);
        }
    }

    let mut temp = anneal.initial_temp;
    let mut accepted = 0u64;
    let mut total = 0u64;
    let mut best_hpwl = state.total_hpwl;
    let mut best_positions = state.positions.clone();
    let mut best_rows = rows.clone();
    let mut affected_nets = Vec::new();
    let mut updates = Vec::new();
    let mut saved_positions: Vec<(usize, (i32, i32), u8)> = Vec::new();
    let mut best_tier = state.tier.clone();

    // scale effort with design size (~50-100 total moves per cell)
    let moves_per_step = anneal.moves_per_step.max(n_cells / 25);

    let total_steps = if anneal.cooling_rate < 1.0 && anneal.initial_temp > anneal.min_temp {
        ((anneal.min_temp / anneal.initial_temp).ln() / anneal.cooling_rate.ln()).ceil() as u64
    } else {
        1
    };
    let mut step: u64 = 0;
    let heartbeat = (total_steps / 10).max(1);

    while temp > anneal.min_temp {
        step += 1;
        if step % heartbeat == 0 {
            log::info!(
                "slot anneal {}%: hpwl = {}, temp = {:.2}",
                step * 100 / total_steps.max(1),
                state.total_hpwl,
                temp
            );
        }
        for _ in 0..moves_per_step {
            total += 1;

            let a = rng.next_usize(n_cells);
            let b = distinct_index(rng, n_cells, a);
            let (row_a, slot_a) = cell_slot[a];
            let (row_b, slot_b) = cell_slot[b];

            let relocate = row_a != row_b && rng.next_f64() < 0.3;

            // snapshot positions of every cell in the affected rows
            saved_positions.clear();
            for &r in &[row_a, row_b] {
                for &cell_idx in &rows[r] {
                    saved_positions.push((cell_idx, state.positions[cell_idx], state.tier[cell_idx]));
                }
                if row_a == row_b {
                    break;
                }
            }

            // apply the move to the row structure
            if relocate {
                // move cell a from row_a into row_b at slot_b
                let cell = rows[row_a].remove(slot_a);
                rows[row_b].insert(slot_b, cell);
            } else {
                // swap the two slots
                if row_a == row_b {
                    rows[row_a].swap(slot_a, slot_b);
                } else {
                    let tmp = rows[row_a][slot_a];
                    rows[row_a][slot_a] = rows[row_b][slot_b];
                    rows[row_b][slot_b] = tmp;
                }
            }

            // repack and check horizontal fit
            let fits = {
                let mut ok = row_width(state, &rows[row_a]) <= state.max_x;
                if ok && row_a != row_b {
                    ok = row_width(state, &rows[row_b]) <= state.max_x;
                }
                ok
            };

            let mut rollback = !fits;
            let mut delta = 0i64;

            if fits {
                repack_row(state, &rows[row_a].clone(), row_a, row_pitch);
                if row_a != row_b {
                    repack_row(state, &rows[row_b].clone(), row_b, row_pitch);
                }

                // only cells whose position actually changed affect nets
                // (equal-width swaps move just the two swapped cells)
                let moved: Vec<usize> = saved_positions
                    .iter()
                    .filter(|&&(c, old, t)| state.positions[c] != old || state.tier[c] != t)
                    .map(|&(c, _, _)| c)
                    .collect();
                delta = state.evaluate_delta(&moved, &mut affected_nets, &mut updates);
                if delta <= 0 || rng.next_f64() < (-(delta as f64) / temp).exp() {
                    state.commit_updates(&updates, delta);
                    accepted += 1;
                } else {
                    rollback = true;
                }
            }

            if rollback {
                // undo row structure change
                if relocate {
                    let cell = rows[row_b].remove(slot_b);
                    rows[row_a].insert(slot_a, cell);
                } else if row_a == row_b {
                    rows[row_a].swap(slot_a, slot_b);
                } else {
                    let tmp = rows[row_a][slot_a];
                    rows[row_a][slot_a] = rows[row_b][slot_b];
                    rows[row_b][slot_b] = tmp;
                }
                for &(cell_idx, pos, t) in &saved_positions {
                    state.positions[cell_idx] = pos;
                    state.tier[cell_idx] = t;
                }
            } else {
                // resync slot lookup for the touched rows
                for &r in &[row_a, row_b] {
                    for (s, &cell_idx) in rows[r].iter().enumerate() {
                        cell_slot[cell_idx] = (r, s);
                    }
                    if row_a == row_b {
                        break;
                    }
                }
                if state.total_hpwl < best_hpwl {
                    best_hpwl = state.total_hpwl;
                    best_positions.clone_from(&state.positions);
                    best_tier.clone_from(&state.tier);
                    best_rows.clone_from(rows);
                }
            }
        }

        temp *= anneal.cooling_rate;
    }

    state.positions = best_positions;
    state.tier = best_tier;
    *rows = best_rows;
    state.recompute_all_hpwl();

    let accept_rate = if total == 0 {
        0.0
    } else {
        accepted as f64 / total as f64
    };
    log::info!("slot annealing accept rate = {:.1}%", accept_rate * 100.0);
}

fn legalize_rows(state: &mut PlacementState) -> Result<Vec<Vec<usize>>> {
    if state.cells.is_empty() {
        return Ok(Vec::new());
    }

    let max_depth = state.cells.iter().map(|cell| cell.depth).max().unwrap_or(1);
    let row_pitch = max_depth + state.spacing_z;
    let available_rows = row_count(state.max_z, max_depth, row_pitch) * state.tiers;
    if available_rows == 0 {
        return Err(AreaTooSmall("placement area has no legal rows".into()).into());
    }

    let min_rows = minimum_row_count(state);
    let annealed_positions = state.positions.clone();

    for num_rows in min_rows..=available_rows {
        state.positions.clone_from(&annealed_positions);
        if let Some(rows) = try_legalize_rows(state, row_pitch, num_rows) {
            state.recompute_all_hpwl();
            let legal = placement_is_legal(state);
            debug_assert!(
                legal,
                "legalizer produced overlapping or out-of-bounds cells"
            );
            if !legal {
                bail!("legalizer produced overlapping or out-of-bounds cells");
            }
            return Ok(rows);
        }
    }

    Err(AreaTooSmall("legalizer could not place all cells within bounds".into()).into())
}

fn try_legalize_rows(
    state: &mut PlacementState,
    row_pitch: i32,
    num_rows: usize,
) -> Option<Vec<Vec<usize>>> {
    // Process cells in annealed-x order so left-to-right packing shifts
    // each cell minimally from where the annealer put it.
    let annealed: Vec<(i32, i32)> = state.positions.clone();
    let mut order: Vec<usize> = (0..state.cells.len()).collect();
    order.sort_by_key(|&cell_idx| (annealed[cell_idx].0, annealed[cell_idx].1, cell_idx));

    let mut rows = vec![Vec::new(); num_rows];
    let mut next_x = vec![0; num_rows];

    for cell_idx in order {
        let cell = state.cells[cell_idx];
        let (annealed_x, annealed_z) = annealed[cell_idx];
        let max_origin_x = max_origin(state.max_x, cell.width);
        let mut best: Option<(usize, i32, i32)> = None;

        for row_idx in 0..num_rows {
            let row_z = (row_idx / state.tiers) as i32 * row_pitch;
            if row_z + cell.depth > state.max_z {
                continue;
            }

            // Pack densely at the row's current right edge. Honouring the
            // annealed x here (max(next_x, target_x)) leaves gaps whenever a
            // cell's annealed x runs ahead of the row fill; those gaps
            // inflate every row's fill to the area's right edge and waste the
            // bulk of the placement area, so a design near capacity (picorv32:
            // 11.5k cells) reports every row "full" long before its packed
            // width is used up and legalization fails spuriously. Packing at
            // next_x keeps the annealed ORDER (cells are processed in
            // annealed-x order) without the gaps; the annealer re-optimizes
            // exact x afterward.
            let candidate_x = next_x[row_idx];
            if candidate_x > max_origin_x {
                continue;
            }

            // minimize total displacement from the annealed spot
            let displacement = (candidate_x - annealed_x).abs() + (row_z - annealed_z).abs();

            match best {
                None => best = Some((row_idx, candidate_x, displacement)),
                Some((_, _, best_disp)) => {
                    if displacement < best_disp {
                        best = Some((row_idx, candidate_x, displacement));
                    }
                }
            }
        }

        let Some((row_idx, x, _)) = best else {
            return None;
        };

        let row_z = (row_idx / state.tiers) as i32 * row_pitch;
        state.positions[cell_idx] = (x, row_z);
        state.tier[cell_idx] = (row_idx % state.tiers) as u8;
        rows[row_idx].push(cell_idx);
        next_x[row_idx] = x + cell.width + state.spacing_x;
    }

    Some(rows)
}

fn detail_place(state: &mut PlacementState, rows: &mut [Vec<usize>]) {
    if rows.is_empty() {
        return;
    }

    let mut affected_nets = Vec::new();
    let mut updates = Vec::new();

    for _ in 0..DETAIL_PASSES {
        let mut improved = false;

        for row in rows.iter_mut() {
            if row.len() < 2 {
                continue;
            }

            let mut idx = 0;
            while idx + 1 < row.len() {
                if try_adjacent_swap(state, row, idx, &mut affected_nets, &mut updates) {
                    improved = true;
                    idx = idx.saturating_sub(1);
                } else {
                    idx += 1;
                }
            }
        }

        if !improved {
            break;
        }
    }

    debug_assert!(placement_is_legal(state), "detail placement broke legality");
}

fn try_adjacent_swap(
    state: &mut PlacementState,
    row: &mut [usize],
    idx: usize,
    affected_nets: &mut Vec<usize>,
    updates: &mut Vec<NetUpdate>,
) -> bool {
    let a = row[idx];
    let b = row[idx + 1];
    let old_a = state.positions[a];
    let old_b = state.positions[b];
    let cell_a = state.cells[a];
    let cell_b = state.cells[b];

    if !origin_within_bounds(old_b, cell_a, state.max_x, state.max_z)
        || !origin_within_bounds(old_a, cell_b, state.max_x, state.max_z)
    {
        return false;
    }

    if idx > 0 {
        let left = row[idx - 1];
        let left_end = state.positions[left].0 + state.cells[left].width + state.spacing_x;
        if left_end > old_a.0 {
            return false;
        }
    }

    if old_a.0 + cell_b.width + state.spacing_x > old_b.0 {
        return false;
    }

    if idx + 2 < row.len() {
        let right = row[idx + 2];
        let right_x = state.positions[right].0;
        if old_b.0 + cell_a.width + state.spacing_x > right_x {
            return false;
        }
    }

    state.positions[a] = old_b;
    state.positions[b] = old_a;

    let delta = state.evaluate_delta(&[a, b], affected_nets, updates);
    if delta < 0 {
        state.commit_updates(updates, delta);
        row.swap(idx, idx + 1);
        true
    } else {
        state.positions[a] = old_a;
        state.positions[b] = old_b;
        false
    }
}

fn rebuild_probe_positions(
    netlist: &Netlist,
    cell_positions: &HashMap<CellId, Pos3>,
    probe_positions: &mut Vec<(String, Pos3)>,
) {
    probe_positions.clear();
    for cell in &netlist.cells {
        if cell.cell_type == "$_PROBE_" {
            if let Some(pos) = cell_positions.get(&cell.id) {
                probe_positions.push((cell.name.clone(), *pos));
            }
        }
    }
}

fn build_endpoint(
    netlist: &Netlist,
    celllib: &CellLibrary,
    placement: &Placement,
    cell_index_by_id: &HashMap<CellId, usize>,
    endpoint: Option<&(CellId, String)>,
) -> Option<NetEndpoint> {
    let (cell_id, port_name) = endpoint?;
    if *cell_id == TOP_LEVEL_PORT_CELL_ID {
        return placement
            .port_positions
            .get(port_name)
            .copied()
            .map(|pos| NetEndpoint::Port { pos });
    }

    let cell_idx = *cell_index_by_id.get(cell_id)?;
    let cell = netlist.cells.iter().find(|cell| cell.id == *cell_id)?;
    let celldef = cell_def_for(celllib, &cell.cell_type);
    let port = celldef.ports.iter().find(|port| port.name == *port_name)?;
    Some(NetEndpoint::Cell {
        cell_idx,
        offset: port.position,
    })
}

fn compute_net_bbox(net: &[NetEndpoint], positions: &[(i32, i32)], tier: &[u8]) -> NetBBox {
    if net.is_empty() {
        return NetBBox::default();
    }

    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_z = i32::MAX;
    let mut max_z = i32::MIN;
    let mut tmask = 0u8;

    for endpoint in net {
        let (x, z) = match endpoint {
            NetEndpoint::Cell { cell_idx, offset } => {
                let origin = positions[*cell_idx];
                tmask |= 1 << tier[*cell_idx];
                (origin.0 + offset.x, origin.1 + offset.z)
            }
            NetEndpoint::Port { pos } => {
                tmask |= 1 << (pos.y / TIER_PITCH).clamp(0, 7);
                (pos.x, pos.z)
            }
        };

        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_z = min_z.min(z);
        max_z = max_z.max(z);
    }

    NetBBox {
        min_x,
        max_x,
        min_z,
        max_z,
        tmask,
    }
}

fn placement_is_legal(state: &PlacementState) -> bool {
    for (idx, &(x, z)) in state.positions.iter().enumerate() {
        let cell = state.cells[idx];
        if x < 0 || z < 0 || x + cell.width > state.max_x || z + cell.depth > state.max_z {
            return false;
        }
    }

    for a in 0..state.cells.len() {
        let (ax, az) = state.positions[a];
        let cell_a = state.cells[a];
        for b in (a + 1)..state.cells.len() {
            if state.tier[a] != state.tier[b] {
                continue;
            }
            let (bx, bz) = state.positions[b];
            let cell_b = state.cells[b];
            let x_overlap = ax < bx + cell_b.width + state.spacing_x
                && bx < ax + cell_a.width + state.spacing_x;
            let z_overlap = az < bz + cell_b.depth + state.spacing_z
                && bz < az + cell_a.depth + state.spacing_z;
            if x_overlap && z_overlap {
                return false;
            }
        }
    }

    true
}

/// The library cell for a netlist cell type. An unknown type is a bug or a
/// missing mapping (an unlowered `$mem_v2` without the register-file macro):
/// `CellLibrary::check_netlist` reports it before placement, and this panics
/// rather than place a stand-in cell.
fn cell_def_for<'a>(celllib: &'a CellLibrary, cell_type: &str) -> &'a CellDef {
    celllib.get(cell_type).unwrap_or_else(|| {
        panic!("no cell definition for '{}' (see CellLibrary::check_netlist)", cell_type)
    })
}

fn clamp_origin(origin: (i32, i32), width: i32, depth: i32, max_x: i32, max_z: i32) -> (i32, i32) {
    (
        origin.0.clamp(0, max_origin(max_x, width)),
        origin.1.clamp(0, max_origin(max_z, depth)),
    )
}

fn origin_within_bounds(origin: (i32, i32), cell: CellData, max_x: i32, max_z: i32) -> bool {
    origin.0 >= 0
        && origin.1 >= 0
        && origin.0 + cell.width <= max_x
        && origin.1 + cell.depth <= max_z
}

fn max_origin(limit: i32, extent: i32) -> i32 {
    (limit - extent).max(0)
}

fn row_count(max_z: i32, max_depth: i32, row_pitch: i32) -> usize {
    if max_z <= 0 || max_depth <= 0 || row_pitch <= 0 || max_z < max_depth {
        return 0;
    }
    ((max_z - max_depth) / row_pitch + 1) as usize
}

fn minimum_row_count(state: &PlacementState) -> usize {
    if state.cells.is_empty() {
        return 0;
    }

    let total_width: i32 = state
        .cells
        .iter()
        .map(|cell| cell.width + state.spacing_x)
        .sum();
    ((total_width + state.max_x - 1) / state.max_x).max(1) as usize
}

fn distinct_index(rng: &mut SimpleRng, len: usize, first: usize) -> usize {
    let candidate = rng.next_usize(len - 1);
    if candidate >= first {
        candidate + 1
    } else {
        candidate
    }
}

struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(1),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self
            .state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn next_i32(&mut self, min: i32, max: i32) -> i32 {
        let range = (max - min + 1) as u64;
        min + (self.next_u64() % range) as i32
    }
}

/// `route.tree.clock_port: mid` (with a clock tree): the clock pad moves to
/// the middle of the north edge (swapping with the port bit already there),
/// so the tree's feeder runs half the die height, not half its perimeter.
/// A pad position is the designer's choice; port timing is unchanged.
fn clock_port_mid(netlist: &Netlist, celllib: &CellLibrary, ports: &mut HashMap<String, Pos3>, max_x: i32) {
    let gc = crate::config::get();
    if gc.route.clock_tree == crate::config::ClockTree::Off || gc.route.tree.clock_port != crate::config::ClockPort::Mid {
        return;
    }
    let ctype: HashMap<u32, &str> = netlist.cells.iter().map(|c| (c.id, c.cell_type.as_str())).collect();
    let Some(clk) = netlist
        .nets
        .iter()
        .filter(|n| n.driver.as_ref().map_or(false, |d| d.0 == TOP_LEVEL_PORT_CELL_ID))
        .max_by_key(|n| n.sinks.iter().filter(|(c, p)| p == "C" && ctype.get(c).map_or(false, |t| celllib.is_seq(t))).count())
    else {
        return;
    };
    let name = clk.driver.as_ref().unwrap().1.clone();
    let Some(&cp) = ports.get(&name) else { return };
    let pitch = port_pitch().max(1);
    let mid = Pos3::new((max_x / 2) / pitch * pitch, cp.y, cp.z);
    if let Some(other) = ports.iter().find(|(_, p)| **p == mid).map(|(n, _)| n.clone()) {
        ports.insert(other, cp);
    }
    ports.insert(name.clone(), mid);
    log::info!("clock port {} moved from x {} to the north edge middle x {}", name, cp.x, mid.x);
}
