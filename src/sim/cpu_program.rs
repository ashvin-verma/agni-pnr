//! Program loader and memory model for running arbitrary RV32 images on the
//! picorv32 bus interface (any `CpuPort` backend).
//!
//! Protocol (memory-mapped writes):
//!  * 0x1000_0000: console character
//!  * 0x2000_0000: end of test; 123456789 = pass, anything else = fail code
//!  * 0x2400_0000: arms trap: from here on the program must end in `trap`
//!    (and any later end-of-test write is a failure)
//! When `<image>.exp` exists, the complete sequence of stores (address,
//! strobed bytes, strobes) must equal it.
//!
//! The RTL testbench tools/isa/tb.v implements exactly the same model, so
//! transaction traces compare line by line.

use super::cpu_harness::{BusSample, CpuPort};
use anyhow::{bail, Context, Result};
use std::path::Path;

pub const CONSOLE: u32 = 0x1000_0000;
pub const TOHOST: u32 = 0x2000_0000;
pub const ARM_TRAP: u32 = 0x2400_0000;
pub const PASS_CODE: u32 = 123456789;

/// Wait states per request, before the one-cycle ready handshake.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wait {
    Fixed(u32),
    /// 0..=max per request from xorshift32; rdata is garbage while not ready
    Random { max: u32, seed: u32 },
}

