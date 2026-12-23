//! Register-file hard macro (opt-in, not registered in the default library).
//!
//! 1 synchronous write port + 2 synchronous read ports, `2^abits` words of
//! `bits` bits. Two stacked 1W1R planes hold identical contents (both are
//! written together); plane p serves read port p. All plane-to-plane
//! connections are at the periphery, so the planes are y tiers.
//!
//! Storage is a repeater-lock latch array: one data repeater S per bit,
//! locked from its side by a lock repeater L that reads the word's lock row
//! LK (LK high = hold, LK low = transparent). A read gates S with a
//! subtract comparator C whose side is fed (normalised to 15) by a repeater
//! P reading the word's read-select row RSN (RSN low = selected): C emits S
//! only for the selected word, onto a wired-OR read bitline RBL.
//!
//! Layers inside one plane (component layer `c`):
//!   c    components, LK / RSN row wires (along x)
//!   c-1  row-wire supports, layer-change wires
//!   c-2  column lines WBL / RBL / decoder literals (along z), supports c-3
//! Column lines pass under the row-wire supports, so rows and columns never
//! meet in one layer. Layer changes: a two-step wire staircase along x
//! inside the storage row (z+2); C -> RBL through a solid hub Y that C
//! strong-powers, which powers the stub wire directly under it.
//!
//! Bit cell, origin = the WBL column (pitch PX x PZ):
//!   z+0  LK row wire
//!   z+1  L at x+3 (reads LK north, outputs south into S's side)
//!   z+2  WBL tap staircase along x: (x+1, c-1) -> (x+2, c); S (x+3, input
//!        west), C (x+4, rear west), Y (x+5) with the stub wire under it
//!   z+3  P at x+4 (reads RSN south, outputs north into C's side)
//!   z+4  RSN row wire
//!   column lines at c-2: WBL x+0, RBL x+6; x+7 is the gap to the next WBL.
//! Staircase rule that shaped this: a wire one layer down and one block
//! over connects to any wire whose headroom cell is free, so a layer-change
//! wire may not sit diagonal to a row wire (the first layout, with the tap
//! at (x+1, c-1, z+1), shorted LK to WBL through the LK row above it).
//!
//! Decoders: every address bit gives a true and an inverted literal column
//! line (pitch 4) beside the array; word r's LK row is the wired OR (through
//! diode repeaters) of the literals that MISMATCH r plus `nwen` = !WE |
//! C-delayed, so LK is low only for the addressed word, only while the
//! write window is open. RSN is the same OR over the read address, no
//! enable. The tap from a literal column into a row is the same two-step
//! staircase as the WBL tap, ending in a diode repeater into the row.
//!
//! Timing: all inputs are captured by `dff_fall` cells (rise capture,
//! Q changes after the fall). The write window opens `delta` rt after the
//! fall (after the captured address/data have settled) and closes `delta`
//! rt after the next rise, long before the flops change again at the fall.
//! Reads follow the captured read address; every output changes only after
//! the clock falls. A read of the word written at the same edge returns the
//! new data (write-first).

use super::{BlockPlacement, CellDef, CellPort, Direction, PortDirection, Pos3};
use std::collections::{BTreeMap, HashMap};

pub const PX: i32 = 8;
pub const PZ: i32 = 6;
/// Row lines get an inline repeater every `ROW_REP_EVERY` cells, column
/// lines every `COL_REP_EVERY` words.
pub const ROW_REP_EVERY: i32 = 2;
pub const COL_REP_EVERY: i32 = 2;

fn key(p: Pos3) -> (i32, i32, i32) {
    (p.x, p.y, p.z)
}

fn is_solid(s: &str) -> bool {
    s.contains("sandstone") || s == "minecraft:stone"
}

/// Collision-checked block map with per-wire net labels.
#[derive(Default, Clone)]
pub struct Builder {
    pub blocks: BTreeMap<(i32, i32, i32), String>,
    pub nets: HashMap<(i32, i32, i32), String>,
}

