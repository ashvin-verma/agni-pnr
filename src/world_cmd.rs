//! `sim-world`: run a schematic as it stands in MCHPRS. No netlist and no
//! harness clock: levers are flipped at scripted ticks and port levels are
//! recorded. For structures that are not compiled designs (the vanilla clock
//! generator, tools/mc/clockgen.py) and for a signed-off design running on
//! its own clock, the way it runs in a vanilla world.
//!
//! It is also the capacity bench (docs/capacity.md): `--tile` pastes the
//! schematic several times into one world, `--optimize` compiles redpiler
//! the way an MCHPRS server does, `--lap` times stretches of the run, and
//! every run prints its memory after the load and after the compile.

use anyhow::{bail, ensure, Context, Result};
use mchprs_blocks::blocks::Block;
use mchprs_blocks::BlockPos;
use mchprs_redpiler::CompilerOptions;
use mchprs_world::testing::TestWorld;
use mchprs_world::World;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::sim::clocked::{Backend, Engine};
use crate::sim::mc::{settle_to_vanilla, McSim, PASTE_ORIGIN};

#[derive(clap::Args)]
pub struct WorldArgs {
    /// Schematic to run, loaded as vanilla pastes it (no block updates); its
    /// .ports.json sidecar names the levers (inputs) and the blocks to read
    /// (outputs: dust, repeater, torch or lamp)
    #[arg(short, long)]
    schem: PathBuf,
    /// SCHEM is a raw block list: update every block, settle it and write the
    /// settled state (and the sidecar) here first, as export-vanilla does for
    /// a design; the run then uses this file
    #[arg(long)]
    settle_out: Option<PathBuf>,
    /// Lever event `T:name=0|1`: at redstone tick T (repeatable, or comma separated)
    #[arg(long, value_delimiter = ',')]
    at: Vec<String>,
    /// A clock on a lever, `NAME:PERIOD:HIGH:FIRST`: it rises at tick FIRST and every
    /// PERIOD after it and falls HIGH ticks later, to the end of the run (what a sign-off
    /// drives: FIRST = PERIOD; thousands of `--at` events do not fit a command line)
    #[arg(long)]
    clock: Option<String>,
    /// Ports recorded at every tick their level changes (the world is read
    /// each tick: for small worlds, or short runs)
    #[arg(long, value_delimiter = ',')]
    watch: Vec<String>,
    /// Sample times `START:STEP:COUNT` in redstone ticks: every port is
    /// recorded at each (repeatable, or comma separated)
    #[arg(long, value_delimiter = ',')]
    sample: Vec<String>,
    /// Redstone ticks to run
    #[arg(long, default_value_t = 0)]
    ticks: u64,
    /// Ticks on the interpreted engine: `all`, or ranges `A-B` (comma separated); the
    /// rest runs on redpiler, and torch burnout (VAN.BURN.2) is then measured over these
    /// ticks only. Without it the whole run is on redpiler and every tick is measured,
    /// through redpiler's torch turn-off log
    #[arg(long)]
    interp: Option<String>,
    /// Tick ranges `A-B` (comma separated) the turn-off log measures torch burnout over,
    /// instead of every tick (to compare with a measurement of these ticks)
    #[arg(long, conflicts_with = "interp")]
    measure: Option<String>,
    /// Write every torch that reached 5 or more turn-offs in 30 rt here (JSON: `torches`, a list
    /// of [x, y, z, most turn-offs], positions counted from the schematic's minimum corner):
    /// what `signoff.burn_torches` reads
    #[arg(long)]
    hot_out: Option<PathBuf>,
    /// Trace file: `ports <names>`, then `e T name level` per watched change,
    /// `l T name level` per lever event and `s T <levels>` per sample (one
    /// 0/1 per port, in `ports` order; `x` = not readable, see --optimize). A
    /// line at T shows the state after T ticks, before the levers of tick T
    /// move. Pad lamps of the sidecar (`lamps`) are sampled too, as ports
    /// named `lamp(<port>)`: 1 = lit
    #[arg(long)]
    out: Option<PathBuf>,
    /// Paste SCHEM `NXxNZ` times into one world, --tile-gap blocks apart
    /// (capacity bench). Copy K = IX * NZ + IZ; its ports are `cK.name`. A
    /// lever named `*.name` in --at / --events means that lever of every copy
    #[arg(long)]
    tile: Option<String>,
    /// Blocks of air between the copies of --tile
    #[arg(long, default_value_t = 16)]
    tile_gap: u32,
    /// With --tile: no margin around the build (the harness leaves 8 to 16
    /// blocks on every side and a chunk section on top; the world's memory
    /// is its chunk sections, empty ones included)
    #[arg(long)]
    tight: bool,
    /// With --tile: trace only copy K, under its plain port and lever names
    /// (the trace then reads like a run of SCHEM alone)
    #[arg(long)]
    trace_copy: Option<usize>,
    /// More lever events, one `T name 0|1` per line (`#` comments)
    #[arg(long)]
    events: Option<PathBuf>,
    /// Compile redpiler with its optimisation passes, as an MCHPRS server
    /// does (`/redpiler compile -O`): dust is not simulated block by block, so
    /// a port is read at its lamp (sidecar `lamps`) or must itself be a
    /// repeater, torch, comparator or lamp. Not with --interp
    #[arg(long)]
    optimize: bool,
    /// With --optimize: redpiler's io-only mode (only levers and lamps keep
    /// their state in the world; anything nothing reads is pruned)
    #[arg(long)]
    io_only: bool,
    /// Stop the run (exit 3) as soon as the process has more than this many
    /// GB allocated: the declared peak of a capacity run, enforced
    #[arg(long)]
    mem_limit_gb: Option<f64>,
    /// Print the simulation rate of each stretch between these ticks (comma
    /// separated; time spent reading ports is not counted)
    #[arg(long, value_delimiter = ',')]
    lap: Vec<u64>,
}

