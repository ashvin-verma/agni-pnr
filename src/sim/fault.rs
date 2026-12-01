//! Gate-level fault injection: 64 copies of the netlist in parallel (one
//! machine word per net), lane 0 fault-free, every other lane with one fault
//! and its own memory, all running the same program.
//!
//! The fault-free lane must pass every program and lane semantics are the
//! same truth tables as `PostPnrSim` (checked by `lane0_matches_post_pnr`).

use super::cpu_harness::BusSample;
use super::cpu_program::{BusModel, MemCfg, Program, Verdict};
use super::redstone::{GateOp, PostPnrSim};
use anyhow::{bail, Context, Result};

pub const LANES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fault {
    /// net stuck at a value (0 = trunk wire removed, 1 = shorted to power)
    Net { net: usize, v: bool },
    /// one input pin of a combinational cell reads a constant (0 = branch removed)
    Pin { cell: usize, pin: usize, v: bool },
    /// D pin of a flop reads a constant
    D { ff: usize, v: bool },
    /// wrong gate in place of the right one
    Op { cell: usize, op: GateOp },
    /// mux legs swapped
    Swap { cell: usize },
    /// output inverted
    Inv { cell: usize },
}

struct Site {
    lane: u32,
    fault: Fault,
}

pub struct LaneSim {
    v: Vec<u64>,
    ops: Vec<(GateOp, [u32; 4], u8, u32)>,
    ffs: Vec<(u32, u32)>,
    /// per comb cell: index+1 into `sites`
    marked: Vec<u32>,
    sites: Vec<Vec<Site>>,
    /// per net / per flop forced values: (and-mask, or-mask)
    q_force: Vec<(u64, u64)>,
    d_force: Vec<(u64, u64)>,
    in_force: Vec<(usize, u64, u64)>,
    cap: Vec<u64>,
}

fn eval(op: GateOp, i: [u64; 4], n: usize) -> u64 {
    let [a, b, c, d] = i;
    match op {
        GateOp::Not => !a,
        GateOp::And => a & b,
        GateOp::Nand => !(a & b),
        GateOp::Or => a | b,
        GateOp::Nor => !(a | b),
        GateOp::Xor => a ^ b,
        GateOp::Xnor => !(a ^ b),
        GateOp::AndNot => a & !b,
        GateOp::OrNot => a | !b,
        GateOp::Mux => (c & b) | (!c & a),
        GateOp::Aoi3 => !((a & b) | c),
        GateOp::Oai3 => !((a | b) & c),
        GateOp::Aoi4 => !((a & b) | (c & d)),
        GateOp::Oai4 => !((a | b) & (c | d)),
        GateOp::AndN { inv } => {
            let x = i[..n].iter().fold(!0, |x, y| x & y);
            if inv { !x } else { x }
        }
        GateOp::OrN { inv } => {
            let x = i[..n].iter().fold(0, |x, y| x | y);
            if inv { !x } else { x }
        }
    }
}

