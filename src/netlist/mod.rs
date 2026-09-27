mod yosys_json;

pub use yosys_json::parse_yosys_json;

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
}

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
