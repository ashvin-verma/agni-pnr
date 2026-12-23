pub mod tape;
mod yosys_json;

pub use yosys_json::{parse_yosys_json, parse_yosys_json_at};

/// Read a Yosys JSON netlist from a file (the form that knows where the
/// images of tape banks are: next to the netlist).
pub fn load(path: impl AsRef<std::path::Path>) -> anyhow::Result<Netlist> {
    let path = path.as_ref();
    let s = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{}: {}", path.display(), e))?;
    parse_yosys_json_at(&s, path)
}

use std::collections::HashMap;

pub type NetId = u32;
pub type CellId = u32;

/// Reserved net ids for constant drivers (yosys JSON encodes constant
/// bits as the strings "0"/"1"/"x"). These nets have no driver cell;
/// simulators seed them, PnR treats them as pre-driven.
pub const CONST0_NET: NetId = u32::MAX - 1;
pub const CONST1_NET: NetId = u32::MAX - 2;

#[derive(Debug, Clone)]
pub struct Netlist {
    pub top_module: String,
    pub cells: Vec<Cell>,
    pub nets: Vec<Net>,
    pub ports: Vec<Port>,
    /// Nets that carry an analog 0..15 strength value (Verilog wire
    /// attribute `(* agni_analog = L *)`): routed with no repeaters, at most
    /// `max_len` dust blocks from driver to every sink, no wired-OR with any
    /// other net or own-branch shortcut. Empty for every current design.
    pub analog_nets: HashMap<NetId, AnalogSpec>,
}

/// Routing contract of an analog net (see `Netlist::analog_nets`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnalogSpec {
    /// maximum dust blocks (strength loss) from the driver pin to any sink
    pub max_len: i32,
}

/// Default analog dust budget: a 15 driver still delivers >= 1.
pub const ANALOG_DEFAULT_MAX_LEN: i32 = 14;

#[derive(Debug, Clone)]
pub struct Cell {
    pub id: CellId,
    pub name: String,
    pub cell_type: String,
    pub parameters: HashMap<String, String>,
    pub connections: HashMap<String, Vec<NetId>>,
}

#[derive(Debug, Clone)]
pub struct Net {
    pub id: NetId,
    pub name: Option<String>,
    pub driver: Option<(CellId, String)>,
    pub sinks: Vec<(CellId, String)>,
}

#[derive(Debug, Clone)]
pub struct Port {
    pub name: String,
    pub direction: PortDir,
    pub net_ids: Vec<NetId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortDir {
    Input,
    Output,
    InOut,
}

/// Names of the tie cells `tie_constant_pads` adds (and of the nets they drive).
pub const TIE_HI_CELL: &str = "$agni$tie1";
pub const TIE_LO_CELL: &str = "$agni$tie0";

/// `place.pads`: a constant output bit that is pinned gets a pad like any other
/// output, so that its lamp shows the value (docs/pads.md). One `$_NOT_` with
/// its input tied to 0 (`TIE_HI_CELL`) drives every pinned constant-1 bit; a
/// second `$_NOT_` behind it (`TIE_LO_CELL`) drives every pinned constant-0
/// bit. The bits leave the constant nets, so the placer, the router and the
/// checks see ordinary outputs. A constant output that is not pinned stays a
/// constant without a pad. Returns the port bits changed, in port order.
pub fn tie_constant_pads<V>(nl: &mut Netlist, pads: &std::collections::BTreeMap<String, V>) -> Vec<String> {
    // (port index, bit, name) of the pinned constant bits
    let mut hi: Vec<(usize, usize, String)> = Vec::new();
    let mut lo: Vec<(usize, usize, String)> = Vec::new();
    if pads.is_empty() {
        return Vec::new();
    }
    for (pi, port) in nl.ports.iter().enumerate() {
        if port.direction != PortDir::Output {
            continue;
        }
        let multi = port.net_ids.len() > 1;
        for (bi, &n) in port.net_ids.iter().enumerate() {
            let name = if multi { format!("{}[{}]", port.name, bi) } else { port.name.clone() };
            if !pads.contains_key(&name) {
                continue;
            }
            if n == CONST1_NET {
                hi.push((pi, bi, name));
            } else if n == CONST0_NET {
                lo.push((pi, bi, name));
            }
        }
    }
    if hi.is_empty() && lo.is_empty() {
        return Vec::new();
    }
    fn net_mut(nl: &mut Netlist, id: NetId) -> &mut Net {
        let i = match nl.nets.iter().position(|n| n.id == id) {
            Some(i) => i,
            None => {
                nl.nets.push(Net { id, name: None, driver: None, sinks: Vec::new() });
                nl.nets.len() - 1
            }
        };
        &mut nl.nets[i]
    }
    fn add_not(nl: &mut Netlist, name: &str, a: NetId, y: NetId) {
        let id = nl.cells.len() as CellId;
        let mut connections = HashMap::new();
        connections.insert("A".to_string(), vec![a]);
        connections.insert("Y".to_string(), vec![y]);
        nl.cells.push(Cell {
            id,
            name: name.to_string(),
            cell_type: "$_NOT_".to_string(),
            parameters: HashMap::new(),
            connections,
        });
        net_mut(nl, a).sinks.push((id, "A".to_string()));
        let out = net_mut(nl, y);
        out.name = Some(name.to_string());
        out.driver = Some((id, "Y".to_string()));
    }
    fn move_bits(nl: &mut Netlist, bits: &[(usize, usize, String)], from: NetId, to: NetId) {
        for (pi, bi, name) in bits {
            nl.ports[*pi].net_ids[*bi] = to;
            net_mut(nl, from).sinks.retain(|s| !(s.0 == u32::MAX && &s.1 == name));
            net_mut(nl, to).sinks.push((u32::MAX, name.clone()));
        }
    }
    let free = nl
        .nets
        .iter()
        .map(|n| n.id)
        .filter(|&i| i != CONST0_NET && i != CONST1_NET)
        .max()
        .map_or(2, |m| m + 1);
    let (h, l) = (free, free + 1);
    add_not(nl, TIE_HI_CELL, CONST0_NET, h);
    move_bits(nl, &hi, CONST1_NET, h);
    if !lo.is_empty() {
        add_not(nl, TIE_LO_CELL, h, l);
        move_bits(nl, &lo, CONST0_NET, l);
    }
    nl.nets.sort_by_key(|n| n.id);
    let mut changed: Vec<(usize, usize, String)> = hi;
    changed.extend(lo);
    changed.sort();
    changed.into_iter().map(|c| c.2).collect()
}
