//! Pitch-2 track lattice routing fabric ("G1") with PathFinder.
//!
//! Every routing move is a pre-verified block template (`geom`), so the only
//! conflict left between nets is positional overuse, which PathFinder's
//! present/history costs drive to zero. Selected with `--fabric lattice`;
//! the maze router in `crate::router` is untouched.

pub mod geom;
pub mod world;

#[cfg(test)]
mod fuzz_tests;
