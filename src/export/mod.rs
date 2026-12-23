use anyhow::Result;
use fastnbt::to_bytes;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::collections::HashMap;
use std::io::Write;

use crate::celllib::{CellLibrary, Direction, Pos3};
use crate::netlist::{Netlist, PortDir};
use crate::placer::Placement;
use crate::router::RoutingResult;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct PortsSidecar {
    pub inputs: HashMap<String, [i32; 3]>,
    pub outputs: HashMap<String, [i32; 3]>,
    /// schem-relative positions of every DFF `C` pin (clock-pulse probing)
    #[serde(default)]
    pub clock_pins: Vec<[i32; 3]>,
    /// schem-relative origin of every placed netlist cell, by cell name. LVS
    /// (`src/lvs`) uses it only to LOCATE each instance; it then checks the
    /// blocks there against the library template.
    #[serde(default)]
    pub cells: std::collections::BTreeMap<String, [i32; 3]>,
    /// output bits tied to a constant in the netlist (value): they have no
    /// pad, so they are not in `outputs` (the router never reserves a
    /// constant output's pad, and other nets may route over the spot)
    #[serde(default)]
    pub const_outputs: std::collections::BTreeMap<String, bool>,
    /// port bits whose pad stands on a redstone lamp (`export.output_lamps`,
    /// `export.input_lamps`): schem-relative position of the lamp, the block
    /// under the pad. Absent without lamps (older sidecars read the same).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub lamps: std::collections::BTreeMap<String, [i32; 3]>,
}

/// What the exporter adds besides cells, routes and supports.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExportOpts {
    /// `export.output_lamps`
    pub output_lamps: bool,
    /// `export.input_lamps`
    pub input_lamps: bool,
}

impl ExportOpts {
    pub fn from_config() -> Self {
        let e = &crate::config::get().export;
        Self { output_lamps: e.output_lamps, input_lamps: e.input_lamps }
    }
    pub fn any(self) -> bool {
        self.output_lamps || self.input_lamps
    }
}

/// Port bits the lamp keys cover: (port bit, is input, the constant an output
/// bit is tied to). An output nothing drives reads 0 and has no pad either: it
/// counts as tied to 0. Inout ports get no lamp.
fn lamp_ports(netlist: &Netlist, opts: ExportOpts) -> Vec<(String, bool, Option<bool>)> {
    let mut out = Vec::new();
    if !opts.any() {
        return out;
    }
    let driven: std::collections::HashSet<crate::netlist::NetId> =
        netlist.nets.iter().filter(|n| n.driver.is_some()).map(|n| n.id).collect();
    for port in &netlist.ports {
        let input = match port.direction {
            PortDir::Input if opts.input_lamps => true,
            PortDir::Output if opts.output_lamps => false,
            _ => continue,
        };
        let multi_bit = port.net_ids.len() > 1;
        for bit_idx in 0..port.net_ids.len().max(1) {
            let name = if multi_bit { format!("{}[{}]", port.name, bit_idx) } else { port.name.clone() };
            let n = port.net_ids.get(bit_idx).copied();
            let constant = match n {
                Some(crate::netlist::CONST0_NET) if !input => Some(false),
                Some(crate::netlist::CONST1_NET) if !input => Some(true),
                Some(id) if !input && !driven.contains(&id) => Some(false),
                _ => None,
            };
            out.push((name, input, constant));
        }
    }
    out
}

/// Port bits that must stand on a lamp with the keys in `opts`: every bit a
/// key covers that has a pad (an input, also one that drives nothing: its
/// lever stands on its own dust; an output that is driven).
pub fn lamps_wanted(netlist: &Netlist, opts: ExportOpts) -> Vec<String> {
    lamp_ports(netlist, opts).into_iter().filter(|p| p.2.is_none()).map(|p| p.0).collect()
}

/// Pads that get a lamp under them: (port bit, pad position, is input). An
/// output tied to a constant has no pad, so no lamp (`check_lamps` reports it);
/// inout ports get none.
pub fn lamp_pads(netlist: &Netlist, placement: &Placement, opts: ExportOpts) -> Vec<(String, Pos3, bool)> {
    let mut out = Vec::new();
    for (name, input, constant) in lamp_ports(netlist, opts) {
        if constant.is_some() {
            continue;
        }
        if let Some(pos) = placement.port_positions.get(&name) {
            out.push((name, *pos, input));
        }
    }
    out
}