impl Builder {
    pub fn put(&mut self, p: Pos3, s: &str) {
        if let Some(old) = self.blocks.get(&key(p)) {
            assert!(old == s, "mem builder: {:?} already holds {} (wanted {})", p, old, s);
            return;
        }
        self.blocks.insert(key(p), s.to_string());
    }
    pub fn get(&self, p: Pos3) -> Option<&str> {
        self.blocks.get(&key(p)).map(|s| s.as_str())
    }
    pub fn wire(&mut self, x: i32, y: i32, z: i32) {
        self.put(Pos3::new(x, y, z), "minecraft:redstone_wire");
    }
    /// wire with a net label (checked by `check_nets`)
    pub fn wn(&mut self, x: i32, y: i32, z: i32, net: &str) {
        self.wire(x, y, z);
        let k = (x, y, z);
        if let Some(old) = self.nets.get(&k) {
            assert!(old == net, "mem builder: wire {:?} labelled {} and {}", k, old, net);
        }
        self.nets.insert(k, net.to_string());
    }
    pub fn solid(&mut self, x: i32, y: i32, z: i32) {
        self.put(Pos3::new(x, y, z), "minecraft:sandstone");
    }
    /// Repeater with INPUT side `facing` (codebase convention).
    pub fn rep(&mut self, x: i32, y: i32, z: i32, facing: &str, delay: u32) {
        self.put(
            Pos3::new(x, y, z),
            &format!("minecraft:repeater[facing={},delay={},locked=false,powered=false]", facing, delay),
        );
    }
    /// Subtract comparator with REAR (input) side `facing`.
    pub fn cmp(&mut self, x: i32, y: i32, z: i32, facing: &str) {
        self.put(
            Pos3::new(x, y, z),
            &format!("minecraft:comparator[facing={},mode=subtract,powered=false]", facing),
        );
    }
    /// Wall torch attached to the block on its `away`-opposite side
    /// (`facing` points away from the attach block).
    pub fn wall_torch(&mut self, x: i32, y: i32, z: i32, facing: &str) {
        self.put(Pos3::new(x, y, z), &format!("minecraft:redstone_wall_torch[facing={},lit=true]", facing));
    }
    pub fn add_blocks(&mut self, at: Pos3, blocks: &[BlockPlacement]) {
        for b in blocks {
            self.put(at + b.pos, &b.block);
        }
    }

    fn is_wire(&self, k: (i32, i32, i32)) -> bool {
        self.blocks.get(&k).map_or(false, |s| s.contains("redstone_wire"))
    }
    fn solid_at(&self, k: (i32, i32, i32)) -> bool {
        self.blocks.get(&k).map_or(false, |s| is_solid(s))
    }

    /// Dust connectivity (MCHPRS): flat cardinal neighbours, and a wire one
    /// up and one over when the block above the LOWER wire is not solid.
    /// Panics if one connected dust component carries two net labels.
    pub fn check_nets(&self) {
        let wires: Vec<(i32, i32, i32)> =
            self.blocks.iter().filter(|(_, s)| s.contains("redstone_wire")).map(|(k, _)| *k).collect();
        let idx: HashMap<(i32, i32, i32), usize> = wires.iter().enumerate().map(|(i, k)| (*k, i)).collect();
        let mut parent: Vec<usize> = (0..wires.len()).collect();
        fn find(p: &mut Vec<usize>, i: usize) -> usize {
            let mut r = i;
            while p[r] != r {
                r = p[r];
            }
            let mut j = i;
            while p[j] != r {
                let n = p[j];
                p[j] = r;
                j = n;
            }
            r
        }
        let mut join = |p: &mut Vec<usize>, a: usize, b: usize| {
            let (ra, rb) = (find(p, a), find(p, b));
            if ra != rb {
                p[ra] = rb;
            }
        };
        for (i, &(x, y, z)) in wires.iter().enumerate() {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let n = (x + dx, y, z + dz);
                if let Some(&j) = idx.get(&n) {
                    join(&mut parent, i, j);
                }
                let up = (x + dx, y + 1, z + dz);
                if self.is_wire(up) && !self.solid_at((x, y + 1, z)) {
                    join(&mut parent, i, idx[&up]);
                }
            }
        }
        let mut label: HashMap<usize, (String, (i32, i32, i32))> = HashMap::new();
        for (i, k) in wires.iter().enumerate() {
            let Some(net) = self.nets.get(k) else { continue };
            let r = find(&mut parent, i);
            if let Some((other, at)) = label.get(&r) {
                assert!(other == net, "mem builder: net {} at {:?} shorts to net {} at {:?}", net, k, other, at);
            } else {
                label.insert(r, (net.clone(), *k));
            }
        }
    }

    /// Add a sandstone support under every component that needs one; panics
    /// if the support cell is taken by a non-solid.
    pub fn finish(mut self) -> Vec<BlockPlacement> {
        let need: Vec<Pos3> = self
            .blocks
            .iter()
            .filter(|(_, s)| crate::sim::mc::needs_support(s))
            .map(|(k, _)| Pos3::new(k.0, k.1 - 1, k.2))
            .collect();
        for p in need {
            match self.get(p) {
                None => self.solid(p.x, p.y, p.z),
                // dust may also rest on glass (the one-way ladders of `wave.rs`)
                Some(s) if is_solid(s) || s == "minecraft:glass" => {}
                Some(s) => panic!("mem builder: support cell {:?} holds {}", p, s),
            }
        }
        self.check_nets();
        self.blocks
            .into_iter()
            .map(|(k, s)| BlockPlacement { pos: Pos3::new(k.0, k.1, k.2), block: s })
            .collect()
    }
}

