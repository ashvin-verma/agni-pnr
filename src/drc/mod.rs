//! Independent DRC/ERC sign-off checker on the FINAL layout.
//!
//! The router enforces its physical/electrical rules on its own internal
//! occupancy grid (`src/router/mod.rs` passability + `check_path_invariants`).
//! This module is a second opinion that never looks at that grid: it takes
//! the exported block map (`export::assemble_layout`, exactly what the
//! .schem contains), the intended net ownership of every routed block and
//! cell pin, and the per-pin strength model (`CellPort`), and re-derives
//! connectivity from the redstone semantics of MCHPRS rev 8734f72
//! (`mchprs_redstone` lib.rs / wire/mod.rs). Rule IDs, classes and ground
//! truth are documented in docs/rule_deck.md; `RULES` below is the same
//! table in code.
//!
//! Model (static "can power" relation, see docs/rule_deck.md §Model):
//! - wire<->wire: flat cardinal neighbours; staircase diagonals when the
//!   cell above the LOWER wire is not solid; wire directly on wire.
//! - wire -> solid below and solids it POINTS into (dynamic MCHPRS shape),
//!   wire -> repeater/comparator whose input faces it.
//! - torch -> all 6 neighbours except its attach block; strong -> block above.
//! - lever -> all 6 neighbours; strong -> attach block.
//! - repeater/comparator -> its front block (strong if solid); repeater
//!   front into a perpendicular repeater's side = lock.
//! - powered solid -> repeaters reading it, torches attached to it; a
//!   STRONGLY powered solid additionally drives every wire on its 6 faces.
//!
//! Each conducting element gets a potential key (a net id, or a unique
//! cell-internal node id). An edge src->dst between blocks of different
//! origins (or two different cells) is legal only when the potentials
//! agree; edges inside one cell instance are "designed" and trusted
//! (celllib geometries are verified separately by the MCHPRS gate tests).

#[cfg(test)]
mod mc_tests;

use crate::celllib::{CellLibrary, Direction, PortDirection, Pos3};
use crate::export::Placed;
use crate::netlist::Netlist;
use crate::placer::Placement;
use crate::router::RoutingResult;
use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

// ---------------------------------------------------------------- hashing

/// FxHash: Pos3 keys are hashed ~100M times on picorv32; SipHash is 3-5x
/// slower and buys nothing here.
#[derive(Default, Clone, Copy)]
pub struct Fx(u64);
impl Hasher for Fx {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.write_u64(*b as u64);
        }
    }
    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn write_i32(&mut self, v: i32) {
        self.write_u64(v as u32 as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    fn write_usize(&mut self, v: usize) {
        self.write_u64(v as u64);
    }
}
pub type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<Fx>>;

// ---------------------------------------------------------------- rule deck

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cat {
    Drc,
    Erc,
    /// vanilla-parity rules: behaviour that differs between MCHPRS and
    /// vanilla Minecraft (docs/vanilla_compat.md)
    Van,
    /// analog nets (`Netlist::analog_nets`)
    Ana,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// physically breaks the circuit (in MCHPRS and/or vanilla)
    Hard,
    /// good-practice / router-model constraint; violating it does not by
    /// itself break the circuit
    Practice,
    /// informational (e.g. sinks the router itself reported unrouted)
    Info,
}

pub struct RuleInfo {
    pub id: &'static str,
    pub cat: Cat,
    pub class: Class,
    pub what: &'static str,
}

macro_rules! rule {
    ($id:expr, $c:ident, $k:ident, $w:expr) => {
        RuleInfo { id: $id, cat: Cat::$c, class: Class::$k, what: $w }
    };
}

/// The rule deck (mirrors docs/rule_deck.md).
pub const RULES: &[RuleInfo] = &[
    rule!("DRC.OWN.1", Drc, Hard, "two owners claim one block (net/net, routed block in a cell body)"),
    rule!("DRC.OWN.2", Drc, Hard, "input-port pad not owned by its net's wire (sim-mc swaps every pad for a lever)"),
    rule!("DRC.VIA.1", Drc, Hard, "path step is not a unit horizontal move with |dy|<=1"),
    rule!("DRC.HR.1", Drc, Hard, "staircase head (cell above the lower step) is solid or a wire"),
    rule!("DRC.SUP.1", Drc, Hard, "wire/repeater/torch/lever without a solid block below (vanilla pops it; MCHPRS ignores); dust may also lie on glass"),
    rule!("ERC.DRV.1", Erc, Hard, "first hop off an input lever climbs a staircase (a lever cannot power an up-diagonal)"),
    rule!("DRC.REP.1", Drc, Practice, "repeater input/output are not same-y same-net conductors"),
    rule!("DRC.SP.1", Drc, Practice, "foreign routed conductor cardinally adjacent at the same level"),
    rule!("DRC.SP.2", Drc, Practice, "foreign routed conductor cardinally adjacent one level up/down"),
    rule!("DRC.SP.4", Drc, Practice, "routed conductor at cardinal dy in {-1,0,1} of a foreign cell block"),
    rule!("DRC.PIN.3", Drc, Practice, "input pin not fed from due north at pin level / extra feeder"),
    rule!("DRC.PIN.2", Drc, Practice, "input pin E/W flank (y, y-1) holds a routed wire or support"),
    rule!("DRC.PIN.1", Drc, Practice, "foreign conductor inside an input pin's north approach column"),
    rule!("DRC.PAD.1", Drc, Practice, "block above pad level in the open sky of a pinned pad (place.pads, place.pad_clearance)"),
    rule!("ERC.SHORT.1", Erc, Hard, "flat cardinal wire contact between different potentials"),
    rule!("ERC.SHORT.2", Erc, Hard, "staircase-diagonal wire contact (non-solid head) between potentials"),
    rule!("ERC.SHORT.3", Erc, Hard, "wire directly on wire between potentials (MCHPRS conducts)"),
    rule!("ERC.HOT.1", Erc, Hard, "torch strong-powers the block above; a foreign consumer touches it"),
    rule!("ERC.HOT.2", Erc, Hard, "lever strong-powers its attach block; a foreign consumer touches it"),
    rule!("ERC.HOT.3", Erc, Hard, "repeater strong-powers the solid in front; a foreign consumer touches it"),
    rule!("ERC.HOT.4", Erc, Hard, "wire weak-powers a solid that a foreign torch/repeater reads"),
    rule!("ERC.DRV.2", Erc, Hard, "torch directly powers an adjacent foreign wire/repeater"),
    rule!("ERC.DRV.3", Erc, Hard, "lever directly powers an adjacent foreign wire/repeater"),
    rule!("ERC.LAMP.1", Erc, Hard, "pad lamp can be lit by a potential other than its pad's net (the display would lie)"),
    rule!("ERC.DIO.3", Erc, Hard, "repeater input driven by a foreign potential"),
    rule!("ERC.DIO.4", Erc, Hard, "repeater output drives a foreign conductor"),
    rule!("ERC.DIO.5", Erc, Hard, "repeater output faces the side of a foreign repeater (locks it)"),
    rule!("ERC.SHAPE.1", Erc, Hard, "cell wire lost a designed pointing into a cell solid (bent pin)"),
    rule!("ERC.SHAPE.2", Erc, Hard, "cell wire gained a pointing into a cell consumer solid"),
    rule!("ERC.OPEN.1", Erc, Hard, "sink not reached from its driver through the final blocks"),
    rule!("ERC.OPEN.UNROUTED", Erc, Info, "sink the router itself left unrouted"),
    rule!("ERC.STR.2", Erc, Hard, "arrival strength at a sink below the pin's min_strength"),
    rule!("ERC.LOOP.1", Erc, Hard, "repeater inside a same-net feedback loop within its own branch (self-latch)"),
    rule!("ERC.LOOP.3", Erc, Hard, "repeater inside a feedback loop closed through a cell's own wires behind the net's pin"),
    rule!("ERC.LOOP.2", Erc, Hard, "repeater inside a same-net feedback loop closed by another branch (cross-branch bypass)"),
    rule!("VAN.SUP.2", Van, Hard, "wall torch whose attach block is not solid (vanilla pops it; MCHPRS ignores)"),
    rule!("VAN.STACK.1", Van, Hard, "dust directly on dust, any nets (conducts in MCHPRS; unsupported in vanilla)"),
    rule!("VAN.BLK.1", Van, Hard, "block outside the vanilla-parity palette (pistons, observers, containers, cauldrons, ...)"),
    rule!("VAN.BURN.1", Van, Practice, "torch may turn off >= 8 times in 30 rt (vanilla burnout; static all-sources event-slot bound, a screen; sign-off uses the per-cycle bound and measurement)"),
    rule!("VAN.PRI.1", Van, Hard, "diode faces a diode that faces back at it (tick priority differs: MCHPRS Highest, vanilla not prioritized)"),
    rule!("VAN.PRI.2", Van, Practice, "lock race tied on tick priority (lock and locked repeater both face a diode): order then depends on update order, which differs from vanilla"),
    rule!("VAN.CHUNK.1", Van, Info, "16x16 chunks the build spans: all must be force-loaded in vanilla (count = chunks)"),
    rule!("ANA.REP.1", Ana, Hard, "repeater or comparator on an analog net (strength regenerated, value lost)"),
    rule!("ANA.LEN.1", Ana, Hard, "analog sink loses more strength than the net's dust budget"),
    rule!("ANA.STR.1", Ana, Hard, "analog sink strength differs from the router's tree prediction (merge or shortcut)"),
];

/// Blocks whose behaviour is the same in MCHPRS rev 8734f72 and vanilla Java
/// Edition for everything the compiler relies on (docs/vanilla_compat.md).
/// Anything else in a cell or macro is flagged by VAN.BLK.1.
pub const VANILLA_PALETTE: &[&str] = &[
    "minecraft:air",
    "minecraft:stone",
    "minecraft:sandstone",
    "minecraft:redstone_wire",
    "minecraft:repeater",
    "minecraft:comparator",
    "minecraft:redstone_torch",
    "minecraft:redstone_wall_torch",
    "minecraft:lever",
    "minecraft:redstone_block",
    "minecraft:glass",
    // the support under a port pad with export.output_lamps / input_lamps: an opaque
    // full block that conducts like stone, lit while anything powers it (docs/pads.md)
    "minecraft:redstone_lamp",
];

pub fn vanilla_block(s: &str) -> bool {
    let name = s.split('[').next().unwrap_or(s);
    VANILLA_PALETTE.contains(&name)
}

pub fn rule_info(id: &str) -> Option<&'static RuleInfo> {
    RULES.iter().find(|r| r.id == id)
}

