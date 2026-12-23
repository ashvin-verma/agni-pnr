//! MCHPRS-backed ground-truth simulation: load an exported .schem into an
//! in-memory MCHPRS world and run it on the real (interpreted) redstone
//! engine. Inputs are driven by placing levers at input-port positions;
//! outputs are read as redstone wire power at output-port positions.

use crate::export::PortsSidecar;
use anyhow::{bail, Context, Result};
use mchprs_blocks::blocks::Block;
use mchprs_blocks::BlockPos;
use mchprs_world::testing::TestWorld;
use mchprs_world::World;
use std::collections::HashMap;
use std::path::Path;

/// Vanilla parity mode of the MCHPRS fork (ashvin-verma/MCHPRS, branch agni-parity; see its
/// PARITY.md). Off (the default) gives upstream MCHPRS behaviour bit for bit. On turns on
/// torch burnout, stops dust from conducting to dust directly above or below, and checks
/// every group of same-tick, same-priority scheduled ticks for a race (an outcome that
/// depends on their order); `sim-mc` fails if it finds one.
/// Observers, pistons and the cauldron fixes are always on.
///
/// The default comes from the config (`Signoff::vanilla_parity`: `signoff.parity: true`, was
/// `AGNI_VANILLA_PARITY=1`, or `signoff.engine: mchprs-fork-vanilla`); [`set_vanilla_parity`]
/// overrides it (tests). It applies to every MCHPRS
/// world created afterwards, on the interpreted engine and redpiler alike (redpiler reads it
/// from the world when it compiles).
static VANILLA_PARITY: std::sync::OnceLock<std::sync::atomic::AtomicBool> = std::sync::OnceLock::new();

fn parity_flag() -> &'static std::sync::atomic::AtomicBool {
    VANILLA_PARITY.get_or_init(|| std::sync::atomic::AtomicBool::new(crate::config::get().signoff.vanilla_parity()))
}

pub fn set_vanilla_parity(on: bool) {
    parity_flag().store(on, std::sync::atomic::Ordering::SeqCst);
}

pub fn vanilla_parity() -> bool {
    parity_flag().load(std::sync::atomic::Ordering::SeqCst)
}

/// A new MCHPRS world in the current parity mode. Every agni world goes through this.
pub fn new_world(cx: i32, cy: i32, cz: i32) -> TestWorld {
    let mut w = TestWorld::new(cx, cy, cz);
    w.redstone.parity = if vanilla_parity() { mchprs_world::Parity::VANILLA } else { mchprs_world::Parity::LEGACY };
    w.redstone.check_races = vanilla_parity();
    w
}

/// Anything left to run: scheduled ticks, piston block events or moving blocks.
pub fn has_pending(w: &TestWorld) -> bool {
    !w.to_be_ticked.is_empty() || !w.redstone.block_events.is_empty() || !w.redstone.moving_blocks.is_empty()
}

/// Where the schematic gets pasted inside the TestWorld. Leaves room in
/// -x/-z (chunk-local) and below for support blocks.
pub(crate) const PASTE_ORIGIN: (i32, i32, i32) = (8, 16, 8);

/// Parse a celllib block string like
/// "minecraft:repeater[facing=north,delay=1]" into an MCHPRS Block.
pub fn parse_block_string(s: &str) -> Option<Block> {
    let (name, props) = match s.find('[') {
        Some(i) => (&s[..i], Some(s[i + 1..].trim_end_matches(']'))),
        None => (s, None),
    };
    let mut block = Block::from_name(name)?;
    if let Some(props) = props {
        let map: HashMap<&str, &str> = props
            .split(',')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.trim(), v.trim()))
            .collect();
        block.set_properties(map);
    }
    Some(block)
}

/// Does this block string need a solid support block beneath it?
pub fn needs_support(block: &str) -> bool {
    block.contains("redstone_wire")
        || block.contains("repeater")
        || block.contains("comparator")
        || (block.contains("redstone_torch") && !block.contains("wall_torch"))
        || block.contains("lever")
}

/// Place a cell definition's blocks into a world at `origin`, adding
/// sandstone supports beneath anything that needs one. Returns false if
/// any block string failed to parse.
pub fn place_cell_blocks(
    world: &mut TestWorld,
    blocks: &[crate::celllib::BlockPlacement],
    origin: BlockPos,
) -> bool {
    let mut ok = true;
    // supports first so components attach correctly
    for bp in blocks {
        if needs_support(&bp.block) {
            world.set_block(
                BlockPos::new(origin.x + bp.pos.x, origin.y + bp.pos.y - 1, origin.z + bp.pos.z),
                Block::Sandstone {},
            );
        }
    }
    for bp in blocks {
        let pos = BlockPos::new(origin.x + bp.pos.x, origin.y + bp.pos.y, origin.z + bp.pos.z);
        match parse_block_string(&bp.block) {
            Some(block) => {
                world.set_block(pos, block);
            }
            None => {
                log::error!("unparseable block string: {}", bp.block);
                ok = false;
            }
        }
    }
    ok
}


/// Walk every routed path and verify it is physically conductive in the
/// MCHPRS world: wires/repeaters present, staircase diagonals not cut,
/// supports present, repeater inputs facing the previous cell. Returns
/// the number of violations (each logged with world coordinates).
pub fn verify_physical(
    sim: &McSim,
    routing: &crate::router::RoutingResult,
    schem_origin: crate::celllib::Pos3,
) -> usize {
    use mchprs_blocks::BlockDirection;
    let to_world = |p: &crate::celllib::Pos3| {
        BlockPos::new(
            p.x - schem_origin.x + PASTE_ORIGIN.0,
            p.y - schem_origin.y + PASTE_ORIGIN.1,
            p.z - schem_origin.z + PASTE_ORIGIN.2,
        )
    };

    // Map every routed wire cell (world coords) to its owning net so we can
    // detect electrical shorts: two different nets whose wires sit within
    // cardinal±1y adjacency connect in redstone (same-level neighbour or
    // staircase diagonal) and short the nets together.
    let mut owner: HashMap<(i32, i32, i32), crate::netlist::NetId> = HashMap::new();
    for wire in &routing.wires {
        for p in &wire.path {
            let w = to_world(p);
            owner.insert((w.x, w.y, w.z), wire.net_id);
        }
    }
    let mut shorts = 0usize;

    let mut violations = 0;
    for wire in &routing.wires {
        let path = &wire.path;
        for i in 0..path.len() {
            // short check: any cardinal±1y neighbour owned by another net.
            // Same-level cardinal wires always connect. A staircase-diagonal
            // (dy=±1) pair connects ONLY if the block directly above the LOWER
            // wire is air — a solid block there cuts the diagonal, so it is
            // NOT a short (mirrors the intra-net staircase head-clearance rule
            // below). Checking that solid condition before flagging keeps this
            // from both missing real diagonal shorts and crying wolf on cut
            // ones.
            let wc = to_world(&path[i]);
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                for dy in -1..=1 {
                    if let Some(&on) = owner.get(&(wc.x + dx, wc.y + dy, wc.z + dz)) {
                        // count each unordered pair once (lower net id)
                        if on == wire.net_id || wire.net_id >= on {
                            continue;
                        }
                        let connects = if dy == 0 {
                            true
                        } else {
                            // world coords of the lower of the two wires
                            let lower = if dy > 0 {
                                wc
                            } else {
                                BlockPos::new(wc.x + dx, wc.y + dy, wc.z + dz)
                            };
                            let head = BlockPos::new(lower.x, lower.y + 1, lower.z);
                            matches!(sim.world.get_block(head), Block::Air {})
                        };
                        if connects {
                            log::warn!(
                                "net {} shorts to net {} at {:?}~{:?}",
                                wire.net_id, on, path[i],
                                crate::celllib::Pos3::new(
                                    path[i].x + dx, path[i].y + dy, path[i].z + dz
                                )
                            );
                            shorts += 1;
                        }
                    }
                }
            }
            let w = to_world(&path[i]);
            let block = sim.world.get_block(w);
            let conductive = matches!(
                block,
                Block::RedstoneWire(_) | Block::Repeater(_) | Block::Lever { .. }
            );
            if !conductive {
                log::warn!(
                    "net {}: path cell {:?} (world {:?}) is {:?}, not conductive",
                    wire.net_id, path[i], w, block
                );
                violations += 1;
                continue;
            }

            if let Block::Repeater(rep) = block {
                if i > 0 && i + 1 < path.len() {
                    let (prev, cur) = (path[i - 1], path[i]);
                    let expect = if prev.x < cur.x {
                        BlockDirection::West
                    } else if prev.x > cur.x {
                        BlockDirection::East
                    } else if prev.z < cur.z {
                        BlockDirection::North
                    } else {
                        BlockDirection::South
                    };
                    if rep.facing != expect {
                        log::warn!(
                            "net {}: repeater at {:?} faces {:?}, input should face {:?}",
                            wire.net_id, w, rep.facing, expect
                        );
                        violations += 1;
                    }
                }
            }

            if i + 1 < path.len() {
                let (a, b) = (path[i], path[i + 1]);
                if b.y != a.y {
                    let (lower, upper) = if b.y > a.y { (a, b) } else { (b, a) };
                    let head = to_world(&crate::celllib::Pos3::new(lower.x, lower.y + 1, lower.z));
                    let head_block = sim.world.get_block(head);
                    if !matches!(head_block, Block::Air {}) {
                        log::warn!(
                            "net {}: staircase {:?}->{:?} cut by {:?} above lower cell (world {:?})",
                            wire.net_id, a, b, head_block, head
                        );
                        violations += 1;
                    }
                    let support = to_world(&crate::celllib::Pos3::new(upper.x, upper.y - 1, upper.z));
                    let support_block = sim.world.get_block(support);
                    if matches!(support_block, Block::Air {} | Block::RedstoneWire(_)) {
                        log::warn!(
                            "net {}: staircase {:?}->{:?} upper wire unsupported ({:?} at world {:?})",
                            wire.net_id, a, b, support_block, support
                        );
                        violations += 1;
                    }
                }
            }
        }
    }
    if shorts > 0 {
        log::warn!("physical verification: {} inter-net shorts", shorts);
    }
    let total = violations + shorts;
    if total > 0 {
        log::warn!("physical verification: {} violations", total);
    } else {
        log::info!("physical verification: all routed paths conductive");
    }
    total
}

