use crate::celllib::{CellLibrary, PortDirection};
use crate::netlist::{NetId, Netlist, PortDir, CONST0_NET, CONST1_NET};
use crate::placer::Placement;
use crate::router::RoutingResult;
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};

/// Post-PNR gate-level simulator.
///
/// - Combinational cells are topologically levelized once at build time and
///   evaluated in a single ordered pass (no fixpoint iteration).
/// - `$_DFF_P_` is edge-triggered: Q captures D on a 0->1 transition of C,
///   all captures applied simultaneously between passes.
/// - A net whose route failed delivers 0 to its readers, so routing
///   failures visibly break the circuit under test.
pub struct PostPnrSim {
    /// dense net values (driver side)
    pub(super) values: Vec<bool>,
    /// per dense net: all routes present (false floors reads to 0)
    pub(super) delivered_ok: Vec<bool>,
    /// combinational cells in topological order
    pub(super) comb: Vec<CombCell>,
    pub(super) dffs: Vec<Dff>,
    /// register-file macros (`$__AGNI_RF_*`): write-first 1W2R memories
    pub(super) mems: Vec<Mem>,
    /// tape bank macros (`$__AGNI_TAPE_*`)
    pub(super) tapes: Vec<Tape>,
    pub(super) net_index: HashMap<NetId, usize>,
    pub(super) input_ports: HashMap<String, usize>,
    pub(super) output_ports: HashMap<String, usize>,
    failed_nets: Vec<NetId>,
    /// per dense net: bit 0 = seen low, bit 1 = seen high (when enabled)
    toggles: Option<Vec<u8>>,
}

pub(super) struct CombCell {
    pub(super) op: GateOp,
    pub(super) inputs: [usize; 4],
    pub(super) n_inputs: usize,
    pub(super) output: usize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum GateOp {
    Not,
    And,
    Nand,
    Or,
    Nor,
    Xor,
    Mux,
    Xnor,
    AndNot,
    OrNot,
    Aoi3,
    Oai3,
    Aoi4,
    Oai4,
    /// wide AND/OR over `n_inputs`, optionally inverted
    AndN { inv: bool },
    OrN { inv: bool },
}

pub(super) struct Dff {
    pub(super) d: usize,
    pub(super) c: usize,
    /// optional synchronous enable (`$_DFFE_PP_`): Q holds when E is low
    pub(super) e: Option<usize>,
    pub(super) q: usize,
    last_c: bool,
}

/// Register-file macro at gate level: on C's rise the addressed word is
/// written (WE), then both read ports register the (new) contents - the
/// write-first behaviour the macro has in MCHPRS (`celllib::mem`).
/// A ROM macro is the same with no write port and one read port (A -> D).
/// A shift loop (`celllib::shift`) is one write and one read port without
/// addresses: WE is ADV, and an advance moves every word one place, the word
/// on D into place 0 and the last one onto Q.
pub(super) struct Mem {
    pub(super) cell: u32,
    pub(super) c: usize,
    /// (WE, WA, WD); None for a ROM
    pub(super) write: Option<(usize, Vec<usize>, Vec<usize>)>,
    /// (address, data out) per read port
    pub(super) reads: Vec<(Vec<usize>, Vec<usize>)>,
    pub(super) data: Vec<u64>,
    pub(super) shift: bool,
    last_c: bool,
}

/// Tape bank macro at gate level (`celllib::bank`): on C's rise the output
/// row takes the first row's word (LATENCY 2) and the first row takes the
/// addressed word if EN is high (an address past the last word reads 0),
/// else it holds. D shows the output row, with LATENCY 1 the first row.
/// Both rows power up at 0.
pub(super) struct Tape {
    pub(super) cell: u32,
    pub(super) c: usize,
    pub(super) en: usize,
    pub(super) addr: Vec<usize>,
    pub(super) d: Vec<usize>,
    pub(super) data: std::sync::Arc<crate::celllib::bank::BankMeta>,
    pub(super) latency: i32,
    /// the first row and the output row
    pub(super) row1: u64,
    pub(super) row2: u64,
    last_c: bool,
}

impl PostPnrSim {
    pub fn new(
        netlist: &Netlist,
        celllib: &CellLibrary,
        placement: &Placement,
        routing: &RoutingResult,
    ) -> Result<Self> {
        let _ = placement;
        Self::build(netlist, celllib, Some(routing))
    }

