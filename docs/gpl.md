# gpl: the density weight, several starts, warm restarts

Branch `gpl-restarts` (from master 2efbd19), 2026-12-10 to 2026-12-17. Code: `tools/gpl/gpl.py`,
`tools/gpl/walls.py`, `tools/gpl/screen.py`, `tools/gpl/runs_table.py`; keys `place.starts`,
`place.restarts` (`src/config.rs`, `src/flow.rs`, `docs/config.md`).

Units: rt = redstone ticks. "Placement STA" is gpl's own timing of a placement (wire at one
repeater per 13.5 blocks). "The bar" is the full one: 0 failed nets, 0 HARD DRC, 0 router
violations, 0 hold violations, both sign-off runs lockstep clean, CHECK PASS, 0 burnouts, LVS PASS.

## 0. Summary

1. **The density weight is fixed** (section 1). gpl set its first density weight from a density
   gradient measured on the starting clump; on a bin grid with an even count on an axis the clump
   sits on a bin edge or corner, where the field is flat, and the weight came out 1.5-195x too
   large. The gradient is now also measured with the clump on a bin centre and the larger value
   used (`--lam-cal centred`, the default). All twelve grids tried then behave alike: overflow
   0.74-0.94 at iteration 100 and 371-431 iterations, where the three even x even grids had
   0.15-0.29 and 191-251.
2. **Routed, it gives what the `--bins` workaround gave and leaves the rest alone** (section 5).
   Dense pico_soc_rf in 2D: period 489 / 660 / 511 -> 324 / 345 / 328, wire -12%. SHA-256 at 4
   layers: wire -11%, period 497 / 485 / 503 -> 477 / 439 / 512. The four 2D farm baselines:
   medians 337 -> 336, 411 -> 405, 347 -> 349, 586 -> 581, inside the seed spread. All 36 of these
   runs are on the bar.
3. **Several starts in one GPU batch work as built and are a probable, unproven gain** (sections
   3 to 5). `place.starts: 8` places eight seeds side by side for 1.4-2.1x the time of one (3-17 s
   more) and keeps the best by placement STA. In gpl's own period that is 1-18% (4.2); routed,
   over 15 seed pairs on five designs, reg2reg -5.9% +- 2.6 and period -4.9% +- 2.6, 10 pairs
   better and 5 worse, every run on the bar. Best on the design whose seeds spread most
   (pico_tdma8n_rf: -10%, three of three). Off by default.
4. **Warm restarts do not earn a place** (4.3, 5.3). Restart cycles from the best snapshot
   (step back in density weight, noise, fresh Adam, cosine step) gain at most 1-2% in gpl's own
   period on nine of ten problems. On SERV 2D, where they gain 5%, they pay with 4% more wire,
   the routed reg2reg is no better, and one of three routed runs leaves 2 nets. Off by default
   and not recommended.
5. **The pick sees half of the period** (section 6). Routed period = 1.10 x (reg2reg + clock
   high). Placement STA predicts reg2reg (+0.80 over 42 placements) and not the hold-planned clock
   high (+0.13), which varies as much as reg2reg on three of the five designs. That, not the
   optimiser, is what limits best-of-K.
6. **gpl now repeats at a fixed seed on the GPU** (`--deterministic 1`, default; 3.4, 3.5).
7. Proposed: adopt items 1 and 6 as defaults; `place.starts` and `place.restarts` stay off
   (section 7). Open questions in section 8.

## 1. The density weight (lambda0)

gpl is an ePlace-style placer: weighted-average wirelength plus lambda x an electrostatic density
energy (cell area splatted bilinearly on a bin grid, Poisson solved by FFT, the potential sampled
bilinearly at each cell), minimised by Adam while lambda grows 3% per iteration until the overflow
is low. Everything starts as a clump at the die centre (Gaussian, 2% of the die side). The first
weight is set from the two gradients at that start:

    lambda0 = ratio x sum|d wirelength / d position| / sum|d density / d position|,  ratio = 0.05

**The defect.** The density force on a cell is the slope of the potential between the centres of
the bins around it. With an even number of bins on an axis the die centre is a bin edge, and with
even counts on both axes it is a bin corner: the clump loads the four bins around the corner
equally, the potential is the same at their four centres, and every cell of a clump that is not
much wider than a bin sits on a flat piece of the field. The density gradient comes out 35-160x too
small and lambda0 35-160x too large (`docs/routing_3d.md` section 5.6, where it was found). The
cells are then blown apart in the first 100 iterations, before wirelength and timing have ordered
them: gpl stops after 180-260 iterations instead of 330-430, with more wire and a longer period.
The bin counts follow from the die (at most 64 per axis, and no finer than two padded cell widths
by 1.5 rows), so any change of die size, layer count or row pitch moves a design in or out. The
workaround was `place.gpl_args: ["--bins", "N"]` with N odd.

An odd count on one axis only is not right either, just less wrong: the clump is on a bin edge and
the force along that axis is missing. So the same ratio 0.05 meant a different weight on every
grid: 1.5x (64 x 33) to 3.3x (64 x 64, clump wider than a bin) above the odd x odd value, and
35-160x above it on even x even grids with a small clump.

**The fix** (`--lam-cal centred`, the default; `clump` = the old measurement). The density gradient
is measured twice: for the clump as it stands, and for the clump moved (for this measurement only)
by less than a bin onto the nearest bin centre, where the peak of the potential is under the clump
and every cell feels the slope to the next bin. The larger of the two sums is used. On an odd x
odd grid the two are the same measurement and nothing changes. A clump much smaller than a bin is
covered: on a bin centre it loads one bin and the slope to the neighbours is the full one. The
placement itself is not moved, so on every grid the run starts from the same clump as before, only
with the weight that the ratio was meant to give. The log prints both gradients:

    [gpl] density weight: wirelength gradient 1.966e+03, density gradient at the start 3.986e+11,
          with the clump on a bin centre 1.391e+13 (x34.9; shift -0.50, +0.50 bins); calibration centred

(SERV in 2D, 52 x 42 bins.) With several starts every start is calibrated on its own clump.
`--lam-ratio` (0.05) is the ratio itself, for experiments.

### 1.1 Before and after, gpl only

All farm designs in 2D and at `place.layers: 4`, and the two cases of `docs/routing_3d.md` section
5.6 that had no farm design (16 placements per side: 8 seeds on the GPU and 8 on the CPU; the last
two rows 16 seeds in one batch). "Before" is master's gpl (and, on the CPU, the new gpl with
`--lam-cal clump`, which is bit for bit master's computation). The period is gpl's own placement
STA (wire at one repeater per 13.5 blocks, clock skew included), in rt.

