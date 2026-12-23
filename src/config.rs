//! The typed run configuration (`design.yaml`), docs/config.md.
//!
//! One `Config` holds every knob the flow reads. It is resolved once per
//! process, in this order (later wins):
//!   1. the defaults below (`Default` impls),
//!   2. each `--config FILE` (YAML, Hammer-shaped namespaces; nested maps or
//!      flattened dotted keys such as `place.seed: 3`),
//!   3. the deprecated `AGNI_*` environment variables, through the single
//!      table `ENV` (each one set logs a deprecation warning),
//!   4. each `--set key=value` (YAML scalar).
//! The rest of the code reads `config::get()`; nothing outside this module
//! calls `std::env::var` for a flow knob.
//!
//! `Option` fields are "auto": the code picks a value that depends on the
//! design (mostly `celllib::is_large`), exactly as it did when the env var was
//! unset.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::OnceLock;

macro_rules! section {
    ($(#[$m:meta])* $name:ident { $($(#[$fm:meta])* $f:ident : $t:ty = $d:expr),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name { $($(#[$fm])* pub $f: $t),* }
        impl Default for $name {
            fn default() -> Self { Self { $($f: $d),* } }
        }
    };
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub design: Design,
    pub synthesis: Synthesis,
    pub flow: Flow,
    pub place: Place,
    pub macros: Macros,
    pub route: Route,
    pub export: Export,
    pub signoff: Signoff,
    pub test: Test,
    pub diag: Diag,
    pub tools: Tools,
}

section!(
    /// What is being built (Hammer: `synthesis.inputs`).
    Design {
        /// top module name (informational; checked against the netlist)
        top: Option<String> = None,
        /// Yosys JSON netlist
        netlist: Option<String> = None,
        /// Verilog sources and the synthesis script (provenance only: the
        /// flow starts from the netlist)
        verilog: Vec<String> = Vec::new(),
        synth_script: Option<String> = None,
        /// clock port name
        clock: String = "clk".into(),
    }
);

section!(
    /// Library choices made at netlist import.
    Synthesis {
        /// flop cell: auto (falling-edge launch above `flow.large_nets`), fall,
        /// classic, pulse (pulsed latches, docs/cell_lib.md). AGNI_DFF
        dff: DffMode = DffMode::Auto,
        /// AGNI_CELL_XOR / AGNI_CELL_MUX
        cells: CellAlts = CellAlts::default(),
        memories: Memories = Memories::default(),
    }
);

section!(CellAlts {
    /// cmp (comparator XOR, 7x7; default since 2026-12-03, docs/cell_lib.md)
    /// or std (the classic 7x18 XOR). AGNI_CELL_XOR=std
    xor: CellVariant = CellVariant::Cmp,
    mux: CellVariant = CellVariant::Std,
});

section!(Memories {
    /// 32x32 2R1W `$mem_v2`: `macro` lowers it to the generated register-file
    /// macro; `none` leaves it unmapped, which is an error unless synthesis
    /// mapped memories to flops. AGNI_MEM_MACRO
    regfile: RegfileMap = RegfileMap::None,
    /// other `$mem_v2` with one write port and one or two read ports (any
    /// power-of-two depth up to 4096, width up to 64): `macro` lowers each
    /// read port to a generated 1R1W RAM macro (docs/ram_macro.md); a
    /// register-file shape still goes to `regfile` when that is on
    ram: RegfileMap = RegfileMap::None,
    /// the banks of a weight tape (`agni_tape_bank`, a black box of the netlist;
    /// examples/tape/agni_tape.v): `macro` lowers each to the generated tape
    /// bank with the contents of its image file (docs/dense_rom.md section 7);
    /// `none` leaves them unmapped, which is an error
    tape: RegfileMap = RegfileMap::None,
    /// the module `agni_shift` (examples/shift/agni_shift.v, a store read and
    /// written in a fixed order), kept as a black box by synthesis: `macro`
    /// lowers every instance to a generated shift loop macro
    /// (docs/ram_macro.md section 8)
    shift: RegfileMap = RegfileMap::None,
});

section!(
    /// Flow-wide policy.
    Flow {
        /// designs with more nets get the large-design defaults. AGNI_LARGE_NETS
        large_nets: usize = crate::celllib::LARGE_DESIGN_NETS,
    }
);

section!(
    /// Placement (Hammer: `par.inputs` placement keys).
    Place {
        /// gpl (GPU global placer, tools/gpl), anneal, rows; used by `flow`
        engine: PlaceEngine = PlaceEngine::Gpl,
        /// gpl seed (`flow`)
        seed: u32 = 1,
        /// gpl --timing-w (`flow`); the gpl default is 8 (docs/signoff.md)
        timing_weight: Option<f64> = None,
        /// gpl macro placement with >= 2 tier macros: push (default), sa (legalize +
        /// anneal, docs/macro_placement.md) or pack (gpl packs the macros plane by plane
        /// once it converges, pins them and keeps placing the cells; docs/routing_3d.md
        /// section 5.9); `flow`
        macro_place: GplMacroPlace = GplMacroPlace::Push,
        /// gpl `--wall-w` (`flow`): weight of the macro-wall term, 0 = off. A macro body
        /// inside the stack (`macros.stack`) is a wall in its layer; with a weight, gpl
        /// counts the detour of every connection that has to leave a body's footprint
        /// to change layer as wire (1 = block for block), in the objective and in
        /// placement STA (docs/routing_3d.md section 5.7)
        /// on by default since 2026-12-10: it only acts with 3+ layers and a body inside
        wall_weight: f64 = 1.0,
        /// gpl `--starts` (`flow`): placements made at once in one batch on the GPU, start r
        /// seeded seed + 1000 r; the one with the best placement STA period is routed. 1 = off
        /// (docs/gpl.md)
        starts: u32 = 1,
        /// gpl `--restarts` (`flow`): warm restarts after convergence (back to the best state,
        /// density weight lowered, step annealed by a cosine; the best state by placement STA
        /// period is kept). 0 = off (docs/gpl.md)
        restarts: u32 = 0,
        /// extra gpl.py arguments (`flow`)
        gpl_args: Vec<String> = Vec::new(),
        /// reuse a saved positions.json instead of running the placer (`flow`)
        init: Option<String> = None,
        /// slot-anneal temperature when refining `init` (`flow`)
        refine_temp: f64 = 0.0,
        /// stacked logic layers: 1, 2, or (opt-in, docs/routing_3d.md) 3 to 8. AGNI_3D
        layers: u32 = 1,
        /// padded utilisation per layer for large designs; 0 = old 10/3 rule. AGNI_TARGET_UTIL
        target_util: f64 = 0.8,
        /// with >= 2 macros the die holds at least their padded footprints / macro_pack. AGNI_MACRO_PACK
        macro_pack: f64 = 0.5,
        /// macros of one plane that overlap at their targets: slots (the largest first, a
        /// macro that meets an earlier one moves to the nearest free slot; the die grows
        /// where there is none), pack (every macro gives way a little under the placer's
        /// arrangement, `placer::macro_pack`), or auto (pack above 1 layer; on 1 layer
        /// slots, and pack where the slots find no room) (docs/routing_3d.md section 5.9)
        macro_legal: MacroLegal = MacroLegal::Slots,
        /// scales the old die rule; overrides target_util. AGNI_DIE_SCALE
        die_scale: Option<f64> = None,
        /// AGNI_SPACING_X / AGNI_SPACING_Z (placer default spacing)
        spacing_x: i32 = 8,
        spacing_z: i32 = 8,
        /// z spacing used by the spacing ladder and place-export. AGNI_SPACING_Z_OVERRIDE
        spacing_z_override: Option<i32> = None,
        /// restrict the small-design spacing ladder to one value. AGNI_ONLY_SPACING
        only_spacing: Option<i32> = None,
        /// top-level port pitch on the I/O row. AGNI_PORT_PITCH
        port_pitch: i32 = 4,
        /// --max-chunks-x / --max-chunks-z (`flow`)
        max_chunks: Option<i32> = None,
        /// denser rows (docs/routing_3d.md section 5.6): every standard-cell row is as deep
        /// as its own depth class (cell depth + spacing_z) instead of the deepest cell of the
        /// design; the die, gpl's cell mass and the legalizer follow. Off = one row pitch
        row_classes: bool = false,
        /// pinned pads (docs/pads.md): port bit -> [x, z] in placement coordinates (x east
        /// from the die's west edge, z south from the first cell row), either a map here or
        /// the path of a JSON file holding that map. A pinned pad leaves the port row (the
        /// row closes up), sits on layer 0 and must be on or north of the port row
        /// (z <= -5). A pinned output pad reserves only its own block, so pads can stand
        /// close together (a display); a pinned input pad keeps the row's escape lane.
        /// Nothing is routed above a pinned pad. Unset = every pad on the port row
        pads: Option<Pads> = None,
        /// blocks around a pinned output pad (x and z) in which nothing is routed above pad
        /// level, so that a display of lamps is not walled in by wires; 0 = only the column
        /// above the pad itself. Read only with `place.pads`
        pad_clearance: i32 = 3,
    }
);

/// `place.pads`: the map itself, or the path of a JSON file with the map.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Pads {
    File(String),
    Map(std::collections::BTreeMap<String, [i32; 2]>),
}

