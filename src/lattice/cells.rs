//! Lattice wrappers ("pin shells") for celllib cells.
//!
//! A wrapper shifts the cell by (sx, sz) in {0,1}^2 and adds short dust
//! stubs so that every pin ends on an (even, even) block at y=0, i.e. on a
//! layer-0 lattice node. With the wrapper placed at an even origin, each pin
//! is an ordinary lattice node; pin-access jams become ordinary node
//! congestion. Everything else about the cell becomes static positional
//! requirements on the lattice:
//!
//! - each non-pin cell block is `Cell` (exclusive);
//! - a solid support under every cell block that needs one (`Stone`);
//! - every same-level cardinal neighbour of a cell block is `Air` (dust,
//!   repeaters, torches and solids all interact with cardinal neighbours);
//! - the block above a torch is `NonSolid` (a solid there relays the torch's
//!   strong power into dust two above), as is the headroom above the lower
//!   step of an in-cell staircase;
//! - the block above, and the cardinal neighbours one level up and down of a
//!   cell block are `NoWire` (no lattice dust in diagonal reach). Supports
//!   are allowed there, so upper layers run straight over cells.
//!
//! Pin nodes themselves carry no cell rules: they are lattice nodes whose
//! `Wire(net)` claim is added when the cell is bound to a netlist.

use super::geom::{Req, P3};
use crate::celllib::{BlockPlacement, CellDef, Pos3, PortDirection};
use std::collections::{HashMap, HashSet, VecDeque};

const WIRE: &str = "minecraft:redstone_wire[east=side,north=side,south=side,west=side]";

#[derive(Debug, Clone)]
pub struct PinNode {
    pub name: String,
    pub dir: PortDirection,
    /// wrapper-local block position of the pin node (even x, y=0, even z)
    pub at: P3,
    /// input: strength the lattice must deliver at the pin node
    pub min_strength: i32,
    /// output: strength at the pin node when the cell drives high
    pub drive_strength: i32,
    pub stub_len: i32,
    /// original cell pin block, then the stub blocks, ending at `at`
    pub chain: Vec<P3>,
}

#[derive(Debug, Clone)]
pub struct Wrapped {
    pub name: String,
    /// wrapper-local blocks: the shifted cell plus pin stubs
    pub blocks: Vec<BlockPlacement>,
    pub pins: Vec<PinNode>,
    /// static lattice requirements (wrapper-local), excluding pin Wire claims
    pub claims: Vec<(P3, Req)>,
    /// inclusive bounding box of `claims` (x, z)
    pub min: (i32, i32),
    pub max: (i32, i32),
    pub delay_ticks: u32,
    /// where the original cell's origin sits in wrapper coordinates
    pub shift: (i32, i32),
}

fn is_dust(s: &str) -> bool {
    s.contains("redstone_wire")
}
fn is_torch(s: &str) -> bool {
    s.contains("torch")
}

const CARD: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];

/// Wrap `def` for the lattice. Panics if some pin cannot reach a node.
pub fn wrap(def: &CellDef) -> Wrapped {
    let mut best: Option<(i32, Wrapped)> = None;
    for (sx, sz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        if let Some(w) = try_wrap(def, sx, sz) {
            let cost: i32 = w.pins.iter().map(|p| p.stub_len).sum::<i32>() * 4 + sx + sz;
            if best.as_ref().map_or(true, |(c, _)| cost < *c) {
                best = Some((cost, w));
            }
        }
    }
    best.unwrap_or_else(|| panic!("cannot wrap {} for the lattice", def.name)).1
}

