use crate::celllib::{CellLibrary, Pos3};
use crate::netlist::{NetId, Netlist};
use crate::placer::Placement;
use anyhow::Result;
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

mod ckpt;
mod par;
mod repair;
mod spine;
mod ctree;

const MAX_SIGNAL_STRENGTH: i32 = 15;
/// Strength modeled at a top-level input port (a lever drives the wire
/// beside it to 15; 14 is one hop conservative). Cell output pins use the
/// exact per-port `CellPort::drive_strength` computed from gate geometry
/// instead — OR delivers only 13 and MUX 10, and modeling those as 14
/// planned repeaters one-to-four cells too late (the systematic sevenseg
/// 0/5 failure).
const PIN_STRENGTH: i32 = 14;
const CELL_BLOCKER: u32 = u32::MAX;
/// Solid support block under a routed wire. Shared infrastructure:
/// blocks wire placement but is NOT foreign-net for isolation purposes,
/// and is never removed by rip-up (other nets' wires may rest on it).
const SUPPORT_BLOCKER: u32 = u32::MAX - 1;
const WINDOW_MARGIN_SMALL: i32 = 16;
const WINDOW_MARGIN_LARGE: i32 = 48;
/// Third-attempt margin used INSTEAD of the unbounded full-grid flood on
/// large (>2000-net) designs. On a picorv32-scale grid (~47M nodes) a
/// walled-off net's full-grid attempt always runs to the 2M iteration cap
/// (~6s) without finding a route — congestion, not window size, is what
/// blocked it, and negotiation (which only ever uses bounded windows) is
/// the mechanism that resolves it. A 160-block margin still admits any
/// realistic detour at a bounded, window-proportional cost. Small designs
/// keep the true full-grid fallback, so the routed suite is bit-identical.
const WINDOW_MARGIN_XL: i32 = 160;
/// Room kept round a macro body inside the stack when a search window is
/// widened to go round it (`SearchWindow::around_bodies`).
const BODY_ROUND: i32 = 24;
/// How far back along the in-flight path to look for the intra-path
/// staircase headroom conflict. The conflict is a wire cell landing two
/// levels directly above/below one of its own path's earlier y-step
/// cells; such revisits happen within a short span, so a bounded window
/// catches them cheaply.
const RECENT_LOOKBACK: usize = 64;

#[derive(Debug, Clone)]
pub struct RoutingResult {
    pub wires: Vec<Wire>,
    pub repeaters: Vec<RepeaterPlacement>,
    pub stats: RoutingStats,
    /// Commit-time invariant violations found by `check_path_invariants`
    /// on the final routed set. Empty = every committed path obeys the
    /// physical rules. Non-empty means the router's A* machinery diverged
    /// from the rules it claims to enforce (see `check_path_invariants`).
    pub violations: Vec<String>,
    /// predicted sink strengths of analog nets (`analog_arrivals`)
    pub analog: Vec<AnalogArrival>,
    /// Pulsed-latch hold padding (`AGNI_DFF=pulse`): cell id -> extra rt on
    /// its [D, E] padding repeaters (`celllib::seq::PULSE_PADS`), set after
    /// routing by `sim::hold::pad_pulse` and written by the exporter.
    pub cell_pad: HashMap<u32, [u32; 2]>,
    /// Repeaters that act as glitch filters (measured-burnout repair,
    /// `sim::burn_repair`): set to delay 4 after routing. The STA counts
    /// them at their latest answer (`sim::clocked::net_cell_arrivals_late`).
    pub filters: HashSet<Pos3>,
    /// Data-wire repeaters slowed for hold (`sim::pad::pad_wires`,
    /// `signoff.hold_pad`): delay 2..4 after routing. Early they count their
    /// delay; late the wire also pays the stretch of its slowest one.
    pub pads: HashSet<Pos3>,
}

#[derive(Debug, Clone)]
pub struct Wire {
    pub net_id: NetId,
    pub path: Vec<Pos3>,
}

/// A routed source->sink connection: the wire cells plus auxiliary grid
/// claims (staircase headroom) that must be freed if the path is ripped.
#[derive(Debug, Clone)]
struct RoutedPath {
    cells: Vec<Pos3>,
    claims: Vec<Pos3>,
    /// true signal strength at cells[0] (PIN_STRENGTH for a fresh pin — the
    /// output pin one hop from the driving torch/merge — or the recorded
    /// tree strength for branches)
    start_strength: i32,
    /// minimum strength the last cell (the sink pin) must carry so the
    /// destination cell's internal fan-out survives — the sink port's
    /// CellPort::min_strength (1 for a plain top-level output).
    sink_min: i32,
    /// repeaters planned for this path, decided ONCE at commit time with
    /// full tree context (cells shared with the net's other branches are
    /// excluded — a repeater there is a diode that would cut the other
    /// branch's conduction). finalize/validate reuse this plan verbatim
    /// instead of re-deriving it without that context.
    repeaters: Vec<RepeaterPlacement>,
}

#[derive(Debug, Clone)]
pub struct RepeaterPlacement {
    pub pos: Pos3,
    pub facing: crate::celllib::Direction,
    pub delay: u8,
}

/// Committed repeater state of the net currently being routed (one tree).
///
/// `dirs`: every repeater cell committed for this net, mapped to its
/// conduction direction (dx, dz). `stage`: every other committed tree cell
/// mapped to its REPEATER STAGE id: 0 for the source segment, and a fresh id
/// for the segment after each planned repeater. Two own-net cells of
/// different stages must never be conduction-adjacent (cardinal, |dy| <= 1):
/// such a contact can close a loop through a repeater (its output feeding
/// back into its input), which latches the net high (rule deck ERC.LOOP.2,
/// audit C1). Sibling-stage contact is electrically harmless, but the router
/// forbids every cross-stage contact: cheap, local, and conservative.
#[derive(Debug, Clone)]
pub(super) struct TreeReps {
    pub(super) dirs: HashMap<Pos3, (i32, i32)>,
    pub(super) stage: HashMap<Pos3, u32>,
    pub(super) n_stages: u32,
}

/// Stage id of an A* state that has passed one of its own (search-model)
/// repeater sites: a new segment, compatible with no committed tree cell.
const STAGE_FRESH: u32 = u32::MAX;

impl TreeReps {
    pub(super) fn new() -> Self {
        Self { dirs: HashMap::new(), stage: HashMap::new(), n_stages: 1 }
    }
    #[inline]
    pub(super) fn contains_key(&self, p: &Pos3) -> bool {
        self.dirs.contains_key(p)
    }
    #[inline]
    fn stage_of(&self, p: &Pos3) -> u32 {
        self.stage.get(p).copied().unwrap_or(0)
    }
    /// Record the stages of a freshly committed path whose cells[0] is
    /// already on the tree (or is the source). `new_reps` are this path's own
    /// planned repeaters (already inserted into `dirs`); each starts a new
    /// stage. Cells that are already tree cells keep their stage.
    pub(super) fn assign_stages(&mut self, cells: &[Pos3], new_reps: &[Pos3]) {
        let Some(first) = cells.first() else { return };
        let mut cur = self.stage_of(first);
        for c in cells {
            if self.dirs.contains_key(c) {
                if new_reps.contains(c) {
                    cur = self.n_stages;
                    self.n_stages += 1;
                }
                continue;
            }
            match self.stage.get(c) {
                Some(&s) => cur = s,
                None => {
                    self.stage.insert(*c, cur);
                }
            }
        }
    }
    /// True if a wire of this net at `p`, in stage `stage`, would touch (or
    /// be) a committed tree cell of a different stage. Grid-prefiltered: the
    /// stage map is consulted only for cells the grid says this net owns.
    #[inline]
    fn stage_conflict<G: GridView>(&self, grid: &G, net_id: NetId, p: Pos3, stage: u32) -> bool {
        let differs = |q: Pos3| -> bool {
            match grid.index(q) {
                Some(i) if grid.net_at_index(i) == Some(net_id) => {
                    matches!(self.stage.get(&q), Some(&s) if s != stage)
                }
                _ => false,
            }
        };
        if differs(p) {
            return true;
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in -1..=1 {
                if differs(Pos3::new(p.x + dx, p.y + dy, p.z + dz)) {
                    return true;
                }
            }
        }
        false
    }
    /// Whether the cross-stage test can fire for a state in `stage` at all:
    /// a single-stage tree is compatible with every non-fresh state.
    #[inline]
    fn stage_check_needed(&self, stage: u32) -> bool {
        !self.stage.is_empty() && (self.n_stages > 1 || stage == STAGE_FRESH)
    }
}

/// Pop-time exact cross-branch check: walk `path` with its REAL repeater
/// plan (each planned repeater starts a fresh segment) and report whether any
/// cell touches a committed tree cell of another stage (ERC.LOOP.2).
fn path_bypasses_tree<G: GridView>(
    grid: &G,
    net_id: NetId,
    tree: &TreeReps,
    path: &[Pos3],
    reps: &[RepeaterPlacement],
) -> bool {
    if tree.stage.is_empty() || path.is_empty() {
        return false;
    }
    let mut cur = tree.stage_of(&path[0]);
    for c in path {
        if reps.iter().any(|r| r.pos == *c) {
            cur = STAGE_FRESH;
            continue;
        }
        if tree.dirs.contains_key(c) {
            continue;
        }
        if let Some(&s) = tree.stage.get(c) {
            if s != cur {
                return true;
            }
        }
        if tree.stage_check_needed(cur) && tree.stage_conflict(grid, net_id, *c, cur) {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone, Default)]
pub struct RoutingStats {
    pub total_wire_blocks: usize,
    pub total_repeaters: usize,
    pub failed_nets: usize,
    pub critical_path_ticks: u32,
}

pub struct RouterConfig {
    pub max_iterations: usize,
    pub routing_layers: i32,
    pub isolation_gap: i32,
    pub rip_up_rounds: usize,
    pub bend_penalty: u32,
    pub via_penalty: u32,
    /// Run the commit-time invariant checker on the final routed set.
    /// Auto-suppressed for very large designs (see `route_with_negotiation`)
    /// so picorv32-scale routing stays fast.
    pub check_invariants: bool,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            max_iterations: 2_000_000,
            routing_layers: 8,
            isolation_gap: 0,
            rip_up_rounds: 8,
            bend_penalty: 1,
            // vertical (staircase) moves are penalised so A* keeps routes
            // flat and avoids the reversing zigzags that create intra-path
            // staircase headroom conflicts
            via_penalty: 3,
            check_invariants: true,
        }
    }
}

/// One packed u32 per cell: low 22 bits = occupancy code (0 = free,
/// net+1, or the two blocker sentinels), high bits = boolean cell flags.
/// Net ids must stay below OCC_MAX_NET (asserted on write).
const OCC_BITS: u32 = 22;
const OCC_MASK: u32 = (1 << OCC_BITS) - 1;
const OCC_CELL_BLOCKER: u32 = OCC_MASK;
const OCC_SUPPORT_BLOCKER: u32 = OCC_MASK - 1;
const F_PORTS: u32 = 1 << 22;
const F_PIN_RESERVED: u32 = 1 << 23;
const F_CLAIMED: u32 = 1 << 24;
const F_IS_WIRE: u32 = 1 << 25;
const F_WIRE_HAZARD: u32 = 1 << 26;
const F_INPUT_PIN: u32 = 1 << 27;
const F_TORCH: u32 = 1 << 28;
const F_LEVER: u32 = 1 << 29;
const F_CORRIDOR: u32 = 1 << 30;

/// The port strip: the rows north of the first cell row (z < `z_end`). Every pad and
/// every input pin of the first row is reached through it, and nothing else is: a
/// long east-west run there (a pad's net heading for cells hundreds of columns
/// away takes the strip because it is empty) walls pads in from the south, from
/// above and from the north at once. With a strip set, a search pays `cost` per
/// cell it lays in the strip further than `reach` columns from both ends of the
/// connection, so only the ends of a net stay there (docs/port_strip.md).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Strip {
    z_end: i32,
    reach: i32,
    cost: u32,
}

/// `Strip` for one connection (`xa`, `xb`: the columns of its two ends).
#[derive(Clone, Copy)]
struct StripCtx {
    s: Strip,
    xa: i32,
    xb: i32,
}

impl StripCtx {
    #[inline(always)]
    fn extra(&self, p: Pos3) -> u32 {
        if p.z < self.s.z_end && (p.x - self.xa).abs() > self.s.reach && (p.x - self.xb).abs() > self.s.reach {
            self.s.cost
        } else {
            0
        }
    }
}

struct OccupancyGrid {
    bounds: GridBounds,
    /// through traffic in the port strip is priced (`route.strip.cost`, or sink
    /// repair's strip evacuation); None = the strip is ordinary routing space
    strip: Option<Strip>,
    /// where the port strip ends (the first cell row's z), if the design has pads
    /// north of its cells
    strip_z: Option<i32>,
    /// packed per-cell word (occupancy code + flags), see OCC_BITS
    cells: Vec<u32>,
    /// owner (occ-encoded) of hazard cells; sparse, read only when F_WIRE_HAZARD
    hazard_owner_map: HashMap<u32, u32>,
    /// large designs: the cell dust behind a pin is the pin's own node, but a
    /// routed wire of the net must not touch it (only the pin does): dust
    /// conducts to dust, so past a repeater the contact closes a loop that
    /// latches (a DFF clock rail on the cell edge; ERC.LOOP.3). Solids and
    /// repeaters of the own cell stay exempt as before.
    strict_hazard: bool,
    /// occ-encoded owner of each corridor sink; sparse, read only when F_CORRIDOR
    corridor_owner_map: HashMap<u32, u32>,
    /// cells reserved for pin access — never soft-crossable by other nets
    /// net-owned cells that are headroom claims, NOT physical wires —
    /// they must stay air (a wire there would cut the diagonal below)
    /// cells holding an actual routed WIRE (set by mark()), as opposed to
    /// a pin-access reservation or headroom claim. The support rule only
    /// rejects real wires below: a net's own y-1 pin reservation is
    /// exactly the support slot its pin wire will use, not an obstacle.
    /// cell-internal wires/torches: routed wires adjacent to these
    /// connect/interfere; only the owning net may neighbor its own pin
    /// hazard cells electrically belonging to a pin's net (the wire or
    /// torch feeding the pin) — that net may legally sit next to them
    /// cell INPUT pins: these may only be entered from the north (z-1).
    /// The pin wire must form a N-S line to point into (and weakly power)
    /// the gate's torch-attach solid behind it; an east/west arrival
    /// leaves the solid unpowered and the gate stuck.
    /// cells holding a redstone TORCH (gate internals). A torch STRONGLY
    /// powers the solid block directly above it, and a routed wire resting
    /// on a strongly-powered block reads full power — so a wire two levels
    /// above a torch is shorted permanently high. No wire's support block
    /// may sit directly above one of these.
    /// nets too large to evict (clock/reset trees) — hard in soft mode
    frozen: HashSet<NetId>,
    /// flat mirror of `frozen`, indexed by NetId (hot-path lookups)
    frozen_bm: Vec<bool>,
    /// flat mirrors of lever_cells / corridor_sinks / corridor_owner, indexed by cell
    /// occ-encoded (net+1) owner of each corridor sink, 0 = none
    /// input-pin sink positions granted a reserved straight approach
    /// corridor. Populated REACTIVELY after the hard pass with the high-min
    /// (XOR/MUX) sinks of nets that failed to route, so a cleanly-routing
    /// design is never disturbed by corridor reservations (the spacing
    /// ladder's invariant: never perturb a design that already routes). See
    /// `pin_claim_cells`.
    corridor_sinks: HashSet<Pos3>,
    /// Depth of every input pin's private north escape stub (z-1..z-N).
    /// Set once before pin claims (see `pin_stub_depth`).
    pin_stub_depth: i32,
    /// Same for cell OUTPUT pins' south stub (z+1..z+N); see `src_stub_depth`.
    src_stub_depth: i32,
    /// Owner net of each corridor sink. The corridor GATE (only-enter-z-1
    /// flat-from-due-north) exists so the OWNER's arrival is straight-flat
    /// enough to host a boost repeater; applying it to every other net's
    /// search is pure collateral restriction. When `corridor_owned` is on,
    /// the gate consults this map and foreign nets route freely.
    corridor_owner: HashMap<Pos3, NetId>,
    /// AGNI_CORRIDOR_OWNED=1: scope the corridor gate to the owning net.
    corridor_owned: bool,
    /// top-level INPUT port cells. The MCHPRS harness replaces the wire at
    /// these positions with a LEVER (sim::mc::McSim::load), and a lever
    /// powers only cardinally-adjacent same-level wires — never a staircase
    /// diagonal. A route whose first hop off such a cell is vertical is
    /// electrically dead in-world even though it looks fine as wires.
    lever_cells: HashSet<Pos3>,
    /// Lever strong-power guard (see `passability`): when set, no wire may
    /// sit directly under a FOREIGN input lever's support (lever.y - 2).
    lever_guard: bool,
    /// Macro bodies inside the stack (`placer::macro_layers`): the closed box
    /// of each, (x0, x1, y0, y1, z0, z1) inclusive. A connection whose window
    /// meets one is routed through a guide whose window goes round the box
    /// (`SearchWindow::around_bodies`).
    bodies: Vec<[i32; 6]>,
    /// analog nets (`Netlist::analog_nets`): A* never places a repeater on
    /// them and prunes any state whose strength reaches 0
    analog_nets: HashSet<NetId>,
    /// no routed wire directly on a cell block (see `passability`);
    /// AGNI_CELL_TOP_GUARD=0 turns it off (diagnostics only)
    cell_top_guard: bool,
    /// pinned output pads (`place.pads`, docs/pads.md). A pad on the port row
    /// keeps a private lane (z-2..z+1 of its column) because the row's pads
    /// stand shoulder to shoulder, and a pinned input pad (a lever, whose first
    /// hop must be flat) keeps the same. A pinned output pad stands where the
    /// designer put it, often in a tight group (the lamps of a display), and
    /// reserves only itself and its support block. Isolation still keeps every
    /// foreign wire one block away from both. Above pad level the open sky of
    /// the pinned pads is closed (`Placement::open_sky`, `route_guarded`).
    slim_pads: HashSet<Pos3>,
}

impl OccupancyGrid {
    fn new(bounds: GridBounds) -> Self {
        let len = bounds.len();
        Self {
            bounds,
            strip: None,
            strip_z: None,
            cells: vec![0; len],
            hazard_owner_map: HashMap::new(),
            strict_hazard: false,
            corridor_owner_map: HashMap::new(),
            frozen: HashSet::new(),
            frozen_bm: Vec::new(),
            corridor_sinks: HashSet::new(),
            pin_stub_depth: 1,
            src_stub_depth: 1,
            corridor_owner: HashMap::new(),
            corridor_owned: crate::config::get().route.corridor_owned,
            lever_cells: HashSet::new(),
            lever_guard: true,
            bodies: Vec::new(),
            analog_nets: HashSet::new(),
            cell_top_guard: crate::config::get().route.cell_top_guard,
            slim_pads: HashSet::new(),
        }
    }

    #[inline]
    fn is_frozen(&self, n: NetId) -> bool {
        self.frozen_bm.get(n as usize).copied().unwrap_or(false)
    }

    /// The strip cost of a connection between `a` and `b`, if a strip is set.
    #[inline]
    fn strip_ctx(&self, a: Pos3, b: Pos3) -> Option<StripCtx> {
        self.strip.map(|s| StripCtx { s, xa: a.x, xb: b.x })
    }

    fn freeze(&mut self, n: NetId) {
        self.frozen.insert(n);
        if self.frozen_bm.len() <= n as usize {
            self.frozen_bm.resize(n as usize + 1, false);
        }
        self.frozen_bm[n as usize] = true;
    }

    fn add_lever(&mut self, p: Pos3) {
        self.lever_cells.insert(p);
        if let Some(i) = self.index(p) {
            self.set_lever_bm(i, true);
        }
    }

    fn add_corridor(&mut self, sink: Pos3, owner: NetId) {
        self.corridor_sinks.insert(sink);
        self.corridor_owner.insert(sink, owner);
        if let Some(i) = self.index(sink) {
            self.set_corridor_bm(i, true);
            self.set_corridor_owner_bm(i, net_to_occ(owner));
        }
    }

    fn mark(&mut self, pos: Pos3, net_id: NetId) {
        if let Some(idx) = self.index(pos) {
            self.set_occ(idx, net_to_occ(net_id));
            self.set_claimed(idx, false);
            self.set_is_wire(idx, true);
        }
        // claim the support cell below as shared solid infrastructure
        let below = Pos3::new(pos.x, pos.y - 1, pos.z);
        if let Some(bidx) = self.index(below) {
            if self.occ(bidx) == 0 {
                self.set_occ(bidx, SUPPORT_BLOCKER);
            }
        }
    }

    fn mark_cell_port(&mut self, pos: Pos3) {
        if let Some(idx) = self.index(pos) {
            self.set_cell_ports(idx, true);
        }
    }

    fn mark_cell_wire_hazard(&mut self, pos: Pos3) {
        if let Some(idx) = self.index(pos) {
            self.set_cell_wire_hazard(idx, true);
        }
    }

    fn mark_cell_interior(&mut self, pos: Pos3) {
        if let Some(idx) = self.index(pos) {
            if !self.cell_ports(idx) {
                self.set_occ(idx, CELL_BLOCKER);
            }
        }
    }

    /// Ensure the support slot below a wire cell is reserved as solid
    /// (used after evictions free cells that mark() saw as occupied).
    fn remark_support_below(&mut self, pos: Pos3) {
        let below = Pos3::new(pos.x, pos.y - 1, pos.z);
        if let Some(bidx) = self.index(below) {
            if self.occ(bidx) == 0 {
                self.set_occ(bidx, SUPPORT_BLOCKER);
            }
        }
    }

    fn mark_claim(&mut self, pos: Pos3, net_id: NetId) {
        if let Some(idx) = self.index(pos) {
            if self.occ(idx) == 0 || occ_to_net(self.occ(idx)) == Some(net_id) {
                if self.occ(idx) == 0 {
                    self.set_occ(idx, net_to_occ(net_id));
                    self.set_claimed(idx, true);
                }
                // an existing own WIRE stays a wire (claimed = false)
            }
        }
    }

    fn unmark_net(&mut self, net_id: NetId, paths: &[&[Pos3]]) {
        let encoded = net_to_occ(net_id);
        for path in paths {
            for &pos in *path {
                if let Some(idx) = self.index(pos) {
                    if self.occ(idx) == encoded {
                        self.set_occ(idx, 0);
                        self.set_claimed(idx, false);
                        self.set_is_wire(idx, false);
                    }
                }
            }
        }
    }

    fn index(&self, pos: Pos3) -> Option<usize> {
        self.bounds.index(pos)
    }

    fn pos_from_index(&self, idx: u32) -> Pos3 {
        self.bounds.pos_from_index(idx)
    }


    #[inline(always)]
    fn occ(&self, i: usize) -> u32 {
        let r = self.cells[i] & OCC_MASK;
        if r >= OCC_SUPPORT_BLOCKER {
            r | !OCC_MASK
        } else {
            r
        }
    }

    #[inline]
    fn set_occ(&mut self, i: usize, v: u32) {
        let r = if v == CELL_BLOCKER {
            OCC_CELL_BLOCKER
        } else if v == SUPPORT_BLOCKER {
            OCC_SUPPORT_BLOCKER
        } else {
            assert!(v < OCC_SUPPORT_BLOCKER, "net id exceeds packed occ range");
            v
        };
        self.cells[i] = (self.cells[i] & !OCC_MASK) | r;
    }

    #[inline(always)]
    fn flag(&self, i: usize, f: u32) -> bool {
        self.cells[i] & f != 0
    }

    #[inline(always)]
    fn set_flag(&mut self, i: usize, f: u32, b: bool) {
        if b {
            self.cells[i] |= f;
        } else {
            self.cells[i] &= !f;
        }
    }

    #[inline(always)]
    fn cell_ports(&self, i: usize) -> bool {
        self.flag(i, F_PORTS)
    }
    #[inline(always)]
    fn set_cell_ports(&mut self, i: usize, b: bool) {
        self.set_flag(i, F_PORTS, b)
    }

    #[inline(always)]
    fn pin_reserved(&self, i: usize) -> bool {
        self.flag(i, F_PIN_RESERVED)
    }
    #[inline(always)]
    fn set_pin_reserved(&mut self, i: usize, b: bool) {
        self.set_flag(i, F_PIN_RESERVED, b)
    }

    #[inline(always)]
    fn claimed(&self, i: usize) -> bool {
        self.flag(i, F_CLAIMED)
    }
    #[inline(always)]
    fn set_claimed(&mut self, i: usize, b: bool) {
        self.set_flag(i, F_CLAIMED, b)
    }

    #[inline(always)]
    fn is_wire(&self, i: usize) -> bool {
        self.flag(i, F_IS_WIRE)
    }
    #[inline(always)]
    fn set_is_wire(&mut self, i: usize, b: bool) {
        self.set_flag(i, F_IS_WIRE, b)
    }

    #[inline(always)]
    fn cell_wire_hazard(&self, i: usize) -> bool {
        self.flag(i, F_WIRE_HAZARD)
    }
    #[inline(always)]
    fn set_cell_wire_hazard(&mut self, i: usize, b: bool) {
        self.set_flag(i, F_WIRE_HAZARD, b)
    }

    #[inline(always)]
    fn cell_input_pin(&self, i: usize) -> bool {
        self.flag(i, F_INPUT_PIN)
    }
    #[inline(always)]
    fn set_cell_input_pin(&mut self, i: usize, b: bool) {
        self.set_flag(i, F_INPUT_PIN, b)
    }

    #[inline(always)]
    fn cell_torch(&self, i: usize) -> bool {
        self.flag(i, F_TORCH)
    }
    #[inline(always)]
    fn set_cell_torch(&mut self, i: usize, b: bool) {
        self.set_flag(i, F_TORCH, b)
    }

    #[inline(always)]
    fn lever_bm(&self, i: usize) -> bool {
        self.flag(i, F_LEVER)
    }
    #[inline(always)]
    fn set_lever_bm(&mut self, i: usize, b: bool) {
        self.set_flag(i, F_LEVER, b)
    }

    #[inline(always)]
    fn corridor_bm(&self, i: usize) -> bool {
        self.flag(i, F_CORRIDOR)
    }
    #[inline(always)]
    fn set_corridor_bm(&mut self, i: usize, b: bool) {
        self.set_flag(i, F_CORRIDOR, b)
    }

    fn hazard_owner(&self, i: usize) -> u32 {
        self.hazard_owner_map.get(&(i as u32)).copied().unwrap_or(0)
    }
    fn set_hazard_owner(&mut self, i: usize, v: u32) {
        self.hazard_owner_map.insert(i as u32, v);
    }
    fn corridor_owner_bm(&self, i: usize) -> u32 {
        if self.flag(i, F_CORRIDOR) {
            self.corridor_owner_map.get(&(i as u32)).copied().unwrap_or(0)
        } else {
            0
        }
    }
    fn set_corridor_owner_bm(&mut self, i: usize, v: u32) {
        self.corridor_owner_map.insert(i as u32, v);
    }

    /// per-array byte breakdown, logged once at creation
    fn log_layout(&self) {
        let n = self.cells.len();
        log::info!(
            "OccupancyGrid: {} cells ({}x{}x{}); packed word 4 B/cell = {:.1} MB              (was occ 4 + 9 bool + hazard_owner 4 + corridor_owner 4 = 21 B/cell = {:.1} MB);              sparse owner maps replace 2 dense u32 arrays",
            n, self.bounds.nx, self.bounds.ny, self.bounds.nz,
            (n * 4) as f64 / 1e6, (n * 21) as f64 / 1e6
        );
    }

    fn net_at_index(&self, idx: usize) -> Option<NetId> {
        occ_to_net(self.occ(idx))
    }

    fn len(&self) -> usize {
        self.cells.len()
    }
}

/// Read/write view of the occupancy state used by the A* search and the
/// per-net tree commit. `OccupancyGrid` implements it directly; the
/// parallel hard pass uses `SpecGrid` (src/router/par.rs), a copy-on-write
/// overlay over a shared immutable snapshot that records its writes
/// instead of applying them.
trait GridView {
    fn base(&self) -> &OccupancyGrid;
    /// packed cell word (occupancy code + flags), overlay-aware
    fn word(&self, i: usize) -> u32;
    fn mark(&mut self, pos: Pos3, net_id: NetId);
    fn mark_claim(&mut self, pos: Pos3, net_id: NetId);
    /// Declare that the search is about to read cells inside this inclusive
    /// x/z rectangle (callers include the +-1 neighbor margin themselves).
    /// No-op for the live grid.
    #[inline(always)]
    fn note_read_rect(&mut self, _x0: i32, _x1: i32, _z0: i32, _z1: i32) {}
    /// Whether this view wants tube reads declared as tile sets
    /// (`note_read_tiles`) instead of bounding rectangles.
    #[inline(always)]
    fn tile_reads(&self) -> bool {
        false
    }
    /// Declare that the search reads cells only inside these x/z tiles (all
    /// y). Callers include the neighbour margin (one tile of dilation).
    #[inline(always)]
    fn note_read_tiles(&mut self, _m: TileMask) {}

    #[inline(always)]
    fn index(&self, pos: Pos3) -> Option<usize> {
        self.base().bounds.index(pos)
    }
    #[inline(always)]
    fn pos_from_index(&self, idx: u32) -> Pos3 {
        self.base().bounds.pos_from_index(idx)
    }
    #[inline(always)]
    fn occ(&self, i: usize) -> u32 {
        let r = self.word(i) & OCC_MASK;
        if r >= OCC_SUPPORT_BLOCKER {
            r | !OCC_MASK
        } else {
            r
        }
    }
    #[inline(always)]
    fn net_at_index(&self, idx: usize) -> Option<NetId> {
        occ_to_net(self.occ(idx))
    }
    #[inline(always)]
    fn cell_ports(&self, i: usize) -> bool {
        self.word(i) & F_PORTS != 0
    }
    #[inline(always)]
    fn pin_reserved(&self, i: usize) -> bool {
        self.word(i) & F_PIN_RESERVED != 0
    }
    #[inline(always)]
    fn claimed(&self, i: usize) -> bool {
        self.word(i) & F_CLAIMED != 0
    }
    #[inline(always)]
    fn is_wire(&self, i: usize) -> bool {
        self.word(i) & F_IS_WIRE != 0
    }
    #[inline(always)]
    fn cell_wire_hazard(&self, i: usize) -> bool {
        self.word(i) & F_WIRE_HAZARD != 0
    }
    #[inline(always)]
    fn cell_input_pin(&self, i: usize) -> bool {
        self.word(i) & F_INPUT_PIN != 0
    }
    #[inline(always)]
    fn cell_torch(&self, i: usize) -> bool {
        self.word(i) & F_TORCH != 0
    }
    #[inline(always)]
    fn lever_bm(&self, i: usize) -> bool {
        self.word(i) & F_LEVER != 0
    }
    #[inline(always)]
    fn corridor_bm(&self, i: usize) -> bool {
        self.word(i) & F_CORRIDOR != 0
    }
    #[inline(always)]
    fn hazard_owner(&self, i: usize) -> u32 {
        self.base().hazard_owner(i)
    }
    #[inline(always)]
    fn corridor_owner_bm(&self, i: usize) -> u32 {
        self.base().corridor_owner_bm(i)
    }
    #[inline(always)]
    fn is_frozen(&self, n: NetId) -> bool {
        self.base().is_frozen(n)
    }

    /// Staircase headroom test for cell `hidx`: None = the diagonal would be
    /// cut or shorted there, Some(extra) = usable at that extra search cost
    /// (always 0 here; the repair search prices foreign headroom).
    #[inline]
    fn headroom(&self, hidx: usize, net_id: NetId, soft_penalty: Option<u32>) -> Option<u32> {
        let occ = self.occ(hidx);
        if occ == CELL_BLOCKER || occ == SUPPORT_BLOCKER {
            return None;
        }
        match occ_to_net(occ) {
            // own WIRE in headroom cuts the diagonal; own claim is fine
            Some(o) if o == net_id && !self.claimed(hidx) => None,
            Some(o)
                if o != net_id
                    && (soft_penalty.is_none() || self.pin_reserved(hidx) || self.is_frozen(o)) =>
            {
                None
            }
            _ => Some(0),
        }
    }

