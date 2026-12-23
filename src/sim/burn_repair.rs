//! Measured-burnout repair (VAN.BURN.2; docs/vanilla_compat.md section 3.2).
//!
//! A torch burns out when its input toggles too fast for too long: 8
//! turn-offs within 30 rt. In a clocked design that is a glitch train: a
//! ripple-carry chain re-evaluating stage by stage sends pulses 1-3 rt wide,
//! one carry-stage delay apart, down the nets behind it for as long as the
//! carry ripples. SHA-256 on gpl seed 2 has two torches (in two cells of one
//! adder) that reach 8 in one of 297 cycles; every other seed stops at 7.
//! `TorchMonitor` finds them; MCHPRS itself has no burnout, so the function
//! checks cannot.
//!
//! A redstone repeater is a glitch filter. At delay D it answers an input
//! change D rt later and ignores the input while that answer is pending
//! (MCHPRS `crates/redstone/src/repeater.rs`: `on_neighbor_updated` schedules
//! a tick only when none is pending; `tick` turns the repeater on whatever the
//! input is by then and, if it is off again, schedules the turn-off D later;
//! Minecraft Wiki, Redstone Repeater: a pulse shorter than the delay is
//! lengthened to the delay). Its output is therefore on for >= D rt and off
//! for >= D rt at a time: at most one rise per 2D rt. Behind a 2-input cell
//! the merge of two filtered pins still rises at most once per D + 1 rt (a
//! rise needs both low, and the pin that rose stays high for D). With D = 4
//! that is at most one turn-off per 5 rt, 7 in any 30-rt window (the 8th
//! would be 35 rt after the first); a 1-input torch gets at most 4. That
//! covers NOT/AND/NAND/OR/NOR cells. Behind a non-monotone function of the
//! pins (XOR, a MUX select) two filtered pins can still give one turn-off
//! per D rt, so there the filter helps but proves nothing: the repaired
//! design is always measured again.
//!
//! The repair, for each torch the measurement saw burn: every data pin of its
//! cell with a path to that torch (the cell's own graph,
//! `burnout::cell_sets`) gets a filter on its routed branch. The nearest
//! repeater upstream of the pin is set to delay 4; a branch without one gets
//! a new repeater on a cell where the router's own rules allow one (`site`),
//! nearest the pin; failing that, the branch it starts on, up to the driver.
//! Clock nets and analog nets are never touched. Nothing moves: one block
//! state changes, or one dust block becomes a repeater.
//!
//! Timing: through a filter a change arrives D rt later at the earliest
//! (hold: more slack than before) and 2D - 1 rt later at the latest (the last
//! glitch before the final edge is stretched to D rt and only then answered).
//! The sign-off STA takes the late figure (`clocked::net_cell_arrivals_late`),
//! hold the early one. The caller exports, checks (DRC, LVS) and signs off
//! the edited design from scratch, and measures the same cycles again: the
//! measurement decides, not the bound above.

use super::burnout::{cell_sets, CellSets};
use crate::celllib::{CellDef, CellLibrary, Direction, PortDirection, Pos3};
use crate::netlist::{Cell, NetId, Netlist};
use crate::placer::Placement;
use crate::router::{RepeaterPlacement, RoutingResult};
use anyhow::{bail, Result};
use std::collections::{HashMap, HashSet};

/// Delay of a filter repeater: the longest a repeater has.
pub const FILTER_RT: u8 = 4;

/// VAN.BURN.2 found burnouts. The sign-off error; the repair loop
/// (`clocked_cmds::signoff_rounds`) takes it back out of the error chain.
#[derive(Debug, Clone)]
pub struct BurnRetry {
    /// torches that reached the vanilla limit: route position, most turn-offs in 30 rt
    pub torches: Vec<(Pos3, usize)>,
    pub burnouts: u64,
    /// the cycle windows [start, end) this run measured
    pub windows: Vec<(u64, u64)>,
}

impl std::fmt::Display for BurnRetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SIGN-OFF FAIL: VAN.BURN.2: {} torch turn-offs would burn out in vanilla", self.burnouts)
    }
}

impl std::error::Error for BurnRetry {}

/// One filter: the pin it protects and the repeater that does it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub cell: u32,
    pub pin: String,
    pub net: NetId,
    pub at: Pos3,
    /// the repeater's delay before; 0 = the repeater is new
    pub was: u8,
}

/// The routed tree of one net.
struct Tree<'a> {
    wires: Vec<&'a [Pos3]>,
    /// every (wire, index) a cell appears at
    at: HashMap<Pos3, Vec<(usize, usize)>>,
}

