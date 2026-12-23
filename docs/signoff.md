# Clock sign-off contract

Branch `clock-signoff` (from master 01b70bb, 2026-12-03). Investment #2 of docs/arch_review.md
(section 6.7, option C). Before this, the published clock was `max(raw STA x 1.25, observe_period)`:
the period at which every cell pin has settled before the next edge, so that lockstep could compare
every pin at one instant. That bound set the published number in 21 of 22 logged runs. It is a
property of the checker, not of the circuit.

## 1. The contract

A routed design passes at period P when all of these hold:

1. **At speed (P = raw STA x margin): the design's state.** One MCHPRS run at P. After every
   clock edge, every sequential cell output (flop Q, macro RD bit) and every register-file storage
   bit is read once inside its own stable window and must equal the gate model's state after the
   same edge. The output ports are compared every cycle 1 rt before the edge, and the harness's own
   checks (bus trace, program verdicts, expected vector outputs) run as before.
2. **Slow (P_s = max(P, observe_period)): every pin.** One more MCHPRS run on a fresh world at the
   period where every pin has settled before the edge; every cell pin, every port and every macro
   storage bit equal to the gate model every cycle (the old lockstep). When P >= observe_period
   this is the only run.
3. Unchanged: 0 failed nets, 0 HARD DRC, 0 router violations, 0 hold violations.

`--signoff lockstep` restores the old rule (one every-pin run at `max(raw x margin, settled)`).
Every run prints the old rule's number on the `CLOCK:` line, so before/after are on the same route.

### Why the at-speed check cannot miss a real failure

- State equivalence is an induction. If the state (all flops, all macro contents) and the inputs
  equal the gate model's at cycle k, the next state equals the gate model's next state exactly when
  every capture at edge k was right. A capture that went wrong (late D or enable, a corrupted
  write, a clock glitch, a double capture) leaves a wrong Q or storage bit, and that value stays
  wrong until the cell's next launch, i.e. for the whole window in which the check reads it. A late
  D pin that is captured with the right value is not a failure: the circuit's behaviour does not
  depend on it.
- The window. A cell whose clock reaches its C pin `ca` rt after the lever rises at E_k launches
  `launch` rt later (the clock high time for falling-launch flops and macros, 0 for classic
  flops) and its outputs are final `d` rt after that (clk->Q from the library, the measured macro
  access). The value captured at E_k is therefore visible from E_k + ca + launch + d until the next
  launch at E_{k+1} + ca + launch. The check keeps 2 rt (`STATE_GUARD`) on both sides; cells whose
  windows overlap share one sample instant, 1-3 per cycle on the CPUs. `ca` is the STA clock
  arrival, which equals the measured arrival on every flop (CLAUDE.md "Clock speed").
- What it gives up is only observability of combinational nodes whose errors never reach state or
  ports (faults masked by the vectors). Run 2 keeps that coverage at the slow period.
- Ports are sampled 1 rt before every edge, so the raw period must cover input -> output paths too:
  `suggested_cpu_period` now includes `apply + in2out + 1` (it had only been covered by
  `observe_period`).

### One input-delay rule

Both harnesses apply inputs at the hold-planned delay (`HOLD plan: ... input delay`): the smallest
delay after the edge with 16 rt of hold slack at every capturing pin, counting 1 rt per gate on the
shortest input path. The vector harness (`sim-mc-lockstep`) used `max(last clock arrival + 2, hold
plan)`, which on SHA-256 and the systolic SoC put the reset pin 345-411 rt after the edge and made
`in2reg + apply` the raw period. `--apply-delay-rt` overrides it in both.

## 2. Evidence

Runs: `tmp/clk/` in this worktree (gitignored; `run.sh` = place-export + gpl + route + sign-off +
sweep, `launch.sh` queues one through `tmp/heavy.sh`, `table.py` summarises). Netlists as in the
defaults runs (`tmp/rfm/picorv32_macro.json`, `tmp/rfm/VexRiscv_Min_macro.json`, design2's SERV and
SHA-256 `*_seq_synth.json`, `examples/rom/pico_soc_rf_synth.json`, `pico_sa_rf_synth.json`), with
`AGNI_MEM_MACRO=1` for every design with a macro. "a_" runs re-route the saved gpl placements of
the defaults / multi-macro branches, "b_" runs are new gpl placements.

