# Router rule-gap audit and rule-deck taxonomy

Scope: `src/router/mod.rs` (passability, pin claims, A* expansion, repeater
planner, `check_path_invariants` / `validate_routes`), `src/router/par.rs`,
`src/router/spine.rs`, `src/celllib/`, `src/export/mod.rs`, against the MCHPRS
interpreted redstone engine (rev 8734f72, `crates/redstone/src/{lib.rs,wire/mod.rs,repeater.rs}`).

Method: code reading only. Nothing was built, routed or simulated for this
audit. Every redstone claim below is tagged:

* **[src]** read directly from MCHPRS source (file:line given), not executed here;
* **[prim]** already measured in `docs/routing_primitives.md` / `src/sim/prim_tests.rs`;
* **[inferred]** follows from the two above, needs the listed micro-test.

Line numbers are for the tree at commit `e9f0a4a`.

---

## 0. Ground truth used (MCHPRS, interpreted backend)

| # | Fact | Source |
|---|---|---|
| G1 | Dust reads dust on all 6 faces (incl. directly above/below), plus up-diagonal iff **own up-block not solid** (and side block not transparent; air and stone are both non-transparent), plus down-diagonal iff **side block not solid**. | `wire/mod.rs:219-249` |
| G2 | So a lower wire P and an upper wire Q (cardinal, +1y) conduct in both directions iff the cell **above P** is not solid. A solid there isolates both directions. | G1; [prim] `isolation_diagonal_matrix`, `cross_stair_bridge` |
| G3 | Dust reads blocks with `dust_power=false`: a solid only passes **strong** power (torch below it, floor lever on it, powered repeater facing into it). Dust never reads a solid that is merely dust-powered. | `lib.rs:148-159`, `wire/mod.rs:230` |
| G4 | Torches and repeaters read blocks with `dust_power=true`: a solid counts as powered if any dust sits **on top of it** (`Top => wire.power`) or points into it horizontally, or it is strongly powered. | `lib.rs:51-67`, `lib.rs:135-146`, `lib.rs:192-202` |
| G5 | Repeater input = block behind it; if that is dust, its power regardless of shape; if it is a solid, G4. Repeater output: weak power only on its output face (`facing == side`), and it strongly powers a solid in front. No power to sides, top, bottom. | `lib.rs:43`, `lib.rs:114`, `lib.rs:192-202` |
| G6 | Repeater lock: only a powered diode facing into its side. Dust beside a repeater does not connect (`can_connect_to` requires aligned facing) and does nothing. | `repeater.rs:18-32`, `wire/mod.rs:118` |
| G7 | Floor lever: weak-powers dust on all 6 faces; strongly powers the block under it. Not diagonal. | `lib.rs:41`, `lib.rs:91-101` |
| G8 | Torch (standing or wall): strongly powers the block **above** it only; weak-powers adjacent dust on every face except its attachment face (so also dust directly above, and for wall torches directly below). | `lib.rs:38-39`, `lib.rs:89-90` |
| G9 | Wire shape is recomputed from the world (`get_regulated_sides`), not taken from the exported `east=side,...` state. A dust with exactly one connection becomes a straight line and points both ways; with two perpendicular connections it does not point at the third side. | `wire/mod.rs:138-194` |
| G10 | No placement physics: unsupported dust keeps working. | [prim] |

---

## 1. Findings ranked for picorv32 routability

Honest framing first. The 43 remaining failures were not reproduced here. The
ranking is by how directly a finding widens the pin funnel (the measured failure
site) and how cheap it is to try. The ~34 large high-fanout failures are, per
CLAUDE.md, mostly `itercap`; rule relaxations help them only through
per-sink pin access (one bad sink fails the whole net). None of the estimates
below is measured.

### R1. Repeater sites are flat-in/flat-out only; down-in and up-out are legal — class (b)

* **Where**: A* `at_straight_flat` (`mod.rs:5361`), planner `straight_flat_at`
  (`mod.rs:5596`), checker `[repeater]` (`mod.rs:4011`).
* **Rule as coded**: a repeater may sit on path cell i only if cells i-1, i, i+1
  are collinear and all at the same y.
