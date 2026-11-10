# Routing plan: long nets in the hard pass

Status: research findings and a ranked implementation plan. Master at 4985dbe.
Design under study: picorv32 (11,531 cells, 11,566 nets, grid 2816x12x2810),
placement `tmp/gpl/pos1.json`, `--refine-temp 0`.

Labels: **[M]** measured in this study, **[R]** read from an earlier log or
study, **[D]** derived from the code, **[H]** hypothesis, not measured.
Line numbers are `src/router/mod.rs` on master 4985dbe unless a file is named.

## 0. Bottom line

1. **The "1000 pops per path cell" is the search window's cross-section, not a
   claim maze [M].** Every large successful search pops its whole window:
   median pops / window volume = 1.06 over 274 searches. The found paths are
   almost straight (length = 1.01-1.03 x Manhattan). The window is flooded
   because the heuristic (1.5 per cell, `weighted_h`, line 3650) is below the
   real cost per cell (1.54-1.63 in every one of those searches), so the search
   is effectively admissible and expands everything cheaper than the final
   path.
2. **"itercap" failures are windows larger than the 2 M pop cap [M].** With
   none of the other 11,424 nets routed, 28 of 142 sampled top-stratum nets
   still fail, and 66 of their 70 failed sinks are itercap. The failed attempts
   had windows of 4.0 M cells on average. These are not congestion failures.
3. **A steeper heuristic stops the flood but makes more nets fail on the real
   chip [M].** It cuts pops per path cell from 553 to 4-20 and the hard pass
   from 1607 s to about 270 s on the stratum benchmark. Failed nets go from 177
   to 271. Below rank 10999 they go from 13 to 104. Nearly all the new failures
   are sinks that a rule-free reverse flood shows to be reachable (372 of 380
   "unreached" sinks): the one-state-per-cell search depends on near-cost-order
   expansion to find them. Do not ship a global weight change.
4. **The plan is therefore two-level routing:** a cheap geometric guide search,
   then the existing cost-ordered search confined to a tube around the guide.
   That removes the itercap class (measured ceiling: 177 -> 87 failed nets on
   the stratum benchmark) and most of the pops, without changing the expansion
   order the search relies on.
5. What remains after that is about 150 failed sinks of class unreached /
   strength / pocket, concentrated in multi-sink nets. Changes 3 and 4 target
   them; neither is measured yet.

Ranked changes (section 4):

| # | change | expected effect | confidence | effort |
|---|---|---|---|---|
| 1 | Pop budget proportional to window volume | stratum benchmark 177 -> 87 failed nets, +9 % time | measured [R] | 1 hour |
| 2 | Guide + tube two-level search, tile-based speculation | same failures as 1; top stratum 3-6x faster; long nets become parallel | medium-high | 3-4 days |
| 3 | Sink-aware strength acceptance, and starve = failure | removes most of the 44 "strength" sinks | medium | 1 day |
| 4 | Failed-sink retry ladder (failed sinks first, then full-state search in the tube) | targets the 93 "unreached" sinks | medium-low | 2-3 days |
| 5 | Negotiation off for large designs; transactional rip-up instead | saves 600 s and stops 285 -> 452 damage | high for the saving | 0.5 day, then 2-3 days |
| 6 | Capped-wire primitive | non-tail residual at full density, 89 -> 10 nets in the replica [R] | medium | 1-2 weeks |

## 1. Benchmarks and data

All runs: `route-bench --netlist examples/picorv32/picorv32_synth.json
--placement-init tmp/gpl/pos1.json --refine-temp 0`, `AGNI_NEG_MAX_SECS=1`.

* **B0, empty-chip top sample.** `AGNI_ROUTE_STRATA=10999-11566:4
  AGNI_THREADS=2`: 142 nets of the top stratum, nothing else routed (all pin
  claims still stand). Baseline takes 7 minutes.
