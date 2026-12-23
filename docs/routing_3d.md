# 3D stacked routing: design study

Status: the tier stack (phase 1), the stack-aware search (phase 2) and macros inside the stack are
implemented and measured (sections 5.3 to 5.5). Stacking is opt-in (`place.layers: 3..8`); the default
path is unchanged. Phase 3 (denser rows, branch `dense-rows`) is measured in section 5.6: opt-in, the
default path is unchanged.
Branch `route3d-design`.
Date: study 2026-12-08, implementation 2026-12-09. Baseline: master fdb36c2 (picorv32+macro p11 route
state hash `6c0f20dd73808367`, reproduced with the final binary; the 7-design suite routes bit for bit).

Trigger: a public build of bare SERV (Pure Engineering, December 2026) in 572,659 blocks at 211 x 318 x 131
(318 is the height) with 12 stories and about 80 routing layers. Our SERV is 5,343 cells on a 1408 x 1392 die,
12 blocks high. The question: what do we take from it, in which order, and what does it buy.

Evidence tags used below:
**[M]** measured here in MCHPRS (fork rev f5cd320, both `Parity::LEGACY` and `Parity::VANILLA`),
**[P]** measured earlier (`src/sim/prim_tests.rs`, docs/routing_primitives.md),
**[R]** measured on an existing routed design, **[S]** read in MCHPRS source, **[W]** Minecraft Wiki,
**[X]** another project's published numbers, **[A]** assumption or model.

## 0. Summary

1. **The die is set by placement padding, not by routing capacity.** On picorv32+macro and pico_tdma8n_rf
   every routing level is 2-6% filled, 57-61% of the die's columns hold no wire at all, and the busiest
   16 x 16 tile of any level is at 68% of its pitch-2 capacity [R]. The standard cells cover 7.6-13.7% of
   the die; the rest is the row pitch (22) and the x spacing (8) that pin access needs. More routing
   planes over the same cell tier would change nothing.
2. **Per cell and per net we are already as block-efficient as the stacked build.** Ours: 348-466
   blocks/cell, 338-348 blocks/net, 5-8% of the bounding box filled [R]. Theirs: 440 blocks/cell, 418
   blocks/net, 6.5% [X]. Their advantage is **shape**: 21 blocks^2 of footprint per cell against our
   332-368, the same volume folded into a tower.
3. **Recommendation: stack cell tiers (option b), then make the search stack-aware (c).** N copies of
   today's tier (cells + 11 wire levels, pitch 12); vias are the staircases the router already builds.
   No new physics and no new vanilla risk.
4. **It works today, with no router change** (section 5, all runs on the full bar, gpl seed 1):

   | SERV | 2D | 2 tiers | 4 tiers | 8 tiers |
   |---|---|---|---|---|
   | footprint | 1.96M | 0.99M | 0.51M | 0.25M |
   | blocks | 1.90M | 1.51M | 1.32M | 1.21M |
   | period (rt) | 398 | 259 | 228 | 179 |
   | peak RSS (MB) | 698 | 477 | 421 | 399 |

5. **The period gain depends on what bounds the design.** SERV's logic is 26 gates deep and its paths
   are long wires: -43% at 4 tiers, -55% at 8. picorv32+macro at 4 tiers: footprint / 4, blocks -25%,
   RSS -44%, clock arrival spread halved, every-pin period 509 -> 430, but the sign-off period only
   413 -> 395: with the long nets gone its critical path is the 64-gate carry chain (128 rt of gates +
   172 rt of wire at 41 blocks per gate hop). That wire is local, set by the cell pitch, and no amount
   of stacking shortens it.
6. **So there are two independent levers.** Tiers remove global wire, footprint, blocks and memory.
   Dense cells (a gate hop under 15 blocks costs 0 rt) remove local wire, and are also the only case
   where "many planes over one tier" pays. Dense cells are the riskier one (pin access is where this
   router has failed historically).
7. **Search cost was the one thing that scaled badly; phase 2 removed it** (section 5.4). With the 2D
   search 8 tiers took 538 s of place-and-route against 204 s for 4. Windows that keep to a
   connection's layers, and a heuristic that prices a climb as a staircase for the connections that
   change layer, bring 8 layers to 0.35-0.65x of the 2D route time of the same seed on SERV and
   picorv32+macro, with fewer hard-pass failures than 2D.
8. **Measured on four designs and three seeds at 4 layers** (section 5.3): all 24 stacked runs pass
   the full bar and LVS. Against the 2D run of the same seed, with the final search: footprint
   0.25-0.28x, blocks 0.69-0.84x, peak RSS 0.56-0.76x, route time 0.28-0.97x, period 0.54-0.62x on SERV
   and 0.85-1.03x on the other three. Two phase-1 thresholds are missed narrowly: blocks on
   pico_soc_rf (0.84x against 0.80x; its macro bodies do not shrink) and the period of one
   picorv32+macro seed (1.03x against 1.0x).
9. **Macros are ordinary members of the stack** (section 5.5): a macro's body can fill the layer under
   its pins (`macros.stack`). pico_tdma8n_rf (20 macros) at 4 layers: footprint 0.29x of 2D where the
   macro floor was 0.49x, period 0.84x, full bar and LVS.
10. **Where it does not pay yet** (section 6): a macro body inside the stack is a wall the placer
    does not know about. The 8-layer period of picorv32+macro (1.06-1.11x of 2D in section 5.4) was
    read as the min-cut partition bouncing the carry chain between layers; it was mostly gpl's
    density weight (item 12), and with that worked around 8 layers is at 2D's period.
11. **Denser rows (phase 3, section 5.6).** Nothing physical stands behind the row pitch of 22: it is
    the deepest cell (the 14-deep MUX) plus a measured channel of 8. Dense rows are a footprint
    lever: footprint 0.63-0.71x, blocks 0.71-0.93x and period 0.86-1.01x where they route, for
    1.2-2.9x the hard-pass failures; in 2D the port row becomes the limit (SERV does not route).
    Rows by depth class (`place.row_classes`, built, off) are not the way there: 5 of their 6
    SHA-256 runs did not finish routing and the sixth is 1.19x in period, while the comparator MUX
    with `place.spacing_z_override: 6` gives the same footprint with one pitch and routes it. The
    period lever is to place a deep bit-slice chain as a column, each gate in the row under its
    driver: with picorv32's two 64-bit counters pinned that way on dense uniform rows the period at
    4 layers is 302 / 304 / 304 rt on seeds 1-3 (0.80x of the 4-layer runs of section 5.3, 0.76x of
    2D) and the chain's wire goes from 172 to 71-80 rt. That is an experiment
    (`tools/route3d/chain_stack.py`), not yet a feature.
12. **gpl's density weight is miscalibrated on some dies** (section 5.6; on master too). With an even
    number of bins on both axes the initial clump sits on a bin corner and the weight comes out
    35-160x too large, so the cells are spread before they are ordered. It hit the 8-layer
    picorv32+macro runs of section 5.4 (450 / 423 / 430 rt; 411 / 377 / 397 with one bin fewer), the
    SHA-256 4-layer runs of section 5.3, and dense pico_soc_rf in 2D (490 / 646 / 522 -> 337 / 347 /
    359). Workaround: `place.gpl_args: ["--bins", "N"]` with N odd. The fix belongs in gpl
    (made 2026-12-10: `docs/gpl.md`).
13. **A macro body inside the stack is a wall, and the walls are cheap** (section 5.7). The
    connections a body forces round it are 0.2-1.3% of the wire and rarely on the worst path. gpl
    can avoid them (`place.wall_weight`, on by default since 2026-12-10): by median 70-84% fewer
    after routing, and a period inside seed noise. What a body inside costs is room in its layer,
    not detours, so `auto` keeps its rule: a macro goes inside only for a die 10% smaller.
14. **A tighter macro floor does not pay as a default** (section 5.8). `place.macro_pack` 0.6 to
    0.8 instead of 0.5 at 4 layers: nothing on pico_sa_rf; 13% less footprint for a few percent
    of period on pico_soc_rf; and on pico_tdma8n_rf (20 macros) the greedy macro slots fail on
    the tighter die, which then grows by 10% per side on 6 of 16 placements at 0.6 and on most
    at 0.7 and 0.8. The default stays 0.5; the limit is the macro legalizer, not the factor.
15. **A macro packer keeps the die from growing** (section 5.9). Under `place.macro_legal: pack` the
    macros give way a little instead of one jumping to a free slot. On the same 8 placements of
    pico_tdma8n_rf per setting the die grew on 1 / 5 / 5 of 8 with the slots at `macro_pack` 0.5 / 0.7
    / 0.8 and on none with the packing, and the legalized HPWL is 2.5 / 7.3 / 6.2% shorter by mean.
    Routed (5 pairs, pico_tdma8n_rf, tpu8 and tpu16): wire 0.2 to 7.9% less on every pair, period -25
    to +4 rt, which is inside seed noise. Proposed as the default above 1 layer (`auto`); not switched yet.

## 1. The current model

### 1.1 Levels

One tier, y relative to the pin level:

