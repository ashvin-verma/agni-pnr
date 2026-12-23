//! Run manifest and metrics (docs/config.md, "Run directory").
//!
//! Every command writes into a run directory (`--run-dir`, default
//! `runs/<UTC time>-<command>-<pid>/`):
//! - `manifest.json` at start: git revision of the build, binary hash, command
//!   line, resolved config and its hash, where each setting came from, the
//!   hashes of every input file, config warnings;
//! - `metrics.json` at exit (also on `run::exit`, errors and panics): QoR
//!   recorded with `run::metric` by the stages, plus status, wall time and peak
//!   RSS read in-process.

use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

struct State {
    dir: PathBuf,
    t0: Instant,
    head: Map<String, Value>,
    written: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static METRICS: Mutex<Option<Map<String, Value>>> = Mutex::new(None);

/// Record one QoR value (last write wins). Cheap; safe before `start`.
pub fn metric(key: &str, v: impl Into<Value>) {
    let mut m = METRICS.lock().unwrap_or_else(|e| e.into_inner());
    m.get_or_insert_with(Map::new).insert(key.to_string(), v.into());
}

/// Add to a counter metric.
pub fn metric_add(key: &str, v: i64) {
    let mut m = METRICS.lock().unwrap_or_else(|e| e.into_inner());
    let m = m.get_or_insert_with(Map::new);
    let cur = m.get(key).and_then(|x| x.as_i64()).unwrap_or(0);
    m.insert(key.to_string(), Value::from(cur + v));
}

/// Put a metric back to a value read with `get_metric` (None removes it).
pub fn metric_restore(key: &str, v: Option<Value>) {
    let mut m = METRICS.lock().unwrap_or_else(|e| e.into_inner());
    let m = m.get_or_insert_with(Map::new);
    match v {
        Some(v) => m.insert(key.to_string(), v),
        None => m.remove(key),
    };
}

/// Clock QoR of a sign-off run.
pub fn clock_metrics(reg2reg: impl Into<Value>, raw_period: impl Into<Value>, period: u32, high: u32) {
    metric("reg2reg", reg2reg);
    metric("raw_period", raw_period);
    metric("period", period);
    metric("high", high);
}

pub fn get_metric(key: &str) -> Option<Value> {
    METRICS.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|m| m.get(key).cloned())
}

pub fn fnv_file(p: &Path) -> Option<String> {
    std::fs::read(p).ok().map(|b| format!("{:016x}", crate::config::fnv(&b)))
}

pub fn git_rev() -> &'static str {
    env!("AGNI_BUILD_GIT_REV")
}

fn utc_stamp() -> String {
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let (days, rem) = (s.div_euclid(86_400), s.rem_euclid(86_400));
    // civil from days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", y, m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Memory of this process now, MB: (working set, private commit, peak working set, peak
/// private commit). The commit is what the process has allocated, whatever the system has
/// paged out or trimmed; on Linux the two "commit" numbers repeat the resident ones.
pub fn mem_mb() -> Option<(f64, f64, f64, f64)> {
    const MB: f64 = 1024.0 * 1024.0;
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Pmc {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn K32GetProcessMemoryInfo(h: isize, p: *mut Pmc, cb: u32) -> i32;
        }
        let mut p: Pmc = unsafe { std::mem::zeroed() };
        p.cb = std::mem::size_of::<Pmc>() as u32;
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut p, p.cb) };
        (ok != 0).then(|| {
            (
                p.working_set_size as f64 / MB,
                p.pagefile_usage as f64 / MB,
                p.peak_working_set_size as f64 / MB,
                p.peak_pagefile_usage as f64 / MB,
            )
        })
    }
    #[cfg(not(windows))]
    {
        let s = std::fs::read_to_string("/proc/self/status").ok()?;
        let kb = |key: &str| -> Option<f64> {
            s.lines().find(|l| l.starts_with(key))?.split_whitespace().nth(1)?.parse::<f64>().ok().map(|k| k * 1024.0 / MB)
        };
        let (rss, hwm) = (kb("VmRSS:")?, kb("VmHWM:")?);
        Some((rss, rss, hwm, hwm))
    }
}

