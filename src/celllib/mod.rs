use serde::Deserialize;
use std::collections::HashMap;

pub mod seq;
mod complex;
pub mod comparator;
pub mod mem;
pub mod rom;
pub mod bank;
pub mod wave;
pub mod ram;
pub mod shift;
pub mod macro_sta;
#[cfg(test)]
mod mem_tests;
#[cfg(test)]
mod rom_tests;
#[cfg(test)]
mod wave_tests;
#[cfg(test)]
mod bank_tests;
#[cfg(test)]
mod ram_tests;
#[cfg(test)]
mod shift_tests;
#[cfg(test)]
mod primitives_tests;

/// Cell type prefixes of the generated hard macros.
pub const SHIFT_PREFIX: &str = "$__AGNI_SHIFT_";
const MACRO_PREFIXES: [&str; 5] = ["$__AGNI_RF_", "$__AGNI_ROM_", "$__AGNI_RAM_", SHIFT_PREFIX, crate::netlist::tape::PREFIX];

/// Flop or generated macro: the outputs are registers. By name only, for code
/// that has no library at hand (`CellLibrary::is_seq` otherwise).
pub fn is_seq_type(t: &str) -> bool {
    t.contains("DFF") || MACRO_PREFIXES.iter().any(|p| t.starts_with(p))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pos3 {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl Pos3 {
    pub fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }
}

impl std::ops::Add for Pos3 {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self {
            x: self.x + rhs.x,
            y: self.y + rhs.y,
            z: self.z + rhs.z,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    North,
    South,
    East,
    West,
    Up,
    Down,
}

#[derive(Debug, Clone)]
pub struct CellDef {
    pub name: String,
    pub width: i32,  // x extent
    pub height: i32, // y extent
    pub depth: i32,  // z extent
    pub delay_ticks: u32,
    pub ports: Vec<CellPort>,
    pub blocks: Vec<BlockPlacement>,
}

#[derive(Debug, Clone)]
pub struct CellPort {
    pub name: String,
    pub direction: PortDirection,
    pub position: Pos3,
    pub facing: Direction,
    /// For input ports: the minimum redstone strength the routed net must
    /// DELIVER at this pin for the signal to reach every internal component
    /// the pin feeds. The pin wire fans out through the cell's own internal
    /// wires (pin -> ... -> the wire beside the first torch/repeater), and
    /// that farthest reading wire must still carry power >= 1. So the pin
    /// must arrive at `1 + (max wire-hops from pin to its internal wire
    /// tree's far end)`: NAND/OR/NOT = 1, XOR = 3, MUX = 4, DFF C = 5.
    /// Arriving weaker leaves the pin electrically "on" (power > 0) but
    /// starves the gate internals — the systematic sevenseg/mult4 bug.
    /// Computed from geometry in `register_builtins`; 1 for outputs.
    pub min_strength: i32,
    /// For output ports: the redstone strength this pin actually carries
    /// when the gate drives HIGH. Not every pin sits one hop from a torch:
    /// OR's Y is two wire hops past its repeater outputs (13) and MUX's Y
    /// is five hops down the merge row (10), while NOT/AND/NOR/XOR pins sit
    /// directly beside their output torch (15) and NAND/DFF one hop away
    /// (14). Assuming one global value overdrives the repeater budget on
    /// weak-pin nets and strands them one or more blocks short of their
    /// sink — the systematic sevenseg (OR/MUX) failure. Computed from
    /// geometry in `register_builtins`; unused for inputs.
    pub drive_strength: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PortDirection {
    Input,
    Output,
}

#[derive(Debug, Clone)]
pub struct BlockPlacement {
    pub pos: Pos3,
    pub block: String, // e.g. "minecraft:redstone_wire", "minecraft:repeater[facing=north,delay=1]"
}

/// Designs with more nets than this get the large-design defaults: the
/// falling-edge-launch flop and, in the router, 2-deep pin stubs, bounded
/// search windows and sink repair.
///
/// Was 2000 (picorv32-era). The small-design path does not scale far past the
/// suite (largest: 79 nets): fifo probes with 615, 1036 and 1873 nets all
/// failed it (unrouted nets or >15 min stuck in the hard pass), while the
/// large defaults route and pass MCHPRS lockstep on them. 500 keeps every
/// suite design on the small path; 80..500 nets is unmeasured.
pub const LARGE_DESIGN_NETS: usize = 500;

/// Does a design with `n_nets` nets get the large-design defaults?
/// AGNI_LARGE_NETS moves the threshold (experiments only).
pub fn is_large(n_nets: usize) -> bool {
    crate::config::get().is_large(n_nets)
}

#[derive(Debug, Clone)]
pub struct CellLibrary {
    pub cells: HashMap<String, CellDef>,
    /// `$_DFF_P_` and `$_DFFE_PP_` launch Q on the falling clock edge
    pub dff_fall: bool,
    /// `$_DFF_P_` and `$_DFFE_PP_` are pulsed latches (`AGNI_DFF=pulse`):
    /// capture in a 2-rt pulse after C rises, Q launches on the rise
    pub dff_pulse: bool,
    /// generated hard macros (`AGNI_MEM_MACRO=1`), by cell type: their
    /// timing (sequential: every input is captured on C's rise, outputs
    /// launch after the fall) and internal layout
    pub macros: HashMap<String, mem::MacroInfo>,
}

impl CellLibrary {
    /// Default library from `synthesis.cells` / `synthesis.dff`: the
    /// comparator XOR by default (`synthesis.cells.xor: std` selects the
    /// classic XOR), the classic MUX unless `synthesis.cells.mux: cmp`.
    pub fn new() -> Self {
        use crate::config::{CellVariant, DffMode};
        let s = &crate::config::get().synthesis;
        let mut lib = Self::with_alternates(s.cells.xor == CellVariant::Cmp, s.cells.mux == CellVariant::Cmp);
        match s.dff {
            DffMode::Fall => lib.use_dff_fall(),
            DffMode::Pulse => lib.use_dff_pulse(),
            DffMode::Auto | DffMode::Classic => {}
        }
        lib
    }

    /// Library for one design: above `LARGE_DESIGN_NETS` nets the clock tree
    /// skew (10..460 rt on picorv32) exceeds every flop-to-flop path, so
    /// the flops become the falling-edge-launch cells. `AGNI_DFF=classic` /
    /// `AGNI_DFF=fall` force either. Smaller designs keep the classic flop;
    /// hold is checked at sign-off either way.
    pub fn for_netlist(nl: &crate::netlist::Netlist) -> Self {
        let mut lib = Self::new();
        use crate::config::DffMode;
        let dff = crate::config::get().synthesis.dff;
        if dff == DffMode::Auto && is_large(nl.nets.len()) {
            lib.use_dff_fall();
        }
        // ROM macros register their address in falling-launch flops, so the
        // design's flops must launch on the fall too
        let tape = crate::netlist::tape::PREFIX;
        if nl.cells.iter().any(|c| c.cell_type.starts_with("$__AGNI_ROM_") || c.cell_type.starts_with(tape)) && !lib.dff_fall {
            if matches!(dff, DffMode::Classic | DffMode::Pulse) {
                panic!("ROM and tape macros need the falling-launch flops (synthesis.dff = {} was given)", dff.as_str());
            }
            lib.use_dff_fall();
        }
        // the same for RAM macros (their inputs are held 30 rt or more after C)
        if nl.cells.iter().any(|c| c.cell_type.starts_with("$__AGNI_RAM_")) && !lib.dff_fall {
            if matches!(dff, DffMode::Classic | DffMode::Pulse) {
                panic!("RAM macros need the falling-launch flops (synthesis.dff = {} was given)", dff.as_str());
            }
            lib.use_dff_fall();
        }
        // and for shift loops (D is held while the clock crosses the word)
        if nl.cells.iter().any(|c| c.cell_type.starts_with(SHIFT_PREFIX)) && !lib.dff_fall {
            if matches!(dff, DffMode::Classic | DffMode::Pulse) {
                panic!("shift loop macros need the falling-launch flops (synthesis.dff = {} was given)", dff.as_str());
            }
            lib.use_dff_fall();
        }
        for c in &nl.cells {
            if c.cell_type.starts_with("$__AGNI_RF_") && !lib.cells.contains_key(&c.cell_type) {
                lib.add_regfile(&c.cell_type);
            }
            if c.cell_type.starts_with("$__AGNI_ROM_") && !lib.cells.contains_key(&c.cell_type) {
                let init = c.parameters.get("INIT").map(|s| s.as_str()).unwrap_or("");
                lib.add_rom(&c.cell_type, init);
            }
            if c.cell_type.starts_with(tape) && !lib.cells.contains_key(&c.cell_type) {
                let init = c.parameters.get("INIT").map(|s| s.as_str()).unwrap_or("");
                lib.add_tape(&c.cell_type, init);
            }
            if c.cell_type.starts_with("$__AGNI_RAM_") && !lib.cells.contains_key(&c.cell_type) {
                lib.add_ram(&c.cell_type);
            }
            if c.cell_type.starts_with(SHIFT_PREFIX) && !lib.cells.contains_key(&c.cell_type) {
                lib.add_shift(&c.cell_type);
            }
        }
        // per shape: the static bound of one loop's scheduled ticks (sign-off
        // counts the design's own, VAN.TICK.1)
        let loops: serde_json::Map<String, serde_json::Value> = lib
            .macros
            .iter()
            .filter_map(|(t, m)| match &m.kind {
                mem::MacroKind::Shift(meta) => {
                    let spec = shift::ShiftSpec::new(meta.bits as i32, meta.len as i32, meta.layers as i32, meta.seg as i32);
                    Some((
                        t.clone(),
                        serde_json::json!({
                            "layers": meta.layers, "seg": meta.seg, "ticks_peak": meta.timing.as_ref().map(|s| s.peak),
                            "ticks_per_advance": shift::activity(&spec).total(),
                        }),
                    ))
                }
                _ => None,
            })
            .collect();
        if !loops.is_empty() {
            crate::run::metric("shift_loops", loops);
        }
        lib
    }

    /// The shape of a tape bank of `depth` words: `macros.tape_slots` if
    /// set. Else, with an output row (LATENCY 2), the densest of 32 and 16
    /// words per plane whose estimated period floor x the sign-off margin
    /// is at or below the target period (`signoff.period.period_rt`; no
    /// target: 32, and the floor enters the STA like any other path).
    /// Without the output row the access is on the design's own paths: 16.
    pub fn tape_shape(depth: usize, bits: i32, latency: i32, tier: i32) -> Result<bank::BankSpec, String> {
        let cfg = crate::config::get();
        Self::tape_shape_for(depth, bits, latency, tier, cfg.macros.tape_out == crate::config::TapeOut::Early, cfg.macros.tape_slots, cfg.signoff.period.period_rt, cfg.signoff.period.margin)
    }

    /// `tape_shape` with the settings it reads given: `early` =
    /// `macros.tape_out: early`, `forced` = `macros.tape_slots`, `target` = the target period, `margin`.
    pub fn tape_shape_for(
        depth: usize,
        bits: i32,
        latency: i32,
        tier: i32,
        early: bool,
        forced: Option<i32>,
        target: Option<u32>,
        margin: f64,
    ) -> Result<bank::BankSpec, String> {
        let shape = |slots: i32| {
            bank::shape(depth, bits, slots, latency, tier, early)
                .ok_or_else(|| format!("no tape bank of {} words x {} bits with {} words per plane (latency {})", depth, bits, slots, latency))
        };
        if let Some(s) = forced {
            return shape(s);
        }
        if latency < 2 {
            return shape(16);
        }
        let dense = shape(32);
        let (Ok(d), Some(target)) = (&dense, target) else { return dense.or_else(|_| shape(16)) };
        let fits = |s: &bank::BankSpec| (bank::floor_of(s) as f64 * margin).ceil() <= target as f64;
        if fits(d) {
            return dense;
        }
        match shape(16) {
            // 16 words per plane meet the target, or at least come closer
            Ok(s) if fits(&s) || bank::floor_of(&s) < bank::floor_of(d) => Ok(s),
            _ => dense,
        }
    }

    /// Test library for a netlist whose only macros are tape banks: each
    /// bank is a stand-in without blocks (pins in two rows, the first row's
    /// bits under the D pins) with the given timing. For everything that
    /// does not need the built macro: gate model, lockstep plan, STA.
    #[cfg(test)]
    pub(crate) fn with_fake_tapes(nl: &crate::netlist::Netlist, bt: bank::BankTiming) -> Self {
        let mut lib = Self::new();
        lib.use_dff_fall();
        for c in nl.cells.iter().filter(|c| c.cell_type.starts_with(crate::netlist::tape::PREFIX)) {
            if lib.cells.contains_key(&c.cell_type) {
                continue;
            }
            let t = &c.cell_type;
            let name = crate::netlist::tape::parse_name(t).unwrap();
            let tier = rom::ROM_TIER_D;
            let spec = Self::tape_shape(name.depth, name.bits, name.latency, tier).unwrap();
            assert_eq!(spec.abits() as usize, crate::netlist::tape::addr_bits(name.depth));
            let init = c.parameters.get("INIT").map(|s| s.as_str()).unwrap_or("");
            let mut data = rom::contents_from_init(init, name.depth, name.bits as usize);
            data.resize(spec.words(), 0);
            let mut ports = vec![mem::in_port_at("C", 0, 0), mem::in_port_at("EN", 2, 0)];
            for i in 0..spec.abits() {
                ports.push(mem::in_port_at(&format!("A[{}]", i), 4 + 2 * i, 0));
            }
            for b in 0..spec.bits {
                ports.push(mem::out_port_at(&format!("D[{}]", b), 2 * b, 8));
            }
            let width = (4 + 2 * spec.abits()).max(2 * spec.bits);
            let def = CellDef { name: t.clone(), width, height: 4, depth: 9, delay_ticks: bt.rf.access as u32, ports, blocks: Vec::new() };
            let meta = bank::BankMeta {
                spec: spec.clone(),
                data,
                flop_c: Vec::new(),
                flop_q: Vec::new(),
                flop_d: Vec::new(),
                row1: (0..spec.bits).map(|b| Pos3::new(2 * b, -3, 6)).collect(),
                cell0: Pos3::new(0, -4, 4),
            };
            lib.cells.insert(t.clone(), def);
            lib.macros.insert(
                t.clone(),
                mem::MacroInfo { timing: bt.rf, kind: mem::MacroKind::Tape(std::sync::Arc::new(meta), bt), tier, keepout: Vec::new() },
            );
        }
        lib
    }

    /// Generate a tape bank macro (`bank::bank`) from the words the
    /// lowering read from the image (`netlist::tape`), its timing proven in
    /// MCHPRS with these contents.
    fn add_tape(&mut self, t: &str, init: &str) {
        let name = crate::netlist::tape::parse_name(t).unwrap_or_else(|| panic!("bad tape macro name {}", t));
        if mem::macro_tier() == 0 {
            panic!("{}: tape macros are tier-only (macros.placement = edge is not supported)", t);
        }
        let tier = rom::ROM_TIER_D;
        let spec = Self::tape_shape(name.depth, name.bits, name.latency, tier).unwrap_or_else(|e| panic!("{}: {}", t, e));
        let pins = crate::netlist::tape::addr_bits(name.depth);
        if spec.abits() as usize != pins {
            panic!("{}: the shape has {} address pins, the netlist cell {}", t, spec.abits(), pins);
        }
        let mut data = rom::contents_from_init(init, name.depth, name.bits as usize);
        data.resize(spec.words(), 0);
        let (mut def, meta, bt) = bank::bank(&spec, &data).unwrap_or_else(|e| panic!("{}: tape bank proof failed: {:#}", t, e));
        def.name = t.to_string();
        def.delay_ticks = bt.rf.access as u32;
        for port in def.ports.iter_mut() {
            match port.direction {
                PortDirection::Input => port.min_strength = input_min_strength(&def.blocks, port.position),
                PortDirection::Output => port.drive_strength = output_drive_strength(&def.blocks, port.position),
            }
        }
        let keepout = mem::logic_keepout(&def);
        log::info!(
            "macro {}: tape bank {} words x {} bits ({} planes x {} stacks x {} words, latency {}{}), {}x{}x{} blocks ({} placed), D final {} rt and first moves {} rt after the fall, inputs setup {} / hold {} rt, high >= {} rt, period floor {} rt raw, at most {} scheduled ticks per game tick, tier {} below the logic",
            t, name.depth, name.bits, spec.planes, spec.stacks, spec.slots, spec.latency, if spec.early { ", D early" } else { "" }, def.width, def.height, def.depth,
            def.blocks.len(), bt.rf.access, bt.d_min, bt.rf.setup, bt.rf.hold, bt.rf.min_high, bt.period_floor, bt.tick_peak, tier
        );
        // `tier` carries the body's depth: more than 3 planes do not fit a
        // layer of the stack
        let depth = bank::body_depth(&def);
        self.cells.insert(t.to_string(), def);
        self.macros.insert(
            t.to_string(),
            mem::MacroInfo { timing: bt.rf, kind: mem::MacroKind::Tape(std::sync::Arc::new(meta), bt), tier: depth, keepout },
        );
    }

    /// Earliest change of a macro's outputs after C falls at its pin: what
    /// the macro states (`MacroInfo::out_min`), else the clock-to-Q of the
    /// falling-launch flop its inputs are registered in.
    pub fn macro_out_min(&self, t: &str) -> i32 {
        let c2q = self.get("$_DFF_P_").map_or(1, |d| d.delay_ticks as i32);
        self.macros.get(t).and_then(|m| m.out_min()).map_or(c2q, |d| d.max(c2q))
    }

    /// Raw least period of the library's macros by themselves
    /// (`MacroInfo::period_floor`); 0 without tape banks.
    pub fn macro_period_floor(&self) -> i32 {
        self.macros.values().map(|m| m.period_floor()).max().unwrap_or(0)
    }

    /// Bound on the scheduled block ticks of one cell of type `t` in one
    /// game tick, where its generator states one (tape banks); a design
    /// rule adds them over the cells that can fire in the same clock.
    pub fn macro_tick_peak(&self, t: &str) -> u32 {
        self.macros.get(t).map_or(0, |m| m.tick_peak())
    }

    /// Generate a ROM macro from its `$mem_v2` INIT bits. Timing: static
    /// analysis of the macro's blocks plus a redpiler spot check, cached by
    /// shape (`rom::timing`). ROMs are always placed on the macro tier.
    fn add_rom(&mut self, t: &str, init: &str) {
        let (abits, bits) = rom::parse_name(t).unwrap_or_else(|| panic!("bad ROM macro name {}", t));
        if mem::macro_tier() == 0 {
            panic!("{}: ROM macros are tier-only (AGNI_MACRO_PLACE=edge is not supported)", t);
        }
        let tier = rom::ROM_TIER_D;
        let words = 1usize << abits;
        let data = rom::contents_from_init(init, words, bits as usize);
        // opt-in dense body (`macros.rom_wave`, docs/dense_rom.md); the pins
        // and the read protocol are the classic ROM's
        let wave_planes = crate::config::get().macros.rom_wave.filter(|&p| wave::fits(abits, bits, p));
        let mux = if wave_planes.is_some() { 0 } else { rom::pick_mux(abits, bits) };
        let (timing, mut def, meta) = match wave_planes {
            Some(planes) => {
                let spec = wave::WaveSpec { abits, bits, planes, tier };
                let timing = wave::timing(&spec, &data).unwrap_or_else(|e| panic!("{}: wave ROM proof failed: {:#}", t, e));
                let (def, meta, _) = wave::rom(&spec, &data);
                log::info!("macro {}: wave ROM body, {} planes", t, planes);
                (timing, def, meta)
            }
            None => {
                let timing = rom::timing(abits, bits, tier, mux).unwrap_or_else(|e| panic!("{}: ROM timing failed: {:#}", t, e));
                let (def, meta) = rom::rom(&rom::RomSpec { abits, bits, tier, mux }, &data);
                (timing, def, meta)
            }
        };
        def.name = t.to_string();
        def.delay_ticks = timing.access as u32;
        for port in def.ports.iter_mut() {
            match port.direction {
                PortDirection::Input => port.min_strength = input_min_strength(&def.blocks, port.position),
                PortDirection::Output => port.drive_strength = output_drive_strength(&def.blocks, port.position),
            }
        }
        let keepout = mem::logic_keepout(&def);
        log::info!(
            "macro {}: ROM {}x{} ({} words per row), {}x{}x{} blocks ({} placed), access {} rt after the fall, inputs setup {} / hold {} rt, high >= {} rt, tier {} below the logic, keep-out {:?}",
            t, words, bits, 1 << mux, def.width, def.height, def.depth, def.blocks.len(), timing.access, timing.setup, timing.hold,
            timing.min_high, tier, keepout
        );
        self.cells.insert(t.to_string(), def);
        self.macros.insert(
            t.to_string(),
            mem::MacroInfo { timing, kind: mem::MacroKind::Rom(std::sync::Arc::new(meta)), tier, keepout },
        );
    }

    /// Generate a RAM macro (`ram::ram`). Timing: static analysis of the
    /// macro's blocks plus a redpiler spot check, cached by shape
    /// (`ram::timing`). RAMs are always placed on the macro tier.
    fn add_ram(&mut self, t: &str) {
        let (abits, bits) = ram::parse_name(t).unwrap_or_else(|| panic!("bad RAM macro name {}", t));
        if mem::macro_tier() == 0 {
            panic!("{}: RAM macros are tier-only (macros.placement: edge is not supported)", t);
        }
        let tier = ram::RAM_TIER_D;
        let planes = ram::pick_planes(abits, bits);
        let timing = ram::timing(abits, bits, planes, tier).unwrap_or_else(|e| panic!("{}: RAM timing failed: {:#}", t, e));
        let (mut def, meta) = ram::ram(&ram::RamSpec { abits, bits, planes, tier });
        assert_eq!(def.name, t);
        def.delay_ticks = timing.access as u32;
        for port in def.ports.iter_mut() {
            match port.direction {
                PortDirection::Input => port.min_strength = input_min_strength(&def.blocks, port.position),
                PortDirection::Output => port.drive_strength = output_drive_strength(&def.blocks, port.position),
            }
        }
        let keepout = mem::logic_keepout(&def);
        log::info!(
            "macro {}: RAM {}x{} in {} planes, {}x{}x{} blocks ({} placed), access {} rt after the fall, inputs setup {} / hold {} rt, high >= {} rt, lowest plane {} below the logic, keep-out {:?}",
            t, 1 << abits, bits, 1 << planes, def.width, def.height, def.depth, def.blocks.len(), timing.access, timing.setup,
            timing.hold, timing.min_high, ram::body_depth(planes), keepout
        );
        self.cells.insert(t.to_string(), def);
        // `tier` carries the depth of the lowest plane: a body deeper than
        // the register file's does not fit a layer of the stack
        self.macros.insert(
            t.to_string(),
            mem::MacroInfo { timing, kind: mem::MacroKind::Ram(std::sync::Arc::new(meta)), tier: ram::body_depth(planes), keepout },
        );
    }

    /// Generate a shift loop macro (`shift::shift`), on the macro tier like
    /// the RAM. Timing: static analysis of its blocks plus a redpiler spot
    /// check, cached by shape (`shift::timed`).
    fn add_shift(&mut self, t: &str) {
        let (len, bits) = shift::parse_name(t).unwrap_or_else(|| panic!("bad shift loop macro name {}", t));
        if mem::macro_tier() == 0 {
            panic!("{}: shift loops are tier-only (macros.placement: edge is not supported)", t);
        }
        let spec = shift::configured(bits, len);
        let (mut def, mut meta, st) = shift::timed(&spec).unwrap_or_else(|e| panic!("{}: shift loop timing failed: {:#}", t, e));
        assert_eq!(def.name, t);
        let timing = st.flow();
        def.delay_ticks = timing.access as u32;
        for port in def.ports.iter_mut() {
            match port.direction {
                PortDirection::Input => port.min_strength = input_min_strength(&def.blocks, port.position),
                PortDirection::Output => port.drive_strength = output_drive_strength(&def.blocks, port.position),
            }
        }
        let keepout = mem::logic_keepout(&def);
        let act = shift::activity(&spec);
        log::info!(
            "macro {}: shift loop of {} words x {} bits in {} layers, a rail repeater every {} stages, {}x{}x{} blocks ({} placed, {:.1} per bit), access {} rt after the fall, D setup {} / hold {} rt, ADV setup {} / hold {} rt, high >= {} rt, body {} below the logic, keep-out {:?}",
            t, len, bits, spec.layers, spec.seg, def.width, def.height, def.depth, def.blocks.len(),
            def.blocks.len() as f64 / (len as f64 * bits as f64), timing.access, st.rf.setup, st.rf.hold, st.adv.0, st.adv.1,
            timing.min_high, shift::body_depth(spec.layers), keepout
        );
        log::info!(
            "macro {}: an advancing clock runs at most {} scheduled ticks in one game tick, {} in all (static; Java Edition runs 65,536 per game tick in the whole world)",
            t, st.peak, act.total()
        );
        meta.timing = Some(st);
        self.cells.insert(t.to_string(), def);
        self.macros.insert(
            t.to_string(),
            mem::MacroInfo { timing, kind: mem::MacroKind::Shift(std::sync::Arc::new(meta)), tier: shift::body_depth(spec.layers), keepout },
        );
    }

    /// Generate a register-file macro. Panics on a shape without an MCHPRS
    /// timing proof (only reachable with AGNI_MEM_MACRO=1).
    fn add_regfile(&mut self, t: &str) {
        let (abits, bits) = mem::parse_name(t).unwrap_or_else(|| panic!("bad macro name {}", t));
        let tier = mem::macro_tier();
        let timing = mem::measured(abits, bits, tier).unwrap_or_else(|| {
            panic!("{} (tier {}): no MCHPRS timing proof for this shape (see celllib/mem_tests.rs)", t, tier)
        });
        // pulsed latches launch on the rise: the macro's input hold (25 rt
        // + guard after its C) is then met only by min-delay padding, which
        // the hold sign-off checks like any other pair
        if !self.dff_fall && !self.dff_pulse {
            panic!("{}: the register-file macro needs the falling-launch flops (large design or AGNI_DFF=fall)", t);
        }
        let (mut def, meta) = mem::regfile(&mem::RfSpec { abits, bits, delay_reps: 3, tier });
        assert_eq!(def.name, t);
        def.delay_ticks = timing.access as u32;
        for port in def.ports.iter_mut() {
            match port.direction {
                PortDirection::Input => port.min_strength = input_min_strength(&def.blocks, port.position),
                PortDirection::Output => port.drive_strength = output_drive_strength(&def.blocks, port.position),
            }
        }
        let keepout = mem::logic_keepout(&def);
        log::info!(
            "macro {}: {}x{}x{} blocks, access {} rt after the fall, inputs setup {} / hold {} rt, high >= {} rt, {}",
            t, def.width, def.height, def.depth, timing.access, timing.setup, timing.hold, timing.min_high,
            if tier > 0 { format!("tier {} below the logic, keep-out {:?}", tier, keepout) } else { "flat (edge mode)".into() }
        );
        self.cells.insert(t.to_string(), def);
        self.macros.insert(t.to_string(), mem::MacroInfo { timing, kind: mem::MacroKind::Rf(std::sync::Arc::new(meta)), tier, keepout });
    }

    /// Sequential cell: flops and macros (all inputs but C are captured on
    /// C's rise).
    pub fn is_seq(&self, t: &str) -> bool {
        t.contains("DFF") || self.macros.contains_key(t)
    }

    /// Input pins captured on C's rise, with their (setup, hold) in rt
    /// relative to C at the cell's C pin. None for combinational cells.
    pub fn capture_pins(&self, t: &str) -> Option<Vec<(String, i32, i32)>> {
        if let Some(m) = self.macros.get(t) {
            let d = self.cells.get(t)?;
            // a shift loop's ADV is needed earlier and held shorter than its D
            let adv = match &m.kind {
                mem::MacroKind::Shift(meta) => meta.timing.as_ref().map(|s| (s.adv, (s.rf.setup, s.rf.hold))),
                _ => None,
            };
            if let Some((adv, data)) = adv {
                let of = |n: &str| if n == "ADV" { adv } else { data };
                return Some(
                    d.ports
                        .iter()
                        .filter(|p| p.direction == PortDirection::Input && p.name != "C")
                        .map(|p| (p.name.clone(), of(&p.name).0, of(&p.name).1))
                        .collect(),
                );
            }
            return Some(
                d.ports
                    .iter()
                    .filter(|p| p.direction == PortDirection::Input && p.name != "C")
                    .map(|p| (p.name.clone(), m.timing.setup, m.timing.hold))
                    .collect(),
            );
        }
        if t.contains("DFF") {
            if self.dff_pulse {
                return Some(vec![
                    ("D".into(), seq::PULSE_SETUP, seq::PULSE_HOLD),
                    ("E".into(), seq::PULSE_SETUP_E, seq::PULSE_HOLD),
                ]);
            }
            return Some(vec![("D".into(), 2, -1), ("E".into(), 2, -1)]);
        }
        None
    }

    /// Shortest clock high time every macro in the library tolerates.
    pub fn macro_min_high(&self) -> i32 {
        self.macros.values().map(|m| m.timing.min_high).max().unwrap_or(0)
    }

    fn use_dff_pulse(&mut self) {
        self.cells.insert("$_DFF_P_".into(), seq::dff_pulse());
        self.cells.insert("$_DFFE_PP_".into(), seq::dffe_pulse());
        self.dff_fall = false;
        self.dff_pulse = true;
        self.compute_port_models();
    }

    /// The same library with the falling-edge-launch flops (tests of the hold analysis).
    #[cfg(test)]
    pub(crate) fn with_dff_fall(mut self) -> Self {
        self.use_dff_fall();
        self
    }

    fn use_dff_fall(&mut self) {
        self.cells.insert("$_DFF_P_".into(), seq::dff_fall());
        self.cells.insert("$_DFFE_PP_".into(), seq::dffe_fall());
        self.dff_fall = true;
        self.compute_port_models();
    }

    pub fn with_alternates(xor_cmp: bool, mux_cmp: bool) -> Self {
        let mut lib = Self {
            cells: HashMap::new(),
            dff_fall: false,
            dff_pulse: false,
            macros: HashMap::new(),
        };
        lib.register_builtins();
        if xor_cmp {
            lib.cells.insert("$_XOR_".into(), comparator::xor_cmp());
        }
        if mux_cmp {
            lib.cells.insert("$_MUX_".into(), comparator::mux_cmp());
        }
        lib.compute_port_models();
        lib
    }

    pub fn get(&self, name: &str) -> Option<&CellDef> {
        self.cells.get(name)
    }

    /// Every cell type of the netlist has a definition. An unknown type is an
    /// error, never a stand-in cell: an unmapped `$mem_v2` used to be placed
    /// as a 1x1x1 NOT and "route" with 0 failed nets.
    pub fn check_netlist(&self, nl: &crate::netlist::Netlist) -> anyhow::Result<()> {
        let mut missing: std::collections::BTreeMap<&str, usize> = Default::default();
        for c in &nl.cells {
            if self.get(&c.cell_type).is_none() {
                *missing.entry(c.cell_type.as_str()).or_default() += 1;
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let list: Vec<String> = missing.iter().map(|(t, n)| format!("{} x{}", t, n)).collect();
        let hint = if missing.keys().any(|t| crate::netlist::tape::is_module(t)) {
            "; the banks of a weight tape need synthesis.memories.tape: macro"
        } else if missing.keys().any(|t| shift::is_module(t)) {
            "; the shift loop module agni_shift needs synthesis.memories.shift: macro (or read examples/shift/agni_shift.v in synthesis to build it from flops)"
        } else if missing.contains_key("$mem_v2") {
            "; a $mem_v2 register file needs synthesis.memories.regfile: macro (was AGNI_MEM_MACRO=1), any other memory with one write port synthesis.memories.ram: macro, or synthesize memories to flops"
        } else {
            ""
        };
        anyhow::bail!("netlist '{}': no cell definition for {}{}", nl.top_module, list.join(", "), hint)
    }

    fn register_builtins(&mut self) {
        self.cells.insert("$_NOT_".into(), not_gate());
        self.cells.insert("$_AND_".into(), and_gate());
        self.cells.insert("$_OR_".into(), or_gate());
        self.cells.insert("$_XOR_".into(), xor_gate());
        self.cells.insert("$_DFF_P_".into(), dff_pos());
        self.cells.insert("$_MUX_".into(), mux2());
        self.cells.insert("$_NAND_".into(), nand_gate());
        self.cells.insert("$_NOR_".into(), nor_gate());
        self.cells.insert("$_PROBE_".into(), probe_cell());
        seq::register(&mut self.cells);
        complex::register(&mut self.cells);
    }

    fn compute_port_models(&mut self) {
        // Fill in each port's electrical model from the cell's physical
        // wire geometry (see CellPort::min_strength / drive_strength).
        for def in self.cells.values_mut() {
            for port in def.ports.iter_mut() {
                match port.direction {
                    PortDirection::Input => {
                        port.min_strength = input_min_strength(&def.blocks, port.position);
                    }
                    PortDirection::Output => {
                        port.drive_strength = output_drive_strength(&def.blocks, port.position);
                    }
                }
            }
            comparator::apply_port_overrides(def);
        }
        complex::finalize_drive(&mut self.cells, &complex::NAMES_ALL);
    }
}

/// Minimum strength a routed net must deliver at `pin` so the signal
/// survives the cell's internal wire fan-out. Equals `1 + (longest
/// wire-hop distance from the pin to any wire in its connected internal
/// wire tree)`: the far wire feeds the first torch/repeater and must stay
/// powered (>= 1). Wires connect orthogonally at the same level and up/down
/// a staircase (dy = +-1 with a horizontal step); torches/repeaters/solids
/// break wire connectivity, so the walk stays within one input's node.
pub(crate) fn input_min_strength(blocks: &[BlockPlacement], pin: Pos3) -> i32 {
    use std::collections::{HashMap, VecDeque};
    let wires: std::collections::HashSet<Pos3> = blocks
        .iter()
        .filter(|b| b.block.contains("redstone_wire"))
        .map(|b| b.pos)
        .collect();
    if !wires.contains(&pin) {
        return 1;
    }
    let mut dist: HashMap<Pos3, i32> = HashMap::new();
    dist.insert(pin, 0);
    let mut queue = VecDeque::from([pin]);
    let mut max_dist = 0;
    while let Some(p) = queue.pop_front() {
        let d = dist[&p];
        max_dist = max_dist.max(d);
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in [0, 1, -1] {
                let n = Pos3::new(p.x + dx, p.y + dy, p.z + dz);
                if wires.contains(&n) && !dist.contains_key(&n) {
                    dist.insert(n, d + 1);
                    queue.push_back(n);
                }
            }
        }
    }
    max_dist + 1
}

/// Redstone strength the output `pin` wire carries when the gate drives
/// HIGH: multi-source BFS over the cell's internal wires from every power
/// injector (a torch powers its same-level cardinal-adjacent wires to 15;
/// a repeater powers the wire on its output side to 15), decaying 1 per
/// wire hop; the value at the pin is what a routed net's path[0] really
/// starts with. Falls back to a conservative 14 if the pin is not a wire
/// or no injector reaches it.
pub(crate) fn output_drive_strength(blocks: &[BlockPlacement], pin: Pos3) -> i32 {
    use std::collections::{HashMap, VecDeque};
    let wires: std::collections::HashSet<Pos3> = blocks
        .iter()
        .filter(|b| b.block.contains("redstone_wire") && !b.block.contains("torch"))
        .map(|b| b.pos)
        .collect();
    if !wires.contains(&pin) {
        return 14;
    }

    let mut strength: HashMap<Pos3, i32> = HashMap::new();
    let mut queue: VecDeque<Pos3> = VecDeque::new();
    for b in blocks {
        if b.block.contains("torch") {
            // a torch powers adjacent same-level wires to full strength
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let n = Pos3::new(b.pos.x + dx, b.pos.y, b.pos.z + dz);
                if wires.contains(&n) && !strength.contains_key(&n) {
                    strength.insert(n, 15);
                    queue.push_back(n);
                }
            }
        } else if b.block.contains("repeater") {
            // facing = input side, so the output wire sits on the opposite
            // side: facing=north (input -z) powers +z, etc.
            let out = if b.block.contains("facing=north") {
                Pos3::new(b.pos.x, b.pos.y, b.pos.z + 1)
            } else if b.block.contains("facing=south") {
                Pos3::new(b.pos.x, b.pos.y, b.pos.z - 1)
            } else if b.block.contains("facing=east") {
                Pos3::new(b.pos.x - 1, b.pos.y, b.pos.z)
            } else {
                Pos3::new(b.pos.x + 1, b.pos.y, b.pos.z)
            };
            if wires.contains(&out) && !strength.contains_key(&out) {
                strength.insert(out, 15);
                queue.push_back(out);
            }
        }
    }

    // BFS from all injectors at once: uniform decay means first arrival is
    // the strongest, so plain FIFO order is correct.
    while let Some(p) = queue.pop_front() {
        let s = strength[&p];
        if s <= 1 {
            continue;
        }
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
            for dy in [0, 1, -1] {
                let n = Pos3::new(p.x + dx, p.y + dy, p.z + dz);
                if wires.contains(&n) && !strength.contains_key(&n) {
                    strength.insert(n, s - 1);
                    queue.push_back(n);
                }
            }
        }
    }

    strength.get(&pin).copied().unwrap_or(14)
}

// Physical redstone gate library. Coordinates: +x east, +z south, y up.
// Inputs sit on the z=0 edge, outputs on the z=depth-1 edge, all at y=0,
// so the router connects at ground level. Every cell supplies its own
// solid blocks; the exporter adds supports beneath bare wires.
//
// Orientation facts (verified by mc.rs orientation-probe tests):
// - wall torch `facing` points AWAY from its attach block
// - repeater `facing` is the side the INPUT comes from (signal flows
//   opposite to `facing`)

const WIRE: &str = "minecraft:redstone_wire[east=side,north=side,south=side,west=side]";

fn wire_at(x: i32, y: i32, z: i32) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, y, z),
        block: WIRE.into(),
    }
}

