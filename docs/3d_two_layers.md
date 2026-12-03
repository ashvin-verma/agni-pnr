# Two logic layers (3D cell stacking): study and options

Phase 1 report (sections 0-6) and phase 2 results (section 7), branch `logic-3d` (from master b0fe6bc).
Numbers marked **[M]** were measured in earlier runs (logs cited). Numbers marked **[E]** are
estimates made for this report.

## 0. Bottom line

- **Pitch.** Layer 2 sits **12 blocks** above layer 1: cells at y = 0 and y = 12. Today one
  logic layer uses exactly y −4..7. Layer 2 then uses 8..19 and the two share no block. The
  closest blocks of different layers are a layer-1 wire at 7 and a layer-2 wire at 9, with
  layer 2's support at 8 between them. That is the "wire / solid / wire" stack, already
  measured as isolated in MCHPRS (`bus_density`, docs/routing_primitives.md §3). There is no
  quasi-connectivity or block-update hazard, because the flow has no pistons, droppers or
  observers. Pitch 11 is the first value where the layers can short (wire on wire, dy = 1).
- **Recommended combination:**
  1. **Partition:** an area-balanced min-cut bipartition (FM), done before gpl.
  2. **Placement:** tier-aware gpl. The two tiers share one (x, z) die of half the area, each
     tier has its own density map, and Abacus legalizes each tier separately.
  3. **Vias:** native to the router, on one unified grid y −4..19. A layer crossing is just a
     12-step staircase (or helix) that the router already knows how to build. There are no via
     cells and no netlist change.
  4. **Clock:** an ordinary frozen net in that grid. The hold plan and STA stay unchanged.
- **What it should buy [E].** picorv32 s11 goes from 775 rt (no macro) or 773 rt (macro tier)
  to about **560–650 rt**. The die per layer drops from 2800² to about 1980² (no macro) or
  from 1808×1792 to about 1280² (macro). Router grid memory stays the same, because the grid
  is half the footprint and twice the height. Peak RAM should be about **1.5–1.9 GB** without
  the macro and **0.9–1.2 GB** with it.
- **Run one control first.** The die is not set by routing. It is set by
  `effective_area`: cells padded by 8, then ×10/3. The router fills less than 8% of any layer,
  and cells cover 6.7% of the die **[M]**. A 2D die that is simply smaller could take part of
  the same gain for free. Phase 2 should open with that 2D shrink as a control (§6, step 0).
  That way 3D is credited only with what 2D cannot do.

## 1. How y is used today

| item | y range | where |
|---|---|---|
| cell bodies | −1 (support blocks) .. height−1. Most cells have height 2 (y −1..1). XOR and one complex cell have height 4 (bridge at y 2, top 3) | `celllib/mod.rs` `CellDef.height`; router marks `-1..height` as interior (`router/mod.rs` ~2085) |
| pins | y = 0. Input pins are entered flat from the north (z−1); outputs leave on the south side. Claims are at y and y−1, with 2-deep stubs on large designs | `pin_claim_cells` ~2300. **All relative to `pos.y`.** |
| router grid | `GridBounds::new`: y0 = −4, y1 = `routing_layers` (8). Supports go from −4, wires from −3 to 7, so 12 levels | `router/mod.rs` 950 |
| vertical moves | staircases only (dy = ±1 with dx or dz = ±1), headroom claim above the lower step, `via_penalty` 3 per step. Repeaters only on flat runs | A* move loop ~5560–5720 |
| routed-support floor | y −4 is the lowest support block. `LOGIC_TIER_MIN_Y` = −5 is one air block under it | `celllib/mem.rs` 724 |
| macro tier | body top at −6 (`TIER_D` = 12), riser strips closed from −4 to 1, pins at y 0 | `mem.rs tierize`, `logic_keepout` |
| top-level ports | y 0, port row `PORT_ROW_Z`. Becomes a lever in sim-mc (rule: first hop flat) | `placer/mod.rs` 185, `lever_cells` |
| placement | every position is created with y = 0 (`placer/mod.rs` 157/444, `import.rs`) | |
| exporter / sidecar | bounding box of all blocks, min_y taken from data. **Works for any y.** | `export/mod.rs` 260 |
| MCHPRS harness | `TestWorld` is sized from the clipboard height. **Works for any y.** | `sim/mc.rs` 250 |
| DRC/ERC deck | built from the block map; no y constants | `drc/mod.rs` |
| clock spine (off) | `AGNI_SPINE_Y` 6, clamped to the grid | `router/spine.rs` 233 |