    /// Can `net_id` place a WIRE at `pos`, and at what extra cost?
    /// None = blocked. Some(0) = free or already ours. Some(p) = crossing
    /// another net's wire, allowed only in soft (negotiation) mode at
    /// penalty p — the victim gets evicted when the path commits.
    ///
    /// Physical redstone rules enforced here:
    /// - the cell below must be able to hold a support solid (not a
    ///   foreign wire)
    /// - no foreign wire may sit within cardinal distance 1 at dy in
    ///   {-1,0,+1}: such wires CONNECT in Minecraft (same-level and
    ///   staircase-diagonal), shorting the nets together
    fn passability(
        &self,
        pos: &Pos3,
        net_id: NetId,
        _gap: i32,
        is_endpoint: bool,
        soft_penalty: Option<u32>,
    ) -> Option<u32> {
        let idx = self.index(*pos)?;

        if (self.occ(idx) == CELL_BLOCKER || self.occ(idx) == SUPPORT_BLOCKER)
            && !self.cell_ports(idx)
        {
            return None;
        }

        // input pins are tree LEAVES: any extra wire connection bends the
        // pin's N-S shape and it stops powering the gate solid behind it
        if self.cell_input_pin(idx) && !is_endpoint {
            return None;
        }

        let mut extra = 0u32;
        if let Some(existing_net) = self.net_at_index(idx) {
            if existing_net == net_id {
                // own headroom claim must stay air — never a wire
                if self.claimed(idx) {
                    return None;
                }
                // own WIRE / pin-claim cell is reusable at no cost, BUT the
                // neighborhood checks below (support, above, isolation) still
                // apply. A net routing a wire onto its OWN reserved pin stub
                // can still land cardinally adjacent to a FOREIGN net's wire
                // or pin cell — a physical short. Skipping the isolation loop
                // here (the old fast-path `return Some(0)`) let exactly that
                // through: a cell-input's north escape stub materialised as a
                // wire directly in front of a top-level port on the next row,
                // shorting the two nets. Fall through instead of returning.
            } else if !is_endpoint {
                match soft_penalty {
                    Some(p) if !self.pin_reserved(idx) && !self.is_frozen(existing_net) => {
                        extra = p;
                    }
                    _ => return None,
                }
            }
        }

        // support: the cell below must be free or solid — no wire (not
        // even our own) can hold a support block
        let below = Pos3::new(pos.x, pos.y - 1, pos.z);
        if let Some(bidx) = self.index(below) {
            // a cell block directly below is never this wire's support: the
            // cell-interior sentinel reads as "solid", but the block may be
            // cell dust (wire on wire: DRC.SUP.1 / ERC.SHORT.3; dff_fall's
            // (4,1,3) on its top layer), a torch or a repeater, and a
            // solid there is the cell's own (weak power, ERC.HOT.4). The
            // isolation ring only looks cardinally, so an isolated block on
            // a cell's top layer slipped through (pico_dma8_rf s1).
            if self.base().cell_top_guard && self.cell_wire_hazard(bidx) && !self.cell_ports(idx) {
                return None;
            }
            if let Some(other) = self.net_at_index(bidx) {
                if other == net_id {
                    // own REAL wire or headroom claim below: unsupportable.
                    // Own PIN RESERVATION below is the support slot the pin
                    // wire was always going to use — allowed (without this,
                    // every pin whose y-1 access reservation exists would be
                    // self-sealed).
                    if self.is_wire(bidx) || self.claimed(bidx) {
                        return None;
                    }
                } else {
                    match soft_penalty {
                        Some(p) if !self.pin_reserved(bidx) && !self.is_frozen(other) => {
                            extra = extra.max(p);
                        }
                        _ => return None,
                    }
                }
            }
        } else {
            return None; // below grid bottom: no support possible
        }
        // strong-power short: a redstone torch two levels below strong-powers
        // the support block directly beneath this wire, driving the wire to
        // full power regardless of its real net. Never rest a wire there.
        let two_below = Pos3::new(pos.x, pos.y - 2, pos.z);
        if let Some(tidx) = self.index(two_below) {
            if self.cell_torch(tidx) {
                return None;
            }
        }
        // lever strong-power short: sim::mc swaps every top-level input port
        // wire for a FLOOR lever, and a lever strongly powers the block it is
        // attached to — the port's support at (x, y-1, z). A strongly powered
        // solid drives every dust touching it, so a FOREIGN wire directly
        // beneath that support (x, y-2, z) reads 15 whenever the lever is on
        // (mult4 under AGNI_HARD_BAND=1: a[3]'s wire at (16,-2,-5) ran under
        // b[0]'s lever at (16,0,-5) and read 1 with a[3]=0). The support's
        // four side faces are already foreign-free via the port's isolation
        // ring (cardinal dy=-1); the face below is the one gap.
        let two_above = Pos3::new(pos.x, pos.y + 2, pos.z);
        if let Some(lidx) = self.index(two_above) {
            if self.base().lever_guard
                && self.lever_bm(lidx)
                && self.net_at_index(lidx) != Some(net_id)
            {
                return None;
            }
        }
        // symmetric to the support rule: a wire directly ABOVE (same column,
        // one level up) rests ON this cell as its solid support, so this
        // cell cannot itself become a wire — that would strand the upper
        // wire with no support. A headroom CLAIM above is air, not a wire,
        // and is fine; a support/cell blocker above is solid and also fine.
        let above = Pos3::new(pos.x, pos.y + 1, pos.z);
        if let Some(aidx) = self.index(above) {
            if !self.claimed(aidx) {
                if let Some(owner) = self.net_at_index(aidx) {
                    if owner == net_id {
                        return None; // own wire above: cannot support it from here
                    }
                    match soft_penalty {
                        Some(p) if !self.pin_reserved(aidx) && !self.is_frozen(owner) => {
                            extra = extra.max(p);
                        }
                        _ => return None,
                    }
                }
            }
        }

        // the net's own pin touches its own cell by design
        let own_pin = self.base().strict_hazard
            && self.cell_ports(idx)
            && self.net_at_index(idx) == Some(net_id);

        // isolation: foreign wires connect across cardinal+-1y adjacency,
        // and cell-internal wires/torches interfere the same way (only a
        // net's own pin may be neighbored)
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in -1..=1 {
                let neighbor = Pos3::new(pos.x + dx, pos.y + dy, pos.z + dz);
                if let Some(nidx) = self.index(neighbor) {
                    let owner = self.net_at_index(nidx);
                    if self.cell_wire_hazard(nidx)
                        && owner != Some(net_id)
                        && self.hazard_owner(nidx) != net_to_occ(net_id)
                        && !own_pin
                    {
                        return None; // cannot evict a cell's internals
                    }
                    if let Some(other_net) = owner {
                        if other_net != net_id {
                            match soft_penalty {
                                Some(p)
                                    if !self.pin_reserved(nidx)
                                        && !self.is_frozen(other_net) =>
                                {
                                    extra = extra.max(p);
                                }
                                _ => return None,
                            }
                        }
                    }
                }
            }
        }
        Some(extra)
    }
}

impl GridView for OccupancyGrid {
    #[inline(always)]
    fn base(&self) -> &OccupancyGrid {
        self
    }
    #[inline(always)]
    fn word(&self, i: usize) -> u32 {
        self.cells[i]
    }
    fn mark(&mut self, pos: Pos3, net_id: NetId) {
        OccupancyGrid::mark(self, pos, net_id)
    }
    fn mark_claim(&mut self, pos: Pos3, net_id: NetId) {
        OccupancyGrid::mark_claim(self, pos, net_id)
    }
}

#[derive(Clone, Copy)]
struct GridBounds {
    x0: i32,
    y0: i32,
    z0: i32,
    nx: usize,
    ny: usize,
    nz: usize,
}

impl GridBounds {
    fn new(min_x: i32, max_x: i32, min_z: i32, max_z: i32, routing_layers: i32) -> Self {
        let x0 = min_x - 8;
        let z0 = min_z - 8;
        let y0 = -4;
        let x1 = max_x + 8 + 1;
        let z1 = max_z + 8 + 1;
        let y1 = routing_layers;
        let nx = (x1 - x0) as usize;
        let ny = (y1 - y0) as usize;
        let nz = (z1 - z0) as usize;
        let len = nx
            .checked_mul(ny)
            .and_then(|v| v.checked_mul(nz))
            .expect("routing grid too large");
        assert!(
            len <= u32::MAX as usize,
            "routing grid exceeds packed index range"
        );
        Self {
            x0,
            y0,
            z0,
            nx,
            ny,
            nz,
        }
    }

    fn len(&self) -> usize {
        self.nx * self.ny * self.nz
    }

    fn max_x(&self) -> i32 {
        self.x0 + self.nx as i32 - 1
    }

    fn max_y(&self) -> i32 {
        self.y0 + self.ny as i32 - 1
    }

    fn max_z(&self) -> i32 {
        self.z0 + self.nz as i32 - 1
    }

    fn contains(&self, pos: Pos3) -> bool {
        pos.x >= self.x0
            && pos.x < self.x0 + self.nx as i32
            && pos.y >= self.y0
            && pos.y < self.y0 + self.ny as i32
            && pos.z >= self.z0
            && pos.z < self.z0 + self.nz as i32
    }

    fn index(&self, pos: Pos3) -> Option<usize> {
        if !self.contains(pos) {
            return None;
        }

        Some(
            ((pos.y - self.y0) as usize * self.nz + (pos.z - self.z0) as usize) * self.nx
                + (pos.x - self.x0) as usize,
        )
    }

    fn pos_from_index(&self, idx: u32) -> Pos3 {
        let idx = idx as usize;
        let yz = self.nx * self.nz;
        let y = idx / yz;
        let rem = idx % yz;
        let z = rem / self.nx;
        let x = rem % self.nx;
        Pos3::new(self.x0 + x as i32, self.y0 + y as i32, self.z0 + z as i32)
    }
}

/// Stacked layers (`route.y_confine`: n): the levels a connection whose ends are at
/// `a` and `b` may search, inside `lo..=hi`: the layers of the two ends plus n layers
/// each side (a layer = `TIER_PITCH` levels from 4 under its pin level). Unset: n = 0
/// above 2 layers (a connection inside one layer is routed as in 2D, one between
/// layers in the layers from one end to the other), else `lo..=hi`.
fn confine_y(a: i32, b: i32, lo: i32, hi: i32) -> (i32, i32) {
    let c = crate::config::get();
    match c.route.y_confine.or((c.place.layers > 2).then_some(0)) {
        Some(n) => {
            let p = crate::placer::TIER_PITCH;
            let layer = |y: i32| (y + 4).div_euclid(p);
            let (t0, t1) = (layer(a.min(b)) - n as i32, layer(a.max(b)) + n as i32);
            (lo.max(t0 * p - 4), hi.min(t1 * p + p - 5))
        }
        None => (lo, hi),
    }
}

#[derive(Clone, Copy)]
struct SearchWindow {
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
    min_z: i32,
    max_z: i32,
}

impl SearchWindow {
    fn full(bounds: GridBounds) -> Self {
        Self {
            min_x: bounds.x0,
            max_x: bounds.max_x(),
            min_y: bounds.y0,
            max_y: bounds.max_y(),
            min_z: bounds.z0,
            max_z: bounds.max_z(),
        }
    }

    fn between(source: Pos3, sink: Pos3, margin: i32, bounds: GridBounds) -> Self {
        let (min_y, max_y) = confine_y(
            source.y,
            sink.y,
            (source.y.min(sink.y) - margin).max(bounds.y0),
            (source.y.max(sink.y) + margin).min(bounds.max_y()),
        );
        Self {
            min_x: (source.x.min(sink.x) - margin).max(bounds.x0),
            max_x: (source.x.max(sink.x) + margin).min(bounds.max_x()),
            min_y,
            max_y,
            min_z: (source.z.min(sink.z) - margin).max(bounds.z0),
            max_z: (source.z.max(sink.z) + margin).min(bounds.max_z()),
        }
    }

    /// Does the window meet a macro body inside the stack?
    fn meets_body(&self, bodies: &[[i32; 6]]) -> bool {
        bodies.iter().any(|b| self.meets(b))
    }

    fn meets(&self, b: &[i32; 6]) -> bool {
        b[0] <= self.max_x && self.min_x <= b[1] && b[2] <= self.max_y && self.min_y <= b[3] && b[4] <= self.max_z && self.min_z <= b[5]
    }

    /// The window widened in x and z to go round every macro body it meets
    /// (the body's footprint plus `BODY_ROUND` on each side): a connection
    /// from above a body to below it has to leave the body's footprint.
    fn around_bodies(mut self, bodies: &[[i32; 6]], bounds: GridBounds) -> Self {
        for b in bodies {
            if self.meets(b) {
                self.min_x = self.min_x.min(b[0] - BODY_ROUND).max(bounds.x0);
                self.max_x = self.max_x.max(b[1] + BODY_ROUND).min(bounds.max_x());
                self.min_z = self.min_z.min(b[4] - BODY_ROUND).max(bounds.z0);
                self.max_z = self.max_z.max(b[5] + BODY_ROUND).min(bounds.max_z());
            }
        }
        self
    }

    /// Guide pops allowed on top of the ordinary budget when the window goes
    /// round bodies: the guide may flood the faces of the bodies it meets.
    fn body_budget(&self, bodies: &[[i32; 6]]) -> usize {
        bodies
            .iter()
            .filter(|b| self.meets(b))
            .map(|b| 8 * (b[1] - b[0] + 1) as usize * (b[5] - b[4] + 1) as usize)
            .sum::<usize>()
            .min(8_000_000)
    }

    fn contains(&self, pos: Pos3) -> bool {
        pos.x >= self.min_x
            && pos.x <= self.max_x
            && pos.y >= self.min_y
            && pos.y <= self.max_y
            && pos.z >= self.min_z
            && pos.z <= self.max_z
    }

    /// True if `pos` sits on a window edge that a LARGER window would
    /// actually extend (i.e. the edge is not already clamped to the grid).
    /// If a search EXHAUSTS without any reachable node on such an edge,
    /// its reachable set is strictly interior — a bigger window explores
    /// exactly the same set (new cells are only reachable THROUGH the
    /// ring), so escalating the window is provably futile.
    fn on_growable_boundary(&self, pos: Pos3, bounds: GridBounds) -> bool {
        (pos.x == self.min_x && self.min_x > bounds.x0)
            || (pos.x == self.max_x && self.max_x < bounds.max_x())
            || (pos.z == self.min_z && self.min_z > bounds.z0)
            || (pos.z == self.max_z && self.max_z < bounds.max_z())
    }
}

/// Per-cell A* scratch record (12 B). All-zero == untouched this search.
/// Chunks are returned to a pool and zeroed at every `begin_epoch`, so any
/// non-zero state belongs to the CURRENT search and no per-record epoch
/// stamps are needed (the epoch args of the accessors are kept for API
/// compatibility and checked in debug builds).
#[derive(Clone, Copy, Default)]
struct ACell {
    cost: u32,
    came_from: u32,
    /// bit0: cost/came_from valid; bit1: closed (popped; the heuristic is
    /// inadmissible so closed nodes must be frozen to keep the path-dependent
    /// signal model consistent); bit2: pass memo valid, bits 8..16: memo value
    /// (255 = blocked/None, 0..=254 = Some(extra cost)).
    flags: u32,
}

const F_SET: u32 = 1;
const F_CLOSED: u32 = 2;
const F_PASS: u32 = 4;

const ACHUNK_SHIFT: usize = 6;
const ACHUNK: usize = 1 << ACHUNK_SHIFT;
const ACHUNK_MASK: usize = ACHUNK - 1;
/// max chunks kept in the per-scratch pool between searches (~200 MB)
const APOOL_CAP: usize = 262_144;

type AChunk = Box<[ACell; ACHUNK]>;

/// Sparse A* scratch: the flat cell index space is cut into 64-cell chunks
/// allocated on first WRITE (from a pool). Reads of an unallocated chunk behave
/// like a zero cell. At every `begin_epoch` the chunks touched by the previous
/// search are zeroed and returned to the pool, so memory is proportional to ONE
/// search's footprint rather than the union of all searches.
struct AstarScratch {
    table: Vec<Option<AChunk>>,
    touched: Vec<u32>,
    pool: Vec<AChunk>,
    epoch: u32,
    hw_touched: usize,
    hw_pool: usize,
}

impl AstarScratch {
    fn new(len: usize) -> Self {
        let n = (len + ACHUNK - 1) >> ACHUNK_SHIFT;
        let mut table = Vec::new();
        table.resize_with(n, || None);
        Self { table, touched: Vec::new(), pool: Vec::new(), epoch: 0, hw_touched: 0, hw_pool: 0 }
    }

    /// bytes currently held by live + pooled chunks + the chunk table
    fn bytes(&self) -> usize {
        (self.touched.len() + self.pool.len()) * ACHUNK * std::mem::size_of::<ACell>()
            + self.table.len() * std::mem::size_of::<Option<AChunk>>()
    }

    /// (high-water chunks touched by one search, high-water pool chunks)
    fn high_water(&self) -> (usize, usize) {
        (self.hw_touched, self.hw_pool)
    }

    #[inline]
    fn get(&self, idx: usize) -> Option<&ACell> {
        match &self.table[idx >> ACHUNK_SHIFT] {
            Some(c) => Some(&c[idx & ACHUNK_MASK]),
            None => None,
        }
    }

    #[inline]
    fn get_mut(&mut self, idx: usize) -> &mut ACell {
        let ci = idx >> ACHUNK_SHIFT;
        if self.table[ci].is_none() {
            let ch = self
                .pool
                .pop()
                .unwrap_or_else(|| Box::new([ACell::default(); ACHUNK]));
            self.table[ci] = Some(ch);
            self.touched.push(ci as u32);
        }
        &mut self.table[ci].as_mut().unwrap()[idx & ACHUNK_MASK]
    }

    fn begin_epoch(&mut self) -> u32 {
        self.hw_touched = self.hw_touched.max(self.touched.len());
        for ci in self.touched.drain(..) {
            if let Some(mut ch) = self.table[ci as usize].take() {
                if self.pool.len() < APOOL_CAP {
                    ch.fill(ACell::default());
                    self.pool.push(ch);
                }
            }
        }
        self.hw_pool = self.hw_pool.max(self.pool.len());
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.epoch = 1;
        }
        self.epoch
    }

    #[inline]
    fn pass_get(&self, idx: usize, epoch: u32) -> Option<Option<u32>> {
        debug_assert_eq!(epoch, self.epoch);
        let w = self.get(idx)?.flags;
        if w & F_PASS != 0 {
            let v = (w >> 8) & 0xFF;
            Some(if v == 255 { None } else { Some(v) })
        } else {
            None
        }
    }

    #[inline]
    fn pass_set(&mut self, idx: usize, epoch: u32, v: Option<u32>) {
        debug_assert_eq!(epoch, self.epoch);
        let val = match v {
            None => 255,
            Some(x) => {
                debug_assert!(x < 255);
                x.min(254)
            }
        };
        let c = self.get_mut(idx);
        c.flags = (c.flags & (F_SET | F_CLOSED)) | F_PASS | (val << 8);
    }

    #[inline]
    fn cost_at(&self, idx: usize, epoch: u32) -> u32 {
        debug_assert_eq!(epoch, self.epoch);
        match self.get(idx) {
            Some(c) if c.flags & F_SET != 0 => c.cost,
            _ => u32::MAX,
        }
    }

    #[inline]
    fn came_from_at(&self, idx: usize) -> u32 {
        self.get(idx).map_or(0, |c| c.came_from)
    }

    #[inline]
    fn set(&mut self, idx: usize, epoch: u32, cost: u32, prev: u32) {
        debug_assert_eq!(epoch, self.epoch);
        let c = self.get_mut(idx);
        c.flags |= F_SET;
        c.cost = cost;
        c.came_from = prev;
    }

    #[inline]
    fn is_closed(&self, idx: usize, epoch: u32) -> bool {
        debug_assert_eq!(epoch, self.epoch);
        self.get(idx).is_some_and(|c| c.flags & F_CLOSED != 0)
    }

    #[inline]
    fn close(&mut self, idx: usize, epoch: u32) {
        debug_assert_eq!(epoch, self.epoch);
        self.get_mut(idx).flags |= F_CLOSED;
    }
}

/// Number of strength bands for flagged (pin-funnel) cells. Higher band =
/// stronger arrival. band 1: s<=0, 2: 1..=4, 3: 5..=9, 4: 10..=15.
const BAND_K: u8 = 4;

fn band_slot(s: i32) -> u8 {
    if s <= 0 {
        1
    } else if s <= 4 {
        2
    } else if s <= 9 {
        3
    } else {
        4
    }
}

/// Lever A: strength-in-state A* for the handful of cells around a corridor
/// sink's approach. The flat scratch keys state on cell only, so the first
/// (cheapest) arrival at the corridor landing z-2 — which is DEAD (s<=0) via a
/// bent approach — locks the cell and the `s<=0 && !at_straight_flat` prune
/// then kills the z-2 -> z-1 move before z-1's guaranteed boost fires. Banding
/// the funnel cells (Chebyshev r<=2 of the landing) lets a stronger-but-costlier
/// LIVE arrival occupy a distinct (cell, band) state, survive, and reach the
/// pin. See tmp/strength_astar_notes.md for the full soundness argument.
///
/// Storage is hybrid: non-flagged cells (band 0) use the flat epoch-stamped
/// AstarScratch UNCHANGED; flagged cells (bands 1..=K) live in these side maps.
/// When `active` is false (any non-corridor attempt) every band is 0, the maps
/// stay empty, and every accessor delegates to AstarScratch — byte-identical to
/// the original single-state search.
struct BandCtx {
    active: bool,
    /// full-state retry (change 4b): every cell is flagged and the band key
    /// is (exact strength, arrival direction, flat/stair arrival)
    full: bool,
    center: Pos3,
    /// (cell, band) -> (cost, parent_cell, parent_band); holds open AND closed
    /// flagged states (closed ones are never re-set, so their predecessor is
    /// frozen — same invariant the flat closed set gives band-0 cells).
    entries: HashMap<(u32, u8), (u32, u32, u8)>,
    closed: HashSet<(u32, u8)>,
    /// non-flagged cell -> its parent's band, ONLY when that parent is flagged
    /// (parent_band != 0). Keeps reconstruction of a band-0 cell whose
    /// predecessor is a flagged state sound without a grid-sized parallel array.
    nf_parent_band: HashMap<u32, u8>,
}

impl BandCtx {
    fn new(active: bool, center: Pos3) -> Self {
        Self {
            active,
            full: false,
            center,
            entries: HashMap::new(),
            closed: HashSet::new(),
            nf_parent_band: HashMap::new(),
        }
    }

    fn is_flagged(&self, p: Pos3) -> bool {
        self.active
            && (self.full
                || ((p.x - self.center.x).abs() <= 2
                    && (p.y - self.center.y).abs() <= 2
                    && (p.z - self.center.z).abs() <= 2))
    }

    /// Band of a state. Funnel mode: strength slot 1..=BAND_K. Full mode:
    /// 1 + strength*8 + dir*2 + stair, i.e. 1..=128, so arrivals that differ
    /// in anything the move rules read (strength, direction for bends and
    /// straight-flat, flat vs staircase arrival) are distinct states.
    fn band_of(&self, pos: Pos3, strength: i32, dir: Option<u8>, dy: i8) -> u8 {
        if !self.is_flagged(pos) {
            0
        } else if self.full {
            let s = strength.clamp(0, 15) as u8;
            let (d, st) = match dir {
                Some(d) => (d, (dy != 0) as u8),
                None => (0, 1),
            };
            1 + s * 8 + d * 2 + st
        } else {
            band_slot(strength)
        }
    }

    fn is_closed(&self, astar: &AstarScratch, idx: u32, band: u8, epoch: u32) -> bool {
        if band == 0 {
            astar.is_closed(idx as usize, epoch)
        } else {
            self.closed.contains(&(idx, band))
        }
    }

    fn close(&mut self, astar: &mut AstarScratch, idx: u32, band: u8, epoch: u32) {
        if band == 0 {
            astar.close(idx as usize, epoch);
        } else {
            self.closed.insert((idx, band));
        }
    }

    fn cost(&self, astar: &AstarScratch, idx: u32, band: u8, epoch: u32) -> u32 {
        if band == 0 {
            astar.cost_at(idx as usize, epoch)
        } else {
            self.entries.get(&(idx, band)).map(|e| e.0).unwrap_or(u32::MAX)
        }
    }

    fn set(
        &mut self,
        astar: &mut AstarScratch,
        idx: u32,
        band: u8,
        cost: u32,
        parent_cell: u32,
        parent_band: u8,
        epoch: u32,
    ) {
        if band == 0 {
            astar.set(idx as usize, epoch, cost, parent_cell);
            if self.active {
                if parent_band != 0 {
                    self.nf_parent_band.insert(idx, parent_band);
                } else if !self.nf_parent_band.is_empty() {
                    self.nf_parent_band.remove(&idx);
                }
            }
        } else {
            self.entries.insert((idx, band), (cost, parent_cell, parent_band));
        }
    }

    fn parent(&self, astar: &AstarScratch, idx: u32, band: u8) -> (u32, u8) {
        if band == 0 {
            (
                astar.came_from_at(idx as usize),
                self.nf_parent_band.get(&idx).copied().unwrap_or(0),
            )
        } else {
            let (_, pc, pb) = self.entries[&(idx, band)];
            (pc, pb)
        }
    }

    /// Flagged-cell dominance: a new (cost, band) is useless if an existing
    /// state is both no weaker AND no costlier. Pure pruning of the state
    /// blow-up; never changes which routes are reachable.
    fn dominated(&self, idx: u32, band: u8, cost: u32) -> bool {
        if self.full {
            // same direction/arrival class, no weaker, no costlier
            let mut b = band;
            loop {
                if let Some(&(c, _, _)) = self.entries.get(&(idx, b)) {
                    if c <= cost {
                        return true;
                    }
                }
                if b > 128 - 8 {
                    return false;
                }
                b += 8;
            }
        }
        for b in band..=BAND_K {
            if let Some(&(c, _, _)) = self.entries.get(&(idx, b)) {
                if c <= cost {
                    return true;
                }
            }
        }
        false
    }
}

/// AGNI_PROF=1 cheap profiling counters (nanos / counts), relaxed atomics.
pub(crate) mod prof {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    pub static ATTEMPT_NS: AtomicU64 = AtomicU64::new(0);
    pub static ATTEMPTS: AtomicU64 = AtomicU64::new(0);
    pub static POPS: AtomicU64 = AtomicU64::new(0);
    pub static PUSHES: AtomicU64 = AtomicU64::new(0);
    pub static POCKET_NS: AtomicU64 = AtomicU64::new(0);
    pub static ROUTE_NET_NS: AtomicU64 = AtomicU64::new(0);
    pub static RIPCLAIM_NS: AtomicU64 = AtomicU64::new(0);
    pub static VICTIM_NS: AtomicU64 = AtomicU64::new(0);
    pub static WINDOW_NS: AtomicU64 = AtomicU64::new(0);
    pub static SNAP_NS: AtomicU64 = AtomicU64::new(0);
    pub static SNAPS: AtomicU64 = AtomicU64::new(0);
    // --- research instrumentation (AGNI_PROF=1): A* search anatomy ---
    pub static S_ATT: AtomicU64 = AtomicU64::new(0); // successful attempts
    pub static S_POPS: AtomicU64 = AtomicU64::new(0); // pops in successful attempts
    pub static S_CELLS: AtomicU64 = AtomicU64::new(0); // path cells found
    pub static S_G: AtomicU64 = AtomicU64::new(0); // sum of path cost g
    pub static S_H0: AtomicU64 = AtomicU64::new(0); // sum of manhattan(nearest, sink)
    pub static S_BENDS: AtomicU64 = AtomicU64::new(0);
    pub static S_VIAS: AtomicU64 = AtomicU64::new(0);
    pub static S_WIN: AtomicU64 = AtomicU64::new(0); // sum of window volumes
    pub static F_CAP_POPS: AtomicU64 = AtomicU64::new(0);
    pub static F_CAP_ATT: AtomicU64 = AtomicU64::new(0);
    pub static F_EXH_POPS: AtomicU64 = AtomicU64::new(0);
    pub static F_EXH_ATT: AtomicU64 = AtomicU64::new(0);
    pub static F_WIN: AtomicU64 = AtomicU64::new(0);
    // sink-aware acceptance / starve accounting (counted even without PROF)
    pub static STARVE_REJ: AtomicU64 = AtomicU64::new(0);
    pub static STARVE_COMMIT: AtomicU64 = AtomicU64::new(0);
    pub static BOOST_ACC: AtomicU64 = AtomicU64::new(0);
    pub static BOOST_REJ: AtomicU64 = AtomicU64::new(0);
    pub static GUIDE_RUNS: AtomicU64 = AtomicU64::new(0);
    pub static GUIDE_POPS: AtomicU64 = AtomicU64::new(0);
    pub static GUIDE_FOUND: AtomicU64 = AtomicU64::new(0);
    pub static GUIDE_SEALED: AtomicU64 = AtomicU64::new(0);
    pub static GUIDE_BUDGET: AtomicU64 = AtomicU64::new(0);
    pub static TUBE_ATT: AtomicU64 = AtomicU64::new(0);
    pub static TUBE_OK: AtomicU64 = AtomicU64::new(0);
    pub static TUBE_POPS: AtomicU64 = AtomicU64::new(0);
    pub static RETRY_RUNS: AtomicU64 = AtomicU64::new(0);
    pub static RETRY_WINS: AtomicU64 = AtomicU64::new(0);
    pub static RETRY_FIXED: AtomicU64 = AtomicU64::new(0);
    pub static FULL_RUNS: AtomicU64 = AtomicU64::new(0);
    pub static FULL_OK: AtomicU64 = AtomicU64::new(0);
    pub static FULL_CAP: AtomicU64 = AtomicU64::new(0);
    pub static POPS_BY_Y: [AtomicU64; 32] = [const { AtomicU64::new(0) }; 32];
    pub fn on() -> bool {
        static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *E.get_or_init(|| crate::config::get().diag.prof)
    }
    pub fn add(c: &AtomicU64, v: u64) {
        c.fetch_add(v, Relaxed);
    }
    pub fn dump(tag: &str) {
        if !on() {
            return;
        }
        let g = |c: &AtomicU64| c.load(Relaxed);
        log::info!(
            "PROF[{}] attempts={} pops={} pushes={} attempt_s={:.2} pocket_s={:.2} route_net_s={:.2} ripclaim_s={:.2} victim_s={:.2} window_s={:.2} snap_s={:.2} snaps={}",
            tag, g(&ATTEMPTS), g(&POPS), g(&PUSHES),
            g(&ATTEMPT_NS) as f64 / 1e9, g(&POCKET_NS) as f64 / 1e9, g(&ROUTE_NET_NS) as f64 / 1e9,
            g(&RIPCLAIM_NS) as f64 / 1e9, g(&VICTIM_NS) as f64 / 1e9, g(&WINDOW_NS) as f64 / 1e9,
            g(&SNAP_NS) as f64 / 1e9, g(&SNAPS)
        );
        let by_y: Vec<String> = POPS_BY_Y.iter().map(|c| c.load(Relaxed).to_string()).collect();
        log::info!(
            "PROF[{}] astar: bends/100cells={:.1} vias/100cells={:.1} succ att={} pops={} cells={} pops/cell={:.1} g/h0={:.3} len/h0={:.3} win/cells={:.1} | cap att={} pops={} | exh att={} pops={} fail_win={} | pops_by_y(y0=-4)=[{}]",
            tag, 100.0 * g(&S_BENDS) as f64 / g(&S_CELLS).max(1) as f64, 100.0 * g(&S_VIAS) as f64 / g(&S_CELLS).max(1) as f64,
            g(&S_ATT), g(&S_POPS), g(&S_CELLS),
            g(&S_POPS) as f64 / g(&S_CELLS).max(1) as f64,
            g(&S_G) as f64 / g(&S_H0).max(1) as f64,
            g(&S_CELLS) as f64 / g(&S_H0).max(1) as f64,
            g(&S_WIN) as f64 / g(&S_CELLS).max(1) as f64,
            g(&F_CAP_ATT), g(&F_CAP_POPS), g(&F_EXH_ATT), g(&F_EXH_POPS), g(&F_WIN),
            by_y.join(",")
        );
        log::info!(
            "PROF[{}] tube: guide runs={} pops={} found={} sealed={} budget={} | tube att={} ok={} pops={}",
            tag, g(&GUIDE_RUNS), g(&GUIDE_POPS), g(&GUIDE_FOUND), g(&GUIDE_SEALED), g(&GUIDE_BUDGET),
            g(&TUBE_ATT), g(&TUBE_OK), g(&TUBE_POPS)
        );
    }
}

fn band_enabled() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| crate::config::get().route.band)
}

/// AGNI_SINK_BOOST (default on, =0 disables): on large designs (bounded_fallback) accept
/// a sink arrival below the pin minimum when a repeater on the path's most
/// recent straight-flat site would deliver it (docs/routing_plan_long_nets.md
/// change 3).
fn sink_boost_enabled() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| crate::config::get().route.sink_boost)
}

/// AGNI_FULL_STATE_RETRY=1 (change 4b): a hard-pass sink on a large design
/// that fails every ordinary attempt is searched once more with a full
/// (cell, strength, direction, stair) state on every cell, inside its tube
/// (long sinks) or its margin-16 window. AGNI_FULL_STATE_POPS (2 M) caps it.
fn full_state_retry() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| crate::config::get().route.full_state.retry)
}

fn full_state_pops() -> usize {
    static E: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *E.get_or_init(|| crate::config::get().route.full_state.pops)
}

fn max_iter_override() -> Option<usize> {
    static E: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
    *E.get_or_init(|| crate::config::get().route.max_iter)
}

/// Hard-pass pop budget mode (AGNI_CAP_MODE): `window` (default) sizes the
/// budget of a large-design hard-pass search to its window volume, clamped to
/// [max_iterations, WINDOW_CAP_MAX]; `fixed` keeps the flat max_iterations.
/// Measured (docs/routing_plan_long_nets.md 2.1): a successful long search
/// pops ~1.06x its window volume, so a flat 2 M cap false-fails every window
/// above 2 M cells ("itercap").
fn cap_mode_window() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| crate::config::get().route.cap.mode == crate::config::CapMode::Window)
}

const WINDOW_CAP_MAX: usize = 32_000_000;

/// AGNI_CAP_MULT: pops allowed per window cell in `window` cap mode. A
/// search that floods its window also re-pops stale heap entries, so a
/// failing-then-exhausting or late-succeeding search needs more than one pop
/// per cell; at 1x the B0 benchmark still capped 46 attempts.
fn cap_mult() -> usize {
    static E: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *E.get_or_init(|| crate::config::get().route.cap.mult.max(1))
}

/// Two-level (guide + tube) search, docs/routing_plan_long_nets.md change 2.
/// On by default (AGNI_TUBE=0 disables) for hard-pass sinks on large designs whose nearest
/// tree cell is at least AGNI_TUBE_MIN (96) cells away. AGNI_TUBE_TILE (8)
/// is the x/z tile edge, AGNI_TUBE_DILATE (1) the first ladder rung's tile
/// dilation (the second rung uses 3x that).
#[derive(Clone, Copy)]
struct TubeCfg {
    on: bool,
    min_dist: u32,
    tile: i32,
    dilate: i32,
}

fn tube_cfg() -> TubeCfg {
    static E: std::sync::OnceLock<TubeCfg> = std::sync::OnceLock::new();
    *E.get_or_init(|| {
        let t = &crate::config::get().route.tube;
        TubeCfg {
            on: t.enable,
            min_dist: t.min_dist.max(0) as u32,
            tile: t.tile.max(1) as i32,
            dilate: t.dilate.max(0) as i32,
        }
    })
}

