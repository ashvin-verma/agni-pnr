//! Bus-functional model for CPUs with two Wishbone-classic masters
//! (instruction + data), e.g. the LiteX VexRiscv variants. Cycle-identical
//! to examples/vexriscv/tb.v, whose trace format it reproduces so RTL,
//! gate-level and MCHPRS runs can be diffed line by line.
//!
//! Slave: a request (CYC & STB & !ACK) is acknowledged on the next cycle
//! with read data; writes take effect when the ACK is scheduled. Memory map
//! (examples/vexriscv/prog/gen.py): RAM 1024 words at 0, RESULT 0x10000000
//! (every store checked against the `.exp` list), TOHOST 0x20000000
//! (123456789 = pass), TIMER 0x30000000 (store N: timerInterrupt rises N
//! cycles later; store 0: low), EXTIRQ 0x30000004 (externalInterruptArray).
//! Port names follow the LiteX wrapper; `WbNames` lets another core map them.

use super::cpu_harness::PinPort;
use anyhow::{bail, Context, Result};
use std::path::Path;

pub const RAM_WORDS: usize = 1024;
const RESULT: u32 = 0x1000_0000;
const TOHOST: u32 = 0x2000_0000;
const TIMER: u32 = 0x3000_0000;
const EXTIRQ: u32 = 0x3000_0004;
const PASS: u32 = 123_456_789;

pub struct Program {
    pub mem: Vec<u32>,
    pub exp: Vec<u32>,
}

/// `$readmemh`-style word file (`@addr` word addresses, `//` comments).
fn read_words(path: &Path, cap: usize) -> Result<Vec<Option<u32>>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut out = vec![None; cap];
    let mut at = 0usize;
    for tok in text.split_whitespace() {
        if tok.starts_with("//") {
            continue;
        }
        if let Some(a) = tok.strip_prefix('@') {
            at = usize::from_str_radix(a, 16)?;
            continue;
        }
        if at >= cap {
            bail!("{}: word {} outside {} words", path.display(), at, cap);
        }
        out[at] = Some(u32::from_str_radix(tok, 16).with_context(|| format!("bad word '{}'", tok))?);
        at += 1;
    }
    Ok(out)
}

impl Program {
    pub fn load(hex: &Path, exp: &Path) -> Result<Self> {
        let mem = read_words(hex, RAM_WORDS)?.into_iter().map(|w| w.unwrap_or(0)).collect();
        let exp = read_words(exp, 256)?.into_iter().map_while(|w| w).collect();
        Ok(Self { mem, exp })
    }
}

pub struct WbReport {
    pub cycles: u32,
    pub results: usize,
    /// None = pass
    pub fail: Option<String>,
    /// tb.v trace lines ("cycle I addr", "cycle W addr data sel", ...)
    pub log: Vec<String>,
}

impl WbReport {
    pub fn pass(&self) -> bool {
        self.fail.is_none()
    }
}

/// One cycle's pre-edge outputs, for cross-backend comparison.
pub type WbSample = [u32; 9];

fn mask(sel: u32) -> u32 {
    (0..4).filter(|b| sel >> b & 1 == 1).fold(0, |m, b| m | 0xff << (8 * b))
}