/// Peak resident set (working set) of this process, MB.
pub fn peak_rss_mb() -> Option<f64> {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Pmc {
            cb: u32,
            page_fault_count: u32,
            peak_working_set_size: usize,
            working_set_size: usize,
            quota_peak_paged_pool_usage: usize,
            quota_paged_pool_usage: usize,
            quota_peak_non_paged_pool_usage: usize,
            quota_non_paged_pool_usage: usize,
            pagefile_usage: usize,
            peak_pagefile_usage: usize,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetCurrentProcess() -> isize;
            fn K32GetProcessMemoryInfo(h: isize, p: *mut Pmc, cb: u32) -> i32;
        }
        let mut p: Pmc = unsafe { std::mem::zeroed() };
        p.cb = std::mem::size_of::<Pmc>() as u32;
        let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut p, p.cb) };
        (ok != 0).then(|| p.peak_working_set_size as f64 / (1024.0 * 1024.0))
    }
    #[cfg(not(windows))]
    {
        let s = std::fs::read_to_string("/proc/self/status").ok()?;
        let l = s.lines().find(|l| l.starts_with("VmHWM:"))?;
        let kb: f64 = l.split_whitespace().nth(1)?.parse().ok()?;
        Some(kb / 1024.0)
    }
}

/// Paths named on the command line or in the config that exist: their hashes.
fn input_hashes(args: &[String], cfg: &crate::config::Config) -> Map<String, Value> {
    let mut cands: Vec<String> = Vec::new();
    for a in args.iter().skip(1) {
        let v = a.split_once('=').map(|(_, v)| v.to_string()).unwrap_or_else(|| a.clone());
        cands.extend(v.split(',').map(|s| s.to_string()));
    }
    let c = cfg;
    cands.extend(c.design.netlist.iter().cloned());
    cands.extend(c.place.init.iter().cloned());
    cands.extend(c.test.vectors.iter().cloned());
    cands.extend(c.test.programs.iter().cloned());
    cands.extend(c.test.wb_program.iter().cloned());
    cands.extend(c.test.wb_expect.iter().cloned());
    cands.extend(c.design.verilog.iter().cloned());
    if let Some(crate::config::Pads::File(f)) = &c.place.pads {
        cands.push(f.clone());
    }
    let mut m = Map::new();
    for p in cands {
        let path = Path::new(&p);
        if path.is_file() && !m.contains_key(&p) {
            if let Some(h) = fnv_file(path) {
                m.insert(p, Value::String(h));
            }
        }
    }
    m
}

/// Open the run directory and write the manifest.
pub fn start(cmd: &str, run_dir: Option<&Path>) -> anyhow::Result<PathBuf> {
    let r = crate::config::resolved();
    let dir = match run_dir {
        Some(d) => d.to_path_buf(),
        None => PathBuf::from("runs").join(format!("{}-{}-{}", utc_stamp(), cmd, std::process::id())),
    };
    std::fs::create_dir_all(&dir)?;
    let args: Vec<String> = std::env::args().collect();
    let exe = std::env::current_exe().ok();
    let bin_hash = exe.as_deref().and_then(fnv_file);
    let mut head = Map::new();
    head.insert("git_rev".into(), json!(git_rev()));
    head.insert("binary".into(), json!(exe.map(|p| p.display().to_string())));
    head.insert("binary_hash".into(), json!(bin_hash));
    head.insert("command".into(), json!(cmd));
    head.insert("config_hash".into(), json!(r.cfg.hash()));
    let manifest = json!({
        "git_rev": git_rev(),
        "binary": head["binary"],
        "binary_hash": head["binary_hash"],
        "command": cmd,
        "argv": args,
        "cwd": std::env::current_dir().ok().map(|p| p.display().to_string()),
        "started_utc": utc_stamp(),
        "config_hash": r.cfg.hash(),
        "config": r.cfg,
        "config_non_default": r.cfg.diff_from_default().into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "config_sources": r.prov,
        "config_warnings": r.cfg.warnings(),
        "inputs": input_hashes(&args, &r.cfg),
    });
    std::fs::write(dir.join("manifest.json"), serde_json::to_string_pretty(&manifest)?)?;
    println!(
        "run: {} (git {}, config {}{})",
        dir.display(),
        &git_rev()[..git_rev().len().min(12)],
        r.cfg.hash(),
        {
            let d = r.cfg.diff_from_default();
            if d.is_empty() {
                String::from(", defaults")
            } else {
                format!(", {} non-default: {}", d.len(), d.iter().map(|(k, v)| format!("{}={}", k, v)).collect::<Vec<_>>().join(" "))
            }
        }
    );
    *STATE.lock().unwrap() = Some(State { dir: dir.clone(), t0: Instant::now(), head, written: false });
    Ok(dir)
}

