//! Layout-vs-schematic (LVS): extract the netlist from the built world alone
//! and prove it equals the Yosys netlist the flow consumed. docs/lvs.md.
//!
//! Inputs: the exported .schem (the settled vanilla deliverable in sign-off),
//! its ports sidecar (port pads and, used only to LOCATE them, the origin of
//! every cell instance), the netlist and the cell library. The router's
//! `RoutingResult` and the placer's `Placement` are never read: every wire,
//! repeater and support comes from the block data.
//!
//! 1. Cells: each instance's template (`CellDef::blocks`) must be in the world
//!    block for block (state properties such as power/lit are ignored, the
//!    orientation, delay and comparator mode are not). Template positions are
//!    owned by the instance; two instances owning one position is an error.
//! 2. Every block outside the cells must be explained: routing dust and
//!    repeaters (on a solid), levers on input pads, stone directly under a
//!    redstone component, a redstone lamp directly under a pad the sidecar
//!    lists in `lamps`. Anything else is flagged.
//! 3. Conduction graph: the DRC deck's static "can power" relation
//!    (`drc::Layout::out_edges`, MCHPRS semantics) over every redstone
//!    element, plus comparator side inputs. Directed: repeaters conduct only
//!    input -> output.
//! 4. Cell interiors are opaque. A pin's node is the pin block plus the
//!    cell's own dust it connects to. An edge from outside a cell into its
//!    interior (not a pin node), or from the interior out, is a leak. Each
//!    instance's internal edges in the world must equal the template's edges
//!    in isolation (nothing nearby re-shapes or cuts the cell).
//! 5. Nets: a flood from every driver (cell output pin, input-port lever)
//!    through routing and through input-pin nodes gives the sinks it touches
//!    (any edge: shorts are found conservatively); a max-strength flood gives
//!    the strength it delivers (opens are found conservatively).
//! 6. Compare with the netlist: opens, weak arrivals, shorts, contention,
//!    floating routing (info).
//! 7. Pad lamps: everything that can light a lamp (`drc::Layout::lamp_sources`)
//!    must be reached from the driver of the pad's net and from no other.

#[cfg(test)]
mod tests;

use crate::celllib::{CellLibrary, PortDirection, Pos3};
use crate::drc::{o_cell, Blk, DCell, Edge, FxMap, Layout, KEY_NONE, O_ROUTED, O_SUPPORT};
use crate::export::PortsSidecar;
use crate::netlist::{NetId, Netlist, PortDir, CONST0_NET, CONST1_NET};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

const NONE: u32 = u32::MAX;

// ------------------------------------------------------------------ world

/// The block data of a .schem: non-air blocks as palette indices.
pub struct World {
    pub blocks: FxMap<Pos3, u32>,
    pub palette: Vec<String>,
}

impl World {
    /// Read a Sponge v2 schematic (as `export::write_schem_full` writes it,
    /// or any Sponge v2 file). Positions are schematic-relative.
    pub fn read(path: &Path) -> Result<World> {
        use fastnbt::Value;
        use std::io::Read;
        let f = std::fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
        let mut raw = Vec::new();
        flate2::read::GzDecoder::new(f).read_to_end(&mut raw).with_context(|| format!("gunzip {}", path.display()))?;
        let root: Value = fastnbt::from_bytes(&raw).with_context(|| format!("nbt {}", path.display()))?;
        drop(raw);
        let Value::Compound(mut top) = root else { anyhow::bail!("{}: root is not a compound", path.display()) };
        let mut s = match top.remove("Schematic") {
            Some(Value::Compound(c)) => c,
            _ => top,
        };
        let num = |v: Option<&Value>| -> Result<i64> {
            match v {
                Some(Value::Short(x)) => Ok(*x as u16 as i64),
                Some(Value::Int(x)) => Ok(*x as i64),
                Some(Value::Byte(x)) => Ok(*x as i64),
                _ => anyhow::bail!("missing size field"),
            }
        };
        let (w, h, l) = (num(s.get("Width"))?, num(s.get("Height"))?, num(s.get("Length"))?);
        let Some(Value::Compound(pal)) = s.remove("Palette") else { anyhow::bail!("{}: no Palette", path.display()) };
        let mut palette = vec![String::new(); pal.len()];
        let mut max_id = 0usize;
        for (name, id) in pal {
            let Value::Int(i) = id else { anyhow::bail!("palette id of {name} is not an int") };
            let i = i as usize;
            if i >= palette.len() {
                palette.resize(i + 1, String::new());
            }
            max_id = max_id.max(i);
            palette[i] = name;
        }
        let air: Vec<bool> = palette.iter().map(|n| n.is_empty() || n == "minecraft:air" || n.starts_with("minecraft:air[")).collect();
        let Some(Value::ByteArray(data)) = s.remove("BlockData") else { anyhow::bail!("{}: no BlockData", path.display()) };
        let mut blocks: FxMap<Pos3, u32> = FxMap::default();
        let (mut i, mut idx) = (0usize, 0i64);
        let bytes: &[i8] = &data;
        while i < bytes.len() {
            let mut v: u32 = 0;
            let mut shift = 0;
            loop {
                let b = bytes[i] as u8;
                i += 1;
                v |= ((b & 0x7f) as u32) << shift;
                shift += 7;
                if b & 0x80 == 0 {
                    break;
                }
                anyhow::ensure!(i < bytes.len() && shift < 32, "{}: bad varint", path.display());
            }
            anyhow::ensure!((v as usize) <= max_id, "{}: palette id {} out of range", path.display(), v);
            if !air[v as usize] {
                let x = idx % w;
                let z = (idx / w) % l;
                let y = idx / (w * l);
                anyhow::ensure!(y < h, "{}: block data longer than the volume", path.display());
                blocks.insert(Pos3::new(x as i32, y as i32, z as i32), v);
            }
            idx += 1;
        }
        Ok(World { blocks, palette })
    }