* **B1, stratum benchmark.** `AGNI_ROUTE_STRATA=0-10999:3,10999-11566:1
  AGNI_THREADS=4`: 4234 nets, the whole top stratum on a chip with a third of
  the smaller nets routed. Baseline takes 27 minutes.

| run | benchmark | failed nets | failed sinks by reason | hard pass | pops |
|---|---|---|---|---|---|
| baseline [M] | B0 | 28 / 142 | itercap 66, unreached 3, pocket 1 | 408 s | 358 M |
| `AGNI_H_MODE=1` [M] | B0 | 9 / 142 | unreached 9, strength 6, itercap 1, pocket 1 | 18 s | 10.9 M |
| baseline, 2 M cap [R] | B1 | 177 (164 top) | itercap 314, unreached 95, strength 44, pocket 15 | 1607 s total | - |
| 8 M cap [R] | B1 | 114 (101 top) | unreached 96, strength 47, itercap 42, pocket 16 | 1587 s total | - |
| 32 M cap [R] | B1 | 87 (74 top) | unreached 93, strength 44, pocket 20, itercap 1 | 1755 s total | - |
| `AGNI_H_MODE=2` [M] | B1 | 271 (167 top) | unreached 337, pocket 220, strength 93, itercap 5 | 278 s total | 254 M |

The [R] rows are from an earlier session's logs (`faildiag_big`, `_it8`,
`_it32`). The heuristic modes are prototype flags in the research worktree
(section 6):

* mode 1: empty-grid cost lookahead that knows the repeater phase, weight 1.25,
  ties broken toward the sink.
* mode 2: the same with the repeater cost averaged per cell (position-only),
  weight 1.25.
* mode 3: repeater cost charged per move instead of as a lump, exact
  heuristic, weight 1.0.

Other measurements:

* The 7-design suite (`examples/run_suite.sh`) is 7/7 in MCHPRS with
  `AGNI_H_MODE=2` applied to every search [M].
* Mode 1 produced 5 "signal starves mid-path" warnings in 2546 paths; baseline
  and mode 2 produced 0 [M]. See section 2.5.

## 2. Findings

### 2.1 Successful long searches pop their whole window [M]

Instrumented baseline on B0 (`AGNI_PROF=1`, 2486 successful attempts):

* pops per path cell 553; window cells per path cell 770;
* per search with more than 200 k pops (274 searches): pops / window volume has
  median 1.06, p10 0.74, p90 1.32; pops per path cell has median 946 and
  p90 2071;
* path length / Manhattan distance: median 1.01, max 1.04;
* path cost / path length: min 1.54, median 1.58, max 1.63;
* pops are spread evenly over all 11 routable y levels (18-20 M each of 186 M
  at the 11500 mark).

So the paths are direct, and the cost of finding them is the window volume. A
margin-48 window around an axis-aligned net is 97 x 12 = 1164 cells per path
cell, which is the "about 1000 pops per path cell" in the comment at
line 3987. On B0 only the other nets' pin claims and the cells exist, so claim
density is not the cause.

### 2.2 Why the window floods [D + M]

* The heuristic is 1.5 per Manhattan cell (line 3651).
* The real cost per cell is 1.54-1.63 [M]: 1 per move, 5 per repeater
  (line 4534) roughly every 11-15 cells, 1 per bend, 3 per level change
  (lines 4468-4477).
* A search with a heuristic below the true cost expands every state whose
  f = g + h is under the final cost. The gap is about 0.1 x path length. A
  sideways step and back costs about 5, a level up and down about 9, so for a
  path of 500 cells the gap of 50 covers the margin-16 window and every y level;
  for longer paths it covers the margin-48 window too.
* The y dimension multiplies everything by 12: windows always span all
  y levels (`SearchWindow::between`, line 870, margin 16 exceeds the grid
  height).

The comment on `weighted_h` says the 1.5 weight collapses the flood into a
corridor. That was true while the cost per cell was under 1.5; it no longer is.

A sparse 70-cell test (tinycpu, 81 nets) gives the same picture and the cost
split [M]: 8.4 bends and 7.7 level changes per 100 path cells, 271 pops per
path cell. Level changes alone add about 0.23 per cell.

