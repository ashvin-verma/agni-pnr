//! `diag.wall_report`: what the macro bodies inside the stack cost a routed
//! design (docs/routing_3d.md, section 5.6).
//!
//! A macro whose pins are on layer t >= 2 has its body in layer t - 1 over its
//! whole footprint (`placer::macro_layers`): a wall one layer thick. Every
//! driver -> sink connection is classed against the bodies:
//!
//! - `through`: its two ends are on layers on opposite sides of a body's layer
//!   and both inside the body's footprint. It has to leave the footprint to
//!   change layer: at least 2 x (distance from the pair's bounding box to the
//!   nearest footprint edge) of extra wire.
//! - `plane`: both ends in the body's own layer, on opposite sides of the
//!   footprint with the other axis inside it. It has to go round the body.
//! - `near`: the bounding box meets a footprint but a Manhattan route exists.
//! - `macro`: a pin of a macro inside the stack.
//! - `cross` / `flat`: the rest, with / without a layer change.
//!
//! Before routing = the placement geometry (distance, climb, forced detour);
//! after = routed length and repeater delay per connection. The period line
//! is the routed STA with the delay of every forced connection scaled to the
//! length the unforced connections of the same kind get for their distance.
//! Diagnostic only: it reads the result and changes nothing.

use super::timing::Graph;
use crate::celllib::{CellLibrary, Pos3};
use crate::netlist::{NetId, Netlist};
use crate::placer::{Placement, TIER_PITCH};
use crate::router::RoutingResult;
use std::collections::HashMap;

/// Footprint and layer of a macro body inside the stack.
pub struct Body {
    pub cell: u32,
    pub x0: i32,
    pub x1: i32,
    pub z0: i32,
    pub z1: i32,
    pub layer: i32,
}