/// x/z tile set (all y) that confines a detailed search to a tube around a
/// guide path.
#[derive(Clone)]
struct TileMask {
    tile: i32,
    x0: i32,
    z0: i32,
    ntx: i32,
    ntz: i32,
    bits: Vec<u64>,
    count: usize,
}

impl TileMask {
    fn new(bounds: GridBounds, tile: i32) -> Self {
        let ntx = (bounds.nx as i32 + tile - 1) / tile;
        let ntz = (bounds.nz as i32 + tile - 1) / tile;
        let n = (ntx as usize) * (ntz as usize);
        Self { tile, x0: bounds.x0, z0: bounds.z0, ntx, ntz, bits: vec![0; n.div_ceil(64)], count: 0 }
    }

    #[inline]
    fn tile_of(&self, x: i32, z: i32) -> (i32, i32) {
        ((x - self.x0).div_euclid(self.tile), (z - self.z0).div_euclid(self.tile))
    }

    fn set(&mut self, tx: i32, tz: i32) {
        if tx < 0 || tz < 0 || tx >= self.ntx || tz >= self.ntz {
            return;
        }
        let i = (tz * self.ntx + tx) as usize;
        let (w, b) = (i >> 6, 1u64 << (i & 63));
        if self.bits[w] & b == 0 {
            self.bits[w] |= b;
            self.count += 1;
        }
    }

    #[inline]
    fn contains_xz(&self, x: i32, z: i32) -> bool {
        let (tx, tz) = self.tile_of(x, z);
        if tx < 0 || tz < 0 || tx >= self.ntx || tz >= self.ntz {
            return false;
        }
        let i = (tz * self.ntx + tx) as usize;
        self.bits[i >> 6] & (1u64 << (i & 63)) != 0
    }

    /// Tiles touched by `path`, dilated by `dilate` tiles (Chebyshev).
    fn around_path(bounds: GridBounds, tile: i32, path: &[Pos3], dilate: i32) -> Self {
        let mut m = Self::new(bounds, tile);
        let mut last = (i32::MIN, i32::MIN);
        for p in path {
            let t = m.tile_of(p.x, p.z);
            if t == last {
                continue;
            }
            last = t;
            for dz in -dilate..=dilate {
                for dx in -dilate..=dilate {
                    m.set(t.0 + dx, t.1 + dz);
                }
            }
        }
        m
    }

    /// Copy with every set tile dilated by `d` tiles (Chebyshev).
    fn dilated(&self, d: i32) -> Self {
        let mut m = Self { bits: vec![0; self.bits.len()], count: 0, ..*self };
        for tz in 0..self.ntz {
            for tx in 0..self.ntx {
                let i = (tz * self.ntx + tx) as usize;
                if self.bits[i >> 6] & (1u64 << (i & 63)) == 0 {
                    continue;
                }
                for dz in -d..=d {
                    for dx in -d..=d {
                        m.set(tx + dx, tz + dz);
                    }
                }
            }
        }
        m
    }

    /// Number of grid cells inside the tube (all y levels).
    fn cells(&self, ny: usize) -> usize {
        self.count * (self.tile * self.tile) as usize * ny
    }
}

/// Outcome of the geometric guide search.
enum Guide {
    /// tree cell ... sink, legal under the path-independent rules
    Found(Vec<Pos3>),
    /// open set exhausted inside the limit window: no tree cell can reach
    /// the sink there, so no detailed search in that window can either
    Sealed,
    /// pop budget hit
    Budget,
}

/// Greedy guide search backwards from `sink` to the net's tree under the
/// path-independent rules only (hard passability, staircase headroom,
/// north-only pin entry) -- the expansion of `sink_pocket_sealed` with a
/// heap, a 2 x Manhattan heuristic toward `target` and predecessors. There is
/// no path-dependent state, so greedy order cannot lose reachability.
/// A goal is any seed-eligible own tree cell (own wire in `strength_at`, not
/// a repeater or input pin) or `target` itself.
#[allow(clippy::too_many_arguments)]
fn guide_path<G: GridView>(
    grid: &mut G,
    astar: &mut AstarScratch,
    net_id: NetId,
    sink: Pos3,
    target: Pos3,
    strength_at: &HashMap<Pos3, i32>,
    tree_rep_dirs: &TreeReps,
    limit: SearchWindow,
    budget: usize,
    via_cost: u32,
    soft_penalty: Option<u32>,
) -> Guide {
    let epoch = astar.begin_epoch();
    let mut open: BinaryHeap<Reverse<(u32, u32, u32)>> = BinaryHeap::new(); // (f, g, idx)
    // 2 x Manhattan; a connection between stacked layers (`route.climb_h`): a
    // level is a staircase step
    let climb = climbs(&sink, &target);
    let gh = |a: &Pos3| -> u32 {
        if climb {
            let h = ((a.x - target.x).abs() + (a.z - target.z).abs()) as u32;
            let v = (a.y - target.y).unsigned_abs();
            2 * h.max(v) + via_cost * v
        } else {
            2 * manhattan(a, &target)
        }
    };
    let (mut bx0, mut bx1, mut bz0, mut bz1) = (sink.x, sink.x, sink.z, sink.z);
    let Some(sink_idx) = grid.index(sink) else {
        return Guide::Sealed;
    };
    let strip = grid.base().strip_ctx(sink, target);
    for dy in -1..=1 {
        let n = Pos3::new(sink.x, sink.y + dy, sink.z - 1);
        if !limit.contains(n) || grid.passability(&n, net_id, 0, false, soft_penalty).is_none() {
            continue;
        }
        if let Some(idx) = grid.index(n) {
            if astar.cost_at(idx, epoch) == u32::MAX {
                astar.set(idx, epoch, 1, sink_idx as u32);
                open.push(Reverse((1 + gh(&n), 1, idx as u32)));
            }
        }
    }
    let is_goal = |grid: &G, p: Pos3, idx: usize| -> bool {
        p == target
            || (grid.is_wire(idx)
                && grid.net_at_index(idx) == Some(net_id)
                && !grid.cell_input_pin(idx)
                && strength_at.contains_key(&p)
                && !tree_rep_dirs.contains_key(&p))
    };
    let mut pops = 0usize;
    let mut result = Guide::Sealed;
    let tile_reads = grid.tile_reads();
    let mut read_tiles = if tile_reads {
        let mut m = TileMask::new(grid.base().bounds, tube_cfg().tile);
        let t = m.tile_of(sink.x, sink.z);
        m.set(t.0, t.1);
        Some(m)
    } else {
        None
    };
    while let Some(Reverse((_, g, idx))) = open.pop() {
        let idx = idx as usize;
        if astar.is_closed(idx, epoch) {
            continue;
        }
        astar.close(idx, epoch);
        pops += 1;
        if pops > budget {
            result = Guide::Budget;
            break;
        }
        let p = grid.pos_from_index(idx as u32);
        if let Some(m) = read_tiles.as_mut() {
            let t = m.tile_of(p.x, p.z);
            m.set(t.0, t.1);
        }
        bx0 = bx0.min(p.x);
        bx1 = bx1.max(p.x);
        bz0 = bz0.min(p.z);
        bz1 = bz1.max(p.z);
        if is_goal(grid, p, idx) {
            // walk predecessors: p (tree) -> ... -> sink
            let mut path = vec![p];
            let mut cur = idx as u32;
            while cur as usize != sink_idx {
                cur = astar.came_from_at(cur as usize);
                path.push(grid.pos_from_index(cur));
            }
            result = Guide::Found(path);
            break;
        }
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
            (1, 1, 0),
            (-1, 1, 0),
            (0, 1, 1),
            (0, 1, -1),
            (1, -1, 0),
            (-1, -1, 0),
            (0, -1, 1),
            (0, -1, -1),
        ] {
            let next = Pos3::new(p.x + dx, p.y + dy, p.z + dz);
            if !limit.contains(next) {
                continue;
            }
            let Some(nidx) = grid.index(next) else { continue };
            if astar.is_closed(nidx, epoch) {
                continue;
            }
            let mut ng = g + 1 + if dy != 0 { via_cost } else { 0 };
            if let Some(s) = &strip {
                ng += s.extra(next);
            }
            if ng >= astar.cost_at(nidx, epoch) {
                continue;
            }
            let Some(cross) = grid.passability(&next, net_id, 0, false, soft_penalty) else {
                continue;
            };
            let mut extra = cross;
            if dy != 0 {
                let lower = if dy > 0 { p } else { next };
                let head = Pos3::new(lower.x, lower.y + 1, lower.z);
                match grid.index(head).and_then(|h| grid.headroom(h, net_id, soft_penalty)) {
                    Some(c) => extra += c,
                    None => continue,
                }
            }
            // soft (repair) searches only: extra is 0 in the hard pass
            if extra > 0 {
                ng += extra;
                if ng >= astar.cost_at(nidx, epoch) {
                    continue;
                }
            }
            astar.set(nidx, epoch, ng, idx as u32);
            open.push(Reverse((ng + gh(&next), ng, nidx as u32)));
        }
    }
    add_search_pops(pops as u64);
    // every read stays within the explored cells plus a 2-cell neighbour
    // margin (passability of a neighbour reads its own neighbours)
    match read_tiles {
        Some(m) => grid.note_read_tiles(m.dilated(1)),
        None => grid.note_read_rect(bx0 - 2, bx1 + 2, bz0 - 2, bz1 + 2),
    }
    if prof::on() {
        prof::add(&prof::GUIDE_POPS, pops as u64);
        prof::add(&prof::GUIDE_RUNS, 1);
        match &result {
            Guide::Found(_) => prof::add(&prof::GUIDE_FOUND, 1),
            Guide::Sealed => prof::add(&prof::GUIDE_SEALED, 1),
            Guide::Budget => prof::add(&prof::GUIDE_BUDGET, 1),
        }
    }
    result
}

/// Where the port strip ends (the first cell row's z), if the design has pads north
/// of its cells.
fn strip_zone(placement: &Placement) -> Option<i32> {
    let z_end = placement.cell_positions.values().map(|p| p.z).min()?;
    placement.port_positions.values().any(|p| p.z < z_end).then_some(z_end)
}

fn hard_band_forced() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| crate::config::get().route.hard_band)
}

fn include_grid_pos(
    pos: Pos3,
    min_x: &mut i32,
    max_x: &mut i32,
    min_z: &mut i32,
    max_z: &mut i32,
    saw_layout: &mut bool,
) {
    *saw_layout = true;
    *min_x = (*min_x).min(pos.x);
    *max_x = (*max_x).max(pos.x);
    *min_z = (*min_z).min(pos.z);
    *max_z = (*max_z).max(pos.z);
}

/// How a pin-access claim cell is reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaimKind {
    /// occ=net + pin_reserved: foreign nets can never take it (hard, even in
    /// negotiation). The pin cell, its support, and its escape stubs.
    Plain,
    /// occ=net + pin_reserved + claimed(air): the owning net cannot route a
    /// wire here either (E/W flank guards around an input pin).
    AirGuard,
    /// occ=net but NOT pin_reserved: the owning net gets first dibs in the
    /// hard pass (foreign traffic is blocked when soft_penalty is None), but
    /// during negotiation a desperate foreign net may soft-cross it at a
    /// penalty and evict the owner. Used for the high-min approach corridor
    /// so it steers routing straight in the common case WITHOUT becoming a
    /// permanent wall that fragments the congested designs (mult4's dense
    /// XOR field regressed badly when the corridor was a hard reservation).
    SoftCorridor,
}

struct NetEndpoints {
    net_id: NetId,
    source: Pos3,
    /// true redstone strength at the driving pin (celldef drive_strength
    /// for cell outputs, PIN_STRENGTH for top-level input ports)
    source_strength: i32,
    /// (position, minimum arrival strength) for each sink pin
    sinks: Vec<(Pos3, i32)>,
    half_perimeter: i32,
}

/// Foreign wires lying directly under an input lever's strongly-powered
/// support (lever.y - 2): (wire net, wire cell, lever net, lever cell).
fn lever_shorts(
    netlist: &Netlist,
    placement: &Placement,
    wires: &[Wire],
) -> Vec<(NetId, Pos3, NetId, Pos3)> {
    let mut levers: HashMap<Pos3, (NetId, Pos3)> = HashMap::new();
    for net in &netlist.nets {
        if let Some((cell_id, port_name)) = &net.driver {
            if *cell_id == u32::MAX {
                if let Some(p) = placement.port_positions.get(port_name) {
                    levers.insert(Pos3::new(p.x, p.y - 2, p.z), (net.id, *p));
                }
            }
        }
    }
    let mut out = Vec::new();
    for w in wires {
        for c in &w.path {
            if let Some(&(ln, lp)) = levers.get(c) {
                if ln != w.net_id {
                    out.push((w.net_id, *c, ln, lp));
                }
            }
        }
    }
    out
}

/// Route a placed design.
///
/// The lever strong-power guard is REACTIVE on small designs: route once
/// without it and keep that result if no foreign wire ended up under an input
/// lever's support; otherwise re-route with the guard on. Enforcing it up
/// front is physically identical but reshuffles saturation-adjacent designs
/// (alu4 with banding off went from routed to 1-3 failed nets at every rung of
/// the spacing ladder, although its unguarded final layout never touches a
/// guarded cell) — the same "never perturb a design that already routes"
/// rule as the reactive corridors. Large designs (`celllib::is_large`) take the guard
/// up front so a full run is never paid twice.
pub fn route(
    netlist: &Netlist,
    celllib: &CellLibrary,
    placement: &Placement,
    config: &RouterConfig,
) -> Result<RoutingResult> {
    if crate::celllib::is_large(netlist.nets.len()) {
        return route_guarded(netlist, celllib, placement, config, true);
    }
    let lenient = route_guarded(netlist, celllib, placement, config, false)?;
    let shorts = lever_shorts(netlist, placement, &lenient.wires);
    if shorts.is_empty() {
        return Ok(lenient);
    }
    log::info!(
        "{} wire cell(s) under an input lever's support (e.g. net {} at {:?} under net {}'s lever {:?}); re-routing with the lever guard",
        shorts.len(),
        shorts[0].0,
        shorts[0].1,
        shorts[0].2,
        shorts[0].3
    );
    route_guarded(netlist, celllib, placement, config, true)
}

fn route_guarded(
    netlist: &Netlist,
    celllib: &CellLibrary,
    placement: &Placement,
    config: &RouterConfig,
    lever_guard: bool,
) -> Result<RoutingResult> {
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_z = i32::MAX;
    let mut max_z = i32::MIN;
    let mut saw_layout = false;
    let mut cell_port_positions = Vec::new();
    let mut cell_input_pin_positions: Vec<Pos3> = Vec::new();

    for cell in &netlist.cells {
        if let (Some(cell_pos), Some(celldef)) = (
            placement.cell_positions.get(&cell.id),
            celllib.get(&cell.cell_type),
        ) {
            include_grid_pos(
                *cell_pos,
                &mut min_x,
                &mut max_x,
                &mut min_z,
                &mut max_z,
                &mut saw_layout,
            );
            include_grid_pos(
                *cell_pos + Pos3::new(celldef.width - 1, 0, celldef.depth - 1),
                &mut min_x,
                &mut max_x,
                &mut min_z,
                &mut max_z,
                &mut saw_layout,
            );
            for port in &celldef.ports {
                let port_pos = *cell_pos + port.position;
                include_grid_pos(
                    port_pos,
                    &mut min_x,
                    &mut max_x,
                    &mut min_z,
                    &mut max_z,
                    &mut saw_layout,
                );
                cell_port_positions.push(port_pos);
                if port.direction == crate::celllib::PortDirection::Input {
                    cell_input_pin_positions.push(port_pos);
                }
            }
        }
    }

    for &port_pos in placement.port_positions.values() {
        include_grid_pos(
            port_pos,
            &mut min_x,
            &mut max_x,
            &mut min_z,
            &mut max_z,
            &mut saw_layout,
        );
    }

    if !saw_layout {
        include_grid_pos(
            Pos3::new(0, 0, 0),
            &mut min_x,
            &mut max_x,
            &mut min_z,
            &mut max_z,
            &mut saw_layout,
        );
    }

    // spine skew balancing needs extra room north of the first row for the
    // per-sink delay stubs (grid only grows when AGNI_SPINE_BALANCE=1)
    if spine::enabled() && spine::balance_on() {
        min_z -= 24;
    }
    // stacked logic layers (AGNI_3D): the grid grows by the highest cell
    // base y, so a layer at +12 gets its own -4..7 band and one unified grid
    // carries both; a net changes layer by an ordinary staircase climb
    let top_base = placement
        .cell_positions
        .values()
        .chain(placement.port_positions.values())
        .map(|p| p.y)
        .max()
        .unwrap_or(0)
        .max(0);
    // low-skew trees (route.clock_tree): the clock and, optionally, high-fan-out
    // input-port nets (reset), each on its own layer above the routing stack
    let stack_top = config.routing_layers + top_base - 1;
    let mut tree_nets: Vec<ctree::TreeNet> = Vec::new();
    if ctree::enabled() {
        let tc = &crate::config::get().route.tree;
        let ctype: HashMap<u32, &str> = netlist.cells.iter().map(|c| (c.id, c.cell_type.as_str())).collect();
        let is_clock = |net: &crate::netlist::Net| {
            net.sinks.len() >= tc.min_sinks
                && net.sinks.iter().any(|(cid, port)| port == "C" && ctype.get(cid).map(|t| celllib.is_seq(t)).unwrap_or(false))
        };
        let mut clocks: Vec<&crate::netlist::Net> = netlist.nets.iter().filter(|n| is_clock(n)).collect();
        clocks.sort_by_key(|n| Reverse(n.sinks.len()));
        let mut resets: Vec<&crate::netlist::Net> = if tc.reset {
            netlist
                .nets
                .iter()
                .filter(|n| {
                    !is_clock(n)
                        && n.sinks.len() >= tc.reset_min_sinks
                        && n.driver.as_ref().map(|d| d.0 == u32::MAX).unwrap_or(false)
                })
                .collect()
        } else {
            Vec::new()
        };
        resets.sort_by_key(|n| Reverse(n.sinks.len()));
        for (k, (n, kind)) in clocks
            .iter()
            .map(|n| (*n, "clock"))
            .chain(resets.iter().map(|n| (*n, "reset")))
            .enumerate()
        {
            tree_nets.push(ctree::TreeNet { net: n.id, y: stack_top + 2 + ctree::LAYERS_PER_TREE * k as i32, kind });
        }
        println!(
            "ctree: {} tree net(s) (kind, net, layer): {:?}",
            tree_nets.len(),
            tree_nets.iter().map(|t| (t.kind, t.net, t.y)).collect::<Vec<_>>()
        );
    }
    let bounds = GridBounds::new(
        min_x,
        max_x,
        min_z,
        max_z,
        config.routing_layers + top_base + ctree::LAYERS_PER_TREE * tree_nets.len() as i32,
    );
    let mut grid = OccupancyGrid::new(bounds);
    grid.lever_guard = lever_guard;
    grid.log_layout();
    let sc = &crate::config::get().route.strip;
    grid.strip_z = strip_zone(placement);
    if sc.cost > 0 {
        grid.strip = grid.strip_z.map(|z_end| Strip { z_end, reach: sc.reach, cost: sc.cost });
    }
    // pinned output pads (`place.pads`): the pad and its support are the whole
    // reservation (`pin_claim_cells`)
    for (name, kind) in &placement.pinned {
        if let (Some(&p), crate::placer::PinnedPad::Output) = (placement.port_positions.get(name), kind) {
            grid.slim_pads.insert(p);
        }
    }
    for port_pos in cell_port_positions {
        grid.mark_cell_port(port_pos);
    }
    for pin in cell_input_pin_positions {
        if let Some(idx) = grid.index(pin) {
            grid.set_cell_input_pin(idx, true);
        }
    }

    // dust blocks of the cells, pins excluded
    let mut cell_dust: HashSet<Pos3> = HashSet::new();
    // mark cell bounding boxes as occupied (but ports remain routable)
    for cell in &netlist.cells {
        if let (Some(pos), Some(celldef)) = (
            placement.cell_positions.get(&cell.id),
            celllib.get(&cell.cell_type),
        ) {
            match celllib.macros.get(&cell.cell_type).filter(|m| m.tier > 0) {
                // tier macro: the body is below the routing grid; only its
                // riser strips (keep-out) are closed, from the grid bottom
                // up to the pin layer + 1. The logic over the body is free.
                Some(m) if pos.y < crate::placer::TIER_PITCH => {
                    for r in &m.keepout {
                        for x in r[0]..=r[2] {
                            for z in r[1]..=r[3] {
                                for y in bounds.y0..=1 {
                                    grid.mark_cell_interior(*pos + Pos3::new(x, y, z));
                                }
                            }
                        }
                    }
                }
                // tier macro inside the stack (`placer::macro_layers`): its body
                // and risers fill the layer below its pins. That whole layer is
                // closed over the footprint (the level over the body stays air,
                // as under layer 0), and the riser strips up to the pin layer + 1.
                Some(m) => {
                    let p = crate::placer::TIER_PITCH;
                    grid.bodies.push([
                        pos.x,
                        pos.x + celldef.width - 1,
                        pos.y - (p + 4),
                        pos.y - 5,
                        pos.z,
                        pos.z + celldef.depth - 1,
                    ]);
                    for x in 0..celldef.width {
                        for z in 0..celldef.depth {
                            for y in -(p + 4)..=-5 {
                                grid.mark_cell_interior(*pos + Pos3::new(x, y, z));
                            }
                        }
                    }
                    for r in &m.keepout {
                        for x in r[0]..=r[2] {
                            for z in r[1]..=r[3] {
                                for y in -4..=1 {
                                    grid.mark_cell_interior(*pos + Pos3::new(x, y, z));
                                }
                            }
                        }
                    }
                }
                None => {
                    for x in 0..celldef.width {
                        // y=-1 included: cell components' support blocks live
                        // there, and foreign wires below would break them
                        for y in -1..celldef.height {
                            for z in 0..celldef.depth {
                                let p = *pos + Pos3::new(x, y, z);
                                grid.mark_cell_interior(p);
                            }
                        }
                    }
                }
            }
            // EVERY cell block is an electrically active surface: wires/
            // torches connect to adjacent routed wires, and SOLIDS matter
            // too — a routed wire pointing into a torch-attach solid
            // weakly powers it (killing the torch), and repeaters read
            // weak power through blocks. Mark all of them as hazards so
            // isolation keeps foreign traffic one cell away from the
            // whole cell body (pin neighborhoods stay exempted via
            // hazard_owner).
            for bp in &celldef.blocks {
                grid.mark_cell_wire_hazard(*pos + bp.pos);
                if bp.block.contains("redstone_wire")
                    && !celldef.ports.iter().any(|p| p.position == bp.pos)
                {
                    cell_dust.insert(*pos + bp.pos);
                }
                // torches strong-power the block above them: forbid routed
                // wire supports from sitting there (a permanent short)
                if bp.block.contains("torch") {
                    if let Some(idx) = grid.index(*pos + bp.pos) {
                        grid.set_cell_torch(idx, true);
                    }
                }
            }
        }
    }

    // resolve all net endpoints and sort by bounding-box (smallest first)
    let mut net_endpoints: Vec<NetEndpoints> = Vec::new();
    // Top-level input ports whose net has no sinks (picorv32: irq, pcpi_*).
    // The sim-mc harness still turns every input pad into a lever, so the
    // pad gets the same reservation as a used port plus a one-cell own wire
    // (exported as dust on a stone support, the block the lever replaces);
    // otherwise foreign nets route over the pad and the lever cuts or drives
    // them (DRC.OWN.2 / ERC.OPEN.1 / ERC.DRV.3 / DRC.SUP.1).
    let mut pad_only: Vec<NetEndpoints> = Vec::new();
    for net in &netlist.nets {
        let source = match &net.driver {
            // top-level input port: a lever, modeled at PIN_STRENGTH
            Some((cell_id, port_name)) if *cell_id == u32::MAX => {
                let p = placement.port_positions.get(port_name);
                if let Some(p) = p {
                    // the MC harness swaps this wire for a lever; the first
                    // hop off it must stay flat (see lever_cells)
                    grid.add_lever(*p);
                }
                p.map(|p| (*p, PIN_STRENGTH))
            }
            Some((cell_id, port_name)) => {
                resolve_port(netlist, celllib, placement, *cell_id, port_name)
                    .map(|(p, port)| (p, port.drive_strength))
            }
            None => continue,
        };
        let (source, source_strength) = match source {
            Some(s) => s,
            None => continue,
        };

        let mut sinks: Vec<(Pos3, i32)> = Vec::new();
        for (sink_cell_id, sink_port_name) in &net.sinks {
            let resolved = if *sink_cell_id == u32::MAX {
                // top-level output port: a plain wire we read, needs power >= 1
                placement.port_positions.get(sink_port_name).map(|p| (*p, 1))
            } else {
                resolve_port(netlist, celllib, placement, *sink_cell_id, sink_port_name)
                    .map(|(pos, port)| (pos, port.min_strength))
            };
            if let Some(s) = resolved {
                sinks.push(s);
            }
        }
        // analog net: every sink must arrive with at most max_len dust
        // blocks of loss and no repeater (the A* strength prune enforces it)
        if let Some(a) = netlist.analog_nets.get(&net.id) {
            grid.analog_nets.insert(net.id);
            for s in sinks.iter_mut() {
                s.1 = s.1.max(source_strength - a.max_len).max(1);
            }
        }

        if sinks.is_empty() {
            if matches!(&net.driver, Some((cid, _)) if *cid == u32::MAX) {
                pad_only.push(NetEndpoints {
                    net_id: net.id,
                    source,
                    source_strength,
                    sinks,
                    half_perimeter: 0,
                });
            }
            continue;
        }

        let mut all_points: Vec<Pos3> = sinks.iter().map(|(p, _)| *p).collect();
        all_points.push(source);
        let min_x = all_points.iter().map(|p| p.x).min().unwrap();
        let max_x = all_points.iter().map(|p| p.x).max().unwrap();
        let min_z = all_points.iter().map(|p| p.z).min().unwrap();
        let max_z = all_points.iter().map(|p| p.z).max().unwrap();
        let half_perimeter = (max_x - min_x) + (max_z - min_z);

        net_endpoints.push(NetEndpoints {
            net_id: net.id,
            source,
            source_strength,
            sinks,
            half_perimeter,
        });
    }

    net_endpoints.sort_by_key(|ne| ne.half_perimeter);

    // Pin access reservation: pre-claim every net endpoint (and an escape
    // cell directly below it) for its own net. Without this, other nets
    // route through or wall off unrouted ports, entombing them — at 12k
    // nets this caused hundreds of unroutable pins.
    //
    // Top-level ports sit shoulder-to-shoulder on the z=-5 I/O row and
    // additionally get a private L-shaped escape lane into the open
    // backfield (z < port row) so port nets can always leave the row.
    let top_level_ports: HashSet<Pos3> = placement.port_positions.values().copied().collect();
    grid.pin_stub_depth = pin_stub_depth(net_endpoints.len());
    grid.src_stub_depth = src_stub_depth(net_endpoints.len());
    // AGNI_STRICT_HAZARD=0/1 forces it (A/B)
    grid.strict_hazard = crate::config::get()
        .route
        .strict_hazard
        .unwrap_or(crate::celllib::is_large(net_endpoints.len()));
    for ne in &net_endpoints {
        claim_pin_access(&mut grid, ne, &top_level_ports);

        // hazard cells directly adjacent to a pin are electrically the
        // pin's own node (its feed wire/torch) — permit that net there
        let mut own_hazards = |pin: Pos3, grid: &mut OccupancyGrid| {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (0, 0)] {
                for dy in -1..=1 {
                    let n = Pos3::new(pin.x + dx, pin.y + dy, pin.z + dz);
                    if grid.strict_hazard && cell_dust.contains(&n) {
                        continue;
                    }
                    if let Some(idx) = grid.index(n) {
                        if grid.cell_wire_hazard(idx) {
                            grid.set_hazard_owner(idx, net_to_occ(ne.net_id));
                        }
                    }
                }
            }
        };
        own_hazards(ne.source, &mut grid);
        for &(sink, _) in &ne.sinks {
            own_hazards(sink, &mut grid);
        }
    }
    for ne in &pad_only {
        claim_pin_access(&mut grid, ne, &top_level_ports);
        grid.mark(ne.source, ne.net_id);
    }
    // pinned pads: open sky (`Placement::open_sky`). Every free cell above pad
    // level in those columns is closed up to the grid top, so no wire and no
    // support block covers a pinned pad or walls in a display (a lamp under the
    // pad is seen from above and from the side; a lever stays reachable). Wires
    // reach a pinned pad at pad level or from below, never down a staircase.
    // Done after the pin claims: a cell pin's or a row pad's own reservation
    // inside the zone stays its own.
    if !placement.pinned.is_empty() {
        let r = crate::config::get().place.pad_clearance;
        let top = grid.bounds.max_y();
        let mut closed = 0usize;
        for (&(x, z), &pad_y) in &placement.open_sky(r) {
            for y in pad_y + 1..=top {
                if let Some(i) = grid.index(Pos3::new(x, y, z)) {
                    if grid.occ(i) == 0 {
                        grid.set_occ(i, CELL_BLOCKER);
                        closed += 1;
                    }
                }
            }
        }
        log::info!(
            "pinned pads: {} ({} outputs, clearance {}), {} cells above pad level closed",
            placement.pinned.len(),
            grid.slim_pads.len(),
            r,
            closed
        );
    }

    // Structured spine pre-routing candidates (AGNI_CLOCK_SPINE=1): clock
    // nets (sink on a DFF "C" port) with >= AGNI_SPINE_MIN_SINKS sinks, and
    // any net with more than 200 sinks.
    let mut spine_nets: HashSet<NetId> = HashSet::new();
    if spine::enabled() {
        let ctype: HashMap<u32, &str> = netlist
            .cells
            .iter()
            .map(|c| (c.id, c.cell_type.as_str()))
            .collect();
        let min = spine::min_sinks();
        for net in &netlist.nets {
            let n = net.sinks.len();
            if n < min {
                continue;
            }
            let is_clock = net.sinks.iter().any(|(cid, port)| {
                port == "C" && ctype.get(cid).map(|t| t.contains("DFF")).unwrap_or(false)
            });
            // other >200-sink nets share the y=6 plane with the clock and would
            // collide with its trunk: opt-in only (AGNI_SPINE_OTHERS=1)
            let others = crate::config::get().route.spine.others;
            if is_clock || (others && n > 200) {
                spine_nets.insert(net.id);
            }
        }
    }
    // diag.clock_only: the clock nets alone (a C pin of a sequential cell among the
    // sinks), on a grid that holds the cells and every net's pin claims and nothing else
    let only_nets: Option<HashSet<NetId>> = crate::config::get().diag.clock_only.then(|| {
        let ctype: HashMap<u32, &str> = netlist.cells.iter().map(|c| (c.id, c.cell_type.as_str())).collect();
        let s: HashSet<NetId> = netlist
            .nets
            .iter()
            .filter(|n| {
                n.sinks.iter().any(|(cid, port)| port == "C" && ctype.get(cid).map(|t| celllib.is_seq(t)).unwrap_or(false))
            })
            .map(|n| n.id)
            .collect();
        println!("diag.clock_only: routing {} clock net(s) of {} nets", s.len(), netlist.nets.len());
        s
    });
    let mut astar = AstarScratch::new(grid.len());
    let (mut wires, repeaters, stats, violations) = route_with_negotiation(
        &mut grid,
        &mut astar,
        &net_endpoints,
        &top_level_ports,
        &spine_nets,
        &tree_nets,
        only_nets.as_ref(),
        stack_top,
        config,
        &|rt| crate::sim::timing::Graph::build(netlist, celllib, placement, rt),
    );
    wires.extend(pad_only.iter().map(|ne| Wire { net_id: ne.net_id, path: vec![ne.source] }));

    let mut rt = RoutingResult { wires, repeaters, stats, violations, analog: Vec::new(), cell_pad: Default::default(), filters: Default::default(), pads: Default::default() };
    if !netlist.analog_nets.is_empty() {
        let (arr, bad) = analog_arrivals(netlist, celllib, placement, &rt);
        rt.analog = arr;
        rt.violations.extend(bad);
    }
    Ok(rt)
}

/// Predicted strength at one sink of an analog net.
#[derive(Debug, Clone)]
pub struct AnalogArrival {
    pub net: NetId,
    pub sink: Pos3,
    /// driver strength minus the dust blocks on the tree path to the sink
    pub strength: i32,
}

/// Exact strength bookkeeping for analog nets (`Netlist::analog_nets`):
/// the routed tree's hop distance from the driver pin to each sink, and the
/// contract violations (any repeater on the net, a sink not on the tree, a
/// loss above `max_len`). Wired-OR with other nets and own-branch shortcuts
/// are found by the DRC (ANA.STR.1 compares this prediction with the
/// independent max-strength propagation over the final blocks).
pub fn analog_arrivals(
    netlist: &Netlist,
    celllib: &CellLibrary,
    placement: &Placement,
    rt: &RoutingResult,
) -> (Vec<AnalogArrival>, Vec<String>) {
    let (mut out, mut bad) = (Vec::new(), Vec::new());
    let mut ids: Vec<NetId> = netlist.analog_nets.keys().copied().collect();
    ids.sort_unstable();
    let reps: HashSet<Pos3> = rt.repeaters.iter().map(|r| r.pos).collect();
    for nid in ids {
        let spec = netlist.analog_nets[&nid];
        let Some(net) = netlist.nets.iter().find(|n| n.id == nid) else { continue };
        let src = match &net.driver {
            Some((c, p)) if *c == u32::MAX => placement.port_positions.get(p).map(|q| (*q, PIN_STRENGTH)),
            Some((c, p)) => resolve_port(netlist, celllib, placement, *c, p).map(|(q, port)| (q, port.drive_strength)),
            None => None,
        };
        let Some((src, drive)) = src else { continue };
        // tree adjacency from consecutive path cells
        let mut adj: HashMap<Pos3, Vec<Pos3>> = HashMap::new();
        for w in rt.wires.iter().filter(|w| w.net_id == nid) {
            for c in &w.path {
                if reps.contains(c) {
                    bad.push(format!("net {} [analog-repeater] at {:?}", nid, c));
                }
            }
            for e in w.path.windows(2) {
                adj.entry(e[0]).or_default().push(e[1]);
                adj.entry(e[1]).or_default().push(e[0]);
            }
        }
        let mut dist: HashMap<Pos3, i32> = HashMap::new();
        dist.insert(src, 0);
        let mut q = std::collections::VecDeque::from([src]);
        while let Some(u) = q.pop_front() {
            let d = dist[&u];
            for v in adj.get(&u).into_iter().flatten() {
                if !dist.contains_key(v) {
                    dist.insert(*v, d + 1);
                    q.push_back(*v);
                }
            }
        }
        for (c, p) in &net.sinks {
            let sink = if *c == u32::MAX {
                placement.port_positions.get(p).copied()
            } else {
                resolve_port(netlist, celllib, placement, *c, p).map(|(q, _)| q)
            };
            let Some(sink) = sink else { continue };
            match dist.get(&sink) {
                None => bad.push(format!("net {} [analog-open] sink {:?} not on the routed tree", nid, sink)),
                Some(&d) => {
                    if d > spec.max_len || drive - d < 1 {
                        bad.push(format!("net {} [analog-length] sink {:?}: {} dust blocks, budget {}", nid, sink, d, spec.max_len));
                    }
                    out.push(AnalogArrival { net: nid, sink, strength: drive - d });
                }
            }
        }
    }
    (out, bad)
}

