# Macro placement: lessons from the Partcl challenge, and what we built

Branch `macro-placer` (from master b7c5807, 2026-12-03). The ask: "for macro placement, use
lessons from partcl challenges". Section 1 is the research, section 2 what transfers, section 3
the design, section 4 the benchmark, section 5 open issues.

## 1. Research

### 1.1 The Partcl challenges

Partcl ("par.tcl", Y Combinator Spring 2025) builds a GPU EDA toolchain (Boson: synthesis,
placement, CTS, STA). Their speed claims are their own; nothing independent was found.
<https://www.ycombinator.com/companies/partcl>

**Partcl x HRT Macro Placement Challenge 2026** (with Hudson River Trading),
<https://github.com/partcleda/macro-place-challenge-2026>:
- Task: place the hard macros of the 17 IBM ICCAD04 benchmarks (ibm01: 246 hard macros, 7,269
  nets) with zero macro overlap. Orientations N/FN/FS/S only, no 90-degree turns. 1 hour per
  benchmark on a 16-core EPYC + RTX 6000 Ada, no commercial placers, winners open-source.
- Tier 1 score: the TILOS proxy cost, 1.0 x wirelength + 0.5 x density + 0.5 x congestion
  (TILOS evaluator unchanged). Tier 2: the top 7 through OpenROAD on NG45 designs (ariane,
  mempool_tile, nvdla, hidden ones) on WNS/TNS/area against SA and RePlAce baselines.
- Deadline 21 May 2026; 223 registrations, 132 eligible submissions. Prizes $20k / $5k / $4k
  Innovation.
- The README ranks by proxy cost and says "optimizing proxy objectives alone is not sufficient
  to produce production-ready macro placements". It publishes no Tier 2 numbers; whether the
  Grand Prize (timing-gated) was awarded is not stated. (Not verified: a LinkedIn post we could
  not open.)
- Leaderboard, average proxy (lower is better): Archgen 0.9507, AbuPlace 0.9522, JaneRT
  0.9694, Shoom 0.9842, Klein-4 0.9846, ArzunPD 1.0507 (Innovation Award); baselines RePlAce
  1.4578, SA 2.1251, greedy rows 2.2109.

What the top entries did (from their repositories):
- **Archgen** <https://github.com/archgen-ai/Macro-Placement-challenge-2026>: several legal
  starting points ("basins") scored on the exact proxy; an analytical lane (route-aware Xplace,
  per-design density/routing settings) and an evolutionary lane; legalization by GPU overlap
  checks, push-apart and a candidate-search fallback; then coordinate descent in
  congestion-weighted order, a move kept only if the exact score improves.
- **AbuPlace** <https://github.com/rishivg/AbuPlace>: Xplace global placement, Adam on a smooth
  surrogate, spiral legalizer, batched GPU polish with "basin jumps"; the evaluator ported to C
  with apply/revert incremental scoring (0.5-2 ms per probe instead of 5-15 ms); best of 3
  congestion settings. ibm01: SA 1.317, RePlAce 0.998, AbuPlace 0.763.
- **ArzunPD / macro-weave** <https://github.com/akumarc11/macro-weave>: analytical GP (or a
  24-run Xplace sweep with inflated macros), Jacobi then Gauss-Seidel push-apart legalization
  with a greedy fallback, 128-replica parallel tempering SA, large-neighbourhood search with a
  bandit choosing which macro group to tear up, and a final exact-score polish that reverts any
  clamp creating an overlap.

**Partcl ML-systems intern challenge** <https://github.com/partcleda/intern_challenge>: cells
and macros on random netlists, ranked by overlap then wirelength; entries differ in loss
schedules. Little for macro placement. No other Partcl challenge was found.

### 1.2 Related work