Measured layer use (VexRiscv, `tmp/vex/stats_min2.txt` **[M]**): wire per y is −3: 6.8%, −2: 9.4%,
−1: 5.7%, **0: 22.2%**, 1: 6.5%, 2: 13.4%, then down to 5.0% at y 7. Fill as a fraction of die
area is ≤ 7.1% on every layer. Cell footprint is 6.7% of the die. The pin band (−3..1) is where
the router is busy. The upper layers are mostly empty.

Places in the router that are not y-relative, which 3D must touch: the macro keep-out loop
`for y in bounds.y0..=1` (fine while the macro stays under layer 1), the `POPS_BY_Y[16]`
diagnostic (clamps; needs 32), the spine `ys`, and `GridBounds` itself. Everything else
(pin claims, corridors, stubs, torch rule, interiors) is computed from the cell's own `pos.y`.

## 2. Vertical interactions and the minimum pitch

Engine facts, from docs/routing_primitives.md (all measured in MCHPRS rev 8734f72):

- Dust connects horizontally and diagonally ±1y. A solid block above the lower wire cuts the
  diagonal. **Dust directly on dust conducts** in MCHPRS (not in vanilla). So two dust cells
  of different nets need |dy| ≥ 2, or a solid cap with |dy| = 1 and a horizontal offset.
- `bus_density`: dust / solid / dust at dy = 2 is **OK**; dy = 3 is OK; dy = 1 **FAILS**.
- Weak power: dust powers the block under it and the block it points into. That only matters
  to a torch, repeater or comparator that reads that block, and every one of those reads
  horizontally or reads its own attachment block.
- Strong power: a standing torch powers the block above it, so dust on that block reads 15
  (+2 above the torch). A wall torch also powers the dust directly under it. Routing contains
  no torches; cell torches sit at y 0 (wall torches; +P on layer 2).
- Quasi-connectivity affects only pistons, droppers and dispensers, and the flow uses none.
  Block-update order matters only to the interpreted backend's transients; redpiler compiles
  a graph. Neither limits stacking here.

Layer 1 occupies y −4..7: supports at −4, wires up to 7, cells up to 3. Put layer 2 at offset
P, so it occupies P−4..P+7.

| P | lowest layer-2 block | closest pair across layers | result |
|---|---|---|---|
| 12 | support at 8, wire at 9 | L1 wire 7 / L2 support 8 / L2 wire 9 | **isolated** (the dy = 2 stack; L2's support caps L1's wire). No torch of either layer is within 2 of the other layer. Repeaters output horizontally. |
| 11 | support at 7 | L1 wire at 7 against an L2 support at 7 in the same column | blocks collide; L1 cannot use y 7 |
| 11, routing_layers 7 | support at 7, wire at 8 | L1 wire 6, L2 wire 8: dy 2, but the L2 support at 7 now sits **on** L1's headroom cells at 7 (staircase 6→7 heads) | only legal if L1 drops its top layer. Same as P = L + 4 in general. |

So **P = routing_layers + 4 = 12** is the smallest pitch at which the two layers cannot
interact, with no air block and every rule held inside its own layer. With a unified router grid
(§3.2, V2) the "cannot interact" requirement goes away. The router's own isolation rules
govern every level, and P becomes a density knob: P = 8–10 makes vias shorter, at the cost of
sharing the upper layer-1 levels. Start at 12 and try lower later.

I did not build an MCHPRS probe in phase 1. The existing measured tests already cover the dy = 2
stack and the dy = 1 failure. A cargo build would only confirm them, and it costs a heavy-lane
slot. Phase 2, step 1 adds a `stack_pitch` test: two routed suite designs stacked at 12, plus a
negative control at a pitch that collides.

## 3. Design forks

### 3.1 How cells get a layer