/// Line endpoints of one plane (all in builder coordinates).
#[derive(Debug, Clone, Default)]
pub struct PlaneIo {
    /// first wire of each bit's WBL (north end, layer c-2); drive from z-1
    pub wbl_in: Vec<Pos3>,
    /// first wire of each word's LK row (west end, layer c); drive from x-1
    pub lk_in: Vec<Pos3>,
    /// RSN row driver end (east end for `rsn_from_east`, else west)
    pub rsn_in: Vec<Pos3>,
    /// last wire of each bit's RBL (south end, layer c-2)
    pub rbl_out: Vec<Pos3>,
    /// storage repeater S of (word, bit)
    pub store: Vec<Vec<Pos3>>,
    pub x_end: i32,
    pub z_end: i32,
}

#[derive(Debug, Clone)]
pub struct PlaneSpec {
    pub tag: String,
    pub x0: i32,
    pub c: i32,
    pub z0: i32,
    pub words: i32,
    pub bits: i32,
    /// LK rows run from `lk_west` (inclusive) to the array's east end
    pub lk_west: i32,
    /// RSN rows run from the array's west end to `rsn_east`; driven from
    /// the east when `rsn_east` > the array end, else from x0-1
    pub rsn_east: Option<i32>,
    /// x columns (in the row's driving direction) where extra inline row
    /// repeaters go outside the array
    pub lk_reps: Vec<i32>,
    pub rsn_reps: Vec<i32>,
}

/// One 1W1R plane. Origin (x0, c, z0) = the WBL column of bit 0 at word 0's
/// LK row. Column lines start at z0-1 (one lead-in wire).
pub fn plane(b: &mut Builder, sp: &PlaneSpec) -> PlaneIo {
    let (x0, c, z0, words, bits) = (sp.x0, sp.c, sp.z0, sp.words, sp.bits);
    let lo = c - 2;
    let x_end = x0 + bits * PX - 2; // RBL column of the last bit
    let z_end = z0 + words * PZ - 1;
    let mut io = PlaneIo { x_end, z_end, ..Default::default() };
    let t = &sp.tag;
    let in_array_rep = |x: i32| {
        let cell = (x - x0).div_euclid(PX);
        let off = (x - x0).rem_euclid(PX);
        x >= x0 && off == 6 && cell % ROW_REP_EVERY == ROW_REP_EVERY - 1 && cell < bits
    };
    for r in 0..words {
        let zb = z0 + r * PZ;
        // LK: west -> east
        let net = format!("{}LK{}", t, r);
        io.lk_in.push(Pos3::new(sp.lk_west, c, zb));
        for x in sp.lk_west..=x_end {
            if in_array_rep(x) || sp.lk_reps.contains(&x) {
                b.rep(x, c, zb, "west", 1);
            } else {
                b.wn(x, c, zb, &net);
            }
        }
        // RSN
        let net = format!("{}RSN{}", t, r);
        let z = zb + 4;
        match sp.rsn_east {
            Some(east) => {
                io.rsn_in.push(Pos3::new(east, c, z));
                for x in (x0 - 1)..=east {
                    if in_array_rep(x) || sp.rsn_reps.contains(&x) {
                        b.rep(x, c, z, "east", 1);
                    } else {
                        b.wn(x, c, z, &net);
                    }
                }
            }
            None => {
                io.rsn_in.push(Pos3::new(x0 - 1, c, z));
                for x in (x0 - 1)..=x_end {
                    if in_array_rep(x) {
                        b.rep(x, c, z, "west", 1);
                    } else {
                        b.wn(x, c, z, &net);
                    }
                }
            }
        }
    }
    for bit in 0..bits {
        let xb = x0 + bit * PX;
        io.wbl_in.push(Pos3::new(xb, lo, z0 - 1));
        io.rbl_out.push(Pos3::new(xb + 6, lo, z_end));
        for (dx, name) in [(0, "WBL"), (6, "RBL")] {
            let x = xb + dx;
            let net = format!("{}{}{}", t, name, bit);
            column(b, x, lo, z0 - 1, z_end, z0, words, &net, &[]);
        }
    }
    for r in 0..words {
        let zb = z0 + r * PZ;
        let mut row = Vec::new();
        for bit in 0..bits {
            let x = x0 + bit * PX;
            let wbl = format!("{}WBL{}", t, bit);
            // WBL tap staircase along x inside the storage row
            b.wn(x + 1, c - 1, zb + 2, &wbl);
            b.wn(x + 2, c, zb + 2, &wbl);
            // L reads LK (north) and locks S from the north
            b.rep(x + 3, c, zb + 1, "north", 1);
            // S: input west (the tap wire), output east into C's rear
            b.rep(x + 3, c, zb + 2, "west", 1);
            row.push(Pos3::new(x + 3, c, zb + 2));
            // C rear = S; side north = air, side south = P
            b.cmp(x + 4, c, zb + 2, "west");
            b.rep(x + 4, c, zb + 3, "south", 1);
            // hub Y, stub under it, stepping down-east onto RBL
            b.solid(x + 5, c, zb + 2);
            b.wn(x + 5, c - 1, zb + 2, &format!("{}RBL{}", t, bit));
        }
        io.store.push(row);
    }
    io
}