    /// Netlist-level simulation with ideal (perfect) routing — every net
    /// delivers. Lets sequential designs be validated before PnR works.
    pub fn new_ideal(netlist: &Netlist, celllib: &CellLibrary) -> Result<Self> {
        Self::build(netlist, celllib, None)
    }

    fn build(
        netlist: &Netlist,
        celllib: &CellLibrary,
        routing: Option<&RoutingResult>,
    ) -> Result<Self> {
        // dense net indexing (netlist ids are sparse yosys bit numbers)
        let mut net_index: HashMap<NetId, usize> = HashMap::new();
        for net in &netlist.nets {
            let next = net_index.len();
            net_index.entry(net.id).or_insert(next);
        }
        for id in [CONST0_NET, CONST1_NET] {
            let next = net_index.len();
            net_index.entry(id).or_insert(next);
        }
        let n_nets = net_index.len();

        // routing connectivity: net delivers only if every sink route exists
        let mut delivered_ok = vec![true; n_nets];
        let mut failed_nets = Vec::new();
        if let Some(routing) = routing {
            let routed: HashSet<NetId> = routing.wires.iter().map(|w| w.net_id).collect();
            for net in &netlist.nets {
                let needs_route = net.driver.is_some()
                    && !net.sinks.is_empty()
                    && !(matches!(net.driver, Some((id, _)) if id == u32::MAX)
                        && net.sinks.iter().all(|(id, _)| *id == u32::MAX));
                if needs_route && !routed.contains(&net.id) {
                    delivered_ok[net_index[&net.id]] = false;
                    failed_nets.push(net.id);
                }
            }
        }

        // port name -> dense net (multi-bit ports use "name[i]")
        let mut input_ports = HashMap::new();
        let mut output_ports = HashMap::new();
        for port in &netlist.ports {
            let multi_bit = port.net_ids.len() > 1;
            for (bit_idx, &net_id) in port.net_ids.iter().enumerate() {
                let endpoint_name = if multi_bit {
                    format!("{}[{}]", port.name, bit_idx)
                } else {
                    port.name.clone()
                };
                let dense = net_index[&net_id];
                match port.direction {
                    PortDir::Input => {
                        input_ports.insert(endpoint_name, dense);
                    }
                    PortDir::Output => {
                        output_ports.insert(endpoint_name, dense);
                    }
                    PortDir::InOut => {
                        input_ports.insert(endpoint_name.clone(), dense);
                        output_ports.insert(endpoint_name, dense);
                    }
                }
            }
        }

        // build cells with celldef-port-ordered inputs
        let mut comb_unordered = Vec::new();
        let mut dffs = Vec::new();
        let mut mems = Vec::new();
        let mut tapes = Vec::new();

        for cell in &netlist.cells {
            if cell.cell_type == "$_PROBE_" {
                continue;
            }
            if let Some(info) = celllib.macros.get(&cell.cell_type) {
                let pin = |name: String| -> Result<usize> {
                    let nid = cell
                        .connections
                        .get(&name)
                        .and_then(|v| v.first())
                        .ok_or_else(|| anyhow::anyhow!("macro {} pin {} unconnected", cell.name, name))?;
                    net_index.get(nid).copied().ok_or_else(|| anyhow::anyhow!("unmapped net {} on {}", nid, cell.name))
                };
                let bus = |p: &str, n: usize| -> Result<Vec<usize>> { (0..n).map(|i| pin(format!("{}[{}]", p, i))).collect() };
                match &info.kind {
                    crate::celllib::mem::MacroKind::Rf(meta) => {
                        let words = meta.words as usize;
                        let (ab, bits) = (words.trailing_zeros() as usize, meta.planes[0].store[0].len());
                        mems.push(Mem {
                            cell: cell.id,
                            c: pin("C".into())?,
                            write: Some((pin("WE".into())?, bus("WA", ab)?, bus("WD", bits)?)),
                            reads: vec![(bus("RA1", ab)?, bus("RD1", bits)?), (bus("RA2", ab)?, bus("RD2", bits)?)],
                            data: vec![0; words],
                            shift: false,
                            last_c: false,
                        });
                    }
                    crate::celllib::mem::MacroKind::Ram(meta) => {
                        let ab = meta.words.trailing_zeros() as usize;
                        mems.push(Mem {
                            cell: cell.id,
                            c: pin("C".into())?,
                            write: Some((pin("WE".into())?, bus("WA", ab)?, bus("WD", meta.bits)?)),
                            reads: vec![(bus("RA", ab)?, bus("RD", meta.bits)?)],
                            data: vec![0; meta.words],
                            shift: false,
                            last_c: false,
                        });
                    }
                    crate::celllib::mem::MacroKind::Shift(meta) => {
                        mems.push(Mem {
                            cell: cell.id,
                            c: pin("C".into())?,
                            write: Some((pin("ADV".into())?, Vec::new(), bus("D", meta.bits)?)),
                            reads: vec![(Vec::new(), bus("Q", meta.bits)?)],
                            data: vec![0; meta.len],
                            shift: true,
                            last_c: false,
                        });
                    }
                    crate::celllib::mem::MacroKind::Rom(meta) => {
                        let ab = meta.words.trailing_zeros() as usize;
                        mems.push(Mem {
                            cell: cell.id,
                            c: pin("C".into())?,
                            write: None,
                            reads: vec![(bus("A", ab)?, bus("D", meta.bits)?)],
                            data: meta.data.clone(),
                            shift: false,
                            last_c: false,
                        });
                    }
                    crate::celllib::mem::MacroKind::Tape(meta, _) => {
                        tapes.push(Tape {
                            cell: cell.id,
                            c: pin("C".into())?,
                            en: pin("EN".into())?,
                            addr: bus("A", meta.spec.abits() as usize)?,
                            d: bus("D", meta.spec.bits as usize)?,
                            data: meta.clone(),
                            latency: meta.spec.latency,
                            row1: 0,
                            row2: 0,
                            last_c: false,
                        });
                    }
                }
                continue;
            }
            let op = match cell.cell_type.as_str() {
                "$_NOT_" => Some(GateOp::Not),
                "$_AND_" => Some(GateOp::And),
                "$_NAND_" => Some(GateOp::Nand),
                "$_OR_" => Some(GateOp::Or),
                "$_NOR_" => Some(GateOp::Nor),
                "$_XOR_" => Some(GateOp::Xor),
                "$_MUX_" => Some(GateOp::Mux),
                "$_XNOR_" => Some(GateOp::Xnor),
                "$_ANDNOT_" => Some(GateOp::AndNot),
                "$_ORNOT_" => Some(GateOp::OrNot),
                "$_AOI3_" => Some(GateOp::Aoi3),
                "$_OAI3_" => Some(GateOp::Oai3),
                "$_AOI4_" => Some(GateOp::Aoi4),
                "$_OAI4_" => Some(GateOp::Oai4),
                "$_AND3_" | "$_AND4_" => Some(GateOp::AndN { inv: false }),
                "$_NAND3_" | "$_NAND4_" => Some(GateOp::AndN { inv: true }),
                "$_OR3_" | "$_OR4_" => Some(GateOp::OrN { inv: false }),
                "$_NOR3_" | "$_NOR4_" => Some(GateOp::OrN { inv: true }),
                "$_DFF_P_" | "$_DFFE_PP_" => None,
                other => bail!("simulator: unknown cell type '{}' ({})", other, cell.name),
            };

            let celldef = celllib
                .get(&cell.cell_type)
                .ok_or_else(|| anyhow::anyhow!("no celldef for {}", cell.cell_type))?;

            let mut inputs: Vec<usize> = Vec::new();
            let mut output: Option<usize> = None;
            for port_def in &celldef.ports {
                let Some(net_ids) = cell.connections.get(&port_def.name) else {
                    continue;
                };
                let Some(&nid) = net_ids.first() else {
                    continue;
                };
                let dense = *net_index
                    .get(&nid)
                    .ok_or_else(|| anyhow::anyhow!("unmapped net {} on {}", nid, cell.name))?;
                match port_def.direction {
                    PortDirection::Input => inputs.push(dense),
                    PortDirection::Output => output = Some(dense),
                }
            }
            let output = output
                .ok_or_else(|| anyhow::anyhow!("cell {} has no connected output", cell.name))?;

            match op {
                Some(op) => {
                    let expected = match op {
                        GateOp::Not => 1,
                        GateOp::Mux | GateOp::Aoi3 | GateOp::Oai3 => 3,
                        GateOp::Aoi4 | GateOp::Oai4 => 4,
                        GateOp::AndN { .. } | GateOp::OrN { .. } => {
                            if cell.cell_type.ends_with("4_") {
                                4
                            } else {
                                3
                            }
                        }
                        _ => 2,
                    };
                    if inputs.len() != expected {
                        bail!(
                            "cell {} ({}): {} connected inputs, expected {}",
                            cell.name,
                            cell.cell_type,
                            inputs.len(),
                            expected
                        );
                    }
                    let mut arr = [0usize; 4];
                    arr[..inputs.len()].copy_from_slice(&inputs);
                    comb_unordered.push(CombCell {
                        op,
                        inputs: arr,
                        n_inputs: inputs.len(),
                        output,
                    });
                }
                None => {
                    let has_e = cell.cell_type == "$_DFFE_PP_";
                    if inputs.len() != 2 + has_e as usize {
                        bail!("DFF {} needs D, C{} connected", cell.name, if has_e { ", E" } else { "" });
                    }
                    // celldef port order: D, C, [E], Q
                    dffs.push(Dff {
                        d: inputs[0],
                        c: inputs[1],
                        e: if has_e { Some(inputs[2]) } else { None },
                        q: output,
                        last_c: false,
                    });
                }
            }
        }

        // topological levelization (Kahn). Sources: primary inputs, DFF Qs,
        // constants, undriven nets. Edges: comb cell -> comb cells reading
        // its output net.
        let n_comb = comb_unordered.len();
        let mut driver_of_net: Vec<Option<usize>> = vec![None; n_nets];
        for (ci, cell) in comb_unordered.iter().enumerate() {
            driver_of_net[cell.output] = Some(ci);
        }
        let mut indegree = vec![0usize; n_comb];
        let mut readers: Vec<Vec<usize>> = vec![Vec::new(); n_comb];
        for (ci, cell) in comb_unordered.iter().enumerate() {
            for &inp in &cell.inputs[..cell.n_inputs] {
                if let Some(driver) = driver_of_net[inp] {
                    indegree[ci] += 1;
                    readers[driver].push(ci);
                }
            }
        }

        let mut queue: Vec<usize> = (0..n_comb).filter(|&ci| indegree[ci] == 0).collect();
        let mut topo_order = Vec::with_capacity(n_comb);
        let mut head = 0;
        while head < queue.len() {
            let ci = queue[head];
            head += 1;
            topo_order.push(ci);
            for &r in &readers[ci] {
                indegree[r] -= 1;
                if indegree[r] == 0 {
                    queue.push(r);
                }
            }
        }
        if topo_order.len() != n_comb {
            bail!(
                "combinational loop detected: {} of {} cells unorderable",
                n_comb - topo_order.len(),
                n_comb
            );
        }

        let mut comb: Vec<CombCell> = Vec::with_capacity(n_comb);
        let mut taken: Vec<Option<CombCell>> = comb_unordered.into_iter().map(Some).collect();
        for ci in topo_order {
            comb.push(taken[ci].take().unwrap());
        }

        let mut values = vec![false; n_nets];
        values[net_index[&CONST1_NET]] = true;
        // a ROM's address flops power up at 0, so its outputs show word 0
        for m in mems.iter().filter(|m| m.write.is_none()) {
            for (i, &d) in m.reads[0].1.iter().enumerate() {
                values[d] = m.data[0] >> i & 1 == 1;
            }
        }

        let mut sim = Self {
            values,
            delivered_ok,
            comb,
            dffs,
            mems,
            tapes,
            net_index,
            input_ports,
            output_ports,
            failed_nets,
            toggles: None,
        };
        sim.eval_comb();
        for i in 0..sim.dffs.len() {
            sim.dffs[i].last_c = sim.read_net(sim.dffs[i].c);
        }
        for i in 0..sim.mems.len() {
            sim.mems[i].last_c = sim.read_net(sim.mems[i].c);
        }
        for i in 0..sim.tapes.len() {
            sim.tapes[i].last_c = sim.read_net(sim.tapes[i].c);
        }
        Ok(sim)
    }

