//! `world-serve`: an MCHPRS world behind a line protocol on stdin / stdout.
//!
//! The command interpreter of the data-pack self-test (tools/mc/mcfn.py,
//! docs/mc_selftest.md) keeps the game side (functions, scores, storage, the
//! schedule, loaded chunks) and asks this process for everything that touches
//! blocks. One request per line, one answer line per request (`ok ...` or
//! `err ...`; `dump` sends its block lines first). Positions are Minecraft
//! world coordinates; the box given to `new` is mapped into a `TestWorld`.
//!
//!   new X0 Y0 Z0 X1 Y1 Z1      an empty world covering the box (inclusive)
//!   template FILE X Y Z        a structure template (.nbt) with its minimum corner at X Y Z,
//!                              every block of the file written (air too), no block updates
//!   schem FILE X Y Z           a Sponge schematic the same way
//!   put X Y Z STATE            one block, no updates
//!   setblock X Y Z STATE [strict] [lag]
//!                              a block placed by a command: nothing if the state is the same;
//!                              else the block is set and, unless `strict`, the six neighbours
//!                              get a block update in the order west, east, down, up, north,
//!                              south (minecraft.wiki/w/Block_update, "placed with a command")
//!   use X Y Z [lag]            a player's click (`mchprs_redstone::on_use`: a lever also
//!                              updates the blocks around the block it stands on)
//!   get X Y Z                  the block state, properties sorted
//!   dump X0 Y0 Z0 X1 Y1 Z1     `b X Y Z STATE` per non-air block of the box, then `ok N`
//!   tick N                     N redstone ticks (2 game ticks each)
//!   pending                    scheduled ticks waiting
//!   burn                       torch turn-offs, most per torch in 30 rt, burnouts (VAN.BURN.2)
//!   quit
//!
//! `lag`: the ticks the change schedules run one redstone tick later. A
//! command of a scheduled function runs before the block ticks of its game
//! tick (minecraft.wiki/w/Tick, game process), so a repeater it triggers
//! fires two game ticks later, in the block-tick phase of that later tick;
//! the MCHPRS tick that follows the change in the same game tick would
//! otherwise run it at once.

use anyhow::{bail, ensure, Context, Result};
use mchprs_blocks::block_entities::BlockEntity;
use mchprs_blocks::blocks::Block;
use mchprs_blocks::BlockPos;
use mchprs_world::World;
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};

use crate::sim::mc::{has_pending, new_world, parse_block_string, McSim};

#[derive(clap::Args)]
pub struct ServeArgs {
    /// Echo every request and answer on stderr
    #[arg(long)]
    trace: bool,
}

struct Srv {
    mc: Option<McSim>,
    /// world position = Minecraft position - off
    off: (i32, i32, i32),
    lo: (i32, i32, i32),
    hi: (i32, i32, i32),
}

fn int(s: Option<&str>, what: &str) -> Result<i32> {
    let s = s.with_context(|| format!("missing {}", what))?;
    s.parse::<i32>().with_context(|| format!("{}: '{}' is not an integer", what, s))
}

fn xyz<'a>(it: &mut impl Iterator<Item = &'a str>) -> Result<(i32, i32, i32)> {
    Ok((int(it.next(), "x")?, int(it.next(), "y")?, int(it.next(), "z")?))
}

/// `name[k=v,...]` with the properties sorted by key.
pub fn state_string(b: Block) -> String {
    let mut props: Vec<(&str, String)> = b.properties().into_iter().collect();
    if props.is_empty() {
        return b.get_name().to_string();
    }
    props.sort();
    let kv: Vec<String> = props.iter().map(|(k, v)| format!("{}={}", k, v)).collect();
    format!("{}[{}]", b.get_name(), kv.join(","))
}

/// One block of a structure template: position in the file, block, comparator output.
type TBlock = ((i32, i32, i32), Block, Option<u8>);