impl LaneSim {
    pub fn new(base: &PostPnrSim, faults: &[Fault]) -> Result<Self> {
        if faults.len() >= LANES {
            bail!("at most {} faults at once", LANES - 1);
        }
        let clk = *base.input_ports.get("clk").context("no clk port")?;
        if !base.mems.is_empty() {
            bail!("fault simulation does not model register-file macros");
        }
        if base.dffs.iter().any(|f| f.c != clk || f.e.is_some()) {
            bail!("fault simulation needs plain flops clocked by clk");
        }
        if base.delivered_ok.iter().any(|d| !d) {
            bail!("fault simulation needs a fully routed (or ideal) netlist");
        }
        let mut s = LaneSim {
            v: base.values.iter().map(|_| 0).collect(),
            ops: base
                .comb
                .iter()
                .map(|c| (c.op, c.inputs.map(|x| x as u32), c.n_inputs as u8, c.output as u32))
                .collect(),
            ffs: base.dffs.iter().map(|f| (f.d as u32, f.q as u32)).collect(),
            marked: vec![0; base.comb.len()],
            sites: Vec::new(),
            q_force: vec![(!0, 0); base.dffs.len()],
            d_force: vec![(!0, 0); base.dffs.len()],
            in_force: Vec::new(),
            cap: vec![0; base.dffs.len()],
        };
        if let Some(&one) = base.net_index.get(&crate::netlist::CONST1_NET) {
            s.v[one] = !0;
        }
        let force = |m: &mut (u64, u64), bit: u64, v: bool| if v { m.1 |= bit } else { m.0 &= !bit };
        for (k, &f) in faults.iter().enumerate() {
            let lane = k as u32 + 1;
            let bit = 1u64 << lane;
            let cell = match f {
                Fault::Net { net, v } => {
                    if let Some(i) = s.ops.iter().position(|o| o.3 as usize == net) {
                        Some(i)
                    } else if let Some(i) = s.ffs.iter().position(|o| o.1 as usize == net) {
                        force(&mut s.q_force[i], bit, v);
                        None
                    } else {
                        let mut m = (!0, 0);
                        force(&mut m, bit, v);
                        s.in_force.push((net, m.0, m.1));
                        None
                    }
                }
                Fault::D { ff, v } => {
                    force(&mut s.d_force[ff], bit, v);
                    None
                }
                Fault::Pin { cell, .. } | Fault::Op { cell, .. } | Fault::Swap { cell } | Fault::Inv { cell } => {
                    Some(cell)
                }
            };
            if let Some(c) = cell {
                if s.marked[c] == 0 {
                    s.sites.push(Vec::new());
                    s.marked[c] = s.sites.len() as u32;
                }
                s.sites[s.marked[c] as usize - 1].push(Site { lane, fault: f });
            }
        }
        for (i, f) in s.ffs.iter().enumerate() {
            let m = s.q_force[i];
            s.v[f.1 as usize] = s.v[f.1 as usize] & m.0 | m.1;
        }
        Ok(s)
    }

    pub fn eval(&mut self) {
        for k in 0..self.in_force.len() {
            let (n, a, o) = self.in_force[k];
            self.v[n] = self.v[n] & a | o;
        }
        for (k, &(op, inp, n, out)) in self.ops.iter().enumerate() {
            let i = inp.map(|x| self.v[x as usize]);
            let mut y = eval(op, i, n as usize);
            if self.marked[k] != 0 {
                for s in &self.sites[self.marked[k] as usize - 1] {
                    let bit = 1u64 << s.lane;
                    let mut j = i;
                    let z = match s.fault {
                        Fault::Net { v, .. } => if v { !0 } else { 0 },
                        Fault::Pin { pin, v, .. } => {
                            j[pin] = if v { !0 } else { 0 };
                            eval(op, j, n as usize)
                        }
                        Fault::Op { op, .. } => eval(op, i, n as usize),
                        Fault::Swap { .. } => {
                            j.swap(0, 1);
                            eval(op, j, n as usize)
                        }
                        Fault::Inv { .. } => !y,
                        Fault::D { .. } => unreachable!(),
                    };
                    y = y & !bit | z & bit;
                }
            }
            self.v[out as usize] = y;
        }
    }

    pub fn clock(&mut self) {
        for (k, f) in self.ffs.iter().enumerate() {
            let m = self.d_force[k];
            self.cap[k] = self.v[f.0 as usize] & m.0 | m.1;
        }
        for (k, f) in self.ffs.iter().enumerate() {
            let m = self.q_force[k];
            self.v[f.1 as usize] = self.cap[k] & m.0 | m.1;
        }
    }
}

struct Ports {
    resetn: usize,
    ready: usize,
    rdata: Vec<usize>,
    valid: usize,
    trap: usize,
    addr: Vec<usize>,
    wdata: Vec<usize>,
    wstrb: Vec<usize>,
}