fn solid_at(x: i32, y: i32, z: i32) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, y, z),
        block: "minecraft:sandstone".into(),
    }
}

/// Wall torch attached to the block at z-1, output side +z.
fn torch_south_at(x: i32, y: i32, z: i32) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, y, z),
        block: "minecraft:redstone_wall_torch[facing=south,lit=true]".into(),
    }
}

/// Repeater conducting from z-1 (input) to z+1 (output).
fn repeater_south_at(x: i32, y: i32, z: i32) -> BlockPlacement {
    BlockPlacement {
        pos: Pos3::new(x, y, z),
        block: "minecraft:repeater[facing=north,delay=1,locked=false,powered=false]".into(),
    }
}

fn in_port(name: &str, x: i32, z: i32) -> CellPort {
    CellPort {
        name: name.into(),
        direction: PortDirection::Input,
        position: Pos3::new(x, 0, z),
        facing: Direction::North,
        min_strength: 1, // computed from geometry in register_builtins
        drive_strength: 15,
    }
}

fn out_port(name: &str, x: i32, z: i32) -> CellPort {
    CellPort {
        name: name.into(),
        direction: PortDirection::Output,
        position: Pos3::new(x, 0, z),
        facing: Direction::South,
        min_strength: 1,
        drive_strength: 15, // computed from geometry in register_builtins
    }
}