    /// World from a block map (tests, in-memory exports).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn from_map(map: &HashMap<Pos3, String>) -> World {
        let mut w = World { blocks: FxMap::default(), palette: Vec::new() };
        for (p, s) in map {
            w.set(*p, s);
        }
        w
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn get(&self, p: Pos3) -> Option<&str> {
        self.blocks.get(&p).map(|&i| self.palette[i as usize].as_str())
    }

    /// Put a block (`minecraft:air` removes it).
    pub fn set(&mut self, p: Pos3, s: &str) {
        if s == "minecraft:air" {
            self.blocks.remove(&p);
            return;
        }
        let i = match self.palette.iter().position(|x| x == s) {
            Some(i) => i,
            None => {
                self.palette.push(s.to_string());
                self.palette.len() - 1
            }
        };
        self.blocks.insert(p, i as u32);
    }
}

/// Block identity for template matching: name plus the properties that make
/// up the built object (facing, face, delay, mode, ...), without the state
/// that settles or changes while running (power, lit, powered, locked, dust
/// side connections).
pub fn canon(s: &str) -> String {
    const STATE: [&str; 4] = ["power", "powered", "lit", "locked"];
    const SIDES: [&str; 4] = ["north", "south", "east", "west"];
    match crate::sim::mc::parse_block_string(s) {
        None => s.to_string(),
        Some(b) => {
            let name = b.get_name().to_string();
            let wire = name.ends_with("redstone_wire");
            let mut props: Vec<(&str, String)> = b
                .properties()
                .into_iter()
                .filter(|(k, _)| !STATE.contains(k) && !(wire && SIDES.contains(k)))
                .collect();
            props.sort();
            if props.is_empty() {
                name
            } else {
                let kv: Vec<String> = props.iter().map(|(k, v)| format!("{k}={v}")).collect();
                format!("{}[{}]", name, kv.join(","))
            }
        }
    }
}

fn strip_delay(c: &str) -> String {
    c.split(['[', ',', ']']).filter(|t| !t.starts_with("delay=")).collect::<Vec<_>>().join(",")
}

// ------------------------------------------------------------------ report

/// Rules that are reported but do not fail LVS.
pub const INFO: &[&str] = &["LVS.FLOAT", "LVS.PORT.UNBUILT", "LVS.LEAK.SAME"];

/// Rule ids. Every rule except the `INFO` ones fails LVS.
pub const RULES: &[(&str, &str)] = &[
    ("LVS.CELL.MISSING", "netlist cell without a library cell or a location"),
    ("LVS.CELL.MISMATCH", "a template block of the instance differs from the world (wrong / damaged cell)"),
    ("LVS.CELL.OVERLAP", "two instances claim one block"),
    ("LVS.CELL.CTX", "the instance's internal conduction in the world differs from the template's in isolation"),
    ("LVS.PIN", "pin position holds no redstone element of the cell"),
    ("LVS.PORT", "port bit without a pad, pad of an unknown port, or wrong pad block"),
    ("LVS.BLOCK.UNEXPLAINED", "block outside every cell that is not routing dust/repeater, an input lever, a support or a pad lamp"),
    ("LVS.LAMP", "a pad lamp can be lit by something the driver of its pad's net does not drive"),
    ("LVS.BLOCK.UNSUPPORTED", "routing dust/repeater/lever without a solid block under it"),
    ("LVS.LEAK.IN", "something outside a cell powers the cell's interior (not through a pin)"),
    ("LVS.LEAK.OUT", "a cell's interior powers something outside the cell (not through a pin)"),
    ("LVS.OPEN", "an expected driver -> sink connection is not in the world"),
    ("LVS.WEAK", "connected, but the strongest arrival is below the pin's minimum strength"),
    ("LVS.SHORT", "a driver reaches a sink of another net (or an unconnected pin)"),
    ("LVS.CONTENTION", "a driver reaches another driver's output node, or a routing block is reached from two drivers"),
    ("LVS.CONST1", "a pin tied to constant 1 (no physical driver exists)"),
    ("LVS.FLOAT", "routing blocks no driver reaches (info)"),
    ("LVS.PORT.UNBUILT", "output tied to constant 0 whose pad was never built: reads 0 (info)"),
    ("LVS.LEAK.SAME", "a cell's output driver also powers a routing block of its own output net directly (info)"),
];

#[derive(Default)]
pub struct Report {
    pub counts: BTreeMap<&'static str, usize>,
    pub examples: BTreeMap<&'static str, Vec<String>>,
    pub max_examples: usize,
    pub cells: usize,
    pub blocks: usize,
    /// bounding box of the blocks (x, y, z sizes)
    pub extent: [i32; 3],
    pub elements: usize,
    pub edges: usize,
    pub drivers: usize,
    pub expected: usize,
    pub matched: usize,
    pub secs: f64,
    /// extracted netlist: driver endpoint -> sink endpoints it reaches with
    /// enough strength (only filled with `Opts::extract`)
    pub extracted: Vec<(String, Vec<String>)>,
}