fn num(s: &str, what: &str) -> Result<u64> {
    s.trim().parse::<u64>().with_context(|| format!("{}: '{}' is not a tick count", what, s))
}

/// Memory of the process at the steps of a run, printed as they pass.
struct MemLog {
    last: Instant,
}

impl MemLog {
    /// Prints one line and returns (seconds since the last mark, commit MB, peak commit MB).
    fn mark(&mut self, what: &str) -> (f64, f64, f64) {
        let dt = self.last.elapsed().as_secs_f64();
        self.last = Instant::now();
        let (ws, commit, peak_ws, peak_commit) = crate::run::mem_mb().unwrap_or((0.0, 0.0, 0.0, 0.0));
        println!(
            "mem {:<16} {:>8.1} s  working set {:>7.0} MB  commit {:>7.0} MB  peaks {:>7.0} / {:>7.0} MB",
            what, dt, ws, commit, peak_ws, peak_commit
        );
        (dt, commit, peak_commit)
    }
}

/// Paste `schem_path` nx x nz times, `gap` blocks apart, loaded as
/// `McSim::load_unprimed` loads one (no block updates, a lever on every
/// input pad). Copy k = ix * nz + iz has the ports `c{k}.name`.
fn load_tiled(schem_path: &Path, nx: i32, nz: i32, gap: i32, tight: bool, mem: &mut MemLog) -> Result<McSim> {
    let sidecar_path = schem_path.with_extension("ports.json");
    let sidecar: crate::export::PortsSidecar = serde_json::from_str(
        &std::fs::read_to_string(&sidecar_path).context(format!("missing ports sidecar {}", sidecar_path.display()))?,
    )?;
    let clip = mchprs_schematic::load_schematic(schem_path).context(format!("failed to load {}", schem_path.display()))?;
    mem.mark("schematic read");
    let (sx, sy, sz) = (clip.size_x as i32, clip.size_y as i32, clip.size_z as i32);
    let (px, pz) = (sx + gap, sz + gap);
    // the margins of `McSim::load_opts`, once for the whole world; `tight`: none (a block
    // outside the world reads as air, as the margin does)
    let org = if tight { (0, 0, 0) } else { PASTE_ORIGIN };
    let (cx, cy, cz) = if tight {
        ((nx * px - gap + 15) / 16, (sy + 15) / 16, (nz * pz - gap + 15) / 16)
    } else {
        ((org.0 + nx * px - gap + 16) / 16 + 1, (sy + org.1 + 16) / 16 + 1, (org.2 + nz * pz - gap + 16) / 16 + 1)
    };
    let mut world = crate::sim::mc::new_world(cx, cy, cz);
    mem.mark("world allocated");

    let mut inputs: HashMap<String, BlockPos> = HashMap::new();
    let mut outputs: HashMap<String, BlockPos> = HashMap::new();
    let mut lamps: HashMap<String, BlockPos> = HashMap::new();
    let mut consts: HashMap<String, bool> = HashMap::new();
    let mut clock_pins: Vec<BlockPos> = Vec::new();
    for ix in 0..nx {
        for iz in 0..nz {
            let k = ix * nz + iz;
            let (ox, oz) = (ix * px, iz * pz);
            let paste_at = BlockPos::new(org.0 + clip.offset_x + ox, org.1 + clip.offset_y, org.2 + clip.offset_z + oz);
            // the world is new: air need not be written
            mchprs_schematic::paste_clipboard(&mut world, &clip, paste_at, true);
            let at = |rel: &[i32; 3]| BlockPos::new(rel[0] + org.0 + ox, rel[1] + org.1, rel[2] + org.2 + oz);
            inputs.extend(sidecar.inputs.iter().map(|(n, p)| (format!("c{}.{}", k, n), at(p))));
            outputs.extend(sidecar.outputs.iter().map(|(n, p)| (format!("c{}.{}", k, n), at(p))));
            lamps.extend(sidecar.lamps.iter().map(|(n, p)| (format!("c{}.{}", k, n), at(p))));
            consts.extend(sidecar.const_outputs.iter().map(|(n, v)| (format!("c{}.{}", k, n), *v)));
            clock_pins.extend(sidecar.clock_pins.iter().map(|p| at(p)));
        }
    }
    drop(clip);
    for (name, &pos) in &lamps {
        if !matches!(world.get_block(pos), Block::RedstoneLamp { .. }) {
            bail!("lamp of '{}' at {:?} is {:?}, expected a redstone lamp", name, pos, world.get_block(pos));
        }
    }
    for &pos in inputs.values() {
        world.set_block(
            pos,
            Block::Lever { face: mchprs_blocks::blocks::LeverFace::Floor, facing: mchprs_blocks::BlockDirection::North, powered: false },
        );
    }
    let lamps = crate::sim::mc::PadLamps { at: lamps.into_iter().collect(), ..Default::default() };
    Ok(McSim { world, inputs, outputs, clock_pins, consts, lamps, now: 0, burn: Default::default() })
}

/// (chunk sections, sections holding a block, blocks) of a world.
fn world_stats(w: &TestWorld) -> (usize, usize, u64) {
    let (mut sections, mut used, mut blocks) = (0usize, 0usize, 0u64);
    for c in &w.chunks {
        for s in &c.sections {
            sections += 1;
            used += (s.block_count() > 0) as usize;
            blocks += s.block_count() as u64;
        }
    }
    (sections, used, blocks)
}