| option | how | cost | quality | risks |
|---|---|---|---|---|
| **A. Fold** | Run 2D gpl on a 2:1 rectangle of the target total area, then mirror the far half onto layer 2 (x' = W − x − w). Abacus then legalizes each tier. | ~1 day; gpl unchanged | Random-pair statistics match B. A real placement loses locality along the fold seam, where everything near the seam becomes a via. | One fold axis only. Mirroring moves cells, not pins (no flipped cells), so pins near the seam get re-legalized. |
| **B. Shrunk-2D + bin-local assignment** | 2D gpl on half the area with target density ×2 (overlap allowed), then per bin (e.g. 64²) split cells between tiers with local area balance (FM inside the bin) | 2–4 days | Laterally the best of the cheap options: ×1/√2 on every net | Many vias. Monolithic-3D papers report 20–40% of nets cut. Each via is a 12-level staircase and +1–2 rt, so via count drives router load. |
| **C. Global min-cut (FM) + tier-fixed 3D gpl** (recommended) | Area-balanced FM bipartition of the hypergraph (net weights from placement STA criticality) → gpl with two density maps on half the area, wirelength over (x, z) plus a constant via term → Abacus per tier | 3–5 days (FM ~300 lines; gpl: density per tier, about 100 lines in `gpl.py`, which is already "2.5D, dims explicit so a tier axis can be added") | Lateral ×1/√2 comes from the smaller die, **whatever the partition**. The partition only sets the via count, which by Rent's rule is roughly 0.5–1.5k nets for picorv32 | FM balance must count padded footprint. Ports stay on layer 1. |
| D. Continuous 3D gpl | Tier as a variable t ∈ [0, 1], density bilinear over 2 tiers, via cost a·|t_i − t_j| smoothed, rounded at the end (ePlace-3D) | 1–2 weeks | Best: trades via count against wirelength and timing in one objective | GPU gpl is already not bit-reproducible. A natural upgrade from C, since C's density maps carry over. |

The suite designs use the row/slot annealer, not gpl. For them (≤ 79 nets) the plan is FM
partition, then the row placer per tier in a shared half-area die. The gain is nil; the point is
to exercise the mechanics.

### 3.2 How nets cross layers

| option | what | delay | area / router | effect on the flow |
|---|---|---|---|---|
| V1. **Via cells** (riser pieces like the macro risers) | Directional 2-pin cell: pin y 0 → repeater → 12-step staircase or 2×2 helix → repeater → pin y 12. Inserted on every cut net (one per net and direction), placed and legalized in **both** tiers. Each layer is then routed with the router unchanged, separately or one after the other. | +2 rt (two repeaters, like the tier risers) | Staircase about 3×17 plus isolation per tier (helix about 4×4 + 2 repeaters). At 1–3k vias that is 3–15% of the layer area. | Netlist edit: a new BUF type in the gate sim, STA cell delay 2, new lockstep pins. Routing one layer at a time halves the grid size. Via sites are fixed at placement, so multi-sink nets get a poor tree. |
| V2. **Router-native** (recommended) | One grid y −4..P+7. A crossing is an ordinary staircase climb of 12 levels, which may turn (helix-like). | Staircase 0 rt, but it burns 12 strength without a repeater site, so it needs a repeater just before and often just after: +1–2 rt | No extra cells. Each sink chooses where to climb. Grid memory: half the footprint × twice the height = the same as 2D. Long-net windows grow ×2 in y (more pops). | **No netlist change.** Gate sim, STA, hold, lockstep and the exporter are unchanged. Pin rules are y-relative already. Audit list in §1. |
| V3. Fixed via columns | Pre-built riser arrays (for example a column of 8 every 128 blocks), assigned to cut nets after placement, then per-layer routing | +2 rt plus the detour to a site | Area wasted where unused. Needs an assignment solver. | Same as V1, plus via-site capacity failures as a new class of failed net |
| V4. Torch-tower via (variant of V1/V3) | Non-inverting tower, 2 levels per tick: 1×14×1 for 12 levels | **+6 rt**, output regenerated to 15 | Smallest footprint | Slow. Inverting stages must be even. |

Pin access: under V1/V3 every pin stays at its layer's local y 0, so nothing changes. Under V2
the same holds, because all claims are y-relative. The new interaction is staircases climbing
through layer 2's pin band (y 9..13), which is the busy band (22% of wire at the pin level
**[M]**). Expect the hard pass to fail some layer-2 sinks at first; sink repair already handles
that class.

