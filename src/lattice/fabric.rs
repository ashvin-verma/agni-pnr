//! A placed-and-routed lattice design: grid + wrapped cells + terminals +
//! routed trees, and the claims-to-blocks emitter.

use super::cells::Wrapped;
use super::geom::*;
use super::route::{Grid, LNet, Tree};
use super::world::LatWorld;
use std::collections::HashMap;

pub const WIRE: &str = "minecraft:redstone_wire[east=side,north=side,south=side,west=side]";

#[derive(Debug, Clone)]
pub struct PlacedCell {
    pub name: String,
    pub cell_type: String,
    /// wrapper origin (block coords, both even)
    pub ox: i32,
    pub oz: i32,
}

pub struct Fabric {
    pub grid: Grid,
    pub wraps: HashMap<String, Wrapped>,
    pub cells: Vec<PlacedCell>,
    pub nets: Vec<LNet>,
    pub trees: Vec<Tree>,
    /// top-level input ports (lever nodes) and output ports (sink nodes)
    pub in_ports: Vec<(String, N)>,
    pub out_ports: Vec<(String, N)>,
}

impl Fabric {
    pub fn new(ni: i32, nj: i32, nk: i32, wraps: HashMap<String, Wrapped>) -> Self {
        Fabric {
            grid: Grid::new(ni, nj, nk),
            wraps,
            cells: vec![],
            nets: vec![],
            trees: vec![],
            in_ports: vec![],
            out_ports: vec![],
        }
    }

    /// Can a wrapper of `ty` go at (ox, oz) without clashing with static
    /// claims already placed? Pin nodes must also be inside the lattice.
    pub fn cell_fits(&self, ty: &str, ox: i32, oz: i32) -> bool {
        let w = &self.wraps[ty];
        for p in &w.pins {
            let n = ((ox + p.at.0) / 2, (oz + p.at.2) / 2, 0);
            if !self.grid.in_lattice(n) || !self.grid.stat_ok(pos(n), Req::Wire(u32::MAX - 7)) {
                return false;
            }
        }
        w.claims.iter().all(|&(p, r)| {
            let q = (p.0 + ox, p.1, p.2 + oz);
            self.grid.idx(q).is_some() && self.grid.stat_ok(q, r)
        })
    }

    pub fn place_cell(&mut self, name: &str, ty: &str, ox: i32, oz: i32) {
        assert!(ox % 2 == 0 && oz % 2 == 0);
        let claims = self.wraps[ty].claims.clone();
        for (p, r) in claims {
            self.grid.add_stat((p.0 + ox, p.1, p.2 + oz), r);
        }
        self.cells.push(PlacedCell { name: name.into(), cell_type: ty.into(), ox, oz });
    }

    /// Lattice node of a placed cell's pin.
    pub fn pin_node(&self, cell: usize, pin: &str) -> N {
        let c = &self.cells[cell];
        let p = self.wraps[&c.cell_type].pin(pin);
        ((c.ox + p.at.0) / 2, (c.oz + p.at.2) / 2, 0)
    }

    /// Reserve a terminal node for `net` (pin node or port node).
    pub fn add_terminal(&mut self, n: N, net: u32, stone_support: bool) {
        let p = pos(n);
        self.grid.add_stat(p, Req::Wire(net));
        self.grid.add_stat((p.0, p.1 - 1, p.2), if stone_support { Req::Stone } else { Req::SupportAny });
    }

    pub fn terminal_free(&self, n: N) -> bool {
        let p = pos(n);
        self.grid.in_lattice(n)
            && self.grid.stat_ok(p, Req::Wire(u32::MAX - 7))
            && self.grid.stat_ok((p.0, p.1 - 1, p.2), Req::Stone)
    }

