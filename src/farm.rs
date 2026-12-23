//! `agni-pnr farm MATRIX.yaml`: the regression farm (docs/config.md, "Farm").
//!
//! A matrix names designs (each a design.yaml), seeds and configs (key
//! overrides). Every (design, config, seed) is one `agni-pnr flow` run in its
//! own run directory, started through the machine-wide queue
//! (`tmp/heavy.sh`, with the design's `peak_gb`), all in parallel. When they
//! are done the farm reads every metrics.json, prints a QoR table, writes
//! `results.json`, and compares against a baseline results file with QoR
//! envelopes: per (design, config), the median over seeds must stay inside
//! the baseline's seed range widened by a tolerance. Route hashes are shown
//! (same / changed) but are not the cross-commit oracle unless `exact: true`.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(clap::Args, Clone)]
pub struct FarmArgs {
    /// matrix file (farm/*.yaml)
    pub matrix: PathBuf,
    /// output directory (default: tmp/farm/<matrix name>)
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// agni-pnr binary to run (default: this executable)
    #[arg(long)]
    pub bin: Option<PathBuf>,
    /// baseline results.json to compare against (overrides the matrix)
    #[arg(long)]
    pub baseline: Option<PathBuf>,
    /// do not run anything: collect the existing run directories
    #[arg(long)]
    pub collect_only: bool,
    /// write this run's results as the new baseline file
    #[arg(long)]
    pub update_baseline: bool,
    /// only designs whose name contains this
    #[arg(long)]
    pub only: Option<String>,
    /// at most this many jobs waiting or running at once (heavy.sh still gates)
    #[arg(long, default_value = "8")]
    pub jobs: usize,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Matrix {
    designs: Vec<DesignEntry>,
    #[serde(default = "one_seed")]
    seeds: Vec<u32>,
    #[serde(default)]
    configs: Vec<ConfigEntry>,
    #[serde(default)]
    baseline: Option<PathBuf>,
    #[serde(default)]
    envelope: Envelope,
    #[serde(default = "default_heavy")]
    heavy: String,
    #[serde(default = "default_bash")]
    bash: String,
}

fn one_seed() -> Vec<u32> {
    vec![1]
}
fn default_heavy() -> String {
    "/c/Users/ashvi/agni-pnr/tmp/heavy.sh".into()
}
fn default_bash() -> String {
    let git = "C:/Program Files/Git/bin/bash.exe";
    if Path::new(git).is_file() { git.into() } else { "bash".into() }
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct DesignEntry {
    name: String,
    config: PathBuf,
    #[serde(default = "default_peak")]
    peak_gb: f64,
    /// seeds for this design (default: the matrix seeds; one seed when the
    /// design has no seed dimension, e.g. place.init or the anneal placer)
    #[serde(default)]
    seeds: Option<Vec<u32>>,
    #[serde(default)]
    sets: Vec<String>,
}
fn default_peak() -> f64 {
    2.0
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct ConfigEntry {
    name: String,
    #[serde(default)]
    sets: Vec<String>,
    #[serde(default)]
    files: Vec<PathBuf>,
}

/// Allowed regression of the median over seeds, relative to the baseline's
/// worst seed, in percent. `wall_min_s` / `rss_min_mb` are absolute floors
/// for the noisy resource metrics (a 0.3 s job taking 0.5 s is not a
/// regression). `exact` also requires equal route hashes.
#[derive(Deserialize, Clone, Serialize)]
#[serde(deny_unknown_fields, default)]
struct Envelope {
    period_pct: f64,
    wire_blocks_pct: f64,
    repeaters_pct: f64,
    wall_pct: f64,
    rss_pct: f64,
    wall_min_s: f64,
    rss_min_mb: f64,
    exact: bool,
}
impl Default for Envelope {
    fn default() -> Self {
        Envelope { period_pct: 5.0, wire_blocks_pct: 5.0, repeaters_pct: 5.0, wall_pct: 50.0, rss_pct: 25.0, wall_min_s: 10.0, rss_min_mb: 64.0, exact: false }
    }
}

#[derive(Clone)]
struct Job {
    design: String,
    config: String,
    seed: Option<u32>,
    dir: PathBuf,
    argv: Vec<String>,
    peak: f64,
}

pub fn run(a: &FarmArgs) -> Result<()> {
    let text = std::fs::read_to_string(&a.matrix).with_context(|| format!("reading {}", a.matrix.display()))?;
    let m: Matrix = serde_yaml_ng::from_str(&text).with_context(|| format!("parsing {}", a.matrix.display()))?;
    let stem = a.matrix.file_stem().and_then(|s| s.to_str()).unwrap_or("farm");
    let out = a.out.clone().unwrap_or_else(|| PathBuf::from("tmp/farm").join(stem));
    std::fs::create_dir_all(&out)?;
    let bin = match &a.bin {
        Some(b) => b.clone(),
        None => std::env::current_exe()?,
    };
    let configs = if m.configs.is_empty() {
        vec![ConfigEntry { name: "default".into(), sets: vec![], files: vec![] }]
    } else {
        m.configs.clone()
    };
    let mut jobs = Vec::new();
    for d in &m.designs {
        if a.only.as_ref().is_some_and(|o| !d.name.contains(o.as_str())) {
            continue;
        }
        // does this design have a seed dimension? (resolve its config once)
        let probe = crate::config::resolve(&[d.config.clone()], &d.sets, &|_| None)
            .with_context(|| format!("design {}", d.name))?;
        let seeded = probe.cfg.place.init.is_none() && probe.cfg.place.engine == crate::config::PlaceEngine::Gpl;
        let seeds: Vec<Option<u32>> = match (&d.seeds, seeded) {
            (Some(s), true) => s.iter().map(|&x| Some(x)).collect(),
            (None, true) => m.seeds.iter().map(|&x| Some(x)).collect(),
            (_, false) => vec![None],
        };
        for c in &configs {
            for &s in &seeds {
                let dir = out.join(&d.name).join(&c.name).join(s.map_or("s-".into(), |s| format!("s{}", s)));
                let mut argv = vec![bin.display().to_string(), "flow".into(), "--config".into(), d.config.display().to_string()];
                for f in &c.files {
                    argv.extend(["--config".into(), f.display().to_string()]);
                }
                for st in d.sets.iter().chain(&c.sets) {
                    argv.extend(["--set".into(), st.clone()]);
                }
                if let Some(s) = s {
                    argv.extend(["--set".into(), format!("place.seed={}", s)]);
                }
                argv.extend(["--run-dir".into(), dir.display().to_string()]);
                jobs.push(Job { design: d.name.clone(), config: c.name.clone(), seed: s, dir, argv, peak: d.peak_gb });
            }
        }
    }
    println!("farm: {} jobs -> {}", jobs.len(), out.display());
    if !a.collect_only {
        run_jobs(&m, &jobs, a.jobs.max(1))?;
    }
    let rows: Vec<Value> = jobs.iter().map(collect).collect();
    std::fs::write(out.join("results.json"), serde_json::to_string_pretty(&rows)?)?;
    print_table(&rows);
    println!("results: {}", out.join("results.json").display());
    let baseline = a.baseline.as_deref().or(m.baseline.as_deref());
    check_results(&rows, baseline, a.update_baseline, &m.envelope)
}

fn check_results(rows: &[Value], baseline: Option<&Path>, update: bool, envelope: &Envelope) -> Result<()> {
    let missing = rows.iter().filter(|row| row["status"] == "missing").count();
    if missing > 0 {
        bail!("{} of {} farm rows missing", missing, rows.len());
    }

    let mut bad = 0;
    if let Some(b) = baseline {
        match std::fs::read_to_string(b) {
            Ok(text) => {
                let old: Vec<Value> = serde_json::from_str(&text)?;
                bad = diff(&old, rows, envelope);
            }
            Err(e) if update && e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("reading farm baseline {}", b.display())),
        }
        if update {
            if let Some(p) = b.parent() {
                std::fs::create_dir_all(p)?;
            }
            std::fs::write(b, serde_json::to_string_pretty(rows)?)?;
            println!("baseline written: {}", b.display());
        }
    }
    if bad > 0 {
        bail!("{} regressions outside the envelope", bad);
    }
    Ok(())
}

fn run_jobs(m: &Matrix, jobs: &[Job], par: usize) -> Result<()> {
    use std::sync::{Arc, Mutex};
    let queue = Arc::new(Mutex::new(jobs.to_vec().into_iter().enumerate().collect::<Vec<_>>()));
    let total = jobs.len();
    let mut hs = Vec::new();
    for _ in 0..par.min(total.max(1)) {
        let q = queue.clone();
        let (heavy, bash) = (m.heavy.clone(), m.bash.clone());
        hs.push(std::thread::spawn(move || loop {
            let Some((i, j)) = q.lock().unwrap().pop() else { break };
            let _ = std::fs::create_dir_all(&j.dir);
            let log = match std::fs::File::create(j.dir.join("log.txt")) {
                Ok(f) => f,
                Err(e) => {
                    eprintln!("farm: {}: {}", j.dir.display(), e);
                    continue;
                }
            };
            let t0 = std::time::Instant::now();
            let st = std::process::Command::new(&bash)
                .arg(&heavy)
                .args(&j.argv)
                .env("HEAVY_PEAK_GB", j.peak.to_string())
                .env("RUST_LOG", "info")
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .status();
            let code = st.as_ref().ok().and_then(|s| s.code());
            let _ = std::fs::write(j.dir.join("exit_code"), format!("{:?}", code));
            println!(
                "farm: [{}/{}] {} {} {} exit {:?} {:.0}s",
                i + 1,
                total,
                j.design,
                j.config,
                j.seed.map_or("-".into(), |s| format!("s{}", s)),
                code,
                t0.elapsed().as_secs_f64()
            );
        }));
    }
    for h in hs {
        let _ = h.join();
    }
    Ok(())
}

fn collect(j: &Job) -> Value {
    let mut row = json!({ "design": j.design, "config": j.config, "seed": j.seed });
    match std::fs::read_to_string(j.dir.join("metrics.json")).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
        Some(m) => {
            for k in ["status", "exit_code", "wall_s", "peak_rss_mb", "git_rev", "config_hash", "binary_hash"] {
                row[k] = m[k].clone();
            }
            if let Some(q) = m["qor"].as_object() {
                for (k, v) in q {
                    row[k.as_str()] = v.clone();
                }
            }
        }
        None => {
            row["status"] = json!("missing");
        }
    }
    row
}

const COLS: &[(&str, &str)] = &[
    ("check", "check"),
    ("failed_nets", "fail"),
    ("hard_failed", "hardF"),
    ("drc_hard", "HARD"),
    ("router_violations", "rviol"),
    ("hold_violations", "hold"),
    ("wire_blocks", "wire"),
    ("repeaters", "reps"),
    ("die", "die"),
    ("reg2reg", "r2r"),
    ("high", "high"),
    ("period", "period"),
    ("lockstep_wrong", "lsWrong"),
    ("lvs", "lvs"),
    ("box", "box"),
    ("blocks", "blocks"),
    ("pnr_s", "pnr"),
    ("wall_s", "wall"),
    ("peak_rss_mb", "rssMB"),
    ("route_hash", "route"),
];

fn cell(v: &Value) -> String {
    match v {
        Value::Null => "-".into(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.as_f64().map_or(n.to_string(), |f| if f.fract() == 0.0 { format!("{}", f as i64) } else { format!("{:.1}", f) }),
        o => o.to_string(),
    }
}

fn print_table(rows: &[Value]) {
    let mut head = vec!["design".to_string(), "config".into(), "seed".into(), "status".into()];
    head.extend(COLS.iter().map(|c| c.1.to_string()));
    let mut lines = vec![head];
    for r in rows {
        let mut l = vec![cell(&r["design"]), cell(&r["config"]), cell(&r["seed"]), cell(&r["status"])];
        for (k, _) in COLS {
            let mut s = cell(&r[*k]);
            if *k == "route_hash" && s.len() > 8 {
                s.truncate(8);
            }
            l.push(s);
        }
        lines.push(l);
    }
    let w: Vec<usize> = (0..lines[0].len()).map(|i| lines.iter().map(|l| l[i].len()).max().unwrap_or(0)).collect();
    for l in &lines {
        let s: Vec<String> = l.iter().zip(&w).map(|(c, w)| format!("{:<w$}", c, w = *w)).collect();
        println!("{}", s.join(" ").trim_end());
    }
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64()
}

fn median(mut v: Vec<f64>) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 })
}