/// `export.output_lamps` with an output that is the constant 1 and has no pad:
/// it would have to show lit and shows nothing. An error names the bits. This
/// needs only the netlist, so `do_pnr` asks before it routes. (A constant
/// output named in `place.pads` has a pad: `netlist::tie_constant_pads`.)
pub fn check_lamp_constants(netlist: &Netlist, opts: ExportOpts) -> Result<()> {
    let const1: Vec<String> =
        lamp_ports(netlist, opts).into_iter().filter(|p| p.2 == Some(true)).map(|p| p.0).collect();
    anyhow::ensure!(
        const1.is_empty(),
        "export.output_lamps: {} outputs are the constant 1 and have no pad, so no lamp can show them lit: {}. Pin them with place.pads (a pinned constant output gets a pad, driven by a tie cell), or turn export.output_lamps off",
        const1.len(),
        const1.join(" ")
    );
    Ok(())
}

/// With a lamp key on, the lamps built must be the lamps wanted: every pad the
/// key covers stands on its lamp, and no output is the constant 1 without a
/// pad (`check_lamp_constants`). An error names them. `lamps`: what
/// `lamp_blocks` returned for the layout. An unpinned output tied to 0 has no
/// pad and no lamp, which is the right picture: a warning. While nets are
/// unrouted the layout is not signed off anyway, and pads without dust only
/// warn.
pub fn check_lamps(
    netlist: &Netlist,
    placement: &Placement,
    routing: &RoutingResult,
    lamps: &[(String, Pos3)],
    opts: ExportOpts,
) -> Result<()> {
    if !opts.any() {
        return Ok(());
    }
    let built: std::collections::HashSet<&str> = lamps.iter().map(|l| l.0.as_str()).collect();
    check_lamp_constants(netlist, opts)?;
    let (mut missing, mut const0) = (Vec::new(), Vec::new());
    let mut wanted = 0usize;
    for (name, _, constant) in lamp_ports(netlist, opts) {
        match constant {
            Some(true) => {}
            Some(false) => const0.push(name),
            None => {
                wanted += 1;
                if !built.contains(name.as_str()) {
                    missing.push(match placement.port_positions.get(&name) {
                        Some(p) => format!("{} at ({}, {}, {})", name, p.x, p.y, p.z),
                        None => format!("{} (no pad position)", name),
                    });
                }
            }
        }
    }
    if !const0.is_empty() {
        log::warn!(
            "export.output_lamps: {} outputs are the constant 0 (or driven by nothing) and have no pad, so no lamp (a constant named in place.pads gets a pad and a dark lamp): {}",
            const0.len(),
            const0.join(" ")
        );
    }
    if missing.is_empty() {
        return Ok(());
    }
    let msg = format!(
        "export lamps: {} of {} pads got no lamp: {}. A pad gets its lamp when its own routed dust is on the pad and the block under it is the exporter's support block",
        missing.len(),
        wanted,
        missing.join(", ")
    );
    if routing.stats.failed_nets > 0 {
        log::warn!("{} ({} nets are unrouted)", msg, routing.stats.failed_nets);
        return Ok(());
    }
    anyhow::bail!(msg)
}