fn ports(b: &PostPnrSim) -> Result<Ports> {
    let i = |n: &str| b.input_ports.get(n).copied().with_context(|| format!("no input {}", n));
    let o = |n: &str| b.output_ports.get(n).copied().with_context(|| format!("no output {}", n));
    let bus = |f: &dyn Fn(&str) -> Result<usize>, n: &str, w: usize| -> Result<Vec<usize>> {
        (0..w).map(|k| f(&format!("{}[{}]", n, k))).collect()
    };
    Ok(Ports {
        resetn: i("resetn")?,
        ready: i("mem_ready")?,
        rdata: bus(&i, "mem_rdata", 32)?,
        valid: o("mem_valid")?,
        trap: o("trap")?,
        addr: bus(&o, "mem_addr", 32)?,
        wdata: bus(&o, "mem_wdata", 32)?,
        wstrb: bus(&o, "mem_wstrb", 4)?,
    })
}

/// Run one program on up to 63 faulty copies. Returns the verdict per lane
/// (lane 0 = fault free) and the fault-free cycle count.
pub fn run_lanes(
    base: &PostPnrSim,
    faults: &[Fault],
    prog: &Program,
    cfg: MemCfg,
    reset_cycles: u32,
) -> Result<(Vec<Verdict>, u32)> {
    let p = ports(base)?;
    let mut s = LaneSim::new(base, faults)?;
    let n = faults.len() + 1;
    for _ in 0..reset_cycles {
        s.eval();
        s.clock();
    }
    s.v[p.resetn] = !0;
    let mut bus: Vec<BusModel> = (0..n)
        .map(|_| {
            let mut b = BusModel::new(prog, cfg);
            b.keep_log = false;
            b
        })
        .collect();
    let mut verdict: Vec<Option<Verdict>> = vec![None; n];
    let mut live = n;
    let mut golden_cycles = 0;
    let mut cycle = 0u32;
    while live > 0 {
        let mut rdy = 0u64;
        let mut data = [0u64; 32];
        for l in (0..n).filter(|&l| verdict[l].is_none()) {
            let (r, d) = bus[l].present();
            rdy |= (r as u64) << l;
            for (b, w) in data.iter_mut().enumerate() {
                *w |= ((d >> b & 1) as u64) << l;
            }
        }
        s.v[p.ready] = rdy;
        for (b, w) in data.iter().enumerate() {
            s.v[p.rdata[b]] = *w;
        }
        s.eval();
        let get = |ids: &[usize], l: usize| {
            ids.iter().enumerate().fold(0u32, |a, (b, &i)| a | ((s.v[i] >> l & 1) as u32) << b)
        };
        for l in 0..n {
            if verdict[l].is_some() {
                continue;
            }
            let smp = BusSample {
                valid: s.v[p.valid] >> l & 1 == 1,
                addr: get(&p.addr, l),
                wdata: get(&p.wdata, l),
                wstrb: get(&p.wstrb, l),
                trap: s.v[p.trap] >> l & 1 == 1,
            };
            if let Some(v) = bus[l].observe(prog, &smp) {
                if l == 0 {
                    golden_cycles = cycle + 1;
                }
                verdict[l] = Some(v);
                live -= 1;
            }
        }
        s.clock();
        cycle += 1;
        // a copy still running long after the good one is a hang
        if verdict[0].is_some() && cycle > golden_cycles * 2 + 500 {
            break;
        }
    }
    Ok((verdict.into_iter().map(|v| v.unwrap_or(Verdict::Timeout)).collect(), golden_cycles))
}