### 2.3 itercap is "window larger than the cap" [M]

* B0 baseline: 71 capped attempts used 142 M of 358 M pops (40 % of the hard
  pass). Failed attempts had a mean window of 4.0 M cells against the 2 M cap
  (line 114).
* The margin-16 window of a diagonal net is (dx+33)(dz+33) x 12 cells. For the
  failed net 6221 (dx 1444, dz 595) that is 11 M cells.
* After an itercap the escalation stops (line 3852), so the sink fails.
* Raising the cap removes the class at almost no time cost [R]: 2 M -> 8 M ->
  32 M gives itercap sinks 314 -> 42 -> 1 and failed nets 177 -> 114 -> 87, in
  1607 / 1587 / 1755 s.

Time split of baseline B1 [R]: ranks 0-11000 take 22 s (3668 nets), ranks
11000-11500 take 712 s (500 nets), and the last 66 nets take 865 s. 159 nets
are too large to speculate (`spec_eligible`, `par.rs:165`, 6 M-cell limit), so
the top stratum runs on one thread.

### 2.4 A steeper heuristic is fast but loses completeness [M]

Mode 1 on B0: pops per path cell 553 -> 4.4, hard pass 408 s -> 18 s, failed
nets 28 -> 9. Mode 2 on B1:

| ranks | baseline failed | mode 2 failed |
|---|---|---|
| 0-2000 | 0 | 1 |
| 2000-4001 | 0 | 17 |
| 4001-6002 | 3 | 22 |
| 6002-8003 | 0 | 18 |
| 8003-10004 | 7 | 30 |
| 10004-10501 | 2 | 7 |
| 10501-10999 | 1 | 9 |
| 10999-11566 | 164 | 167 |

* Successful searches: 19.9 pops per path cell. 818 exhausted attempts used
  201 M of 254 M pops, so failures now dominate the time.
* For every failed sink the run floods backwards from the sink under the
  path-independent rules only (passability and staircase headroom), radius 64.
  Of 380 "unreached" sinks, 372 escape the ball, 2 reach the net's own tree and
  5 are sealed. Of 95 "strength" sinks, 88 escape. The sinks are geometrically
  reachable; the search does not find them.
* 153 of the reachable failures had the tree within 50 cells of the sink, so
  this is not a long-net effect.