/// Emit `<schem>.ports.json` mapping every port-bit endpoint name to its
/// schem-relative position (the .schem itself is normalized to its
/// bounding-box minimum, so absolute placement coords are unrecoverable).
fn write_ports_sidecar(
    schem_path: &std::path::Path,
    netlist: &Netlist,
    placement: &Placement,
    celllib: &CellLibrary,
    min: Pos3,
    lamps: &[(String, Pos3)],
) -> Result<()> {
    let mut sidecar = PortsSidecar {
        inputs: HashMap::new(),
        outputs: HashMap::new(),
        clock_pins: Vec::new(),
        cells: Default::default(),
        const_outputs: Default::default(),
        lamps: lamps.iter().map(|(n, p)| (n.clone(), [p.x - min.x, p.y - min.y, p.z - min.z])).collect(),
    };
    for cell in &netlist.cells {
        if let Some(cp) = placement.cell_positions.get(&cell.id) {
            sidecar.cells.insert(cell.name.clone(), [cp.x - min.x, cp.y - min.y, cp.z - min.z]);
        }
        if let (Some(cp), Some(def)) = (placement.cell_positions.get(&cell.id), celllib.get(&cell.cell_type)) {
            if cell.cell_type.contains("DFF") {
                for port in def.ports.iter().filter(|p| p.name == "C") {
                    let q = *cp + port.position;
                    sidecar.clock_pins.push([q.x - min.x, q.y - min.y, q.z - min.z]);
                }
            }
        }
    }

    for port in &netlist.ports {
        let multi_bit = port.net_ids.len() > 1;
        for bit_idx in 0..port.net_ids.len().max(1) {
            let endpoint_name = if multi_bit {
                format!("{}[{}]", port.name, bit_idx)
            } else {
                port.name.clone()
            };
            // a constant output has no pad: it is listed by value, whether or
            // not the placer gave it a position (a pinned one has none)
            let n = port.net_ids.get(bit_idx).copied();
            if port.direction == PortDir::Output
                && (n == Some(crate::netlist::CONST0_NET) || n == Some(crate::netlist::CONST1_NET))
            {
                sidecar.const_outputs.insert(endpoint_name, n == Some(crate::netlist::CONST1_NET));
                continue;
            }
            let Some(pos) = placement.port_positions.get(&endpoint_name) else {
                continue;
            };
            let rel = [pos.x - min.x, pos.y - min.y, pos.z - min.z];
            match port.direction {
                PortDir::Input => {
                    sidecar.inputs.insert(endpoint_name, rel);
                }
                PortDir::Output => {
                    sidecar.outputs.insert(endpoint_name, rel);
                }
                PortDir::InOut => {
                    sidecar.inputs.insert(endpoint_name.clone(), rel);
                    sidecar.outputs.insert(endpoint_name, rel);
                }
            }
        }
    }

    let sidecar_path = schem_path.with_extension("ports.json");
    std::fs::write(&sidecar_path, serde_json::to_string_pretty(&sidecar)?)?;
    log::info!(
        "wrote ports sidecar: {} ({} inputs, {} outputs)",
        sidecar_path.display(),
        sidecar.inputs.len(),
        sidecar.outputs.len()
    );
    Ok(())
}

/// One exported block, tagged with where it came from. `assemble_layout`
/// is the single source of truth for what the .schem contains; the
/// exporter stringifies it and the DRC (`src/drc/`) checks it directly.
#[derive(Debug, Clone, Copy)]
pub enum Placed<'a> {
    /// a celllib block of netlist cell `cell` (index into netlist.cells)
    Cell { cell: usize, block: &'a str },
    /// a routed redstone wire of `net`
    Wire { net: crate::netlist::NetId },
    /// a routed repeater (index into routing.repeaters)
    Repeater { rep: usize },
    /// exporter-added support stone under a wire/repeater
    Support,
    /// the support under a port pad, as a redstone lamp (`ExportOpts`): a
    /// solid like the stone it replaces, lit while the pad's dust (or lever)
    /// powers it
    Lamp,
}

/// Assemble the final block map exactly as `export_schem` writes it:
/// cell blocks, then routed wires (never overwriting a cell block), then
/// repeaters (overwriting), then a stone support under every wire/repeater/
/// cell comparator whose support cell is empty and is not a staircase headroom cell,
/// then the lamps of `export.output_lamps` / `export.input_lamps`.
pub fn assemble_layout<'a>(
    netlist: &Netlist,
    celllib: &'a CellLibrary,
    placement: &Placement,
    routing: &RoutingResult,
) -> HashMap<Pos3, Placed<'a>> {
    assemble_layout_with(netlist, celllib, placement, routing, ExportOpts::from_config())
}

/// The lamps `assemble_layout_with` places: (port bit, lamp position). A pad
/// gets one when its own routed dust is on the pad and the block under it is
/// the exporter's support stone. A pad left without one is an export error
/// (`check_lamps`).
pub fn lamp_blocks(
    netlist: &Netlist,
    placement: &Placement,
    block_map: &HashMap<Pos3, Placed<'_>>,
    opts: ExportOpts,
) -> Vec<(String, Pos3)> {
    let mut out = Vec::new();
    for (name, pad, _) in lamp_pads(netlist, placement, opts) {
        let below = Pos3::new(pad.x, pad.y - 1, pad.z);
        match (block_map.get(&pad), block_map.get(&below)) {
            (Some(Placed::Wire { .. }), Some(Placed::Support | Placed::Lamp)) => out.push((name, below)),
            (a, b) => log::debug!("no lamp under pad {} at {:?}: pad is {:?}, the block under it {:?}", name, pad, a, b),
        }
    }
    out
}