/// Pad lamps of a loaded world and the running result of their checks
/// (`McSim::judge_lamps`).
#[derive(Default)]
pub struct PadLamps {
    /// port bit -> the lamp block (the pad is the block above it)
    pub at: std::collections::BTreeMap<String, BlockPos>,
    /// instants at which the lamps were judged (vectors, or clocked output samples)
    pub samples: u64,
    /// vectors read while the world was still switching (sim-mc: the settle
    /// budget ran out); a clocked run never settles and does not count here
    pub unsettled: u64,
    /// lamp states judged
    pub checks: u64,
    /// lamp states not judged: the pad was dark, but not for the 2 rt a lamp
    /// takes to go dark
    pub unjudged: u64,
    /// judged lamp states that differ from the pad
    pub wrong_n: u64,
    /// the first of them: (rt, port bit, pad powered, lamp lit)
    pub wrong: Vec<(u64, String, bool, bool)>,
    /// port bit -> (seen lit, seen dark)
    pub seen: std::collections::BTreeMap<String, (bool, bool)>,
}

impl PadLamps {
    pub fn is_empty(&self) -> bool {
        self.at.is_empty()
    }
    /// Lamps seen both lit and dark.
    pub fn toggled(&self) -> usize {
        self.seen.values().filter(|v| v.0 && v.1).count()
    }
    /// The result as one line (None without lamps), with the first wrong
    /// states under it. `unit`: what a sample is ("vectors", "output samples").
    pub fn line(&self, unit: &str) -> Option<String> {
        if self.at.is_empty() {
            return None;
        }
        let mut s = format!(
            "pad lamps: {} lamps, {} wrong states over {} {} ({} lamp states judged",
            self.at.len(),
            self.wrong_n,
            self.samples,
            unit,
            self.checks
        );
        if self.unsettled > 0 {
            s.push_str(&format!("; {} {} were read while the world was still switching", self.unsettled, unit));
        }
        if self.unjudged > 0 {
            s.push_str(&format!(
                "; {} dark pads were inside the 2 rt a lamp takes to go dark and were not judged",
                self.unjudged
            ));
        }
        s.push_str(&format!("); {} seen both lit and dark", self.toggled()));
        for (t, name, on, lit) in &self.wrong {
            s.push_str(&format!(
                "\n  lamp({}) at {} rt: the pad is {}, the lamp is {}",
                name,
                t,
                if *on { "on" } else { "off" },
                if *lit { "lit" } else { "dark" }
            ));
        }
        Some(s)
    }
    /// Metrics `lamps`, `lamps_toggled` (the most of any run), `lamp_errors`,
    /// `lamp_samples` (both add up over the runs of a command).
    pub fn metrics(&self) {
        if self.at.is_empty() {
            return;
        }
        let toggled = self.toggled() as i64;
        let before = crate::run::get_metric("lamps_toggled").and_then(|v| v.as_i64()).unwrap_or(0);
        crate::run::metric("lamps", self.at.len());
        crate::run::metric("lamps_toggled", toggled.max(before));
        crate::run::metric_add("lamp_errors", self.wrong_n as i64);
        crate::run::metric_add("lamp_samples", self.samples as i64);
    }
}

pub struct McSim {
    pub world: TestWorld,
    pub(crate) inputs: HashMap<String, BlockPos>,
    pub(crate) outputs: HashMap<String, BlockPos>,
    pub(crate) clock_pins: Vec<BlockPos>,
    /// output bits tied to a constant (no pad in the world; sidecar
    /// `const_outputs`): read as 0 / 15
    pub(crate) consts: HashMap<String, bool>,
    /// pads standing on a redstone lamp (sidecar `lamps`) and what the checks
    /// saw of them: `run_test_vector` judges each against its pad after every
    /// vector, the clocked engine at every output sample
    /// (`clocked::Engine::advance_to_sample`)
    pub lamps: PadLamps,
    /// redstone ticks run so far (`tick`)
    pub now: u64,
    /// vanilla torch-burnout rule applied to every torch turn-off
    pub burn: crate::sim::burnout::TorchMonitor,
}

impl McSim {
    /// Load a schem for simulation. Default (vanilla rules on, see
    /// `crate::drc::vanilla_rules`): settle the export in MCHPRS, write the
    /// settled vanilla deliverable next to it (`<stem>.vanilla.schem`), and
    /// simulate THAT, loaded the way vanilla pastes it (no priming). So
    /// sign-off covers exactly what goes into vanilla. `AGNI_VANILLA=0`
    /// (experiments only): the old harness-primed load of the raw export.
    pub fn load(schem_path: &Path) -> Result<Self> {
        if !crate::drc::vanilla_rules() {
            return Self::load_primed(schem_path);
        }
        let v = schem_path.with_extension("vanilla.schem");
        settle_to_vanilla(schem_path, &v, 100_000)?;
        Self::load_unprimed(&v)
    }

    /// Harness-primed load of a raw export (MCHPRS-only: every block gets
    /// an update after the paste, which vanilla never does).
    pub fn load_primed(schem_path: &Path) -> Result<Self> {
        Self::load_opts(schem_path, true)
    }

    /// Load without the priming pass: what a vanilla WorldEdit paste gives
    /// (no block re-evaluates until a neighbour changes). Only a settled
    /// export (`export-vanilla`) behaves correctly this way.
    pub fn load_unprimed(schem_path: &Path) -> Result<Self> {
        Self::load_opts(schem_path, false)
    }

    fn load_opts(schem_path: &Path, prime: bool) -> Result<Self> {
        let sidecar_path = schem_path.with_extension("ports.json");
        let sidecar: PortsSidecar = serde_json::from_str(
            &std::fs::read_to_string(&sidecar_path)
                .context(format!("missing ports sidecar {}", sidecar_path.display()))?,
        )?;

        let clipboard = mchprs_schematic::load_schematic(schem_path)
            .context(format!("failed to load {}", schem_path.display()))?;

        // world sized to fit the schematic plus margins (chunks of 16)
        let cx = ((clipboard.size_x as i32 + PASTE_ORIGIN.0 + 16) / 16) + 1;
        let cy = ((clipboard.size_y as i32 + PASTE_ORIGIN.1 + 16) / 16) + 1;
        let cz = ((clipboard.size_z as i32 + PASTE_ORIGIN.2 + 16) / 16) + 1;
        let mut world = new_world(cx, cy, cz);

        // paste_clipboard positions the clipboard at pos - offset; we want
        // clipboard-relative (0,0,0) to land exactly at PASTE_ORIGIN
        let paste_at = BlockPos::new(
            PASTE_ORIGIN.0 + clipboard.offset_x,
            PASTE_ORIGIN.1 + clipboard.offset_y,
            PASTE_ORIGIN.2 + clipboard.offset_z,
        );
        mchprs_schematic::paste_clipboard(&mut world, &clipboard, paste_at, false);

        let to_world = |rel: &[i32; 3]| {
            BlockPos::new(
                rel[0] + PASTE_ORIGIN.0,
                rel[1] + PASTE_ORIGIN.1,
                rel[2] + PASTE_ORIGIN.2,
            )
        };

        let inputs: HashMap<String, BlockPos> =
            sidecar.inputs.iter().map(|(n, p)| (n.clone(), to_world(p))).collect();
        let outputs: HashMap<String, BlockPos> =
            sidecar.outputs.iter().map(|(n, p)| (n.clone(), to_world(p))).collect();

        let clock_pins: Vec<BlockPos> = sidecar.clock_pins.iter().map(|p| to_world(p)).collect();
        let mut sim = Self {
            world,
            inputs,
            outputs,
            clock_pins,
            now: 0,
            burn: Default::default(),
            consts: sidecar.const_outputs.iter().map(|(n, v)| (n.clone(), *v)).collect(),
            lamps: PadLamps {
                at: sidecar.lamps.iter().map(|(n, p)| (n.clone(), to_world(p))).collect(),
                ..Default::default()
            },
        };
        for (name, &pos) in &sim.lamps.at {
            if !matches!(sim.world.get_block(pos), Block::RedstoneLamp { .. }) {
                bail!("lamp of '{}' at {:?} is {:?}, expected a redstone lamp", name, pos, sim.world.get_block(pos));
            }
        }

        // sanity: every port position must hold a wire after paste — if
        // not, the sidecar and the block data disagree about origins
        for (name, &pos) in sim.inputs.iter().chain(sim.outputs.iter()) {
            let b = sim.world.get_block(pos);
            if !matches!(b, Block::RedstoneWire(_) | Block::Lever { .. }) {
                log::warn!("port '{}' at {:?} is {:?}, expected wire", name, pos, b);
            }
        }

        // replace each input-port wire with a lever (on the support block
        // already under it) so inputs are toggleable game objects
        let input_positions: Vec<BlockPos> = sim.inputs.values().copied().collect();
        for pos in input_positions {
            sim.world.set_block(
                pos,
                Block::Lever {
                    face: mchprs_blocks::blocks::LeverFace::Floor,
                    facing: mchprs_blocks::BlockDirection::North,
                    powered: false,
                },
            );
        }

        // prime the whole pasted region: pasted block states are
        // internally inconsistent (torches lit, wires at 0) and MCHPRS
        // only recomputes on neighbor updates
        if !prime {
            return Ok(sim);
        }
        let x1 = PASTE_ORIGIN.0 + clipboard.size_x as i32;
        let y1 = PASTE_ORIGIN.1 + clipboard.size_y as i32;
        let z1 = PASTE_ORIGIN.2 + clipboard.size_z as i32;
        for y in PASTE_ORIGIN.1..=y1 {
            for z in PASTE_ORIGIN.2..=z1 {
                for x in PASTE_ORIGIN.0..=x1 {
                    let pos = BlockPos::new(x, y, z);
                    let block = sim.world.get_block(pos);
                    if !matches!(block, Block::Air {}) {
                        mchprs_redstone::update(block, &mut sim.world, pos);
                    }
                }
            }
        }
        sim.settle(256);
        // the priming above is MCHPRS-only (vanilla does not re-evaluate a
        // pasted region); count its turn-offs apart from the run's
        if sim.burn.offs > 0 {
            log::info!("{}", sim.burn.line("load priming, harness only"));
        }
        sim.burn = Default::default();

        Ok(sim)
    }