impl Report {
    fn add(&mut self, rule: &'static str, msg: impl FnOnce() -> String) {
        *self.counts.entry(rule).or_default() += 1;
        let ex = self.examples.entry(rule).or_default();
        if ex.len() < self.max_examples {
            ex.push(msg());
        }
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn count(&self, rule: &str) -> usize {
        self.counts.get(rule).copied().unwrap_or(0)
    }
    /// failing findings (everything but the INFO rules)
    pub fn errors(&self) -> usize {
        self.counts.iter().filter(|(r, _)| !INFO.contains(*r)).map(|(_, n)| n).sum()
    }
    pub fn pass(&self) -> bool {
        self.errors() == 0
    }
    pub fn summary(&self) -> String {
        let mut s = format!(
            "LVS: {} cells, {} blocks, {} elements, {} edges, {} drivers; {}/{} connections matched; {:.2}s\n",
            self.cells, self.blocks, self.elements, self.edges, self.drivers, self.matched, self.expected, self.secs
        );
        for (r, n) in &self.counts {
            let what = RULES.iter().find(|x| x.0 == *r).map_or("", |x| x.1);
            s += &format!("  {r}: {n}  ({what})\n");
            for e in self.examples.get(r).into_iter().flatten() {
                s += &format!("    {e}\n");
            }
        }
        s += if self.pass() { "LVS PASS\n" } else { "LVS FAIL\n" };
        s
    }
}

#[derive(Clone)]
pub struct Opts {
    pub max_examples: usize,
    /// fill `Report::extracted`
    pub extract: bool,
    /// blocks to put into the world before checking (fault injection from
    /// the CLI, `lvs --edit x,y,z=block`)
    pub edits: Vec<(Pos3, String)>,
    /// the lamp keys the layout was exported with (`export.output_lamps`,
    /// `export.input_lamps`): every pad a key covers must be listed in the
    /// sidecar's `lamps`. Default: none, only the listed lamps are checked.
    pub lamps: crate::export::ExportOpts,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { max_examples: 8, extract: false, edits: Vec::new(), lamps: Default::default() }
    }
}

// ------------------------------------------------------------------ graph

fn is_element(b: Blk) -> bool {
    matches!(b, Blk::Wire | Blk::Repeater(_) | Blk::Comparator(_) | Blk::Torch | Blk::WallTorch(_) | Blk::Lever)
}

/// Edge kinds: the DRC deck's plus comparator side inputs.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct K(u8);
const K_CMP_SIDE: u8 = 200;

fn kind(e: Edge) -> K {
    K(e as u8)
}

fn is_lock(k: K) -> bool {
    k == kind(Edge::Lock) || k.0 == K_CMP_SIDE
}

const DIRS: [(i32, i32); 4] = [(0, -1), (0, 1), (1, 0), (-1, 0)];

/// Every static power edge out of element p: the deck's relation, plus a
/// dust block beside a comparator's side (side input).
fn edges_of(lay: &Layout, p: Pos3, f: &mut dyn FnMut(Pos3, K)) {
    lay.out_edges(p, &mut |dst, _via, e| f(dst, kind(e)));
    if lay.blk(p) == Blk::Wire {
        for (d, (dx, dz)) in DIRS.iter().enumerate() {
            let n = Pos3::new(p.x + dx, p.y, p.z + dz);
            if let Blk::Comparator(fa) = lay.blk(n) {
                // a comparator at n reads its back at n+facing; d is the
                // direction from p to n, so p is a side iff fa is perpendicular
                let fa = fa as usize;
                if fa / 2 != d / 2 {
                    f(n, K(K_CMP_SIDE));
                }
            }
        }
    }
}

/// Internal edges of a cell template in isolation (with the exporter's
/// support stone under template dust/repeaters/comparators whose support is
/// empty): sorted (src, dst, kind) in cell-relative coordinates.
fn template_edges(def: &crate::celllib::CellDef) -> Vec<(Pos3, Pos3, K)> {
    let mut lay = Layout::new();
    let mut inside: std::collections::HashSet<Pos3> = Default::default();
    for b in &def.blocks {
        let blk = Blk::from_block_string(&b.block);
        if blk == Blk::Air {
            continue;
        }
        lay.cells.insert(b.pos, DCell { blk, origin: o_cell(0), key: KEY_NONE });
        inside.insert(b.pos);
    }
    for b in &def.blocks {
        let s = &b.block;
        if s.contains("redstone_wire") || s.contains("repeater") || s.contains("comparator") {
            let below = Pos3::new(b.pos.x, b.pos.y - 1, b.pos.z);
            lay.cells.entry(below).or_insert(DCell { blk: Blk::Solid, origin: O_SUPPORT, key: KEY_NONE });
        }
    }
    let mut out = Vec::new();
    for &p in &inside {
        if !is_element(lay.blk(p)) {
            continue;
        }
        edges_of(&lay, p, &mut |dst, k| {
            if inside.contains(&dst) {
                out.push((p, dst, k));
            }
        });
    }
    out.sort_by_key(|(a, b, k)| (a.x, a.y, a.z, b.x, b.y, b.z, *k));
    out.dedup();
    out
}

struct PinRec {
    /// "cell.PORT" or "port:name"
    name: String,
    net: Option<NetId>,
    input: bool,
    /// input: min strength; output: drive strength
    strength: i32,
    elem: u32,
}

fn fmt_p(p: Pos3) -> String {
    format!("({},{},{})", p.x, p.y, p.z)
}

// ------------------------------------------------------------------ check