Router RAM: V2 keeps one grid of about the 2D volume (picorv32 no macro: 2809×12×2810 = 94.7M
cells = 379 MB **[M]**, versus 3D 1997×24×1997 = 95.7M = 383 MB **[E]**). The A* scratch is sparse
and tracks one search's footprint (pool capped at about 200 MB per worker). Expect +20–50% scratch
from the taller windows. The parallel hard pass speculates on (x, z) overlap, and 2× footprint
density means more conflict re-runs (88% hit rate now **[M]**). V1 routed one layer at a time
needs about half the grid.

### 3.3 Clock distribution

| option | what | notes |
|---|---|---|
| C1. Ordinary net (recommended) | clk stays one frozen mega-tree in the unified grid and climbs wherever the tree needs to | Hold plan (`hold.rs`, `hold_plan`) and STA read per-flop arrivals from the routed tree, so they need no change. Crossings add +1–2 rt to some branches. That is noise next to today's skew of 8..432 rt **[M]**, which shrinks with the die (~×0.7). |
| C2. One via per region | Trunk on layer 1, K explicit climbs that feed layer-2 sub-trees | Controlled insertion delay. This is a spine-like structure, and the spine lost on timing-driven placements (t11 1235 vs 717 rt **[M]**). Keep it as a fallback only. |
| C3. All flops on one tier | Partition constraint: DFFs on layer 1, so the clock never crosses | Simplest clock, but flops are about 14% of cells and pinning them skews the partition. Use only if C1 shows trouble. |
| C4. Clock between the tiers | A shared clock plane at P/2 | Needs P < 12 and shared levels. Not for the first milestone. |

The falling-edge-launch flop and the hold-planned high time carry over unchanged. Hold margin
is per pair, and vias only add delay that STA already sees.

### 3.4 Effect on the checks

| check | V2 (recommended) | V1 via cells |
|---|---|---|
| gate-level sim | unchanged | new BUF cell type |
| STA / hold | unchanged (staircases are wire, repeaters counted). gpl's placement STA needs a via delay term. | via cell delay 2 |
| lockstep | unchanged (pins carry y) | + via pins |
| DRC/ERC deck | runs on the block map, no y constants. Add a `TIER.1` sanity rule (no block of tier k outside its band when P = 12) to catch placement bugs. | same, plus a via keep-out check |
| MCHPRS | schem height 12 → 24 (+12 with the macro), `TestWorld` sized from data. World sections: (2800/16)²×3 → (1980/16)²×4, about −33% | same |
| flag off | `AGNI_3D` unset: no grid, placement or partition change, so the route hash is identical | same |

## 4. Estimates (picorv32 s11)

Model: period = (reg2reg + high) × 1.25. On the critical paths, wire is about 85% of reg2reg, at
about 13 blocks per rt **[M]** (`tmp/clk/h16_s11.log`: mean of the worst 50 is wire 673 / gates 18 /
skew −33). Lateral distances scale by 1/√2 when each layer's die halves. Each crossing on a path
adds about 2 rt; assume about 5 crossings on a critical path.

| | no macro, 2D **[M]** | no macro, 3D **[E]** | macro tier, 2D **[M]** | macro tier, 3D **[E]** |
|---|---|---|---|---|
| die (gpl area) per layer | 2800×2800 | ≈1980×1980 | 1808×1792 | ≈1280×1270 (macro body 388×259 underneath is unchanged) |
| schem | ≈2800×12×2800 | ≈1980×24×1980 | 1807×21×1789 | ≈1290×33×1280 |
| wire blocks | 2.31M | 1.6–1.9M | 0.97M | 0.70–0.85M |
| reg2reg | 504 | 360–420 | 486 | 350–410 |
| period | 775 | **560–650** | 773 | **560–650** |
| router grid | 379 MB | ≈383 MB | 157 MB | ≈160 MB |
| peak RAM | 1780 MB | 1.5–1.9 GB | 934 MB | 0.9–1.2 GB |
| time | 617 s | 600–1000 s | 274 s | 300–500 s |

The no-macro run is the one near the 2 GB limit. Measure it in step 4. If needed, lower
`AGNI_THREADS` or route the macro variant.

