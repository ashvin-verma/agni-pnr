pub mod clocked;
pub mod hold;
pub mod pad;
pub mod skew;
pub mod timing;
pub mod walls;
pub mod burnout;
pub mod burn_repair;
pub mod lockstep;
pub mod cpu_harness;
pub mod cpu_program;
pub mod fault;
pub mod mc;
#[cfg(test)]
mod prim_tests;
#[cfg(test)]
mod route3d_tests;
#[cfg(test)]
mod vanilla_tests;
pub mod rcon;
pub mod redstone;
pub mod wishbone_harness;

use crate::celllib::Pos3;
use crate::netlist::{Netlist, PortDir};
use crate::placer::Placement;
use anyhow::{Context, Result};
use std::path::Path;
use std::thread;
use std::time::Duration;

pub struct SimSession {
    rcon: rcon::RconClient,
    input_positions: Vec<(String, Pos3)>,
    output_positions: Vec<(String, Pos3)>,
    probe_positions: Vec<(String, Pos3)>,
    paste_origin: Pos3,
}

#[derive(Debug, Clone)]
pub struct ProbeReading {
    pub name: String,
    pub position: Pos3,
    pub power: u8,
}

#[derive(Debug, Clone)]
pub struct TestVector {
    pub inputs: Vec<(String, bool)>,
    /// outputs with a specified value ("x" or "-" in the file = don't care)
    pub expected: Vec<(String, bool)>,
}

impl SimSession {
    pub fn start(
        rcon_addr: &str,
        rcon_password: &str,
        schem_path: &Path,
        netlist: &Netlist,
        placement: &Placement,
        probe_positions: Vec<(String, Pos3)>,
    ) -> Result<Self> {
        let mut rcon = rcon::RconClient::connect(rcon_addr, rcon_password)?;

        let paste_origin = Pos3::new(0, 64, 0);

        let schem_name = schem_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");

        rcon.command(&format!("//schem load {}", schem_name))?;
        thread::sleep(Duration::from_millis(200));

        rcon.command(&format!(
            "//pos1 {},{},{}",
            paste_origin.x, paste_origin.y, paste_origin.z
        ))?;
        rcon.command("//paste")?;
        thread::sleep(Duration::from_millis(500));

        let mut input_positions = Vec::new();
        let mut output_positions = Vec::new();

        for port in &netlist.ports {
            if let Some(pos) = placement.port_positions.get(&port.name) {
                let world_pos = paste_origin + *pos;
                match port.direction {
                    PortDir::Input => input_positions.push((port.name.clone(), world_pos)),
                    PortDir::Output => output_positions.push((port.name.clone(), world_pos)),
                    PortDir::InOut => {
                        input_positions.push((port.name.clone(), world_pos));
                        output_positions.push((port.name.clone(), world_pos));
                    }
                }
            }
        }

        let world_probes: Vec<(String, Pos3)> = probe_positions
            .iter()
            .map(|(name, pos)| (name.clone(), paste_origin + *pos))
            .collect();

        // place levers at input positions
        for (name, pos) in &input_positions {
            let lever_pos = Pos3::new(pos.x, pos.y + 1, pos.z - 1);
            rcon.command(&format!(
                "setblock {} {} {} minecraft:lever[face=floor,facing=south,powered=false]",
                lever_pos.x, lever_pos.y, lever_pos.z
            ))?;
            log::info!(
                "placed lever for input '{}' at ({},{},{})",
                name,
                lever_pos.x,
                lever_pos.y,
                lever_pos.z
            );
        }

        log::info!(
            "simulation session started: {} inputs, {} outputs, {} probes",
            input_positions.len(),
            output_positions.len(),
            world_probes.len()
        );

        Ok(Self {
            rcon,
            input_positions,
            output_positions,
            probe_positions: world_probes,
            paste_origin,
        })
    }

    pub fn set_input(&mut self, name: &str, value: bool) -> Result<()> {
        let (_, pos) = self
            .input_positions
            .iter()
            .find(|(n, _)| n == name)
            .context(format!("unknown input '{}'", name))?;

        let lever_pos = Pos3::new(pos.x, pos.y + 1, pos.z - 1);
        let powered = if value { "true" } else { "false" };
        self.rcon.command(&format!(
            "setblock {} {} {} minecraft:lever[face=floor,facing=south,powered={}]",
            lever_pos.x, lever_pos.y, lever_pos.z, powered
        ))?;
        Ok(())
    }

    pub fn tick(&mut self, count: u32) -> Result<()> {
        self.rcon.command(&format!("/tick step {}", count))?;
        thread::sleep(Duration::from_millis(50 + (count as u64) * 5));
        Ok(())
    }

    pub fn read_output(&mut self, name: &str) -> Result<u8> {
        let (_, pos) = self
            .output_positions
            .iter()
            .find(|(n, _)| n == name)
            .context(format!("unknown output '{}'", name))?;

        let resp = self.rcon.command(&format!(
            "data get block {} {} {} Power",
            pos.x, pos.y, pos.z
        ))?;

        Ok(parse_power_from_response(&resp))
    }

    pub fn read_probe(&mut self, name: &str) -> Result<ProbeReading> {
        let (_, pos) = self
            .probe_positions
            .iter()
            .find(|(n, _)| n == name)
            .context(format!("unknown probe '{}'", name))?;
        let pos = *pos;

        let resp = self.rcon.command(&format!(
            "data get block {} {} {} Power",
            pos.x, pos.y, pos.z
        ))?;

        Ok(ProbeReading {
            name: name.to_string(),
            position: pos,
            power: parse_power_from_response(&resp),
        })
    }