impl<'a> Tree<'a> {
    fn new(rt: &'a RoutingResult, net: NetId) -> Self {
        let wires: Vec<&[Pos3]> = rt.wires.iter().filter(|w| w.net_id == net).map(|w| w.path.as_slice()).collect();
        let mut at: HashMap<Pos3, Vec<(usize, usize)>> = HashMap::new();
        for (w, p) in wires.iter().enumerate() {
            for (i, c) in p.iter().enumerate() {
                at.entry(*c).or_default().push((w, i));
            }
        }
        Self { wires, at }
    }

    /// The cells the signal reaches only through cell `j` of wire `w`: the
    /// rest of that wire and every branch that starts there, transitively.
    fn downstream(&self, w: usize, j: usize) -> HashSet<Pos3> {
        let mut d: HashSet<Pos3> = self.wires[w][j + 1..].iter().copied().collect();
        let mut done = vec![false; self.wires.len()];
        done[w] = true;
        loop {
            let mut grew = false;
            for (k, p) in self.wires.iter().enumerate() {
                if !done[k] && p.first().map_or(false, |c| d.contains(c)) {
                    d.extend(p.iter().copied());
                    done[k] = true;
                    grew = true;
                }
            }
            if !grew {
                return d;
            }
        }
    }

    /// Whether cell `j` of wire `w` may become a repeater, by the router's
    /// rules for a planned one: a flat straight-through cell (a repeater
    /// conducts straight through only), on no other branch (it would cut
    /// that branch off), and with no cell behind it conduction-adjacent
    /// (cardinal, |dy| <= 1) to a cell of the net before or beside it (the
    /// repeater-bypass and cross-stage rules: such a contact feeds the
    /// output back to the input and latches the net).
    fn site(&self, w: usize, j: usize, reps: &HashMap<Pos3, usize>) -> bool {
        let p = self.wires[w];
        if j == 0 || j + 1 >= p.len() {
            return false;
        }
        let (a, c, b) = (p[j - 1], p[j], p[j + 1]);
        let flat = a.y == c.y && b.y == c.y && (c.x - a.x, c.z - a.z) == (b.x - c.x, b.z - c.z);
        if !flat || self.at[&c].len() != 1 || reps.contains_key(&c) {
            return false;
        }
        let d = self.downstream(w, j);
        !d.iter().any(|q| {
            [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dz)| {
                (-1..=1).any(|dy| {
                    let n = Pos3::new(q.x + dx, q.y + dy, q.z + dz);
                    n != c && !d.contains(&n) && self.at.contains_key(&n)
                })
            })
        })
    }
}

enum Fix {
    /// index into `RoutingResult::repeaters`
    Raise(usize),
    /// the nearest repeater upstream is at the filter delay as it stands: a filter of an earlier
    /// round, or a repeater hold padding raised that far (`RoutingResult::pads`). Nothing would change.
    Already,
    New(RepeaterPlacement),
    /// no repeater between the driver and the pin, and no cell that may hold one
    Nowhere,
}

/// The filter for the branch of `net` that ends at `sink`.
fn pick(rt: &RoutingResult, reps: &HashMap<Pos3, usize>, net: NetId, sink: Pos3) -> Result<Fix> {
    let t = Tree::new(rt, net);
    let start = t.at.get(&sink).and_then(|v| v.iter().find(|(w, i)| *i + 1 == t.wires[*w].len()).or(v.first()));
    let Some(&(mut w, mut i)) = start else { bail!("net {} has no routed branch to {:?}", net, sink) };
    let mut seen = vec![false; t.wires.len()];
    loop {
        seen[w] = true;
        let p = t.wires[w];
        // upstream of cell i on this wire, nearest first: a repeater that is there, else a place for one
        if let Some(j) = (1..i).rev().find(|&j| reps.contains_key(&p[j])) {
            let k = reps[&p[j]];
            return Ok(if rt.repeaters[k].delay >= FILTER_RT { Fix::Already } else { Fix::Raise(k) });
        }
        if let Some(j) = (1..i).rev().find(|&j| t.site(w, j, reps)) {
            // facing = the input side, opposite to the direction of travel
            let (dx, dz) = (p[j].x - p[j - 1].x, p[j].z - p[j - 1].z);
            let facing = if dx > 0 {
                Direction::West
            } else if dx < 0 {
                Direction::East
            } else if dz > 0 {
                Direction::North
            } else {
                Direction::South
            };
            return Ok(Fix::New(RepeaterPlacement { pos: p[j], facing, delay: FILTER_RT }));
        }
        // the branch this one starts on
        match t.at[&p[0]].iter().find(|&&(w2, i2)| !seen[w2] && i2 > 0) {
            Some(&(w2, i2)) => (w, i) = (w2, i2),
            None => return Ok(Fix::Nowhere),
        }
    }
}