fn try_wrap(def: &CellDef, sx: i32, sz: i32) -> Option<Wrapped> {
    let mut blocks: Vec<BlockPlacement> = def
        .blocks
        .iter()
        .map(|b| BlockPlacement { pos: Pos3::new(b.pos.x + sx, b.pos.y, b.pos.z + sz), block: b.block.clone() })
        .collect();
    let mut occ: HashSet<P3> = blocks.iter().map(|b| (b.pos.x, b.pos.y, b.pos.z)).collect();
    let (x0, x1) = (sx, sx + def.width - 1);
    let (z0, z1) = (sz, sz + def.depth - 1);
    let mut pins = vec![];
    // inputs first (north edge), then outputs (south edge)
    let mut order: Vec<&crate::celllib::CellPort> = def.ports.iter().collect();
    order.sort_by_key(|p| (p.direction == PortDirection::Output, p.position.x));
    for port in order {
        let p0: P3 = (port.position.x + sx, port.position.y, port.position.z + sz);
        let even = |q: P3| q.0.rem_euclid(2) == 0 && q.2.rem_euclid(2) == 0;
        let mut stub: Vec<P3> = vec![];
        if !even(p0) {
            // BFS outward over free y=0 blocks that touch nothing but the chain
            let north = port.direction == PortDirection::Input;
            let mut prev: HashMap<P3, P3> = HashMap::new();
            let mut q = VecDeque::from([p0]);
            let mut found = None;
            while let Some(u) = q.pop_front() {
                if u != p0 && even(u) {
                    found = Some(u);
                    break;
                }
                for (dx, dz) in CARD {
                    // the first stub block continues the pin straight outward,
                    // so the pin dust keeps pointing into the cell block it feeds
                    if u == p0 && (dx != 0 || dz != if north { -1 } else { 1 }) {
                        continue;
                    }
                    let v = (u.0 + dx, 0, u.2 + dz);
                    if prev.contains_key(&v) || v == p0 || occ.contains(&v) {
                        continue;
                    }
                    // stay outside the cell body, on the pin's side
                    let inside = v.0 >= x0 && v.0 <= x1 && v.2 >= z0 && v.2 <= z1;
                    if inside || (north && v.2 > z0) || (!north && v.2 < z1) {
                        continue;
                    }
                    if (u.0 - p0.0).abs() + (u.2 - p0.2).abs() >= 4 {
                        continue;
                    }
                    let touches = CARD.iter().any(|&(ex, ez)| {
                        let n = (v.0 + ex, 0, v.2 + ez);
                        n != u && occ.contains(&n)
                    });
                    if touches {
                        continue;
                    }
                    prev.insert(v, u);
                    q.push_back(v);
                }
            }
            let end = found?;
            let mut v = end;
            while v != p0 {
                stub.push(v);
                v = prev[&v];
            }
            stub.reverse();
            for &s in &stub {
                occ.insert(s);
                blocks.push(BlockPlacement { pos: Pos3::new(s.0, s.1, s.2), block: WIRE.into() });
            }
        }
        let at = *stub.last().unwrap_or(&p0);
        let n = stub.len() as i32;
        pins.push(PinNode {
            name: port.name.clone(),
            dir: port.direction,
            at,
            min_strength: port.min_strength + n,
            drive_strength: port.drive_strength - n,
            stub_len: n,
            chain: std::iter::once(p0).chain(stub.iter().copied()).collect(),
        });
    }
    // A pin node must not be cardinal-adjacent to a foreign cell block other
    // than its own chain (checked implicitly by the stub BFS); pins that are
    // original cell blocks rely on the cell's own pin geometry.
    let pin_at: HashSet<P3> = pins.iter().map(|p| p.at).collect();
    let mut claims: Vec<(P3, Req)> = vec![];
    let dust: HashSet<P3> = blocks.iter().filter(|b| is_dust(&b.block)).map(|b| (b.pos.x, b.pos.y, b.pos.z)).collect();
    for b in &blocks {
        let p = (b.pos.x, b.pos.y, b.pos.z);
        let below = (p.0, p.1 - 1, p.2);
        if crate::sim::mc::needs_support(&b.block) && !occ.contains(&below) {
            claims.push((below, Req::Stone));
        }
        if pin_at.contains(&p) {
            continue;
        }
        claims.push((p, Req::Cell));
        for (dx, dz) in CARD {
            let n = (p.0 + dx, p.1, p.2 + dz);
            if !occ.contains(&n) {
                claims.push((n, Req::Air));
            }
            for dy in [-1, 1] {
                let m = (p.0 + dx, p.1 + dy, p.2 + dz);
                if !occ.contains(&m) {
                    claims.push((m, Req::NoWire));
                }
            }
        }
        let above = (p.0, p.1 + 1, p.2);
        if !occ.contains(&above) {
            let stair_low = is_dust(&b.block)
                && CARD.iter().any(|&(dx, dz)| dust.contains(&(p.0 + dx, p.1 + 1, p.2 + dz)));
            let r = if is_torch(&b.block) || stair_low { Req::NonSolid } else { Req::NoWire };
            claims.push((above, r));
        }
    }
    // A pin dust that powers a cell block by POINTING into it (a solid
    // feeding a torch) must stay a straight line: MCHPRS reshapes dust from
    // its connections, and a lattice wire arriving from the side would bend
    // it away from the block. Only the side opposite that block stays open.
    let solid_at: HashSet<P3> = blocks
        .iter()
        .filter(|b| !is_dust(&b.block) && !b.block.contains("repeater") && !b.block.contains("comparator") && !is_torch(&b.block))
        .map(|b| (b.pos.x, b.pos.y, b.pos.z))
        .collect();
    for p in &pins {
        let a = p.at;
        if let Some(&(dx, dz)) = CARD.iter().find(|&&(dx, dz)| solid_at.contains(&(a.0 + dx, 0, a.2 + dz))) {
            for &(ex, ez) in CARD.iter() {
                if (ex, ez) == (dx, dz) || (ex, ez) == (-dx, -dz) {
                    continue;
                }
                let n = (a.0 + ex, 0, a.2 + ez);
                if !occ.contains(&n) {
                    claims.push((n, Req::Air));
                    claims.push(((n.0, 1, n.2), Req::NoWire));
                }
            }
        }
    }
    let min = (claims.iter().map(|c| c.0 .0).min()?, claims.iter().map(|c| c.0 .2).min()?);
    let max = (claims.iter().map(|c| c.0 .0).max()?, claims.iter().map(|c| c.0 .2).max()?);
    Some(Wrapped {
        name: def.name.clone(),
        blocks,
        pins,
        claims,
        min,
        max,
        delay_ticks: def.delay_ticks,
        shift: (sx, sz),
    })
}

