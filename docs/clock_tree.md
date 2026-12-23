# Clock tree (`route.clock_tree`) — status: experimental, default off (see the 2026-12-05 results)

`route.clock_tree: off | htree | fishbone` (keys under `route.tree`: `tile`, `rib`,
`min_sinks`, `reset`, `reset_min_sinks`, `balance`, `gpl_uniform_clock`).
Code: `src/router/ctree.rs`, hook in `src/router/mod.rs` (`route_guarded`,
`route_with_negotiation`), gpl clock model in `src/flow.rs` / `tools/gpl/gpl.py`.

## Design
* Each tree net (clock: >= `min_sinks` sinks on a sequential cell's C pin; reset with
  `tree.reset`) gets 3 private layers above the routing stack (y = top+2+3k); the
  generic router never enters them (`block_above`). The net is built before
  negotiation and frozen (repair never rips it).
* **htree**: pruned H-tree (Bakoglu; MMM recursive bisection, longer axis first, uniform
  leaf depth), one repeater count per depth (gap <= 13 → >= 2 strength at every line
  end) so every root→leaf path has the same repeater count; feeder from the clock
  port via ordinary A* to a straight run into the root; drops by A* from the leaf
  segment; then *balance*: raise unshared drop repeater delays (1→4 rt) up to the
  slowest drop (DME-style post-tuning). gpl's placement STA uses a uniform clock.
* **fishbone**: trunk from the port side, ribs every `rib` blocks; arrival grows
  monotonically with distance (≈ the old routed clock, which the placer's
  distance model already exploits as useful skew), no insertion delay near the port.
* STA / hold / burnout / timing graph all read `net_cell_arrivals`, so the real tree
  arrivals reach the at-speed contract and hold plan with no extra code.