/// A column line along z at (x, y) from z_a to z_b with an inline repeater
/// (input north) at word offset 4 of every COL_REP_EVERY-th word, and at
/// every z in `extra`.
fn column(b: &mut Builder, x: i32, y: i32, z_a: i32, z_b: i32, z0: i32, words: i32, net: &str, extra: &[i32]) {
    for z in z_a..=z_b {
        let word = (z - z0).div_euclid(PZ);
        let off = (z - z0).rem_euclid(PZ);
        if extra.contains(&z) || (z >= z0 && off == 4 && word % COL_REP_EVERY == COL_REP_EVERY - 1 && word < words) {
            b.rep(x, y, z, "north", 1);
        } else {
            b.wn(x, y, z, net);
        }
    }
}

/// Tap from a literal column at (xl, c-2) into row (z = zr) of a plane:
/// staircase along x in the storage row zb+2, then a diode repeater at
/// (xl+2, c) pointing into the row (north for LK rows at zb, south for RSN
/// rows at zb+4).
pub(crate) fn row_tap(b: &mut Builder, xl: i32, c: i32, zb: i32, to_lk: bool, net: &str) {
    b.wn(xl + 1, c - 1, zb + 2, net);
    b.wn(xl + 2, c, zb + 2, net);
    if to_lk {
        b.rep(xl + 2, c, zb + 1, "south", 1);
    } else {
        b.rep(xl + 2, c, zb + 3, "north", 1);
    }
}

/// Generator parameters.
#[derive(Debug, Clone)]
pub struct RfSpec {
    pub abits: i32,
    pub bits: i32,
    /// delay-4 repeaters in the write-window delay chain
    pub delay_reps: i32,
    /// 0 = flat (the body spans the pin layer and the routing layers);
    /// D > 0 = tier: the body sits D blocks below the pin layer and every
    /// pin is brought up to y = 0 by a staircase riser (see `tierize`)
    pub tier: i32,
}

/// Everything the tests and the flow need besides the CellDef.
#[derive(Debug, Clone)]
pub struct RfMeta {
    pub planes: [PlaneIo; 2],
    /// clock pin position of every input flop, by port name
    pub flop_c: Vec<(String, Pos3)>,
    pub words: i32,
}

const ZF: i32 = 5; // flop row (dff_fall origin z)
const Y_PLANE: [i32; 2] = [2, 6];

