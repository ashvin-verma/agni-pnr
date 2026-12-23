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
    /// of a derived module (`$paramod...`): the values it was derived with
    #[serde(default)]
    parameter_default_values: HashMap<String, serde_json::Value>,
}

#[derive(Deserialize)]
struct YosysPort {
    direction: String,
    bits: Vec<serde_json::Value>,
}

#[derive(Deserialize, Clone)]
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
    #[serde(default)]
    attributes: HashMap<String, serde_json::Value>,
}

/// `agni_analog` attribute value -> dust budget. Yosys writes integer
/// attributes as 32-char binary strings; also accept decimal or a bare flag.
fn analog_budget(v: &serde_json::Value) -> i32 {
    let d = super::ANALOG_DEFAULT_MAX_LEN;
    let n = match v {
        serde_json::Value::Number(n) => n.as_i64().unwrap_or(d as i64),
        serde_json::Value::String(s) if s.len() == 32 && s.chars().all(|c| c == '0' || c == '1') => {
            i64::from_str_radix(s, 2).unwrap_or(d as i64)
        }
        serde_json::Value::String(s) => s.trim().parse().unwrap_or(d as i64),
        _ => d as i64,
    };
    // 1 = bare flag (`(* agni_analog *)`): the default budget
    if n <= 1 { d } else { (n as i32).min(d) }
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
    parse_at(json_str, None, shift_on())
}

/// The same for a netlist read from `file`: a tape bank's image
/// (`netlist::tape`) is taken relative to the file's directory.
pub fn parse_yosys_json_at(json_str: &str, file: impl AsRef<std::path::Path>) -> Result<Netlist> {
    parse_at(json_str, Some(file.as_ref()), shift_on())
}

/// `synthesis.memories.shift: macro`
fn shift_on() -> bool {
    crate::config::get().synthesis.memories.shift == crate::config::RegfileMap::Macro
}

/// `parse_yosys_json` with the lowering of `agni_shift` given.
#[cfg(test)]
fn parse_mapped(json_str: &str, shift: bool) -> Result<Netlist> {
    parse_at(json_str, None, shift)
}