impl Pads {
    /// Port bit -> (x, z). A file is read on every call (`placer::pinned_pads` caches).
    pub fn load(&self) -> Result<std::collections::BTreeMap<String, (i32, i32)>> {
        let m = match self {
            Pads::Map(m) => m.clone(),
            Pads::File(f) => {
                let text = std::fs::read_to_string(f).with_context(|| format!("place.pads: reading {}", f))?;
                serde_json::from_str(&text)
                    .with_context(|| format!("place.pads: {} must be a JSON map of port bit -> [x, z]", f))?
            }
        };
        Ok(m.into_iter().map(|(k, v)| (k, (v[0], v[1]))).collect())
    }
}

section!(
    /// What the exporter adds to the schematic (docs/pads.md).
    Export {
        /// the support block under every output pad is a redstone lamp: lit while the
        /// output is 1 (constant outputs have no pad and get none)
        output_lamps: bool = false,
        /// the same under every input pad (the lever's block): lit while the lever is on
        input_lamps: bool = false,
    }
);

section!(Macros {
    /// tier (body under the logic) or edge (flat, snapped to a die edge). AGNI_MACRO_PLACE
    placement: MacroPlace = MacroPlace::Tier,
    /// ROM timing cache dir; default `%TEMP%/agni_macro_cache`. AGNI_MACRO_CACHE
    cache: Option<String> = None,
    /// ROM words per row (log2) for every ROM, clamped to the shape; 0 = the
    /// 1-D layout; auto = the lowest estimated access (`rom::pick_mux`). AGNI_ROM_MUX
    rom_mux: Option<i32> = None,
    /// wave ROM (docs/dense_rom.md): every ROM it fits (up to 64 bits wide, 4 or more
    /// words per plane) is built as a wave ROM with this many planes (1, 2 or 4): 6
    /// blocks³ per bit in the array instead of 48, access 3 rt per word of a plane.
    /// unset = the classic ROM
    rom_wave: Option<i32> = None,
    /// tape banks (docs/dense_rom.md): words per plane of one stack, 16 or 32, for
    /// every bank. unset = 32 with an output row (LATENCY 2) unless its period floor
    /// x `signoff.period.margin` is above `signoff.period.period_rt` and 16 words
    /// meet it; 16 without the output row (`CellLibrary::tape_shape`)
    tape_slots: Option<i32> = None,
    /// tape banks with an output row: when D is final after the clock's fall. late =
    /// the row's lock pulse walks with the data (shortest inner path, for fast clocks of
    /// small designs); early = it takes the fastest line (D earlier by 25 to 40 rt, the
    /// inner path longer by as much, for engines whose own first stage reads D)
    tape_out: TapeOut = TapeOut::Late,
    /// RAM macro: number of stacked planes (banks) for every RAM, a power of two
    /// clamped to the shape; auto = the lowest estimated access with at most 2 planes
    /// up to 128 words (the body then fits a layer of the stack) and at most 16 above
    /// (`ram::pick_planes`, docs/ram_macro.md)
    ram_planes: Option<i32> = None,
    /// shift loop macro: most scheduled block ticks one loop may run per game tick
    /// (Java Edition runs 65,536 in the whole world); layers and rail repeaters are
    /// picked for the smallest box within it (`shift::pick`, docs/ram_macro.md 8.4)
    shift_ticks: u32 = crate::celllib::shift::TICK_BUDGET,
    /// shift loop macro: number of layers for every loop, 1 to 8; auto = the pick above
    shift_layers: Option<i32> = None,
    /// stacked layers (3 or more): macros whose bodies go inside the stack instead of under
    /// it (pins on layer t >= 2, body in layer t - 1). auto = those that shrink the die,
    /// off = none, all = every macro (docs/routing_3d.md)
    stack: MacroStack = MacroStack::Auto,
    /// `stack: auto` thresholds: a macro moves inside only if that makes the die this
    /// much smaller (fraction), and none moves unless the die ends `stack_min_gain`
    /// smaller (docs/routing_3d.md section 5.5)
    stack_step_gain: f64 = 0.02,
    stack_min_gain: f64 = 0.10,
});

section!(
    /// Router knobs (Hammer: `par.inputs` routing keys).
    Route {
        /// A* staircase / bend cost. AGNI_VIA_PENALTY / AGNI_BEND_PENALTY
        via_penalty: Option<u32> = None,
        bend_penalty: Option<u32> = None,
        /// stacked layers: a search window keeps to the layers of the connection's two ends
        /// plus this many layers each side; unset = 0 above 2 layers, else every level; a
        /// value >= the layer count = every level (docs/routing_3d.md)
        y_confine: Option<u32> = None,
        /// stacked layers: for a connection whose two ends are on different layers the A*
        /// heuristic counts a level as a staircase step (one move + the via penalty);
        /// unset = on above 2 layers (docs/routing_3d.md section 5.4)
        climb_h: Option<bool> = None,
        /// strict own-cell contact rule; auto = large designs. AGNI_STRICT_HAZARD
        strict_hazard: Option<bool> = None,
        /// pin / source stub depth; auto = 2 large, 1 small. AGNI_PIN_STUB_DEPTH / AGNI_SRC_STUB_DEPTH
        pin_stub_depth: Option<i32> = None,
        src_stub_depth: Option<i32> = None,
        /// AGNI_PIN_SUPPORT_CLAIMS
        pin_support_claims: bool = true,
        /// reactive corridor sink minimum; auto = 1 large, 3 small. AGNI_CORRIDOR_MIN
        corridor_min: Option<usize> = None,
        /// AGNI_CORRIDOR_OWNED
        corridor_owned: bool = false,
        /// strength-banded pin-funnel A*. AGNI_BAND
        band: bool = true,
        /// AGNI_HARD_BAND
        hard_band: bool = true,
        /// AGNI_SINK_BOOST
        sink_boost: bool = true,
        /// no wire resting directly on a cell block (DRC.SUP.1 hazard); false
        /// is a diagnostic only. AGNI_CELL_TOP_GUARD
        cell_top_guard: bool = true,
        /// overrides the router's max_iterations. AGNI_MAX_ITER
        max_iter: Option<usize> = None,
        full_state: FullState = FullState::default(),
        cap: Cap = Cap::default(),
        tube: Tube = Tube::default(),
        strip: Strip = Strip::default(),
        timing_route: TimingRoute = TimingRoute::default(),
        negotiation: Negotiation = Negotiation::default(),
        repair: Repair = Repair::default(),
        parallel: Parallel = Parallel::default(),
        spine: Spine = Spine::default(),
        /// low-skew clock / reset distribution (src/router/ctree.rs, docs/clock_tree.md):
        /// off (the clock is an ordinary net), htree (a pruned H-tree on dedicated layers
        /// above the routing stack, matched repeater counts, balanced drops: zero skew) or
        /// fishbone (trunk + ribs on the same layers: arrival = distance from the port / 14,
        /// local skew bounded by distance)
        clock_tree: ClockTree = ClockTree::Off,
        tree: Tree = Tree::default(),
        lattice: Lattice = Lattice::default(),
    }
);

section!(FullState {
    /// AGNI_FULL_STATE_RETRY
    retry: bool = false,
    /// AGNI_FULL_STATE_POPS
    pops: usize = 2_000_000,
});

section!(Cap {
    /// AGNI_CAP_MODE
    mode: CapMode = CapMode::Window,
    /// AGNI_CAP_MULT
    mult: usize = 4,
});

section!(Tube {
    /// AGNI_TUBE
    enable: bool = true,
    /// AGNI_TUBE_MIN / AGNI_TUBE_TILE / AGNI_TUBE_DILATE
    min_dist: i64 = 96,
    tile: i64 = 8,
    dilate: i64 = 1,
});

section!(Strip {
    /// search cost per wire cell for through traffic in the port strip (the rows north of
    /// the first cell row, where every pad and the first row's input pins are reached
    /// from), from the hard pass on; 0 = off (docs/port_strip.md)
    cost: u32 = 0,
    /// a connection uses the strip free of that cost within this many columns of its two ends
    reach: i32 = 16,
    /// strip evacuation: when sink repair leaves a pad or a first-row pin unrouted, every
    /// branch with through traffic in the strip is ripped, the strip gets this cost and
    /// the sinks are routed again, then the repair tiers run once more; kept only if
    /// fewer sinks are left. 0 = off. A design the tiers close is not touched.
    repair_cost: u32 = 4,
});

section!(TimingRoute {
    /// AGNI_TIMING_ROUTE
    enable: bool = false,
    /// AGNI_TR_NETS / AGNI_TR_ROUNDS / AGNI_TR_WINDOW (% of the worst path)
    nets: usize = 40,
    rounds: usize = 4,
    window_pct: usize = 15,
});