/// Vanilla rules (config key `signoff.vanilla_rules`, default ON; env
/// `AGNI_VANILLA=0` opts out, for experiments only). On: every simulation
/// runs the settled vanilla deliverable loaded without priming
/// (`McSim::load`), the per-cycle (workload) torch burnout bound fails
/// sign-off, and `build` also writes `<out>.vanilla.schem`. The static
/// all-sources burnout bound is PRACTICE either way (it ignores logical
/// masking: 14% of pico_soc's torches exceed it, MCHPRS measures at most 2
/// turn-offs per 30 rt).
pub fn vanilla_rules() -> bool {
    crate::config::get().signoff.vanilla_rules
}

/// Effective class of a rule (strict vanilla mode promotes VAN.BURN.1).
pub fn class_of(r: &RuleInfo) -> Class {
    r.class
}

// ---------------------------------------------------------------- blocks

/// Cardinal direction index: 0=N(-z) 1=S(+z) 2=E(+x) 3=W(-x).
const DIRS: [(i32, i32); 4] = [(0, -1), (0, 1), (1, 0), (-1, 0)];
const fn opp(d: u8) -> u8 {
    d ^ 1
}
fn step(p: Pos3, d: u8) -> Pos3 {
    let (dx, dz) = DIRS[d as usize];
    Pos3::new(p.x + dx, p.y, p.z + dz)
}
fn up(p: Pos3) -> Pos3 {
    Pos3::new(p.x, p.y + 1, p.z)
}
fn down(p: Pos3) -> Pos3 {
    Pos3::new(p.x, p.y - 1, p.z)
}
fn six(p: Pos3) -> [Pos3; 6] {
    [step(p, 0), step(p, 1), step(p, 2), step(p, 3), up(p), down(p)]
}
fn dir_of(d: Direction) -> u8 {
    match d {
        Direction::North => 0,
        Direction::South => 1,
        Direction::East => 2,
        Direction::West => 3,
        _ => 0,
    }
}

/// Static block kind. Facings follow MCHPRS: a diode at p with facing f
/// reads its input at p+f and outputs at p-f; a wall torch with facing f is
/// attached to p-f.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blk {
    Air,
    Solid,
    /// non-solid but `is_transparent` (glass, slabs, ...)
    Transparent,
    /// any other non-solid, non-redstone block
    Other,
    Wire,
    Repeater(u8),
    Comparator(u8),
    Torch,
    WallTorch(u8),
    Lever,
}

impl Blk {
    pub fn from_block_string(s: &str) -> Blk {
        use mchprs_blocks::blocks::{Block, LeverFace};
        use mchprs_blocks::BlockDirection as D;
        let d = |f: D| match f {
            D::North => 0,
            D::South => 1,
            D::East => 2,
            D::West => 3,
        };
        match crate::sim::mc::parse_block_string(s) {
            None => Blk::Other,
            Some(b) => match b {
                Block::Air {} => Blk::Air,
                Block::RedstoneWire(_) => Blk::Wire,
                Block::Repeater(r) => Blk::Repeater(d(r.facing)),
                Block::Comparator(c) => Blk::Comparator(d(c.facing)),
                Block::RedstoneTorch { .. } => Blk::Torch,
                Block::RedstoneWallTorch { facing, .. } => Blk::WallTorch(d(facing)),
                Block::Lever { face: LeverFace::Floor, .. } => Blk::Lever,
                b if b.is_solid() => Blk::Solid,
                b if b.is_transparent() => Blk::Transparent,
                _ => Blk::Other,
            },
        }
    }
    fn is_diode(self) -> bool {
        matches!(self, Blk::Repeater(_) | Blk::Comparator(_))
    }
    /// active element (gets a potential key)
    fn is_element(self) -> bool {
        matches!(
            self,
            Blk::Wire | Blk::Repeater(_) | Blk::Comparator(_) | Blk::Torch | Blk::WallTorch(_) | Blk::Lever
        )
    }
    fn needs_support(self) -> bool {
        matches!(self, Blk::Wire | Blk::Repeater(_) | Blk::Comparator(_) | Blk::Torch | Blk::Lever)
    }
}

pub const O_ROUTED: u32 = 0;
pub const O_SUPPORT: u32 = 1;
/// origin of netlist cell index c
pub const fn o_cell(c: usize) -> u32 {
    c as u32 + 2
}
pub const KEY_NONE: u32 = u32::MAX;
const KEY_INTERNAL: u32 = 1 << 31;

#[derive(Debug, Clone, Copy)]
pub struct DCell {
    pub blk: Blk,
    pub origin: u32,
    /// potential key: net id, KEY_INTERNAL|n for a cell-internal node,
    /// KEY_NONE for solids/air
    pub key: u32,
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // strength: informational (NetSpec carries the checked value)
pub struct Pin {
    pub net: u32,
    pub origin: u32,
    pub input: bool,
    /// input: min_strength; output: drive_strength
    pub strength: i32,
}

#[derive(Debug, Clone)]
pub struct NetSpec {
    pub net: u32,
    /// driver position and its strength (a lever drives 15)
    pub driver: Option<(Pos3, i32)>,
    /// sink positions and their minimum arrival strength
    pub sinks: Vec<(Pos3, i32)>,
}

#[derive(Default)]
pub struct Layout {
    pub cells: FxMap<Pos3, DCell>,
    pub pins: FxMap<Pos3, Pin>,
    pub nets: Vec<NetSpec>,
    /// routed branch paths (net, cells) for path-geometry rules
    pub paths: Vec<(u32, Vec<Pos3>)>,
    /// cell blocks within cardinal±1y of a pin are electrically that pin's
    /// own node (router hazard_owner); value = pin net
    pub hazard_owner: FxMap<Pos3, u32>,
    /// violations discovered while assembling (overlaps)
    pre: Vec<(&'static str, Pos3, String)>,
    /// analog nets: net -> (dust budget, router-predicted sink strengths)
    pub analog: FxMap<u32, (i32, Vec<(Pos3, i32)>)>,
    /// pad lamps (`export.output_lamps` / `input_lamps`): (lamp block, the pad's net)
    pub lamps: Vec<(Pos3, u32)>,
    /// open sky of the pinned pads (`place.pads`, `place.pad_clearance`):
    /// (x, z) -> pad y; nothing may be above that level in the column
    pub sky: FxMap<(i32, i32), i32>,
    next_internal: u32,
}

#[derive(Debug, Clone)]
pub struct Opts {
    /// model sim-mc's lever swap at top-level input ports
    pub levers: bool,
    /// pin approach column depth for DRC.PIN.1
    pub stub_depth: i32,
    /// examples kept per rule
    pub max_examples: usize,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            levers: true,
            stub_depth: crate::config::get().signoff.drc_stub_depth,
            max_examples: crate::config::get().signoff.drc_examples,
        }
    }
}