/// Every modelled fault of the netlist.
pub fn all_faults(b: &PostPnrSim) -> Vec<Fault> {
    let mut f = Vec::new();
    for (cell, c) in b.comb.iter().enumerate() {
        f.push(Fault::Net { net: c.output, v: false });
        f.push(Fault::Net { net: c.output, v: true });
        f.push(Fault::Inv { cell });
        for pin in 0..c.n_inputs {
            f.push(Fault::Pin { cell, pin, v: false });
            f.push(Fault::Pin { cell, pin, v: true });
        }
        let wrong = match c.op {
            GateOp::And => Some(GateOp::Or),
            GateOp::Or => Some(GateOp::And),
            GateOp::Nand => Some(GateOp::Nor),
            GateOp::Nor => Some(GateOp::Nand),
            GateOp::Xor => Some(GateOp::Or),
            GateOp::Xnor => Some(GateOp::Nor),
            _ => None,
        };
        if let Some(op) = wrong {
            f.push(Fault::Op { cell, op });
        }
        if c.op == GateOp::Mux {
            f.push(Fault::Swap { cell });
        }
    }
    for (ff, d) in b.dffs.iter().enumerate() {
        f.push(Fault::Net { net: d.q, v: false });
        f.push(Fault::Net { net: d.q, v: true });
        f.push(Fault::D { ff, v: false });
        f.push(Fault::D { ff, v: true });
    }
    f
}

/// Deterministic sample of `n` faults.
pub fn sample(mut f: Vec<Fault>, n: usize, seed: u32) -> Vec<Fault> {
    let mut x = seed as u64 | 1 << 40;
    let n = n.min(f.len());
    for i in 0..n {
        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let j = i + (x >> 33) as usize % (f.len() - i);
        f.swap(i, j);
    }
    f.truncate(n);
    f
}

impl Fault {
    pub fn kind(&self) -> &'static str {
        match self {
            Fault::Net { v: false, .. } => "net-cut",
            Fault::Net { v: true, .. } => "net-stuck1",
            Fault::Pin { v: false, .. } => "pin-cut",
            Fault::Pin { v: true, .. } => "pin-stuck1",
            Fault::D { v: false, .. } => "d-cut",
            Fault::D { v: true, .. } => "d-stuck1",
            Fault::Op { .. } => "wrong-gate",
            Fault::Swap { .. } => "mux-swap",
            Fault::Inv { .. } => "inverted",
        }
    }
    /// dense net the fault sits on (cell output, or the flop's Q)
    pub fn net(&self, b: &PostPnrSim) -> usize {
        match *self {
            Fault::Net { net, .. } => net,
            Fault::D { ff, .. } => b.dffs[ff].q,
            Fault::Pin { cell, .. } | Fault::Op { cell, .. } | Fault::Swap { cell } | Fault::Inv { cell } => {
                b.comb[cell].output
            }
        }
    }
}