/// `assemble_layout` with the export options given.
pub fn assemble_layout_with<'a>(
    netlist: &Netlist,
    celllib: &'a CellLibrary,
    placement: &Placement,
    routing: &RoutingResult,
    opts: ExportOpts,
) -> HashMap<Pos3, Placed<'a>> {
    let mut block_map: HashMap<Pos3, Placed<'a>> = HashMap::new();

    // place cell blocks
    for (ci, cell) in netlist.cells.iter().enumerate() {
        let cell_pos = match placement.cell_positions.get(&cell.id) {
            Some(p) => *p,
            None => continue,
        };
        let celldef = match celllib.get(&cell.cell_type) {
            Some(c) => c,
            None => continue,
        };
        for bp in &celldef.blocks {
            block_map.insert(cell_pos + bp.pos, Placed::Cell { cell: ci, block: bp.block.as_str() });
        }
    }

    // place wires
    for wire in &routing.wires {
        for pos in &wire.path {
            block_map.entry(*pos).or_insert(Placed::Wire { net: wire.net_id });
        }
    }

    // place repeaters
    for (ri, rep) in routing.repeaters.iter().enumerate() {
        block_map.insert(rep.pos, Placed::Repeater { rep: ri });
    }

    // staircase headroom: the cell above the lower step of every y-step
    // must stay air or the diagonal wire connection is cut — no support
    // stone may ever be placed there
    let mut headroom: std::collections::HashSet<Pos3> = std::collections::HashSet::new();
    for wire in &routing.wires {
        for pair in wire.path.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if b.y > a.y {
                headroom.insert(Pos3::new(a.x, a.y + 1, a.z));
            } else if b.y < a.y {
                headroom.insert(Pos3::new(b.x, b.y + 1, b.z));
            }
        }
    }

    // place support blocks under wires (redstone needs a solid block beneath)
    let wire_positions: Vec<Pos3> = block_map
        .iter()
        .filter(|(_, b)| match b {
            Placed::Wire { .. } | Placed::Repeater { .. } => true,
            // comparators too (AGNI_CELL_XOR/MUX=cmp): DRC.SUP.1, and vanilla
            // pops an unsupported comparator. Macros already carry their own
            // supports, so this only adds blocks under the comparator cells.
            Placed::Cell { block, .. } => {
                block.contains("redstone_wire") || block.contains("repeater") || block.contains("comparator")
            }
            Placed::Support | Placed::Lamp => false,
        })
        .map(|(p, _)| *p)
        .collect();
    for pos in wire_positions {
        let below = Pos3::new(pos.x, pos.y - 1, pos.z);
        if headroom.contains(&below) {
            log::warn!(
                "support for wire at {:?} would cut a staircase at {:?} — skipped (router should have prevented this)",
                pos, below
            );
            continue;
        }
        block_map.entry(below).or_insert(Placed::Support);
    }
    // lamps: the support under a pad becomes a redstone lamp
    if opts.any() {
        for (_, lamp) in lamp_blocks(netlist, placement, &block_map, opts) {
            block_map.insert(lamp, Placed::Lamp);
        }
    }
    block_map
}

/// Block-state string for a placed block (Sponge palette entry).
pub fn placed_block_string(p: &Placed<'_>, routing: &RoutingResult) -> String {
    match p {
        Placed::Cell { block, .. } => (*block).to_string(),
        Placed::Wire { .. } => {
            "minecraft:redstone_wire[east=side,north=side,south=side,west=side]".into()
        }
        Placed::Repeater { rep } => {
            let rep = &routing.repeaters[*rep];
            let facing = match rep.facing {
                Direction::North => "north",
                Direction::South => "south",
                Direction::East => "east",
                Direction::West => "west",
                _ => "north",
            };
            format!("minecraft:repeater[delay={},facing={}]", rep.delay, facing)
        }
        Placed::Support => "minecraft:stone".into(),
        Placed::Lamp => "minecraft:redstone_lamp[lit=false]".into(),
    }
}

/// Sponge Schematic v2 exporter.
/// Writes a .schem file that WorldEdit/Litematica/MCHPRS can load.
/// Returns the block-map minimum (schem origin in placement coords) so
/// callers can translate placement coordinates into schem space.
pub fn export_schem(
    path: &std::path::Path,
    netlist: &Netlist,
    celllib: &CellLibrary,
    placement: &Placement,
    routing: &RoutingResult,
) -> Result<Pos3> {
    export_schem_with(path, netlist, celllib, placement, routing, ExportOpts::from_config())
}