/// Reserve routability for a net's pins: the pin cell, an escape cell
/// below it, and (for top-level I/O ports) an L-shaped lane into the
/// backfield. Claimed cells are flagged pin_reserved so no other net can
/// soft-cross them during negotiation. Re-applied after every eviction.
/// Each reserved cell carries whether it is a plain reservation or an AIR
/// GUARD. Air guards are marked `claimed` so the OWNING net cannot route a
/// wire there either (a plain reservation only blocks foreign nets); they
/// are also exempt from `release_unused_claims`.
fn pin_claim_cells(
    grid: &OccupancyGrid,
    ne: &NetEndpoints,
    top_level_ports: &HashSet<Pos3>,
) -> Vec<(Pos3, ClaimKind)> {
    let mut out: Vec<(Pos3, ClaimKind)> = Vec::new();
    // A/B knob (rule-gap audit R3): AGNI_PIN_SUPPORT_CLAIMS=0 drops the y-1
    // Plain support reservations under pins and stubs. MEASURED WORSE on
    // picorv32 (small-net fails 9 -> 157, full 43 -> 237): the y-1 claims
    // are not redundant in practice. Kept only as a kill-switch.
    let sup = pin_support_claims();
    let mut add = |pos: Pos3, out: &mut Vec<(Pos3, ClaimKind)>| {
        out.push((pos, ClaimKind::Plain));
        if sup {
            out.push((Pos3::new(pos.x, pos.y - 1, pos.z), ClaimKind::Plain));
        }
        // a pinned output pad (`place.pads`) reserves itself and its support only
        if grid.slim_pads.contains(&pos) {
            return;
        }
        // Private escape stub. Cell pins sit on a cell's north (inputs) or
        // south (outputs) edge, flanked E/W and on the interior side by
        // their own cell body — the ONLY way out is the one z-column into
        // the open channel. Reserve a 1-deep stub (z±1, plus supports) on
        // BOTH z-sides (input pins extend theirs north to z-N, see
        // `pin_stub_depth`): the side pointing into the cell body is already a
        // blocker so those claims are no-ops, while the open side keeps
        // the pin from being isolation-sealed by a neighbor's wire. Marks
        // occ=net, so isolation forbids any foreign wire within cardinal 1.
        for dz in [-1i32, 1] {
            out.push((Pos3::new(pos.x, pos.y, pos.z + dz), ClaimKind::Plain));
            if sup {
                out.push((Pos3::new(pos.x, pos.y - 1, pos.z + dz), ClaimKind::Plain));
            }
        }
        if top_level_ports.contains(&pos) {
            out.push((Pos3::new(pos.x, pos.y, pos.z - 1), ClaimKind::Plain));
            out.push((Pos3::new(pos.x, pos.y - 1, pos.z - 1), ClaimKind::Plain));
            out.push((Pos3::new(pos.x, pos.y, pos.z - 2), ClaimKind::Plain));
        }
    };
    add(ne.source, &mut out);
    // Cell OUTPUT pins: extend the south escape stub to z+N (rule-gap audit
    // R2 — the mirror of the input-pin sealing; see `src_stub_depth`).
    // Top-level ports have their own escape lane above.
    if !top_level_ports.contains(&ne.source) {
        let s = ne.source;
        for dz in 2..=grid.src_stub_depth {
            out.push((Pos3::new(s.x, s.y, s.z + dz), ClaimKind::Plain));
            if sup {
                out.push((Pos3::new(s.x, s.y - 1, s.z + dz), ClaimKind::Plain));
            }
        }
    }
    for &(sink, sink_min) in &ne.sinks {
        add(sink, &mut out);
        // Input pins are tree LEAVES whose wire must stay a straight N-S
        // line pointing south into the gate's torch-attach solid. A wire on
        // the pin's E/W flank — even one of THIS net's own other branches —
        // adds a side connection, bends the shape, and unpowers the gate.
        // Foreign wires are already excluded from the pin's neighborhood by
        // the cell-hazard isolation rule, so these E/W air guards exist to
        // stop the OWNING net from flanking its own pin. (An elevated
        // diagonal flank is transitively blocked too: a wire at (x±1, y+1)
        // would need its support at the guarded (x±1, y), which is now air.)
        let is_input_pin = grid
            .index(sink)
            .map(|i| grid.cell_input_pin(i))
            .unwrap_or(false);
        if is_input_pin {
            // Guard the E/W flank at the pin's level AND one level below.
            // Same-level guards stop a flanking wire and (via the support
            // rule) an elevated diagonal one. The y-1 guards stop a wire that
            // dips a level and connects to the pin through a DOWN-diagonal —
            // that diagonal is only cut by a SOLID between them, and an air
            // guard is not solid, so the lower cell must be kept clear too.
            for dx in [-1i32, 1] {
                out.push((Pos3::new(sink.x + dx, sink.y, sink.z), ClaimKind::AirGuard));
                out.push((Pos3::new(sink.x + dx, sink.y - 1, sink.z), ClaimKind::AirGuard));
            }
            // Extend the input pin's north escape stub to z-N (N =
            // grid.pin_stub_depth, 2 on large designs (`celllib::is_large`), else 1; see
            // `pin_stub_depth`). With a 1-deep stub, isolation keeps foreign
            // wires off z-2 but not z-3, and a single foreign E-W wire at z-3
            // seals z-2 (and the y+1 cells above it) for the owner.
            for dz in 2..=grid.pin_stub_depth {
                out.push((Pos3::new(sink.x, sink.y, sink.z - dz), ClaimKind::Plain));
                if sup {
                    out.push((Pos3::new(sink.x, sink.y - 1, sink.z - dz), ClaimKind::Plain));
                }
            }
            // Reserved straight approach corridor for HIGH-MINIMUM input pins
            // (XOR≥3, MUX≥4, DFF C≥5). Such a pin only conducts if the signal
            // ARRIVES at >= sink_min, which means a repeater must sit close
            // enough to the sink on a STRAIGHT-FLAT cell. The pin is always
            // entered from due north (z-1), so z-1,z-2,z-3 form a guaranteed
            // straight N-S run; a repeater at z-1 or z-2 there boosts the
            // signal to ~13 into the pin regardless of how congested the
            // approach is. Without this corridor the last straight-flat cell
            // can be many hops back and the arrival drops below the minimum
            // (the mult4 net-33 failure: arrived at strength 2, needed 3).
            //
            // SoftCorridor, not a hard reservation: the owner gets first dibs
            // on the straight run during the hard pass, but negotiation may
            // soft-cross it — a HARD z-2/z-3 corridor turned mult4's dense XOR
            // field into a maze of walls and regressed it (2→3 unrouted).
            //
            // Applies to any high-min input pin (XOR=3, MUX=4, DFF C=5).
            //
            // Reactive: only sinks in `grid.corridor_sinks` (populated after
            // the hard pass with FAILED nets' high-min sinks) get a corridor.
            // A design that routes cleanly in the hard pass never lands here,
            // so it is never reshuffled — corridoring every high-min sink up
            // front regressed even counter4 (its clock got a boost repeater it
            // did not need, breaking the master/slave lock race, 11/11→2/11;
            // and its XOR routes were perturbed into unroutability). The
            // reactive gate protects any design whose nets already route:
            // counter4's clock never fails, so it is never corridored, while
            // shift8's clock (which genuinely cannot reach min 5 at its far
            // DFFs) is.
            // Membership in corridor_sinks is the single source of truth for
            // eligibility (populated after the hard pass with the size-gated
            // threshold — ≥3 on small designs, ≥1 on large). The old ≥3 test
            // here duplicated that gate and would have excluded the low-min
            // pins that dominate large-design failures.
            let _ = sink_min;
            if grid.corridor_sinks.contains(&sink) {
                for dz in [-2i32] {
                    out.push((Pos3::new(sink.x, sink.y, sink.z + dz), ClaimKind::SoftCorridor));
                    out.push((
                        Pos3::new(sink.x, sink.y - 1, sink.z + dz),
                        ClaimKind::SoftCorridor,
                    ));
                }
            }
        }
    }
    out
}

/// Input-pin escape-stub depth (AGNI_PIN_STUB_DEPTH overrides).
///
/// Pin sealing (picorv32, 2026-11): with a 1-deep stub isolation keeps
/// foreign wires off z-2 but not z-3, and one foreign E-W wire at z-3 seals
/// the pin — 100% of small-net hard-pass failures. Depth 2 cut small-net
/// failures 86 -> 9 and full-run 184 -> 43 while making the hard pass ~45%
/// faster. Size-gated like corridor_min: on the suite depth 2 re-timed
/// shift8 in MCHPRS (8/8 -> 6/8), and the suite never seals a pin anyway.
/// Depth 3/4 over-reserve small nets (small-net fails 15/20 vs 9; full 38).
fn pin_stub_depth(n_nets: usize) -> i32 {
    crate::config::get()
        .route
        .pin_stub_depth
        .unwrap_or(if crate::celllib::is_large(n_nets) { 2 } else { 1 })
}

/// Output-pin escape-stub depth (AGNI_SRC_STUB_DEPTH overrides). Same
/// sealing geometry as inputs, mirrored south: a foreign wire at z+3 seals
/// a 1-deep source stub and fails EVERY sink of the net. On picorv32 (with
/// input depth 2) depth 2 cut full-run failures 43 -> 35, small-net 9 -> 4;
/// depth 3 was worse (38 / 8). Size-gated with `pin_stub_depth`.
fn src_stub_depth(n_nets: usize) -> i32 {
    crate::config::get()
        .route
        .src_stub_depth
        .unwrap_or(if crate::celllib::is_large(n_nets) { 2 } else { 1 })
}

fn pin_support_claims() -> bool {
    static B: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *B.get_or_init(|| crate::config::get().route.pin_support_claims)
}

fn claim_pin_access(
    grid: &mut OccupancyGrid,
    ne: &NetEndpoints,
    top_level_ports: &HashSet<Pos3>,
) {
    for (cell, kind) in pin_claim_cells(grid, ne, top_level_ports) {
        if let Some(idx) = grid.index(cell) {
            // SoftCorridor stays soft-crossable in negotiation, so it is NOT
            // flagged pin_reserved; the others are hard reservations.
            if kind != ClaimKind::SoftCorridor {
                grid.set_pin_reserved(idx, true);
            }
            if grid.occ(idx) == 0 {
                grid.set_occ(idx, net_to_occ(ne.net_id));
                // an air guard additionally blocks the owning net's own wires
                if kind == ClaimKind::AirGuard {
                    grid.set_claimed(idx, true);
                }
            }
        }
    }
}

/// Free the claim cells of fully-routed nets that their final paths do
/// not actually use. Dead reservations otherwise starve the negotiation
/// stragglers of the last few corridors they need.
fn release_unused_claims(
    grid: &mut OccupancyGrid,
    net_endpoints: &[NetEndpoints],
    routes: &HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: &[bool],
    top_level_ports: &HashSet<Pos3>,
) {
    let mut released = 0usize;
    for (i, ne) in net_endpoints.iter().enumerate() {
        if !fully_routed[i] {
            continue;
        }
        let on_path: HashSet<usize> = routes
            .get(&ne.net_id)
            .map(|paths| {
                paths
                    .iter()
                    .flat_map(|rp| rp.cells.iter().chain(rp.claims.iter()))
                    .filter_map(|p| grid.index(*p))
                    .collect()
            })
            .unwrap_or_default();
        let encoded = net_to_occ(ne.net_id);
        for (cell, _kind) in pin_claim_cells(grid, ne, top_level_ports) {
            if let Some(idx) = grid.index(cell) {
                // never release air guards (grid.claimed): they keep the
                // pin's E/W flanks clear for the whole route, not just until
                // this net finishes
                if grid.occ(idx) == encoded && !on_path.contains(&idx) && !grid.claimed(idx) {
                    grid.set_occ(idx, 0);
                    grid.set_pin_reserved(idx, false);
                    grid.set_is_wire(idx, false);
                    released += 1;
                }
            }
        }
    }
    log::info!("released {} unused pin-claim cells", released);
}

/// Remove all of a net's routed paths from the grid and route store.
fn rip_net(
    grid: &mut OccupancyGrid,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    net_id: NetId,
) {
    if let Some(paths) = routes.remove(&net_id) {
        // unmark wire cells and headroom claims; support solids stay
        // (other nets' wires may rest on them)
        let mut slices: Vec<&[Pos3]> = Vec::with_capacity(paths.len() * 2);
        for p in &paths {
            slices.push(p.cells.as_slice());
            slices.push(p.claims.as_slice());
        }
        grid.unmark_net(net_id, &slices);
    }
}

/// Route one net as a tree (nearest sinks first, multi-source A*).
/// Returns whether every sink connected, plus all victim nets crossed
/// in soft mode. Paths accumulate into `routes`.
fn route_net<G: GridView>(
    grid: &mut G,
    astar: &mut AstarScratch,
    ne: &NetEndpoints,
    config: &RouterConfig,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    soft_penalty: Option<u32>,
    bounded_fallback: bool,
) -> (bool, HashSet<NetId>) {
    let mut all_ok = true;
    let mut victims: HashSet<NetId> = HashSet::new();

    let mut sinks: Vec<(Pos3, i32)> = ne.sinks.clone();
    sinks.sort_by_key(|(s, _)| manhattan(&ne.source, s));
    // failed-sinks-first retry (AGNI_NET_RETRY): the previous attempt's
    // failed sinks go first, the rest keep their distance order
    SINK_FIRST.with(|c| {
        if let Some(first) = c.borrow().as_ref() {
            sinks.sort_by_key(|(s, _)| (!first.contains(s), manhattan(&ne.source, s)));
        }
    });

    // True per-cell signal strength of the net's routed tree. A fresh pin
    // delivers its celldef-computed drive strength (15 beside a torch, 13
    // for OR, 10 for MUX); branch paths seed from whatever the tree really
    // carries at the branch point — assuming 15 everywhere systematically
    // overdrives the repeater budget and leaves paths dying one block
    // short of their repeater.
    let mut strength_at: HashMap<Pos3, i32> = HashMap::new();
    strength_at.insert(ne.source, ne.source_strength);
    let mut net_cells: Vec<Pos3> = vec![ne.source];
    // every repeater cell committed for this net so far, mapped to its
    // conduction direction (dx, dz). A diode conducts one way only, so a
    // later branch may pass through such a cell ONLY straight along its
    // conduction — any other entry/exit is electrically dead there (the
    // adder4 "net 4" break: one branch's repeater used as a corner by
    // another branch).
    let mut tree_rep_dirs = TreeReps::new();

    for &(sink, sink_min) in &sinks {
        // Hard pass on large designs: skip provably-sealed sinks outright
        // instead of exhausting their search windows (~1ms vs ~0.5s).
        if soft_penalty.is_none()
            && bounded_fallback
            && {
                let t = std::time::Instant::now();
                let r = sink_pocket_sealed(grid, astar, ne.net_id, sink);
                if prof::on() {
                    prof::add(&prof::POCKET_NS, t.elapsed().as_nanos() as u64);
                }
                r
            }
        {
            all_ok = false;
            diag_record_fail(ne.net_id, sink, sink_min, "pocket", 0);
            continue;
        }
        match route_net_astar(
            grid,
            astar,
            ne.net_id,
            &net_cells,
            &strength_at,
            &tree_rep_dirs,
            sink,
            sink_min,
            config,
            soft_penalty,
            bounded_fallback,
        ) {
            Some((mut routed, path_victims)) => {
                commit_branch(
                    grid,
                    &mut routed,
                    sink_min,
                    ne.source_strength,
                    &mut strength_at,
                    &mut net_cells,
                    &mut tree_rep_dirs,
                );
                victims.extend(path_victims);
                routes.entry(ne.net_id).or_default().push(routed);
            }
            None => {
                all_ok = false;
                let reached = DIAG_SINK_REACHED.with(|c| c.get());
                let reason = match DIAG_LAST_FAIL.with(|c| c.get()) {
                    3 => "pocket",
                    2 => "itercap",
                    1 => "strength",
                    _ => "unreached",
                };
                if prof::on() && soft_penalty.is_none() {
                    let nearest = net_cells.iter().map(|c| manhattan(c, &sink)).min().unwrap_or(0);
                    let (out, n) = diag_sink_flood(grid, astar, ne.net_id, sink, 64);
                    log::info!(
                        "SINKFAIL net {} sink {:?} min {} reason {} reached {} tree_cells {} nearest_tree {} revflood64={} cells={}",
                        ne.net_id, sink, sink_min, reason, reached.saturating_sub(1), net_cells.len(), nearest,
                        match out { 0 => "sealed", 1 => "hits-own-tree", _ => "escapes" }, n
                    );
                }
                // reached encodes (strength+1); recover the arrival strength
                diag_record_fail(ne.net_id, sink, sink_min, reason, reached.saturating_sub(1));
            }
        }
    }
    (all_ok, victims)
}

/// AGNI_TIMING_ROUTE=1: after a complete route, re-route the nets on the worst
/// setup paths with their critical sinks first (repair.rs `timing_pass`).
fn timing_route() -> bool {
    crate::config::get().route.timing_route.enable
}

/// Post-process one freshly found branch path against the net's tree state:
/// start strength, repeater plan (with tree context), per-cell strengths and
/// the seed list for later branches. Shared by `route_net` and the spine
/// pre-router so both commit branches identically.
fn commit_branch<G: GridView>(
    grid: &G,
    routed: &mut RoutedPath,
    sink_min: i32,
    source_strength: i32,
    strength_at: &mut HashMap<Pos3, i32>,
    net_cells: &mut Vec<Pos3>,
    tree_rep_dirs: &mut TreeReps,
) {
    routed.start_strength = strength_at
        .get(&routed.cells[0])
        .copied()
        .unwrap_or(source_strength);
    routed.sink_min = sink_min;
    // plan this branch's repeaters with tree context: cells the
    // net already uses (shared with earlier branches) never get
    // one, or the diode would cut the earlier branch. The plan
    // is stored on the path; finalize/validate reuse it.
    // (only the path's own cells can ever be forbidden, so restrict the set
    // to those — identical result, O(path) instead of O(tree) per branch)
    let tree_cells: HashSet<Pos3> = routed
        .cells
        .iter()
        .copied()
        .filter(|c| strength_at.contains_key(c))
        .collect();
    let reps = plan_repeaters_with_start(
        &routed.cells,
        routed.start_strength,
        sink_min,
        &tree_cells,
    );
    routed.repeaters = reps;
    absorb_branch(grid, routed, strength_at, net_cells, tree_rep_dirs);
}

/// Add one planned branch to the net's tree state: repeater directions,
/// stage ids, per-cell strengths and the seed list for later branches. Also
/// replayed over stored paths to rebuild a net's tree state (repair.rs).
fn absorb_branch<G: GridView>(
    grid: &G,
    routed: &RoutedPath,
    strength_at: &mut HashMap<Pos3, i32>,
    net_cells: &mut Vec<Pos3>,
    tree_rep_dirs: &mut TreeReps,
) {
    let reps = &routed.repeaters;
    for r in reps {
        // facing = input side, so conduction is the opposite way
        let cd = match r.facing {
            crate::celllib::Direction::West => (1, 0),
            crate::celllib::Direction::East => (-1, 0),
            crate::celllib::Direction::North => (0, 1),
            crate::celllib::Direction::South => (0, -1),
            _ => (0, 1),
        };
        tree_rep_dirs.dirs.insert(r.pos, cd);
    }
    let rep_cells: Vec<Pos3> = reps.iter().map(|r| r.pos).collect();
    tree_rep_dirs.assign_stages(&routed.cells, &rep_cells);
    let mut s = routed.start_strength;
    for (i, c) in routed.cells.iter().enumerate() {
        if i > 0 {
            s -= 1;
        }
        if tree_rep_dirs.contains_key(c) {
            // repeater output is full strength — own plan or a
            // pass-through of an earlier branch's repeater
            s = MAX_SIGNAL_STRENGTH;
        }
        strength_at.entry(*c).or_insert(s.max(0));
    }
    // Seeds for later branches exclude:
    //  - input pins (leaves — a branch off one bends its N-S shape
    //    and unpowers the gate solid); and
    //  - repeater cells (a diode conducts one way only, so a branch
    //    that seeds there and exits in any other direction is dead
    //    from the first hop — the classic tree/repeater short).
    net_cells.extend(routed.cells.iter().copied().filter(|c| {
        let not_pin = grid
            .index(*c)
            .map(|i| !grid.cell_input_pin(i))
            .unwrap_or(true);
        not_pin && !tree_rep_dirs.contains_key(c)
    }));
}

/// Push a SinkFail into the fast-loop failure buffer if capture is enabled
/// (AGNI_FAIL_DIAG). No-op otherwise.
fn diag_record_fail(net_id: NetId, sink: Pos3, sink_min: i32, reason: &'static str, reached: i32) {
    DIAG_FAILS.with(|c| {
        if let Some(v) = c.borrow_mut().as_mut() {
            v.push(SinkFail {
                net_id,
                sink,
                sink_min,
                reason,
                reached_strength: reached,
            });
        }
    });
}

/// Rank strata used by the stratified benchmark's reporting. Boundaries are
/// FRACTIONS of the net order (smallest-bbox-first), so the same table is
/// comparable between a full run and any sample of it.
const STRATA_FRAC: [f64; 8] = [0.0, 0.173, 0.346, 0.519, 0.692, 0.865, 0.908, 0.951];

fn stratum_bounds(n: usize) -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    for (i, f) in STRATA_FRAC.iter().enumerate() {
        let lo = (f * n as f64) as usize;
        let hi = if i + 1 < STRATA_FRAC.len() {
            (STRATA_FRAC[i + 1] * n as f64) as usize
        } else {
            n
        };
        if hi > lo {
            v.push((lo, hi));
        }
    }
    v
}

/// Build the per-net "do we route this net at all" mask for the benchmark.
///
/// * `AGNI_ROUTE_FIRST_N=N`      — legacy: only the N smallest nets (biased).
/// * `AGNI_ROUTE_SAMPLE=K`       — every K-th net over the WHOLE order.
/// * `AGNI_ROUTE_STRATA=spec`    — comma-separated `lo-hi:K` rank ranges, each
///   sampled 1-in-K (`K=1` = all). Ranks outside every range are skipped.
///   e.g. `0-2000:4,2000-8000:3,8000-11566:2`.
///
/// STRATA wins over SAMPLE wins over FIRST_N when several are set.
fn build_attempt_mask(n: usize, route_first_n: usize) -> Vec<bool> {
    if let Some(spec) = crate::config::get().diag.route_strata.clone() {
        let mut mask = vec![false; n];
        for part in spec.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let (range, kstr) = match part.split_once(':') {
                Some(t) => t,
                None => (part, "1"),
            };
            let (lo, hi) = match range.split_once('-') {
                Some((a, b)) => (
                    a.trim().parse::<usize>().unwrap_or(0),
                    b.trim().parse::<usize>().unwrap_or(n),
                ),
                None => (0, n),
            };
            let k = kstr.trim().parse::<usize>().unwrap_or(1).max(1);
            for (j, i) in (lo.min(n)..hi.min(n)).enumerate() {
                if j % k == 0 {
                    mask[i] = true;
                }
            }
        }
        log::info!(
            "AGNI_ROUTE_STRATA='{}' → {} of {} nets attempted",
            spec,
            mask.iter().filter(|&&a| a).count(),
            n
        );
        return mask;
    }
    if let Some(k) = crate::config::get().diag.route_sample.map(|k| k.max(1))
    {
        let mask: Vec<bool> = (0..n).map(|i| i % k == 0).collect();
        log::info!(
            "AGNI_ROUTE_SAMPLE={} → {} of {} nets attempted",
            k,
            mask.iter().filter(|&&a| a).count(),
            n
        );
        return mask;
    }
    (0..n).map(|i| i < route_first_n).collect()
}

/// Log attempted/failed per rank stratum. This is the table that makes a
/// sampled benchmark checkable against the known full-run per-500 block
/// failure rates (which rise from 9.6% in the smallest nets to ~98% in the
/// largest 500) — a benchmark that does not reproduce the SHAPE of this curve
/// is not measuring the same design.
fn log_stratum_table(tag: &str, net_endpoints: &[NetEndpoints], attempt: &[bool], fully_routed: &[bool]) {
    let n = net_endpoints.len();
    let mut line = String::new();
    let mut tot_a = 0usize;
    let mut tot_f = 0usize;
    for (lo, hi) in stratum_bounds(n) {
        let mut a = 0usize;
        let mut f = 0usize;
        let mut sinks = 0usize;
        for i in lo..hi {
            if attempt[i] {
                a += 1;
                sinks += net_endpoints[i].sinks.len();
                if !fully_routed[i] {
                    f += 1;
                }
            }
        }
        tot_a += a;
        tot_f += f;
        line.push_str(&format!(
            "\n  rank[{:>5}..{:>5}) attempted {:>5} failed {:>5} ({:>5.1}%)  sinks/net {:.1}",
            lo,
            hi,
            a,
            f,
            if a > 0 { 100.0 * f as f64 / a as f64 } else { 0.0 },
            if a > 0 { sinks as f64 / a as f64 } else { 0.0 }
        ));
    }
    log::info!(
        "{} stratum table: {} attempted, {} failed ({:.1}%){}",
        tag,
        tot_a,
        tot_f,
        if tot_a > 0 { 100.0 * tot_f as f64 / tot_a as f64 } else { 0.0 },
        line
    );
}