    #[inline]
    fn read_net(&self, dense: usize) -> bool {
        self.values[dense] && self.delivered_ok[dense]
    }

    fn eval_comb(&mut self) {
        for cell in &self.comb {
            let rd = |i: usize| self.values[cell.inputs[i]] && self.delivered_ok[cell.inputs[i]];
            let a = rd(0);
            let v = match cell.op {
                GateOp::Not => !a,
                GateOp::And => a && rd(1),
                GateOp::Nand => !(a && rd(1)),
                GateOp::Or => a || rd(1),
                GateOp::Nor => !(a || rd(1)),
                GateOp::Xor => a ^ rd(1),
                GateOp::Xnor => !(a ^ rd(1)),
                GateOp::AndNot => a && !rd(1),
                GateOp::OrNot => a || !rd(1),
                GateOp::Mux => {
                    if rd(2) {
                        rd(1)
                    } else {
                        a
                    }
                }
                GateOp::Aoi3 => !((a && rd(1)) || rd(2)),
                GateOp::Oai3 => !((a || rd(1)) && rd(2)),
                GateOp::Aoi4 => !((a && rd(1)) || (rd(2) && rd(3))),
                GateOp::Oai4 => !((a || rd(1)) && (rd(2) || rd(3))),
                GateOp::AndN { inv } => {
                    (0..cell.n_inputs).all(|i| rd(i)) ^ inv
                }
                GateOp::OrN { inv } => {
                    (0..cell.n_inputs).any(|i| rd(i)) ^ inv
                }
            };
            self.values[cell.output] = v;
        }
    }