// ---------------------------------------------------------------- building

impl Layout {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    /// Put one block (test/micro-layout API). `key` is the net for routed
    /// blocks; cell blocks get keys in `finalize`.
    pub fn put(&mut self, p: Pos3, block: &str, origin: u32, key: u32) {
        self.cells.insert(p, DCell { blk: Blk::from_block_string(block), origin, key });
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn add_pin(&mut self, p: Pos3, pin: Pin) {
        self.pins.insert(p, pin);
    }

    /// Build from a finished PnR result (what `export_schem` would write).
    pub fn from_flow(
        netlist: &Netlist,
        celllib: &CellLibrary,
        placement: &Placement,
        routing: &RoutingResult,
        opts: &Opts,
    ) -> Layout {
        Self::from_flow_with(netlist, celllib, placement, routing, opts, crate::export::ExportOpts::from_config())
    }

    /// `from_flow` with the export options given.
    pub fn from_flow_with(
        netlist: &Netlist,
        celllib: &CellLibrary,
        placement: &Placement,
        routing: &RoutingResult,
        opts: &Opts,
        export: crate::export::ExportOpts,
    ) -> Layout {
        let mut lay = Layout::new();
        // routed ownership + net/net overlap
        let mut owner: FxMap<Pos3, u32> = FxMap::default();
        for w in &routing.wires {
            for &p in &w.path {
                match owner.get(&p) {
                    Some(&o) if o != w.net_id => lay.pre.push((
                        "DRC.OWN.1",
                        p,
                        format!("routed cell shared by nets {o} and {}", w.net_id),
                    )),
                    Some(_) => {}
                    None => {
                        owner.insert(p, w.net_id);
                    }
                }
            }
            lay.paths.push((w.net_id, w.path.clone()));
        }
        // cell block positions (pre-overwrite) for overlap detection
        let mut cell_at: FxMap<Pos3, usize> = FxMap::default();
        for (ci, cell) in netlist.cells.iter().enumerate() {
            let (Some(cp), Some(def)) =
                (placement.cell_positions.get(&cell.id), celllib.get(&cell.cell_type))
            else {
                continue;
            };
            for bp in &def.blocks {
                if let Some(&other) = cell_at.get(&(*cp + bp.pos)) {
                    if other != ci {
                        lay.pre.push((
                            "DRC.OWN.1",
                            *cp + bp.pos,
                            format!("cells {} and {} overlap", netlist.cells[other].name, cell.name),
                        ));
                    }
                }
                cell_at.insert(*cp + bp.pos, ci);
            }
            for port in &def.ports {
                let Some(&net) = cell.connections.get(&port.name).and_then(|v| v.first()) else {
                    continue;
                };
                let input = port.direction == PortDirection::Input;
                lay.pins.insert(
                    *cp + port.position,
                    Pin {
                        net,
                        origin: o_cell(ci),
                        input,
                        strength: if input { port.min_strength } else { port.drive_strength },
                    },
                );
            }
        }
        // the exported block map
        let placed = crate::export::assemble_layout_with(netlist, celllib, placement, routing, export);
        // lamps: the block and the net of the pad above it
        let port_net: HashMap<String, u32> = netlist
            .ports
            .iter()
            .flat_map(|p| {
                let multi = p.net_ids.len() > 1;
                p.net_ids.iter().enumerate().map(move |(i, n)| {
                    (if multi { format!("{}[{}]", p.name, i) } else { p.name.clone() }, *n)
                })
            })
            .collect();
        for (name, lamp) in crate::export::lamp_blocks(netlist, placement, &placed, export) {
            lay.lamps.push((lamp, port_net.get(&name).copied().unwrap_or(KEY_NONE)));
        }
        lay.sky = placement.open_sky(crate::config::get().place.pad_clearance).into_iter().collect();
        let mut cache: HashMap<&str, Blk> = HashMap::new();
        lay.cells.reserve(placed.len());
        for (p, b) in placed.iter() {
            let dc = match b {
                Placed::Cell { cell, block } => {
                    let blk = *cache.entry(block).or_insert_with(|| Blk::from_block_string(block));
                    if !vanilla_block(block) {
                        lay.pre.push(("VAN.BLK.1", *p, format!("cell {} uses {block}", netlist.cells[*cell].name)));
                    }
                    if let Some(&net) = owner.get(p) {
                        let ok = lay.pins.get(p).map_or(false, |pin| pin.net == net);
                        if !ok {
                            lay.pre.push((
                                "DRC.OWN.1",
                                *p,
                                format!(
                                    "net {net} routed through cell {} body ({block})",
                                    netlist.cells[*cell].name
                                ),
                            ));
                        }
                    }
                    DCell { blk, origin: o_cell(*cell), key: KEY_NONE }
                }
                Placed::Wire { net } => DCell { blk: Blk::Wire, origin: O_ROUTED, key: *net },
                Placed::Repeater { rep } => {
                    let r = &routing.repeaters[*rep];
                    if let Some(&ci) = cell_at.get(p) {
                        lay.pre.push((
                            "DRC.OWN.1",
                            *p,
                            format!("repeater overwrites a block of cell {}", netlist.cells[ci].name),
                        ));
                    }
                    let key = owner.get(p).copied().unwrap_or(KEY_NONE);
                    if key == KEY_NONE {
                        lay.pre.push(("DRC.OWN.1", *p, "repeater on no routed path".into()));
                    }
                    DCell { blk: Blk::Repeater(dir_of(r.facing)), origin: O_ROUTED, key }
                }
                Placed::Support | Placed::Lamp => DCell { blk: Blk::Solid, origin: O_SUPPORT, key: KEY_NONE },
            };
            lay.cells.insert(*p, dc);
        }
        drop(placed);

        // nets: drivers and sinks
        let port_pos = |name: &str| placement.port_positions.get(name).copied();
        // cell id -> index map (netlist ids are not guaranteed dense)
        let by_id: HashMap<u32, usize> = netlist.cells.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
        let pin_fast = |cid: u32, port: &str| -> Option<(Pos3, i32)> {
            let &ci = by_id.get(&cid)?;
            let cell = &netlist.cells[ci];
            let def = celllib.get(&cell.cell_type)?;
            let cp = placement.cell_positions.get(&cid)?;
            let pt = def.ports.iter().find(|p| p.name == port)?;
            let s = if pt.direction == PortDirection::Input { pt.min_strength } else { pt.drive_strength };
            Some((*cp + pt.position, s))
        };
        for net in &netlist.nets {
            let driver = match &net.driver {
                Some((cid, port)) if *cid == u32::MAX => port_pos(port).map(|p| {
                    // sim-mc (McSim::load) swaps EVERY input-port pad for a
                    // floor lever, whatever block is there — model exactly that
                    if opts.levers {
                        let prev = lay.cells.get(&p).copied();
                        let own = matches!(prev, Some(c) if c.origin == O_ROUTED
                            && c.blk == Blk::Wire && (c.key == net.id || c.key == KEY_NONE));
                        // an empty pad belongs to an unrouted net (reported as
                        // ERC.OPEN.UNROUTED); only a FOREIGN block there is OWN.2
                        if !own && prev.is_some() {
                            lay.pre.push((
                                "DRC.OWN.2",
                                p,
                                format!(
                                    "input-port pad of net {} ({} sinks) holds {}; the harness lever replaces it",
                                    net.id,
                                    net.sinks.len(),
                                    prev.map(|c| format!("{:?} of {} (origin {})", c.blk, fmt_key(c.key), c.origin))
                                        .unwrap_or_default()
                                ),
                            ));
                        }
                        lay.cells.insert(p, DCell { blk: Blk::Lever, origin: O_ROUTED, key: net.id });
                    }
                    (p, 15)
                }),
                Some((cid, port)) => pin_fast(*cid, port),
                None => None,
            };
            let mut sinks = Vec::new();
            for (cid, port) in &net.sinks {
                let s = if *cid == u32::MAX { port_pos(port).map(|p| (p, 1)) } else { pin_fast(*cid, port) };
                if let Some(s) = s {
                    sinks.push(s);
                }
            }
            if driver.is_some() || !sinks.is_empty() {
                lay.nets.push(NetSpec { net: net.id, driver, sinks });
            }
        }
        // top-level port wires are part of their net's routed node
        for spec in &lay.nets {
            for p in spec.driver.iter().map(|d| d.0).chain(spec.sinks.iter().map(|s| s.0)) {
                if let Some(c) = lay.cells.get_mut(&p) {
                    if c.origin == O_ROUTED && c.key == KEY_NONE {
                        c.key = spec.net;
                    }
                }
            }
        }
        for (&n, a) in &netlist.analog_nets {
            let pred: Vec<(Pos3, i32)> =
                routing.analog.iter().filter(|x| x.net == n).map(|x| (x.sink, x.strength)).collect();
            lay.analog.insert(n, (a.max_len, pred));
        }
        lay.finalize();
        lay
    }

    /// Assign potential keys to cell blocks and the pin hazard ownership.
    pub fn finalize(&mut self) {
        // pins carry their net
        let pins: Vec<(Pos3, Pin)> = self.pins.iter().map(|(p, v)| (*p, *v)).collect();
        for (p, pin) in &pins {
            if let Some(c) = self.cells.get_mut(p) {
                if c.blk == Blk::Wire || c.blk == Blk::Lever {
                    c.key = pin.net;
                }
            }
        }
        // flood each pin's net through its cell's own wires
        let mut stack: Vec<Pos3> = Vec::new();
        for (p, pin) in &pins {
            stack.push(*p);
            while let Some(q) = stack.pop() {
                let nb: Vec<Pos3> = self.wire_neighbors(q).map(|(n, _)| n).collect();
                for n in nb {
                    if let Some(c) = self.cells.get_mut(&n) {
                        if c.origin == pin.origin && c.blk == Blk::Wire && c.key == KEY_NONE {
                            c.key = pin.net;
                            stack.push(n);
                        }
                    }
                }
            }
        }
        // remaining cell wires: internal nodes
        let cell_wires: Vec<Pos3> = self
            .cells
            .iter()
            .filter(|(_, c)| c.origin >= 2 && c.blk == Blk::Wire && c.key == KEY_NONE)
            .map(|(p, _)| *p)
            .collect();
        for p in cell_wires {
            if self.cells[&p].key != KEY_NONE {
                continue;
            }
            let k = KEY_INTERNAL | self.next_internal;
            self.next_internal += 1;
            let o = self.cells[&p].origin;
            self.cells.get_mut(&p).unwrap().key = k;
            stack.push(p);
            while let Some(q) = stack.pop() {
                let nb: Vec<Pos3> = self.wire_neighbors(q).map(|(n, _)| n).collect();
                for n in nb {
                    if let Some(c) = self.cells.get_mut(&n) {
                        if c.origin == o && c.blk == Blk::Wire && c.key == KEY_NONE {
                            c.key = k;
                            stack.push(n);
                        }
                    }
                }
            }
        }
        // cell torches/diodes: the node they drive (a same-cell wire they
        // power; prefer a net-keyed one), else a fresh internal node
        let drivers: Vec<Pos3> = self
            .cells
            .iter()
            .filter(|(_, c)| c.origin >= 2 && c.blk.is_element() && c.blk != Blk::Wire && c.key == KEY_NONE)
            .map(|(p, _)| *p)
            .collect();
        for p in drivers {
            let c = self.cells[&p];
            let mut best = KEY_NONE;
            let cands: Vec<Pos3> = match c.blk {
                Blk::Repeater(f) | Blk::Comparator(f) => vec![step(p, opp(f))],
                Blk::Torch | Blk::WallTorch(_) => {
                    let a = self.attach(p, c.blk);
                    six(p).into_iter().filter(|q| Some(*q) != a).collect()
                }
                _ => vec![],
            };
            for q in cands {
                if let Some(d) = self.cells.get(&q) {
                    if d.origin == c.origin && d.blk == Blk::Wire && d.key != KEY_NONE {
                        if best == KEY_NONE || (best & KEY_INTERNAL != 0 && d.key & KEY_INTERNAL == 0) {
                            best = d.key;
                        }
                    }
                }
            }
            if best == KEY_NONE {
                best = KEY_INTERNAL | self.next_internal;
                self.next_internal += 1;
            }
            self.cells.get_mut(&p).unwrap().key = best;
        }
        // hazard ownership around pins (router own_hazards)
        for (p, pin) in &pins {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (0, 0)] {
                for dy in -1..=1 {
                    let n = Pos3::new(p.x + dx, p.y + dy, p.z + dz);
                    if self.cells.get(&n).map_or(false, |c| c.origin >= 2) {
                        self.hazard_owner.insert(n, pin.net);
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ queries

    #[inline]
    pub fn blk(&self, p: Pos3) -> Blk {
        self.cells.get(&p).map_or(Blk::Air, |c| c.blk)
    }
    #[inline]
    fn solid(&self, p: Pos3) -> bool {
        self.blk(p) == Blk::Solid
    }
    #[inline]
    fn wire(&self, p: Pos3) -> bool {
        self.blk(p) == Blk::Wire
    }
    #[inline]
    fn key(&self, p: Pos3) -> u32 {
        self.cells.get(&p).map_or(KEY_NONE, |c| c.key)
    }
    #[inline]
    fn origin(&self, p: Pos3) -> u32 {
        self.cells.get(&p).map_or(O_SUPPORT, |c| c.origin)
    }

    fn attach(&self, p: Pos3, b: Blk) -> Option<Pos3> {
        match b {
            Blk::Torch | Blk::Lever => Some(down(p)),
            Blk::WallTorch(f) => Some(step(p, opp(f))),
            _ => None,
        }
    }

    /// Wires electrically connected to the wire at p (MCHPRS
    /// calculate_power): flat cardinal; diagonal up iff the block above p
    /// is not solid and the side block is not transparent; diagonal down
    /// iff the side block is not solid; directly stacked. Returns
    /// (neighbor, kind) with kind 0=flat 1=diagonal 2=stack.
    pub(crate) fn wire_neighbors(&self, p: Pos3) -> impl Iterator<Item = (Pos3, u8)> + '_ {
        let up_solid = self.solid(up(p));
        let mut out: [(Pos3, u8); 6] = [(p, 255); 6];
        for d in 0..4u8 {
            let n = step(p, d);
            let nb = self.blk(n);
            if nb == Blk::Wire {
                out[d as usize] = (n, 0);
            } else if !up_solid && nb != Blk::Transparent && self.wire(up(n)) {
                out[d as usize] = (up(n), 1);
            } else if nb != Blk::Solid && self.wire(down(n)) {
                out[d as usize] = (down(n), 1);
            }
        }
        if self.wire(up(p)) {
            out[4] = (up(p), 2);
        }
        if self.wire(down(p)) {
            out[5] = (down(p), 2);
        }
        out.into_iter().filter(|(_, k)| *k != 255)
    }

    /// MCHPRS regulated wire shape at p (bit d set = points toward d),
    /// computed against `get` (lets ERC.SHAPE compare against the cell
    /// alone). wire/mod.rs get_side + get_regulated_sides.
    fn sides_with(&self, p: Pos3, get: &dyn Fn(Pos3) -> Blk) -> u8 {
        let up_solid = get(up(p)) == Blk::Solid;
        let mut m = 0u8;
        for d in 0..4u8 {
            let n = step(p, d);
            let nb = get(n);
            let conn = match nb {
                Blk::Wire | Blk::Comparator(_) | Blk::Torch | Blk::WallTorch(_) | Blk::Lever => true,
                Blk::Repeater(f) => f == d || f == opp(d),
                _ => false,
            };
            let on = conn
                || (!up_solid && get(up(n)) == Blk::Wire)
                || (nb != Blk::Solid && get(down(n)) == Blk::Wire);
            if on {
                m |= 1 << d;
            }
        }
        let none = |d: u8| m & (1 << d) == 0;
        let ns_none = none(0) && none(1);
        let ew_none = none(2) && none(3);
        let mut r = m;
        if none(0) && ew_none {
            r |= 1;
        }
        if none(1) && ew_none {
            r |= 2;
        }
        if none(2) && ns_none {
            r |= 4;
        }
        if none(3) && ns_none {
            r |= 8;
        }
        r
    }
    fn sides(&self, p: Pos3) -> u8 {
        self.sides_with(p, &|q| self.blk(q))
    }

    /// Consumers of a powered solid s: diodes reading it, torches attached
    /// to it, and (strong only) wires on its 6 faces.
    fn relay_consumers(&self, s: Pos3, strong: bool, f: &mut dyn FnMut(Pos3)) {
        for d in 0..4u8 {
            let n = step(s, d);
            match self.blk(n) {
                Blk::Repeater(fa) | Blk::Comparator(fa) if step(n, fa) == s => f(n),
                Blk::WallTorch(fa) if fa == d => f(n),
                _ => {}
            }
        }
        if self.blk(up(s)) == Blk::Torch {
            f(up(s));
        }
        if strong {
            for n in six(s) {
                if self.wire(n) {
                    f(n);
                }
            }
        }
    }

    /// Every element that powers the solid s (weak: wire on top / wire
    /// pointing in; strong: torch below, diode front, lever on top).
    fn relay_sources(&self, s: Pos3, f: &mut dyn FnMut(Pos3)) {
        let u = up(s);
        if matches!(self.blk(u), Blk::Wire | Blk::Lever) {
            f(u);
        }
        if matches!(self.blk(down(s)), Blk::Torch | Blk::WallTorch(_)) {
            f(down(s));
        }
        for d in 0..4u8 {
            let n = step(s, d);
            match self.blk(n) {
                Blk::Wire if self.sides(n) & (1 << opp(d)) != 0 => f(n),
                Blk::Repeater(fa) | Blk::Comparator(fa) if step(n, opp(fa)) == s => f(n),
                _ => {}
            }
        }
    }

    /// Every element that can light a redstone lamp at `l` (MCHPRS
    /// `redstone_lamp_should_be_lit`; vanilla: Minecraft Wiki, "Redstone Lamp"):
    /// a neighbour that powers it directly (dust on top or pointing at it, a
    /// diode facing it, a torch not attached to it, a lever), or whatever
    /// powers a solid block next to it, weakly or strongly (`relay_sources`).
    /// A lamp itself is such a solid: two lamps face to face light together.
    pub(crate) fn lamp_sources(&self, l: Pos3, f: &mut dyn FnMut(Pos3)) {
        for (i, n) in six(l).into_iter().enumerate() {
            match self.blk(n) {
                Blk::Solid => self.relay_sources(n, f),
                // i: 0..3 = the cardinal direction from l to n, 4 = up, 5 = down
                Blk::Wire => {
                    if i == 4 || (i < 4 && self.sides(n) & (1 << opp(i as u8)) != 0) {
                        f(n);
                    }
                }
                Blk::Repeater(fa) | Blk::Comparator(fa) if step(n, opp(fa)) == l => f(n),
                b @ (Blk::Torch | Blk::WallTorch(_)) if self.attach(n, b) != Some(l) => f(n),
                Blk::Lever => f(n),
                _ => {}
            }
        }
    }

    /// All static power edges out of element p: f(dst, via_solid, kind).
    pub(crate) fn out_edges(&self, p: Pos3, f: &mut dyn FnMut(Pos3, Option<Pos3>, Edge)) {
        let b = self.blk(p);
        match b {
            Blk::Wire => {
                for (n, k) in self.wire_neighbors(p) {
                    f(n, None, if k == 0 { Edge::Flat } else if k == 1 { Edge::Diag } else { Edge::Stack });
                }
                for d in 0..4u8 {
                    let n = step(p, d);
                    if let Blk::Repeater(fa) | Blk::Comparator(fa) = self.blk(n) {
                        if step(n, fa) == p {
                            f(n, None, Edge::WireToDiode);
                        }
                    }
                }
                let sides = self.sides(p);
                let mut solids: [Option<Pos3>; 5] = [None; 5];
                if self.solid(down(p)) {
                    solids[4] = Some(down(p));
                }
                for d in 0..4u8 {
                    if sides & (1 << d) != 0 && self.solid(step(p, d)) {
                        solids[d as usize] = Some(step(p, d));
                    }
                }
                for s in solids.into_iter().flatten() {
                    self.relay_consumers(s, false, &mut |c| f(c, Some(s), Edge::WeakRelay));
                }
            }
            Blk::Torch | Blk::WallTorch(_) => {
                let a = self.attach(p, b);
                for n in six(p) {
                    if Some(n) == a {
                        continue;
                    }
                    match self.blk(n) {
                        Blk::Wire => f(n, None, Edge::TorchDirect),
                        Blk::Repeater(fa) | Blk::Comparator(fa) if step(n, fa) == p => {
                            f(n, None, Edge::TorchDirect)
                        }
                        _ => {}
                    }
                }
                let s = up(p);
                if Some(s) != a && self.solid(s) {
                    self.relay_consumers(s, true, &mut |c| f(c, Some(s), Edge::StrongTorch));
                }
            }
            Blk::Lever => {
                for n in six(p) {
                    match self.blk(n) {
                        Blk::Wire => f(n, None, Edge::LeverDirect),
                        Blk::Repeater(fa) | Blk::Comparator(fa) if step(n, fa) == p => {
                            f(n, None, Edge::LeverDirect)
                        }
                        _ => {}
                    }
                }
                let s = down(p);
                if self.solid(s) {
                    self.relay_consumers(s, true, &mut |c| f(c, Some(s), Edge::StrongLever));
                }
            }
            Blk::Repeater(fa) | Blk::Comparator(fa) => {
                let o = step(p, opp(fa));
                match self.blk(o) {
                    Blk::Wire => f(o, None, Edge::DiodeOut),
                    Blk::Repeater(g) | Blk::Comparator(g) => {
                        if step(o, g) == p {
                            f(o, None, Edge::DiodeOut);
                        } else if g != fa && g != opp(fa) {
                            f(o, None, Edge::Lock);
                        }
                    }
                    Blk::Solid => {
                        self.relay_consumers(o, true, &mut |c| {
                            if c != p {
                                f(c, Some(o), Edge::StrongRep)
                            }
                        });
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Potentials an element may legally be driven by from outside its own
    /// cell: its own key for wires/levers/routed diodes; for cell torches
    /// and diodes, the keys of their designed input.
    fn expected_in(&self, dst: Pos3, out: &mut Vec<u32>) {
        let Some(c) = self.cells.get(&dst) else { return };
        let designed_sources = |s: Pos3, out: &mut Vec<u32>| {
            self.relay_sources(s, &mut |q| {
                if self.origin(q) == c.origin {
                    out.push(self.key(q));
                }
            });
        };
        match c.blk {
            Blk::Wire | Blk::Lever => out.push(c.key),
            Blk::Repeater(f) | Blk::Comparator(f) => {
                if c.origin < 2 {
                    out.push(c.key);
                } else {
                    let i = step(dst, f);
                    match self.blk(i) {
                        Blk::Solid => designed_sources(i, out),
                        _ => out.push(self.key(i)),
                    }
                }
            }
            Blk::Torch | Blk::WallTorch(_) => {
                if let Some(a) = self.attach(dst, c.blk) {
                    designed_sources(a, out);
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edge {
    Flat,
    Diag,
    Stack,
    WireToDiode,
    WeakRelay,
    TorchDirect,
    StrongTorch,
    LeverDirect,
    StrongLever,
    DiodeOut,
    StrongRep,
    Lock,
}

impl Edge {
    fn rule(self) -> &'static str {
        match self {
            Edge::Flat => "ERC.SHORT.1",
            Edge::Diag => "ERC.SHORT.2",
            Edge::Stack => "ERC.SHORT.3",
            Edge::WireToDiode => "ERC.DIO.3",
            Edge::WeakRelay => "ERC.HOT.4",
            Edge::TorchDirect => "ERC.DRV.2",
            Edge::StrongTorch => "ERC.HOT.1",
            Edge::LeverDirect => "ERC.DRV.3",
            Edge::StrongLever => "ERC.HOT.2",
            Edge::DiodeOut => "ERC.DIO.4",
            Edge::StrongRep => "ERC.HOT.3",
            Edge::Lock => "ERC.DIO.5",
        }
    }
}

// ---------------------------------------------------------------- report

#[derive(Debug, Clone)]
pub struct Violation {
    pub rule: &'static str,
    pub pos: Pos3,
    pub msg: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub counts: BTreeMap<&'static str, usize>,
    pub examples: Vec<Violation>,
    max_examples: usize,
    pub elements: usize,
    pub secs: f64,
}

impl Report {
    fn add(&mut self, rule: &'static str, pos: Pos3, msg: impl FnOnce() -> String) {
        let n = self.counts.entry(rule).or_insert(0);
        *n += 1;
        if *n <= self.max_examples {
            self.examples.push(Violation { rule, pos, msg: msg() });
        }
    }
    pub fn count(&self, rule: &str) -> usize {
        self.counts.get(rule).copied().unwrap_or(0)
    }
    pub fn hard(&self) -> usize {
        self.counts
            .iter()
            .filter(|(r, _)| rule_info(r).map_or(true, |i| class_of(i) == Class::Hard))
            .map(|(_, n)| n)
            .sum()
    }
    /// Per-rule summary table (every rule listed, zeros included).
    pub fn summary(&self) -> String {
        let mut s = format!(
            "DRC/ERC sign-off: {} elements checked in {:.1}s; {} HARD, {} total violations\n",
            self.elements,
            self.secs,
            self.hard(),
            self.counts.values().sum::<usize>()
        );
        s += "  rule                    cat  class       count  what\n";
        for r in RULES {
            s += &format!(
                "  {:<23} {:<4} {:<9} {:>7}  {}\n",
                r.id,
                match r.cat {
                    Cat::Drc => "DRC",
                    Cat::Erc => "ERC",
                    Cat::Van => "VAN",
                    Cat::Ana => "ANA",
                },
                match class_of(r) {
                    Class::Hard => "HARD",
                    Class::Practice => "PRACTICE",
                    Class::Info => "INFO",
                },
                self.count(r.id),
                r.what
            );
        }
        for v in &self.examples {
            s += &format!("  {} @ ({},{},{}): {}\n", v.rule, v.pos.x, v.pos.y, v.pos.z, v.msg);
        }
        s
    }
}

fn fmt_key(k: u32) -> String {
    if k == KEY_NONE {
        "none".into()
    } else if k & KEY_INTERNAL != 0 {
        format!("cell-node#{}", k & !KEY_INTERNAL)
    } else {
        format!("net {k}")
    }
}

// ---------------------------------------------------------------- checks

pub fn check(lay: &Layout, opts: &Opts) -> Report {
    let t0 = std::time::Instant::now();
    let mut rep = Report { max_examples: opts.max_examples, ..Default::default() };
    for (rule, p, msg) in &lay.pre {
        rep.add(rule, *p, || msg.clone());
    }
    let elems: Vec<Pos3> = lay.cells.iter().filter(|(_, c)| c.blk.is_element()).map(|(p, _)| *p).collect();
    rep.elements = elems.len();

    check_paths(lay, &mut rep);
    check_support(lay, &elems, &mut rep);
    check_edges(lay, &elems, &mut rep);
    check_shape(lay, &elems, &mut rep);
    check_spacing(lay, &elems, &mut rep);
    check_pins(lay, opts, &mut rep);
    check_nets(lay, &mut rep);
    check_pads(lay, &mut rep);
    rep.secs = t0.elapsed().as_secs_f64();
    rep
}

/// ERC.LAMP.1 / DRC.PAD.1 (docs/pads.md)
fn check_pads(lay: &Layout, rep: &mut Report) {
    for &(l, net) in &lay.lamps {
        lay.lamp_sources(l, &mut |s| {
            if lay.key(s) != net {
                rep.add("ERC.LAMP.1", l, || {
                    format!(
                        "lamp of net {net} can be lit by {:?} at {s:?} ({})",
                        lay.blk(s),
                        fmt_key(lay.key(s))
                    )
                });
            }
        });
    }
    if lay.sky.is_empty() {
        return;
    }
    for (p, c) in &lay.cells {
        if let Some(&y) = lay.sky.get(&(p.x, p.z)) {
            if p.y > y && c.blk != Blk::Air {
                rep.add("DRC.PAD.1", *p, || format!("{:?} above pad level {} in the open sky of a pinned pad", c.blk, y));
            }
        }
    }
}

/// DRC.VIA.1 / DRC.HR.1 / ERC.DRV.1 / DRC.REP.1
fn check_paths(lay: &Layout, rep: &mut Report) {
    for (net, path) in &lay.paths {
        for w in path.windows(2) {
            let (a, b) = (w[0], w[1]);
            let h = (a.x - b.x).abs() + (a.z - b.z).abs();
            let dy = (a.y - b.y).abs();
            if h != 1 || dy > 1 {
                rep.add("DRC.VIA.1", a, || format!("net {net}: step {a:?}->{b:?}"));
                continue;
            }
            if dy == 1 {
                let lower = if a.y < b.y { a } else { b };
                let head = up(lower);
                if matches!(lay.blk(head), Blk::Solid | Blk::Wire) {
                    rep.add("DRC.HR.1", head, || {
                        format!("net {net}: staircase {a:?}->{b:?} head is {:?}", lay.blk(head))
                    });
                }
                // down-diagonal off a lever is live (the wire touches the
                // lever's strongly powered support); only climbing is dead
                if (lay.blk(a) == Blk::Lever && b.y > a.y) || (lay.blk(b) == Blk::Lever && a.y > b.y) {
                    rep.add("ERC.DRV.1", a, || format!("net {net}: staircase hop {a:?}->{b:?} off a lever"));
                }
            }
        }
    }
    for (p, c) in &lay.cells {
        if c.origin != O_ROUTED {
            continue;
        }
        if let Blk::Repeater(f) = c.blk {
            let i = step(*p, f);
            let o = step(*p, opp(f));
            let ok_in = matches!(lay.blk(i), Blk::Wire | Blk::Repeater(_) | Blk::Lever) && lay.key(i) == c.key;
            let ok_out = matches!(lay.blk(o), Blk::Wire | Blk::Repeater(_)) && lay.key(o) == c.key;
            if !ok_in || !ok_out {
                rep.add("DRC.REP.1", *p, || {
                    format!(
                        "net {}: repeater in={:?}({}) out={:?}({})",
                        c.key,
                        lay.blk(i),
                        fmt_key(lay.key(i)),
                        lay.blk(o),
                        fmt_key(lay.key(o))
                    )
                });
            }
        }
    }
}

/// DRC.SUP.1
fn check_support(lay: &Layout, elems: &[Pos3], rep: &mut Report) {
    for &p in elems {
        let b = lay.blk(p);
        // dust may lie on glass, the one transparent block of `VANILLA_PALETTE`
        // (Minecraft Wiki, Redstone Dust): the one-way ladders of the tape bank
        // and the wave ROM. `wire_neighbors` models what it does to conduction
        let on_glass = b == Blk::Wire && lay.blk(down(p)) == Blk::Transparent;
        // levers are harness objects (sim-mc swaps them onto port pads)
        if b.needs_support() && b != Blk::Lever && !lay.solid(down(p)) && !on_glass {
            rep.add("DRC.SUP.1", p, || {
                format!("{:?} ({}) rests on {:?}", b, fmt_key(lay.key(p)), lay.blk(down(p)))
            });
        }
        if b == Blk::Wire && lay.blk(down(p)) == Blk::Wire {
            rep.add("VAN.STACK.1", p, || {
                format!("wire ({}) on wire ({})", fmt_key(lay.key(p)), fmt_key(lay.key(down(p))))
            });
        }
        let diode_dir = |q: Pos3| match lay.blk(q) {
            Blk::Repeater(g) | Blk::Comparator(g) => Some(g),
            _ => None,
        };
        if let Some(f) = diode_dir(p) {
            let front = step(p, opp(f));
            if let Some(g) = diode_dir(front) {
                if g == opp(f) {
                    rep.add("VAN.PRI.1", p, || format!("{:?} and {:?} at {:?} face each other", b, lay.blk(front), front));
                } else if g != f && matches!(lay.blk(p), Blk::Repeater(_)) && matches!(lay.blk(front), Blk::Repeater(_)) {
                    // p locks `front`; tie if front also faces a (non-head-on) diode
                    if diode_dir(step(front, opp(g))).map_or(false, |h| h != opp(g)) {
                        rep.add("VAN.PRI.2", p, || format!("lock {:?} -> {:?}: both Highest priority", p, front));
                    }
                }
            }
        }
        if let Blk::WallTorch(f) = b {
            let a = step(p, opp(f));
            if !lay.solid(a) {
                rep.add("VAN.SUP.2", p, || format!("wall torch attached to {:?}", lay.blk(a)));
            }
        }
    }
}

/// ERC.SHORT / STRONGPOWER / WEAKPOWER / TORCH / LEVER / DIODE / LOCK
fn check_edges(lay: &Layout, elems: &[Pos3], rep: &mut Report) {
    let mut exp: Vec<u32> = Vec::new();
    for &p in elems {
        let src = lay.cells[&p];
        lay.out_edges(p, &mut |dst, via, kind| {
            // wire-wire edges are symmetric: report once
            if matches!(kind, Edge::Flat | Edge::Diag | Edge::Stack)
                && (dst.x, dst.y, dst.z) < (p.x, p.y, p.z)
                && lay.blk(dst) == Blk::Wire
            {
                return;
            }
            let dorigin = lay.origin(dst);
            if src.origin >= 2 && src.origin == dorigin {
                return; // designed inside one cell instance
            }
            exp.clear();
            lay.expected_in(dst, &mut exp);
            if exp.contains(&src.key) {
                return;
            }
            rep.add(kind.rule(), p, || {
                format!(
                    "{:?} {} -> {:?} at {:?} {}{}",
                    src.blk,
                    fmt_key(src.key),
                    lay.blk(dst),
                    dst,
                    fmt_key(lay.key(dst)),
                    via.map(|s| format!(" via solid {s:?}")).unwrap_or_default()
                )
            });
        });
    }
}

/// ERC.SHAPE.1/2: a cell wire's pointing into a cell consumer solid must
/// match its pointing with the cell standing alone.
fn check_shape(lay: &Layout, elems: &[Pos3], rep: &mut Report) {
    for &p in elems {
        let c = lay.cells[&p];
        if c.origin < 2 || c.blk != Blk::Wire {
            continue;
        }
        let o = c.origin;
        let iso = |q: Pos3| -> Blk {
            match lay.cells.get(&q) {
                Some(d) if d.origin == o => d.blk,
                // exporter support directly under one of this cell's blocks
                Some(d) if d.origin == O_SUPPORT && lay.origin(up(q)) == o => d.blk,
                _ => Blk::Air,
            }
        };
        let s_iso = lay.sides_with(p, &iso);
        let s_fin = lay.sides(p);
        if s_iso == s_fin {
            continue;
        }
        for d in 0..4u8 {
            let t = step(p, d);
            let tc = match lay.cells.get(&t) {
                Some(tc) if tc.origin == o && tc.blk == Blk::Solid => tc,
                _ => continue,
            };
            let _ = tc;
            let mut has_consumer = false;
            lay.relay_consumers(t, false, &mut |_| has_consumer = true);
            if !has_consumer {
                continue;
            }
            let (a, b) = (s_iso & (1 << d) != 0, s_fin & (1 << d) != 0);
            if a && !b {
                rep.add("ERC.SHAPE.1", p, || {
                    format!("cell wire ({}) no longer points into consumer solid {t:?}", fmt_key(c.key))
                });
            } else if !a && b {
                rep.add("ERC.SHAPE.2", p, || {
                    format!("cell wire ({}) now points into consumer solid {t:?}", fmt_key(c.key))
                });
            }
        }
    }
}

/// DRC.SP.1 / DRC.SP.2 / DRC.SP.4 (router isolation model, geometric only)
fn check_spacing(lay: &Layout, elems: &[Pos3], rep: &mut Report) {
    for &p in elems {
        let c = lay.cells[&p];
        if c.origin != O_ROUTED {
            continue;
        }
        for d in 0..4u8 {
            for dy in -1..=1 {
                let n = step(Pos3::new(p.x, p.y + dy, p.z), d);
                let Some(nc) = lay.cells.get(&n) else { continue };
                if nc.origin == O_ROUTED {
                    if matches!(nc.blk, Blk::Wire | Blk::Repeater(_) | Blk::Lever)
                        && nc.key != c.key
                        && (n.x, n.y, n.z) > (p.x, p.y, p.z)
                    {
                        rep.add(if dy == 0 { "DRC.SP.1" } else { "DRC.SP.2" }, p, || {
                            format!("net {} within cardinal±1y of net {} at {n:?}", c.key, nc.key)
                        });
                    }
                } else if nc.origin >= 2 && nc.blk != Blk::Air {
                    if lay.hazard_owner.get(&n) != Some(&c.key) {
                        rep.add("DRC.SP.4", p, || {
                            format!("net {} within cardinal±1y of cell block {:?} at {n:?}", c.key, nc.blk)
                        });
                    }
                }
            }
        }
    }
}

/// DRC.PIN.3 / DRC.PIN.2 / DRC.PIN.1 (input pins)
fn check_pins(lay: &Layout, opts: &Opts, rep: &mut Report) {
    for (p, pin) in &lay.pins {
        if !pin.input || lay.blk(*p) != Blk::Wire {
            continue;
        }
        let north = Pos3::new(p.x, p.y, p.z - 1);
        let routed = |q: Pos3| lay.cells.get(&q).map_or(false, |c| c.origin == O_ROUTED);
        let reached = lay.wire_neighbors(*p).any(|(n, _)| routed(n));
        if reached {
            if !(routed(north) && lay.key(north) == pin.net && lay.wire(north)) {
                rep.add("DRC.PIN.3", *p, || format!("net {}: pin not fed from due north", pin.net));
            }
            for (n, _) in lay.wire_neighbors(*p) {
                if routed(n) && n != north {
                    rep.add("DRC.PIN.3", *p, || format!("net {}: extra feeder {n:?} ({})", pin.net, fmt_key(lay.key(n))));
                }
            }
        }
        for dx in [-1, 1] {
            for dy in [0, -1] {
                let q = Pos3::new(p.x + dx, p.y + dy, p.z);
                if let Some(c) = lay.cells.get(&q) {
                    // the support stone under a cell's own block (cmp XOR:
                    // the A/B branch wire beside the pin) is part of the cell
                    let cell_support = c.origin == O_SUPPORT
                        && lay.cells.get(&Pos3::new(q.x, q.y + 1, q.z)).map_or(false, |u| u.origin >= 2);
                    if c.origin < 2 && !cell_support {
                        rep.add("DRC.PIN.2", *p, || {
                            format!("net {}: flank {q:?} holds {:?} ({})", pin.net, c.blk, fmt_key(c.key))
                        });
                    }
                }
            }
        }
        'stub: for k in 1..=opts.stub_depth + 1 {
            for dy in -1..=1 {
                let q = Pos3::new(p.x, p.y + dy, p.z - k);
                if let Some(c) = lay.cells.get(&q) {
                    if c.origin == O_ROUTED && c.key != pin.net {
                        rep.add("DRC.PIN.1", *p, || {
                            format!("net {}: foreign {} at depth {k} ({q:?})", pin.net, fmt_key(c.key))
                        });
                        break 'stub;
                    }
                }
            }
        }
    }
}

/// ERC.OPEN / ERC.STRENGTH / ERC.LATCH: per-net strength propagation and
/// feedback-loop search over the net's own routed blocks + pins.
fn check_nets(lay: &Layout, rep: &mut Report) {
    // members by net: routed elements and pins
    let mut members: FxMap<u32, Vec<Pos3>> = FxMap::default();
    for (p, c) in &lay.cells {
        if c.key == KEY_NONE || c.key & KEY_INTERNAL != 0 || !c.blk.is_element() {
            continue;
        }
        if c.origin == O_ROUTED || lay.pins.get(p).map_or(false, |pin| pin.net == c.key) {
            members.entry(c.key).or_default().push(*p);
        }
    }
    // sink cells the router actually routed to (path endpoints)
    let mut routed_ends: FxMap<Pos3, u32> = FxMap::default();
    for (net, path) in &lay.paths {
        if let Some(l) = path.last() {
            routed_ends.insert(*l, *net);
        }
        if let Some(f) = path.first() {
            routed_ends.insert(*f, *net);
        }
    }
    // cell-internal wires that are part of a net's node (behind its pins):
    // used by the loop check only, they carry no strength to a pin
    let mut inner: FxMap<u32, Vec<Pos3>> = FxMap::default();
    for (p, c) in &lay.cells {
        if c.key != KEY_NONE
            && c.key & KEY_INTERNAL == 0
            && c.origin >= 2
            && c.blk == Blk::Wire
            && !lay.pins.get(p).map_or(false, |pin| pin.net == c.key)
        {
            inner.entry(c.key).or_default().push(*p);
        }
    }
    let empty = Vec::new();
    let mut idx: FxMap<Pos3, u32> = FxMap::default();
    let mut adj: Vec<Vec<(u32, Edge)>> = Vec::new();
    for spec in &lay.nets {
        let routed = members.get(&spec.net).unwrap_or(&empty);
        let n_routed = routed.len();
        let mem: Vec<Pos3> =
            routed.iter().chain(inner.get(&spec.net).unwrap_or(&empty)).copied().collect();
        idx.clear();
        for (i, p) in mem.iter().enumerate() {
            idx.insert(*p, i as u32);
        }
        adj.clear();
        adj.resize(mem.len(), Vec::new());
        for (i, &p) in mem.iter().enumerate() {
            lay.out_edges(p, &mut |dst, _, kind| {
                if kind == Edge::Lock {
                    return;
                }
                if let Some(&j) = idx.get(&dst) {
                    adj[i].push((j, kind));
                }
            });
        }
        // ---- strength: max-propagation
        let mut val = vec![0i32; mem.len()];
        let mut heap = std::collections::BinaryHeap::new();
        if let Some((dp, ds)) = spec.driver {
            if let Some(&i) = idx.get(&dp) {
                val[i as usize] = ds;
                heap.push((ds, i));
            }
        }
        while let Some((v, i)) = heap.pop() {
            if v < val[i as usize] {
                continue;
            }
            let src = lay.blk(mem[i as usize]);
            for &(j, kind) in &adj[i as usize] {
                if j as usize >= n_routed {
                    continue;
                }
                let nv = match (src, kind) {
                    (Blk::Wire, Edge::Flat | Edge::Diag | Edge::Stack) => v - 1,
                    (Blk::Wire, Edge::WireToDiode | Edge::WeakRelay) => {
                        if v >= 1 {
                            15
                        } else {
                            0
                        }
                    }
                    (Blk::Repeater(_) | Blk::Comparator(_), _) if v >= 1 => 15,
                    (Blk::Lever, _) => 15,
                    _ => 0,
                };
                if nv > val[j as usize] {
                    val[j as usize] = nv;
                    heap.push((nv, j));
                }
            }
        }
        for &(sp, smin) in &spec.sinks {
            let got = idx.get(&sp).map_or(0, |&i| val[i as usize]);
            if got <= 0 {
                let rule = if routed_ends.get(&sp) == Some(&spec.net) && spec.driver.is_some() {
                    "ERC.OPEN.1"
                } else {
                    "ERC.OPEN.UNROUTED"
                };
                rep.add(rule, sp, || format!("net {}: sink not reached from driver {:?}", spec.net, spec.driver));
            } else if got < smin {
                rep.add("ERC.STR.2", sp, || {
                    format!("net {}: arrives at {got}, pin needs {smin}", spec.net)
                });
            }
        }
        // ---- analog nets: no diode, budget, exact prediction
        if let Some((max_len, pred)) = lay.analog.get(&spec.net) {
            for &p in &mem[..n_routed] {
                if lay.blk(p).is_diode() {
                    rep.add("ANA.REP.1", p, || format!("net {}: {:?} on an analog net", spec.net, lay.blk(p)));
                }
            }
            let drive = spec.driver.map_or(15, |d| d.1);
            for &(sp, _) in &spec.sinks {
                let got = idx.get(&sp).map_or(0, |&i| val[i as usize]);
                if drive - got > *max_len {
                    rep.add("ANA.LEN.1", sp, || format!("net {}: arrives at {got} from {drive}, budget {max_len}", spec.net));
                }
                match pred.iter().find(|x| x.0 == sp) {
                    Some(&(_, want)) if want == got => {}
                    other => rep.add("ANA.STR.1", sp, || {
                        format!("net {}: propagation gives {got}, router predicted {:?}", spec.net, other.map(|x| x.1))
                    }),
                }
            }
        }
        // ---- latch: repeater in a non-trivial SCC
        if mem.iter().any(|p| lay.blk(*p).is_diode()) {
            let comp = tarjan(&adj);
            let mut size: FxMap<u32, u32> = FxMap::default();
            for &c in &comp {
                *size.entry(c).or_insert(0) += 1;
            }
            for (i, &p) in mem.iter().enumerate() {
                if lay.blk(p).is_diode() && size[&comp[i]] > 1 {
                    // LOOP.1 = the loop lies inside the repeater's own
                    // branch path; LOOP.2 = it needs another branch (C1)
                    let own: std::collections::HashSet<Pos3> = lay
                        .paths
                        .iter()
                        .filter(|(n, path)| *n == spec.net && path.contains(&p))
                        .flat_map(|(_, path)| path.iter().copied())
                        .collect();
                    let cross = mem.iter().enumerate().any(|(j, q)| {
                        comp[j] == comp[i] && !own.contains(q) && !lay.pins.contains_key(q)
                    });
                    let thru_cell = comp[n_routed..].contains(&comp[i]);
                    let rule = match (thru_cell, cross) {
                        (true, _) => "ERC.LOOP.3",
                        (_, true) => "ERC.LOOP.2",
                        _ => "ERC.LOOP.1",
                    };
                    if crate::config::get().diag.drc_loop_dump {
                        let cells: Vec<String> = mem
                            .iter()
                            .enumerate()
                            .filter(|(j, _)| comp[*j] == comp[i])
                            .map(|(_, q)| {
                                let path_ids: Vec<usize> = lay
                                    .paths
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, (n, pa))| *n == spec.net && pa.contains(q))
                                    .map(|(k, _)| k)
                                    .collect();
                                format!("({},{},{}){:?}{:?}", q.x, q.y, q.z, lay.blk(*q), path_ids)
                            })
                            .collect();
                        println!("LOOPDUMP {rule} net {} rep ({},{},{}) {:?}: {}", spec.net, p.x, p.y, p.z, lay.blk(p), cells.join(" "));
                    }
                    rep.add(rule, p, || {
                        format!(
                            "net {}: repeater output feeds back to its input (loop of {} blocks)",
                            spec.net,
                            size[&comp[i]]
                        )
                    });
                }
            }
        }
    }
}

/// Iterative Tarjan SCC; returns component id per node.
fn tarjan(adj: &[Vec<(u32, Edge)>]) -> Vec<u32> {
    let n = adj.len();
    const UNSEEN: u32 = u32::MAX;
    let mut index = vec![UNSEEN; n];
    let mut low = vec![0u32; n];
    let mut on = vec![false; n];
    let mut comp = vec![UNSEEN; n];
    let mut st: Vec<u32> = Vec::new();
    let mut call: Vec<(u32, usize)> = Vec::new();
    let mut next = 0u32;
    let mut ncomp = 0u32;
    for s in 0..n {
        if index[s] != UNSEEN {
            continue;
        }
        call.push((s as u32, 0));
        index[s] = next;
        low[s] = next;
        next += 1;
        st.push(s as u32);
        on[s] = true;
        while let Some(&mut (v, ref mut ei)) = call.last_mut() {
            let v = v as usize;
            if *ei < adj[v].len() {
                let w = adj[v][*ei].0 as usize;
                *ei += 1;
                if index[w] == UNSEEN {
                    index[w] = next;
                    low[w] = next;
                    next += 1;
                    st.push(w as u32);
                    on[w] = true;
                    call.push((w as u32, 0));
                } else if on[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                call.pop();
                if let Some(&(u, _)) = call.last() {
                    let u = u as usize;
                    low[u] = low[u].min(low[v]);
                }
                if low[v] == index[v] {
                    loop {
                        let w = st.pop().unwrap() as usize;
                        on[w] = false;
                        comp[w] = ncomp;
                        if w == v {
                            break;
                        }
                    }
                    ncomp += 1;
                }
            }
        }
    }
    comp
}

/// Convenience: build + check a finished PnR result.
pub fn run_flow(
    netlist: &Netlist,
    celllib: &CellLibrary,
    placement: &Placement,
    routing: &RoutingResult,
) -> Report {
    let opts = Opts::default();
    let lay = Layout::from_flow(netlist, celllib, placement, routing, &opts);
    // AGNI_DRC_PROBE=x,y,z: dump the 3x3x3 block neighbourhood (debug)
    if let Some(v) = crate::config::get().diag.drc_probe.clone() {
        let c: Vec<i32> = v.split(',').filter_map(|t| t.trim().parse().ok()).collect();
        if c.len() == 3 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let q = Pos3::new(c[0] + dx, c[1] + dy, c[2] + dz);
                        if let Some(d) = lay.cells.get(&q) {
                            println!("PROBE ({},{},{}) {:?} origin {} {}", q.x, q.y, q.z, d.blk, d.origin, fmt_key(d.key));
                        }
                    }
                }
            }
        }
    }
    let mut rep = check(&lay, &opts);
    vanilla_extras(&lay, netlist, celllib, placement, routing, &mut rep);
    rep
}

/// VAN.CHUNK.1 (INFO) and VAN.BURN.1 (static bound, one input change and
/// clock edges far apart: the settle-per-vector use; the clocked commands
/// repeat it at the real period).
fn vanilla_extras(
    lay: &Layout,
    netlist: &Netlist,
    celllib: &CellLibrary,
    placement: &Placement,
    routing: &RoutingResult,
    rep: &mut Report,
) {
    let (mut lo, mut hi) = (Pos3::new(i32::MAX, 0, i32::MAX), Pos3::new(i32::MIN, 0, i32::MIN));
    for p in lay.cells.keys() {
        lo = Pos3::new(lo.x.min(p.x), 0, lo.z.min(p.z));
        hi = Pos3::new(hi.x.max(p.x), 0, hi.z.max(p.z));
    }
    if lo.x <= hi.x {
        let (cx, cz) = ((hi.x - lo.x) / 16 + 2, (hi.z - lo.z) / 16 + 2);
        rep.counts.insert("VAN.CHUNK.1", (cx * cz) as usize);
        rep.examples.push(Violation {
            rule: "VAN.CHUNK.1",
            pos: lo,
            msg: format!(
                "{}x{} blocks span up to {}x{} chunks: force-load them all (export-vanilla writes the commands)",
                hi.x - lo.x + 1,
                hi.z - lo.z + 1,
                cx,
                cz
            ),
        });
    }
    let b = crate::sim::burnout::analyze(
        netlist,
        celllib,
        placement,
        routing,
        crate::sim::burnout::BurnCfg { period: None, high: 0, apply: 0 },
    );
    for h in &b.violations {
        rep.add("VAN.BURN.1", h.torch, || {
            format!("cell {} {}: {} event slots in 30 rt (bound {} turn-offs)", h.cell, h.cell_type, h.slots, h.slots.div_ceil(2))
        });
    }
    println!("{}", b.line());
}
