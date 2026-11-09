//! Pitch-2 track lattice "G1": geometry, positional requirements and move
//! templates. Verified in MCHPRS by `fuzz_tests` (port of the architecture
//! study's `lattice_fuzz.rs`).
//!
//! Lattice node (i, j, k) is block (2i, 2k, 2j). Wires sit only at even y;
//! odd y holds supports and via steps. In-layer edge (i,j,k)-(i+1,j,k) is the
//! edge block (2i+1, 2k, 2j). A via from lower node a (layer k) to upper node b
//! (layer k+1, one lattice step d away) is:
//!
//! ```text
//!            x = 2i            2i+1              2i+2
//! y=2k+2     AIR (node above a)   AIR (upper edge)    b
//! y=2k+1     NON-SOLID            step wire           STONE (landing support)
//! y=2k       a                    STONE (lower edge)  L2 (any net)
//! ```
//!
//! Every routing move is a template of positional requirements; two moves
//! conflict exactly when their requirements at some block are incompatible.
//! That is the resource model PathFinder negotiates over.

/// Lattice node (i, j, k): block (2i, 2k, 2j).
pub type N = (i32, i32, i32);
/// Block position (x, y, z).
pub type P3 = (i32, i32, i32);

pub fn pos(n: N) -> P3 {
    (2 * n.0, 2 * n.2, 2 * n.1)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Mv {
    Flat,
    Up,
    Down,
}

/// What a move (or a cell) needs at one block position.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Req {
    /// redstone dust (or a repeater) of this net
    Wire(u32),
    /// a solid block (via step support, landing support, cell support)
    Stone,
    /// any support block (stone, or glass where `NonSolid` is also claimed)
    SupportAny,
    /// must not be solid (air or glass): staircase headroom, block above a torch
    NonSolid,
    /// must be empty
    Air,
    /// anything except routing dust (blocks near cells)
    NoWire,
    /// a block belonging to a placed cell; exclusive
    Cell,
}

/// Pairwise compatibility of two requirements at the same position.
pub fn pair_ok(a: Req, b: Req) -> bool {
    use Req::*;
    match (a, b) {
        (Cell, _) | (_, Cell) => false,
        (Wire(x), Wire(y)) => x == y,
        (Wire(_), _) | (_, Wire(_)) => false,
        (NoWire, _) | (_, NoWire) => true,
        (Stone, NonSolid) | (NonSolid, Stone) => false,
        (Stone, Air) | (Air, Stone) => false,
        (Air, SupportAny) | (SupportAny, Air) => false,
        _ => true,
    }
}

/// Is `r` compatible with every requirement already claimed at a position?
pub fn compatible(existing: &[Req], r: Req) -> bool {
    existing.iter().all(|&q| pair_ok(q, r))
}

pub fn node_tpl(v: N, net: u32, out: &mut Vec<(P3, Req)>) {
    let p = pos(v);
    out.push((p, Req::Wire(net)));
    out.push(((p.0, p.1 - 1, p.2), Req::SupportAny));
}

/// Negative-control mutations of the via template (fuzz only):
/// 1 = forget the blocked node above the lower end, 2 = landing support may be
/// glass, 3 = step support may be glass. 0 = the verified template.
pub fn move_tpl_m(u: N, v: N, k: Mv, net: u32, mutate: u32, out: &mut Vec<(P3, Req)>) {
    let (pu, pv) = (pos(u), pos(v));
    node_tpl(v, net, out);
    match k {
        Mv::Flat => {
            let m = ((pu.0 + pv.0) / 2, pu.1, (pu.2 + pv.2) / 2);
            out.push((m, Req::Wire(net)));
            out.push(((m.0, m.1 - 1, m.2), Req::SupportAny));
        }
        Mv::Up | Mv::Down => {
            let (l, h) = if k == Mv::Up { (pu, pv) } else { (pv, pu) };
            let mx = (l.0 + h.0) / 2;
            let mz = (l.2 + h.2) / 2;
            out.push(((mx, l.1 + 1, mz), Req::Wire(net))); // step
            out.push(((mx, l.1, mz), if mutate == 3 { Req::SupportAny } else { Req::Stone })); // step support = lower edge
            out.push(((h.0, h.1 - 1, h.2), if mutate == 2 { Req::SupportAny } else { Req::Stone })); // landing support
            out.push(((mx, l.1 + 2, mz), Req::Air)); // headroom over step = upper edge block
            out.push(((l.0, l.1 + 1, l.2), Req::NonSolid)); // headroom over lower end
            if mutate != 1 {
                out.push(((l.0, l.1 + 2, l.2), Req::Air)); // node above lower end: blocked
            }
        }
    }
}

pub fn move_tpl(u: N, v: N, k: Mv, net: u32, out: &mut Vec<(P3, Req)>) {
    move_tpl_m(u, v, k, net, 0, out)
}

/// The dust/repeater block of a flat edge u-v.
pub fn edge_block(u: N, v: N) -> P3 {
    (u.0 + v.0, 2 * u.2, u.1 + v.1)
}

/// The step-wire block of a via between u and v.
pub fn step_block(u: N, v: N) -> P3 {
    (u.0 + v.0, 2 * u.2.min(v.2) + 1, u.1 + v.1)
}

/// Repeater `facing` (= INPUT side, MCHPRS convention) for signal flowing
/// from u to v along a flat edge.
pub fn rep_facing(u: N, v: N) -> crate::celllib::Direction {
    use crate::celllib::Direction as D;
    match (v.0 - u.0, v.1 - u.1) {
        (1, 0) => D::West,
        (-1, 0) => D::East,
        (0, 1) => D::North,
        _ => D::South,
    }
}

pub const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