impl Wrapped {
    pub fn pin(&self, name: &str) -> &PinNode {
        self.pins.iter().find(|p| p.name == name).unwrap_or_else(|| panic!("{}: no pin {}", self.name, name))
    }
}

/// Wrappers for every cell type the lattice flow supports.
pub fn wrap_library(lib: &crate::celllib::CellLibrary) -> HashMap<String, Wrapped> {
    lib.cells.iter().filter(|(n, _)| n.as_str() != "$_PROBE_").map(|(n, d)| (n.clone(), wrap(d))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wrappers_put_pins_on_nodes() {
        let lib = crate::celllib::CellLibrary::new();
        for name in ["$_NOT_", "$_AND_", "$_OR_", "$_NAND_", "$_NOR_", "$_XOR_", "$_MUX_", "$_DFF_P_", "$_DFFE_PP_"] {
            let w = wrap(lib.get(name).unwrap());
            let pins: Vec<String> = w
                .pins
                .iter()
                .map(|p| format!("{}@({},{}) stub{} min{} drv{}", p.name, p.at.0, p.at.2, p.stub_len, p.min_strength, p.drive_strength))
                .collect();
            println!("WRAP {name}: bbox {:?}..{:?} {}", w.min, w.max, pins.join(" "));
            for p in &w.pins {
                assert!(p.at.0 % 2 == 0 && p.at.2 % 2 == 0 && p.at.1 == 0, "{name} {} not on a node", p.name);
                assert!(p.drive_strength >= 1);
            }
        }
    }
}
