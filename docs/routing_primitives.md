# Verified routing primitives (real MCHPRS, rev 8734f72)

All structures are built block-by-block in `mchprs_world::testing::TestWorld`,
driven by levers, ticked with the same dispatch loop as `McSim::tick`, and
checked at several input strengths and both input levels, plus crosstalk with a
neighbouring net. Source: `src/sim/prim_tests.rs`
(`cargo test --release prim_tests -- --nocapture --test-threads=1` prints the raw
`PRIM|`, `PAIR|`, `CROSS|`, `BUS|`, `ISO|`, `BLK|` lines used below).

Conventions: x east, z south, y up. "ticks" are redstone ticks (repeater delay 1 =
1 tick). Footprint is W(x) x H(y) x D(z) *including* support blocks. "Input
strengths" were produced by lead-in wires of n blocks (strength 15-n).

## Engine facts (read from MCHPRS source + confirmed by the tests)

* Dust-to-dust power is computed from **all six faces plus diagonals**:
  - horizontal neighbour wire (always),
  - diagonal **up**: neighbour column's top wire is read iff the wire's own
    up-block is **not solid** AND the neighbour block is **not transparent**,
  - diagonal **down**: neighbour column's lower wire is read iff the neighbour
    block is **not solid**,
  - **wire directly above/below wire conducts** (`calculate_power` loops over
    Top/Bottom). This is NOT vanilla (vanilla dust cannot sit on dust), so it is
    only a negative test here (`cross_wire_stack_negative`, `stack_dy1_direct`).
* `is_solid()` blocks: sandstone, stone, concrete/wool/terracotta, target, barrel,
  redstone lamp, iron trapdoor, noteblock, **double** smooth-stone slab, ... .
  **Not solid** (and `is_transparent`): glass, stained glass, bottom/top slab,
  glowstone, hopper. Redstone block is transparent too.
* Only *solid* blocks relay strong power (torch/wire-powered block powers a torch
  on top of it). Glass and single slabs do not (`BLK|` lines).
* MCHPRS does not enforce dust placement rules (support, break-on-update); the
  structures below only use sandstone supports, so they are also vanilla-legal.
  Glass/slab-supported dust is untested for vanilla legality and not used.
* Torch: a standing torch strongly powers the block above it and weakly powers dust
  on its 4 sides (not dust below it). A **wall torch also powers the dust directly
  under it** (this is what the ladder uses). Torch delay is 1 tick.

## 1. Vertical transmission