* **Real behaviour**:
  * *Down-in*: prev at (x-1, y+1, z) rests on its support solid (x-1, y, z),
    which is exactly the block behind a repeater at (x, y, z). Dust on top of a
    solid powers it for diode purposes (G4), so the repeater fires. [src, inferred]
  * *Up-out*: a repeater at (x, y, z) facing into solid S = (x+1, y, z)
    strongly powers S (G5); dust on top of S at (x+1, y+1, z) reads 15 (G3).
    This is the standard "repeater into block, dust on top". [src, inferred]
  * Still illegal: up-in (the block behind is the step's headroom, air) and
    down-out (the block in front is the next step's headroom, air).
* **Legal site set**: collinear in x/z, `prev.y - cur.y in {0, +1}`,
  `next.y - cur.y in {0, +1}`.
* **Why it matters**: CLAUDE.md's failure anatomy is "57% strength-starved (no
  straight-flat boost site near boxed pin)" with "~95% of failed sinks have free
  space directly above". The pin must be entered flat from z-1, so the boost
  site at z-1 today requires z-2 to be at pin level too. With down-in, the
  over-the-top approach `(x,2,z-3) -> (x,1,z-2) -> (x,0,z-1)[repeater] -> pin`
  becomes boostable; the repeater reads the stone that the exporter already
  places in the stub-tip cell under `(x,1,z-2)`. This approach is already
  geometrically legal with a 2-deep stub (the wire at `(x,1,z-2)` may rest on
  the owner's unused tip reservation, see `mod.rs:655-661`); it just cannot be
  boosted. Every ramp bottom on a long route also becomes a site.
* **Extra rule needed for up-out only**: S is strongly powered, so dust on any
  face of S reads 15. Side faces are already inside `next`'s dy=-1 isolation
  halo; the bottom face `(S.x, S.y-1, S.z)` is not (same hole as the lever
  guard). Add an air claim there, or implement down-in only (down-in creates no
  strongly powered block).
* **Micro-test** (prim_tests style, sandstone supports):
  `down_in`: lever (0,1,0); dust (1,1,0),(2,2,0) on stone (2,1,0); repeater
  (3,1,0) facing west; dust (4,1,0). Expect (4,1,0)=15 with lever on, 0 off.
  `up_out`: lever, dust (1,1,0), repeater (2,1,0) facing west, stone (3,1,0),
  dust (3,2,0), dust (4,2,0). Expect (3,2,0)=15. Add a foreign dust at
  (3,0,0) on stone (3,-1,0): expect it lit (confirms the bottom-face guard is
  required). Run on both `interp` and `redpiler`.
* **Fix**: one shared predicate `repeater_site(prev, cur, next)` used by A*,
  planner, checker and `sf_back`; A* condition becomes
  `current.prev_dy <= 0 && dy >= 0 && prev_dir == dir`. Gate behind an env knob
  first (strength-model changes reshuffle the suite).

### R2. Output-pin stubs are still 1 deep; the input fix was not mirrored — class (a)

* **Where**: `pin_claim_cells`, `add` closure (`mod.rs:2096-2099`) vs the input-only
  extension (`mod.rs:2139-2142`).
* **Rule as coded**: every pin gets `(x, y, z±1)` and `(x, y-1, z±1)`.
  `AGNI_PIN_STUB_DEPTH` extends only input pins, only northward. Note the knob
  defaults to 1 in code (`mod.rs:2192-2200`) although the comment at
  `mod.rs:2088-2094` says "2-deep".
* **Geometry**: the same asymmetry that sealed inputs. Stub at z+1, reservation
  halo keeps foreign wires off z+2, a foreign E-W wire at z+3 (y in -1..1) then
  blocks the owner from `(x, -1..1, z+2)`. Sideways along z+1 the owner runs
  into neighbouring cell hazards / other pins' stub halos within a column or
  two. A sealed source fails every sink of the net.
* **Caveat**: if this were as frequent as input sealing it would show up as
  more than 43 failures, so it is probably rarer (outputs are staggered because
  cells in a row have different depths; inputs all sit on one line). Check
  first: among the 43, how many have zero routed sinks and a foreign wire at
  `(src.x, -1..1, src.z+3)`.
* **Test**: routing experiment, not a redstone test. Add
  `AGNI_SRC_STUB_DEPTH` and compare failed-net counts.
* **Fix**: apply the stub depth to the open side of every pin.

### R3. Reserved support slots behave like wires and close y-2 under every pin field — class (b)

* **Where**: `pin_claim_cells` pushes `(pos.y-1)` cells as `ClaimKind::Plain`
  (`mod.rs:2087`, `2098`, `2102`, `2141`); `passability` "above" rule
  (`mod.rs:699-718`) and isolation loop (`mod.rs:721-750`) both test
  `net_at_index`, not `is_wire`.
* **Rule as coded**: a wire is rejected if the cell above it is owned by any net
  and is not an air claim; and if any cardinal ±1y neighbour is foreign-owned.
  The y-1 reservation cells are future **solids**, yet they (i) forbid every
  net, owner included, from `(x, y-2, z')` directly beneath, and (ii) project
  an isolation halo onto the y-2 layer.
* **Real behaviour**: wire / solid / wire at dy=2 is legal [prim: "dust stacked
  at dy=2 OK"]. A real routed wire's support (`SUPPORT_BLOCKER`, no owner)
  already allows a wire beneath it; only reservations do not. Inconsistent with
  itself.
* **The y-1 reservations are redundant**: the slot cannot be taken as a foreign
  wire (the "above" rule sees the reserved wire cell above it, `pin_reserved`,
  hard in both modes), and it cannot be taken as foreign headroom because the
  upper wire of that staircase would be cardinal to the slot at its own level,
  which is the reserved cell's dy=-1 halo.
* **Impact**: with pins at pitch 2 and stubs 2 deep, the comb of reservations
  blanks y=-2 across the whole input band (z-3..z+1) of every cell row, so the
  first usable under-layer there is y=-3 and the usable ramp length in an
  8-cell channel shrinks accordingly. Size of the win is unknown.
* **Micro-test**: none needed for physics ([prim] covers dy=2 stacks). Router
  unit test: with a pin stub reserved, `passability((x, y-2, z-1), foreign)`
  should be `Some`.
* **Fix (smallest)**: drop the `y-1` entries from `pin_claim_cells`. Cleaner:
  a `ClaimKind::Support` that carries no halo and does not trip the "above"
  rule. Either also removes finding C6.

### R4. Capped diagonals are forbidden: the 5-cell stair bridge is illegal for the router — class (b)

* **Where**: isolation loop `mod.rs:721-750` (dy = ±1 cases); mirrored in the
  checker `mod.rs:3900-3930`.
* **Rule as coded**: no foreign wire at cardinal distance 1 with dy in {-1,0,+1}.
* **Real behaviour**: G2. The dy = ±1 cases conduct only if the cell above the
  lower wire is not solid. `cross_stair_bridge` [prim] verifies B: y0,y1,y2,y1,y0
  over a flat A, where B's support at y1 is A's cap.
* **Consequence**: to cross a foreign wire at distance d, the router needs B at
  y+2 one cell before the wire, i.e. B still at y0 three cells out. Physically
  two cells suffice. In the pin comb that one cell is the difference between
  "sealed" and "escapes in its own column": tip `(x,0,z-2)` -> `(x,1,z-3)` ->
  `(x,2,z-4)` over a wall at `(x,0,z-4)`. Sideways escapes do not substitute:
  a ramp over the neighbour's column puts a wire at dy=+1 beside the
  neighbour's only exit cell and seals it under the current rule (contagion).
* **Not symmetric**: the dip under a wire cannot be shortened; the cell that
  would have to be the cap is the dip's own headroom.
* **Two parts**:
  1. *Static cap test* in the isolation loop: skip a dy=+1 neighbour if the
     cell above `pos` is a live solid; skip a dy=-1 neighbour if the cell above
     that neighbour is a live solid.
  2. *Bridge macro-move* in A*: `c -> (c+d, y+1) -> (c+2d, y+2)` emitted
     atomically when `(c+2d, y)` is a foreign wire with no headroom claim above
     it; the middle cell is exempt only for that wire.
* **Hazards to respect**:
  * "Live solid" must not be `SUPPORT_BLOCKER` alone: `rip_net` leaves support
    debris that the exporter never places (`export/mod.rs:150-170` supports only
    final wires). Use "`is_wire` two above" or export every support cell.
  * Soft mode: evicting the upper wire removes the cap, so the capped
    neighbours must be added to the victim set.
  * Do not exempt a wire that points into the support behind a down-in
    repeater (R1), or it becomes a second input (G4).
  * `par.rs` read sets assume a 1-cell x/z reach (`par.rs:14-16`); the macro
    reads 2 cells ahead.
* **Micro-test**: [prim] `cross_stair_bridge` covers the physics. Add the
  exact pin geometry: wall wire along x at z=-4, y=0; pin column at x=0 with
  dust (0,0,-1),(0,0,-2),(0,1,-3),(0,2,-4) on stone; assert no crosstalk in all
  four input combinations and that the wall's cap is `(0,1,-4)`.

### R5. A net can seal its own unrouted sinks — class (a)

* **Own repeater on an own stub cell**. Stub cells are free for the owner to
  route through, the planner picks "farthest straight-flat cell in reach"
  without knowing about stubs (`mod.rs:5626-5633`), and repeater cells are
  neither seeds nor traversable (`mod.rs:2459-2466`, `5438-5444`). A repeater
  landing on sink B's z-1 or z-2 cell leaves B without an entry.
  Fix: add every own unrouted sink's stub cells to `forbidden` in
  `plan_repeaters_checked`.
* **Own wire stacked on an own stub cell**. The "below" rule allows a wire to
  rest on an own reservation that is not yet a wire (`mod.rs:655-661`); that
  exemption was written for the pin-over-support case but also lets a branch
  sit at `(x, y+1, z-1)` over another own sink's entry cell, which can then
  never become a wire (`mod.rs:706-709`).
  Fix: with R3 applied the exemption is unnecessary and can go; otherwise limit
  it to cells below the path's own pin/stub.
* **Impact**: grows with fan-out (the tree is everywhere near its own sinks),
  so it is aimed at the large-net class, but no instance was observed.
* **Test**: unit tests on `route_net` with two sinks of one net on adjacent
  gates; assert both connect.

### R6. Own reservations and bbox air count as solids for headroom — class (b)

* **Where**: headroom test `mod.rs:5215-5236` (`CELL_BLOCKER` blocks; an own
  non-`claimed` cell blocks whether or not it is a wire); "above" rule `mod.rs:706-709`.
* **Effect**: no staircase can start or end on a pin. Up-exit from an output
  pin `(x,0,z) -> (x,1,z+1)` needs air at `(x,1,z)`, which is bbox-interior air
  in every height-2 cell but is `CELL_BLOCKER` in the grid. Down-exit needs air
  at `(x,0,z+1)`, which is the owner's own stub reservation. So every output
  leaves flat, and each ramp starts one cell later than physics requires.
* **Real behaviour**: G1; the pin dust connects up-diagonally when its up-block
  is not solid. Output pins have no shape constraint (NOT/NAND pins are fed by
  an adjacent torch or wire).
* **Micro-test**: NOT gate from celllib, routed dust at (0,1,4) on stone (0,0,4);
  expect it to follow the gate output.
* **Fix**: test `is_wire` instead of ownership in the headroom rule; give the
  grid a per-cell "bbox air" bit (or derive it from `celldef.blocks`) so the
  headroom test can tell air from blocks inside a cell.

### R7. A* strength model disagrees with the planner in three places — class (b), one (c) side effect in C2

* **Sites**: A* regenerates at the first straight-flat cell with `s <= 4`
  (`mod.rs:5402`); the planner places lazily at the farthest site in reach and
  only if the sink would starve (`mod.rs:5620-5633`). The comment at
  `mod.rs:5350` ("exact lock-step") is no longer true. On a straight run from a
  15 source A* assumes a repeater at index 11, the planner puts it at 15, or
  nowhere.
* **Cost**: A* charges `repeater_cost = 5` and applies the bypass guard for
  repeaters that will never exist, and prunes `s <= 0` continuations the
  planner could have fed from an earlier site (partly patched by `sf_back` /
  `AGNI_SINK_BOOST`).
* **Off by one**: the wire after a repeater carries 15 (G5), A* gives it
  `MAX_SIGNAL_STRENGTH - 1` (`mod.rs:5404`) and the planner uses reach 15 where
  16 is true (`mod.rs:5650`). A lever source is modelled at 14 on the lever
  cell; the first wire really reads 15 (`PIN_STRENGTH`, `mod.rs:19`).
  Conservative, costs about one cell of reach per stage.
* **Fix**: one strength function shared by both; treat as low priority for
  routability, but see C2 for the correctness side.

### R8. Smaller over-conservative items — class (b)

| Item | Where | Note |
|---|---|---|
| Foreign headroom claims and air guards project an isolation halo | `mod.rs:738-748` uses `net_at_index`; checker uses `is_wire` (`mod.rs:3920`) | Air cannot conduct. Costs the three cells at y+2 around each staircase step and one column beside edge pins. |
| Isolation around repeater cells | same loop | Dust beside or diagonal to a repeater does nothing (G6). Only the input and output faces matter. Pitch 1 beside a repeater is legal. |
| Lever first hop | `mod.rs:5134-5143` | A down-diagonal first hop is powered: the wire at `(x±1, y-1, z)` touches the lever's strongly powered support (G7). Only the up-diagonal is dead. Few ports, low value. |
| Own-repeater pass-through | `mod.rs:5438-5444` | A* forbids what the checker allows (collinear pass-through); the pass-through branch in `commit_branch` (`mod.rs:2446-2450`) is dead code. |
| Support debris | `rip_net` `mod.rs:2269-2286`, `mark` `mod.rs:254-267` | `SUPPORT_BLOCKER` is never freed, so every ripped path leaves phantom solids. Only matters where negotiation or window rip-up runs (journaled retry restores exactly, `par.rs:176-196`). |
| `config.isolation_gap` | `mod.rs:598-603` | Parameter is dead (`_gap`). |

### R9. Cell library: pin pitch 2 leaves no lateral access — class (a), library-level

Pins at x and x+2 (NAND, AND, OR, NOR, DFFE, cmp-MUX, complex cells) put the
column between two stubs inside both halos: nobody can use `(x+1, -1..1, z-1..z-N)`.
Each pin therefore has exactly one exit, straight north, which is why a single
E-W wire seals it at any stub depth. At pitch 4 the middle column is in neither
halo and each stub tip has a sideways exit. Cost: +2 width on 3-wide gates
(about 18% row length at spacing 8). A rule to state in the deck even if not
adopted: `PIN.PITCH >= 2*SP.1`.

---

## 2. Findings ranked for correctness

### C1. Repeater bypass across branches of one net is unguarded in A* and in the checker — class (c) + (d)

* **Where**: A* guard `mod.rs:5296-5340` compares `next` only with
  `recent_cells`, i.e. the in-flight path's own ancestors. Passability exempts
  same-net adjacency. Checker `[repeater-bypass]` (`mod.rs:3980-4009`) is per
  `RoutedPath`; `validate_routes` adds only `[repeater-crossing]`
  (`mod.rs:4050-4090`).
* **Gap**: branch B seeded after repeater R of branch A (or before it) may run
  conduction-adjacent to, or straight through, cells of A on the other side of
  R. Own wire cells are free to traverse (`mod.rs:621-634`). The result is the
  mult4 net-3 latch built from two branches instead of one.
* **Real behaviour**: G1 + G5. Contact between a stage and one of its
  **ancestor** stages closes a loop through the repeater: once high, the net
  stays high. Contact between sibling stages is harmless.
* **Likelihood**: multi-source seeding makes it uncommon per branch (a tree
  cell the path touches would usually have been the better seed), but the
  weighted heuristic, window/tube-limited seed sets and non-seed cells
  (repeaters, pins) all break that argument, and same-net pitch-1 tracks are
  the only pitch-1 tracks there are. clk has 1601 sinks and hundreds of
  repeaters. Not observed; the suite has few multi-repeater trees and the
  checker cannot see it.
* **Micro-test** (redstone): lever (0,1,0); dust x=1..3; repeater (4,1,0) facing
  west; dust x=5..7; second branch from (6,1,0): dust (6,1,1),(5,1,1),(4,1,1),(3,1,1).
  Lever on, then off: expect x=5..7 stuck at 15.
  (router): two `RoutedPath`s of one net in that shape; `validate_routes`
  currently returns no violation.
* **Fix**: keep a stage id per tree cell (new id after each planned repeater,
  with a parent link). Reject, at pop time with the real plan, any contact
  between cells whose stages are in an ancestor relation. For the checker, use
  the net-level extraction in section 4 (ERC.LOOP); it subsumes this,
  `[repeater-bypass]` and `[repeater-crossing]`.

### C2. The in-path bypass guard watches A*'s phantom repeater sites, not the planned ones — class (c)

* **Where**: `rep_dist` is set from A*'s own `place_repeater` (`mod.rs:5481-5485`);
  the committed plan comes from `plan_repeaters_checked`, which puts repeaters
  elsewhere (R7). The pop-time check against the real plan runs only for
  boosted arrivals: `starved || (boosted && path_bypasses_repeater(..))`
  (`mod.rs:4964`).
* **Gap**: self-contact between cells i < j with A* site a <= i < real site p <= j
  is accepted. Needs a tight fold containing a straight-flat cell, so it is
  rare, but nothing else stops it at scale (C3).
* **Fix**: drop `boosted &&` from the pop-time condition; the check is O(path).

### C3. No rule check runs on picorv32 — class (d)

`do_check` is false above 2000 nets unless `AGNI_CHECK=1` (`mod.rs:2636-2638`).
All "zero violations" statements in CLAUDE.md are about the suite. The
per-path bypass loop is quadratic (`mod.rs:3994-4008`); the linear
`path_bypasses_repeater` (`mod.rs:5545`) already exists. A final single pass
over the committed result is cheap compared with routing and should be
unconditional.

### C4. Rules enforced on one side only — class (d)

| Rule | A* / passability | Checker |
|---|---|---|
| Lever first hop flat | yes (`mod.rs:5143`) | **no** |
| Sink arrives >= `sink_min`; no starved stretch | yes (prune + pop-time plan) | **no** (`starved` only logs, `mod.rs:5535-5540`) |
| Repeater bypass, cross-branch | **no** | **no** (C1) |
| Repeater bypass, in-path | phantom sites (C2) | yes, planned sites |
| Isolation against foreign reservations / claims | yes | no (`is_wire` only); fine, but it means the checker cannot confirm a stub is still free |
| Own repeater cell traversal | forbidden | collinear allowed |
| Path cells still owned by the net (`occ == net && is_wire`) | by construction | **no**; eviction bookkeeping bugs would pass |
| Wire resting on a cell bbox cell (C5) | allowed | allowed |
| Lever strong-power guard | reactive on small designs (`mod.rs:1776-1800`) | always |
| Corridor gate | yes | no (policy, not physics; correct to omit) |
| Pin leaf, grid-level flanks | via air guards | yes |

### C5. "Support" accepts any `CELL_BLOCKER` cell; the exporter then does whatever fits — class (c), latent

* **Where**: "below" rule `mod.rs:646-671` (`net_at_index` is `None` for
  blockers, so a cell bbox cell is a valid support); exporter
  `export/mod.rs:168-170` (`or_insert` leaves an existing cell block in place)
  and `export/mod.rs:161-166` (silently skips a support that collides with a
  routed headroom cell).
* **Why it works today**: every celldef has `height = max block y + 2`, so the
  top bbox layer is empty and a routed wire at y = height rests on a stone the
  exporter adds. The torch rule (`mod.rs:672-680`) and the cardinal hazard halo
  cover the rest. `$_PROBE_` (height 1) is the exception.
* **What breaks if a cell ever has a block in its top layer**: a routed wire
  directly on a cell wire conducts (G1, vertical faces); directly on a torch it
  reads 15 (G8). The hazard halo is cardinal-only and does not look straight
  down.
* **Fix**: state the enclosure rule (`EN.1`, section 3) as a celllib unit test,
  and make the support rule accept only: free, `SUPPORT_BLOCKER`, or a cell
  cell that is a solid or bbox air.

### C6. `release_unused_claims` frees the support slot under a routed stub wire — class (d), benign

`mod.rs:2250-2262`: the y-1 reservation under a used stub cell is never
"on path", so it is reset to `occ = 0` rather than `SUPPORT_BLOCKER`. Nothing
can exploit it today (the "above" rule and the halo both still protect the
slot), but the grid no longer says a solid is there. Disappears with R3.

### C7. Intra-path headroom guard is bounded by `RECENT_LOOKBACK = 64` — class (c), MCHPRS-benign

`mod.rs:5239-5295`. A path that revisits a column at y±1 more than 64 cells
later can put a support on its own headroom; the release build does not warn
(`#[cfg(debug_assertions)]`, `mod.rs:4991`), and the exporter drops the support.
In MCHPRS the floating dust still conducts (G10) and the same-net contact is
harmless; in vanilla it would pop. The checker catches it when it runs (C3).

### C8. Hazard ownership is positional — class (c), latent for new cells

`own_hazards` (`mod.rs:2008-2023`) hands every hazard block within cardinal ±1y
of a pin to that pin's net, last writer wins. With today's cells each such block
belongs to exactly one pin and own-net contact with it is electrically the same
node (or harmless: an A-net wire pointing into A's own torch-attach solid).
A cell with two pins within two columns of one block would silently mis-assign.
Worth a celllib test: no hazard block is cardinal-adjacent (±1y) to pins of two
different ports.

---

## 3. The rule set as a deck

IC analogy used below: a redstone wire cell is metal, a staircase step is a via,
the solid under a wire is the dielectric, a pin is a contact, the pin stub is
the landing pad / contact enclosure, a repeater is a buffer cell dropped into a
wire, a strongly powered solid is a hot node with its own keep-out.

`A*` = enforced in search (`passability` or expansion), `CK` = in
`check_path_invariants` / `validate_routes`, `EX` = in the exporter.
"Gap" refers to the finding ids above.

### 3.1 DRC (geometric)

| Id | Rule | Parameter (name = value today) | Code | A* | CK | Gap |
|---|---|---|---|---|---|---|
| SP.1 | Foreign wires on one level: cardinal spacing | `SP_SAME = 2` (pitch 2) | `mod.rs:721` dy=0 | y | y | repeater sides exempt in reality (R8) |
| SP.2 | Foreign wires one level apart: no cardinal adjacency | `SP_DIAG = 2` | `mod.rs:721` dy=±1 | y | y | legal when capped (R4) |
| SP.3 | Same column: dy=1 forbidden, dy=2 legal | `SP_STACK = 2` | `mod.rs:646`, `699` | y | y (as support) | reservations treated as wires (R3) |
| SP.4 | Wire to cell block: cardinal ±1y keep-out | `SP_CELL = 2`, exemption radius `HAZ_OWN_R = 1` | `mod.rs:728-733`, `2008` | y | y | positional ownership (C8) |
| SP.5 | Halo of non-wire claims (stubs, headroom, air guards) | same as SP.1/2 | `mod.rs:738` | y | n | needed for stubs only (R8) |
| EN.1 | Cell enclosure: bbox x[0,w) y[-1,h) z[0,d) is blocked | `EN_BELOW = 1`, implicit `EN_TOP_AIR = 1` (h = max y + 2) | `mod.rs:1899-1912` | y | n | implicit, untested (C5) |
| SUP.1 | Every wire/repeater has a solid below; below may not be a wire or an air claim | - | `mod.rs:646-671` | y | y | accepts any bbox cell (C5); own-reservation exemption (R5) |
| SUP.2 | A cell under a wire cannot become a wire | - | `mod.rs:699-718` | y | via SUP.1 | tests ownership, not `is_wire` (R3) |
| SUP.3 | Supports are permanent | - | `mod.rs:20-24`, `2269` | y | n | debris (R8); not exported unless under a final wire (R4) |
| VIA.1 | Vertical moves are staircase steps only (12 moves) | `VIA_DY = 1` per cell | `mod.rs:5096-5110` | y | contiguity only when banded | - |
| HR.1 | Staircase headroom: cell above the lower wire is air | `HR = 1` | `mod.rs:5215-5236`, claims `4980-4988` | y | y | bbox air and own reservations count as solid (R6) |
| HR.2 | A path may not put a support or wire on its own headroom | `RECENT_LOOKBACK = 64` | `mod.rs:5239-5295` | y (bounded) | y | C7 |
| PIN.1 | Pin enclosure: private stub on the open side, with halo | `STUB_IN = AGNI_PIN_STUB_DEPTH` (code default 1, run at 2), `STUB_OUT = 1` | `mod.rs:2096-2099`, `2139-2142` | y | n | asymmetric (R2) |
| PIN.2 | Input-pin flank air guards | `GUARD_DX = ±1`, `GUARD_DY = {0,-1}` | `mod.rs:2129-2132` | y | y `[pin-leaf]` | complete: y+1 flank is closed by SUP.1 |
| PIN.3 | Input pin entered flat from due north | - | `mod.rs:5146-5157` | y | y `[north-entry]` | - |
| PIN.4 | Input pin is a leaf | - | `mod.rs:614-618`, `2459` | y | y `[no-through-pin]` | - |
| PIN.5 | I/O port escape lane | `LANE = 2` (z-1, z-2) | `mod.rs:2100-2104` | y | n | - |
| PIN.6 | Approach corridor (soft, reactive) and one-way gate | `CORRIDOR_DZ = -2`, `AGNI_CORRIDOR_MIN = 3 / 1` | `mod.rs:2178-2186`, `5159-5190` | y | n | policy |
| PIN.7 | Pin pitch (library) | `PIN_PITCH = 2` | celllib | n | n | R9 |
| REP.1 | Repeater site: collinear, flat in, flat out | - | `mod.rs:5361`, `5596`, `4011` | y | y `[repeater]` | too narrow (R1) |
| REP.2 | Repeater never on a cell shared with the tree | - | `mod.rs:2418-2430` | y | y `[repeater-crossing]` | not stub-aware (R5) |
| GRID | Routing volume | `y0 = -4`, `routing_layers = 8`, x/z margin 8 | `mod.rs:783-790` | y | y (in-grid) | - |
| READ | Speculation read margin | 1 cell in x/z | `par.rs:14-16` | - | - | must grow with any reach-2 rule (R4) |

### 3.2 ERC (electrical)

| Id | Rule | Parameter | Code | A* | CK | Gap |
|---|---|---|---|---|---|---|
| STR.1 | Strength decays 1 per cell; repeater restores | `MAX_SIGNAL_STRENGTH = 15`, A* regen threshold `<= 4`, post-repeater modelled 14 | `mod.rs:5402-5407`, `5579` | y | n | two models (R7), off by one |
| STR.2 | Sink arrival >= pin minimum | `CellPort::min_strength` (1..5) | `mod.rs:5427-5433`, `4955-4975` | y | **n** | C4 |
| STR.3 | Source drive | `CellPort::drive_strength` (10..15), `PIN_STRENGTH = 14` | `mod.rs:19`, `1944-1954` | y | n | - |
| HOT.1 | No wire on a support that sits on a torch | reach: 2 above torch | `mod.rs:672-680` | y | y | complete for today's cells |
| HOT.2 | No foreign wire under an input lever's support | reach: 2 below lever | `mod.rs:681-698` | y (reactive) | y | - |
| HOT.3 | No foreign wire on any face of a repeater-driven solid | - | not present | - | - | needed only if R1 up-out is adopted |
| DRV.1 | Lever drives only face-adjacent dust; first hop flat | - | `mod.rs:5134-5143` | y | **n** | down-diagonal is live (R8) |
| DIO.1 | Repeater is one-way: other branches cross collinearly or not at all | - | `mod.rs:5438`, `4050` | y (stricter) | y | - |
| DIO.2 | Repeater cells are not seeds | - | `mod.rs:2459-2466` | y | y (index 0 case) | - |
| LOOP.1 | No conduction contact across a repeater within a path | - | `mod.rs:5296-5340`, `3980` | y (phantom sites) | y | C2 |
| LOOP.2 | No contact between a stage and an ancestor stage across branches | - | not present | **n** | **n** | C1 |
| SHAPE.1 | Input-pin dust is a N-S line (electrical reason for PIN.2/3/4) | - | - | via PIN | via PIN | - |
| SHORT | Different nets never conduct (electrical reason for SP.1/2/4) | - | - | via SP | via SP | - |
| OPEN | Every sink is reached from its driver | - | routing result | y | n | covered by LVS below |

---

## 4. Suggested shape for the checker module

A per-path re-implementation of the A* predicates can only find places where A*
disagrees with itself. The gaps above (C1, C2, C4) are places where both sides
share the same blind spot. An extraction-based check does not have that
problem:

1. **Build the block map** exactly as the exporter does (cells, wires,
   repeaters, supports, levers at input ports).
2. **Extract conduction components** over all dust cells with the real
   predicate G1/G2 (cardinal same level; dy=±1 iff the cell above the lower
   dust is not solid; vertical faces). Ignore net ownership.
3. **Add drivers and diodes**: repeater input component -> output component
   (directed, also through a solid per G4/G5); torches and levers as sources
   with their face reach (G7, G8) and strong-power reach.
4. **LVS**: a component containing cells of two nets is a short; a sink pin
   whose component is not reachable from its driver is an open; a directed
   cycle in the per-net stage graph (including a repeater whose input and
   output are in one component) is a latch (LOOP.1 and LOOP.2 together).
5. **ERC strength**: multi-source BFS from drivers inside each component gives
   the true strength at every repeater input (>= 1) and sink pin (>= `min_strength`).
6. **Shape**: for each input pin evaluate G9 and require the N-S line.

Geometric DRC classes that extraction does not cover and that stay as explicit
checks: SUP.1 (vanilla legality, G10 hides it), HR.2, EN.1, PIN.1 reservation
integrity (stub of an unrouted sink still free and unsealed), ownership
consistency (C4), REP.1 with whichever site predicate is in force.

Cost: linear in placed blocks, so it can run unconditionally at the end of a
picorv32 run (C3).

---

## 5. Suggested order of work

1. C3 + C2 one-liners (unconditional final check with the linear bypass test;
   drop `boosted &&`). No routing change, tells us whether C1/C2 instances
   already exist in picorv32 routes.
2. R2 knob and R3 (drop y-1 claims) as route-bench A/B runs; both are small diffs.
3. R1 micro-tests, then down-in repeater behind a knob.
4. C1 stage ids (or the extraction checker first, then the A* guard).
5. R4 bridge macro, only if the failure dumps still show own-column walls after 2-3.