section!(Negotiation {
    /// run negotiation on large designs too. AGNI_NEG
    large: bool = false,
    /// AGNI_NEG_PROCESS_CAP
    process_cap: usize = 60_000,
    /// wall-clock bound (non-deterministic). AGNI_NEG_MAX_SECS
    max_secs: Option<f64> = None,
    /// AGNI_NEG_NO_IMPROVE
    no_improve: usize = 1_200,
    /// AGNI_NEG_VICTIM_FIRST
    victim_first: bool = false,
});

section!(Repair {
    /// tiered sink repair; auto = large designs. AGNI_SINK_REPAIR
    enable: Option<bool> = None,
    /// AGNI_REPAIR_POPS
    pops: u64 = 4_000_000_000,
    /// AGNI_REPAIR_SINK_POPS
    sink_pops: u64 = 80_000_000,
    /// AGNI_REPAIR_TRIES
    tries: usize = 6,
    /// AGNI_REPAIR_PENALTY
    penalty: u32 = 60,
    /// AGNI_REPAIR_FREEZE
    freeze: usize = 2000,
    /// AGNI_REPAIR_RIPS
    rips: usize = 24,
    /// AGNI_REPAIR_PASSES
    passes: usize = 16,
    /// highest tier; auto = all. AGNI_REPAIR_TIER
    tier: Option<usize> = None,
    /// AGNI_REPAIR_VERIFY
    verify: bool = false,
});

section!(Parallel {
    /// AGNI_PAR_MIN_NETS
    min_nets: usize = 500,
    /// worker threads; auto = half the CPUs, 1..8. AGNI_THREADS
    threads: Option<usize> = None,
    /// AGNI_PAR_BATCH (auto = 8 x threads)
    batch: Option<usize> = None,
    /// AGNI_PAR_VERIFY
    verify: bool = false,
    /// AGNI_SPEC_TILES
    spec_tiles: bool = false,
    /// AGNI_NET_RETRY
    net_retry: bool = false,
});

section!(Spine {
    /// AGNI_CLOCK_SPINE
    enable: bool = false,
    /// AGNI_SPINE_MIN_SINKS
    min_sinks: usize = 200,
    /// AGNI_SPINE_PAD_DELAYS
    pad_delays: bool = false,
    /// AGNI_SPINE_BALANCE
    balance: bool = false,
    /// AGNI_SPINE_OTHERS
    others: bool = false,
    /// AGNI_SPINE_NOPAD
    nopad: bool = false,
    /// AGNI_SPINE_STUB_MAX / AGNI_SPINE_Y / AGNI_SPINE_REP
    stub_max: i32 = 16,
    y: i32 = 6,
    rep: i32 = 8,
});

section!(Tree {
    /// H-tree leaf tile: recursion stops when a tile is at most this many blocks on both sides
    tile: i32 = 32,
    /// fishbone: rib pitch (blocks between ribs across the trunk)
    rib: i32 = 20,
    /// clock nets (a sink on a sequential C pin) with fewer sinks keep ordinary routing
    min_sinks: usize = 32,
    /// also build a tree for every net driven by a top-level input port with at least
    /// `reset_min_sinks` sinks (resetn): its arrival matches the clock's insertion delay
    reset: bool = false,
    reset_min_sinks: usize = 64,
    /// raise drop repeater delays so every sink of a tree has the same arrival
    balance: bool = true,
    /// useful skew (src/sim/skew.rs): after routing, set the clock net's repeater
    /// delays (1..4 rt) to the schedule that minimises the raw sign-off period
    skew: bool = false,
    /// clock pad position with a tree: row (netlist order on the port row) or mid
    /// (middle of the north edge, swapping with the port bit there)
    clock_port: ClockPort = ClockPort::Row,
    /// H-tree repeater gap (blocks between repeaters on tree lines, at most 14):
    /// insertion delay ~ path length / gap
    gap: i32 = 13,
    /// gpl's placement-STA clock model with clock_tree htree: uniform arrival (no skew)
    /// instead of Manhattan distance from the clock port (`flow`; fishbone keeps the
    /// distance model, which it implements)
    gpl_uniform_clock: bool = true,
    /// gpl's placement STA times the I/O arcs (input ports, output ports) with
    /// clock_tree htree; false: register paths only (`--io-untimed`; with
    /// signoff.port_clock tree the skew schedule places the I/O frame)
    gpl_io_timing: bool = true,
    /// with clock_tree htree and S > 0: gpl's input ports arrive S - 2 rt before the
    /// flops' clock (`--in-rt`), the skew range the schedule can put between the I/O
    /// frame and late-clocked capture flops (signoff.port_clock tree); 0 = off
    gpl_io_slack: i32 = 0,
});

section!(Lattice {
    /// AGNI_LATTICE_LAYERS / AGNI_LATTICE_GAP_X / AGNI_LATTICE_GAP_Z
    layers: i32 = 5,
    gap_x: i32 = 2,
    gap_z: i32 = 6,
});

section!(
    /// Sign-off (Hammer: `drc`, `sim` and timing keys).
    Signoff {
        /// the engine that is the truth for the in-world run
        engine: Engine = Engine::MchprsRedpiler,
        /// vanilla parity mode of the MCHPRS fork (torch burnout in-world, no
        /// dust-to-dust vertical conduction, tick-order race check; sim-mc fails
        /// on a race). Also on with engine mchprs-fork-vanilla. AGNI_VANILLA_PARITY
        parity: bool = false,
        /// route and check under the vanilla-Minecraft rule set (VAN/ANA DRC,
        /// settled vanilla schem, torch-burnout sign-off). AGNI_VANILLA=0 turns it off
        vanilla_rules: bool = true,
        /// DRC/ERC deck: auto (large designs), on, off. AGNI_DRC
        drc: Auto3 = Auto3::Auto,
        /// AGNI_DRC_STUB_DEPTH / AGNI_DRC_EXAMPLES
        drc_stub_depth: i32 = 2,
        drc_examples: usize = 8,
        /// layout-vs-schematic (docs/lvs.md): extract the netlist from the
        /// exported schematic alone and compare it with the Yosys netlist;
        /// any difference fails sign-off
        lvs: bool = true,
        /// router invariant checker. AGNI_CHECK
        router_check: bool = true,
        /// sign-off contract (docs/signoff.md): two-speed = state, macro
        /// contents and ports at the published STA period, every pin at the
        /// slower settled period; lockstep = every pin at one period,
        /// max(STA x margin, settled) (the rule before 2026-12-03). `--signoff`
        contract: Contract = Contract::TwoSpeed,
        /// port timing reference (docs/clock_tree.md): pad = the clock lever
        /// (inputs `apply` rt after its rise, outputs sampled 1 rt before the
        /// next rise); tree = the clock as it reaches the design (source-
        /// synchronous: the I/O frame lags the lever by the earliest clock
        /// arrival at any sink, so a clock tree's insertion delay is not paid
        /// on the I/O paths; the lag is reported as the port latency)
        port_clock: PortClock = PortClock::Pad,
        period: Period = Period::default(),
        lockstep: Lockstep = Lockstep::default(),
        /// torch-burnout sign-off (VAN.BURN.2, docs/vanilla_compat.md section 3):
        /// `window` (default), `full` or `off`; `signoff.burnout: full` is
        /// short for `signoff.burnout.mode: full`
        burnout: Burnout = Burnout::default(),
        /// torches to give glitch filters before the first sign-off round, as if the burnout
        /// measurement had found them: lists of `sim-world --hot-out` made on this route with other
        /// programs, `FILE[,FILE...]`, `FILE@N` = the torches with N turn-offs or more
        burn_torches: Option<String> = None,
        /// the longest clock period (rt) `burn_torches` may lead to: the torches at vanilla's limit
        /// come first, then those with the most slack, and one whose filter would pass this period
        /// keeps none and is listed. Unset: every listed torch is filtered
        burn_period: Option<u32> = None,
        /// print the N worst timing endpoints. AGNI_TIMING
        timing_report: Option<usize> = None,
        /// after routing, slow the repeaters of hold-critical data wires (1 ->
        /// up to 4 rt, no block moves) so that the clock high time, which is
        /// part of the period, can come down to its floor (docs/hold_pad.md)
        hold_pad: bool = false,
    }
);

section!(Period {
    /// sta: (raw STA period) x margin, at least the every-pin-settled bound; fixed: `period_rt`
    policy: PeriodPolicy = PeriodPolicy::Sta,
    /// raw STA x margin = the published period (`--sta-margin`; 1.25 before
    /// 2026-12-03, docs/signoff.md section 2)
    margin: f64 = 1.10,
    period_rt: Option<u32> = None,
    high_rt: Option<u32> = None,
    /// hold slack the clock high time and the input delay are planned for. A pin behind a
    /// slowed repeater (a glitch filter, hold padding) gets that repeater's delay at least,
    /// and `signoff.hold_pad` does nothing below 4 rt (docs/hold_pad.md section 2.2)
    hold_margin_rt: i32 = 16,
    in_lead_rt: Option<u32> = None,
    apply_delay_rt: Option<u32> = None,
    /// extra periods to try (`--sweep-rt`)
    sweep_rt: Vec<u32> = Vec::new(),
    /// after sign-off, repeat the at-speed check at these fractions of the
    /// raw STA period (evidence only, never the verdict). `--sweep-frac`
    sweep_frac: Vec<f64> = Vec::new(),
});