/// The cell with a torch block at route position `p`: the cell, its
/// definition and its origin.
fn torch_cell<'a>(nl: &'a Netlist, lib: &'a CellLibrary, pl: &Placement, p: Pos3) -> Option<(&'a Cell, &'a CellDef, Pos3)> {
    nl.cells.iter().find_map(|c| {
        let def = lib.get(&c.cell_type)?;
        let o = *pl.cell_positions.get(&c.id)?;
        let r = Pos3::new(p.x - o.x, p.y - o.y, p.z - o.z);
        if r.x < 0 || r.z < 0 || r.x >= def.width || r.z >= def.depth {
            return None;
        }
        def.blocks.iter().any(|b| b.pos == r && b.block.contains("torch")).then_some((c, def, o))
    })
}

/// The torches of a measurement that reached `burnout::HOT_OFFS` turn-offs (`sim-world --hot-out`),
/// by position in the schematic, most turn-offs first.
pub fn write_torches(f: &std::path::Path, schem: &std::path::Path, mon: &super::burnout::TorchMonitor) -> Result<()> {
    let o = super::mc::PASTE_ORIGIN;
    let mut v: Vec<[i64; 4]> =
        mon.hot.iter().map(|(p, h)| [(p.0 - o.0) as i64, (p.1 - o.1) as i64, (p.2 - o.2) as i64, h.0 as i64]).collect();
    v.sort_by_key(|t| (-t[3], t[0], t[1], t[2]));
    let j = serde_json::json!({"schem": schem.display().to_string(), "torches": v});
    std::fs::write(f, serde_json::to_string(&j)? + "\n")?;
    println!("hot torches: {} written to {}", v.len(), f.display());
    Ok(())
}

/// `signoff.burn_torches`: the union of the lists in `spec` (files of `write_torches`, comma
/// separated; `FILE@N` takes the torches with N turn-offs or more, default all), as route
/// positions with their turn-offs. `origin`: route position of the schematic's corner.
pub fn read_torches(spec: &str, origin: Pos3) -> Result<Vec<(Pos3, usize)>> {
    use anyhow::Context;
    let mut all: std::collections::BTreeMap<(i32, i32, i32), usize> = Default::default();
    for part in spec.split(',').map(str::trim) {
        let (f, min) = match part.rsplit_once('@') {
            Some((f, n)) => (f, n.parse().with_context(|| format!("signoff.burn_torches '{}': want FILE or FILE@N", part))?),
            None => (part, 0u64),
        };
        let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(f).with_context(|| format!("signoff.burn_torches: {}", f))?)?;
        for t in j["torches"].as_array().with_context(|| format!("{}: no `torches` list", f))? {
            let v: Vec<i64> = t.as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default();
            anyhow::ensure!(v.len() == 4, "{}: '{}' is not [x, y, z, turn-offs]", f, t);
            if v[3] as u64 >= min {
                let e = all.entry((v[0] as i32 + origin.x, v[1] as i32 + origin.y, v[2] as i32 + origin.z)).or_insert(0);
                *e = (*e).max(v[3] as usize);
            }
        }
    }
    Ok(all.into_iter().map(|(p, n)| (Pos3::new(p.0, p.1, p.2), n)).collect())
}

/// Filter the data pins that feed each of `torches` (route positions of
/// torches that burn, with their turn-off count). Returns the filters added;
/// an error when a torch cannot be treated or nothing new could be done
/// (every pin already filtered, or no place for a repeater).
pub fn apply(
    nl: &Netlist,
    lib: &CellLibrary,
    pl: &Placement,
    rt: &mut RoutingResult,
    torches: &[(Pos3, usize)],
) -> Result<Vec<Filter>> {
    let mut pins: Vec<Pin> = Vec::new();
    let mut d = DataPins::new(nl, lib, pl, rt);
    for &(p, _) in torches {
        for pin in d.of(p)? {
            if !pins.contains(&pin) {
                pins.push(pin);
            }
        }
    }
    let mut reps = positions(rt);
    let mut out = Vec::new();
    let mut nowhere = 0;
    for pin in pins {
        match filter_pin(rt, &mut reps, pin)? {
            Added::Filter(f) => out.push(f),
            // no fix: a round whose world is the one that just burned would only repeat the sign-off
            Added::Already => {}
            Added::Nowhere => nowhere += 1,
        }
    }
    if out.is_empty() {
        bail!(
            "no new filter: every pin into the burning torches is filtered already{}",
            if nowhere > 0 { format!(", or has no repeater and no cell that may hold one ({} pins)", nowhere) } else { String::new() }
        );
    }
    Ok(out)
}