/// `export_schem` with the export options given.
pub fn export_schem_with(
    path: &std::path::Path,
    netlist: &Netlist,
    celllib: &CellLibrary,
    placement: &Placement,
    routing: &RoutingResult,
    opts: ExportOpts,
) -> Result<Pos3> {
    let placed = assemble_layout_with(netlist, celllib, placement, routing, opts);
    let lamps = lamp_blocks(netlist, placement, &placed, opts);
    check_lamps(netlist, placement, routing, &lamps, opts)?;
    let mut block_map: HashMap<Pos3, String> =
        placed.iter().map(|(p, b)| (*p, placed_block_string(b, routing))).collect();
    drop(placed);
    apply_cell_pads(&mut block_map, netlist, placement, routing);

    if block_map.is_empty() {
        log::warn!("no blocks to export");
        return Ok(Pos3::new(0, 0, 0));
    }
    let min = Pos3::new(
        block_map.keys().map(|p| p.x).min().unwrap(),
        block_map.keys().map(|p| p.y).min().unwrap(),
        block_map.keys().map(|p| p.z).min().unwrap(),
    );
    // Ports sidecar: schem-relative coordinates of every port bit, so the
    // MCHPRS harness can find pins without knowing our world offsets.
    write_ports_sidecar(path, netlist, placement, celllib, min, &lamps)?;
    write_schem_blocks(path, &block_map)
}

/// Export an arbitrary block map (lattice fabric) plus its ports sidecar.
/// Port and clock-pin positions are in the same coordinates as the map.
pub fn export_block_map(
    path: &std::path::Path,
    block_map: &HashMap<Pos3, String>,
    inputs: &[(String, Pos3)],
    outputs: &[(String, Pos3)],
    clock_pins: &[Pos3],
) -> Result<Pos3> {
    anyhow::ensure!(!block_map.is_empty(), "no blocks to export");
    let min = Pos3::new(
        block_map.keys().map(|p| p.x).min().unwrap(),
        block_map.keys().map(|p| p.y).min().unwrap(),
        block_map.keys().map(|p| p.z).min().unwrap(),
    );
    let rel = |p: &Pos3| [p.x - min.x, p.y - min.y, p.z - min.z];
    let sidecar = PortsSidecar {
        inputs: inputs.iter().map(|(n, p)| (n.clone(), rel(p))).collect(),
        outputs: outputs.iter().map(|(n, p)| (n.clone(), rel(p))).collect(),
        clock_pins: clock_pins.iter().map(rel).collect(),
        cells: Default::default(),
        const_outputs: Default::default(),
        lamps: Default::default(),
    };
    std::fs::write(path.with_extension("ports.json"), serde_json::to_string_pretty(&sidecar)?)?;
    write_schem_blocks(path, block_map)
}

/// Encode a block map as a Sponge v2 .schem; returns the map minimum.
fn write_schem_blocks(path: &std::path::Path, block_map: &HashMap<Pos3, String>) -> Result<Pos3> {
    write_schem_full(path, block_map, &[])
}

