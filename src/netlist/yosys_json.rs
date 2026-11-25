use super::{Cell, CellId, Net, NetId, Netlist, Port, PortDir};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Deserialize)]
struct YosysJson {
    modules: HashMap<String, YosysModule>,
}

#[derive(Deserialize)]
struct YosysModule {
    #[serde(default)]
    ports: HashMap<String, YosysPort>,
    #[serde(default)]
    cells: HashMap<String, YosysCell>,
    #[serde(default)]
    netnames: HashMap<String, YosysNetname>,
}

#[derive(Deserialize)]
struct YosysPort {
    direction: String,
    bits: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct YosysCell {
    #[serde(rename = "type")]
    cell_type: String,
    #[serde(default)]
    parameters: HashMap<String, serde_json::Value>,
    port_directions: HashMap<String, String>,
    connections: HashMap<String, Vec<serde_json::Value>>,
}

#[derive(Deserialize)]
struct YosysNetname {
    bits: Vec<serde_json::Value>,
}

fn bit_to_net_id(bit: &serde_json::Value) -> Option<NetId> {
    match bit {
        serde_json::Value::Number(n) => n.as_u64().map(|n| n as NetId),
        // constant bits: "0", "1", "x" (x conservatively treated as 0)
        serde_json::Value::String(s) => match s.as_str() {
            "1" => Some(super::CONST1_NET),
            _ => Some(super::CONST0_NET),
        },
        _ => None,
    }
}

pub fn parse_yosys_json(json_str: &str) -> Result<Netlist> {
    let yosys: YosysJson = serde_json::from_str(json_str).context("failed to parse Yosys JSON")?;

    if yosys.modules.is_empty() {
        bail!("no modules in Yosys JSON");
    }

    let (top_name, module) = if yosys.modules.len() == 1 {
        yosys.modules.into_iter().next().unwrap()
    } else {
        // prefer module with "top" attribute, else first
        yosys
            .modules
            .into_iter()
            .find(|(_, m)| {
                m.cells.values().any(|_| true) // heuristic: pick module with cells
            })
            .context("could not determine top module")?
    };

    let mut cells = Vec::new();
    let mut net_drivers: HashMap<NetId, (CellId, String)> = HashMap::new();
    let mut net_sinks: HashMap<NetId, Vec<(CellId, String)>> = HashMap::new();
    let mut all_net_ids = std::collections::BTreeSet::new();

    // Deterministic cell order: serde_json deserializes objects into a
    // HashMap whose iteration order is randomized per process, which would
    // otherwise randomize cell ids -> placement -> the entire routing
    // result run-to-run. Sort by cell name for a stable, reproducible flow.
    // `$scopeinfo` is yosys bookkeeping left by `flatten`, not hardware.
    let mut ordered_cells: Vec<(&String, &YosysCell)> =
        module.cells.iter().filter(|(_, c)| c.cell_type != "$scopeinfo").collect();
    ordered_cells.sort_by(|a, b| a.0.cmp(b.0));
    for (cell_name, yosys_cell) in ordered_cells {
        let cell_id = cells.len() as CellId;

        let mut connections: HashMap<String, Vec<NetId>> = HashMap::new();
        for (port_name, bits) in &yosys_cell.connections {
            let net_ids: Vec<NetId> = bits.iter().filter_map(bit_to_net_id).collect();

            for &nid in &net_ids {
                all_net_ids.insert(nid);
            }

            let is_output = yosys_cell
                .port_directions
                .get(port_name)
                .map(|d| d == "output")
                .unwrap_or(false);

            if is_output {
                for &nid in &net_ids {
                    net_drivers.insert(nid, (cell_id, port_name.clone()));
                }
            } else {
                for &nid in &net_ids {
                    net_sinks
                        .entry(nid)
                        .or_default()
                        .push((cell_id, port_name.clone()));
                }
            }

            connections.insert(port_name.clone(), net_ids);
        }

        let parameters: HashMap<String, String> = yosys_cell
            .parameters
            .iter()
            .map(|(k, v)| {
                let val = match v {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (k.clone(), val)
            })
            .collect();

        cells.push(Cell {
            id: cell_id,
            name: cell_name.clone(),
            cell_type: yosys_cell.cell_type.clone(),
            parameters,
            connections,
        });
    }

    // build net name lookup from netnames section
    let mut net_names: HashMap<NetId, String> = HashMap::new();
    for (name, nn) in &module.netnames {
        for bit in &nn.bits {
            if let Some(nid) = bit_to_net_id(bit) {
                net_names.insert(nid, name.clone());
            }
        }
    }

    // also register nets from port bits
    let mut ports = Vec::new();
    let mut ordered_ports: Vec<(&String, &YosysPort)> = module.ports.iter().collect();
    ordered_ports.sort_by(|a, b| a.0.cmp(b.0));
    for (port_name, yosys_port) in ordered_ports {
        let dir = match yosys_port.direction.as_str() {
            "input" => PortDir::Input,
            "output" => PortDir::Output,
            _ => PortDir::InOut,
        };

        let net_ids: Vec<NetId> = yosys_port.bits.iter().filter_map(bit_to_net_id).collect();

        // multi-bit ports get per-bit endpoint names ("a[0]", "a[1]", …) so
        // each bit lands on its own physical position
        let multi_bit = net_ids.len() > 1;
        for (bit_idx, &nid) in net_ids.iter().enumerate() {
            let endpoint_name = if multi_bit {
                format!("{}[{}]", port_name, bit_idx)
            } else {
                port_name.clone()
            };
            all_net_ids.insert(nid);
            if dir == PortDir::Input {
                net_drivers.entry(nid).or_insert((u32::MAX, endpoint_name.clone()));
            }
            if dir == PortDir::Output {
                net_sinks
                    .entry(nid)
                    .or_default()
                    .push((u32::MAX, endpoint_name));
            }
        }

        ports.push(Port {
            name: port_name.clone(),
            direction: dir,
            net_ids,
        });
    }

    let nets: Vec<Net> = all_net_ids
        .iter()
        .map(|&nid| Net {
            id: nid,
            name: net_names.get(&nid).cloned(),
            driver: net_drivers.get(&nid).cloned(),
            sinks: net_sinks.get(&nid).cloned().unwrap_or_default(),
        })
        .collect();

    Ok(Netlist {
        top_module: top_name,
        cells,
        nets,
        ports,
    })
}