/// A data pin: cell, port, net, routed pin position.
type Pin = (u32, String, NetId, Pos3);

fn positions(rt: &RoutingResult) -> HashMap<Pos3, usize> {
    rt.repeaters.iter().enumerate().map(|(i, r)| (r.pos, i)).collect()
}

/// The data pins behind a torch, for one design.
struct DataPins<'a> {
    nl: &'a Netlist,
    lib: &'a CellLibrary,
    pl: &'a Placement,
    clocks: HashSet<NetId>,
    analog: HashSet<NetId>,
    sets: HashMap<&'a str, CellSets>,
}

impl<'a> DataPins<'a> {
    fn new(nl: &'a Netlist, lib: &'a CellLibrary, pl: &'a Placement, rt: &RoutingResult) -> Self {
        // a clock is glitch-free and its repeaters are the clock schedule; an analog net has no repeaters by contract
        let clocks = nl
            .cells
            .iter()
            .filter(|c| lib.is_seq(&c.cell_type))
            .filter_map(|c| c.connections.get("C").and_then(|v| v.first()).copied())
            .collect();
        let analog = rt.analog.iter().map(|a| a.net).chain(nl.analog_nets.keys().copied()).collect();
        Self { nl, lib, pl, clocks, analog, sets: HashMap::new() }
    }

    /// Every data pin of the torch's cell with a path to the torch at route position `p`.
    fn of(&mut self, p: Pos3) -> Result<Vec<Pin>> {
        let Some((c, def, o)) = torch_cell(self.nl, self.lib, self.pl, p) else { bail!("the torch at {:?} is in no cell", p) };
        if self.lib.macros.contains_key(&c.cell_type) {
            bail!("the torch at {:?} is inside macro {} (cell {})", p, c.cell_type, c.id);
        }
        let cs = self.sets.entry(c.cell_type.as_str()).or_insert_with(|| cell_sets(def));
        let rel = Pos3::new(p.x - o.x, p.y - o.y, p.z - o.z);
        let Some(ti) = cs.torches.iter().position(|t| *t == rel) else { bail!("cell {}: no torch at {:?}", c.id, rel) };
        let mut pins = Vec::new();
        for port in def.ports.iter().filter(|q| q.direction == PortDirection::Input) {
            if !cs.to_torch.get(&port.name).map_or(false, |v| !v[ti].is_empty()) {
                continue;
            }
            let Some(&net) = c.connections.get(&port.name).and_then(|v| v.first()) else { continue };
            if self.clocks.contains(&net) || self.analog.contains(&net) {
                continue;
            }
            pins.push((c.id, port.name.clone(), net, o + port.position));
        }
        if pins.is_empty() {
            bail!("cell {} {}: no data pin has a path to the torch at {:?}", c.id, c.cell_type, rel);
        }
        Ok(pins)
    }
}

enum Added {
    Filter(Filter),
    Already,
    Nowhere,
}

fn filter_pin(rt: &mut RoutingResult, reps: &mut HashMap<Pos3, usize>, (cell, pin, net, sink): Pin) -> Result<Added> {
    Ok(match pick(rt, reps, net, sink)? {
        Fix::Raise(i) => {
            let at = rt.repeaters[i].pos;
            if !rt.filters.insert(at) {
                return Ok(Added::Already);
            }
            let was = rt.repeaters[i].delay;
            rt.repeaters[i].delay = was.max(FILTER_RT);
            Added::Filter(Filter { cell, pin, net, at, was })
        }
        Fix::New(r) => {
            let at = r.pos;
            reps.insert(at, rt.repeaters.len());
            rt.filters.insert(at);
            rt.repeaters.push(r);
            rt.stats.total_repeaters += 1;
            Added::Filter(Filter { cell, pin, net, at, was: 0 })
        }
        Fix::Already => Added::Already,
        Fix::Nowhere => Added::Nowhere,
    })
}

/// Take back the filter added last.
fn undo(rt: &mut RoutingResult, reps: &mut HashMap<Pos3, usize>, f: &Filter) {
    rt.filters.remove(&f.at);
    if f.was == 0 {
        let r = rt.repeaters.pop().expect("the repeater added last");
        assert_eq!(r.pos, f.at);
        reps.remove(&f.at);
        rt.stats.total_repeaters -= 1;
    } else {
        rt.repeaters[reps[&f.at]].delay = f.was;
    }
}