pub fn bodies(nl: &Netlist, lib: &CellLibrary, pl: &Placement) -> Vec<Body> {
    let mut out = Vec::new();
    for c in &nl.cells {
        let (Some(m), Some(p)) = (lib.macros.get(&c.cell_type), pl.cell_positions.get(&c.id)) else { continue };
        let Some(d) = lib.get(&c.cell_type) else { continue };
        if m.tier > 0 && p.y >= TIER_PITCH {
            out.push(Body {
                cell: c.id,
                x0: p.x,
                x1: p.x + d.width - 1,
                z0: p.z,
                z1: p.z + d.depth - 1,
                layer: p.y / TIER_PITCH - 1,
            });
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Class {
    Through,
    Plane,
    Near,
    Macro,
    Cross,
    Flat,
}

const CLASSES: [(Class, &str); 6] = [
    (Class::Through, "through"),
    (Class::Plane, "plane"),
    (Class::Near, "near"),
    (Class::Macro, "macro"),
    (Class::Cross, "cross"),
    (Class::Flat, "flat"),
];

/// Class of the connection a -> b (pin positions) and its forced detour in
/// blocks. `ca` / `cb`: the cells of the two pins.
pub fn classify(bodies: &[Body], a: Pos3, b: Pos3, ca: u32, cb: u32) -> (Class, i32) {
    let layer = |p: Pos3| p.y.div_euclid(TIER_PITCH);
    let (la, lb) = (layer(a), layer(b));
    let (bx0, bx1, bz0, bz1) = (a.x.min(b.x), a.x.max(b.x), a.z.min(b.z), a.z.max(b.z));
    let mut best = (if la != lb { Class::Cross } else { Class::Flat }, 0);
    for w in bodies {
        let meets = bx0 <= w.x1 && w.x0 <= bx1 && bz0 <= w.z1 && w.z0 <= bz1;
        let own = ca == w.cell || cb == w.cell;
        let got = if own {
            (Class::Macro, 0)
        } else if la.min(lb) < w.layer && w.layer < la.max(lb) {
            // room to each footprint edge; inside the footprint when all are >= 0
            let e = (bx0 - w.x0).min(w.x1 - bx1).min(bz0 - w.z0).min(w.z1 - bz1);
            if e >= 0 {
                (Class::Through, 2 * (e + 1))
            } else if meets {
                (Class::Near, 0)
            } else {
                continue;
            }
        } else if la == w.layer && lb == w.layer && meets {
            let over_x = bx0 < w.x0 && bx1 > w.x1 && bz0 >= w.z0 && bz1 <= w.z1;
            let over_z = bz0 < w.z0 && bz1 > w.z1 && bx0 >= w.x0 && bx1 <= w.x1;
            if over_x {
                (Class::Plane, 2 * ((bz0 - w.z0).min(w.z1 - bz1) + 1))
            } else if over_z {
                (Class::Plane, 2 * ((bx0 - w.x0).min(w.x1 - bx1) + 1))
            } else {
                (Class::Near, 0)
            }
        } else {
            continue;
        };
        if got.0 < best.0 || (got.0 == best.0 && got.1 > best.1) {
            best = got;
        }
    }
    best
}

/// Per net: routed length (cells) from the driver pin to every routed cell.
fn net_cell_lengths(rt: &RoutingResult) -> HashMap<NetId, HashMap<Pos3, i32>> {
    let mut by_net: HashMap<NetId, Vec<&crate::router::Wire>> = HashMap::new();
    for w in &rt.wires {
        by_net.entry(w.net_id).or_default().push(w);
    }
    let mut out = HashMap::new();
    for (net, wires) in by_net {
        let mut m: HashMap<Pos3, i32> = HashMap::new();
        // branches may precede their parents: repeat to a fixpoint
        for _ in 0..=wires.len() {
            let mut changed = false;
            for w in &wires {
                let mut t = w.path.first().and_then(|p| m.get(p)).copied().unwrap_or(0);
                for (i, c) in w.path.iter().enumerate() {
                    t += (i > 0) as i32;
                    let e = m.entry(*c).or_insert(-1);
                    if *e < t {
                        *e = t;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        out.insert(net, m);
    }
    out
}

#[derive(Default, Clone, Copy)]
struct Sum {
    n: usize,
    dist: i64,
    climb: i64,
    need: i64,
    len: i64,
    rt: i64,
    forced: i64,
}

struct ArcInfo {
    class: Class,
    dist: i32,
    climb: i32,
    need: i32,
    len: i32,
    forced: i32,
    /// layers of the driver and the sink pin
    layers: (i32, i32),
}

pub fn report(nl: &Netlist, lib: &CellLibrary, pl: &Placement, rt: &RoutingResult, worst_n: usize) {
    let bodies = bodies(nl, lib, pl);
    if bodies.is_empty() {
        // the tables below still say what an unforced connection and the worst paths look like
        println!("WALLS: no macro body inside the stack");
    }
    for b in &bodies {
        println!(
            "WALLS body: cell {} layer {} x {}..{} z {}..{} ({} x {})",
            b.cell,
            b.layer,
            b.x0,
            b.x1,
            b.z0,
            b.z1,
            b.x1 - b.x0 + 1,
            b.z1 - b.z0 + 1
        );
    }
    let cells: HashMap<u32, &crate::netlist::Cell> = nl.cells.iter().map(|c| (c.id, c)).collect();
    let pin = |cid: u32, port: &str| -> Option<Pos3> {
        if cid == u32::MAX {
            return pl.port_positions.get(port).copied();
        }
        let p = lib.get(&cells.get(&cid)?.cell_type)?.ports.iter().find(|p| p.name == port)?.position;
        Some(*pl.cell_positions.get(&cid)? + p)
    };
    let arr = super::clocked::net_cell_arrivals(rt);
    let lens = net_cell_lengths(rt);
    let mut arcs: HashMap<(NetId, Pos3), ArcInfo> = HashMap::new();
    let mut sums: HashMap<Class, Sum> = HashMap::new();
    let mut wall_nets: std::collections::HashSet<NetId> = Default::default();
    let mut unrouted = 0usize;
    for n in &nl.nets {
        let Some((dc, dp)) = n.driver.as_ref() else { continue };
        let Some(a) = pin(*dc, dp) else { continue };
        for (sc, sp) in &n.sinks {
            let Some(b) = pin(*sc, sp) else { continue };
            let (Some(len), Some(delay)) =
                (lens.get(&n.id).and_then(|m| m.get(&b)).copied(), arr.get(&n.id).and_then(|m| m.get(&b)).copied())
            else {
                unrouted += 1;
                continue;
            };
            let (class, forced) = classify(&bodies, a, b, *dc, *sc);
            let dist = (a.x - b.x).abs() + (a.z - b.z).abs();
            let climb = (a.y - b.y).abs();
            let need = dist.max(climb);
            let s = sums.entry(class).or_default();
            s.n += 1;
            s.dist += dist as i64;
            s.climb += climb as i64;
            s.need += need as i64;
            s.len += len as i64;
            s.rt += delay as i64;
            s.forced += forced as i64;
            if matches!(class, Class::Through | Class::Plane) {
                wall_nets.insert(n.id);
            }
            let layers = (a.y.div_euclid(TIER_PITCH), b.y.div_euclid(TIER_PITCH));
            arcs.insert((n.id, b), ArcInfo { class, dist, climb, need, len, forced, layers });
        }
    }
    println!(
        "WALLS connections (driver -> sink): class, count, distance, climb, need = max(distance, climb), forced detour, routed length, length / need, routed rt"
    );
    for (c, name) in CLASSES {
        let s = sums.get(&c).copied().unwrap_or_default();
        println!(
            "WALLS {:8} n {:6} dist {:9} climb {:8} need {:9} forced {:8} len {:9} len/need {:.3} rt {:7}",
            name,
            s.n,
            s.dist,
            s.climb,
            s.need,
            s.forced,
            s.len,
            s.len as f64 / s.need.max(1) as f64,
            s.rt
        );
    }
    // the unforced connections of the same kind set the length a forced one would get
    let ratio = |c: Class| sums.get(&c).map_or(1.0, |s| s.len as f64 / s.need.max(1) as f64);
    let (r_cross, r_flat) = (ratio(Class::Cross), ratio(Class::Flat));
    let expect = |a: &ArcInfo| -> f64 {
        match a.class {
            Class::Through => a.need as f64 * r_cross,
            Class::Plane => a.need as f64 * r_flat,
            _ => a.len as f64,
        }
    };
    let (mut extra_wire, mut extra_n) = (0f64, 0usize);
    for a in arcs.values() {
        let e = expect(a);
        if (a.len as f64) > e {
            extra_wire += a.len as f64 - e;
            extra_n += 1;
        }
    }
    let scaled = |net: NetId, sink: Option<Pos3>, delay: i32| -> i32 {
        let Some(a) = sink.and_then(|p| arcs.get(&(net, p))) else { return delay };
        let e = expect(a);
        if (a.len as f64) > e && a.len > 0 {
            (delay as f64 * e / a.len as f64).round() as i32
        } else {
            delay
        }
    };
    let extra_rt: i64 = arcs
        .keys()
        .filter_map(|(id, p)| {
            let d = arr.get(id)?.get(p).copied()?;
            Some((d - scaled(*id, Some(*p), d)) as i64)
        })
        .sum();
    let total_len: i64 = sums.values().map(|s| s.len).sum();
    let total_rt: i64 = sums.values().map(|s| s.rt).sum();
    println!(
        "WALLS forced connections: {} on {} nets ({} unrouted pins skipped); wire above the unforced ratio (cross {:.3}, flat {:.3}): {:.0} blocks on {} connections = {:.2}% of all connection length; repeater delay above it: {} rt = {:.2}% of all",
        sums.get(&Class::Through).map_or(0, |s| s.n) + sums.get(&Class::Plane).map_or(0, |s| s.n),
        wall_nets.len(),
        unrouted,
        r_cross,
        r_flat,
        extra_wire,
        extra_n,
        100.0 * extra_wire / total_len.max(1) as f64,
        extra_rt,
        100.0 * extra_rt as f64 / total_rt.max(1) as f64
    );
    let g = Graph::build(nl, lib, pl, rt);
    let now = g.paths_with(&|_, _, d| d);
    let free = g.paths_with(&scaled);
    let worst = |v: &[super::timing::Path]| v.first().map_or(0, |p| p.total);
    println!(
        "WALLS period: worst register path {} rt as routed, {} rt with the forced connections at the unforced ratio (walls cost {} rt, clock high not included)",
        worst(&now),
        worst(&free),
        worst(&now) - worst(&free)
    );
    for (i, p) in now.iter().take(worst_n).enumerate() {
        let (mut n_wall, mut rt_wall, mut forced, mut save) = (0, 0, 0, 0);
        let (mut dist, mut need, mut len, mut changes) = (0, 0, 0, 0);
        let mut hops = Vec::new();
        for ((net, delay, _), sink) in p.nets.iter().zip(p.pins.iter().map(|(_, s)| s)) {
            let Some(a) = sink.and_then(|s| arcs.get(&(*net, s))) else { continue };
            dist += a.dist;
            need += a.need;
            len += a.len;
            changes += (a.layers.0 != a.layers.1) as i32;
            hops.push(format!("{}>{} {}/{}/{}", a.layers.0, a.layers.1, a.dist.max(a.climb), a.len, delay));
            if matches!(a.class, Class::Through | Class::Plane) {
                n_wall += 1;
                rt_wall += delay;
                forced += a.forced;
                save += delay - scaled(*net, *sink, *delay);
            }
        }
        println!(
            "WALLS path #{:2} {:4} rt: {} of {} connections forced, {} rt of {} wire rt on them (forced detour {} blocks, {} rt above the unforced ratio); clock {} -> {}, gates {} rt ({}), distance {} need {} routed {} ({:.3} x need, {:.1} blocks per rt), {} layer changes",
            i,
            p.total,
            n_wall,
            p.nets.len(),
            rt_wall,
            p.wire,
            forced,
            save,
            p.clk_from,
            p.clk_to,
            p.gates,
            p.n_gates,
            dist,
            need,
            len,
            len as f64 / need.max(1) as f64,
            len as f64 / p.wire.max(1) as f64,
            changes
        );
        if i == 0 {
            // from the endpoint back to the launching flop: layers, need / routed length / rt
            println!("WALLS path # 0 connections (layer>layer need/routed/rt, endpoint first): {}", hops.join(" "));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        let w = [Body { cell: 7, x0: 100, x1: 199, z0: 50, z1: 149, layer: 2 }];
        let p = |x, layer: i32, z| Pos3::new(x, layer * TIER_PITCH, z);
        // above and below the body, both inside the footprint: out and back
        assert_eq!(classify(&w, p(150, 3, 60), p(150, 1, 60), 1, 2), (Class::Through, 2 * 11));
        assert_eq!(classify(&w, p(110, 3, 100), p(120, 0, 100), 1, 2), (Class::Through, 2 * 11));
        // one end outside the footprint: it changes layer there
        assert_eq!(classify(&w, p(150, 3, 60), p(90, 1, 60), 1, 2), (Class::Near, 0));
        // an end in the body's own layer is outside the footprint: no wall between them
        assert_eq!(classify(&w, p(150, 3, 60), p(90, 2, 60), 1, 2).0, Class::Cross);
        // both in the body's layer, on opposite sides in x: round the nearer z edge
        assert_eq!(classify(&w, p(90, 2, 60), p(210, 2, 70), 1, 2), (Class::Plane, 2 * 11));
        assert_eq!(classify(&w, p(90, 2, 40), p(210, 2, 70), 1, 2), (Class::Near, 0));
        // the macro's own pins
        assert_eq!(classify(&w, p(150, 3, 50), p(150, 1, 60), 7, 2).0, Class::Macro);
        // far from the body
        assert_eq!(classify(&w, p(10, 3, 10), p(20, 1, 10), 1, 2).0, Class::Cross);
        assert_eq!(classify(&w, p(10, 3, 10), p(20, 3, 10), 1, 2).0, Class::Flat);
    }
}