Routability: each layer carries half the cells. Its nets are about 0.71× as long, in half the
area, so wire density per layer is about 0.71× of 2D, plus via traffic. Per-layer congestion
should be **lower** than today, so the half-area die is not optimistic. The tight spot is the
layer-2 pin band, where climbs pass through.

## 5. Recommendation

**C + V2 + C1 at P = 12**, behind `AGNI_3D=1` (off by default).

Why V2 over V1: V1 keeps the router untouched, but it moves the hard parts into placement
(via cells legalized in two tiers, fixed via sites), the netlist (BUF cells, new pins) and area
(1–3k riser strips). V2 reuses the staircase machinery, DRC rules and repeater planner that
already pass MCHPRS. It changes nothing downstream of routing and lets each sink choose where to
climb. Its costs (taller A* windows, 2× footprint density for the parallel pass) are runtime,
not correctness. If V2's RAM or runtime does not fit, the fallback is V1 with one layer routed
at a time, which keeps the C placement.

## 6. Build order and milestones

0. **Control (no code).** picorv32 s11 in 2D at a smaller die (`AGNI_SPACING_X/Z` 6, or a
   gpl area ×0.5) through the full bar. If it passes, record the period. 3D is then credited
   only with the remaining gain.
1. **Probe test** `stack_pitch` (MCHPRS): two routed suite designs at P = 12 run independently,
   plus a negative control at a colliding pitch.
2. **Plumbing.** `Placement` carries a tier per cell (y = tier × P). Under the flag, `GridBounds`
   gets y1 = P + layers. Fix the y-assumption list in §1. Exporter and sidecar need nothing.
   Check: flag off gives the same route hash on the suite and picorv32 s11.
3. **Suite milestone.** FM bipartition, then the row placer per tier in a shared half-area die.
   **7/7 suite at gate level and in MCHPRS with `AGNI_3D=1`**, `cargo test` green.
4. **Mid-size milestone.** Tier-aware gpl (two density maps, via term in placement STA) and
   Abacus per tier. **SERV (5.3k cells) or picorv32 with the macro**: 0 failed, 0 HARD, 0 hold,
   lockstep clean, CHECK PASS. Record peak RAM and time.
5. picorv32 (no macro), VexRiscv and SHA-256: periods against §4.
6. Later: P = 8–10 (shorter vias, shared middle levels), continuous-tier gpl (D), and clock
   variants C2/C3 if C1's skew shows up in the hold-planned high.

Kill or reconsider: if step 0 already gets most of the period, or if step 4's router needs
more than 2 GB or more than 2× the 2D time with no route-quality gain, stop and report before
step 5.

## 7. Phase 2 results (2026-12-02)

Implemented: C + V2 + C1 at P = 12 behind `AGNI_3D=1` (commits 12a53b7, 602d702).
- FM bipartition (`tools/gpl/fm.py`).
- gpl with one density map per layer and a 2 rt via term in placement STA (`--via-rt`).
- Abacus and the slot annealer per layer (rows interleave layers).
- Port bits alternate layers: bit k goes on layer k % 2.
- The router grid goes up to y = `routing_layers + 12`. A layer change is an ordinary staircase.
- `effective_area` divides the target by the layer count. `AGNI_DIE_SCALE` (copied from branch
  die-shrink 039fb87) scales the die sides. Since 2026-12-02 large designs size the die to a
  padded utilisation per layer (`AGNI_TARGET_UTIL`, default 0.8), see CLAUDE.md.

Checks:
- Flag off gives the same routes as master on the 7-design suite (sorted route-dump md5). It
  also gives the same route hash on picorv32 s11 (a2a45e903d8a38ea, 773 rt).
- `AGNI_3D=1`: suite 7/7 at gate level and in MCHPRS.
- `cargo test --release`: 108 passed, 11 ignored. This includes `stack_pitch`: P = 12 is
  isolated, P = 11 shorts.
- Every row below passed all of these: 0 failed, 0 HARD, 0 router or hold violations, lockstep
  and the register-file content check clean, CHECK PASS in MCHPRS.

All runs use `AGNI_MEM_MACRO=1`. Logs are in `tmp/3d/` (gitignored). "tw" is the gpl
`--timing-w` value.