/// PathFinder-style negotiated routing:
/// 1. Hard first pass (no crossings) — most nets route cleanly.
/// 2. Failed nets enter a work queue. Each queued net is ripped and
///    rerouted in soft mode, where other nets' wires are passable at a
///    penalty; every wire it crosses is evicted, re-reserved, and queued.
///    The penalty escalates with a net's requeue count, so oscillating
///    nets learn to route around contention. Frozen (huge) nets are
///    never evicted.
fn route_with_negotiation(
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    net_endpoints: &[NetEndpoints],
    top_level_ports: &HashSet<Pos3>,
    spine_nets: &HashSet<NetId>,
    tree_nets: &[ctree::TreeNet],
    only_nets: Option<&HashSet<NetId>>,
    stack_top: i32,
    config: &RouterConfig,
    timing: &dyn Fn(&RoutingResult) -> crate::sim::timing::Graph,
) -> (Vec<Wire>, Vec<RepeaterPlacement>, RoutingStats, Vec<String>) {
    use std::collections::VecDeque;

    // The commit-time invariant checker re-validates every committed path
    // (AGNI_CHECK=0 turns it off).
    // Large designs skip negotiation, so they are checked once (~2 s).
    let do_check =
        config.check_invariants && crate::config::get().signoff.router_check;

    // --- Fast experiment loop knobs (env-gated, never set in normal runs) ---
    // AGNI_ROUTE_FIRST_N: attempt to route only the first N nets (by the
    //   existing smallest-bbox-first order). ALL nets keep their up-front pin
    //   claims (done in route()), so the hard-pass failure counts are
    //   bit-identical to a full run truncated at N — that is what makes the
    //   subset a faithful predictor of the full run.
    // AGNI_NEG_PROCESS_CAP / AGNI_NEG_MAX_SECS: cap negotiation work so a
    //   benchmark finishes in minutes instead of hours.
    // AGNI_FAIL_DIAG=<path>: dump per-failed-net diagnostics after the hard
    //   pass (before negotiation) to <path>.
    let cfg = crate::config::get();
    let route_first_n = cfg.diag.route_first_n.unwrap_or(net_endpoints.len());
    let fail_diag_path = cfg.diag.fail_diag.clone();
    // AGNI_ROUTE_SAMPLE=K / AGNI_ROUTE_STRATA="lo-hi:K,lo-hi:K,..." — SIZE-
    //   STRATIFIED benchmark sampling. `attempt[i]` decides whether net i (in
    //   the smallest-bbox-first order) is routed at all. Un-attempted nets are
    //   treated exactly like the AGNI_ROUTE_FIRST_N tail: they keep their
    //   up-front pin claims (so pin-local geometry, the dominant failure
    //   mode, is unchanged) but lay no wires and are excluded from the
    //   reported counts. Unlike FIRST_N this covers the WHOLE size
    //   distribution, which is what first-N-smallest fatally missed.
    let attempt = match only_nets {
        // diag.clock_only: these nets and no other, wherever they are in the order
        Some(only) => net_endpoints.iter().map(|ne| only.contains(&ne.net_id)).collect(),
        None => build_attempt_mask(net_endpoints.len(), route_first_n),
    };
    let attempted_total = attempt.iter().filter(|&&a| a).count();
    if fail_diag_path.is_some() {
        DIAG_FAILS.with(|c| *c.borrow_mut() = Some(Vec::new()));
    }

    let index_by_net: HashMap<NetId, usize> = net_endpoints
        .iter()
        .enumerate()
        .map(|(i, ne)| (ne.net_id, i))
        .collect();

    let mut routes: HashMap<NetId, Vec<RoutedPath>> = HashMap::new();
    let mut fully_routed: Vec<bool> = vec![false; net_endpoints.len()];
    // Nets past the AGNI_ROUTE_FIRST_N cutoff are excluded from this
    // benchmark: mark them "routed" so best-unrouted counts and finalize
    // report only the failures among the first N attempted nets (their pin
    // claims still stand, so those N behave exactly as in a full run).
    for (f, &a) in fully_routed.iter_mut().zip(attempt.iter()) {
        if !a {
            *f = true;
        }
    }
    let mut queue: VecDeque<usize> = VecDeque::new();

    // pass 1: hard routing
    let hard_start = std::time::Instant::now();
    // Large designs get a bounded XL window instead of the full-grid
    // fallback flood (see WINDOW_MARGIN_XL); same threshold as do_check.
    let bounded_fallback = crate::celllib::is_large(net_endpoints.len());
    let mut done = 0usize;
    let mut next_mark = 500usize;
    // AGNI_CKPT_SAVE / AGNI_CKPT_LOAD: hard-pass checkpoint (see ckpt.rs).
    let ckpt_load = cfg.diag.ckpt_load.clone();
    let ckpt_save = cfg.diag.ckpt_save.clone();
    let repair_ckpt = cfg.diag.repair_ckpt.clone();
    let ckpt_fp = if ckpt_load.is_some() || ckpt_save.is_some() || repair_ckpt.is_some() {
        ckpt::fingerprint(grid, net_endpoints, &attempt, route_first_n, config)
    } else {
        String::new()
    };
    let mut hard_fail_loaded: Option<usize> = None;
    if let Some(path) = &ckpt_load {
        let t = std::time::Instant::now();
        match ckpt::load(path, &ckpt_fp, grid, &mut routes, &mut fully_routed, &mut queue) {
            Ok(h) => {
                log::info!("loaded hard-pass checkpoint {} in {:.1}s", path, t.elapsed().as_secs_f64());
                hard_fail_loaded = Some(h);
            }
            Err(e) => panic!("AGNI_CKPT_LOAD: {}", e),
        }
    }
    // Spine pre-routing: clock-like mega-nets are wired FIRST on a dedicated
    // plane (see spine.rs), frozen, and removed from the hard pass.
    let mut spine_done: HashSet<usize> = HashSet::new();
    let mut spine_violations: Vec<String> = Vec::new();
    let mut spine_order: Vec<usize> = (0..net_endpoints.len())
        .filter(|&i| spine_nets.contains(&net_endpoints[i].net_id))
        .collect();
    spine_order.sort_by_key(|&i| Reverse(net_endpoints[i].sinks.len()));
    // On checkpoint load the spine is already in the restored grid/routes.
    if hard_fail_loaded.is_some() { spine_order.clear(); }
    for i in spine_order {
        let ne = &net_endpoints[i];
        {
            if let Some(rep) = spine::prewire(grid, astar, ne, config, &mut routes, bounded_fallback) {
                spine_violations.extend(rep.violations);
                fully_routed[i] = rep.unrouted == 0;
                spine_done.insert(i);
            }
        }
    }
    // Low-skew trees (route.clock_tree): built before everything else, frozen.
    if !tree_nets.is_empty() && hard_fail_loaded.is_none() {
        for tn in tree_nets {
            let Some(&i) = index_by_net.get(&tn.net) else { continue };
            if spine_done.contains(&i) {
                continue;
            }
            if let Some(rep) = ctree::build(grid, astar, &net_endpoints[i], tn, config, &mut routes, bounded_fallback) {
                fully_routed[i] = rep.unrouted == 0;
                spine_done.insert(i);
            }
        }
        ctree::block_above(grid, stack_top);
        if cfg.diag.tree_only {
            println!("ctree: diag.tree_only set, stopping after the trees");
            std::process::exit(0);
        }
    }
    let hard_order: Vec<usize> = (0..net_endpoints.len().min(if hard_fail_loaded.is_some() { 0 } else { route_first_n }))
        .filter(|&i| attempt[i] && !spine_done.contains(&i))
        .collect();
    let par_threads = par::par_threads();
    let par_min_nets = cfg.route.parallel.min_nets;
    let use_par = par_threads > 1 && net_endpoints.len() >= par_min_nets;
    let mut hard_done = |idx: usize, ok: bool| {
        fully_routed[idx] = ok;
        if !ok {
            queue.push_back(idx);
        }
        // progress marker every 500 nets in RANK space (unsampled runs keep the
        // historical "500/1000/1500..." markers exactly); with a sample the
        // marker fires at the first attempted net past each rank boundary, so
        // sampled runs still print progress.
        done += 1;
        if idx + 1 >= next_mark {
            while next_mark <= idx + 1 {
                next_mark += 500;
            }
            log::info!(
                "hard pass: {}/{} nets ({} attempted), {} failed so far, {:.0}s elapsed",
                idx + 1,
                net_endpoints.len(),
                done,
                queue.len(),
                hard_start.elapsed().as_secs_f64()
            );
            prof::dump("hard");
        }
    };
    if use_par {
        par::route_hard_pass(
            grid,
            astar,
            net_endpoints,
            &hard_order,
            config,
            &mut routes,
            bounded_fallback,
            par_threads,
            &mut hard_done,
        );
    } else {
        for &idx in &hard_order {
            let ok = par::route_net_retrying(
                grid,
                astar,
                &net_endpoints[idx],
                config,
                &mut routes,
                bounded_fallback,
            );
            hard_done(idx, ok);
        }
    }
    log::info!(
        "hard pass: {} of {} nets need negotiation ({} attempted)",
        queue.len(),
        net_endpoints.len(),
        attempted_total
    );
    crate::run::metric("hard_failed", queue.len());
    prof::dump("hard-end");
    {
        use std::sync::atomic::Ordering::Relaxed;
        log::info!(
            "hard pass strength: starve-rejected arrivals {}, starved commits {}, sink-boost accepted {} rejected {}",
            prof::STARVE_REJ.load(Relaxed),
            prof::STARVE_COMMIT.load(Relaxed),
            prof::BOOST_ACC.load(Relaxed),
            prof::BOOST_REJ.load(Relaxed),
        );
        log::info!(
            "hard pass retry: {} failed-sinks-first retries, {} improved, {} fully fixed; \
             full-state retries {} ok {} capped {}",
            prof::RETRY_RUNS.load(Relaxed),
            prof::RETRY_WINS.load(Relaxed),
            prof::RETRY_FIXED.load(Relaxed),
            prof::FULL_RUNS.load(Relaxed),
            prof::FULL_OK.load(Relaxed),
            prof::FULL_CAP.load(Relaxed),
        );
    }
    log_stratum_table("hard pass", net_endpoints, &attempt, &fully_routed);
    let hard_fail_count = hard_fail_loaded.unwrap_or(queue.len());
    if hard_fail_loaded.is_none() {
        if let Some(path) = &ckpt_save {
            match ckpt::save(path, &ckpt_fp, grid, &routes, &fully_routed, &queue, hard_fail_count) {
                Ok(n) => log::info!("saved hard-pass checkpoint {} ({} bytes)", path, n),
                Err(e) => log::warn!("AGNI_CKPT_SAVE failed: {}", e),
            }
        }
    }

    // Fast-loop diagnostics: dump the hard-pass failure anatomy while the grid
    // is exactly consistent with the hard-pass routes.
    if let Some(path) = &fail_diag_path {
        let fails = DIAG_FAILS.with(|c| c.borrow().clone().unwrap_or_default());
        if let Err(e) = write_fail_dump(path, grid, net_endpoints, &fully_routed, &fails, &attempt) {
            log::warn!("failed to write AGNI_FAIL_DIAG dump: {}", e);
        } else {
            log::info!("wrote failure diagnostics to {}", path);
        }
    }

    if config.rip_up_rounds == 0 {
        // negotiation disabled (used by tests that want raw failures)
        let violations = if do_check {
            validate_routes(grid, &routes)
        } else {
            Vec::new()
        };
        let (w, r, s) = finalize(net_endpoints, &routes, &fully_routed);
        return (w, r, s, violations);
    }

    if stack_audit_on() {
        for l in route_geometry_audit(grid, &routes) {
            log::warn!("STACK-AUDIT hard pass: {}", l);
        }
        log::info!("STACK-AUDIT hard pass done");
    }
    // post-hard-pass transactional sink repair (AGNI_SINK_REPAIR=1)
    if repair::enabled(bounded_fallback) {
        repair::run(
            grid,
            astar,
            net_endpoints,
            &index_by_net,
            top_level_ports,
            config,
            &mut routes,
            &mut fully_routed,
            bounded_fallback,
            repair_ckpt.as_deref().map(|p| (p, ckpt_fp.as_str())),
        );
        queue.retain(|&i| !fully_routed[i]);
        if timing_route() && fully_routed.iter().all(|&f| f) {
            let (wires, repeaters, stats) = finalize(net_endpoints, &routes, &fully_routed);
            let rt = RoutingResult { wires, repeaters, stats, violations: Vec::new(), analog: Vec::new(), cell_pad: Default::default(), filters: Default::default(), pads: Default::default() };
            let g = timing(&rt);
            repair::timing_pass(
                grid,
                astar,
                net_endpoints,
                &index_by_net,
                top_level_ports,
                config,
                &mut routes,
                bounded_fallback,
                g,
            );
        }
    }

    // freeze mega-trees (clock/reset): evicting them thrashes the chip
    for (net_id, paths) in &routes {
        let volume: usize = paths.iter().map(|p| p.cells.len()).sum();
        if volume > 2000 {
            grid.freeze(*net_id);
        }
    }

    // Reactive approach corridors: grant a reserved straight N-S run to the
    // high-min combinational sinks (XOR=3, MUX=4) of the nets that FAILED the
    // hard pass. Doing this only for failures — never up front — is what
    // keeps cleanly-routing designs untouched (corridoring all high-min sinks
    // reshuffled counter4 into failure). The corridor gives A* a guaranteed
    // straight-flat cell right before the sink so it can boost a decaying
    // signal to the pin minimum (the mult4 net-33 failure: arrived at
    // strength 2, needed 3, with no straight-flat cell left to place a
    // repeater). Re-claim the failed nets so the corridors hit the grid
    // before negotiation runs.
    // Corridor eligibility threshold. On small designs only high-min sinks
    // (XOR≥3, MUX≥4) get a reactive corridor — the suite routes cleanly in the
    // hard pass and is never corridored, and a lower threshold there risks
    // re-timing an already-green design. On LARGE designs (picorv32-scale) the
    // failure data is dominated by LOW-min sinks: 49% of hard-pass failures are
    // min-1 basic-gate inputs (NAND/AND/OR) and 27% are DFF-D (min 2), reached
    // at strength 0-1 with no straight-flat cell to place a boost repeater.
    // Those pins were categorically excluded from the boost machinery by the
    // ≥3 gate, so extend the corridor to EVERY failed input pin (min≥1) on
    // large designs. Reactive + size-gated ⇒ the crown-jewel suite is
    // untouched (every suite design routes in the hard pass, and even if one
    // failed it stays on the ≥3 threshold).
    let corridor_min = cfg
        .route
        .corridor_min
        .map(|v| v as i32)
        .unwrap_or(if bounded_fallback { 1 } else { 3 });
    for (idx, ne) in net_endpoints.iter().enumerate() {
        if fully_routed[idx] {
            continue;
        }
        for &(sink, sink_min) in &ne.sinks {
            if sink_min >= corridor_min {
                if let Some(sidx) = grid.index(sink) {
                    if grid.cell_input_pin(sidx) {
                        grid.add_corridor(sink, ne.net_id);
                    }
                }
            }
        }
    }
    if !grid.corridor_sinks.is_empty() {
        for (idx, ne) in net_endpoints.iter().enumerate() {
            if !fully_routed[idx] {
                claim_pin_access(grid, ne, top_level_ports);
            }
        }
    }

    // routed nets no longer need their unused pin reservations — release
    // them so negotiating stragglers aren't starved by dead claims
    release_unused_claims(grid, net_endpoints, &routes, &fully_routed, top_level_ports);

    // pass 2: negotiation
    const BASE_PENALTY: u32 = 40;
    const PENALTY_STEP: u32 = 20;
    const MAX_REQUEUES: u32 = 25;
    // PROCESS_CAP / wall-time are overridable for the fast experiment loop so a
    // benchmark can bound negotiation to minutes (AGNI_NEG_PROCESS_CAP /
    // AGNI_NEG_MAX_SECS); default 60k processes, unbounded wall.
    let process_cap: usize = cfg.route.negotiation.process_cap;
    let neg_max_secs: Option<f64> = cfg.route.negotiation.max_secs;
    // Change 5 (docs/routing_plan_long_nets.md): on large designs negotiation
    // recovers nothing (picorv32 full run: 0 of 184 in 120 s; earlier 0 of 285
    // in 600 s while unrouted rose to 452) and the best-snapshot rule already
    // ships the hard-pass result, so it is skipped unless AGNI_NEG=1. This
    // overrides AGNI_NEG_MAX_SECS. Small designs are unaffected.
    let neg_max_secs = if bounded_fallback
        && !cfg.route.negotiation.large
    {
        if !queue.is_empty() {
            log::info!(
                "negotiation skipped: {} nets, large design (AGNI_NEG=1 enables it)",
                net_endpoints.len()
            );
        }
        Some(0.0)
    } else {
        neg_max_secs
    };
    let neg_start = std::time::Instant::now();
    let mut last_progress_log = std::time::Instant::now();
    // Evicting isolation-adjacent nets cascades: one commit can rip ~10
    // neighbours, each re-routing and ripping ~10 more, so the work queue
    // explodes while the unrouted count barely moves. Two dampers:
    //  - keep the best (fewest-unrouted) snapshot ever seen and hand THAT
    //    to finalize, so negotiation can never ship a worse result than
    //    the hard pass (finalize reads only routes+fully_routed, never the
    //    grid, so a plain clone is a complete checkpoint); and
    //  - stop early once the best has not improved for a while, instead of
    //    spinning to the hard process cap.
    // Overridable for the benchmark: the full runs were stopped by THIS, not by
    // the process cap (run1 stopped at 3497 processed / 5118 queued, run2 at
    // 3288 / 5117 — both ~1200 attempts after their last global best). A
    // sampled benchmark must scale it with the sample or it will stop at a
    // different point on the recovery curve than the run it is predicting.
    let no_improve_limit: usize = cfg.route.negotiation.no_improve;

    let mut requeues: Vec<u32> = vec![0; net_endpoints.len()];
    let mut processed = 0usize;

    let unrouted_count = |fr: &[bool]| fr.iter().filter(|&&f| !f).count();
    let mut best_unrouted = unrouted_count(&fully_routed);
    let mut best_routes = routes.clone();
    let mut best_fully = fully_routed.clone();
    // Validate the hard-pass result: at this point the grid is exactly
    // consistent with `routes`, so any violation here is a genuine
    // rule-vs-implementation divergence from the hard (no-eviction) pass.
    let mut best_violations = if do_check {
        validate_routes(grid, &best_routes)
    } else {
        Vec::new()
    };
    let mut since_improve = 0usize;
    // Negotiation-throughput accounting (Q4: why the plateau?).
    //  evictions        — victims ripped + requeued (cascade volume)
    //  collateral       — of those, nets that had SUCCEEDED in the hard pass
    //                     and were destroyed by negotiation
    //  window_ripups    — per-sink-window forced rip-ups (every 10th requeue)
    //  window_evictions — nets ripped by those windows
    // AGNI_NEG_VICTIM_FIRST=1 — repair collateral damage DEPTH-FIRST.
    // With the default FIFO queue, a net evicted by a winner is pushed behind
    // the entire outstanding queue (3000-5000 nets at picorv32 scale, ~6s per
    // attempt => it waits HOURS before being re-routed) and counts as unrouted
    // the whole time. That is invisible at fast-loop scale, where the queue is
    // ~100 nets deep. Pushing victims to the FRONT re-routes them immediately,
    // so the global unrouted count tracks real quality instead of cascade
    // backlog — which is what the best-snapshot checkpoint and NO_IMPROVE stop
    // both key on.
    let victim_first = cfg.route.negotiation.victim_first;
    let mut evictions = 0usize;
    let mut collateral = 0usize;
    let mut window_ripups = 0usize;
    let mut window_evictions = 0usize;
    let fully_routed_before_neg: Vec<bool> = fully_routed.clone();

    while let Some(idx) = queue.pop_front() {
        let timed_out = neg_max_secs.is_some_and(|s| neg_start.elapsed().as_secs_f64() >= s);
        if processed >= process_cap || since_improve >= no_improve_limit || timed_out {
            let cause = if timed_out {
                "WALL-CAP"
            } else if processed >= process_cap {
                "PROCESS-CAP"
            } else {
                "NO-IMPROVE"
            };
            log::info!(
                "negotiation: stopping ({} processed, {} queued, best {} unrouted, {:.0}s, cause={})",
                processed,
                queue.len() + 1,
                best_unrouted,
                neg_start.elapsed().as_secs_f64(),
                cause
            );
            break;
        }
        processed += 1;

        let ne = &net_endpoints[idx];
        let pt0 = std::time::Instant::now();
        rip_net(grid, &mut routes, ne.net_id);
        claim_pin_access(grid, ne, top_level_ports);
        if prof::on() {
            prof::add(&prof::RIPCLAIM_NS, pt0.elapsed().as_nanos() as u64);
        }

        let penalty = BASE_PENALTY + PENALTY_STEP * requeues[idx].min(8);
        let pt1 = std::time::Instant::now();
        let (ok, victims) =
            route_net(grid, astar, ne, config, &mut routes, Some(penalty), bounded_fallback);
        if prof::on() {
            prof::add(&prof::ROUTE_NET_NS, pt1.elapsed().as_nanos() as u64);
        }
        let pt2 = std::time::Instant::now();
        fully_routed[idx] = ok;
        requeues[idx] += 1;

        // deterministic victim order: HashSet iteration is randomized per
        // run, which would make the whole negotiation trajectory (and thus
        // the final routed set) vary between otherwise identical runs
        let mut victims: Vec<NetId> = victims.into_iter().collect();
        victims.sort_unstable();
        for victim in victims {
            let Some(&vi) = index_by_net.get(&victim) else {
                continue;
            };
            rip_net(grid, &mut routes, victim);
            claim_pin_access(grid, &net_endpoints[vi], top_level_ports);
            fully_routed[vi] = false;
            if victim_first {
                queue.push_front(vi);
            } else {
                queue.push_back(vi);
            }
            evictions += 1;
            if fully_routed_before_neg[vi] {
                collateral += 1;
            }
        }

        // eviction may have freed cells directly under the winner's new
        // wires — re-reserve them as supports or a later net will claim
        // the slot the exporter must fill with stone
        if let Some(paths) = routes.get(&ne.net_id) {
            let cells: Vec<Pos3> = paths.iter().flat_map(|rp| rp.cells.clone()).collect();
            for c in cells {
                grid.remark_support_below(c);
            }
        }

        if prof::on() {
            prof::add(&prof::VICTIM_NS, pt2.elapsed().as_nanos() as u64);
        }
        if !ok {
            if requeues[idx] < MAX_REQUEUES {
                // Per-sink-window rip-up: a net that keeps failing is usually
                // oscillating with one specific neighbor whose committed tree
                // walls a sink approach (alu4: net 16's source stubs+wires sat
                // 3 cells from net 11's sink; each soft pass evicted the other
                // wholesale and they thrashed to MAX_REQUEUES). Escalating
                // penalties cannot fix a stable two-net oscillation, so every
                // 10th failure forcibly rip EVERY non-frozen net with wires
                // near this net's endpoints and let the whole neighborhood
                // re-settle around the struggling net's fresh claims. The
                // best-snapshot checkpoint below caps the damage if the
                // re-settle goes badly.
                if requeues[idx] > 0 && requeues[idx] % 10 == 0 {
                    let mut nearby: HashSet<NetId> = HashSet::new();
                    let mut scan = |p: Pos3, nearby: &mut HashSet<NetId>| {
                        for dx in -4i32..=4 {
                            for dz in -4i32..=4 {
                                for dy in -2i32..=2 {
                                    let n = Pos3::new(p.x + dx, p.y + dy, p.z + dz);
                                    if let Some(nidx) = grid.index(n) {
                                        if grid.is_wire(nidx) {
                                            if let Some(o) = grid.net_at_index(nidx) {
                                                if o != ne.net_id && !grid.is_frozen(o) {
                                                    nearby.insert(o);
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    };
                    scan(ne.source, &mut nearby);
                    for &(s, _) in &ne.sinks {
                        scan(s, &mut nearby);
                    }
                    let mut nearby: Vec<NetId> = nearby.into_iter().collect();
                    nearby.sort_unstable();
                    window_ripups += 1;
                    for victim in nearby {
                        let Some(&vi) = index_by_net.get(&victim) else {
                            continue;
                        };
                        rip_net(grid, &mut routes, victim);
                        claim_pin_access(grid, &net_endpoints[vi], top_level_ports);
                        fully_routed[vi] = false;
                        if victim_first {
                            queue.push_front(vi);
                        } else {
                            queue.push_back(vi);
                        }
                        evictions += 1;
                        window_evictions += 1;
                        if fully_routed_before_neg[vi] {
                            collateral += 1;
                        }
                    }
                }
                queue.push_back(idx);
            } else {
                log::warn!("negotiation: net {} gave up after {} attempts", ne.net_id, requeues[idx]);
                if log::log_enabled!(log::Level::Debug) {
                    diag_sink_blockage(grid, ne);
                }
            }
        }

        // checkpoint whenever the routed set is the best we have seen. The
        // grid is consistent with `routes` here (winner committed, victims
        // evicted above), so the invariant checker validates exactly the
        // snapshot we are about to hand to finalize.
        let now = unrouted_count(&fully_routed);
        if now < best_unrouted {
            best_unrouted = now;
            let pt3 = std::time::Instant::now();
            best_routes.clone_from(&routes);
            best_fully.clone_from(&fully_routed);
            if do_check {
                best_violations = validate_routes(grid, &routes);
            }
            since_improve = 0;
            if prof::on() {
                prof::add(&prof::SNAP_NS, pt3.elapsed().as_nanos() as u64);
                prof::add(&prof::SNAPS, 1);
            }
        } else {
            since_improve += 1;
        }

        if processed % 200 == 0 {
            prof::dump("neg");
        }
        // progress every 1000 attempts, and at least once a minute so slow
        // large-net phases (seconds per attempt) are still observable
        if processed % 1000 == 0 || last_progress_log.elapsed().as_secs() >= 60 {
            last_progress_log = std::time::Instant::now();
            log::info!(
                "negotiation: {} processed, {} queued, {} unrouted (best {}), \
                 {} distinct nets touched, {} evictions ({} collateral), {} window rip-ups ({} evicted), {:.0}s",
                processed,
                queue.len(),
                now,
                best_unrouted,
                requeues.iter().filter(|&&r| r > 0).count(),
                evictions,
                collateral,
                window_ripups,
                window_evictions,
                neg_start.elapsed().as_secs_f64()
            );
        }
    }

    prof::dump("neg-final");
    log_stratum_table("final", net_endpoints, &attempt, &best_fully);
    // requeue-count histogram: are the SAME nets cycling, or is the queue
    // spreading attempts thin over an ever-growing evicted population?
    {
        let mut hist = [0usize; 6]; // 0, 1, 2-4, 5-9, 10-24, 25+
        for &r in &requeues {
            let b = match r {
                0 => 0,
                1 => 1,
                2..=4 => 2,
                5..=9 => 3,
                10..=24 => 4,
                _ => 5,
            };
            hist[b] += 1;
        }
        log::info!(
            "negotiation requeue histogram (nets by attempt count): 0:{} 1:{} 2-4:{} 5-9:{} 10-24:{} 25+:{} | \
             {} evictions, {} collateral (hard-pass successes destroyed), {} window rip-ups evicting {}",
            hist[0], hist[1], hist[2], hist[3], hist[4], hist[5],
            evictions, collateral, window_ripups, window_evictions
        );
    }
    log::info!(
        "AstarScratch: {:.1} MB allocated (sparse chunks of {} cells x {} B; dense equivalent {:.1} MB); high-water {:?} (touched/pool chunks)",
        astar.bytes() as f64 / 1e6,
        ACHUNK,
        std::mem::size_of::<ACell>(),
        (grid.len() * 12) as f64 / 1e6,
        astar.high_water()
    );
    log::info!(
        "negotiation summary: {} attempts, {:.2}s/attempt, {} hard-pass fails -> {} final ({} recovered, {:.3} recovered/attempt)",
        processed,
        neg_start.elapsed().as_secs_f64() / processed.max(1) as f64,
        hard_fail_count,
        best_unrouted,
        hard_fail_count.saturating_sub(best_unrouted),
        hard_fail_count.saturating_sub(best_unrouted) as f64 / processed.max(1) as f64
    );

    let (w, r, s) = finalize(net_endpoints, &best_routes, &best_fully);
    (w, r, s, best_violations)
}

/// Label a sink pin by its min_strength (the gate-geometry value threaded
/// through NetEndpoints). Lets the failure dump attribute failures to pin
/// TYPE without carrying cell types into the router.
fn sink_min_label(m: i32) -> &'static str {
    match m {
        i32::MIN..=1 => "out/plain(1)",
        2 => "DFF-D(2)",
        3 => "XOR(3)",
        4 => "MUX(4)",
        5 => "DFF-C(5)",
        _ => "high(>5)",
    }
}

/// Fast-loop failure dump (AGNI_FAIL_DIAG). Writes, while the grid is exactly
/// consistent with the hard-pass routes:
///  - global grid geometry + per-y-layer occupancy (WHAT saturates / which
///    layers fill);
///  - consumed-volume multiplier (occupied cells per real wire cell);
///  - aggregate failure histograms by reason, sink-min (pin type), bbox size,
///    and spatial band (WHERE failures concentrate);
///  - a per-failed-net table: id, bbox dims, sink count, failed-sink reasons,
///    and per-y-layer occupancy inside the net's own bbox.
#[allow(clippy::too_many_arguments)]
fn write_fail_dump(
    path: &str,
    grid: &OccupancyGrid,
    net_endpoints: &[NetEndpoints],
    fully_routed: &[bool],
    fails: &[SinkFail],
    attempt: &[bool],
) -> std::io::Result<()> {
    use std::fmt::Write as _;
    let b = &grid.bounds;
    let layer = b.nx * b.nz; // cells per y layer
    let mut s = String::new();

    // ---- global geometry ----
    let _ = writeln!(s, "# picorv32 hard-pass failure dump");
    let _ = writeln!(
        s,
        "grid: x[{}..{}] y[{}..{}] z[{}..{}]  nx={} ny={} nz={} cells={}",
        b.x0, b.max_x(), b.y0, b.max_y(), b.z0, b.max_z(), b.nx, b.ny, b.nz, b.len()
    );

    // ---- per-y-layer occupancy (whole plane) ----
    let mut occ_by_y = vec![0usize; b.ny];
    let mut wire_by_y = vec![0usize; b.ny];
    let mut claim_by_y = vec![0usize; b.ny];
    let mut pinres_by_y = vec![0usize; b.ny];
    let mut cellint_by_y = vec![0usize; b.ny];
    for y in 0..b.ny {
        let base = y * layer;
        for i in base..base + layer {
            let v = grid.occ(i);
            if v != 0 {
                occ_by_y[y] += 1;
                if v == CELL_BLOCKER {
                    cellint_by_y[y] += 1;
                }
            }
            if grid.is_wire(i) {
                wire_by_y[y] += 1;
            }
            if grid.claimed(i) {
                claim_by_y[y] += 1;
            }
            if grid.pin_reserved(i) {
                pinres_by_y[y] += 1;
            }
        }
    }
    let tot_occ: usize = occ_by_y.iter().sum();
    let tot_wire: usize = wire_by_y.iter().sum();
    let tot_claim: usize = claim_by_y.iter().sum();
    let tot_pinres: usize = pinres_by_y.iter().sum();
    let tot_cellint: usize = cellint_by_y.iter().sum();
    let _ = writeln!(
        s,
        "\n## global occupancy: occ!=0 {} ({:.1}%), wire {}, support {}, claim {}, pinres {}, cellinterior {}",
        tot_occ, 100.0 * tot_occ as f64 / b.len() as f64,
        tot_wire, tot_occ - tot_wire - tot_claim - tot_pinres - tot_cellint,
        tot_claim, tot_pinres, tot_cellint
    );
    // consumed-volume multiplier: every real wire cell also consumes support
    // (occ below), headroom claims, and pin reservations. occ!=0 minus the
    // static cell interiors, divided by real wire cells, is the effective
    // routing-volume each wire actually costs.
    let routing_occ = tot_occ.saturating_sub(tot_cellint);
    if tot_wire > 0 {
        let _ = writeln!(
            s,
            "consumed-volume multiplier: {:.2} occupied routing-cells per real wire cell (routing_occ {} / wire {})",
            routing_occ as f64 / tot_wire as f64,
            routing_occ,
            tot_wire
        );
    }
    let _ = writeln!(s, "\n## per-y-layer (y: occ% wire% claim% pinres% cellint%)");
    for y in 0..b.ny {
        let yc = b.y0 + y as i32;
        let pct = |n: usize| 100.0 * n as f64 / layer as f64;
        let _ = writeln!(
            s,
            "  y={:>3}: occ {:>5.1}%  wire {:>5.1}%  claim {:>5.1}%  pinres {:>5.1}%  cellint {:>5.1}%",
            yc, pct(occ_by_y[y]), pct(wire_by_y[y]), pct(claim_by_y[y]), pct(pinres_by_y[y]), pct(cellint_by_y[y])
        );
    }

    // ---- group failed sinks by net ----
    let mut fails_by_net: HashMap<NetId, Vec<SinkFail>> = HashMap::new();
    for f in fails {
        fails_by_net.entry(f.net_id).or_default().push(*f);
    }

    // ---- aggregate histograms over failed nets ----
    let mut n_failed = 0usize;
    let mut by_reason: HashMap<&'static str, usize> = HashMap::new(); // per failed SINK
    let mut by_sinkmin: HashMap<i32, usize> = HashMap::new(); // per failed sink
    let mut bbox_buckets = [0usize; 6]; // <10,10-25,25-50,50-100,100-200,>=200 (half-perim)
    let mut sink_count_buckets = [0usize; 5]; // 1,2-4,5-16,17-100,>100
    // spatial: z band (I/O row is at very negative z), 8 bands over z; y of sinks
    let z_span = (b.max_z() - b.z0).max(1);
    let mut z_bands = [0usize; 8];
    let mut fail_sink_y: HashMap<i32, usize> = HashMap::new();

    for (idx, ne) in net_endpoints.iter().enumerate() {
        if fully_routed[idx] || !attempt[idx] {
            continue;
        }
        n_failed += 1;
        let hp = ne.half_perimeter;
        let bb = match hp {
            0..=9 => 0,
            10..=24 => 1,
            25..=49 => 2,
            50..=99 => 3,
            100..=199 => 4,
            _ => 5,
        };
        bbox_buckets[bb] += 1;
        let sc = ne.sinks.len();
        let scb = match sc {
            1 => 0,
            2..=4 => 1,
            5..=16 => 2,
            17..=100 => 3,
            _ => 4,
        };
        sink_count_buckets[scb] += 1;
        if let Some(fl) = fails_by_net.get(&ne.net_id) {
            for f in fl {
                *by_reason.entry(f.reason).or_default() += 1;
                *by_sinkmin.entry(f.sink_min).or_default() += 1;
                let zb = ((f.sink.z - b.z0) as i64 * 8 / z_span as i64).clamp(0, 7) as usize;
                z_bands[zb] += 1;
                *fail_sink_y.entry(f.sink.y).or_default() += 1;
            }
        }
    }

    let n_attempted = attempt.iter().filter(|&&a| a).count();
    let _ = writeln!(s, "\n## failed nets (among {} attempted): {}", n_attempted, n_failed);

    // ---- PER-STRATUM anatomy: the whole point of the stratified benchmark.
    // The old first-N-smallest dumps could not see this: failure CLASS shifts
    // with net size, so an aggregate histogram over small nets is not a
    // description of the design's failures.
    let _ = writeln!(
        s,
        "\n## per-stratum failure anatomy (rank range | nets att/fail | sinks att/fail | reasons | sink-min)"
    );
    for (lo, hi) in stratum_bounds(net_endpoints.len()) {
        let mut nets_a = 0usize;
        let mut nets_f = 0usize;
        let mut sinks_a = 0usize;
        let mut sinks_f = 0usize;
        let mut reasons: HashMap<&'static str, usize> = HashMap::new();
        let mut mins: HashMap<i32, usize> = HashMap::new();
        let mut hp_sum = 0usize;
        for idx in lo..hi {
            if !attempt[idx] {
                continue;
            }
            let ne = &net_endpoints[idx];
            nets_a += 1;
            sinks_a += ne.sinks.len();
            hp_sum += ne.half_perimeter as usize;
            if fully_routed[idx] {
                continue;
            }
            nets_f += 1;
            if let Some(fl) = fails_by_net.get(&ne.net_id) {
                sinks_f += fl.len();
                for f in fl {
                    *reasons.entry(f.reason).or_default() += 1;
                    *mins.entry(f.sink_min).or_default() += 1;
                }
            }
        }
        if nets_a == 0 {
            continue;
        }
        let mut rk: Vec<_> = reasons.into_iter().collect();
        rk.sort_by_key(|(_, c)| std::cmp::Reverse(*c));
        let mut mk: Vec<_> = mins.into_iter().collect();
        mk.sort();
        let _ = writeln!(
            s,
            "  rank[{:>5}..{:>5}) hp~{:<5} nets {:>5}/{:<5}({:>5.1}%) sinks {:>6}/{:<5}({:>5.1}%) | {} | {}",
            lo, hi,
            hp_sum / nets_a.max(1),
            nets_a, nets_f, 100.0 * nets_f as f64 / nets_a as f64,
            sinks_a, sinks_f, 100.0 * sinks_f as f64 / sinks_a.max(1) as f64,
            rk.iter().map(|(r, c)| format!("{} {}", r, c)).collect::<Vec<_>>().join(", "),
            mk.iter().map(|(m, c)| format!("{} {}", sink_min_label(*m), c)).collect::<Vec<_>>().join(", ")
        );
    }
    let _ = writeln!(s, "\n### failed-sink reason histogram");
    let mut rk: Vec<_> = by_reason.iter().collect();
    rk.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
    for (r, c) in rk {
        let _ = writeln!(s, "  {:<10} {}", r, c);
    }
    let _ = writeln!(s, "\n### failed-sink pin-type (min_strength) histogram");
    let mut sk: Vec<_> = by_sinkmin.iter().collect();
    sk.sort_by_key(|(m, _)| **m);
    for (m, c) in sk {
        let _ = writeln!(s, "  {:<14} {}", sink_min_label(*m), c);
    }
    let _ = writeln!(s, "\n### failed-net bbox half-perimeter histogram");
    for (lbl, c) in ["<10", "10-24", "25-49", "50-99", "100-199", ">=200"]
        .iter()
        .zip(bbox_buckets.iter())
    {
        let _ = writeln!(s, "  {:<8} {}", lbl, c);
    }
    let _ = writeln!(s, "\n### failed-net sink-count histogram");
    for (lbl, c) in ["1", "2-4", "5-16", "17-100", ">100"]
        .iter()
        .zip(sink_count_buckets.iter())
    {
        let _ = writeln!(s, "  {:<8} {}", lbl, c);
    }
    let _ = writeln!(s, "\n### failed-sink z-band histogram (band 0 = most-north / I/O row side)");
    for (i, c) in z_bands.iter().enumerate() {
        let lo = b.z0 + (i as i32 * z_span / 8);
        let hi = b.z0 + ((i as i32 + 1) * z_span / 8);
        let _ = writeln!(s, "  band {} z[{}..{}]: {}", i, lo, hi, c);
    }
    let _ = writeln!(s, "\n### failed-sink y-layer histogram");
    let mut yk: Vec<_> = fail_sink_y.iter().collect();
    yk.sort_by_key(|(y, _)| **y);
    for (y, c) in yk {
        let _ = writeln!(s, "  y={:>3}: {}", y, c);
    }

    // ---- blockage composition around failed sinks (WHAT seals the pocket +
    //      is there vertical escape room?) ----
    // Category of a single grid cell for a foreign net trying to route there.
    let categorize = |i: usize| -> &'static str {
        match grid.occ(i) {
            0 => {
                if grid.cell_input_pin(i) {
                    "inpin"
                } else if grid.pin_reserved(i) {
                    "pinres"
                } else if grid.claimed(i) {
                    "claim"
                } else if grid.cell_wire_hazard(i) {
                    "hazard"
                } else {
                    "free"
                }
            }
            CELL_BLOCKER => "cellblk",
            SUPPORT_BLOCKER => "support",
            _ => {
                if grid.pin_reserved(i) {
                    "pinres"
                } else if grid.is_wire(i) {
                    "wire"
                } else if grid.claimed(i) {
                    "claim"
                } else {
                    "occ?"
                }
            }
        }
    };
    // aggregate: what occupies the 3x3 (dx,dz in -1..1) at the pin's own y
    // (the immediate approach ring), and how many free cells exist directly
    // above (y+2, the vertical-escape test).
    let mut ring_counts: HashMap<&'static str, usize> = HashMap::new();
    let mut north_cat: HashMap<&'static str, usize> = HashMap::new(); // the mandatory z-1 entry cell
    let mut up_free_sinks = 0usize; // sinks with a free cell at (x, y+2, z)
    let mut up_free_north = 0usize; // sinks with free (x, y+2, z-1)
    let mut n_fsinks = 0usize;
    let mut north_col: std::collections::BTreeMap<String, usize> = Default::default();
    let mut foreign_pinres_hist: std::collections::BTreeMap<usize, usize> = Default::default();
    for f in fails {
        n_fsinks += 1;
        let p = f.sink;
        if let Some(i) = b.index(Pos3::new(p.x, p.y, p.z - 1)) {
            *north_cat.entry(categorize(i)).or_default() += 1;
        }
        // Owner-aware north column (z-1..z-4) and 5x5 ring at pin y: tags
        // each occupied cell own/foreign, so the failing net's OWN escape
        // stub (pin_claim_cells reserves z-1 for the pin's net) is not
        // mistaken for a neighbour boxing the pin in.
        let own = net_to_occ(f.net_id);
        let tag = |i: usize| -> String {
            let c = categorize(i);
            let o = grid.occ(i);
            if o != 0 && o != CELL_BLOCKER && o != SUPPORT_BLOCKER {
                format!("{}:{}", if o == own { "own" } else { "foreign" }, c)
            } else {
                c.to_string()
            }
        };
        for dz in 1..=4i32 {
            if let Some(i) = b.index(Pos3::new(p.x, p.y, p.z - dz)) {
                *north_col.entry(format!("z-{} {}", dz, tag(i))).or_default() += 1;
            }
            if let Some(i) = b.index(Pos3::new(p.x, p.y + 1, p.z - dz)) {
                *north_col.entry(format!("y+1 z-{} {}", dz, tag(i))).or_default() += 1;
            }
        }
        let mut foreign_pinres_r2 = 0usize;
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                if let Some(i) = b.index(Pos3::new(p.x + dx, p.y, p.z + dz)) {
                    let o = grid.occ(i);
                    if grid.pin_reserved(i) && o != 0 && o != own {
                        foreign_pinres_r2 += 1;
                    }
                }
            }
        }
        *foreign_pinres_hist.entry(foreign_pinres_r2).or_default() += 1;
        for dx in -1i32..=1 {
            for dz in -1i32..=1 {
                if let Some(i) = b.index(Pos3::new(p.x + dx, p.y, p.z + dz)) {
                    *ring_counts.entry(categorize(i)).or_default() += 1;
                }
            }
        }
        if b
            .index(Pos3::new(p.x, p.y + 2, p.z))
            .is_some_and(|i| grid.occ(i) == 0)
        {
            up_free_sinks += 1;
        }
        if b
            .index(Pos3::new(p.x, p.y + 2, p.z - 1))
            .is_some_and(|i| grid.occ(i) == 0)
        {
            up_free_north += 1;
        }
    }
    let _ = writeln!(s, "\n## blockage around {} failed sinks", n_fsinks);
    let _ = writeln!(s, "north entry cell (x,y,z-1) category:");
    let mut nk: Vec<_> = north_cat.iter().collect();
    nk.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
    for (k, c) in nk {
        let _ = writeln!(s, "  {:<8} {} ({:.0}%)", k, c, 100.0 * *c as f64 / n_fsinks.max(1) as f64);
    }
    let _ = writeln!(s, "owner-aware north column (pin y and y+1, z-1..z-4):");
    for (k, c) in &north_col {
        let _ = writeln!(s, "  {:<32} {} ({:.0}%)", k, c, 100.0 * *c as f64 / n_fsinks.max(1) as f64);
    }
    let _ = writeln!(s, "foreign pin-reserved cells in 5x5 @pin y (count -> sinks):");
    for (k, c) in &foreign_pinres_hist {
        let _ = writeln!(s, "  {:>3} -> {}", k, c);
    }
    let _ = writeln!(s, "3x3 approach ring (@pin y) category totals:");
    let mut rk: Vec<_> = ring_counts.iter().collect();
    rk.sort_by_key(|(_, c)| std::cmp::Reverse(**c));
    for (k, c) in rk {
        let _ = writeln!(s, "  {:<8} {}", k, c);
    }
    let _ = writeln!(
        s,
        "vertical escape: {}/{} sinks have FREE (x,y+2,z), {}/{} have FREE (x,y+2,z-1)",
        up_free_sinks, n_fsinks, up_free_north, n_fsinks
    );

    // ---- per-failed-net detail table ----
    let _ = writeln!(
        s,
        "\n## per-net detail: net_id  hp  dx,dz,dy  sinks  failed_sinks[reason@strength/min]  bbox_occ_by_y"
    );
    for (idx, ne) in net_endpoints.iter().enumerate() {
        if fully_routed[idx] || !attempt[idx] {
            continue;
        }
        let mut xs = vec![ne.source.x];
        let mut zs = vec![ne.source.z];
        let mut ys = vec![ne.source.y];
        for &(sk, _) in &ne.sinks {
            xs.push(sk.x);
            zs.push(sk.z);
            ys.push(sk.y);
        }
        let (nx0, nx1) = (*xs.iter().min().unwrap(), *xs.iter().max().unwrap());
        let (nz0, nz1) = (*zs.iter().min().unwrap(), *zs.iter().max().unwrap());
        let (ny0, ny1) = (*ys.iter().min().unwrap(), *ys.iter().max().unwrap());
        // per-y occupancy inside the net bbox expanded by the small window margin
        let m = WINDOW_MARGIN_SMALL;
        let mut occ_row = String::new();
        for y in b.y0..=b.max_y() {
            let mut occ = 0usize;
            let mut tot = 0usize;
            for x in (nx0 - m).max(b.x0)..=(nx1 + m).min(b.max_x()) {
                for z in (nz0 - m).max(b.z0)..=(nz1 + m).min(b.max_z()) {
                    if let Some(i) = b.index(Pos3::new(x, y, z)) {
                        tot += 1;
                        if grid.occ(i) != 0 {
                            occ += 1;
                        }
                    }
                }
            }
            if tot > 0 {
                let _ = write!(occ_row, "{}:{:.0}% ", y, 100.0 * occ as f64 / tot as f64);
            }
        }
        let fs = fails_by_net.get(&ne.net_id);
        let mut fstr = String::new();
        if let Some(fl) = fs {
            for f in fl {
                let _ = write!(fstr, "{}@{}/{} ", f.reason, f.reached_strength, f.sink_min);
            }
        }
        let _ = writeln!(
            s,
            "net {} hp={} d={},{},{} sinks={} fail=[{}] occ_y=[{}]",
            ne.net_id,
            ne.half_perimeter,
            nx1 - nx0,
            nz1 - nz0,
            ny1 - ny0,
            ne.sinks.len(),
            fstr.trim_end(),
            occ_row.trim_end()
        );
    }

    std::fs::write(path, s)
}

/// Diagnostic (debug log level only): dump the blockage composition around
/// a permanently-failed net's endpoints so "sink never reached" failures can
/// be attributed — evictable foreign wires vs hard pin reservations vs cell
/// blockers/hazards. Radius 3 at the endpoint's own y level.
fn diag_sink_blockage(grid: &OccupancyGrid, ne: &NetEndpoints) {
    let mut points: Vec<(&str, Pos3)> = vec![("source", ne.source)];
    for &(s, _) in &ne.sinks {
        points.push(("sink", s));
    }
    for (kind, p) in points {
        let mut cellblk = 0;
        let mut support = 0;
        let mut pinres: HashMap<u32, usize> = HashMap::new();
        let mut hazard = 0;
        let mut wires: HashMap<u32, usize> = HashMap::new();
        let mut free = 0;
        for dx in -3i32..=3 {
            for dz in -3i32..=3 {
                let n = Pos3::new(p.x + dx, p.y, p.z + dz);
                let Some(idx) = grid.index(n) else { continue };
                match grid.occ(idx) {
                    0 => free += 1,
                    CELL_BLOCKER => cellblk += 1,
                    SUPPORT_BLOCKER => support += 1,
                    v => {
                        if grid.pin_reserved(idx) {
                            *pinres.entry(v - 1).or_default() += 1;
                        } else if grid.is_wire(idx) {
                            *wires.entry(v - 1).or_default() += 1;
                        }
                    }
                }
                if grid.cell_wire_hazard(idx) {
                    hazard += 1;
                }
            }
        }
        log::debug!(
            "net {} {kind} {:?} blockage r3: free={free} cellblk={cellblk} support={support} \
             hazard={hazard} pin_reserved={pinres:?} wires={wires:?}",
            ne.net_id,
            p
        );
    }
}

/// Flatten per-net paths into the public RoutingResult; repeaters are
/// derived from final paths only (evictions made incremental repeater
/// bookkeeping pointless).
fn finalize(
    net_endpoints: &[NetEndpoints],
    routes: &HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: &[bool],
) -> (Vec<Wire>, Vec<RepeaterPlacement>, RoutingStats) {
    let mut wires = Vec::new();
    let mut repeaters = Vec::new();
    let mut stats = RoutingStats::default();

    // net order, not hash order: the result is a pure function of the input
    let mut ids: Vec<NetId> = routes.keys().copied().collect();
    ids.sort_unstable();
    for net_id in &ids {
        for routed in &routes[net_id] {
            stats.total_wire_blocks += routed.cells.len();
            repeaters.extend(routed.repeaters.iter().cloned());
            wires.push(Wire {
                net_id: *net_id,
                path: routed.cells.clone(),
            });
        }
    }
    stats.total_repeaters = repeaters.len();
    stats.failed_nets = fully_routed.iter().filter(|&&f| !f).count();

    if stats.failed_nets > 0 {
        let sample: Vec<NetId> = net_endpoints
            .iter()
            .enumerate()
            .filter(|(i, _)| !fully_routed[*i])
            .take(8)
            .map(|(_, ne)| ne.net_id)
            .collect();
        log::warn!("{} nets unrouted, e.g. {:?}", stats.failed_nets, sample);
    }

    (wires, repeaters, stats)
}

/// Re-validate a single committed path against ALL physical routing rules,
/// independent of the A* expansion / passability machinery. This is the
/// commit-time invariant checker: it exists to catch rule-vs-implementation
/// divergence (a path that violates a rule the A* loop claims to enforce).
///
/// The grid must be in a CONSISTENT committed state when this is called —
/// i.e. every net in the routed set is marked and every evicted victim is
/// already removed. `route_with_negotiation` calls it only at points where
/// that holds (after the hard pass, and at each best-so-far checkpoint,
/// which is taken after the winning commit and all victim evictions).
///
/// Returns a list of human-readable violations (net id, cell coords, rule).
fn check_path_invariants(grid: &OccupancyGrid, net_id: NetId, path: &RoutedPath) -> Vec<String> {
    let mut v = Vec::new();
    let cells = &path.cells;
    if cells.is_empty() {
        return v;
    }
    let last = cells.len() - 1;

    // ---- input-pin entry + no through-pin traffic ----
    // Every input pin must be a tree LEAF entered from due north (the pin
    // wire has to stay a N-S line so its shape points south into the gate's
    // torch-attach solid). A pin appearing anywhere but the terminal cell of
    // a branch means the path routed THROUGH it.
    for (i, c) in cells.iter().enumerate() {
        let Some(idx) = grid.index(*c) else {
            v.push(format!("net {net_id}: path cell {c:?} is outside the grid"));
            continue;
        };
        if grid.cell_input_pin(idx) {
            if i != last {
                v.push(format!(
                    "net {net_id}: input pin {c:?} is a THROUGH cell (idx {i}/{last}) \
                     — pins must be leaves [no-through-pin]"
                ));
            } else if cells.len() >= 2 {
                let prev = cells[i - 1];
                let expect = Pos3::new(c.x, c.y, c.z - 1);
                if prev != expect {
                    v.push(format!(
                        "net {net_id}: input pin {c:?} entered from {prev:?}, must be from due \
                         north {expect:?} [north-entry]"
                    ));
                }
                // Grid-level leaf check: the pin's wire must be a straight
                // N-S line, so the ONLY wire that may touch it is the north
                // feeder. Any other flanking wire — own OR foreign — bends
                // the shape and unpowers the gate solid. (Passability and the
                // isolation checker deliberately exempt same-net adjacency;
                // for a pin that exemption is a bug, caught here.)
                // Offsets that electrically connect to the pin and would bend
                // its N-S shape, EXCEPT the north feeder (0,0,-1). A diagonal
                // (dy=±1) connects only if the intervening flank cell is not a
                // solid; the router keeps those flanks air (guards), so every
                // one of these is a real bend if a wire occupies it.
                for (dx, dy, dz) in [
                    (1, 0, 0),   // east flank
                    (-1, 0, 0),  // west flank
                    (0, 0, 1),   // south (into gate)
                    (1, 1, 0),   // elevated E flank (up-diagonal)
                    (-1, 1, 0),  // elevated W flank (up-diagonal)
                    (1, -1, 0),  // sunken E flank (down-diagonal)
                    (-1, -1, 0), // sunken W flank (down-diagonal)
                ] {
                    let n = Pos3::new(c.x + dx, c.y + dy, c.z + dz);
                    if let Some(nidx) = grid.index(n) {
                        if grid.is_wire(nidx) {
                            v.push(format!(
                                "net {net_id}: input pin {c:?} bent by wire neighbor at {n:?} \
                                 (owner {:?}) — pin must be a straight N-S leaf [pin-leaf]",
                                grid.net_at_index(nidx)
                            ));
                        }
                    }
                }
            }
        }
    }

    // ---- support: every wire cell needs a solid support directly below ----
    for c in cells {
        let below = Pos3::new(c.x, c.y - 1, c.z);
        match grid.index(below) {
            None => v.push(format!(
                "net {net_id}: cell {c:?} has no support (grid bottom) [support]"
            )),
            Some(bidx) => {
                if grid.cell_wire_hazard(bidx)
                    && !grid.index(*c).is_some_and(|i| grid.cell_ports(i))
                {
                    v.push(format!(
                        "net {net_id}: cell {c:?} rests on a cell block below {below:?} \
                         (cell dust/torch/repeater/solid is no support) [support]"
                    ));
                } else if grid.claimed(bidx) {
                    v.push(format!(
                        "net {net_id}: cell {c:?} rests on a headroom claim below {below:?} \
                         (air, cannot support) [support]"
                    ));
                } else if grid.is_wire(bidx) {
                    match grid.net_at_index(bidx) {
                        Some(o) if o == net_id => v.push(format!(
                            "net {net_id}: cell {c:?} rests on its OWN wire below {below:?} [support]"
                        )),
                        Some(o) => v.push(format!(
                            "net {net_id}: cell {c:?} rests on FOREIGN net {o} wire below {below:?} \
                             [support]"
                        )),
                        None => {}
                    }
                }
            }
        }
        // strong-power short: a torch two levels below strong-powers the
        // support directly under this wire and pins it high
        let two_below = Pos3::new(c.x, c.y - 2, c.z);
        if let Some(tidx) = grid.index(two_below) {
            if grid.cell_torch(tidx) {
                v.push(format!(
                    "net {net_id}: cell {c:?} rests on a support strong-powered by a torch at \
                     {two_below:?} [support]"
                ));
            }
        }
        // lever strong-power short: an input port becomes a floor lever in
        // MCHPRS, strongly powering its support (port y-1); a foreign wire
        // directly under that support reads 15 whenever the lever is on.
        let two_above = Pos3::new(c.x, c.y + 2, c.z);
        if let Some(lidx) = grid.index(two_above) {
            if grid.lever_bm(lidx) && grid.net_at_index(lidx) != Some(net_id) {
                v.push(format!(
                    "net {net_id}: cell {c:?} sits under the support of input lever at \
                     {two_above:?} (owner {:?}) — lever strong-powers it [lever-strong-power]",
                    grid.net_at_index(lidx)
                ));
            }
        }
    }

    // ---- isolation: no foreign wire / cell-internal hazard at cardinal
    // ±0/±1y adjacency (mirrors passability's isolation loop, including the
    // staircase-diagonal dy=±1 cases). Own cells and the pin's own hazard
    // node are exempt exactly as passability exempts them. ----
    for c in cells {
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in -1..=1 {
                let n = Pos3::new(c.x + dx, c.y + dy, c.z + dz);
                let Some(nidx) = grid.index(n) else { continue };
                let owner = grid.net_at_index(nidx);
                if grid.cell_wire_hazard(nidx)
                    && owner != Some(net_id)
                    && grid.hazard_owner(nidx) != net_to_occ(net_id)
                    // pins touch their own cell; the search exempts them too
                    && !(grid.strict_hazard
                        && grid.index(*c).is_some_and(|i| {
                            grid.cell_ports(i) && grid.net_at_index(i) == Some(net_id)
                        }))
                {
                    v.push(format!(
                        "net {net_id}: cell {c:?} abuts foreign cell-internal hazard at {n:?} \
                         (dy {dy}) [isolation]"
                    ));
                    continue;
                }
                if let Some(other) = owner {
                    if other != net_id && grid.is_wire(nidx) {
                        v.push(format!(
                            "net {net_id}: cell {c:?} shorts to foreign net {other} wire at {n:?} \
                             (dy {dy}) [isolation]"
                        ));
                    }
                }
            }
        }
    }

    // ---- headroom: staircase diagonals must have a clear (air) head cell
    // that is actually claimed and not overwritten by any wire ----
    for pair in cells.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a.y == b.y {
            continue;
        }
        let lower = if b.y > a.y { a } else { b };
        let head = Pos3::new(lower.x, lower.y + 1, lower.z);
        match grid.index(head) {
            None => v.push(format!(
                "net {net_id}: staircase {a:?}->{b:?} headroom {head:?} outside grid [headroom]"
            )),
            Some(hidx) => {
                if grid.occ(hidx) == CELL_BLOCKER || grid.occ(hidx) == SUPPORT_BLOCKER {
                    v.push(format!(
                        "net {net_id}: staircase {a:?}->{b:?} headroom {head:?} blocked by a solid \
                         [headroom]"
                    ));
                } else if grid.is_wire(hidx) {
                    match grid.net_at_index(hidx) {
                        Some(o) if o == net_id => v.push(format!(
                            "net {net_id}: staircase {a:?}->{b:?} headroom {head:?} cut by own wire \
                             [headroom]"
                        )),
                        Some(o) => v.push(format!(
                            "net {net_id}: staircase {a:?}->{b:?} headroom {head:?} cut by foreign \
                             net {o} wire [headroom]"
                        )),
                        None => {}
                    }
                }
            }
        }
    }
    // recorded headroom claims must remain air (never a wire)
    for c in &path.claims {
        if let Some(cidx) = grid.index(*c) {
            if grid.is_wire(cidx) {
                v.push(format!(
                    "net {net_id}: headroom claim {c:?} is occupied by a wire (owner {:?}) \
                     [headroom]",
                    grid.net_at_index(cidx)
                ));
            }
        }
    }

    // ---- repeater-bypass: no conduction-adjacency straddling a repeater ----
    // Same-net wires conduct on cardinal/staircase contact. If two
    // non-consecutive cells of THIS path touch and a repeater lies between
    // them (by path index), the diode is bypassed: its output feeds back to
    // its input side and the net self-latches high (mult4 net 3).
    if !path.repeaters.is_empty() {
        let rep_idx: Vec<usize> = path
            .repeaters
            .iter()
            .filter_map(|r| cells.iter().position(|c| *c == r.pos))
            .collect();
        let conduct_adjacent = |a: Pos3, b: Pos3| {
            (a.y - b.y).abs() <= 1
                && ((a.x - b.x).abs() + (a.z - b.z).abs()) == 1
        };
        for i in 0..cells.len() {
            for j in (i + 2)..cells.len() {
                // repeater cells do not conduct sideways (alu4 net 37 was a
                // false positive here): only dust-to-dust contact counts
                if !conduct_adjacent(cells[i], cells[j])
                    || rep_idx.contains(&i)
                    || rep_idx.contains(&j)
                {
                    continue;
                }
                if rep_idx.iter().any(|&r| i < r && r <= j) {
                    v.push(format!(
                        "net {net_id}: cells {:?} (idx {i}) and {:?} (idx {j}) touch across a \
                         repeater — diode bypass / self-latch [repeater-bypass]",
                        cells[i], cells[j]
                    ));
                }
            }
        }
    }

    // ---- repeaters: only on straight-flat collinear interior cells ----
    for r in path.repeaters.iter().cloned() {
        let Some(pi) = cells.iter().position(|c| *c == r.pos) else {
            v.push(format!(
                "net {net_id}: planned repeater {:?} is not on the path [repeater]",
                r.pos
            ));
            continue;
        };
        let straight_flat = pi > 0
            && pi + 1 < cells.len()
            && cells[pi - 1].y == cells[pi].y
            && cells[pi + 1].y == cells[pi].y
            && (cells[pi].x - cells[pi - 1].x, cells[pi].z - cells[pi - 1].z)
                == (cells[pi + 1].x - cells[pi].x, cells[pi + 1].z - cells[pi].z);
        if !straight_flat {
            v.push(format!(
                "net {net_id}: repeater {:?} is not on a straight-flat segment [repeater]",
                r.pos
            ));
        }
    }

    v
}

/// Net-level repeater-loop check (ERC.LOOP.1/2, all branches at once): the
/// net's non-repeater cells are split into conduction components (cardinal
/// contact, |dy| <= 1, over every branch); a repeater whose input cell and
/// output cell fall into the same component sits inside a feedback loop and
/// latches the net. Subsumes [repeater-bypass] across branches (audit C1).
fn net_repeater_loops(nid: NetId, paths: &[RoutedPath]) -> Vec<String> {
    let mut reps: Vec<&RepeaterPlacement> = Vec::new();
    for p in paths {
        reps.extend(p.repeaters.iter());
    }
    if reps.is_empty() {
        return Vec::new();
    }
    let rep_cells: HashSet<Pos3> = reps.iter().map(|r| r.pos).collect();
    let mut id: HashMap<Pos3, usize> = HashMap::new();
    for p in paths {
        for c in &p.cells {
            if !rep_cells.contains(c) {
                let n = id.len();
                id.entry(*c).or_insert(n);
            }
        }
    }
    let mut parent: Vec<usize> = (0..id.len()).collect();
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    for (c, &a) in &id {
        for (dx, dz) in [(1, 0), (0, 1), (-1, 0), (0, -1)] {
            for dy in -1..=1 {
                if let Some(&b) = id.get(&Pos3::new(c.x + dx, c.y + dy, c.z + dz)) {
                    let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                    if ra != rb {
                        parent[ra] = rb;
                    }
                }
            }
        }
    }
    let mut v = Vec::new();
    for r in reps {
        let (dx, dz) = match r.facing {
            crate::celllib::Direction::West => (1, 0),
            crate::celllib::Direction::East => (-1, 0),
            crate::celllib::Direction::North => (0, 1),
            crate::celllib::Direction::South => (0, -1),
            _ => (0, 1),
        };
        let inp = Pos3::new(r.pos.x - dx, r.pos.y, r.pos.z - dz);
        let out = Pos3::new(r.pos.x + dx, r.pos.y, r.pos.z + dz);
        if let (Some(&a), Some(&b)) = (id.get(&inp), id.get(&out)) {
            if find(&mut parent, a) == find(&mut parent, b) {
                v.push(format!(
                    "net {nid}: repeater {:?} has its input and output in one conduction                      component — feedback loop / latch [repeater-loop]",
                    r.pos
                ));
            }
        }
    }
    v
}

/// Route-only audit (no occupancy grid read for the geometry): the stored
/// paths of all nets are the wires the exporter will place, so their
/// vertical stacking is checked from the paths themselves. A wire directly on
/// a wire is DRC.SUP.1 (no solid under the upper one) and, between nets,
/// ERC.SHORT.3. The grid-based checks miss it whenever the grid disagrees
/// with the paths, so that disagreement is reported too ([grid-desync]: a
/// path cell whose grid word is not its net's).
fn route_geometry_audit(
    grid: &OccupancyGrid,
    routes: &HashMap<NetId, Vec<RoutedPath>>,
) -> Vec<String> {
    let mut nets: Vec<NetId> = routes.keys().copied().collect();
    nets.sort_unstable();
    let total: usize = routes.values().flat_map(|ps| ps.iter().map(|p| p.cells.len())).sum();
    let mut owner: HashMap<Pos3, NetId> = HashMap::with_capacity(total);
    let mut v = Vec::new();
    for &nid in &nets {
        for p in &routes[&nid] {
            for c in &p.cells {
                if let Some(o) = owner.insert(*c, nid) {
                    if o != nid {
                        v.push(format!(
                            "net {nid}: cell {c:?} is also a wire of net {o} [overlap]"
                        ));
                    }
                }
            }
        }
    }
    for &nid in &nets {
        let mut seen: HashSet<Pos3> = HashSet::new();
        for p in &routes[&nid] {
            for c in &p.cells {
                if !seen.insert(*c) {
                    continue;
                }
                let below = Pos3::new(c.x, c.y - 1, c.z);
                if let Some(&o) = owner.get(&below) {
                    v.push(format!(
                        "net {nid}: wire {c:?} rests on net {o}'s wire at {below:?} [stack]"
                    ));
                }
                if let Some(i) = grid.index(*c) {
                    if grid.net_at_index(i) != Some(nid) {
                        v.push(format!(
                            "net {nid}: path cell {c:?} holds {:?} in the grid [grid-desync]",
                            grid.net_at_index(i).map(|n| n as i64).unwrap_or(grid.occ(i) as i32 as i64)
                        ));
                    }
                }
            }
        }
    }
    v
}

/// `diag.stack_audit` (AGNI_STACK_AUDIT=1): stage-by-stage diagnostic (hard pass end, every
/// accepted sink repair): wires of `nets` resting on any grid wire, and
/// their path cells whose grid word is not theirs.
pub(super) fn stack_audit_on() -> bool {
    static B: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *B.get_or_init(|| crate::config::get().diag.stack_audit)
}

pub(super) fn stack_audit_nets(
    grid: &OccupancyGrid,
    routes: &HashMap<NetId, Vec<RoutedPath>>,
    nets: &[NetId],
) -> Vec<String> {
    let mut v = Vec::new();
    for &nid in nets {
        for (bi, p) in routes.get(&nid).into_iter().flatten().enumerate() {
            for c in &p.cells {
                let Some(i) = grid.index(*c) else { continue };
                if grid.net_at_index(i) != Some(nid) {
                    v.push(format!("net {nid} branch {bi}: path cell {c:?} grid occ {:#x} [grid-desync]", grid.occ(i)));
                }
                for (dy, what) in [(-1, "below"), (1, "above")] {
                    let n = Pos3::new(c.x, c.y + dy, c.z);
                    if let Some(j) = grid.index(n) {
                        if grid.is_wire(j) {
                            v.push(format!("net {nid} branch {bi}: wire {c:?} has a wire {what} at {n:?} (net {:?}) [stack]", grid.net_at_index(j)));
                        }
                    }
                }
            }
        }
    }
    v
}

/// Run the commit-time invariant checker over every path in a routed set.
/// `grid` must be consistent with `routes` (see `check_path_invariants`).
fn validate_routes(
    grid: &OccupancyGrid,
    routes: &HashMap<NetId, Vec<RoutedPath>>,
) -> Vec<String> {
    let mut nets: Vec<NetId> = routes.keys().copied().collect();
    nets.sort_unstable();
    let mut all = route_geometry_audit(grid, routes);
    for nid in nets {
        for p in &routes[&nid] {
            all.extend(check_path_invariants(grid, nid, p));
        }
        all.extend(net_repeater_loops(nid, &routes[&nid]));
        // cross-branch: a repeater is a one-way diode, so any OTHER branch
        // of the net passing through its cell must do so straight along the
        // conduction direction — entering from the side, bending, or
        // stepping vertically there dies at the diode (the adder4 "net 4"
        // break: branch A's straight-flat repeater used as a corner by
        // branch B).
        for (pi, p) in routes[&nid].iter().enumerate() {
            for r in &p.repeaters {
                let cd = match r.facing {
                    crate::celllib::Direction::West => (1, 0),
                    crate::celllib::Direction::East => (-1, 0),
                    crate::celllib::Direction::North => (0, 1),
                    crate::celllib::Direction::South => (0, -1),
                    _ => (0, 1),
                };
                for (qi, q) in routes[&nid].iter().enumerate() {
                    if qi == pi {
                        continue;
                    }
                    for (i, c) in q.cells.iter().enumerate() {
                        if *c != r.pos {
                            continue;
                        }
                        let along = |a: Pos3, b: Pos3| {
                            b.y == a.y && (b.x - a.x, b.z - a.z) == cd
                        };
                        let in_ok = i > 0 && along(q.cells[i - 1], *c);
                        let out_ok = i + 1 < q.cells.len() && along(*c, q.cells[i + 1]);
                        let interior = i > 0 && i + 1 < q.cells.len();
                        if !(interior && in_ok && out_ok) {
                            all.push(format!(
                                "net {nid}: repeater {:?} (branch {pi}) is crossed non-collinearly \
                                 by branch {qi} at index {i} [repeater-crossing]",
                                r.pos
                            ));
                        }
                    }
                }
            }
        }
    }
    all
}

/// Resolve a cell port to its world position plus its electrical model:
/// the minimum arrival strength (input pins) and the true drive strength
/// (output pins).
fn resolve_port<'a>(
    netlist: &Netlist,
    celllib: &'a CellLibrary,
    placement: &Placement,
    cell_id: u32,
    port_name: &str,
) -> Option<(Pos3, &'a crate::celllib::CellPort)> {
    let cell = netlist.cells.iter().find(|c| c.id == cell_id)?;
    let celldef = celllib.get(&cell.cell_type)?;
    let cell_pos = placement.cell_positions.get(&cell_id)?;
    let port = celldef.ports.iter().find(|p| p.name == port_name)?;
    Some((*cell_pos + port.position, port))
}