| design | bins | lambda0 before -> after | overflow at it 100 | iterations (median) | HPWL (mean) | placement STA period, mean +- s.e. | runs |
|---|---|---|---|---|---|---|---|
| SERV, 2D | 52 x 42 | 2.3e-10 -> 7.0e-12 (32.5x) | 0.47..0.55 -> 0.91..0.92 | 311 -> 431 | 452k -> 435k (-4%) | 216 +- 2 -> 228 +- 3 (+6%) | 16 / 16 |
| picorv32+macro, 2D | 64 x 33 | 1.5e-11 -> 1.0e-11 (1.5x) | 0.88..0.89 -> 0.90..0.91 | 381 -> 401 | 629k -> 627k (-0%) | 267 +- 1 -> 264 +- 1 (-1%) | 16 / 16 |
| pico_soc_rf, 2D | 57 x 41 | 1.1e-11 -> 1.1e-11 (1.0x) | 0.90..0.91 -> 0.90..0.91 | 411 -> 411 | 509k -> 509k (+0%) | 226 +- 4 -> 226 +- 4 (+0%) | 16 / 16 |
| SHA-256, 2D | 64 x 64 | 1.3e-11 -> 4.0e-12 (3.3x) | 0.85..0.86 -> 0.94 | 396 -> 421 | 2024k -> 1933k (-5%) | 386 +- 2 -> 398 +- 5 (+3%) | 16 / 16 |
| pico_tdma8n_rf, 2D | 64 x 64 | 1.2e-11 -> 3.6e-12 (3.3x) | 0.72..0.76 -> 0.81..0.85 | 351 -> 391 | 1787k -> 1769k (-1%) | 377 +- 12 -> 382 +- 13 (+1%) | 16 / 16 |
| SERV, 4 layers | 26 x 21 | 3.3e-11 -> 1.3e-11 (2.4x) | 0.81..0.85 -> 0.92..0.93 | 371 -> 401 | 261k -> 260k (-0%) | 138 +- 1 -> 141 +- 2 (+2%) | 16 / 16 |
| picorv32+macro, 4 layers | 29 x 20 | 5.8e-11 -> 2.2e-11 (2.7x) | 0.79..0.81 -> 0.87..0.88 | 351 -> 381 | 374k -> 379k (+1%) | 262 +- 4 -> 252 +- 3 (-4%) | 16 / 16 |
| pico_soc_rf, 4 layers | 30 x 21 | 4.5e-11 -> 1.9e-11 (2.4x) | 0.78..0.82 -> 0.86..0.87 | 351 -> 371 | 347k -> 350k (+1%) | 241 +- 3 -> 235 +- 3 (-3%) | 16 / 16 |
| SHA-256, 4 layers | 42 x 32 | 1.3e-09 -> 8.8e-12 (146.0x) | 0.21..0.26 -> 0.92..0.93 | 251 -> 411 | 1252k -> 1122k (-10%) | 394 +- 4 -> 353 +- 5 (-10%) | 16 / 16 |
| pico_tdma8n_rf, 4 layers | 51 x 38 | 3.0e-11 -> 1.3e-11 (2.3x) | 0.69..0.72 -> 0.74..0.77 | 361 -> 381 | 1464k -> 1472k (+1%) | 304 +- 9 -> 311 +- 12 (+2%) | 16 / 16 |
| pico_soc_rf, dense rows, 2D | 46 x 44 | 4.4e-09 -> 2.5e-11 (175.5x) | 0.15..0.29 -> 0.87..0.88 | 236 -> 401 | 624k -> 404k (-35%) | 451 +- 19 -> 197 +- 2 (-56%) | 16 / 16 |
| picorv32+macro, 8 layers | 20 x 14 | 6.3e-09 -> 3.3e-11 (194.5x) | 0.15..0.18 -> 0.84..0.85 | 191 -> 371 | 331k -> 305k (-8%) | 333 +- 5 -> 275 +- 6 (-18%) | 16 / 16 |

- **Every grid now behaves alike**: overflow at iteration 100 is 0.74-0.94 and gpl runs 371-431
  iterations, on all twelve. Before: 0.15-0.29 and 191-251 iterations on the three even x even
  grids with a small clump, 0.47-0.55 on SERV 2D.
- **The three even x even cases gain**: SHA-256 at 4 layers -10% wire and -10% period, picorv32 at 8
  layers -8% and -18%, dense pico_soc_rf -35% and -56%. These are the gains the `--bins` workaround
  bought, now without it.
- **Elsewhere the weight drops 1.5-3.3x and the period moves by -4..+6%**, in both directions: the
  macro designs at 4 layers gain 3-4%, SERV 2D loses 6% and SHA-256 2D 3%. SERV 2D is the case to
  note: its weight was 32x too high and it liked that (section 1.2).
- pico_soc_rf 2D (57 x 41, odd x odd) has the same weight and the same distribution.

### 1.2 Is 0.05 the right ratio?

With the calibration right, the ratio means the same on every grid, so it can be tuned once. 16
seeds per cell, placement STA period at convergence, mean +- s.e. (median iterations):

| design | ratio 0.0125 | ratio 0.05 | ratio 0.1 | ratio 0.2 | ratio 0.4 |
|---|---|---|---|---|---|
| SERV, 2D | 243 +- 4 (481 it) | **229 +- 3** (431 it) | 222 +- 3 (406 it) | 218 +- 3 (381 it) | 218 +- 3 (361 it) |
| picorv32+macro, 2D | 260 +- 1 (451 it) | **263 +- 1** (401 it) | 276 +- 2 (381 it) | 280 +- 2 (361 it) | 293 +- 5 (331 it) |
| pico_soc_rf, 2D | 230 +- 3 (461 it) | **230 +- 5** (411 it) | 236 +- 5 (391 it) | 264 +- 11 (361 it) | 292 +- 11 (341 it) |
| SHA-256, 2D | 435 +- 1 (456 it) | **403 +- 4** (416 it) | 375 +- 3 (411 it) | 377 +- 2 (391 it) | 399 +- 8 (351 it) |
| pico_tdma8n_rf, 2D | 384 +- 13 (441 it) | **394 +- 14** (391 it) | 394 +- 13 (371 it) | 386 +- 12 (341 it) | 390 +- 13 (321 it) |
| SERV, 4 layers | 139 +- 1 (441 it) | **140 +- 3** (401 it) | - | 140 +- 2 (351 it) | 138 +- 1 (321 it) |
| picorv32+macro, 4 layers | 249 +- 3 (431 it) | **253 +- 3** (381 it) | - | 270 +- 4 (341 it) | 287 +- 7 (311 it) |
| pico_soc_rf, 4 layers | 236 +- 4 (421 it) | **238 +- 4** (376 it) | - | 249 +- 4 (331 it) | 260 +- 4 (301 it) |
| SHA-256, 4 layers | 348 +- 5 (461 it) | **350 +- 5** (411 it) | - | 352 +- 4 (371 it) | 349 +- 4 (341 it) |
| pico_tdma8n_rf, 4 layers | 290 +- 10 (431 it) | **297 +- 10** (391 it) | - | 293 +- 8 (341 it) | - |
| geometric mean against 0.05 (designs measured) | 1.004 (10) | 1.000 (10) | 0.994 (5) | 1.017 (10) | 1.054 (9) |

- No ratio is best everywhere. The designs with macros want the low weight (picorv32+macro 2D: 263
  at 0.05, 276 at 0.1, 293 at 0.4; pico_soc_rf 2D 230 / 236 / 292; both also at 4 layers): the
  macros need the early iterations, while the cells are still a clump, to find their places by
  wirelength. SERV and SHA-256 in 2D, with no macro, want the cells apart sooner (SERV 229 at 0.05,
  218 at 0.2; SHA-256 403 against 375), and lose at 0.0125.
- Over the ten problems 0.05 and 0.1 are equal within the noise and 0.2 and above lose. **0.05
  stays**: it is the value the code was written for, it is the best or within 1% of the best for
  every design with a macro (the systolic-array and TPU line), and what it costs SERV and SHA-256
  in 2D can be had back by starts with different weights (section 4.4), not by a compromise ratio.