- **TILOS MacroPlacement**, "Assessment of Reinforcement Learning for Macro Placement" (ISPD
  2023), <https://github.com/TILOS-AI-Institute/MacroPlacement>, proxy cost
  <https://tilos-ai-institute.github.io/MacroPlacement/Docs/ProxyCost/>: on ICCAD04 simulated
  annealing beats Circuit Training on proxy cost in 17/17 designs and RePlAce beats CT too; the
  proxy correlates poorly with routed results.
- **ChiPBench** (NeurIPS 2025 datasets track) <https://arxiv.org/abs/2407.15026>: macro-only
  HPWL correlates weakly with final wirelength and timing; full HPWL (macros and cells)
  correlates with routed wirelength.
- **MLCAD 2023 FPGA macro placement contest**
  <https://github.com/TILOS-AI-Institute/MLCAD-2023-FPGA-Macro-Placement-Contest>; ICCAD CAD
  contest "3D placement with macros" 2023/2024 (<https://www.iccad-contest.org/2025/History.html>).
  Winners' methods not read.
- From memory, not re-checked this round: DREAMPlace mixed-size flow (macros and cells placed
  together, macro legalization, then cells re-placed around fixed macros; DREAMPlace 4.0
  timing net weights), RePlAce, RTL-MP / Hier-RTLMP in OpenROAD (dataflow/hierarchy clusters,
  SA over cluster shapes and positions, macro arrays), AutoDMP (Bayesian optimisation over
  DREAMPlace parameters), WireMask-BBO (simple black-box search beats RL placers).

## 2. Lessons, and what transfers to agni

| lesson (source) | our setting | used? |
|---|---|---|
| Analytical placement first, then legalize, then an exact-scored local search (every top Partcl entry; SA beats RL, TILOS) | gpl is already an ePlace-style analytical placer; the macro step after it was greedy | **yes**: legalize + SA in gpl |
| Fix the macros, then re-place the cells around them (DREAMPlace / RePlAce mixed-size; CT lost 7-10% wire without a good start) | the Rust legalizer moved a macro after gpl and the cells never followed | **yes**: 300 gpl iterations with macros pinned |
| Score on the real objective, not a proxy (Partcl README, TILOS, ChiPBench) | our objective is HPWL + timing (period), die secondary | SA cost = HPWL of macro nets + timing_w x criticality-weighted arc length (gpl's own STA weights); results judged on routed wire and the MCHPRS period |
| Model the blockage exactly | a tier macro blocks only its two riser strips; std cells may sit over the body | already so in gpl density; legality is the footprint rule of `abacus_legalize`, mirrored exactly in gpl so Rust never moves a macro |
| Inflate macros / keep a gap during GP so legalization barely moves them (ArzunPD, Partcl README) | gpl already pushes footprints apart with 2 spacings in x, spacing + 1 row in z | kept |
| Incremental scoring (AbuPlace) | macro moves only change the nets / arcs at that macro | yes, per-macro net and arc lists |
| Several candidates, keep the best (AbuPlace, AutoDMP) | GPU gpl is not reproducible anyway; the SA keeps its best state | partly (best state of one SA run) |
| Orientation flips N/FN/FS/S (Partcl rules) | our riser strips are fixed: inputs north, outputs south; a flip needs a mirrored generator and a new MCHPRS proof | no (open) |
| Hierarchy/dataflow grouping for tens of macros (Hier-RTLMP) | the SA cost already pulls each ROM to the cells it feeds; no explicit groups | implicit only |
| RL / learned placers | lose to SA (TILOS) | no |

## 3. What we built

Today's flow before this branch: gpl places macros and cells together (tier macros only put
density on their riser strips) and, with two or more macros, pushes overlapping footprints apart
after every step; Rust's `abacus_legalize` then fixes the macros largest first at their gpl
targets and moves any that still meet another to the nearest free slot, and the standard cells
are legalized around them. Two weaknesses: the greedy move happens after gpl, so the cells that
talk to a moved macro never follow it; and the push-apart is a projection, not an optimisation,
so with tens of macros in a crowded die it leaves many overlaps for the greedy step (rombank32b:
13 of 32 macros moved, up to 453 blocks).

**gpl `--macro-place sa` (opt-in; the default stays `push`, the old behaviour; see 5.0)**, `tools/gpl/macro.py`, active
only with two or more macros, all tier macros (0-1 macro and edge macros: unchanged code path):
1. When gpl has converged (overflow below target for 5 checks), or at the iteration limit:
   **legalize** the macros with exactly the Rust rules (integer x in [sx, W - w - sx], z on a
   standard-cell row r x pitch with r >= 1, footprints one spacing apart). Greedy from three
   orders (largest first, west first, north first), each macro at its gpl spot if clear, else
   the free candidate slot (x at the target, abutting a placed macro, or a die edge; any row)
   with the least squared displacement; the order with the least total displacement wins. If no
   order fits, a shelf packing (deepest first, left to right).
2. **Anneal** over legal states (shift with a shrinking radius, swap two macros, jump anywhere;
   an illegal proposal is rejected; 800 moves per macro, at least 4000; best state kept). Cost
   with the standard cells held at their gpl positions: HPWL of every net with a macro pin +
   `timing_w` x sum over timing arcs with a macro end of criticality x Manhattan length (the
   weights of gpl's own placement STA, the same term gpl's timing loss uses). Incremental per
   macro (its nets and arcs only). 1-3 s for 32 macros.
3. **Pin** the macros there and run 300 more gpl iterations (`--macro-refine-it`), so the
   standard cells re-spread around the new riser strips and follow their macros (the DREAMPlace /
   RePlAce mixed-size order: macro legalization, then cell placement with fixed macros).
4. The output positions are already legal, so `abacus_legalize` keeps every macro where gpl put
   it (no "moved from" lines). The Rust greedy slot search stays as the safety net (rescaled
   small designs, `push`, edge macros).

**gpl `--macro-place pack`** (2026-12-23, opt-in; `place.macro_place: pack`,
`tools/gpl/pack.py`, docs/routing_3d.md section 5.9): step 1 by macro packing instead of the
greedy orders (every pair of macros keeps the relation gpl gave it where the die allows, one
plane of the stack at a time), no anneal, then step 3. `sa` uses the same packing for its step
1 when macros are inside the stack (its greedy legalizer knows one plane only). Rust's
legalizer leaves legal macros where they are under every `place.macro_legal`, so gpl's macros stay
put; its own packing (`pack` / `auto`, `src/placer/macro_pack.rs`) is the same algorithm.

**`AGNI_MACRO_PACK=f`** (Rust, `placer/mod.rs`): the multi-macro die floor is the padded macro
footprints / f (default 0.5, unchanged). With the new legalizer a macro-bound die can be packed
tighter; see section 4.

**`--macro-hold-w w`** (default 0, off): an optional clock-skew term in the SA cost; see 4.3.

## 4. Benchmark

Designs (`examples/rom/flow.sh`, 2 gpl seeds each; `_rf` with `AGNI_MEM_MACRO=1`):

| design | macros | cells | macro footprints / die |
|---|---|---|---|
| rom2 | 2 ROMs | 118 | (small-design path, die rescaled) |
| pico_soc_rf | RF + ROM 256x32 | 5,673 | 0.14 |
| pico_sa_rf | RF + 5 ROMs | 15,763 | 0.06 |
| **rombank16** (new) | 16 ROMs, 3 shapes | 1,600 | 0.29 |
| **rombank32** (new) | 32 ROMs, 3 shapes | 3,233 | 0.29 |
| **rombank32b** (new) | 32 ROMs (64-128 words), 3 shapes | 3,448 | 0.50 (die set by the macro floor) |

`examples/rom/gen_rombank.py NL [big]` writes the rombank designs: NL lanes, each four ROMs
(a, b 16x16, c 32x16, d 16x8; `big`: 64/64/128/64 words) feeding an adder datapath whose
accumulator feeds the ROM addresses of its own lane and, through a ring, the next lane.
`run.sh rombank16|rombank32|rombank32b` synthesizes them (vectors from the RTL, gate netlist equal).

Old = `--macro-place push` (master's gpl, the default), new = `GPL_ARGS="--macro-place sa"`. Both with the same Rust binary
(the only Rust change, `AGNI_MACRO_PACK`, is env-gated). Every run below: 0 failed nets,
0 HARD DRC, 0 router violations, 0 hold violations, lockstep clean, CHECK PASS in MCHPRS (rom2 runs
the small-design flow without the DRC deck). Logs: `tmp/mp/{old,new,...}/s{1,2}/` (gitignored);
table: `python tools/gpl/macro_metrics.py <logs>`.

`moved` = macros the Rust legalizer had to move; `disp` = sum / max Manhattan distance from gpl's
output to the fixed macro position (the legalizer's displacement). Wire = routed wire blocks.
Period = the MCHPRS run period (rt), high = the hold-planned clock high time inside it.

| design | seed | gpl HPWL old -> new | wire old -> new | moved / disp old -> new | period (high) old -> new | wall s old -> new |
|---|---|---|---|---|---|---|
| rom2 | s1 | 14,878 -> 14,583 | 17,594 -> 16,542 (-6%) | 2, 53/29 -> 1, 24/21 | 168 (29) -> 145 (20) | (contended) -> 59 |
| rom2 | s2 | 14,900 -> 15,389 | 17,038 -> 17,317 (+2%) | 1, 43/26 -> 1, 24/21 | 152 (21) -> 155 (20) | 41 -> 27 |
| pico_soc_rf | s1 | 543,805 -> 541,695 | 817,886 -> 820,892 (+0.4%) | 0, 33/23 -> 0, 0/0 | 614 (123) -> 610 (116) | 378 -> 476 |
| pico_soc_rf | s2 | 555,522 -> 554,412 | 838,665 -> 844,640 (+0.7%) | 0, 13/7 -> 0, 0/0 | 635 (124) -> 618 (112) | 440 -> 477 |
| pico_sa_rf | s1 | 1,356,648 -> 1,352,682 | 1,986,718 -> 1,993,504 (+0.3%) | 0, 50/26 -> 0, 0/0 | 849 (126) -> 827 (109) | 627 -> 841 |
| pico_sa_rf | s2 | 1,466,870 -> 1,456,803 | 2,123,991 -> 2,112,396 (-0.5%) | 0, 42/13 -> 0, 0/0 | 862 (117) -> 926 (143) | 985 -> 997 |
| rombank16 | s1 | 168,860 -> 152,051 | 233,717 -> 216,638 (-7%) | 0, 197/26 -> 0, 0/0 | 331 (31) -> 357 (43) | 123 -> 116 |
| rombank16 | s2 | 167,071 -> 163,348 | 230,035 -> 224,937 (-2%) | 0, 163/34 -> 0, 0/0 | 322 (26) -> 353 (44) | 143 -> 112 |
| rombank32 | s1 | 413,399 -> 393,927 | 565,857 -> 548,148 (-3%) | 1, 339/59 -> 0, 0/0 | 434 (33) -> 457 (39) | 198 -> 264 |
| rombank32 | s2 | 428,752 -> 377,083 | 569,714 -> 518,232 (-9%) | 0, 318/26 -> 0, 0/0 | 440 (41) -> 449 (53) | 219 -> 260 |
| rombank32b | s1 | 609,844 -> 538,959 | 785,425 -> 687,516 (-12%) | 13, 2050/453 -> 0, 0/0 | 563 (60) -> 569 (65) | 409 -> 436 |
| rombank32b | s2 | 593,580 -> 496,329 | 775,993 -> 647,646 (-17%) | 14, 2646/574 -> 0, 0/0 | 586 (57) -> 578 (85) | 524 -> 366 |
| rombank32b pack 0.7 | s1 | 554,184 -> 531,666 | 773,747 -> 691,583 (-11%) | 24, 6438/1554 -> 0, 0/0 | 501 (49) -> 524 (74) | 503 -> 459 |
| rombank32b pack 0.7 | s2 | 566,203 -> 479,291 | 779,684 -> 639,598 (-18%) | 16, 5129/697 -> 0, 0/0 | 540 (74) -> 489 (65) | 581 -> 410 |

Die: unchanged by the gpl change (1168², 832x816, 1632x1616, ...). rombank32b with
`AGNI_MACRO_PACK=0.7`: 1376x1376 instead of 1632x1616 (-28% area); both flows legalized it without
growing the die, the old one by moving 16-24 of the 32 macros by up to 1554 blocks.
Runtimes are wall times on a shared machine (6-9 jobs at once); gpl itself is 4-9 s old, 12-18 s
new (SA 0.5-3 s, plus 300 iterations).

### 4.1 What the numbers say

- **Wirelength**: new is better wherever the macros matter: rombank16/32/32b routed wire -2% to
  -18% on every seed (mean about -9%), gpl HPWL -2% to -16%. On the CPU SoCs (macros 6-14% of the
  die, a few hundred macro nets among 6-16k) the change is within +-0.7%: the SA finds nothing to
  gain (cost -0.1% to -0.6%) and the legalizer had nothing to fix.
- **Legality**: new never needs the Rust legalizer to move a macro on large designs (0 moves on
  all 18 large-design runs; old: 13-24 moves on the macro-bound rombank32b). rom2 still has one move
  because the small-design flow rescales gpl's die (open issue 5.1).
- **Die**: the new legalizer finds legal slots at higher packing: gpl-only on rombank32b, packing
  0.6 and 0.7 legalize by greedy, 0.8 needs the shelf fallback (and then SA brings the cost down
  32%). The Rust greedy also coped at 0.7 but with large moves. `AGNI_MACRO_PACK=0.7` cut the
  rombank32b period from 563-586 to 489-540 rt on both flows: a smaller die is the bigger timing
  lever for macro-bound designs. Not made the default (one design; a fork, see 5).
- **Period**: no consistent gain. reg2reg is unchanged or slightly better, but the hold-planned
  clock high time grows on the ROM-bank designs (rombank16 26-31 -> 43-44 rt, +8-10% period on
  both seeds; rombank32 +2-5%). Worst hold pairs after the SA are ROM -> flop paths whose ROM sits
  close to the clock root while the flop it feeds is far (rombank32b p7 s1: ROM clock 57 rt, flop
  141 rt, 6-gate path): moving a ROM next to its datapath shortens the data path but not the
  clock skew. The CPU SoCs are mixed within seed noise (pico_sa s1 -22 rt, s2 +64 rt; pico_soc
  -4/-17 rt).

### 4.2 Ablation (rombank32b, pack 0.7)

Legalize only, no SA (`--macro-sa-moves 1`), then the 300 pinned iterations, against the full flow:

| seed | wire, legalize only -> + SA | period (high), legalize only -> + SA |
|---|---|---|
| s1 | 747,671 -> 691,583 (-7.5%) | 509 (49) -> 524 (74) |
| s2 | 922,088 -> 639,598 (-31%) | 585 (74) -> 489 (65) |

The SA is what buys the wirelength (on s2 the greedy legalization alone, 0.7 packing, is far worse
than master's flow). The high time moves both ways, so it is not caused by the SA alone; the
rombank16 pattern (4.1) is the clearest sign that macro moves affect hold through the clock tree.

### 4.3 Clock-skew term (`--macro-hold-w`)

For each macro, the flops within 6 combinational levels downstream and upstream; gpl's clock
arrival model (Manhattan distance from the clock port / 13.5); cost = w x 13.5 x the worst skew
beyond 16 rt (macro clock earlier than a downstream flop, or later than an upstream one). w = 5:

| design | seed | period (high), SA | period (high), SA + skew term |
|---|---|---|---|
| rombank16 | s1 | 357 (43) | 340 (32) |
| rombank16 | s2 | 353 (44) | 340 (39) |
| rombank32b pack 0.7 | s1 | 524 (74) | 529 (74) |
| rombank32b pack 0.7 | s2 | 489 (65) | 535 (64) |

It recovers half of rombank16's loss and nothing on rombank32b. Left off by default: the proxy
(Manhattan clock distance) is not the routed clock tree, and two designs are not enough.

### 4.4 Default = master's placement

With the default `--macro-place push`, gpl takes master's code path. GPU gpl is not
bit-reproducible, so this was checked on CPU, single-threaded (`CUDA_VISIBLE_DEVICES=-1
OMP_NUM_THREADS=1 MKL_NUM_THREADS=1`; multi-threaded CPU also differs run to run): master's and this
branch's gpl.py write byte-identical positions for rom2 s1 (2 macros) and pico_sa_rf s1 (6 macros),
and master run twice is identical too. Fresh GPU flow runs with the default (no `macro SA` line in
the gpl log) are within GPU noise of the `old` runs: rom2 s1 wire 17,130 vs 17,594, period 165 vs
168; pico_sa_rf s1 wire 1,988,139 vs 1,986,718, period 868 vs 849; all checks clean, CHECK PASS.
The Rust side is unchanged without `AGNI_MACRO_PACK` (route hashes in CLAUDE.md).

## 5. Open issues

0. **Default (decided 2026-12-03): `push` stays the default; `sa` is opt-in** (`GPL_ARGS="--macro-place sa"`
   with flow.sh) until the macro cost has a skew term from routed clock arrival (issue 2): the
   wirelength gain is real, but the period is not better and lost 8-10% on rombank16. With the
   default, gpl runs master's code path: on CPU (deterministic) master's and this branch's gpl.py
   write identical positions for rom2 s1 (section 4.4).

1. **Small designs** (< 1000 cells) export gpl at spacing 8 and route at 4, so gpl's legal macros
   are rescaled and the Rust greedy moves one again (rom2). Fix: export at the routed spacing.
2. **Hold / clock skew**: the period is set as much by the hold-planned high time as by reg2reg,
   and macro moves change it through the clock tree. A real fix needs the router's clock-tree
   arrival in the macro cost (or clock-aware placement of the macro C pins), not Manhattan.
   Measured 2026-12-17 (`docs/hold_pad.md`): (a) routing only the clock net of a macro placement
   (`diag.clock_only`, 24-51 s) predicts its routed high at +0.8 to +0.9 on the three macro
   designs: good for a last check between a few finished macro placements, too slow for the
   annealer's cost; (b) with `signoff.hold_pad` (opt-in) the high of picorv32+macro and
   pico_tdma8n_rf is the macro's own minimum (54 rt) whatever the clock tree does, so a macro
   move changes the period through reg2reg alone; pico_soc_rf keeps 14 rt above that minimum.
3. **Packing default**: `AGNI_MACRO_PACK=0.7` helped rombank32b on both seeds; making it the
   default needs more macro-bound designs (stage-3 banks). It does not affect designs whose die is
   set by the standard cells (all current CPU SoCs).
4. **Orientation**: the riser strips are fixed (inputs north, outputs south). The Partcl rules
   allow N/FN/FS/S flips; for us a flip needs a z-mirrored generator and a new MCHPRS timing proof
   per shape. A flipped macro could face its inputs toward their drivers.
5. **Stacking (M2)** and explicit bank/array grouping (Hier-RTLMP) are not built; the SA cost
   already clusters each lane's ROMs around its datapath without groups.
6. **Exact-score acceptance**: the Partcl winners accepted moves only on the exact metric; ours
   scores a surrogate with the cells fixed. A best-of-N over seeds scored by placement STA after
   the pinned phase is a cheap next step.