/// Inject faults, run every program on each, report who catches what.
#[allow(clippy::too_many_arguments)]
pub fn campaign(
    nl: &crate::netlist::Netlist,
    base: &PostPnrSim,
    progs: &[Program],
    cfg: MemCfg,
    reset_cycles: u32,
    n: usize,
    drop: bool,
    out: Option<&std::path::Path>,
) -> Result<()> {
    use std::collections::BTreeMap;
    let all = all_faults(base);
    let total = all.len();
    let faults = if n == 0 { all } else { sample(all, n, 1) };
    println!("{} of {} modelled faults, {} programs", faults.len(), total, progs.len());
    let net_name: std::collections::HashMap<usize, String> = nl
        .nets
        .iter()
        .filter_map(|n| {
            Some((base.dense_net(n.id)?, format!("{}:{}", n.id, n.name.as_deref().unwrap_or(""))))
        })
        .collect();
    // hits[fault] = (program, verdict)
    let mut hits: Vec<Vec<(usize, Verdict)>> = vec![Vec::new(); faults.len()];
    let t0 = std::time::Instant::now();
    for (pi, p) in progs.iter().enumerate() {
        let todo: Vec<usize> =
            (0..faults.len()).filter(|&i| !drop || hits[i].is_empty()).collect();
        for chunk in todo.chunks(LANES - 1) {
            let fs: Vec<Fault> = chunk.iter().map(|&i| faults[i]).collect();
            let (v, _) = run_lanes(base, &fs, p, cfg, reset_cycles)?;
            if v[0] != Verdict::Pass {
                bail!("{}: fault-free copy gives {:?}", p.name, v[0]);
            }
            for (k, &i) in chunk.iter().enumerate() {
                if v[k + 1] != Verdict::Pass {
                    hits[i].push((pi, v[k + 1].clone()));
                }
            }
        }
        let got = hits.iter().filter(|h| !h.is_empty()).count();
        let here = hits.iter().filter(|h| h.last().is_some_and(|x| x.0 == pi)).count();
        println!(
            "  {:<16} catches {:5}; caught so far {} of {} ({:.0}s)",
            p.name,
            here,
            got,
            faults.len(),
            t0.elapsed().as_secs_f64()
        );
    }
    let mut kinds: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for (f, h) in faults.iter().zip(&hits) {
        let e = kinds.entry(f.kind()).or_default();
        e.0 += !h.is_empty() as usize;
        e.1 += 1;
    }
    for (k, (c, t)) in &kinds {
        println!("  kind {:<11} caught {} of {}", k, c, t);
    }
    let caught = hits.iter().filter(|h| !h.is_empty()).count();
    println!(
        "faults caught: {} of {} ({:.2}%)",
        caught,
        faults.len(),
        100.0 * caught as f64 / faults.len() as f64
    );
    if !drop {
        for (pi, p) in progs.iter().enumerate() {
            let only = hits.iter().filter(|h| h.len() == 1 && h[0].0 == pi).count();
            println!("  caught by {} alone: {}", p.name, only);
        }
    }
    if let Some(path) = out {
        let mut s = String::from("kind;net;caught_by\n");
        for (f, h) in faults.iter().zip(&hits) {
            let by: Vec<String> =
                h.iter().map(|(p, v)| format!("{}={:?}", progs[*p].name, v)).collect();
            let nm = net_name.get(&f.net(base)).map_or("?", |s| s.as_str());
            s += &format!("{};{};{}\n", f.kind(), nm, by.join("|"));
        }
        std::fs::write(path, s)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::celllib::CellLibrary;
    use crate::sim::cpu_harness::GatePort;
    use crate::sim::cpu_program::{run_program, Wait, PASS_CODE};

    /// picorv32: lane 0 = PostPnrSim, and injected faults change verdicts.
    #[test]
    fn lane0_matches_post_pnr() {
        let js = std::fs::read_to_string("examples/picorv32/picorv32_synth.json").unwrap();
        let nl = crate::netlist::parse_yosys_json(&js).unwrap();
        let lib = CellLibrary::for_netlist(&nl);
        let base = PostPnrSim::new_ideal(&nl, &lib).unwrap();
        let mut mem = vec![0; 64];
        // lui x1,0x20000; lui x2,0x75bd; addi x2,x2,-747; sw x2,0(x1); j .
        mem[..5].copy_from_slice(&[0x200000b7, 0x075bd137, 0xd1510113, 0x0020a023, 0x0000006f]);
        let p = Program { name: "t".into(), mem, expect: None };
        let cfg = MemCfg { wait: Wait::Fixed(1), alias: false, max_cycles: 200 };
        let mut g = PostPnrSim::new_ideal(&nl, &lib).unwrap();
        let r = run_program(&mut GatePort(&mut g), &p, cfg, 8).unwrap();
        assert_eq!(r.verdict, Verdict::Pass);
        let o = |s: &str| base.output_ports[s];
        let f = [
            Fault::Net { net: o("mem_valid"), v: false },
            Fault::Net { net: o("mem_wdata[4]"), v: false },
            Fault::Net { net: o("mem_addr[31]"), v: true },
        ];
        let (v, n) = run_lanes(&base, &f, &p, cfg, 8).unwrap();
        assert_eq!((&v[0], n), (&r.verdict, r.cycles));
        assert_eq!(
            v[1..],
            [Verdict::Timeout, Verdict::Fail(PASS_CODE & !16), Verdict::BadAccess(1 << 31)]
        );
    }
}