* "pocket" sinks in the top stratum went from 15 to 218: the differently shaped
  earlier routes (and the net's own tree) seal later sinks.

Explanation [D]: the search keeps one state per cell outside the 5x5x5 pin
funnel (`BandCtx::is_flagged`, line 1122), and several rules depend on the
path: the dead-signal prune (line 4494), repeater placement only on
straight-flat cells (line 4528), the intra-path staircase guard and the
repeater-bypass guard. Whichever arrival closes a cell first fixes its
strength and direction. In near-cost order the first arrival is the cheapest,
which is usually the straightest and strongest. In greedy order it is whatever
got there first. The baseline's 95 "unreached" sinks, which no cap removes,
are probably the same defect in milder form [H]; the earlier replica study
found a legal in-window path for 98.6 % of single-sink failures [R].

Consequence: the flood is what makes the current search work. Speed has to
come from a smaller search region, not from a different expansion order,
until the state is complete.

### 2.5 Other results

* **A strength-dependent heuristic needs a stale-entry check [M + D].** With
  mode 1, two heap entries for one cell can pop in the wrong cost order; the
  popped node's strength and direction then disagree with the stored
  predecessor. That produced the 5 starve warnings. The prototype now skips
  entries whose cost differs from the stored cost. Any future heuristic that
  reads node state needs the same check at line 4083.
* **A starved path is still counted as routed [D].** `plan_repeaters_with_start`
  only warns (line 4709) and the branch is committed under-powered. Baseline
  has 0 such warnings on B0, so this is latent, but it is a silent electrical
  failure path.
* **Charging the repeater per move does not stop the flood [M].** Mode 3 on the
  tinycpu test: bends per 100 cells 8.4 -> 3.0, level changes 7.7 -> 4.1, pops
  per path cell 271 -> 134, failures unchanged (1/2/4 against 3/4/3 over the
  three spacing attempts). Level changes and bends still keep the real cost
  above any empty-grid estimate. It gives straighter paths, not a fix.
* **Negotiation recovers nothing [R]:** 0 of 285 in 600 s, with unrouted nets
  rising to 452.
* **Spines changed nothing [R]** (284 against 285).
* **Failures are multi-sink nets.** In the 32 M-cap run, 81 of 87 failed nets
  have more than one sink (17-100 sinks: 34 nets; over 100: 11) while only
  1.5 % of sinks fail. One failed sink fails the net.

## 3. How production routers handle this, mapped to this code

| router practice | what it solves | here |
|---|---|---|
| Global routing on a coarse GCell grid, then detailed routing inside the guide (FastRoute / CUGR, then TritonRoute) | bounds every detailed search to a corridor; makes searches independent, so they parallelise | change 2: guide + tile tube; tile-based read sets in `par.rs` |
| VPR lookahead maps: heuristic from precomputed real costs | keeps A* tight when the cost model is not Manhattan | not recommended as the main lever: a tight heuristic changes expansion order and exposes the one-state defect (2.4). Useful only after change 4b |
| PathFinder: every net may overlap, present + history cost, all nets rerouted each iteration | congestion where capacity binds | capacity does not bind here [R]; negotiation with eviction loses nets. Change 5 |
| TritonRoute pin access: enumerate legal access points per pin before routing | sinks sealed or strength-starved at the pin | partly present (pin claims, funnel bands). Change 3 is the strength half |
| Rip-up and reroute with a queue, accept on improvement | residual failures | change 5 (transactional), change 4a (per net) |
| Steiner / RSMT topology | wirelength of multi-sink nets | not a lever here: nearest-tree growth already seeds from every tree cell (line 1855 orders sinks; `route_net_astar` seeds all tree cells in the window), and wirelength is not what fails |
| Layer assignment, long wires on upper metal | congestion and delay | no evidence it helps: pops and occupancy show the upper levels are already free and already used when cheaper |
| Bidirectional search | halves the flooded volume at best | not worth it: the tube removes far more, and the rules are direction-dependent (repeater facing, north-only pin entry) |

## 4. Ranked changes

Gates common to every change:

* `examples/run_suite.sh` stays 7/7 in MCHPRS, and `cargo test` passes.
* "signal starves" warnings stay at 0 on B0 and B1.
* Failed nets below rank 10999 on B1 stay at 13 or fewer.
* Each change is off by default behind its flag until its gate passes; flip
  the default in a separate commit.

### Change 1. Pop budget proportional to window volume

**Mechanism.** In `route_net_astar_attempt_inner` (line 3994) set the hard-pass
budget from the window: `cap = clamp(window_cells, max_iterations, 32 M)` when
`soft_penalty.is_none() && bounded_fallback`. A flooded search needs about one
pop per window cell (2.1), so this is the smallest budget that lets it finish.
Keep the "no escalation after itercap" rule (line 3852).

**Flag.** `AGNI_CAP_MODE=window` (default off, then on). `AGNI_MAX_ITER` keeps
overriding.

**Expected, and how to measure.** B1: failed nets 177 -> 87 +/- 5, itercap sinks
314 -> under 5, total time under 1800 s. This is the 32 M-cap run [R]; the
window rule should match it because every window on this chip is under 40 M
cells. Full run (all nets): 285 -> roughly 170-200 [H]. Gate: B1 failed nets
at most 95.

**Risks.** Memory: the A* scratch is 12 B per touched cell plus the heap, so a
30 M-cell search needs roughly 400-700 MB on the main thread. Large nets are
not speculated (`par.rs:176`), so only one such search runs at a time; do not
raise the 6 M speculation limit with this change. No electrical risk: the
search and its rules are unchanged, more searches simply finish.

**Effort.** 1 hour. It is a stopgap that change 2 makes unnecessary, but it
gives the failure reduction immediately and a reference for change 2's gate.

### Change 2. Two-level search: geometric guide, then a tube

**Mechanism.** For a hard-pass sink whose nearest tree cell is at least
`AGNI_TUBE_MIN` (default 96) cells away, on large designs only:

1. **Guide.** Run a greedy A* backwards from the sink toward the nearest tree
   cell under the path-independent rules only: hard `passability`, staircase
   headroom, north-only pin entry. `sink_pocket_sealed` (line 3667) already
   implements exactly this expansion as a flood; give it a heap, a heuristic of
   2 x Manhattan to the nearest seed, and a predecessor array. Stop on any own
   tree cell. Budget 64 x distance + 50 k pops. This search has no
   path-dependent state, so greedy order is safe for it. Measured greedy cost
   with the full rules is 4-20 pops per path cell (2.4).
2. **Tube.** Mark the tiles (8 x 8 in x/z, all y) touched by the guide, dilated
   by one tile, in a small bitmap (352 x 352 tiles for this chip). Add
   `tube: Option<&TileMask>` to `SearchWindow` (line 849) and test it in
   `contains`.
3. **Detail.** Run the existing `route_net_astar_attempt_inner` unchanged
   (same heuristic, same order, same rules) with window = guide bounding box
   plus margin, restricted to the tube. A tube 24 cells wide and 4000 long is
   1.2 M cells, under the existing 2 M cap.
4. **Ladder.** Tube with dilation 1, then dilation 3, then today's windows
   with change 1's budget. If the guide search fails inside the margin-48
   window, the sink is geometrically sealed: record it as "pocket" and skip the
   detailed attempts, which today exhaust the window.
5. **Speculation.** Replace the single read rectangle in `SpecGrid`
   (`note_read_rect`, `par.rs:108`) with a tile set, mark written tiles at
   commit, and validate a speculative result by tile intersection. Base
   `spec_eligible` on the estimated tube volume. Long nets then run on the
   worker threads.

**Files.** `src/router/mod.rs`: `SearchWindow`, `route_net_astar` (line 3762,
the margin ladder), new `guide_path` beside `sink_pocket_sealed`.
`src/router/par.rs`: `SpecGrid`, `spec_eligible`, the conflict test in
`route_hard_pass`.

**Flags.** `AGNI_TUBE=1`, `AGNI_TUBE_MIN=96`, `AGNI_TUBE_TILE=8`,
`AGNI_TUBE_DILATE=1`. Step 5 behind `AGNI_SPEC_TILES=1`, as a second commit.

**Expected, and how to measure.**

* Failures: same class removal as change 1, so B1 about 87; B0 from 28 to
  about 6-9.
* Pops: a 24-wide tube is 288 cells per path cell against 770 window cells
  today, and diagonal nets shrink from bounding box to tube (11 M -> 0.6 M
  cells for net 6221). Capped attempts (40 % of B0's pops) disappear.
  Estimate 3-6x fewer pops in the top stratum [H].
* Step 5 adds up to the thread count on top, since the top stratum is
  sequential today.
* Gates: B0 at most 12 failed nets and hard pass under 120 s (baseline 408 s);
  B1 at most 95 failed nets and hard pass under 600 s (baseline about 1600 s);
  with step 5, B1 hard pass under 300 s on 4 threads and results identical to
  `AGNI_THREADS=1` (`AGNI_PAR_VERIFY=1`).

**Risks.**

* A legal route may need to leave the tube, for example to find a
  straight-flat repeater site. The ladder falls back to today's search, so a
  sink cannot do worse than baseline in isolation; route shapes change, which
  can move a few failures either way.
* Electrical: none new. Every committed path still comes from the unchanged
  detailed search. The suite is untouched because the tube applies only when
  `bounded_fallback` is true (more than 2000 nets, line 2224).
* Step 5 must keep the "bit-identical to sequential" property of
  `route_hard_pass`; the tile set must cover the guide search, the pocket
  flood and the one-cell neighbour reads.

**Effort.** 2 days for steps 1-4, 1-2 days for step 5.

### Change 3. Sink-aware strength acceptance; starved plans fail

**Mechanism.** The search places a repeater only when strength has fallen to
4 or less on a straight-flat cell (line 4528) and rejects a sink arrival below
the pin minimum (line 4540 region). `plan_repeaters_with_start` (line 4630) is
sink-aware and places repeaters as late as possible, so it can build paths the
search rejects: a MUX sink (minimum 4) reached at strength 3 with a
straight-flat cell a few steps back is buildable.

* Add `sf_back: u8` to `AstarNode` (line 3564): steps since the last
  straight-flat cell on this path whose input was still live, saturating.
* At the sink, accept if `new_strength >= sink_min`, or if
  `15 - sf_back >= sink_min`. In the second case, walk the predecessors (at
  most `RECENT_LOOKBACK`) and reject if any cell after that repeater site is
  conduction-adjacent to a cell before it, which is the repeater-bypass rule.
* In `commit_branch` (line 1938), make a starved plan a failed sink: return an
  error from `plan_repeaters_with_start` instead of the warning at line 4709,
  and do not commit the branch.

**Flag.** `AGNI_SINK_BOOST=1`, effective only when `bounded_fallback` is true.
The starve-is-failure part is unconditional.

**Expected, and how to measure.** "strength" sinks on B1 from 44 to under 10.
In net terms perhaps 10-20 fewer failed nets [H], since many of these nets
have other failed sinks. Gate: strength sinks at most 12 on B1, failed nets
not above the change 1/2 result, starve count 0.

**Risks.** This is an electrical-model change. An earlier "boost before sink"
rule was reverted because it reshuffled the small designs; this variant only
adds accepted arrivals, but an earlier acceptance still changes paths, so it
must stay gated to large designs. The invariant checker is off above 2000 nets
(line 2172), so validate with the `[repeater-bypass]` checker forced on for a
B0 run, and with one clocked MCHPRS run of picorv32 before default-on.

**Effort.** 1 day.

### Change 4. Retry ladder for failed sinks

Target: the 93 "unreached" sinks that remain at any cap, and whatever
"pocket" sinks are sealed by the net's own tree.

**4a. Failed sinks first.** When `route_net` (line 1842) ends with failed
sinks on a net with several sinks, reroute the net on a `SpecGrid` overlay
with the failed sinks ordered first and the rest by distance as today. Commit
the retry only if it has fewer failed sinks. The overlay makes this a
transaction with no rip-up code. Flag `AGNI_NET_RETRY=1`.

**4b. Full-state search in the tube.** For a sink that still fails, rerun the
detailed search inside the change 2 tube with the banded state on every cell
(`BandCtx::is_flagged` returning true inside the tube) and the arrival
direction class added to the band key. The band maps are hash maps, so this is
several times slower per pop, but the tube bounds it and it runs only for
failed sinks. Flag `AGNI_FULL_STATE_RETRY=1`.

**Expected, and how to measure.** Unknown; this is the least certain item.
Funnel bands fixed 844 of 889 failures of the same kind in the replica [R],
which is the reason to expect 4b to work. Gate for keeping each part: at
least 15 fewer failed nets on B1 than without it, and no more than 60 s added.

**Follow-up if 4b works.** With a complete state the search no longer depends
on cost order, so the steep heuristic of section 2.4 becomes safe. Re-run B1
with `AGNI_H_MODE=2` and full state everywhere; if failures do not rise, the
hard pass drops to seconds per stratum. That is the path to a fast first pass
on the maze fabric.

**Risks.** 4a changes nothing unless it wins. 4b uses the banded
reconstruction, which already has a contiguity check (line 4110 region); keep
it, and count starves.

**Effort.** 4a 1 day, 4b 2 days.

### Change 5. Negotiation: off for large designs, then transactional

**Mechanism.**

* Now: when `bounded_fallback` is true, skip negotiation unless
  `AGNI_NEG=1` is set (same effect as `AGNI_NEG_MAX_SECS=0`, line 2429).
* Later: for each failed sink, collect the foreign nets that own cells on the
  guide path of change 2, rip at most 3 of them on a `SpecGrid` overlay, route
  the failed sink, reroute the ripped nets in hard mode, and commit only if
  every one of them routes. The count of unrouted nets can then only go down.

**Expected, and how to measure.** Step one saves 600 s per full run and keeps
the 285 result instead of 452 [R]. Step two: unknown; gate it on recovering at
least 20 % of the nets that fail after changes 1-4 on B1 without losing any.

**Risks.** Step one changes nothing for small designs. Step two reuses hard
routing only, so no soft-crossing electrical states arise.

**Effort.** 0.5 day, then 2-3 days.

### Change 6. Capped-wire primitive

Unchanged from the earlier study (`first_pass_architecture.md`, section A3)
and `docs/routing_primitives.md`: a solid cap over flat wire cells legalises
foreign neighbours one level up or down and removes about two thirds of the
halo volume. In the replica it took the failures below rank 10999 at full
density from 89 to 10 [R]. It is ranked last because it changes the
electrical rules and the exporter, and because the top stratum, where most
failures are, is not a capacity problem (2.3). Do it after changes 1-4, behind
`AGNI_CAPPED=1`, with the suite and a clocked picorv32 MCHPRS run as gates.

## 5. Evaluated and not recommended

* **Global steeper heuristic or weight** (modes 1 and 2): 6x faster, 53 % more
  failed nets on B1 (2.4). Revisit only after 4b.
* **Amortised repeater cost alone** (mode 3): halves pops on a small test, does
  not remove the flood, changes every route (2.5).
* **Distance-scaled cap of the form k x length**: already tried and reverted
  (comment at line 3987); the right scale is window volume, which is change 1.
* **Express layers or layer reservation for long nets**: the long paths are
  already near-Manhattan and the upper levels are 93-99 % free [R]. Nothing to
  win until capacity binds.
* **Spines for large trees**: measured no change [R].
* **Steiner topology, bidirectional search**: see section 3.
* **Coarse congestion-aware global router (GCell capacities)**: the guide of
  change 2 is the part of it that the data supports. Add capacities and
  congestion costs to the guide only if a denser placement makes capacity bind.

## 6. Prototype and logs

* Worktree `C:\Users\ashvi\agni-pnr\.claude\worktrees\lnr-research` (branch
  `lnr-research`, uncommitted diff to `src/router/mod.rs`); binary
  `C:\Users\ashvi\agni-pnr\tmp\target-lnr\release\agni-pnr.exe`. A copy of the
  diff is at
  `C:\Users\ashvi\AppData\Local\Temp\claude\8b8e37d0eeaff832\bff56193-2f19-4480-a577-9f6b90245e8f\scratchpad\lnr_research_prototype.patch`.
* Flags in that build, all research-only:
  * `AGNI_PROF=1` adds a `PROF[..] astar:` line (pops per path cell, cost and
    length ratios, bends and level changes per 100 cells, capped and exhausted
    attempts, pops by y) and one `SINKFAIL` line per failed sink with the
    reverse-flood verdict.
  * `AGNI_H_MODE=1|2|3`, `AGNI_H_NUM` / `AGNI_H_DEN` (heuristic weight),
    `AGNI_REP_COST`.
* Logs, in the same scratchpad directory: `base.log` and `diag_base.txt`
  (B0 baseline), `h1.log` and `diag_h1.txt` (B0 mode 1), `h2.log` and
  `diag_h2.txt` (B1 mode 2), `suite_h2.log`, `tiny_m0.log`, `tiny_m3.log`.
* Not run: changes 1-6 themselves. Change 1's numbers come from the earlier
  fixed-cap runs; changes 2-5 have no end-to-end measurement.