/// Record a file the flow read that the command line does not name (the
/// image of a tape bank, named by the netlist): its hash joins `inputs` in
/// manifest.json. No-op without a run directory.
pub fn add_input(path: &Path) {
    let Some(dir) = dir() else { return };
    let Some(h) = fnv_file(path) else { return };
    let mf = dir.join("manifest.json");
    let Ok(text) = std::fs::read_to_string(&mf) else { return };
    let Ok(mut v) = serde_json::from_str::<Value>(&text) else { return };
    let key = path.display().to_string().replace('\\', "/");
    if let Some(m) = v.get_mut("inputs").and_then(|i| i.as_object_mut()) {
        if m.get(&key).and_then(|x| x.as_str()) == Some(h.as_str()) {
            return;
        }
        m.insert(key, Value::String(h));
    } else {
        return;
    }
    if let Ok(t) = serde_json::to_string_pretty(&v) {
        if let Err(e) = std::fs::write(&mf, t) {
            eprintln!("run: cannot update {}: {}", mf.display(), e);
        }
    }
}

pub fn dir() -> Option<PathBuf> {
    STATE.lock().ok()?.as_ref().map(|s| s.dir.clone())
}

/// Write metrics.json (once; later calls are ignored).
pub fn finish(status: &str, exit_code: i32) {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = st.as_mut() else { return };
    if s.written {
        return;
    }
    s.written = true;
    let q = METRICS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default();
    let mut out = s.head.clone();
    out.insert("status".into(), json!(status));
    out.insert("exit_code".into(), json!(exit_code));
    out.insert("wall_s".into(), json!((s.t0.elapsed().as_secs_f64() * 10.0).round() / 10.0));
    out.insert("peak_rss_mb".into(), json!(peak_rss_mb().map(|m| m.round())));
    out.insert("qor".into(), Value::Object(q));
    let path = s.dir.join("metrics.json");
    match serde_json::to_string_pretty(&Value::Object(out)) {
        Ok(t) => {
            if let Err(e) = std::fs::write(&path, t) {
                eprintln!("run: cannot write {}: {}", path.display(), e);
            } else {
                println!("metrics: {}", path.display());
            }
        }
        Err(e) => eprintln!("run: metrics: {}", e),
    }
}

/// `std::process::exit` that writes metrics.json first. A non-zero code from
/// a check is recorded as `check: FAIL` unless a stage recorded otherwise.
pub fn exit(code: i32) -> ! {
    if code != 0 && get_metric("check").is_none() {
        metric("check", "FAIL");
    }
    finish(if code == 0 { "ok" } else { "fail" }, code);
    std::process::exit(code)
}

/// Write metrics on a panic too (release builds abort after the hook).
pub fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        metric("panic", info.to_string());
        finish("panic", 101);
        prev(info);
    }));
}