    /// Evaluate combinational logic, then fire any DFFs whose clock nets
    /// saw a rising edge; repeat until no more edges fire (handles derived
    /// clocks; primary-clock designs converge in one iteration).
    pub fn propagate(&mut self) {
        self.eval_comb();
        for _ in 0..8 {
            let mut captures: Vec<(usize, bool)> = Vec::new();
            for dff in &mut self.dffs {
                let c_now = self.values[dff.c] && self.delivered_ok[dff.c];
                if c_now && !dff.last_c {
                    let en = dff.e.map_or(true, |e| self.values[e] && self.delivered_ok[e]);
                    if en {
                        captures.push((dff.q, self.values[dff.d] && self.delivered_ok[dff.d]));
                    }
                }
                dff.last_c = c_now;
            }
            for mi in 0..self.mems.len() {
                let rd = |d: usize| self.values[d] && self.delivered_ok[d];
                let m = &self.mems[mi];
                let c_now = rd(m.c);
                if c_now && !m.last_c {
                    let word = |v: &[usize]| v.iter().enumerate().fold(0u64, |a, (i, &d)| a | (rd(d) as u64) << i);
                    let wr = m.write.as_ref().map(|(we, wa, wd)| (rd(*we), word(wa) as usize, word(wd)));
                    let mut ra: Vec<usize> = m.reads.iter().map(|(a, _)| word(a) as usize).collect();
                    let m = &mut self.mems[mi];
                    if m.shift {
                        ra[0] = m.data.len() - 1;
                    }
                    if let Some((true, wa, wd)) = wr {
                        if m.shift {
                            m.data.rotate_right(1);
                        }
                        m.data[wa] = wd; // a shift loop has no address: word 0
                    }
                    for (p, (_, rdv)) in m.reads.iter().enumerate() {
                        let v = m.data[ra[p]];
                        for (i, &d) in rdv.iter().enumerate() {
                            captures.push((d, v >> i & 1 == 1));
                        }
                    }
                }
                self.mems[mi].last_c = c_now;
            }
            for ti in 0..self.tapes.len() {
                let rd = |d: usize| self.values[d] && self.delivered_ok[d];
                let t = &self.tapes[ti];
                let c_now = rd(t.c);
                if c_now && !t.last_c {
                    let read = rd(t.en).then(|| {
                        let a = t.addr.iter().enumerate().fold(0usize, |a, (i, &d)| a | (rd(d) as usize) << i);
                        t.data.data.get(a).copied().unwrap_or(0)
                    });
                    let t = &mut self.tapes[ti];
                    t.row2 = t.row1;
                    if let Some(w) = read {
                        t.row1 = w;
                    }
                    let out = if t.latency >= 2 { t.row2 } else { t.row1 };
                    for (i, &d) in t.d.iter().enumerate() {
                        let v = out >> i & 1 == 1;
                        if self.values[d] != v {
                            captures.push((d, v));
                        }
                    }
                }
                self.tapes[ti].last_c = c_now;
            }
            if captures.is_empty() {
                return;
            }
            for (q, v) in captures {
                self.values[q] = v;
            }
            self.eval_comb();
        }
        log::warn!("propagate: clock edges still firing after 8 iterations");
    }