    pub fn read_all_probes(&mut self) -> Result<Vec<ProbeReading>> {
        let names: Vec<String> = self
            .probe_positions
            .iter()
            .map(|(n, _)| n.clone())
            .collect();
        let mut readings = Vec::new();
        for name in &names {
            readings.push(self.read_probe(name)?);
        }
        Ok(readings)
    }

    pub fn run_test_vector(
        &mut self,
        tv: &TestVector,
        settle_ticks: u32,
    ) -> Result<Vec<(String, bool, bool)>> {
        for (name, value) in &tv.inputs {
            self.set_input(name, *value)?;
        }

        self.tick(settle_ticks)?;

        let mut results = Vec::new();
        for (name, expected) in &tv.expected {
            let actual_power = self.read_output(name)?;
            let actual = actual_power > 0;
            results.push((name.clone(), *expected, actual));
        }
        Ok(results)
    }

    pub fn run_test_vectors(
        &mut self,
        vectors: &[TestVector],
        settle_ticks: u32,
    ) -> Result<TestReport> {
        let mut report = TestReport {
            total: vectors.len(),
            passed: 0,
            failed: 0,
            results: Vec::new(),
        };

        for (i, tv) in vectors.iter().enumerate() {
            let results = self.run_test_vector(tv, settle_ticks)?;
            let all_pass = results.iter().all(|(_, exp, act)| exp == act);
            if all_pass {
                report.passed += 1;
            } else {
                report.failed += 1;
            }
            report.results.push(TestVectorResult {
                index: i,
                inputs: tv.inputs.clone(),
                outputs: results,
                pass: all_pass,
            });
        }

        Ok(report)
    }
}

#[derive(Debug)]
pub struct TestReport {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub results: Vec<TestVectorResult>,
}

#[derive(Debug)]
pub struct TestVectorResult {
    pub index: usize,
    pub inputs: Vec<(String, bool)>,
    pub outputs: Vec<(String, bool, bool)>, // (name, expected, actual)
    pub pass: bool,
}

impl std::fmt::Display for TestReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "Test Report: {}/{} passed", self.passed, self.total)?;
        for r in &self.results {
            let status = if r.pass { "PASS" } else { "FAIL" };
            let inputs: Vec<String> = r
                .inputs
                .iter()
                .map(|(n, v)| format!("{}={}", n, *v as u8))
                .collect();
            let outputs: Vec<String> = r
                .outputs
                .iter()
                .map(|(n, exp, act)| {
                    if exp == act {
                        format!("{}={}", n, *act as u8)
                    } else {
                        format!("{}={}(expected {})", n, *act as u8, *exp as u8)
                    }
                })
                .collect();
            writeln!(
                f,
                "  [{}] #{}: {} -> {}",
                status,
                r.index,
                inputs.join(" "),
                outputs.join(" ")
            )?;
        }
        Ok(())
    }
}

fn parse_power_from_response(resp: &str) -> u8 {
    // MCHPRS responds with something like "Block data tag has the following value: 15"
    // or the raw NBT data. Try to extract the number.
    resp.chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>()
        .parse::<u8>()
        .unwrap_or(0)
}

/// A parsed .tv file. `clock` (from an optional `clock: <name>` header)
/// turns each vector into: apply inputs -> one full clock cycle -> check.
pub struct Testbench {
    pub clock: Option<String>,
    pub vectors: Vec<TestVector>,
}

pub fn parse_test_vectors(path: &Path) -> Result<Testbench> {
    let content = std::fs::read_to_string(path).context(format!(
        "failed to read test vector file: {}",
        path.display()
    ))?;

    let mut vectors = Vec::new();
    let mut input_names: Vec<String> = Vec::new();
    let mut output_names: Vec<String> = Vec::new();
    let mut clock: Option<String> = None;

    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        if line.starts_with("clock:") {
            clock = Some(line["clock:".len()..].trim().to_string());
            continue;
        }
        if line.starts_with("inputs:") {
            input_names = line["inputs:".len()..]
                .split_whitespace()
                .map(|s| s.to_string())
                .collect();
            continue;
        }
        if line.starts_with("outputs:") {
            output_names = line["outputs:".len()..]
                .split_whitespace()
                .map(|s| s.to_string())
                .collect();
            continue;
        }

        // data line: "0 1 1 | 0 1" (inputs | expected outputs)
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() != 2 {
            continue;
        }

        let in_vals: Vec<bool> = parts[0].split_whitespace().map(|s| s != "0").collect();
        let out_vals: Vec<Option<bool>> = parts[1]
            .split_whitespace()
            .map(|s| if matches!(s, "x" | "-") { None } else { Some(s != "0") })
            .collect();

        if in_vals.len() != input_names.len() || out_vals.len() != output_names.len() {
            log::warn!("skipping malformed test vector line: {}", line);
            continue;
        }

        vectors.push(TestVector {
            inputs: input_names
                .iter()
                .zip(in_vals)
                .map(|(n, v)| (n.clone(), v))
                .collect(),
            expected: output_names
                .iter()
                .zip(out_vals)
                .filter_map(|(n, v)| v.map(|v| (n.clone(), v)))
                .collect(),
        });
    }

    Ok(Testbench { clock, vectors })
}