| y | content |
|---|---|
| -13..-5 | tier macros only (register file body 12 down, ROM 8 down), reached by riser strips |
| -4 | lowest routed support (`GridBounds.y0`) |
| -3..-1 | routed wire under the cell level (the cells' own blocks are y -1..1) |
| 0 | every pin; routed wire between the cells |
| 1, 2 | routed wire between cells (comparator XOR bridge reaches y 3) |
| 3..7 | the first levels that cross cells freely (`routing_layers` 8, top wire at 7) |
| `stack_top + 2 + 3k` | clock-tree nets, 3 private levels each (`route.clock_tree: htree`) |

11 wire levels per tier. With `place.layers: 2` a second tier sits at +12 (`placer::TIER_PITCH`): its
lowest support (y 8) is directly above tier 0's top wire (y 7), which is the closest legal stacking
(`prim_tests::stack_pitch`: pitch 12 independent, pitch 11 shorts) [P].

### 1.2 What a routed wire costs (src/router/mod.rs `GridView::passability`)

- **Support**: a solid block under every wire and repeater, owned by the net. A wire cannot sit on a wire,
  so a column holds at most one wire every 2 levels (wire / solid / wire is legal, the support is the cap).
- **Isolation**: no foreign conductor in the four cardinal neighbour columns at dy -1, 0, +1. One wire
  sterilises 12 cells around it for every other net. Track pitch 2 on a level; pitch 1 only as a capped
  lattice (`route.lattice`, not used by the maze router).
- **Vias are staircases**: the 8 diagonal moves (one step in x or z, one level up or down). No vertical
  move exists. Each step needs the cell above its lower end to be air (`headroom` claims), so a staircase
  is a band 1 wide and 3 levels thick, plus isolation on both sides.
- **Signal strength**: -1 per dust, level changes included. A repeater needs a straight flat cell
  (input, repeater, output on one level and line), is placed when strength is <= 4, costs 5 and 1 rt.
  A climb of more than about 11-14 levels needs a flat landing.
- **Cost**: move = 1 (+ bend 1) (+ `via_penalty` 3 if the level changes) + congestion terms. A 12-level
  change costs 48 where the same run flat costs 12, but **it adds no wire**: a staircase step also advances
  one block horizontally. A level change is only extra wire when the horizontal run is shorter than the
  climb.
- **Cells**: no routed wire directly on a cell block (`cell_top_guard`), no support 2 above a cell torch,
  the SP.4 own-cell contact hazards, lever guard.
- **Pins**: all at y 0, input pins entered flat from the north only, 2-deep stubs on large designs,
  corridor and boost rules. Every net starts and ends in the pin level; reaching the free levels (y >= 3)
  costs 3 climbing steps and their headroom at each end.

### 1.3 Where the die size comes from

The die is `padded_mass / target_util` (0.8). Padded mass counts (w + 8) x row pitch per cell; the row
pitch is the deepest cell (MUX 14) + 8 = 22 for every row.

| design | cells | raw cell area | per cell | die | cells / die | die if padding were 2 / 3 / 4 per side [A] |
|---|---|---|---|---|---|---|
| SERV | 5,343 | 268,312 | 50.2 | 1408 x 1392 | 13.7% | 431k / 529k / 637k (side 656 / 727 / 797) |
| picorv32+macro | 5,589 | 141,103 | 25.3 | 1648 x 1120 | 7.6% | 270k / 351k / 444k (side 519 / 592 / 666) |

A NAND (3 x 4 = 12 blocks^2) reserves 11 x 22 = 242. This padding is pin access (stubs, corridors,
escape lanes in the pin level), not capacity of the levels above.

### 1.4 Measured use of the levels [R]

`tools/route3d/schem_layers.py <schem>` on existing sign-off schematics. Fill = wire + repeater cells of
a level / die area. Level 0 includes the cells' own dust.

| level y | -3 | -2 | -1 | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
|---|---|---|---|---|---|---|---|---|---|---|---|
| picorv32+macro p11 (1648 x 1120), fill % | 3.5 | 4.2 | 2.4 | 12.5 | 2.7 | 6.0 | 3.4 | 3.9 | 3.2 | 2.6 | 2.2 |
| pico_tdma8n_rf s1 (2400 x 2400), fill % | 3.1 | 4.1 | 2.3 | 12.8 | 2.6 | 6.0 | 3.2 | 3.9 | 3.2 | 2.8 | 2.4 |

| | picorv32+macro p11 | pico_tdma8n_rf s1 |
|---|---|---|
| cells / nets | 5,589 / 5,755 | 16,531 / - |
| schematic | 1653 x 21 x 1124 | 2401 x 21 x 2398 |
| non-air blocks (fill of the box) | 1,944,419 (4.98%) | 7,708,710 (6.38%) |
| wire / repeater / solid | 883k / 75k / 973k | - |
| columns with no wire | 60.9% | 56.8% |
| wires per column, mean / max | 0.52 / 8 | 0.66 / 9 |
| 16 x 16 tile, wire cells on one level: mean / p99 / max (capacity 128 at pitch 2) | 6-15 / 30-67 / 53-87 | - |
| period / route time / peak RSS | 474 rt / 307 s / 721 MB | 546 rt / 1524 s / 2.54 GB |

Wires-per-column histogram of p11: 0: 1,131,005; 1: 546,222; 2: 142,944; 3: 28,322; 4: 7,034; 5: 2,007;
6: 404; 7: 30; 8: 4. A routed column can hold 6 at most (11 levels, one wire per 2); the columns above
6 are over the macro.

Critical paths (`signoff.timing_report`), mean of the 10 worst endpoints: picorv32+macro runs of the
two-layer study (timing weight 5): wire 255-309 rt over 3,200-4,400 blocks + gates 41-126 rt + high 57;
today's default (timing weight 8, section 5.2): wire 234 rt over 2,500 blocks + gates 23 rt + high 76.
**In 2D wire is 70-85% of the worst paths, and those paths are several die crossings long.**

### 1.5 Against the stacked build [X]

| | their SERV | our SERV | our picorv32+macro |
|---|---|---|---|
| cells / nets | 1,300 / 1,371 | 5,343 / 5,446 | 5,589 / 5,755 |
| box | 211 x 318 x 131 | 1409 x 12 x 1394 | 1653 x 21 x 1124 |
| footprint | 27.6k | 1.96M | 1.86M |
| footprint per cell | 21 | 368 | 332 |
| footprint per cell per story | 255 (12 stories) | 368 | 332 |
| blocks | 572,659 | 1.90M | 1.94M |
| blocks per cell / per net | 440 / 418 | 355 / 348 | 348 / 338 |
| box volume per cell | 6,760 | 4,410 | 6,980 (3,990 without the macro levels) |
| fill of the box | 6.5% | 8.0% | 5.0% |
| longest Manhattan span | 660 | 2,815 | 2,798 |

Their published method: Yosys + ABC, annealed placement, PathFinder 3D routing, repeater insertion, voxel
DRC; cells are buffer, inverter, NOR2-4 and a two-phase latch; routing planes 4 apart with 2 air blocks
between; vias are dust staircases with protected headroom; 17,582 vias and 16,575 repeaters for 1,371 nets.
Their netlist is 4x smaller than ours (ours keeps the SERV register file in 1,303 enable flops), so the
block totals are not comparable; the per-cell rows are.

Reading: **per story they are no denser than we are per tier** (255 vs 332-368 blocks^2 per cell, with
much smaller cells), and they spend more volume per cell. What they did that we have not is stack 12
stories. Nothing in their vertical interconnect is beyond what our router already builds.

## 2. Vertical interconnect physics

Rules that decide everything below:

- Dust loses 1 per block in any direction, 15 max; a level change is one dust [W][P].
- Dust connects to dust one level up or down in a cardinal neighbour column. MCHPRS `wire/mod.rs`
  `calculate_power` [S]: the lower dust reads the upper one iff the block above the lower dust is not
  solid **and the upper dust's support is not transparent**; the upper dust reads the lower one iff the
  block above the lower dust is not solid. The wiki states the same for Java: a conductive block above
  the lower dust cuts the link, and a non-conductive (transparent) block cannot pass power downward [W].
- Dust can be placed on glass, glowstone, upside-down slabs and stairs, hoppers [W]. Glass is in our
  `VANILLA_PALETTE`; slabs are not.
- Only `is_solid()` blocks isolate; glass, slabs, glowstone, hoppers do not [P].
- Bedrock differs (power does go down from glass there, not from slabs) [W]: anything that relies on
  one-way glass is Java-only.

### 2.1 Vias

| via | columns | speed | strength | direction | keep-out | palette | status |
|---|---|---|---|---|---|---|---|
| **staircase** (router's via today) | 1 x h run, 3 levels thick | 0 rt; with repeater landings about 14 levels/rt | -1 / level | both | pitch 2 to a parallel wire; air above each lower step | yes | [P] `vert_staircase_*`, every routed design |
| **2 x 2 helix** | 2 x 2 | 0 rt | -1 / level, so <= 14 levels (no straight cell for a repeater) | both | one clear column all round (4 x 4 site) | yes | [P] `vert_helix_up` |
| **3 x 2 racetrack helix** (new) | 3 x 2 | 4 levels per turn of 6 dust, repeater every second turn: **8 levels/rt**, any height | regenerated | both (repeaters fixed per direction) | one clear column all round (5 x 4 site) | yes, and uses only moves the router already has | **[M]** `helix_racetrack_regen`: 32 levels, 4 rt up and down, both parities |
| **glass zigzag riser** (new) | 2 x 1 | 0 rt | -1 / level, <= 14 levels | **up only** | one clear column all round (4 x 3 site); glass caps nothing | yes (glass) | **[M]** `riser_zigzag_up`, `riser_zigzag_is_one_way`, `riser_spacing`; vanilla client not tested |
| the same on top slabs | 2 x 1 | 0 rt | -1 / level | up only (also in Bedrock [W]) | same | **no** (slab not in the palette) | [M] |
| the same on sandstone | - | - | dead: the support above the lower dust cuts the link | - | - | - | [M] negative control |
| **regenerating riser** (new): zigzag segments joined by repeater -> solid -> dust on top | 5 x 1 | **13 levels/rt**, any height | 15 after each repeater | up only | one clear column all round (7 x 3 site); the driven solid is hot on 5 faces (ERC.HOT.3) | yes | **[M]** `riser_regen_up`: 76 levels, 5 repeaters, 5 rt, both parities |
| torch tower | 1 x 1 | **2 levels/rt** | 15 | up only, inverts per torch | pitch 2 | yes | [P] `vert_torch_tower_up`; each torch counts against VAN.BURN |
| wall-torch ladder | 3 x 3 | **1 level/rt** | 15 | down only | pitch 4 | yes | [P] `vert_torch_ladder_down` |
| repeater down-in / up-out step | 2 cells | 1 rt per level | 15 | either | hot solid | yes | [P] `gt_repeater_into_step` (deck rule REP.1 forbids it today) |
| observer chain, pistons | 1 x 1 | fast | - | - | - | **no**; an observer sends a pulse on a change, not a level [S] | rejected: not a wire, outside the palette |

Measured spacing of the glass riser [M] (`riser_spacing`, all four input combinations, both parities):
two risers side by side: pitch 1 shorts, pitch 2 and 3 independent; end to end: touching shorts, one
clear column independent; a foreign flat wire in the next column shorts with or without a solid cap, at
pitch 2 it is independent. So the riser obeys the ordinary pitch-2 rule in every direction, with one
difference: **the capped-diagonal exemption (SP.2) must never apply next to glass.**

### 2.2 What this means for a stack

- **On a staircase vertical speed is the same as horizontal**: 14-15 blocks per repeater either way, 1 rt
  per repeater. One tier (12 levels) is at most one repeater. Only the torch structures are slow (6 or 12 rt per tier)
  and nothing needs them.
- **A level change costs wire only when the net is steeper than 45 degrees.** A net with horizontal run
  D and climb H needs max(D, H) dust on a staircase. For H > D the compact vias matter: helix (both
  directions, <= 14 levels), racetrack (both, any height), glass riser (up, 2 columns).
- **Down has no compact dust-only via in Java.** Down is a staircase, a helix or a racetrack. A driver
  above its sinks is as common as below, so glass risers alone cannot be the via system; they are an
  optimisation for the upward half.
- **Minimum plane pitch is 2** (wire / support / wire) [P], but then a via can only pass a plane through
  a hole in its tracks and cannot start under a wire of the plane above (headroom). Pitch 4 (the stacked
  build's choice [X]) leaves a free level between planes for via steps. Our maze router does not use
  planes at all: it places wires at any level under the exact rules, which is why our box fill already
  matches theirs.
- **Build height**: Java (1.18 and later) has 384 levels, y -64..319. At pitch 12 that is 32 tiers, minus
  the macro levels below tier 0.

### 2.3 Verified versus assumed

| claim | status |
|---|---|
| glass / top-slab zigzag carries a level upward, 0 rt, -1 per level, never downward | [M] both parities, [S], [W] agree. Not run in a vanilla client. |
| racetrack helix and regenerating riser timing (8 and 13 levels/rt) | [M] both parities |
| riser keep-out = pitch 2, caps do not help | [M] |
| staircase, 2 x 2 helix, torch tower, ladder, layered crossing, pitch-12 tier boundary | [P] (legacy parity; no torch-rate or stacked-dust effect is involved in the dust-only ones) |
| observers give pulses, not levels | [S]; not tested |
| vanilla Java equals MCHPRS parity mode for dust on glass | [A]: source and wiki agree, no in-game run |
| the stacked build works in vanilla Java 1.21.4 and Bedrock | [X], for their staircase vias only |
| footprint / N, blocks, memory, period at 2 / 4 / 8 tiers | measured, section 5: one gpl seed per point, two designs |
| the 1 / sqrt(N) law for global wire, g = 0.15 on SERV | [A]: a fit to three points; picorv32 does not follow it |
| variable row pitch saves 25-36% of the padded mass | [A]: arithmetic on the cell histogram, no run |

## 3. Architecture options

### 3.1 (a) Many routing planes over one cell tier

What it is: keep one cell tier, raise `routing_layers` from 8 to 20-80, optionally with preferred
directions per level pair (H on one, V on the next) and reserved via sites.

- **Gain with today's placement: none.** The levels we have are 2-6% full (1.4). Footprint, blocks and
  period stay where they are; the search gets slower (below).
- **Gain with dense cells**: if cells could be packed with 2-4 blocks of padding instead of 8 and a
  22-block row pitch, the die shrinks 3-4.5x (1.3) on a single tier: SERV side 1398 -> 660-800,
  picorv32+macro 1344 -> 520-670. Wire per column then rises from 0.5 to about 1-2 (wire length falls
  with the side, the area falls with its square); at a practical 15% fill per level that is 7-13 wire
  levels of real capacity, more than the 6 a column can hold today. So **planes are the consequence of
  dense cells, not a lever of their own.**
- **What dense cells need**: pins that escape upward instead of into a 2-deep stub north of the cell;
  wires allowed over cell blocks (today: `cell_top_guard`, torch rule, SP.4 hazards); a variable row pitch
  (a NAND row does not need the MUX's 14); cells proven with neighbours 2 away. Every one of these is
  the class of rule that produced the pin-sealing, strength-starved-pin and own-cell-contact failures in
  this router's history. The stacked build did not solve it either (255 blocks^2 per cell per story for
  NOR cells) [X].
- **A cheap first slice, variable row pitch [A]**: every row is 22 deep because the MUX is 14. Rows
  sized to their own deepest cell (same 8-block channel, so no pin-access rule changes) cut the padded
  mass to 0.75x on SERV and 0.64x on picorv32+macro (`tools/route3d/cell_area.py` histograms, (w + 8) x
  (d + 8) per cell). It needs rows grouped by cell depth in gpl and the legaliser. Independent of
  stacking and multiplies with it.
- **Router changes**: a preferred direction per level (a cost bias, not a rule), per-level track
  capacity for the global guide (8 tracks per 16-block tile at pitch 2), layer assignment before
  detailed routing so the A* window is a few levels thick, via sites. The A* itself is already 3D.
- **Runtime/memory**: the grid is dense, one u32 per cell: memory is proportional to the level count
  (SERV: 24M cells at 12 levels, about 29 bytes of peak RSS per cell all told; 40 levels would be about
  2.3 GB). Search windows clamp y to the pins +- margin, and the escalated and tube windows span every
  level, so pops grow with the level count unless nets are assigned to level bands.
- **Local wire**: dense cells are also the only lever for a deep gate chain. A hop of 15 blocks or less
  needs no repeater; today's hops are 25-45 blocks, 1-3 rt each, and that is most of picorv32's critical
  path once the long nets are gone (5.2).
- **Verdict**: more planes alone: no. Dense cells: the second lever, independent of the stack, riskier,
  and the one that matters for logic-deep designs (3.3). Start with the variable row pitch.

### 3.2 (b) Stacked cell tiers

What it is: N copies of today's tier at pitch 12. Cells are partitioned over the tiers, placed in one
(x, z) die with one density map per tier; nets that span tiers are routed by the same A* through the
same grid (it is already 3D and already climbs). `place.layers: 2` has done this since the two-layer work
(docs/3d_two_layers.md); the Rust placer, legaliser, exporter and router are written for `tiers()` up to
8. Only gpl (FM bipartition) and the config check stopped at 2.

**Expected gains.** Footprint / N. Die side / sqrt(N). Height 12N. Volume and grid memory constant.
The period has three parts, and only one of them scales:

- gates and clock high time: fixed;
- **local wire**: the hops between neighbouring cells of a deep path. Timing-driven placement already
  packs a critical chain as tightly as the cell pitch allows (25-45 blocks per hop on picorv32), in 2D
  as in 3D. Fixed by N; it falls only with the cell pitch;
- **global wire**: long nets, clock spread, input and output paths. Scales with the die side,
  1 / sqrt(N).

Measured (section 5) against the single-fraction model period(N) = period(1) x (g + (1 - g) / sqrt(N)):

| | N = 1 | 2 | 4 | 8 | 16 |
|---|---|---|---|---|---|
| SERV die side / height | 1400 / 12 | 992 / 24 | 704 / 48 | 496 / 96 | 350 / 192 [A] |
| SERV footprint per cell | 368 | 185 | 95 | 47 | 23 [A] (the stacked build: 21) |
| SERV period, measured (rt) | 398 | 259 | 228 | 179 | - |
| SERV period, model g = 0.15 fitted to N = 4 and 8 [A] | 398 | 299 | 229 | 179 | 144 |
| SERV wire blocks | 869k | 675k | 579k | 524k | - |
| picorv32+macro die side | 1359 | - | 680 | - | - |
| picorv32+macro period, measured | 413 | - | 395 | - | - |
| picorv32+macro raw period if all wire were free (`signoff.timing_report` floor) | 253 | - | 192 | - | - |
| SERV chunks to force-load in vanilla | 8,010 | 4,096 | 2,116 | 1,056 | - |

SERV beats the law at N = 2 (one seed each; the 2D reference itself moved between 330 and 398 rt over
two gpl runs of seed 1, so read the ratios as +-10%). picorv32 does not follow it at all, for the
reason in 0.5: its "zero wire" floor fell from 253 to 192 rt (the long nets are gone), and what is left
is 128 rt of gates plus local wire. Earlier two-tier picorv32 runs showed -20% (504 / 511 against
650 / 622 / 632 at timing weight 5) [R], when every critical path was mostly long wire (255-320 rt of
wire, 41-127 rt of gates). At today's timing weight 8 the 2D period is already within 20 rt of the
chain, so the stack's gain shows in the every-pin period (-16%) and the clock spread (-51%) instead.

Limits of the table:

- **Macros floor the die.** Tier macros live under tier 0 with disjoint footprints. pico_tdma8n_rf has
  11 register-file macros of 388 x 259 (1.1M blocks^2) and 9 ROMs; at `macro_pack` 0.5 the register
  files alone floor the die at about 2.2M (side 1480) whatever N is. Macro-heavy designs need macro
  stacking (bodies at several depths, "M2" in docs/multi_macro.md) before N > 2 pays in footprint.
- **Ports**: the port row sets a minimum width; bits alternate over the tiers' port rows, so it shrinks
  with N too.
- **The balanced point**: height = side at N^1.5 = side(1) / 12: N about 24 for SERV. Below that the
  footprint side is still the long dimension and each doubling of N gives the 1 / sqrt(2).
- **Partition quality**: SERV with the prototype's recursive FM: 364 of 5,411 nets (6.7%) span tiers at
  N = 4, 500 (9.2%) at N = 8; 232 (4.3%) at N = 2; picorv32+macro 622 of 5,686 (10.9%) at N = 4
  (nets of up to 64 pins; gpl logs of section 5). These netlists cut well.

**Placer.** (1) k-way partition with an order: recursive bisection (prototype) is adequate at 4-8; the
right tool is a multilevel k-way min-cut with terminal propagation, or z as a relaxed coordinate in gpl
(a true 3D analytical placement with a per-tier density term), because tier distance now matters: a net
spanning 3 tiers is 36 levels of via. (2) Mass balance per tier (`--fm-tol`). (3) Via cost: placement
STA charges `VIA_RT` per tier crossed (prototype); the slot annealer's `VIA_COST` 24 is per crossing
net and should become per tier. (4) Macros and their keep-out are on tier 0. (5) Timing-driven weights
work unchanged (arc distance + via).

**Update order, burnout, timing.** Nothing new enters the world: same cells, same dust staircases, same
repeaters, so tick order, the parity mode, the race detector and VAN.BURN apply unchanged. STA is
repeater counting along routed paths and does not care about y. Hold uses measured clock arrival; with
the clock as an ordinary net the two-tier runs had arrival 2..157 against 2..198 in 2D. Vanilla gets
easier: the loaded area falls with N (pico_soc spans 19,182 chunks today).

**Router.** No new move is needed for correctness. What scales badly without work:

- *Windows.* `SearchWindow::between` clamps y to the two endpoints +- margin, so first attempts on
  intra-tier nets stay inside the tier by construction. The tube windows and the `full` escalation use
  every level: with N tiers they are N times taller for the same (x, z) box, and the 8-tier SERV route
  took 2.6x the 4-tier time. Fix: clamp every window, guide and tube to the tiers of the connection's
  two ends +- n tiers (`route.y_confine: n`, prototyped): 538 -> 371 s on that route with n = 1, same
  QoR, 18 hard-pass failures instead of 22.
- *Global guide.* The tile guide is 2D. It needs a third index (tile x tier) with a via capacity per tile
  per tier boundary, so that crossing nets are spread over the die instead of all climbing next to their
  driver.
- *Via cost.* 3 per level = 36 per tier is right for a detour but too high for a net that has to cross
  anyway; an admissible heuristic that includes the unavoidable climb (|dy| x via_penalty) keeps A* from
  flooding the tier before it climbs.
- *Crossing a cell level.* A net from tier 0 to tier 2 passes tier 1's cell level through the gaps
  between cells. Demand is a few hundred vias per boundary against half a million columns; no reserved
  via sites are needed at N <= 8: hard-pass failures were 25 / 17 / 22 at 2 / 4 / 8 tiers against 35
  in 2D, all repaired by the ordinary sink repair.
- *Negotiated congestion* is per cell and already 3D.

**DRC / isolation between tiers.** The deck is written on blocks and neighbour offsets, not on levels; it
applied to the two-tier runs unchanged. The tier boundary is the one new geometric fact and is covered
by `stack_pitch` [P]. Checks that assume one cell level (pin level 0, cell y range) take the cell's own
y already.

**Clock tree.** `route.clock_tree: htree` puts three private levels per tree net above `stack_top` and
blocks the generic router there (`ctree::block_above`). On a stack that tree would sit above the top tier
and drop through every tier to reach the flops. Better: one H-tree per tier in that tier's own upper
levels (0.5-2.1% full at 4 tiers) fed by one vertical trunk; a regenerating riser gives 13 levels/rt, so tier
arrival differs by about 1 rt per tier and can be equalised with the root repeaters' delay setting
(1-4 rt). Until then the clock is an ordinary net, as in every two-tier run.

**LVS (branch `lvs`, interfaces only).** (1) The extractor must find cells by placement record or by
pattern at any y, not at y 0; tier t's pins are at y 12t. (2) Connectivity must come from the same
conduction predicate as the DRC, including the vertical diagonal rule and its direction; with glass
risers the dust graph gets one-way edges that are not repeaters. (3) Ports: one pad row per tier. (4) The
route dump already carries full Pos3; a per-net via list (kind, bottom, top) would let LVS and STA check
vias as objects. (5) Cost scales with blocks, not with the box.

**Memory / runtime.** Grid cells = (X + 16)(Z + 16)(12N + macro levels): SERV 24.1M at N = 1, 24.9M at
N = 4, 25.4M at N = 8 (the 8-block margins weigh a little more on a small die). Flat.
The u32 cell index allows 4.29G cells. Measured peak RSS falls with N (SERV 698 -> 477 -> 421 -> 399 MB):
the grid is flat and the routed state shrinks with the wire. Route time: section 5 and *Windows* above.

### 3.3 (c) Hybrids, and the recommendation

**Recommended: the tier stack (b) as an opt-in now; the stack-aware search next; then the local-wire
work (denser rows) ahead of compact vias; the per-tier clock and macro stacking when a macro-heavy
design needs N > 2.** Reasons:

1. It attacks what the measurements say is wrong with the shape, and it is measured: four runs on the
   full bar, footprint / N, blocks -20..-36%, memory -32..-43%, period -35..-55% on the wire-bound design.
2. It reuses every proven rule: cells, pin access, staircases, DRC deck, sign-off. The stacked build is
   an existence proof that staircase-only stacks work in vanilla [X].
3. It is default-off by construction (`place.layers: 1`) and each step has a measurable bar.
4. It composes: dense rows divide the footprint again and remove the local wire that the stack cannot.

What it does not do: speed up a design whose critical path is a deep gate chain (picorv32). For those
the next lever is the cell pitch, and the one after is the chain itself (a carry cell, or synthesis for
depth).

What "great artists steal" comes to: steal the tower. Do not steal the pitch-4 plane grid (our
exact-rule maze router already packs as tightly), nor the NOR-only library.

## 4. Incremental plan

The bar for every phase, on every design it touches: 0 failed nets, 0 HARD, 0 router violations, 0 hold
violations, lockstep clean, CHECK PASS, 0 burnouts, LVS PASS; and with the feature off picorv32+macro
p11 keeps route hash `6c0f20dd73808367`.

Status on 2026-12-09: phase 1 is measured (section 5.3), phase 2 is done (section 5.4), and from
phase 4 the macros are inside the stack (section 5.5); the clock trunk and the tier pitch are open.
Phase 3 is measured (section 5.6): denser rows are built and are a footprint lever (0.63-0.71x), not
a period lever; the chain half meets the period and wire thresholds on picorv32+macro as an
experiment (chain columns pinned before placement) and misses the hard-pass one (1.7x); the
timing-driven legaliser of the table is not built.
The table is the plan as written on 2026-12-08, thresholds included.

| phase | what | size | go / no-go |
|---|---|---|---|
| **1. N-tier stack on the existing machinery** | `place.layers: 4 / 8`: gpl partition by recursive FM bisection with tier ordering, `VIA_RT` per tier crossed, no router change. **Prototyped here**: SERV at 2 / 4 / 8 and picorv32+macro at 4 pass the bar on seed 1. Left: seeds 1-3 on SERV, picorv32+macro, SHA-256 and pico_soc_rf; farm entries and QoR envelopes. | days | Go if every run passes the bar and, against the 2D run of the same seed: footprint <= 0.30x at N = 4, blocks <= 0.80x, peak RSS <= 1.0x, route time <= 1.5x, period <= 1.0x on every design and <= 0.70x on SERV. No-go if a tier-crossing net fails repair on any seed. |
| **2. Stack-aware search** | `route.y_confine` (prototyped: 8-tier SERV 538 -> 371 s, same QoR) as the default for N > 2; tile x tier global guide with a via capacity per tier boundary; climb-aware heuristic; slot annealer `VIA_COST` per tier; odd N; tier order by terminal propagation or z as a gpl variable. | 1-2 weeks | N = 8 on SERV and picorv32+macro: full bar, route time <= the 2D route time, hard-pass failures <= 2D. pico_tdma8n_rf at N = 2 inside 3 GB. |
| **3. Local wire: denser rows** | Rows sized to their own deepest cell (0.64-0.75x padded mass [A], no pin-access rule changes); then a timing-driven legaliser that puts a critical chain's cells within 15 blocks. | 1-2 weeks | picorv32+macro: wire on the worst path <= 0.6x (172 -> about 100 rt), period <= 0.85x, hard-pass failures <= 1.5x. Independent of N; measure in 2D first. |
| **4. Clock and macros in the stack** | Per-tier H-tree + vertical trunk with balanced root delays; macro bodies at several depths (or macro tiers) so macro-heavy designs can use N > 2; `place.tier_pitch` (12 -> 8-10: the upper levels of every tier are 0.5-2.1% full at N = 4). | 2 weeks | Clock arrival spread <= the 2D H-tree spread + N rt; pico_tdma8n_rf footprint <= 0.35x at N = 4; a tier pitch below 12 only if hard-pass failures stay within 1.5x. |
| **5. Compact vias** | Racetrack and 2 x 2 helix as router macros (solid only, both directions); glass riser for steep upward arcs with deck rules VIA.GLASS.* (keep-out without the capped exemption, air above every riser dust, driver below its sinks), LVS one-way edges, a vanilla-client proof. | 1-2 weeks | Only on evidence. Today 8-17% of tier-crossing arcs are steeper than a staircase (SERV 12% at N = 4, 17% at N = 8; picorv32 8%), about 1% of all arcs, and they route. Go if their detour wire exceeds 3% of the total or they dominate hard-pass failures. |
| **6. Dense cells (research)** | Upward pin escape, wires over cells; then more wire levels per tier with level-pair preferred directions and layer assignment. | open | A 500-cell block at padding 3 with the full bar before any flow work. |

## 5. Implementation status

In this branch. Nothing below is active unless `place.layers` is 3 or more ("layer" and "tier" are the
same thing: `place.layers` is the config key, `placer::TIER_PITCH` = 12 the pitch).

- **`place.layers` accepts 1 to 8** (master: 1, 2). `src/config.rs`, docs/config.md.
- **Partition** (`tools/gpl/fm.py`): `partition_k` splits the cells over any k >= 2 layers by recursive
  FM bisection (floor(k/2) layers against the rest, balance target in that proportion), then
  `best_order` scores every order of the layers by the total layer span of the nets and takes the
  best (at most 8! orders; layers holding macros keep their place). `tools/gpl/gpl.py` charges
  `VIA_RT` per layer crossed. 1 and 2 layers use the old code path.
- **Ports**: port bit k stands on layer k mod N, x column k / N. After legalization the bits sharing a
  column are permuted among their layers to be nearest their nets' cells
  (`placer::import::deal_port_layers`).
- **Search** (`src/router/mod.rs`, section 5.4): `route.y_confine` (windows, guides and tubes keep to
  the layers of a connection's two ends plus n; unset = 0 above 2 layers) and `route.climb_h` (for a
  connection whose ends are on different layers the A* and guide heuristics count a level as a
  staircase step; unset = on above 2 layers).
- **Macros inside the stack** (section 5.5): `macros.stack: auto | off | all`,
  `placer::macro_layers`, per-layer row closing in `abacus_legalize`, body particles and ballast in
  gpl, router marking and search windows that go round a body.
- **LVS**: works on stacked worlds unchanged (it reads only blocks). New metrics `blocks` and `box`;
  `lvs_fault_broken_inter_tier_via_is_open` (adder4 on two tiers; each tier-crossing wire cut halfway
  up its staircase must be reported as `LVS.OPEN`: 26 of 26).
- **Farm**: `farm/stack.yaml` (four designs, 2D and 4 tiers, seeds 1-3), table columns `lvs`, `box`,
  `blocks`, `pnr` (new metric `pnr_s`, place-and-route + DRC time). `tools/route3d/stack_table.py`
  prints the per-seed ratios and the thresholds of section 4 from farm results.
- `src/sim/route3d_tests.rs`: the [M] measurements of section 2 (5 tests, both parity modes).
- `tools/route3d/`: `schem_layers.py`, `cell_area.py` (section 1), `run_table.py`, `steep_arcs.py`,
  `deep_path.py` (sections 5.1, 5.2), `stack_table.py`, `via_use.py` (sections 5.3, 5.4).

Default path with the final binary: `flow --config farm/designs/picorv32_macro.yaml --set
place.init=<pos_p11.json>` gives route state hash `6c0f20dd73808367` (route hash `8325bbd087ce4be7`),
period 474 rt, 0 failed, 0 HARD, 0 router / hold violations, 0 burnouts, LVS PASS, CHECK PASS;
`agni-pnr farm farm/suite.yaml`: all 7 designs pass and route identically to
`farm/baselines/suite.json`. `cargo test --profile fast`: 175 passed, 15 ignored.

### 5.1 SERV, gpl seed 1

`flow --config farm/designs/serv.yaml --set place.seed=1 [--set place.layers=N]`, defaults otherwise.
Every column: 0 failed nets after sink repair, 0 HARD, 0 router violations, 0 hold violations, 0 wrong
state bits at the sign-off period, every pin equal to gate level at the settled period, 3869 / 3869
vectors, 0 burnouts (max 3 turn-offs per torch in 30 rt), CHECK PASS.

| | 2D | 2 tiers | 4 tiers | 8 tiers | 8 tiers, `route.y_confine=1` (same placement) |
|---|---|---|---|---|---|
| die | 1408 x 1392 | 992 x 992 | 704 x 704 | 496 x 496 | 496 x 496 |
| box (x, y, z) | 1409 x 12 x 1394 | 995 x 24 x 996 | 715 x 48 x 710 | 509 x 96 x 493 | 511 x 96 x 493 |
| footprint | 1,964,146 | 991,020 | 507,650 | 250,937 | 251,923 |
| blocks | 1,896,327 | 1,508,949 | 1,315,821 | 1,206,283 | 1,206,927 |
| fill of the box | 8.0% | 6.3% | 5.4% | 5.0% | 5.0% |
| columns with no wire | 61% | 48% | 32% | 16% | 16% |
| routed wire blocks / repeaters | 868,994 / 55,925 | 675,305 / 42,621 | 578,741 / 35,768 | 523,972 / 32,019 | 524,294 / 32,026 |
| nets spanning tiers (of 5,446) | - | 345 | 512 | 663 | 663 |
| hard-pass failures (all repaired) | 35 | 25 | 17 | 22 | 18 |
| gpl HPWL / placement STA | 451,768 / 216 | 308,370 / 164 | 263,597 / 151 | 211,562 / 142 | same |
| reg2reg + high = raw (rt) | 323 + 38 = 361 | 206 + 29 = 235 | 176 + 31 = 207 | 143 + 19 = 162 | 144 + 19 = 163 |
| clock arrival (rt) | 0..224 | 3..167 | 4..125 | 2..86 | - |
| **sign-off period (rt)** | **398** | **259** | **228** | **179** | 180 |
| every-pin settled period | 502 | 333 | 279 | 217 | 212 |
| place-and-route + DRC (s) | 254 | 212 | 204 | 538 | 371 |
| peak RSS (MB) | 698 | 477 | 421 | 399 | 373 |
| chunks to force-load in vanilla | 8,010 | 4,096 | 2,116 | 1,056 | 1,056 |

Times were taken with 4-5 flows running side by side and are indicative. An older 2D run of the same
seed (other binary, GPU gpl is not reproducible) had period 330 and raw 300.

Level use at 4 tiers (`tools/route3d/schem_layers.py`): pin levels 11-12% (cell dust included), every
other level 0.5-4.1%, the five upper levels of each tier 0.5-2.1%. 30% of a tier's wire is on its
levels 3..7. The stack is nowhere near capacity: 13 wires in the fullest column of 48 levels.

Steep arcs (`tools/route3d/steep_arcs.py`, driver-to-sink arcs that change tier with a horizontal run
shorter than the climb): 139 of 1,127 crossing arcs at 4 tiers, 267 of 1,605 at 8.

### 5.2 picorv32 + register-file macro, gpl seed 1

`flow --config farm/designs/picorv32_macro.yaml --set place.seed=1 [--set place.layers=4]`. Both: full
bar, CHECK PASS (incrementing write sequence), 0 burnouts.

| | 2D | 4 tiers |
|---|---|---|
| die / box | 1648 x 1120 / 1650 x 21 x 1123 | 688 x 672 / 699 x 57 x 666 |
| footprint | 1,852,950 | 465,534 |
| blocks | 2,043,589 | 1,530,849 |
| routed wire blocks / repeaters | 885,742 / 56,880 | 629,372 / 39,020 |
| hard-pass failures (all repaired) | 40 | 28 |
| reg2reg + high = raw (rt) | 299 + 76 = 375 | 302 + 57 = 359 |
| clock arrival (rt) | 3..210 | 3..104 |
| **sign-off period (rt)** | **413** | **395** |
| every-pin settled period | 509 | 430 |
| peak RSS (MB) | 731 | 413 |
| chunks to force-load in vanilla | 7,560 | 1,935 |

Why the period barely moves (`signoff.timing_report: 10` on both routes):

| | 2D | 4 tiers |
|---|---|---|
| worst endpoint | two long nets: 161 rt over 1,301 blocks + 119 rt over 1,203 blocks; 12 rt of gates | the carry chain: 64 gates = 128 rt, wire 172 rt over 2,619 blocks (41 per gate) |
| mean of the 10 worst: gates / wire (rt) | 23 / 234 | 119 / 156 |
| raw period with zero wire | 253 | 192 |
| raw period with gates only | 138 | 138 |

The stack removed the long nets (the zero-wire floor fell by 61 rt) and uncovered the chain. The chain
is not a partition problem: `tools/route3d/deep_path.py` shows the deepest path (65 hops, 133 rt of
gates) entirely on one tier in the 4-tier placement, at 25 blocks per hop as placed (45 in 2D) and 41
as routed. A hop of 15 blocks or less would cost no repeater at all; hops are 25-45 because cells sit
11-17 apart in a row and rows 22 apart. That is the cell pitch (phase 3), not the stack.

### 5.3 Phase 1: four designs, gpl seeds 1-3, 2D against 4 tiers

`agni-pnr farm farm/stack.yaml`: 2D and 4 layers, gpl seeds 1-3, defaults otherwise. Three rows per
seed: `2D`; `4 layers, study search` = the stack with the 2D search (windows over every level, flat
heuristic; the binary of the phase-1 commit); `4 layers` = the final binary (section 5.4). Every row
ran gpl itself, and GPU gpl is not reproducible at a fixed seed, so the two 4-layer rows of a seed
are two placements. Ratios are against the 2D run of the same seed (none where that run did not
route). Route s = place-and-route + DRC, wall clock with other flows running side by side (5 for the
2D and study rows, 8-10 for the final rows); hard-pass failed = nets handed to sink repair; bar =
the full bar of section 4 including LVS.

**pico_soc_rf (picorv32 + ROM macro + register-file macro)**

| config | seed | box (x, y, z) | footprint | blocks | period | peak RSS | route s | wall s | hard-pass failed | LVS | bar |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 2D | 1 | 1365x21x1366 | 1,864,590 | 1,956,652 | 394 | 747 MB | 190 | 434 | 17 | PASS | pass |
| 4 layers | 1 | 724x57x726 | 525,624 (0.28x) | 1,638,628 (0.84x) | 333 (0.85x) | 468 MB (0.63x) | 179 (0.94x) | 423 | 21 | PASS | pass |
| 4 layers, study search | 1 | 724x57x730 | 528,520 (0.28x) | 1,642,222 (0.84x) | 322 (0.82x) | 464 MB (0.62x) | 310 (1.63x) | 541 | 15 | PASS | pass |
| 2D | 2 | 1365x21x1361 | 1,857,765 | 1,897,156 | 365 | 746 MB | 204 | 446 | 15 | PASS | pass |
| 4 layers | 2 | 726x57x728 | 528,528 (0.28x) | 1,591,682 (0.84x) | 351 (0.96x) | 456 MB (0.61x) | 198 (0.97x) | 418 | 33 | PASS | pass |
| 4 layers, study search | 2 | 729x57x728 | 530,712 (0.29x) | 1,594,432 (0.84x) | 346 (0.95x) | 463 MB (0.62x) | 284 (1.39x) | 511 | 19 | PASS | pass |
| 2D | 3 | 1365x21x1368 | 1,867,320 | 1,937,966 | 347 | 750 MB | 201 | 460 | 12 | PASS | pass |
| 4 layers | 3 | 725x57x732 | 530,700 (0.28x) | 1,603,596 (0.83x) | 339 (0.98x) | 458 MB (0.61x) | 136 (0.68x) | 352 | 23 | PASS | pass |
| 4 layers, study search | 3 | 732x57x728 | 532,896 (0.29x) | 1,605,460 (0.83x) | 335 (0.97x) | 463 MB (0.62x) | 265 (1.32x) | 488 | 14 | PASS | pass |

**picorv32+macro**

| config | seed | box (x, y, z) | footprint | blocks | period | peak RSS | route s | wall s | hard-pass failed | LVS | bar |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 2D | 1 | 1652x21x1123 | 1,855,196 | 2,046,863 | 421 | 731 MB | 267 | 495 | 49 | PASS | pass |
| 4 layers | 1 | 698x57x666 | 464,868 (0.25x) | 1,522,975 (0.74x) | 380 (0.90x) | 417 MB (0.57x) | 188 (0.70x) | 375 | 28 | PASS | pass |
| 4 layers, study search | 1 | 699x57x666 | 465,534 (0.25x) | 1,532,391 (0.75x) | 413 (0.98x) | 418 MB (0.57x) | 302 (1.13x) | 488 | 22 | PASS | pass |
| 2D | 2 | 1650x21x1123 | 1,852,950 | 2,032,579 | 399 | 732 MB | 295 | 520 | 45 | PASS | pass |
| 4 layers | 2 | 695x57x664 | 461,480 (0.25x) | 1,521,833 (0.75x) | 341 (0.85x) | 413 MB (0.56x) | 181 (0.61x) | 371 | 18 | PASS | pass |
| 4 layers, study search | 2 | 699x57x666 | 465,534 (0.25x) | 1,523,773 (0.75x) | 351 (0.88x) | 574 MB (0.78x) | 394 (1.33x) | 581 | 15 | PASS | pass |
| 2D | 3 | 1650x21x1124 | 1,854,600 | 2,037,441 | 387 | 731 MB | 278 | 516 | 42 | PASS | pass |
| 4 layers | 3 | 693x57x660 | 457,380 (0.25x) | 1,528,059 (0.75x) | 398 (1.03x) | 408 MB (0.56x) | 165 (0.60x) | 362 | 32 | PASS | pass |
| 4 layers, study search | 3 | 694x57x664 | 460,816 (0.25x) | 1,525,153 (0.75x) | 402 (1.04x) | 414 MB (0.57x) | 268 (0.97x) | 453 | 17 | PASS | pass |

**SERV**

| config | seed | box (x, y, z) | footprint | blocks | period | peak RSS | route s | wall s | hard-pass failed | LVS | bar |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 2D | 1 | 1410x12x1392 | 1,962,720 | 1,908,813 | 362 | 699 MB | 318 | 828 | 38 | PASS | pass |
| 4 layers | 1 | 712x48x716 | 509,792 (0.26x) | 1,316,461 (0.69x) | 196 (0.54x) | 425 MB (0.61x) | 126 (0.40x) | 467 | 17 | PASS | pass |
| 4 layers, study search | 1 | 715x48x710 | 507,650 (0.26x) | 1,318,011 (0.69x) | 206 (0.57x) | 422 MB (0.60x) | 370 (1.16x) | 820 | 19 | PASS | pass |
| 2D | 2 | - | - | - | - | 295 MB | 1179 | 1188 | 45 | - | FAIL: 3 nets unrouted |
| 4 layers | 2 | 712x48x710 | 505,520 | 1,333,511 | 211 | 422 MB | 117 | 474 | 14 | PASS | pass |
| 4 layers, study search | 2 | 714x48x710 | 506,940 | 1,321,437 | 207 | 421 MB | 240 | 632 | 13 | PASS | pass |
| 2D | 3 | 1410x12x1392 | 1,962,720 | 1,896,303 | 345 | 698 MB | 386 | 950 | 38 | PASS | pass |
| 4 layers | 3 | 711x48x710 | 504,810 (0.26x) | 1,321,831 (0.70x) | 213 (0.62x) | 420 MB (0.60x) | 110 (0.28x) | 456 | 9 | PASS | pass |
| 4 layers, study search | 3 | 712x48x710 | 505,520 (0.26x) | 1,317,925 (0.69x) | 214 (0.62x) | 422 MB (0.60x) | 301 (0.78x) | 705 | 14 | PASS | pass |

**SHA-256**

| config | seed | box (x, y, z) | footprint | blocks | period | peak RSS | route s | wall s | hard-pass failed | LVS | bar |
|---|---|---|---|---|---|---|---|---|---|---|---|
| 2D | 1 | 2131x12x2118 | 4,513,458 | 5,939,799 | 548 | 1544 MB | 945 | 2546 | 53 | PASS | pass |
| 4 layers | 1 | 1077x48x1058 | 1,139,466 (0.25x) | 4,709,887 (0.79x) | 487 (0.89x) | 1129 MB (0.73x) | 749 (0.79x) | 2208 | 44 | PASS | pass |
| 4 layers, study search | 1 | 1083x48x1061 | 1,149,063 (0.25x) | 4,712,795 (0.79x) | 486 (0.89x) | 1157 MB (0.75x) | 1430 (1.51x) | 2992 | 34 | PASS | pass |
| 2D | 2 | 2132x12x2118 | 4,515,576 | 5,594,855 | 527 | 1477 MB | 799 | 2227 | 34 | PASS | FAIL: 2 torch burnouts |
| 4 layers | 2 | 1081x48x1060 | 1,145,860 (0.25x) | 4,246,015 (0.76x) | 474 (0.90x) | 1118 MB (0.76x) | 584 (0.73x) | 1890 | 33 | PASS | pass |
| 4 layers, study search | 2 | 1081x48x1062 | 1,148,022 (0.25x) | 4,260,295 (0.76x) | 475 (0.90x) | 1145 MB (0.78x) | 1135 (1.42x) | 2450 | 39 | PASS | pass |
| 2D | 3 | 2132x12x2118 | 4,515,576 | 5,803,211 | 594 | 1502 MB | 862 | 2486 | 43 | PASS | pass |
| 4 layers | 3 | 1078x48x1058 | 1,140,524 (0.25x) | 4,203,425 (0.72x) | 522 (0.88x) | 1102 MB (0.73x) | 621 (0.72x) | 1998 | 36 | PASS | pass |
| 4 layers, study search | 3 | 1080x48x1060 | 1,144,800 (0.25x) | 4,165,195 (0.72x) | 505 (0.85x) | 1106 MB (0.74x) | 1092 (1.27x) | 2512 | 36 | PASS | pass |

**Bar.** All 24 stacked runs pass the full bar and LVS; every net that failed the hard pass was
repaired, so no layer-crossing net was left unrouted on any seed. LVS extracts the netlist from the
blocks alone, so its PASS is the independent proof that every staircase between layers connects
(and `lvs_fault_broken_inter_tier_via_is_open` shows it reports one that does not).

**Two 2D runs failed**, on the default path (the 2D code path is master's): SERV seed 2 left 3 nets
unrouted near the port row (nets 109, 110, 171; sink repair gave up after 912 s), SHA-256 seed 2
routed and passed LVS but had 2 torch burnouts in the sign-off window (VAN.BURN.2, 8 turn-offs in
30 rt). The stacked runs of the same seeds pass. The placements are kept in
`tmp/farm/stack_p1/{serv,sha256}/2d/s2/positions.json` of the branch worktree.

**Verdict per threshold** (section 4; worst run over the designs and seeds):

| threshold | limit | 4 layers (final search) | 4 layers, study search |
|---|---|---|---|
| footprint | <= 0.30x | 0.25-0.28x: go | 0.25-0.29x: go |
| blocks | <= 0.80x | SERV 0.69-0.70x, picorv32+macro 0.74-0.75x, SHA-256 0.72-0.79x: go. pico_soc_rf 0.83-0.84x: **no-go** | the same |
| peak RSS | <= 1.0x | 0.56-0.76x: go | 0.57-0.78x: go |
| route time | <= 1.5x | 0.28-0.97x: go | 0.78-1.63x: **no-go** (pico_soc_rf s1 1.63x, SHA-256 s1 1.51x) |
| period, every design | <= 1.0x | 0.54-0.98x on 10 of 11 pairs; picorv32+macro s3 1.03x (398 rt against 387): **no-go** by one run | 0.57-0.98x on 10 of 11; the same seed 1.04x: **no-go** |
| period, SERV | <= 0.70x | 0.54-0.62x: go | 0.57-0.62x: go |
| a layer-crossing net fails repair | never | never: go | never: go |

Two thresholds are missed, both narrowly and neither by a failure of the stack:

- **Blocks on pico_soc_rf.** Its two macro bodies are 339k blocks (17% of the 2D build, the levels
  under the logic in `tools/route3d/schem_layers.py`) and are the same blocks at any N. Without them
  the ratio is 0.79-0.80x, still the weakest of the four designs.
- **Period on one picorv32+macro seed.** Median over the seeds: 399 -> 380 rt (0.95x); pico_soc_rf
  365 -> 339 (0.93x); SHA-256 548 -> 487 (0.89x); SERV 345-362 -> 196-213. The 2D seeds of picorv32
  alone span 387-421 rt, so 398 against 387 is inside the seed spread. Its critical path is the
  carry chain (section 5.2), which the stack does not shorten.

The route-time miss of the study search is what phase 2 removed: with the final search the stack
routes faster than 2D on every design and seed.

### 5.4 Phase 2: the stack-aware search

**Where the time went.** One placement per table (`route-bench` with `diag.prof`). Pops do not depend
on machine load; the seconds were taken with 3-5 other flows running. Every row ends with 0 failed
nets after sink repair, and the wire is the same within 1%.

SERV, 8 layers (the 8-layer positions of section 5.1):

| search | hard-pass pops | hard-pass failed nets | sink repair (s) | route total (s) |
|---|---|---|---|---|
| study: windows span every level, Manhattan heuristic | 271.8M | 22 | 187 | 556 |
| `y_confine` 0, Manhattan heuristic | 231.2M | 26 | 99 | 401 |
| climb term on every connection, `y_confine` 1 | 84.7M | 22 | 43 | 166 |
| climb term on every connection, `y_confine` 0 | 72.4M | 29 | 25 | 122 |
| the same two with tile x layer tubes | 87.6M / 72.8M | 31 / 32 | 155 / 26 | 282 / 120 |
| climb term on layer-changing connections, `y_confine` 1 | 98.5M | 19 | 25 | 134 |
| **climb term on layer-changing connections, `y_confine` 0: the default** | **86.7M** | **19** | 23 | **113** |
| 2D: the same seed's 2D placement | 175.1M | 35 | 56 | 261 |

pico_soc_rf, 4 layers (seed 1 of the final farm):

| search | hard-pass pops | hard-pass failed nets | sink repair (s) | route total (s) |
|---|---|---|---|---|
| study: windows span every level, Manhattan heuristic | 200.8M | 12 | 12 | 240 |
| climb term on every connection, no confinement | 118.2M | 28 | 79 | 256 |
| climb term on every connection, `y_confine` 1 | 107.9M | 26 | 78 | 233 |
| climb term on every connection, `y_confine` 0 | 91.2M | 31 | 30 | 149 |
| climb term on layer-changing connections, `y_confine` 1 | 158.1M | 18 | 21 | 193 |
| **climb term on layer-changing connections, `y_confine` 0: the default** | **122.1M** | **21** | 33 | **153** |

- **The heuristic was the cost, not the window.** 1.5 x Manhattan distance prices a level like a
  horizontal step. A climb is a staircase: every level also takes a horizontal step and the via
  penalty. With that underestimate a connection between layers flooded its window before it
  climbed: the pops of a long search were about the window's volume, and the guide ran out of budget
  91 times on 8-layer SERV. `route.climb_h`: h = 1.5 x max(H, V) + via x V in the detailed search and
  2 x max(H, V) + via x V in the guide (H = horizontal distance, V = levels). Guides: 1,175 of 1,175
  found, 0.28M pops in total.
- **Only for connections that change layer.** With the climb term on every connection the search
  also stopped hopping over local obstacles through a layer's upper levels, and the hard pass failed
  about twice as many nets at 4 layers (pico_soc_rf 12 -> 28; the first final farm: SHA-256 59-77
  against 34-39, picorv32+macro 30-38 against 15-22). A connection inside one layer keeps the flat
  heuristic, exactly as in 2D (`router::climbs`): pico_soc_rf 31 -> 21 and SERV 29 -> 19 failed nets at
  the same route time.
- **`route.y_confine` 0**: a connection inside one layer searches that layer only; one between layers
  searches the layers from one end to the other. It mostly cuts the searches that fail (they exhaust
  the window, so the window's volume is their price). `y_confine` 1 buys 0-3 fewer hard-pass failures
  for 14-30% more pops, so 0 is the default.
- **Tile x layer tubes** (the tube of a guided connection limited to the layers the guide uses in
  each tile) were built and measured: no fewer pops and more hard-pass failures. Removed again.
- **Via capacity** was measured instead of modelled (`tools/route3d/via_use.py`: the wire cells on the
  top level of each layer bound the crossings of that boundary from above; 16 x 16 tiles, capacity 128
  at wire pitch 2):

  | route | boundary levels filled | wire cells per tile, mean | fullest tile | tiles over 50% |
  |---|---|---|---|---|
  | SHA-256, 4 layers, s1 | 3.0-4.4% | 7.7-11.3 | 71 of 128 | 0.05% (boundary 0/1), else 0 |
  | pico_soc_rf, 4 layers, s3 | 0.9-1.5% | 2.3-4.1 | 42 | 0 |
  | SERV, 8 layers, s1 | 0.7-1.2% | 1.8-3.0 | 39 | 0 |
  | picorv32+macro, 8 layers, s1 | 0.6-1.3% | 1.5-3.4 | 38 | 0 |

  Demand is 1-9% of the capacity, so the guide got the climb-aware cost but no capacity term: it
  would never bind. Revisit at a tier pitch below 12 or with denser cells.

**N = 8 against the 2D run of the same seed** (final binary and gpl; the 2D runs are the farm of
section 5.3). Route s = place-and-route + DRC, taken with 8-10 flows side by side for the 8-layer
runs and 5 for the 2D runs.

| design, seed | box at 8 layers | route s: 2D -> 8 layers | hard-pass failed nets | sign-off period (rt) | peak RSS (MB) | LVS / bar |
|---|---|---|---|---|---|---|
| SERV s1 | 507 x 96 x 494 | 318 -> 162 (0.51x) | 38 -> 22 | 362 -> 178 (0.49x) | 699 -> 380 | PASS / pass |
| SERV s2 | 509 x 94 x 490 | 2D left 3 nets unrouted -> 134 | 45 -> 21 | - -> 204 | - -> 371 | PASS / pass |
| SERV s3 | 512 x 94 x 490 | 386 -> 137 (0.35x) | 38 -> 26 | 345 -> 210 (0.61x) | 698 -> 369 | PASS / pass |
| picorv32+macro s1 | 494 x 105 x 490 | 267 -> 151 (0.57x) | 49 -> 20 | 421 -> 450 (1.07x) | 731 -> 429 | PASS / pass |
| picorv32+macro s2 | 490 x 105 x 495 | 295 -> 193 (0.65x) | 45 -> 30 | 399 -> 423 (1.06x) | 732 -> 378 | PASS / pass |
| picorv32+macro s3 | 490 x 105 x 492 | 278 -> 156 (0.56x) | 42 -> 23 | 387 -> 430 (1.11x) | 731 -> 378 | PASS / pass |

Phase-2 verdict: **go**. All six 8-layer runs pass the full bar with LVS; route time is 0.35-0.65x of
the 2D run (limit 1.0x) and the hard pass fails fewer nets than in 2D on every seed. Footprint 0.13x,
blocks 0.63-0.71x.

The period is not part of the phase-2 rule, and it splits by design: SERV 0.49-0.61x, picorv32+macro
1.06-1.11x (0.85-1.03x at 4 layers, section 5.3). At 8 layers the min-cut partition bounces
picorv32's deepest path (the 65-hop carry chain) between layers: 5, 9 and 16 layer changes on seeds
1-3, 72-204 levels of staircase, against 0-1 changes at 4 layers (`tools/route3d/deep_path.py`). See
open question 2.

**Correction (section 5.6).** The three 8-layer picorv32+macro placements above came from a gpl bin
grid of 20 x 14, on which gpl's density weight is miscalibrated (lambda0 6.1-7.8e-9 against 8e-11;
gpl stopped at iteration 191). With `place.gpl_args: ["--bins", "19"]` the same seeds give
411 / 377 / 397 rt on the full bar, 0.94-1.03x of 2D (median 0.99x), with the same partition and the
same 5, 9 and 16 layer changes. On those routes the chain's hops that change layer cost 1.4-1.9 rt
each, its hops that stay on a layer 2.2-2.5 rt: the layer changes are not what bounds the period.

**Odd N.** SERV at 3 layers, seed 1: full bar, LVS PASS, die 816 x 800, box 822 x 36 x 801, 1,481,733
blocks, period 236 rt, route 140 s, 449 MB.

**Layer order.** `best_order` against the order the recursive bisection leaves: total layer span of
the nets -5% to -23% at 8 layers (picorv32+macro 2,258 -> 1,894, 2,351 -> 1,805, 2,361 -> 2,122; SERV
1,043 -> 905, 1,160 -> 963, 1,402 -> 1,336), 0 to -15% at 4.

**Ports.** Dealing the port bits of a column to the layers of their cells cuts the layers crossed by
port nets by 20-42% (SERV 8 layers 6,310 -> 4,032; picorv32+macro 8 layers
5,061 -> 3,145; SHA-256 4 layers 5,477 -> 3,156).

Not done from the phase-2 list: `VIA_COST` in the slot annealer (the gpl flow does not anneal large
designs), z as a gpl variable (the exhaustive order is exact for a given partition; the partition
itself is still plain min-cut, see open question 2), pico_tdma8n_rf at N = 2 (superseded by section
5.5).

### 5.5 Macros inside the stack (`macros.stack`)

**The floor.** A tier macro (register file, ROM) has its body under the logic and reaches the pin
level through riser strips (docs/multi_macro.md). With every body under layer 0 the footprints must
be disjoint, so the die of a macro-heavy design cannot go below (padded macro footprints) /
`place.macro_pack` whatever N is: pico_tdma8n_rf (20 macros) is floored at 2.81M blocks^2 per layer
at 4 layers, half of its 2D die.

**Design: the same macro, 12 t higher.** A macro whose pins are on layer t >= 2 has its body in
layer t - 1. No new geometry and no new MCHPRS proof: the blocks are the proven tier macro, only the
y origin changes.

- Layer t - 1 is closed to cells and to routes over the macro's whole footprint (levels pin - 16 to
  pin - 5); in layer t only the riser strips are closed (pin - 4 to pin + 1), as for a macro under
  the stack.
- Two planes of macros: under the stack (pins on layer 0) and inside it (pins on layers 2 to N - 1).
  Macros of one plane keep disjoint footprints (an inside macro's strips are on the levels of the
  next layer's bodies); macros of different planes may overlap. Pin layer 1 is not used: its body
  would be in layer 0, where the strips of the macros under the stack stand.
- `placer::macro_layers` decides. `auto`: largest macro first, a macro moves inside while that makes
  the die smaller, where die = max(utilisation closure with the inside bodies counted as mass,
  floor of the plane under the stack, floor of the plane inside); `all` and `off` force it.
  Needs 3 or more layers, a large design and tier macros only.
- gpl: an inside macro is density over its whole padded footprint in layer t - 1 plus the strips
  in layer t, ballast of that mass in the FM partition, and only macros of one plane are pushed
  apart. Abacus closes rows per layer and keeps the same-plane rule.
- Router: the body box is closed (`OccupancyGrid::bodies`). A body is a wall in its layer, so a
  connection from above it to below it has to leave the footprint. A search window that meets a body
  is widened to go round it (`SearchWindow::around_bodies`, the footprint + 24) and the connection is
  routed through a guide and its tube whatever its length; without that 88 nets of pico_soc_rf
  failed the hard pass and sink repair stalled.
- DRC, LVS, STA, hold and the sign-off are unchanged: they read the routed blocks.

**`auto` moves a macro inside only when it pays**: each macro must shrink the die by 2% and all of
them together by 10% (`macros.stack_step_gain`, `macros.stack_min_gain`; section 5.6 measures them
again and keeps them). A body inside
the stack costs routability and period, so a small gain is a loss. pico_soc_rf at 4 layers is the
evidence: without the thresholds `auto` moved one of its two macros inside for a 0.7% smaller die,
and the period on seeds 1-3 was 412 / 398 / 347 rt against 341 / 335 / 350 with both under the
stack (same binary otherwise). With the thresholds it leaves both under the stack. Forced
(`macros.stack: all`, seed 1) both bodies are inside: box 763 x 48 x 728 instead of 724 x 57 x 726,
full bar, period 412 rt.

**pico_tdma8n_rf (16,531 cells, 20 macros), 4 layers, gpl seed 1, `macros.stack: auto`**, final binary;
the 2D column is the run of section 1:

| | 2D | 4 layers, every body under the stack | 4 layers, `auto` |
|---|---|---|---|
| macros inside the stack | - | 0 of 20 | 5 of 20 (pin layers: 15 on layer 0, 2 on layer 2, 3 on layer 3) |
| die per layer (blocks^2) | 2400 x 2400 | 2,805,620: the macro floor (not run) | 1296 x 1280 = 1,658,880 |
| box | 2401 x 21 x 2398 | | 1302 x 57 x 1288 |
| footprint | 5,757,598 | about 0.49x | 1,676,976 (**0.29x**) |
| blocks | 7,708,710 | | 7,199,934 (0.93x) |
| sign-off period (rt) | 546 | | 461 (0.84x); raw STA 419 |
| peak RSS | 2.54 GB | | 1.66 GB (0.65x) |
| route s | 1524 | | 922 (0.60x), with 8-10 flows side by side |
| hard-pass failed -> after repair | | | 133 of 17,377 -> 0 |
| sign-off | | | 0 HARD, 0 router / hold violations, 7870 / 7870 vectors, 0 of 7871 cycles differ at 555 rt, 0 burnouts, CHECK PASS |
| LVS | | | PASS: 34,331 of 34,331 connections matched, 9.0 s |

Verdict against the phase-4 threshold (footprint <= 0.35x at N = 4): **go**, 0.29x. The 2D macro floor
is broken: the die is 41% under the floor of the plane under the stack.

One seed. An earlier binary (the climb term on every connection, 6 macros inside) gave the same die
and the full bar on the same seed with 190 hard-pass failures and a period of 587 rt, so the period
of this design is not settled by one run; the footprint is.

**What it costs, and what still limits it.**

- A body is a wall one layer thick. Nets between the cells above it and the cells below it go round
  the footprint, and by default gpl does not know that. Section 5.6 measures it: under 1.3% of the
  wire, and not what makes pico_soc_rf slower with a body inside.
- Two planes only. Pin layer 1 is unused (its bodies would stand in the strips of the macros under
  the stack), and the macros inside the stack keep disjoint footprints whatever their pin layer (a
  macro's strips are on the levels of the next layer's bodies). The die cannot go below the larger
  of the two planes' floors; more planes need strips that pass a body, a new macro geometry.
- Blocks barely fall (0.93x). The bodies do not change with N (the 15 under the stack alone are
  1.41M blocks, the levels under the logic), and the rest shrinks less than on the designs
  without bodies inside the stack; why was not analysed. The stack buys footprint (0.29x), memory
  (0.65x) and route time here.
- `auto` works on the die estimate only. It does not look at which macros talk to which cells; the
  largest go inside first.

### 5.6 Phase 3: denser rows (`place.row_classes`)

Branch `dense-rows`. Off by default; with the key off the die, the gpl problem and the legaliser are
the old code path (p11 route state hash `6c0f20dd73808367`, suite routes identical).

**What sets the row pitch and the x spacing today.** "Physical" = a redstone rule with an MCHPRS
test behind it (sections 1.2 and 2, `src/sim/prim_tests.rs`); "model" = a simplification of the
placer; "measured" = a number chosen by experiment, with the experiment that bounds it.

| what | value today | kind | what it costs, and what bounds it |
|---|---|---|---|
| Row pitch = deepest standard cell + `spacing_z`, the same for every row (`placer::std_row_pitch`) | 14 (MUX) + 8 = 22 | model | 86-94% of the cells are 4 or 7 deep (picorv32+macro: 3,021 cells 4 deep, 2,238 7 deep, 329 14 deep); each of them reserves 22. Rows by depth class: padded mass 0.64x (picorv32+macro), 0.75x (SERV), 0.71x (SHA-256), 0.64x (pico_soc_rf) |
| The deepest cell is the MUX (9 x 14); the comparator MUX is 5 x 8 (`synthesis.cells.mux: cmp`, 1 rt slower, drive 9 instead of 10) | 14 | model (library default) | With the comparator MUX every row is 8 or 10 deep: pitch 16 (picorv32) or 18 (DFFE designs), padded mass 0.71-0.82x with no placer change |
| Channel between rows, `place.spacing_z` | 8 | measured | Holds the 2-deep output stubs of the row north, the 2-deep input stubs of the row south (`route.pin_stub_depth`, `route.src_stub_depth`: 3/1, 2/3 and 3/2 were worse, 1/1 sealed pins) and what is left at the pin level: 4 blocks = 2 tracks at pitch 2. 6 (one track) routes picorv32+macro with fewer hard-pass failures (31 against 49 in 2D); 4 (no track; with x 4) did not finish the hard pass in 42 CPU-minutes |
| Gap between cells in a row, `place.spacing_x` | 8 | measured | 6 costs hard-pass failures and time on picorv32+macro 2D (58 against 49, 323 s against 267 s); 6 / 6: 62 failures, 459 s |
| Wire isolation: no foreign conductor in the 4 cardinal neighbours at dy -1, 0, +1; a support under every wire | track pitch 2 | physical | Sets how many tracks a channel holds. Not changed here |
| Input pins are entered flat from the north, outputs leave south; E/W air guards and y-1 supports at every pin; no routed wire directly on a cell block | - | physical | Why a channel is needed at all at the pin level: every net starts and ends in it. Not changed here |
| Repeater-free reach = driver strength - sink minimum | 9-14 blocks (AND/NOR/XOR/NOT drive 15, NAND/DFF 14, OR 13, MUX 10) | physical | The hop to the next row with the pins in one column is pitch - depth + 1 + \|dx\|: 19 (NAND) or 16 (AND) at pitch 22, so **every gate-to-gate hop costs at least 1 rt today**; 9-13 at pitch 16, where the same hop costs 0 |
| Cell orientation: inputs on the north edge, output on the south edge | - | model (library) | Only a sink in the next row south can be reached without a repeater. A sink in the same row is a U-turn of about 21 blocks (1 rt), a sink north of its driver \|dz\| + 14 |
| Die = padded mass / `place.target_util` | 0.8 | measured (2026-12-02) | Unchanged; the denser rows shrink the mass, not the utilisation |
| Port row: one port bit every `place.port_pitch` blocks | 4 | measured | picorv32+macro in 2D is 1648 wide whatever the rows are (409 port bits): only its z shrinks, and its worst 2D paths are two nets that cross the die in x (166 rt / 1336 blocks and 122 rt / 1242 blocks on seed 1). At 4 layers the ports are dealt over the layers and the die is free |

So nothing physical stands behind 22: the pitch is a placer simplification plus one library cell. The
channel (8) and the gap (8) are measured numbers with little room under them (z 6 works, x 6 costs,
4 does not route), and they are the pin-access rules of section 1.2, which this phase does not touch.
No new spacing rule was introduced: an 8-deep channel is what every MUX cell already has behind it
today, so no new MCHPRS primitive test was needed.

**Thresholds, set before the first dense run** (the table of section 4 gave the last three):

| | threshold |
|---|---|
| T0 | every reported run passes the full bar |
| T1 | footprint <= 0.80x of the run of the same design, seed and layer count |
| T2 | blocks <= 1.0x and peak RSS <= 1.0x (median) |
| T3 | hard-pass failures <= 1.5x (median) |
| T4 | route time <= 1.5x (median) |
| T5 | period: median <= 1.0x on every design, <= 0.85x on picorv32+macro |
| T6 | wire on picorv32+macro's worst path <= 0.6x (4 layers: 172 -> about 100 rt) |
| T7 | default path byte-identical (p11 hash, suite routes, `cargo test --release`) |

Prediction written down with them: T5's 0.85x and T6 fail on density alone, because a denser die
scales the chain's wire by the linear shrink (0.8x at 0.64x area) and the chain's hops are not
N-to-S aligned.

**What was built.**

- **`place.row_classes`** (`src/config.rs`, `src/placer/mod.rs`, `src/placer/import.rs`). The depth
  classes of a design are its distinct standard-cell depths, a depth one block under a class joining
  it (7 and 8 share rows of 8). `padded_mass` counts (w + spacing_x) x (class depth + spacing_z), so
  the die follows; `place-export` gives every cell its `pitch` and gpl's cell mass uses it (three
  lines in `tools/gpl/gpl.py`); `abacus_legalize` plans the rows of each layer per class
  (`plan_class_rows`): each class gets the rows that hold its cells at one common fill, each row
  wants the mean target z of its share of the class's cells, and all rows are put along z in that
  order without overlap at the least squared displacement. A cell then takes the nearest row of its
  class (a deeper row only if its class is full). Macros close rows as before. Not supported with the
  slot annealer (`--refine-temp > 0`), which assumes one pitch.
- Tests (`placer::import::tests`): `depth_classes_join_one_block_apart`,
  `class_rows_lie_where_the_cells_are`, `row_classes_legalize_a_netlist` (legal, one class per row,
  channels kept; with the key off every row is a multiple of the pitch).
- `signoff.timing_report` also prints every hop of the worst path (`TIMING hop`: dx, dz, routed
  length, rt of wire) and how many hops cost 0 or 1 rt.
- `tools/route3d/chain_stack.py` and `tools/gpl/gpl.py --pin FILE`: an experiment (chain columns,
  below), not part of the flow. `--pin` holds the named cells at given origins, and on a given
  layer, for the whole gpl run (17 lines, reached through `place.gpl_args`); the tool writes the
  pin file for the deepest paths of a `place-export` problem.

**How the runs were made.** `agni-pnr flow` on the four designs of section 5.3, gpl seeds 1-3, 2D and
`place.layers: 4`, against the run of the same design, seed and layer count from section 5.3
(`stack_p1` for 2D, the final search for 4 layers). Every run counted below passes the full bar and
LVS; a run that does not is named. Place-and-route seconds are wall times on a machine that ran up
to 12 jobs at once: the same p11 route (equal hash) took 224 s and 413 s in two runs of this study,
so read the time ratios as upper bounds. Hard-pass failures do not depend on load.

**Existing keys first** (picorv32+macro, 2D, seed 1; all full bar):

| run | die | footprint | blocks | period (rt) | hard-pass failed | place-and-route (s) |
|---|---|---|---|---|---|---|
| defaults | 1648 x 1120 | 1,855,196 | 2,046,863 | 421 | 49 | 267 |
| `place.spacing_z_override: 6` | 1648 x 1008 | 1,656,306 | 1,934,991 | 395 | 31 | 262 |
| `place.spacing_x: 6` | 1648 x 928 | 1,524,600 | 1,935,867 | 435 | 58 | 323 |
| both 6 | 1648 x 848 | 1,394,288 | 1,926,757 | 423 | 62 | 459 |
| both 4 | 1648 x 608 | not routed in 42 CPU-minutes (stopped) | | | | |
| `synthesis.cells.mux: cmp` | 1648 x 800 | 1,328,288 | 1,799,901 | 403 | 50 | 551 |
| comparator MUX and spacing_z 6 | 1648 x 704 | 1,171,017 | 1,711,001 | 387 | 63 | 405 |

The comparator MUX with spacing_z 6 is a uniform row pitch of 14 (16 with DFFE cells): the same
footprint as rows by depth class, from two keys that exist. In 2D none of this moves picorv32's
period: x is bound by the port row and the worst paths are the two die-crossing nets.

**Rows by depth class: the matrix.** `place.row_classes: true` with `synthesis.cells.mux: cmp`
(classes 4 and 8; 4, 8 and 10 with DFFE cells). "a -> b" = the baseline run -> the dense run.

| design | layers | seed | footprint | blocks | period (rt) | peak RSS (MB) | place-and-route (s) | hard-pass failed | bar |
|---|---|---|---|---|---|---|---|---|---|
| picorv32+macro | 1 | 1 | 1,855,196 -> 1,190,371 (0.64x) | 2,046,863 -> 1,830,357 (0.89x) | 421 -> 384 (0.91x) | 731 -> 524 (0.72x) | 267 -> 432 (1.62x) | 49 -> 58 | pass |
| picorv32+macro | 1 | 2 | 1,852,950 -> 1,190,160 (0.64x) | 2,032,579 -> 1,790,151 (0.88x) | 399 -> 400 (1.00x) | 732 -> 522 (0.71x) | 295 -> 631 (2.14x) | 45 -> 53 | pass |
| picorv32+macro | 1 | 3 | 1,854,600 -> 1,193,466 (0.64x) | 2,037,441 -> 1,799,799 (0.88x) | 387 -> 411 (1.06x) | 731 -> 524 (0.72x) | 278 -> 801 (2.89x) | 42 -> 52 | pass |
| picorv32+macro | 4 | 1 | 464,868 -> 298,080 (0.64x) | 1,522,975 -> 1,308,425 (0.86x) | 380 -> 330 (0.87x) | 417 -> 379 (0.91x) | 188 -> 333 (1.77x) | 28 -> 51 | pass |
| picorv32+macro | 4 | 2 | 461,480 -> 296,474 (0.64x) | 1,521,833 -> 1,299,307 (0.85x) | 341 -> 348 (1.02x) | 413 -> 373 (0.90x) | 181 -> 377 (2.09x) | 18 -> 53 | pass |
| picorv32+macro | 4 | 3 | 457,380 -> 297,009 (0.65x) | 1,528,059 -> 1,305,231 (0.85x) | 398 -> 410 (1.03x) | 408 -> 346 (0.85x) | 165 -> 336 (2.03x) | 32 -> 44 | pass |
| pico_soc_rf | 1 | 1 | 1,864,590 -> 1,181,520 (0.63x) | 1,956,652 -> 1,968,906 (1.01x) | 394 -> 490 (1.24x) | 747 -> 640 (0.86x) | 190 -> 314 (1.65x) | 17 -> 32 | pass |
| pico_soc_rf | 1 | 2 | 1,857,765 -> 1,180,440 (0.64x) | 1,897,156 -> 1,927,246 (1.02x) | 365 -> 646 (1.77x) | 746 -> 640 (0.86x) | 204 -> 337 (1.65x) | 15 -> 37 | pass |
| pico_soc_rf | 1 | 3 | 1,867,320 -> 1,179,347 (0.63x) | 1,937,966 -> 1,890,742 (0.98x) | 347 -> 522 (1.50x) | 750 -> 636 (0.85x) | 201 -> 463 (2.31x) | 12 -> 32 | pass |
| pico_soc_rf, `--bins 45` | 1 | 1 | 1,864,590 -> 1,180,426 (0.63x) | 1,956,652 -> 1,704,638 (0.87x) | 394 -> 337 (0.86x) | 747 -> 534 (0.71x) | 190 -> 180 (0.95x) | 17 -> 27 | pass |
| pico_soc_rf, `--bins 45` | 1 | 2 | 1,857,765 -> 1,180,452 (0.64x) | 1,897,156 -> 1,675,976 (0.88x) | 365 -> 347 (0.95x) | 746 -> 534 (0.72x) | 204 -> 218 (1.07x) | 15 -> 50 | pass |
| pico_soc_rf, `--bins 45` | 1 | 3 | 1,867,320 -> 1,179,380 (0.63x) | 1,937,966 -> 1,694,796 (0.87x) | 347 -> 359 (1.03x) | 750 -> 529 (0.71x) | 201 -> 240 (1.19x) | 12 -> 33 | pass |
| pico_soc_rf | 4 | 1 | 525,624 -> 353,961 (0.67x) | 1,638,628 -> 1,480,810 (0.90x) | 333 -> 346 (1.04x) | 468 -> 402 (0.86x) | 179 -> 311 (1.74x) | 21 -> 32 | pass |
| pico_soc_rf | 4 | 2 | 528,528 -> 353,961 (0.67x) | 1,591,682 -> 1,476,488 (0.93x) | 351 -> 343 (0.98x) | 456 -> 433 (0.95x) | 198 -> 241 (1.21x) | 33 -> 44 | pass |
| pico_soc_rf | 4 | 3 | 530,700 -> 355,180 (0.67x) | 1,603,596 -> 1,498,944 (0.93x) | 339 -> 341 (1.01x) | 458 -> 443 (0.97x) | 136 -> 327 (2.41x) | 23 -> 40 | pass |
| SERV | 1 | 1 | - | - | - | - | 815 | 38 -> 62 | **1 net unrouted** |
| SERV | 1 | 2 | - | - | - | - | 1419 | 45 -> 66 | **3 nets unrouted** |
| SERV | 1 | 3 | - | - | - | - | 2066 | 38 -> 61 | **4 nets unrouted** |
| SERV | 4 | 1 | 509,792 -> 355,782 (0.70x) | 1,316,461 -> 1,224,117 (0.93x) | 196 -> 213 (1.09x) | 425 -> 372 (0.88x) | 126 -> 289 (2.29x) | 17 -> 37 | pass |
| SERV | 4 | 2 | 505,520 -> 357,588 (0.71x) | 1,333,511 -> 1,236,453 (0.93x) | 211 -> 207 (0.98x) | 422 -> 375 (0.89x) | 117 -> 361 (3.10x) | 14 -> 46 | pass |
| SERV | 4 | 3 | 504,810 -> 353,410 (0.70x) | 1,321,831 -> 1,234,991 (0.93x) | 213 -> 208 (0.98x) | 420 -> 371 (0.88x) | 110 -> 262 (2.38x) | 9 -> 40 | pass |
| SHA-256 | 1 | 1 | - | - | - | - | - | - | not routed (stopped) |
| SHA-256 | 1 | 2 | - | - | - | - | - | - | not routed (stopped) |
| SHA-256 | 1 | 3 | - | - | - | - | - | - | not routed (stopped) |
| SHA-256 | 4 | 1 | 1,139,466 -> 797,445 (0.70x) | 4,709,887 -> 3,752,263 (0.80x) | 487 -> 579 (1.19x) | 1,129 -> 1,024 (0.91x) | 749 -> 994 (1.33x) | 44 -> 87 | pass |
| SHA-256 | 4 | 2 | - | - | - | - | - | - | not routed (stopped) |
| SHA-256 | 4 | 3 | - | - | - | - | - | - | not routed (stopped) |

Medians over the seeds where both runs pass:

| design | layers | seeds | footprint | blocks | period | peak RSS | place-and-route | hard-pass failed |
|---|---|---|---|---|---|---|---|---|
| picorv32+macro | 1 | 3 | 0.64x | 0.88x | 399 -> 400 (1.00x) | 0.72x | 2.27x | 45 -> 53 (1.18x) |
| picorv32+macro | 4 | 3 | 0.64x | 0.86x | 380 -> 348 (0.92x) | 0.90x | 1.86x | 28 -> 51 (1.82x) |
| pico_soc_rf | 1 | 3 | 0.63x | 0.99x | 365 -> 522 (1.43x) | 0.86x | 1.68x | 15 -> 32 (2.13x) |
| pico_soc_rf, `--bins 45` | 1 | 3 | 0.63x | 0.87x | 365 -> 347 (0.95x) | 0.71x | 1.09x | 15 -> 33 (2.20x) |
| pico_soc_rf | 4 | 3 | 0.67x | 0.92x | 339 -> 343 (1.01x) | 0.95x | 1.74x | 23 -> 40 (1.74x) |
| SERV | 4 | 3 | 0.70x | 0.93x | 211 -> 208 (0.99x) | 0.88x | 2.48x | 14 -> 40 (2.86x) |
| SHA-256 | 4 | 1 | 0.70x | 0.80x | 487 -> 579 (1.19x) | 0.91x | 1.33x | 44 -> 87 (1.98x) |

- **Footprint 0.63-0.71x, blocks 0.80-0.93x, peak RSS 0.71-0.97x** on every run that routes
  (blocks 0.98-1.02x on pico_soc_rf 2D with gpl's default bin grid; see below).
- **The period does not follow**: 1.00x (picorv32+macro 2D), 0.92x (4 layers), 1.01x (pico_soc_rf 4
  layers), 0.99x (SERV 4 layers), 1.19x on the one SHA-256 run that finished. A die 0.64x in area is
  0.8x in length, and the hops of the worst path are not shorter in rt: the chain still has 0 hops
  with 0 rt of wire (17 with 1 rt, 65 hops, 159 rt against 172).
- **Routability is the price.** Hard-pass failures 1.2-2.9x. **SERV in 2D does not route** (1, 3 and 4
  nets left on seeds 1-3; the baseline leaves 3 on seed 2). The sink left on seed 1 is a port pad in
  the port row (net 117, pad at z -5): SERV's 273 port bits take 1092 of the dense die's 1168 blocks
  of width (78% of the baseline die, 93% of this one). This is the port-row failure of section 6
  question 6, made the common case. **SHA-256: one of six runs finished** (4 layers seed 1: 87
  hard-pass failures against 44, period 1.19x); the other five (2D seeds 1-3, 4 layers seeds 2-3)
  were still in sink repair after 80-105 CPU-minutes and were stopped.
- **With the standard MUX it is worse** (seed 1 only): picorv32+macro 4 layers 383 rt (1.01x,
  footprint 0.66x; with `--bins 21`, see below), SERV 4 layers 236 (1.20x, on an even x even gpl
  grid), pico_soc_rf 2D 422 (1.07x) pass; SERV 2D leaves 1 net;
  picorv32+macro 2D (91 hard-pass failures against 49; the nets left are input-port nets with no path
  at all) and SHA-256 4 layers did not finish in 64 and 52 CPU-minutes. A row class of its own for
  the 14-deep MUX (or the 10-deep DFFE) also puts all cells of one type side by side.
- pico_soc_rf 2D is listed twice. On gpl's default bin grid the three seeds give 490 / 646 / 522 rt;
  with one bin fewer in x (`place.gpl_args: ["--bins", "45"]`) 337 / 347 / 359. That is the next
  finding, and it is not about rows.

**gpl's density weight is miscalibrated when both bin counts are even** (found here, present on
master). `gpl.py` starts every cell in a clump at the die centre and sets the initial density weight
to 0.05 x |wirelength gradient| / |density gradient|. With an even number of bins in x and in z the
clump sits on a bin corner, where the density field is flat by symmetry, the density gradient is
near zero and the weight comes out 35-160x too large. The cells are then blown apart before
wirelength and timing have ordered them: overflow at iteration 100 is 0.14-0.29 instead of
0.72-0.92, gpl stops after 180-260 iterations instead of 330-410, HPWL is 4-25% higher and the
placement's own STA period 12-150% longer. The bin counts follow from the die, so any change of die
size can move a design in or out:

| run | bins | lambda0 | overflow at it 100 | iterations | HPWL | what it did to the route |
|---|---|---|---|---|---|---|
| pico_soc_rf 2D dense, s1-3 | 46 x 44 | 1.9-2.7e-9 | 0.27-0.29 | 241-261 | 467-508k | period 490 / 646 / 522, blocks 1.89-1.97M |
| the same, `--bins 45` | 45 x 44 | 5.3e-11 | 0.82-0.84 | 381 | 401-409k | period 337 / 347 / 359, blocks 1.68-1.70M, place-and-route 0.52-0.65x |
| picorv32+macro 4 layers, rows by class, standard MUX, s1 | 22 x 16 | 9.5e-9 | 0.14 | 181 | 344k | period 464, die grown one step |
| the same, `--bins 21` | 21 x 16 | 1.0e-10 | 0.77 | 331 | 306k | period 383, no growth |
| picorv32+macro 4 layers, comparator MUX, s1 | 24 x 24 | 6.5e-9 | 0.22 | 211 | 349k | period 466 |
| the same, `--bins 23` | 23 x 23 | 4.1e-11 | 0.86 | 381 | 336k | period 357 |
| **baseline** SHA-256 4 layers, s1-3 (section 5.3) | 42 x 32 | 1.0-2.2e-9 | 0.21-0.26 | 241-261 | 1.17-1.42M | period 487 / 474 / 522, blocks 4.2-4.7M |
| the same, s1, `--bins 41` | 41 x 32 | 2.1e-11 | 0.86 | 381 | 1.16M (-18%) | period 475, blocks 3.98M (-15%), hard-pass 34 against 44; 1 torch burnout, so not a passing run |
| **baseline** picorv32+macro 8 layers, s1-3 (section 5.4) | 20 x 14 | 6.1-7.8e-9 | 0.16-0.17 | 191 | 330-335k | period 450 / 423 / 430, the "1.06-1.11x of 2D" |
| the same, `--bins 19` | 19 x 14 | 8.3-8.4e-11 | 0.74-0.75 | 331-341 | 297-309k | period **411 / 377 / 397**, full bar, blocks 1.38M (-4%) |
| baseline SERV 2D, s1-3 | 52 x 42 | 2.1e-10 | 0.51-0.52 | 311-321 | 431-476k | mildly affected (clump as wide as a bin) |

Every other run of section 5.3 and of the 8-layer table of section 5.4 has an odd count on one
axis, or 64 x 64 bins with a clump wider than a bin (SHA-256 2D), and a lambda0 of 1-6e-11. The
dense matrix above is clean except pico_soc_rf 2D. No gpl change was made for this (another branch
is editing gpl); the fix is small (an odd bin count on each axis, or calibrating on a spread sample
of positions) and the workaround is `--bins`.

**Fixed 2026-12-10** (branch gpl-restarts, `docs/gpl.md` section 1): gpl measures the density
gradient with the clump on a bin centre, so the weight is right on every grid and `--bins` is not
needed for it. The runs of this document were made before the fix.

**Why density alone does not shorten the chain.** picorv32's worst path at 4 layers is the 64-bit
counter carry chain: about 63 consecutive AND cells, one per bit, each with its bit's flop and
increment gates (NAND, OR, NOR) on 4-pin nets; there are two such counters (133 and 129 rt of
gates), and the next deepest paths have 89, 73, 73, 72, 72 and 64 rt. gpl places the chain's
consecutive gates 23-29 blocks apart in every direction (`deep_path.py`), and the routed hop is 37
blocks: 2.4 rt per hop. A hop costs 0 rt only to a sink in the next row south with the pins in one
column (table above). Rows by depth class make that worse for a chain of one cell type: the next
row south is usually the other class, so two consecutive AND cells are two rows apart at best, a
22-block hop (1 rt). Uniform rows of pitch 14-16 allow it for every pair of cells.

**Chain columns: the lever that works** (experiment; `tools/route3d/chain_stack.py`, `gpl.py --pin`).
The cells of a deep path are pinned before placement as a column: each cell in the row under its
driver, pins aligned, the column continuing at the top of the next one when it reaches the last
row; each path on one layer (so the partition cannot split it). gpl then places everything else
around the pinned cells, which brings each bit's flop and gates next to its chain cell.

```
agni-pnr place-export --config D.yaml --set synthesis.cells.mux=cmp --set place.spacing_z_override=6 \
    --set place.layers=4 --netlist N.json --out problem.json
python tools/route3d/chain_stack.py problem.json - pins.json 2        # the 2 deepest disjoint paths
agni-pnr flow --config D.yaml --set synthesis.cells.mux=cmp --set place.spacing_z_override=6 \
    --set place.layers=4 --set 'place.gpl_args=["--pin","pins.json"]'
```

Uniform dense rows (comparator MUX and spacing_z 6: pitch 14, or 16 with DFFE cells) without and
with the columns, at 4 layers:

| design | rows | layers | seed | footprint | blocks | period (rt) | peak RSS (MB) | place-and-route (s) | hard-pass failed | bar |
|---|---|---|---|---|---|---|---|---|---|---|
| picorv32+macro | dense | 4 | 1 | 464,868 -> 297,528 (0.64x) | 1,522,975 -> 1,294,081 (0.85x) | 380 -> 368 (0.97x) | 417 -> 342 (0.82x) | 188 -> 212 (1.13x) | 28 -> 49 | pass |
| picorv32+macro | dense | 4 | 2 | 461,480 -> 294,813 (0.64x) | 1,521,833 -> 1,244,559 (0.82x) | 341 -> 328 (0.96x) | 413 -> 375 (0.91x) | 181 -> 277 (1.53x) | 18 -> 42 | pass |
| picorv32+macro | dense | 4 | 3 | 457,380 -> 296,460 (0.65x) | 1,528,059 -> 1,234,431 (0.81x) | 398 -> 346 (0.87x) | 408 -> 370 (0.91x) | 165 -> 473 (2.86x) | 32 -> 38 | pass |
| pico_soc_rf | dense | 4 | 1 | 525,624 -> 351,026 (0.67x) | 1,638,628 -> 1,422,994 (0.87x) | 333 -> 322 (0.97x) | 468 -> 429 (0.92x) | 179 -> 289 (1.62x) | 21 -> 31 | pass |
| SERV | dense | 4 | 1 | 509,792 -> 349,232 (0.69x) | 1,316,461 -> 1,117,377 (0.85x) | 196 -> 195 (0.99x) | 425 -> 372 (0.88x) | 126 -> 355 (2.82x) | 17 -> 43 | pass |
| SHA-256 | dense | 4 | 1 | 1,139,466 -> 812,700 (0.71x) | 4,709,887 -> 3,349,171 (0.71x) | 487 -> 419 (0.86x) | 1,129 -> 782 (0.69x) | 749 -> 571 (0.76x) | 44 -> 75 | pass |
| picorv32+macro | dense + columns | 4 | 1 | 464,868 -> 299,193 (0.64x) | 1,522,975 -> 1,295,627 (0.85x) | 380 -> 302 (0.79x) | 417 -> 381 (0.91x) | 188 -> 288 (1.54x) | 28 -> 45 | pass |
| picorv32+macro | dense + columns | 4 | 2 | 461,480 -> 296,460 (0.64x) | 1,521,833 -> 1,282,313 (0.84x) | 341 -> 304 (0.89x) | 413 -> 377 (0.91x) | 181 -> 256 (1.42x) | 18 -> 47 | pass |
| picorv32+macro | dense + columns | 4 | 3 | 457,380 -> 297,540 (0.65x) | 1,528,059 -> 1,285,267 (0.84x) | 398 -> 304 (0.76x) | 408 -> 350 (0.86x) | 165 -> 249 (1.51x) | 32 -> 50 | pass |
| pico_soc_rf | dense + columns | 4 | 1 | 525,624 -> 352,086 (0.67x) | 1,638,628 -> 1,517,132 (0.93x) | 333 -> 371 (1.11x) | 468 -> 442 (0.94x) | 179 -> 287 (1.60x) | 21 -> 31 | pass |

Medians over the seeds where both runs pass:

| design | rows | layers | seeds | footprint | blocks | period | peak RSS | place-and-route | hard-pass failed |
|---|---|---|---|---|---|---|---|---|---|
| picorv32+macro | dense | 4 | 3 | 0.64x | 0.82x | 380 -> 346 (0.91x) | 0.90x | 1.53x | 28 -> 42 (1.50x) |
| pico_soc_rf | dense | 4 | 1 | 0.67x | 0.87x | 333 -> 322 (0.97x) | 0.92x | 1.62x | 21 -> 31 (1.48x) |
| SERV | dense | 4 | 1 | 0.69x | 0.85x | 196 -> 195 (0.99x) | 0.88x | 2.82x | 17 -> 43 (2.53x) |
| SHA-256 | dense | 4 | 1 | 0.71x | 0.71x | 487 -> 419 (0.86x) | 0.69x | 0.76x | 44 -> 75 (1.70x) |
| picorv32+macro | dense + columns | 4 | 3 | 0.64x | 0.84x | 380 -> 304 (0.80x) | 0.91x | 1.42x | 28 -> 47 (1.68x) |
| pico_soc_rf | dense + columns | 4 | 1 | 0.67x | 0.93x | 333 -> 371 (1.11x) | 0.94x | 1.60x | 21 -> 31 (1.48x) |

- **picorv32+macro at 4 layers: 302 / 304 / 304 rt on seeds 1-3**, against 380 / 341 / 398 for the
  section 5.3 runs (median 0.80x) and 368 / 328 / 346 for the same dense rows without pins (0.88x),
  at the same footprint (0.64x), blocks (0.84-0.85x) and peak RSS. Full bar and LVS on all three.
- **The chain's wire, seed 1: 172 rt (section 5.3) -> 152 (dense rows) -> 77-80 and 71-76 for the two
  counters (dense rows + columns)**, 0.46x. They are now endpoints 46 and 164 of the timing report;
  the worst paths are a 54-gate path with 131 rt of wire and 13-gate paths over long nets, all within
  8 rt of each other, which is why the three seeds land on the same period.
- What is left of the chain's wire is the return from the bottom of a column to the top of the next
  (33 rows = 462 blocks, about 31 rt per return; every cell has its inputs north and its output
  south, so a path that advances 14 blocks per gate must come back north at wire speed) and the
  hops into and out of the chain.
- **It is not a feature yet.** The columns stand at a fixed place (die centre, the middle layers)
  that ignores macros: on pico_soc_rf (4 layers, seed 1) the legaliser did not keep the columns
  (one column jumps from z 132 to z 462, 41 of the chain's 64 hops cost 1 rt; presumably rows
  closed by a macro, not analysed) and the period is 371 rt against 322 without pins (333 in
  section 5.3). Pinning the four deepest paths instead of the two counters is worse than two (328
  against 302): the other paths are not bit slices and have 30-60-pin nets.
  Moving the chain into columns after gpl instead of before it does nothing (364 against 368;
  35 of 67 hops then cost 0 rt, but the cells gpl had placed around the old positions stay behind,
  and four hops to them cost 150 rt; hard-pass failures 93 against 49).

**The ladder on picorv32+macro** (seeds 1 / 2 / 3; all 24 runs pass the full bar and LVS; "dense" =
comparator MUX and spacing_z 6; the dense 8-layer die of 384 does not legalise and grows one step to
432):

| rows | layers | footprint | blocks | period (rt) | median | hard-pass failed |
|---|---|---|---|---|---|---|
| today's (section 5.3) | 1 | 1.85M | 2.03-2.05M | 421 / 399 / 387 | 399 | 49 / 45 / 42 |
| today's (section 5.3) | 4 | 457-465k | 1.52-1.53M | 380 / 341 / 398 | 380 | 28 / 18 / 32 |
| today's (section 5.4; gpl grid 20 x 14) | 8 | 241-243k | 1.43-1.45M | 450 / 423 / 430 | 430 | 20 / 30 / 23 |
| today's, `--bins 19` | 8 | 240-242k | 1.38M | 411 / 377 / 397 | 397 | 19 / 26 / 30 |
| dense | 4 | 295-298k | 1.23-1.29M | 368 / 328 / 346 | 346 | 49 / 42 / 38 |
| dense + columns | 4 | 296-299k | 1.28-1.30M | **302 / 304 / 304** | **304** | 45 / 47 / 50 |
| dense, `--bins 15` | 8 | 194-198k | 1.21-1.25M | 306 / 403 / 296 | 306 | 47 / 50 / 49 |
| dense + columns, `--bins 15` | 8 | 198-200k | 1.25-1.28M | 317 / 297 / 311 | 311 | 42 / 40 / 49 |

- **The 8-layer penalty of section 5.4 was the density weight, not the partition.** With an odd bin
  grid the same seeds give 411 / 377 / 397 rt (median 0.99x of 2D, where section 5.4 has 1.06-1.11x),
  and the partition is the same one: the chain still changes layer 5, 9 and 16 times.
- **A layer change is not what makes a chain hop slow.** On the worst path of those three runs the
  hops that change layer cost 1.4-1.9 rt of wire each (5, 8 and 13 hops, 7-25 rt in all), the hops
  that stay on a layer 2.2-2.5 rt each (52-62 hops, 126-155 rt): the ends of a layer-changing hop
  are closer in plan (19-26 blocks against 34-38). A partition that kept the chain on one layer
  would turn those hops into ordinary ones and save nothing; the cost is the 34-38 blocks of an
  ordinary hop.
- **Dense rows at 8 layers** (footprint 0.11x of 2D): 306 / 403 / 296 rt. On seeds 1 and 3 the
  chain is 5-9 rt under the worst path (118-127 rt of wire), on seed 2 it is the worst path (143 rt
  of wire, the clock 27 rt against it): without columns the chain is where gpl happens to leave it.
  With the two counters as columns (3 columns of 22 rows, layers 3 and 4): 317 / 297 / 311. The
  columns do not buy period at 8 layers (the worst paths are others: 37-62 gates with single nets of
  16-33 rt), they remove the bad seed.
- Against the 8-layer runs of section 5.4 the dense die is 0.80-0.83x in footprint (the growth
  step), 0.84-0.89x in blocks, and its peak RSS is 337-547 MB against 378-429.

**Verdicts** (T1 to T5 on the 4-layer runs, each against the section 5.3 run of its seed; rows by
depth class also in 2D).

| | rows by depth class + comparator MUX (`place.row_classes`) | uniform dense rows (comparator MUX, spacing_z 6) | + chain columns (experiment) |
|---|---|---|---|
| T0 full bar | **no**: SERV 2D 0 of 3, SHA-256 1 of 6 | yes on what was run: 9 of 9 at 4 and 8 layers (picorv32+macro x 6; pico_soc_rf, SERV, SHA-256 on seed 1). In 2D only picorv32+macro seed 1 was run (passes) | 7 of 7 pass the bar (picorv32+macro x 6, pico_soc_rf) |
| T1 footprint <= 0.80x | yes, 0.63-0.71x | yes, 0.64-0.71x | yes, 0.64-0.67x |
| T2 blocks, RSS <= 1.0x | yes (0.80-0.99x, 0.71-0.97x) | yes (0.71-0.87x, 0.69-0.92x) | yes (0.84-0.93x, 0.86-0.94x) |
| T3 hard-pass failures <= 1.5x | **no**, 1.2-2.9x | **no**: picorv32+macro 28 -> 42 (1.50x), pico_soc_rf 21 -> 31, SERV 17 -> 43 (2.5x), SHA-256 44 -> 75 (1.7x) | **no**, 28 -> 47 (1.7x) |
| T4 route time <= 1.5x | **no** as measured (1.2-3.1x, under load) | not judged (0.76-2.9x, under load) | not judged (1.4-1.6x, under load) |
| T5 period <= 1.0x everywhere, <= 0.85x on picorv32+macro | **no**: 0.92x on picorv32+macro 4 layers, 1.00x in 2D, 1.19x on SHA-256 | **no**: 0.91x on picorv32+macro 4 layers; pico_soc_rf 0.97x, SERV 0.99x, SHA-256 0.86x (one seed each) | **yes on picorv32+macro 4 layers: 0.80x** (0.79 / 0.89 / 0.76 by seed); **no** on pico_soc_rf, 1.11x with the columns broken up |
| T6 worst-path wire <= 0.6x | **no**, 159 rt (0.92x) | **no**, 152 rt (0.88x) | **yes**, 71-80 rt (0.41-0.47x), seed 1 |
| T7 default path | yes | yes (existing keys) | yes (`--pin` and the tool are opt-in) |

SHA-256 on uniform dense rows (4 layers, seed 1): 419 rt against 487, footprint 812,700 (0.71x),
3,349,171 blocks (0.71x), 75 hard-pass failures against 44, 571 s against 749, peak RSS 782 MB
against 1,129. Part of that is the bin grid: the section 5.3 placement is on the even grid (475 rt
and 3.98M blocks with `--bins 41`, a run that is not counted: 1 torch burnout).

Default path with the final binary: p11 route state hash `6c0f20dd73808367` (period 474, full bar,
LVS PASS); `agni-pnr farm farm/suite.yaml`: 7 of 7 pass and route identically to
`farm/baselines/suite.json`; `cargo test --release`: 178 passed, 15 ignored.

**Conclusions.**

1. `place.row_classes` is a **no-go as a default** and not the recommended way to a dense die. It
   reaches 0.63-0.71x footprint, but two keys that already exist reach the same footprint with one
   row pitch, route SHA-256 where rows by class mostly do not, and leave a chain stackable. It
   stays in the branch, off, as the measured alternative.
2. **Dense rows alone are a footprint lever, not a period lever** (as predicted): footprint
   0.64-0.71x, blocks 0.71-0.87x, period 0.86-0.99x, hard-pass failures 1.5-2.5x, and in 2D the
   port row becomes the binding constraint (SERV).
3. **Dense uniform rows plus chain columns pass the period and wire thresholds on picorv32+macro**
   (0.80x, chain wire 0.46x) and miss the hard-pass one (1.7x). Making that a feature means
   choosing the paths (bit slices only), putting the columns where the rows are free, and letting
   them move; see question 2 of section 6.
4. **Fix gpl's density weight before anything else is measured.** It costs nothing, it is worth
   more than rows by class on the runs it touches (pico_soc_rf dense 2D: period -34%, blocks -12%;
   SHA-256 4 layers: blocks -15%; picorv32+macro 8 layers: period -8%), and it moves baselines.
5. **The timing-aware partition is not the lever it was taken for**: the chain's layer changes cost
   less per hop than its hops that stay on a layer, and 8 layers is at 2D's period without it.

### 5.7 Macro bodies as walls: the measured cost and the placer term (`place.wall_weight`)

Section 5.5 left one cost unmeasured: a body inside the stack is a wall one layer thick, and gpl
placed cells over and under it as if it were not there. This section measures the walls on routed
designs, adds a term for them to gpl and measures again.

Result in short: the term does what it was built for (by median 70-84% fewer connections forced
round a body after routing), and the period does not move outside seed noise, because the forced
detours were under 1.3% of the wire and almost never on the worst path. `place.wall_weight` is off
by default and `auto` keeps its thresholds.

GPU gpl is not reproducible at a fixed seed (only the layer partition is), so "the same seed" is a
second draw of the same distribution: compare medians, not pairs. One configuration of pico_soc_rf
spans 334 to 414 rt over three seeds.

**What a wall forces** (`diag.wall_report: true`, `src/sim/walls.rs`, log lines `WALLS`). Every
driver -> sink connection is classed against the bodies inside the stack:

| class | the connection | forced detour |
|---|---|---|
| `through` | ends on layers on opposite sides of a body's layer, both inside its footprint | leaves the footprint to change layer: 2 (e + 1), e = blocks from the pair's bounding box to the nearest footprint edge |
| `plane` | both ends in the body's own layer, on opposite sides of the footprint and inside its extent in the other axis | goes round the nearer end of the body |
| `near` | its bounding box meets a footprint, but a Manhattan route exists | 0 |
| `macro` | a pin of the macro itself | 0 |
| `cross` / `flat` | the rest, with / without a layer change | 0 |

After routing every class gets its routed length against need = max(distance, climb) and its
repeater delay. The cost of the walls is what the forced connections take above the ratio of the
unforced ones (`cross` 1.18-1.23 x need, `flat` 1.13-1.18 x), and for the period the routed STA of
the worst register paths is repeated with the forced connections scaled to that ratio.

**The cost before the term.** 4 layers, gpl seeds 1 / 2 / 3, every run on the full bar:

| | pico_soc_rf, `macros.stack: all` (2 bodies) | pico_soc_rf, one body (`auto`, thresholds 0) | pico_tdma8n_rf, `auto` (5 bodies) |
|---|---|---|---|
| forced connections | 163 / 124 / 252 | 122 / 97 / 44 | 400 / 319 / 292 |
| `through`: count, routed / need | 121 / 104 / 220, 2.87 / 1.91 / 2.29x | 115 / 97 / 36, 2.05 / 1.92 / 2.30x | 139 / 186 / 141, 2.43 / 1.66 / 1.78x |
| `plane`: count, routed / need | 42 / 20 / 32, 1.45 / 1.27 / 1.27x | 7 / 0 / 8, 1.19 / - / 1.50x | 261 / 133 / 151, 1.41 / 1.33 / 1.27x |
| wire above the unforced ratio (blocks) | 21,037 / 11,610 / 30,193 | 12,891 / 9,961 / 4,266 | 73,821 / 30,104 / 34,927 |
| share of all connection length | 0.83 / 0.46 / 1.25% | 0.54 / 0.42 / 0.20% | 0.67 / 0.30 / 0.33% |
| repeater delay above it, summed (rt) | 1,412 / 771 / 2,031 | 861 / 664 / 279 | 5,046 / 2,033 / 2,349 |
| worst register path, routed -> without the forced detours (rt) | 299 -> 299 / 313 -> 313 / 289 -> 289 | 307 -> 295 / 273 -> 273 / 238 -> 238 | 392 -> 340 / 298 -> 298 / 364 -> 364 |

A `through` connection is routed at about twice its need, but there are few of them: at most 1.3%
of the wire and of the repeater delay. On 7 of the 9 runs no forced connection is on the worst
register path. The two exceptions cost 12 rt (pico_soc_rf with one body, seed 1) and 52 rt
(pico_tdma8n_rf seed 1: three forced connections on a 16-connection path). The last row is the
report's own path delay, within 3 rt of the sign-off reg2reg.

**The term** (`tools/gpl/walls.py`; gpl `--wall-w`, config `place.wall_weight`, 0 = off). The layer
of every cell is fixed by the partition before the first iteration, so the connections a body can
force are known up front: those with ends on opposite sides of a body's layer (`through`
candidates) and those with both ends in it (`plane` candidates). For each of them

    room   = how far the pair's bounding box is inside the footprint (through) or behind the
             body (plane), in blocks; negative when the connection is clear of the body
    detour = 2 relu(room + 8)

and from iteration 100 (the first placement STA) gpl adds

- `wall_w` x detour to the objective (1 = a block of detour counts as a block of wire);
- `timing_w` x criticality x detour for the arcs placement STA calls critical;
- detour / 13.5 rt to the arc's delay in placement STA, so a path through a wall is seen as slow.

The gradient reaches both pins and the macro (the wall moves with its macro). Connections of the
macro's own pins and of top-level ports are left out. The margin of 8 (`--wall-margin`) pushes a
pair until it is 8 blocks clear of the footprint; the legalizer then moves a cell by 14-17 blocks
on average, which is why some forced connections are back after legalization (the routed counts
below are higher than the placement counts). With the key at 0, or with no body inside the stack,
nothing is built: gpl's output is bit-identical to master (same positions hash on a single-thread
CPU run, in 2D and at 4 layers with two bodies).

It acts in the placement, not in the layer partition. The partition was tried as well (`--wall-fm
1`: terminal propagation in the recursive bisection, so a net cut by an earlier split is pulled to
adjacent layers and fewer nets skip a layer). Over 8 seeds of pico_soc_rf the connections that
straddle a body fall on 5 seeds and rise on 3 (median 1,036 -> 767, mean 1,024 -> 984), on
pico_tdma8n_rf the layer span of the cut is not smaller (2,121 / 2,258 / 2,218 against 1,958 /
2,342 / 1,590), and placement STA is not better (next table). The flag was removed on 2026-12-10
(section 5.8); the "partition" rows below are the measurements made with it.

**Placement level, 8 seeds each** (pico_soc_rf, 4 layers, gpl alone; "with detours" adds the
forced detours of the final placement to the placement STA; median, range in brackets):

| bodies inside | die | placement STA (rt) | with detours | HPWL | forced `through` (blocks) | forced `plane` (blocks) |
|---|---|---|---|---|---|---|
| none (`auto`) | 720 x 720 | 242 (220-267) | 242 | 347k | - | - |
| none, `place.macro_pack: 0.7` | 688 x 672 | 246 (221-326) | 246 | 329k | - | - |
| one, term off | 720 x 720 | 245 (221-264) | 253 | 345k | 86 (8,633) | 1 (171) |
| one, term | 720 x 720 | 246 (234-271) | 246 | 349k | 6 (264) | 1 (12) |
| one, term + partition | 720 x 720 | 242 (233-259) | 243 | 346k | 2 (209) | 0 (25) |
| both, term off | 752 x 736 | 246 (235-285) | 265 | 367k | 127 (13,750) | 28 (3,426) |
| both, term | 752 x 736 | 256 (232-282) | 257 | 384k | 8 (375) | 2 (127) |
| both, term + partition | 752 x 736 | 262 (212-299) | 262 | 380k | 6 (172) | 2 (156) |
| both, partition only | 752 x 736 | 262 (213-285) | 272 | 372k | 134 (13,960) | 32 (4,500) |
| both, `place.target_util: 0.71` | 784 x 784 | 242 (232-263) | 253 | 382k | 120 (11,188) | 23 (4,040) |

The term removes over 90% of the forced connections for 1.3% (one body) to 4.6% (both) more HPWL.
In placement STA with the detours counted it recovers 7 of the 11 rt one body costs and 8 of the
23 rt both cost; every one of those differences is smaller than the range of one row.

**Routed, seeds 1 / 2 / 3 (median)**, 4 layers, all on the full bar (0 failed nets, 0 HARD, 0
router violations, 0 hold violations, both sign-off runs clean, CHECK PASS, 0 burnouts, LVS PASS).
"term + partition" = `--wall-w 1` with the partition variant (`--wall-fm 1`, since removed); "term" =
`place.wall_weight: 1` as shipped.

pico_soc_rf (5,671 cells, ROM + register file):

| bodies inside | period (rt) | reg2reg | forced connections | wire above the unforced ratio | footprint | blocks | routed wire | place + route s | peak RSS (MB) |
|---|---|---|---|---|---|---|---|---|---|
| none (`auto`, the default) | 356 / 354 / 346 (**354**) | 255 / 257 / 241 | - | - | 527,800 | 1.60M | 592k | 218 | 453 |
| one, term off | 414 / 373 / 334 (**373**) | 307 / 273 / 238 | 122 / 97 / 44 | 12,891 / 9,961 / 4,266 | 534,360 | 1.62M | 602k | 214 | 460 |
| one, term | 382 / 416 / 366 (**382**) | 285 / 291 / 259 | 42 / 16 / 4 | 1,839 / 642 / 776 | 529,256 | 1.63M | 604k | 239 | 461 |
| one, term + partition | 344 / 412 / 365 (**365**) | 248 / 291 / 248 | 8 / 2 / 14 | 845 / 63 / 187 | 525,624 | 1.61M | 595k | 198 | 463 |
| both (`all`), term off | 404 / 409 / 393 (**404**) | 299 / 313 / 289 | 163 / 124 / 252 | 21,037 / 11,610 / 30,193 | 557,784 | 1.68M | 629k | 236 | 476 |
| both, term | 408 / 395 / 368 (**395**) | 297 / 279 / 264 | 35 / 32 / 55 | 1,826 / 1,147 / 6,558 | 557,052 | 1.71M | 645k | 258 | 482 |
| both, term + partition | 404 / 423 / 339 (**404**) | 301 / 322 / 237 | 43 / 65 / 41 | 3,762 / 2,893 / 1,296 | 553,280 | 1.68M | 633k | 219 | 477 |
| both, partition only | 399 / 398 / 359 (**398**) | 298 / 296 / 247 | 83 / 224 / 243 | 7,295 / 28,176 / 23,115 | 556,227 | 1.70M | 640k | 244 | 481 |

With `auto` at its default thresholds no body is inside and the term has nothing to act on: that
row is the run with and without it. Footprint, blocks, wire, time and RSS are medians.

pico_tdma8n_rf (16,531 cells, 20 macros), `auto`: 5 bodies inside, die 1296 x 1280:

| | period (rt) | reg2reg | forced connections | wire above the unforced ratio | footprint | blocks | routed wire | place + route s | peak RSS (MB) |
|---|---|---|---|---|---|---|---|---|---|
| term off | 505 / 406 / 481 (**481**) | 392 / 301 / 367 | 400 / 319 / 292 | 73,821 / 30,104 / 34,927 | 1.68M / 1.68M / 2.04M | 7.20M / 6.99M / 7.30M | 2.27M / 2.17M / 2.32M | 1015 / 821 / 1057 | 1650 / 1638 / 1768 |
| term | 481 / 437 / 494 (**481**) | 363 / 319 / 360 | 48 / 96 / 157 | 3,507 / 10,392 / 21,017 | 1.69M / 1.69M / 1.68M | 7.13M / 7.10M / 7.05M | 2.24M / 2.22M / 2.20M | 876 / 922 / 1029 | 1636 / 1628 / 1624 |
| term + partition | 500 / 420 / 456 (**456**) | 386 / 317 / 339 | 23 / 61 / 102 | 242 / 5,327 / 5,694 | 2.04M / 1.68M / 1.68M | 7.46M / 7.05M / 7.01M | 2.40M / 2.20M / 2.18M | 1196 / 980 / 895 | 2124 / 1642 / 1634 |

Two of the nine runs (term off seed 3, term + partition seed 1) are on a 1440 x 1408 die: the
macro legalizer found no slot for a register file beside the others and the die grew 10% per side
(`with_die_growth`). That is the greedy macro slots of docs/multi_macro.md, not the walls, and it
is where the 2.04M footprints and the 2.1 GB come from. Times are with 8-10 flows side by side.

What the routed runs say:

- The forced connections that remain after legalization are, by median, 16-30% of what they were
  with the term (97 -> 16, 163 -> 35, 319 -> 96) and 8-26% with the partition change as well. The
  median of their excess wire falls from 9,961 / 21,037 / 34,927 blocks to 776 / 1,826 / 10,392.
- The period has no direction. Median without the term -> with it -> with the partition change
  too: 373 -> 382 -> 365 (one body), 404 -> 395 -> 404 (both), 481 -> 481 -> 456
  (pico_tdma8n_rf). The seeds of one row differ by up to 25%. Three seeds cannot tell a 3% gain
  from none; the 8-seed placement table says a gain of that size is the most the term can have.
- Blocks, footprint, route time and memory do not change beyond the die-growth seeds. Routed wire
  moves by -2% to +3% (+2.6% on pico_soc_rf with both bodies inside: the HPWL the term trades for
  the detours).

**Where the period goes with a body inside.** pico_soc_rf is 5% (one body) to 14% (both) slower
on seeds 1-3 with bodies inside, and the detours round the walls are not why:

- Not the detours: the worst register path loses 0 rt to forced connections on 5 of the 6
  term-off runs, and removing them does not bring the period back.
- Room, with both inside. With no body inside the die is macro-floored at a padded utilisation of
  0.705; with both inside it is 0.78 and two layers lose the area of a footprint. Both inside on
  a die grown to 0.70 (`place.target_util: 0.71`, 784 x 784): reg2reg 255 / 275 / 257 against
  299 / 313 / 289, the level of none inside (255 / 257 / 241); period 368 / 368 / 397 (seed 3 has
  a clock high of 103 rt). But that die has a footprint of 0.63M, 19% above none inside: on this
  design a body inside costs either period or footprint. The reverse is weaker: no body inside
  on a die shrunk to 0.79 (`place.macro_pack: 0.7`, 688 x 672) is 402 / 351 / 359 rt, median 359
  against 354 (reg2reg 299 / 265 / 247), on a footprint 12% smaller.
- Longer connections. With both bodies inside the sum of all driver -> sink distances is 12%
  longer before legalization (1.36M against 1.21M blocks, seeds 1-3; one body: +4%) and routed
  wire is +6%: the die is 7% larger, cells are displaced from the footprints, and the macro pins
  are on layers 2 and 3 instead of layer 0.
- The draw. Over 8 seeds the placement STA is 242 with none inside, 253 with one and 265 with both
  (detours counted): +5% and +10%, not +5% and +14%. Seeds 1-3 are a poor draw for "both" at the
  placement level already (285 / 273 / 279 against 233 / 245 / 220).
- Placement STA predicts the routed result on this design: over the 26 routed pico_soc_rf runs of
  this section the correlation between gpl's placement STA and the routed reg2reg is 0.85 (routed
  / placement 1.10 on average, 0.99-1.27).