#[derive(Debug, Clone, Eq, PartialEq)]
struct AstarNode {
    cost: u32,
    heuristic: u32,
    pos: Pos3,
    signal_strength: i8,
    prev_dir: Option<u8>,
    /// vertical component of the move that reached this node (-1/0/+1).
    /// Needed to detect reversing vertical zigzags (intra-path staircase
    /// headroom conflicts) and to know whether a repeater can legally
    /// reset the signal here (only on flat straight-through cells).
    prev_dy: i8,
    /// Some(k) once the in-flight path has placed (assumed) a repeater
    /// upstream: k = how many came-from steps back the LAST repeater cell
    /// sits (1 = parent). Post-repeater cells must never come
    /// conduction-adjacent to cells BEFORE that repeater: same-net adjacency
    /// conducts, and across the diode it feeds the output back into the
    /// input — a permanent self-latch (mult4 net 3 stuck at 15, lever off).
    /// Cells at or after the repeater are same-potential and safe.
    rep_dist: Option<u16>,
    /// Number of consecutive FLAT (dy == 0) moves ending at this node,
    /// saturating. When >= RECENT_LOOKBACK every ancestor inside the
    /// lookback window sits at this node's y-level (or the walk hits a
    /// seed first), so for a flat candidate move the intra-path staircase
    /// checks can never match — the whole ancestor rebuild + scan is
    /// skipped, which removes the dominant per-pop constant on long flat
    /// corridors. Seeds start at RECENT_LOOKBACK: they have no ancestors,
    /// so every scan over their (empty) window is vacuously false.
    flat_run: u16,
    /// Strength band of this state at `pos` (Lever A). 0 for every non-flagged
    /// cell (single-state, flat scratch); 1..=BAND_K for flagged pin-funnel
    /// cells, where a stronger arrival gets its own competing state.
    band: u8,
    /// Steps from the most recent repeater site on this path (a
    /// straight-flat, non-tree cell -- the set plan_repeaters may use) to
    /// `pos`, saturating; 255 = none. A sink reached below its minimum is
    /// still buildable if 15 - sf_back >= sink_min (AGNI_SINK_BOOST): the
    /// sink-aware planner puts its last repeater there.
    sf_back: u8,
    /// Repeater stage of the in-flight branch at `pos` (see `TreeReps`):
    /// the seed's committed stage, or STAGE_FRESH once the search placed a
    /// repeater. Own tree cells of another stage are off-limits (ERC.LOOP.2).
    stage: u32,
}

impl Ord for AstarNode {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        Reverse(self.cost + self.heuristic).cmp(&Reverse(other.cost + other.heuristic))
    }
}

impl PartialOrd for AstarNode {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

thread_local! {
    /// Set around a full-state retry attempt (change 4b).
    static FULL_STATE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Sinks route_net must route first (failed-sinks-first retry, change 4a).
    static SINK_FIRST: std::cell::RefCell<Option<HashSet<Pos3>>> =
        const { std::cell::RefCell::new(None) };
    /// diagnostic: max (strength+1) at which the sink cell was reached but
    /// strength-pruned during the current attempt (0 = never reached & pruned)
    static DIAG_SINK_REACHED: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
    /// diagnostic: sink cell was reached with adequate strength this attempt
    static DIAG_SINK_ROUTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// diagnostic (fast-loop only): kind of the last route_net_astar failure.
    /// 0 = exhausted & sink never reached, 1 = exhausted after sink was reached
    /// but strength-pruned, 2 = iteration cap hit. Read by route_net when
    /// AGNI_FAIL_DIAG capture is on.
    static DIAG_LAST_FAIL: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    /// diagnostic (fast-loop only): when Some, route_net records a SinkFail
    /// for every sink it could not route. Enabled by AGNI_FAIL_DIAG.
    static DIAG_FAILS: std::cell::RefCell<Option<Vec<SinkFail>>> =
        const { std::cell::RefCell::new(None) };
}

/// A single unroutable (net, sink) pair captured during the hard pass when
/// AGNI_FAIL_DIAG is set. Aggregated per-net into the failure dump.
#[derive(Clone, Copy)]
struct SinkFail {
    net_id: NetId,
    sink: Pos3,
    sink_min: i32,
    /// "pocket" (reverse-reachability sealed), "unreached" (exhausted, sink
    /// never popped), "strength" (reached but pruned below sink_min),
    /// "itercap" (search budget exhausted)
    reason: &'static str,
    /// strength at which the sink was reached (only meaningful for "strength")
    reached_strength: i32,
}

thread_local! {
    /// Search work done by this thread (A* and guide pops): the deterministic
    /// clock of the repair stage.
    static SEARCH_POPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn search_pops() -> u64 {
    SEARCH_POPS.with(|c| c.get())
}

fn add_search_pops(n: u64) {
    SEARCH_POPS.with(|c| c.set(c.get() + n));
}

fn manhattan(a: &Pos3, b: &Pos3) -> u32 {
    ((a.x - b.x).abs() + (a.y - b.y).abs() + (a.z - b.z).abs()) as u32
}

/// Weighted A* heuristic (x1.5). Inadmissible on purpose: paths may be a
/// few percent longer, but exploration on detoured routes collapses from
/// ellipse-flooding to a corridor — the difference between routing 12k
/// nets in minutes vs hitting iteration caps.
fn weighted_h(a: &Pos3, b: &Pos3, climb: Option<u32>) -> u32 {
    match climb {
        // stacked layers: a level is one staircase step, which is also one horizontal
        // move, plus the via penalty. Without it a connection one layer up floods every
        // flat cell within 2.5 x 12 of its start before the search commits to the climb.
        Some(via) => {
            let h = ((a.x - b.x).abs() + (a.z - b.z).abs()) as u32;
            let v = (a.y - b.y).unsigned_abs();
            h.max(v) * 3 / 2 + via * v
        }
        None => manhattan(a, b) * 3 / 2,
    }
}

/// `route.climb_h`: heuristics count a level as a staircase step.
fn climb_h_on() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| {
        let c = crate::config::get();
        c.route.climb_h.unwrap_or(c.place.layers > 2)
    })
}