/// Run LVS on a world. `sidecar` gives port pads and cell locations
/// (schematic-relative, as the exporter writes them).
pub fn check(nl: &Netlist, lib: &CellLibrary, world: &World, sidecar: &PortsSidecar, opts: &Opts) -> Report {
    let t0 = std::time::Instant::now();
    let mut rep = Report { max_examples: opts.max_examples, ..Default::default() };
    rep.blocks = world.blocks.len();
    let pal_blk: Vec<Blk> = world.palette.iter().map(|s| Blk::from_block_string(s)).collect();
    let pal_canon: Vec<String> = world.palette.iter().map(|s| canon(s)).collect();

    // ---- 1. cells: locate, match templates, take ownership
    let mut owner: FxMap<Pos3, u32> = FxMap::default();
    let mut tmpl_canon: HashMap<&str, String> = HashMap::new();
    let mut placed: Vec<Option<Pos3>> = vec![None; nl.cells.len()];
    let pulse_pads: Vec<Pos3> = crate::celllib::seq::PULSE_PADS
        .iter()
        .flat_map(|(_, r)| r.iter().map(|&(x, y, z)| Pos3::new(x, y, z)))
        .collect();
    for (ci, cell) in nl.cells.iter().enumerate() {
        let Some(def) = lib.get(&cell.cell_type) else {
            rep.add("LVS.CELL.MISSING", || format!("{} ({}): no library cell", cell.name, cell.cell_type));
            continue;
        };
        let Some(o) = sidecar.cells.get(&cell.name) else {
            rep.add("LVS.CELL.MISSING", || format!("{} ({}): no location in the sidecar", cell.name, cell.cell_type));
            continue;
        };
        let o = Pos3::new(o[0], o[1], o[2]);
        placed[ci] = Some(o);
        rep.cells += 1;
        let pads = lib.dff_pulse && cell.cell_type.contains("DFF");
        let mut bad: Option<String> = None;
        for b in &def.blocks {
            let p = o + b.pos;
            let want = tmpl_canon.entry(b.block.as_str()).or_insert_with(|| canon(&b.block));
            let got = world.blocks.get(&p).map(|&i| pal_canon[i as usize].as_str());
            let is_air = want.as_str() == "minecraft:air";
            let ok = match got {
                None => is_air,
                Some(g) => {
                    g == want.as_str() || (pads && pulse_pads.contains(&b.pos) && strip_delay(g) == strip_delay(want))
                }
            };
            if !ok && bad.is_none() {
                bad = Some(format!(
                    "{} ({}) at {}: template {} = {}, world has {}",
                    cell.name,
                    cell.cell_type,
                    fmt_p(o),
                    fmt_p(b.pos),
                    want,
                    got.unwrap_or("air")
                ));
            }
            if is_air {
                continue;
            }
            if let Some(prev) = owner.insert(p, ci as u32) {
                if prev != ci as u32 {
                    rep.add("LVS.CELL.OVERLAP", || {
                        format!("{} and {} both own {}", nl.cells[prev as usize].name, cell.name, fmt_p(p))
                    });
                }
            }
        }
        if let Some(m) = bad {
            rep.add("LVS.CELL.MISMATCH", || m);
        }
    }

    // ---- ports (sidecar pads)
    let mut port_pads: Vec<(String, Pos3, bool, NetId)> = Vec::new(); // name, pos, is_input, net
    let mut known: std::collections::HashSet<String> = Default::default();
    for port in &nl.ports {
        let multi = port.net_ids.len() > 1;
        for (bi, &net) in port.net_ids.iter().enumerate() {
            let name = if multi { format!("{}[{}]", port.name, bi) } else { port.name.clone() };
            known.insert(name.clone());
            let (map, input) = match port.direction {
                PortDir::Input => (&sidecar.inputs, true),
                PortDir::Output => (&sidecar.outputs, false),
                PortDir::InOut => {
                    rep.add("LVS.PORT", || format!("{name}: inout ports are not supported"));
                    continue;
                }
            };
            if !input {
                if let Some(&v) = sidecar.const_outputs.get(&name) {
                    // a constant output has no pad; the sidecar says which value
                    let ok = (net == CONST1_NET && v) || (net == CONST0_NET && !v);
                    if !ok || map.contains_key(&name) {
                        rep.add("LVS.PORT", || format!("{name}: sidecar constant {v} / pad, netlist net {net}"));
                    }
                    continue;
                }
            }
            match map.get(&name) {
                Some(q) => port_pads.push((name, Pos3::new(q[0], q[1], q[2]), input, net)),
                None => rep.add("LVS.PORT", || format!("{name}: no pad in the sidecar")),
            }
        }
    }
    for n in sidecar.inputs.keys().chain(sidecar.outputs.keys()).chain(sidecar.const_outputs.keys()) {
        if !known.contains(n) {
            rep.add("LVS.PORT", || format!("sidecar pad {n} is not a netlist port bit"));
        }
    }
    let input_pad: std::collections::HashSet<Pos3> = port_pads.iter().filter(|x| x.2).map(|x| x.1).collect();
    // pad lamps: the sidecar names the pads that stand on one; the lamp is the
    // block directly under that pad
    let mut lamp_at: FxMap<Pos3, &str> = FxMap::default();
    for (name, q) in &sidecar.lamps {
        let q = Pos3::new(q[0], q[1], q[2]);
        match port_pads.iter().find(|x| &x.0 == name) {
            Some(pad) if pad.1 == Pos3::new(q.x, q.y + 1, q.z) => {
                lamp_at.insert(q, name.as_str());
            }
            Some(pad) => rep.add("LVS.PORT", || {
                format!("lamp of {name} at {}: not directly under its pad {}", fmt_p(q), fmt_p(pad.1))
            }),
            None => rep.add("LVS.PORT", || format!("sidecar lamp {name}: no such pad")),
        }
    }
    // with a lamp key on, every pad it covers stands on a lamp
    if opts.lamps.any() {
        let wanted: std::collections::HashSet<String> =
            crate::export::lamps_wanted(nl, opts.lamps).into_iter().collect();
        for (name, p, _, _) in &port_pads {
            if wanted.contains(name) && !sidecar.lamps.contains_key(name) {
                rep.add("LVS.PORT", || format!("{name} pad {}: no lamp under it (the lamp key is on)", fmt_p(*p)));
            }
        }
    }

    // ---- 2. layout + unexplained blocks
    let mut lay = Layout::new();
    lay.cells.reserve(world.blocks.len());
    for (&p, &id) in &world.blocks {
        let mut blk = pal_blk[id as usize];
        let dc = match owner.get(&p) {
            Some(&ci) => DCell { blk, origin: o_cell(ci as usize), key: KEY_NONE },
            None => {
                // the harness (and a vanilla user) puts a lever on every input pad
                if input_pad.contains(&p) && blk == Blk::Wire {
                    blk = Blk::Lever;
                }
                DCell { blk, origin: if is_element(blk) { O_ROUTED } else { O_SUPPORT }, key: KEY_NONE }
            }
        };
        lay.cells.insert(p, dc);
    }
    for (&p, &id) in &world.blocks {
        if owner.contains_key(&p) {
            continue;
        }
        let blk = lay.blk(p);
        let below = Pos3::new(p.x, p.y - 1, p.z);
        let above = Pos3::new(p.x, p.y + 1, p.z);
        let ok = match blk {
            Blk::Wire | Blk::Repeater(_) => true,
            Blk::Lever => input_pad.contains(&p),
            Blk::Solid if pal_canon[id as usize] == "minecraft:redstone_lamp" => lamp_at.contains_key(&p),
            Blk::Solid => {
                pal_canon[id as usize] == "minecraft:stone"
                    && !lamp_at.contains_key(&p)
                    && matches!(
                        lay.blk(above),
                        Blk::Wire | Blk::Repeater(_) | Blk::Comparator(_) | Blk::Lever | Blk::Torch
                    )
            }
            _ => false,
        };
        if !ok {
            rep.add("LVS.BLOCK.UNEXPLAINED", || format!("{} {}", fmt_p(p), world.palette[id as usize]));
        }
        if matches!(blk, Blk::Wire | Blk::Repeater(_) | Blk::Lever) && lay.blk(below) != Blk::Solid {
            rep.add("LVS.BLOCK.UNSUPPORTED", || format!("{} {:?} on {:?}", fmt_p(p), blk, lay.blk(below)));
        }
    }

    // ---- 3. elements + directed edges (CSR)
    let mut elems: Vec<Pos3> = lay.cells.iter().filter(|(_, c)| is_element(c.blk)).map(|(p, _)| *p).collect();
    elems.sort_by_key(|p| (p.y, p.z, p.x));
    let eid: FxMap<Pos3, u32> = elems.iter().enumerate().map(|(i, p)| (*p, i as u32)).collect();
    let mut off: Vec<u32> = Vec::with_capacity(elems.len() + 1);
    let mut adj: Vec<(u32, K)> = Vec::new();
    for &p in &elems {
        off.push(adj.len() as u32);
        edges_of(&lay, p, &mut |dst, k| {
            if let Some(&d) = eid.get(&dst) {
                adj.push((d, k));
            }
        });
    }
    off.push(adj.len() as u32);
    rep.elements = elems.len();
    rep.edges = adj.len();
    let out = |e: u32| &adj[off[e as usize] as usize..off[e as usize + 1] as usize];
    let cell_of: Vec<u32> = elems.iter().map(|p| owner.get(p).copied().unwrap_or(NONE)).collect();
    drop(owner);

    // ---- 4. pins and pin nodes
    let mut pins: Vec<PinRec> = Vec::new();
    let mut node_of: Vec<u32> = vec![NONE; elems.len()];
    let mut node_pins: Vec<Vec<u32>> = Vec::new();
    // cell pin key -> pin index (netlist endpoint lookup)
    let mut pin_index: HashMap<(u32, &str), u32> = HashMap::new();
    let mut port_index: HashMap<&str, u32> = HashMap::new();
    for (ci, cell) in nl.cells.iter().enumerate() {
        let (Some(o), Some(def)) = (placed[ci], lib.get(&cell.cell_type)) else { continue };
        for (name, nets) in &cell.connections {
            if !nets.is_empty() && !def.ports.iter().any(|p| &p.name == name) {
                rep.add("LVS.PIN", || format!("{}.{}: connected in the netlist, no such pin in {}", cell.name, name, cell.cell_type));
            }
            if nets.len() > 1 {
                rep.add("LVS.PIN", || format!("{}.{}: {} bits on a one-bit pin", cell.name, name, nets.len()));
            }
        }
        for port in &def.ports {
            let p = o + port.position;
            let input = port.direction == PortDirection::Input;
            let Some(&e) = eid.get(&p).filter(|&&e| cell_of[e as usize] == ci as u32) else {
                rep.add("LVS.PIN", || {
                    format!("{}.{} at {}: {:?}, not an element of the cell", cell.name, port.name, fmt_p(p), lay.blk(p))
                });
                continue;
            };
            let pi = pins.len() as u32;
            pins.push(PinRec {
                name: format!("{}.{}", cell.name, port.name),
                net: cell.connections.get(&port.name).and_then(|v| v.first()).copied(),
                input,
                strength: if input { port.min_strength } else { port.drive_strength },
                elem: e,
            });
            pin_index.insert((cell.id, port.name.as_str()), pi);
            if node_of[e as usize] != NONE {
                node_pins[node_of[e as usize] as usize].push(pi);
                continue;
            }
            let nid = node_pins.len() as u32;
            node_pins.push(vec![pi]);
            node_of[e as usize] = nid;
            if lay.blk(p) == Blk::Wire {
                let mut stack = vec![p];
                while let Some(q) = stack.pop() {
                    for (n, _) in lay.wire_neighbors(q) {
                        let Some(&ne) = eid.get(&n) else { continue };
                        if cell_of[ne as usize] == ci as u32 && node_of[ne as usize] == NONE && lay.blk(n) == Blk::Wire {
                            node_of[ne as usize] = nid;
                            stack.push(n);
                        }
                    }
                }
            }
        }
    }
    let driven: std::collections::HashSet<NetId> =
        nl.nets.iter().filter(|n| n.driver.is_some() && n.id != CONST1_NET).map(|n| n.id).collect();
    for (name, p, input, net) in &port_pads {
        let Some(&e) = eid.get(p).filter(|&&e| cell_of[e as usize] == NONE) else {
            if !*input && !driven.contains(net) && lay.blk(*p) == Blk::Air && *net != CONST1_NET {
                // an output tied to 0 (or undriven) whose pad was never built:
                // nothing there, so it reads 0
                rep.add("LVS.PORT.UNBUILT", || format!("{name} pad {}: constant-0 output, no pad block", fmt_p(*p)));
            } else {
                rep.add("LVS.PORT", || format!("{name} pad {}: {:?}, no routing element", fmt_p(*p), lay.blk(*p)));
            }
            continue;
        };
        let want = if *input { Blk::Lever } else { Blk::Wire };
        if lay.blk(*p) != want {
            rep.add("LVS.PORT", || format!("{name} pad {}: {:?}, expected {:?}", fmt_p(*p), lay.blk(*p), want));
        }
        let pi = pins.len() as u32;
        pins.push(PinRec {
            name: format!("port:{name}"),
            net: Some(*net),
            input: !*input, // an input port DRIVES its net; an output port is a sink
            strength: if *input { 15 } else { 1 },
            elem: e,
        });
        port_index.insert(name.as_str(), pi);
        if node_of[e as usize] != NONE {
            node_pins[node_of[e as usize] as usize].push(pi);
        } else {
            node_of[e as usize] = node_pins.len() as u32;
            node_pins.push(vec![pi]);
        }
    }
    let interior = |e: u32| cell_of[e as usize] != NONE && node_of[e as usize] == NONE;
    let elem_desc = |e: u32| {
        let p = elems[e as usize];
        let who = match cell_of[e as usize] {
            NONE => "routing".to_string(),
            c => {
                let c = &nl.cells[c as usize];
                match node_of[e as usize] {
                    NONE => format!("{} ({}) interior", c.name, c.cell_type),
                    n => format!("{} pin node", pins[node_pins[n as usize][0] as usize].name),
                }
            }
        };
        format!("{} {:?} [{}]", fmt_p(p), lay.blk(p), who)
    };

    // ---- leaks (LEAK.OUT is decided after the floods, see below)
    let mut leak_out: Vec<(u32, u32, K)> = Vec::new();
    for src in 0..elems.len() as u32 {
        let cs = cell_of[src as usize];
        for &(dst, k) in out(src) {
            let cd = cell_of[dst as usize];
            if interior(dst) && cs != cd {
                rep.add("LVS.LEAK.IN", || format!("{} -> {} ({:?})", elem_desc(src), elem_desc(dst), k));
            } else if interior(src) && cd != cs {
                leak_out.push((src, dst, k));
            }
        }
    }

    // ---- cell context: internal edges in the world == template in isolation
    let mut tmpl_edges: HashMap<&str, Vec<(Pos3, Pos3, K)>> = HashMap::new();
    for (ci, cell) in nl.cells.iter().enumerate() {
        let (Some(o), Some(def)) = (placed[ci], lib.get(&cell.cell_type)) else { continue };
        let want = tmpl_edges.entry(cell.cell_type.as_str()).or_insert_with(|| template_edges(def));
        let mut got: Vec<(Pos3, Pos3, K)> = Vec::with_capacity(want.len());
        for b in &def.blocks {
            let Some(&e) = eid.get(&(o + b.pos)) else { continue };
            if cell_of[e as usize] != ci as u32 {
                continue;
            }
            for &(d, k) in out(e) {
                if cell_of[d as usize] == ci as u32 {
                    let rel = |q: Pos3| Pos3::new(q.x - o.x, q.y - o.y, q.z - o.z);
                    got.push((b.pos, rel(elems[d as usize]), k));
                }
            }
        }
        got.sort_by_key(|(a, b, k)| (a.x, a.y, a.z, b.x, b.y, b.z, *k));
        got.dedup();
        if &got != want {
            let missing = want.iter().find(|x| got.binary_search_by_key(&key(x), key).is_err());
            let extra = got.iter().find(|x| want.binary_search_by_key(&key(x), key).is_err());
            rep.add("LVS.CELL.CTX", || {
                format!(
                    "{} ({}) at {}: {} internal edges vs {} in the template; first missing {:?}, first extra {:?}",
                    cell.name,
                    cell.cell_type,
                    fmt_p(o),
                    got.len(),
                    want.len(),
                    missing,
                    extra
                )
            });
        }
    }

    // ---- 5. floods from every driver
    let drivers: Vec<u32> = (0..pins.len() as u32).filter(|&i| !pins[i as usize].input).collect();
    rep.drivers = drivers.len();
    let mut seen: Vec<u32> = vec![0; elems.len()];
    let mut first: Vec<u32> = vec![NONE; elems.len()];
    let mut sstamp: Vec<u32> = vec![0; elems.len()];
    let mut strength: Vec<u8> = vec![0; elems.len()];
    let mut reached: Vec<Vec<u32>> = vec![Vec::new(); pins.len()];
    let mut arrival: Vec<HashMap<u32, i32>> = vec![HashMap::new(); pins.len()];
    let mut contended = 0usize;
    for (di, &d) in drivers.iter().enumerate() {
        let ep = di as u32 + 1;
        let start = pins[d as usize].elem;
        // topology (any edge kind, including locks and side inputs)
        let mut stack = vec![start];
        seen[start as usize] = ep;
        let mut touched: Vec<u32> = Vec::new();
        while let Some(e) = stack.pop() {
            match first[e as usize] {
                NONE => first[e as usize] = d,
                f if f != d => {
                    if cell_of[e as usize] == NONE {
                        contended += 1;
                        rep.add("LVS.CONTENTION", || {
                            format!("{} reached from {} and {}", elem_desc(e), pins[f as usize].name, pins[d as usize].name)
                        });
                    }
                }
                _ => {}
            }
            if node_of[e as usize] != NONE {
                touched.push(node_of[e as usize]);
            }
            for &(n, _) in out(e) {
                if seen[n as usize] != ep && !interior(n) {
                    seen[n as usize] = ep;
                    stack.push(n);
                }
            }
        }
        touched.sort();
        touched.dedup();
        for nid in touched {
            for &p in &node_pins[nid as usize] {
                if p != d {
                    reached[d as usize].push(p);
                }
            }
        }
        // strength (signal edges only), label-correcting max strength
        // a dust or comparator pin drives what the cell model says; a lever
        // or repeater pin drives 15
        let s0 = match lay.blk(elems[start as usize]) {
            Blk::Wire | Blk::Comparator(_) => pins[d as usize].strength.clamp(0, 15) as u8,
            _ => 15,
        };
        let mut work = vec![start];
        sstamp[start as usize] = ep;
        strength[start as usize] = s0;
        while let Some(e) = work.pop() {
            let s = strength[e as usize];
            if s == 0 {
                continue;
            }
            let src = lay.blk(elems[e as usize]);
            for &(n, k) in out(e) {
                if is_lock(k) || interior(n) {
                    continue;
                }
                let dstb = lay.blk(elems[n as usize]);
                // dust loses 1 per block; a repeater or lever (directly or
                // through the solid it strongly powers) gives 15; a comparator
                // passes its own level on; a powered repeater input is 15
                let v: u8 = match (src, dstb) {
                    (Blk::Wire, Blk::Wire) => s - 1,
                    (Blk::Comparator(_), Blk::Wire | Blk::Comparator(_)) => s,
                    (_, Blk::Wire) => 15,
                    (_, Blk::Repeater(_)) => 15,
                    (_, Blk::Comparator(_)) => s,
                    _ => 0,
                };
                let cur = if sstamp[n as usize] == ep { strength[n as usize] } else { 0 };
                if v > cur {
                    sstamp[n as usize] = ep;
                    strength[n as usize] = v;
                    work.push(n);
                }
            }
        }
        for &p in &reached[d as usize] {
            let e = pins[p as usize].elem;
            let a = if sstamp[e as usize] == ep { strength[e as usize] as i32 } else { 0 };
            let a = match lay.blk(elems[e as usize]) {
                Blk::Wire => a,
                _ if a > 0 => 15,
                _ => 0,
            };
            arrival[d as usize].insert(p, a);
        }
    }
    let _ = contended;

    // A cell's output driver (an interior element with a designed edge into
    // an output pin node of its own cell) that also powers a routing block
    // directly is not a new connection when that routing block belongs to the
    // same driver's net (the flood from that output pin reached it, and no
    // other driver did): the element's state IS that output. Info only.
    for (src, dst, k) in leak_out {
        let cs = cell_of[src as usize];
        let same = out(src).iter().any(|&(n, _)| {
            cell_of[n as usize] == cs
                && node_of[n as usize] != NONE
                && node_pins[node_of[n as usize] as usize]
                    .iter()
                    .any(|&p| !pins[p as usize].input && first[dst as usize] == p)
        });
        if same {
            rep.add("LVS.LEAK.SAME", || format!("{} -> {} ({:?})", elem_desc(src), elem_desc(dst), k));
        } else {
            rep.add("LVS.LEAK.OUT", || format!("{} -> {} ({:?})", elem_desc(src), elem_desc(dst), k));
        }
    }

    // ---- 6. compare with the netlist
    let endpoint = |cid: u32, port: &str| -> Option<u32> {
        if cid == u32::MAX {
            port_index.get(port).copied()
        } else {
            pin_index.get(&(cid, port)).copied()
        }
    };
    for net in &nl.nets {
        let drv = net.driver.as_ref().and_then(|(c, p)| endpoint(*c, p));
        for (c, p) in &net.sinks {
            let Some(s) = endpoint(*c, p) else { continue }; // missing pin/pad already reported
            rep.expected += 1;
            if net.id == CONST1_NET {
                rep.add("LVS.CONST1", || format!("{} is tied to 1", pins[s as usize].name));
                continue;
            }
            let Some(d) = drv else {
                if net.driver.is_some() {
                    rep.add("LVS.OPEN", || format!("net {}: driver not located; sink {}", net.id, pins[s as usize].name));
                }
                // undriven / constant-0 sinks: nothing may reach them (checked as SHORT below)
                if net.driver.is_none() {
                    rep.expected -= 1;
                }
                continue;
            };
            match arrival[d as usize].get(&s) {
                None => rep.add("LVS.OPEN", || {
                    format!("net {} ({}): {} -/-> {}", net.id, net.name.as_deref().unwrap_or("?"), pins[d as usize].name, pins[s as usize].name)
                }),
                Some(&a) if a < pins[s as usize].strength.max(1) => rep.add("LVS.WEAK", || {
                    format!(
                        "net {}: {} -> {} arrives at {} < {}",
                        net.id, pins[d as usize].name, pins[s as usize].name, a, pins[s as usize].strength
                    )
                }),
                Some(_) => rep.matched += 1,
            }
        }
    }
    for &d in &drivers {
        let dn = pins[d as usize].net;
        for &p in &reached[d as usize] {
            let pr = &pins[p as usize];
            if !pr.input {
                rep.add("LVS.CONTENTION", || format!("driver {} reaches driver {}", pins[d as usize].name, pr.name));
            } else if pr.net != dn || dn.is_none() {
                rep.add("LVS.SHORT", || {
                    format!(
                        "driver {} (net {:?}) reaches {} (net {:?})",
                        pins[d as usize].name, dn, pr.name, pr.net
                    )
                });
            }
        }
    }
    // ---- 7. pad lamps: lit by the pad's net and nothing else
    for (&l, &name) in &lamp_at {
        if world.get(l).map(canon).as_deref() != Some("minecraft:redstone_lamp") {
            rep.add("LVS.PORT", || {
                format!("lamp of {name} at {}: the world has {}", fmt_p(l), world.get(l).unwrap_or("air"))
            });
            continue;
        }
        let Some(&pi) = port_index.get(name) else { continue }; // pad already reported
        let pad = &pins[pi as usize];
        // an input port drives its own net; an output port's lamp follows the net's driver
        let want = if !pad.input {
            Some(pi)
        } else {
            pad.net
                .and_then(|n| nl.nets.iter().find(|x| x.id == n))
                .and_then(|n| n.driver.as_ref())
                .and_then(|(c, p)| endpoint(*c, p))
        };
        let mut srcs: Vec<Pos3> = Vec::new();
        lay.lamp_sources(l, &mut |s| srcs.push(s));
        srcs.sort_by_key(|p| (p.y, p.z, p.x));
        srcs.dedup();
        for s in srcs {
            let Some(&e) = eid.get(&s) else { continue };
            if e == pad.elem {
                continue; // the pad itself: its connection is checked as OPEN / SHORT
            }
            let f = first[e as usize];
            if f == NONE || Some(f) != want {
                rep.add("LVS.LAMP", || {
                    format!(
                        "lamp of {name} at {}: can be lit by {}, driven by {}",
                        fmt_p(l),
                        elem_desc(e),
                        if f == NONE { "no located driver".to_string() } else { pins[f as usize].name.clone() }
                    )
                });
            }
        }
    }
    // floating routing: no driver reaches it
    for e in 0..elems.len() {
        if cell_of[e] == NONE && first[e] == NONE {
            rep.add("LVS.FLOAT", || elem_desc(e as u32));
        }
    }
    if opts.extract {
        for &d in &drivers {
            let mut v: Vec<String> = arrival[d as usize]
                .iter()
                .filter(|(p, a)| pins[**p as usize].input && **a >= pins[**p as usize].strength.max(1))
                .map(|(p, _)| pins[*p as usize].name.clone())
                .collect();
            v.sort();
            rep.extracted.push((pins[d as usize].name.clone(), v));
        }
        rep.extracted.sort();
    }
    rep.secs = t0.elapsed().as_secs_f64();
    rep
}

