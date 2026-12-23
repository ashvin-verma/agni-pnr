# agni-pnr: architecture review and long-term plan

2026-12-03. Reviewed at local master `b7c5807`.

The review started at `ac6076f`. Two studies merged while it was in progress, and both are
factored in:
- device primitives (`c338492`, `docs/primitives.md`);
- several macros per design and the systolic array (`8ae364f`, `docs/multi_macro.md`), which
  closes roadmap stage 2.

The weight-storage study is still a draft on branch `weights-3way` (`5d0ab9f`,
`docs/weights_3way.md`, with unfilled placeholders). I cite it as a draft.

**Method.** A read of the whole tree (32.5k lines of Rust in `src/`, `tools/gpl`, the flow
scripts, `docs/`, CLAUDE.md), counts made with grep and wc, and numbers taken from CLAUDE.md,
`docs/` and existing run logs. No new builds or runs were made: the job slots were in use by
the three parallel studies, and no claim below needed one.

**Marks.** [M] measured: an existing log, or a count made for this review. [C] quoted from
CLAUDE.md or `docs/`. [E] my estimate. [H] hypothesis, not tested. Code references are
`path:line` at `b7c5807`.

**Log sources** (none of these directories is tracked):
- Defaults study: `.claude/worktrees/agent-a85548a2423529763/tmp/defaults/`. These are the runs
  behind the defaults table in CLAUDE.md.
- Multi-macro: `.claude/worktrees/agent-af8067b4b876d8634/tmp/mm/`, and
  `tmp/mm_verify_p11_*.log` in the main checkout.
- Weights draft: `.claude/worktrees/agent-a084479b9342ae8ee/tmp/w3/`.

