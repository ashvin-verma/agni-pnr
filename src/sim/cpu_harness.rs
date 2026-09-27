//! Bus-functional harness for picorv32's native memory interface,
//! mirroring third_party/picorv32/testbench_ez.v: a 256-word memory
//! preloaded with the same 6-instruction program, the same one-cycle
//! mem_ready handshake, and the same pass criterion (incrementing
//! writes to 0x3fc).

use super::redstone::PostPnrSim;
use anyhow::{bail, Result};

/// The embedded program from testbench_ez.v (increments mem[0x3fc] forever).
const PROGRAM: [u32; 6] = [
    0x3fc00093, //       li   x1,1020
    0x0000a023, //       sw   x0,0(x1)
    0x0000a103, // loop: lw   x2,0(x1)
    0x00110113, //       addi x2,x2,1
    0x0020a023, //       sw   x2,0(x1)
    0xff5ff06f, //       j    <loop>
];

pub struct CpuHarnessReport {
    pub cycles_run: u32,
    pub writes_to_3fc: Vec<u32>,
    pub trap: bool,
}

impl CpuHarnessReport {
    pub fn pass(&self) -> bool {
        !self.trap
            && self.writes_to_3fc.len() >= 3
            && self
                .writes_to_3fc
                .windows(2)
                .all(|w| w[1] == w[0].wrapping_add(1))
    }
}

fn read_bus(sim: &PostPnrSim, name: &str, width: usize) -> u32 {
    let mut v = 0u32;
    for bit in 0..width {
        let bit_name = if width > 1 {
            format!("{}[{}]", name, bit)
        } else {
            name.to_string()
        };
        if sim.read_output(&bit_name).unwrap_or(false) {
            v |= 1 << bit;
        }
    }
    v
}

fn set_bus(sim: &mut PostPnrSim, name: &str, width: usize, value: u32) -> Result<()> {
    for bit in 0..width {
        let bit_name = if width > 1 {
            format!("{}[{}]", name, bit)
        } else {
            name.to_string()
        };
        if !sim.set_input(&bit_name, (value >> bit) & 1 == 1) {
            bail!("harness: unknown input bit '{}'", bit_name);
        }
    }
    Ok(())
}

/// Run the CPU with the testbench_ez memory model.
/// `reset_cycles` low-reset cycles, then `run_cycles` of execution.
pub fn run(sim: &mut PostPnrSim, reset_cycles: u32, run_cycles: u32) -> Result<CpuHarnessReport> {
    let mut memory = [0u32; 256];
    memory[..PROGRAM.len()].copy_from_slice(&PROGRAM);

    let mut mem_ready = false;
    let mut mem_rdata = 0u32;
    let mut writes_to_3fc = Vec::new();
    let mut trap_seen = false;

    // reset: resetn low, run the clock
    sim.set_input("resetn", false);
    set_bus(sim, "mem_rdata", 32, 0)?;
    sim.set_input("mem_ready", false);
    for _ in 0..reset_cycles {
        sim.step_clock("clk")?;
    }
    sim.set_input("resetn", true);

    for cycle in 0..run_cycles {
        // present current memory-model outputs to the CPU
        sim.set_input("mem_ready", mem_ready);
        set_bus(sim, "mem_rdata", 32, mem_rdata)?;
        sim.propagate();

        // sample the CPU's pre-edge outputs (what the memory model sees)
        let mem_valid = read_bus(sim, "mem_valid", 1) != 0;
        let mem_addr = read_bus(sim, "mem_addr", 32);
        let mem_wdata = read_bus(sim, "mem_wdata", 32);
        let mem_wstrb = read_bus(sim, "mem_wstrb", 4);
        if read_bus(sim, "trap", 1) != 0 {
            trap_seen = true;
            log::warn!("harness: trap asserted at cycle {}", cycle);
            return Ok(CpuHarnessReport {
                cycles_run: cycle,
                writes_to_3fc,
                trap: true,
            });
        }

        // transaction completes this cycle (valid && ready)
        if mem_valid && mem_ready {
            if mem_wstrb != 0 {
                if mem_addr == 0x3fc {
                    writes_to_3fc.push(mem_wdata);
                    log::info!("harness: write 0x3fc = {:#010x}", mem_wdata);
                }
            }
        }

        // memory model's clocked update (testbench_ez always block):
        // mem_ready <= 0; if (valid && !ready && addr < 1024) respond
        let mut next_ready = false;
        let mut next_rdata = mem_rdata;
        if mem_valid && !mem_ready && mem_addr < 1024 {
            let word = (mem_addr >> 2) as usize;
            next_ready = true;
            next_rdata = memory[word];
            if mem_wstrb != 0 {
                let mut cur = memory[word];
                for byte in 0..4 {
                    if mem_wstrb & (1 << byte) != 0 {
                        let mask = 0xffu32 << (byte * 8);
                        cur = (cur & !mask) | (mem_wdata & mask);
                    }
                }
                memory[word] = cur;
            }
        }

        // clock edge: CPU captures with the inputs presented above
        sim.step_clock("clk")?;

        mem_ready = next_ready;
        mem_rdata = next_rdata;
    }

    Ok(CpuHarnessReport {
        cycles_run: run_cycles,
        writes_to_3fc,
        trap: trap_seen,
    })
}