/// A structure template as `/place template` reads it: gzip NBT with `size`,
/// `palette` and `blocks`. Palette entries are `Name` / `Properties` (the
/// Minecraft Wiki's format) or `id` / `properties` (the files inside the 26.4
/// jar, tools/mc/README.md).
fn read_template(path: &str) -> Result<Vec<TBlock>> {
    use fastnbt::Value;
    let raw = std::fs::read(path).with_context(|| format!("cannot read {}", path))?;
    let mut data = Vec::new();
    if raw.starts_with(&[0x1f, 0x8b]) {
        flate2::read::GzDecoder::new(&raw[..]).read_to_end(&mut data)?;
    } else {
        data = raw;
    }
    let root: Value = fastnbt::from_bytes(&data).with_context(|| format!("{}: not NBT", path))?;
    let Value::Compound(root) = root else { bail!("{}: the root is not a compound", path) };
    let Some(Value::List(pal)) = root.get("palette") else { bail!("{}: no palette", path) };
    let mut palette: Vec<Block> = Vec::with_capacity(pal.len());
    for e in pal {
        let Value::Compound(e) = e else { bail!("{}: palette entry is not a compound", path) };
        let name = match e.get("Name").or(e.get("id")) {
            Some(Value::String(s)) => s.clone(),
            _ => bail!("{}: palette entry without Name / id", path),
        };
        let mut s = name.clone();
        if let Some(Value::Compound(p)) = e.get("Properties").or(e.get("properties")) {
            let mut kv: Vec<String> = Vec::new();
            for (k, v) in p {
                let Value::String(v) = v else { bail!("{}: property {} of {} is not a string", path, k, name) };
                kv.push(format!("{}={}", k, v));
            }
            kv.sort();
            s = format!("{}[{}]", name, kv.join(","));
        }
        palette.push(parse_block_string(&s).with_context(|| format!("{}: unknown block {}", path, s))?);
    }
    let Some(Value::List(blocks)) = root.get("blocks") else { bail!("{}: no blocks", path) };
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks {
        let Value::Compound(b) = b else { bail!("{}: block is not a compound", path) };
        let Some(Value::Int(state)) = b.get("state") else { bail!("{}: block without state", path) };
        let pos: Vec<i32> = match b.get("pos") {
            Some(Value::List(p)) => p.iter().filter_map(|v| if let Value::Int(i) = v { Some(*i) } else { None }).collect(),
            Some(Value::IntArray(a)) => a.iter().copied().collect(),
            _ => Vec::new(),
        };
        ensure!(pos.len() == 3, "{}: block without pos", path);
        let block = *palette.get(*state as usize).with_context(|| format!("{}: state {} outside the palette", path, state))?;
        let mut cmp = None;
        if let Some(Value::Compound(n)) = b.get("nbt") {
            if let Some(v) = n.get("OutputSignal") {
                cmp = Some(match v {
                    Value::Int(i) => *i as u8,
                    Value::Byte(i) => *i as u8,
                    Value::Short(i) => *i as u8,
                    _ => bail!("{}: OutputSignal is not a number", path),
                });
            }
        }
        out.push(((pos[0], pos[1], pos[2]), block, cmp));
    }
    Ok(out)
}

impl Srv {
    fn mc(&mut self) -> Result<&mut McSim> {
        self.mc.as_mut().context("no world yet: send `new` first")
    }

    fn inside(&self, p: (i32, i32, i32)) -> bool {
        (self.lo.0..=self.hi.0).contains(&p.0) && (self.lo.1..=self.hi.1).contains(&p.1) && (self.lo.2..=self.hi.2).contains(&p.2)
    }

    fn pos(&self, p: (i32, i32, i32)) -> Result<BlockPos> {
        ensure!(self.mc.is_some(), "no world yet: send `new` first");
        ensure!(self.inside(p), "{} {} {} is outside the world box", p.0, p.1, p.2);
        Ok(BlockPos::new(p.0 - self.off.0, p.1 - self.off.1, p.2 - self.off.2))
    }

    /// Write one block as a paste does: no update, comparator output kept.
    fn put(&mut self, p: (i32, i32, i32), block: Block, cmp: Option<u8>) -> Result<bool> {
        let pos = self.pos(p)?;
        let w = &mut self.mc()?.world;
        let changed = w.set_block(pos, block);
        match (block, cmp) {
            (Block::Comparator(_), Some(o)) => w.set_block_entity(pos, BlockEntity::Comparator { output_strength: o }),
            (Block::Comparator(_), None) => {}
            _ => w.delete_block_entity(pos),
        }
        Ok(changed)
    }

    /// One more redstone tick for the ticks scheduled since `n0`.
    fn lag(&mut self, n0: usize) {
        if let Some(mc) = self.mc.as_mut() {
            for e in mc.world.to_be_ticked.iter_mut().skip(n0) {
                e.ticks_left += 1;
            }
        }
    }