Contents: [0 Summary](#0-summary) · [1 Architecture as it is](#1-architecture-as-it-is) ·
[2 Assessment](#2-assessment) · [3 Comparison](#3-comparison-with-real-eda-and-compilers) ·
[4 Goals](#4-what-much-better-means-six-measurable-goals) · [5 Plan](#5-long-term-plan) ·
[6 Decisions](#6-decision-points) · [7 Quick wins](#7-quick-wins-under-a-day-each) ·
[Appendix](#appendix)

---

## 0. Summary

**Where the project stands [C].**
- Four unmodified open cores (picorv32 11.5k cells, VexRiscv_Min 11.8k, SERV 5.3k, SHA-256
  12.9k) go from Verilog to a schematic that passes the router's invariants, an independent
  DRC/ERC deck, setup and hold analysis, and a pin-by-pin lockstep against gate level inside
  MCHPRS. They do so on defaults, on three placement seeds, in 3.5-12 minutes and 0.6-1.6 GB,
  at 504-847 rt.
- Roadmap stage 2 closed today: picorv32 with a register-file macro, an instruction ROM and a
  4x4 int8 systolic array fed by four weight ROMs (15.8k cells, 6 macros) passes the same
  sign-off at 864 / 827 rt, in 9-10 minutes and 1.9 GB.
- None of the six other redstone compilers I found documents a verified CPU (section 3.2).

**Six findings.**

1. **The asset is the verification stack, not any one algorithm.** In-process MCHPRS, a deck
   that never looks at the router's grid, structural macro timing with a spot check, and
   lockstep on every pin are what make the results true. Every proposal below keeps that stack
   and makes it compositional (prove a block once, reuse the proof).
2. **The code is shaped for one flat design per process, with behaviour chosen by net count
   and by 92 environment variables.** Five abstractions that mature flows have are missing: a
   technology description, a design database, a flow/config/metrics layer, a block (hierarchy)
   abstraction, and one timing graph. Each was reasonably skipped on the way to a first CPU.
   Each now costs more to live without than to add. Today's notebook has an example: a
   route-hash difference recorded as "depends on the working directory" is an unset
   `AGNI_MEM_MACRO` (section 2.2, L1).
3. **Routing time is a tail problem.** On five logged runs, 90-97% of hard-pass wall time went
   to the last 8-12% of nets (the largest), which are also the nets excluded from parallel
   speculation. The other ~90% of nets route in 5-52 s [M].
4. **The published clock is 1.25-1.66x the flow's own raw STA period** (median 1.38 over 22
   runs [M]), and the raw number sometimes already contains harness policy. Three policies are
   stacked on the register paths: a x1.25 margin; a rule that every pin has settled at one
   global sample, so that lockstep can compare it; and, in the vector harness, inputs applied
   only after the last flop's clock has arrived. The stage-2 headline shows all three: 864 rt
   published against 524 for reg2reg plus clock high, and the binding path is the reset pin.
   Separately, timing weight 8 beat 5 on raw STA in 4 of 4 logged runs and is not the default.
5. **The flat flow cannot reach LLM-chip scale and should not try.** Hard caps put it below
   about 0.87M cells and 20 GB of router grid. The period grows roughly with the die side (164
   rt at 93 cells, 316 at 2.4k, 526-650 at 5.5k, 763-864 at 12-16k), which extrapolates to
   2,000-2,800 rt at 150k cells flat [E]. The target designs are regular: harden a block once
   and replicate it. Verification then composes as well.
6. **Weight storage, not place and route, sets the size of the stage-4 model.** With today's
   ROM (about 57 blocks³ of bounding volume per bit, measured on pico_lm's 1024 x 64 macro; the
   18-36 quoted here before is placed blocks per bit, not volume: `docs/dense_rom.md`) one
   million int8 weights take about 456M blocks³: more than CraftGPT's entire bounding box.
   Two levers multiply.
   Precision: ternary weights need 2 bits, and a ternary lane is 5x cheaper per MAC than an
   int8 one [M, weights draft]. Cell density: the primitives study found stores 4-24x denser
   in footprint, but the densest are dynamic and cost a simulation event per stored symbol
   every 2 rt.

**The five investments with the most leverage** (detail in 5.4):

| # | investment | effort [E] | payoff |
|---|---|---|---|
| 1 | **Run layer**: a typed design config in place of the 92 env vars, a run manifest and `metrics.json`, a QoR store, and a multi-seed regression farm over 15-20 designs | ~2 weeks | every later choice becomes a measured A/B; a verdict costs an unattended batch instead of hand-run hours; knob sprawl ends; "one flow" becomes safe to attempt |
| 2 | **Clock sign-off contract**: a two-speed sign-off (every pin at a slow clock, all state at speed), a measured margin, per-port input delays as constraints, timing weight 8 | ~1-2 weeks | an estimated 15-30% shorter periods on routes that already exist (picorv32 + macro median 632 -> about 450-520; the systolic SoC 864 -> about 580-720), with no place-and-route change |
| 3 | **Technology as data and one timing graph**: a characterised and deck-qualified cell and macro library, generated Liberty and placer delays, a generator interface for macros, one STA engine | ~4-6 weeks | a new cell or one of the four queued device classes costs one definition instead of edits in 5-8 files; unlocks the density work (row pitch 26 -> 16-18, about -30% area [E]); placement, routing and sign-off agree on timing |
| 4 | **Design database and block abstraction** (harden and replicate), with pin assignment and a floorplan object | ~6-8 weeks, after 1 and 3 | the only route past ~50k cells; compile time and verification scale with unique logic; wire length is capped, so the period stops growing with design size |
| 5 | **Router**: split rules / grid / search / commit, then treat the top ~1% of nets structurally (trunk plans, fan-out trees, region-parallel search) | ~4 weeks, incremental | attacks the 90-97% tail of routing time; makes the six known over-conservative rules relaxable; prerequisite for routing regions in parallel |

**Decisions needed from you** (options and reasoning in section 6):

1. Config: environment knobs or a design file? **Recommend a typed design file**, env only as a
   deprecated override for one release.
2. Flow framework: a Hammer plugin or our own driver? **Recommend our own thin driver now, with
   Hammer-shaped keys**; revisit a plugin at stage 3 if Chipyard generators become the source.
3. Placer: keep the Python GPU placer or go Rust-only? **Recommend keeping it** behind a stricter
   contract, fixing determinism, and deciding on a port only after hierarchy lands.
4. Scale: flat or hierarchical? **Recommend hierarchical harden-and-replicate**; stop investing in
   the flat flow beyond 30-50k cells.
5. Front end: integrate MLIR/CIRCT? **Recommend no integration.** Take Chisel through firtool to
   Verilog to Yosys when a Chisel design is wanted, and borrow only the verifier and pass ideas.
6. Analog compute: how far? **Recommend analog inside generated macros and datapath tiles only**,
   digital at every routed boundary; no analog nets in the maze router.
7. Sign-off contract: what does "passes at period P" mean, and which engine is the truth?
   **Recommend a two-speed sign-off**: every pin at a slow clock (structure), every flop, macro
   and port at speed (timing), on un-optimised redpiler; optimised redpiler as a second check;
   vanilla stays out of scope.
8. One flow or two? **Recommend removing the 500-net gate** and replacing "bit-identical suite
   routes" with QoR envelopes as the cross-commit regression oracle.

---

## 1. Architecture as it is

### 1.1 Data flow

```
  Verilog (+ $readmemh)                           16 files carry a Yosys/abc recipe
      |   yosys: synth, [memory_map], techmap, dfflegalize, abc -g AND,NAND,OR,NOR,XOR,MUX
      v
  Yosys JSON --> netlist::parse_yosys_json         src/netlist/yosys_json.rs (436 lines)
      |            one top module, bit-level nets; $mem_v2 -> $__AGNI_RF_* / $__AGNI_ROM_*
      v
  Netlist {cells, nets, ports}                     src/netlist/mod.rs (53 lines)
      |
      +--> CellLibrary::for_netlist(nl)            src/celllib/: cells are Rust block lists;
      |      flop variant chosen by net count        RF and ROM macros are generated; ROM timing =
      |      and by env                              block-level STA + redpiler spot check, cached
      |
      |   nets <= 500: "small path"                nets > 500: "large path"
      |   +-----------------------------+          +-------------------------------------------+
      |   | placer::place / anneal      |          | agni place-export  -> problem.json        |
      |   | spacing ladder 4..16:       |          | python tools/gpl/gpl.py  (PyTorch, GPU)   |
      |   | place + route up to 8 times |          |   WA wirelength + e-density + its own STA |
      |   | and keep the best           |          |   -> positions.json (keyed by cell name)  |
      |   +--------------+--------------+          | agni ... --placement-init: Abacus legalize|
      |                  |                         |   (standard cells, macro slots)           |
      |                  |                         +---------------------+---------------------+
      |                  +----------------------+------------------------+
      |                                         v
      |                  Placement {cell_positions, port_positions, probe_positions}
      |                                         |
      |                                         v
      |                  router::route                      src/router/ (9.4k lines)
      |                    grid, pin and pad claims, hazards
      |                    hard pass: nets by ascending half-perimeter,
      |                      speculative parallel search, in-order commit
      |                    small: PathFinder-style negotiation
      |                    large: tiered transactional sink repair
      |                    [clock spine, timing re-route: opt-in]
      |                                         |
      |                                         v
      |                  RoutingResult {wires, repeaters, stats, violations}
      |                                         |
      +---------------+------------+------------+-----------+----------------+
                      v            v            v           v                v
               export::        drc::check   sim::clocked  sim::hold     sim::redstone
               assemble_       32 rules,    ::sta         ::analyze     PostPnrSim
               layout ->       independent  (setup,       (min paths -> (gate-level
               .schem +        of the       period);      clock high,   reference)
               ports.json      router grid  sim::timing   input delay)       |
                      |                     ::Graph                          |
                      v                                                      |
               sim::mc::McSim   (MCHPRS in-process: interpreter or redpiler) |
                 harnesses: .tv vectors, picorv32 bus, Wishbone, programs    |
                 lockstep: every cell pin, every cycle  <--------------------+
```

The driver is `do_pnr` -> `pnr_best_spacing` (`src/main.rs:372`, `476`). Every subcommand (`build`,
`sim`, `sim-mc`, `sim-mc-clocked`, `sim-mc-lockstep`, `sim-cpu`, `sim-cpu-mc`, `route-bench`,
`drc`, `test`) parses the netlist, rebuilds the library, places and routes from scratch, and then
does its own job.

### 1.2 Core data structures

| structure | defined at | holds | does not hold |
|---|---|---|---|
| `Netlist` | `src/netlist/mod.rs:17-47` | flat cells (type as a string, parameters, pin name -> net ids), nets (driver, sinks), ports | hierarchy, net classes or constraints, a clock definition, typed cell kinds. Net ids are sparse Yosys bit numbers; top-level ports are the pseudo-cell `u32::MAX` |
| `CellLibrary`, `CellDef`, `CellPort` | `src/celllib/mod.rs:53-132` | per cell: footprint, block list (blockstate strings), pins with position, facing, `min_strength`, `drive_strength`, one `delay_ticks`. Macros: `MacroInfo {timing, kind, tier, keepout}` (`src/celllib/mem.rs:838`) | the logic function (in `src/sim/redstone.rs:210-231`), per-arc delays, setup and hold (constants in `src/sim/clocked.rs:564`, `src/sim/hold.rs:15`), orientations, any file format |
| `Placement` | `src/placer/mod.rs:84-88` | cell id -> position, port name -> position, probes | the die, rows, tiers (encoded in y), orientation, keep-outs, the configuration that produced it |
| `RoutingResult` | `src/router/mod.rs:45-90` | wires (net id + path), repeaters (position, facing, delay), stats, violation strings | which net a repeater belongs to, tree topology, per-sink arrival, claims. The router's `RoutedPath` and stage state are dropped at the boundary |
| router grid | `OccupancyGrid`, `src/router/mod.rs:256-339` | one packed u32 per block of the die volume: a 22-bit net id plus flags | (internal; rebuilt on every run) |
| layout | `export::assemble_layout`, `src/export/mod.rs:105` | `HashMap<Pos3, Placed>`, then `HashMap<Pos3, String>` (`:212`) | a persistent form; block entities (`:313`) |
| timing | `StaReport` (`src/sim/clocked.rs:572`), `timing::Graph` (`src/sim/timing.rs:76`), `HoldReport` (`src/sim/hold.rs:29`) | reports | a shared graph: each engine rebuilds arrivals from netlist + placement + routing |
| placer contract | `place-export` JSON v1 (`src/placer/import.rs:17-120`); positions JSON | cells (w, d, pins), macro delay / tier / keep-out, nets, die, row pitch, tiers | standard-cell delays (gpl has its own table, `tools/gpl/gpl.py:138`), any identity of the configuration |

### 1.3 Stage boundaries, and where Rust meets Python

- **There is no stage boundary on disk** except the two JSON files of the placer hand-off and the
  hard-pass checkpoint (`src/router/ckpt.rs`). A routed design cannot be saved and reloaded for
  STA, DRC or simulation.
- **The Rust/Python boundary is two processes joined by a shell script.** `place-export` writes
  the problem; `gpl.py` writes positions keyed by cell name; a second Rust process reads them,
  recomputes the die from its own environment (`effective_area`, `src/placer/mod.rs:251`) and
  legalises. A positions file made for a different die is rescaled, not rejected, and cells
  missing from it go to the die centre with a warning (`src/placer/import.rs:153-177`). Nothing
  binds the two processes to the same settings. `docs/multi_macro.md` section 5 records this
  biting: small designs are exported at spacing 8 and routed at 4, so the gaps gpl kept between
  macros shrink and the legaliser has to move a macro.
- **Flow orchestration is bash**: `examples/rom/flow.sh`, `examples/vexriscv/run_flow.sh`,
  `examples/run_suite.sh`, plus one `run.sh` per study under `tmp/`. Results are scraped from logs
  with `grep`; peak memory is polled through PowerShell by process name.

### 1.4 The verification stack

This is the strongest part of the project. In the order a design meets it:

1. Cell and macro proofs in MCHPRS as unit tests: truth tables, flop windows, memory and ROM
   tests, device characterisation. 138 tests at `b7c5807`; the 128 that existed before the
   device tests ran in 1.5-2.6 s [M].
2. Router commit-time invariants (`check_path_invariants`, `src/router/mod.rs:4118`).
3. The independent DRC/ERC deck on the exported block map (`src/drc/`, 32 rules, 18 ground-truth
   micro-tests [C]). It checks 1.0-2.9M elements in 1.1-4.1 s [M].
4. Setup STA (`src/sim/clocked.rs:676`) and hold analysis (`src/sim/hold.rs:68`). Hold violations
   fail the run.
5. A gate-level reference simulator (`src/sim/redstone.rs`).
6. The MCHPRS run with harness checks: program results, bus traces, expected store sequences.
7. Lockstep: every cell pin against gate level on every cycle (17k-48k pins per cycle on recent
   runs [M]), plus macro contents.

Around these: fault injection (`src/sim/fault.rs`), the ISA suite (`tools/isa`), and
`--break-net` / `--break-cell` to prove the harness detects damage.

### 1.5 Size and shape [M]

| item | value |
|---|---|
| Rust | 32,505 lines in one binary crate (no library target); 1,164 of them are the new device tests |
| largest files | `router/mod.rs` 6,212; `router/repair.rs` 1,542; `sim/mc.rs` 1,532; `drc/mod.rs` 1,498; `placer/mod.rs` 1,279; `main.rs` 1,068 |
| router | 9.4k lines: `mod`, `repair`, `spine` 813, `par` 523, `ckpt` 323 |
| longest functions | `route_net_astar_attempt_inner` 765 lines (`router/mod.rs:5187`), `route_with_negotiation` 642 (`:2927`), `write_fail_dump` 430 (`:3591`), `route_guarded` 344 (`:1970`), `route_net_astar` 285 (`:4827`), `check_path_invariants` 272 (`:4118`) |
| Python | `tools/gpl/gpl.py` about 550 lines, `fm.py` 169 |
| environment knobs | 92 distinct `AGNI_*` names read in `src/` (83 `env::var` sites in 20 files) |
| tests | 138 `#[test]`, 12 ignored |
| parked fabric | `src/lattice/` 2,640 lines, last touched 2026-11-09 |
| build | release (fat LTO, one codegen unit) 65-83 s incremental; `fast` profile 7.5-9.4 s (build logs under `tmp/`) |
| repository | 277 tracked files, 47.8 MB; eight generated netlists of 1.4-9.4 MB each |
| experiment residue | 46 named binaries in `tmp/bin`, 9 target directories, about 50 worktrees |

### 1.6 Where the time goes, and where the clock period goes [M]

These tables come from logs that already exist. Most of this is not recorded in CLAUDE.md.

**Stage times.** The hard pass routes nets in ascending half-perimeter order
(`src/router/mod.rs:2213`).

| run | nets | total | hard pass | first ~90% of nets | last ~10% of nets | sink repair | DRC | MCHPRS |
|---|---|---|---|---|---|---|---|---|
| picorv32 + macro s1 | 5,687 | 261 s | 154 s | 5,000 nets in 14 s | 687 nets: 140 s (91%) | 70 s | 1.2 s | 12.5 s |
| SERV s1 | 5,410 | 257 s | 143 s | 5,000 nets in 5 s | 410 nets: 138 s (97%) | 24 s | 1.1 s | 74 s |
| picorv32, no macro, s1 | 11,566 | 439 s | 370 s | 10,500 nets in 11 s | 1,066 nets: 359 s (97%) | 12.5 s | 2.8 s | |
| SHA-256 s1 | 12,912 | 624 s | 533 s | 11,500 nets in 52 s | 1,412 nets: 481 s (90%) | 34 s | 3.8 s | 16.5 s |
| picorv32 + array, 6 macros, s1 | 15,983 | 537 s | 381 s | 14,500 nets in 27 s | 1,483 nets: 354 s (93%) | 37.5 s | 4.1 s | |

- The last 66 nets of picorv32 (0.6%) took 164 s, 44% of its hard pass. On VexRiscv "the top 1%
  of nets carry 49% of the wire" [C].
- gpl takes 2-10 s and 5-26 MiB of GPU memory per run. It is 1-3% of the flow.
- The parallel hard pass ran 8 threads with a 79-86% speculation hit rate, and left 54-202 nets
  per design "unspeculated (large)": nets whose estimated read volume exceeds 6M cells are routed
  serially (`src/router/par.rs:302-339`). Those nets sit at the end of the order, so the part
  that dominates the wall time is also the part that runs on one thread.
- Sink repair recovered every hard-pass failure in every logged run (13-58 failed nets on the
  four cores, 88-92 on the 15.8k-cell design), in 1-135 s, with 11-390 branches ripped up.
- MCHPRS (un-optimised redpiler with lockstep) ran at 15k-57k rt/s on these designs.

**Period decomposition.** The run period is `max(raw x 1.25, observe_period)`.
- "Raw" is the STA minimum with no margin: the largest of reg2reg + clock high, in2reg + input
  apply delay, and a few floors (`src/sim/clocked.rs:616-635`).
- `observe_period` is, in the code's own words, "needed to COMPARE every pin at one instant
  (lockstep), not to work" (`src/sim/clocked.rs:605-614`).

| design, gpl seeds | reg2reg | clock high | raw STA | raw x 1.25 | published | published / raw |
|---|---|---|---|---|---|---|
| picorv32 + macro s1, s2, s3 (timing weight 5) | 420, 366, 404 | 62, 58, 65 | 482, 424, 469 | 603, 530, 587 | 650, 622, 632 | 1.35, 1.47, 1.35 |
| same, timing weight 8 | 342, 337, 337 | 54, 72, 69 | 396, 409, 406 | 495, 512, 508 | 560, 583, 564 | 1.41, 1.43, 1.39 |
| VexRiscv + macro s1, s2, s3 | 310, 334, 307 | 72, 58, 72 | 382, 392, 379 | 478, 490, 474 | 546, 541, 526 | 1.43, 1.38, 1.39 |
| SERV s1, s2, s3 | 331, 299, 311 | 59, 61, 53 | 390, 360, 364 | 488, 450, 455 | 585, 552, 577 | 1.50, 1.53, 1.59 |
| SHA-256 s1, s2, s3 (*) | 486, 476, 476 | 106, 81, 76 | 675, 657, 645 | 844, 822, 807 | 844, 847, 823 | 1.25, 1.29, 1.28 |
| picorv32, no macro, s1 (*) | 368 | 72 | 461 | 577 | 763 | 1.66 |
| picorv32 + macro, two layers, s1, s2 | 311, 323 | 56, 66 | 367, 389 | 459, 487 | 504, 511 | 1.37, 1.31 |
| picorv32 + ROM + macro (pico_soc_rf) s1, s11 | 340, 340 | 103, 119 | 443, 459 | 554, 574 | 584, 600 | 1.32, 1.31 |
| picorv32 + array, 6 macros (pico_sa_rf) s1, s2 (*) | 414, 437 | 110, 134 | 654, 629 | 818, 787 | 864, 827 | 1.32, 1.31 |

(*) Raw is bound by an input path (in2reg + apply), not by reg2reg + clock high. SHA-256 s2 and
picorv32 without the macro are shown with today's `observe_period`, which also counts
input-launched paths (822 -> 847 and 701 -> 763 [C]); their raw STA did not change.

Three things are stacked on top of the register paths. The stage-2 headline shows all of them:

```
  pico_sa_rf s1, published 864 rt
    reg2reg + clock high          414 + 110 = 524   what the register paths need
    raw STA                       654               in2reg 243 + apply 411: the reset pin, moved only
                                                    after the last flop's clock has arrived
    raw x 1.25                    818               margin
    observe_period, registers     734               every register-fed pin settled at one sample
    observe_period, inputs        864               every reset-fed pin settled at one sample  <- published
```

- **Margin.** x1.25, of unstated composition.
- **Observability.** `observe_period` sets the published number in 21 of the 22 runs above
  (SHA-256 s1 is the exception, set by the margin). It exists so that lockstep can sample every
  pin at one instant.
- **Input timing.** The vector harness applies inputs at `max(last clock arrival + 2, hold
  plan)` (`src/vec_lockstep.rs:52-53`): 345-411 rt on SHA-256 and the systolic SoC, where the
  hold plan asks for 82-118. The CPU harness uses the hold plan directly
  (`src/clocked_cmds.rs:492`). With the hold-planned delay, raw would be 524 instead of 654 on
  pico_sa_rf s1, and 592 instead of 675 on SHA-256 s1 [E, from the logged terms].
- **Timing weight.** Weight 8 lowered raw STA on all three picorv32 seeds (median 469 -> 406,
  -13%) and on VexRiscv s1 (382 -> 359). On VexRiscv the published number got slightly worse
  (546 -> 557) because the observability bound, not the STA, sets it. CLAUDE.md records only the
  s1 result.

---

## 2. Assessment

### 2.1 What is strong

- **Ground truth is in the loop.** MCHPRS is linked in at a pinned revision
  (`Cargo.toml`, rev 8734f72) and redpiler makes clocked sign-off about 300x faster than the
  interpreted loop [C]. Lockstep found a latched clock pin (ERC.LOOP.3) that "CHECK PASS on the
  bus hid" [C].
- **The DRC/ERC deck is a real second opinion.** It reads the exported block map, never the
  router's grid (`src/drc/mod.rs:1-31`), and it found 31 hard violations on a route the router
  considered clean [C].
- **The Rust side is deterministic.** Speculative parallel search commits strictly in order
  (`src/router/par.rs:1-20`), repair budgets are search pops rather than seconds, and a route
  state hash identifies a route (`src/router/repair.rs:846`). "Bit-identical to master" is a
  usable regression test. That property makes large refactors cheap to verify, and this plan
  leans on it. The multi-macro change landed that way: route hashes unchanged for designs with
  0-1 macros.
- **Repair is transactional**, with an exact-restore assertion behind `AGNI_REPAIR_VERIFY`
  (`src/router/repair.rs:926-947`).
- **The electrical model is derived, not asserted.** Pin `min_strength` and `drive_strength`
  come from a search over the cell's own geometry (`src/celllib/mod.rs:312`, `339`, `376`),
  after one global constant turned out to be the root cause of a whole class of failures [C].
- **Generated macros come with their own proof**: block-level STA (`src/celllib/macro_sta.rs`)
  plus a redpiler corner spot check (`src/celllib/rom.rs:331`), cached by shape. This is the seed
  of both a generator framework and a block abstraction.
- **Timing closure is real**: hold-planned clock high (53-134 rt, against about 450 before),
  timing-driven placement (reg2reg 840 -> ~520), STA validated against measured clock arrival on
  1,601 flops [C].
- **The flow generalises.** Stage 2 (six macros, a new array design, a program checked against
  Python) closed one day after stage 1, with no change to the router or to sign-off [C].
- **The notebook is honest.** Dead ends are recorded with numbers: the vertical approach, the
  clock spine (1,235 vs 717 rt), the fast loop that failed to predict a 12-hour full run [C].

### 2.2 What is structurally limiting

**L1. Configuration is 92 environment variables read at the point of use.**
- 83 `env::var` sites in 20 files. `router/mod.rs` alone reads 40 names, `router/repair.rs` 13,
  `main.rs` 10 [M].
- Several are not tuning but define the design that is produced: `AGNI_3D`
  (`src/placer/mod.rs:38`), `AGNI_MEM_MACRO` (read inside the netlist parser,
  `src/netlist/yosys_json.rs:223`), `AGNI_DFF`, `AGNI_MACRO_PLACE` (panics on a bad value,
  `src/celllib/mem.rs:855-861`), `AGNI_CELL_XOR/MUX`, `AGNI_TARGET_UTIL`.
- 15 are cached in `OnceLock`s (11 in `router/mod.rs`), so they are process-global. Two
  configurations cannot run in one process, which rules out in-process sweeps and config tests.
- Nothing records what was set. Results tables need prose such as "defaults +
  `AGNI_MEM_MACRO=1`".
- **A same-day example [M].** Commit `b7c5807` records that the picorv32 + macro route hash
  "depends on the working directory": `38523fd3fb83e1eb` from an agent worktree,
  `196874ecedb0591e` from the repository root, same netlist, same positions file. The logs show
  a different cause.
  - The worktree run reports 5,755 nets and builds the register-file macro
    (`tmp/mm/hash/p11.log` in the multi-macro worktree).
  - The three root runs report 5,756 nets, never build the macro, and print 160 warnings
    `no cell definition for '$mem_v2', using 1x1x1 placeholder` (`tmp/mm_verify_p11_*.log`).
  - So `AGNI_MEM_MACRO=1` was set in one shell and not in the other.
  - Nothing failed. `cell_def_for` substitutes the NOT cell for an unknown cell type
    (`src/placer/mod.rs:1221-1229`), and `route-bench` reported "0 failed nets" for a CPU
    without its register file. The parser's comment says the flow rejects such a cell
    (`src/netlist/yosys_json.rs:220-221`). Only the gate-level simulator does
    (`src/sim/redstone.rs:230`), and `route-bench` never builds it.
- It also leaks into the checkpoint. The hard-pass fingerprint (`src/router/ckpt.rs:27-95`)
  hashes the grid, the endpoints and five `RouterConfig` fields. It does not cover `AGNI_TUBE*`,
  `AGNI_HARD_BAND` or `AGNI_FULL_STATE_*`, which change hard-pass searches
  (`src/router/mod.rs:1527`, `1579-1592`, `1854`, `4873`, `5259`). A checkpoint can therefore be
  resumed under a configuration that would not have produced it. The module header still says
  the hard pass "reads no negotiation knob", which was true when it was written.

**L2. Two flows share one binary, selected by size.**
- `celllib::is_large` (`src/celllib/mod.rs:114-121`, more than 500 nets) is consulted at 9
  sites: `celllib/mod.rs:153`, `main.rs:549`, `placer/mod.rs:281`, `router/ckpt.rs:88`,
  `router/mod.rs:1951`, `2229`, `2464`, `2476`, `2994`.
- Four more gates use other thresholds: `cells.len() > 1000` (`main.rs:389`), `n > 200`
  (`router/mod.rs:2282`), `AGNI_PAR_MIN_NETS` 500 (`:3040`), `volume > 2000` (`:3187`). A stale
  comment still says "<2000-cell designs" (`:5362`).
- A 499-net and a 501-net design differ in at least eight ways: flop cell (classic or
  falling-edge launch), lever-guard strategy, strict hazard map, pin and source stub depth,
  search windows and tube search, negotiation or sink repair, DRC on or off by default, and the
  die rule.
- Because the gates use different units, there is a third, mixed path: more than 500 nets but
  at most 1000 cells gets the large-path flops and repair with the small-path spacing ladder.
  The weights-draft designs sit there (441-968 cells, 511-985 nets).
- The 7-design suite tops out at 77 nets (mult4) [M], so it only exercises the small path.
  Nothing tracked sits between rom2 (118 cells) and mac (2,408 nets). CLAUDE.md says "80-500
  nets is unmeasured", and the small path is known to break on 615-1,873-net probes [C].
- The large path's only tests are end-to-end runs of 30 s to 12 minutes.
- This matters more from here on. The blocks worth hardening sit right at the gates: a
  processing element of the systolic array is about 630 cells with its share of the
  coprocessor [M], and the weights-draft designs are 441-2,390 cells.

**L3. The router is one 6,212-line module, and its runtime is a serial tail.**
- Physics (`passability`, `:759-919`), search (a 765-line inner function), commit, negotiation,
  repair hooks and 430 lines of failure dumps share one file and one set of types.
- `bounded_fallback` (the large-design flag) appears 49 times across `mod.rs`, `par.rs` and
  `spine.rs`. Search modes travel through thread-locals (`FULL_STATE`, `SINK_FIRST`, six
  diagnostic channels, `:4584-4625`). `src/router` has 22 `static` / `thread_local!` items.
- `mod.rs` has 2 unit tests. A rule cannot be tested without a full route.
- `docs/rule_deck.md` lists six rules that are stricter than MCHPRS needs. That is lost routing
  capacity. Relaxing any of them means editing the 765-line function.
- The time is in the tail (table in 1.6): the largest 8-12% of nets take 90-97% of the hard
  pass, on one thread. Net-level speculation cannot help a net with 500-1,600 sinks.
- With three or four agents working in parallel, a file that most router and timing branches
  touch is also a merge bottleneck [E].

**L4. There is no design database.**
- `Placement` has no die. The die is recomputed by `effective_area` and adjusted by a
  process-global counter (`DIE_GROW_STEPS`, `src/placer/mod.rs:153`, "one process places one
  design").
- `RepeaterPlacement` has no net id (`src/router/mod.rs:85`), so STA re-derives which repeater
  belongs to which net by position, with a fixpoint loop (`net_cell_arrivals`,
  `src/sim/clocked.rs:638-670`).
- `CellLibrary::for_netlist` is called at 13 sites: nine in `src/main.rs`, two in
  `src/clocked_cmds.rs` (`130`, `244`), and one each in `src/sim/fault.rs:476` and
  `src/sim/mc.rs:1103`. The library is a function of net count and environment, recomputed on
  demand, and correctness depends on every call returning the same thing.
- Cell types and pins are strings: 11 `contains("DFF")` checks, 14 other `cell_type` string
  comparisons, and `is_seq` is `t.contains("DFF") || macros.contains_key(t)`
  (`src/celllib/mod.rs:242`) [M].
- Nothing verifies the netlist after import. An unknown cell type survives placement and
  routing (L1).
- The layout exists in five unrelated forms: the router's dense grid, `HashMap<Pos3, Placed>`,
  `HashMap<Pos3, String>`, the deck's `FxMap<Pos3, DCell>`, and the MCHPRS world.
- Consequences: a change to STA or sign-off code needs a full re-place and re-route to test (3.5
  to 12 minutes); the netlist cannot be edited after import (no buffering, no fan-out trees, no
  ECO); nothing can be handed to another tool.

**L5. The technology is code, in several copies.**
- Cells are hand-written Rust block lists with blockstate strings. There are 35 substring
  matches on block strings in 12 files (for example `bp.block.contains("torch")`,
  `src/router/mod.rs:2128`) [M].
- Timing data is thin and scattered: one `delay_ticks` per cell (`src/celllib/mod.rs:510-834`),
  `SETUP = 2` (`src/sim/clocked.rs:564`), `HOLD = -1` (`src/sim/hold.rs:15`), capture pins
  hard-coded to D and E (`src/celllib/mod.rs:248-261`).
- The same facts are restated by hand elsewhere:
  - `tools/gpl/gpl.py:138` `GATE_RT` has 8 cell types. Anything else, including all 15 complex
    cells and the comparator variants, silently gets 2 (`:194`).
  - `gpl.py:145` `IN_RT = 115.0` is "the hold plan of the routed picorv32", applied to every
    design.
  - `examples/gen_complex_lib.py` restates footprints and functions for abc ("Footprint must
    match the celllib definition").
  - Logic functions live in `src/sim/redstone.rs:210-231` and in `examples/agni_complex_map.v`.
- Adding one cell therefore means edits in five to seven places.
- No cell is qualified against the deck. The comparator XOR (`AGNI_CELL_XOR=cmp`,
  `src/celllib/comparator.rs:50`) has unit tests for its function and pin strengths. On its
  first use in a real design it failed sign-off: 586 HARD `DRC.SUP.1`, comparators resting on
  air, on a 968-cell design [M, weights draft, `runs_xc/hw1_s1.log`].
- Redstone physics is implemented at least six times: router `passability`, the DRC model,
  `macro_sta.rs`, the celllib strength search, the macro builder's `check_nets`,
  `sim::mc::verify_physical`, and `lattice/geom.rs`. The deck's independent copy is deliberate
  and valuable. The others are accidental.
- Geometry constants are scattered, and their relationships live in comments: `PORT_ROW_Z` -5
  and `TIER_PITCH` 12 (`src/placer/mod.rs:28`, `35`), grid floor and margins
  (`src/router/mod.rs:940-976`), `TIER_D` 12 and `LOGIC_TIER_MIN_Y` -5
  (`src/celllib/mem.rs:850`, `724`), `ROM_TIER_D` 8 (`src/celllib/rom.rs:38`), spacing 8
  (`src/placer/mod.rs:116-117`), `MACRO_PACK` 0.5 (`src/placer/mod.rs:204`).
- Synthesis: 16 files carry an abc recipe (`src/main.rs:985` and 15 scripts). The reference
  picorv32 netlist is still the 11,531-cell one, although an enable-flop recipe gives 9,175 cells
  and a complex-gate recipe 8,906 [M, counted from the tracked JSON files]. Whether fewer, wider
  cells win after routing is not recorded anywhere.
- Macros repeat the pattern. A new macro kind touches the parser (lowering), `celllib`,
  `sim/redstone.rs` (model), `sim/lockstep.rs` (contents), `sim/clocked.rs` and `sim/hold.rs`.
  The register file accepts only the two shapes in a hand-entered table
  (`src/celllib/mem.rs:794-815`).

**L6. Five timing engines, no constraints, and a published period that is partly a checker
artefact.**
- The engines: sign-off STA (`src/sim/clocked.rs:676-843`), the breakdown and re-route graph
  (`src/sim/timing.rs`, "Same model as `clocked::sta`", and `reg2reg()` "must equal
  `sta().reg2reg`", `:359`), hold (`src/sim/hold.rs`), macro STA (`src/celllib/macro_sta.rs`),
  and the placer's STA (`tools/gpl/gpl.py:148-244`) with its own delays.
- Agreement between them is by comment, plus one print under `AGNI_TIMING`
  (`src/clocked_cmds.rs:220-223`). `timing.rs`, `clocked.rs` and `hold.rs` have no tests.
- The router calls into `sim` for timing (`src/router/mod.rs:2295`): the layering is inverted.
- There are no timing constraints. The clock is the literal port name `"clk"` in the CPU flow
  (`src/clocked_cmds.rs:222`, `487`) and a header line of the vector file in the vector flow.
  There are no input or output delays and no false or multicycle paths. Input timing is a
  property of whichever harness runs the design (1.6), and a reset pin that moves once sets the
  period of the stage-2 design.
- The published period is 1.25-1.66x raw STA (table in 1.6). The evidence in CLAUDE.md is that
  the extra is not needed for correct capture:
  - the STA is not optimistic: clock arrival matches on all 1,601 flops, and per-input cell
    delays are bounded by the model;
  - on t11, running below `observe_period` (670 instead of 737 rt) gave 98 late pins, all
    settled three ticks after the edge, with no wrong D pin and no wrong flop output;
  - on s11, programs still pass at raw + 0.5% (1300 against 1294 rt);
  - the SHA-256 s2 lockstep failure was a late enable pin, "legal for capture"; the fix
    lengthened the period (822 -> 847) so that the checker could see it.
- So the number the project optimises and reports mixes "the circuit captures correctly" with
  "the checker can observe it conveniently". These should be two separate numbers.

**L7. Flat, one pad row, one orientation, one row pitch; macros placed by a legaliser rule.**
- The netlist is one flattened module. The 4x4 array that closed stage 2 is 16 copies of one
  processing element, placed, routed and verified as one cloud of 10k unrelated gates.
- Several macros per design now work. The mechanism is three coupled rules in two languages,
  not a floorplan:
  - a nearest-free-slot search inside the Abacus legaliser (`src/placer/import.rs:319-385`);
  - a push-apart step inside the placer (`tools/gpl/gpl.py:441-486`), whose half-extents encode
    the legaliser's behaviour ("2 spacings: the legalizer clamps x >= sx");
  - a die floor from a packing constant (`src/placer/mod.rs:204`, `293-316`).
- Its own note lists the limits: greedy slots, not a packer; macros cannot stack; a riser strip
  has one orientation (`docs/multi_macro.md` section 5). Stage 3 asks for banks of RAMs, which
  means tens of macros.
- All I/O pads sit on one row in netlist order (`src/placer/mod.rs:400-425`). picorv32's die is
  1,648 wide because 409 port bits at pitch 4 need it [C].
- Cells have one orientation. The row pitch is the deepest cell plus spacing: XOR is 18 deep, so
  every row is 26, while NAND, OR and NOT are 4 deep. A NOT (1 wide) reserves (1 + 8) x 26 = 234
  blocks² (`std_row_pitch` and `padded_mass`, `src/placer/mod.rs:207-239`).
- The placer supports at most two layers (`tools/gpl/gpl.py:306-307`).

**L8. Hard scaling walls.**
- The router grid is dense, one u32 per block of die volume, with a u32 index
  (`src/router/mod.rs:966`). The picorv32 + macro die takes 104 MB (26.0M grid cells for 5,589
  design cells) [M]. At that rate it is about 2 GB per 100k cells, 20 GB per million, with an
  absolute cap near 0.87M cells [E, arithmetic in the appendix].
- The exporter casts dimensions to `i16` (`src/export/mod.rs:266-268`), writes palette indices
  as single bytes rather than varints (`:293`, wrong above 127 palette entries), writes no block
  entities (`:313`, so no barrels), and builds one heap string per block (`:212`).
- The placer defaults to 64 bins per axis (`tools/gpl/gpl.py:252`): fine at 11k cells, too
  coarse at 100k and beyond.
- MCHPRS: the real-server plot (512 x 512 x 384) is already exceeded by every CPU
  [C, `docs/mem_rom.md`]; sign-off uses a TestWorld. CraftGPT's author asks for 32-64 GB of RAM
  to load 439M blocks; this machine has 32 GB [M].

**L9. Flow orchestration and QoR tracking are done by hand.**
- Seven tracked scripts hard-code home-directory paths (for example
  `examples/vexriscv/run_flow.sh:3`, `tools/build_pgo.sh:7`).
- Results live in prose tables in CLAUDE.md and in untracked logs. A notes file with the
  divergence analysis "was lost (tmp/ wiped)" [C]. The three-seed timing-weight-8 data in 1.6 was
  sitting in logs, unrecorded.
- An experiment's identity is which of the 46 binaries, which environment and which seed (L1).
- Peak memory is sampled by process name, so parallel runs of one binary can report each
  other's peak (`docs/multi_macro.md` section 4).
- There is no CI and no `tests/` directory. With no library target, integration tests against
  modules cannot be written.
- 47.8 MB is tracked, most of it generated netlists (the largest is 9.4 MB), plus a `.pyc` file
  (`tools/gpl/__pycache__/fm.cpython-312.pyc`) that shows as modified in agents' worktrees.

**L10. Placement is not reproducible.**
- "GPU gpl is not bit-reproducible at a fixed seed" [C]. Raw STA across seeds on one design
  spreads by about +/-6% (424-482 on picorv32 + macro [M]).
- A placement or timing change smaller than that cannot be judged from one run, while everything
  downstream of the positions file is exact.
- Probable cause [H]: accumulation order in `index_add_` and `scatter_reduce` on CUDA
  (`tools/gpl/gpl.py:89`, `118-132`).

**L11. The tests guard the technology, not the algorithms.**
- Of 138 tests: `sim/mc.rs` 31, DRC ground truth 19, memory 14, primitives 14 + 10, flops 10,
  ROM 9, lattice 14, repair 6.
- None in the placer, netlist, export, `timing.rs`, `hold.rs`, `clocked.rs`, `par.rs`,
  `spine.rs` or `ckpt.rs`, and 2 in the 6,212-line router module.
- This reflects what broke first (physics). The next failures will be in the algorithms and the
  flow, where coverage is thinnest.

**L12. Parked experiments live in the main path.**
- `src/lattice/` (2,640 lines, behind `--fabric lattice`), the clock spine (813 lines, measured
  worse: 1,235 vs 717 rt), `sim/rcon.rs` (unused [C]), negotiation (skipped on large designs),
  the slot annealer (unsupported with macros, `src/placer/import.rs:232`).
- Each adds branches to shared code (for example `prepare_mc`, `src/clocked_cmds.rs:127-146`).
- One of them may matter: an estimate of 0.74M blocks² for picorv32 on the lattice fabric
  exists [C, in the island worktree's notes] against 2.2-4.8M today, and the lattice passed the
  7-design suite in MCHPRS. It has never been run on a large design.

### 2.3 What each limit costs, by roadmap stage

| limit | today | stage 3: TPU-like | stage 4: LLM chip |
|---|---|---|---|
| L1 env knobs | wrong conclusions from unrecorded settings | config per block is impossible | blocks |
| L2 two flows | untested band at 80-2,400 nets | hardened blocks sit at the gates | blocks |
| L3 router monolith and tail | minutes per run | limits block size | top level unroutable flat |
| L4 no database | every check re-routes | **blocks** (no hardening) | **blocks** |
| L5 technology as code | each new cell or macro is surgery | **blocks** (4 device classes queued) | **blocks** |
| L6 timing | 20-40% of the clock left unused | no block timing model | no hierarchical STA |
| L7 flat, no floorplan | 16 copies verified 16 times | **blocks** (RAM banks, tiles) | **blocks** |
| L8 scaling walls | none yet | grid memory | **blocks** (grid, export, MCHPRS RAM) |
| L9 QoR by hand | lost data, hand-run sweeps | slows | slows |
| L10 seed noise | hides gains under 6% | same | same |

---

## 3. Comparison with real EDA and compilers

### 3.1 By abstraction

| abstraction | in production flows | here today | verdict |
|---|---|---|---|
| **Technology description** | A PDK: tech LEF, cell LEF, Liberty, rule decks. Hammer wraps it as a technology plugin (`tech.json`). nextpnr has an architecture API and a chip database: the placer and router ask the architecture about legality and delay | Rust code, with copies in Python (L5) | **Adopt**, redstone-native: data for cells, constants and delays; one Rust rules predicate shared by router, macro builder and extractor; the deck stays independent |
| **Design database** | OpenDB in OpenROAD: every stage reads and writes it, so a flow restarts from any stage and edits the netlist during optimisation | none (L4) | **Adopt** a small serialisable one. Not OpenDB itself: its LEF/DEF model (metal layers, vias, tracks) does not describe a voxel world |
| **One timing engine** | OpenSTA serves placement, optimisation, clock-tree synthesis, routing and sign-off. nextpnr uses one analyser with estimated delays before routing and real ones after | five engines (L6) | **Adopt** as one graph with pluggable wire models. Not OpenSTA or Liberty: redstone delay is an integer tick count with no slew or load dependence, so a native engine is about 1k lines |
| **Timing constraints** | SDC: clocks, input and output delays, false and multicycle paths. Every tool reads the same file | a literal `"clk"`; input timing chosen by the harness (L6) | **Adopt the minimum** in the design file: clock port, per-port input delay; false and multicycle paths only where a design is known to tolerate them |
| **Flow, config, metrics** | OpenLane: a config file, named steps, state between steps, metrics per step. Hammer: namespaced YAML/JSON keys, tool and technology plugins, hooks. OpenROAD-flow-scripts keeps reference metrics and rule files per design, and CI fails on regressions | bash and env (L1, L9) | **Adopt**: design file, run directory, manifest, `metrics.json`, a nightly corpus |
| **Pass manager and IR verifier** | MLIR: passes over typed IR, a verifier between passes, analyses that are invalidated. CIRCT lowers through dialects (FIRRTL, HW, Comb, Seq, SV) | a fixed call sequence repeated in ten subcommands; no verifier | **Adopt the minimum**: named stages over the database with `--from` / `--to`, and a database verifier after each. Not a framework |
| **Hierarchy** | Macro hardening: place and route a block, export an abstract (outline, pins, timing, blockages), place it at the top level like a macro | flat (L7) | **Adopt.** `MacroInfo {timing, kind, tier, keepout}` is already most of an abstract |
| **Floorplanning** | die and rows, macro placement, pin placement on four sides, blockages | implicit: the die from a utilisation rule, pads on one row, macros by a legaliser rule | **Adopt** a floorplan object; prerequisite for hierarchy |
| **Physical synthesis** | buffering and fan-out repair, restructuring after placement | none: the netlist is frozen after import | **Adopt later**, for fan-out trees on the tail nets (L3) |
| **Clock-tree synthesis** | balanced trees to a skew target | the clock is routed as an ordinary 1,601-sink net; its skew is absorbed by the hold plan | **Do not adopt as zero skew**: "zero skew would make the period LONGER" [C]. What is needed is a clock plan per block and a schedule at the top level |
| **Memory compiler** | OpenRAM and DFFRAM generate layout plus timing plus model. Chipyard's MacroCompiler maps logical memories onto available macros (banking, width splitting) | two hand-written generators and lowering inside the parser | **Adopt** as a generator interface plus a mapping pass |
| **Library qualification** | every cell is characterised and DRC/LVS clean before release | unit tests per cell; no deck run per cell (L5) | **Adopt**: every cell and variant passes the deck alone, as a test |
| **Regression farm** | per-design reference metrics, several seeds, dashboards | prose tables (L9) | **Adopt first**; everything else is judged by it |

### 3.2 Existing redstone compilers

From a brief search, not a survey:

- **PERSHING** (Python; Yosys -> BLIF -> place -> route -> world; published at a joke conference)
  and **Dewey**, its C port for speed.
- **v2mc** (Python on pyosys; technology-maps to custom flop primitives; place and route still
  being scoped).
- **LogicLoom** (a mod that loads Yosys JSON and places and routes in game).
- **VLSI-Craft** (combinational only, targets modded redstone).
- **minecraft-eda** (an 8-commit experiment aiming at Yosys + nextpnr).

None of their project pages documents a verified CPU, legality rules checked against a redstone
engine, or timing sign-off. agni-pnr appears to be alone in routing under electrical rules and in
proving the result in the engine at 5-16k cells.

The real yardstick is hand-built: **CraftGPT** has 5,087,280 parameters, 6 layers, a 1,920-token
vocabulary and a 64-token context. Its often-quoted 439M blocks is its bounding box,
1020 x 260 x 1656. A response takes about 2 hours at 40,000x in MCHPRS (sources in A.5). Our
picorv32 SoC's bounding box is 2197 x 17 x 2180 = 81M [C]: a footprint 2.8x that of the whole of
CraftGPT, at one fifteenth of its height, for one small CPU. Density and the third dimension are
where a compiler is furthest behind a patient human.

### 3.3 The missing abstractions, ranked for this project

| rank | abstraction | first needed for | why this rank |
|---|---|---|---|
| 1 | run layer: config, manifest, metrics, farm | now | makes every other decision measurable; two weeks |
| 2 | one timing graph, constraints, and a stated sign-off contract | now | 20-40% of the clock; a prerequisite for block timing models |
| 3 | technology data with characterisation, and a macro generator interface | stage 3 entry | four new device classes are queued (3.4); each is surgery today |
| 4 | design database with a verifier | stage 3 | restart, ECO, hardening |
| 5 | floorplan object with pin assignment | stage 3 | RAM banks and block pins |
| 6 | block abstraction: harden and replicate | stage 3 | the scaling mechanism |
| 7 | physical synthesis: fan-out trees | stage 3 | the routing tail |
| 8 | clock plan | stage 3 | needed once blocks have clock pins |
| 9 | array and datapath generators | stage 4 | placement by construction, abutment |

**What not to import.**
- **MLIR/CIRCT as a dependency.** The netlist arrives at gate level, where multi-level lowering
  has nothing left to lower. The hard problems here are physical. It would add a C++/LLVM build
  on Windows.
- **OpenDB, LEF/DEF and Liberty as internal formats.** They encode assumptions (metal layers,
  slew and load tables) that redstone does not have. A Liberty file is still worth *generating*
  for abc.
- **nextpnr or VPR as the router.** They route on a fixed resource graph. The island-fabric
  experiment tried exactly that formulation and came out at 3-13x the maze router's area [C].
  The lattice fabric is the open variant of the question (L12).
- **Zero-skew clock trees.**

### 3.4 What the two device studies add

**`docs/primitives.md` (merged)** treats redstone as a process node and measures its devices on
three engines (interpreter, redpiler, optimised redpiler). For the architecture it changes four
things:

- **The "process" has a version and measured device rules**: two state-holding devices
  (repeater, comparator), a minimum symbol width of 2 rt, tick priority deciding same-tick races,
  no pistons, no working observers, no torch burnout. These are exactly what a technology
  description should contain, and what STA and the deck should read rather than restate.
- **Four device classes are queued**, ranked by the study: a delay-line weight-stream macro, an
  analog container ROM, analog 4-bit arithmetic cells, and pulsed-latch registers. Under today's
  structure each means a new `MacroKind`, a new lowering in the parser, a new simulator model, a
  new lockstep hook and new timing fields (L5). This moves the generator interface and the
  sequential timing model to the front of stage 3.
- **Analog signals are a new class of net.** "A port carries a level rather than a bit", and
  "an analog net may not contain more dust than its margin, and no repeaters". The netlist has no
  net classes, the gate simulator is boolean (`values: Vec<bool>`, `src/sim/redstone.rs:18`), and
  the router's strength model is a threshold, not an exact attenuation. This is decision 6.
- **Simulation cost becomes a design metric.** "Every element of a running delay line is an
  event every 2 rt." That is fine for kilobits. At megabits it dominates (5.3). Storage density
  now has two axes: blocks per bit, and events per tick.

It also confirms two exporter gaps: no `BlockEntities` (barrels), while composter levels 0-8 are
plain block state and could be written today.

**`docs/weights_3way.md` (draft)** builds one 16x16 layer three ways and measures all of them
through sign-off. Its conclusions so far:

- ROM plus MAC lanes is the only approach that reaches stage 3 and 4 sizes. Hardwired weights
  cost about 220x the blocks per int8 weight and stop being routable near 10^4 weights.
- Ternary weights with int8 activations are the best lane: 31k against 157k blocks per MAC per
  cycle, 2 bits per weight instead of 8, the same period. The price is accuracy, so it needs
  quantisation-aware training.
- No custom in-ROM compute macro: the popcount dominates and has to be logic, because signal
  strength combines by max, not by sum.
- A fit for wire-bound designs: period is about 60 + side / 4 rt. This is the same square-root
  law as the period-against-size data in A.4, measured independently.

The two studies do not yet agree on the next memory cell. The primitives study ranks a dynamic
delay-line stream first. The weights draft assumes static ROM slices next to each lane and names
density (a two-plane ROM, the analog container cell) as the remaining lever. They should meet in
one table: blocks per bit, events per tick, access time, and bits delivered per lane per cycle.

---

## 4. What "MUCH better" means: six measurable goals

Each goal is a number a run can print. "Today" values are from 1.6 and CLAUDE.md. Targets are
proposals [E].

| # | goal and how to measure it | today | stage 3 target | stage 4 target |
|---|---|---|---|---|
| G1 | **Capacity and runtime**: largest design passing full sign-off; wall time and peak RAM | 15.8k cells with 6 macros in 9-10 min, 1.9 GB; 12.9k cells without macros in 10.5-12.2 min, 1.6 GB [C]. Flat cap about 0.87M cells | 30k cells flat in 15 min, 4 GB; 100k cell-equivalents with blocks in 30 min | 10^6 cell-equivalents, at least 90% in replicated blocks, in 2 h and 16 GB |
| G2 | **Clock**: per design, three numbers: raw STA, the minimum period that passes in MCHPRS, the published period; median of 3 seeds | published / raw = 1.25-1.66 (median 1.38, 22 runs). picorv32 + macro 632 (raw 469), VexRiscv + macro 541 (raw 382), SERV 577 (raw 364), SHA-256 844 (raw 657), pico_soc 815, systolic SoC 827-864 (raw 629-654, register paths 524-571) | published at most 1.10 x raw; picorv32 + macro at most 500; systolic SoC at most 650 | a hardened MAC tile at most 250; array period at most tile period plus one boundary stage |
| G3 | **Density**: die blocks² per standard cell; bounding blocks³ per cell; blocks³ per stored bit | 386-432 blocks² per cell at padded utilisation 0.8 [M]; 7.0k blocks³ of bounding box per cell (pico_soc); ROM about 57 blocks³ per bit (48 in the array; 18-36 is its placed blocks per bit) [M, `docs/dense_rom.md`], register file 186 placed blocks per bit [C] | at most 250 blocks² per cell; weights at most 5 blocks³ per bit | at most 150 blocks² per cell per layer on 4 or more layers; weights at most 2 blocks³ per bit, static |
| G4 | **First-pass success**: share of (design, seed) pairs that pass full sign-off from a design file containing only design facts | every recorded run on the merged flows passes (16 in the defaults table, 7 multi-macro [C]), but macro designs need `AGNI_MEM_MACRO=1`, and 80-2,400 nets is covered only by the weights draft | at least 95% over a 20-design corpus x 3 seeds, no env | the same over blocks and tops |
| G5 | **Time to a trustworthy verdict**: (a) a sign-off-only change, (b) a router change on a proxy, (c) the whole corpus | (a) a full rerun, 3.5-12 min per design; (b) no tracked proxy between 118 cells and 2,408 nets; (c) by hand, hours, and 3 seeds are needed against +/-6% noise | (a) under 60 s from a saved database; (b) under 2 min; (c) unattended overnight with a report | ECO re-route of under 1% changed nets in under 30 s |
| G6 | **Fidelity**: escapes (pass every static check, fail in MCHPRS) and false alarms (fail lockstep, work) | no open escape known. One on record (ERC.LOOP.3, found by lockstep, now a deck rule). Two false alarms (the s11 late pin, SHA-256 s2's late enable pins), both resolved by lengthening the period. One silent pass of a broken design at route level (L1). Truth is un-optimised redpiler in a TestWorld | 0 escapes over corpus x seeds at margin 1.10 or less; every escape becomes a deck rule with a micro-test; unknown cells are errors | the same per block, plus one whole-chip run on optimised redpiler |

Notes:
- **G2 is the cheapest to move.** It needs a decision (6.7) and a few reruns, not new algorithms.
- **G3 has three independent levers already in the tree**: row pitch (the comparator XOR and MUX
  cells are 7 and 8 deep against 18 and 14; opt-in, and the XOR needs a support-block fix first,
  L5), spacing and utilisation (0.95 gave 606 against 627 rt on one seed [C]), and a second
  layer (half the footprint, and 504-511 rt against 622-650 [C]).
- **G4 should also track two leading indicators** that already appear in logs: hard-pass failures
  (13-92 per design) and repair effort. A pass that needed 235 branch rip-ups (picorv32 s1) is
  closer to failing than one that needed 24.

---

## 5. Long-term plan

### 5.1 Target architecture

```
  design file ----> Config (typed, hashed), constraints ------------------+
  tech/<node>/ ---> Tech: rule parameters, geometry, cells, generators ---+
                                                                          v
  Verilog / Chisel -> synth -> import -> map (memories -> generators) -> [ Design DB ]
                                                                          |  netlist: typed, with block instances
          every arrow below reads and writes the DB;                      |  floorplan: die, tiers, rows, macros, pads
          a verifier runs after each stage;                               |  placement; routes as per-net trees
          any stage can be the start or the end of a run                  |  one timing graph; palette-indexed layout
                                                                          v
  floorplan -> place (gpl or built-in) -> legalize -> opt (fan-out trees) -> route -> extract
            -> sign-off (DRC, STA, hold) -> export -> MCHPRS (every pin slow, all state at speed)
                                               |
                 harden: freeze a signed-off DB into a Block
                         {outline, pins, timing arcs, keep-out, layout, model, proof record}
                                               |
                 a top-level design instantiates Blocks; generated macros are one kind of Block

  every stage -> metrics.json + manifest -> QoR store -> regression farm (corpus x seeds)
```

What does not change: the maze router as the leaf engine, the deck, the MCHPRS harnesses,
Yosys, and the Rust/Python split for global placement.

### 5.2 Phases

Effort is in focused engineer-weeks or agent-weeks [E]. Parallel worktrees shorten the calendar
time; integration is the bottleneck. Stage 2 is done, so phase 0 starts from a stable point.

#### Phase 0: measure and unify (start now, 3-4 weeks)

Changes, in order:
1. **Config and manifest.** One typed `Config` in a new `src/config.rs`, loaded from a design
   file, CLI flags and, for one release, the old `AGNI_*` names through a single table. Thread it
   through `CellLibrary::for_netlist` (`src/celllib/mod.rs:151`), `PlacerConfig` and `tiers()`
   (`src/placer/mod.rs:38`, `116`), `RouterConfig` (`src/router/mod.rs:223`) absorbing the 15
   `OnceLock` getters, `repair::Cfg::from_env` (`src/router/repair.rs:59`), `mem::macro_tier`
   (`src/celllib/mem.rs:855`) and `lower_memories` (`src/netlist/yosys_json.rs:222`). Print the
   resolved config and its hash at the top of every log; put the hash in the checkpoint
   fingerprint and in both placer JSON files.
2. **`metrics.json` and a flow driver**: one command runs export, gpl, route, sign-off and
   simulation into a run directory. This replaces the `flow.sh` family.
3. **Corpus and farm**: 15-20 designs x 3 seeds, nightly, with a report against a baseline that
   shows the seed spread. The corpus is mostly already in the tree or in the open branch: the 7
   small designs, tinycpu, romseq, rom2, the fifo probes (615, 1,036 and 1,873 nets), the
   weights-draft designs (441-6,234 cells), mac, SERV, picorv32 with and without macros,
   VexRiscv, SHA-256, pico_soc, pico_soc_rf and pico_sa_rf.
4. **Clock contract** (investment 2): the at-speed state check, the input-delay rule, the
   margin sweep, the timing-weight sweep. All on saved placements.
5. **One flow**: flip each size gate to the large-path value for all sizes, one at a time, judged
   by the farm; fix what breaks (2-deep stubs broke shift8 [C]); then delete the small path.
6. **Crate split**: `lib.rs` plus a thin binary; STA, hold and timing move out of `sim/`;
   lattice, spine and rcon go behind cargo features.

Dependencies: 1 before everything; 3 before 5.
Risks:
- Threading the config through the router touches 40 knob sites in a file that open branches
  also touch. Do it when no router branch is open.
- Tiny designs may get larger or slower on the unified flow. Accept that, or keep one small-die
  rule as explicit configuration.

Success:
- no `env::var` outside `config.rs`, and an unknown cell type is an error;
- route hashes unchanged on the corpus after step 1;
- G4 measured for the first time between 80 and 2,400 nets;
- published / raw at most 1.10 on the reference designs.

#### Phase 1: technology and floorplan (entry to stage 3; 1-2 months)

1. **Technology description v1** (`tech/<node>/`): geometry constants, rule parameters and the
   cell table as data. A characterisation step measures each cell in MCHPRS (truth table,
   per-arc delay, pin strengths, setup and hold windows), runs the deck on it alone, and caches
   the result by structure hash. The pieces exist as tests today: `port_strength_model`,
   `comb_cell_delays_vs_model`, `dff_capture_window`, the ROM timing cache, and now
   `prim_device_delays`. Generated from it: the Liberty file for abc, cell delays in
   `problem.json` (deleting `GATE_RT`), and the gate functions for the reference simulator.
2. **One timing graph** in `src/timing/`: built once from the netlist and library arcs, with a
   pluggable wire model (placement estimate, routed, ideal) and the constraints from the design
   file. Setup, hold, the breakdown and the router's timing pass become queries. The old
   sign-off STA stays until the new engine reproduces its reports on the corpus.
3. **Macro generator interface**: match a memory request, build geometry, give timing arcs, give
   a simulation model, name what lockstep can observe. Port the register file and the ROM. The
   first new clients are whatever the reconciled device table (3.4) ranks first, and the
   column-mux ROM the roadmap names next. Memory mapping moves out of the parser into its own
   pass, with banking as an option.
4. **Floorplan object**: die, tiers, rows with a height class, macro placements, pad assignment
   on four sides ordered by connectivity, keep-outs. The three multi-macro rules (L7) move into
   it and are exported to gpl as fixed macros. Banks of identical macros are placed by a
   directive, not discovered by an analytic placer and a greedy legaliser.
5. **Density experiments under the farm**: comparator XOR and MUX (row pitch 26 -> 16-18),
   rows by height class, x spacing 8 -> 6, utilisation 0.9-0.95, the enable-flop and
   complex-gate synthesis recipes.
6. **Router split, step 1**: `rules.rs`, `grid.rs` and `diag.rs` out of `mod.rs`, hash-identical;
   then a per-net time profile of the tail, and the first structural fix it points to.

Risks:
- Characterisation must reproduce today's hand-entered numbers, or the corpus re-baselines.
- Per-arc delays change STA (they should only shorten it).

Success:
- adding a cell is one structure and one definition;
- G3 at most 250 blocks² per cell;
- the tail's share of hard-pass time is printed for every run.

#### Phase 2: blocks (stage 3, TPU-like; 2-3 months)

1. **Design database on disk**: netlist, floorplan, placement, per-net route trees (repeaters
   owned by nets), layout store. `signoff --db` and `route --db --from repair` follow.
2. **Hardening**: freeze a signed-off database into a Block: outline, pins on chosen faces,
   timing arcs including clock insertion delay, keep-out per level, a layout reference, a model
   (its own netlist), and a proof record. Generated macros become one kind of Block.
3. **Hierarchical import**: keep marked modules as instances.
4. **Top-level flow over blocks**: placement by array directives or analytic; inter-block routing
   (the maze router first; a structured bus router if measurement favours it); a clock plan (each
   block's clock pin has a characterised insertion delay, and the top level schedules them);
   hierarchical STA from block arcs; lockstep on block boundary pins with sampled internals.
5. **RAM generators** (1RW and 1R1W with banking) and the pulsed-latch register bank, as clients
   of the generator interface and of a general sequential timing model.
6. **Router**: regions routed concurrently; a sparse or tiled grid with a 64-bit index.
7. **ECO**: a netlist delta marks nets dirty and the repair tiers re-route them.

**Pilot**: the 4x4 systolic array as 16 instances of one hardened processing element, from the
same RTL as the flat version. The flat baseline is already measured: 15,763 cells, 864 / 827
rt, 537-592 s, die 2496² [C]. One element is about 630 cells, the size of designs that close at
184-239 rt in about 30 s [M, weights draft]. This is the cheapest experiment that decides
decision 4 with data.

Risks:
- A block that passes alone but fails in context: routing over the block that couples into its
  top level, a wrong clock-arrival assumption, pad strength. The mitigation is cheap: the deck
  runs flat on the assembled layout (2.9M elements in 3.8 s), and lockstep runs at the top.
- The abstract may turn out too coarse for timing between blocks; registered block boundaries
  avoid the question at first.

Success:
- G1: 100k cell-equivalents in 30 minutes;
- array period at most tile period plus a boundary stage;
- a sign-off-only rerun under 60 s.

#### Phase 3: tiles at scale (stage 4, LLM chip; 3-6 months)

1. **Array and datapath generators**: placement by construction, connection by abutment, blocks
   stacked in y, vertical buses from the verified primitives in `docs/routing_primitives.md`.
2. **Memory at scale**, following the two device studies: a static dense store, stacked tiers,
   composter or block-entity export.
3. **Layout store and exporter for 10^8 blocks**: palette-indexed chunks, a streaming writer,
   varint palette indices, several files when one dimension outgrows the format.
4. **Simulation strategy**: optimised redpiler with port-level checks for whole-chip runs,
   lockstep per block, an event budget per tick as a design constraint, a RAM budget for MCHPRS.
5. **Front end for generators**: Chisel through firtool as an option (decision 5).

Risks, to retire early and cheaply:
- **MCHPRS capacity and speed at 10^8 blocks.** Build a synthetic array of an already-verified
  tile, 10^7 to 10^8 blocks, and time it on optimised redpiler. An afternoon, as soon as phase 0
  is done, and it needs most of this machine's memory to itself. *Measured 2026-12-23
  (docs/capacity.md): copies of signed-off builds up to 75M placed blocks, 4.4 GB optimised; the
  sign-off mode ends near 110M blocks on 31 GB.*
- **The weight store.** Decide on events per tick as well as blocks per bit.

Success:
- one transformer layer compiled and verified;
- tokens per hour in simulation;
- blocks per parameter.

### 5.3 What an LLM-chip-scale design needs

**Logic.** A 4-lane int8 MAC is 2,367 cells and a processing element of the systolic array about
630 [M], so about 600 cells per int8 lane. 64 lanes are roughly 40k cells and 256 lanes roughly
150k [E]. A ternary lane of the weights draft is about 1,450 cells and does 16 MACs per cycle,
so 256 of them are about 370k cells [E].

| | 64 int8 lanes, flat | 256 int8 lanes, flat | 256 lanes as 256 x one hardened tile |
|---|---|---|---|
| die at 410 blocks² per cell | 16M blocks² (4k x 4k) | 62M (7.9k x 7.9k) | the same or less, by construction |
| router grid, 12 levels | 0.8 GB | 3 GB | one tile: megabytes |
| place-and-route time | 30-60 min [E] | hours [E] | one tile in under a minute, plus the top level |
| period | about 1,100-1,600 rt [E] | 2,000-2,800 rt [E] | about 200-320 rt inside the tile (441-2,390-cell designs close at 184-435 [M, weights draft]) |
| verification | every lane separately | every lane separately | one tile proven once; top-level interfaces |

The roadmap asks for 400-700 rt at stage 4. Flat place and route misses that by 3-6x on wire
length alone. Hierarchy is required for the clock target, not only for capacity.

**Weights.** Bounding volume per bit [C, `docs/primitives.md`, `docs/mem_rom.md`, weights
draft], and what three model sizes cost:

| store | blocks³ per bit | 1M int8 weights | 5.09M ternary weights | 5.09M int8 weights (CraftGPT's count) | static? | events per rt at 1M int8 weights |
|---|---|---|---|---|---|---|
| ROM R1 (today) | about 57 [M: 858 x 1083 x 4 for 1024 x 64 on pico_lm; 18-36 is placed blocks per bit] | about 456M | about 580M | about 2.3G | yes | 0 when idle |
| wave ROM (`docs/dense_rom.md`) | 9.85 [M: 197 x 12 x 273 for 1024 x 64 in 4 planes; 6.0 in the array]; as the tape bank, 32 bits x 3,584 words read in order, 10.13, or 11.1 as a chip pays it [M] | about 79M | about 100M | about 401M | yes | 0 when idle; about 620 per rt during a read of one 1024 x 64 macro [E] |
| container analog ROM [E] | about 5 | about 40M | about 51M | about 204M | yes; free in redpiler | 0 |
| repeater delay line | 4 | 32M | 41M | 163M | no | about 4M [E] |
| comparator delay line | 1 | 8M | 10M | 41M | no | about 2M [E] |
| locked-repeater latch array [E] | 4-12 | 32-96M | 41-122M | 163-490M | yes | 0 when idle |

For scale: CraftGPT's whole bounding box is 439M, and this machine's 32 GB is the low end of
what its author recommends for loading it.

- With today's ROM and int8 weights, a model of CraftGPT's size does not fit in any sense.
  Even with ternary weights the ROM alone (580M) is larger than CraftGPT's whole machine. The
  wave ROM (`docs/dense_rom.md`) brings it to about a quarter of that box.
- The dense dynamic stores pay in simulation instead. Millions of events per tick, against
  today's 15k-57k rt/s on designs with 1-3M elements and low activity, means a megabit delay line
  is a stage-3 device, not a stage-4 one [E]. Static dense storage is the stage-4 question.
- So the model size for stage 4 should be chosen from three numbers together: bits per weight,
  blocks per bit and events per tick, after the MCHPRS capacity test.

**Time per token.** The roadmap's estimates (64 MACs at 700 rt is about 35 min per token, 256
at 400 rt about 5 min) correspond to parameters / simulation rate of about 192 s, for example
5.1M parameters at about 26k rt/s. That is today's rate on 5-13k-cell designs. The rate at
10^8 blocks is not measured. The weights draft's ternary lanes do 16 MACs per cycle each, which
divides those times by 16 if the weights can be delivered that fast.

**The third dimension.** CraftGPT is 260 blocks tall; our designs are 12-21. MCHPRS allows 384.
With blocks as the unit, stacking is a floorplan decision rather than a 3D placement algorithm.

### 5.4 The five highest-leverage investments

**1. Run layer (about 2 weeks).**
- What: `src/config.rs`; a run manifest (git revision, config hash, netlist hash, placer version
  and seed, positions hash, route hash); `metrics.json` with the fields the scripts grep for
  today; a results store; a farm command; a corpus.
- Why first: every number in this review that matters (the tail, the period decomposition,
  timing weight 8 on three seeds, the cause of the "working directory" hash) was sitting in
  logs, unrecorded or misread. The project's own verdict that "iteration speed is the
  meta-problem" [C] is still true, one level up: single runs are fast enough now; it is verdicts
  that are slow.
- Payoff: G4 and G5 become measurable; L1, L9 and L10 close; "one flow" (L2) becomes a sequence
  of safe A/Bs.

**2. Clock sign-off contract (1-2 weeks, mostly reruns).**
- What:
  - a two-speed sign-off: every pin against gate level at `observe_period` (structure), then
    every flop output, macro content and port at speed (timing); `AGNI_LOCKSTEP_SETTLE` already
    counts wrong D pins and wrong flop outputs;
  - one input-delay rule for both harnesses (the hold plan, as the CPU harness does), then
    per-port constraints in the design file;
  - the minimum passing period per design by sweep (`--sweep-rt` exists), tracked as a ratio to
    raw STA, and the x1.25 margin replaced by that ratio plus a fixed guard;
  - the timing-weight sweep finished.
- Payoff [E], on existing routes and assuming the effects compose:

  | design | published today | raw x 1.10 | register paths x 1.10 | also with timing weight 8 |
  |---|---|---|---|---|
  | picorv32 + macro (median) | 632 | 516 | 516 | 447 |
  | VexRiscv + macro | 541 | 420 | 420 | |
  | SERV | 577 | 400 | 400 | |
  | SHA-256 | 844 | 723 | 613 | |
  | systolic SoC s1, s2 | 864, 827 | 719, 692 | 576, 628 | |

  "Register paths" is reg2reg + clock high. It becomes the raw period on SHA-256 and the
  systolic SoC once inputs are applied at the hold-planned delay.
- Risk: the margin may be covering something real. That is what the sweep is for. A design that
  first fails at raw + 2% says so directly.

**3. Technology as data, and one timing graph (4-6 weeks).**
- What: phase 1, items 1-3.
- Payoff: L5 and L6 close. The four device classes from the primitives study become library
  entries. Every cell variant is deck-clean before a design meets it. Density experiments
  become configuration changes. The placer stops using picorv32-derived constants for every
  design.

**4. Design database and blocks (6-8 weeks).**
- What: phase 2, items 1-4, piloted on the systolic array.
- Payoff: G1 at stage 3 and 4, G2 for arrays, G5(a). It is also the only investment that reduces
  verification cost per cell.

**5. Router decomposition and the tail (about 4 weeks, in slices).**
- What: split by responsibility, each step proven by identical route hashes; a per-net profile;
  then one of fan-out trees (repeater buffer cells inserted after global placement, so that no
  net has more than a few dozen sinks), trunk planning for multi-sink nets, or per-sink
  speculation inside one net.
- Payoff: the hard pass is 56-85% of total run time, and 90-97% of it is the tail. Halving the
  tail gives 25-40% shorter runs. Replacing the 765-line function's embedded rules with a rules
  module makes the six over-conservative rules individually testable.
- Caveat: I do not know whether the tail is a few very large nets or several hundred long
  two-pin nets. The fix differs. The profile comes first (quick win 4).

### 5.5 Refactors to do before the code grows further

In order. Each is checkable by identical route hashes on the corpus.

1. **A `Config` threaded everywhere** (`src/config.rs`; 83 call sites in 20 files). Before open
   branches add more knobs.
2. **Library crate plus a thin binary; a `timing` module outside `sim`.** `sim/timing.rs`,
   `sim/hold.rs` and `sim/clocked.rs:562-843` move. This removes the router-to-sim dependency
   (`src/router/mod.rs:2295`) and allows integration tests.
3. **Typed cell kinds resolved once at import** (gate with its function, flop with enable and
   launch edge, macro id, probe) and pins as indices, with a verifier that rejects an unknown
   type. This removes the 25 string comparisons on cell types, the `u32::MAX` port sentinel and
   the placeholder fallback (`src/placer/mod.rs:1221`).
4. **Memory lowering out of the parser** (`src/netlist/yosys_json.rs:211-436`) into a mapping
   pass that sees the config and the library. This removes the netlist-to-celllib dependency
   (`:322`).
5. **`RoutingResult` as per-net trees**, with repeaters owned by nets, serialisable. This removes
   the positional re-derivation in STA (`src/sim/clocked.rs:638-670`).
6. **Router split**: `rules.rs` (passability, path invariants, hazards, pin claims), `grid.rs`,
   `search.rs`, `negotiate.rs`, `diag.rs`. Replace `bounded_fallback: bool` with a policy struct
   derived from the config, and the thread-local mode flags with fields on a search context.
7. **Feature-gate or delete parked paths**: lattice, clock spine, rcon, and negotiation once
   "one flow" lands.
8. **One palette-indexed block store** shared by cells, macro builders, export and the deck's
   input, in place of block strings and substring tests.

### 5.6 Dependencies

```
  config + manifest --> metrics + farm --> one flow ----------------------------+
        |                    |                                                  |
        |                    +--> clock contract (state check, constraints,     |
        |                         sweeps, timing weight)                        |
        v                                                                       v
  crate split --> timing module --> one timing graph <------ tech data + characterisation
                                         |                          |
                                         |                          +--> generator interface --> new device classes
                                         |                          +--> density experiments
  router split (hash-identical) --> tail profile --> tail fix --> region-parallel routing
                                         |
  floorplan object (macros, pads) -------+
                                         v
                                   design database --> hardening --> hierarchical flow --> tiles at scale
```

### 5.7 How the three studies land

- **Several macros per design, and the systolic array** (merged). The three macro rules are the
  natural first contents of a floorplan object, and the separation rule should be exported to
  gpl as data so that it exists once. The flat array is the baseline for the hardening pilot.
  Its open items line up with this plan: greedy macro slots (floorplan), the export-at-8,
  route-at-4 mismatch (one flow, hand-off guard), and a period bound by the reset pin (clock
  contract).
- **Device primitives** (merged). Its catalogue is the first draft of the technology
  description's device section, and its three-engine harness is the right place to run a
  cross-engine check of a whole design. Its ranked cells are the first clients of the generator
  interface.
- **Weights three-way** (draft). Its designs fill the corpus gap between 118 cells and 2,408
  nets. Its result picks the storage architecture and the precision. I would add events per
  tick and bounding blocks³ per bit to its table, and reconcile it with the primitives ranking
  (3.4).

---

## 6. Decision points

### 6.1 Configuration: environment knobs or a design file?

| option | for | against |
|---|---|---|
| A. Keep env | nothing to build; quick for a one-off A/B | L1: unrecorded, process-global, 92 and growing; cannot be set per block; already misattributed a result |
| B. A typed design file with one `Config` struct | recorded, hashable, diffable, per-block; tests and sweeps can run in-process | about a week; touches 20 files |
| C. Both for good | flexible | two sources of truth |

**Recommend B**, with env accepted for one release through a single mapping table that warns.
On format: the typed schema matters more than the syntax. YAML or JSON matches Hammer; TOML
matches the Rust toolchain. One caution on YAML: the long-standing `serde_yaml` crate was marked
deprecated by its author in 2024, so check the current state before choosing it. A sketch:

```toml
[design]
top = "pico_sa"

[[clock]]
port = "clk"                             # today the literal "clk" (clocked_cmds.rs:222)

[[constraint]]
input = "resetn"
delay = "hold-plan"                      # today: chosen by the harness (411 rt in the vector flow)

[technology]
node = "mchprs-8734f72"                  # rule deck + device data + cell library version
library = "std8"                         # or "std8+complex", "std8+cmp"
flop = "fall"                            # today AGNI_DFF plus a net-count rule

[synthesis]
recipe = "seq"                           # one named preset instead of 16 recipe files
memories = { rom = "macro", regfile = "macro" }   # today AGNI_MEM_MACRO, read in the parser

[floorplan]
layers = 1                               # today AGNI_3D
target_util = 0.8                        # today AGNI_TARGET_UTIL
macro_placement = "tier"                 # today AGNI_MACRO_PLACE

[place]
engine = "gpl"
seed = 1
timing_weight = 5

[signoff]
hold_margin_rt = 16
sta_guard = 1.10                         # today --sta-margin 1.25
at_speed = "state"                       # every flop, macro and port; "pins" = today's rule
```

What would change my mind: nothing I can see. This is the least controversial item here.

### 6.2 Flow framework: a Hammer plugin or our own driver?

| option | for | against |
|---|---|---|
| A. Hammer tool plugins (synthesis, place and route, sign-off) plus a redstone technology plugin | Chipyard generators (Rocket, accelerators) arrive with a ready flow; its memory-compiler interface maps memories to our macros; hierarchical flow management exists | Python and a Linux-first toolchain on a Windows machine; ASIC assumptions throughout (LEF, GDS, Liberty, SDC, microns, power straps); an adapter to maintain; little help with our actual problems |
| B. Our own thin driver, about 500 lines of Rust | fits; fast; no dependency | one more thing we own |
| C. B now, with key names and stage boundaries chosen so that a Hammer plugin is a thin wrapper later | keeps the door open at no cost | slight naming discipline |

**Recommend C.** What would change my mind: a decision that stage 3 or 4 designs will come from
Chipyard. Then the plugin pays for itself, and it should be built on top of the database stages
rather than on today's subcommands.

### 6.3 Global placement: keep the Python GPU placer, or go Rust-only?

Facts [M]: gpl takes 2-10 s of a 200-730 s flow and 5-26 MiB of GPU memory. Its largest
contribution, timing-driven placement, was found quickly because it is a few hundred lines of
PyTorch. Its costs are non-determinism (L10), duplicated technology data (L5), a rule shared
with the legaliser by comment (L7), and a two-process hand-off (1.3).

| option | for | against |
|---|---|---|
| A. Keep it as it is | no work | L10, L5 and L7 remain |
| B. Keep it, tighten the contract: delays and fixed macros come from `problem.json`, the config hash is checked on both sides, a determinism fix or archived positions | cheap; keeps the fast research loop | still two languages |
| C. Port to Rust on CPU | deterministic, one binary; at these sizes the GPU buys little | 1.5-2k lines of numerical code; freezes an algorithm that is still moving (timing weight, macros, 3D) |
| D. Rust on GPU | one language and fast | immature stack for FFT-based density; highest cost |

**Recommend B now, and decide on C after hierarchy lands.** With blocks, each placement problem
stays under 20-30k cells, where a CPU port is comfortably fast and the algorithm will have
settled. What would change my mind: the determinism fix failing (then archive positions as the
artefact of record, which is what the studies already do in practice), or flat designs above
100k cells becoming a goal (then the GPU matters and A/B stays).

### 6.4 Scale: flat or hierarchical?

| option | for | against |
|---|---|---|
| A. Flat, with a faster router and a sparse grid | no new abstraction; arbitrary logic | caps near 0.87M cells; the period grows with the die side (5.3); every copy of a tile is verified again; runtime is tail-dominated |
| B. Hierarchical: harden and replicate | compile and verify once per unique block; short wires; parallel by construction; matches the regular target designs | needs the database, pin assignment, block timing models and a clock plan; some area lost at block boundaries |
| C. Tiled flat: partition a flat netlist into regions, route regions in parallel, stitch | no RTL discipline needed | all of B's machinery without the reuse; stitching is the hard part |

**Recommend B as the scaling mechanism**, with the flat flow as the leaf engine up to 30-50k
cells, where it is proven. Do the region-parallel part of C later, inside the router, for large
leaves. What would change my mind: the systolic-array pilot showing that a hardened tile loses
more than about 20% in area or period against the flat version.

### 6.5 Front end: MLIR/CIRCT integration?

| option | for | against |
|---|---|---|
| A. Yosys JSON only | works today | Verilog only |
| B. Chisel through firtool to Verilog, then Yosys (with sv2v or a SystemVerilog front end where needed) | generators for arrays and datapaths; no coupling: it is one more recipe | another toolchain to install; firtool's output needs the right lowering options for Yosys |
| C. Consume CIRCT's hardware dialects directly | keeps hierarchy and memories as first-class objects | an MLIR/LLVM build dependency; we would rewrite what Yosys gives us |
| D. Make our own IRs MLIR dialects | elegant | very large; no physical-design ecosystem to plug into |

**Recommend A plus B when a Chisel design is wanted; not C or D.** Borrow two ideas instead: a
verifier that checks database invariants after every stage, and named passes with declared inputs
and outputs. What would change my mind: needing memories and hierarchy to arrive intact from a
generator in a way Yosys cannot keep. Then C, for the import stage only.

### 6.6 Analog and strength-based compute: how far?

The primitives study retired most of the device risk: subtract, max and saturating add are exact
on all 256 input pairs, and behaviour is identical on all three engines. The weights draft adds
a limit: there is no cheap analog accumulate (strength combines by max), so sums stay in logic.
The remaining risk is in the compiler.

| option | what it means | cost |
|---|---|---|
| A. Digital only | strength stays a routing constraint | none; leaves 4-24x memory density unused |
| B. Analog inside generated macros, digital at every pin | weight stream, container ROM with a column ADC, comparator XOR and MUX cells | the generator interface; a multi-valued model inside macros; composter or block-entity export; comparator rules in the deck |
| C. Analog also inside hardened datapath tiles, connected by abutment or templates | 4-bit analog compare, max and threshold in an array tile | as B, plus level-typed ports on blocks and a multi-valued reference simulator for those tiles |
| D. Analog nets as first-class citizens of the maze router | any net may carry a level | net classes in the netlist, exact-attenuation routing, a 16-valued simulator and lockstep, analog STA: every layer changes |

**Recommend B now and C only if the weights study shows that low-precision networks are the
target. Not D.** The rule to hold: an analog level never crosses the general router. It exists
only where geometry is fixed by a generator and proven once. What would change my mind: a
measured several-fold win at the system level that cannot be captured inside a tile.

### 6.7 The sign-off contract

Two questions sit under every clock number in the project.

**What does "passes at period P" mean?**

| option | meaning | effect |
|---|---|---|
| A. Every pin equals gate level at one global sample (today) | simple and strict; the best debugging signal; also catches faults that the vectors mask | costs 25-66% of period over raw STA; has failed two designs that worked |
| B. State equivalence at speed: every flop output, every macro's contents and every port, every cycle | what correctness means; a wrong D at capture shows as a wrong Q right after it | needs a sample point after the last flop has captured, which the STA report gives; loses A's view of masked faults |
| C. Two speeds: A at `observe_period`, then B at the short period | A's fault coverage and B's clock; the analogue of slow structural test plus at-speed test | one extra MCHPRS run per design (12-74 s today) |
| D. Port-level only | cheapest | hides internal errors that have not yet propagated |

**Which engine is the truth?** The interpreter, un-optimised redpiler (today's sign-off),
optimised redpiler (what a server runs at speed), or vanilla. The primitives study found the
three MCHPRS engines identical on boolean behaviour at device level. Vanilla differs in at least
six ways [C].

**Recommend**:
- C as the gate, D for whole-chip runs at stage 4;
- input delays set by constraints in the design file, the same in every harness;
- un-optimised redpiler as the reference, plus one nightly design on the interpreter and on
  optimised redpiler;
- vanilla explicitly out of scope, stated in the README;
- the margin as a measured ratio plus a fixed guard rather than x1.25.

What would change my mind: the sweep showing failures well above raw STA. Then the STA has a
modelling gap, and that gap is the next thing to fix.

### 6.8 One flow or two, and the regression oracle

| option | for | against |
|---|---|---|
| A. Keep the 500-net gate | the 7-design suite keeps routing bit-identically | L2: two flows and a mixed third to maintain; the next generation of blocks sits at the gates; the small path is known to break above a few hundred nets |
| B. One flow; re-baseline the suite | half the code paths; every design tests the real flow; a real small-design proxy | one-off re-baselining; tiny designs may get slightly worse; the shift8 stub issue must be root-caused |
| C. One flow with a few explicit, named small-design settings in the config | as B, with an escape hatch | discipline needed to keep the list short |

**Recommend C, converging to B.** This changes a habit: "the suite routes bit-identically to
master" has been the safety net. Keep bit-identity for what it is good at (the same commit and
config must reproduce; refactors must not change hashes) and use QoR envelopes from the farm for
what it cannot do (judging intended changes).

---

## 7. Quick wins (under a day each)

Measurement and hygiene:

1. **Print the resolved configuration.** One table of every `AGNI_*` name with its default and
   a one-line description, dumped with the values in force at the top of each log. This is step
   one of 6.1 and makes old logs interpretable.
2. **Write `metrics.json` at the end of every run**: git revision, arguments, knobs set, netlist
   and positions hashes, route hash, die, cells, nets, hard-pass failures, repair rejections by
   reason, reg2reg, high, raw STA, published period, DRC counts, worst hold slack, wall time per
   stage, peak RSS. Read peak RSS in-process, not by polling a process name.
3. **Record the timing-weight-8 results** already in the defaults-study logs, and run SERV and
   SHA-256 at 8 on three seeds. Raw STA improved on 4 of 4 logged runs.
4. **Profile the tail once.** Log wall time, pops, sinks and half-perimeter per net for the
   slowest 100 nets of one picorv32 run. It answers "a few mega-nets or many long two-pin nets?"
   and so picks the fix in investment 5.
5. **Stop tracking `tools/gpl/__pycache__/`** and ignore it. It creates merge noise in every
   worktree.
6. **Split CLAUDE.md, and correct one entry.** It is 44 KB and loaded into every agent session.
   Its top sections describe the first bring-up ("~90s", "installed via brew", a "Next up" about
   run 3) and contradict the current state. Keep the current architecture, conventions, how to
   run, and the defaults table; move the dated notebook to `docs/history.md`. The "route depends
   on the working directory" note should name `AGNI_MEM_MACRO` instead (L1).

Correctness guards:

7. **Make an unknown cell type an error** in `cell_def_for` (`src/placer/mod.rs:1221`), or in a
   netlist check right after import. A design with an unmapped memory then stops instead of
   routing.
8. **Checkpoint fingerprint**: add the hard-pass knobs (`AGNI_TUBE*`, `AGNI_HARD_BAND`,
   `AGNI_FULL_STATE_*`) or the config hash to `src/router/ckpt.rs:27`.
9. **Exporter guards**: fail instead of wrapping when a dimension exceeds `i16::MAX` or the
   palette exceeds 127 entries (`src/export/mod.rs:266-268`, `293`).
10. **Placer hand-off guard**: write the die, spacing, row pitch and a config hash into
    `positions.json` and refuse a mismatch in `place_from_init` (`src/placer/import.rs:153`)
    unless die growth asked for the rescale. Export small designs at the spacing they route at.
11. **STA agreement test**: a `#[test]` that routes counter4 and shift8 and asserts
    `timing::Graph::reg2reg() == clocked::sta().reg2reg`. The comment at `src/sim/timing.rs:359`
    becomes a check.
12. **Placer delays from the library**: add `delay` per cell to `problem.json`
    (`src/placer/import.rs:17`) and delete `GATE_RT` (`tools/gpl/gpl.py:138`); pass the input
    delay instead of the picorv32 constant (`:145`).
13. **Deck-qualify every cell**: a `#[test]` that exports each library cell and variant alone
    and expects zero HARD violations. It fails today on the comparator XOR; give that cell its
    support blocks.

Experiments that need one or two runs each:

14. **gpl determinism**: the same seed twice with deterministic algorithms forced; compare the
    positions files. If they are identical, make it the default and record library versions and
    the positions hash in the output.
15. **At-speed state check on saved placements**: rerun sign-off for picorv32 s1-s3 at
    raw x 1.25, 1.10 and 1.00 with `AGNI_LOCKSTEP_SETTLE=1` (or `--sweep-rt`). Zero wrong D pins
    and zero wrong flop outputs would support decision 6.7 directly.
16. **One input-delay rule**: let the vector harness apply inputs at the hold-planned delay
    (`src/vec_lockstep.rs:53`) and rerun SHA-256 and the systolic SoC. Expected raw STA: 675 ->
    592 and 654 -> 524.
17. **Row pitch**: after 13, picorv32 + macro with `AGNI_CELL_XOR=cmp AGNI_CELL_MUX=cmp`. One
    run says whether a 30% area lever is real.
18. **Fill the corpus gap**: run the fifo probes, tinycpu and romseq through both paths
    (`AGNI_LARGE_NETS=0` forces the large one) and record pass or fail. This is the first data
    for decision 6.8.
19. **Synthesis recipes**: route `picorv32_synth_seq.json` (9,175 cells) and
    `picorv32_synth_all.json` (8,906 cells) on defaults. The netlists are already in the tree.
20. **Cross-engine run**: one small clocked design under optimised redpiler with port-level
    checks, using the primitives study's three-engine harness.

---

## Appendix

### A.1 Environment knobs by module [M]

Distinct `AGNI_*` names read per file (a name read in two files counts twice):

| file | names |
|---|---|
| `src/router/mod.rs` | 40 |
| `src/router/repair.rs` | 13 |
| `src/main.rs` | 10 |
| `src/router/spine.rs` | 8 |
| `src/celllib/mod.rs` | 8 |
| `src/placer/mod.rs` | 6 |
| `src/router/par.rs` | 5 |
| `src/router/ckpt.rs`, `src/drc/mod.rs` | 4 each |
| `src/sim/lockstep.rs`, `src/netlist/yosys_json.rs`, `src/lattice/flow.rs` | 3 each |

By kind, with examples:

| kind | examples |
|---|---|
| defines the design produced | `AGNI_3D`, `AGNI_MEM_MACRO`, `AGNI_MACRO_PLACE`, `AGNI_DFF`, `AGNI_CELL_XOR`, `AGNI_CELL_MUX`, `AGNI_TARGET_UTIL`, `AGNI_DIE_SCALE`, `AGNI_SPACING_X/Z`, `AGNI_PORT_PITCH`, `AGNI_LARGE_NETS` |
| chooses an algorithm | `AGNI_NEG`, `AGNI_SINK_REPAIR`, `AGNI_CLOCK_SPINE`, `AGNI_TIMING_ROUTE`, `AGNI_TUBE`, `AGNI_BAND`, `AGNI_HARD_BAND`, `AGNI_FULL_STATE_RETRY`, `AGNI_NET_RETRY` |
| tunes an algorithm | `AGNI_REPAIR_*` (9), `AGNI_SPINE_*` (8), `AGNI_TUBE_MIN/TILE/DILATE`, `AGNI_PIN_STUB_DEPTH`, `AGNI_SRC_STUB_DEPTH`, `AGNI_VIA_PENALTY`, `AGNI_BEND_PENALTY`, `AGNI_CORRIDOR_MIN` |
| turns a check on or off | `AGNI_CHECK`, `AGNI_DRC`, `AGNI_STRICT_HAZARD`, `AGNI_REPAIR_VERIFY`, `AGNI_PAR_VERIFY` |
| diagnostics and sampling | `AGNI_ROUTE_FIRST_N`, `AGNI_ROUTE_SAMPLE`, `AGNI_ROUTE_STRATA`, `AGNI_FAIL_DIAG`, `AGNI_DUMP_ROUTES`, `AGNI_TIMING`, `AGNI_CKPT_SAVE/LOAD`, `AGNI_LOCKSTEP_SETTLE` |
| resources | `AGNI_THREADS`, `AGNI_MACRO_CACHE` |

### A.2 Tests by file [M]

`sim/mc.rs` 31; `drc/mc_tests.rs` 19; `sim/prim_tests.rs` 14; `celllib/mem_tests.rs` 14;
`celllib/seq_tests.rs` 10; `celllib/primitives_tests.rs` 10; `lattice/cell_tests.rs` 9;
`celllib/rom_tests.rs` 9; `router/repair.rs` 6; `lattice/fuzz_tests.rs` 4;
`sim/mc_cmp_tests.rs` 2; `sim/cpu_program.rs` 2; `router/mod.rs` 2; `celllib/mod.rs` 2;
`celllib/clk_window_tests.rs` 2; `sim/fault.rs` 1; `lattice/cells.rs` 1. None in `placer/`,
`netlist/`, `export/`, `sim/timing.rs`, `sim/hold.rs`, `sim/clocked.rs`, `router/par.rs`,
`router/spine.rs`, `router/ckpt.rs`.

### A.3 Design sizes [M]

Counted from the tracked Yosys JSON files, or taken from the run logs:

| design | cells | nets |
|---|---|---|
| counter4, shift8, adder4 | 15, 17, 20 | 17, 20, 29 |
| sevenseg, alu4, mult4 | 43, 50, 69 | 47, 60, 77 |
| tinycpu, romseq, rom2 | 70, 93, 118 | 105, 112, 144 |
| weights draft: bnr, bna, hw1 | 441, 588, 968 | 511, 658, 985 |
| mac; weights draft: mv8, tnr, hw3 | 2,367; 2,390, 2,915, 6,234 | 2,408; 2,431, 3,103, 6,363 |
| VexRiscv + macro; SERV; picorv32 + macro; pico_soc_rf | 5,066; 5,343; 5,589; 5,673 | 5,263; 5,410; 5,687; 5,769 |
| picorv32: baseline, enable flops, complex gates | 11,531; 9,175; 8,906 | 11,633; 9,277; 9,008 |
| pico_soc; VexRiscv_Min; SHA-256 | 11,571; 11,768; 12,868 | 11,604; 11,904; 12,912 |
| pico_sa_rf | 15,763 | 15,983 |

### A.4 Scale arithmetic [E]

- Die area per standard cell at padded utilisation 0.8: 1488 x 1472 / 5,673 = 386;
  1648 x 1312 / 5,589 = 387; 2496² / 15,763 = 395; 2304² / 12,868 = 413;
  2192 x 2176 / 11,531 = 414; 1456² / 5,066 = 418; 1520² / 5,343 = 432 blocks².
- Why about 410: padded mass is (width + 8) x 26 per cell (`src/placer/mod.rs:207-239`): NOT 234,
  NAND 286, DFF 364, XOR 390, MUX 442. The average is about 330; divided by 0.8 that is about 410.
- Router grid: 4 bytes per block of (die + 16 margin) x 12 levels. Measured: 104 MB for the
  picorv32 + macro die, 18.6 kB per cell. At 410 blocks² per cell: 19.7 kB per cell, so 2 GB at
  100k cells and 20 GB at 1M.
- u32 index: W x D x 12 <= 2^32 gives W x D <= 358M blocks², about 18.9k per side, about 0.87M
  cells.
- Net ids: 22 bits, 4.19M nets. Not binding.
- Period against size, published periods: 93 cells 164; 441 cells 204; 968 cells 184; 2,367 cells
  316; 2,390 cells 435; 5.1-5.7k cells 526-650; 11.5k cells 763; 12.9k cells 823-847; 15.8k cells
  827-864. The fitted exponent between 1k and 13k cells is 0.4-0.6. From 835 rt at 12.9k cells
  to 150k cells: x 2.7 to x 3.4, so 2,200-2,800 rt. The weights draft's fit (60 + side / 4, on
  wire-bound designs) gives about 2,000 rt at the same size (side 7.8k).
- Row pitch: deepest cell + 8. With XOR (18) it is 26. With the comparator XOR (7) and MUX (8)
  the deepest cell is the MUX (8) or the enable flop (10), so 16-18: 31-38% less area per row.
- Input-bound raw periods: SHA-256 s1 266 + 409 = 675 against 486 + 106 = 592; pico_sa_rf s1
  243 + 411 = 654 against 414 + 110 = 524. With the hold-planned input delays (87 and 103) the
  input terms are 353 and 346.
- CraftGPT: 1020 x 260 x 1656 = 439,171,200.
- Roadmap token estimates: 2,100 s x R = P x 700 / 64 and 300 s x R = P x 400 / 256 both give
  P / R = 192 s.

### A.5 External sources

Redstone compilers and CraftGPT (web, retrieved 2026-12-02):
[PERSHING](https://github.com/qmn/pershing) ·
[Dewey](https://github.com/qmn/dewey) ·
[v2mc](https://github.com/kenny2github/v2mc) ·
[minecraft-eda](https://www.github.com/porglezomp/minecraft-eda) ·
[VLSI-Craft](https://github.com/Disasm/vlsi-craft) ·
[LogicLoom](https://www.curseforge.com/minecraft/mc-mods/logicloom) ·
[CraftGPT repository](https://github.com/sammyuri/craftgpt) ·
[CraftGPT coverage: Tom's Hardware](https://www.tomshardware.com/tech-industry/artificial-intelligence/famed-gamer-creates-working-5-million-parameter-chatgpt-ai-model-in-minecraft-made-with-438-million-blocks-ai-trained-to-hold-conversations-working-model-runs-inference-in-the-game) ·
[The Register](https://www.theregister.com/2025/10/02/minecraft_ai_chatbot/)

Statements about OpenROAD, OpenLane, Hammer, CIRCT/MLIR and nextpnr are from my own knowledge of
those tools and were not re-checked against their current documentation.