/// A wire -> solid -> wall torch -> Y wire.
fn not_gate() -> CellDef {
    CellDef {
        name: "$_NOT_".into(),
        width: 1,
        height: 2,
        depth: 4,
        delay_ticks: 1,
        ports: vec![in_port("A", 0, 0), out_port("Y", 0, 3)],
        blocks: vec![
            wire_at(0, 0, 0),
            solid_at(0, 0, 1),
            torch_south_at(0, 0, 2),
            wire_at(0, 0, 3),
        ],
    }
}

/// Two input torches invert A and B; their outputs merge on the center
/// wire: NOT(A) OR NOT(B) = NAND.
fn nand_blocks() -> Vec<BlockPlacement> {
    vec![
        wire_at(0, 0, 0),
        wire_at(2, 0, 0),
        solid_at(0, 0, 1),
        solid_at(2, 0, 1),
        torch_south_at(0, 0, 2),
        torch_south_at(2, 0, 2),
        wire_at(1, 0, 2),
        wire_at(1, 0, 3),
    ]
}

fn nand_gate() -> CellDef {
    CellDef {
        name: "$_NAND_".into(),
        width: 3,
        height: 2,
        depth: 4,
        delay_ticks: 1,
        ports: vec![in_port("A", 0, 0), in_port("B", 2, 0), out_port("Y", 1, 3)],
        blocks: nand_blocks(),
    }
}

