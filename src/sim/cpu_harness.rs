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

/// One cycle's view of the CPU's memory-interface outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct BusSample {
    pub valid: bool,
    pub addr: u32,
    pub wdata: u32,
    pub wstrb: u32,
    pub trap: bool,
}

/// Backend the bus model drives. Call order per cycle is always
/// `drive` -> `sample` -> `clock_edge`. The gate-level backend evaluates
/// instantly; the McSim backend maps these onto real redstone-tick time.
pub trait CpuPort {
    /// Hold `resetn` at this level from the next `drive` on.
    fn set_resetn(&mut self, level: bool) -> Result<()>;
    /// Present mem_ready / mem_rdata to the CPU for this cycle.
    fn drive(&mut self, ready: bool, rdata: u32) -> Result<()>;
    /// Read the CPU's pre-edge outputs.
    fn sample(&mut self) -> Result<BusSample>;
    /// Complete the clock cycle (rising edge, capture).
    fn clock_edge(&mut self) -> Result<()>;
}

/// CPU-neutral pin interface for bus models other than picorv32's (see
/// `wishbone_harness`). Per cycle: `apply` (inputs for this cycle) ->
/// `read` (pre-edge outputs, any number) -> `clock_edge`. Multi-bit names
/// are `name[i]`, as in the netlist ports.
pub trait PinPort {
    fn apply(&mut self, inputs: &[(&str, usize, u32)]) -> Result<()>;
    fn read(&mut self, name: &str, width: usize) -> Result<u32>;
    fn clock_edge(&mut self) -> Result<()>;
}

/// Zero-delay gate-level backend (PostPnrSim).
pub struct GatePort<'a>(pub &'a mut PostPnrSim);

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

impl CpuPort for GatePort<'_> {
    fn set_resetn(&mut self, level: bool) -> Result<()> {
        self.0.set_input("resetn", level);
        Ok(())
    }
    fn drive(&mut self, ready: bool, rdata: u32) -> Result<()> {
        self.0.set_input("mem_ready", ready);
        set_bus(self.0, "mem_rdata", 32, rdata)?;
        self.0.propagate();
        Ok(())
    }
    fn sample(&mut self) -> Result<BusSample> {
        self.0.note_toggles();
        Ok(BusSample {
            valid: read_bus(self.0, "mem_valid", 1) != 0,
            addr: read_bus(self.0, "mem_addr", 32),
            wdata: read_bus(self.0, "mem_wdata", 32),
            wstrb: read_bus(self.0, "mem_wstrb", 4),
            trap: read_bus(self.0, "trap", 1) != 0,
        })
    }
    fn clock_edge(&mut self) -> Result<()> {
        self.0.step_clock("clk")
    }
}

impl PinPort for GatePort<'_> {
    fn apply(&mut self, inputs: &[(&str, usize, u32)]) -> Result<()> {
        for &(name, width, v) in inputs {
            set_bus(self.0, name, width, v)?;
        }
        self.0.propagate();
        Ok(())
    }
    fn read(&mut self, name: &str, width: usize) -> Result<u32> {
        for bit in 0..width {
            let n = if width > 1 { format!("{}[{}]", name, bit) } else { name.to_string() };
            if self.0.read_output(&n).is_none() {
                bail!("harness: unknown output bit '{}'", n);
            }
        }
        Ok(read_bus(self.0, name, width))
    }
    fn clock_edge(&mut self) -> Result<()> {
        self.0.step_clock("clk")
    }
}

/// Gate-level backend that hands each cycle's settled net values (inputs
/// applied, before the edge) to a `BurnDyn`: the VAN.BURN.1 workload profile
/// that places the hot torch-burnout window (`signoff.burnout`).
pub struct ProfiledGate<'a> {
    pub sim: &'a mut PostPnrSim,
    pub dynb: Option<&'a mut crate::sim::burnout::BurnDyn>,
}

impl ProfiledGate<'_> {
    fn note(&mut self) {
        if let Some(d) = self.dynb.as_mut() {
            let gv: std::collections::HashMap<u32, bool> = self.sim.net_values().into_iter().collect();
            d.cycle(&gv);
        }
    }
}

impl CpuPort for ProfiledGate<'_> {
    fn set_resetn(&mut self, level: bool) -> Result<()> {
        GatePort(&mut *self.sim).set_resetn(level)
    }
    fn drive(&mut self, ready: bool, rdata: u32) -> Result<()> {
        GatePort(&mut *self.sim).drive(ready, rdata)
    }
    fn sample(&mut self) -> Result<BusSample> {
        GatePort(&mut *self.sim).sample()
    }
    fn clock_edge(&mut self) -> Result<()> {
        self.note();
        CpuPort::clock_edge(&mut GatePort(&mut *self.sim))
    }
}

impl PinPort for ProfiledGate<'_> {
    fn apply(&mut self, inputs: &[(&str, usize, u32)]) -> Result<()> {
        GatePort(&mut *self.sim).apply(inputs)
    }
    fn read(&mut self, name: &str, width: usize) -> Result<u32> {
        GatePort(&mut *self.sim).read(name, width)
    }
    fn clock_edge(&mut self) -> Result<()> {
        self.note();
        PinPort::clock_edge(&mut GatePort(&mut *self.sim))
    }
}

/// Run the CPU with the testbench_ez memory model.
/// `reset_cycles` low-reset cycles, then `run_cycles` of execution.
pub fn run(sim: &mut PostPnrSim, reset_cycles: u32, run_cycles: u32) -> Result<CpuHarnessReport> {
    Ok(run_port(&mut GatePort(sim), reset_cycles, run_cycles)?.0)
}

/// Backend-generic bus model; also returns the per-cycle (ready, sample)
/// trace so two backends can be compared cycle by cycle.
pub fn run_port<P: CpuPort>(
    port: &mut P,
    reset_cycles: u32,
    run_cycles: u32,
) -> Result<(CpuHarnessReport, Vec<(bool, BusSample)>)> {
    let mut memory = [0u32; 256];
    memory[..PROGRAM.len()].copy_from_slice(&PROGRAM);

    let mut mem_ready = false;
    let mut mem_rdata = 0u32;
    let mut writes_to_3fc = Vec::new();
    let mut trap_seen = false;
    let mut trace = Vec::new();

    // reset: resetn low, run the clock
    port.set_resetn(false)?;
    for _ in 0..reset_cycles {
        port.drive(false, 0)?;
        port.clock_edge()?;
    }
    port.set_resetn(true)?;

    for cycle in 0..run_cycles {
        // present current memory-model outputs to the CPU
        port.drive(mem_ready, mem_rdata)?;

        // sample the CPU's pre-edge outputs (what the memory model sees)
        let s = port.sample()?;
        trace.push((mem_ready, s));
        let (mem_valid, mem_addr, mem_wdata, mem_wstrb) = (s.valid, s.addr, s.wdata, s.wstrb);
        if s.trap {
            trap_seen = true;
            log::warn!("harness: trap asserted at cycle {}", cycle);
            return Ok((
                CpuHarnessReport {
                    cycles_run: cycle,
                    writes_to_3fc,
                    trap: true,
                },
                trace,
            ));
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
        port.clock_edge()?;

        mem_ready = next_ready;
        mem_rdata = next_rdata;
    }

    Ok((
        CpuHarnessReport {
            cycles_run: run_cycles,
            writes_to_3fc,
            trap: trap_seen,
        },
        trace,
    ))
}