    pub fn set_input(&mut self, name: &str, value: bool) -> bool {
        if let Some(&dense) = self.input_ports.get(name) {
            self.values[dense] = value;
            true
        } else {
            false
        }
    }

    /// One full clock cycle on the named clock input: low phase, then
    /// rising edge (DFF capture), leaving the clock high-evaluated and
    /// then returned low without an edge.
    pub fn step_clock(&mut self, clock: &str) -> Result<()> {
        if !self.set_input(clock, false) {
            bail!("unknown clock input '{}'", clock);
        }
        self.propagate();
        self.set_input(clock, true);
        self.propagate();
        self.set_input(clock, false);
        self.propagate();
        Ok(())
    }

    /// Both rows of every tape bank: (cell id, first row, output row).
    pub fn tape_rows(&self) -> Vec<(u32, u64, u64)> {
        self.tapes.iter().map(|t| (t.cell, t.row1, t.row2)).collect()
    }

    /// Contents of every writable macro (not ROMs): (cell id, words; a shift
    /// loop's by place: word i is in stage i).
    pub fn mem_contents(&self) -> Vec<(u32, &[u64])> {
        self.mems.iter().filter(|m| m.write.is_some()).map(|m| (m.cell, m.data.as_slice())).collect()
    }

    pub fn read_output(&self, name: &str) -> Option<bool> {
        self.output_ports.get(name).map(|&dense| self.read_net(dense))
    }