/// NAND + output inverter = AND.
/// The NAND merge wire is an E-W line (it only connects to the torches
/// beside it), and an E-W wire does not power a block to its south — so
/// the inverter is fed through the N-S tap wire at (1,0,3).
fn and_gate() -> CellDef {
    let mut blocks = nand_blocks(); // ends with the N-S tap wire (1,0,3)
    blocks.push(solid_at(1, 0, 4));
    blocks.push(torch_south_at(1, 0, 5));
    blocks.push(wire_at(1, 0, 6));
    CellDef {
        name: "$_AND_".into(),
        width: 3,
        height: 2,
        depth: 7,
        delay_ticks: 2,
        ports: vec![in_port("A", 0, 0), in_port("B", 2, 0), out_port("Y", 1, 6)],
        blocks,
    }
}

/// Repeaters isolate the two inputs, outputs merge on wire.
fn or_blocks() -> Vec<BlockPlacement> {
    vec![
        wire_at(0, 0, 0),
        wire_at(2, 0, 0),
        repeater_south_at(0, 0, 1),
        repeater_south_at(2, 0, 1),
        wire_at(0, 0, 2),
        wire_at(1, 0, 2),
        wire_at(2, 0, 2),
        wire_at(1, 0, 3),
    ]
}

fn or_gate() -> CellDef {
    CellDef {
        name: "$_OR_".into(),
        width: 3,
        height: 2,
        depth: 4,
        delay_ticks: 1,
        ports: vec![in_port("A", 0, 0), in_port("B", 2, 0), out_port("Y", 1, 3)],
        blocks: or_blocks(),
    }
}