/// Does the connection a - b change layer under `route.climb_h`? Only then
/// do the heuristics count the climb: inside one layer the flat heuristic is
/// kept, as in 2D. With the climb term on every connection the search stopped
/// hopping over local obstacles through the upper levels and the hard pass
/// failed twice as many nets (pico_soc_rf, 4 layers: 12 -> 28).
fn climbs(a: &Pos3, b: &Pos3) -> bool {
    let layer = |y: i32| (y + 4).div_euclid(crate::placer::TIER_PITCH);
    climb_h_on() && layer(a.y) != layer(b.y)
}

/// The via penalty for `weighted_h` on a connection that changes layer, or
/// None (flat heuristic).
fn climb_h(config: &RouterConfig, a: &Pos3, b: &Pos3) -> Option<u32> {
    climbs(a, b).then_some(config.via_penalty)
}




#[allow(clippy::too_many_arguments)]
/// Fast negative filter for the hard pass on large designs: reverse
/// reachability flood from `sink` under the direction-symmetric physical
/// rules (hard passability + staircase headroom), optimistically ignoring
/// the direction- and path-dependent rules (strength, intra-path guards,
/// lever/corridor gates). Every forward path INTO the sink must traverse
/// this superset in reverse, so if the flood cannot leave a small ball
/// around the sink (nor touch one of the net's own committed wires), NO
/// forward route exists and the expensive window exhaustions can be
/// skipped outright. Measured on picorv32, sealed sinks (standing pin
/// claims of unrouted neighbors) are the dominant hard-pass failure mode.
fn sink_pocket_sealed<G: GridView>(
    grid: &mut G,
    astar: &mut AstarScratch,
    net_id: NetId,
    sink: Pos3,
) -> bool {
    const POCKET_RADIUS: i32 = 7;
    // flood nodes reach radius POCKET_RADIUS+1; passability reads one more
    grid.note_read_rect(
        sink.x - POCKET_RADIUS - 2,
        sink.x + POCKET_RADIUS + 2,
        sink.z - POCKET_RADIUS - 2,
        sink.z + POCKET_RADIUS + 2,
    );
    let epoch = astar.begin_epoch();
    let mut stack: Vec<Pos3> = Vec::with_capacity(64);

    // the pin is only enterable from due north (dz == +1 move), so the
    // reverse flood starts on the three north neighbors
    for dy in -1..=1 {
        let n = Pos3::new(sink.x, sink.y + dy, sink.z - 1);
        if grid
            .passability(&n, net_id, 0, false, None)
            .is_some()
        {
            if let Some(idx) = grid.index(n) {
                if !astar.is_closed(idx, epoch) {
                    astar.close(idx, epoch);
                    stack.push(n);
                }
            }
        }
    }

    while let Some(p) = stack.pop() {
        if (p.x - sink.x).abs() > POCKET_RADIUS || (p.z - sink.z).abs() > POCKET_RADIUS {
            return false; // escaped the ball — pocket is open
        }
        if let Some(idx) = grid.index(p) {
            // reached the net's own committed tree: connectable in-ball
            if grid.is_wire(idx) && grid.net_at_index(idx) == Some(net_id) {
                return false;
            }
        }
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
            (1, 1, 0),
            (-1, 1, 0),
            (0, 1, 1),
            (0, 1, -1),
            (1, -1, 0),
            (-1, -1, 0),
            (0, -1, 1),
            (0, -1, -1),
        ] {
            let next = Pos3::new(p.x + dx, p.y + dy, p.z + dz);
            let Some(idx) = grid.index(next) else { continue };
            if astar.is_closed(idx, epoch) {
                continue;
            }
            if grid
                .passability(&next, net_id, 0, false, None)
                .is_none()
            {
                continue;
            }
            // staircase headroom (direction-symmetric)
            if dy != 0 {
                let lower = if dy > 0 { p } else { next };
                let head = Pos3::new(lower.x, lower.y + 1, lower.z);
                match grid.index(head) {
                    Some(hidx) => {
                        if grid.occ(hidx) == CELL_BLOCKER
                            || grid.occ(hidx) == SUPPORT_BLOCKER
                            || matches!(grid.net_at_index(hidx), Some(o) if o != net_id)
                            || matches!(grid.net_at_index(hidx), Some(o) if o == net_id
                                && !grid.claimed(hidx))
                        {
                            continue;
                        }
                    }
                    None => continue,
                }
            }
            astar.close(idx, epoch);
            stack.push(next);
        }
    }

    true // flood exhausted inside the ball: sink is sealed
}

/// Research diagnostic: the reverse flood of `sink_pocket_sealed` with a
/// caller-chosen radius. Returns (0 sealed | 1 reached own tree | 2 escaped
/// the ball, cells flooded).
fn diag_sink_flood<G: GridView>(
    grid: &mut G,
    astar: &mut AstarScratch,
    net_id: NetId,
    sink: Pos3,
    radius: i32,
) -> (u8, usize) {
    grid.note_read_rect(sink.x - radius - 2, sink.x + radius + 2, sink.z - radius - 2, sink.z + radius + 2);
    let epoch = astar.begin_epoch();
    let mut stack: Vec<Pos3> = Vec::new();
    let mut n = 0usize;
    for dy in -1..=1 {
        let p = Pos3::new(sink.x, sink.y + dy, sink.z - 1);
        if grid.passability(&p, net_id, 0, false, None).is_some() {
            if let Some(idx) = grid.index(p) {
                if !astar.is_closed(idx, epoch) {
                    astar.close(idx, epoch);
                    stack.push(p);
                }
            }
        }
    }
    while let Some(p) = stack.pop() {
        n += 1;
        if (p.x - sink.x).abs() > radius || (p.z - sink.z).abs() > radius {
            return (2, n);
        }
        if let Some(idx) = grid.index(p) {
            if grid.is_wire(idx) && grid.net_at_index(idx) == Some(net_id) {
                return (1, n);
            }
        }
        for (dx, dy, dz) in [
            (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1),
            (1, 1, 0), (-1, 1, 0), (0, 1, 1), (0, 1, -1),
            (1, -1, 0), (-1, -1, 0), (0, -1, 1), (0, -1, -1),
        ] {
            let next = Pos3::new(p.x + dx, p.y + dy, p.z + dz);
            let Some(idx) = grid.index(next) else { continue };
            if astar.is_closed(idx, epoch) {
                continue;
            }
            if grid.passability(&next, net_id, 0, false, None).is_none() {
                continue;
            }
            if dy != 0 {
                let lower = if dy > 0 { p } else { next };
                let head = Pos3::new(lower.x, lower.y + 1, lower.z);
                match grid.index(head) {
                    Some(hidx) => {
                        if grid.occ(hidx) == CELL_BLOCKER
                            || grid.occ(hidx) == SUPPORT_BLOCKER
                            || grid.net_at_index(hidx).is_some_and(|o| o != net_id)
                            || (grid.net_at_index(hidx) == Some(net_id) && !grid.claimed(hidx))
                        {
                            continue;
                        }
                    }
                    None => continue,
                }
            }
            astar.close(idx, epoch);
            stack.push(next);
        }
    }
    (0, n)
}

fn route_net_astar<G: GridView>(
    grid: &mut G,
    astar: &mut AstarScratch,
    net_id: NetId,
    seeds: &[Pos3],
    strength_at: &HashMap<Pos3, i32>,
    tree_rep_dirs: &TreeReps,
    sink: Pos3,
    sink_min: i32,
    config: &RouterConfig,
    soft_penalty: Option<u32>,
    bounded_fallback: bool,
) -> Option<(RoutedPath, HashSet<NetId>)> {
    // anchor the search window on the tree cell nearest the sink
    let nearest = seeds
        .iter()
        .copied()
        .min_by_key(|s| manhattan(s, &sink))?;

    // Soft (negotiation) routing runs thousands of times; the full-window
    // (None) flood over the whole grid is by far the most expensive attempt
    // and almost never succeeds where the bounded windows failed (soft mode
    // already lets a path cross foreign wires within the window). Restrict
    // negotiation to bounded windows so a requeue is cheap; the hard pass
    // still gets the full-grid fallback for genuinely long routes.
    let margins: &[Option<i32>] = if soft_penalty.is_some() {
        &[Some(WINDOW_MARGIN_SMALL), Some(WINDOW_MARGIN_LARGE)]
    } else if bounded_fallback {
        // Large design: no full-grid fallback. Measured on picorv32, every
        // hard-pass failure is a SHORT net whose sink is locally sealed
        // (standing pin claims) or strength-pruned at arrival — local pin
        // geometry that no window size fixes; each full-grid attempt just
        // burned ~6s flooding 47M nodes to the iteration cap. Negotiation
        // (claim release + eviction) is the mechanism that resolves these.
        &[Some(WINDOW_MARGIN_SMALL), Some(WINDOW_MARGIN_LARGE)]
    } else {
        &[Some(WINDOW_MARGIN_SMALL), Some(WINDOW_MARGIN_LARGE), None]
    };

    let mut last_fail = FailReason::Exhausted(0, false);
    DIAG_SINK_REACHED.with(|c| c.set(0));
    DIAG_SINK_ROUTED.with(|c| c.set(false));

    // Two-level search (AGNI_TUBE): a rule-free guide from the sink to the
    // tree, then the unchanged detailed search confined to a tile tube around
    // it (dilation d, then 3d), then the ordinary window ladder below.
    let tc = tube_cfg();
    // the guide's tube (widest rung) and window, reused by the full-state retry
    let mut retry_tube: Option<(TileMask, SearchWindow, Pos3)> = None;
    let mut guide_sealed = false;
    // a macro body inside the stack in the way (a connection from over it to
    // under it, or along its side): guide + tube whatever the distance, in a
    // window that goes round the body
    let round_body = !grid.base().bodies.is_empty()
        && SearchWindow::between(nearest, sink, WINDOW_MARGIN_SMALL, grid.base().bounds).meets_body(&grid.base().bodies);
    if tc.on
        && soft_penalty.is_none()
        && bounded_fallback
        && (manhattan(&nearest, &sink) >= tc.min_dist || round_body)
    {
        let bounds = grid.base().bounds;
        let limit = SearchWindow::between(nearest, sink, WINDOW_MARGIN_LARGE, bounds);
        let mut budget = 64 * manhattan(&nearest, &sink) as usize + 50_000;
        let limit = if grid.base().bodies.is_empty() {
            limit
        } else {
            budget += limit.body_budget(&grid.base().bodies);
            limit.around_bodies(&grid.base().bodies, bounds)
        };
        match guide_path(
            grid,
            astar,
            net_id,
            sink,
            nearest,
            strength_at,
            tree_rep_dirs,
            limit,
            budget,
            config.via_penalty,
            None,
        ) {
            Guide::Sealed => {
                // no tree cell reaches the sink inside the largest window
                // the hard pass would try: every detailed attempt would
                // exhaust. Record as a sealed pocket.
                guide_sealed = true;
            }
            Guide::Budget => {}
            Guide::Found(gpath) => {
                let start = gpath[0];
                let (mut x0, mut x1, mut z0, mut z1) = (start.x, start.x, start.z, start.z);
                for p in &gpath {
                    x0 = x0.min(p.x);
                    x1 = x1.max(p.x);
                    z0 = z0.min(p.z);
                    z1 = z1.max(p.z);
                }
                let pad = tc.tile * (3 * tc.dilate + 1);
                let (min_y, max_y) = confine_y(start.y, sink.y, bounds.y0, bounds.max_y());
                let window = SearchWindow {
                    min_x: (x0 - pad).max(bounds.x0),
                    max_x: (x1 + pad).min(bounds.max_x()),
                    min_y,
                    max_y,
                    min_z: (z0 - pad).max(bounds.z0),
                    max_z: (z1 + pad).min(bounds.max_z()),
                };
                for d in [tc.dilate, 3 * tc.dilate] {
                    let mask = TileMask::around_path(bounds, tc.tile, &gpath, d);
                    if prof::on() {
                        prof::add(&prof::TUBE_ATT, 1);
                    }
                    let p0 = prof::POPS.load(std::sync::atomic::Ordering::Relaxed);
                    let r = route_net_astar_attempt(
                        grid,
                        astar,
                        net_id,
                        seeds,
                        strength_at,
                        tree_rep_dirs,
                        start,
                        sink,
                        sink_min,
                        config,
                        window,
                        soft_penalty,
                        bounded_fallback,
                        Some(&mask),
                    );
                    if prof::on() {
                        prof::add(
                            &prof::TUBE_POPS,
                            prof::POPS.load(std::sync::atomic::Ordering::Relaxed) - p0,
                        );
                    }
                    match r {
                        Ok(result) => {
                            if prof::on() {
                                prof::add(&prof::TUBE_OK, 1);
                            }
                            return Some(result);
                        }
                        Err(reason) => last_fail = reason,
                    }
                }
                retry_tube = Some((
                    TileMask::around_path(bounds, tc.tile, &gpath, 3 * tc.dilate),
                    window,
                    start,
                ));
            }
        }
    }
    if guide_sealed {
        DIAG_LAST_FAIL.with(|c| c.set(3));
        return None;
    }

    for &margin in margins {
        let window = match margin {
            Some(margin) => SearchWindow::between(nearest, sink, margin, grid.base().bounds),
            None => SearchWindow::full(grid.base().bounds),
        };

        match route_net_astar_attempt(
            grid,
            astar,
            net_id,
            seeds,
            strength_at,
            tree_rep_dirs,
            nearest,
            sink,
            sink_min,
            config,
            window,
            soft_penalty,
            bounded_fallback,
            None,
        ) {
            Ok(result) => return Some(result),
            Err(reason) => {
                last_fail = reason;
                if bounded_fallback {
                    // Exhausted without ever reaching a growable window
                    // edge: the reachable set is strictly interior, so every
                    // larger window explores the identical set — stop
                    // escalating. Gated to large designs so the small-design
                    // suite's search trajectory stays bit-identical.
                    if let FailReason::Exhausted(_, false) = reason {
                        break;
                    }
                    // Hard pass, sink REACHED but pruned below its pin
                    // minimum: the binding constraint is the pin-local
                    // boost geometry (no straight-flat repeater site on any
                    // arriving approach), which a wider window does not
                    // change — negotiation's eviction + reactive corridors
                    // are the mechanism that fixes it. Skip the escalation.
                    if soft_penalty.is_none()
                        && matches!(reason, FailReason::Exhausted(..))
                        && DIAG_SINK_REACHED.with(|c| c.get()) > 0
                    {
                        break;
                    }
                    // Hard pass hit the length-proportional budget: a
                    // larger window with the same budget explores the same
                    // heuristic tube first — escalation is pointless.
                    if soft_penalty.is_none() && matches!(reason, FailReason::IterCap(_)) {
                        break;
                    }
                }
            }
        }
    }

    // Full-state retry (change 4b): the ordinary search keeps one state per
    // cell outside the pin funnel, so the first arrival at a cell fixes its
    // strength and direction and can prune the only legal continuation.
    if full_state_retry()
        && soft_penalty.is_none()
        && bounded_fallback
    {
        let (tube, window, start) = match &retry_tube {
            Some((m, w, st)) => (Some(m), *w, *st),
            None => (
                None,
                SearchWindow::between(nearest, sink, WINDOW_MARGIN_SMALL, grid.base().bounds),
                nearest,
            ),
        };
        prof::add(&prof::FULL_RUNS, 1);
        FULL_STATE.with(|c| c.set(true));
        let r = route_net_astar_attempt(
            grid,
            astar,
            net_id,
            seeds,
            strength_at,
            tree_rep_dirs,
            start,
            sink,
            sink_min,
            config,
            window,
            soft_penalty,
            bounded_fallback,
            tube,
        );
        FULL_STATE.with(|c| c.set(false));
        match r {
            Ok(result) => {
                prof::add(&prof::FULL_OK, 1);
                return Some(result);
            }
            Err(FailReason::IterCap(_)) => prof::add(&prof::FULL_CAP, 1),
            Err(_) => {}
        }
    }

    let reached = DIAG_SINK_REACHED.with(|c| c.get());
    // classify for the fast-loop failure dump
    DIAG_LAST_FAIL.with(|c| {
        c.set(match last_fail {
            FailReason::IterCap(_) => 2,
            FailReason::Exhausted(..) if reached > 0 => 1,
            FailReason::Exhausted(..) => 0,
        })
    });
    log::debug!(
        "net {}: full-window failure was {:?} (nearest seed {:?} -> sink {:?} min {}, soft={:?}) \
         sink_strength_pruned_at={} (0=never reached)",
        net_id,
        last_fail,
        nearest,
        sink,
        sink_min,
        soft_penalty,
        reached.saturating_sub(1).max(-1),
    );
    None
}

#[derive(Debug, Clone, Copy)]
enum FailReason {
    /// open list emptied — endpoint is walled off. The bool records
    /// whether any reachable node sat on a growable window edge; when
    /// false, enlarging the window provably cannot change the outcome.
    Exhausted(u32, bool),
    /// iteration cap hit — search budget too small for this window
    IterCap(u32),
}

#[allow(clippy::too_many_arguments)]
/// Walk up to RECENT_LOOKBACK ancestors of `current_idx` along came_from,
/// collecting the path cells and the headroom claims their y-steps
/// generated. Extracted so the A* expansion can rebuild the window lazily
/// (most pops never need it — see AstarNode::flat_run).
fn rebuild_recent_window<G: GridView>(
    grid: &G,
    astar: &AstarScratch,
    band: &BandCtx,
    current_idx: usize,
    current_band: u8,
    recent_cells: &mut Vec<Pos3>,
    recent_claims: &mut Vec<Pos3>,
) {
    recent_cells.clear();
    recent_claims.clear();
    let mut idx = current_idx as u32;
    let mut bnd = current_band;
    let mut child: Option<Pos3> = None;
    let mut steps = 0usize;
    loop {
        let p = grid.pos_from_index(idx);
        if let Some(newer) = child {
            // path step older(p) -> newer(child)
            if newer.y > p.y {
                recent_claims.push(Pos3::new(p.x, p.y + 1, p.z));
            } else if newer.y < p.y {
                recent_claims.push(Pos3::new(newer.x, newer.y + 1, newer.z));
            }
        }
        recent_cells.push(p);
        // Band-aware ancestor walk: near a corridor sink the path runs through
        // flagged (banded) cells whose predecessor lives in BandCtx, not the
        // flat came_from. When banding is inactive every band is 0 and this is
        // exactly the old came_from walk.
        let (parent, parent_band) = band.parent(astar, idx, bnd);
        if parent == idx || steps >= RECENT_LOOKBACK {
            break;
        }
        child = Some(p);
        idx = parent;
        bnd = parent_band;
        steps += 1;
    }
}

fn route_net_astar_attempt<G: GridView>(
    grid: &mut G,
    astar: &mut AstarScratch,
    net_id: NetId,
    seeds: &[Pos3],
    strength_at: &HashMap<Pos3, i32>,
    tree_rep_dirs: &TreeReps,
    nearest_seed: Pos3,
    sink: Pos3,
    sink_min: i32,
    config: &RouterConfig,
    window: SearchWindow,
    soft_penalty: Option<u32>,
    bounded_fallback: bool,
    tube: Option<&TileMask>,
) -> Result<(RoutedPath, HashSet<NetId>), FailReason> {
    if !prof::on() {
        return route_net_astar_attempt_inner(
            grid, astar, net_id, seeds, strength_at, tree_rep_dirs, nearest_seed, sink,
            sink_min, config, window, soft_penalty, bounded_fallback, tube,
        );
    }
    let t = std::time::Instant::now();
    let r = route_net_astar_attempt_inner(
        grid, astar, net_id, seeds, strength_at, tree_rep_dirs, nearest_seed, sink,
        sink_min, config, window, soft_penalty, bounded_fallback, tube,
    );
    prof::add(&prof::ATTEMPT_NS, t.elapsed().as_nanos() as u64);
    prof::add(&prof::ATTEMPTS, 1);
    r
}