impl std::str::FromStr for Wait {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        let p: Vec<&str> = s.split(':').collect();
        let n = |t: &str| t.parse::<u32>().map_err(|e| format!("{}: {}", t, e));
        match p[..] {
            [w] => Ok(Wait::Fixed(n(w)?)),
            ["rand", m, seed] => match n(seed)? {
                0 => Err("seed must be non-zero".into()),
                seed => Ok(Wait::Random { max: n(m)?, seed }),
            },
            _ => Err("expected N or rand:MAX:SEED".into()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct MemCfg {
    pub wait: Wait,
    /// non-MMIO addresses wrap modulo the memory size (else: bad access)
    pub alias: bool,
    pub max_cycles: u32,
}

#[derive(Clone)]
pub struct Program {
    pub name: String,
    pub mem: Vec<u32>,
    /// expected stores
    pub expect: Option<Vec<(u32, u32, u32)>>,
}

impl Program {
    /// ELF32 (PT_LOAD by physical address) or `$readmemh` text with `@word`.
    pub fn load(path: &Path, words: usize) -> Result<Self> {
        let raw = std::fs::read(path).with_context(|| format!("{}", path.display()))?;
        let mut mem = vec![0u32; words];
        let mut put = |byte_addr: usize, b: u8| -> Result<()> {
            let w = mem
                .get_mut(byte_addr / 4)
                .with_context(|| format!("image byte {:#x} outside memory", byte_addr))?;
            let sh = 8 * (byte_addr % 4);
            *w = (*w & !(0xff << sh)) | (b as u32) << sh;
            Ok(())
        };
        if raw.starts_with(b"\x7fELF") {
            let g = |off: usize, n: usize| -> Result<usize> {
                let s = raw.get(off..off + n).context("truncated ELF")?;
                Ok(s.iter().rev().fold(0, |a, &b| a << 8 | b as usize))
            };
            if g(4, 1)? != 1 || g(5, 1)? != 1 || g(18, 2)? != 243 {
                bail!("{}: not a little-endian ELF32 RISC-V image", path.display());
            }
            if g(24, 4)? != 0 {
                bail!("{}: entry {:#x}, but the core resets to 0", path.display(), g(24, 4)?);
            }
            for i in 0..g(44, 2)? {
                let ph = g(28, 4)? + i * g(42, 2)?;
                if g(ph, 4)? != 1 {
                    continue;
                }
                let (off, pa, sz) = (g(ph + 4, 4)?, g(ph + 12, 4)?, g(ph + 16, 4)?);
                let seg = raw.get(off..off + sz).context("truncated ELF segment")?;
                for (k, &b) in seg.iter().enumerate() {
                    put(pa + k, b)?;
                }
            }
        } else {
            let txt = String::from_utf8(raw).context("image is neither ELF nor hex text")?;
            let mut at = 0usize;
            for line in txt.lines() {
                for t in line.split("//").next().unwrap().split_whitespace() {
                    if let Some(a) = t.strip_prefix('@') {
                        at = usize::from_str_radix(a, 16)?;
                        continue;
                    }
                    let w = u32::from_str_radix(t, 16).with_context(|| format!("hex '{}'", t))?;
                    for k in 0..4 {
                        put(at * 4 + k, (w >> (8 * k)) as u8)?;
                    }
                    at += 1;
                }
            }
        }
        let exp = path.with_extension("exp");
        let expect = match std::fs::read_to_string(&exp) {
            Ok(t) => Some(
                t.lines()
                    .filter(|l| !l.trim().is_empty())
                    .map(|l| {
                        let v: Vec<u32> = l
                            .split_whitespace()
                            .map(|x| u32::from_str_radix(x, 16))
                            .collect::<std::result::Result<_, _>>()
                            .with_context(|| format!("{}: '{}'", exp.display(), l))?;
                        anyhow::ensure!(v.len() == 3, "{}: '{}'", exp.display(), l);
                        Ok((v[0], v[1], v[2]))
                    })
                    .collect::<Result<_>>()?,
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Program { name, mem, expect })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Pass,
    Fail(u32),
    /// trap that was not armed
    Trap,
    /// armed, but the trap output dropped again
    TrapReleased,
    Timeout,
    BadAccess(u32),
    Protocol(&'static str),
    /// index of the first store that differs from the expected sequence
    WrongStore(usize),
    MissingStores(usize),
}

pub fn strobe_mask(strb: u32) -> u32 {
    (0..4).filter(|b| strb >> b & 1 == 1).fold(0, |m, b| m | 0xffu32 << (8 * b))
}

/// Cycle-by-cycle memory model: `present` what the CPU sees, then `observe`
/// what it drives.
pub struct BusModel {
    cfg: MemCfg,
    mem: Vec<u32>,
    ready: bool,
    rdata: u32,
    rng: u32,
    busy: bool,
    wait_left: u32,
    prev: BusSample,
    prev_pending: bool,
    armed: bool,
    trapped_for: u32,
    stores: usize,
    pub cycle: u32,
    pub console: String,
    /// completed transactions: (cycle, addr, data, strb); strb 0 = read
    pub log: Vec<(u32, u32, u32, u32)>,
    pub keep_log: bool,
}

/// Cycles the trap output must hold once seen.
const TRAP_HOLD: u32 = 8;

impl BusModel {
    pub fn new(p: &Program, cfg: MemCfg) -> Self {
        BusModel {
            mem: p.mem.clone(),
            ready: false,
            rdata: 0,
            rng: match cfg.wait {
                Wait::Random { seed, .. } => seed,
                _ => 1,
            },
            cfg,
            busy: false,
            wait_left: 0,
            prev: BusSample::default(),
            prev_pending: false,
            armed: false,
            trapped_for: 0,
            stores: 0,
            cycle: 0,
            console: String::new(),
            log: Vec::new(),
            keep_log: true,
        }
    }

    fn next_rng(&mut self) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng
    }

    pub fn present(&self) -> (bool, u32) {
        (self.ready, self.rdata)
    }

    /// Returns the verdict once the program has ended.
    pub fn observe(&mut self, p: &Program, s: &BusSample) -> Option<Verdict> {
        let cycle = self.cycle;
        self.cycle += 1;
        if self.trapped_for > 0 && !s.trap {
            return Some(Verdict::TrapReleased);
        }
        if s.trap {
            if !self.armed {
                return Some(Verdict::Trap);
            }
            self.trapped_for += 1;
            if self.trapped_for == TRAP_HOLD {
                return Some(self.end(p));
            }
        }
        // a pending request must be held unchanged until it is answered
        if self.prev_pending && !s.trap {
            let q = self.prev;
            if !s.valid {
                return Some(Verdict::Protocol("mem_valid dropped before mem_ready"));
            }
            let m = strobe_mask(q.wstrb);
            if s.addr != q.addr || s.wstrb != q.wstrb || s.wdata & m != q.wdata & m {
                return Some(Verdict::Protocol("request changed before mem_ready"));
            }
        }
        if s.valid && s.addr & 3 != 0 {
            return Some(Verdict::Protocol("mem_addr not word aligned"));
        }
        if s.valid && self.ready {
            let (data, st) = match s.wstrb {
                0 => (self.rdata, 0),
                w => (s.wdata & strobe_mask(w), w),
            };
            if self.keep_log {
                self.log.push((cycle, s.addr, data, st));
            }
            if st != 0 {
                if let Some(e) = &p.expect {
                    if e.get(self.stores) != Some(&(s.addr, data, st)) {
                        return Some(Verdict::WrongStore(self.stores));
                    }
                }
                self.stores += 1;
                match s.addr {
                    CONSOLE => self.console.push((data & 0xff) as u8 as char),
                    ARM_TRAP => self.armed = true,
                    TOHOST if data == PASS_CODE && !self.armed => return Some(self.end(p)),
                    TOHOST => return Some(Verdict::Fail(data)),
                    _ => {}
                }
            }
        }
        // clocked memory update
        let was_ready = self.ready;
        self.ready = false;
        if let Wait::Random { .. } = self.cfg.wait {
            self.rdata = self.next_rng();
        }
        if s.valid && !was_ready {
            if !self.busy {
                self.busy = true;
                self.wait_left = match self.cfg.wait {
                    Wait::Fixed(n) => n,
                    Wait::Random { max, .. } => self.rdata % (max + 1),
                };
            }
            if self.wait_left > 0 {
                self.wait_left -= 1;
            } else {
                self.busy = false;
                self.ready = true;
                let mmio = matches!(s.addr, CONSOLE | TOHOST | ARM_TRAP);
                let w = (s.addr >> 2) as usize;
                if mmio {
                    self.rdata = 0;
                } else if w >= self.mem.len() && !self.cfg.alias {
                    return Some(Verdict::BadAccess(s.addr));
                } else {
                    let w = w % self.mem.len();
                    self.rdata = self.mem[w];
                    let m = strobe_mask(s.wstrb);
                    self.mem[w] = (self.mem[w] & !m) | (s.wdata & m);
                }
            }
        } else if !s.valid {
            self.busy = false;
        }
        self.prev = *s;
        self.prev_pending = s.valid && !was_ready;
        if self.cycle >= self.cfg.max_cycles {
            return Some(Verdict::Timeout);
        }
        None
    }

    fn end(&self, p: &Program) -> Verdict {
        match &p.expect {
            Some(e) if e.len() != self.stores => Verdict::MissingStores(self.stores),
            _ => Verdict::Pass,
        }
    }
}

pub struct ProgReport {
    pub verdict: Verdict,
    pub cycles: u32,
    pub log: Vec<(u32, u32, u32, u32)>,
    pub console: String,
    /// (ready, sample) of every cycle
    pub trace: Vec<(bool, BusSample)>,
}

/// Reset the CPU and run one image to its verdict.
pub fn run_program<P: CpuPort>(
    port: &mut P,
    prog: &Program,
    cfg: MemCfg,
    reset_cycles: u32,
) -> Result<ProgReport> {
    let mut bus = BusModel::new(prog, cfg);
    let mut trace = Vec::new();
    port.set_resetn(false)?;
    for _ in 0..reset_cycles {
        port.drive(false, 0)?;
        port.clock_edge()?;
    }
    port.set_resetn(true)?;
    loop {
        let (ready, rdata) = bus.present();
        port.drive(ready, rdata)?;
        let s = port.sample()?;
        trace.push((ready, s));
        let v = bus.observe(prog, &s);
        port.clock_edge()?;
        if let Some(verdict) = v {
            return Ok(ProgReport {
                verdict,
                cycles: bus.cycle,
                log: bus.log,
                console: bus.console,
                trace,
            });
        }
    }
}

/// Trace text: one completed transaction per line, then the verdict.
pub fn write_trace(path: &Path, r: &ProgReport) -> Result<()> {
    let mut s = String::new();
    for (c, a, d, st) in &r.log {
        let k = if *st == 0 { 'R' } else { 'W' };
        s += &format!("{} {} {:08x} {:08x} {:x}\n", c, k, a, d, st);
    }
    s += &format!("{} {:?}\n", r.cycles, r.verdict);
    Ok(std::fs::write(path, s)?)
}

#[derive(clap::Args, Clone)]
pub struct ProgArgs {
    /// Program image(s), ELF or $readmemh text, run in order with a reset
    /// before each (replaces the built-in program)
    #[arg(long, value_delimiter = ',')]
    pub program: Vec<std::path::PathBuf>,
    /// Memory size in 32-bit words
    #[arg(long, default_value = "16384")]
    pub mem_words: usize,
    /// Wait states per access: N, or rand:MAX:SEED
    #[arg(long, default_value = "0")]
    pub wait_states: Wait,
    /// Wrap addresses modulo the memory size instead of failing
    #[arg(long)]
    pub mem_alias: bool,
    /// Per-program cycle limit
    #[arg(long, default_value = "200000")]
    pub max_cycles: u32,
    /// Write one transaction trace per program here
    #[arg(long)]
    pub trace_dir: Option<std::path::PathBuf>,
    /// Append nets/pins that never took both values to this file
    #[arg(long)]
    pub toggle_out: Option<std::path::PathBuf>,
}

impl ProgArgs {
    pub fn cfg(&self) -> MemCfg {
        MemCfg { wait: self.wait_states, alias: self.mem_alias, max_cycles: self.max_cycles }
    }
    pub fn load(&self) -> Result<Vec<Program>> {
        self.program.iter().map(|p| Program::load(p, self.mem_words)).collect()
    }
    pub fn run_all<P: CpuPort>(
        &self,
        port: &mut P,
        progs: &[Program],
        reset_cycles: u32,
    ) -> Result<Vec<ProgReport>> {
        let mut out = Vec::new();
        for p in progs {
            let t = std::time::Instant::now();
            let r = run_program(port, p, self.cfg(), reset_cycles)?;
            println!(
                "program {:<16} {:?} after {} cycles, {} stores{} ({:.1}s){}",
                p.name,
                r.verdict,
                r.cycles,
                r.log.iter().filter(|l| l.3 != 0).count(),
                if p.expect.is_some() { " (checked)" } else { "" },
                t.elapsed().as_secs_f64(),
                if r.console.is_empty() { String::new() } else { format!(" console {:?}", r.console) }
            );
            if let Some(d) = &self.trace_dir {
                std::fs::create_dir_all(d)?;
                write_trace(&d.join(format!("{}.trace", p.name)), &r)?;
            }
            out.push(r);
        }
        Ok(out)
    }
}

/// Summarise (name, seen-0 | seen-1<<1) and list what never toggled.
pub fn toggle_summary(kind: &str, seen: &[(String, u8)], out: Option<&Path>) -> Result<()> {
    let both = seen.iter().filter(|s| s.1 == 3).count();
    println!(
        "toggle {}: {} of {} took both values ({:.2}%)",
        kind,
        both,
        seen.len(),
        100.0 * both as f64 / seen.len().max(1) as f64
    );
    if let Some(p) = out {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).create(true).open(p)?;
        for (n, s) in seen.iter().filter(|s| s.1 != 3) {
            let v = match s {
                1 => "stuck0",
                2 => "stuck1",
                _ => "never",
            };
            writeln!(f, "{} {} {}", kind, v, n)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prog(expect: Option<Vec<(u32, u32, u32)>>) -> Program {
        Program { name: "t".into(), mem: vec![0x1111_1111, 0x2222_2222, 0, 0], expect }
    }
    fn cfg(wait: Wait, alias: bool) -> MemCfg {
        MemCfg { wait, alias, max_cycles: 50 }
    }
    /// Issue one request to completion; returns (rdata, latency) or verdict.
    fn req(b: &mut BusModel, p: &Program, s: BusSample) -> std::result::Result<(u32, u32), Verdict> {
        for n in 0..20 {
            let (rdy, rd) = b.present();
            if let Some(v) = b.observe(p, &s) {
                return Err(v);
            }
            if rdy {
                return Ok((rd, n));
            }
        }
        panic!("no answer");
    }
    fn rd(addr: u32) -> BusSample {
        BusSample { valid: true, addr, ..Default::default() }
    }
    fn wr(addr: u32, wdata: u32, wstrb: u32) -> BusSample {
        BusSample { valid: true, addr, wdata, wstrb, trap: false }
    }

    #[test]
    fn strobes_wait_states_alias() {
        let p = prog(None);
        for (w, lat) in [(0, 1), (3, 4)] {
            let mut b = BusModel::new(&p, cfg(Wait::Fixed(w), false));
            assert_eq!(req(&mut b, &p, rd(0)), Ok((0x1111_1111, lat)));
            req(&mut b, &p, wr(4, 0xaabb_ccdd, 0b0100)).unwrap();
            assert_eq!(req(&mut b, &p, rd(4)).unwrap().0, 0x22bb_2222);
            req(&mut b, &p, wr(4, 0xaabb_ccdd, 0b0011)).unwrap();
            assert_eq!(req(&mut b, &p, rd(4)).unwrap().0, 0x22bb_ccdd);
            assert_eq!(req(&mut b, &p, rd(16)), Err(Verdict::BadAccess(16)));
        }
        let mut b = BusModel::new(&p, cfg(Wait::Random { max: 3, seed: 5 }, true));
        assert_eq!(req(&mut b, &p, rd(0xffff_fff4)).unwrap().0, 0x2222_2222);
    }

    #[test]
    fn verdicts() {
        let run = |p: &Program, s: &[BusSample]| {
            let mut b = BusModel::new(p, cfg(Wait::Fixed(0), false));
            for x in s {
                if let Err(v) = req(&mut b, p, *x) {
                    return v;
                }
            }
            panic!()
        };
        let pass = wr(TOHOST, PASS_CODE, 15);
        let p = prog(None);
        assert_eq!(run(&p, &[pass]), Verdict::Pass);
        assert_eq!(run(&p, &[wr(TOHOST, 7, 15)]), Verdict::Fail(7));
        assert_eq!(run(&p, &[wr(ARM_TRAP, 1, 15), pass]), Verdict::Fail(PASS_CODE));
        let t = BusSample { trap: true, ..Default::default() };
        assert_eq!(run(&p, &[t]), Verdict::Trap);
        assert_eq!(run(&p, &[wr(ARM_TRAP, 1, 15), t]), Verdict::Pass);
        let e = prog(Some(vec![(4, 0x00bb_0000, 4), (TOHOST, PASS_CODE, 15)]));
        assert_eq!(run(&e, &[wr(4, 0xaabb_ccdd, 4), pass]), Verdict::Pass);
        assert_eq!(run(&e, &[wr(4, 0xaacc_ccdd, 4), pass]), Verdict::WrongStore(0));
        assert_eq!(run(&e, &[wr(4, 0xaabb_ccdd, 4), wr(4, 0, 1)]), Verdict::WrongStore(1));
        let e2 = prog(Some(vec![(TOHOST, PASS_CODE, 15), (4, 0, 1)]));
        assert_eq!(run(&e2, &[pass]), Verdict::MissingStores(1));
        // held-request rule
        let mut b = BusModel::new(&p, cfg(Wait::Fixed(2), false));
        assert_eq!(b.observe(&p, &rd(0)), None);
        assert!(matches!(b.observe(&p, &rd(4)), Some(Verdict::Protocol(_))));
        let mut b = BusModel::new(&p, cfg(Wait::Fixed(0), false));
        let idle = BusSample::default();
        assert_eq!((0..50).find_map(|_| b.observe(&p, &idle)), Some(Verdict::Timeout));
    }
}