/// OR + output inverter = NOR (same N-S tap rule as AND).
fn nor_gate() -> CellDef {
    let mut blocks = or_blocks(); // ends with the N-S tap wire (1,0,3)
    blocks.push(solid_at(1, 0, 4));
    blocks.push(torch_south_at(1, 0, 5));
    blocks.push(wire_at(1, 0, 6));
    CellDef {
        name: "$_NOR_".into(),
        width: 3,
        height: 2,
        depth: 7,
        delay_ticks: 2,
        ports: vec![in_port("A", 0, 0), in_port("B", 2, 0), out_port("Y", 1, 6)],
        blocks,
    }
}

/// XOR = NAND(A,B) AND (A OR B).
/// Both lanes need both inputs, which forces a signal crossing — done
/// with an elevated (y=2) bridge carrying the NAND rail over the OR
/// lane. Staircases climb at the outer columns (x0/x6), the rail runs
/// at y2 over z8, and descends at x1. All solids are fed by N-S taps.
fn xor_gate() -> CellDef {
    let mut blocks = vec![
        // ports
        wire_at(1, 0, 0),
        wire_at(5, 0, 0),
        // branch rows (gap at x3 keeps A and B nets separate)
        wire_at(0, 0, 1),
        wire_at(1, 0, 1),
        wire_at(2, 0, 1),
        wire_at(4, 0, 1),
        wire_at(5, 0, 1),
        wire_at(6, 0, 1),
        // diode repeaters into four columns: NAND-A x0, OR-A x2, OR-B x4, NAND-B x6
        repeater_south_at(0, 0, 2),
        repeater_south_at(2, 0, 2),
        repeater_south_at(4, 0, 2),
        repeater_south_at(6, 0, 2),
        wire_at(0, 0, 3),
        wire_at(2, 0, 3),
        wire_at(4, 0, 3),
        wire_at(6, 0, 3),
        // NAND torch columns (outer)
        solid_at(0, 0, 4),
        solid_at(6, 0, 4),
        torch_south_at(0, 0, 5),
        torch_south_at(6, 0, 5),
        // OR lane (inner): columns continue to the z5 merge row, N-S tap at x3
        wire_at(2, 0, 4),
        wire_at(4, 0, 4),
        wire_at(2, 0, 5),
        wire_at(3, 0, 5),
        wire_at(4, 0, 5),
        wire_at(3, 0, 6),
        wire_at(3, 0, 7),
        wire_at(3, 0, 8),
        wire_at(3, 0, 9),
        wire_at(3, 0, 10),
        // NAND rail: torch outputs climb to y2 and bridge over the OR lane
        wire_at(0, 0, 6),
        wire_at(6, 0, 6),
        solid_at(0, 0, 7),
        solid_at(6, 0, 7),
        BlockPlacement { pos: Pos3::new(0, 1, 7), block: WIRE.into() },
        BlockPlacement { pos: Pos3::new(6, 1, 7), block: WIRE.into() },
        solid_at(0, 1, 8),
        solid_at(6, 1, 8),
    ];
    // y2 bridge run across z8 (supports at y1)
    for x in 0..=6 {
        if x != 0 && x != 6 {
            blocks.push(BlockPlacement {
                pos: Pos3::new(x, 1, 8),
                block: "minecraft:sandstone".into(),
            });
        }
        blocks.push(BlockPlacement {
            pos: Pos3::new(x, 2, 8),
            block: WIRE.into(),
        });
    }
    blocks.extend(vec![
        // descend at x1 to ground
        solid_at(1, 0, 9),
        BlockPlacement { pos: Pos3::new(1, 1, 9), block: WIRE.into() },
        wire_at(1, 0, 10),
        // final AND stage: invert both lane outputs, merge, invert again
        wire_at(1, 0, 11),
        solid_at(1, 0, 12),
        torch_south_at(1, 0, 13),
        wire_at(3, 0, 11),
        solid_at(3, 0, 12),
        torch_south_at(3, 0, 13),
        wire_at(2, 0, 13),
        wire_at(2, 0, 14),
        solid_at(2, 0, 15),
        torch_south_at(2, 0, 16),
        wire_at(2, 0, 17),
    ]);
    CellDef {
        name: "$_XOR_".into(),
        width: 7,
        height: 4,
        depth: 18,
        delay_ticks: 4,
        ports: vec![in_port("A", 1, 0), in_port("B", 5, 0), out_port("Y", 2, 17)],
        blocks,
    }
}