    fn handle(&mut self, line: &str, out: &mut impl Write) -> Result<String> {
        let mut it = line.split_whitespace();
        let cmd = it.next().unwrap_or("");
        match cmd {
            "new" => {
                let lo = xyz(&mut it)?;
                let hi = xyz(&mut it)?;
                ensure!(lo.0 <= hi.0 && lo.1 <= hi.1 && lo.2 <= hi.2, "empty box");
                // chunk-aligned in x and z, one chunk of margin on every side
                let off = (lo.0.div_euclid(16) * 16 - 16, lo.1 - 16, lo.2.div_euclid(16) * 16 - 16);
                let cx = (hi.0 - off.0) / 16 + 2;
                let cy = (hi.1 - off.1) / 16 + 2;
                let cz = (hi.2 - off.2) / 16 + 2;
                let world = new_world(cx, cy, cz);
                self.mc = Some(McSim {
                    world,
                    inputs: HashMap::new(),
                    outputs: HashMap::new(),
                    clock_pins: Vec::new(),
                    consts: HashMap::new(),
                    lamps: Default::default(),
                    now: 0,
                    burn: Default::default(),
                });
                (self.off, self.lo, self.hi) = (off, lo, hi);
                Ok(format!("{} {} {}", cx, cy, cz))
            }
            "template" | "schem" => {
                let file = it.next().context("missing file")?;
                let at = xyz(&mut it)?;
                let (mut n, mut solid) = (0usize, 0usize);
                if cmd == "template" {
                    for (p, block, cmp) in read_template(file)? {
                        self.put((at.0 + p.0, at.1 + p.1, at.2 + p.2), block, cmp)?;
                        n += 1;
                        solid += !matches!(block, Block::Air {}) as usize;
                    }
                } else {
                    let cb = mchprs_schematic::load_schematic(std::path::Path::new(file)).with_context(|| format!("failed to load {}", file))?;
                    let (sx, sy, sz) = (cb.size_x as i32, cb.size_y as i32, cb.size_z as i32);
                    let lo = self.pos(at)?;
                    self.pos((at.0 + sx - 1, at.1 + sy - 1, at.2 + sz - 1))?;
                    let paste_at = BlockPos::new(lo.x + cb.offset_x, lo.y + cb.offset_y, lo.z + cb.offset_z);
                    let w = &mut self.mc()?.world;
                    mchprs_schematic::paste_clipboard(w, &cb, paste_at, false);
                    n = (sx * sy * sz) as usize;
                    for y in 0..sy {
                        for z in 0..sz {
                            for x in 0..sx {
                                solid += !matches!(w.get_block(BlockPos::new(lo.x + x, lo.y + y, lo.z + z)), Block::Air {}) as usize;
                            }
                        }
                    }
                }
                Ok(format!("{} {}", n, solid))
            }
            "put" | "setblock" => {
                let p = xyz(&mut it)?;
                let state = it.next().context("missing block state")?;
                let block = parse_block_string(state).with_context(|| format!("unknown block {}", state))?;
                let flags: Vec<&str> = it.collect();
                if cmd == "put" {
                    return Ok((self.put(p, block, None)? as u8).to_string());
                }
                let pos = self.pos(p)?;
                let w = &mut self.mc()?.world;
                if w.get_block(pos) == block {
                    // "Trying to replace a block with an identical copy": the command fails
                    return Ok("0".into());
                }
                let n0 = w.to_be_ticked.len();
                mchprs_redstone::set_block(w, pos, block);
                if !matches!(block, Block::Comparator(_)) {
                    w.delete_block_entity(pos);
                }
                if !flags.contains(&"strict") {
                    // the block adapts itself, then the six neighbours are updated
                    mchprs_redstone::update(w.get_block(pos), w, pos);
                    mchprs_redstone::update_neighbors_at(w, pos);
                }
                if flags.contains(&"lag") {
                    self.lag(n0);
                }
                Ok("1".into())
            }
            "use" => {
                let pos = self.pos(xyz(&mut it)?)?;
                let lag = it.next() == Some("lag");
                let w = &mut self.mc()?.world;
                let n0 = w.to_be_ticked.len();
                let b = w.get_block(pos);
                let used = mchprs_redstone::on_use(b, w, pos);
                if lag {
                    self.lag(n0);
                }
                Ok((used as u8).to_string())
            }
            "get" => {
                let pos = self.pos(xyz(&mut it)?)?;
                Ok(state_string(self.mc()?.world.get_block(pos)))
            }
            "dump" => {
                let lo = xyz(&mut it)?;
                let hi = xyz(&mut it)?;
                self.pos(lo)?;
                self.pos(hi)?;
                let off = self.off;
                let w = &self.mc()?.world;
                let mut n = 0usize;
                for y in lo.1..=hi.1 {
                    for z in lo.2..=hi.2 {
                        for x in lo.0..=hi.0 {
                            let pos = BlockPos::new(x - off.0, y - off.1, z - off.2);
                            let b = w.get_block(pos);
                            if matches!(b, Block::Air {}) {
                                continue;
                            }
                            let cmp = match (b, w.get_block_entity(pos)) {
                                (Block::Comparator(_), Some(BlockEntity::Comparator { output_strength })) => format!(" {}", output_strength),
                                _ => String::new(),
                            };
                            writeln!(out, "b {} {} {} {}{}", x, y, z, state_string(b), cmp)?;
                            n += 1;
                        }
                    }
                }
                Ok(n.to_string())
            }
            "tick" => {
                let n = int(it.next(), "tick count")?;
                let mc = self.mc()?;
                for _ in 0..n {
                    mc.tick();
                }
                Ok(format!("{} {}", mc.now, mc.world.to_be_ticked.len()))
            }
            "pending" => {
                let mc = self.mc()?;
                Ok(format!("{} {}", mc.world.to_be_ticked.len(), has_pending(&mc.world) as u8))
            }
            "burn" => {
                let b = &self.mc()?.burn;
                Ok(format!("{} {} {}", b.offs, b.max_in_window, b.burnouts))
            }
            "" => bail!("empty request"),
            other => bail!("unknown request '{}'", other),
        }
    }
}