### 2.1 Every routed design works at raw STA, and the first failure is below it

`--sweep-frac` reran the at-speed check at fractions of raw STA (highest first, stop after two
failures). 22 routes of 6 designs; 155 at-speed runs in all.

| design | routes (gpl seed, timing weight) | highest failing period / raw | lowest passing / raw |
|---|---|---|---|
| SERV | s1 tw5 (0.5% steps), s2 tw5 (0.5% steps), s1 tw8, s2 tw8 | **0.975, 0.981**, 0.97, 0.90 | 0.980, 0.986, 1.00, 0.95 |
| VexRiscv + macro | s1 tw5, s1 tw8, s2 tw8 | 0.90, 0.95, 0.95 | 0.95, 1.00, 1.00 |
| SHA-256 | s1 tw5, s1 tw8, s2 tw8 | 0.91, 0.95, 0.95 | 0.94, 1.00, 1.00 |
| picorv32 + macro | s1-s5 tw8, s4-s5 tw5 | 0.73-0.90 | 0.73-0.95 |
| pico_soc_rf | s11 tw5, s1 tw8, s11 tw8 | 0.80-0.82 | 0.85 |
| pico_sa_rf | s1 tw8, s2 tw8 | 0.85, 0.95 | 0.88, 1.00 |

- **No route failed at or above raw STA.** The closest failure is SERV at 0.981 x raw (353 rt,
  raw 360): its bit-serial datapath runs the critical path every cycle, and there the STA is within
  2% of MCHPRS. The CPUs run programs that do not exercise their worst path, so their first
  failure is 10-30% below raw; that slack belongs to the vectors, not to the STA.
- Agreement with the earlier measurements: clock arrival = STA on every flop, and every cell's
  measured delay <= its `delay_ticks` (CLAUDE.md "Clock speed"). The STA is an upper bound that is
  tight where the logic is exercised.
- **The margin: 1.10 x raw** (`--sta-margin`, was 1.25). Measured: MCHPRS needs at most 1.00 x raw
  (worst 0.981-0.986 on SERV). The 10% is a guard, not a measured need: for vanilla's tick ordering
  (section 3), for paths a design's vectors never exercise in sign-off but a user's program might,
  and for sweep granularity. It leaves 12% above the highest failing period seen. 1.05 would also
  have passed every route here; we keep the larger guard until a vanilla measurement exists.

### 2.2 The at-speed check sees every failure

- In the 155 at-speed runs, every run that failed for any reason (wrong bus trace, wrong program
  result, wrong expected vector output) was also failed by the at-speed check: 39 by the state check
  with another check failing too, 2 by the at-speed port compare alone (VexRiscv at 0.90-0.95 x raw: a late output port, caught at the
  sample, the program stopped before the state diverged). It failed 2 runs whose bus and vectors
  were still right (a wrong state that had not reached a port yet). No run passed the at-speed
  check and failed another check.