/// MUX(A, B, S): Y = (A AND NOT S) OR (B AND S), from torch NANDs.
///   left rail  = NOT A OR S      -> invert = A AND NOT S
///   right rail = NOT B OR NOT S  -> invert = B AND S
/// S fans out through repeater diodes (wire merges are bidirectional;
/// without diodes the S net and the rails would collapse into one net).
/// Every solid is fed by a dedicated N-S tap wire.
fn mux2() -> CellDef {
    let blocks = vec![
        // ports: A x0, S x4, B x8
        wire_at(0, 0, 0),
        wire_at(4, 0, 0),
        wire_at(8, 0, 0),
        // NOT A column (x0)
        wire_at(0, 0, 1),
        wire_at(0, 0, 2),
        wire_at(0, 0, 3),
        solid_at(0, 0, 4),
        torch_south_at(0, 0, 5),
        // S distribution row (z1) with diode branches
        wire_at(3, 0, 1),
        wire_at(4, 0, 1),
        wire_at(5, 0, 1),
        // west branch: S -> left rail (diode at (2,0,2) conducting south)
        wire_at(2, 0, 1),
        repeater_south_at(2, 0, 2),
        wire_at(2, 0, 3),
        wire_at(2, 0, 4),
        wire_at(2, 0, 5),
        // east branch: S -> NOT S (diode at (6,0,2) conducting south)
        wire_at(6, 0, 1),
        repeater_south_at(6, 0, 2),
        wire_at(6, 0, 3),
        solid_at(6, 0, 4),
        torch_south_at(6, 0, 5),
        // left rail z5: NOT A (torch x0) + S (via x2 column) merge on x1
        wire_at(1, 0, 5),
        // left tap -> invert -> A AND NOT S
        wire_at(1, 0, 6),
        solid_at(1, 0, 7),
        torch_south_at(1, 0, 8),
        wire_at(1, 0, 9),
        // NOT B column (x8)
        wire_at(8, 0, 1),
        wire_at(8, 0, 2),
        wire_at(8, 0, 3),
        solid_at(8, 0, 4),
        torch_south_at(8, 0, 5),
        // right rail z5: NOT S (torch x6) + NOT B (torch x8) merge on x7
        wire_at(7, 0, 5),
        // right tap -> invert -> B AND S
        wire_at(7, 0, 6),
        solid_at(7, 0, 7),
        torch_south_at(7, 0, 8),
        wire_at(7, 0, 9),
        // final OR: diodes into the z11 merge row, N-S tap to Y
        repeater_south_at(1, 0, 10),
        repeater_south_at(7, 0, 10),
        wire_at(1, 0, 11),
        wire_at(2, 0, 11),
        wire_at(3, 0, 11),
        wire_at(4, 0, 11),
        wire_at(5, 0, 11),
        wire_at(6, 0, 11),
        wire_at(7, 0, 11),
        wire_at(4, 0, 12),
        wire_at(4, 0, 13),
    ];
    CellDef {
        name: "$_MUX_".into(),
        width: 9,
        height: 2,
        depth: 14,
        delay_ticks: 4,
        ports: vec![
            in_port("A", 0, 0),
            in_port("B", 8, 0),
            in_port("S", 4, 0),
            out_port("Y", 4, 13),
        ],
        blocks,
    }
}