/// Build the register-file macro.
pub fn regfile(spec: &RfSpec) -> (CellDef, RfMeta) {
    let (ab, bits) = (spec.abits, spec.bits);
    let words = 1 << ab;
    let mut b = Builder::default();
    let mut ports: Vec<CellPort> = Vec::new();
    let mut flop_c = Vec::new();
    let w0 = 4; // west margin (Cd chain at x=2)
    let slot_x = |s: i32| w0 + PX * s;
    // slots: 0 = WE, 1..=ab = WA, then bits, then RA1 (ab), RA2 (ab)
    let s_arr = 1 + ab;
    let s_ra = s_arr + bits;
    let n_slots = s_ra + 2 * ab;
    let x0 = slot_x(s_arr);
    let z0 = 30; // array origin (word 0 LK row)
    let ff = super::seq::dff_fall();

    // ---- input pins, flops, clock spine
    let xc = slot_x(s_arr + bits / 2) + 3; // clock pin between two WD pins
    let slot_name = |s: i32| -> String {
        if s == 0 {
            "WE".into()
        } else if s <= ab {
            format!("WA[{}]", s - 1)
        } else if s < s_ra {
            format!("WD[{}]", s - s_arr)
        } else if s < s_ra + ab {
            format!("RA1[{}]", s - s_ra)
        } else {
            format!("RA2[{}]", s - s_ra - ab)
        }
    };
    for s in 0..n_slots {
        let x = slot_x(s);
        let name = slot_name(s);
        let d = format!("d:{}", name);
        for z in 0..ZF {
            b.wn(x + 1, 0, z, &d);
        }
        ports.push(in_port_at(&name, x + 1, 0));
        b.add_blocks(Pos3::new(x, 0, ZF), &ff.blocks);
        // clock drop from the spine (y=2, z=2) into the C pin (x+5, 0, ZF)
        b.wn(x + 5, 1, 3, "clk");
        b.wn(x + 5, 0, 4, "clk");
        flop_c.push((name, Pos3::new(x + 5, 0, ZF)));
    }
    // spine along x at (.., 2, 2) from x=2 to the last drop; inline
    // repeaters at every slot's x+3 and on both sides of the clock pin,
    // pointing away from it
    let x_last = slot_x(n_slots - 1) + 5;
    for x in 2..=x_last {
        let off = (x - w0).rem_euclid(PX);
        if (x >= w0 && off == 3 && x != xc) || x == xc - 1 || x == xc + 1 {
            // (xc +- 1: the C pin itself must only feed a short stub - a
            // bare spine section to the next slot's drop and flop C tree
            // needed strength 16 at the pin, which no route can deliver)
            b.rep(x, 2, 2, if x < xc { "east" } else { "west" }, 1);
        } else {
            b.wn(x, 2, 2, "clk");
        }
    }
    b.wn(xc, 0, 0, "clk");
    b.wn(xc, 1, 1, "clk");
    ports.push(in_port_at("C", xc, 0));

    // ---- periphery under the flops: true/inverted literal lines
    // literal columns: slot x (true), slot x+4 (inverted); they start at
    // z=13 (true) / 14 (inverted)
    let zq = ZF + 6; // flop Q z
    let lit = |s: i32, inv: bool| slot_x(s) + if inv { 4 } else { 0 };
    let lit_net = |s: i32, inv: bool| format!("{}{}", if inv { "n" } else { "" }, slot_name(s));
    for s in 0..n_slots {
        let x = slot_x(s);
        let name = slot_name(s);
        let q = if s >= s_arr && s < s_ra { format!("q:{}", name) } else { name.clone() };
        b.wn(x + 1, 0, zq + 1, &q);
        if s >= s_arr && s < s_ra {
            continue; // WD: handled with the WBL feed below
        }
        let need_true = s != 0;
        if need_true {
            b.wn(x, 0, zq + 1, &q);
        }
        // inverter: wire into solid (x+4, zq+1), wall torch south of it
        b.wn(x + 2, 0, zq + 1, &q);
        b.wn(x + 3, 0, zq + 1, &q);
        b.solid(x + 4, 0, zq + 1);
        b.wall_torch(x + 4, 0, zq + 2, "south");
    }
    // literal lines from the flops down to the array end (y=0), and the
    // risers to y=4 for the plane-2 copies (west lines and RA2 lines)
    let z_arr_end = z0 + words * PZ - 1;
    let zr = zq + 6; // riser start
    let lit_reps = [zq + 4, z0 - 4];
    for s in 0..n_slots {
        if s >= s_arr && s < s_ra {
            continue;
        }
        for inv in [false, true] {
            if s == 0 && !inv {
                continue;
            }
            let xl = lit(s, inv);
            let net = lit_net(s, inv);
            let z_start = if inv { zq + 3 } else { zq + 2 };
            let west = s < s_arr;
            let ra2 = s >= s_ra + ab;
            // y=0 line: full length for west and RA1, stub to the riser for RA2
            let z_stop = if ra2 { zr } else { z_arr_end };
            // (the window chain merges into nwen at z = zq+5, below)
            column(&mut b, xl, 0, z_start, z_stop, z0, words, &net, &lit_reps);
            if west || ra2 {
                // riser at xl+1: (xl+1,0,zr) then up along z, top west to xl
                b.wn(xl + 1, 0, zr, &net);
                for k in 1..=4 {
                    b.wn(xl + 1, k, zr + k, &net);
                }
                b.wn(xl, 4, zr + 4, &net);
                column(&mut b, xl, 4, zr + 5, z_arr_end, z0, words, &net, &lit_reps);
            }
        }
    }
    // write window: clock -> stair down at x=2 -> delay chain south -> diode
    // into the nwen line (slot 0 inverted column) at z = zq+4
    b.wn(2, 1, 3, "clk");
    b.wn(2, 0, 4, "clk");
    let zw = zq + 5;
    let mut z = 5;
    let mut reps = 0;
    while z < zw {
        if reps < spec.delay_reps && z % 2 == 1 {
            b.rep(2, 0, z, "north", 4);
            reps += 1;
        } else {
            b.wn(2, 0, z, "cd");
        }
        z += 1;
    }
    assert_eq!(reps, spec.delay_reps, "delay chain too short");
    b.wn(2, 0, zw, "cd");
    for x in 3..lit(0, true) - 1 {
        b.wn(x, 0, zw, "cd");
    }
    b.rep(lit(0, true) - 1, 0, zw, "west", 1);

    // ---- WBL feeds: WD flop Q -> WBL1 (y=0) and riser -> WBL2 (y=4)
    for bit in 0..bits {
        let s = s_arr + bit;
        let xb = slot_x(s);
        let q = format!("q:{}", slot_name(s));
        let (n1, n2) = (format!("p0WBL{}", bit), format!("p1WBL{}", bit));
        // split at (xb+1, zq+1): west to xb (WBL1), east to xb+2 (riser)
        b.wn(xb, 0, zq + 1, &q);
        b.wn(xb + 2, 0, zq + 1, &q);
        b.rep(xb, 0, zq + 2, "north", 1);
        column(&mut b, xb, 0, zq + 3, z0 - 1, z0, words, &n1, &[z0 - 4]);
        b.rep(xb + 2, 0, zq + 2, "north", 1);
        b.wn(xb + 2, 0, zq + 3, &n2);
        for k in 1..=4 {
            b.wn(xb + 2, k, zq + 3 + k, &n2);
        }
        b.wn(xb + 1, 4, zq + 7, &n2);
        b.wn(xb, 4, zq + 7, &n2);
        column(&mut b, xb, 4, zq + 8, z0 - 1, z0, words, &n2, &[z0 - 4]);
    }
    let _ = n_slots;

    // ---- planes and decoder taps
    let east_end = slot_x(n_slots - 1) + 6;
    let mut planes: Vec<PlaneIo> = Vec::new();
    for p in 0..2 {
        let c = Y_PLANE[p];
        let lk_reps: Vec<i32> = (0..s_arr).map(|s| slot_x(s) + 7).collect();
        let rsn_reps: Vec<i32> = (s_ra..n_slots).map(|s| slot_x(s) + 3).collect();
        let sp = PlaneSpec {
            tag: format!("p{}", p),
            x0,
            c,
            z0,
            words,
            bits,
            lk_west: slot_x(0) + 2,
            rsn_east: Some(east_end),
            lk_reps,
            rsn_reps,
        };
        // the WBL lead-in wire at z0-1 is part of the feed column
        let io = plane(&mut b, &sp);
        for r in 0..words {
            let zb = z0 + r * PZ;
            // LK taps: nwen + mismatching write-address literals
            row_tap(&mut b, lit(0, true), c, zb, true, &lit_net(0, true));
            for i in 0..ab {
                let inv = (r >> i) & 1 == 1;
                row_tap(&mut b, lit(1 + i, inv), c, zb, true, &lit_net(1 + i, inv));
            }
            // RSN taps: mismatching read-address literals of this plane's port
            for i in 0..ab {
                let inv = (r >> i) & 1 == 1;
                let s = s_ra + p as i32 * ab + i;
                row_tap(&mut b, lit(s, inv), c, zb, false, &lit_net(s, inv));
            }
        }
        planes.push(io);
    }

    // ---- outputs: RD1[b] at xb+6, RD2[b] at xb+2, south edge
    let zs = z_arr_end + 1;
    let depth = zs + 7;
    for bit in 0..bits {
        let xb = slot_x(s_arr + bit);
        let (n1, n2) = (format!("p0RBL{}", bit), format!("p1RBL{}", bit));
        for z in zs..zs + 5 {
            b.wn(xb + 6, 0, z, &n1);
        }
        b.rep(xb + 6, 0, zs + 5, "north", 1);
        b.wn(xb + 6, 0, zs + 6, &format!("o:RD1[{}]", bit));
        ports.push(out_port_at(&format!("RD1[{}]", bit), xb + 6, depth - 1));
        for x in (xb + 2)..=(xb + 6) {
            b.wn(x, 4, zs, &n2);
        }
        for k in 1..=4 {
            b.wn(xb + 2, 4 - k, zs + k, &n2);
        }
        b.rep(xb + 2, 0, zs + 5, "north", 1);
        b.wn(xb + 2, 0, zs + 6, &format!("o:RD2[{}]", bit));
        ports.push(out_port_at(&format!("RD2[{}]", bit), xb + 2, depth - 1));
    }

    let width = east_end + 2;
    let mut meta_planes = planes;
    let mut height = 8;
    let mut depth = depth;
    if spec.tier > 0 {
        let (nb, d_new) = tierize(&b, &mut ports, &mut meta_planes, &mut flop_c, spec.tier, depth);
        b = nb;
        depth = d_new;
        height = spec.tier + 8;
    }
    let blocks = b.finish();
    let def = CellDef {
        name: format!("$__AGNI_RF_{}x{}_", words, bits),
        width,
        height,
        depth,
        delay_ticks: 0,
        ports,
        blocks,
    };
    let [p0, p1]: [PlaneIo; 2] = meta_planes.try_into().unwrap();
    (def, RfMeta { planes: [p0, p1], flop_c, words })
}