fn parse_at(json_str: &str, file: Option<&std::path::Path>, shift: bool) -> Result<Netlist> {
    let yosys: YosysJson = serde_json::from_str(json_str).context("failed to parse Yosys JSON")?;

    if yosys.modules.is_empty() {
        bail!("no modules in Yosys JSON");
    }

    // parameters of the derived tape bank modules (`read_verilog -defer` moves
    // them from the cell to the module)
    let tape_params: HashMap<String, HashMap<String, serde_json::Value>> = yosys
        .modules
        .iter()
        .filter(|(n, _)| super::tape::is_derived(n))
        .map(|(n, m)| (n.clone(), m.parameter_default_values.clone()))
        .collect();

    let (top_name, module) = if yosys.modules.len() == 1 {
        yosys.modules.into_iter().next().unwrap()
    } else {
        // prefer module with "top" attribute, else first
        // (a black box such as `agni_tape_bank` is a module without cells)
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
    let lowered = lower_memories(&module.cells, file, &tape_params, shift)?;
    let mut ordered_cells: Vec<(&String, &YosysCell)> =
        lowered.iter().filter(|(_, c)| c.cell_type != "$scopeinfo").collect();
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
    let mut analog_nets: HashMap<NetId, super::AnalogSpec> = HashMap::new();
    for (name, nn) in &module.netnames {
        let analog = nn.attributes.get("agni_analog").map(analog_budget);
        for bit in &nn.bits {
            if let Some(nid) = bit_to_net_id(bit) {
                net_names.insert(nid, name.clone());
                if let (Some(max_len), true) = (analog, matches!(bit, serde_json::Value::Number(_))) {
                    analog_nets.insert(nid, super::AnalogSpec { max_len });
                }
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

    let mut nl = Netlist {
        top_module: top_name,
        cells,
        nets,
        ports,
        analog_nets,
    };
    // place.pads: a pinned constant output gets a pad, driven by a tie cell
    let tied = super::tie_constant_pads(&mut nl, crate::placer::pinned_pads());
    if !tied.is_empty() {
        log::info!(
            "place.pads: {} constant output bits are pinned and get a pad, driven by tie cells ($_NOT_ {}, {}): {}",
            tied.len(),
            super::TIE_HI_CELL,
            super::TIE_LO_CELL,
            tied.join(" ")
        );
    }
    Ok(nl)
}

/// `synthesis.memories.regfile: macro` (was `AGNI_MEM_MACRO=1`): unmapped `$mem_v2` register files become one
/// `$__AGNI_RF_{words}x{bits}_` macro cell (`celllib::mem::regfile`) with
/// one-bit ports C, WE, WA[i], WD[b], RA1[i], RA2[i], RD1[b], RD2[b].
/// Only the shape the macro implements is accepted; anything else is an
/// error naming the reason (never a silent approximation):
/// 1 write port + 2 read ports, all on one positive clock; whole-word write
/// enable; RD_EN tied 1, no read resets; no INIT; same-edge read of the
/// written word = new data (RD_TRANSPARENCY_MASK) or undefined
/// (RD_COLLISION_X_MASK) - the macro is write-first.
/// Without it (`synthesis.memories.regfile: none`), a `$mem_v2` cell is
/// passed through unchanged and `CellLibrary::check_netlist` rejects it.
fn lower_memories(
    cells: &HashMap<String, YosysCell>,
    file: Option<&std::path::Path>,
    tape_params: &HashMap<String, HashMap<String, serde_json::Value>>,
    shift: bool,
) -> Result<HashMap<String, YosysCell>> {
    let on = crate::config::get().synthesis.memories.regfile == crate::config::RegfileMap::Macro;
    let ram = crate::config::get().synthesis.memories.ram == crate::config::RegfileMap::Macro;
    // (unit tests cannot set the configuration: they always lower)
    let tape = cfg!(test) || crate::config::get().synthesis.memories.tape == crate::config::RegfileMap::Macro;
    let mut out = HashMap::with_capacity(cells.len());
    // image files of the tape banks, read once each
    let mut images: HashMap<std::path::PathBuf, Vec<Option<String>>> = HashMap::new();
    for (name, c) in cells {
        // `synthesis.memories.tape: macro`; without it the black box is passed through and
        // `CellLibrary::check_netlist` rejects it
        if super::tape::is_module(&c.cell_type) && tape {
            let mut c = c.clone();
            if let Some(p) = tape_params.get(&c.cell_type) {
                c.parameters = p.clone();
            }
            out.insert(name.clone(), lower_tape(name, &c, file, &mut images)?);
            continue;
        }
        // `synthesis.memories.shift: macro`: the black-box module agni_shift
        if shift && crate::celllib::shift::is_module(&c.cell_type) {
            out.insert(name.clone(), lower_shift(name, c)?);
            continue;
        }
        // a memory without write ports is a ROM: always lowered
        if c.cell_type == "$mem_v2" && param_int(c, "WR_PORTS").ok() == Some(0) {
            out.insert(name.clone(), lower_rom(name, c)?);
            continue;
        }
        // `synthesis.memories.ram: macro`: one RAM macro per read port, unless the
        // register-file macro is on and has this shape
        if ram && c.cell_type == "$mem_v2" && !(on && is_regfile_shape(c)) {
            for (n, cell) in lower_ram(name, c)? {
                out.insert(n, cell);
            }
            continue;
        }
        if !on || c.cell_type != "$mem_v2" {
            out.insert(name.clone(), c.clone());
            continue;
        }
        out.insert(name.clone(), lower_mem(name, c)?);
    }
    Ok(out)
}

fn param_bits(c: &YosysCell, k: &str) -> String {
    match c.parameters.get(k) {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => format!("{:b}", n.as_u64().unwrap_or(0)),
        _ => String::new(),
    }
}

fn param_int(c: &YosysCell, k: &str) -> Result<u64> {
    let b = param_bits(c, k);
    u64::from_str_radix(&b, 2).with_context(|| format!("{} parameter {} = {:?}", c.cell_type, k, b))
}

/// An `agni_tape_bank` black box (`examples/tape/agni_tape.v`) becomes
/// one `$__AGNI_TAPE_{depth}x{bits}_L{latency}_{hash}` macro cell
/// (`celllib::bank`) with ports C, EN, A[i], D[b] and its words in INIT.
/// The lowering reads the image file (`netlist::tape`: path rule, format)
/// and records it as an input of the run.
fn lower_tape(
    name: &str,
    c: &YosysCell,
    file: Option<&std::path::Path>,
    images: &mut HashMap<std::path::PathBuf, Vec<Option<String>>>,
) -> Result<YosysCell> {
    use super::tape;
    let fail = |why: String| -> Result<YosysCell> { bail!("tape bank {}: {}", name, why) };
    let int = |k: &str| -> Result<usize> { Ok(param_int(c, k).with_context(|| format!("tape bank {}", name))? as usize) };
    let (width, depth, latency) = (int("WIDTH")?, int("DEPTH")?, int("LATENCY")?);
    let (offset, lsb, line_bits, lines) = (int("OFFSET")?, int("LSB")?, int("LINE_BITS")?, int("LINES")?);
    if width == 0 || width > 64 {
        return fail(format!("WIDTH {} (need 1..64)", width));
    }
    if !(1..=2).contains(&latency) {
        return fail(format!("LATENCY {} (the macro has 1 or 2; agni_tape.v adds registers for more)", latency));
    }
    if depth < tape::MIN_DEPTH || depth > tape::MAX_DEPTH {
        return fail(format!("DEPTH {} (need {}..{}; agni_tape.v chains banks)", depth, tape::MIN_DEPTH, tape::MAX_DEPTH));
    }
    if lsb + width > line_bits {
        return fail(format!("LSB {} + WIDTH {} exceeds LINE_BITS {}", lsb, width, line_bits));
    }
    let image = match c.parameters.get("IMAGE") {
        Some(serde_json::Value::String(s)) => tape::param_string(s),
        _ => String::new(),
    };
    if image.is_empty() {
        return fail("no IMAGE parameter".into());
    }
    let path = tape::image_path(&image, file).with_context(|| format!("tape bank {}", name))?;
    if !images.contains_key(&path) {
        let text = std::fs::read_to_string(&path).with_context(|| format!("tape bank {}: image {}", name, path.display()))?;
        let img = tape::parse_image(&text).with_context(|| format!("tape bank {}: image {}", name, path.display()))?;
        crate::run::add_input(&path);
        images.insert(path.clone(), img);
    }
    let words = tape::bank_words(&images[&path], lines, line_bits, offset, depth, lsb, width)
        .with_context(|| format!("tape bank {}: image {}", name, path.display()))?;
    let conn = |k: &str| -> Vec<serde_json::Value> { c.connections.get(k).cloned().unwrap_or_default() };
    let (clk, en, addr, q) = (conn("clk"), conn("en"), conn("addr"), conn("q"));
    let ab = tape::addr_bits(depth);
    if clk.len() != 1 || en.len() != 1 || addr.len() != ab || q.len() != width {
        return fail(format!(
            "port widths clk {} en {} addr {} q {} do not match DEPTH/WIDTH (need 1, 1, {}, {})",
            clk.len(), en.len(), addr.len(), q.len(), ab, width
        ));
    }
    let mut connections = HashMap::new();
    let mut port_directions = HashMap::new();
    let mut add = |k: String, v: &serde_json::Value, out: bool| {
        port_directions.insert(k.clone(), if out { "output" } else { "input" }.to_string());
        connections.insert(k, vec![v.clone()]);
    };
    add("C".into(), &clk[0], false);
    add("EN".into(), &en[0], false);
    for (i, a) in addr.iter().enumerate() {
        add(format!("A[{}]", i), a, false);
    }
    for (b, d) in q.iter().enumerate() {
        add(format!("D[{}]", b), d, true);
    }
    if let Some((k, _)) = connections
        .iter()
        .find(|(k, v)| port_directions[*k] == "input" && matches!(v[0], serde_json::Value::String(_)))
    {
        return fail(format!("input {} is a constant", k));
    }
    let init = tape::init_bits(&words, width);
    let h = crate::celllib::rom::contents_hash(&init);
    let mut parameters = HashMap::new();
    parameters.insert("INIT".to_string(), serde_json::Value::String(init));
    parameters.insert("IMAGE".to_string(), serde_json::Value::String(path.display().to_string()));
    Ok(YosysCell { cell_type: tape::cell_type(depth, width, latency as u64, h), parameters, port_directions, connections })
}

/// A `$mem_v2` with no write port (`initial $readmemh(...)` + a clocked
/// read) becomes one `$__AGNI_ROM_{words}x{bits}_{hash}` macro cell
/// (`celllib::rom`) with ports C, A[i], D[b] and the contents in its INIT
/// parameter. Only the shape the macro implements is accepted: one
/// synchronous posedge read port, RD_EN tied 1, no read resets, SIZE =
/// 2^ABITS, OFFSET 0, WIDTH <= 64, no constant address bits. A
/// combinational-read ROM is rejected (the macro has no combinational arc).
fn lower_rom(name: &str, c: &YosysCell) -> Result<YosysCell> {
    let fail = |why: String| -> Result<YosysCell> { bail!("ROM {}: not supported by the ROM macro: {}", name, why) };
    let size = param_int(c, "SIZE")?;
    let width = param_int(c, "WIDTH")?;
    let abits = param_int(c, "ABITS")?;
    let rd = param_int(c, "RD_PORTS")?;
    let offset = param_int(c, "OFFSET").unwrap_or(0);
    if rd != 1 {
        return fail(format!("{} read ports (need 1)", rd));
    }
    if abits == 0 || abits > 12 || size != 1 << abits || offset != 0 {
        return fail(format!("SIZE {} ABITS {} OFFSET {} (need SIZE = 2^ABITS <= 4096, OFFSET 0)", size, abits, offset));
    }
    if width == 0 || width > 64 {
        return fail(format!("WIDTH {} (need 1..64)", width));
    }
    let bit0 = |k: &str| param_bits(c, k).chars().last() == Some('1');
    if !bit0("RD_CLK_ENABLE") {
        return fail("combinational read (RD_CLK_ENABLE 0): only synchronous-read ROMs are supported".into());
    }
    if !bit0("RD_CLK_POLARITY") {
        return fail("negedge read clock".into());
    }
    let conn = |k: &str| -> Vec<serde_json::Value> { c.connections.get(k).cloned().unwrap_or_default() };
    let is_const = |v: &serde_json::Value, s: &str| matches!(v, serde_json::Value::String(x) if x == s);
    if conn("RD_EN").iter().any(|b| !is_const(b, "1")) {
        return fail("RD_EN must be tied 1".into());
    }
    for k in ["RD_ARST", "RD_SRST"] {
        if conn(k).iter().any(|b| !is_const(b, "0")) {
            return fail(format!("{} must be tied 0", k));
        }
    }
    let (clk, ra, rdd) = (conn("RD_CLK"), conn("RD_ADDR"), conn("RD_DATA"));
    let (ab, w) = (abits as usize, width as usize);
    if clk.len() != 1 || ra.len() != ab || rdd.len() != w {
        return fail("port widths do not match ABITS/WIDTH".into());
    }
    let mut init = param_bits(c, "INIT");
    if init.len() < (size * width) as usize {
        // pad short INIT (unset high words) with 0
        init = format!("{}{}", "0".repeat((size * width) as usize - init.len()), init);
    }
    let mut connections = HashMap::new();
    let mut port_directions = HashMap::new();
    let mut add = |k: String, v: &serde_json::Value, out: bool| {
        port_directions.insert(k.clone(), if out { "output" } else { "input" }.to_string());
        connections.insert(k, vec![v.clone()]);
    };
    add("C".into(), &clk[0], false);
    for i in 0..ab {
        add(format!("A[{}]", i), &ra[i], false);
    }
    for b in 0..w {
        add(format!("D[{}]", b), &rdd[b], true);
    }
    if let Some((k, _)) = connections
        .iter()
        .find(|(k, v)| port_directions[*k] == "input" && matches!(v[0], serde_json::Value::String(_)))
    {
        return fail(format!("input {} is a constant", k));
    }
    let h = crate::celllib::rom::contents_hash(&init);
    let mut parameters = HashMap::new();
    parameters.insert("MEMID".to_string(), c.parameters.get("MEMID").cloned().unwrap_or_default());
    parameters.insert("INIT".to_string(), serde_json::Value::String(init));
    Ok(YosysCell {
        cell_type: format!("$__AGNI_ROM_{}x{}_{:016x}", size, width, h),
        parameters,
        port_directions,
        connections,
    })
}

/// A `$mem_v2` the register-file macro has a timing proof for (2 read ports,
/// a measured shape).
fn is_regfile_shape(c: &YosysCell) -> bool {
    let p = |k: &str| param_int(c, k).ok();
    let (Some(rd), Some(size), Some(width), Some(abits)) = (p("RD_PORTS"), p("SIZE"), p("WIDTH"), p("ABITS")) else {
        return false;
    };
    rd == 2
        && abits <= 8
        && size == 1 << abits
        && crate::celllib::mem::measured(abits as i32, width as i32, crate::celllib::mem::macro_tier()).is_some()
}

/// `synthesis.memories.ram: macro`: a `$mem_v2` with one write port and one or
/// two read ports becomes one `$__AGNI_RAM_{words}x{bits}_` macro cell
/// (`celllib::ram`) per read port, with one-bit ports C, WE, WA[i], WD[b],
/// RA[i], RD[b]; two read ports give two macros that share the write port
/// (the second cell is named `{name}$r1`). Accepted: everything on one
/// positive clock, synchronous reads, SIZE = 2^ABITS <= 4096, OFFSET 0, WIDTH
/// <= 64, one whole-word write enable, RD_EN tied 1, no read resets, no INIT,
/// and a read of the word written at the same edge = new data or undefined
/// (the macro is write-first). Anything else is an error naming the reason.
fn lower_ram(name: &str, c: &YosysCell) -> Result<Vec<(String, YosysCell)>> {
    let fail = |why: String| -> Result<Vec<(String, YosysCell)>> {
        bail!("synthesis.memories.ram: memory {} is not supported by the RAM macro: {}", name, why)
    };
    let size = param_int(c, "SIZE")?;
    let width = param_int(c, "WIDTH")?;
    let abits = param_int(c, "ABITS")?;
    let rd = param_int(c, "RD_PORTS")?;
    let wr = param_int(c, "WR_PORTS")?;
    let offset = param_int(c, "OFFSET").unwrap_or(0);
    if wr != 1 || rd == 0 || rd > 2 {
        return fail(format!("{} write / {} read ports (need 1 write, 1 or 2 read)", wr, rd));
    }
    if abits == 0 || abits > 12 || size != 1 << abits || offset != 0 {
        return fail(format!("SIZE {} ABITS {} OFFSET {} (need SIZE = 2^ABITS <= 4096, OFFSET 0)", size, abits, offset));
    }
    if width == 0 || width > 64 {
        return fail(format!("WIDTH {} (need 1..64)", width));
    }
    let nr = rd as usize;
    let all = |k: &str, ch: char, n: usize| {
        let b = param_bits(c, k);
        b.len() >= n && b.chars().rev().take(n).all(|x| x == ch)
    };
    for k in ["RD_CLK_ENABLE", "RD_CLK_POLARITY"] {
        if !all(k, '1', nr) {
            return fail(format!("{} = {} (need synchronous, posedge reads)", k, param_bits(c, k)));
        }
    }
    for k in ["WR_CLK_ENABLE", "WR_CLK_POLARITY"] {
        if !all(k, '1', 1) {
            return fail(format!("{} = {}", k, param_bits(c, k)));
        }
    }
    // per read port: new data (transparent) or undefined on a collision
    let (tr, cx) = (param_bits(c, "RD_TRANSPARENCY_MASK"), param_bits(c, "RD_COLLISION_X_MASK"));
    let bit = |s: &str, i: usize| s.chars().rev().nth(i) == Some('1');
    if (0..nr).any(|i| !bit(&tr, i) && !bit(&cx, i)) {
        return fail(format!(
            "read-during-write must be new-data or undefined (RD_TRANSPARENCY_MASK {}, RD_COLLISION_X_MASK {})",
            tr, cx
        ));
    }
    if param_bits(c, "INIT").chars().any(|x| x == '0' || x == '1') {
        return fail("INIT contents".into());
    }
    let conn = |k: &str| -> Vec<serde_json::Value> { c.connections.get(k).cloned().unwrap_or_default() };
    let is_const = |v: &serde_json::Value, s: &str| matches!(v, serde_json::Value::String(x) if x == s);
    let (rd_clk, wr_clk, rd_en) = (conn("RD_CLK"), conn("WR_CLK"), conn("RD_EN"));
    if wr_clk.len() != 1 || rd_clk.len() != nr || rd_clk.iter().any(|b| *b != wr_clk[0]) {
        return fail("read and write ports must share one clock".into());
    }
    if rd_en.iter().any(|b| !is_const(b, "1")) {
        return fail("RD_EN must be tied 1".into());
    }
    for k in ["RD_ARST", "RD_SRST"] {
        if conn(k).iter().any(|b| !is_const(b, "0")) {
            return fail(format!("{} must be tied 0", k));
        }
    }
    let wr_en = conn("WR_EN");
    if wr_en.len() != width as usize || wr_en.iter().any(|b| *b != wr_en[0]) {
        return fail("per-bit write enables differ (need one whole-word enable)".into());
    }
    let (ab, w) = (abits as usize, width as usize);
    let (wa, wd, ra, rdd) = (conn("WR_ADDR"), conn("WR_DATA"), conn("RD_ADDR"), conn("RD_DATA"));
    if wa.len() != ab || wd.len() != w || ra.len() != nr * ab || rdd.len() != nr * w {
        return fail("port widths do not match ABITS/WIDTH".into());
    }
    let mut out = Vec::new();
    for port in 0..nr {
        let mut connections = HashMap::new();
        let mut port_directions = HashMap::new();
        let mut add = |k: String, v: &serde_json::Value, out: bool| {
            port_directions.insert(k.clone(), if out { "output" } else { "input" }.to_string());
            connections.insert(k, vec![v.clone()]);
        };
        add("C".into(), &wr_clk[0], false);
        add("WE".into(), &wr_en[0], false);
        for i in 0..ab {
            add(format!("WA[{}]", i), &wa[i], false);
            add(format!("RA[{}]", i), &ra[port * ab + i], false);
        }
        for b in 0..w {
            add(format!("WD[{}]", b), &wd[b], false);
            add(format!("RD[{}]", b), &rdd[port * w + b], true);
        }
        if let Some((k, _)) = connections
            .iter()
            .find(|(k, v)| port_directions[*k] == "input" && matches!(v[0], serde_json::Value::String(_)))
        {
            return fail(format!("input {} is a constant", k));
        }
        let mut parameters = HashMap::new();
        parameters.insert("MEMID".to_string(), c.parameters.get("MEMID").cloned().unwrap_or_default());
        let cell = YosysCell { cell_type: format!("$__AGNI_RAM_{}x{}_", size, width), parameters, port_directions, connections };
        out.push((if port == 0 { name.to_string() } else { format!("{}$r{}", name, port) }, cell));
    }
    Ok(out)
}

/// `synthesis.memories.shift: macro`: an instance of the module `agni_shift`
/// (examples/shift/agni_shift.v: clk, adv, d[W], q[W], parameters W and L)
/// becomes one `$__AGNI_SHIFT_{L}x{W}_` macro cell (`celllib::shift`) with
/// one-bit ports C, ADV, D[b], Q[b]. W is the width of the connections; L is
/// the parameter, which a black box only has where the instance sets it. An
/// output bit nobody reads stays open. A constant input is an error naming it.
fn lower_shift(name: &str, c: &YosysCell) -> Result<YosysCell> {
    let fail = |why: String| -> Result<YosysCell> {
        bail!("synthesis.memories.shift: loop {} is not supported by the shift loop macro: {}", name, why)
    };
    let conn = |k: &str| -> Vec<serde_json::Value> { c.connections.get(k).cloned().unwrap_or_default() };
    let (clk, adv, d, q) = (conn("clk"), conn("adv"), conn("d"), conn("q"));
    let w = d.len();
    if clk.len() != 1 || adv.len() != 1 || w == 0 || q.len() != w {
        return fail(format!("ports clk {} adv {} d {} q {} bits wide", clk.len(), adv.len(), w, q.len()));
    }
    if w > 64 {
        return fail(format!("W = {} (need 1..64)", w));
    }
    if !c.parameters.contains_key("L") {
        return fail("the instance does not set the parameter L".into());
    }
    let len = param_int(c, "L")?;
    if len == 0 || len > 4096 {
        return fail(format!("L = {} (need 1..4096)", len));
    }
    if c.parameters.contains_key("W") && param_int(c, "W")? != w as u64 {
        return fail(format!("W = {} but d is {} bits wide", param_int(c, "W")?, w));
    }
    let mut connections = HashMap::new();
    let mut port_directions = HashMap::new();
    let mut add = |k: String, v: &serde_json::Value, out: bool| {
        port_directions.insert(k.clone(), if out { "output" } else { "input" }.to_string());
        connections.insert(k, vec![v.clone()]);
    };
    add("C".into(), &clk[0], false);
    add("ADV".into(), &adv[0], false);
    for b in 0..w {
        add(format!("D[{}]", b), &d[b], false);
        add(format!("Q[{}]", b), &q[b], true);
    }
    let mut constant: Vec<&String> = connections
        .iter()
        .filter(|(k, v)| port_directions[*k] == "input" && matches!(v[0], serde_json::Value::String(_)))
        .map(|(k, _)| k)
        .collect();
    constant.sort();
    if let Some(k) = constant.first() {
        return fail(format!("input {} is a constant", k));
    }
    Ok(YosysCell {
        cell_type: format!("{}{}x{}_", crate::celllib::SHIFT_PREFIX, len, w),
        parameters: HashMap::new(),
        port_directions,
        connections,
    })
}

fn lower_mem(name: &str, c: &YosysCell) -> Result<YosysCell> {
    let fail = |why: String| -> Result<YosysCell> {
        bail!("AGNI_MEM_MACRO: memory {} is not a supported register file: {}", name, why)
    };
    let size = param_int(c, "SIZE")?;
    let width = param_int(c, "WIDTH")?;
    let abits = param_int(c, "ABITS")?;
    let rd = param_int(c, "RD_PORTS")?;
    let wr = param_int(c, "WR_PORTS")?;
    let offset = param_int(c, "OFFSET").unwrap_or(0);
    if wr != 1 || rd != 2 {
        return fail(format!("{} write / {} read ports (need 1 / 2)", wr, rd));
    }
    if abits == 0 || abits > 8 || size != 1 << abits || offset != 0 {
        return fail(format!("SIZE {} ABITS {} OFFSET {} (need SIZE = 2^ABITS <= 256, OFFSET 0)", size, abits, offset));
    }
    if width == 0 || width > 64 {
        return fail(format!("WIDTH {}", width));
    }
    let all = |k: &str, ch: char, n: usize| {
        let b = param_bits(c, k);
        b.len() >= n && b.chars().rev().take(n).all(|x| x == ch)
    };
    for k in ["RD_CLK_ENABLE", "RD_CLK_POLARITY"] {
        if !all(k, '1', 2) {
            return fail(format!("{} = {} (need synchronous, posedge reads)", k, param_bits(c, k)));
        }
    }
    for k in ["WR_CLK_ENABLE", "WR_CLK_POLARITY"] {
        if !all(k, '1', 1) {
            return fail(format!("{} = {}", k, param_bits(c, k)));
        }
    }
    let wf = all("RD_TRANSPARENCY_MASK", '1', 2) || all("RD_COLLISION_X_MASK", '1', 2);
    if !wf {
        return fail(format!(
            "read-during-write must be new-data or undefined (RD_TRANSPARENCY_MASK {}, RD_COLLISION_X_MASK {})",
            param_bits(c, "RD_TRANSPARENCY_MASK"),
            param_bits(c, "RD_COLLISION_X_MASK")
        ));
    }
    let init = param_bits(c, "INIT");
    if init.chars().any(|x| x == '0' || x == '1') {
        return fail("INIT contents".into());
    }
    let conn = |k: &str| -> Vec<serde_json::Value> { c.connections.get(k).cloned().unwrap_or_default() };
    let is_const = |v: &serde_json::Value, s: &str| matches!(v, serde_json::Value::String(x) if x == s);
    let (rd_clk, wr_clk, rd_en) = (conn("RD_CLK"), conn("WR_CLK"), conn("RD_EN"));
    if wr_clk.len() != 1 || rd_clk.len() != 2 || rd_clk.iter().any(|b| *b != wr_clk[0]) {
        return fail("read and write ports must share one clock".into());
    }
    if rd_en.iter().any(|b| !is_const(b, "1")) {
        return fail("RD_EN must be tied 1".into());
    }
    for k in ["RD_ARST", "RD_SRST"] {
        if conn(k).iter().any(|b| !is_const(b, "0")) {
            return fail(format!("{} must be tied 0", k));
        }
    }
    let wr_en = conn("WR_EN");
    if wr_en.len() != width as usize || wr_en.iter().any(|b| *b != wr_en[0]) {
        return fail("per-bit write enables differ (need one whole-word enable)".into());
    }
    let (ab, w) = (abits as usize, width as usize);
    let (wa, wd, ra, rdd) = (conn("WR_ADDR"), conn("WR_DATA"), conn("RD_ADDR"), conn("RD_DATA"));
    if wa.len() != ab || wd.len() != w || ra.len() != 2 * ab || rdd.len() != 2 * w {
        return fail("port widths do not match ABITS/WIDTH".into());
    }
    let mut connections = HashMap::new();
    let mut port_directions = HashMap::new();
    let mut add = |k: String, v: &serde_json::Value, out: bool| {
        port_directions.insert(k.clone(), if out { "output" } else { "input" }.to_string());
        connections.insert(k, vec![v.clone()]);
    };
    add("C".into(), &wr_clk[0], false);
    add("WE".into(), &wr_en[0], false);
    for i in 0..ab {
        add(format!("WA[{}]", i), &wa[i], false);
        add(format!("RA1[{}]", i), &ra[i], false);
        add(format!("RA2[{}]", i), &ra[ab + i], false);
    }
    for b in 0..w {
        add(format!("WD[{}]", b), &wd[b], false);
        add(format!("RD1[{}]", b), &rdd[b], true);
        add(format!("RD2[{}]", b), &rdd[w + b], true);
    }
    // constant-fed macro inputs would need a driven constant net (the
    // flow has none); constant outputs cannot occur
    if let Some((k, _)) = connections
        .iter()
        .find(|(k, v)| port_directions[*k] == "input" && matches!(v[0], serde_json::Value::String(_)))
    {
        return fail(format!("input {} is a constant", k));
    }
    let mut parameters = HashMap::new();
    parameters.insert("MEMID".to_string(), c.parameters.get("MEMID").cloned().unwrap_or_default());
    Ok(YosysCell {
        cell_type: format!("$__AGNI_RF_{}x{}_", size, width),
        parameters,
        port_directions,
        connections,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEMO: &str = "examples/shift/shifttest_synth.json";

    /// The bank of the shift loop demonstration with its four black boxes
    /// lowered, on the gate model with ideal wires against the RTL's vectors:
    /// the lowering's pins and the model's latency are the module's.
    #[test]
    fn shift_loops_lower_to_the_modules_behaviour() {
        let json = std::fs::read_to_string(DEMO).unwrap();
        let nl = parse_mapped(&json, true).unwrap();
        let loops = nl.cells.iter().filter(|c| c.cell_type == "$__AGNI_SHIFT_16x8_").count();
        assert_eq!(loops, 4);
        let lib = crate::celllib::CellLibrary::for_netlist(&nl);
        assert!(lib.dff_fall, "D is held while the clock crosses the word");
        lib.check_netlist(&nl).unwrap();
        let pins = lib.capture_pins("$__AGNI_SHIFT_16x8_").unwrap();
        let of = |n: &str| pins.iter().find(|p| p.0 == n).map(|p| (p.1, p.2)).unwrap();
        assert!(of("ADV").0 > of("D[0]").0 && of("ADV").1 < of("D[0]").1, "{:?}", pins);

        let mut sim = crate::sim::redstone::PostPnrSim::new_ideal(&nl, &lib).unwrap();
        let tv = std::fs::read_to_string("examples/shift/shifttest.tv").unwrap();
        let names = |k: &str| -> Vec<String> {
            let l = tv.lines().find_map(|l| l.strip_prefix(k)).unwrap();
            l.split_whitespace().map(|s| s.to_string()).collect()
        };
        let (ins, outs) = (names("inputs:"), names("outputs:"));
        let mut cycles = 0;
        for l in tv.lines().filter(|l| l.contains('|')) {
            let v: Vec<&str> = l.split_whitespace().filter(|s| *s != "|").collect();
            for (n, x) in ins.iter().zip(&v) {
                sim.set_input(n, *x == "1");
            }
            sim.propagate();
            sim.step_clock("clk").unwrap();
            for (n, x) in outs.iter().zip(&v[ins.len()..]) {
                assert!(*x == "x" || sim.read_output(n) == Some(*x == "1"), "cycle {}: {} is not {}", cycles, n, x);
            }
            cycles += 1;
        }
        assert!(cycles > 600);
    }

    /// Without the knob the black box stays, and the netlist check names the
    /// knob; what the macro cannot do is an error, not an approximation.
    #[test]
    fn shift_loops_are_refused_with_a_reason() {
        let json = std::fs::read_to_string(DEMO).unwrap();
        let nl = parse_mapped(&json, false).unwrap();
        let lib = crate::celllib::CellLibrary::new();
        let e = lib.check_netlist(&nl).unwrap_err().to_string();
        assert!(e.contains("synthesis.memories.shift"), "{}", e);

        let y: YosysJson = serde_json::from_str(&json).unwrap();
        let cells = &y.modules.values().find(|m| !m.cells.is_empty()).unwrap().cells;
        let good = cells.values().find(|c| c.cell_type == "agni_shift").unwrap();
        assert!(lower_shift("u", good).is_ok());
        let bad = |f: &dyn Fn(&mut YosysCell), why: &str| {
            let mut c = good.clone();
            f(&mut c);
            let e = lower_shift("u", &c).err().expect(why).to_string();
            assert!(e.contains(why), "{}", e);
        };
        bad(&|c| { c.parameters.remove("L"); }, "does not set the parameter L");
        bad(&|c| c.connections.get_mut("adv").unwrap()[0] = "1".into(), "input ADV is a constant");
        bad(&|c| c.connections.get_mut("d").unwrap()[3] = "0".into(), "input D[3] is a constant");
        bad(&|c| { c.connections.get_mut("q").unwrap().pop(); }, "bits wide");
    }
}