**The `auto` thresholds stay** (`macros.stack_step_gain` 0.02, `macros.stack_min_gain` 0.10; they
are config keys now). The question was whether the term lets `auto` admit more macros.

- pico_soc_rf: with the thresholds at 0 `auto` moves the ROM inside. The die estimate improves by
  0.7% and the rounded die is the same 720 x 720. Period median 373 rt without the term, 382 with
  it and 365 with the partition change as well, against 354 with none inside; at the placement
  level 253, 246 and 243 against 242. With or without the term the body costs a few percent of
  period, and there is nothing to gain in exchange: the die does not shrink.
- pico_tdma8n_rf: the thresholds do not bind. Step gain 0.02: 5 inside, 1296 x 1280. 0.01: 6
  inside, 1280 x 1280 (1.2% smaller). 0.005, 0.002 and 0: 6 inside, 1296 x 1280. The 14 or 15
  macros left under the stack are held there by the two-plane floor (section 5.5), not by the
  thresholds.
- So lower thresholds would admit macros only where the die gain is under 2%, and a body inside
  still costs period with the term on. The thresholds are right for these two designs; a design
  where they bind with a gain between 2% and 10% has not been found.

A cheaper die lever showed up on the way: pico_soc_rf with no body inside and `place.macro_pack:
0.7` has a footprint of 0.46M instead of 0.53M (-12%) at 359 rt against 354, on the full bar on
three seeds. Its die is bound by the macro floor, and the floor's packing factor (0.5) is loose.
Section 5.8 measures that lever on three designs; it does not hold up as a default.