/// Sponge v2 .schem with comparator block entities (`OutputSignal`), as
/// WorldEdit and vanilla read them. Palette ids are varints (ids >= 128
/// take two bytes). Returns the map minimum.
pub fn write_schem_full(
    path: &std::path::Path,
    block_map: &HashMap<Pos3, String>,
    comparators: &[(Pos3, u8)],
) -> Result<Pos3> {
    let min_x = block_map.keys().map(|p| p.x).min().unwrap();
    let min_y = block_map.keys().map(|p| p.y).min().unwrap();
    let min_z = block_map.keys().map(|p| p.z).min().unwrap();
    let max_x = block_map.keys().map(|p| p.x).max().unwrap();
    let max_y = block_map.keys().map(|p| p.y).max().unwrap();
    let max_z = block_map.keys().map(|p| p.z).max().unwrap();

    let width = (max_x - min_x + 1) as i16;
    let height = (max_y - min_y + 1) as i16;
    let length = (max_z - min_z + 1) as i16;

    // build palette
    // palette in sorted order: the file is a pure function of the map
    let mut palette: HashMap<String, i32> = HashMap::new();
    palette.insert("minecraft:air".into(), 0);
    let mut next_id: i32 = 1;
    let mut names: Vec<&String> = block_map.values().collect();
    names.sort();
    names.dedup();
    for block in names {
        if !palette.contains_key(block) {
            palette.insert(block.clone(), next_id);
            next_id += 1;
        }
    }

    // palette id per cell, then varint-encoded in index order
    // (sponge schematic index: (y * length + z) * width + x)
    let volume = (width as usize) * (height as usize) * (length as usize);
    let mut ids = vec![0u32; volume];
    for (pos, block) in block_map {
        let rx = (pos.x - min_x) as usize;
        let ry = (pos.y - min_y) as usize;
        let rz = (pos.z - min_z) as usize;
        let idx = (ry * length as usize + rz) * width as usize + rx;
        if idx < volume {
            ids[idx] = *palette.get(block).unwrap_or(&0) as u32;
        }
    }
    let mut block_data: Vec<u8> = Vec::with_capacity(volume);
    for mut v in ids {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                block_data.push(b);
                break;
            }
            block_data.push(b | 0x80);
        }
    }

    // encode as NBT
    // Sponge Schematic v2 format
    let mut nbt_data: HashMap<String, fastnbt::Value> = HashMap::new();
    nbt_data.insert("Version".into(), fastnbt::Value::Int(2));
    nbt_data.insert("DataVersion".into(), fastnbt::Value::Int(3578)); // 1.20.4
    nbt_data.insert("Width".into(), fastnbt::Value::Short(width));
    nbt_data.insert("Height".into(), fastnbt::Value::Short(height));
    nbt_data.insert("Length".into(), fastnbt::Value::Short(length));

    let palette_nbt: HashMap<String, fastnbt::Value> = palette
        .iter()
        .map(|(k, v)| (k.clone(), fastnbt::Value::Int(*v)))
        .collect();
    nbt_data.insert("Palette".into(), fastnbt::Value::Compound(palette_nbt));
    nbt_data.insert("PaletteMax".into(), fastnbt::Value::Int(next_id));
    // MCHPRS's loader indexes this key unconditionally
    let bes: Vec<fastnbt::Value> = comparators
        .iter()
        .map(|(p, out)| {
            let mut m: HashMap<String, fastnbt::Value> = HashMap::new();
            m.insert("Id".into(), fastnbt::Value::String("minecraft:comparator".into()));
            m.insert(
                "Pos".into(),
                fastnbt::Value::IntArray(fastnbt::IntArray::new(vec![p.x - min_x, p.y - min_y, p.z - min_z])),
            );
            m.insert("OutputSignal".into(), fastnbt::Value::Int(*out as i32));
            fastnbt::Value::Compound(m)
        })
        .collect();
    nbt_data.insert("BlockEntities".into(), fastnbt::Value::List(bes));
    nbt_data.insert(
        "BlockData".into(),
        fastnbt::Value::ByteArray(fastnbt::ByteArray::new(
            block_data.into_iter().map(|b| b as i8).collect::<Vec<i8>>(),
        )),
    );

    let root = fastnbt::Value::Compound(
        [("Schematic".to_string(), fastnbt::Value::Compound(nbt_data))]
            .into_iter()
            .collect(),
    );

    let nbt_bytes = to_bytes(&root)?;

    let file = std::fs::File::create(path)?;
    let mut encoder = GzEncoder::new(file, Compression::default());
    encoder.write_all(&nbt_bytes)?;
    encoder.finish()?;

    log::info!(
        "exported schematic: {}x{}x{}, {} blocks, {} palette entries",
        width,
        height,
        length,
        block_map.len(),
        palette.len()
    );

    Ok(Pos3::new(min_x, min_y, min_z))
}

/// Pulsed-latch hold padding: set the delays of each padded flop's padding
/// repeaters (`RoutingResult::cell_pad`, `celllib::seq::PULSE_PADS`).
pub fn apply_cell_pads(
    block_map: &mut HashMap<Pos3, String>,
    netlist: &Netlist,
    placement: &Placement,
    routing: &RoutingResult,
) {
    for c in &netlist.cells {
        let (Some(pad), Some(at)) = (routing.cell_pad.get(&c.id), placement.cell_positions.get(&c.id)) else {
            continue;
        };
        for (k, (_, reps)) in crate::celllib::seq::PULSE_PADS.iter().enumerate() {
            if pad[k] == 0 || (k == 1 && !c.cell_type.contains("DFFE")) {
                continue;
            }
            let ds = crate::celllib::seq::pad_delays(pad[k]);
            for (r, d) in reps.iter().zip(ds) {
                let p = *at + Pos3::new(r.0, r.1, r.2);
                if let Some(b) = block_map.get_mut(&p) {
                    if b.contains("repeater") && b.contains("delay=1") {
                        *b = b.replace("delay=1", &format!("delay={}", d));
                    }
                }
            }
        }
    }
}