/// Tier geometry: the flat body moves to y - D and z + `TIER_ZN(D)`; every
/// input pin gets a riser going north and up, every output pin one going
/// south and up, so all pins are at y = 0 on the north (z = 0) and south
/// (z = depth - 1) faces, like a standard cell. Riser of an input pin at x:
///   z=0 pin wire (y 0), z=1 repeater (input north), z=2 wire (y 0),
///   z=2+k wire at y=-k (k = 1..D, descending staircase), z=3+D repeater at
///   y=-D, z=4+D the old pin (body z = 0)
/// so the router needs strength 1 at the pin and the old pin gets 15.
/// Output riser from the old pin (body z = d0-1, strength 15): climbing
/// staircase z+k at y=-D+k (k = 1..D), then a repeater and the new pin wire
/// at y = 0 (drive 15). Rises at x pitch >= 2 never touch each other; only
/// the top few steps (y >= -5) are inside the routing grid (y >= -4) and
/// need a keep-out strip in the logic tier (`logic_keepout`).
pub(crate) fn tierize(
    b: &Builder,
    ports: &mut [CellPort],
    planes: &mut [PlaneIo],
    flop_c: &mut [(String, Pos3)],
    d: i32,
    d0: i32,
) -> (Builder, i32) {
    let zn = d + 4;
    let sh = Pos3::new(0, -d, zn);
    let mut nb = Builder::default();
    for (k, s) in &b.blocks {
        nb.put(Pos3::new(k.0, k.1, k.2) + sh, s);
    }
    for (k, n) in &b.nets {
        nb.nets.insert((k.0, k.1 - d, k.2 + zn), n.clone());
    }
    for pl in planes.iter_mut() {
        for v in [&mut pl.wbl_in, &mut pl.lk_in, &mut pl.rsn_in, &mut pl.rbl_out] {
            for q in v.iter_mut() {
                *q = *q + sh;
            }
        }
        for w in pl.store.iter_mut() {
            for q in w.iter_mut() {
                *q = *q + sh;
            }
        }
        pl.z_end += zn;
    }
    for (_, q) in flop_c.iter_mut() {
        *q = *q + sh;
    }
    let depth = zn + d0 + d + 2;
    for p in ports.iter_mut() {
        let x = p.position.x;
        assert_eq!(p.position.y, 0);
        match p.direction {
            PortDirection::Input => {
                assert_eq!(p.position.z, 0);
                let (t, r) = (format!("t:{}", p.name), format!("r:{}", p.name));
                nb.wn(x, 0, 0, &t);
                nb.rep(x, 0, 1, "north", 1);
                nb.wn(x, 0, 2, &r);
                for k in 1..=d {
                    nb.wn(x, -k, 2 + k, &r);
                }
                nb.rep(x, -d, 3 + d, "north", 1);
                p.position = Pos3::new(x, 0, 0);
            }
            PortDirection::Output => {
                assert_eq!(p.position.z, d0 - 1);
                let z_old = zn + d0 - 1;
                let o = nb.nets.get(&(x, -d, z_old)).cloned().expect("output pin wire");
                for k in 1..=d {
                    nb.wn(x, -d + k, z_old + k, &o);
                }
                nb.rep(x, 0, z_old + d + 1, "north", 1);
                nb.wn(x, 0, z_old + d + 2, &format!("p{}", o));
                assert_eq!(z_old + d + 2, depth - 1);
                p.position = Pos3::new(x, 0, depth - 1);
            }
        }
    }
    (nb, depth)
}

