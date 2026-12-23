//! `sim-world`: run a schematic as it stands in MCHPRS. No netlist and no
//! harness clock: levers are flipped at scripted ticks and port levels are
//! recorded. For structures that are not compiled designs (the vanilla clock
//! generator, tools/mc/clockgen.py) and for a signed-off design running on
//! its own clock, the way it runs in a vanilla world.

use anyhow::{bail, ensure, Context, Result};
use std::io::Write;
use std::path::PathBuf;

use crate::sim::clocked::{Backend, Engine};
use crate::sim::mc::{settle_to_vanilla, McSim};
use mchprs_world::World;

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
    /// 0/1 per port, in `ports` order). A line at T shows the state after T
    /// ticks, before the levers of tick T move. Pad lamps of the sidecar
    /// (`lamps`) are sampled too, as ports named `lamp(<port>)`: 1 = lit
    #[arg(long)]
    out: Option<PathBuf>,
}

fn num(s: &str, what: &str) -> Result<u64> {
    s.trim().parse::<u64>().with_context(|| format!("{}: '{}' is not a tick count", what, s))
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

    let mc = McSim::load_unprimed(&schem)?;
    let mut inputs = mc.input_names();
    inputs.sort();
    let mut ports = mc.output_names();
    ports.sort();
    for w in &a.watch {
        ensure!(ports.contains(w), "--watch {}: not an output of the sidecar ({})", w, ports.join(" "));
    }
    // pad lamps (export.output_lamps): what a player sees
    let mut lamps: Vec<(String, mchprs_blocks::BlockPos)> = mc.lamps.at.iter().map(|(n, &p)| (n.clone(), p)).collect();
    lamps.sort_by(|a, b| a.0.cmp(&b.0));

    // lever events, by time
    let mut events: Vec<(u64, String, bool)> = Vec::new();
    for e in &a.at {
        let (t, rest) = e.split_once(':').with_context(|| format!("--at {}: want T:name=0|1", e))?;
        let (name, v) = rest.split_once('=').with_context(|| format!("--at {}: want T:name=0|1", e))?;
        ensure!(inputs.iter().any(|n| n == name), "--at {}: no lever '{}' ({})", e, name, inputs.join(" "));
        let v = match v.trim() {
            "0" => false,
            "1" => true,
            _ => bail!("--at {}: the level is 0 or 1", e),
        };
        events.push((num(t, "--at")?, name.to_string(), v));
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
    if a.interp.is_none() {
        let n = mc.stale_ticks();
        if n > 0 {
            println!(
                "WARNING: {} components of {} do not agree with their inputs before the first tick: redpiler and the interpreted engine can differ on this world; settle it (--settle-out) or measure with --interp all",
                n,
                schem.display()
            );
        }
    }
    let mut eng = if a.interp.is_none() {
        Engine::with_torch_log(mc, measure, Vec::new())?
    } else if windows.is_empty() {
        Engine::new(mc, Backend::Redpiler)?
    } else {
        Engine::with_interp_windows(mc, windows)?
    };

    let mut out: Box<dyn Write> = match &a.out {
        Some(p) => Box::new(std::io::BufWriter::new(std::fs::File::create(p)?)),
        None => Box::new(std::io::sink()),
    };
    writeln!(out, "# sim-world {} ({} rt)", schem.display(), a.ticks)?;
    let lamp_names: Vec<String> = lamps.iter().map(|(n, _)| format!("lamp({})", n)).collect();
    writeln!(out, "ports {}", ports.iter().chain(lamp_names.iter()).cloned().collect::<Vec<_>>().join(" "))?;

    let t0 = std::time::Instant::now();
    let mut last: Vec<Option<bool>> = vec![None; a.watch.len()];
    let (mut ei, mut si) = (0usize, 0usize);
    let (mut n_events, mut n_changes) = (0u64, 0u64);
    for t in 0..=a.ticks {
        eng.advance_to(t)?;
        // the state after t ticks, before the levers of tick t move
        for (k, w) in a.watch.iter().enumerate() {
            let v = eng.read_output(w)?;
            if last[k] != Some(v) {
                if last[k].is_some() {
                    n_changes += 1;
                }
                writeln!(out, "e {} {} {}", t, w, v as u8)?;
                last[k] = Some(v);
            }
        }
        if si < samples.len() && samples[si] == t {
            si += 1;
            let mut line = String::with_capacity(ports.len());
            for p in &ports {
                line.push(if eng.read_output(p)? { '1' } else { '0' });
            }
            eng.sync();
            for (_, pos) in &lamps {
                let lit = matches!(eng.mc.world.get_block(*pos), mchprs_blocks::blocks::Block::RedstoneLamp { lit: true });
                line.push(if lit { '1' } else { '0' });
            }
            writeln!(out, "s {} {}", t, line)?;
        }
        while ei < events.len() && events[ei].0 == t {
            eng.set_input(&events[ei].1, events[ei].2)?;
            writeln!(out, "l {} {} {}", t, events[ei].1, events[ei].2 as u8)?;
            ei += 1;
            n_events += 1;
        }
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
        println!("VAN.BURN.2 not measured (no interpreted ticks, and redpiler cannot log this world's torches)");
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

    /// Another program in a signed-off chip without routing it again: the blocks of its ROM
    /// macros are replaced by those of a netlist that differs in the ROMs' contents only (a ROM
    /// macro's size and pins follow from its shape) and the world is settled again. For
    /// experiments on a signed-off world (docs/llm_chip.md section 4.3); what the result does is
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