/// Positive-edge D flip-flop: master/slave repeater-lock latches.
///   master (z2) locked by C        -> transparent while C low
///   slave  (z4) locked by NOT C    -> transparent while C high
/// Rising edge: master freezes the current D, slave opens and passes it.
/// Data repeaters use delay=2, lock repeaters delay=1, so locks always
/// engage before data can race through.
fn dff_pos() -> CellDef {
    let data_rep = |z: i32| BlockPlacement {
        pos: Pos3::new(1, 0, z),
        block: "minecraft:repeater[facing=north,delay=2,locked=false,powered=false]".into(),
    };
    let lock_rep = |z: i32| BlockPlacement {
        pos: Pos3::new(2, 0, z),
        block: "minecraft:repeater[facing=east,delay=1,locked=false,powered=false]".into(),
    };
    let blocks = vec![
        // data lane x1: D -> master rep -> slave rep -> Q
        wire_at(1, 0, 0),
        wire_at(1, 0, 1),
        data_rep(2),
        wire_at(1, 0, 3),
        data_rep(4),
        wire_at(1, 0, 5),
        wire_at(1, 0, 6),
        // clock: port x5, west spur to the master lock
        wire_at(5, 0, 0),
        wire_at(5, 0, 1),
        wire_at(4, 0, 1),
        wire_at(3, 0, 1),
        wire_at(3, 0, 2),
        lock_rep(2), // master lock, reads C at (3,0,2)
        // NOT C: rail tap -> solid -> torch, routed back to the slave lock
        wire_at(5, 0, 2),
        wire_at(5, 0, 3),
        solid_at(5, 0, 4),
        torch_south_at(5, 0, 5),
        wire_at(4, 0, 5),
        wire_at(4, 0, 4),
        wire_at(3, 0, 4),
        lock_rep(4), // slave lock, reads NOT C at (3,0,4)
    ];
    CellDef {
        name: "$_DFF_P_".into(),
        width: 6,
        height: 2,
        depth: 7,
        delay_ticks: 4,
        ports: vec![
            in_port("D", 1, 0),
            in_port("C", 5, 0),
            out_port("Q", 1, 6),
        ],
        blocks,
    }
}