/// Lowest y the logic tier uses: routed wires go down to y = -3 on supports
/// at -4, and one block of air keeps them apart from anything below.
pub const LOGIC_TIER_MIN_Y: i32 = -5;

/// Footprint rectangles `(x0, z0, x1, z1)` (inclusive, cell-relative) that
/// standard cells and routes must keep out of: the bounding box of each
/// z-run of blocks at y >= `LOGIC_TIER_MIN_Y`. A flat macro gives its whole
/// footprint; a tier macro only its two riser strips.
pub fn logic_keepout(def: &CellDef) -> Vec<[i32; 4]> {
    let mut by_z: BTreeMap<i32, (i32, i32)> = BTreeMap::new();
    for bp in &def.blocks {
        if bp.pos.y >= LOGIC_TIER_MIN_Y {
            let e = by_z.entry(bp.pos.z).or_insert((bp.pos.x, bp.pos.x));
            e.0 = e.0.min(bp.pos.x);
            e.1 = e.1.max(bp.pos.x);
        }
    }
    let mut out: Vec<[i32; 4]> = Vec::new();
    for (z, (x0, x1)) in by_z {
        match out.last_mut() {
            Some(r) if r[3] + 1 == z => {
                r[0] = r[0].min(x0);
                r[2] = r[2].max(x1);
                r[3] = z;
            }
            _ => out.push([x0, z, x1, z]),
        }
    }
    out
}

pub(crate) fn in_port_at(name: &str, x: i32, z: i32) -> CellPort {
    CellPort {
        name: name.into(),
        direction: PortDirection::Input,
        position: Pos3::new(x, 0, z),
        facing: Direction::North,
        min_strength: 1,
        drive_strength: 15,
    }
}

pub(crate) fn out_port_at(name: &str, x: i32, z: i32) -> CellPort {
    CellPort {
        name: name.into(),
        direction: PortDirection::Output,
        position: Pos3::new(x, 0, z),
        facing: Direction::South,
        min_strength: 1,
        drive_strength: 15,
    }
}

/// MCHPRS-measured timing of one generated shape, relative to the macro's
/// C pin (`mem_tests`: `mem_rf_*_timing` for the windows and access,
/// `mem_rf_clocked_sweep` for the clock). Only measured shapes may be used
/// in the flow: the proofs are what lets DRC/STA trust the macro body.
#[derive(Debug, Clone, Copy)]
pub struct RfTiming {
    /// RD outputs final this long after C falls (worst measured + guard)
    pub access: i32,
    /// inputs must be stable from `setup` rt before C rises ...
    pub setup: i32,
    /// ... until `hold` rt after (internal clock skew 1..25 rt)
    pub hold: i32,
    /// shortest proven clock high time
    pub min_high: i32,
}