fn key(x: &(Pos3, Pos3, K)) -> (i32, i32, i32, i32, i32, i32, K) {
    (x.0.x, x.0.y, x.0.z, x.1.x, x.1.y, x.1.z, x.2)
}

/// LVS on a schematic file and its `<stem>.ports.json` sidecar.
pub fn check_file(nl: &Netlist, lib: &CellLibrary, schem: &Path, opts: &Opts) -> Result<Report> {
    let t0 = std::time::Instant::now();
    let side_path = schem.with_extension("ports.json");
    let sidecar: PortsSidecar = serde_json::from_str(
        &std::fs::read_to_string(&side_path).with_context(|| format!("missing sidecar {}", side_path.display()))?,
    )?;
    anyhow::ensure!(
        !sidecar.cells.is_empty() || nl.cells.is_empty(),
        "{} has no cell locations (exported before LVS existed?)",
        side_path.display()
    );
    let mut world = World::read(schem)?;
    for (p, b) in &opts.edits {
        world.set(*p, b);
    }
    let mut rep = check(nl, lib, &world, &sidecar, opts);
    let (mut lo, mut hi) = ([i32::MAX; 3], [i32::MIN; 3]);
    for p in world.blocks.keys() {
        for (i, v) in [p.x, p.y, p.z].into_iter().enumerate() {
            lo[i] = lo[i].min(v);
            hi[i] = hi[i].max(v);
        }
    }
    if lo[0] <= hi[0] {
        rep.extent = [hi[0] - lo[0] + 1, hi[1] - lo[1] + 1, hi[2] - lo[2] + 1];
    }
    rep.secs = t0.elapsed().as_secs_f64();
    Ok(rep)
}

/// Sign-off step: runs when `signoff.lvs` is on; prints the report, records
/// metrics `lvs` / `lvs_errors` / `lvs_s`, fails on any error.
pub fn signoff(nl: &Netlist, lib: &CellLibrary, schem: &Path) -> Result<()> {
    if !crate::config::get().signoff.lvs {
        return Ok(());
    }
    let opts = Opts {
        max_examples: crate::config::get().signoff.drc_examples,
        lamps: crate::export::ExportOpts::from_config(),
        ..Default::default()
    };
    let rep = check_file(nl, lib, schem, &opts)?;
    print!("{}", rep.summary());
    crate::run::metric("lvs", if rep.pass() { "PASS" } else { "FAIL" });
    crate::run::metric("lvs_errors", rep.errors());
    crate::run::metric("lvs_s", (rep.secs * 100.0).round() / 100.0);
    // the deliverable's size, from the file itself
    crate::run::metric("blocks", rep.blocks);
    crate::run::metric("box", format!("{}x{}x{}", rep.extent[0], rep.extent[1], rep.extent[2]));
    anyhow::ensure!(rep.pass(), "SIGN-OFF FAIL: LVS: {} errors on {}", rep.errors(), schem.display());
    Ok(())
}