### 5.8 The macro floor's packing factor (`place.macro_pack`): measured, the default stays 0.5

Measured 2026-12-10 to 2026-12-16 on master 2efbd19 (question 10 of section 6). With two or more
macros in a plane the die is at least (padded macro footprints) / `place.macro_pack`
(`placer::effective_area`), and `auto` (section 5.5) uses the same floor to decide which macros
go inside the stack. The question: does 0.6, 0.7 or 0.8 instead of 0.5 give a smaller footprint
at 4 layers without costing period?

It does not, as a default. Summary:

- **pico_sa_rf:** the key does nothing. The die is set by the utilisation target at every value.
- **pico_soc_rf:** 0.6, 0.7 and 0.8 give one and the same die, 13% smaller in footprint. It
  costs period: the routed median is 373 rt against 349 on seeds 1-3 (359 against 354 on the
  earlier draw of section 5.7), and two of those six runs are above 400 rt where no run at 0.5 is
  above 360.
- **pico_tdma8n_rf:** the die as exported shrinks by 3.7% (0.6) to 8.5% (0.8), but the macro
  legalizer then fails to find a slot for a register file and grows the die by 10% per side: on 1
  of 16 placements at 0.5, 6 of 16 at 0.6, 6 of 8 at 0.7 and 5 of 8 at 0.8. Averaged over the
  seeds, every tighter setting ends on a larger die than 0.5.