/// Where a traced port is read.
#[derive(Clone, Copy)]
enum Src {
    Const(bool),
    At(BlockPos),
    /// not readable in this redpiler mode (trace `x`)
    Stale,
}

fn level(w: &TestWorld, pos: BlockPos) -> bool {
    match w.get_block(pos) {
        Block::RedstoneWire(wire) => wire.power > 0,
        Block::Repeater(r) => r.powered,
        Block::Comparator(c) => c.powered,
        Block::Lever { powered, .. } => powered,
        Block::RedstoneTorch { lit } | Block::RedstoneWallTorch { lit, .. } | Block::RedstoneLamp { lit } => lit,
        other => {
            log::warn!("port at {:?} is {:?}, reading as 0", pos, other);
            false
        }
    }
}

pub fn run(a: &WorldArgs) -> Result<()> {
    let schem = match &a.settle_out {
        Some(out) => {
            let (size, blocks, cmps) = settle_to_vanilla(&a.schem, out, 100_000)?;
            println!(
                "settled {} -> {} ({}x{}x{}, {} blocks, {} comparators)",
                a.schem.display(),
                out.display(),
                size.0,
                size.1,
                size.2,
                blocks,
                cmps
            );
            out.clone()
        }
        None => a.schem.clone(),
    };
    if a.ticks == 0 {
        return Ok(());
    }
    ensure!(!(a.optimize && a.interp.is_some()), "--optimize: the interpreted engine needs every wire's state (no --interp)");
    ensure!(!(a.optimize && (a.measure.is_some() || a.hot_out.is_some())), "--optimize: torch turn-offs are not measured on the optimised graph (no --measure, --hot-out)");
    ensure!(a.optimize || !a.io_only, "--io-only needs --optimize");

    if let Some(gb) = a.mem_limit_gb {
        // the load and the redpiler compile allocate in long steps without a
        // place to check, so a thread watches the commit
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if let Some((_, commit, _, _)) = crate::run::mem_mb() {
                if commit > gb * 1024.0 {
                    println!("MEM LIMIT: {:.0} MB allocated, over --mem-limit-gb {}: run stopped", commit, gb);
                    std::process::exit(3);
                }
            }
        });
    }
    let mut mem = MemLog { last: Instant::now() };
    let tile: Option<(i32, i32)> = match a.tile.as_deref() {
        None => None,
        Some(s) => {
            let (x, z) = s.split_once('x').with_context(|| format!("--tile {}: want NXxNZ", s))?;
            let (x, z) = (num(x, "--tile")? as i32, num(z, "--tile")? as i32);
            ensure!(x >= 1 && z >= 1, "--tile {}: at least 1x1", s);
            Some((x, z))
        }
    };
    ensure!(a.trace_copy.is_none() || tile.is_some(), "--trace-copy needs --tile");
    ensure!(!a.tight || tile.is_some(), "--tight needs --tile");
    let copies = tile.map_or(1, |(x, z)| (x * z) as usize);
    let t_load = Instant::now();
    let mc = match tile {
        None => McSim::load_unprimed(&schem)?,
        Some((nx, nz)) => load_tiled(&schem, nx, nz, a.tile_gap as i32, a.tight, &mut mem)?,
    };
    let load_secs = t_load.elapsed().as_secs_f64();
    let (_, load_commit, load_peak) = mem.mark("world loaded");
    let (sections, used, blocks) = world_stats(&mc.world);
    println!(
        "world: {} cop{} in {} x {} x {} chunks = {} sections ({} hold blocks), {} blocks, loaded in {:.1} s",
        copies,
        if copies == 1 { "y" } else { "ies" },
        mc.world.x_size,
        mc.world.y_size,
        mc.world.z_size,
        sections,
        used,
        blocks,
        load_secs
    );

    // lever names (`*.name` = that lever of every copy when tiled)
    let mut inputs = mc.input_names();
    inputs.sort();
    let prefix = a.trace_copy.map(|k| format!("c{}.", k));
    if let Some(k) = a.trace_copy {
        ensure!(k < copies, "--trace-copy {}: {} copies", k, copies);
    }
    // traced ports: (name in the trace, where it is read)
    let mut ports: Vec<(String, Src)> = Vec::new();
    for name in mc.output_names() {
        let shown = match &prefix {
            Some(p) => match name.strip_prefix(p.as_str()) {
                Some(s) => s.to_string(),
                None => continue,
            },
            None => name.clone(),
        };
        let src = if let Some(&c) = mc.consts.get(&name) {
            Src::Const(c)
        } else {
            let pos = mc.outputs[&name];
            let block = mc.world.get_block(pos);
            if a.io_only {
                // only levers and lamps keep their state in the world
                match (mc.lamps.at.get(&name), block) {
                    (Some(&l), _) => Src::At(l),
                    (None, Block::RedstoneLamp { .. }) => Src::At(pos),
                    _ => Src::Stale,
                }
            } else if a.optimize && matches!(block, Block::RedstoneWire(_)) {
                // dust is not a node of the optimised graph: its lamp is
                mc.lamps.at.get(&name).map_or(Src::Stale, |&l| Src::At(l))
            } else {
                Src::At(pos)
            }
        };
        ports.push((shown, src));
    }
    ports.sort_by(|x, y| x.0.cmp(&y.0));
    ports.dedup_by(|x, y| x.0 == y.0);
    let stale = ports.iter().filter(|p| matches!(p.1, Src::Stale)).count();
    if stale > 0 {
        println!("note: {} of {} ports cannot be read in this redpiler mode (trace `x`)", stale, ports.len());
    }
    let port_names: Vec<String> = ports.iter().map(|p| p.0.clone()).collect();
    let mut watch: Vec<(String, Src)> = Vec::new();
    for w in &a.watch {
        let src = ports.iter().find(|p| &p.0 == w).map(|p| p.1);
        ensure!(src.is_some(), "--watch {}: not an output of the sidecar ({})", w, port_names.join(" "));
        watch.push((w.clone(), src.unwrap()));
    }
    // pad lamps (export.output_lamps): what a player sees
    let mut lamps: Vec<(String, BlockPos)> = match &prefix {
        Some(p) => mc.lamps.at.iter().filter_map(|(n, &at)| n.strip_prefix(p.as_str()).map(|n| (n.to_string(), at))).collect(),
        None => mc.lamps.at.iter().map(|(n, &at)| (n.clone(), at)).collect(),
    };
    lamps.sort_by(|a, b| a.0.cmp(&b.0));

    // lever events, by time
    let mut raw: Vec<(String, String, String)> = Vec::new(); // (T, name, level), as written
    for e in &a.at {
        let (t, rest) = e.split_once(':').with_context(|| format!("--at {}: want T:name=0|1", e))?;
        let (name, v) = rest.split_once('=').with_context(|| format!("--at {}: want T:name=0|1", e))?;
        raw.push((t.to_string(), name.to_string(), v.to_string()));
    }
    if let Some(p) = &a.events {
        for line in std::fs::read_to_string(p).with_context(|| format!("--events {}", p.display()))?.lines() {
            let f: Vec<&str> = line.split('#').next().unwrap_or("").split_whitespace().collect();
            if f.is_empty() {
                continue;
            }
            ensure!(f.len() == 3, "--events {}: want `T name 0|1`, got `{}`", p.display(), line);
            raw.push((f[0].to_string(), f[1].to_string(), f[2].to_string()));
        }
    }
    let mut events: Vec<(u64, String, bool)> = Vec::new();
    for (t, name, v) in &raw {
        let what = format!("lever event {}:{}={}", t, name, v);
        let v = match v.trim() {
            "0" => false,
            "1" => true,
            _ => bail!("{}: the level is 0 or 1", what),
        };
        let t = num(t, "lever event")?;
        match name.strip_prefix("*.") {
            Some(base) if tile.is_some() => {
                let suffix = format!(".{}", base);
                let all: Vec<&String> = inputs.iter().filter(|n| n.split_once('.').map_or(false, |(_, b)| b == base)).collect();
                ensure!(!all.is_empty(), "{}: no lever '*{}' ({})", what, suffix, inputs.join(" "));
                events.extend(all.into_iter().map(|n| (t, n.clone(), v)));
            }
            _ => {
                ensure!(inputs.iter().any(|n| n == name), "{}: no lever '{}' ({})", what, name, inputs.join(" "));
                events.push((t, name.clone(), v));
            }
        }
    }
    if let Some(c) = &a.clock {
        let p: Vec<&str> = c.split(':').collect();
        ensure!(p.len() == 4, "--clock {}: want NAME:PERIOD:HIGH:FIRST", c);
        ensure!(inputs.iter().any(|n| n == p[0]), "--clock {}: no lever of that name ({})", c, inputs.join(" "));
        let (period, high, first) = (num(p[1], "--clock")?, num(p[2], "--clock")?, num(p[3], "--clock")?);
        ensure!(high > 0 && high < period, "--clock {}: HIGH must be in 1..PERIOD", c);
        for t in (first..a.ticks).step_by(period as usize) {
            events.push((t, p[0].to_string(), true));
            if t + high < a.ticks {
                events.push((t + high, p[0].to_string(), false));
            }
        }
    }
    events.sort_by_key(|e| e.0);

    // sample times
    let mut samples: Vec<u64> = Vec::new();
    for s in &a.sample {
        let p: Vec<&str> = s.split(':').collect();
        ensure!(p.len() == 3, "--sample {}: want START:STEP:COUNT", s);
        let (start, step, count) = (num(p[0], "--sample")?, num(p[1], "--sample")?, num(p[2], "--sample")?);
        ensure!(step > 0 || count <= 1, "--sample {}: STEP is 0", s);
        samples.extend((0..count).map(|k| start + k * step));
    }
    samples.sort_unstable();
    samples.dedup();
    let mut laps = a.lap.clone();
    laps.sort_unstable();
    laps.dedup();

    let ranges = |s: &str, what: &str| -> Result<Vec<(u64, u64)>> {
        let mut w = Vec::new();
        for r in s.split(',') {
            let (lo, hi) = r.split_once('-').with_context(|| format!("{} {}: want A-B", what, r))?;
            w.push((num(lo, what)?, num(hi, what)?));
        }
        w.sort_unstable();
        Ok(w)
    };
    let windows: Vec<(u64, u64)> = match a.interp.as_deref() {
        None => Vec::new(),
        Some("all") => vec![(0, u64::MAX)],
        Some(s) => ranges(s, "--interp")?,
    };
    let measure = match a.measure.as_deref() {
        None => vec![(0, u64::MAX)],
        Some(s) => ranges(s, "--measure")?,
    };
    // no --interp: redpiler throughout, its turn-off log measures every tick (a world it
    // cannot log, one with pistons, runs unmeasured as before)
    if a.interp.is_none() && !a.optimize {
        let n = mc.stale_ticks();
        if n > 0 {
            println!(
                "WARNING: {} components of {} do not agree with their inputs before the first tick: redpiler and the interpreted engine can differ on this world; settle it (--settle-out) or measure with --interp all",
                n,
                schem.display()
            );
        }
    }
    mem.mark("before compile");
    let mut eng = if a.optimize {
        // passes merge torches: a turn-off log of the optimised graph would not be one per torch
        let opts = CompilerOptions { optimize: true, io_only: a.io_only, ..Default::default() };
        Engine::with_compiler(mc, Backend::Redpiler, opts)?
    } else if a.interp.is_none() {
        Engine::with_torch_log(mc, measure, Vec::new())?
    } else if windows.is_empty() {
        Engine::new(mc, Backend::Redpiler)?
    } else {
        Engine::with_interp_windows(mc, windows)?
    };
    let (_, compile_commit, compile_peak) = mem.mark("after compile");
    if eng.compiles > 0 {
        println!(
            "redpiler: compiled in {:.1} s{}",
            eng.compile_secs,
            if a.io_only {
                " (optimised, io only)"
            } else if a.optimize {
                " (optimised)"
            } else {
                " (every wire a node)"
            }
        );
    }

    let mut out: Box<dyn Write> = match &a.out {
        Some(p) => Box::new(std::io::BufWriter::new(std::fs::File::create(p)?)),
        None => Box::new(std::io::sink()),
    };
    writeln!(out, "# sim-world {} ({} rt)", schem.display(), a.ticks)?;
    let lamp_names: Vec<String> = lamps.iter().map(|(n, _)| format!("lamp({})", n)).collect();
    writeln!(out, "ports {}", port_names.iter().chain(lamp_names.iter()).cloned().collect::<Vec<_>>().join(" "))?;

    let read = |eng: &mut Engine, src: Src| -> Option<bool> {
        match src {
            Src::Const(c) => Some(c),
            Src::At(pos) => {
                eng.sync();
                Some(level(&eng.mc.world, pos))
            }
            Src::Stale => None,
        }
    };
    let t0 = Instant::now();
    let mut last: Vec<Option<bool>> = vec![None; watch.len()];
    let (mut ei, mut si, mut li) = (0usize, 0usize, 0usize);
    let (mut n_events, mut n_changes) = (0u64, 0u64);
    // seconds inside the engine (ticks and lever moves) and reading ports
    let (mut tick_secs, mut read_secs) = (0.0f64, 0.0f64);
    let (mut lap_t, mut lap_secs) = (0u64, 0.0f64);
    let mut t = 0u64;
    loop {
        let c0 = Instant::now();
        eng.advance_to(t)?;
        tick_secs += c0.elapsed().as_secs_f64();
        // the state after t ticks, before the levers of tick t move
        let c0 = Instant::now();
        for (k, (w, src)) in watch.iter().enumerate() {
            let v = read(&mut eng, *src);
            if last[k] != v {
                if last[k].is_some() {
                    n_changes += 1;
                }
                writeln!(out, "e {} {} {}", t, w, v.map_or('x', |b| if b { '1' } else { '0' }))?;
                last[k] = v;
            }
        }
        if si < samples.len() && samples[si] == t {
            si += 1;
            let mut line = String::with_capacity(ports.len());
            for (_, src) in &ports {
                line.push(read(&mut eng, *src).map_or('x', |b| if b { '1' } else { '0' }));
            }
            eng.sync();
            for (_, pos) in &lamps {
                line.push(if level(&eng.mc.world, *pos) { '1' } else { '0' });
            }
            writeln!(out, "s {} {}", t, line)?;
        }
        read_secs += c0.elapsed().as_secs_f64();
        if li < laps.len() && laps[li] == t {
            li += 1;
            let (rt, secs) = (t - lap_t, tick_secs - lap_secs);
            println!("lap {:>9} .. {:>9}: {:>9} rt in {:>9.3} s = {:>12.0} rt/s", lap_t, t, rt, secs, rt as f64 / secs.max(1e-9));
            (lap_t, lap_secs) = (t, tick_secs);
        }
        let c0 = Instant::now();
        while ei < events.len() && events[ei].0 == t {
            eng.set_input(&events[ei].1, events[ei].2)?;
            // with --trace-copy the trace is that copy's alone: its levers under their plain
            // names, the other copies' levers left out
            let shown = match &prefix {
                Some(p) => events[ei].1.strip_prefix(p.as_str()),
                None => Some(events[ei].1.as_str()),
            };
            if let Some(shown) = shown {
                writeln!(out, "l {} {} {}", t, shown, events[ei].2 as u8)?;
            }
            ei += 1;
            n_events += 1;
        }
        tick_secs += c0.elapsed().as_secs_f64();
        if t >= a.ticks {
            break;
        }
        // the next tick anything happens at
        let mut next = if watch.is_empty() { a.ticks } else { t + 1 };
        for cand in [samples.get(si), events.get(ei).map(|e| &e.0), laps.get(li)].into_iter().flatten() {
            if *cand > t {
                next = next.min(*cand);
            }
        }
        t = next;
    }
    out.flush()?;
    ensure!(ei == events.len(), "{} lever events lie after the last tick ({})", events.len() - ei, a.ticks);
    ensure!(si == samples.len(), "{} sample times lie after the last tick ({})", samples.len() - si, a.ticks);
    println!(
        "sim-world: {} rt in {:.1} s ({} interpreted), {} lever events, {} samples of {} ports{}, {} watched changes{}",
        a.ticks,
        t0.elapsed().as_secs_f64(),
        eng.interp_rt,
        n_events,
        samples.len(),
        ports.len(),
        if lamps.is_empty() { String::new() } else { format!(" and {} lamps", lamps.len()) },
        n_changes,
        a.out.as_ref().map(|p| format!(" -> {}", p.display())).unwrap_or_default()
    );
    println!(
        "engine: {:.2} s for {} rt = {:.0} rt/s; reading ports: {:.2} s{}",
        tick_secs,
        a.ticks,
        a.ticks as f64 / tick_secs.max(1e-9),
        read_secs,
        if samples.is_empty() { String::new() } else { format!(" ({:.1} ms per sample)", 1e3 * read_secs / samples.len() as f64) }
    );
    let (_, _, run_peak) = mem.mark("end of run");
    crate::run::metric("copies", copies as u64);
    crate::run::metric("world_sections", sections as u64);
    crate::run::metric("world_blocks", blocks);
    crate::run::metric("load_s", load_secs);
    crate::run::metric("load_commit_mb", load_commit.round());
    crate::run::metric("load_peak_commit_mb", load_peak.round());
    crate::run::metric("compile_s", eng.compile_secs);
    crate::run::metric("compile_commit_mb", compile_commit.round());
    crate::run::metric("compile_peak_commit_mb", compile_peak.round());
    crate::run::metric("run_peak_commit_mb", run_peak.round());
    crate::run::metric("engine_rt_per_s", (a.ticks as f64 / tick_secs.max(1e-9)).round());
    if eng.interp_rt > 0 || eng.torch_log_on() {
        let b = &eng.mc.burn;
        let how = if eng.torch_log_on() {
            format!("redpiler turn-off log, {} rt", eng.logged_rt)
        } else {
            format!("{} rt interpreted", eng.interp_rt)
        };
        println!("{}", b.line(&how));
        if let Some(l) = b.hot_line() {
            println!("{}", l);
            // the hottest, by position in the schematic
            let mut hot: Vec<_> = b.hot.iter().collect();
            hot.sort_by_key(|(p, (n, t))| (std::cmp::Reverse(*n), t[0], **p));
            let o = crate::sim::mc::PASTE_ORIGIN;
            for (p, (n, t)) in hot.iter().take(8) {
                println!("  {} turn-offs at rt {:?}: torch at ({}, {}, {})", n, t, p.0 - o.0, p.1 - o.1, p.2 - o.2);
            }
        }
        if let Some(f) = &a.hot_out {
            crate::sim::burn_repair::write_torches(f, &schem, b)?;
        }
        // one script on either engine prints the same digest: the same torches at the same ticks
        println!("VAN.BURN.2 digest {:016x} (position and tick of each of the {} turn-offs)", b.sig, b.offs);
        crate::run::metric("burnouts", b.burnouts);
        crate::run::metric("offs_sig", format!("{:016x}", b.sig));
        b.sched.verdict("sim-world, every tick")?;
        ensure!(b.burnouts == 0, "SIGN-OFF FAIL: VAN.BURN.2: {} torch burnouts", b.burnouts);
    } else {
        if a.optimize {
            println!("VAN.BURN.2 not measured (--optimize merges torches)");
        } else {
            println!("VAN.BURN.2 not measured (no interpreted ticks, and redpiler cannot log this world's torches)");
        }
        eng.mc.burn.sched.verdict("sim-world, every tick")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::celllib::Pos3;
    use std::collections::HashMap;

    /// lever -> dust -> repeater (delay 3) -> dust on a lamp: the trace shows
    /// the lever events at their tick, the output 3 ticks later and the lamp
    /// under the output pad lit with it, on both engines.
    #[test]
    fn sim_world_follows_a_lever_script() {
        let dir = std::env::temp_dir().join(format!("agni_sim_world_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("line.raw.schem");
        let mut blocks: HashMap<Pos3, String> = HashMap::new();
        let wire = "minecraft:redstone_wire[east=side,north=side,south=side,west=side]";
        for x in 0..4 {
            blocks.insert(Pos3::new(x, 0, 0), "minecraft:stone".into());
        }
        blocks.insert(Pos3::new(0, 1, 0), wire.into());
        blocks.insert(Pos3::new(1, 1, 0), wire.into());
        blocks.insert(Pos3::new(2, 1, 0), "minecraft:repeater[facing=west,delay=3,locked=false,powered=false]".into());
        blocks.insert(Pos3::new(3, 1, 0), wire.into());
        blocks.insert(Pos3::new(3, 0, 0), "minecraft:redstone_lamp[lit=false]".into());
        crate::export::write_schem_full(&raw, &blocks, &[]).unwrap();
        std::fs::write(
            raw.with_extension("ports.json"),
            r#"{"inputs":{"a":[0,1,0]},"outputs":{"y":[3,1,0]},"clock_pins":[],"lamps":{"y":[3,0,0]}}"#,
        )
        .unwrap();
        let mut traces = Vec::new();
        // the levers by hand on both engines, then the same edges from `--clock`
        for (k, (interp, clock)) in [(Some("all"), None), (None, None), (None, Some("a:40:15:5"))].into_iter().enumerate() {
            let out = dir.join(format!("line_{k}.trace"));
            let a = WorldArgs {
                schem: raw.clone(),
                settle_out: Some(dir.join("line.schem")),
                at: if clock.is_none() { vec!["5:a=1".into(), "20:a=0".into()] } else { Vec::new() },
                clock: clock.map(String::from),
                watch: vec!["y".into()],
                sample: vec!["4:6:2".into(), "20:6:2".into()],
                ticks: 40,
                interp: interp.map(String::from),
                measure: None,
                hot_out: None,
                out: Some(out.clone()),
                tile: None,
                tile_gap: 16,
                tight: false,
                mem_limit_gb: None,
                trace_copy: None,
                events: None,
                optimize: false,
                io_only: false,
                lap: Vec::new(),
            };
            run(&a).unwrap();
            let t: Vec<String> = std::fs::read_to_string(&out).unwrap().lines().skip(1).map(|l| l.to_string()).collect();
            traces.push(t);
        }
        assert_eq!(traces[0], traces[1], "interpreted and redpiler traces differ");
        assert_eq!(traces[0], traces[2], "--clock and --at traces differ");
        assert_eq!(
            traces[0],
            // samples: output then lamp; the lamp goes dark 2 rt after its pad (t 25)
            vec![
                "ports y lamp(y)", "e 0 y 0", "s 4 00", "l 5 a 1", "e 8 y 1", "s 10 11", "s 20 11", "l 20 a 0", "e 23 y 0", "s 26 00",
            ],
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The capacity bench's world: six copies of a line (lever, dust, repeater, dust on a
    /// lamp) in one world. Every copy runs like the line alone; `*.a` moves every lever; the
    /// optimised graph reads the output at its lamp (dust is not a node there), with and
    /// without the world margin.
    #[test]
    fn sim_world_tiles_run_like_one() {
        let dir = std::env::temp_dir().join(format!("agni_sim_world_tile_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let raw = dir.join("line.raw.schem");
        let mut blocks: HashMap<Pos3, String> = HashMap::new();
        let wire = "minecraft:redstone_wire[east=side,north=side,south=side,west=side]";
        for x in 0..3 {
            blocks.insert(Pos3::new(x, 0, 0), "minecraft:stone".into());
        }
        blocks.insert(Pos3::new(3, 0, 0), "minecraft:redstone_lamp[lit=false]".into());
        blocks.insert(Pos3::new(0, 1, 0), wire.into());
        blocks.insert(Pos3::new(1, 1, 0), wire.into());
        blocks.insert(Pos3::new(2, 1, 0), "minecraft:repeater[facing=west,delay=3,locked=false,powered=false]".into());
        blocks.insert(Pos3::new(3, 1, 0), wire.into());
        crate::export::write_schem_full(&raw, &blocks, &[]).unwrap();
        std::fs::write(
            raw.with_extension("ports.json"),
            r#"{"inputs":{"a":[0,1,0]},"outputs":{"y":[3,1,0],"r":[2,1,0]},"clock_pins":[],"lamps":{"y":[3,0,0]}}"#,
        )
        .unwrap();
        let settled = dir.join("line.schem");
        let args = |schem: &PathBuf, settle: bool, out: &PathBuf| WorldArgs {
            schem: schem.clone(),
            settle_out: settle.then(|| settled.clone()),
            at: vec!["5:a=1".into(), "20:a=0".into()],
            watch: vec!["y".into(), "r".into()],
            sample: vec!["10:10:2".into()],
            ticks: 40,
            clock: None,
            interp: None,
            measure: None,
            hot_out: None,
            out: Some(out.clone()),
            tile: None,
            tile_gap: 16,
            tight: false,
            mem_limit_gb: None,
            trace_copy: None,
            events: None,
            optimize: false,
            io_only: false,
            lap: Vec::new(),
        };
        let lines = |p: &PathBuf| -> Vec<String> { std::fs::read_to_string(p).unwrap().lines().skip(1).map(|l| l.to_string()).collect() };
        let one = dir.join("one.trace");
        run(&args(&raw, true, &one)).unwrap();
        let want = lines(&one);
        assert_eq!(want, vec!["ports r y lamp(y)", "e 0 y 0", "e 0 r 0", "l 5 a 1", "e 8 y 1", "e 8 r 1", "s 10 111", "s 20 111", "l 20 a 0", "e 23 y 0", "e 23 r 0"]);

        // copy 5 of 3 x 2, every wire a node: the same trace; the other copies' levers stay off
        let events = dir.join("ev.txt");
        std::fs::write(&events, "# copy 5 only\n5 c5.a 1\n20 c5.a 0\n").unwrap();
        let tiled = dir.join("tiled.trace");
        let mut a = args(&settled, false, &tiled);
        (a.tile, a.tile_gap, a.trace_copy, a.at, a.events) = (Some("3x2".into()), 2, Some(5), Vec::new(), Some(events.clone()));
        run(&a).unwrap();
        assert_eq!(lines(&tiled), want);
        let other = dir.join("other.trace");
        a.trace_copy = Some(0);
        a.out = Some(other.clone());
        run(&a).unwrap();
        assert_eq!(lines(&other), vec!["ports r y lamp(y)", "e 0 y 0", "e 0 r 0", "s 10 000", "s 20 000"]);

        // `*.a`, optimised, no margin: y is read at its lamp, which goes off 2 rt after its dust
        for (tight, io_only) in [(false, false), (true, false), (true, true)] {
            let opt = dir.join(format!("opt_{}_{}.trace", tight, io_only));
            let mut a = args(&settled, false, &opt);
            (a.tile, a.tile_gap, a.trace_copy) = (Some("3x2".into()), 2, Some(5));
            a.at = vec!["5:*.a=1".into(), "20:*.a=0".into()];
            (a.optimize, a.tight, a.io_only) = (true, tight, io_only);
            run(&a).unwrap();
            let want: Vec<&str> = if io_only {
                // only levers and lamps keep their state in the world: the repeater reads `x`
                vec!["ports r y lamp(y)", "e 0 y 0", "l 5 a 1", "e 8 y 1", "s 10 x11", "s 20 x11", "l 20 a 0", "e 25 y 0"]
            } else {
                vec!["ports r y lamp(y)", "e 0 y 0", "e 0 r 0", "l 5 a 1", "e 8 y 1", "e 8 r 1", "s 10 111", "s 20 111", "l 20 a 0", "e 23 r 0", "e 25 y 0"]
            };
            assert_eq!(lines(&opt), want, "tight {} io_only {}", tight, io_only);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Another program in a signed-off chip without routing it again: the blocks of its ROM
    /// macros are replaced by those of a netlist that differs in the ROMs' contents only (a ROM
    /// macro's size and pins follow from its shape) and the world is settled again. For
    /// experiments on a signed-off world (docs/llm_chip.md section 4.4); what the result does is
    /// for the caller to check, by its outputs. `ROM_SWAP` names a JSON file: `set` (config
    /// keys of the run), `old` and `new` (netlists), `init` (positions.json of the run), `world`
    /// (its raw .schem), `origin` (route position of the schematic's corner), `out`.
    #[test]
    #[ignore]
    fn rom_swap() {
        use crate::{celllib::CellLibrary, netlist::parse_yosys_json, placer};
        let job: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(std::env::var("ROM_SWAP").unwrap()).unwrap()).unwrap();
        let txt = |k: &str| job[k].as_str().unwrap_or_else(|| panic!("{k}")).to_string();
        let sets: Vec<String> = job["set"].as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_string()).collect();
        crate::config::install(&[], &sets).unwrap();
        let nl = |k: &str| parse_yosys_json(&std::fs::read_to_string(txt(k)).unwrap()).unwrap();
        let (old, new) = (nl("old"), nl("new"));
        let (lo, ln) = (CellLibrary::for_netlist(&old), CellLibrary::for_netlist(&new));
        let cfg = placer::PlacerConfig { cell_spacing_x: 8, cell_spacing_z: 8, ..Default::default() };
        let pl = placer::place_from_init(&old, &lo, &cfg, std::path::Path::new(&txt("init")), 0.0, &Default::default()).unwrap();
        let o: Vec<i32> = job["origin"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap() as i32).collect();
        let raw = PathBuf::from(txt("world"));
        let mc = McSim::load_unprimed(&raw).unwrap();
        let w = &mc.world;
        let (mut map, _) = mc.dump_settled((w.x_size * 16 - 8, w.y_size * 16 - 16, w.z_size * 16 - 8));
        let kind = |b: &str| b.split('[').next().unwrap().to_string();
        assert_eq!(old.cells.len(), new.cells.len());
        for (a, b) in old.cells.iter().zip(&new.cells) {
            assert_eq!((a.id, &a.name, &a.connections), (b.id, &b.name, &b.connections));
            let (da, db) = (lo.get(&a.cell_type).unwrap(), ln.get(&b.cell_type).unwrap());
            let blocks = |d: &crate::celllib::CellDef| d.blocks.iter().map(|x| (x.pos, x.block.clone())).collect::<HashMap<_, _>>();
            if a.cell_type == b.cell_type && blocks(da) == blocks(db) {
                continue;
            }
            assert_eq!((da.width, da.height, da.depth), (db.width, db.height, db.depth), "{}: the macro's size changed", a.name);
            let pin = |d: &crate::celllib::CellDef| d.ports.iter().map(|p| (p.name.clone(), (p.position.x, p.position.y, p.position.z))).collect::<std::collections::BTreeMap<_, _>>();
            assert_eq!(pin(da), pin(db), "{}: a pin moved", a.name);
            let at = pl.cell_positions[&a.id];
            let (ba, bb) = (blocks(da), blocks(db));
            let here = |p: &Pos3| Pos3::new(at.x + p.x - o[0], at.y + p.y - o[1], at.z + p.z - o[2]);
            for (p, x) in &ba {
                let have = map.get(&here(p)).map(|b| kind(b));
                assert_eq!(have, Some(kind(x)), "{} block {:?}: the world does not hold the old macro here", a.name, p);
            }
            let (mut gone, mut put, mut changed) = (0, 0, 0);
            for p in ba.keys().filter(|p| !bb.contains_key(p)) {
                map.remove(&here(p));
                gone += 1;
            }
            for (p, x) in &bb {
                match ba.get(p) {
                    Some(y) if y == x => continue,
                    Some(_) => changed += 1,
                    None => {
                        assert!(!map.contains_key(&here(p)), "{} block {:?}: a wire of the route is in the way", a.name, p);
                        put += 1;
                    }
                }
                map.insert(here(p), x.clone());
            }
            println!("ROMSWAP| {} at {:?}: {} blocks, {} removed, {} added, {} changed", a.name, at, ba.len(), gone, put, changed);
        }
        let out = PathBuf::from(txt("out"));
        let tmp = out.with_extension("raw.schem");
        crate::export::write_schem_full(&tmp, &map, &[]).unwrap();
        std::fs::copy(raw.with_extension("ports.json"), tmp.with_extension("ports.json")).unwrap();
        let (size, n, _) = settle_to_vanilla(&tmp, &out, 100_000).unwrap();
        println!("ROMSWAP| {} -> {}: {:?}, {} blocks", raw.display(), out.display(), size, n);
        assert_eq!(McSim::load_unprimed(&out).unwrap().stale_ticks(), 0);
    }
}