* **Drops** (branch ctree-skew): three passes, all before the hard pass on an otherwise empty
  grid: own leaf seeds; any leaf seed within reach; then a full-state A* (one search state per
  cell, strength and direction, as sink repair's tier 1). The ordinary search keeps one state per
  cell and prunes the only legal descent (9 staircase steps + a flat repeater landing + the 2-deep
  pin stub, strength >= 5 at the C pin). A full-state path whose repeater plan breaks a rule
  (repeater off a straight-flat run: 3 of 568 on picorv32) is taken back and left to sink repair.
  Tree-only counts (`diag.tree_only`, saved placements): SHA-256 195 -> 168 -> **0**, pico_soc
  93 -> 87 -> **0**, pico_sa_rf 151 -> 142 -> **0**. The earlier failures were search pruning, not
  blockage, and sink repair could not recover them only because the generic nets had filled the
  space by then.
* **Useful skew** (`route.tree.skew: true`, `src/sim/skew.rs`): after routing, every clock
  repeater may run at 1..4 rt without moving a block, so the repeater delays are the clock
  schedule. The scheduler builds, from the routed design and the sign-off timing model:
  per launch/capture pair a setup constraint (max path, library gate delays) and a hold constraint
  (min path, 1 rt per gate, margin 16, + H for falling-edge launches); per flop clk->out; per
  capture pin the input paths (in2reg after the input delay, the input delay from the input hold
  bound). For fixed clock high H and period T these are difference constraints on the arrivals
  (Fishburn 1990). The tree is encoded in the same system: x_r = extra delay summed from the port
  to repeater r, a flop's arrival = (repeaters on its path) + x_last, and 0 <= x_r - x_parent <= 3
  per repeater. Feasibility = no negative cycle (queue Bellman-Ford with walk-to-root cycle checks);
  the earliest solution gives each repeater's delay as 1 + x_r - x_parent, exactly. T is
  binary-searched for every H from the macro/pulse minimum up to the planned high + 64. The model
  equals the sign-off STA to the rt on every run (e.g. SERV 303 = 303, pico_soc 309 = 309) and
  takes 0.2-1.1 s. Pulsed latches: hold of a flop capture pin may be short by up to
  PULSE_PAD_MAX - PAD_TARGET (the in-cell pads fix it after). Delays only go up: the tree's own
  arrivals are the floor. The log prints two bounds: unlimited delay per repeater, and no floor
  at all (Fishburn's bound).
* **Insertion delay** (`route.tree.clock_port: mid`, `route.tree.gap`): the clock pad moves to the
  middle of the north edge (swapping with the port bit there; a pad position, port timing
  unchanged) so the feeder runs half the die height, not half the perimeter, and the tree's
  repeater gap goes 13 -> 14 (the full-state drop pass absorbs the weaker leaf cells). SHA-256
  tree arrival 329 -> 307 (gap 14) -> **234 rt** (+ mid port); pico_soc 317 -> 294 -> 222.
  Zero skew cannot go lower than (farthest sink from the pad) / 14-16: the H-tree is already
  within ~10% of that bound, so the I/O cost of an H-tree is physics, not construction.
  The first split's axis is now chosen by the shorter source -> leaf path (feeder + longest
  segment per depth), not always the longer die axis: on the near-square pico_soc die the feeder
  had run down the west side to the root's row (x 25, 2000 blocks); split along x instead, it
  drops straight from the mid pad: tree arrival **361 -> 222 rt**.
* **Port clock** (`signoff.port_clock: tree`, default `pad`): the I/O interface is timed against
  the clock as it reaches the design, not against the lever. The I/O frame lags the lever by
  L = the earliest clock arrival at any sink of the clock net (`StaReport::port_lead`); inputs
  are applied at max(hold plan, L + 2) rt after each lever rise and outputs are sampled at
  P + L - 1, i.e. after the lever's next rise but before any sink has seen it (every sink's
  arrival >= L, every output change after the edge is later still, so the sample sees the
  previous cycle's outputs). STA: clk2out and in2out pay `- L`; in2reg + apply and apply + 2
  <= P are unchanged; the every-pin period is `settle + 2 - L`. The skew model gets a node P
  for the frame (0 <= P <= every element's arrival, A >= P + 2; clk2out and in2out relative to
  P). Both harnesses (vectors: `sim-mc-lockstep`; CPU bus: `McCpuPort::sample_time`) sample at
  the shifted instant in the MCHPRS at-speed and every-pin runs, so the check is physical, not
  a re-labelling. This is a source-synchronous interface (the environment receives the clock
  the design uses, as with a forwarded clock or a deskew PLL/DLL on a real chip); the insertion
  delay is not removed, it moves to the port latency, which every run prints (`PORT clock:` line,
  metric `port_lead`). It changes the contract of docs/signoff.md section 1 ("ports compared 1 rt
  before the edge") for runs that set it, so it stays opt-in until the user approves it.
* **Hold relax**: a hold constraint the routed delays already break (pulsed-latch launch into a
  macro capture pin, which has no in-cell pad) made every schedule infeasible ("no feasible
  schedule"); it is now held at its current slack (never worse; hold sign-off still reports it).

## Sources
* H. B. Bakoglu, *Circuits, Interconnections and Packaging for VLSI*, 1990 (H-tree).
* M. Jackson, A. Srinivasan, E. Kuh, "Clock routing for high-performance ICs", DAC 1990 (MMM).
* T.-H. Chao et al., "Zero skew clock routing with minimum wirelength", IEEE TCAS-II 1992 (DME);
  J. Cong, A. Kahng, C.-K. Koh, C.-W. A. Tsao, "Bounded-skew clock and Steiner routing", ACM TODAES 1998.
* K. Han, A. B. Kahng, J. Li, "Optimal generalized H-tree topology and buffering for
  high-performance and low-power clock distribution", IEEE TCAD 2020 (TritonCTS 2.0 GH-tree);
  OpenROAD `src/cts/README.md`.
* J. P. Fishburn, "Clock skew optimization", IEEE Trans. Computers 1990 (useful skew, LP over
  setup/hold difference constraints).
* R. B. Deokar, S. S. Sapatnekar, "A graph-theoretic approach to clock skew optimization",
  ISCAS 1994 (the same constraints as a constraint graph / Bellman-Ford).
* B. V. Cherkassky, A. V. Goldberg, "Negative-cycle detection algorithms", Math. Programming 1999
  (walk-to-root cycle detection inside Bellman-Ford).
* OpenROAD TritonCTS / `repair_timing` documentation (latency balancing, useful skew as delay
  insertion on clock branches after routing).

## Results: one placement rule for the H-tree (full flow, 2026-12-06; logs `tmp/sk/runs/<run>.log`)
**pico_soc HPWL blow-up, root cause.** gpl's placement STA, not the tree. Under `ht`/`htp`, gpl
either times every flop with a uniform clock or uses the port model with the clock pad moved to
the middle of the north edge (`clock_port: mid`). In both cases every input-port arc (applied at
`IN_RT` 115 rt from the port row) looks long against the flop's clock. resetn fans out to ~1600
flops, so 3000+ arcs become critical and the timing loss pulls the cells apart. Under `off`, inputs
and clock both come from the port-row corner, and the distance model cancels them. Standalone gpl
on pico_soc (`tmp/sk/gx/*.log`):

| gpl run | HPWL |
|---|---|
| H-tree problem, uniform clock | 2.20-2.29 M |
| same, `--in-rt 20` / `0` | 2.41 M / 1.54 M |
| H-tree problem, port model with the mid clock pad | 3.25 M |
| H-tree problem, timing off | 0.87 M |
| `off` problem, port model | 0.98 M |

Timing weight 0 in the full flow gives 539 rt on s1 and fails s2 (1 drop). Weight 2 gives 488 / 444.

**Rule (`V`).** Set `route.tree.clock_port: row` and `route.tree.gpl_uniform_clock: false`. gpl then
places exactly the `off` problem (clock from the port-row corner, distance model). The H-tree is
built from the row-side root, and the useful-skew schedule supplies the skew the placement assumed.
pico_soc HPWL is 0.998 M / 1.09 M, the same as `off`.

**Apply floor in the I/O frame.** With V, pico_soc was bound by "inputs change at `apply`, before
the next edge": 302 rt, against a Fishburn bound of 283 / 275. Under `signoff.port_clock: tree` the
inputs are applied in the I/O frame. Two fixes, both active only when `port_lead` > 0:
- The floor is `apply + 2 - port_lead` in STA, in the skew model (node P) and in both harnesses
  (`McCpuPort::new` takes `port_lead`; commit 751bce7).
- `in2reg` keeps its true, possibly negative, value instead of being floored at 0. The 0 floor
  alone set `raw = apply` (b20 below).

Results, `htp` + rule V, sign-off period in rt. Every cell meets the full bar unless marked. L = port
latency (earliest clock arrival).
- Run prefixes: `V_htp_*` (binary b16 = 5d30a0a), `Q_htp_*` (b20, re-signed on the same V/Y
  placements with `place.init`). The `off` and earlier-`htp` columns are the 2026-12-05 table below.
- pico_soc used the `Y_htp_psoc_*` placements: the same rule, new gpl runs. b19 gave 333 / 332.
- picorv32+macro, SHA-256 and pico_tdma8n_rf are not apply-bound, so b20 cannot change them.

| design | off s1 / s2 | earlier htp (mid port, uniform) | **htp + V** s1 / s2 | L |
|---|---|---|---|---|
| SERV | 358 / FAIL | 252 / 264 | **240** (V 244) / FAIL (2 signal nets; off FAILs this seed too) | 204 |
| picorv32+macro | 404 / 391 | 411 / 371 | **371 / 354** | 199-201 |
| pico_soc | 479 / 402 | 543 / FAIL | **315 / 302** (V 335 / 334) | 292 |
| pico_sa_rf | 383 / 465 | 381 / 371 | **293 / 357** (V 382 / 383) | 334-335 |
| SHA-256 | 528 / FAIL | 387 / 372 | **372 / 401** | 306 |
| pico_tdma8n_rf | 514 / 579 | 460 / 474 | **438 / 505** | 344-347 |

Verdict: one rule covers all six designs. htp + V beats `off` on every seed where `off` passes
(-6% to -37%). On SHA-256 s2 and SERV s2 `off` fails; SERV s2 fails under V as well (2 signal nets
after repair, not the tree). Against the earlier htp settings, V wins 9 of 12 seeds and loses SERV s2
(FAIL vs 264), SHA-256 s2 (401 vs 372) and tdma s2 (505 vs 474). The price is the port latency L = 200-347 rt.

### The three seed-2 regressions under V, and two placement rules tried (2026-12-08)
New diagnostics on the `SKEW Fishburn` line split the useful-skew bound:
- the bound without the I/O constraints;
- the bound without element-to-element hold;
- setup cycles only (independent of skew and I/O);
- the I/O frame capped by output hold only. This one is a diagnostic only: the frame stays at
  "P <= every element's arrival". A looser cap would change the I/O contract.

Root causes (runs `D_*` on the V placements, `DG_*` on the earlier-htp placements, same binary):
- **pico_tdma8n_rf s2: placement.** The setup-cycles-only bound is 459 under V against 430 on the
  earlier placement. The V bound is 459 in every variant, so neither I/O nor hold costs anything:
  the longest register cycle is simply longer.
- **SHA-256 s2: placement + I/O.** Setup cycles only: 337 (V) vs 314. The full bound is 364:
  dropping either the I/O constraints or the element hold gives 337, so a cycle through both costs
  the other 27 rt.
- **SERV s2: routing, not the tree.** The tree routes all 1336 sinks, but 40 signal nets fail the
  hard pass, mostly long nets (half-perimeter ~500-900 blocks) with output-port sinks; repair
  leaves 2. Tree off fails the same seed (3 nets).
- **Mechanism:** under V, gpl's port clock model gives paths from flops near the port to far flops
  skew slack that does not exist once the skew schedule is free. Register cycles stay long, and
  skew cannot shorten a cycle. The uniform model times cycles correctly but spreads pico_soc
  through the I/O arcs (see above).

Two placement rules on htp + `clock_port: row`, both with gpl's uniform clock:
- **U** (`route.tree.gpl_io_timing: false`, gpl `--io-untimed`): register paths only, I/O untimed.
- **M** (`route.tree.gpl_io_slack: 200`, gpl `--in-rt=-198`): I/O timed, inputs 198 rt before the
  flops' clock. S = 200 is the smallest of 2 / -100 / -200 at which standalone gpl on pico_soc stays
  near `off`'s HPWL (2.23 M / 1.42 M / 1.09 M); it matches the clock spans under V (150-250 rt).

Sign-off period, rt. Every number meets the full bar unless marked. The bound is the useful-skew
Fishburn bound.

| run | V | U | M |
|---|---|---|---|
| SHA-256 s2 | 401 (bound 364) | 745 (bound 677: I/O; setup cycles 353) | 581 (bound 528: in2out; setup cycles 353) |
| pico_tdma8n_rf s2 | 505 (459) | FAIL (1 net) | **439** (399) |
| SERV s2 | FAIL (2 nets) | **224** (203) | **226** (205) |
| pico_soc s1 | **315** (b20) | 431 (bound 282, tree range binds at 391) | 454 (bound 292, tree 412) |
| pico_soc s2 | **302** (b20) | - | 397 (bound 293, tree 360) |

Verdict: neither U nor M beats or matches V on all five, so V stays the opt-in rule. Both keys
default to the old behaviour and stay in for experiments. U and M fix SERV s2's routing and M fixes
tdma s2. Both lose on SHA-256 s2: once the I/O is untimed or given slack in placement, its I/O paths
(U) or input -> output paths (M) bind. Both lose on pico_soc: the bound moves to 282-293, but the
tree's repeater range (1-4 rt per repeater) cannot reach it. A rule that wins everywhere would need
gpl to see the skew schedule's actual freedom (cycle delay plus I/O), which no fixed clock model
gives. Open.

## Results: useful-skew H-tree (full flow, 2026-12-05; logs `tmp/sk/runs/<run>.log`, `python tmp/sk/table.py <runs>`)
Branch ctree-skew. `ht` = htree + `route.tree.skew` + `gap 14` + `clock_port mid` (I/O timed at the lever,
runs `F_ht_*`), `htp` = the same + `signoff.port_clock: tree` (runs `G_htp_*`), `off` = tree off (runs
`F_off_*`, same code path). Sign-off period (raw STA x 1.10) in rt; every cell has the full bar (0 failed
nets, 0 HARD, 0 router violations, 0 hold violations, lockstep / at-speed state clean, CHECK PASS,
0 burnouts) unless marked. L = port latency (earliest clock arrival).

| design | off s1 / s2 | ht s1 / s2 | **htp** s1 / s2 | htp every-pin | L |
|---|---|---|---|---|---|
| SERV | 358 / FAIL (3 nets unrouted) | 259 / 269 | **252 / 264** | 259 / 264 | 153 |
| picorv32+macro | 404 / 391 | 459 / 481 | **411 / 371** | 436 / 460 | 139 / 143 |
| pico_soc | 479 / 402 | FAIL (9 / 5 nets) | 543 / FAIL (4 nets); with `place.timing_weight: 2`: **488 / 444** | 666 / -; 558 / 535 | 220 / 210 |
| pico_sa_rf | 383 / 465 | 405 / 483 | **381 / 371** | 483 / 595 | 242 / 249 |
| SHA-256 | 528 / FAIL (2 burnouts) | 522 / 547 | **387 / 372** | 429 / 455 | 233 |
| pico_tdma8n_rf | 514 / 579 | 447 / FAIL (1 net) | **460 / 474** | 460 / 514 | 260 |

Other configurations (seed 1): pulsed latches (`synthesis.dff: pulse`) SERV htp **229 rt, full bar**
(ht 258, off FAIL); picorv32+macro htp 338 rt, at-speed and every-pin PASS but FAIL on hold: 27 pairs into
one macro capture pin (RA1/WD, a 1-gate path from flops on the same leaf, slack -17; macro pins get no
in-cell pad and the launching flops share the whole tree path with the macro, so the schedule cannot open
17 rt between them; ht had the same 33 pairs). rombank32b `place.macro_place: sa`: off 380, ht 395,
**htp 278** (full bar).

Findings: (1) with the I/O frame on the tree's clock the H-tree wins on period on 5 of 6 designs
(SERV -30%, SHA-256 -27%, pico_tdma8n_rf -10 / -18%, pico_sa_rf -1 / -20%, picorv32+macro +2 / -5%),
and the every-pin period drops by 20-45%; (2) the schedule is now bounded by the tree's capacity, not by
the I/O ("tree capacity unlimited" = Fishburn bound on every htp run; picorv32 373 vs 336, SERV 229 = 229):
3 rt per repeater on the unshared drop / leaf repeaters; (3) the price is the port latency L = 139-260 rt
(the zero-skew insertion delay, reported, not hidden); (4) pico_soc: the H-tree now routes (feeder axis fix: arrival 361 -> 222) but the htree-mode gpl
placement is the problem, not the tree: its HPWL is 2.1-2.5 M against 1.0-1.1 M for `off` (both with the
uniform clock model and with `gpl_uniform_clock: false` / `clock_port: row`), the routed wire is 3.3 M against
1.8-1.9 M, and the same placement routed with the tree **off** fails too (4 nets after 8576 s,
`X_htpos_off_psoc_s1`). gpl's timing loss (default weight 8) blows up on this design under the htree
settings (3000+ critical arcs against ~500); weight 2 gives HPWL 1.34 M and 488 / 444 rt (off 479 / 402):
still 2-10% behind. Row port (`R_htp_psoc_*`): 510 / 510.
Drops: every H-tree clock now routes on all six designs (pico_soc, SHA-256, pico_sa_rf included); a few
drops (0-5 per design) still fall to sink repair, which recovered all but one on picorv32 with
`gpl_uniform_clock: false` (`U_htp_pico_s1`, 1 net unrouted). Two extra drop passes (full-state from one
seed at a time; rip-up of up to 6 nearby drops) recovered none of those on that placement and were taken out.

Open: (a) `signoff.port_clock: tree` changes the I/O contract (docs/signoff.md section 1) and needs the
user's approval before any default changes; (b) tree capacity: more delay range on unshared branches
(extra drop repeaters) is worth up to the "unlimited" bound (picorv32 373 -> 336); (c) hold into macro
capture pins under pulsed latches needs a data-path pad (`signoff.hold_pad`, docs/hold_pad.md, is one
for falling-launch flops; not run under pulsed latches yet); (d) gpl's timing weight under htree on pico_soc
(solved 2026-12-06: placement rule V above).
Defaults unchanged: `route.clock_tree: off`, `signoff.port_clock: pad`.

## Results (full flow, 2026-12-04; logs `tmp/ct/runs/<run>.log`, `python tmp/ct/table.py <runs>`)
old = agni-base (8722ec8), htree = agni-ct2/ct3, fishbone = agni-ct3. Period in rt; "bar" = full bar.

| design | old s1 / s2 | htree s1 / s2 | fishbone s1 / s2 |
|---|---|---|---|
| SERV | 330 / 368 (arr 0..211, high 50) | 327 / 332 (arr 204..210, high 10) | 301 / 349 (arr 4..213, high 31) |
| picorv32+macro | 412 / 400 (arr 2..222, high 68) | 534 / 539 (arr 200..240, clk2out 430) | 412 / 393 |
| pico_soc | 469 / 399 | not run | s1 FAIL: clock net unrouted |
| pico_sa_rf | 406 / 444 | not run | FAIL / FAIL: clock net unrouted |
| SHA-256 | 542 / 515 | s1 aborted (insertion 329 rt) | s1 FAIL: clock net unrouted |
| pico_tdma8n_rf | 527 / 621 | not run | not run |
| rombank16 sa | 217 (high 29) | 215 (high 20) | 222 |
| rombank32b sa | 412 (r2r 335, high 39) | 479 (r2r 278, high 22, apply 201) | FAIL |

Pulsed latches (`synthesis.dff: pulse`, seed 1): SERV old FAIL (1873 hold pairs after pad, worst -27,
at-speed wrong), fishbone FAIL (457 pairs, -8), **htree full bar, 325 rt, 0 violating pairs**;
picorv32+macro old FAIL (383 pairs, -43), fishbone FAIL, htree FAIL (30 pairs at 1 flop, -16, macro capture).

Findings: (1) zero skew works (spread <= 7 rt) and makes hold trivial; (2) the H-tree's ~200 rt
insertion delay lands on in2reg apply delay and clk2out (ports are timed against the clock *port*),
and the zero-skew tree throws away the useful skew the placement relied on (picorv32 reg2reg +50);
(3) 5-16% of drops (tree layer -> y=0 pin, strength 5) fail sequential A*; sink repair fixes them on
SERV/picorv32 but not on the 1.6k-1.8k-flop designs. Default stays off.