**Method.** 4 layers, `macros.stack: auto`, everything else at its default (`place.wall_weight`
1). Each setting was screened on 8 or more gpl-only seeds (question 9), and every one of those
placements was also legalized by the flow (`place.init` with `test.kind: none` and
`diag.route_first_n: 1`), because gpl alone cannot see the die growth. Then 0.5 and the one or
two best settings were routed on seeds 1-3. pico_tdma8n_rf ran with `place.gpl_args: ["--bins",
"47"]` at every setting alike: its natural bin grid at 0.6 is 50 x 38, the even x even case of
question 7, and the grids of the other settings are not. A cross-check at 0.5 on the natural grid
(51 x 38) gives the same placement STA (285 rt, 256-384, against 280, 254-400).

**The problems** (die per layer, macros `auto` moves inside, padded utilisation):

| design | `macro_pack` | die | area | inside the stack | padded util |
|---|---|---|---|---|---|
| pico_soc_rf (2 macros) | 0.5 | 720 x 720 | 518k | 0 | 0.713 |
| | 0.6, 0.7, 0.8 | 688 x 672 | 462k (-10.8%) | 0 | 0.799 |
| pico_sa_rf (6 macros) | 0.5 to 0.8 | 1152 x 1152 | 1.327M | 0 | 0.799 |
| pico_tdma8n_rf (20 macros) | 0.5 | 1296 x 1280 | 1.659M | 5 | 0.779 |
| | 0.6 | 1264 x 1264 | 1.598M (-3.7%) | 4 | 0.792 |
| | 0.65 | 1280 x 1264 | 1.618M (-2.5%) | 3 | 0.766 |
| | 0.7 | 1248 x 1248 | 1.558M (-6.1%) | 3 | 0.795 |
| | 0.8 | 1232 x 1232 | 1.518M (-8.5%) | 2 | 0.799 |