/// What `apply_within` did for one torch.
#[derive(Debug, Clone)]
pub struct Judged {
    pub torch: Pos3,
    /// most turn-offs in 30 rt of the measurement it comes from
    pub offs: usize,
    /// its data pins, `cell.pin(net)`
    pub pins: String,
    /// slack of the slowest register path through those pins against the design's slowest one,
    /// before any filter (None: no register path runs through them)
    pub slack: Option<i32>,
    /// the longest chain of listed pins on one path through this one, itself included: the filters
    /// that would sit in series if every listed torch got one
    pub series: usize,
    pub fate: Fate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    Filtered,
    /// the repeater before every one of its pins is a filter already
    Already,
    /// a filter would break the budget: none was added
    NoRoom,
    /// no data pin, or no place for a repeater
    NoFilter,
}

/// `apply` under a budget: the torches at the vanilla limit first, then the others from the most
/// slack to the least, each gets its filters if `fits` still holds with them and none otherwise.
pub fn apply_within(
    nl: &Netlist,
    lib: &CellLibrary,
    pl: &Placement,
    rt: &mut RoutingResult,
    torches: &[(Pos3, usize)],
    mut fits: impl FnMut(&RoutingResult) -> bool,
) -> Result<(Vec<Filter>, Vec<Judged>)> {
    let g = super::timing::Graph::build(nl, lib, pl, rt);
    let slack = g.eval(0).2;
    let mut d = DataPins::new(nl, lib, pl, rt);
    let mut todo: Vec<(Judged, Vec<Pin>)> = Vec::new();
    for &(torch, offs) in torches {
        let pins = d.of(torch).unwrap_or_default();
        let desc = pins.iter().map(|p| format!("{}.{}({})", p.0, p.1, p.2)).collect::<Vec<_>>().join(" ");
        let s = pins.iter().filter_map(|p| slack.get(&(p.2, p.3)).map(|v| v.0)).min();
        todo.push((Judged { torch, offs, pins: desc, slack: s, series: 0, fate: Fate::NoFilter }, pins));
    }
    let marked: HashSet<(NetId, Pos3)> = todo.iter().flat_map(|t| t.1.iter().map(|p| (p.2, p.3))).collect();
    let chain = g.chains(&marked);
    for (j, pins) in &mut todo {
        j.series = pins.iter().filter_map(|p| chain.get(&(p.2, p.3)).copied()).max().unwrap_or(0);
    }
    todo.sort_by_key(|(j, _)| {
        let burns = j.offs >= super::burnout::BURN_OFFS;
        (std::cmp::Reverse(if burns { j.offs } else { 0 }), std::cmp::Reverse(j.slack.unwrap_or(i32::MAX)), j.torch.x, j.torch.y, j.torch.z)
    });
    let mut reps = positions(rt);
    let mut out = Vec::new();
    for (j, pins) in &mut todo {
        let (mut mine, mut already) = (Vec::new(), 0);
        let n = pins.len();
        for pin in pins.drain(..) {
            match filter_pin(rt, &mut reps, pin)? {
                Added::Filter(f) => mine.push(f),
                Added::Already => already += 1,
                Added::Nowhere => {}
            }
        }
        j.fate = if mine.is_empty() {
            if n > 0 && already == n { Fate::Already } else { Fate::NoFilter }
        } else if fits(rt) {
            out.extend(mine);
            Fate::Filtered
        } else {
            for f in mine.iter().rev() {
                undo(rt, &mut reps, f);
            }
            Fate::NoRoom
        };
    }
    Ok((out, todo.into_iter().map(|t| t.0).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::router::{RoutingStats, Wire};

    fn rt(wires: Vec<Vec<(i32, i32, i32)>>, reps: Vec<(i32, i32, i32)>) -> RoutingResult {
        RoutingResult {
            wires: wires
                .into_iter()
                .map(|p| Wire { net_id: 1, path: p.into_iter().map(|(x, y, z)| Pos3::new(x, y, z)).collect() })
                .collect(),
            repeaters: reps
                .into_iter()
                .map(|(x, y, z)| RepeaterPlacement { pos: Pos3::new(x, y, z), facing: Direction::West, delay: 1 })
                .collect(),
            stats: RoutingStats::default(),
            violations: Vec::new(),
            analog: Vec::new(),
            cell_pad: Default::default(),
            filters: Default::default(),
            pads: Default::default(),
        }
    }

    fn reps(rt: &RoutingResult) -> HashMap<Pos3, usize> {
        rt.repeaters.iter().enumerate().map(|(i, r)| (r.pos, i)).collect()
    }

    fn line(x0: i32, x1: i32, y: i32, z: i32) -> Vec<(i32, i32, i32)> {
        if x0 <= x1 {
            (x0..=x1).map(|x| (x, y, z)).collect()
        } else {
            (x1..=x0).rev().map(|x| (x, y, z)).collect()
        }
    }

    #[test]
    fn nearest_repeater_upstream_is_raised() {
        // one straight branch, repeaters at x = 3 and x = 9; the sink is at x = 12
        let r = rt(vec![line(0, 12, 0, 0)], vec![(3, 0, 0), (9, 0, 0)]);
        match pick(&r, &reps(&r), 1, Pos3::new(12, 0, 0)).unwrap() {
            Fix::Raise(i) => assert_eq!(r.repeaters[i].pos, Pos3::new(9, 0, 0)),
            _ => panic!("expected the repeater at x = 9"),
        }
    }

    #[test]
    fn a_repeater_at_delay_4_already_is_no_new_filter() {
        // hold padding (`sim::pad`) raised the repeater at x = 9 to 4 rt: it is a filter as it stands
        let mut r = rt(vec![line(0, 12, 0, 0)], vec![(3, 0, 0), (9, 0, 0)]);
        r.repeaters[1].delay = FILTER_RT;
        r.pads.insert(Pos3::new(9, 0, 0));
        assert!(matches!(pick(&r, &reps(&r), 1, Pos3::new(12, 0, 0)).unwrap(), Fix::Already));
        assert!(r.filters.is_empty());
        // raised to less than that, it still becomes one
        r.repeaters[1].delay = 2;
        assert!(matches!(pick(&r, &reps(&r), 1, Pos3::new(12, 0, 0)).unwrap(), Fix::Raise(1)));
    }

    #[test]
    fn new_repeater_goes_next_to_the_pin_and_off_other_branches() {
        // trunk x 0..8 at z 0; a second branch leaves it at x = 7 going south.
        // The sink is the trunk's end: x = 7 is a branch point, so no repeater there.
        let mut south: Vec<(i32, i32, i32)> = vec![(7, 0, 0)];
        south.extend((1..=5).map(|z| (7, 0, z)));
        let r = rt(vec![line(0, 8, 0, 0), south.clone()], vec![]);
        let t = Tree::new(&r, 1);
        assert!(!t.site(0, 7, &HashMap::new()), "branch point");
        assert!(!t.site(0, 0, &HashMap::new()) && !t.site(0, 8, &HashMap::new()), "pins");
        match pick(&r, &reps(&r), 1, Pos3::new(8, 0, 0)).unwrap() {
            // x = 6: its downstream (x 7, 8 and the south branch) touches nothing upstream
            Fix::New(p) => {
                assert_eq!((p.pos, p.delay), (Pos3::new(6, 0, 0), FILTER_RT));
                assert_eq!(p.facing, Direction::West, "travel is east, the input side is west");
            }
            _ => panic!("expected a new repeater"),
        }
        // the south branch's sink: a repeater on its own cells, nearest the pin
        match pick(&r, &reps(&r), 1, Pos3::new(7, 0, 5)).unwrap() {
            Fix::New(p) => assert_eq!((p.pos, p.facing), (Pos3::new(7, 0, 4), Direction::North)),
            _ => panic!("expected a new repeater"),
        }
    }

    #[test]
    fn no_repeater_where_the_output_would_touch_the_input_side() {
        // a hairpin: east along z 0, south two cells, back west along z 2.
        // Behind a repeater on the z = 2 run the wire is 2 away from the z = 0
        // run: no contact, legal. With the return run at z = 1 it would touch.
        let mut u = line(0, 6, 0, 0);
        u.extend([(6, 0, 1), (6, 0, 2)]);
        u.extend(line(5, 0, 0, 2));
        let r = rt(vec![u], vec![]);
        let t = Tree::new(&r, 1);
        let j = r.wires[0].path.iter().position(|c| *c == Pos3::new(3, 0, 2)).unwrap();
        assert!(t.site(0, j, &HashMap::new()));
        // staircase and corner cells are never sites
        let corner = r.wires[0].path.iter().position(|c| *c == Pos3::new(6, 0, 0)).unwrap();
        assert!(!t.site(0, corner, &HashMap::new()));

        let mut tight = line(0, 6, 0, 0);
        tight.push((6, 0, 1));
        tight.extend(line(5, 0, 0, 1));
        let r = rt(vec![tight], vec![]);
        let t = Tree::new(&r, 1);
        for j in 0..r.wires[0].path.len() {
            // behind any cell, some cell of the return run has the outgoing run beside it
            assert!(!t.site(0, j, &HashMap::new()), "site at {:?}", r.wires[0].path[j]);
        }
        assert!(matches!(pick(&r, &HashMap::new(), 1, Pos3::new(0, 0, 1)).unwrap(), Fix::Nowhere));
    }

    #[test]
    fn a_branch_without_room_uses_the_trunk() {
        // the sink's own branch is two cells (no interior cell): the filter goes on the trunk before the branch point
        let r = rt(vec![line(0, 8, 0, 0), vec![(4, 0, 0), (4, 0, 1)]], vec![(2, 0, 0)]);
        match pick(&r, &reps(&r), 1, Pos3::new(4, 0, 1)).unwrap() {
            Fix::Raise(i) => assert_eq!(r.repeaters[i].pos, Pos3::new(2, 0, 0)),
            _ => panic!("expected the trunk repeater"),
        }
        let r = rt(vec![line(0, 8, 0, 0), vec![(4, 0, 0), (4, 0, 1)]], vec![]);
        match pick(&r, &reps(&r), 1, Pos3::new(4, 0, 1)).unwrap() {
            Fix::New(p) => assert_eq!(p.pos, Pos3::new(3, 0, 0)),
            _ => panic!("expected a new trunk repeater"),
        }
        // a two-cell net has nowhere to put one
        let r = rt(vec![vec![(0, 0, 0), (0, 0, 1)]], vec![]);
        assert!(matches!(pick(&r, &reps(&r), 1, Pos3::new(0, 0, 1)).unwrap(), Fix::Nowhere));
    }

    /// A small design placed and routed on defaults.
    fn built(design: &str) -> (Netlist, CellLibrary, Placement, RoutingResult) {
        let nl = crate::netlist::parse_yosys_json(&std::fs::read_to_string(format!("examples/{design}_synth.json")).unwrap())
            .unwrap();
        let lib = CellLibrary::for_netlist(&nl);
        let pl = crate::placer::place(&nl, &lib, &Default::default()).unwrap();
        let rt = crate::router::route(&nl, &lib, &pl, &Default::default()).unwrap();
        assert_eq!(rt.stats.failed_nets, 0, "{design}");
        (nl, lib, pl, rt)
    }

    /// On real routes, end to end: every data pin into every torch of every
    /// combinational cell gets a filter, as if each of those torches had burned.
    /// The edited design goes through what `signoff_rounds` redoes (the deck,
    /// export, the vanilla load, LVS, the physical link check) and must still
    /// pass its vectors in MCHPRS. Nearly every branch of these routes has a
    /// repeater, so most filters are raised ones.
    #[test]
    fn filters_on_every_pin_keep_small_designs_correct() {
        for design in ["adder4", "counter4"] {
            let (nl, lib, pl, mut rt) = built(design);
            // the design as routed passes (control), then the edited one must
            let links0 = signed_off(design, &nl, &lib, &pl, &rt);
            let mut torches = Vec::new();
            for c in nl.cells.iter().filter(|c| !lib.is_seq(&c.cell_type)) {
                let def = lib.get(&c.cell_type).unwrap();
                let o = pl.cell_positions[&c.id];
                let cs = cell_sets(def);
                for (ti, t) in cs.torches.iter().enumerate() {
                    // `apply` refuses a torch no data pin reaches
                    let fed = def.ports.iter().any(|q| {
                        q.direction == PortDirection::Input
                            && cs.to_torch.get(&q.name).map_or(false, |v| !v[ti].is_empty())
                    });
                    if fed {
                        torches.push((o + *t, 8));
                    }
                }
            }
            assert!(!torches.is_empty(), "{design}");
            let before = rt.repeaters.len();
            let fixes = apply(&nl, &lib, &pl, &mut rt, &torches).unwrap();
            let new = fixes.iter().filter(|f| f.was == 0).count();
            let raised = fixes.len() - new;
            println!("BURNREP|{design}|{} torches|{} filters: {new} new repeaters, {raised} raised", torches.len(), fixes.len());
            assert!(!fixes.is_empty(), "{design}");
            assert_eq!(rt.repeaters.len(), before + new);
            assert!(fixes.iter().all(|f| rt.filters.contains(&f.at)));
            assert!(rt.repeaters.iter().filter(|r| rt.filters.contains(&r.pos)).all(|r| r.delay == FILTER_RT));
            // a second call finds nothing left to do
            assert!(apply(&nl, &lib, &pl, &mut rt, &torches).is_err(), "{design}");

            let links = signed_off(design, &nl, &lib, &pl, &rt);
            assert!(links <= links0, "{design}: physical link violations {links0} -> {links}");
        }
    }

    /// The new-repeater path on real routes. `pick` only adds a repeater on a
    /// branch that has none, which is rare here, so this puts one on every
    /// branch of every data net: at the cell `site` allows nearest the branch's
    /// end, as `pick` chooses it. The design must still pass everything.
    #[test]
    fn a_new_filter_on_every_branch_keeps_small_designs_correct() {
        for design in ["adder4", "counter4"] {
            let (nl, lib, pl, mut rt) = built(design);
            let links0 = signed_off(design, &nl, &lib, &pl, &rt);
            let clocks: HashSet<NetId> = nl
                .cells
                .iter()
                .filter(|c| lib.is_seq(&c.cell_type))
                .filter_map(|c| c.connections.get("C").and_then(|v| v.first()).copied())
                .collect();
            let have = reps(&rt);
            let nets: std::collections::BTreeSet<NetId> =
                rt.wires.iter().map(|w| w.net_id).filter(|n| !clocks.contains(n)).collect();
            let (mut add, mut branches) = (Vec::new(), 0);
            for net in nets {
                let t = Tree::new(&rt, net);
                for (w, p) in t.wires.iter().enumerate() {
                    branches += 1;
                    // not next to a repeater of the route: `pick` never builds that (it would raise it)
                    let free = |j: usize| !have.contains_key(&p[j - 1]) && !have.contains_key(&p[j + 1]);
                    if let Some(j) = (1..p.len().saturating_sub(1)).rev().find(|&j| t.site(w, j, &have) && free(j)) {
                        let (dx, dz) = (p[j].x - p[j - 1].x, p[j].z - p[j - 1].z);
                        let facing = match (dx.signum(), dz.signum()) {
                            (1, _) => Direction::West,
                            (-1, _) => Direction::East,
                            (_, 1) => Direction::North,
                            _ => Direction::South,
                        };
                        add.push(RepeaterPlacement { pos: p[j], facing, delay: FILTER_RT });
                    }
                }
            }
            println!("BURNREP|{design}|{branches} branches|{} new filter repeaters", add.len());
            assert!(add.len() >= 4, "{design}: a site on {} of {branches} branches", add.len());
            for r in add {
                rt.filters.insert(r.pos);
                rt.repeaters.push(r);
                rt.stats.total_repeaters += 1;
            }
            let links = signed_off(design, &nl, &lib, &pl, &rt);
            assert!(links <= links0, "{design}: physical link violations {links0} -> {links}");
        }
    }

    /// What `clocked_cmds::mc_stage` does, with the deck always on, plus the
    /// design's vectors in MCHPRS. Returns the physical link violations.
    fn signed_off(design: &str, nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &RoutingResult) -> usize {
        let deck = crate::drc::run_flow(nl, lib, pl, rt);
        assert_eq!(deck.hard(), 0, "{design}: {}", deck.summary());
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let k = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let schem = std::env::temp_dir().join(format!("agni_burnrep_{design}_{}_{k}.schem", std::process::id()));
        let origin = crate::export::export_schem(&schem, nl, lib, pl, rt).unwrap();
        let mut mc = crate::sim::mc::McSim::load(&schem).unwrap();
        let target = crate::lvs_target(&schem);
        let lvs = crate::lvs::check_file(nl, lib, &target, &Default::default()).unwrap();
        assert!(lvs.pass(), "{design}: {}", lvs.summary());
        let links = crate::sim::mc::verify_physical(&mc, rt, origin);
        let tb = crate::sim::parse_test_vectors(std::path::Path::new(&format!("examples/{design}.tv"))).unwrap();
        for (k, tv) in tb.vectors.iter().enumerate() {
            let inputs: Vec<(&str, bool)> = tv.inputs.iter().map(|(n, v)| (n.as_str(), *v)).collect();
            let expected: Vec<(&str, bool)> = tv.expected.iter().map(|(n, v)| (n.as_str(), *v)).collect();
            let (pass, res) = mc.run_test_vector(&inputs, &expected, tb.clock.as_deref(), 256).unwrap();
            assert!(pass, "{design} vector {k}: {:?}", res);
        }
        for f in [schem.clone(), target.clone(), schem.with_extension("ports.json"), target.with_extension("ports.json")] {
            let _ = std::fs::remove_file(f);
        }
        links
    }
}
