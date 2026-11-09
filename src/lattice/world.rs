//! Thin MCHPRS TestWorld harness shared by the lattice tests: place blocks,
//! tick with the same dispatch loop as `McSim::tick`, read dust power,
//! toggle levers.

use super::geom::P3;
use mchprs_blocks::blocks::{Block, LeverFace, RedstoneWire, RedstoneWireSide, Repeater};
use mchprs_blocks::{BlockDirection, BlockPos};
use mchprs_world::testing::TestWorld;
use mchprs_world::World;

pub struct LatWorld {
    pub w: TestWorld,
    pub off: P3,
    placed: Vec<BlockPos>,
}

pub fn wire_block() -> Block {
    Block::RedstoneWire(RedstoneWire {
        north: RedstoneWireSide::Side,
        south: RedstoneWireSide::Side,
        east: RedstoneWireSide::Side,
        west: RedstoneWireSide::Side,
        power: 0,
    })
}

pub fn to_bdir(d: crate::celllib::Direction) -> BlockDirection {
    use crate::celllib::Direction as D;
    match d {
        D::North => BlockDirection::North,
        D::South => BlockDirection::South,
        D::East => BlockDirection::East,
        _ => BlockDirection::West,
    }
}

pub fn repeater_block(facing: crate::celllib::Direction) -> Block {
    Block::Repeater(Repeater { delay: 1, facing: to_bdir(facing), locked: false, powered: false })
}

pub fn lever_block() -> Block {
    Block::Lever { face: LeverFace::Floor, facing: BlockDirection::North, powered: false }
}

impl LatWorld {
    /// World big enough for block coords in [min, max] (inclusive).
    pub fn new(min: P3, max: P3) -> Self {
        let off = (8 - min.0, 8 - min.1, 8 - min.2);
        let cx = (max.0 + off.0 + 8) / 16 + 1;
        let cy = (max.1 + off.1 + 8) / 16 + 1;
        let cz = (max.2 + off.2 + 8) / 16 + 1;
        LatWorld { w: TestWorld::new(cx, cy, cz), off, placed: vec![] }
    }
    pub fn bp(&self, p: P3) -> BlockPos {
        BlockPos::new(p.0 + self.off.0, p.1 + self.off.1, p.2 + self.off.2)
    }
    pub fn set(&mut self, p: P3, b: Block) {
        let q = self.bp(p);
        self.w.set_block(q, b);
        self.placed.push(q);
    }
    pub fn get(&self, p: P3) -> Block {
        self.w.get_block(self.bp(p))
    }
    /// Place a block from a celllib/schematic block string.
    pub fn set_str(&mut self, p: P3, s: &str) {
        let b = crate::sim::mc::parse_block_string(s).unwrap_or_else(|| panic!("bad block string {s}"));
        self.set(p, b);
    }
    /// Neighbour-update every placed block, then settle.
    pub fn prime(&mut self) {
        let ps = std::mem::take(&mut self.placed);
        for p in &ps {
            let b = self.w.get_block(*p);
            mchprs_redstone::update(b, &mut self.w, *p);
        }
        self.placed = ps;
        self.settle(800);
    }
    pub fn tick(&mut self) {
        self.w.to_be_ticked.sort_by_key(|e| (e.ticks_left, e.tick_priority));
        for e in &mut self.w.to_be_ticked {
            e.ticks_left = e.ticks_left.saturating_sub(1);
        }
        while self.w.to_be_ticked.first().map_or(1, |e| e.ticks_left) == 0 {
            let e = self.w.to_be_ticked.remove(0);
            mchprs_redstone::tick(self.w.get_block(e.pos), &mut self.w, e.pos);
        }
    }
    pub fn settle(&mut self, max: u32) -> u32 {
        for t in 0..max {
            if self.w.to_be_ticked.is_empty() {
                return t;
            }
            self.tick();
        }
        max
    }
    /// Dust power 0-15, repeater 0/15, else -1.
    pub fn power_at(&self, p: P3) -> i32 {
        match self.get(p) {
            Block::RedstoneWire(w) => w.power as i32,
            Block::Repeater(r) => {
                if r.powered {
                    15
                } else {
                    0
                }
            }
            _ => -1,
        }
    }
    pub fn lever(&mut self, p: P3, on: bool) {
        let q = self.bp(p);
        let b = self.w.get_block(q);
        if let Block::Lever { powered, .. } = b {
            if powered != on {
                mchprs_redstone::on_use(b, &mut self.w, q);
            }
        } else {
            panic!("no lever at {:?}: {:?}", p, b);
        }
        self.settle(800);
    }
}