#[allow(clippy::too_many_arguments)]
fn route_net_astar_attempt_inner<G: GridView>(
    grid: &mut G,
    astar: &mut AstarScratch,
    net_id: NetId,
    seeds: &[Pos3],
    strength_at: &HashMap<Pos3, i32>,
    tree_rep_dirs: &TreeReps,
    nearest_seed: Pos3,
    sink: Pos3,
    sink_min: i32,
    config: &RouterConfig,
    window: SearchWindow,
    soft_penalty: Option<u32>,
    bounded_fallback: bool,
    tube: Option<&TileMask>,
) -> Result<(RoutedPath, HashSet<NetId>), FailReason> {
    // NOTE: a length-proportional hard-pass budget (200x(L+32)) was tried
    // here to kill failed-net window exhaustions; it cut the hard pass 2.2x
    // but false-capped a huge share of genuine successes (picorv32's
    // claim-dense grid makes even successful searches explore ~1000 pops
    // per path cell), tripling the negotiation load. Reverted — exhaustion
    // is the price of a sound hard pass.
    // AGNI_MAX_ITER=<n> overrides the per-search pop budget (diagnostics:
    // picorv32's long top-stratum nets fail mostly on "itercap").
    let iter_cap = max_iter_override().unwrap_or_else(|| {
        if bounded_fallback && soft_penalty.is_none() && cap_mode_window() {
            let vol = match tube {
                Some(t) => t.cells(window.max_y as usize - window.min_y as usize + 1),
                None => {
                    (window.max_x - window.min_x + 1) as usize
                        * (window.max_y - window.min_y + 1) as usize
                        * (window.max_z - window.min_z + 1) as usize
                }
            };
            vol.saturating_mul(cap_mult())
                .clamp(config.max_iterations, WINDOW_CAP_MAX.max(config.max_iterations))
        } else {
            config.max_iterations
        }
    });
    let iter_cap = if FULL_STATE.with(|c| c.get()) { iter_cap.min(full_state_pops()) } else { iter_cap };
    let sink_boost = bounded_fallback && sink_boost_enabled();
    let climb = climb_h(config, &nearest_seed, &sink);
    let strip = grid.base().strip_ctx(sink, nearest_seed);
    // analog nets: no repeater anywhere, so no sink boost either
    let analog = grid.base().analog_nets.contains(&net_id);
    let mut open = BinaryHeap::new();
    // every grid read of this search stays within the window plus a
    // 1-cell neighbor margin (passability / headroom / support reads); a tube
    // search stays within its tiles plus that margin (one tile of dilation)
    match tube {
        Some(t) if grid.tile_reads() => grid.note_read_tiles(t.dilated(1)),
        _ => grid.note_read_rect(
            window.min_x - 1,
            window.max_x + 1,
            window.min_z - 1,
            window.max_z + 1,
        ),
    }
    let epoch = astar.begin_epoch();
    let Some(sink_idx) = grid.index(sink) else {
        return Err(FailReason::Exhausted(0, false));
    };

    // Lever A: strength-banded states around a corridor sink's pin funnel.
    // Active only when THIS sink is a reserved corridor sink (=> negotiation of
    // a failed net on a >2000-cell design) and AGNI_BAND != 0. The corridor
    // landing (z-2, the northernmost reserved-clear approach cell) anchors the
    // Chebyshev r<=2 banding ball.
    // Every hard-pass sink is banded (default; AGNI_HARD_BAND=0 disables): forensics showed 98.6%
    // of hard-pass failures have a legal, strength-feasible path that the
    // one-state-per-cell search prunes in the pin funnel (replica: 889 -> 48).
    let full_state = FULL_STATE.with(|c| c.get());
    let mut band = BandCtx::new(
        full_state
            || (band_enabled()
                && (hard_band_forced() || grid.base().corridor_sinks.contains(&sink))),
        Pos3::new(sink.x, sink.y, sink.z - 2),
    );
    band.full = full_state;

    // seed from every tree cell inside the window (cost 0, came_from = self);
    // the nearest seed is always included so the search can never start empty
    let mut push_seed = |seed: Pos3,
                         open: &mut BinaryHeap<AstarNode>,
                         astar: &mut AstarScratch,
                         band: &mut BandCtx| {
        if let Some(idx) = grid.index(seed) {
            let s = strength_at.get(&seed).copied().unwrap_or(PIN_STRENGTH);
            let seed_band = band.band_of(seed, s, None, 0);
            if band.cost(astar, idx as u32, seed_band, epoch) != 0 {
                // seed points at itself (parent_cell == idx) with its own band,
                // so reconstruction stops here
                band.set(astar, idx as u32, seed_band, 0, idx as u32, seed_band, epoch);
                open.push(AstarNode {
                    cost: 0,
                    heuristic: weighted_h(&seed, &sink, climb),
                    pos: seed,
                    // true strength at this tree cell, not an assumed
                    // fresh 15 — branch points may carry far less
                    signal_strength: s as i8,
                    prev_dir: None,
                    prev_dy: 0,
                    rep_dist: None,
                    flat_run: RECENT_LOOKBACK as u16,
                    band: seed_band,
                    sf_back: u8::MAX,
                    stage: tree_rep_dirs.stage_of(&seed),
                });
            }
        }
    };
    for &seed in seeds {
        if window.contains(seed) && tube.is_none_or(|t| t.contains_xz(seed.x, seed.z)) {
            push_seed(seed, &mut open, astar, &mut band);
        }
    }
    push_seed(nearest_seed, &mut open, astar, &mut band);

    let mut iterations: u32 = 0;
    let mut recent_cells: Vec<Pos3> = Vec::with_capacity(RECENT_LOOKBACK + 1);
    let mut recent_claims: Vec<Pos3> = Vec::with_capacity(RECENT_LOOKBACK + 1);

    let mut touched_growable_edge = false;
    let prof_on = prof::on();
    let win_vol: u64 = (window.max_x - window.min_x + 1) as u64
        * (window.max_y - window.min_y + 1) as u64
        * (window.max_z - window.min_z + 1) as u64;
    let h0 = manhattan(&nearest_seed, &sink) as u64;
    while let Some(current) = open.pop() {
        iterations += 1;
        if prof_on {
            prof::add(&prof::POPS, 1);
            let yi = (current.pos.y - grid.base().bounds.y0).clamp(0, 31) as usize;
            prof::add(&prof::POPS_BY_Y[yi], 1);
        }
        if iterations as usize > iter_cap {
            if prof_on {
                prof::add(&prof::F_CAP_ATT, 1);
                prof::add(&prof::F_CAP_POPS, iterations as u64);
                prof::add(&prof::F_WIN, win_vol);
            }
            add_search_pops(iterations as u64);
            return Err(FailReason::IterCap(iterations));
        }
        if !touched_growable_edge && window.on_growable_boundary(current.pos, grid.base().bounds) {
            touched_growable_edge = true;
        }

        let Some(current_idx) = grid.index(current.pos) else {
            continue;
        };
        let current_idx_u = current_idx as u32;
        // inadmissible heuristic ⇒ a node may resurface after being popped;
        // freeze it so its came_from (and thus the strength model) is stable
        if band.is_closed(astar, current_idx_u, current.band, epoch) {
            continue;
        }
        band.close(astar, current_idx_u, current.band, epoch);

        if current.pos == sink {
            let mut path = vec![sink];
            let mut idx = sink_idx as u32;
            let mut bnd = current.band;
            // seeds point at themselves — that's where the walk stops. Follow
            // the band-aware predecessor chain (a flagged cell's parent lives
            // in BandCtx, keyed by band, not the flat came_from).
            loop {
                let (parent, parent_band) = band.parent(astar, idx, bnd);
                if parent == idx {
                    break;
                }
                idx = parent;
                bnd = parent_band;
                path.push(grid.pos_from_index(idx));
            }
            path.reverse();

            // Soundness backstop for the banded (Lever A) reconstruction: the
            // suite never activates banding (no corridor sinks on <2000-cell
            // designs), so this new predecessor chain has no gate-level sim to
            // catch a bad walk. Verify the reconstructed path is physically
            // contiguous — every step is one of the 12 legal moves (a single
            // cardinal in x/z with dy in -1..=1). A non-contiguous step means a
            // came_from/band desync; fail the attempt rather than commit a
            // broken route counted as "routed". Never fires for correct code
            // and is gated to banded attempts, so the hard pass is untouched.
            if band.active {
                let bad = path.windows(2).any(|w| {
                    let (a, b) = (w[0], w[1]);
                    let horiz = (b.x - a.x).abs() + (b.z - a.z).abs();
                    let dy = (b.y - a.y).abs();
                    !(horiz == 1 && dy <= 1)
                });
                if bad {
                    add_search_pops(iterations as u64);
                    log::warn!(
                        "net {}: banded reconstruction produced a non-contiguous path — failing attempt",
                        net_id
                    );
                    return Err(FailReason::Exhausted(iterations, touched_growable_edge));
                }
            }

            // Electrical acceptance: the commit-time repeater plan (same
            // start strength and tree context as commit_branch) must deliver
            // >= sink_min at the pin. A starved plan used to be committed with
            // a warning (under-powered sink); it is now a rejected arrival and
            // the search continues (another strength band may still arrive).
            // A boosted arrival (below sink_min in the search model) also
            // must not touch its own cells across a planned repeater
            // (repeater-bypass rule), which the search only checked against
            // its own s <= 4 repeater sites.
            {
                let start = strength_at.get(&path[0]).copied().unwrap_or(PIN_STRENGTH);
                let tree_cells: HashSet<Pos3> =
                    path.iter().copied().filter(|c| strength_at.contains_key(c)).collect();
                let (reps, starved) = plan_repeaters_checked(&path, start, sink_min, &tree_cells);
                let boosted = (current.signal_strength as i32) < sink_min;
                // bypass checks run on EVERY arrival (audit C2): the search
                // guarded only its own repeater sites, not the real plan
                if starved
                    || (analog && !reps.is_empty())
                    || path_bypasses_repeater(&path, &reps)
                    || path_bypasses_tree(grid, net_id, tree_rep_dirs, &path, &reps)
                {
                    if starved {
                        prof::add(&prof::STARVE_REJ, 1);
                    } else {
                        prof::add(&prof::BOOST_REJ, 1);
                    }
                    DIAG_SINK_REACHED.with(|c| {
                        c.set(c.get().max((current.signal_strength as i32).max(0) + 1))
                    });
                    continue;
                }
                if boosted {
                    prof::add(&prof::BOOST_ACC, 1);
                }
            }

            // staircase headroom claims: for each y-step, the cell above
            // the lower wire must stay clear or the diagonal is cut
            let mut claims: Vec<Pos3> = Vec::new();
            for pair in path.windows(2) {
                let (a, b) = (pair[0], pair[1]);
                if b.y > a.y {
                    claims.push(Pos3::new(a.x, a.y + 1, a.z));
                } else if b.y < a.y {
                    claims.push(Pos3::new(b.x, b.y + 1, b.z));
                }
            }

            // Diagnostic backstop for the intra-path staircase conflict: a
            // path cell needs a solid support directly below it, but a
            // headroom claim from one of this path's own y-steps must stay
            // air. The expansion-time forbid below steers A* clear of this,
            // so a residual here means the lookback window was too small —
            // log it (the exporter still drops the offending support) rather
            // than fail the net, which would break gate-level routing.
            #[cfg(debug_assertions)]
            {
                let path_set: HashSet<Pos3> = path.iter().copied().collect();
                let claim_set: HashSet<Pos3> = claims.iter().copied().collect();
                let conflict = path
                    .iter()
                    .any(|p| claim_set.contains(&Pos3::new(p.x, p.y - 1, p.z)))
                    || claims.iter().any(|c| path_set.contains(c));
                if conflict {
                    log::warn!(
                        "net {}: residual intra-path staircase conflict escaped the lookback window",
                        net_id
                    );
                }
            }

            // commit: victims are foreign nets on the path, below it
            // (support conflicts), in its isolation neighborhood, or on
            // headroom cells — all of them physically short or break the
            // route unless evicted (soft mode only; hard mode never
            // admits such cells).
            let mut victims: HashSet<NetId> = HashSet::new();
            let mut collect_victim = |pos: Pos3, grid: &G| {
                if let Some(idx) = grid.index(pos) {
                    if let Some(other) = grid.net_at_index(idx) {
                        if other != net_id {
                            victims.insert(other);
                        }
                    }
                }
            };
            for p in &path {
                collect_victim(*p, grid);
                collect_victim(Pos3::new(p.x, p.y - 1, p.z), grid);
                collect_victim(Pos3::new(p.x, p.y + 1, p.z), grid);
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    for dy in -1..=1 {
                        collect_victim(Pos3::new(p.x + dx, p.y + dy, p.z + dz), grid);
                    }
                }
            }
            for c in &claims {
                collect_victim(*c, grid);
            }

            for p in &path {
                grid.mark(*p, net_id);
            }
            for c in &claims {
                grid.mark_claim(*c, net_id);
            }
            if prof_on {
                prof::add(&prof::S_ATT, 1);
                prof::add(&prof::S_POPS, iterations as u64);
                prof::add(&prof::S_CELLS, path.len() as u64);
                prof::add(&prof::S_G, current.cost as u64);
                let bends = path.windows(3).filter(|w| {
                    (w[1].x - w[0].x, w[1].z - w[0].z) != (w[2].x - w[1].x, w[2].z - w[1].z)
                }).count();
                let vias = path.windows(2).filter(|w| w[0].y != w[1].y).count();
                prof::add(&prof::S_BENDS, bends as u64);
                prof::add(&prof::S_VIAS, vias as u64);
                prof::add(&prof::S_H0, h0);
                prof::add(&prof::S_WIN, win_vol);
                if iterations > 200_000 {
                    log::info!(
                        "ASTAR-BIG net {} sink {:?} h0={} len={} g={} pops={} win={} y-range seeds->sink",
                        net_id, sink, h0, path.len(), current.cost, iterations, win_vol
                    );
                }
            }
            add_search_pops(iterations as u64);
            return Ok((
                RoutedPath {
                    cells: path,
                    claims,
                    start_strength: PIN_STRENGTH, // caller overwrites with tree truth
                    sink_min,
                    repeaters: Vec::new(), // caller plans with tree context
                },
                victims,
            ));
        }

        // The recent-ancestor window (path cells + the headroom claims its
        // y-steps generated) is rebuilt LAZILY: a candidate move only needs
        // it when a y-level interaction is possible — a vertical move, a
        // flat run shorter than the lookback window, or an active
        // repeater-bypass window. Long flat corridors (the bulk of all
        // expansions) skip the O(RECENT_LOOKBACK) walk and scans entirely;
        // see AstarNode::flat_run for the exactness argument.
        let mut recent_built = false;
        // whether ANY candidate move from this node might need the window:
        // bypass scans apply to flat moves too, so check both conditions
        let intra_possible = (current.flat_run as usize) < RECENT_LOOKBACK;
        let bypass_possible =
            matches!(current.rep_dist, Some(k) if (k as usize) < RECENT_LOOKBACK);

        // 12 physical moves: 4 flat cardinals + staircase up/down in each
        // direction (pure vertical wire runs do not exist in redstone)
        for (dx, dy, dz, dir_id) in [
            (1, 0, 0, 0u8),
            (-1, 0, 0, 1),
            (0, 0, 1, 2),
            (0, 0, -1, 3),
            (1, 1, 0, 0),
            (-1, 1, 0, 1),
            (0, 1, 1, 2),
            (0, 1, -1, 3),
            (1, -1, 0, 0),
            (-1, -1, 0, 1),
            (0, -1, 1, 2),
            (0, -1, -1, 3),
        ] {
            let next = Pos3::new(current.pos.x + dx, current.pos.y + dy, current.pos.z + dz);

            if !window.contains(next) {
                continue;
            }
            if let Some(t) = tube {
                if !t.contains_xz(next.x, next.z) {
                    continue;
                }
            }

            // Exact early-out: every filter below is a pure `continue`, and
            // the final closed-state check would reject this move anyway.
            // Non-flagged cells always use band 0 (flat closed set), so a
            // closed one can be skipped before doing any rule work.
            let Some(next_idx_early) = grid.index(next) else {
                continue;
            };
            if astar.is_closed(next_idx_early, epoch) && !band.is_flagged(next) {
                continue;
            }

            // Lever first-hop rule: a top-level input port cell becomes a
            // LEVER in-world (sim::mc swaps the wire), and a lever powers
            // only cardinally-adjacent same-level wires. A staircase off the
            // port is a diagonal the lever cannot drive — the whole net
            // reads 0 despite a "clean" route (mult4 V2 net 7: maxp 0 along
            // all 27 cells; first hop was port (20,0,-5) -> (20,1,-4)).
            if dy != 0 && grid.lever_bm(current_idx) {
                continue;
            }

            let is_endpoint = next == sink;

            // Cell input pins must be entered from the NORTH (a southward
            // move, dz=+1, same x): only then does the pin wire form a
            // N-S line that points into — and weakly powers — the gate's
            // torch-attach solid. Any other approach delivers power to the
            // pin without activating the gate.
            if is_endpoint {
                if let Some(sidx) = grid.index(sink) {
                    if grid.cell_input_pin(sidx) && !(dx == 0 && dz == 1) {
                        continue;
                    }
                }
            }

            // Corridor gate: the cell directly north of a reserved-corridor
            // sink (its z-1 approach cell) may only be entered FLAT from due
            // north. A* keeps one state per cell, so if a cheap bent arrival
            // closes z-1 first, the straight arrival that would allow a
            // boost repeater there can never re-expand it and the sink stays
            // strength-pruned forever (shift8's clock: reached at 4, needed
            // 5, boost never fired). Forcing north-flat entry makes EVERY
            // arrival at z-1 straight-flat, so the boost-before-sink rule
            // below is always applicable. Only corridor sinks (failed nets'
            // high-min pins) pay this restriction.
            if !grid.base().corridor_sinks.is_empty() && !(dx == 0 && dz == 1 && dy == 0) {
                let below = Pos3::new(next.x, next.y, next.z + 1);
                // Owner-scoped mode: only the net that OWNS the corridor sink
                // pays the one-way-entry restriction. Globally scoped (the
                // 2026-07 default) it applies to every net's search, which at
                // corridor_min=1 scatters ~3300 one-way funnel cells over the
                // whole chip.
                let applies = match grid.index(below) {
                    Some(bi) => {
                        if grid.base().corridor_owned {
                            grid.corridor_owner_bm(bi) == net_to_occ(net_id)
                        } else {
                            grid.corridor_bm(bi)
                        }
                    }
                    None => false,
                };
                if applies {
                    continue;
                }
            }
            // passability depends only on (cell, net, endpoint-ness, penalty),
            // all constant within an attempt (the grid only changes at commit),
            // so memoize per cell per attempt (epoch-stamped, 1 byte result).
            let cross_cost = if is_endpoint {
                grid.passability(&next, net_id, config.isolation_gap, true, soft_penalty)
            } else {
                match astar.pass_get(next_idx_early, epoch) {
                    Some(v) => v,
                    None => {
                        let v = grid.passability(
                            &next,
                            net_id,
                            config.isolation_gap,
                            false,
                            soft_penalty,
                        );
                        astar.pass_set(next_idx_early, epoch, v);
                        v
                    }
                }
            };
            let Some(cross_cost) = cross_cost else {
                continue;
            };

            // staircase headroom must be routable-clear for the diagonal
            // connection to form (foreign wire there cuts/shorts it)
            let mut head_cost = 0u32;
            if dy != 0 {
                let lower = if dy > 0 { current.pos } else { next };
                let head = Pos3::new(lower.x, lower.y + 1, lower.z);
                match grid.index(head).and_then(|h| grid.headroom(h, net_id, soft_penalty)) {
                    Some(c) => head_cost = c,
                    None => continue,
                }
            }

            // Intra-path staircase headroom conflict guard. Every wire cell
            // needs a solid support directly beneath it, but a headroom
            // claim from one of this path's own y-steps must stay air. A
            // move that would put `next`'s support slot onto an own claim,
            // put `next` (a wire) onto an own claim, or place a NEW headroom
            // claim onto an own wire (or an own wire's support slot) is
            // physically un-buildable. Pruning it here steers A* around the
            // conflict instead of committing a floating/short wire. The
            // classic case is the tight reversing zigzag (up-east then
            // up-west back into the same column); the ancestor scan also
            // catches wider revisits.
            //
            // Skipped entirely for flat moves at the end of a >=LOOKBACK
            // flat run: every ancestor in the window then shares next.y, so
            // none can equal above_next/next_support (y±1), no y-step means
            // no claims, and dy == 0 places no new claim — vacuously clear.
            if dy != 0 || intra_possible {
                if !recent_built {
                    rebuild_recent_window(
                        grid,
                        astar,
                        &band,
                        current_idx,
                        current.band,
                        &mut recent_cells,
                        &mut recent_claims,
                    );
                    recent_built = true;
                }
                let next_support = Pos3::new(next.x, next.y - 1, next.z);
                // two wires in the same column one level apart cannot
                // coexist (the upper would rest on the lower wire, which is
                // not a solid support), so never step directly above or
                // below one of this path's own cells.
                let above_next = Pos3::new(next.x, next.y + 1, next.z);
                let mut forbidden = recent_cells
                    .iter()
                    .any(|p| *p == above_next || *p == next_support);
                forbidden = forbidden
                    || recent_claims
                        .iter()
                        .any(|c| *c == next_support || *c == next);
                if !forbidden && dy != 0 {
                    let new_claim = if dy > 0 {
                        Pos3::new(current.pos.x, current.pos.y + 1, current.pos.z)
                    } else {
                        Pos3::new(next.x, next.y + 1, next.z)
                    };
                    forbidden = recent_cells
                        .iter()
                        .any(|p| *p == new_claim || Pos3::new(p.x, p.y - 1, p.z) == new_claim);
                }
                if forbidden {
                    continue;
                }
            }

            // Repeater-bypass (self-latch) guard: cells after a repeater
            // must never come conduction-adjacent (cardinal, dy -1..=1) to
            // path cells BEFORE that repeater. Same-net wires conduct on
            // contact, and a contact that straddles the repeater feeds its
            // output back to its input — the loop latches ON permanently
            // (mult4 net 3: post-repeater staircase wrapped to (31,1,43),
            // diagonal-adjacent to the repeater's input wire (30,0,43); the
            // net read 15 with its lever off). recent_cells[0] is the
            // current cell and entries k+ are pre-repeater, where k =
            // rep_dist (distance back to the last repeater), so only
            // adjacency to entries STRICTLY beyond k is a bypass —
            // post-repeater self-adjacency is same-potential and legal.
            // Once k >= LOOKBACK the pre-repeater slice is empty, so the
            // whole check (and its window rebuild) is skipped.
            if bypass_possible {
                if !recent_built {
                    rebuild_recent_window(
                        grid,
                        astar,
                        &band,
                        current_idx,
                        current.band,
                        &mut recent_cells,
                        &mut recent_claims,
                    );
                    recent_built = true;
                }
                let k = current.rep_dist.unwrap_or(0);
                let pre = recent_cells.get((k as usize + 1)..).unwrap_or(&[]);
                if !pre.is_empty() {
                    let mut wraps = false;
                    'wrap: for (adx, adz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                        for ady in -1i32..=1 {
                            let n = Pos3::new(next.x + adx, next.y + ady, next.z + adz);
                            if pre.iter().any(|p| *p == n) {
                                wraps = true;
                                break 'wrap;
                            }
                        }
                    }
                    if wraps {
                        continue;
                    }
                }
            }

            let mut move_cost: u32 = 1 + cross_cost + head_cost;

            if let Some(prev_d) = current.prev_dir {
                if prev_d != dir_id {
                    move_cost += config.bend_penalty;
                }
            }

            if dy != 0 {
                move_cost += config.via_penalty;
            }
            if let Some(s) = &strip {
                move_cost += s.extra(next);
            }

            // Signal-strength model, kept in exact lock-step with
            // plan_repeaters so a routed path can always be boosted
            // physically. A repeater regenerates the signal but conducts
            // straight through only, so it fits ONLY on a flat straight cell
            // (incoming and outgoing moves collinear and horizontal).
            // `current` is such a cell for this move iff:
            let s = current.signal_strength as i32;
            let at_straight_flat =
                dy == 0 && current.prev_dy == 0 && current.prev_dir == Some(dir_id);

            // If the signal already arrived dead at `current`, only a
            // repeater placed here can carry it onward — and that needs a
            // straight-flat cell. Any other continuation is un-buildable
            // (plan_repeaters would starve), so prune it.
            if s <= 0 && (analog || !at_straight_flat) {
                continue;
            }

            // Mirror plan_repeaters: regenerate as soon as the strength runs
            // low (<=4) on a straight-flat cell. Placing early guarantees a
            // staircase never exhausts the signal while waiting for a flat
            // straight cell, and that the physical planner finds the same
            // cell the router assumed. (A sink-aware threshold of
            // 3 + sink_min and a targeted "boost one cell before an
            // under-strength sink" rule were both tried here; each
            // reshuffled saturation-adjacent designs into MORE failures —
            // near capacity, any change to the strength model perturbs
            // every route. Capacity for hard designs comes from the spacing
            // ladder instead, which never disturbs a design that already
            // routes.)
            // Boost right before a RESERVED-CORRIDOR high-min sink. The plain
            // s<=4 rule leaves a dead band for the DFF clock (min 5): a signal
            // arriving at the last straight-flat cell at strength 5 is not
            // boosted (5>4) and reaches the pin at 4, one short — A* then
            // prunes the path even though plan_repeaters (which IS sink-aware,
            // need=sink_min) would have boosted it, so A* never finds the
            // route plan_repeaters could build. Placing the repeater at the
            // cell before the sink (the corridor guarantees z-1 is straight-
            // flat, and plan_repeaters also places its last repeater there as
            // the farthest straight-flat cell) closes the gap and keeps the
            // two in lock-step. Gated to corridor sinks — i.e. sinks of nets
            // that FAILED the hard pass — so a cleanly-routed clock (counter4)
            // is never re-timed; this is why the old ungated "boost before
            // sink" rule reshuffled clean designs and was reverted.
            let boost_before_sink = at_straight_flat
                && next == sink
                && s - 1 < sink_min
                && grid.base().corridor_sinks.contains(&sink);
            let place_repeater = !analog && at_straight_flat && (s <= 4 || boost_before_sink);
            let new_strength = if place_repeater {
                MAX_SIGNAL_STRENGTH - 1
            } else {
                s - 1
            };
            let repeater_cost = if place_repeater { 5 } else { 0 };

            // the sink pin must ARRIVE at >= its minimum strength (the
            // destination cell's internal fan-out eats the rest); a weaker
            // arrival leaves the pin "on" but the gate internals dead, so
            // such a path is electrically unbuildable — prune it
            // Repeater-site distance for this move: `current` is a site iff
            // the move is straight-flat out of it and it is not already a
            // tree cell (plan_repeaters never puts a diode on the tree).
            let next_sf_back = if at_straight_flat && !strength_at.contains_key(&current.pos) {
                1u8
            } else {
                current.sf_back.saturating_add(1)
            };
            // Sink-aware acceptance (AGNI_SINK_BOOST, large designs): the
            // search regenerates only at s <= 4, but plan_repeaters is
            // sink-aware and can put the last repeater on the most recent
            // straight-flat site, which delivers 15 - sf_back at the pin.
            // The pop-time plan check verifies the result.
            if next == sink
                && new_strength < sink_min
                && !(sink_boost && !analog && MAX_SIGNAL_STRENGTH - next_sf_back as i32 >= sink_min)
            {
                DIAG_SINK_REACHED.with(|c| c.set(c.get().max(new_strength.max(0) + 1)));
                continue;
            }
            if next == sink {
                DIAG_SINK_ROUTED.with(|c| c.set(true));
            }

            // never route THROUGH one of this net's own committed repeater
            // cells: a diode conducts one way only, so entering it from any
            // side but its input (or leaving sideways) is electrically dead
            // (the adder4 "net 4" break: one branch's straight-flat repeater
            // used as a corner by a later branch)
            if tree_rep_dirs.contains_key(&next) {
                continue;
            }
            // cross-branch repeater bypass (ERC.LOOP.2, audit C1): `next`
            // must not be, or touch, an own tree cell of another repeater
            // stage — the contact would close a loop around a repeater
            let next_stage = if place_repeater { STAGE_FRESH } else { current.stage };
            if tree_rep_dirs.stage_check_needed(next_stage)
                && tree_rep_dirs.stage_conflict(grid, net_id, next, next_stage)
            {
                continue;
            }

            let new_cost = current.cost + move_cost + repeater_cost;
            let Some(next_idx) = grid.index(next) else {
                continue;
            };
            let next_idx_u = next_idx as u32;
            // Lever A: a flagged pin-funnel cell gets a strength band; every
            // other cell stays band 0 (single flat-scratch state, unchanged).
            let next_band = band.band_of(next, new_strength, Some(dir_id), dy as i8);
            // a closed state is frozen; never reopen it
            if band.is_closed(astar, next_idx_u, next_band, epoch) {
                continue;
            }
            // dominance: a new flagged state that is neither stronger nor
            // cheaper than an existing one is useless — prune it so the banded
            // funnel does not blow up the open set under the negotiation cap
            if next_band != 0 && band.dominated(next_idx_u, next_band, new_cost) {
                continue;
            }
            let existing = band.cost(astar, next_idx_u, next_band, epoch);
            if new_cost < existing {
                band.set(
                    astar,
                    next_idx_u,
                    next_band,
                    new_cost,
                    current_idx_u,
                    current.band,
                    epoch,
                );
                open.push(AstarNode {
                    cost: new_cost,
                    heuristic: weighted_h(&next, &sink, climb),
                    pos: next,
                    signal_strength: new_strength as i8,
                    prev_dir: Some(dir_id),
                    prev_dy: dy as i8,
                    // repeater (if placed) sits at `current` = 1 step back
                    // from `next`; otherwise the previous distance grows by 1
                    rep_dist: if place_repeater {
                        Some(1)
                    } else {
                        current.rep_dist.map(|k| k.saturating_add(1))
                    },
                    flat_run: if dy == 0 {
                        current.flat_run.saturating_add(1)
                    } else {
                        0
                    },
                    band: next_band,
                    sf_back: next_sf_back,
                    stage: next_stage,
                });
            }
        }
    }

    if prof_on {
        prof::add(&prof::F_EXH_ATT, 1);
        prof::add(&prof::F_EXH_POPS, iterations as u64);
        prof::add(&prof::F_WIN, win_vol);
    }
    add_search_pops(iterations as u64);
    Err(FailReason::Exhausted(iterations, touched_growable_edge))
}

fn net_to_occ(net_id: NetId) -> u32 {
    debug_assert!(net_id < u32::MAX);
    net_id + 1
}

fn occ_to_net(value: u32) -> Option<NetId> {
    match value {
        0 | CELL_BLOCKER | SUPPORT_BLOCKER => None,
        value => Some(value - 1),
    }
}

/// Plan the repeaters for one routed path. `forbidden` cells never receive
/// a repeater: cells the net's tree already uses (another branch runs
/// through them, and a diode there would cut that branch) — pass an empty
/// set when the path is the net's only one.
fn plan_repeaters_with_start(
    path: &[Pos3],
    start_strength: i32,
    sink_min: i32,
    forbidden: &HashSet<Pos3>,
) -> Vec<RepeaterPlacement> {
    let (reps, starved) = plan_repeaters_checked(path, start_strength, sink_min, forbidden);
    if starved {
        // the A* pop-time check rejects starved plans, so this is only a
        // backstop (a caller whose start strength differs from the search's)
        prof::add(&prof::STARVE_COMMIT, 1);
        log::warn!("signal starves mid-path: committed branch is under-powered (backstop)");
    }
    reps
}

/// True if two non-consecutive cells of `path` are conduction-adjacent
/// (cardinal, |dy| <= 1) with one of `reps` between them by path index:
/// the [repeater-bypass] checker class, in O(path) via a position map.
///
/// Also true if the path visits one cell twice with a repeater on it or
/// between the visits. The full-state search keys its states by (cell,
/// strength, direction), so a path can come back to an own cell: tpu16b64 s1
/// reached the cell before a pin on a staircase, stepped north and came back
/// straight, and the repeater planned for the second visit cut the first (its
/// own feed). A loop without a repeater is only extra dust and stays legal.
fn path_bypasses_repeater(path: &[Pos3], reps: &[RepeaterPlacement]) -> bool {
    if reps.is_empty() {
        return false;
    }
    // the block at a cell is a repeater for every visit of that cell
    let rep_cells: HashSet<Pos3> = reps.iter().map(|r| r.pos).collect();
    let is_rep: Vec<bool> = path.iter().map(|c| rep_cells.contains(c)).collect();
    // reps_upto[k] = number of repeaters at path indices < k
    let mut reps_upto = vec![0u32; path.len() + 1];
    for i in 0..path.len() {
        reps_upto[i + 1] = reps_upto[i] + is_rep[i] as u32;
    }
    let mut index: HashMap<Pos3, usize> = HashMap::with_capacity(path.len());
    for (j, c) in path.iter().enumerate() {
        if let Some(i) = index.insert(*c, j) {
            // visits i < j of one cell: a repeater at i, j or in between
            if reps_upto[j + 1] > reps_upto[i] {
                return true;
            }
        }
    }
    for (j, c) in path.iter().enumerate() {
        // dust never connects to a repeater's side (only its back/front,
        // which are its path neighbours), so repeater cells take no part
        if is_rep[j] {
            continue;
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in -1..=1 {
                if let Some(&i) = index.get(&Pos3::new(c.x + dx, c.y + dy, c.z + dz)) {
                    // a repeater r with i < r < j (neither end a repeater)
                    if i + 2 <= j && !is_rep[i] && reps_upto[j] > reps_upto[i + 1] {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// plan_repeaters_with_start, also reporting whether the signal starves
/// (no straight-flat site within reach somewhere, so some stretch of the
/// path, or the sink, ends up under-powered).
fn plan_repeaters_checked(
    path: &[Pos3],
    start_strength: i32,
    sink_min: i32,
    forbidden: &HashSet<Pos3>,
) -> (Vec<RepeaterPlacement>, bool) {
    let mut repeaters = Vec::new();
    let mut starved = false;
    if path.len() < 2 {
        return (repeaters, false);
    }

    // A repeater conducts straight through only, so it may sit ONLY on a
    // flat straight-through cell: path[i-1] -> path[i] -> path[i+1] must be
    // collinear and all at the same y. At a corner the input side is the
    // INCOMING segment, not the outgoing one, so a repeater there would
    // face the wrong way and break conduction.
    let straight_flat_at = |i: usize| {
        i > 0
            && i + 1 < path.len()
            && path[i - 1].y == path[i].y
            && path[i + 1].y == path[i].y
            && (path[i].x - path[i - 1].x, path[i].z - path[i - 1].z)
                == (path[i + 1].x - path[i].x, path[i + 1].z - path[i].z)
    };

    // A wire cell carries strength 15 at a source/repeater and loses 1 per
    // cell, so it stays powered (>=1) for 14 cells; a repeater 15 cells out
    // still reads the 14th wire (strength 1) and fires. Straight-flat cells
    // are often clustered (a long straight run, then a staircase), so a
    // reactive "place when strength <= 4" rule can miss them all and starve
    // on the staircase. Instead place each repeater as LATE as possible —
    // at the FARTHEST straight-flat cell still within reach of the previous
    // source/repeater — which both minimises repeater count and never
    // strands the signal while straight cells were available earlier.
    let last = path.len() - 1;
    let mut anchor = 0usize; // index of the last source/repeater
    // strength available from the current anchor: the true start strength
    // for the source, a full 15 after each repeater
    let mut reach = start_strength.max(1) as usize;
    // the sink pin must ARRIVE at >= sink_min (its internal fan-out eats
    // sink_min - 1 further hops inside the destination cell)
    let need = sink_min.max(1) as usize;

    while last + need > anchor + reach {
        // the sink would arrive below sink_min: a repeater must go on the
        // farthest straight-flat cell whose input wire is still powered
        let hi = (anchor + reach).min(last);
        let mut chosen = None;
        for j in (anchor + 1)..=hi {
            if straight_flat_at(j) && !forbidden.contains(&path[j]) {
                chosen = Some(j);
            }
        }
        match chosen {
            Some(j) => {
                // travel direction is the incoming segment (== outgoing
                // here, since the cell is collinear); facing = INPUT side =
                // OPPOSITE of travel (verified by the mc.rs orientation probe)
                let dx = path[j].x - path[j - 1].x;
                let dz = path[j].z - path[j - 1].z;
                let facing = if dx > 0 {
                    crate::celllib::Direction::West
                } else if dx < 0 {
                    crate::celllib::Direction::East
                } else if dz > 0 {
                    crate::celllib::Direction::North
                } else {
                    crate::celllib::Direction::South
                };
                repeaters.push(RepeaterPlacement {
                    pos: path[j],
                    facing,
                    delay: 1,
                });
                anchor = j;
                reach = MAX_SIGNAL_STRENGTH as usize;
            }
            None => {
                log::debug!(
                    "signal starves mid-path near {:?} (no straight-flat cell within reach)",
                    path[hi]
                );
                starved = true;
                // advance past the dead window so we do not spin; the export
                // will be under-powered here (router should have prevented it)
                anchor = hi;
            }
        }
    }

    (repeaters, starved)
}

#[cfg(test)]
mod analog_tests;

#[cfg(test)]
mod lever_strong_power_tests {
    use super::*;

    /// A foreign wire two below an input lever sits under the lever's
    /// strongly-powered support (mult4 / AGNI_HARD_BAND=1: a[3] under b[0]).
    /// Passability must refuse it and the commit-time checker must flag it.
    #[test]
    fn foreign_wire_under_lever_support() {
        let mut grid = OccupancyGrid::new(GridBounds::new(0, 20, 0, 20, 8));
        let lever = Pos3::new(10, 0, 10);
        grid.add_lever(lever);
        grid.mark(lever, 1);
        let under = Pos3::new(10, -2, 10);
        assert_eq!(grid.passability(&under, 2, 0, false, None), None);
        assert!(grid.passability(&under, 1, 0, false, None).is_some());
        // a path that ignores the rule is caught by the checker
        let cells = vec![Pos3::new(9, -2, 10), under, Pos3::new(11, -2, 10)];
        for c in &cells {
            grid.mark(*c, 2);
        }
        let path = RoutedPath {
            cells,
            claims: Vec::new(),
            start_strength: 15,
            sink_min: 1,
            repeaters: Vec::new(),
        };
        let v = check_path_invariants(&grid, 2, &path);
        assert!(v.iter().any(|m| m.contains("[lever-strong-power]")), "{v:?}");
    }
}

#[cfg(test)]
mod self_crossing_tests {
    use super::*;

    fn p(x: i32, y: i32, z: i32) -> Pos3 {
        Pos3::new(x, y, z)
    }

    /// tpu16b64 s1, net 2: down a staircase into the cell before the pin, one
    /// step north, back through the same cell, into the pin. The planner sees
    /// a straight run at the second visit and puts the boost repeater there.
    #[test]
    fn repeater_on_a_cell_visited_twice_is_refused() {
        let path = [p(6, 1, 5), p(7, 1, 5), p(8, 1, 5), p(9, 1, 5), p(10, 0, 5), p(10, 0, 4), p(10, 0, 5), p(10, 0, 6)];
        // the straight cells up front belong to the tree: no repeater there
        let tree: HashSet<Pos3> = path[..4].iter().copied().collect();
        let (reps, starved) = plan_repeaters_checked(&path, 6, 5, &tree);
        assert!(!starved);
        assert!(reps.iter().any(|r| r.pos == p(10, 0, 5)), "{reps:?}");
        assert!(path_bypasses_repeater(&path, &reps));
    }

    #[test]
    fn repeater_between_two_visits_is_refused() {
        let ring = [p(0, 0, 0), p(1, 0, 0), p(2, 0, 0), p(3, 0, 0), p(3, 0, 1), p(2, 0, 1), p(1, 0, 1), p(1, 0, 0), p(1, 0, -1)];
        let rep = |pos| RepeaterPlacement { pos, facing: crate::celllib::Direction::West, delay: 1 };
        assert!(path_bypasses_repeater(&ring, &[rep(p(2, 0, 0))]));
        // the same ring with its repeater before the loop, or none, is only extra dust
        assert!(!path_bypasses_repeater(&ring, &[rep(p(0, 0, 0))]));
        assert!(!path_bypasses_repeater(&ring, &[]));
    }

    /// Paths without a repeated cell are judged as before.
    #[test]
    fn simple_paths_are_unchanged() {
        let rep = |pos| RepeaterPlacement { pos, facing: crate::celllib::Direction::West, delay: 1 };
        let line: Vec<Pos3> = (0..8).map(|x| p(x, 0, 0)).collect();
        assert!(!path_bypasses_repeater(&line, &[rep(p(4, 0, 0))]));
        // a hairpin that touches its own start across the repeater
        let hairpin = [p(0, 0, 0), p(1, 0, 0), p(2, 0, 0), p(3, 0, 0), p(3, 0, 1), p(2, 0, 1), p(1, 0, 1), p(0, 0, 1)];
        assert!(path_bypasses_repeater(&hairpin, &[rep(p(2, 0, 0))]));
    }
}

#[cfg(test)]
mod cell_top_support_tests {
    use super::*;

    /// pico_dma8_rf s1: a routed wire dipped one level (y 3 -> 2 -> 3) onto
    /// the falling-launch DFF's only top-layer block, the dust at local
    /// (4,1,3) (clock net). The interior sentinel read as a solid support
    /// and the isolation ring only looks cardinally, so nothing refused it;
    /// sign-off found DRC.SUP.1 + ERC.SHORT.3. The same marking as
    /// `route_guarded` for a height-2 cell with that block.
    #[test]
    fn no_wire_on_a_cell_top_block() {
        let mut grid = OccupancyGrid::new(GridBounds::new(0, 20, 0, 20, 8));
        let cell = Pos3::new(4, 0, 4);
        let (w, h, d) = (6, 2, 7);
        for x in 0..w {
            for y in -1..h {
                for z in 0..d {
                    grid.mark_cell_interior(cell + Pos3::new(x, y, z));
                }
            }
        }
        let blocks = [Pos3::new(4, 0, 3), Pos3::new(4, 1, 3), Pos3::new(3, 0, 3)];
        for b in blocks {
            grid.mark_cell_wire_hazard(cell + b);
        }
        let dust = cell + Pos3::new(4, 1, 3);
        let on_dust = Pos3::new(dust.x, dust.y + 1, dust.z);
        // over cell air (interior, no block) a wire is fine; on the dust it is not
        let over_air = cell + Pos3::new(1, 2, 3);
        assert!(grid.passability(&over_air, 7, 0, false, None).is_some());
        assert_eq!(grid.passability(&on_dust, 7, 0, false, None), None);
        assert_eq!(grid.passability(&on_dust, 7, 0, false, Some(5)), None);
        // the dip the router built is flagged by the commit-time checker
        let cells = vec![
            Pos3::new(on_dust.x, 3, on_dust.z + 1),
            on_dust,
            Pos3::new(on_dust.x, 3, on_dust.z - 1),
        ];
        for c in &cells {
            grid.mark(*c, 7);
        }
        let path = RoutedPath {
            cells,
            claims: Vec::new(),
            start_strength: 15,
            sink_min: 1,
            repeaters: Vec::new(),
        };
        let v = check_path_invariants(&grid, 7, &path);
        assert!(v.iter().any(|m| m.contains("rests on a cell block")), "{v:?}");
    }

    /// Routed wire on routed wire (any nets) is caught from the paths alone.
    #[test]
    fn route_audit_catches_stacked_wires() {
        let grid = OccupancyGrid::new(GridBounds::new(0, 20, 0, 20, 8));
        let p = |cells: Vec<Pos3>| RoutedPath {
            cells,
            claims: Vec::new(),
            start_strength: 15,
            sink_min: 1,
            repeaters: Vec::new(),
        };
        let mut routes = HashMap::new();
        routes.insert(1, vec![p(vec![Pos3::new(5, 0, 5), Pos3::new(6, 0, 5)])]);
        routes.insert(2, vec![p(vec![Pos3::new(6, 1, 4), Pos3::new(6, 1, 5)])]);
        let v = route_geometry_audit(&grid, &routes);
        assert!(v.iter().any(|m| m.contains("[stack]") && m.contains("net 2")), "{v:?}");
    }
}

#[cfg(test)]
mod cross_branch_loop_tests {
    use super::*;

    /// Audit C1 / ERC.LOOP.2 micro-shape: branch A runs x=1..7 with a
    /// W-facing repeater at x=4 (conducting +x); branch B leaves A at x=6
    /// (after the repeater) and runs back along z=1 to x=3, touching A's
    /// pre-repeater cell (3,0,0): the repeater's output feeds its input.
    #[test]
    fn cross_branch_bypass_is_caught() {
        let a: Vec<Pos3> = (1..=7).map(|x| Pos3::new(x, 0, 0)).collect();
        let rep = RepeaterPlacement {
            pos: Pos3::new(4, 0, 0),
            facing: crate::celllib::Direction::West,
            delay: 1,
        };
        let b = vec![
            Pos3::new(6, 0, 0),
            Pos3::new(6, 0, 1),
            Pos3::new(5, 0, 1),
            Pos3::new(4, 0, 1),
            Pos3::new(3, 0, 1),
        ];
        let mk = |cells: Vec<Pos3>, repeaters: Vec<RepeaterPlacement>| RoutedPath {
            cells,
            claims: Vec::new(),
            start_strength: 15,
            sink_min: 1,
            repeaters,
        };
        // checker: A alone is clean, A + B is a loop
        assert!(net_repeater_loops(1, &[mk(a.clone(), vec![rep.clone()])]).is_empty());
        let v = net_repeater_loops(1, &[mk(a.clone(), vec![rep.clone()]), mk(b.clone(), vec![])]);
        assert!(v.iter().any(|m| m.contains("[repeater-loop]")), "{v:?}");

        // router: stages after committing A
        let mut grid = OccupancyGrid::new(GridBounds::new(0, 20, 0, 20, 8));
        for c in &a {
            grid.mark(*c, 1);
        }
        let mut tree = TreeReps::new();
        tree.dirs.insert(rep.pos, (1, 0));
        tree.assign_stages(&a, &[rep.pos]);
        assert_eq!(tree.stage_of(&Pos3::new(3, 0, 0)), 0);
        assert_eq!(tree.stage_of(&Pos3::new(6, 0, 0)), 1);
        let s = tree.stage_of(&b[0]);
        // B's cells beside the repeater / its output segment are fine ...
        assert!(!tree.stage_conflict(&grid, 1, Pos3::new(5, 0, 1), s));
        assert!(!tree.stage_conflict(&grid, 1, Pos3::new(4, 0, 1), s));
        // ... the one touching the input segment is a bypass
        assert!(tree.stage_conflict(&grid, 1, Pos3::new(3, 0, 1), s));
        assert!(path_bypasses_tree(&grid, 1, &tree, &b, &[]));
        assert!(!path_bypasses_tree(&grid, 1, &tree, &b[..4], &[]));
        // a fresh (post-repeater) state may touch no committed cell at all
        assert!(tree.stage_conflict(&grid, 1, Pos3::new(6, 0, 1), STAGE_FRESH));
        // foreign nets are not this net's tree
        assert!(!tree.stage_conflict(&grid, 2, Pos3::new(3, 0, 1), s));
    }
}