/// Compare per (design, config): checks may not regress; numeric QoR median
/// over seeds must be <= baseline max x (1 + pct/100). Returns the number of
/// regressions.
fn diff(old: &[Value], new: &[Value], env: &Envelope) -> usize {
    let group = |rows: &[Value]| {
        let mut g: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
        for r in rows {
            g.entry((cell(&r["design"]), cell(&r["config"]))).or_default().push(r.clone());
        }
        g
    };
    let (go, gn) = (group(old), group(new));
    // (key, percent, absolute floor on the allowed increase)
    let checks: &[(&str, f64, f64)] = &[
        ("period", env.period_pct, 0.0),
        ("wire_blocks", env.wire_blocks_pct, 0.0),
        ("repeaters", env.repeaters_pct, 0.0),
        ("wall_s", env.wall_pct, env.wall_min_s),
        ("peak_rss_mb", env.rss_pct, env.rss_min_mb),
    ];
    let zero_keys = ["failed_nets", "drc_hard", "router_violations", "hold_violations", "lockstep_wrong", "state_wrong", "burnouts", "lamp_errors"];
    let mut bad = 0;
    println!("\nQoR vs baseline (median over seeds; envelope = baseline worst seed + tolerance)");
    for ((d, c), rows) in &gn {
        let Some(base) = go.get(&(d.clone(), c.clone())) else {
            println!("  {} / {}: NEW (no baseline)", d, c);
            continue;
        };
        let mut notes = Vec::new();
        let mut regress = Vec::new();
        let pass = |rs: &[Value]| rs.iter().filter(|r| r["check"] == json!("PASS")).count();
        let (pb, pn) = (pass(base), pass(rows));
        if pn < rows.len() && pb == base.len() && pb > 0 {
            regress.push(format!("check PASS {}/{} (was {}/{})", pn, rows.len(), pb, base.len()));
        }
        for k in zero_keys {
            let was0 = base.iter().all(|r| r[k].as_f64().unwrap_or(0.0) == 0.0);
            let now: f64 = rows.iter().filter_map(|r| r[k].as_f64()).fold(0.0, f64::max);
            if was0 && now > 0.0 {
                regress.push(format!("{} {} (was 0)", k, now));
            }
        }
        for (k, pct, floor) in checks {
            let b: Vec<f64> = base.iter().filter_map(|r| num(&r[*k])).collect();
            let n: Vec<f64> = rows.iter().filter_map(|r| num(&r[*k])).collect();
            let (Some(bmax), Some(bmin), Some(nm)) = (b.iter().cloned().reduce(f64::max), b.iter().cloned().reduce(f64::min), median(n)) else {
                continue;
            };
            let lim = (bmax * (1.0 + pct / 100.0)).max(bmax + floor);
            let bm = median(b).unwrap();
            let rel = if bm != 0.0 { (nm - bm) / bm * 100.0 } else { 0.0 };
            if nm > lim {
                let fl = if *floor > 0.0 { format!(", at least +{}", floor) } else { String::new() };
                regress.push(format!("{} {:.1} > {:.1} (baseline {:.1}..{:.1} +{}%{})", k, nm, lim, bmin, bmax, pct, fl));
            } else if nm < bmin && rel.abs() >= 0.5 {
                notes.push(format!("{} {:.1} better (baseline {:.1}..{:.1})", k, nm, bmin, bmax));
            }
        }
        let hashes = |rs: &[Value]| {
            let mut h: Vec<String> = rs.iter().map(|r| format!("{}:{}", cell(&r["seed"]), cell(&r["route_hash"]))).collect();
            h.sort();
            h
        };
        let same = hashes(base) == hashes(rows);
        if env.exact && !same {
            regress.push("route hashes changed (exact)".into());
        }
        notes.push(if same { "routes identical".into() } else { "routes changed".into() });
        let verdict = if regress.is_empty() { "OK" } else { "REGRESS" };
        bad += !regress.is_empty() as usize;
        println!("  {} / {}: {}{}{}", d, c, verdict,
            if regress.is_empty() { String::new() } else { format!(" [{}]", regress.join("; ")) },
            format!(" ({})", notes.join("; ")));
    }
    for (d, c) in go.keys() {
        if !gn.contains_key(&(d.clone(), c.clone())) {
            println!("  {} / {}: not in this run", d, c);
        }
    }
    bad
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_rows_fail_without_a_baseline() {
        let rows = [json!({"status": "ok"}), json!({"status": "missing"})];
        assert!(check_results(&rows, None, false, &Envelope::default()).is_err());
    }

    #[test]
    fn configured_baseline_requires_explicit_bootstrap_and_complete_rows() {
        let dir = std::env::temp_dir().join(format!("agni-farm-baseline-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("baseline.json");
        let complete = [json!({"status": "ok"})];
        let incomplete = [json!({"status": "missing"})];
        let check = |rows: &[Value], update| check_results(rows, Some(&path), update, &Envelope::default());

        assert!(check(&complete, false).is_err());
        assert!(check(&incomplete, true).is_err());
        assert!(!path.exists());
        check(&complete, true).unwrap();
        check(&complete, false).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert!(check(&incomplete, true).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