| run | die per layer | tw | reg2reg | high | period | crossings | wire blocks | time / peak |
|---|---|---|---|---|---|---|---|---|
| picorv32 s11 2D tier baseline | 1808x1792 | 1 | 486 | 75 | 773 | - | 967k | 270 s / 935 MB |
| picorv32 s11 2D control, scale 0.6 (other agent) | 1648x1088 | 1 | 477 | 71 | 698 | - | | |
| picorv32 s11 3D, scale 1 | 1280x1264 | 1 | 623 | 56 | 849 | 476 | 861k | 338 s / 708 MB |
| picorv32 s11 3D, scale 1 | 1280x1264 | 5 | 472 | 59 | 664 | 476 | 864k | 317 s / 709 MB |
| picorv32 s11 2D, scale 0.6 | 1648x1088 | 5 | 307 | 57 | **538** | - | 870k | 195 s / 660 MB |
| picorv32 s11 3D, scale 0.8 | 1024x1024 | 5 | 354 | 57 | **567** | 476 | 733k | 201 s / 513 MB |
| picorv32 s12 2D, scale 0.6 | 1648x1088 | 5 | 369 | 68 | **584** | - | 868k | 222 s / 665 MB |
| picorv32 s12 3D, scale 0.8 | 1024x1024 | 5 | 358 | 61 | **547** | 493 | 740k | 196 s / 512 MB |
| VexRiscv s1 2D tier baseline | 1904x1888 | 1 | 553 | 70 | 791 | - | | 369 s / 1056 MB |
| VexRiscv s1 2D control, scale 0.75 (other agent) | | 1 | | | 645 | - | | |
| VexRiscv s1 2D, scale 0.75 | 1440x1424 | 5 | 316 | 73 | **590** | - | 1039k | 243 s / 767 MB |
| VexRiscv s1 3D, scale 0.8 | 1088x1088 | 5 | 337 | 54 | **533** | 509 | 879k | 312 s / 623 MB |

Findings:
- The 3D die had the same padding as the 2D one: 10/3 of the padded cell area, split over the
  two layers. Scale 0.8 is the smallest 3D die where gpl converges. At 0.7 the padded
  utilization is 2.14 and the overflow stays at 0.16. 2D can go to 0.6 because there the macro
  and the port row set the die shape.
- The largest lever is the gpl timing weight, not 3D. `--timing-w 5` takes 2D picorv32 from 698
  to 538 rt, and 3D (scale 1) from 849 to 664 rt.
- With matched settings (shrunk die, tw 5), 3D and 2D tie on picorv32. Seed 11: 3D 567, 2D 538.
  Seed 12: 3D 547, 2D 584. The means are 557 and 561, inside the seed-to-seed spread of about
  ±25 rt.
- On VexRiscv s1, 3D is 10% faster: 533 vs 590 rt. That is one seed only.
- 3D does win on resources: 43% less footprint per layer, 15-16% fewer wire blocks, 20-25% less
  peak RAM, and the same or lower runtime.
- Why the period does not drop more: the critical paths of picorv32 are chains of about 64 gates
  with about 4-5k blocks of wire, in both 2D and 3D. A smaller die does not shorten the gate
  delay. 2D also uses more useful clock skew: clock arrival reaches about 200 rt, against about
  160 rt in 3D. With zero skew, the placement-STA floors are equal (494 vs 496).

Open issues:
- FM ignores timing. A timing-aware partition is the obvious next lever: keep a critical chain
  in one layer, or split it so the chain folds. The gpl via term is only a 2 rt penalty.
- gpl does not converge at 3D scale 0.7 or below. A die that dense needs a better initial
  spread or a target density per layer.
- Port bits alternate layers, which halves the port row. A design whose die is set by its port
  row still pays for that row.
- Only picorv32 and VexRiscv, both with the macro, were measured. picorv32 without the macro,
  SERV and SHA-256 have not been run with `AGNI_3D=1`.
- The macro stays on layer 0, because its riser strips are 2D keep-outs. Layer-1 cells may sit
  above the macro body.
- tw 5 was not the gpl default when these ran (it is since 2026-12-02). The 2D rows above use it too, so the 3D comparison is against an
  improved 2D, not against the 698 / 645 controls.