/// Guard added to every measured edge.
pub const GUARD: i32 = 4;

pub fn measured(abits: i32, bits: i32, tier: i32) -> Option<RfTiming> {
    // (abits, bits, access after fall, setup, hold, min high), measured
    const M: [(i32, i32, i32, i32, i32, i32); 2] = [(2, 4, 30, 1, 5, 30), (5, 32, 78, 1, 25, 50)];
    // the same, tier geometry (TIER_D): C and inputs +2 rt of riser
    // repeaters, outputs +1. 32x32: clock arrival 3..28 rt, access 80 /
    // write-first 81, window setup 1 / hold 25; clocked high 48 passes,
    // 45 fails, low >= 82 (high 80: period 162 passes, 160 fails).
    // 4x4: access 27 / 33, setup 1 / hold 5, high 20..60 pass.
    const MT: [(i32, i32, i32, i32, i32, i32); 2] = [(2, 4, 33, 1, 5, 30), (5, 32, 81, 1, 25, 50)];
    let table: &[(i32, i32, i32, i32, i32, i32)] = match tier {
        0 => &M,
        TIER_D => &MT,
        _ => return None,
    };
    table.iter().find(|m| m.0 == abits && m.1 == bits).map(|m| RfTiming {
        access: m.2 + GUARD,
        setup: m.3 + GUARD,
        hold: m.4 + GUARD,
        min_high: m.5 + GUARD,
    })
}

/// `$__AGNI_RF_{words}x{bits}_` -> (abits, bits)
pub fn parse_name(t: &str) -> Option<(i32, i32)> {
    let s = t.strip_prefix("$__AGNI_RF_")?.strip_suffix('_')?;
    let (w, b) = s.split_once('x')?;
    let (w, b): (i32, i32) = (w.parse().ok()?, b.parse().ok()?);
    if w < 2 || w & (w - 1) != 0 {
        return None;
    }
    Some((w.trailing_zeros() as i32, b))
}

/// What a generated macro is (its layout metadata).
#[derive(Debug, Clone)]
pub enum MacroKind {
    /// 2R1W register file (`regfile`)
    Rf(std::sync::Arc<RfMeta>),
    /// ROM (`rom::rom`), contents in the metadata
    Rom(std::sync::Arc<super::rom::RomMeta>),
    /// tape bank (`bank::bank`): a ROM with a read enable and, with LATENCY
    /// 2, an output row; its own timing besides `MacroInfo::timing`
    /// (= `BankTiming::rf`)
    Tape(std::sync::Arc<super::bank::BankMeta>, super::bank::BankTiming),
    /// 1R1W RAM of stacked planes (`ram::ram`)
    Ram(std::sync::Arc<super::ram::RamMeta>),
    /// shift loop (`shift::shift`)
    Shift(std::sync::Arc<super::shift::ShiftMeta>),
}

/// A generated macro as the flow uses it.
#[derive(Debug, Clone)]
pub struct MacroInfo {
    pub timing: RfTiming,
    pub kind: MacroKind,
    /// 0 = flat (edge mode), else the body's depth below the pin layer
    pub tier: i32,
    /// cell-relative (x0, z0, x1, z1) rectangles closed to the logic tier
    pub keepout: Vec<[i32; 4]>,
}

impl MacroInfo {
    /// The tape bank's own timing (None for the other macros).
    pub fn tape(&self) -> Option<&super::bank::BankTiming> {
        match &self.kind {
            MacroKind::Tape(_, t) => Some(t),
            _ => None,
        }
    }
    /// Raw (no margin) least period the macro works at by itself: a tape
    /// bank with an output row takes the word launched by one fall of C at
    /// the next fall (`BankTiming::period_floor`); 0 for every other macro.
    pub fn period_floor(&self) -> i32 {
        self.tape().map_or(0, |t| t.period_floor)
    }
    /// Earliest change of an output after C falls, if the macro states one
    /// (else the caller's bound: the input flop's clock-to-Q).
    pub fn out_min(&self) -> Option<i32> {
        self.tape().map(|t| t.d_min)
    }
    /// Bound on the macro's scheduled block ticks in one game tick (0 =
    /// not stated).
    pub fn tick_peak(&self) -> u32 {
        self.tape().map_or(0, |t| t.tick_peak)
    }
}

/// Depth of the macro body below the pin layer in tier mode: the body's
/// top (body y 6) lands at -6, one air block under the lowest routed
/// support (y -4) plus `LOGIC_TIER_MIN_Y`.
pub const TIER_D: i32 = 12;

/// Macro placement mode: `AGNI_MACRO_PLACE=tier` (default) puts the body
/// on its own tier under the logic; `edge` keeps the flat body, which gpl
/// snaps to the nearer west/east die edge.
pub fn macro_tier() -> i32 {
    match crate::config::get().macros.placement {
        crate::config::MacroPlace::Edge => 0,
        crate::config::MacroPlace::Tier => TIER_D,
    }
}