    /// Current boolean value of every net (dense scan) — used by the
    /// electrical differ to compare gate-level expectation vs in-world
    /// power.
    pub fn net_values(&self) -> Vec<(NetId, bool)> {
        self.net_index
            .iter()
            .map(|(&nid, &idx)| (nid, self.values[idx] && self.delivered_ok[idx]))
            .collect()
    }

    /// Start recording which values every net takes at sample points.
    pub fn track_toggles(&mut self) {
        self.toggles = Some(vec![0; self.values.len()]);
    }

    /// Record the current net values (no-op unless tracking).
    pub fn note_toggles(&mut self) {
        if let Some(t) = &mut self.toggles {
            for (s, &v) in t.iter_mut().zip(&self.values) {
                *s |= 1 << v as u8;
            }
        }
    }

    /// Recorded values of a net (bit 0 = low seen, bit 1 = high seen).
    pub fn toggles_of(&self, net: NetId) -> u8 {
        match (&self.toggles, self.net_index.get(&net)) {
            (Some(t), Some(&i)) => t[i],
            _ => 0,
        }
    }

    pub fn dense_net(&self, net: NetId) -> Option<usize> {
        self.net_index.get(&net).copied()
    }

    /// Value of a dense net as its readers see it.
    pub fn value_at(&self, dense: usize) -> bool {
        self.read_net(dense)
    }

    pub fn routing_failures(&self) -> Vec<NetId> {
        self.failed_nets.clone()
    }

    pub fn net_count(&self) -> usize {
        self.net_index.len()
    }

    /// Combinational test vector: set inputs, propagate, compare.
    /// If `clock` is given, a full clock cycle runs after inputs settle.
    pub fn run_test_vector(
        &mut self,
        inputs: &[(&str, bool)],
        expected: &[(&str, bool)],
        clock: Option<&str>,
    ) -> Result<(bool, Vec<(String, bool, bool)>)> {
        for (name, value) in inputs {
            self.set_input(name, *value);
        }
        match clock {
            Some(clk) => self.step_clock(clk)?,
            None => self.propagate(),
        }

        let mut results = Vec::new();
        let mut all_pass = true;
        for (name, exp) in expected {
            let actual = self.read_output(name).unwrap_or(false);
            if actual != *exp {
                all_pass = false;
            }
            results.push((name.to_string(), *exp, actual));
        }
        Ok((all_pass, results))
    }
}