    /// Every non-air block of the world box `size` (schem-relative, from
    /// PASTE_ORIGIN) as a full block-state string, plus comparator outputs.
    /// After `load` (prime + settle) this is a settled, self-consistent
    /// state: what a vanilla paste needs, since vanilla never re-evaluates a
    /// pasted region by itself.
    pub fn dump_settled(&self, size: (i32, i32, i32)) -> (HashMap<crate::celllib::Pos3, String>, Vec<(crate::celllib::Pos3, u8)>) {
        use mchprs_blocks::block_entities::BlockEntity;
        let mut map = HashMap::new();
        let mut cmps = Vec::new();
        for y in 0..size.1 {
            for z in 0..size.2 {
                for x in 0..size.0 {
                    let pos = BlockPos::new(x + PASTE_ORIGIN.0, y + PASTE_ORIGIN.1, z + PASTE_ORIGIN.2);
                    let b = self.world.get_block(pos);
                    if matches!(b, Block::Air {}) {
                        continue;
                    }
                    let mut props: Vec<(&str, String)> = b.properties().into_iter().collect();
                    props.sort();
                    let name = if props.is_empty() {
                        b.get_name().to_string()
                    } else {
                        let kv: Vec<String> = props.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
                        format!("{}[{}]", b.get_name(), kv.join(","))
                    };
                    let p = crate::celllib::Pos3::new(x, y, z);
                    if let Block::Comparator(_) = b {
                        let out = match self.world.get_block_entity(pos) {
                            Some(BlockEntity::Comparator { output_strength }) => *output_strength,
                            _ => 0,
                        };
                        cmps.push((p, out));
                    }
                    map.insert(p, name);
                }
            }
        }
        (map, cmps)
    }

    /// A world holding one block list (e.g. a generated macro on its own)
    /// at `origin`: every named input wire becomes a lever, outputs are read
    /// at their wire. Used by build-time macro spot checks.
    pub fn from_blocks(
        blocks: &[crate::celllib::BlockPlacement],
        origin: BlockPos,
        inputs: &[(String, crate::celllib::Pos3)],
        outputs: &[(String, crate::celllib::Pos3)],
    ) -> Result<Self> {
        let (mut mx, mut my, mut mz) = (0, 0, 0);
        for b in blocks {
            anyhow::ensure!(
                origin.x + b.pos.x >= 0 && origin.y + b.pos.y >= 1 && origin.z + b.pos.z >= 0,
                "block {:?} below the world at origin {:?}",
                b.pos,
                origin
            );
            mx = mx.max(origin.x + b.pos.x);
            my = my.max(origin.y + b.pos.y);
            mz = mz.max(origin.z + b.pos.z);
        }
        let mut world = new_world(mx / 16 + 2, my / 16 + 2, mz / 16 + 2);
        anyhow::ensure!(place_cell_blocks(&mut world, blocks, origin), "unparseable block in macro");
        let at = |p: crate::celllib::Pos3| BlockPos::new(origin.x + p.x, origin.y + p.y, origin.z + p.z);
        let inputs: HashMap<String, BlockPos> = inputs.iter().map(|(n, p)| (n.clone(), at(*p))).collect();
        let outputs: HashMap<String, BlockPos> = outputs.iter().map(|(n, p)| (n.clone(), at(*p))).collect();
        for &pos in inputs.values() {
            world.set_block(
                pos,
                Block::Lever {
                    face: mchprs_blocks::blocks::LeverFace::Floor,
                    facing: mchprs_blocks::BlockDirection::North,
                    powered: false,
                },
            );
        }
        for b in blocks {
            let p = at(b.pos);
            mchprs_redstone::update(world.get_block(p), &mut world, p);
        }
        let mut sim = Self { world, inputs, outputs, clock_pins: Vec::new(), now: 0, burn: Default::default(), consts: Default::default(), lamps: Default::default() };
        sim.settle(4000);
        Ok(sim)
    }

    /// One redstone tick: `mchprs_redstone::tick_world`, the fork's server loop. Without pistons
    /// and with parity off it is exactly the classic MCHPRS dispatch loop.
    pub fn tick(&mut self) {
        // VAN.BURN.2 needs every torch turn-off: the lit torches whose
        // scheduled tick is due in this redstone tick are the only ones that
        // can turn off in it (a torch tick is scheduled at least one tick ahead)
        let mut due: Vec<BlockPos> = self
            .world
            .to_be_ticked
            .iter()
            .filter(|e| e.ticks_left <= 1)
            .map(|e| e.pos)
            .filter(|p| matches!(self.world.get_block(*p), Block::RedstoneTorch { lit: true } | Block::RedstoneWallTorch { lit: true, .. }))
            .collect();
        due.sort_by_key(|p| (p.x, p.y, p.z));
        due.dedup();
        // VAN.TICK.1: the tick entries due in this redstone tick are the scheduled ticks it runs
        let n_due = self.world.to_be_ticked.iter().filter(|e| e.ticks_left <= 1).count() as u64;
        self.burn.sched.note(n_due, self.now);
        mchprs_redstone::tick_world(&mut self.world);
        for p in due {
            if let Block::RedstoneTorch { lit: false } | Block::RedstoneWallTorch { lit: false, .. } = self.world.get_block(p) {
                self.burn.off((p.x, p.y, p.z), self.now);
            }
        }
        // diag.burn_probe: level changes of the traced blocks in this tick
        for i in 0..self.burn.probe.len() {
            let (p, last) = self.burn.probe[i];
            let lv = match self.world.get_block(BlockPos::new(p.0, p.1, p.2)) {
                Block::RedstoneWire(w) => w.power,
                Block::Repeater(r) => 15 * r.powered as u8,
                Block::Lever { powered, .. } => 15 * powered as u8,
                Block::RedstoneTorch { lit } | Block::RedstoneWallTorch { lit, .. } => 15 * lit as u8,
                Block::Comparator(c) => 15 * c.powered as u8,
                _ => 0,
            };
            if lv != last {
                self.burn.probe[i].1 = lv;
                self.burn.probe_log.push((self.now, i as u32, lv));
            }
        }
        self.now += 1;
    }

    /// Order-dependent tick groups found so far (only checked in parity mode).
    pub fn races(&self) -> &[mchprs_world::Race] {
        &self.world.redstone.races
    }

    /// Scheduled ticks that appear when every redstone block re-evaluates once, on a copy: 0 for
    /// a world whose block states agree with each other (settled, or changed by block updates
    /// only). In any other world a stale component wakes up at some block update near it on the
    /// interpreted engine and only at a change of its inputs on redpiler, so the two engines, and
    /// the torch turn-offs they see, can differ.
    pub fn stale_ticks(&self) -> usize {
        let mut w = self.world.clone();
        let before = w.to_be_ticked.len();
        let (first, last) = (BlockPos::new(0, 0, 0), BlockPos::new(w.x_size * 16 - 1, w.y_size * 16 - 1, w.z_size * 16 - 1));
        let mut at = Vec::new();
        mchprs_world::for_each_block_optimized(&w, first, last, |p| {
            if matches!(
                w.get_block(p),
                Block::RedstoneWire(_)
                    | Block::Repeater(_)
                    | Block::Comparator(_)
                    | Block::RedstoneTorch { .. }
                    | Block::RedstoneWallTorch { .. }
                    | Block::RedstoneLamp { .. }
            ) {
                at.push(p);
            }
        });
        for p in at {
            mchprs_redstone::update(w.get_block(p), &mut w, p);
        }
        w.to_be_ticked.len() - before
    }