section!(Lockstep {
    /// compare every cell pin with gate level each cycle (cpu tests)
    enable: bool = true,
    /// divergent cycles to dump
    dump: usize = 3,
    /// follow late pins to see whether they settle. AGNI_LOCKSTEP_SETTLE
    settle_watch: bool = false,
});

/// Torch-burnout sign-off policy (VAN.BURN.2): the vanilla rule applied to
/// every torch turn-off of the published-period (first) sign-off run.
/// `engine` says where the turn-offs come from: `redpiler` (default), the
/// compiled engine's own turn-off log, on the run the lockstep checks, every
/// cycle of it; or `interp`, MCHPRS's interpreted engine, which is slow, so
/// `mode` rations it: `window` interprets `window` cycles, from reset (reset
/// and the start of the program) and, with `hot`, half of them at the stretch
/// where the VAN.BURN.1 workload estimate is highest, the rest on redpiler;
/// `full` interprets that whole run. A backend that cannot log every torch
/// falls back to `interp` on its own. `off` does not measure (experiments:
/// torch burnout is then UNVERIFIED).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(from = "BurnoutRepr")]
pub struct Burnout {
    pub mode: BurnMode,
    /// cycles (clock periods; one test vector each) measured in all
    pub window: u32,
    /// split `window` in two: half from reset, half at the most toggle-heavy
    /// stretch (VAN.BURN.1 workload)
    pub hot: bool,
    /// measured-burnout repair (docs/vanilla_compat.md section 3.2): when the
    /// measurement finds a burnout, the nets into the burning torch's cell get a
    /// glitch filter (a routed repeater at delay 4) and sign-off runs again,
    /// at most this many times; 0 = a measured burnout fails at once
    pub repair: u32,
    /// turn-offs of one torch within 30 rt that count as a burnout: 8 is
    /// vanilla's rule; 7 or less keeps a reserve (and repairs down to it)
    pub limit: u32,
    /// where the turn-offs are counted: `redpiler` (its turn-off log, every
    /// cycle, at redpiler speed; `interp` when the backend cannot log) or
    /// `interp` (the interpreted engine over the `mode` windows, the only
    /// way before 2026-12-23)
    pub engine: BurnEngine,
}