| primitive | footprint WxHxD (h levels) | ticks | out strength | inverting | min neighbour spacing (axis-to-axis) | tests |
|---|---|---|---|---|---|---|
| (a) staircase up (existing) | h x (h+1) x 1 e.g. 6x7x1 for h=6 (diagonal run) | 0 | 15 - wires (-1 / level) | no | 2 (same-layer wire rule) | `vert_staircase_up`, `vert_pairs` |
| (a) staircase down (existing) | same, 6x7x1 | 0 | 15 - wires | no | 2 | `vert_staircase_down`, `vert_pairs` |
| (a') **2x2 helix** (new: staircase wound round a 2x2 column) | 2 x (h+2) x 2, e.g. 2x10x2 for h=8; 4 levels per turn, any direction (reverse the walk for down) | 0 | 15 - wires (-1 / level) | no | 3 (one empty column between) | `vert_helix_up`, `vert_pairs` |
| (b) **torch tower up**: block / standing torch / block / torch ... | **1 x (2n+2) x 1** for n torches (2 levels per torch) | n (1 per torch) | **15 (regenerated)** | n odd = inverts | 2 verified (1 inferred, see caveat) | `vert_torch_tower_up`, `vert_pairs` |
| (d) **non-inverting tower** = torch tower with n even (n=2: 4 levels / 2 ticks) | 1 x 6 x 1 (n=2), 1 x 10 x 1 (n=4) | n | 15 | no | 1 | same |
| (c) **torch ladder down**: column of solid blocks, wall torch beside each, dust under each torch feeds the next block; torch side cycles E,S,N,W | 2x3x1 (1 stage), 3x8x3 (6 stages); **1 level per stage**, 1 stage per tick | 1 per level | **15 (regenerated)** | n odd = inverts | 4 as built (3x3 footprint; at 3 the neighbour's torch lights this net's dust) | `vert_torch_ladder_down`, `vert_pairs` |

Block diagrams (side view, y up; `S`=sandstone `T`=standing torch `W`=wall torch
`~`=dust `L`=lever):

```
staircase up (h=3)          helix (2x2, looking from above, step k at cell k%4)
      ~S.                    k=0 (0,0) -> 1 (1,0) -> 2 (1,1) -> 3 (0,1) -> 4 (0,0)...
    ~S S                     wire k sits at y=k on a block at y=k-1; cell column
  ~S S                       reused every 4 levels, 3 blocks apart.
L~S

torch tower, n=2 (non-inverting, 1x6x1)          torch ladder down (side view, E stage)
y5   ~   <- out dust on block                      y0   S W     <- block A0, wall torch (facing E)
y4   S   <- strongly powered by torch2             y-1  S ~      <- A1 ; dust under torch (powers A1)
y3   T   torch2 (on iff block y2 unpowered)         y-2  . S      (dust support)
y2   S                                              next stage torch on the S side of A1 at y-1 ...
y1   T   torch1
y0 ~>S   input dust points into base block
```

Findings:
* Staircase and helix are free in ticks but burn 1 strength per level and cannot
  contain repeaters (repeaters need a flat run); torch towers/ladders regenerate to 15
  every stage, so they are also the only repeater-free way to go more than 14 levels.
* A torch tower is a 1x1 column: 2 levels of height per tick per inversion. Towers verified at spacing 2 (tap dust must not be adjacent).
* The wall-torch ladder costs one tick per level and a 3x3 area, but it is
  1 block per level of height in a 3x3 footprint whereas a staircase is 1 block of
  horizontal run per level.

### Neighbour spacing, as measured (`vert_pairs`, different nets, all 4 input combos)

| pair | spacing 1 | 2 | 3 | 4 |
|---|---|---|---|---|
| staircase / staircase (parallel, same y) | FAIL (adjacent lead dust merges) | OK | OK | OK |
| helix / helix (2x2) | blocks overlap | FAIL (dust cells adjacent) | OK | OK |
| torch tower n=1,2 (mirrored feed) | FAIL, but caused by the two **output tap dust cells** on top being adjacent (same-y merge); not isolated further, see caveat | OK | OK | OK |
| torch ladder, 4 stages | blocks overlap | blocks overlap | FAIL (a stage torch of one ladder is adjacent to a dust cell of the other: torches light adjacent dust at their own y) | OK |

Caveat: the tower-body-only spacing 1 case (taps removed / at different heights) was not
run in the final test set; by the power rules (torch powers only the block above and
dust on its 4 sides and below-for-wall-torches; torches only read the block they sit on)
touching towers should be safe provided no foreign dust is at a torch's y or at the y of a
strongly powered block (the odd-numbered block cells), but that is an inference, not a
measurement. Treat spacing 2 as the verified minimum for towers.

## 2. Crossings

| structure | footprint | ticks | strength | verified |
|---|---|---|---|---|
| same-y junction (negative) | 1 cell | - | nets merged | `cross_same_y_negative` |
| dust directly above dust (negative; not vanilla-legal) | 1x2x1 | - | nets merged | `cross_wire_stack_negative` |
| **stair bridge**: B climbs 2 levels over A (A flat, B: y0,y1,**y2**,y1,y0 on blocks) | **B: 1 x 4 x 5** (z extent 5 cells, y -1..2), A untouched | 0 | -1 per wire for both nets (5 wires on B) | `cross_stair_bridge` (lead 0,3,6; all 4 input combos) |
| **layered crossing**: A at y, one solid block, B at y+2 (B's whole route lives at y+2 on its own support blocks) | **1 x 3 x 1 at the crossing cell** (wire / block / wire); zero detour | 0 | -1 per wire | `cross_layered` (lead 0,3,6) |

```
layered crossing (cut along A, x-axis perpendicular to page):    stair bridge profile of B (side view, A below the '^')
 y2   ~  <- B                                                       y2       ~
 y1   S  <- shared support block (also isolates)                    y1     ~ S ~
 y0 ~~~~~  <- A (under)                                             y0   ~ S ^ S ~      (^ = A dust crosses underneath)
```

Minimum legal crossing is therefore **one solid block between two dust layers
(dust, solid, dust)**: the block is simultaneously B's support and A's cap
(blocks diagonal pickup in both directions and vertical adjacency). The expensive
part of a bridge is only the *ramp* B needs to reach y+2; if B's whole route is already
on the upper layer the crossing is free.

## 3. Parallel bus density (`bus_density`, all nets 17 long with a repeater at x=8)

| layout (z,y per net) | pitch | result |
|---|---|---|
| same y, adjacent | 1 | FAIL (merges) |
| same y, one air gap | 2 | OK |
| alternate y0/y1, **no caps** | 1 | FAIL (diagonal pickup) |
| alternate y0/y1, **solid cap above every wire** | **1** | **OK** (5 nets) |
| alternate y1/y0/y1 with caps (low in the middle) | 1 | OK |
| same y adjacent, capped | 1 | FAIL (adjacent dust always merges; caps don't help) |
| dust stacked at dy=2 (wire / block / wire), cap or not (support is the cap) | - | OK |
| dust stacked dy=3 | - | OK |
| dust stacked dy=1 (directly on top of dust) | - | FAIL |
| **2-D lattice**: wires on every (z,y) with (z+y) even (z=0..5, y=0..7) each with a solid above, 24 nets | pitch 1 in z, 2 in y | **OK**, repeaters included |

```
cross-section (z across, y up), W = dust running along x, S = sandstone
 y3     W S W S       (every dust has a block above AND below it,
 y2   S W S W         and no two dust cells are cardinal neighbours.)
 y1     W S W S
 y0   S W S W
        z0 z1 z2 z3
```

Density: the lattice carries 1 net per 2 cross-section cells (50 %), against 25 %
for the strict "different nets never within +-1y or adjacent" rule (pitch 2 in z and
2 in y).

## 4. Isolation (`isolation_diagonal_matrix`, `isolation_block_strong_power`)

Two dust A (x=0), B (x=1) on neighbouring columns, one level apart; the block
under test is the **cap above the lower/higher wire** that closes the diagonal.
`A->B` / `B->A` = does a lit A (resp. B) light the other?

| cap / filler block | solid | transparent | B higher (cap above A): A->B, B->A | B lower (filler above B): A->B, B->A |
|---|---|---|---|---|
| air (control) | no | no | lit, lit | lit, lit |
| **sandstone** | yes | no | **isolated, isolated** | **isolated, isolated** |
| glass | no | yes | lit, lit | lit, lit |
| stained glass | no | yes | lit, lit | lit, lit |
| slab bottom / top | no | yes | lit, lit | lit, lit |
| **double slab** | yes | no | **isolated** | **isolated** |
| glowstone | no | yes | lit, lit | lit, lit |
| hopper | no | yes | lit, lit | lit, lit |
| target, barrel, redstone lamp, iron trapdoor | yes | no | isolated | isolated |

(Extra: B supported by a glass block instead of sandstone, A uncapped: A->B lit, B->A not -- glass as a *support* changes nothing useful.)

Result: **only blocks with `is_solid()` isolate**; every non-solid block (glass, stained
glass, single slabs, glowstone, hopper) behaves like air for the diagonal rule, and
none of them relay strong power (so they cannot replace the blocks in a torch tower
either). Glass/slabs buy nothing over an empty cell; the useful isolator is a plain
solid cap.

Strong-power relay (wire points into block K, standing torch on K goes dark iff K relays):
sandstone, double slab, target, barrel, lamp, iron trapdoor relay; glass, stained glass,
bottom/top slab, glowstone, hopper do **not**.

Rules the router can use (all verified): a dust may share a column-neighbour with another
net's dust if **(i)** the two are at different y, **(ii)** the block directly above the
*lower*-column dust is solid (closes both diagonals) -- for dy=+1 that is the cap above
the lower wire; for dy=-1 the block beside/above the lower wire. Concretely: cap every wire with
a solid block, and then ±1y neighbours are legal at pitch 1.