fn probe_cell() -> CellDef {
    CellDef {
        name: "$_PROBE_".into(),
        width: 1,
        height: 1,
        depth: 1,
        delay_ticks: 0,
        ports: vec![CellPort {
            name: "A".into(),
            direction: PortDirection::Input,
            position: Pos3::new(0, 0, 0),
            facing: Direction::South,
            min_strength: 1,
            drive_strength: 15,
        }],
        blocks: vec![wire_at(0, 0, 0)],
    }
}

#[cfg(test)]
mod clk_window_tests;

#[cfg(test)]
mod strength_tests {
    use super::*;

    /// Geometry-derived electrical model: pin drive strengths and minimum
    /// arrival strengths for every gate, verified against hand-derived
    /// values from the block layouts.
    #[test]
    fn port_strength_model() {
        // the classic cells (the default XOR is the comparator cell since
        // 2026-12-03: its model is checked in sim/mc_cmp_tests.rs)
        let lib = CellLibrary::with_alternates(false, false);
        let (dx, cx) = (&CellLibrary::new().cells["$_XOR_"], &CellLibrary::with_alternates(true, false).cells["$_XOR_"]);
        assert_eq!((dx.width, dx.depth), (cx.width, cx.depth), "default XOR = comparator XOR");
        assert_ne!((dx.width, dx.depth), (lib.cells["$_XOR_"].width, lib.cells["$_XOR_"].depth));
        let port = |cell: &str, name: &str| -> CellPort {
            lib.get(cell)
                .unwrap()
                .ports
                .iter()
                .find(|p| p.name == name)
                .unwrap()
                .clone()
        };
        // outputs: strength the pin really carries
        assert_eq!(port("$_NOT_", "Y").drive_strength, 15);
        assert_eq!(port("$_NAND_", "Y").drive_strength, 14);
        assert_eq!(port("$_AND_", "Y").drive_strength, 15);
        assert_eq!(port("$_OR_", "Y").drive_strength, 13);
        assert_eq!(port("$_NOR_", "Y").drive_strength, 15);
        assert_eq!(port("$_XOR_", "Y").drive_strength, 15);
        assert_eq!(port("$_MUX_", "Y").drive_strength, 10);
        assert_eq!(port("$_DFF_P_", "Q").drive_strength, 14);
        // inputs: minimum arrival strength for full internal fan-out
        assert_eq!(port("$_NOT_", "A").min_strength, 1);
        assert_eq!(port("$_NAND_", "A").min_strength, 1);
        assert_eq!(port("$_OR_", "B").min_strength, 1);
        assert_eq!(port("$_XOR_", "A").min_strength, 3);
        assert_eq!(port("$_XOR_", "B").min_strength, 3);
        assert_eq!(port("$_MUX_", "A").min_strength, 4);
        assert_eq!(port("$_MUX_", "S").min_strength, 4);
        assert_eq!(port("$_DFF_P_", "D").min_strength, 2);
        assert_eq!(port("$_DFF_P_", "C").min_strength, 5);
        // enable flop (celllib/seq.rs)
        assert_eq!(port("$_DFFE_PP_", "Q").drive_strength, 14);
        assert_eq!(port("$_DFFE_PP_", "D").min_strength, 2);
        assert_eq!(port("$_DFFE_PP_", "E").min_strength, 2);
        assert_eq!(port("$_DFFE_PP_", "C").min_strength, 4);
        // complex cells: worst-case single-lane drive; XNOR inherits XOR fan-out
        for (n, y) in [
            ("$_NAND3_", 12), ("$_NAND4_", 11), ("$_AND3_", 15), ("$_AND4_", 15),
            ("$_OR3_", 11), ("$_OR4_", 10), ("$_NOR3_", 15), ("$_NOR4_", 15),
            ("$_ANDNOT_", 15), ("$_ORNOT_", 12), ("$_AOI3_", 15), ("$_AOI4_", 15),
            ("$_OAI3_", 13), ("$_OAI4_", 13), ("$_XNOR_", 14),
        ] {
            assert_eq!(port(n, "Y").drive_strength, y, "{n} Y drive");
            assert_eq!(port(n, "A").min_strength, if n == "$_XNOR_" { 3 } else { 1 }, "{n} A min");
        }
        assert_eq!(port("$_XNOR_", "B").min_strength, 3);
        assert_eq!(port("$_OAI4_", "D").min_strength, 1);
    }

    /// Comparator alternates (AGNI_CELL_XOR/MUX=cmp): same derivation, plus
    /// the MUX drive override (weakest source). Real-engine sweeps in
    /// sim::mc::cmp_tests assert measured output >= these.
    #[test]
    fn port_strength_model_cmp() {
        let lib = CellLibrary::with_alternates(true, true);
        let port = |cell: &str, name: &str| -> CellPort {
            lib.get(cell).unwrap().ports.iter().find(|p| p.name == name).unwrap().clone()
        };
        assert_eq!(port("$_XOR_", "Y").drive_strength, 15);
        assert_eq!(port("$_XOR_", "A").min_strength, 2);
        assert_eq!(port("$_XOR_", "B").min_strength, 2);
        assert_eq!(port("$_MUX_", "Y").drive_strength, 9);
        assert_eq!(port("$_MUX_", "A").min_strength, 1);
        assert_eq!(port("$_MUX_", "S").min_strength, 2);
        assert_eq!(port("$_MUX_", "B").min_strength, 4);
    }
}

#[cfg(test)]
mod genlib_tests {
    use super::*;

    /// Wire charged per gate in `examples/synth/agni.genlib` (`tools/synth/genlib.py --hop`).
    const GENLIB_HOP: f64 = 2.0;

    /// `examples/synth/agni.genlib` is the gate library abc maps on in the depth-aware
    /// synthesis recipe (docs/synth_depth.md). It must describe this library: per gate,
    /// delay = `delay_ticks` + the hop and area = the padded mass the die is sized from,
    /// (width + place.spacing_x) x row pitch. A change of a cell's delay or footprint, or of
    /// the default XOR / MUX variant, must regenerate it (`python tools/synth/genlib.py`).
    #[test]
    fn genlib_matches_library() {
        let text = std::fs::read_to_string("examples/synth/agni.genlib").unwrap();
        let lib = CellLibrary::new();
        let pc = crate::placer::PlacerConfig::default();
        let gates = ["NOT", "AND", "NAND", "OR", "NOR", "XOR", "MUX"];
        let pitch = gates.iter().map(|g| lib.cells[&format!("$_{}_", g)].depth).max().unwrap() + pc.cell_spacing_z;
        let mut seen = 0;
        for line in text.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.first() != Some(&"GATE") || !gates.contains(&f[1]) {
                continue;
            }
            let def = &lib.cells[&format!("$_{}_", f[1])];
            let area: i32 = f[2].parse().unwrap();
            assert_eq!(area, (def.width + pc.cell_spacing_x) * pitch, "{} area", f[1]);
            // PIN * <phase> <load> <max load> <rise delay> <rise fanout delay> <fall delay> <fall fanout delay>
            let pin = f.iter().position(|x| *x == "PIN").unwrap();
            for k in [pin + 5, pin + 7] {
                let d: f64 = f[k].parse().unwrap();
                assert_eq!(d, def.delay_ticks as f64 + GENLIB_HOP, "{} delay", f[1]);
            }
            for k in [pin + 6, pin + 8] {
                assert_eq!(f[k], "0", "{}: no load-dependent delay", f[1]);
            }
            seen += 1;
        }
        assert_eq!(seen, gates.len(), "every mapped gate is in the genlib");
    }
}