impl Default for Burnout {
    fn default() -> Self {
        Self { mode: BurnMode::Window, window: 200, hot: true, repair: 2, limit: 8, engine: BurnEngine::Redpiler }
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct BurnoutKeys {
    mode: BurnMode,
    window: u32,
    hot: bool,
    repair: u32,
    limit: u32,
    engine: BurnEngine,
}

impl Default for BurnoutKeys {
    fn default() -> Self {
        let d = Burnout::default();
        Self { mode: d.mode, window: d.window, hot: d.hot, repair: d.repair, limit: d.limit, engine: d.engine }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum BurnoutRepr {
    Mode(BurnMode),
    Keys(BurnoutKeys),
}

impl From<BurnoutRepr> for Burnout {
    fn from(r: BurnoutRepr) -> Self {
        match r {
            BurnoutRepr::Mode(mode) => Self { mode, ..Self::default() },
            BurnoutRepr::Keys(k) => {
                Self { mode: k.mode, window: k.window, hot: k.hot, repair: k.repair, limit: k.limit, engine: k.engine }
            }
        }
    }
}

section!(
    /// The test the design runs in sign-off (Hammer: `sim.inputs`).
    Test {
        /// none (route + DRC + hold only), settle (sim-mc: combinational
        /// vectors, settle after each input change), vectors (sim-mc-lockstep),
        /// cpu (sim-cpu-mc, picorv32 bus), wishbone (sim-cpu-mc --wb-program)
        kind: TestKind = TestKind::None,
        /// .tv file (settle, vectors)
        vectors: Option<String> = None,
        /// settle: game ticks after each input change (upper bound)
        settle_ticks: Option<u32> = None,
        max_vectors: Option<usize> = None,
        /// program images (cpu): `--program`
        programs: Vec<String> = Vec::new(),
        /// wishbone image and expected stores
        wb_program: Option<String> = None,
        wb_expect: Option<String> = None,
        reset_cycles: Option<u32> = None,
        cycles: Option<u32> = None,
        /// further sign-off command arguments, passed through verbatim
        extra_args: Vec<String> = Vec::new(),
    }
);

section!(
    /// Diagnostics: never change a full route's result (sampling does: see
    /// `Config::warnings`).
    Diag {
        /// AGNI_PROF
        prof: bool = false,
        /// AGNI_FAIL_DIAG (path)
        fail_diag: Option<String> = None,
        /// AGNI_DUMP_ROUTES (path)
        dump_routes: Option<String> = None,
        /// AGNI_ROUTE_FIRST_N / AGNI_ROUTE_SAMPLE / AGNI_ROUTE_STRATA
        route_first_n: Option<usize> = None,
        route_sample: Option<usize> = None,
        route_strata: Option<String> = None,
        /// AGNI_CKPT_SAVE / AGNI_CKPT_LOAD (paths)
        ckpt_save: Option<String> = None,
        ckpt_load: Option<String> = None,
        /// AGNI_DRC_PROBE (x,y,z)
        drc_probe: Option<String> = None,
        /// AGNI_DRC_LOOP_DUMP
        drc_loop_dump: bool = false,
        /// route-only stacking audit at the hard-pass end and every accepted
        /// sink repair. AGNI_STACK_AUDIT
        stack_audit: bool = false,
        /// after routing, print what the macro bodies inside the stack cost: connections
        /// forced round a body, their wire and repeater delay, and the period without them
        /// (`sim::walls`, docs/routing_3d.md section 5.6)
        wall_report: bool = false,
        /// AGNI_MC_PULSE
        mc_pulse: bool = false,
        /// sink-repair checkpoint, to iterate on what follows the repair tiers: if the file
    /// exists, the state after the tiers is loaded from it and they are skipped; if not,
    /// it is written when the tiers end with failed sinks (same fingerprint as `ckpt_save`)
    repair_ckpt: Option<String> = None,
    /// VAN.BURN.2 windows given explicitly, in cycles: "a-b,c-d" = [a, b) and [c, d)
        /// measured (on either engine) instead of what `signoff.burnout` selects
        burn_cycles: Option<String> = None,
        /// "x,y,z[;x,y,z...]" (route coordinates): every redstone component of the
        /// cells holding these blocks is traced through the interpreted windows and
        /// printed around the hottest torch windows (VAN.BURN.2 diagnosis; the
        /// measurement then runs on the interpreted engine)
        burn_probe: Option<String> = None,
        /// run the torch-burnout run twice, on redpiler with its turn-off log and on
        /// the interpreted engine, over the same cycles (the `signoff.burnout` windows),
        /// and fail unless both saw the same turn-offs (VAN.BURN.2 engine check)
        burn_compare: bool = false,
        /// stop the process right after the clock/reset trees are built (route.clock_tree
        /// experiments: drop statistics without the rest of the flow)
        tree_only: bool = false,
        /// route only the clock nets; every other net keeps its pin claims and lays no
        /// wire. The clock as the router lays it on this placement with nothing in its
        /// way, for the placement pick (docs/hold_pad.md)
        clock_only: bool = false,
        /// write the hold problem of the routed design to this path (JSON): clock arrival
        /// per sequential cell, capture pins, the min-delay graph with the routed wire
        /// delay and the pin-to-pin distance of every connection (route-bench)
        hold_dump: Option<String> = None,
        /// signoff.hold_pad slows only wires that end in capture pins alone, none into a gate
        /// (to tell the two apart when a padded design fails sign-off)
        hold_pad_caps_only: bool = false,
        /// AGNI_LATTICE_DIAG / AGNI_LATTICE_VERBOSE / AGNI_LATTICE_FUZZ_TRIALS
        lattice_diag: bool = false,
        lattice_verbose: bool = false,
        lattice_fuzz_trials: Option<usize> = None,
    }
);

section!(
    /// External tools used by `flow`.
    Tools {
        python: String = "python".into(),
        gpl: String = "tools/gpl/gpl.py".into(),
    }
);

macro_rules! enum_kebab {
    ($(#[$m:meta])* $name:ident { $($v:ident = $s:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
        pub enum $name { $(#[serde(rename = $s)] $v),* }
        impl $name {
            pub fn as_str(self) -> &'static str { match self { $(Self::$v => $s),* } }
        }
    };
}

enum_kebab!(DffMode { Auto = "auto", Fall = "fall", Classic = "classic", Pulse = "pulse" });
enum_kebab!(CellVariant { Std = "std", Cmp = "cmp" });
enum_kebab!(TapeOut { Late = "late", Early = "early" });
enum_kebab!(RegfileMap { None = "none", Macro = "macro" });
enum_kebab!(PlaceEngine { Gpl = "gpl", Anneal = "anneal", Rows = "rows" });
enum_kebab!(MacroPlace { Tier = "tier", Edge = "edge" });
enum_kebab!(MacroStack { Auto = "auto", Off = "off", All = "all" });
enum_kebab!(GplMacroPlace { Push = "push", Sa = "sa", Pack = "pack" });
enum_kebab!(MacroLegal { Slots = "slots", Pack = "pack", Auto = "auto" });
enum_kebab!(ClockTree { Off = "off", Htree = "htree", Fishbone = "fishbone" });
enum_kebab!(ClockPort { Row = "row", Mid = "mid" });
enum_kebab!(PortClock { Pad = "pad", Tree = "tree" });
enum_kebab!(CapMode { Window = "window", Fixed = "fixed" });
enum_kebab!(Auto3 { Auto = "auto", On = "on", Off = "off" });
enum_kebab!(PeriodPolicy { Sta = "sta", Fixed = "fixed" });
enum_kebab!(Contract { TwoSpeed = "two-speed", Lockstep = "lockstep" });
enum_kebab!(BurnMode { Window = "window", Full = "full", Off = "off" });
enum_kebab!(BurnEngine { Redpiler = "redpiler", Interp = "interp" });
enum_kebab!(TestKind { None = "none", Settle = "settle", Vectors = "vectors", Cpu = "cpu", Wishbone = "wishbone" });
enum_kebab!(
    /// `mchprs-redpiler` / `mchprs-interp`: the MCHPRS fork (f6a82d6; f5cd320
    /// before 2026-12-23) in legacy mode = upstream MCHPRS behaviour, in process.
    /// `mchprs-fork-vanilla`: the same fork in vanilla parity mode (redpiler).
    /// `vanilla`: a vanilla Minecraft server (not built).
    Engine {
        MchprsRedpiler = "mchprs-redpiler",
        MchprsInterp = "mchprs-interp",
        MchprsForkVanilla = "mchprs-fork-vanilla",
        Vanilla = "vanilla",
    }
);

impl Signoff {
    /// MCHPRS fork parity mode: `parity`, or the fork-vanilla engine.
    pub fn vanilla_parity(&self) -> bool {
        self.parity || self.engine == Engine::MchprsForkVanilla
    }
}

impl Engine {
    /// `--backend` value of the in-process harness, or an error for an
    /// engine this build cannot run.
    pub fn backend(self) -> Result<&'static str> {
        match self {
            Engine::MchprsRedpiler => Ok("redpiler"),
            Engine::MchprsInterp => Ok("interp"),
            Engine::MchprsForkVanilla => Ok("redpiler"),
            e => bail!(
                "signoff.engine '{}' is not available in this build (the in-process engines are mchprs-redpiler, mchprs-interp and mchprs-fork-vanilla)",
                e.as_str()
            ),
        }
    }
}

// ---------------------------------------------------------------------------
// The deprecated environment table: every AGNI_* name, its key, and how its
// string maps to the typed value. The conversions reproduce what the code
// accepted before (`v == "1"`, `v != "0"`, presence, numbers), except that a
// value the old code would have silently ignored is now an error.

#[derive(Clone, Copy)]
enum Kind {
    /// on iff the value is "1" (old `v == "1"`)
    On1,
    /// on unless the value is "0" (old `v != "0"`)
    Off0,
    /// on when set at all (old `is_ok()`)
    Present,
    Int,
    Float,
    Str,
    /// fixed string -> JSON value table
    Map(&'static [(&'static str, &'static str)]),
}

use Kind::*;

pub const LARGE: &str = "flow.large_nets";

static ENV: &[(&str, &str, Kind)] = &[
    // synthesis / library
    ("AGNI_DFF", "synthesis.dff", Map(&[("fall", "\"fall\""), ("classic", "\"classic\""), ("auto", "\"auto\""), ("pulse", "\"pulse\"")])),
    ("AGNI_CELL_XOR", "synthesis.cells.xor", Map(&[("cmp", "\"cmp\""), ("std", "\"std\"")])),
    ("AGNI_CELL_MUX", "synthesis.cells.mux", Map(&[("cmp", "\"cmp\""), ("std", "\"std\"")])),
    ("AGNI_MEM_MACRO", "synthesis.memories.regfile", Map(&[("1", "\"macro\""), ("0", "\"none\"")])),
    ("AGNI_LARGE_NETS", LARGE, Int),
    // placement
    ("AGNI_3D", "place.layers", Map(&[("1", "2"), ("0", "1")])),
    ("AGNI_TARGET_UTIL", "place.target_util", Float),
    ("AGNI_MACRO_PACK", "place.macro_pack", Float),
    ("AGNI_DIE_SCALE", "place.die_scale", Float),
    ("AGNI_SPACING_X", "place.spacing_x", Int),
    ("AGNI_SPACING_Z", "place.spacing_z", Int),
    ("AGNI_SPACING_Z_OVERRIDE", "place.spacing_z_override", Int),
    ("AGNI_ONLY_SPACING", "place.only_spacing", Int),
    ("AGNI_PORT_PITCH", "place.port_pitch", Int),
    // macros
    ("AGNI_MACRO_PLACE", "macros.placement", Map(&[("tier", "\"tier\""), ("edge", "\"edge\"")])),
    ("AGNI_MACRO_CACHE", "macros.cache", Str),
    ("AGNI_ROM_MUX", "macros.rom_mux", Int),
    // router
    ("AGNI_VIA_PENALTY", "route.via_penalty", Int),
    ("AGNI_BEND_PENALTY", "route.bend_penalty", Int),
    ("AGNI_STRICT_HAZARD", "route.strict_hazard", On1),
    ("AGNI_PIN_STUB_DEPTH", "route.pin_stub_depth", Int),
    ("AGNI_SRC_STUB_DEPTH", "route.src_stub_depth", Int),
    ("AGNI_PIN_SUPPORT_CLAIMS", "route.pin_support_claims", Off0),
    ("AGNI_CORRIDOR_MIN", "route.corridor_min", Int),
    ("AGNI_CORRIDOR_OWNED", "route.corridor_owned", Off0),
    ("AGNI_BAND", "route.band", Off0),
    ("AGNI_VANILLA", "signoff.vanilla_rules", Off0),
    ("AGNI_HARD_BAND", "route.hard_band", Off0),
    ("AGNI_SINK_BOOST", "route.sink_boost", Off0),
    ("AGNI_CELL_TOP_GUARD", "route.cell_top_guard", Off0),
    ("AGNI_MAX_ITER", "route.max_iter", Int),
    ("AGNI_FULL_STATE_RETRY", "route.full_state.retry", On1),
    ("AGNI_FULL_STATE_POPS", "route.full_state.pops", Int),
    ("AGNI_CAP_MODE", "route.cap.mode", Map(&[("fixed", "\"fixed\""), ("window", "\"window\"")])),
    ("AGNI_CAP_MULT", "route.cap.mult", Int),
    ("AGNI_TUBE", "route.tube.enable", On1),
    ("AGNI_TUBE_MIN", "route.tube.min_dist", Int),
    ("AGNI_TUBE_TILE", "route.tube.tile", Int),
    ("AGNI_TUBE_DILATE", "route.tube.dilate", Int),
    ("AGNI_TIMING_ROUTE", "route.timing_route.enable", On1),
    ("AGNI_TR_NETS", "route.timing_route.nets", Int),
    ("AGNI_TR_ROUNDS", "route.timing_route.rounds", Int),
    ("AGNI_TR_WINDOW", "route.timing_route.window_pct", Int),
    ("AGNI_NEG", "route.negotiation.large", On1),
    ("AGNI_NEG_PROCESS_CAP", "route.negotiation.process_cap", Int),
    ("AGNI_NEG_MAX_SECS", "route.negotiation.max_secs", Float),
    ("AGNI_NEG_NO_IMPROVE", "route.negotiation.no_improve", Int),
    ("AGNI_NEG_VICTIM_FIRST", "route.negotiation.victim_first", Off0),
    ("AGNI_SINK_REPAIR", "route.repair.enable", On1),
    ("AGNI_REPAIR_POPS", "route.repair.pops", Int),
    ("AGNI_REPAIR_SINK_POPS", "route.repair.sink_pops", Int),
    ("AGNI_REPAIR_TRIES", "route.repair.tries", Int),
    ("AGNI_REPAIR_PENALTY", "route.repair.penalty", Int),
    ("AGNI_REPAIR_FREEZE", "route.repair.freeze", Int),
    ("AGNI_REPAIR_RIPS", "route.repair.rips", Int),
    ("AGNI_REPAIR_PASSES", "route.repair.passes", Int),
    ("AGNI_REPAIR_TIER", "route.repair.tier", Int),
    ("AGNI_REPAIR_VERIFY", "route.repair.verify", On1),
    ("AGNI_PAR_MIN_NETS", "route.parallel.min_nets", Int),
    ("AGNI_THREADS", "route.parallel.threads", Int),
    ("AGNI_PAR_BATCH", "route.parallel.batch", Int),
    ("AGNI_PAR_VERIFY", "route.parallel.verify", On1),
    ("AGNI_SPEC_TILES", "route.parallel.spec_tiles", On1),
    ("AGNI_NET_RETRY", "route.parallel.net_retry", On1),
    ("AGNI_CLOCK_SPINE", "route.spine.enable", On1),
    ("AGNI_SPINE_MIN_SINKS", "route.spine.min_sinks", Int),
    ("AGNI_SPINE_PAD_DELAYS", "route.spine.pad_delays", On1),
    ("AGNI_SPINE_BALANCE", "route.spine.balance", On1),
    ("AGNI_SPINE_OTHERS", "route.spine.others", On1),
    ("AGNI_SPINE_NOPAD", "route.spine.nopad", Present),
    ("AGNI_SPINE_STUB_MAX", "route.spine.stub_max", Int),
    ("AGNI_SPINE_Y", "route.spine.y", Int),
    ("AGNI_SPINE_REP", "route.spine.rep", Int),
    ("AGNI_LATTICE_LAYERS", "route.lattice.layers", Int),
    ("AGNI_LATTICE_GAP_X", "route.lattice.gap_x", Int),
    ("AGNI_LATTICE_GAP_Z", "route.lattice.gap_z", Int),
    // sign-off
    ("AGNI_DRC", "signoff.drc", Map(&[("1", "\"on\""), ("0", "\"off\"")])),
    ("AGNI_DRC_STUB_DEPTH", "signoff.drc_stub_depth", Int),
    ("AGNI_DRC_EXAMPLES", "signoff.drc_examples", Int),
    ("AGNI_CHECK", "signoff.router_check", Off0),
    ("AGNI_VANILLA_PARITY", "signoff.parity", On1),
    ("AGNI_LOCKSTEP_SETTLE", "signoff.lockstep.settle_watch", On1),
    ("AGNI_TIMING", "signoff.timing_report", Int),
    // diagnostics
    ("AGNI_PROF", "diag.prof", On1),
    ("AGNI_FAIL_DIAG", "diag.fail_diag", Str),
    ("AGNI_DUMP_ROUTES", "diag.dump_routes", Str),
    ("AGNI_ROUTE_FIRST_N", "diag.route_first_n", Int),
    ("AGNI_ROUTE_SAMPLE", "diag.route_sample", Int),
    ("AGNI_ROUTE_STRATA", "diag.route_strata", Str),
    ("AGNI_CKPT_SAVE", "diag.ckpt_save", Str),
    ("AGNI_CKPT_LOAD", "diag.ckpt_load", Str),
    ("AGNI_DRC_PROBE", "diag.drc_probe", Str),
    ("AGNI_DRC_LOOP_DUMP", "diag.drc_loop_dump", Present),
    ("AGNI_STACK_AUDIT", "diag.stack_audit", On1),
    ("AGNI_MC_PULSE", "diag.mc_pulse", Present),
    ("AGNI_LATTICE_DIAG", "diag.lattice_diag", Present),
    ("AGNI_LATTICE_VERBOSE", "diag.lattice_verbose", Present),
    ("AGNI_LATTICE_FUZZ_TRIALS", "diag.lattice_fuzz_trials", Int),
];

/// The env -> key table, for docs and `config --env-table`.
pub fn env_table() -> Vec<(&'static str, &'static str)> {
    ENV.iter().map(|(e, k, _)| (*e, *k)).collect()
}

fn env_value(name: &str, raw: &str, kind: Kind) -> Result<Value> {
    let bool01 = |want: bool| -> Result<Value> {
        match raw {
            "0" | "false" => Ok(Value::Bool(false)),
            "1" | "true" => Ok(Value::Bool(true)),
            _ => bail!("{}={}: expected 0 or 1 (default {})", name, raw, if want { "on" } else { "off" }),
        }
    };
    Ok(match kind {
        On1 => bool01(false)?,
        Off0 => bool01(true)?,
        Present => Value::Bool(true),
        Int => {
            let v: i64 = raw.trim().parse().with_context(|| format!("{}={}: expected an integer", name, raw))?;
            Value::from(v)
        }
        Float => {
            let v: f64 = raw.trim().parse().with_context(|| format!("{}={}: expected a number", name, raw))?;
            Value::from(v)
        }
        Str => Value::String(raw.to_string()),
        Map(t) => match t.iter().find(|(k, _)| *k == raw) {
            Some((_, j)) => serde_json::from_str(j).unwrap(),
            None => bail!(
                "{}={}: expected one of {}",
                name,
                raw,
                t.iter().map(|(k, _)| *k).collect::<Vec<_>>().join(", ")
            ),
        },
    })
}

// ---------------------------------------------------------------------------
// Resolution

/// Where each non-default key came from, for the log and the manifest.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Provenance {
    pub files: Vec<String>,
    /// deprecated env vars that were set: (name, key, value)
    pub env: Vec<(String, String, String)>,
    pub sets: Vec<String>,
}

pub struct Resolved {
    pub cfg: Config,
    pub prov: Provenance,
}

fn set_path(root: &mut Value, path: &str, v: Value) -> Result<()> {
    let mut cur = root;
    let parts: Vec<&str> = path.split('.').collect();
    for (i, p) in parts.iter().enumerate() {
        let obj = cur
            .as_object_mut()
            .with_context(|| format!("config key '{}': '{}' is not a section", path, parts[..i].join(".")))?;
        if !obj.contains_key(*p) {
            bail!("unknown config key '{}' (no '{}')", path, p);
        }
        if i + 1 == parts.len() {
            obj.insert(p.to_string(), v);
            return Ok(());
        }
        cur = obj.get_mut(*p).unwrap();
    }
    unreachable!()
}

/// Keys whose value is taken whole (a free-form map, not a section to merge into).
const OPAQUE: &[&str] = &["place.pads"];

fn merge(dst: &mut Value, src: Value, at: &str) -> Result<()> {
    match src {
        Value::Object(m) => {
            for (k, v) in m {
                let path = if at.is_empty() { k.clone() } else { format!("{}.{}", at, k) };
                if OPAQUE.contains(&path.as_str()) {
                    if k.contains('.') {
                        // flattened (`place.pads: {...}` at the top level): the value still goes in whole
                        set_path(dst, &path, v)?;
                        continue;
                    }
                    let d = dst
                        .as_object_mut()
                        .with_context(|| format!("config key '{}': parent is not a section", path))?;
                    d.insert(k, v);
                    continue;
                }
                if k.contains('.') {
                    // Hammer-style flattened key
                    set_path(dst, &path, v)?;
                    continue;
                }
                let d = dst
                    .as_object_mut()
                    .with_context(|| format!("config key '{}': parent is not a section", path))?;
                match d.get_mut(&k) {
                    None => bail!("unknown config key '{}'", path),
                    Some(slot) if slot.is_object() && v.is_object() => merge(slot, v, &path)?,
                    Some(slot) => *slot = v,
                }
            }
            Ok(())
        }
        Value::Null => Ok(()),
        _ => bail!("config at '{}' must be a map", if at.is_empty() { "<root>" } else { at }),
    }
}

/// Resolve the configuration from files, env and `--set`s.
pub fn resolve(files: &[std::path::PathBuf], sets: &[String], env: &dyn Fn(&str) -> Option<String>) -> Result<Resolved> {
    let mut v = serde_json::to_value(Config::default())?;
    let mut prov = Provenance::default();
    for f in files {
        let text = std::fs::read_to_string(f).with_context(|| format!("reading config {}", f.display()))?;
        let y: serde_yaml_ng::Value =
            serde_yaml_ng::from_str(&text).with_context(|| format!("parsing {}", f.display()))?;
        let j: Value = serde_json::to_value(y)?;
        merge(&mut v, j, "").with_context(|| format!("in {}", f.display()))?;
        prov.files.push(f.display().to_string());
    }
    for (name, key, kind) in ENV {
        if let Some(raw) = env(name) {
            let val = env_value(name, &raw, *kind)?;
            set_path(&mut v, key, val)?;
            prov.env.push((name.to_string(), key.to_string(), raw));
        }
    }
    for s in sets {
        let (k, val) = s.split_once('=').with_context(|| format!("--set {}: expected key=value", s))?;
        let y: serde_yaml_ng::Value = serde_yaml_ng::from_str(val).with_context(|| format!("--set {}", s))?;
        set_path(&mut v, k.trim(), serde_json::to_value(y)?)?;
        prov.sets.push(s.clone());
    }
    let cfg: Config = serde_json::from_value(v).context("config")?;
    cfg.validate()?;
    Ok(Resolved { cfg, prov })
}

impl Config {
    /// Combinations that cannot work: an error, never a silent fallback.
    pub fn validate(&self) -> Result<()> {
        // 1 = 2D, 2 = two layers (docs/3d_two_layers.md); 4 and 8 are the
        // experimental stack of docs/routing_3d.md (gpl splits by recursive bisection)
        if !(1..=8).contains(&self.place.layers) {
            bail!("place.layers = {}: 1 to 8", self.place.layers);
        }
        if !(1..=64).contains(&self.place.starts) {
            bail!("place.starts = {}: 1 to 64", self.place.starts);
        }
        if self.place.restarts > 16 {
            bail!("place.restarts = {}: 0 to 16", self.place.restarts);
        }
        if (self.place.starts > 1 || self.place.restarts > 0) && self.place.macro_place != GplMacroPlace::Push {
            bail!(
                "place.macro_place: {} places one placement: not with place.starts > 1 or place.restarts > 0",
                self.place.macro_place.as_str()
            );
        }
        self.signoff.engine.backend()?;
        if self.place.target_util < 0.0 || self.place.target_util > 1.0 {
            bail!("place.target_util = {}: expected 0 (old rule) or a fraction in (0, 1]", self.place.target_util);
        }
        if !(self.place.macro_pack > 0.0 && self.place.macro_pack <= 1.0) {
            bail!("place.macro_pack = {}: expected a fraction in (0, 1]", self.place.macro_pack);
        }
        if !(2..=8).contains(&self.signoff.burnout.limit) {
            bail!("signoff.burnout.limit = {}: 2 to 8 (vanilla burns a torch at 8 turn-offs in 30 rt)", self.signoff.burnout.limit);
        }
        if !(self.place.wall_weight >= 0.0) {
            bail!("place.wall_weight = {}: expected 0 (off) or a positive weight", self.place.wall_weight);
        }
        if let Some(s) = self.macros.tape_slots {
            if s != 16 && s != 32 {
                bail!("macros.tape_slots = {}: 16 or 32 words per plane", s);
            }
        }
        for (k, v) in [("stack_step_gain", self.macros.stack_step_gain), ("stack_min_gain", self.macros.stack_min_gain)] {
            if !(0.0..1.0).contains(&v) {
                bail!("macros.{} = {}: expected a fraction in [0, 1)", k, v);
            }
        }
        if self.diag.burn_compare && (self.signoff.burnout.mode == BurnMode::Off || self.signoff.engine.backend()? != "redpiler") {
            bail!("diag.burn_compare compares redpiler's turn-off log with the interpreted engine: it needs signoff.burnout: window or full, and a redpiler signoff.engine");
        }
        if self.signoff.burnout.mode == BurnMode::Window && self.signoff.burnout.window == 0 {
            bail!("signoff.burnout.window = 0: use signoff.burnout: off to skip the measurement");
        }
        if self.signoff.period.policy == PeriodPolicy::Fixed && self.signoff.period.period_rt.is_none() {
            bail!("signoff.period.policy = fixed needs signoff.period.period_rt");
        }
        if let Some(p) = &self.place.pads {
            // the file must exist and parse; names and positions are checked against the
            // netlist by the placer
            p.load()?;
        }
        if !(0..=16).contains(&self.place.pad_clearance) {
            bail!("place.pad_clearance: {} is out of range (0..=16)", self.place.pad_clearance);
        }
        Ok(())
    }

    /// Settings that make a run not a full, signed-off result. Logged at
    /// start and stored in the manifest.
    pub fn warnings(&self) -> Vec<String> {
        let mut w = Vec::new();
        let d = &self.diag;
        if d.route_first_n.is_some() || d.route_sample.is_some() || d.route_strata.is_some() {
            w.push("diag.route_first_n/route_sample/route_strata: only a sample of nets is routed".into());
        }
        if d.clock_only {
            w.push("diag.clock_only: only the clock nets are routed".into());
        }
        if self.route.negotiation.max_secs.is_some() {
            w.push("route.negotiation.max_secs: a wall-clock bound makes the route machine-dependent".into());
        }
        if !self.signoff.router_check {
            w.push("signoff.router_check = false: router invariants are not checked".into());
        }
        if self.signoff.burnout.mode == BurnMode::Off && self.signoff.vanilla_rules {
            w.push("signoff.burnout = off: torch burnout (VAN.BURN.2) is not measured".into());
        }
        if !self.route.cell_top_guard {
            w.push("route.cell_top_guard = false: wires may rest on cell blocks (diagnostic)".into());
        }
        if self.signoff.drc == Auto3::Off {
            w.push("signoff.drc = off: the DRC/ERC deck does not run".into());
        }
        if !self.signoff.lvs {
            w.push("signoff.lvs = false: layout-vs-schematic does not run".into());
        }
        if self.place.die_scale.is_some() && self.place.target_util != Place::default().target_util {
            w.push("place.die_scale overrides place.target_util".into());
        }
        if self.diag.ckpt_load.is_some() {
            w.push("diag.ckpt_load: the hard pass is resumed from a checkpoint".into());
        }
        if self.diag.burn_cycles.is_some() {
            w.push("diag.burn_cycles: torch burnout (VAN.BURN.2) is measured over the given cycles only".into());
        }
        if self.diag.burn_compare {
            w.push("diag.burn_compare: the torch-burnout run is repeated on the interpreted engine".into());
        }
        if self.place.init.is_some() && self.place.seed != Place::default().seed {
            w.push("place.init is set: place.seed is ignored".into());
        }
        w
    }

    pub fn is_large(&self, n_nets: usize) -> bool {
        n_nets > self.flow.large_nets
    }

    /// FNV-1a 64 of the canonical JSON (sorted keys).
    pub fn hash(&self) -> String {
        format!("{:016x}", fnv(serde_json::to_string(self).unwrap().as_bytes()))
    }

    /// Hash of the sections that decide the routed layout (for checkpoints).
    pub fn layout_hash(&self) -> u64 {
        // a `place.pads` file counts by its contents, not by its path
        let mut place = self.place.clone();
        if let Some(p @ Pads::File(_)) = &self.place.pads {
            if let Ok(m) = p.load() {
                place.pads = Some(Pads::Map(m.into_iter().map(|(k, (x, z))| (k, [x, z])).collect()));
            }
        }
        let s = serde_json::to_string(&(&self.synthesis, &self.flow, &place, &self.macros, &self.route)).unwrap();
        fnv(s.as_bytes())
    }

    /// Non-default keys, `key = value`, sorted.
    pub fn diff_from_default(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let a = serde_json::to_value(self).unwrap();
        let b = serde_json::to_value(Config::default()).unwrap();
        fn walk(a: &Value, b: &Value, at: &str, out: &mut Vec<(String, String)>) {
            match (a, b) {
                (Value::Object(x), Value::Object(y)) => {
                    for (k, v) in x {
                        let p = if at.is_empty() { k.clone() } else { format!("{}.{}", at, k) };
                        walk(v, y.get(k).unwrap_or(&Value::Null), &p, out);
                    }
                }
                _ if a != b => out.push((at.to_string(), a.to_string())),
                _ => {}
            }
        }
        walk(&a, &b, "", &mut out);
        out
    }
}

pub fn fnv(b: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

// ---------------------------------------------------------------------------
// The process-wide instance

static CFG: OnceLock<Resolved> = OnceLock::new();

fn process_env(k: &str) -> Option<String> {
    #[allow(clippy::disallowed_methods)]
    std::env::var(k).ok()
}

/// Install the resolved configuration (once, at startup) and log it.
pub fn install(files: &[std::path::PathBuf], sets: &[String]) -> Result<&'static Resolved> {
    let r = resolve(files, sets, &process_env)?;
    for (name, key, raw) in &r.prov.env {
        eprintln!("WARNING deprecated: {}={} -> config key {} (set it in design.yaml or with --set)", name, raw, key);
    }
    if CFG.set(r).is_err() {
        bail!("configuration installed twice");
    }
    let r = CFG.get().unwrap();
    for w in r.cfg.warnings() {
        eprintln!("WARNING config: {}", w);
    }
    Ok(r)
}

/// The resolved configuration. Without `install` (unit tests, tools), the
/// defaults plus the deprecated env vars.
pub fn get() -> &'static Config {
    &resolved().cfg
}

pub fn resolved() -> &'static Resolved {
    CFG.get_or_init(|| match resolve(&[], &[], &process_env) {
        Ok(r) => r,
        Err(e) => panic!("configuration: {:#}", e),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn env_table_keys_exist_and_convert() {
        // every key in the table is a real path, and a typical value converts
        let base = serde_json::to_value(Config::default()).unwrap();
        for (name, key, kind) in ENV {
            let mut v = base.clone();
            let raw = match kind {
                Int => "3",
                Float => "0.5",
                Str => "x",
                Map(t) => t[0].0,
                _ => "1",
            };
            let val = env_value(name, raw, *kind).unwrap();
            set_path(&mut v, key, val).unwrap_or_else(|e| panic!("{}: {}", name, e));
            serde_json::from_value::<Config>(v).unwrap_or_else(|e| panic!("{} -> {}: {}", name, key, e));
        }
        let mut names: Vec<_> = ENV.iter().map(|e| e.0).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), ENV.len(), "duplicate env name");
    }

    #[test]
    fn env_table_is_documented() {
        let doc = std::fs::read_to_string("docs/config.md").unwrap();
        for (name, key, _) in ENV {
            let row = format!("| `{}` | `{}` |", name, key);
            assert!(doc.contains(&row), "docs/config.md lacks the row {}", row);
        }
    }

    fn d0() -> Config {
        resolve(&[], &[], &env_of(&[])).unwrap().cfg
    }

    #[test]
    fn precedence_and_semantics() {
        let dir = std::env::temp_dir().join("agni_cfg_test.yaml");
        std::fs::write(&dir, "place:\n  seed: 7\n  layers: 2\nroute.tube.enable: false\nsynthesis:\n  memories: {regfile: macro}\n").unwrap();
        let r = resolve(
            &[dir.clone()],
            &["place.seed=9".into()],
            &env_of(&[("AGNI_3D", "0"), ("AGNI_BAND", "0"), ("AGNI_CHECK", "2x")]),
        );
        assert!(r.is_err(), "AGNI_CHECK=2x must be an error");
        let r = resolve(&[dir], &["place.seed=9".into()], &env_of(&[("AGNI_3D", "0"), ("AGNI_BAND", "0")])).unwrap();
        assert_eq!(r.cfg.place.seed, 9);
        assert_eq!(r.cfg.place.layers, 1, "env overrides the file");
        assert!(!r.cfg.route.tube.enable, "flattened dotted key");
        assert!(!r.cfg.route.band);
        assert_eq!(r.cfg.synthesis.memories.regfile, RegfileMap::Macro);
        assert!(resolve(&[], &["place.sede=1".into()], &env_of(&[])).is_err());
        assert!(resolve(&[], &["signoff.engine=vanilla".into()], &env_of(&[])).is_err());
        // parity: off by default; the key, the env var or the fork-vanilla engine turn it on
        assert!(!d0().signoff.vanilla_parity());
        assert!(resolve(&[], &[], &env_of(&[("AGNI_VANILLA_PARITY", "1")])).unwrap().cfg.signoff.vanilla_parity());
        let fv = resolve(&[], &["signoff.engine=mchprs-fork-vanilla".into()], &env_of(&[])).unwrap().cfg;
        assert!(fv.signoff.vanilla_parity() && fv.signoff.engine.backend().unwrap() == "redpiler");
        // torch burnout: window of 200 cycles by default; the scalar form sets the mode
        assert_eq!(
            d0().signoff.burnout,
            Burnout { mode: BurnMode::Window, window: 200, hot: true, repair: 2, limit: 8, engine: BurnEngine::Redpiler }
        );
        let b = |sets: &[&str]| {
            let s: Vec<String> = sets.iter().map(|x| x.to_string()).collect();
            resolve(&[], &s, &env_of(&[])).map(|r| r.cfg.signoff.burnout)
        };
        assert_eq!(b(&["signoff.burnout=full"]).unwrap().mode, BurnMode::Full);
        assert_eq!(b(&["signoff.burnout=off"]).unwrap().window, 200);
        let w = b(&["signoff.burnout.window=50", "signoff.burnout.hot=false"]).unwrap();
        assert_eq!((w.mode, w.window, w.hot), (BurnMode::Window, 50, false));
        assert_eq!(b(&["signoff.burnout.repair=0"]).unwrap().repair, 0);
        assert_eq!(b(&["signoff.burnout.limit=7"]).unwrap().limit, 7);
        assert!(b(&["signoff.burnout.limit=9"]).is_err() && b(&["signoff.burnout.limit=1"]).is_err());
        assert!(b(&["signoff.burnout=sometimes"]).is_err());
        assert_eq!(b(&["signoff.burnout.engine=interp"]).unwrap().engine, BurnEngine::Interp);
        assert_eq!(b(&["signoff.burnout=full"]).unwrap().engine, BurnEngine::Redpiler);
        assert!(b(&["signoff.burnout.engine=fast"]).is_err());
        // the engine check needs two engines and a measurement
        assert!(b(&["diag.burn_compare=true"]).is_ok());
        assert!(b(&["diag.burn_compare=true", "signoff.burnout=off"]).is_err());
        assert!(b(&["diag.burn_compare=true", "signoff.engine=mchprs-interp"]).is_err());
        assert!(b(&["signoff.burnout.window=0"]).is_err());
        let y = std::env::temp_dir().join("agni_cfg_burn.yaml");
        std::fs::write(&y, "signoff:
  burnout: full
").unwrap();
        assert_eq!(resolve(&[y], &[], &env_of(&[])).unwrap().cfg.signoff.burnout.mode, BurnMode::Full);
        // vanilla rules: on by default, AGNI_VANILLA=0 (or the key) turns them off
        let d = resolve(&[], &[], &env_of(&[])).unwrap();
        assert!(d.cfg.signoff.vanilla_rules);
        assert_eq!(d.cfg.place.macro_pack, 0.5);
        assert!(!resolve(&[], &[], &env_of(&[("AGNI_VANILLA", "0")])).unwrap().cfg.signoff.vanilla_rules);
        assert!(resolve(&[], &[], &env_of(&[("AGNI_VANILLA", "1")])).unwrap().cfg.signoff.vanilla_rules);
        assert!(resolve(&[], &["place.macro_pack=0".into()], &env_of(&[])).is_err());
    }

    #[test]
    fn pads_and_lamps_keys() {
        // off by default
        assert!(d0().place.pads.is_none() && !d0().export.output_lamps && !d0().export.input_lamps);
        // a map in the file (port names with brackets), taken whole; a second file replaces it
        let dir = std::env::temp_dir();
        let a = dir.join("agni_cfg_pads_a.yaml");
        std::fs::write(&a, "place:\n  pads:\n    \"seg[0]\": [4, -12]\n    y: [8, -9]\nexport:\n  output_lamps: true\n").unwrap();
        let b = dir.join("agni_cfg_pads_b.yaml");
        std::fs::write(&b, "place:\n  pads: {\"seg[1]\": [0, -20]}\n").unwrap();
        let r = resolve(&[a.clone()], &[], &env_of(&[])).unwrap().cfg;
        assert!(r.export.output_lamps);
        let m = r.place.pads.as_ref().unwrap().load().unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(m["seg[0]"], (4, -12));
        let r = resolve(&[a, b.clone()], &[], &env_of(&[])).unwrap().cfg;
        let m = r.place.pads.as_ref().unwrap().load().unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m["seg[1]"], (0, -20));
        // a flattened key at the top level takes the map whole as well
        let c = dir.join("agni_cfg_pads_c.yaml");
        std::fs::write(&c, "place.pads: {\"seg[2]\": [6, -30]}\nplace.pad_clearance: 2\n").unwrap();
        let r = resolve(&[b.clone(), c], &[], &env_of(&[])).unwrap().cfg;
        let m = r.place.pads.as_ref().unwrap().load().unwrap();
        assert_eq!((m.len(), m["seg[2]"], r.place.pad_clearance), (1, (6, -30), 2));
        // a JSON file by path; a missing or malformed file is an error at resolve time
        let j = dir.join("agni_cfg_pads.json");
        std::fs::write(&j, "{\"a[3]\": [0, -9], \"b\": [2, -9]}").unwrap();
        let set = format!("place.pads={}", j.display().to_string().replace('\\', "/"));
        let r = resolve(&[], &[set], &env_of(&[])).unwrap().cfg;
        assert_eq!(r.place.pads.as_ref().unwrap().load().unwrap()["a[3]"], (0, -9));
        assert!(resolve(&[], &["place.pads=no/such/file.json".into()], &env_of(&[])).is_err());
        std::fs::write(&j, "{\"a\": [0]}").unwrap();
        let set = format!("place.pads={}", j.display().to_string().replace('\\', "/"));
        assert!(resolve(&[], &[set], &env_of(&[])).is_err());
        // the pads change the layout hash (a file by its contents), the lamps do not
        let with = resolve(&[], &["place.pads={y: [8, -9]}".into()], &env_of(&[])).unwrap().cfg;
        assert_ne!(with.layout_hash(), d0().layout_hash());
        std::fs::write(&j, "{\"y\": [8, -9]}").unwrap();
        let set = format!("place.pads={}", j.display().to_string().replace('\\', "/"));
        let file = resolve(&[], &[set.clone()], &env_of(&[])).unwrap().cfg;
        assert_eq!(file.layout_hash(), with.layout_hash());
        std::fs::write(&j, "{\"y\": [8, -10]}").unwrap();
        assert_ne!(resolve(&[], &[set], &env_of(&[])).unwrap().cfg.layout_hash(), with.layout_hash());
        assert!(resolve(&[], &["place.pad_clearance=-1".into()], &env_of(&[])).is_err());
        let lamps = resolve(&[], &["export.output_lamps=true".into()], &env_of(&[])).unwrap().cfg;
        assert_eq!(lamps.layout_hash(), d0().layout_hash());
        assert_ne!(lamps.hash(), d0().hash());
    }
}
