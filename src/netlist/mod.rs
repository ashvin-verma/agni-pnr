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