pub fn run<P: PinPort>(port: &mut P, prog: &Program, reset_cycles: u32, max_cycles: u32) -> Result<(WbReport, Vec<WbSample>)> {
    let mut mem = prog.mem.clone();
    let (mut i_ack, mut i_dat, mut d_ack, mut d_dat, mut tirq, mut ext) = (false, 0u32, false, 0u32, false, 0u32);
    let mut tcnt = 0u32;
    let mut log = Vec::new();
    let mut trace = Vec::new();
    let mut results = 0usize;
    let mut fail: Option<Option<String>> = None; // Some(None) = pass
    let apply = |port: &mut P, reset: bool, i_ack: bool, i_dat: u32, d_ack: bool, d_dat: u32, tirq: bool, ext: u32| {
        port.apply(&[
            ("reset", 1, reset as u32),
            ("externalResetVector", 32, 0),
            ("softwareInterrupt", 1, 0),
            ("timerInterrupt", 1, tirq as u32),
            ("externalInterruptArray", 32, ext),
            ("iBusWishbone_ACK", 1, i_ack as u32),
            ("iBusWishbone_DAT_MISO", 32, i_dat),
            ("iBusWishbone_ERR", 1, 0),
            ("dBusWishbone_ACK", 1, d_ack as u32),
            ("dBusWishbone_DAT_MISO", 32, d_dat),
            ("dBusWishbone_ERR", 1, 0),
        ])
    };
    for _ in 0..reset_cycles {
        apply(port, true, false, 0, false, 0, false, 0)?;
        port.clock_edge()?;
    }
    let mut cycle = 0u32;
    while fail.is_none() {
        apply(port, false, i_ack, i_dat, d_ack, d_dat, tirq, ext)?;
        let s: WbSample = [
            port.read("iBusWishbone_CYC", 1)?,
            port.read("iBusWishbone_STB", 1)?,
            port.read("iBusWishbone_ADR", 30)?,
            port.read("dBusWishbone_CYC", 1)?,
            port.read("dBusWishbone_STB", 1)?,
            port.read("dBusWishbone_WE", 1)?,
            port.read("dBusWishbone_ADR", 30)?,
            port.read("dBusWishbone_DAT_MOSI", 32)?,
            port.read("dBusWishbone_SEL", 4)?,
        ];
        trace.push(s);
        let [ic, is, ia, dc, ds, dwe, da, dmosi, dsel] = s;
        cycle += 1;
        let mut fin = |why: Option<String>, log: &mut Vec<String>| {
            if fail.is_none() {
                log.push(format!("{} END {}", cycle, why.as_deref().unwrap_or("PASS")));
                fail = Some(why);
            }
        };
        let (mut n_iack, mut n_idat, mut n_dack, mut n_ddat, mut n_tirq, mut n_ext) = (false, i_dat, false, d_dat, tirq, ext);
        if cycle >= max_cycles {
            fin(Some("Timeout".into()), &mut log);
        }
        if tcnt != 0 {
            tcnt -= 1;
            if tcnt == 0 {
                n_tirq = true;
            }
        }
        if ic == 1 && is == 1 && !i_ack {
            n_iack = true;
            n_idat = if (ia as usize) < RAM_WORDS { mem[ia as usize] } else { 0 };
            log.push(format!("{} I {:08x}", cycle, ia << 2));
        }
        if dc == 1 && ds == 1 && !d_ack {
            n_dack = true;
            let a = da << 2;
            if dwe == 1 {
                log.push(format!("{} W {:08x} {:08x} {:x}", cycle, a, dmosi, dsel));
                let m = mask(dsel);
                if a < 4 * RAM_WORDS as u32 {
                    let w = &mut mem[da as usize];
                    *w = (*w & !m) | (dmosi & m);
                } else if a == RESULT {
                    if results >= prog.exp.len() {
                        fin(Some("ExtraResult".into()), &mut log);
                    } else if dmosi != prog.exp[results] {
                        println!("result {}: got {:08x} expected {:08x}", results, dmosi, prog.exp[results]);
                        fin(Some("WrongResult".into()), &mut log);
                    }
                    results += 1;
                } else if a == TOHOST {
                    if dmosi == PASS && results == prog.exp.len() {
                        fin(None, &mut log);
                    } else {
                        println!("tohost {:08x} after {}/{} results", dmosi, results, prog.exp.len());
                        fin(Some("ToHostFail".into()), &mut log);
                    }
                } else if a == TIMER {
                    tcnt = dmosi;
                    if dmosi == 0 {
                        n_tirq = false;
                    }
                } else if a == EXTIRQ {
                    n_ext = dmosi;
                }
            } else {
                n_ddat = if a < 4 * RAM_WORDS as u32 { mem[da as usize] } else { 0 };
                log.push(format!("{} R {:08x} {:08x}", cycle, a, n_ddat));
            }
        }
        port.clock_edge()?;
        (i_ack, i_dat, d_ack, d_dat, tirq, ext) = (n_iack, n_idat, n_dack, n_ddat, n_tirq, n_ext);
    }
    Ok((WbReport { cycles: cycle, results, fail: fail.unwrap(), log }, trace))
}