    /// Claims -> blocks. Cell blocks and their sandstone supports first,
    /// then lattice dust/repeaters, stone (via steps, landings), and supports
    /// (stone, or glass where a NonSolid rule also applies).
    pub fn emit(&self) -> HashMap<P3, String> {
        let mut m: HashMap<P3, String> = HashMap::new();
        for c in &self.cells {
            let w = &self.wraps[&c.cell_type];
            for b in &w.blocks {
                let p = (b.pos.x + c.ox, b.pos.y, b.pos.z + c.oz);
                m.insert(p, b.block.clone());
            }
        }
        for c in &self.cells {
            let w = &self.wraps[&c.cell_type];
            for b in &w.blocks {
                if crate::sim::mc::needs_support(&b.block) {
                    let p = (b.pos.x + c.ox, b.pos.y - 1, b.pos.z + c.oz);
                    m.entry(p).or_insert_with(|| "minecraft:sandstone".into());
                }
            }
        }
        let mut reps: HashMap<P3, (crate::celllib::Direction, u8)> = HashMap::new();
        for t in &self.trees {
            for &(u, v, d) in &t.reps {
                reps.insert(edge_block(u, v), (rep_facing(u, v), d));
            }
        }
        for i in 0..self.grid.len() {
            let rs = self.grid.reqs_at(i);
            if rs.is_empty() {
                continue;
            }
            let p = self.grid.pos_of(i);
            if m.contains_key(&p) {
                continue;
            }
            let s = if rs.iter().any(|r| matches!(r, Req::Wire(_))) {
                match reps.get(&p) {
                    Some((f, d)) => format!("minecraft:repeater[delay={},facing={}]", d, dir_name(*f)),
                    None => WIRE.into(),
                }
            } else if rs.contains(&Req::Stone) {
                "minecraft:stone".into()
            } else if rs.contains(&Req::SupportAny) {
                if rs.contains(&Req::NonSolid) {
                    "minecraft:glass".into()
                } else {
                    "minecraft:stone".into()
                }
            } else {
                continue;
            };
            m.insert(p, s);
        }
        m
    }

    /// Every position where the union of all claims is incompatible (must
    /// be empty for a converged route).
    pub fn audit(&self) -> Vec<(P3, Vec<Req>)> {
        let mut bad = vec![];
        for i in 0..self.grid.len() {
            let rs = self.grid.reqs_at(i);
            let ok = (0..rs.len()).all(|a| (a + 1..rs.len()).all(|b| pair_ok(rs[a], rs[b]) || same_wire(rs[a], rs[b])));
            if !ok {
                bad.push((self.grid.pos_of(i), rs));
            }
        }
        bad
    }

    /// Build the design into an MCHPRS TestWorld; input ports get levers.
    pub fn build_world(&self) -> LatWorld {
        let m = self.emit();
        let min = (
            m.keys().map(|p| p.0).min().unwrap_or(0) - 2,
            m.keys().map(|p| p.1).min().unwrap_or(0) - 2,
            m.keys().map(|p| p.2).min().unwrap_or(0) - 2,
        );
        let max = (
            m.keys().map(|p| p.0).max().unwrap_or(0) + 2,
            m.keys().map(|p| p.1).max().unwrap_or(0) + 2,
            m.keys().map(|p| p.2).max().unwrap_or(0) + 2,
        );
        let mut w = LatWorld::new(min, max);
        for (p, s) in &m {
            w.set_str(*p, s);
        }
        for (_, n) in &self.in_ports {
            w.set(pos(*n), super::world::lever_block());
        }
        w.prime();
        w
    }

    /// Footprint of everything emitted: (x extent, z extent, y extent, block count).
    pub fn extent(&self) -> (i32, i32, i32, usize) {
        let m = self.emit();
        let ext = |f: &dyn Fn(&P3) -> i32| m.keys().map(f).max().unwrap_or(0) - m.keys().map(f).min().unwrap_or(0) + 1;
        (ext(&|p| p.0), ext(&|p| p.2), ext(&|p| p.1), m.len())
    }
}

fn same_wire(a: Req, b: Req) -> bool {
    matches!((a, b), (Req::Wire(x), Req::Wire(y)) if x == y)
}

pub fn dir_name(d: crate::celllib::Direction) -> &'static str {
    use crate::celllib::Direction as D;
    match d {
        D::North => "north",
        D::South => "south",
        D::East => "east",
        _ => "west",
    }
}