pub fn run(a: &ServeArgs) -> Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::new(stdout.lock());
    let mut srv = Srv { mc: None, off: (0, 0, 0), lo: (0, 0, 0), hi: (-1, -1, -1) };
    for line in stdin.lock().lines() {
        let line = line?;
        let line = line.trim();
        if line == "quit" {
            break;
        }
        let answer = match srv.handle(line, &mut out) {
            Ok(s) => format!("ok {}", s),
            Err(e) => format!("err {:#}", e).replace('\n', " "),
        };
        if a.trace {
            eprintln!("> {}\n< {}", line, answer);
        }
        writeln!(out, "{}", answer)?;
        out.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(srv: &mut Srv, line: &str) -> String {
        let mut sink = Vec::new();
        match srv.handle(line, &mut sink) {
            Ok(s) => format!("ok {}", s),
            Err(e) => format!("err {:#}", e),
        }
    }

    /// lever -> dust -> repeater (1 rt) -> dust, at negative coordinates. A
    /// command's setblock reaches the dust beside the lever like a click
    /// does; with `lag` the repeater answers one redstone tick later; the
    /// same state again changes nothing; `strict` updates nothing.
    #[test]
    fn setblock_drives_a_wire_like_a_click() {
        let wire = "minecraft:redstone_wire[east=side,north=side,power=0,south=side,west=side]";
        let lever = |on: bool| format!("minecraft:lever[face=floor,facing=north,powered={}]", on);
        let build = |srv: &mut Srv| {
            assert!(ask(srv, "new -40 -60 -40 -30 -55 -30").starts_with("ok"));
            for x in -38..=-34 {
                assert_eq!(ask(srv, &format!("put {} -59 -35 minecraft:stone", x)), "ok 1");
            }
            assert_eq!(ask(srv, &format!("put -38 -58 -35 {}", lever(false))), "ok 1");
            assert_eq!(ask(srv, &format!("put -37 -58 -35 {}", wire)), "ok 1");
            assert_eq!(ask(srv, "put -36 -58 -35 minecraft:repeater[delay=1,facing=west,locked=false,powered=false]"), "ok 1");
            assert_eq!(ask(srv, &format!("put -35 -58 -35 {}", wire)), "ok 1");
        };
        let power = |srv: &mut Srv, x: i32| -> String {
            let s = ask(srv, &format!("get {} -58 -35", x));
            s.split("power=").nth(1).unwrap().split(',').next().unwrap().to_string()
        };
        for (how, lag) in [("setblock", false), ("setblock", true), ("use", false)] {
            let mut srv = Srv { mc: None, off: (0, 0, 0), lo: (0, 0, 0), hi: (-1, -1, -1) };
            build(&mut srv);
            let on = match how {
                "setblock" => format!("setblock -38 -58 -35 {}{}", lever(true), if lag { " lag" } else { "" }),
                _ => "use -38 -58 -35".to_string(),
            };
            assert_eq!(ask(&mut srv, &on), "ok 1", "{}", how);
            assert_eq!(power(&mut srv, -37), "15", "{}: the dust beside the lever", how);
            assert_eq!(power(&mut srv, -35), "0");
            ask(&mut srv, "tick 1");
            assert_eq!(power(&mut srv, -35), if lag { "0" } else { "15" }, "{} lag {}", how, lag);
            ask(&mut srv, "tick 1");
            assert_eq!(power(&mut srv, -35), "15");
            if how == "setblock" {
                assert_eq!(ask(&mut srv, &format!("setblock -38 -58 -35 {}", lever(true))), "ok 0", "identical state");
                assert_eq!(ask(&mut srv, &format!("setblock -38 -58 -35 {} strict", lever(false))), "ok 1");
                assert_eq!(power(&mut srv, -37), "15", "strict: no update");
            }
        }
        let mut srv = Srv { mc: None, off: (0, 0, 0), lo: (0, 0, 0), hi: (-1, -1, -1) };
        build(&mut srv);
        assert!(ask(&mut srv, "get 0 0 0").starts_with("err"), "outside the box");
    }
}