- Settle analysis agrees (`AGNI_LOCKSTEP_SETTLE=1`, every-pin lockstep on the picorv32 s5 tw8
  route, raw 411): at **312 rt** (0.76 x raw, where the at-speed check fails) 5,465 D pins were
  still wrong at their flop's measured C rise and 1,092 cycles had a wrong flop Q; at **453 rt**
  (1.10 x raw, the new period, below that route's `observe_period` 572) the every-pin lockstep was
  clean: no pin late at the sample at all.
- Too-short periods fail: every sweep above ends in failures (the stop rule), and
  `examples/run_clocked_suite.sh` now has an at-speed negative test (tinycpu at 87 rt: 192 wrong
  state reads, at-speed run FAIL while the every-pin run at the settled 115 rt passes, CHECK FAIL).
- Fault injection (`--break-net`, picorv32 s5 tw8 route, sign-off at 453 / 572 rt):
  - `reg_pc[2]` (net 2868): the at-speed state check fails (49 wrong reads) although the bus trace
    and the program still match; the every-pin run fails too.
  - `count_instr[0]` (net 2434): the state stays right for all 1100 cycles (the broken branch feeds
    only logic the program never reads), so the at-speed run passes; the every-pin run fails in 696
    cycles, so sign-off fails. This is the masked-fault coverage that run 2 keeps.

### 2.3 Before and after

Period in rt. Before = the published number of the earlier logs (`max(raw x 1.25, observe_period)`,
inputs at the last clock arrival in the vector harness, gpl timing weight 5). After = this
contract (`ceil(1.10 x raw)`, hold-planned inputs, timing weight 8), each one signed off in MCHPRS:
0 failed nets, 0 HARD, 0 router violations, 0 hold violations, at-speed and every-pin runs clean,
CHECK PASS.

| design | before (gpl seeds) | after, timing weight 8 (gpl seeds) | raw STA after | every-pin run at | median before -> after |
|---|---|---|---|---|---|
| picorv32 + macro | s1/s2/s3 650 / 622 / 632 | s2/s3/s4/s6 450 / 447 / 425 / 454 | 409 / 406 / 386 / 412 | 583 / 564 / 584 / 572 | 632 -> 449 (-29%) |
| VexRiscv + macro | s1/s2/s3 546 / 541 / 526 | s1/s2 395 / 387 | 359 / 351 | 557 / 520 | 541 -> 391 (-28%) |
| SERV | s1/s2/s3 585 / 552 / 577 | s1/s2 355 / 408 | 322 / 370 | 514 / 547 | 577 -> 382 (-34%) |
| SHA-256 | s1/s2/s3 844 / 847 / 823 | s1/s2 649 / 602 | 590 / 547 | 831 / 816 | 844 -> 626 (-26%) |
| pico_soc_rf | s1/s11 584 / 600 | s1/s11 505 / 456 | 459 / 414 | 580 / 597 | 592 -> 481 (-19%) |
| pico_sa_rf (systolic SoC) | s1/s2 864 / 827 | s1/s2 537 / 560 | 488 / 509 | 686 / 722 | 846 -> 549 (-35%) |

picorv32 s6 is the plain default flow (gpl with no arguments, `--sta` with no margin argument). Same
route, three rules (from the `CLOCK:` lines): pico_sa_rf s2 tw8 raw 509 -> old rule 722, new 560;
SHA-256 s1 tw5 (the placement behind the 844) raw 592 -> old rule with the hold-planned inputs 791,
new 652 (its sweep passes down to 556); its raw was 675 with the old input rule, as the review predicted (592).

Where the gain comes from, systolic SoC s1 (864 -> 537): the input rule takes raw from 654 to about 524 on
the old placement (estimated from its logged terms; that rerun was lost to a queue failure), with
resetn applied at 79-91 rt instead of 345-411; timing weight 8 took the register
paths to 488; the margin 1.25 -> 1.10 and dropping `observe_period` from the published number did
the rest (the every-pin run still checks at 686).

### 2.4 Timing weight 8

`tools/gpl/gpl.py --timing-w` default 5 -> 8. Raw STA (reg2reg + clock high, independent of the
input rule) per gpl seed:

| design | weight 5 | weight 8 | median 5 -> 8 |
|---|---|---|---|
| picorv32 + macro | s1-s5 482, 424, 469, 471, 484 | s1-s6 396, 409, 406, 386, 411, 412 | 471 -> 407 (-14%) |
| VexRiscv + macro | s1-s3 382, 392, 379 | s1-s2 359, 351 | 382 -> 355 (-7%) |
| SERV | s1-s3 390, 360, 364 | s1-s2 322, 370 | 364 -> 346 (-5%) |
| SHA-256 | s1-s3 592, 557, 552 | s1-s2 590, 547 | 557 -> 569 (per seed: 592 -> 590, 557 -> 547) |
| pico_soc_rf | s1, s11 443, 459 | s1, s11 459, 414 | 451 -> 437 |
| pico_sa_rf | s1-s2 524, 571 | s1-s2 488, 509 | 548 -> 499 (-9%) |

Weight 5 numbers for s1-s3 are from the defaults and multi-macro logs (same netlists, same die
rule), s4/s5 from this branch. GPU gpl is not reproducible at a fixed seed, so seeds are samples, not
pairs.

Weight 8 lowers the median on four designs and is level on SHA-256 and pico_soc_rf (one seed worse
there: s1 443 -> 459); it never cost routability (every route 0 failed after sink repair, 0 HARD,
0 router violations). The earlier note that VexRiscv s1 published got worse at weight 8 (546 ->
557) was the observability bound; its raw STA improved (382 -> 359), and that is what the new
contract publishes.

## 3. Vanilla Minecraft

Vanilla is to become the main target, so the contract may not rest on MCHPRS-only behaviour.
What it rests on, and how vanilla compares:

- **Delays.** The STA counts each cell's `delay_ticks` and each routed repeater's delay setting, with
  wires at 0. Torches (1 rt = 2 game ticks), repeaters (1-4 rt) and instant dust are the same in
  vanilla. What differs is same-tick ordering (vanilla's scheduled-tick priorities and the order of
  block updates within a tick) and a few edge cases the primitives study listed (docs/primitives.md);
  those move an edge by a tick or decide a same-tick race, they do not add delay per stage. The
  margin's guard (1.10 x raw, about 12% above the highest period seen to fail in MCHPRS) is there
  for them until a vanilla measurement exists.
- **Sample instants.** The at-speed check reads each cell in the middle of a window that is at
  least `high - 2` rt wide on the early side and `P - high - d - 2` on the late side, using the STA
  clock arrival. An arrival a few ticks off in vanilla stays inside the window. No part of the check
  needs redpiler's compiled graph; it reads blocks of the world, as an observer in vanilla would.
- **Pulse widths.** `MIN_HIGH` 5 / `MIN_LOW` 12 and the register-file `min_high` come from MCHPRS
  measurements. The planned high times (54-134 rt on the designs here) are far above them, so a
  vanilla difference of a few ticks would not bind; the vanilla values are not measured.
- **Torch burnout.** A vanilla torch that turns off more than 8 times within 60 game ticks (30 rt)
  burns out; MCHPRS does not model it. The clock tree turns each torch off once per period, so the
  clock alone needs P > 30/8 ~ 4 rt; every period here is 300+ rt, and shortening it from ~650 to
  ~450 rt does not change what a 30 rt window can hold: at most one edge's worth of activity. The
  risk is glitches within one cycle (a torch gate whose inputs arrive at many different times), a
  property of the paths, not of the period. Master's VAN.BURN rules (branch vanilla-compat,
  `sim::burnout`, docs/vanilla_compat.md) cover it: VAN.BURN.1 (static and per-cycle bounds,
  printed) and VAN.BURN.2 (the vanilla rule applied to measured MCHPRS torch turn-offs, a sign-off
  failure). Both run here on the at-speed run, i.e. at the published period
  (`burn_check` with the plan's period; `BurnDyn` on the gate model; VAN.BURN.2 per `signoff.burnout`
  on the first sign-off run: interpreted-engine windows inside the redpiler run since 2026-12-04,
  docs/vanilla_compat.md section 3.1; every cycle from redpiler's own torch turn-off log since
  2026-12-23, section 3.3). The same run counts its scheduled ticks per redstone tick against
  vanilla's 65,536 per game tick (VAN.TICK.1, section 3.4; a sign-off failure at the limit).
  Not rerun on the interpreted engine at the new periods in this branch (hours per CPU design).
- **Nothing adopted here is MCHPRS-only.** Two runs instead of one, a per-cell sample time from the
  STA and a margin are all engine-independent; the old single-instant rule was not more
  vanilla-safe, only slower.

## 4. Usage

```
sim-cpu-mc ... --sta --lockstep 0 [--sweep-frac 1.0,0.95,...] [--signoff two-speed|lockstep]
sim-mc-lockstep ... --sta [--sweep-frac ...] [--apply-delay-rt D]
```
- `--lockstep N` is needed for the state check on the CPU harness (without it the run checks the bus
  only, at the at-speed period).
- `--sweep-frac f1,f2,...`: after sign-off, the at-speed check again at f x raw STA on fresh worlds,
  highest first, stopping after two failures in a row. Never changes the verdict. `sim-cpu-mc
  --program ... --sweep-rt a,b` runs the programs at those periods with the at-speed check.
- `--break-net/--break-cell` now apply to every sim-cpu-mc run (fault injection).