On pico_soc_rf the floor stops binding just above 0.55: from there the die is the utilisation
target's. On pico_tdma8n_rf a tighter floor keeps more macros under the stack, and the die is not
monotonic in the key (0.65 is larger than 0.6: one macro fewer goes inside).

**Screen** (placement STA of gpl alone, median and range; "grew" = placements for which the
flow's legalizer grew the die; the mean die area is after that growth):

| design | `macro_pack` | seeds | placement STA (rt) | mean | grew | mean die area | legalized HPWL (median) |
|---|---|---|---|---|---|---|---|
| pico_soc_rf | 0.5 | 24 | 240 (218-282) | 242 | 0 of 8 | 518k | 423k |
| | 0.6 to 0.8 | 24 | 244 (216-325) | 249 | 0 of 8 | 462k (-10.8%) | 419k |
| pico_sa_rf | any | 8 | 272 (233-309) | 274 | 0 of 8 | 1.327M | 1.216M |
| pico_tdma8n_rf | 0.5 | 16 | 282 (254-400) | 294 | 1 of 16 | 1.682M | 1.758M |
| | 0.6 | 16 | 296 (230-359) | 290 | 6 of 16 | 1.752M (+4.1%) | 1.810M |
| | 0.65 | 8 | 274 (253-300) | 275 | 2 of 8 | 1.703M (+1.3%) | 1.827M |
| | 0.7 | 8 | 286 (255-341) | 289 | 6 of 8 | 1.914M (+13.8%) | 1.871M |
| | 0.8 | 8 | 274 (239-289) | 270 | 5 of 8 | 1.777M (+5.6%) | 1.873M |

- At the placement level tighter packing is not slower on pico_tdma8n_rf (0.8 has the best
  median and the narrowest range), and on pico_soc_rf it is 1.5% slower by median and 2.8% by
  mean, with two slow seeds (1 and 5: 287 and 325 rt) that the larger die does not have.
- The legalizer undoes it. Every failure is the same message: no room for a 388 x 259 register
  file beside the other macros. The macro slots are greedy (the largest macro first at its gpl
  position, each later one at the nearest free slot: docs/multi_macro.md), so the first macros
  fragment the plane. A legal packing exists at every setting: at 0.8 the 18 macros under the
  stack are 76% of the die, and three columns of four register-file slots hold the ten register
  files and the eight small ROMs. Two growth steps (1504 to 1536 blocks a side) happened on 4 of
  the 56 placements. HPWL after legalization rises with the setting while gpl's own HPWL does
  not (1.45M to 1.50M at every setting).
- The routed flows below grew on exactly the seeds the screen had flagged (the layer partition
  is the same for a seed every time; the GPU placement is not).

**Routed, seeds 1 / 2 / 3 (median)**, all 18 runs on the full bar (0 failed nets, 0 HARD, 0 router
violations, 0 hold violations, both sign-off runs clean, CHECK PASS, 0 burnouts, LVS PASS):

| design | `macro_pack` | period (rt) | reg2reg | die | footprint | blocks | routed wire | peak RSS (MB) |
|---|---|---|---|---|---|---|---|---|
| pico_soc_rf | 0.5 | 360 / 349 / 327 (**349**) | 259 / 260 / 229 | 720 x 720 | 534k / 527k / 532k | 1.64M / 1.59M / 1.61M | 610k / 588k / 594k | 465 / 455 / 453 |
| | 0.8 (= 0.6 = 0.7) | 412 / 349 / 373 (**373**) | 318 / 261 / 260 | 688 x 672 | 463k / 462k / 462k | 1.59M / 1.58M / 1.62M | 586k / 583k / 600k | 443 / 437 / 445 |
| pico_sa_rf | 0.5 (= 0.6 to 0.8) | 433 / 338 / 428 (**428**) | 339 / 248 / 335 | 1152 x 1152 | 1.32M / 1.33M / 1.33M | 3.82M / 3.81M / 3.79M | 1.58M / 1.58M / 1.57M | 1170 / 1179 / 1181 |
| pico_tdma8n_rf | 0.5 | 511 / 428 / 499 (**499**) | 403 / 308 / 360 | 1296 x 1280, seed 3: 1440 x 1408 | 1.69M / 1.68M / 2.04M | 7.13M / 7.08M / 7.21M | 2.23M / 2.21M / 2.28M | 1629 / 1626 / 1730 |
| | 0.6 | 512 / 456 / 402 (**456**) | 403 / 340 / 291 | 1264 x 1264, seed 1: 1392 x 1392 | 1.94M / 1.62M / 1.61M | 7.44M / 7.38M / 7.04M | 2.39M / 2.36M / 2.19M | 2102 / 2019 / 1653 |
| | 0.8 | 431 / 403 / 497 (**431**) | 304 / 294 / 373 | 1504 x 1504 / 1360 x 1360 / 1232 x 1232 | 2.25M / 1.87M / 1.54M | 7.54M / 7.39M / 7.14M | 2.44M / 2.37M / 2.24M | 2168 / 2082 / 1596 |

- pico_soc_rf: footprint -13%, blocks and wire -1%, period +7% by median. With the three runs
  per setting of section 5.7 (356 / 354 / 346 and 402 / 351 / 359) the six runs per setting give
  352 against 366 rt by median and 349 against 374 by mean. That is inside the range of one
  setting (327-360 and 349-412), but it has the same sign in both draws and in the 24-seed
  screen, and seed 1 is slow on the smaller die both times (402, 412).
- pico_tdma8n_rf: the period is not worse on the tighter dies (medians 499, 456, 431 inside a
  range of 402-512), but the footprint is not smaller either. On seeds 1-3 one run per setting
  grew at 0.5 and 0.6 and two at 0.8; the three-seed means are 1.81M, 1.72M and 1.89M, and the
  16-seed screen says the 0.6 result is a lucky draw (6 of 16 grow, mean die +4.1%). Blocks and
  routed wire are 2-5% higher at 0.6 and 0.8 by mean. Peak memory is 1.6-1.7 GB on five of the
  nine runs and 2.0-2.2 GB on four, three of those on a grown die.
- Times are not compared: 10 to 20 flows ran side by side.

**Verdict.** `place.macro_pack` stays 0.5. The rule was: change it only if every routed run
meets the bar and the footprint drops with no period loss beyond seed noise. Every run meets the
bar, but the footprint drops on one design of three, and that design pays period for it. The
key stays what it was, an override: `place.macro_pack: 0.6` (or more) on a design with a few
macros whose die is floor-bound, such as pico_soc_rf at 4 layers, buys 13% of footprint for a
few percent of period (routed medians +7% and +1% on the two draws of seeds 1-3, +2 to 3% at
the placement level over 24 seeds). Flat designs were not measured here; the one flat data point
is rombank32b at 0.7 (docs/macro_placement.md: a smaller die and a shorter period on two seeds).

**What would make tighter packing pay** is the macro legalizer, not the factor. On
pico_tdma8n_rf the die as exported at 0.8 is 8.5% smaller and its placements are the fastest of
the screen; the greedy slots throw that away on 5 seeds of 8, and they already cost a 22% larger
die on 1 seed of 16 at 0.5 (and on 2 of the 9 routed runs of section 5.7). gpl's own macro
legalizer (`place.macro_place: sa`, docs/macro_placement.md: greedy from three orders, then shelf
packing) found legal slots at 0.8 on rombank32b in 2D, but it knows one plane only: with bodies
inside the stack it would ask for all 20 footprints to be disjoint. Making it aware of the two planes, or
giving the Rust slots a second strategy before the die grows, is the next step for this lever
(question 10).

`--wall-fm` (the partition variant of section 5.7) is removed from `tools/gpl/gpl.py`, and
`tools/gpl/fm.py` is back to the partition without terminal propagation. gpl's output is
bit-identical on a single-thread CPU run in 2D and at 4 layers with two bodies inside
(`--wall-w 1`, seed 1: the same positions hash before and after).

### 5.9 Macro packing in the stack (`place.macro_legal`, gpl `--macro-place pack`), and `place.macro_pack` again

Built and measured 2026-12-16 to 2026-12-23 (question 10 of section 6), on master 4078b1f
(gpl with restarts and the centred calibration); the packing's screen, pico_tdma8n_rf seed 3, tpu8
and tpu16 again after later merges (75af6a1, 9b2f669).

Section 5.8 ended on the macro legalizer: the slot search places one macro at a time, the
largest first, and a macro that meets an earlier one goes to the nearest free slot. The first
macros then decide where the free room is, a later one finds none in a die that holds them
all, and the die grows by 10% per side. Where it does find a slot, one macro jumps across the
die (up to 1,400 blocks) and the cells placed around it stay behind.

**The packing** (`src/placer/macro_pack.rs`; `tools/gpl/pack.py` is the same algorithm for
gpl). One plane at a time (the macros under the stack, the macros inside it):

1. Every pair of macros gets a relation from the placer's positions: west-of or north-of, on
   the axis where the two are further apart. That is one constraint graph per axis, and the
   longest chain of a graph is the room the arrangement needs on that axis.
2. Repair: while a chain is longer than the die, one pair on it turns to the other axis (the
   turn that leaves the least excess; a pair turned in the last few steps only when the rest
   of the chain was too).
3. Origins: the least area-weighted squared displacement under the relations, one small QP
   per axis (Hildreth's method), rounded onto the grid (x in the die with one spacing, z on a
   row start).
4. Pairs that hold each other are tried on the other axis and kept where the displacement
   falls.
5. The slot search's arrangement is pulled towards the targets the same way and is a second
   candidate; shelves are a third where neither works. The result is the candidate with the
   least weighted squared displacement, so the packing never does worse than the slots by that
   measure. (A single macro can still move further than it did under the slots.)

Macros that are clear at their targets stay there, so a plane without a conflict is legalized
exactly as before. The search is bounded (6,000 turns, 200 pairs tried).

**The keys.** `place.macro_legal`: `slots` (the default, the rule before this section: the die
grows where a macro finds no slot), `pack`, or `auto` (the packing above 1 layer; on 1 layer the
slot search, and the packing only where the slots find no room). gpl `--macro-place pack`
(`place.macro_place: pack`, opt-in): once gpl has converged it packs the macros itself, plane by
plane, pins them and places the cells for 300 more iterations, so the cells follow the macros;
the flow's legalizer then finds every macro legal. `--macro-place sa` uses the same packing when
macros are inside the stack (its own legalizer knew one plane only). Like `sa`, `pack` places
one placement: not with `place.starts` > 1 or `place.restarts`.

**Slots against packing, paired** (pico_tdma8n_rf, 20 macros, 4 layers, `macros.stack: auto`,
the rest at defaults; gpl seeds 1-8 on the GPU, and each placement legalized by both rules, so
a pair differs in the legalizer only; "moved" = blocks summed over the macros that moved):

| `macro_pack` | rule | die grew | die per layer, mean | moved, median | furthest | legalized HPWL, median | per-pair HPWL, packing - slots |
|---|---|---|---|---|---|---|---|
| 0.5 | slots | 1 of 8 | 1.705M | 1,456 | 990 | 1.757M |  |
|  | packing | 0 of 8 | 1.659M | 515 | 288 | 1.726M | mean -2.5%, median -0.4% (-9.1 to +0.0); shorter on 7 of 8 |
| 0.7 | slots | 5 of 8 | 1.872M | 1,553 | 935 | 1.842M |  |
|  | packing | 0 of 8 | 1.558M | 1,540 | 467 | 1.714M | mean -7.3%, median -6.7% (-11.0 to -5.0); shorter on 8 of 8 |
| 0.8 | slots | 5 of 8 | 1.777M | 3,608 | 1,401 | 1.880M |  |
|  | packing | 0 of 8 | 1.518M | 2,386 | 1,072 | 1.773M | mean -6.2%, median -7.2% (-12.6 to +4.4); shorter on 7 of 8 |

- The packing holds every placement in the die the flow asked for. The slots grew it on 1 of 8
  placements at 0.5 and on 5 of 8 at 0.7 and at 0.8 (two growth steps, to about 1510 blocks a
  side, on three of those).
- At 0.5 most of the gain is on three seeds (1, 3 and 4: -4.3, -9.1 and -5.1% HPWL), where the
  slots threw a macro 787 to 990 blocks across the die or grew it. The other four pairs that
  differ are within 0.5%, and on seed 8 no macro overlaps and the two rules give one result.
- At 0.7 and 0.8 the packing is shorter on 15 of 16 pairs. The exception (0.8, seed 2: +4.4%) is
  a packing in 1232 x 1232 against slots in a die grown to 1360 x 1360.
- With `--macro-place pack` gpl's own macros are legal on all 16 placements (0.7 and 0.8, 8
  seeds each: the legalizer moves none), and the legalized HPWL is shorter again than with the
  packing after gpl: 1.694M against 1.714M at 0.7 and 1.738M against 1.773M at 0.8 by median
  (per pair -1.5% and -2.9% by mean, shorter on 7 of 8 seeds at both).
