# 3D stacked routing: design study

Status: study + default-off prototypes of the first two steps (`place.layers: 4 | 8`, `route.y_confine`).
Branch `route3d-design`.
Date: 2026-12-08. Baseline: 85a10d4 (picorv32+macro p11 route hash `6c0f20dd73808367`, reproduced in this
worktree before and after the changes).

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
7. **Search cost is the one thing that scales badly**: 8 tiers took 538 s of place-and-route against
   204 s for 4. A default-off `route.y_confine: 1` (windows keep to the connection's tiers) brings the
   same placement to 371 s with the same QoR. That is phase 2.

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
violations, lockstep clean, CHECK PASS, 0 burnouts; and with the feature off picorv32+macro p11 keeps
route hash `6c0f20dd73808367`.

| phase | what | size | go / no-go |
|---|---|---|---|
| **1. N-tier stack on the existing machinery** | `place.layers: 4 / 8`: gpl partition by recursive FM bisection with tier ordering, `VIA_RT` per tier crossed, no router change. **Prototyped here**: SERV at 2 / 4 / 8 and picorv32+macro at 4 pass the bar on seed 1. Left: seeds 1-3 on SERV, picorv32+macro, SHA-256 and pico_soc_rf; farm entries and QoR envelopes. | days | Go if every run passes the bar and, against the 2D run of the same seed: footprint <= 0.30x at N = 4, blocks <= 0.80x, peak RSS <= 1.0x, route time <= 1.5x, period <= 1.0x on every design and <= 0.70x on SERV. No-go if a tier-crossing net fails repair on any seed. |
| **2. Stack-aware search** | `route.y_confine` (prototyped: 8-tier SERV 538 -> 371 s, same QoR) as the default for N > 2; tile x tier global guide with a via capacity per tier boundary; climb-aware heuristic; slot annealer `VIA_COST` per tier; odd N; tier order by terminal propagation or z as a gpl variable. | 1-2 weeks | N = 8 on SERV and picorv32+macro: full bar, route time <= the 2D route time, hard-pass failures <= 2D. pico_tdma8n_rf at N = 2 inside 3 GB. |
| **3. Local wire: denser rows** | Rows sized to their own deepest cell (0.64-0.75x padded mass [A], no pin-access rule changes); then a timing-driven legaliser that puts a critical chain's cells within 15 blocks. | 1-2 weeks | picorv32+macro: wire on the worst path <= 0.6x (172 -> about 100 rt), period <= 0.85x, hard-pass failures <= 1.5x. Independent of N; measure in 2D first. |
| **4. Clock and macros in the stack** | Per-tier H-tree + vertical trunk with balanced root delays; macro bodies at several depths (or macro tiers) so macro-heavy designs can use N > 2; `place.tier_pitch` (12 -> 8-10: the upper levels of every tier are 0.5-2.1% full at N = 4). | 2 weeks | Clock arrival spread <= the 2D H-tree spread + N rt; pico_tdma8n_rf footprint <= 0.35x at N = 4; a tier pitch below 12 only if hard-pass failures stay within 1.5x. |
| **5. Compact vias** | Racetrack and 2 x 2 helix as router macros (solid only, both directions); glass riser for steep upward arcs with deck rules VIA.GLASS.* (keep-out without the capped exemption, air above every riser dust, driver below its sinks), LVS one-way edges, a vanilla-client proof. | 1-2 weeks | Only on evidence. Today 8-17% of tier-crossing arcs are steeper than a staircase (SERV 12% at N = 4, 17% at N = 8; picorv32 8%), about 1% of all arcs, and they route. Go if their detour wire exceeds 3% of the total or they dominate hard-pass failures. |
| **6. Dense cells (research)** | Upward pin escape, wires over cells; then more wire levels per tier with level-pair preferred directions and layer assignment. | open | A 500-cell block at padding 3 with the full bar before any flow work. |

## 5. Prototype status

In this branch, all default-off:

- `place.layers` accepts 1, 2, 4, 8 (was 1, 2). `src/config.rs`, docs/config.md.
- `tools/gpl/fm.py partition_k`: recursive FM bisection; a group's halves are swapped when that puts
  more nets next to the groups already above / below; macros stay on tier 0. `tools/gpl/gpl.py` uses it
  for 4 and 8 tiers and charges `VIA_RT` per tier crossed (identical to before for 1 and 2 tiers).
- `src/sim/route3d_tests.rs`: the [M] measurements of section 2 (5 tests, both parity modes).
- `route.y_confine: n` (unset by default): search windows, guides and tubes keep to the tiers of the
  connection's two ends plus n tiers each side (`router::confine_y`).
- `tools/route3d/`: `schem_layers.py`, `cell_area.py` (section 1), `run_table.py`, `steep_arcs.py`,
  `deep_path.py` (section 5).

Default path, before and after the changes: `flow --config farm/designs/picorv32_macro.yaml --set
place.init=<pos_p11.json>` gives route state hash `6c0f20dd73808367` (route hash `8325bbd087ce4be7`),
period 474 rt, 0 failed, 0 HARD, 0 router / hold violations, 0 burnouts, CHECK PASS with the baseline
binary and with the final one. The 2D and 4-tier picorv32 routes below also reproduce bit for bit from
their positions files with the final binary (`route.y_confine` unset).
`cargo test --profile fast`: 163 passed, 15 ignored (the 5 new tests included).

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

## 6. Open questions (a direction is needed)

1. **Which metric leads?** (a) Footprint, blocks, memory and the period of wire-bound designs: the tier
   stack, measured. (b) The period of logic-deep designs (picorv32): the cell pitch first (phase 3),
   the stack second. (c) A like-for-like SERV against the public build: needs the register file out of
   the flops and N >= 12. Recommended: (a) now and (b) right after phase 2, because the stack alone
   leaves picorv32 at 395 rt with a zero-wire floor of 192.
2. **How tall, and when?** (a) Make 4 tiers the opt-in for large designs once seeds 1-3 pass on four
   designs. (b) 8 tiers with `route.y_confine` (works on SERV today; needs the second design and the
   seeds). (c) Towards the balanced box (16-24 tiers): needs the per-tier clock and odd / larger N in
   the partition. Recommended: (a), then (b); (c) only for a showcase.
3. **Glass in routed vias?** (a) Never: staircases plus solid helices, no new vanilla risk. (b) Glass
   risers for steep upward arcs after a vanilla-client test (Java only). (c) Top slabs too (one-way in
   Bedrock as well, widens the palette). Recommended: (a); steep arcs are about 1% of all arcs and they
   route today.
4. **Macro-heavy designs** (the systolic-array line): the macros floor the die above 2 tiers. (a) Stack
   macro bodies under tier 0 at several depths. (b) Make a macro tier an ordinary tier of the stack.
   (c) Leave them 2D and accept the floor. Recommended: decide before phase 4; (b) fits the stack best
   but changes the riser design. This decides whether the roadmap designs get the stack's gains at all.
5. **Tier pitch**: at 4 tiers the five upper levels of each tier are 0.5-2.1% full. (a) Keep 12. (b) Try
   8-10 (height and box volume -17..-33%, shorter vias) as a `place.tier_pitch` experiment in phase 4.
   Recommended: (b), after phase 2, on SERV first.