## 2. What the Partcl challenge entries and the placers do

Public sources only (the Partcl x HRT Macro Placement Challenge 2026; `docs/macro_placement.md`
covers the challenge itself). The question was which restart ideas the top entries used, and which
of them had evidence.

| source | what it does | used here |
|---|---|---|
| Archgen, rank 1 ([repository](https://github.com/archgen-ai/Macro-Placement-challenge-2026), [write-up](https://archgenlabs.com/blog/posts/how-we-ranked-first-in-the-partcl.html)) | Four candidates per design (the given placement and three analytic runs with different density and routing weights), each scouted by a short local search, the winner picked on the real scorer. Local search restarts on a plateau with a step ladder and always keeps `best_pos`. The write-up says blind random restarts wasted the budget, and that several starts helped only "when starts came from different physical basins". | Several starts, picked on the real score (here: gpl's placement STA). The basin remark is what the screens show: the starts that matter differ in the macro arrangement (section 4.1). |
| AbuPlace, rank 2 ([repository](https://github.com/rishivg/AbuPlace)) | Best of three analytic pipelines on the exact scorer. Refinement rounds R1/R2/R3 are separate optimiser calls: fresh Adam state each, cosine step from lr to 0.1 lr, weights ramped again, best iterate restored at the end. A polish step halves its step on zero accepts and "reheats" from the best snapshot at most twice. `basin_jump_v2.py` perturbs along a gradient, polishes, and accepts only if the exact score improves. | The shape of a restart cycle: back to the best state, fresh Adam, cosine step to 0.1 lr, best iterate kept. Perturb, re-optimise, accept only on a better score = `--restarts` with `--restart-noise`. |
| macro-weave, rank 14 ([repository](https://github.com/akumarc11/macro-weave)) | A sweep of 24 analytic runs (inflation x seed x density), the top three polished, picked on the scorer (-8.7% on ibm02). A population annealer with 128 replicas where the worst 40% are replaced by the best 40% every 1000 moves. Destroy-and-repair moves accepted only on the true score (17 of 17 designs better, mean -0.19%). | `--restart-from best`: every start restarts from the best one (the population's replace step). |
| Partcl's own intern challenge ([repository](https://github.com/partcleda/intern_challenge)) | Notes from ranked entries: cosine step with warm-up. | - |
| SGDR, Loshchilov and Hutter ([paper](https://ar5iv.labs.arxiv.org/html/1608.03983)) | Step eta_t = eta_min + 0.5 (eta_max - eta_min)(1 + cos(pi T_cur / T_i)), restarted every T_i steps, the weights kept; the snapshots at the end of each cycle are the candidates. | The cosine of a cycle. One cycle length (T_mult 1). |
| DREAMPlace, RePlAce / OpenROAD gpl, Xplace | lambda0 from the ratio of the L1 norms of the wirelength and density gradients. No cyclic restarts: the optimiser is reset only where the objective changes (OpenROAD: "restarting Nesterov momentum" after each timing reweight; DREAMPlace and Xplace: the routability rounds restart from the best solution with a new optimiser). All keep a best solution (lowest overflow or HPWL). | Fresh Adam at a restart, best snapshot by the placement's own STA. |
| Hybro ([paper](https://arxiv.org/html/2402.18311v1)) | Perturb the placement and re-place: beats the best of N plain DREAMPlace runs at equal budget. | The comparison of section 4: restart cycles against more starts. |

What the sources agree on, and what none of them has:

- **Pick on the real score.** Every top entry generates several candidates and keeps the best by
  the scorer it is judged on, never by the optimiser's own loss.
- **Restart from the best snapshot with a fresh optimiser** whenever the objective or the schedule
  changes, and keep the best iterate.
- **Diverse starts, not blind ones.** The gain came from candidates in different basins.
- **No cyclic warm restarts in the analytic phase.** None of the public top entries runs an
  SGDR-style schedule inside the analytic placer; the cosine cycles are in refinement stages. No
  entry published an ablation that isolates restarts. So the screens of section 4 are the evidence
  for this flow.

Not found in public: the repositories of three other top-10 entries, and the ePlace and RePlAce
papers could not be fetched (their lambda0 rule is quoted from the OpenROAD and DREAMPlace sources).

## 3. Starts and restarts in gpl

Both are off by default (`place.starts: 1`, `place.restarts: 0`), and with both off gpl runs
exactly the code path of section 1 (the same floating-point operations in the same order as
before the change; section 3.5).

### 3.1 Several starts in one batch (`--starts K`, `place.starts`)

K placements of the same netlist are laid side by side in every tensor: cell r n + i is cell i of
start r, and likewise pins, nets, timing arcs and density maps (map r x layers + layer). One
summed objective and one Adam step move them all; nothing couples two starts (section 3.5), so
each is a placement of its own seed: start r is seeded `seed + r x --start-stride` (1000, so that
`place.seed` 1, 2, 3 with 8 starts share no start). Per start: its own density weight (calibrated
on its own clump), gamma, overflow and stop test. The FFT, the scatter-adds and the wirelength run
once on K times the data, which is what the GPU is good at: K = 8 costs 1.4-2.1x the time of one
placement, not 8x (3.5x with the wall term; section 4.5). The placement STA (numpy, on the CPU) is
vectorised over a leading K axis.

A start that has converged keeps iterating while the others finish, and its later states are
candidates too. When all have converged, the **best state by the placement's own STA period**
(ties: HPWL) is written, among the states whose overflow is no higher than at convergence. With
stacked layers every start has its own FM layer partition, seeded like its noise (`--start-fm 0`:
all share the first; section 4.1 for why not); with the wall term each start has its own wall
list.

`--start-lam "1,4"` multiplies the density weight of the starts by the list in turn (start 0 x1,
start 1 x4, start 2 x1, ...): starts that differ in the weight as well as in the noise (section
4.4). Default "1".

Not with `place.macro_place: sa` or `pack` (the macro annealer and gpl's macro packing place one
placement).

### 3.2 Warm restarts (`--restarts R`, `place.restarts`)

After convergence, R cycles of:

1. back to the best state so far (`--restart-from best`: of all the starts; `own`: each start's
   own), with the timing weights, layer partition and macro positions of that state;
2. the density weight divided by `lam-growth` to the power `--restart-back` (60 iterations of
   growth undone, a factor 5.9), so that cells can pass each other again;
3. Gaussian noise of `--restart-noise` bins (0.5) on every standard cell: the perturbation of
   basin hopping. Macros are not moved. Every start draws from its own generator, seeded from its
   seed and the cycle number;
4. a fresh Adam (moments cleared) and `--restart-it` (120) iterations with the step on a cosine
   from lr down to `--restart-lr-min` (0.1) x lr, the density weight growing again as in the main
   run, placement STA and reweighting every 10 iterations as before;
5. every state with an STA and an overflow no higher than at convergence is a candidate; the best
   is kept, so a cycle can never make the result worse by gpl's own measure.

With K starts and `--restart-from best` the K placements of a cycle are K different perturbations
of the same best state (a population step); with `own` they are K independent restart chains.

### 3.3 What is written

`positions.json` gains `placement_sta` (always), and with starts or restarts `starts`, `restarts`
and `picked`. `flow` records `gpl_sta` and `gpl_hpwl` in `metrics.json`. The log prints the best
period per start when all have converged and after every cycle, and the pick.

### 3.4 Reproducibility and the screening tools

- `--deterministic 1` (default): torch's deterministic algorithms. The scatter-adds then sum in a
  fixed order and **a seed gives the same placement every time**, on the GPU too (two GPU runs of
  SERV at 4 layers: identical positions). Before, a GPU seed did not repeat. The cost is within
  the run-to-run timing noise of the shared GPU.
- `--device cpu --threads 1` places on one CPU thread: 3-16 s per placement for the farm designs,
  bit-reproducible across runs, and it needs no GPU slot. More threads are not reproducible and
  not faster on a loaded machine.
- `--stats FILE`: per start the seed, lambda0, the overflow at iteration 100, the state at its own
  convergence and its best period after every restart cycle. `--trace FILE`: every placement STA.
- `tools/gpl/screen.py PROBLEM OUTDIR TAG --seeds 1-16 [--batch] -- gpl args` runs the seeds and
  prints rows, mean, median and range; `--batch` runs them as the starts of one process (16 seeds
  in 35-110 s). `--table OUTDIR TAG...` prints saved screens side by side.
- `tools/gpl/runs_table.py RUNS_DIR...` tabulates routed flow runs with the full bar, and the
  correlation of the placement STA with the routed result.

### 3.5 Checks

- **The old path is unchanged.** With `--lam-cal clump` and no starts or restarts the positions are
  bit for bit those of master's gpl (CPU, one thread, where master's gpl repeats too): SERV 2D and
  4 layers, picorv32+macro 2D, pico_soc_rf 4 layers, pico_tdma8n_rf 4 layers with `--wall-w 1`.
- **No start depends on another.** Start 0 of a 2-start batch is bit for bit the same whatever
  the seed of the start beside it (CPU, one thread): SERV 4 layers; pico_soc_rf 2D with a restart
  cycle; pico_tdma8n_rf 4 layers with walls, a partition per start and a restart cycle. Against
  the run of that seed alone it differs by rounding (1e-7 at iteration 100: the per-start sums are
  taken in another order) and from there the two drift apart as two seeds do. Placement is
  chaotic in that sense, which is also why a multi-threaded CPU run does not repeat. So a start is
  the placement of its seed in distribution, not in bits: the 16-seed batches and the 8 + 8
  single runs of section 1.1 agree within their standard errors on all ten problems.
- **A seed repeats.** GPU, 4 starts and a restart cycle, 4 layers, twice: identical positions and
  layers. In the flow, the two times one placement was asked for twice it was routed to the same
  route state: pico_soc_rf seed 3 with the old and the new calibration (odd x odd grid, 0211fe19)
  and SERV seed 1 with and without restart cycles that found nothing better (051d117b).
- **Saved placements route as before**: picorv32+macro p11 (`place.init`) route state
  6c0f20dd73808367, full bar, 474 rt. `agni-pnr farm farm/suite.yaml`: all seven routes
  identical to the baseline. `cargo test --release`: 190 passed, 0 failed.

## 4. Screens (gpl only)

Method (`docs/routing_3d.md` decision of 2026-12-10): every placement question on gpl-only seeds,
judged by gpl's placement STA period, routed only to confirm. One placement says little, so every
cell below is the mean of 16 seeds (`screen.py --batch`, each seed an independent start) with its
standard error, on the five farm designs in 2D and at 4 layers, with the calibration of section 1.

### 4.1 What one seed is worth

| design | 1 start: mean +- s.e. (min..max), s.d. | best of 2 | best of 4 | best of 8 | best of 16 | best of 8, each with 2 restart cycles |
|---|---|---|---|---|---|---|
| SERV, 2D | 229 +- 3 (211..254), 6% | 221 (-3%) | 216 (-6%) | 213 (-7%) | 211 (-8%) | 200 (-13%) |
| picorv32+macro, 2D | 263 +- 1 (260..268), 1% | 261 (-0%) | 261 (-1%) | 260 (-1%) | 260 (-1%) | 258 (-2%) |
| pico_soc_rf, 2D | 230 +- 5 (210..259), 8% | 220 (-5%) | 213 (-8%) | 211 (-8%) | 210 (-9%) | 210 (-9%) |
| SHA-256, 2D | 403 +- 4 (378..433), 4% | 394 (-2%) | 389 (-3%) | 384 (-5%) | 378 (-6%) | 379 (-6%) |
| pico_tdma8n_rf, 2D | 394 +- 14 (312..517), 14% | 363 (-8%) | 342 (-13%) | 325 (-18%) | 312 (-21%) | 321 (-18%) |
| SERV, 4 layers | 140 +- 3 (134..176), 7% | 136 (-3%) | 135 (-4%) | 134 (-4%) | 134 (-5%) | 134 (-4%) |
| picorv32+macro, 4 layers | 253 +- 3 (230..279), 5% | 245 (-3%) | 239 (-5%) | 234 (-7%) | 230 (-9%) | 233 (-8%) |
| pico_soc_rf, 4 layers | 238 +- 4 (219..278), 7% | 229 (-4%) | 224 (-6%) | 221 (-7%) | 219 (-8%) | 219 (-8%) |
| SHA-256, 4 layers | 350 +- 5 (316..398), 5% | 340 (-3%) | 331 (-5%) | 324 (-7%) | 316 (-10%) | 322 (-8%) |
| pico_tdma8n_rf, 4 layers | 297 +- 10 (254..382), 14% | 274 (-8%) | 262 (-12%) | 257 (-14%) | 254 (-14%) | 253 (-15%) |

The period of one placement has a standard deviation of 1% (picorv32+macro 2D) to 14%
(pico_tdma8n_rf) over the seeds, and it is not Gaussian noise round one answer:

- **pico_soc_rf 2D has two clusters**, 210-216 and 233-259 rt, and they are two macro
  arrangements. Seeds 1 and 5: register file at (343, 712) and (330, 698), ROM at (621, 118) and
  (647, 152), worst path 36 arcs with 170-174 rt of wire (one AND -> MUX connection across the die,
  50-57 rt), period 212-213. Seeds 2 and 6: the two macros the other way round, register file at
  (481-488, 245), ROM at (385-399, 690-714), and the worst path is another one, a 65-arc AND chain
  with 129 rt of gates, period 240 and 251. Which arrangement a run falls into is decided in the
  first 100 iterations by the noise of the starting clump.
- **At 4 layers the layer partition is the other basin.** With one partition for all 16 seeds the
  standard deviation is 1-2% on SERV, picorv32+macro and SHA-256; with a partition per seed 5-7%.
  So every start gets its own (`--start-fm 1`, the default).

This is the Archgen remark of section 2 in this flow: starts are worth having where they land in
different physical basins, and here the basins are the macro arrangement and the layer partition.

### 4.2 Several starts

The "best of K" columns of the table above are the expected best of K seeds drawn from the 16
(exact, without replacement). Eight starts are worth 1% on the design with no spread and 7-18% on
the others, in gpl's own measure; most of it is there at four.

### 4.3 Warm restarts

Each start restarting from its own best state (what `--restarts` does to one placement), period
at convergence and after one and two cycles, mean of 16 seeds:

| design | at convergence | back 60, noise 0.5 bins, 120 it (default): after 1 / 2 cycles | tail: no step back, no noise, 60 it: after 1 / 2 cycles | back 120, noise 2 bins, 180 it: after 1 / 2 cycles |
|---|---|---|---|---|
| SERV, 2D | 229 +- 3 | 218 / 217 (-5.4%) | 220 / 219 (-4.4%) | 219 / 217 (-6.8%) |
| picorv32+macro, 2D | 263 +- 1 | 261 / 261 (-0.6%) | 262 / 262 (-0.1%) | 261 / 260 (-1.0%) |
| pico_soc_rf, 2D | 230 +- 5 | 230 / 230 (-0.2%) | 230 / 230 (-0.1%) | 230 / 229 (-0.2%) |
| SHA-256, 2D | 403 +- 4 | 400 / 398 (-1.0%) | 402 / 402 (-0.2%) | 400 / 399 (-1.0%) |
| pico_tdma8n_rf, 2D | 394 +- 14 | 394 / 393 (-0.2%) | 394 / 394 (-0.1%) | 393 / 392 (-0.3%) |
| SERV, 4 layers | 140 +- 3 | 138 / 138 (-1.8%) | 137 / 137 (-2.1%) | - |
| picorv32+macro, 4 layers | 253 +- 3 | 252 / 252 (-0.4%) | 253 / 253 (-0.1%) | - |
| pico_soc_rf, 4 layers | 238 +- 4 | 238 / 238 (-0.3%) | 238 / 238 (-0.1%) | 237 / 236 (-0.7%) |
| SHA-256, 4 layers | 350 +- 5 | 348 / 348 (-0.7%) | 350 / 350 (-0.2%) | - |
| pico_tdma8n_rf, 4 layers | 297 +- 10 | 295 / 295 (-0.8%) | 298 / 298 (-0.2%) | 297 / 296 (-0.9%) |

Four starts, then every start restarting from the best of the four (8 runs of 4 starts; the last
column is the estimate for four starts that each restart from their own best):

| design | best of 4 starts | after 1 cycle from the best | after 2 cycles | HPWL of the pick | each start on its own best instead (estimate) |
|---|---|---|---|---|---|
| SERV, 2D | 213 +- 4 | 206 +- 4 (-3.4%) | 203 +- 4 (-4.4%) | 457k | 216 -> 203 (-6.0%) |
| picorv32+macro, 2D | 261 +- 1 | 259 +- 1 (-0.6%) | 259 +- 1 (-0.7%) | 630k | 261 -> 259 (-0.6%) |
| pico_soc_rf, 2D | 212 +- 1 | 211 +- 1 (-0.4%) | 211 +- 1 (-0.5%) | 515k | 213 -> 212 (-0.2%) |
| SHA-256, 2D | 390 +- 5 | 385 +- 5 (-1.2%) | 384 +- 4 (-1.7%) | 1948k | 389 -> 384 (-1.1%) |
| pico_tdma8n_rf, 2D | 331 +- 8 | 329 +- 8 (-0.4%) | 329 +- 8 (-0.5%) | 1760k | 342 -> 340 (-0.6%) |
| pico_soc_rf, 4 layers | 224 +- 3 | 223 +- 3 (-0.4%) | 223 +- 3 (-0.7%) | 362k | 224 -> 223 (-0.6%) |
| pico_tdma8n_rf, 4 layers | 273 +- 9 | 270 +- 9 (-1.0%) | 270 +- 9 (-1.1%) | 1495k | 262 -> 259 (-1.1%) |

- **Restart cycles gain at most 1-2% on nine of the ten problems**, whatever the variant: the
  default cycle, a deeper one with four times the noise and twice the step back, restarts from
  the best of several starts. The best state is nearly always the one at convergence or a few
  STA evaluations after it.
- **SERV 2D gains 4-7%, and it gains it from the tail variant too** (no step back, no noise, 60
  iterations of annealed step with the weight where it stopped). So what SERV lacks at the stop is
  time at a small step once the cells are spread, not a restart.
- Two cycles are never clearly better than one.
- This agrees with section 2: no top entry runs cyclic restarts in the analytic phase.

### 4.4 Starts with different density weights

Section 1.2: SERV and SHA-256 in 2D want 2-4x the density weight, the macro designs do not.
`--start-lam 1,4` gives every second start 4x the weight, so that one run covers both. Best of 8
starts, 8 runs per cell (the estimate from the 16-seed screens in brackets):

| design | 8 starts, one weight | 8 starts, `--start-lam 1,4` | change |
|---|---|---|---|
| SERV, 2D | 210 +- 3 [213] | 203 +- 2 [206] | -3.3% [-3.4%] |
| picorv32+macro, 2D | 259 +- 0 [260] | 261 +- 1 [260] | +0.7% [+0.2%] |
| SHA-256, 2D | 385 +- 4 [384] | 370 +- 3 [367] | -4.0% [-4.4%] |
| pico_soc_rf, 4 layers | 220 +- 2 [221] | 220 +- 2 [222] | +0.0% [+0.6%] |

### 4.5 Cost

gpl on the GPU at these sizes (5-17k cells) is bound by per-iteration overhead, not by the
arithmetic, so a batch of flat placements costs little more than one.

gpl seconds on the RTX 3080 Ti (the machine otherwise routing), one run each:

| design | 1 start | 4 | 8 | 16 | 8 starts + 2 restart cycles | 1 start on one CPU thread |
|---|---|---|---|---|---|---|
| SERV 2D (5.3k cells) | 11.8 | - | 16.6 | - | - | - |
| pico_soc_rf 2D (5.7k cells, 2 macros) | 7.8 | 10.0 | 10.8 | 13.4 | 18.8 | 3.4 |
| SHA-256 2D (12.9k cells) | 12.3 | 12.6 | 17.6 | 22.2 | 27.1 | 7.8 |
| pico_tdma8n_rf 2D (16.5k cells, 20 macros) | 15.0 | - | 32.0 | - | - | - |
| pico_tdma8n_rf 4 layers, wall term | 18.3 | 34.5 | 64.4 | 103.4 | 123.3 | 13.9 |

- **Eight starts cost 1.4x one start** (3-5 s more) on the designs up to 13k cells: 1.3-2.2 s per
  placement, against 3.4-7.8 s for one on a CPU thread. Sixteen cost 1.7-1.8x. On
  pico_tdma8n_rf with its 20 macros 2.1x (17 s more). GPU memory: 6-20 MiB per start.
- With the wall term the cost is per start (the wall list and its crossings are Python loops per
  placement, and every start has its own FM partition): 8 starts are 3.5x, 46 s more.
- A restart cycle is 3-5 s on the flat designs.
- One placement is faster on one CPU thread than on the GPU at these sizes, so gpl without starts
  does not need the GPU (`--device cpu --threads 1`; the flow uses the GPU when there is one).
- Inside the flow (section 5) gpl took 12-28 s with one start and 14-22 s with eight on the four
  smaller designs (the difference is inside the load noise of a shared GPU), and 21-25 s against
  44-54 s on pico_tdma8n_rf. A route takes 800-4300 s.

## 5. Routed confirmation

Full flow (`agni-pnr flow --config farm/designs/X.yaml --set place.seed=N`), gpl seeds 1-3, one
binary (this branch) for every row, defaults except the keys named. The bar is the full one: 0
failed nets, 0 HARD DRC, 0 router violations, 0 hold violations, both sign-off runs lockstep
clean, CHECK PASS, 0 burnouts, LVS PASS. **56 of the 57 runs below meet it**; the one that does
not is a `place.restarts` run (5.3). Period in rt; "gpl STA" is gpl's placement STA period of the
placement that was routed, "gpl s" the gpl time inside the flow on the shared GPU, "hard-pass
failures" the nets the first routing pass left for repair.

### 5.1 The density weight on the farm baselines (2D)

"Before" is this branch's gpl with `place.gpl_args: ["--lam-cal", "clump"]`, which is master's
computation.

| design | configuration | period, seeds 1 / 2 / 3 | median | mean | reg2reg | clock high | wire blocks (median) | hard-pass failures | gpl STA | gpl s | full bar |
|---|---|---|---|---|---|---|---|---|---|---|---|
| SERV | before (`--lam-cal clump`) | 337 / 410 / 318 | **337** | 355 | 250 / 323 / 246 | 56 / 49 / 43 | 1.91M | 45 / 40 / 41 | 207 / 253 / 207 | 21 / 20 / 15 | 3/3 |
| SERV | after (default) | 315 / 403 / 336 | **336** | 351 | 245 / 298 / 242 | 41 / 68 / 63 | 1.87M | 40 / 44 / 51 | 224 / 251 / 217 | 28 / 27 / 23 | 3/3 |
| picorv32+macro | before (`--lam-cal clump`) | 411 / 419 / 392 | **411** | 407 | 309 / 301 / 287 | 64 / 79 / 69 | 2.04M | 46 / 53 / 45 | 258 / 261 / 267 | 26 / 22 / 20 | 3/3 |
| picorv32+macro | after (default) | 405 / 431 / 403 | **405** | 413 | 307 / 314 / 299 | 61 / 77 / 67 | 2.01M | 72 / 42 / 46 | 266 / 260 / 267 | 18 / 23 / 23 | 3/3 |
| pico_soc_rf | before (`--lam-cal clump`) | 371 / 346 / 347 | **347** | 355 | 254 / 253 / 248 | 83 / 61 / 67 | 1.94M | 20 / 22 / 18 | 216 / 240 / 214 | 20 / 21 / 18 | 3/3 |
| pico_soc_rf | after (default) | 384 / 349 / 347 | **349** | 360 | 260 / 251 / 248 | 89 / 66 / 67 | 1.94M | 18 / 16 / 18 | 216 / 234 / 214 | 18 / 16 / 13 | 3/3 |
| SHA-256 | before (`--lam-cal clump`) | 586 / 488 / 638 | **586** | 571 | 464 / 396 / 466 | 68 / 47 / 114 | 5.77M | 66 / 42 / 35 | 380 / 374 / 396 | 20 / 24 / 20 | 3/3 |
| SHA-256 | after (default) | 602 / 581 / 559 | **581** | 581 | 456 / 450 / 440 | 91 / 78 / 68 | 5.72M | 30 / 31 / 41 | 413 / 395 / 397 | 12 / 15 / 14 | 3/3 |

- **The 2D baselines do not move outside their seed spread**: period medians SERV 337 -> 336,
  picorv32+macro 411 -> 405, pico_soc_rf 347 -> 349, SHA-256 586 -> 581, with the seeds of one
  configuration 25-150 rt apart. Wire blocks 0 to -2%.
- This is what the screens said for these four grids (section 1.1: -1..+6% in gpl's own period,
  inside the routed seed spread). pico_soc_rf seed 3 is the same placement and the same route
  (route state 0211fe19) before and after: its grid is odd x odd and gpl repeats.

### 5.2 The density weight where the grid was even x even

Two of the cases of `docs/routing_3d.md` section 5.6, routed before and after: pico_soc_rf with
dense rows in 2D (`place.row_classes: true`, `synthesis.cells.mux: cmp`; 46 x 44 bins) and SHA-256
at `place.layers: 4` (42 x 32 bins).

| design | configuration | period, seeds 1 / 2 / 3 | median | mean | reg2reg | clock high | wire blocks (median) | hard-pass failures | gpl STA | gpl s | full bar |
|---|---|---|---|---|---|---|---|---|---|---|---|
| pico_soc_rf | dense rows 2D, before | 489 / 660 / 511 | **511** | 553 | 352 / 535 / 387 | 92 / 65 / 77 | 1.92M | 46 / 32 / 41 | 323 / 518 / 379 | 10 / 12 / 11 | 3/3 |
| pico_soc_rf | dense rows 2D, after | 324 / 345 / 328 | **328** | 332 | 224 / 251 / 223 | 70 / 62 / 75 | 1.70M | 42 / 37 / 32 | 188 / 210 / 192 | 13 / 12 / 13 | 3/3 |
| SHA-256 | 4 layers, before | 497 / 485 / 503 | **497** | 495 | 415 / 383 / 428 | 36 / 57 / 29 | 4.26M | 49 / 41 / 74 | 401 / 367 / 421 | 19 / 23 / 19 | 3/3 |
| SHA-256 | 4 layers, after | 477 / 439 / 512 | **477** | 476 | 390 / 363 / 427 | 43 / 36 / 38 | 3.92M | 41 / 46 / 67 | 339 / 350 / 357 | 47 / 32 / 26 | 3/3 |

- **Dense pico_soc_rf in 2D: period 489 / 660 / 511 -> 324 / 345 / 328** (median 511 -> 328,
  -36%), reg2reg -45%, wire blocks -12%. The `--bins 45` workaround had given 337 / 347 / 359 on
  these seeds (`docs/routing_3d.md` section 5.6); the fix does as well on the design's own grid.
- **SHA-256 at 4 layers: wire blocks -11%** (4.71M / 4.26M / 4.20M -> 3.92M on all three),
  **period 497 / 485 / 503 -> 477 / 439 / 512** (mean -4%, inside the seed spread), flow time
  -30% (54 -> 38 minutes). gpl's own period fell 12%; the route gives a third of that back as
  period and all of it as wire. Seed 1 before the fix needed a burnout repair round (3 burnouts,
  repaired, 0 at sign-off); no run after the fix did.
- So the fix replaces the workaround, and the gain is where the earlier section found the loss:
  it is large when the old weight had wrecked the placement's timing (dense rows: gpl's period
  323-518 against 188-210) and mostly wire when it had only spread the cells early (SHA-256).

### 5.3 Starts and restarts

`place.starts: 8` against one start on the five farm designs in 2D, and `place.restarts: 2` on
SERV (the one design where the screens showed a gain from restart cycles), same seeds:

| design | configuration | period, seeds 1 / 2 / 3 | median | mean | reg2reg | clock high | wire blocks (median) | hard-pass failures | gpl STA | gpl s | full bar |
|---|---|---|---|---|---|---|---|---|---|---|---|
| SERV | 1 start | 315 / 403 / 336 | **336** | 351 | 245 / 298 / 242 | 41 / 68 / 63 | 1.87M | 40 / 44 / 51 | 224 / 251 / 217 | 28 / 27 / 23 | 3/3 |
| SERV | `place.starts: 8` | 341 / 300 / 346 | **341** | 329 | 252 / 220 / 244 | 58 / 52 / 70 | 1.86M | 37 / 41 / 36 | 213 / 202 / 198 | 16 / 19 / 14 | 3/3 |
| SERV | `place.restarts: 2` | 315 / fail / 327 | **321** | 321 | 245 / - / 247 | 41 / - / 50 | 1.87M | 40 / 50 / 45 | 224 / 243 / 201 | 25 / 22 / 23 | 2/3 (seed 2: 2 nets not routed) |
| picorv32+macro | 1 start | 405 / 431 / 403 | **405** | 413 | 307 / 314 / 299 | 61 / 77 / 67 | 2.01M | 72 / 42 / 46 | 266 / 260 / 267 | 18 / 23 / 23 | 3/3 |
| picorv32+macro | `place.starts: 8` | 419 / 414 / 399 | **414** | 411 | 289 / 305 / 288 | 84 / 71 / 74 | 2.04M | 41 / 43 / 41 | 258 / 260 / 260 | 14 / 14 / 14 | 3/3 |
| pico_soc_rf | 1 start | 384 / 349 / 347 | **349** | 360 | 260 / 251 / 248 | 89 / 66 / 67 | 1.94M | 18 / 16 / 18 | 216 / 234 / 214 | 18 / 16 / 13 | 3/3 |
| pico_soc_rf | `place.starts: 8` | 344 / 359 / 323 | **344** | 342 | 239 / 255 / 225 | 73 / 71 / 68 | 1.95M | 14 / 14 / 9 | 208 / 210 / 208 | 19 / 19 / 18 | 3/3 |
| SHA-256 | 1 start | 602 / 581 / 559 | **581** | 581 | 456 / 450 / 440 | 91 / 78 / 68 | 5.72M | 30 / 31 / 41 | 413 / 395 / 397 | 12 / 15 / 14 | 3/3 |
| SHA-256 | `place.starts: 8` | 583 / 547 / 576 | **576** | 569 | 447 / 425 / 462 | 83 / 72 / 61 | 5.87M | 43 / 72 / 46 | 394 / 378 / 397 | 20 / 21 / 22 | 3/3 |
| pico_tdma8n_rf | 1 start | 547 / 500 / 565 | **547** | 537 | 393 / 377 / 429 | 104 / 77 / 84 | 7.64M | 140 / 91 / 149 | 368 / 327 / 376 | 24 / 25 / 21 | 3/3 |
| pico_tdma8n_rf | `place.starts: 8` | 533 / 471 / 443 | **471** | 482 | 404 / 350 / 327 | 80 / 78 / 75 | 7.70M | 152 / 125 / 114 | 344 / 312 / 301 | 54 / 46 / 44 | 3/3 |

Seed by seed (start 0 of a K-start run has the seed of the single run, so the eight contain the
one): 8 starts against 1, geometric mean of the ratios.

| design | pairs | gpl STA | gpl HPWL | reg2reg | clock high | period | wire blocks | hard-pass failures | period better / worse |
|---|---|---|---|---|---|---|---|---|---|
| SERV | 3 | -11.3% | -5.6% | -8.5% | +6.3% | -6.0% | -1.0% | -15.3% | 1 / 2 |
| picorv32+macro | 3 | -1.9% | +1.2% | -4.1% | +11.9% | -0.5% | +1.1% | -19.6% | 2 / 1 |
| pico_soc_rf | 3 | -5.6% | +1.2% | -5.4% | -3.6% | -5.0% | +0.6% | -30.2% | 2 / 1 |
| SHA-256 | 3 | -3.0% | +2.8% | -0.9% | -8.9% | -2.1% | +1.6% | +55.2% | 2 / 1 |
| pico_tdma8n_rf | 3 | -10.6% | +0.9% | -10.1% | -11.4% | -10.4% | +1.6% | +4.5% | 3 / 0 |
| **all pairs** (mean +- s.e.) | 15 | -6.6% +- 1.8 | +0.1% +- 1.1 | -5.9% +- 2.6 | -1.5% +- 4.7 | -4.9% +- 2.6 | +0.8% +- 0.6 | -5.1% +- 9.8 | 10 / 5 |

- **Eight starts: every run on the bar, reg2reg -5.9% +- 2.6 and period -4.9% +- 2.6 over the 15
  pairs, 10 better and 5 worse.** In the mean the routed reg2reg follows gpl's own gain (-6.6%)
  nearly one for one. The gain is where the seeds spread: pico_tdma8n_rf (s.d. 14% in the screens)
  547 / 500 / 565 -> 533 / 471 / 443, better on all three seeds; picorv32+macro (s.d. 1%) nothing.
  Wire blocks +0.8%: the pick is by period, not by wire.
- **Three seeds per design do not make it a result yet.** The medians of three move +1.5% (SERV),
  +2% (picorv32+macro), -1.4%, -0.9% and -14%; the means -6%, -0.5%, -5%, -2% and -10%; the pooled
  gain is 1.9 standard errors. One seed pair differs by up to 100 rt either way: SERV seed 2 goes
  403 -> 300, and SERV seed 1 goes 315 -> 341, where the eight starts found a placement that gpl
  times 5% faster and the route times 8% slower (3% in reg2reg, the rest in clock high, 41 -> 58).
  Section 6 is about that.
- **Restart cycles on SERV fail the confirmation: one of the three runs does not route.**
  Seed 1: the two cycles found no state better than the one at convergence, so the same placement
  was written and the route is the same route (route state 051d117b; the flow repeats). Seed 3:
  gpl's period 217 -> 201 with 4% more HPWL (437k -> 454k); the routed reg2reg is 247 against 242,
  and the period 327 against 336 only because the clock high fell from 63 to 50. Seed 2: gpl's
  period 251 -> 243, again with 4% more HPWL (460k -> 480k), and **the route leaves 2 nets** (50
  hard-pass failures against 44). A cycle buys gpl's period with wire: the timing weights go on
  growing through it and the pick looks at the period alone. Best of eight starts does not have
  this (HPWL of the SERV picks -6%, hard-pass failures 36-41 against 40-51).

## 6. How well the placement STA predicts the route

Over the routed placements of sections 5.1 and 5.3 (2D, default rows; a placement that was
routed twice counts once):

| design | routed placements | gpl STA, range | reg2reg, range | clock high, range | period, range | corr(gpl STA, reg2reg) | corr(gpl STA, clock high) | corr(gpl STA, period) | corr(reg2reg, period) | corr(clock high, period) | corr(gpl HPWL, wire blocks) |
|---|---|---|---|---|---|---|---|---|---|---|---|
| SERV | 10 | 198..253 | 220..323 | 41..70 | 300..410 | +0.90 | +0.04 | +0.84 | +0.95 | +0.39 | +0.88 |
| picorv32+macro | 9 | 258..267 | 287..314 | 61..84 | 392..431 | -0.17 | -0.54 | -0.62 | +0.60 | +0.55 | +0.90 |
| pico_soc_rf | 8 | 208..240 | 225..260 | 61..89 | 323..384 | +0.41 | -0.43 | +0.03 | +0.86 | +0.79 | +0.94 |
| SHA-256 | 9 | 374..413 | 396..466 | 47..114 | 488..638 | +0.61 | +0.56 | +0.65 | +0.92 | +0.88 | +0.99 |
| pico_tdma8n_rf | 6 | 301..376 | 327..429 | 75..104 | 443..565 | +0.93 | +0.71 | +0.98 | +0.97 | +0.62 | +0.63 |
| all, each design divided by its mean | 42 | | | | | +0.80 | +0.13 | +0.70 | +0.92 | +0.59 | +0.86 |

- **The routed period is 1.10 x (reg2reg + clock high)** on 55 of the 56 passing runs of section
  5 (1.100-1.103; on one picorv32+macro run another path binds, 1.12): the sign-off margin times
  the register paths plus the hold-planned high time of the clock.
- **gpl's placement STA predicts reg2reg and nothing of the clock high.** Pooled over the 42
  placements, each design divided by its own mean, the correlation with reg2reg is +0.80, with the
  clock high +0.13, with the period +0.70. The routed reg2reg is 1.12-1.18x gpl's period on
  average and 1.05-1.28x run by run: the route adds 5-28% to a path, differently per placement,
  which is as large as the 4-10% that separates the best of eight starts from the average one.
- **The clock high varies as much as reg2reg and the placer does not see it.** Standard deviation
  over the placements of a design, reg2reg against clock high: SERV 30 rt against 10,
  picorv32+macro 10 against 7, pico_soc_rf 11 against 9, SHA-256 23 against 19, pico_tdma8n_rf 37
  against 11. Where reg2reg dominates (SERV, pico_tdma8n_rf) gpl's period ranks the routed
  periods well (+0.84, +0.98); where the two are equal it does not (pico_soc_rf +0.03).
- Per design the coefficients rest on 6-10 placements and are rough (a true 0.6 measured on 9
  comes out anywhere between 0 and 0.9). On picorv32+macro gpl's periods span 258-267 rt, 3%:
  there is nothing to rank, and the -0.17 says no more than that. `docs/routing_3d.md` had 0.85
  for pico_soc_rf over 26 runs of different floorplans (stacking variants, gpl's periods far
  apart) and 0.46 for pico_tdma8n_rf over 6 runs, two on a grown die. Within one configuration,
  which is what a pick among starts relies on, pico_soc_rf is +0.41.
- **gpl's HPWL predicts the routed wire** (+0.86 pooled, +0.88 to +0.99 on four designs).
- A hold term from the placement was tried offline on 33 of these runs (`Timing` with the clock
  arrival by distance from the clock port: the largest capture-minus-launch arrival over the short
  paths). Its correlation with the routed clock high is +0.72 on picorv32+macro, +0.62 on
  pico_soc_rf, -0.05 on SERV and -0.51 on SHA-256: not a predictor. The clock high comes from the
  routed clock net's arrivals, which the distance model does not give (the same gap as open issue
  2 of `docs/macro_placement.md`).
- Followed up in `docs/hold_pad.md`: routing only the clock net of each candidate (4-51 s)
  predicts the clock high on four of the five designs (+0.8 to +0.9; SERV -0.2) but changes the
  pick on one, so it is not wired into `place.starts`. `signoff.hold_pad` (opt-in) takes the
  clock high out of the period instead, on the routed design.

## 7. Proposed defaults

| what | on this branch | proposal | evidence | cost |
|---|---|---|---|---|
| density weight: `--lam-cal centred`, `--lam-ratio 0.05` | default | **adopt** | one behaviour on twelve grids (section 1.1); the four 2D baselines do not move outside their seed spread (5.1); the even x even cases gain what `--bins` bought (5.2); `--lam-cal clump` is master bit for bit (3.5) | one more density evaluation at the start |
| `--deterministic 1` | default | **adopt** | a GPU seed repeats (3.5); the same seed routed twice gave the same route twice (5.1, 5.3) | inside the timing noise |
| `place.starts` | 1 (off) | **stays 1; opt-in 8** for a run whose period matters, first on designs whose seeds spread (pico_tdma8n_rf -10%) | 15 routed pairs: reg2reg -5.9% +- 2.6, period -4.9% +- 2.6, 10 better / 5 worse, every run on the bar (5.3). Probable, not shown: three seeds per design, medians of three worse on two designs | gpl 1.4x up to 13k cells (+3-5 s), 2.1x on pico_tdma8n_rf (+17 s), 3.5x with the wall term (+46 s) (4.5); a route is 800-4300 s |
| `place.restarts` | 0 (off) | **stays 0, not recommended** | at most 1-2% in gpl's own period on nine of ten problems (4.3); on SERV, the one exception, one of three routed runs leaves 2 nets and reg2reg is no better (5.3) | 3-5 s per cycle |
| `--start-lam`, `--restart-*`, `--start-fm`, `--start-stride` | gpl flags only | experiment flags, no config keys | screens only (4.3, 4.4) | - |
| odd `--bins` in `place.gpl_args` | - | no longer needed for the density weight | 5.2 | - |

What adopting the first row changes: gpl's output on every grid that is not odd x odd, so every
flow that runs gpl gives another placement at the same seed (an equivalent one on the 2D farm
designs, a better one on the even x even grids). Saved placements are not touched: `place.init`
runs (picorv32+macro p11: route state 6c0f20dd73808367) and `farm/suite.yaml` (seven routes
identical) do not run gpl. Numbers in the documents that were measured with gpl on an even x even
grid are from before the fix (`docs/routing_3d.md` says where).

## 8. Open questions

1. **The density weight as the default.** (a) Adopt `centred` at ratio 0.05 (this branch).
   (b) Adopt it at 0.1: SERV and SHA-256 in 2D gain 3-7% in gpl's period, the macro designs lose
   0-5% (section 1.2). (c) Keep `clump` as the default and switch per design. Recommended: (a).
   The macro designs are the line the roadmap follows, and (c) keeps a defect that moves with the
   die size.
2. **Several starts: settle it, or leave it opt-in?** The routed gain is probable and not shown
   (-4.9% +- 2.6 over 15 pairs). (a) Leave `place.starts` at 1, use 8 by hand. (b) Measure it
   properly: 8 seeds x 5 designs with 1 and 8 starts (30 of the 80 routes are in section 5.3; the
   other 50 are about five hours of the machine at ten flows in parallel); adopt 8 as the default
   if the pooled gain holds at 3 standard errors and no design loses.
   (c) Adopt 8 now: it costs seconds and every run passed. Recommended: (b). A default that moves
   every placement should rest on more than 1.9 standard errors, and the answer also says how
   much the next question is worth.
3. **The pick sees half of the period.** Period = 1.10 x (reg2reg + clock high); the placement
   STA predicts the first term (+0.80) and not the second (+0.13), which varies as much on three
   of five designs (section 6). (a) Leave it. (b) Give the pick the clock: route the clock net
   alone on each candidate placement and plan hold on its arrivals (not built; the cost is one
   net's route per candidate), so that the pick sees the high time. (c) Pick after routing: route
   the best two or three starts and keep the best signed-off period; no model needed, 2-3x the
   route time. (d) Take the high time out of the placement's hands with the clock tree
   (`route.clock_tree`, experimental, `docs/clock_tree.md`). Recommended: (b) as a measurement
   first (does a clock-only route of the placement predict the routed high time? the saved
   placements of section 5 are the test set), because it also serves the macro placer
   (`docs/macro_placement.md` open issue 2); (c) is the fallback that needs no new model.
4. **Restart cycles.** (a) Leave the code in, off, as it is (it is also the screening tool for
   "does this placer stop too early": the answer was no). (b) Remove `place.restarts` and keep
   the gpl flags. (c) Give the pick an HPWL bound and try again on SERV. Recommended: (a). The
   gain was 1-2% in gpl's own measure before the route had its say; (c) is not worth routes.