    /// Tick until no pending scheduled ticks remain, up to `max` ticks.
    /// Returns ticks executed.
    pub fn settle(&mut self, max: u32) -> u32 {
        for t in 0..max {
            if !has_pending(&self.world) {
                return t;
            }
            self.tick();
        }
        max
    }

    pub fn set_input(&mut self, name: &str, value: bool) -> Result<()> {
        let &pos = self
            .inputs
            .get(name)
            .with_context(|| format!("unknown input '{}'", name))?;
        let block = self.world.get_block(pos);
        match block {
            Block::Lever { powered, .. } => {
                if powered != value {
                    // on_use toggles the lever and triggers neighbor updates
                    mchprs_redstone::on_use(block, &mut self.world, pos);
                }
                Ok(())
            }
            other => bail!("input '{}' at {:?} is not a lever: {:?}", name, pos, other),
        }
    }

    /// Redstone power at an output port (wire power 0-15, or lever/torch
    /// style boolean mapped to 0/15).
    pub fn read_output(&self, name: &str) -> Result<u8> {
        if let Some(&c) = self.consts.get(name) {
            return Ok(if c { 15 } else { 0 });
        }
        let &pos = self
            .outputs
            .get(name)
            .with_context(|| format!("unknown output '{}'", name))?;
        Ok(match self.world.get_block(pos) {
            Block::RedstoneWire(wire) => wire.power,
            Block::RedstoneTorch { lit } => {
                if lit {
                    15
                } else {
                    0
                }
            }
            Block::RedstoneLamp { lit } => {
                if lit {
                    15
                } else {
                    0
                }
            }
            Block::Repeater(rep) => {
                if rep.powered {
                    15
                } else {
                    0
                }
            }
            other => {
                log::warn!("output '{}' at {:?} is {:?}, reading as 0", name, pos, other);
                0
            }
        })
    }


    /// Debug: dump every non-air block in a region (world coords).
    pub fn dump_region(&self, min: (i32, i32, i32), max: (i32, i32, i32)) {
        for y in min.1..=max.1 {
            for z in min.2..=max.2 {
                for x in min.0..=max.0 {
                    let b = self.world.get_block(BlockPos::new(x, y, z));
                    if !matches!(b, Block::Air {}) {
                        println!("({:3},{:2},{:3}) {:?}", x, y, z, b);
                    }
                }
            }
        }
    }

    pub fn input_pos(&self, name: &str) -> Option<BlockPos> {
        self.inputs.get(name).copied()
    }

    pub fn input_names(&self) -> Vec<String> {
        self.inputs.keys().cloned().collect()
    }

    pub fn output_names(&self) -> Vec<String> {
        self.outputs.keys().cloned().collect()
    }

    fn pin_high(&self, pos: BlockPos) -> bool {
        match self.world.get_block(pos) {
            Block::RedstoneWire(w) => w.power > 0,
            _ => false,
        }
    }

    /// Step the clock one tick at a time and report, per DFF C pin, the tick
    /// (relative to the lever toggle) of first rise / first fall and the
    /// resulting pulse width in ticks (AGNI_MC_PULSE=1).
    fn pulse_probe(&mut self, clk: &str, settle_ticks: u32) -> Result<()> {
        let n = self.clock_pins.len();
        let pins = self.clock_pins.clone();
        self.set_input(clk, true)?;
        let mut rise: Vec<Option<u32>> = vec![None; n];
        let mut t_high = 0u32;
        for t in 0..settle_ticks {
            for (i, p) in pins.iter().enumerate() {
                if rise[i].is_none() && self.pin_high(*p) {
                    rise[i] = Some(t);
                }
            }
            if !has_pending(&self.world) {
                break;
            }
            self.tick();
            t_high += 1;
        }
        self.set_input(clk, false)?;
        let mut fall: Vec<Option<u32>> = vec![None; n];
        for t in 0..settle_ticks {
            for (i, p) in pins.iter().enumerate() {
                if fall[i].is_none() && rise[i].is_some() && !self.pin_high(*p) {
                    fall[i] = Some(t);
                }
            }
            if !has_pending(&self.world) {
                break;
            }
            self.tick();
        }
        let mut s = String::new();
        for i in 0..n {
            if let (Some(r), Some(f)) = (rise[i], fall[i]) {
                s.push_str(&format!(" r{}:w{}", r, (t_high + f).saturating_sub(r)));
            } else {
                s.push_str(" r?");
            }
        }
        println!("  PULSE (rise tick : width) per C pin:{}", s);
        Ok(())
    }

    /// Run one test vector: set inputs, settle, compare outputs.
    /// With `clock`, a full cycle (rise, settle, fall, settle) runs after
    /// the data inputs are applied.
    pub fn run_test_vector(
        &mut self,
        inputs: &[(&str, bool)],
        expected: &[(&str, bool)],
        clock: Option<&str>,
        settle_ticks: u32,
    ) -> Result<(bool, Vec<(String, bool, bool)>)> {
        for (name, value) in inputs {
            self.set_input(name, *value)?;
        }
        self.settle(settle_ticks);

        if let Some(clk) = clock {
            if crate::config::get().diag.mc_pulse && !self.clock_pins.is_empty() {
                self.pulse_probe(clk, settle_ticks)?;
            } else {
                self.set_input(clk, true)?;
                self.settle(settle_ticks);
                self.set_input(clk, false)?;
                self.settle(settle_ticks);
            }
        }

        let mut results = Vec::new();
        let mut all_pass = true;
        for (name, exp) in expected {
            let actual = self.read_output(name)? > 0;
            if actual != *exp {
                all_pass = false;
            }
            results.push((name.to_string(), *exp, actual));
        }
        // pad lamps: lit exactly when the pad is powered (reported only when wrong)
        for (name, want, lit) in self.judge_vector_lamps() {
            all_pass = false;
            results.push((format!("lamp({})", name), want, lit));
        }
        Ok((all_pass, results))
    }

    /// Judge the pad lamps after a vector (`judge_lamps`). When the settle
    /// budget ran out with ticks still pending, a lamp may be inside the 2 rt
    /// it takes to go dark after its pad: the pads are followed for 2 more rt
    /// and a dark pad is judged only if it was dark all that time.
    fn judge_vector_lamps(&mut self) -> Vec<(String, bool, bool)> {
        if self.lamps.at.is_empty() {
            return Vec::new();
        }
        if !has_pending(&self.world) {
            return self.judge_lamps(true, &[]);
        }
        self.lamps.unsettled += 1;
        let h2 = self.pad_levels();
        self.tick();
        let h1 = self.pad_levels();
        self.tick();
        self.judge_lamps(false, &[h2, h1])
    }

    /// State of every pad lamp: (port bit, pad powered, lamp lit), sorted by name.
    /// The two are equal once the world has settled (a lamp turns off 2 rt late).
    pub fn lamp_states(&self) -> Vec<(String, bool, bool)> {
        self.lamps
            .at
            .iter()
            .map(|(name, &pos)| {
                let pad = BlockPos::new(pos.x, pos.y + 1, pos.z);
                let on = match self.world.get_block(pad) {
                    Block::RedstoneWire(w) => w.power > 0,
                    Block::Lever { powered, .. } => powered,
                    _ => false,
                };
                let lit = matches!(self.world.get_block(pos), Block::RedstoneLamp { lit: true });
                (name.clone(), on, lit)
            })
            .collect()
    }

    /// Whether each lamp's pad is powered, in `lamp_states` order.
    pub fn pad_levels(&self) -> Vec<bool> {
        self.lamp_states().into_iter().map(|s| s.1).collect()
    }

    /// Pad lamps whose state differs from their pad right now: (port bit, pad
    /// powered, lamp lit). Only meaningful in a settled world.
    #[cfg(test)]
    pub fn lamp_mismatches(&self) -> Vec<(String, bool, bool)> {
        self.lamp_states().into_iter().filter(|(_, on, lit)| on != lit).collect()
    }

    /// Judge every pad lamp at this instant and record it in `lamps`; returns
    /// the wrong ones (port bit, pad powered, lamp lit).
    ///
    /// A lamp lights in the tick its pad is powered and goes dark 2 rt after
    /// the power is gone. So a powered pad must have a lit lamp, always. A
    /// dark pad must have a dark lamp when the world has `settled` (nothing
    /// pending), or when the pad was dark 2 rt and 1 rt ago as well (`before`:
    /// `pad_levels` at those two instants, oldest first). A dark pad that was
    /// powered inside that window is not judged.
    pub fn judge_lamps(&mut self, settled: bool, before: &[Vec<bool>]) -> Vec<(String, bool, bool)> {
        self.judge_lamps_at(self.now, settled, before)
    }