- The placer's arrangement won on 21 of the 23 packed placements, the slot search's on one (0.5,
  seed 1) and shelves on one (0.8, seed 6: 16 macros moved by 5,695 blocks). At 0.8 the repair
  is hard work: up to 2,018 turns. The Rust and the Python version give the same origins on all
  24 placements.

**Routed, paired** (4 layers, `macro_pack` 0.5, one gpl placement per pair: pico_tdma8n_rf from the
screen, tpu8 and tpu16 from their sign-off runs of docs/tpu.md; every run on the full bar: 0
failed nets, 0 HARD, 0 router violations, 0 hold violations, lockstep and state clean, CHECK
PASS, 0 burnouts, LVS PASS). Seed 3 is the one on which the slots grow the die. On seeds 1 and 2 of
pico_tdma8n_rf the slots ran with the binary from before the packing, which is the same rule; the
slots run of tpu16 is the one of docs/tpu.md, and tpu8's was routed again here and gives the route of
docs/tpu.md bit for bit:

| design, seed | rule | die | moved | legalized HPWL | wire | blocks | reg2reg | high | period (rt) |
|---|---|---|---|---|---|---|---|---|---|
| pico_tdma8n_rf, 1 | slots | 1296 x 1280 | 7 macros, 1,801 | 1.785M | 2.260M | 7.18M | 427 | 69 | 546 |
|  | packing | 1296 x 1280 | 8 macros, 936 | 1.709M | 2.184M | 7.03M | 410 | 76 | 535 |
| | **diff** | same | -865 | -4.3% | -3.4% | -2.1% | -17 | +7 | **-11** (-2.0%) |
| pico_tdma8n_rf, 2 | slots | 1296 x 1280 | 5 macros, 493 | 1.748M | 2.241M | 7.14M | 311 | 73 | 423 |
|  | packing | 1296 x 1280 | 6 macros, 132 | 1.743M | 2.236M | 7.13M | 318 | 70 | 427 |
| | **diff** | same | -361 | -0.3% | -0.2% | -0.1% | +7 | -3 | **+4** (+0.9%) |
| pico_tdma8n_rf, 3 | slots | 1440 x 1408 | 6 macros, 1,464 | 1.767M | 2.244M | 7.15M | 376 | 71 | 492 |
|  | packing | 1296 x 1280 | 9 macros, 863 | 1.606M | 2.066M | 6.79M | 340 | 84 | 467 |
| | **diff** | -18.2% area | -601 | -9.1% | -7.9% | -5.0% | -36 | +13 | **-25** (-5.1%) |
| tpu8, 1 | slots | 768 x 768 | 2 macros, 696 | 0.484M | 0.598M | 2.03M | 142 | 57 | 219 |
|  | packing | 768 x 768 | 3 macros, 131 | 0.480M | 0.592M | 2.02M | 123 | 55 | 196 |
| | **diff** | same | -565 | -0.7% | -1.0% | -0.6% | -19 | -2 | **-23** (-10.5%) |
| tpu16, 2 | slots | 1360 x 1360 | 2 macros, 302 | 1.777M | 2.178M | 6.23M | 168 | 67 | 259 |
|  | packing | 1360 x 1360 | 6 macros, 132 | 1.770M | 2.172M | 6.21M | 169 | 66 | 259 |
| | **diff** | same | -170 | -0.4% | -0.3% | -0.2% | +1 | -1 | **+0** (+0.0%) |