    /// `judge_lamps` with the time to record a wrong state at (`now`: the
    /// clocked engine's rt, which runs on while redpiler ticks).
    pub fn judge_lamps_at(&mut self, now: u64, settled: bool, before: &[Vec<bool>]) -> Vec<(String, bool, bool)> {
        let mut wrong = Vec::new();
        if self.lamps.at.is_empty() {
            return wrong;
        }
        self.lamps.samples += 1;
        for (i, (name, on, lit)) in self.lamp_states().into_iter().enumerate() {
            let dark_since = settled || (before.len() == 2 && before.iter().all(|h| h.get(i) == Some(&false)));
            if !on && !dark_since {
                self.lamps.unjudged += 1;
                continue;
            }
            self.lamps.checks += 1;
            let e = self.lamps.seen.entry(name.clone()).or_insert((false, false));
            e.0 |= lit;
            e.1 |= !lit;
            if on != lit {
                self.lamps.wrong_n += 1;
                if self.lamps.wrong.len() < 8 {
                    self.lamps.wrong.push((now, name.clone(), on, lit));
                }
                wrong.push((name, on, lit));
            }
        }
        wrong
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::celllib::{CellLibrary, PortDirection};
    use mchprs_blocks::blocks::{LeverFace, RedstoneWire};
    use mchprs_blocks::BlockDirection;

    /// Build a gate cell in a fresh world with levers one block north of
    /// each input port (mimicking an arriving routed wire) and assert its
    /// full truth table. Input bit i of the mask drives inputs[i].
    fn assert_gate_truth(cell_type: &str, inputs: &[&str], output: &str, table: &[(u8, bool)]) {
        let lib = CellLibrary::new();
        let def = lib.get(cell_type).unwrap();

        for &(mask, expected) in table {
            let mut world = TestWorld::new(4, 2, 4);
            let origin = BlockPos::new(16, 8, 16);
            assert!(
                place_cell_blocks(&mut world, &def.blocks, origin),
                "unparseable blocks in {}",
                cell_type
            );

            let mut in_map = HashMap::new();
            let mut out_map = HashMap::new();
            for port in &def.ports {
                let wp = BlockPos::new(
                    origin.x + port.position.x,
                    origin.y + port.position.y,
                    origin.z + port.position.z,
                );
                match port.direction {
                    PortDirection::Input => {
                        let lever = BlockPos::new(wp.x, wp.y, wp.z - 1);
                        world.set_block(
                            BlockPos::new(lever.x, lever.y - 1, lever.z),
                            Block::Sandstone {},
                        );
                        world.set_block(
                            lever,
                            Block::Lever {
                                face: LeverFace::Floor,
                                facing: BlockDirection::North,
                                powered: false,
                            },
                        );
                        in_map.insert(port.name.clone(), lever);
                    }
                    PortDirection::Output => {
                        out_map.insert(port.name.clone(), wp);
                    }
                }
            }

            // prime: pasted component states may be inconsistent until
            // their neighbors update them
            for bp in &def.blocks {
                let p = BlockPos::new(
                    origin.x + bp.pos.x,
                    origin.y + bp.pos.y,
                    origin.z + bp.pos.z,
                );
                mchprs_redstone::update(world.get_block(p), &mut world, p);
            }

            let mut sim = McSim {
                world,
                inputs: in_map,
                outputs: out_map,
                clock_pins: Vec::new(),
                now: 0,
                burn: Default::default(),
                consts: Default::default(), lamps: Default::default(),
            };
            sim.settle(64);

            for (i, name) in inputs.iter().enumerate() {
                sim.set_input(name, mask & (1 << i) != 0).unwrap();
            }
            sim.settle(64);

            let got = sim.read_output(output).unwrap() > 0;
            assert_eq!(
                got, expected,
                "{} inputs={:03b}: expected {}, got {}",
                cell_type, mask, expected, got
            );
        }
    }

    /// Verifies the repeater orientation convention used by celllib:
    /// facing=north must conduct -z -> +z.
    #[test]
    fn probe_repeater_orientation() {
        let mut world = TestWorld::new(1, 1, 1);
        for z in 0..4 {
            world.set_block(BlockPos::new(0, 0, z), Block::Sandstone {});
        }
        world.set_block(
            BlockPos::new(0, 1, 0),
            Block::Lever {
                face: LeverFace::Floor,
                facing: BlockDirection::North,
                powered: false,
            },
        );
        world.set_block(BlockPos::new(0, 1, 1), wire_cross());
        world.set_block(
            BlockPos::new(0, 1, 2),
            parse_block_string("minecraft:repeater[facing=north,delay=1,locked=false,powered=false]")
                .unwrap(),
        );
        world.set_block(BlockPos::new(0, 1, 3), wire_cross());

        let mut sim = McSim {
            world,
            inputs: HashMap::from([("a".to_string(), BlockPos::new(0, 1, 0))]),
            outputs: HashMap::from([("y".to_string(), BlockPos::new(0, 1, 3))]),
            clock_pins: Vec::new(),
            now: 0,
            burn: Default::default(),
            consts: Default::default(), lamps: Default::default(),
        };
        sim.settle(32);
        sim.set_input("a", true).unwrap();
        sim.settle(32);
        assert!(
            sim.read_output("y").unwrap() > 0,
            "repeater[facing=north] must conduct -z -> +z; celllib orientation convention is wrong"
        );
    }

    #[test]
    fn gate_not() {
        assert_gate_truth("$_NOT_", &["A"], "Y", &[(0b0, true), (0b1, false)]);
    }

    #[test]
    fn gate_nand() {
        assert_gate_truth(
            "$_NAND_",
            &["A", "B"],
            "Y",
            &[(0b00, true), (0b01, true), (0b10, true), (0b11, false)],
        );
    }

    #[test]
    fn gate_and() {
        assert_gate_truth(
            "$_AND_",
            &["A", "B"],
            "Y",
            &[(0b00, false), (0b01, false), (0b10, false), (0b11, true)],
        );
    }

    #[test]
    fn gate_or() {
        assert_gate_truth(
            "$_OR_",
            &["A", "B"],
            "Y",
            &[(0b00, false), (0b01, true), (0b10, true), (0b11, true)],
        );
    }

    #[test]
    fn gate_nor() {
        assert_gate_truth(
            "$_NOR_",
            &["A", "B"],
            "Y",
            &[(0b00, true), (0b01, false), (0b10, false), (0b11, false)],
        );
    }

    #[test]
    fn gate_xor() {
        assert_gate_truth(
            "$_XOR_",
            &["A", "B"],
            "Y",
            &[(0b00, false), (0b01, true), (0b10, true), (0b11, false)],
        );
    }

    #[test]
    fn gate_mux() {
        // inputs bit order: A=1, B=2, S=4; Y = S ? B : A
        assert_gate_truth(
            "$_MUX_",
            &["A", "B", "S"],
            "Y",
            &[
                (0b000, false),
                (0b001, true),
                (0b010, false),
                (0b011, true),
                (0b100, false),
                (0b101, false),
                (0b110, true),
                (0b111, true),
            ],
        );
    }

    /// Exhaustive truth table of a complex cell from a boolean function of
    /// the input vector (bit i = input i, names A,B,C,D).
    fn assert_complex(cell: &str, n: usize, f: impl Fn(&[bool]) -> bool) {
        let names = ["A", "B", "C", "D"];
        let table: Vec<(u8, bool)> = (0..(1u8 << n))
            .map(|m| {
                let v: Vec<bool> = (0..n).map(|i| m & (1 << i) != 0).collect();
                (m, f(&v))
            })
            .collect();
        assert_gate_truth(cell, &names[..n], "Y", &table);
    }

    #[test]
    fn gate_nand3() {
        assert_complex("$_NAND3_", 3, |v| !(v[0] && v[1] && v[2]));
    }
    #[test]
    fn gate_nand4() {
        assert_complex("$_NAND4_", 4, |v| !(v[0] && v[1] && v[2] && v[3]));
    }
    #[test]
    fn gate_and3() {
        assert_complex("$_AND3_", 3, |v| v[0] && v[1] && v[2]);
    }
    #[test]
    fn gate_and4() {
        assert_complex("$_AND4_", 4, |v| v[0] && v[1] && v[2] && v[3]);
    }
    #[test]
    fn gate_or3() {
        assert_complex("$_OR3_", 3, |v| v[0] || v[1] || v[2]);
    }
    #[test]
    fn gate_or4() {
        assert_complex("$_OR4_", 4, |v| v[0] || v[1] || v[2] || v[3]);
    }
    #[test]
    fn gate_nor3() {
        assert_complex("$_NOR3_", 3, |v| !(v[0] || v[1] || v[2]));
    }
    #[test]
    fn gate_nor4() {
        assert_complex("$_NOR4_", 4, |v| !(v[0] || v[1] || v[2] || v[3]));
    }
    #[test]
    fn gate_andnot() {
        assert_complex("$_ANDNOT_", 2, |v| v[0] && !v[1]);
    }
    #[test]
    fn gate_ornot() {
        assert_complex("$_ORNOT_", 2, |v| v[0] || !v[1]);
    }
    #[test]
    fn gate_aoi3() {
        assert_complex("$_AOI3_", 3, |v| !((v[0] && v[1]) || v[2]));
    }
    #[test]
    fn gate_oai3() {
        assert_complex("$_OAI3_", 3, |v| !((v[0] || v[1]) && v[2]));
    }
    #[test]
    fn gate_aoi4() {
        assert_complex("$_AOI4_", 4, |v| !((v[0] && v[1]) || (v[2] && v[3])));
    }
    #[test]
    fn gate_oai4() {
        assert_complex("$_OAI4_", 4, |v| !((v[0] || v[1]) && (v[2] || v[3])));
    }
    #[test]
    fn gate_xnor() {
        assert_complex("$_XNOR_", 2, |v| v[0] == v[1]);
    }

    fn wire_cross() -> Block {
        Block::RedstoneWire(RedstoneWire {
            north: mchprs_blocks::blocks::RedstoneWireSide::Side,
            south: mchprs_blocks::blocks::RedstoneWireSide::Side,
            east: mchprs_blocks::blocks::RedstoneWireSide::Side,
            west: mchprs_blocks::blocks::RedstoneWireSide::Side,
            power: 0,
        })
    }

    /// Sanity: lever -> 3 wire -> read power, entirely in-process.
    #[test]
    fn lever_wire_power() {
        let mut world = TestWorld::new(1, 1, 1);
        // floor: sandstone at y=0, components at y=1
        for x in 0..5 {
            world.set_block(BlockPos::new(x, 0, 0), Block::Sandstone {});
        }
        world.set_block(
            BlockPos::new(0, 1, 0),
            Block::Lever {
                face: LeverFace::Floor,
                facing: BlockDirection::North,
                powered: false,
            },
        );
        for x in 1..5 {
            world.set_block(BlockPos::new(x, 1, 0), wire_cross());
        }
        mchprs_redstone::update_surrounding_blocks(&mut world, BlockPos::new(0, 1, 0));

        let mut sim = McSim {
            world,
            inputs: HashMap::from([("a".to_string(), BlockPos::new(0, 1, 0))]),
            outputs: HashMap::from([("y".to_string(), BlockPos::new(4, 1, 0))]),
            clock_pins: Vec::new(),
            now: 0,
            burn: Default::default(),
            consts: Default::default(), lamps: Default::default(),
        };
        sim.settle(16);
        assert_eq!(sim.read_output("y").unwrap(), 0);

        sim.set_input("a", true).unwrap();
        sim.settle(16);
        let p = sim.read_output("y").unwrap();
        assert!(p > 0, "wire should be powered, got {}", p);

        sim.set_input("a", false).unwrap();
        sim.settle(16);
        assert_eq!(sim.read_output("y").unwrap(), 0);
    }
// temp probe: appended to mc.rs tests
#[test]
fn probe_double_inverter() {
    // lever -> wire -> solid -> torch -> wire -> solid -> torch -> wire
    // = buffer. Dump every cell state at both lever positions.
    let mut world = TestWorld::new(1, 1, 2);
    for z in 0..9 {
        world.set_block(BlockPos::new(0, 0, z), Block::Sandstone {});
    }
    world.set_block(BlockPos::new(0, 1, 0), Block::Lever {
        face: LeverFace::Floor, facing: BlockDirection::North, powered: false });
    world.set_block(BlockPos::new(0, 1, 1), wire_cross());
    world.set_block(BlockPos::new(0, 1, 2), Block::Sandstone {});
    world.set_block(BlockPos::new(0, 1, 3),
        parse_block_string("minecraft:redstone_wall_torch[facing=south,lit=true]").unwrap());
    world.set_block(BlockPos::new(0, 1, 4), wire_cross());
    world.set_block(BlockPos::new(0, 1, 5), Block::Sandstone {});
    world.set_block(BlockPos::new(0, 1, 6),
        parse_block_string("minecraft:redstone_wall_torch[facing=south,lit=true]").unwrap());
    world.set_block(BlockPos::new(0, 1, 7), wire_cross());

    for z in 1..8 {
        let p = BlockPos::new(0, 1, z);
        mchprs_redstone::update(world.get_block(p), &mut world, p);
    }
    let mut sim = McSim {
        world,
        inputs: HashMap::from([("a".to_string(), BlockPos::new(0, 1, 0))]),
        outputs: HashMap::from([("y".to_string(), BlockPos::new(0, 1, 7))]),
        clock_pins: Vec::new(),
        now: 0,
        burn: Default::default(),
        consts: Default::default(), lamps: Default::default(),
    };
    sim.settle(64);
    for z in 0..8 { println!("OFF z={}: {:?}", z, sim.world.get_block(BlockPos::new(0,1,z))); }
    let y_off = sim.read_output("y").unwrap();
    sim.set_input("a", true).unwrap();
    sim.settle(64);
    for z in 0..8 { println!("ON  z={}: {:?}", z, sim.world.get_block(BlockPos::new(0,1,z))); }
    let y_on = sim.read_output("y").unwrap();
    println!("y_off={} y_on={}", y_off, y_on);
    assert!(y_off == 0 || y_off > 0); // never fails; we just want the dump
}


#[test]
fn gate_dff() {
    // posedge DFF: Q captures D on rising C, holds otherwise
    let lib = CellLibrary::new();
    let def = lib.get("$_DFF_P_").unwrap();
    let mut world = TestWorld::new(4, 2, 4);
    let origin = BlockPos::new(16, 8, 16);
    assert!(place_cell_blocks(&mut world, &def.blocks, origin));
    let mut in_map = HashMap::new();
    let mut out_map = HashMap::new();
    for port in &def.ports {
        let wp = BlockPos::new(origin.x + port.position.x, origin.y + port.position.y, origin.z + port.position.z);
        match port.direction {
            PortDirection::Input => {
                let lever = BlockPos::new(wp.x, wp.y, wp.z - 1);
                world.set_block(BlockPos::new(lever.x, lever.y - 1, lever.z), Block::Sandstone {});
                world.set_block(lever, Block::Lever { face: LeverFace::Floor, facing: BlockDirection::North, powered: false });
                in_map.insert(port.name.clone(), lever);
            }
            PortDirection::Output => { out_map.insert(port.name.clone(), wp); }
        }
    }
    for bp in &def.blocks {
        let p = BlockPos::new(origin.x + bp.pos.x, origin.y + bp.pos.y, origin.z + bp.pos.z);
        mchprs_redstone::update(world.get_block(p), &mut world, p);
    }
    let mut sim = McSim { world, inputs: in_map, outputs: out_map, clock_pins: Vec::new(), now: 0, burn: Default::default(), consts: Default::default(), lamps: Default::default() };
    sim.settle(64);

    let q = |s: &McSim| s.read_output("Q").unwrap() > 0;

    sim.set_input("D", true).unwrap();
    sim.settle(64);
    assert!(!q(&sim), "Q must not change while C low (got high)");

    sim.set_input("C", true).unwrap();
    sim.settle(64);
    assert!(q(&sim), "Q must capture D=1 on rising edge");

    sim.set_input("D", false).unwrap();
    sim.settle(64);
    assert!(q(&sim), "Q must hold while C high despite D change");

    sim.set_input("C", false).unwrap();
    sim.settle(64);
    assert!(q(&sim), "Q must hold through falling edge");

    sim.set_input("C", true).unwrap();
    sim.settle(64);
    assert!(!q(&sim), "Q must capture D=0 on second rising edge");
}


#[test]
#[ignore] // manual debug: needs the sim-mc temp schem from a prior run
fn dump_xor_world() {
    let schem = std::env::temp_dir().join("xor_gate_simmc.schem");
    let mut sim = McSim::load(&schem).unwrap();
    println!("inputs: {:?}", sim.inputs);
    println!("outputs: {:?}", sim.outputs);
    sim.set_input("a", true).unwrap();
    sim.settle(64);
    println!("=== powered wires + components ===");
    sim.dump_region((6, 14, 4), (48, 22, 48));
}


#[test]
#[ignore] // manual: requires adder4 simmc temp schem from a prior run
fn trace_adder4_cout() {
    let schem = std::env::temp_dir().join("adder4_simmc.schem");
    let mut sim = McSim::load(&schem).unwrap();
    // all inputs low
    let names = sim.input_names();
    for n in &names {
        sim.set_input(n, false).unwrap();
    }
    sim.settle(64);
    let &out = sim.outputs.get("cout").unwrap();
    println!("cout port at {:?}: {:?}", out, sim.world.get_block(out));
    // flood backward from cout: repeatedly hop to the powered neighbor with
    // higher power to find the injection point
    let mut cur = out;
    for hop in 0..40 {
        let cur_power = match sim.world.get_block(cur) {
            Block::RedstoneWire(w) => w.power,
            _ => 0,
        };
        let mut best = (cur, cur_power);
        for (dx, dy, dz) in [
            (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1),
            (1, 1, 0), (-1, 1, 0), (0, 1, 1), (0, 1, -1),
            (1, -1, 0), (-1, -1, 0), (0, -1, 1), (0, -1, -1),
        ] {
            let p = BlockPos::new(cur.x + dx, cur.y + dy, cur.z + dz);
            if let Block::RedstoneWire(w) = sim.world.get_block(p) {
                if w.power > best.1 {
                    best = (p, w.power);
                }
            }
        }
        if best.0 == cur {
            println!("hop {}: LOCAL MAX at {:?} power {}", hop, cur, cur_power);
            // dump 3x3x3 neighborhood of the injection point
            for dy in -1..=1 {
                for dz in -2..=2 {
                    for dx in -2..=2 {
                        let p = BlockPos::new(cur.x + dx, cur.y + dy, cur.z + dz);
                        let b = sim.world.get_block(p);
                        if !matches!(b, Block::Air {}) {
                            println!("  ({},{},{}) {:?}", p.x, p.y, p.z, b);
                        }
                    }
                }
            }
            break;
        }
        println!("hop {}: {:?} power {}", hop, best.0, best.1);
        cur = best.0;
    }
}


#[test]
#[ignore] // diagnostic: electrical differ, run with --ignored --nocapture
fn diff_adder4_electrical() {
    diff_electrical("examples/adder4_synth.json", "examples/adder4.tv");
}

#[test]
#[ignore] // diagnostic: electrical differ, run with --ignored --nocapture
fn diff_sevenseg_electrical() {
    diff_electrical("examples/sevenseg_synth.json", "examples/sevenseg.tv");
}

#[test]
#[ignore] // diagnostic: electrical differ, run with --ignored --nocapture
fn diff_mult4_electrical() {
    diff_electrical("examples/mult4_synth.json", "examples/mult4.tv");
}

/// Reusable electrical differ: run full PnR in-process for any design, then
/// for the all-zero input and every test vector compare the gate-level
/// expected per-net value against the actual in-world power at each net's
/// routed cells. Reports dead-high nets (mid-path power death localized),
/// expected-low-but-hot nets, and "liar" cells (inputs match expectation,
/// output does not) — the highest-signal broken-geometry finding.
fn diff_electrical(synth_json_path: &str, tv_path: &str) {
    use crate::celllib::CellLibrary;
    use crate::sim::redstone::PostPnrSim;

    let json = std::fs::read_to_string(synth_json_path).unwrap();
    let nl = crate::netlist::parse_yosys_json(&json).unwrap();
    let celllib = CellLibrary::for_netlist(&nl);
    let cli = crate::Cli {
        command: None,
        netlist: None,
        output: "unused.schem".into(),
        max_chunks_x: 4,
        max_chunks_z: 4,
        routing_layers: 8,
        anneal: true,
        anneal_temp: 1000.0,
        anneal_cooling: 0.995,
        fabric: "maze".into(),
        placement_init: None,
        refine_temp: 0.5,
        drc: false,
        config: Vec::new(),
        sets: Vec::new(),
        run_dir: None,
    };
    let rc = crate::router::RouterConfig {
        routing_layers: 8,
        ..Default::default()
    };
    let (placement, routing) = crate::pnr_best_spacing(&nl, &celllib, &cli, true, &rc).unwrap();
    assert_eq!(routing.stats.failed_nets, 0);
    println!("=== router invariant violations: {} ===", routing.violations.len());
    for msg in &routing.violations {
        println!("VIOLATION: {}", msg);
    }

    let schem = std::env::temp_dir().join(format!(
        "{}_diff.schem",
        nl.top_module.replace(|c: char| !c.is_alphanumeric(), "_")
    ));
    let origin = crate::export::export_schem(&schem, &nl, &celllib, &placement, &routing).unwrap();

    // expected values at all-zero inputs (gate-level)
    let mut gl = PostPnrSim::new(&nl, &celllib, &placement, &routing).unwrap();
    let mut sim = McSim::load(&schem).unwrap();
    for n in sim.input_names() {
        gl.set_input(&n, false);
        sim.set_input(&n, false).unwrap();
    }
    gl.propagate();
    sim.settle(64);
    let expected: std::collections::HashMap<_, _> = gl.net_values().into_iter().collect();

    let to_world = |p: &crate::celllib::Pos3| {
        BlockPos::new(
            p.x - origin.x + PASTE_ORIGIN.0,
            p.y - origin.y + PASTE_ORIGIN.1,
            p.z - origin.z + PASTE_ORIGIN.2,
        )
    };
    // ownership map
    let mut owner: HashMap<(i32, i32, i32), u32> = HashMap::new();
    for w in &routing.wires {
        for p in &w.path {
            let c = to_world(p);
            owner.insert((c.x, c.y, c.z), w.net_id);
        }
    }

    // PRIMARY check: expected-HIGH nets that fail to deliver (these are
    // the true breaks; expected-LOW-but-hot nets are their downstream
    // consequences)
    let mut dead_high: Vec<u32> = Vec::new();
    for w in &routing.wires {
        let exp = expected.get(&w.net_id).copied().unwrap_or(false);
        if !exp {
            continue;
        }
        let mut max_p = 0u8;
        let mut end_world = None;
        for p in &w.path {
            let c = to_world(p);
            if let Block::RedstoneWire(rw) = sim.world.get_block(c) {
                max_p = max_p.max(rw.power);
            }
            end_world = Some((*p, c));
        }
        // sink-end delivery check: last path cell must be powered
        let sink_cell = to_world(w.path.last().unwrap());
        let sink_p = match sim.world.get_block(sink_cell) {
            Block::RedstoneWire(rw) => rw.power,
            Block::Repeater(r) => {
                if r.powered {
                    15
                } else {
                    0
                }
            }
            _ => 0,
        };
        if sink_p == 0 && max_p > 0 {
            // find where power dies along the path
            let mut last_powered = None;
            for (i, p) in w.path.iter().enumerate() {
                let c = to_world(p);
                let pw = match sim.world.get_block(c) {
                    Block::RedstoneWire(rw) => rw.power,
                    Block::Repeater(r) => {
                        if r.powered {
                            15
                        } else {
                            0
                        }
                    }
                    _ => 0,
                };
                if pw > 0 {
                    last_powered = Some((i, *p, pw));
                }
            }
            let (i, lp, pw) = last_powered.unwrap();
            println!(
                "NET {} expected HIGH: dies mid-path at idx {}/{} local {:?} (power {}), next cell {:?}",
                w.net_id,
                i,
                w.path.len(),
                lp,
                pw,
                w.path.get(i + 1)
            );
            let c = to_world(&lp);
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let n = BlockPos::new(c.x + dx, c.y + dy, c.z + dz);
                        let b = sim.world.get_block(n);
                        if !matches!(b, Block::Air {}) {
                            println!("    ({},{},{}) {:?}", n.x, n.y, n.z, b);
                        }
                    }
                }
            }
        }
        if max_p == 0 {
            dead_high.push(w.net_id);
            let (lp, wp) = end_world.unwrap();
            println!(
                "NET {} expected HIGH but path is DEAD (max power 0), sink end local {:?} world {:?}",
                w.net_id, lp, wp
            );
            // dump around the SOURCE end (path[0] = driving pin)
            let s = to_world(&w.path[0]);
            println!("  source pin local {:?} world {:?}:", w.path[0], s);
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let n = BlockPos::new(s.x + dx, s.y + dy, s.z + dz);
                        let b = sim.world.get_block(n);
                        if !matches!(b, Block::Air {}) {
                            println!("    ({},{},{}) {:?}", n.x, n.y, n.z, b);
                        }
                    }
                }
            }
        }
    }
    println!("dead-high nets: {:?}", dead_high);

    for w in &routing.wires {
        let exp = expected.get(&w.net_id).copied().unwrap_or(false);
        if exp {
            continue; // net legitimately high at all-zero
        }
        // expected LOW: find hottest cell on this path
        let mut hottest = (0u8, None::<BlockPos>, None::<crate::celllib::Pos3>);
        for p in &w.path {
            let c = to_world(p);
            if let Block::RedstoneWire(rw) = sim.world.get_block(c) {
                if rw.power > hottest.0 {
                    hottest = (rw.power, Some(c), Some(*p));
                }
            }
        }
        if hottest.0 > 1 {
            let c = hottest.1.unwrap();
            println!(
                "NET {} expected LOW but has power {} at local {:?} (world {:?})",
                w.net_id, hottest.0, hottest.2.unwrap(), c
            );
            // neighborhood with ownership
            for dy in -1..=1 {
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let n = BlockPos::new(c.x + dx, c.y + dy, c.z + dz);
                        let b = sim.world.get_block(n);
                        if !matches!(b, Block::Air {}) {
                            let own = owner
                                .get(&(n.x, n.y, n.z))
                                .map(|o| format!("net{}", o))
                                .unwrap_or_else(|| "-".into());
                            println!("   ({},{},{}) [{}] {:?}", n.x, n.y, n.z, own, b);
                        }
                    }
                }
            }
        }
    }
    // PER-VECTOR liar analysis: apply each test vector to both sims and
    // find the first physical liar under that input pattern.
    let tb = crate::sim::parse_test_vectors(std::path::Path::new(tv_path)).unwrap();
    for (vi, tv) in tb.vectors.iter().enumerate() {
        for (n, v) in &tv.inputs {
            gl.set_input(n, *v);
            sim.set_input(n, *v).unwrap();
        }
        gl.propagate();
        sim.settle(128);
        let exp_v: std::collections::HashMap<_, _> = gl.net_values().into_iter().collect();
        // per-vector dead-high: expected-HIGH nets whose sink end reads 0
        for w in &routing.wires {
            if !exp_v.get(&w.net_id).copied().unwrap_or(false) {
                continue;
            }
            let sink_cell = to_world(w.path.last().unwrap());
            let sink_p = match sim.world.get_block(sink_cell) {
                Block::RedstoneWire(rw) => rw.power,
                Block::Repeater(r) => if r.powered { 15 } else { 0 },
                Block::Lever { powered, .. } => if powered { 15 } else { 0 },
                _ => 0,
            };
            if sink_p == 0 {
                let mut maxp = 0u8;
                let mut lastp = (0usize, w.path[0], 0u8);
                for (i, p) in w.path.iter().enumerate() {
                    let pw = match sim.world.get_block(to_world(p)) {
                        Block::RedstoneWire(rw) => rw.power,
                        Block::Repeater(r) => if r.powered { 15 } else { 0 },
                        _ => 0,
                    };
                    maxp = maxp.max(pw);
                    if pw > 0 { lastp = (i, *p, pw); }
                }
                println!("V{vi} DEAD-HIGH net {} maxp {} lastpwr idx {}/{} at {:?} p{} next {:?}",
                    w.net_id, maxp, lastp.0, w.path.len(), lastp.1, lastp.2, w.path.get(lastp.0 + 1));
                // dump the death-point neighborhood (with ownership) so the
                // physical break is visible without a rerun
                let c = to_world(&lastp.1);
                for dy in -2..=1 {
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            let n = BlockPos::new(c.x + dx, c.y + dy, c.z + dz);
                            let b = sim.world.get_block(n);
                            if !matches!(b, Block::Air {}) {
                                let own = owner
                                    .get(&(n.x, n.y, n.z))
                                    .map(|o| format!("net{}", o))
                                    .unwrap_or_else(|| "-".into());
                                println!("    d({},{},{}) [{}] {:?}", dx, dy, dz, own, b);
                            }
                        }
                    }
                }
            }
        }
        // per-vector HOT: expected-LOW nets carrying power anywhere — a
        // stuck-high root (short) cascades dead/hot downstream without any
        // liar cell, so dead-high dumps alone can never localize it
        for w in &routing.wires {
            if exp_v.get(&w.net_id).copied().unwrap_or(false) {
                continue;
            }
            let mut maxp = 0u8;
            let mut where_max = w.path[0];
            for p in w.path.iter() {
                let pw = match sim.world.get_block(to_world(p)) {
                    Block::RedstoneWire(rw) => rw.power,
                    Block::Repeater(r) => if r.powered { 15 } else { 0 },
                    _ => 0,
                };
                if pw > maxp {
                    maxp = pw;
                    where_max = *p;
                }
            }
            if maxp > 0 {
                println!(
                    "V{vi} HOT-LOW net {} maxp {} at {:?} (path len {})",
                    w.net_id,
                    maxp,
                    where_max,
                    w.path.len()
                );
                // full power profile: where does power FIRST appear along
                // the branch? (idx:power for every powered cell)
                let profile: Vec<String> = w
                    .path
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| {
                        let pw = match sim.world.get_block(to_world(p)) {
                            Block::RedstoneWire(rw) => rw.power,
                            Block::Repeater(r) => if r.powered { 15 } else { 0 },
                            _ => 0,
                        };
                        (pw > 0).then(|| format!("{}@{:?}={}", i, p, pw))
                    })
                    .collect();
                println!("    profile: {}", profile.join(" "));
                let c = to_world(&where_max);
                for dy in -2..=1 {
                    for dz in -1..=1 {
                        for dx in -1..=1 {
                            let n = BlockPos::new(c.x + dx, c.y + dy, c.z + dz);
                            let b = sim.world.get_block(n);
                            if !matches!(b, Block::Air {}) {
                                let own = owner
                                    .get(&(n.x, n.y, n.z))
                                    .map(|o| format!("net{}", o))
                                    .unwrap_or_else(|| "-".into());
                                println!("    h({},{},{}) [{}] {:?}", dx, dy, dz, own, b);
                            }
                        }
                    }
                }
            }
        }
        let mut liars = 0;
        for cell in &nl.cells {
            let Some(cpos) = placement.cell_positions.get(&cell.id) else { continue };
            let Some(cdef) = celllib.get(&cell.cell_type) else { continue };
            let mut in_ok = true;
            let mut out_bad = false;
            let mut report = String::new();
            for pd in &cdef.ports {
                let Some(nids) = cell.connections.get(&pd.name) else { continue };
                let Some(&nid) = nids.first() else { continue };
                let exp = exp_v.get(&nid).copied().unwrap_or(false);
                let wp = to_world(&crate::celllib::Pos3::new(
                    cpos.x + pd.position.x,
                    cpos.y + pd.position.y,
                    cpos.z + pd.position.z,
                ));
                let actual = match sim.world.get_block(wp) {
                    Block::RedstoneWire(rw) => rw.power > 0,
                    Block::Lever { powered, .. } => powered,
                    _ => false,
                };
                let m = actual == exp;
                report += &format!(" {}={}(exp {})", pd.name, actual as u8, exp as u8);
                match pd.direction {
                    crate::celllib::PortDirection::Input => { if !m { in_ok = false; } }
                    crate::celllib::PortDirection::Output => { if !m { out_bad = true; } }
                }
            }
            if in_ok && out_bad && liars < 2 {
                println!("V{} LIAR {} ({}) at {:?}:{}", vi, cell.name, cell.cell_type, cpos, report);
                liars += 1;
                if vi == 0 {
                    // dump full footprint + border for the first V0 liar
                    for dy in -1..=2 {
                        for dz in -1..=cdef.depth {
                            for dx in -1..=cdef.width {
                                let wp = to_world(&crate::celllib::Pos3::new(
                                    cpos.x + dx,
                                    cpos.y + dy,
                                    cpos.z + dz,
                                ));
                                let b = sim.world.get_block(wp);
                                if !matches!(b, Block::Air {}) {
                                    let own = owner
                                        .get(&(wp.x, wp.y, wp.z))
                                        .map(|o| format!("net{}", o))
                                        .unwrap_or_else(|| "-".into());
                                    println!(
                                        "    d({},{},{}) [{}] {:?}",
                                        dx, dy, dz, own, b
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        if liars == 0 {
            println!("V{}: no liar cells", vi);
        }
    }

    // CELL-LEVEL differ: find cells whose in-world INPUTS match the
    // gate-level expectation but whose OUTPUT does not — the physical liars.
    println!("=== cell-level diff ===");
    for cell in &nl.cells {
        let Some(cpos) = placement.cell_positions.get(&cell.id) else { continue };
        let Some(cdef) = celllib.get(&cell.cell_type) else { continue };
        let mut in_ok = true;
        let mut report = String::new();
        let mut out_bad = false;
        for pd in &cdef.ports {
            let Some(nids) = cell.connections.get(&pd.name) else { continue };
            let Some(&nid) = nids.first() else { continue };
            let exp = expected.get(&nid).copied().unwrap_or(false);
            let wp = to_world(&crate::celllib::Pos3::new(
                cpos.x + pd.position.x,
                cpos.y + pd.position.y,
                cpos.z + pd.position.z,
            ));
            let actual = match sim.world.get_block(wp) {
                Block::RedstoneWire(rw) => rw.power > 0,
                Block::Lever { powered, .. } => powered,
                _ => false,
            };
            let matches = actual == exp;
            report += &format!(
                " {}={} (exp {}, net {}){}",
                pd.name, actual as u8, exp as u8, nid,
                if matches { "" } else { " MISMATCH" }
            );
            match pd.direction {
                crate::celllib::PortDirection::Input => {
                    if !matches { in_ok = false; }
                }
                crate::celllib::PortDirection::Output => {
                    if !matches { out_bad = true; }
                }
            }
        }
        if in_ok && out_bad {
            println!("LIAR CELL {} ({}) at {:?}:{}", cell.name, cell.cell_type, cpos, report);
        }
    }
    println!("diff done");
}

}
#[cfg(test)]
mod cmp_tests {
    include!("mc_cmp_tests.rs");
}

/// Settle a raw export in MCHPRS (primed) and write every block state, the
/// comparator outputs and the ports sidecar as a schem that is correct when
/// pasted with no updates (vanilla). Returns (size, blocks, comparators).
pub fn settle_to_vanilla(raw: &Path, out: &Path, settle_ticks: u32) -> Result<((i32, i32, i32), usize, usize)> {
    let clip = mchprs_schematic::load_schematic(raw).context(format!("failed to load {}", raw.display()))?;
    let size = (clip.size_x as i32, clip.size_y as i32, clip.size_z as i32);
    drop(clip);
    let mut mc = McSim::load_primed(raw)?;
    mc.settle(settle_ticks);
    anyhow::ensure!(!has_pending(&mc.world), "{} did not settle in {} ticks", raw.display(), settle_ticks);
    let (map, cmps) = mc.dump_settled(size);
    drop(mc);
    crate::export::write_schem_full(out, &map, &cmps)?;
    std::fs::copy(raw.with_extension("ports.json"), out.with_extension("ports.json"))?;
    Ok((size, map.len(), cmps.len()))
}