- **Period:** -11, +4, -25, -23 and 0 rt; three pairs shorter, one the same, the worst +0.9%. On
  pico_tdma8n_rf that is inside seed noise: the slots alone span 423 to 546 rt over its three
  seeds. tpu8 has one seed here, so its -10.5% is one draw. What the five pairs show is that the
  packing does not cost period, not that it buys any.
- **Wire and blocks:** less on all five pairs (wire -0.2 to -7.9%, blocks -0.1 to -5.0%). The two
  large differences are the seeds where the slots threw a macro 930 blocks (seed 1) and where they
  grew the die (seed 3: the packing's die is 18% smaller); where both rules move the macros by
  little (seed 2 and tpu16) the difference is under 0.4%.
- The high time follows the clock tree of the new arrangement: +13 rt on seed 3, +7 on seed 1,
  -1 to -3 on the others.
- Burnouts were counted in the windows of the rule before the merge of c00d941, not on every cycle.

**A tighter floor, now that the die no longer grows** (seeds 1 / 2, 4 layers, all on the full
bar; "pack" = `place.macro_legal: pack`, "gpl pack" = `place.macro_place: pack`):

| design | `macro_pack` | rule | die | footprint | period (rt) | reg2reg | high | wire | blocks | peak RSS (MB) |
|---|---|---|---|---|---|---|---|---|---|---|
| pico_tdma8n_rf | 0.5 | pack | 1296 x 1280 | 1.68M / 1.68M | 535 / 427 | 410 / 318 | 76 / 70 | 2.18M / 2.24M | 7.03M / 7.13M | 1614 / 1616 |
|  | 0.7 | pack | 1248 x 1248 | 1.58M / 1.58M | 460 / 434 | 340 / 325 | 78 / 69 | 2.22M / 2.13M | 7.09M / 6.91M | 1595 / 1566 |
|  | 0.8 | pack | 1232 x 1232 | 1.54M / 1.54M | 436 / 439 | 335 / 331 | 61 / 68 | 2.16M / 2.45M | 6.98M / 7.56M | 1584 / 1997 |
|  | 0.7 | gpl pack | 1248 x 1248 | 1.58M / 1.58M | 432 / 422 | 319 / 310 | 73 / 73 | 2.19M / 2.12M | 7.03M / 6.89M | 1585 / 1564 |
|  | 0.8 | gpl pack | 1232 x 1232 | 1.54M / 1.54M | 411 / 402 | 309 / 290 | 64 / 75 | 2.11M / 2.31M | 6.89M / 7.28M | 1547 / 1608 |
| pico_soc_rf | 0.5 | pack | 720 x 720 | 0.53M / 0.53M | 326 / 355 | 233 / 256 | 63 / 66 | 0.62M / 0.59M | 1.65M / 1.60M | 465 / 444 |
|  | 0.8 | pack | 688 x 672 | 0.46M / 0.46M | 350 / 364 | 244 / 276 | 74 / 54 | 0.61M / 0.60M | 1.63M / 1.62M | 465 / 457 |

- **pico_tdma8n_rf:** with the packing the tighter die is real: the footprint is 6% smaller at 0.7
  and 8% smaller at 0.8, and the period is not longer (0.5 -> 0.8: 535 -> 436 rt on seed 1, 427 ->
  439 on seed 2). Seed 1 is a slow placement at 0.5 whatever the rule (its placement STA is 385
  rt against 299 at 0.7 and 274 at 0.8), so those 99 rt say more about that placement than about
  the die. The wire is 1% shorter on seed 1 and 10% longer on seed 2, where all 18 macros under
  the stack moved.
- **gpl pack** has the shortest periods at both settings: against the packing after gpl, -28,
  -12, -25 and -37 rt (-2.8 to -8.4%) on the four pairs, reg2reg -15 to -41 rt, wire -0.5 to
  -5.7%. All four have the same sign, but these pairs share only the seed and the layer
  partition (each rule is a gpl run of its own, and the GPU does not repeat), and one setting of
  this design spans 83 to 123 rt over three seeds. Two seeds do not settle it.
- **pico_soc_rf:** its two macros never overlap, so the rule changes nothing there and the table
  shows the factor alone: the die is 11% smaller at 0.8 and the period 24 and 9 rt longer (+7.4%
  and +2.5%). Same sign as the six runs per setting and the 24-seed screen of section 5.8.
- pico_sa_rf was not run again: its die does not depend on the key (section 5.8). The slots were
  not routed at 0.7 and 0.8 on these placements, only legalized.

**What `auto` changes.** It differs from the default only where macros of one plane overlap at
their targets above 1 layer, or where the slots find no room on 1 layer. Checked by legalizing
saved gpl placements of the farm designs under both rules (2026-12-23):

| farm design | layers in its yaml | placements | with `auto` |
|---|---|---|---|
| tpu8 | 4 | seed 1 | changes (696 -> 131 blocks moved) |
| tpu16 | 4 | seeds 1, 2 | seed 1 the same, seed 2 changes (302 -> 132 blocks) |
| tpu16b64 | 4 | seed 1 | the same (no overlap) |
| pico_disp_rf, pico_lm_rf at `place.layers=4` | 1 | 2 seeds, 1 seed | the same (no overlap) |
| pico_disp_rf, pico_lm_rf, mnist_fast_rf, mnist_tdma8n_rf | 1 | 1 seed each | the same |

Every other design in `farm/designs` is flat, where `auto` acts only when the slots fail; the
only slot failures in the logs kept on this machine are pico_tdma8n_rf at 4 layers. The suite and
picorv32+macro have at most one macro and cannot change.

**Verdict.**

- **`place.macro_legal` should default to `auto`.** It never grew the die on 24 placements where the slots
  did on 11, its legalized HPWL is shorter on 22 of the 24 pairs (one is equal, one longer), and the
  five routed pairs have less wire and no loss of period. It is not switched here: it changes the
  routes of tpu8 and tpu16, which are signed off, so it needs a decision (question 11). The
  default stays `slots`.
- **`place.macro_pack` stays 0.5.** The packing removes the reason that was measured in section
  5.8 for designs with many macros, but not the one for designs with few: pico_soc_rf still pays
  2.5 and 7.4% of period for a die 11% smaller. The key also sizes the die of flat designs, which were
  not measured. For a design with many macros at 4 layers, `place.macro_pack: 0.8` with
  `place.macro_place: pack` is the setting to try: 8% less footprint on pico_tdma8n_rf and the
  shortest periods of this section, on two seeds.

## 6. Open questions (a direction is needed)

State on 2026-12-09. Questions 2 and 4 of the study are answered by sections 5.3 to 5.5 (4 and 8
layers measured on seeds 1-3; macros are ordinary members of the stack). Question 2 below is
rewritten after phase 3 (section 5.6), question 3 (the walls) was built and measured in section 5.7,
and questions 7 to 10 are new. Question 10 was measured on 2026-12-16 (section 5.8), its answer (b) was
built and measured on 2026-12-23 (section 5.9), and what is left of it is question 11.

1. **Is the stack ready to be the recommended flow for large designs?** It stays opt-in here. (a) Keep
   it opt-in and publish the numbers. (b) Recommend `place.layers: 4` for wire-bound and macro-floored
   designs (SERV, SHA-256, the systolic-array line) and leave logic-deep CPUs in 2D until question 2
   is done. (c) Make 4 layers the default for large designs. Recommended: (b). The footprint, block,
   memory and route-time gains hold on every design and seed; the period gain is large on SERV,
   10-15% on SHA-256 and within seed noise on the picorv32 designs.
2. **The period of logic-deep designs.** Measured in section 5.6 on picorv32+macro (medians of
   seeds 1-3): 2D 399 rt, 4 layers 380, 8 layers 397 once gpl's bin grid is odd (430 before). The
   chain's layer changes are not the cost (1.4-1.9 rt per layer-changing hop against 2.2-2.5 for a
   hop that stays on its layer), so the timing-aware partition recommended here before is worth
   nothing by itself. Dense rows alone: 346 at 4 layers. Dense rows with the two counter chains
   pinned as columns: 304 at 4 layers (302 / 304 / 304), 311 at 8. After that the worst paths are a
   group of others within 8 rt of each other. (a) Make chain columns a feature: find the bit-slice
   chains (a deep path whose side nets are small), keep each on one layer, and let gpl place the
   column as a rigid group where the rows are free (today it stands at the die centre and a macro's
   closed rows break it: pico_soc_rf 371 rt against 322); 1-2 weeks. (b) The timing-driven legaliser
   of the phase-3 plan: moving a chain after placement was tried and does not work, because the
   cells around it stay behind. (c) Stop at dense rows: period 0.86-0.99x. (d) The timing-aware
   partition. Recommended: question 7 first, then (a) on dense uniform rows; drop (b) and (d).
3. **Macros inside the stack: the wall term's default.** Section 5.7: the forced detours are
   0.2-1.3% of the wire; `place.wall_weight: 1` removes most of them (by median 70-84% fewer
   forced connections after routing) for 1.3-4.6% more HPWL, and the period has no direction
   (medians 373 -> 382, 404 -> 395, 481 -> 481 rt) inside a seed spread of up to 25%. (a) Off, as
   shipped: the default flow is unchanged, and the key is there for a design whose
   `diag.wall_report` shows forced connections on its worst path. (b) On whenever a body is inside
   the stack: cleaner routes, no measured period effect either way. (c) Remove the term and keep
   only the report, which is what showed that the walls are cheap. Recommended: (a), and drop
   `--wall-fm` (the partition variant) in a cleanup: it showed nothing over 8 seeds (decided: (b),
   section 8; `--wall-fm` was removed on 2026-12-16). What a body
   inside costs is room in its layer (pico_soc_rf with both inside needs a die 19% larger for the
   reg2reg of none inside), and that is a die-sizing question for `auto`, not a wirelength term.
4. **Glass in routed vias?** Unchanged from the study: (a) never, (b) glass risers after a
   vanilla-client test, (c) top slabs too. Recommended: (a); staircases route everything today and the
   layer boundaries are 1-4% full.
5. **Tier pitch**: at 4 layers the five upper levels of each layer are 0.5-2.1% full. (a) Keep 12.
   (b) Try 8-10 (height and box volume -17..-33%, shorter vias) as a `place.tier_pitch` experiment.
   The macro bodies inside the stack are 12 deep, so (b) also needs the macros to span two layers.
   Recommended: (b) on designs without stacked macros first.
6. **Two 2D runs of the reference farm failed** on the default path (same code as master): SERV seed 2
   left 3 nets unrouted near the port row, SHA-256 seed 2 had 2 torch burnouts (section 5.3). They
   are not stack questions, but the stacked runs of the same seeds passed, and the 2D flow's
   seed-to-seed reliability is the baseline every ratio here is measured against. With dense rows in
   2D the port-row failure is the common case: SERV leaves 1 to 4 port nets on all three seeds
   (section 5.6).
7. **gpl's density weight** (section 5.6). An even x even bin grid makes lambda0 35-160x too large;
   which designs are hit depends on the die. (a) Force an odd bin count on each axis: two lines,
   moves every design whose grid is even x even today (found so far: SHA-256 at 4 layers,
   picorv32+macro at 8, dense pico_soc_rf in 2D; SERV in 2D mildly). (b) Calibrate on a spread sample
   instead of the clump, which also covers a clump smaller than a bin on an odd grid. (c) Leave it
   and document `--bins`. Recommended: (a) now, on the gpl branch, then re-baseline the farm; (b)
   when gpl is next opened. No gpl change for it was made on this branch. **Done 2026-12-10**, a
   variant of (b) that needs no change of grid: `docs/gpl.md` section 1.
8. **Dense rows: which keys, and a default?** (a) Keep everything opt-in (as here). (b) Recommend the
   comparator MUX with `place.spacing_z_override: 6` at 4 layers and more: footprint 0.64-0.71x,
   blocks 0.71-0.87x, period 0.86-0.99x, 9 of 9 runs on the full bar, but hard-pass failures
   1.5-2.5x and three of the four designs measured on one seed only; a 3-seed farm should come
   first. (c) The same in 2D: no, the port row binds (SERV). (d) Remove `place.row_classes`: it is
   dominated by (b) and adds a second row model to the legaliser. Recommended: (b) after question
   7 and a 3-seed farm; (d) once (b) holds.
9. **The seed spread is larger than the effects being tuned.** One configuration of pico_soc_rf
   spans 334-414 rt over three seeds, and GPU gpl does not repeat at a fixed seed. On that design
   gpl's placement STA predicts the routed reg2reg (correlation 0.85 over the 26 runs of section
   5.6; 0.46 over the 6 runs of pico_tdma8n_rf, two of them on a grown die), and a gpl run is 15 s
   against 4-15 min of routing. (a) Leave it: three routed seeds per question. (b) Screen
   placement questions on 8 or more gpl-only seeds and route only to confirm, as section 5.7 did.
   (c) Use it in the flow: a new key (say `place.tries: k`, not built) runs gpl k times and routes
   the placement with the best placement STA; 8 draws with no body inside span 220-267 rt, so best of 4 is worth about 5%
   of period for a minute of GPU. Recommended: (b) as practice now; (c) as a small experiment,
   after the correlation is measured on SERV, SHA-256 and pico_tdma8n_rf. **(c) is built** as
   `place.starts` (k placements in one GPU batch, not k runs) and the correlation is measured:
   `docs/gpl.md` sections 5.3 and 6.
10. **The macro floor's packing factor** (`place.macro_pack`, 0.5). Measured in section 5.8 at
   0.6, 0.65, 0.7 and 0.8 on pico_soc_rf, pico_sa_rf and pico_tdma8n_rf at 4 layers; all 18
   routed runs are on the full bar and the default stays 0.5. pico_sa_rf does not react.
   pico_soc_rf gets a footprint 13% smaller for a few percent of period (routed medians 373
   against 349 rt and 359 against 354). On pico_tdma8n_rf the greedy macro slots fail on the
   tighter die and the die grows by 10% per side on 6 of 16 placements at 0.6 and on 5 or 6 of
   8 at 0.7 and 0.8 (1 of 16 at 0.5), so the mean die is larger, not smaller. What is open is
   the macro legalizer: (a) Leave it; 0.5 hides the problem on all but 1 seed in 16. (b) Make
   gpl's macro legalizer (`place.macro_place: sa`: three greedy orders, then shelf packing)
   aware of the two planes of the stack, pin the macros there, and measure 0.7-0.8 again: on
   pico_tdma8n_rf the exported die at 0.8 is 8.5% smaller and its placements have the best
   placement STA of the screen (274 rt against 282 at 0.5). (c) Give the Rust slots a second strategy
   (other orders, shelf packing) before the die grows; smaller, but the cells do not follow the
   macros as they do in (b). Recommended: (b), after the gpl restarts branch is merged (it
   restructures `tools/gpl/gpl.py`). **(b) and (c) are built** as `place.macro_place: pack` and
   `place.macro_legal` (section 5.9).
11. **Turn the macro packing on by default?** (`place.macro_legal`, section 5.9; today `slots`.) (a) `auto`:
   the packing above 1 layer, and on 1 layer only where the slots find no room. On 24 placements of pico_tdma8n_rf the die
   grew 11 times with the slots and never with the packing; the five routed pairs have less wire and
   a period between -25 and +4 rt. It changes
   the routes of tpu8 and of tpu16 seed 2 (tpu16 seed 1 and tpu16b64 seed 1 stay as they are) and of
   any later stacked design whose macros overlap; no flat design measured changes. (b) Keep
   `slots` and set the key per design. Recommended: (a). It is one word in `src/config.rs`.

## 7. Decisions (2026-12-09)

- **Recommended use (question 1, answer b):** `place.layers: 4` for wire-bound and macro-floored designs
  (SERV, SHA-256, pico_tdma8n_rf and the rest of the systolic-array line), with `macros.stack: auto`.
  Logic-deep CPUs (picorv32, pico_soc) stay at 1 layer until phase 3 shortens their local wire.
  The default stays 1 layer; the stack is opt-in.
- **Next for logic-deep designs (question 2, answer b):** phase 3, denser rows, before the
  timing-aware tier partition. The partition can follow if 8 layers is still slower than 4 afterwards.
- **Macro walls (question 3, answer b):** gpl gets a cost for nets that cross a macro body's layer
  inside its footprint. Then revisit the `auto` thresholds.
- **The two failing 2D farm seeds (question 6):** these are fixed on master as a separate task.

## 8. Decisions (2026-12-10)

- **Wall term on (question 3):** `place.wall_weight` defaults to 1. It acts only with 3 or more
  layers and a macro body inside the stack, so flat runs and stacks with no body inside are
  unchanged. Measured: 70-84% fewer forced connections for 1.3-4.6% more HPWL, and no change in
  period outside seed noise. The reason to turn it on is scale: the forced connections grow with
  the number of bodies inside, and the systolic-array and TPU designs will have many.
- **Experiments (question 9, answer b):** screen placement questions on 8 or more gpl-only seeds by
  placement STA, and route only to confirm. No best-of-k key.
- **Macro packing (question 10, answer b):** measure `place.macro_pack` 0.6-0.8 at 4 layers on the
  multi-macro designs, and change the default only if every run meets the full bar.
- **gpl density weight (question 7):** fix it in gpl before further placement measurements. It
  is part of the gpl restarts work (warm-restart schedule and multi-start inside gpl, after the
  Partcl challenge entries). Both are in `docs/gpl.md` (branch gpl-restarts).
- **Timing-aware tier partition (question 2, d):** dropped. The 8-layer penalty was the gpl
  density defect.
