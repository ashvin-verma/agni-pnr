# AgniPnR

Place-and-route compiler targeting Minecraft redstone. Verilog → Yosys → netlist → place → route → .schem → MCHPRS simulation.

## Architecture

```
full_adder.v → [Yosys] → netlist.json → [agni-pnr] → output.schem
                                              │
                              ┌────────────────┼────────────────┐
                              ▼                ▼                ▼
                          celllib          placer            router
                        (gate defs)    (row / anneal)    (A* + rip-up)
                              │                │                │
                              └────────────────┼────────────────┘
                                               ▼
                                       export (.schem)
                                               │
                                               ▼
                                    sim (redstone tick sim)
```

**Source layout:**
- `src/main.rs` — CLI, 5-stage `test` command (pre-synth → synth → post-synth → PNR → post-PNR sim)
- `src/netlist/` — Yosys JSON parser, netlist IR (Cell, Net, Port)
- `src/celllib/` — Gate definitions: NOT, AND, OR, XOR, NAND, NOR, DFF, MUX, PROBE. Pos3, Direction types live here.
- `src/placer/` — Row-based baseline + simulated annealing with overlap penalty. Outputs `Placement`.
- `src/router/` — A* maze router with signal-strength tracking, auto-repeater insertion, same-net reuse, bend/via penalties, rip-up-and-reroute. Outputs `RoutingResult`.
- `src/export/` — Sponge Schematic v2 (.schem) NBT exporter.
- `src/sim/` — Post-PNR redstone tick simulator (`redstone.rs`), RCON client (`rcon.rs`, unused — MCHPRS lacks RCON), test vector parser.
- `examples/` — Verilog sources, testbenches, Yosys scripts, test vector files.

## Build & test

```sh
cargo build
cargo run -- --help

# Full 5-stage test (pre-synth sim → synth → post-synth sim → PNR → post-PNR sim):
cargo run -- test --verilog examples/full_adder.v \
  --testbench-v examples/full_adder_tb.v \
  --testbench examples/full_adder.tv \
  --anneal

# PNR only:
cargo run -- --netlist examples/full_adder_yosys.json --output out.schem --anneal

# Post-PNR sim only:
cargo run -- sim --netlist examples/full_adder_yosys.json --testbench examples/full_adder.tv
```

Requires: `yosys`, `iverilog`, `vvp` (all installed via brew).

## Current state (post picorv32 bring-up)

Working at scale — picorv32 (11,531 cells, 11,566 nets) goes through the full flow in ~90s:
synth → post-synth sim green → place (slot anneal, ~7s) → route (0 failed nets, ~75s) → post-PnR CPU sim (`sim-cpu`) runs the testbench_ez program, CHECK PASS.

- **Placer**: slot-based annealing over row permutations (every state legal, no lossy legalization), incremental per-net HPWL deltas, auto-sized area (~30% util on small designs; large designs: see "Die size and timing weight defaults"), move budget scales with cell count. `examples/picorv32/` has the flow scripts.
- **Router**: flat-grid A* (epoch-stamped scratch), multi-source tree routing per net (critical for clk's 1601 sinks), weighted heuristic (x1.5), pin-access reservation with I/O escape lanes + unused-claim release, PathFinder-style negotiated congestion (soft routing with eviction, escalating penalties, frozen mega-trees).
- **Simulator** (`src/sim/redstone.rs`): levelized two-phase eval, edge-triggered `$_DFF_P_`, routing failures floor nets to 0. `src/sim/cpu_harness.rs` is a bus-functional model of picorv32's memory interface. `.tv` files support a `clock:` header for clocked vectors.

## M5 progress: MCHPRS in-process + real gate geometries (DONE)

- **MCHPRS embedded as a library** (git deps rev 8734f72, `mchprs_world` with `testing` feature): `src/sim/mc.rs` has `McSim` — TestWorld + schematic paste + interpreted-engine tick loop + lever inputs + wire-power outputs. The exporter writes a `<name>.ports.json` sidecar (schem-relative port coords) for the harness.
- **All 8 gates have real, MCHPRS-verified redstone geometries** (`cargo test` runs full truth tables + a 5-step DFF sequence in the real engine): torch NOT/NAND/AND, repeater-merge OR/NOR, XOR with an elevated y=2 wire bridge (only gate needing a signal crossing), composed-NAND MUX with repeater diodes, master/slave repeater-lock DFF (data reps delay=2, lock reps delay=1 so locks win races).
- **Redstone layout rules learned (encoded in celllib comments + tests)**: a wire only powers blocks it POINTS into — E-W merge rows never power southern solids, so every torch-attach solid is fed by a dedicated N-S tap wire; wire merges are bidirectional, so signal fan-outs need repeater diodes; repeater `facing` = input side; wall-torch `facing` points away from attach block.

## M5 status: physical routing + sim-mc (in progress)

**Working:** `sim-mc` runs any design inside MCHPRS (PnR → .schem + ports
sidecar → paste → lever inputs → wire-power outputs), with an automated
physical link checker (`sim::mc::verify_physical`) that pinpoints broken
staircases/supports/repeater orientations. **xor_gate passes 4/4 in
MCHPRS** — first full Verilog→redstone proof. Physical routing model:
staircase-only y-moves with headroom claims, support-block ownership
(SUPPORT_BLOCKER), cardinal±1y wire isolation, cell-boundary wire
hazards, flat-only repeaters with input-side facing.

**Intermediate suite** (`examples/run_suite.sh`): xor_gate, counter4,
adder4, sevenseg (43c), alu4 (50c), shift8 (17c, 8 DFF), mult4 (69c).
Current table: gate-level green for xor/counter4/adder4/shift8; sevenseg/
alu4/mult4 fail because **physical routing saturates around 40-70 cells
under the new isolation rules** (39/49 nets unrouted on sevenseg) — the
suite's purpose. MCHPRS runs blocked on the same unrouted nets (sim-mc
refuses partial schematics).

## M5 frontier (2026-07-14): ENTIRE SUITE GREEN IN MCHPRS — 7/7 designs, all vectors

Every suite design passes every vector inside the real engine
(gate-level | MCHPRS): xor 4/4|4/4, counter4 11/11|11/11, adder4 6/6|6/6,
sevenseg 5/5|5/5, alu4 6/6|**6/6**, shift8 8/8|**8/8**, mult4 7/7|**7/7**.
12 unit tests green; zero invariant violations. Suite runs at
`--settle-ticks 128` (settle() early-stops at quiescence; 40 truncated
mult4's legitimate propagation depth).

Final round of mechanisms (all src/router/mod.rs unless noted):
- **Repeater-bypass self-latch guard**: a path's post-repeater wire that
  lands conduction-adjacent (cardinal ±1y) to its own PRE-repeater cells
  feeds the diode's output back to its input → latches ON forever
  (mult4 net 3 read 15 with its lever off). A* nodes carry `rep_dist`;
  moves adjacent to cells strictly before the last repeater are rejected
  (post-repeater self-adjacency is same-potential, legal). Checker class
  `[repeater-bypass]` backs it up at commit.
- **Reactive soft corridors**: sinks (min_strength≥3) of nets that FAIL
  the hard pass get a z-2 approach-corridor claim (ClaimKind::SoftCorridor,
  soft-crossable) before negotiation. Reactive-only — up-front corridors
  re-timed counter4's clock.
- **Boost-before-sink + corridor gate**: at the straight-flat cell before
  a corridor sink, place a repeater if arrival < sink_min; the cell north
  of a corridor sink may only be entered flat from due north so the boost
  site is always straight-flat.
- **Lever first-hop rule** (`lever_cells`): sim-mc swaps top-level input
  port wires for levers; a lever can't power a staircase diagonal, so the
  first hop off an input port must be flat.
- **Per-sink-window rip-up**: every 10th requeue of a still-failing net,
  rip all non-frozen nets within Chebyshev r≤4 of its endpoints (breaks
  stable two-net eviction oscillation — alu4's wedge).

**Root cause of sevenseg 0/5 (and counter4's flaky clock): one global
PIN_STRENGTH constant where real gates differ per pin, both directions.**
Now computed from gate geometry by BFS in celllib (`CellPort
{min_strength, drive_strength}`, test `port_strength_model` pins all 17
values): output drive NOT/AND/NOR/XOR=15, NAND/DFF=14, OR=13, MUX=10;
input minimums XOR≥3, MUX≥4, DFF D≥2, **DFF C≥5** (why clocks
half-worked). Router threads these through NetEndpoints/resolve_port;
A* prunes sink arrivals below the pin minimum; repeater plans decided
ONCE at commit with tree context (stored on RoutedPath), never on other
branches' cells; new `[repeater-crossing]` checker class. The
generalized differ is `diff_electrical(synth_json, tv)` in src/sim/mc.rs
(+ per-design #[ignore] tests).

**Reverted with in-code comments** (measured worse on the real suite):
sink-aware regen threshold, boost-before-sink rule — near capacity, any
global strength-model change reshuffles every route.

**Remaining: routability/capacity under the correct electrical rules**
(mult4/shift8/alu4; their old "clean" routes were electrically fake —
mult4 was 3/7 in-world). Every failing net has an XOR sink (min 3).
Isolation data: sink-min prune costs ~1 net, model reshuffle ~1.
Exhausted spacings 4–16, 2.4× negotiation budgets. Candidate directions:
reserved straight approach corridors for high-min pins (claim (pin.x,
z-2) so a boost repeater site always exists at z-1), per-sink-window
rip-up. Repro: `cargo run --release -- sim-mc --netlist
examples/mult4_synth.json --testbench examples/mult4.tv --anneal
--settle-ticks 40` → "2 nets failed to route".

## Previous frontier (2026-07-08, solved)

**adder4 is 6/6 in MCHPRS — first multi-gate design fully electrically
correct in-world.** The commit-time invariant checker
(`check_path_invariants` / `validate_routes`, src/router/mod.rs ~1286,
wired into every commit site, results in `RoutingResult.violations`,
default on ≤2000 nets) found the divergence: a net's OWN second branch
flanking its OWN input pin (same-net adjacency is isolation-exempt, so
only the owner could ever bend a pin's N-S wire shape). Fixes landed:
- **Pin air-guards** (`pin_claim_cells`): E/W flanks of every input pin
  at pin level AND y-1 are claimed air — blocks the owning net's own
  flanking wires, elevated diagonals (via support rule), and
  down-diagonal connections.
- **Torch strong-power rule** (`cell_torch` bitmap): no wire support may
  sit 2 above a lit torch (torch strong-powers the block above → wire
  reads 15 permanently).
- **Repeater-seed exclusion**: branch seeds never start on repeater
  cells (one-way diodes; a perpendicular exit is dead from hop 0).
- Short detector: staircase-diagonal pairs only short when no blocking
  solid above the lower wire.

Suite (gate-level | MCHPRS): xor 4/4|4/4, counter4 11/11|4/11,
adder4 6/6|**6/6**, sevenseg 5/5|0/5, alu4 6/6|unroutable(1 net),
shift8 8/8|5/8, mult4 7/7|3/7. Checker reports ZERO violations on
everything that routes — remaining gaps are not rule divergence.

## picorv32 under physical rules: first full run (2026-07-15)

Placer FIXED (dense-pack legalization — `candidate_x = next_x[row]`, the
old `.max(target_x)` left gaps that falsely exhausted all rows; 11.5k
cells place in ~12s, HPWL 5.68M, area 2800x2800, 108 rows). Router made
~24x faster at scale via exact, size-gated fixes (bounded window
escalation replacing 47M-node full-grid floods, boundary-touch cutoff,
flat_run lazy ancestor windows; length-proportional iter caps TRIED AND
REVERTED — false-failed genuine routes). Constants: picorv32 has NO
constant-fed cell inputs, only output bits tied to 0 → unconnected pin
reads 0 = correct, no code needed. Suite stayed 7/7 green throughout.

**Result: 2627/11566 nets FAIL to route (CHECK FAIL). 12.2h wall
(hard pass 4.9h, negotiation 7h → 3307→2627, stalled at process cap),
1.35GB RSS.** Failure rate grows with net size (9.6% at 500 smallest →
28.6% overall). This is a capacity wall: same 8-spacing + ~12 routing
layers that saturate at 50-70 cells with corridors barely enabled
worked; 11.5k cells under full isolation/electrical rules need a
structural lever, not tuning. Iteration speed is the meta-problem:
12h/experiment is unworkable — build a faster loop first.

## picorv32 capacity: diagnosis round (2026-07-16)

**Fast loop built**: `route-bench` subcommand + env knobs
(AGNI_ROUTE_FIRST_N / AGNI_NEG_PROCESS_CAP / AGNI_NEG_MAX_SECS /
AGNI_FAIL_DIAG=path per-net failure dumps). Bit-identical to full-run
hard pass (48@500 … 937@5000); first-2000 profile in 154s.

**Failure anatomy (from dumps, not hypotheses)**: chip only 3.9-5.7%
occupied — NOT global capacity. All failed sinks at y=0 (pin layer),
spatially uniform, 93% single-sink nets. Routing jams into y=-1..1;
**layers y=2..7 are ~0% used, and ~95% of failed sinks have free space
directly above**. Approach ring is 44% cell-body. Stall split: 57%
strength-starved (no straight-flat boost site near boxed pin), 43%
sealed pocket. Consumed-volume multiplier 2.3-3.4x per wire.

**Lever landed**: reactive corridor+boost extended to ALL sink minimums
(corridor_min=1) for >2000-net designs (env AGNI_CORRIDOR_MIN; suite
untouched — gated + reactive-only). Residual first-2000: 106→61 (-42%),
first-3500: 131→113 (-14%). Projection ~1500-2260 full-run failures —
did NOT clear the <500 gate, so no 12h run launched. Stacking tweaks
measured: z-spacing 16 (-7%), via_penalty 1 (-10%).

## Vertical approach: DISPROVEN (2026-07-16, ground-truth instrumented)

Do not re-tread: baseline A* already explores y>=2 near 100% of failed
sinks — aerial guidance (79) and z-3 corridor gating (71) both REGRESS
vs baseline 61 on first-2000. True bottleneck (measured, 100% of
failures): A* reaches the corridor landing z-2 but with DEAD signal via
a bent approach; the `s<=0 && !at_straight_flat` prune kills z-2→z-1
before the gated z-1 boost fires, and the closed set locks z-2 at the
first cheap-dead arrival, discarding stronger-but-costlier ones.
Strength-desync in the search, not congestion (fail_strength=0 once z-1
reached). Full log: tmp/vertical_notes.md. Tree reverted to pristine
baseline; suite 7/7, 12 tests.

## Strength-banded pin-funnel A*: GATES CLEARED (2026-07-16)

The strength-desync fix landed: (cell, band) A* states (K=4 bands:
s<=0/1-4/5-9/10-15) confined to Chebyshev r<=2 around a corridor sink's
landing z-2, active only for negotiation attempts of failed corridor
sinks (suite never activates it; hard pass bit-exact). Side-map storage
(`BandCtx`, mod.rs ~661; activation ~2917) keyed (cell,band) with full
(parent_cell,parent_band) identity — banded came_from corruption
structurally impossible; band-0-cell-with-flagged-parent aliasing
handled via nf_parent_band; all three path walkers band-aware; runtime
contiguity backstop (never fired). Dominance prune: drop iff band'>=band
AND cost'<=cost. Env kill-switch AGNI_BAND=0.

**Results (route-bench)**: first-2000 61→**8** (converged, not
cap-limited; runs FASTER — 507s vs 709s), first-3500 114→**33** @500s,
**14** @1500s converged. Both gates cleared by wide margin. Suite 7/7
both columns, 12 tests. Design doc: tmp/strength_astar_notes.md.
Lever B (placement runway) unnecessary. **Full 12h run launched**
(simcpu3.log) — prior run: 2627 failed/CHECK FAIL.

## Full run 2 (2026-07-17): fast loop FAILED to predict — 2799 failed, CHECK FAIL

Banded A* + corridor_min=1 full run: hard pass identical (3307 to
negotiation), but negotiation landed at 2799 — WORSE than run 1's 2627
(which ran corridor_min=3, no banding). Fast loop said 61→8 @2000; the
prediction did not transfer. Facts: negotiation processed only ~3288
attempts in 5.6h (~6s/attempt, mid/large nets dominate) with recovery
curve worse than run 1; fast loop samples only the SMALLEST nets where
pin-funnel failures dominate (banding's exact class); corridor claims
for ALL 3307 failed sinks may add net-exclusive z-2 congestion at scale
that the 2000-net regime never sees. Also: 28.6h wall for 9.8h CPU —
machine slept/contended; long runs need `caffeinate -is`.

## Divergence diagnosis (2026-07-24): three root causes found, A/B pending

Truthful benchmark built: AGNI_ROUTE_SAMPLE=K / AGNI_ROUTE_STRATA route
every K-th net over the WHOLE order (unattempted nets keep pin claims);
sample=3 hard-pass fidelity within 2 points of full run incl. the rise.
Old first-N loop sampled 9.4% of failure mass at half the rate: failure
is monotonic in rank with a cliff (0-2000: 15.6% → 10500-11000: 70.4% →
11000+: 98.2%; nets >5000 carry 72% of mass).

Findings (divergence_notes.md, F-numbered):
- **Corridor gate was GLOBALLY scoped** (mod.rs ~3494): the flat-from-
  due-north-only rule at z-1 applied to EVERY net, so corridor_min=1
  scattered ~2500 one-way funnel cells + ~5000 z-2 claims chip-wide —
  the prime suspect for run 2's regression. Owner-scoped gate
  implemented behind AGNI_CORRIDOR_OWNED=1.
- **Banding exonerated**: run 2 attempts 15% cheaper, recovery/attempt
  20% worse — regression is corridor collateral, not banding cost.
- **Negotiation stops on NO_IMPROVE while cascade backlog dominates**:
  victims requeue FIFO at 3000-5000 depth (~5h wait at 6s/attempt), so
  `now` never dips below `best` again; 10x budget would NOT converge.
  Candidate: AGNI_NEG_VICTIM_FIRST=1. All new knobs default-off;
  FIRST_N=2000 still bit-exact 48/118/209/312. Suite 7/7, 12 tests.
- Pre-registered projection rule (F17): recovery fraction f; gate is
  f(abA run1-config) > f(abB run2-config); predict = 3307×(1−f).

**PENDING: A/B retrodiction runs abA/abB/abE (+deferred abC/abD)** —
interrupted by battery sleep (caffeinate -s only works on AC; check
`pmset -g ps` before long runs; poll CPU-time delta not wall time).
Resume: see repro block at end of divergence_notes.md; then judge L1/L2,
pick config (likely cm3+band1 or +CORRIDOR_OWNED), predict, and only
then a full run (with caffeinate, ON AC).

## One-shot run 3 (launched 2026-09-27, on AC, caffeinate -is)

divergence_notes.md was lost (tmp/ wiped); A/B configs reconstructed from
this file. Skipped waiting on A/B — full run launched directly with
`AGNI_CORRIDOR_OWNED=1 AGNI_NEG_VICTIM_FIRST=1` (band on, corridor_min=1
default) → `tmp/full_oneshot.log`. Cross-check benches in parallel
(`route-bench`, `AGNI_ROUTE_SAMPLE=3 AGNI_NEG_NO_IMPROVE=400`):
abA = cm3+band0 (run 1), abB = cm1+band1 (run 2), abE = one-shot config
→ `tmp/ab{A,B,E}.log`. Baselines: run 1 2627 failed, run 2 2799.

## Pin sealing and the DRC/ERC deck (2026-11-23)

**Pin sealing was the small-net failure class.** A pin reserved only z-1 (its
own stub). Isolation keeps foreign wires out of z-2 but not z-3, and a foreign
wire at z-3 makes z-2 unusable, so the pin is sealed. Spreading the placement
made it worse (13 -> 34 on the 1-in-3 sample). Fix: 2-deep stubs on input pins
(north) and cell outputs (south), only above 2000 nets. Knobs:
`AGNI_PIN_STUB_DEPTH`, `AGNI_SRC_STUB_DEPTH`.

Full picorv32 (hard pass, pos1.json): 184 -> 43 (inputs only) -> **35** failed
(inputs + outputs), 463s, 0 router violations with AGNI_CHECK=1.
Not better: depths 3/1 (38), 2/3 (38), 3/2 (40). Forced on small designs,
depth 2 broke shift8 (6/8 in MCHPRS), hence the size gate. Dropping the y-1
support claims (`AGNI_PIN_SUPPORT_CLAIMS=0`) is much worse (237).

**Correctness bugs the deck found, now fixed** (independent checker,
`docs/rule_deck.md`, run with `AGNI_DRC=1`). That route had 31 HARD violations:
- Cross-branch repeater loops (ERC.LOOP.2, 4): every tree cell carries a
  repeater-stage id (`TreeReps`); a branch may not touch own cells of another
  stage. Checker class `[repeater-loop]`.
- Pads of sink-less input ports (OWN.2, DRV.3, OPEN.1, 27): now reserved and
  exported like used pads (`pad_only`).
- The bypass guard runs on every arrival and no longer treats repeaters as dust.

After: **0 HARD**, 37 failed nets, 480s.

## Next up

- Read run 3 + A/B logs; if abE doesn't beat abA, the one-shot config is wrong — rerun full with the winner.
- If CHECK PASS: picorv32 in MCHPRS = M5 complete.
- **Constant nets**: resolved for picorv32 (none needed). Revisit only
  if a future design has constant-fed CELL inputs.

## Run layer: design.yaml, run directories, farm (2026-12-03, branch run-layer)

Reference: `docs/config.md`. Every flow knob is a typed key in `src/config.rs` (`config::get()`);
no `std::env::var` for a knob outside that module.
- **Config**: `--config design.yaml` (repeatable), `--set key=value`, on every subcommand. The 94
  `AGNI_*` env vars still work for one release as a deprecated override (warning per var; table in
  docs/config.md, `agni-pnr config --env-table`). Order: defaults < files < env < `--set`.
  Invalid values and unknown keys are errors.
- **Run dir** (`--run-dir`, default `runs/<time>-<cmd>-<pid>`): `manifest.json` (git rev, binary
  hash, argv, resolved config + hash + sources, input file hashes) and `metrics.json` (failed nets,
  hard-pass failures, DRC HARD, router/hold violations, route hash, wire blocks, repeaters, die,
  reg2reg, high, period, lockstep, CHECK, wall, peak RSS). `route_hash` = sorted route dump, the
  suite's bit-identity measure.
- **flow**: `agni-pnr flow --config farm/designs/X.yaml [--set place.seed=2]`: gpl (or
  `place.init`) + the sign-off of `test.kind`; replaces the flow.sh family.
- **farm**: `agni-pnr farm farm/full.yaml` (suite + picorv32_macro, pico_soc, pico_soc_rf, SERV,
  SHA-256 on seeds 1-3) through tmp/heavy.sh, QoR table, diff vs `farm/baselines/*.json` by QoR
  envelopes (exact route hashes only for the suite). Large-design netlists not in git live in
  `C:/Users/ashvi/agni-pnr/tmp/corpus/`.
- **Hard errors now**: a cell type without a library cell (an unmapped `$mem_v2` used to become
  1x1x1 NOT placeholders: set `synthesis.memories.regfile: macro`), `signoff.engine` other than
  the in-process MCHPRS engines, `signoff.vanilla_rules: true` (until the vanilla-compat branch).
- Adding a knob: a field in `src/config.rs` (with its default), read via `config::get()`, a row in
  docs/config.md. No new env vars.

## Conventions

- Rust 2021 edition, all deps in Cargo.toml.
- Cell types use Yosys `$_GATE_` naming: `$_NOT_`, `$_AND_`, `$_NAND_`, `$_OR_`, `$_NOR_`, `$_XOR_`, `$_MUX_`, `$_DFF_P_`, `$_PROBE_`.
- Test vector format: `inputs: a b\noutputs: y\n0 1 | 1` (pipe-separated, `#` comments).
- Positions are `Pos3 { x, y, z }` — x=east, y=up, z=south (Minecraft convention).

## Picking the right models for workflows and subagents

Rankings, higher = better. Cost reflects actual pay (OpenAI has generous limits), not list price. Intelligence is how hard a problem you can hand the model unsupervised. Taste covers UI/UX, code quality, API design, and copy.

| model     | cost | intelligence | taste |
|-----------|------|--------------|-------|
| gpt-5.5   | 9    | 8            | 5     |
| sonnet-5  | 5    | 5            | 7     |
| opus-4.8  | 4    | 7            | 8     |
| fable-5   | 2    | 9            | 9     |

How to apply:
- These are defaults, not limits. You have standing permission to override them: if a cheaper model's output doesn't meet the bar, rerun or redo the work with a smarter model without asking. Judge the output, not the price tag. Escalating costs less than shipping mediocre work.
- Cost is a tie-breaker only; when axes conflict for anything that ships, intelligence > taste > cost.
- Bulk/mechanical work (clear-spec implementation, data analysis, migrations): gpt-5.5 — it's effectively free.
- Anything user-facing (UI, copy, API design) needs taste >= 7.
- Reviews of plans/implementations: fable-5 or opus-4.8, optionally gpt-5.5 as an extra independent perspective.
- Never use Haiku.
- Mechanics: gpt-5.5 is only reachable through the Codex CLI — `codex exec` / `codex review` (my ~/.codex/config.toml defaults to gpt-5.5). Use the codex-implementation, codex-review, and codex-computer-use skills; for work they don't cover (investigation, data analysis), run `codex exec -s read-only` directly with a self-contained prompt.
- Claude models (sonnet-5, opus-4.8, fable-5) run via the Agent/Workflow model parameter.

Using gpt-5.5 inside workflows and subagents (the model parameter only takes Claude models, so use a wrapper):
- Spawn a thin Claude wrapper agent with `model: 'sonnet', effort: 'low'` whose prompt instructs it to write a self-contained codex prompt, run `codex exec` via Bash, and return the result.

## Clocked MCHPRS harness (sim-mc-clocked / sim-cpu-mc)

`src/sim/clocked.rs` + `src/clocked_cmds.rs`. Unlike `sim-mc` (settles to quiescence after every
event) this drives a real clock lever in redstone-tick (rt) time and samples in flight, so a period
below the true critical path produces genuinely wrong captures.

- `sim-mc-clocked -n X_synth.json -t X.tv [--anneal] (--period-rt N | --sta) [--high-rt H] [--in-lead-rt L] [--compare-gate-level] [--sweep-rt a,b,c] [--bench-secs S] [--backend redpiler|interp]`
  Vector k: inputs change at `E_k - in_lead`, clk rises at `E_k=(k+1)*period`, falls `high` later; outputs
  of vector k are sampled right before vector k+1's inputs change. `--sta` = repeater-aware STA of the
  routed design (cell `delay_ticks`, +repeater delays, clock-tree skew) x `--sta-margin` (1.10; 1.25 before 2026-12-03).
  `--compare-gate-level` diffs every cycle against `PostPnrSim`: first divergent cycle, differing
  outputs / flops / nets, last-powered cell along a dead output's route.
- `sim-cpu-mc -n X.json [--sta|--period-rt N] [--apply-delay-rt D]`: `cpu_harness::run_port` (generic
  `CpuPort` trait; gate-level and McSim backends) drives mem_ready/mem_rdata/resetn D rt after each
  edge and samples mem_* 1 rt before the next. Same CHECK as `sim-cpu`, plus cycle-trace compare.
- Engine: default `redpiler` = MCHPRS `mchprs_redpiler` direct backend compiled in-process
  (un-optimized so wires remain nodes; ports read after `flush`), ~300x the interpreted loop.
- `examples/run_clocked_suite.sh` = validation (STA period passes, too-short fails). `examples/tinycpu.v`
  is a picorv32-interface toy for sim-cpu / sim-cpu-mc. Known flow limits seen: `--anneal` failed to
  route shift8e and tinycpu (1 net) - the row placer routes them.

## Hold violations and the falling-edge-launch DFF (2026-11-24)

picorv32 failed in MCHPRS at any period because of HOLD: clock arrival 10..449 rt,
6.7k-8.8k of 47k flop pairs had negative hold slack (worst -54). `sim-cpu-mc` now
prints a hold report (`src/sim/hold.rs`) and `--lockstep N` compares every cell pin
each cycle from reset, dumping N divergent cycles with measured C/D ticks.
`AGNI_DFF=fall`: `$_DFF_P_` captures on the rise, changes Q on the fall (same
footprint and pins); hold slack grows by the clock high time. With it picorv32
is CHECK PASS over 1100 cycles in MCHPRS, all pins equal to gate level.

## Reliable large-design flow (2026-11-25)

Above `celllib::LARGE_DESIGN_NETS` (500 nets since 2026-11-29; was 2000) these are defaults, no env needed:
falling-edge-launch DFF (`CellLibrary::for_netlist`, `AGNI_DFF=classic|fall` forces),
tiered sink repair (`AGNI_SINK_REPAIR`, `src/router/repair.rs` `TIERS`), strict own-cell
contact rule (`AGNI_STRICT_HAZARD`), router invariant check (`AGNI_CHECK=0` off) and DRC
(`AGNI_DRC=0` off). HARD DRC, router violations, hold violations and any lockstep mismatch
make sim-cpu-mc fail with exit 1. `$_DFFE_PP_` also launches on the fall (`dffe_fall`, 9x10,
pins E/C/D at x 0/4/8: at pitch 2 the C pin was walled in and SERV failed 1 net).

## Second designs: SERV and SHA-256 (2026-11-29)

`examples/serv` (olofk/serv, enable-flop heavy, 5.3k cells) and `examples/sha256` (secworks,
12.9k cells): unmodified RTL, self-checking testbenches, synthesis settings and provenance in
each folder. Both pass on defaults (0 failed, 0 router/HARD DRC/hold violations, every pin
equal to gate level each cycle in MCHPRS) on gpl seeds 1-3; `sim-mc-lockstep` is the
full-pin lockstep for any clocked `.tv` design. The small-design path broke on fifo probes
of 615-1873 nets, hence the 500-net threshold; 80-500 nets is unmeasured. GPU gpl is not
bit-reproducible at a fixed seed.

- Most sinks that "had no path" were not blocked: the one-state-per-cell search had pruned
  the legal path. Full-state retry plus branch-wise ripping of big nets fixes nearly all;
  the rest are own-tree walls (a net's own trunk over its own pin) -> own tree rebuilt locally.
- Repair budgets are search pops, not seconds; `route state hash` in the log identifies a route.
- ERC.LOOP.3: a routed wire may not touch the cell dust behind its own pin (latched clock pin;
  CHECK PASS on the bus hid it, only lockstep showed it).

## CPU instruction tests (tools/isa)

`sim-cpu` / `sim-cpu-mc` take `--program a.elf,b.hex,...` (reset before each; `--mem-words`,
`--wait-states N|rand:MAX:SEED`, `--mem-alias`, `--max-cycles`, `--trace-dir`, `--toggle-out`).
Protocol in `src/sim/cpu_program.rs`: store 123456789 to 0x20000000 = pass, any store to 0x24000000
arms "must end in trap"; a sibling `.exp` file (from the ISS) is the exact expected store sequence.
- `python tools/isa/build.py OUT PICORV32 [n_random]` builds images (rustc riscv32i target + ISS),
  `tools/isa/run.py EXE OUT PICORV32 NETLIST RESULTS [waits] [groups]` runs RTL and gate level and
  compares them cycle by cycle.
- `sim-cpu --faults N [--fault-drop] [--fault-out f]`: 64-lane gate-level fault injection
  (`src/sim/fault.rs`, N=0 = all). `sim-cpu-mc --break-net/--break-cell` removes a block in-world;
  `--sweep-rt a,b,c` repeats the programs at other periods.
- picorv32 leaves the ISA text in three places (RTL, gate and MCHPRS agree): a misaligned store
  reaches the bus before the halt, FENCE with rd != 0 writes rd, rdinstret counts itself.
- Period on s11 (route 630255c4b951ef3e): STA raw 1294 rt is not lockstep clean. At 1300 and 1340 rt
  one MUX.B pin (net 10356, a 1031-block wire) is late in d_bltu, though programs still pass.
  1400 rt is clean on all 105 dir+alias+trap programs. Not STA optimism: the late pin feeds a
  late-clocked flop through a hold mux (see Clock speed below); the period with lockstep uses `observe_period`.

## Clock speed (2026-11-25)

Period = (reg2reg + clock high) x 1.25 (x 1.10 and two-speed sign-off since 2026-12-03, see "Clock sign-off
contract"). Both parts were cut on picorv32:

- **High time from hold analysis** (`sim/hold.rs`, `hold_plan` in `clocked_cmds.rs`): the smallest
  high with min-path hold slack >= `--hold-margin-rt` (16) at 1 rt per gate: 65-89 rt instead of
  skew + 8 = ~450. The input delay is bounded the same way. The report prints the true worst slack.
- **Timing-driven placement** (`tools/gpl/gpl.py --timing-w 8 --timing-span 0.2`, 8 since 2026-12-03, 5 since 2026-12-02, was 1; 0 = off):
  placement STA every 10 iterations, critical driver->sink distances added to the objective.
  reg2reg 840 -> ~520 at +0-1% HPWL. Two chip-spanning register-select nets were the whole problem.
- **Timing re-route** (`AGNI_TIMING_ROUTE=1`, off; +4-6 min): after a complete route, nets on the
  worst paths are ripped and re-routed critical sinks first (`repair.rs timing_pass`); transactional.
- `AGNI_CLOCK_SPINE=1` loses on timing-driven placements: t11 1235 vs 717 rt, t12 1194 vs 738 (skew 477-492
  vs 426-435; insertion delay ~200 pushes the hold-planned high from 69-89 to 197-205). Keep it off.
- `AGNI_TIMING=N` prints the N worst endpoints split into skew / gates / wire, and period floors.
- After this, zero skew would make the period LONGER (placement uses the skew); wire is near dist/16.
- `--lockstep` compares every pin 1 rt before the edge, so it also needs every pin settled by then
  (`observe_period`); late-clocked flops may legally be fed after the next edge.
- STA delays are not optimistic: measured clock arrival = STA for all 1601 flops (chip-long wires),
  and every combinational cell's measured per-input delay <= its `delay_ticks` (test
  `comb_cell_delays_vs_model`). Lockstep failures between raw STA and `observe_period` are pins that
  are late at the global sample but feed a late-clocked flop through a hold mux (t11: NAND 7361 ->
  MUX 7362.B -> DFF 11196; s11: NAND 8691 -> MUX 8692.B -> DFF 11178). `AGNI_LOCKSTEP_SETTLE=1`
  follows such pins: t11 at 670 rt had 98 late pins over 49 cycles, all settled by rise+3,
  0 D pins wrong, 0 cycles with a wrong flop Q, bus equal; at 737 rt (`observe_period`) lockstep clean.

## Clock sign-off contract (2026-12-03, branch clock-signoff)

Design note, evidence and vanilla notes: `docs/signoff.md`. The published period no longer comes from the
checker (`observe_period` set it in 21 of 22 runs).
- **Two speeds** (`--signoff two-speed`, default; `lockstep` = old rule). Run 1 at **P = ceil(raw STA x 1.10)**:
  every flop Q, macro RD bit and register-file storage bit read once per cycle inside its own stable window
  (`sim::lockstep::StatePlan`: from E + clk arrival + launch + clk->Q/access to the next launch, 2 rt guard;
  probes run inside `Engine::advance_to`), output ports 1 rt before each edge, plus the harness checks.
  Run 2 on a fresh world at max(P, `observe_period`): the old every-pin lockstep (masked-fault coverage).
  Needs `--lockstep N` on sim-cpu-mc; sim-mc-lockstep always does both. `CLOCK:` line prints raw, P, the
  settled period and the old rule's number on the same route.
- **Inputs at the hold plan in both harnesses** (sim-mc-lockstep used last clock arrival + 2; `--apply-delay-rt`
  overrides). Raw now also covers apply + in2out + 1 (ports are sampled at speed).
- **Margin 1.10** (`--sta-margin`, was 1.25): `--sweep-frac` reruns the at-speed check at fractions of raw; on 22
  routes of 6 designs nothing failed at >= raw, the closest failure was SERV at 0.975-0.981 x raw (bit-serial,
  critical path exercised every cycle); CPUs first fail at 0.73-0.95 (vectors don't exercise the worst path).
  The 10% is a guard for vanilla tick order and unexercised paths, not a measured need.
- **gpl `--timing-w 8`** (was 5): raw STA median picorv32+macro 471 -> 406, VexRiscv 382 -> 355, SERV 364 -> 346,
  pico_sa_rf 548 -> 499; SHA-256 and pico_soc_rf equal within seed noise; no routability cost.
- **Results**: period before -> after (median, rt; all 0 failed / 0 HARD / 0 router / 0 hold, both runs clean, CHECK
  PASS, 2+ seeds): picorv32+macro 632 -> 449, VexRiscv+macro 541 -> 391, SERV 577 -> 382, SHA-256 844 -> 626,
  pico_soc_rf 592 -> 481, **pico_sa_rf 846 -> 549** (s1 864 -> 537). Logs `tmp/clk/` in the branch worktree.
- `--break-net` on reg_pc[2]: at-speed state check fails while the bus trace still matches; on count_instr[0] the
  state stays right (masked) and only the every-pin run fails. `sim-mc-clocked --compare-gate-level` (small
  designs) also waits for every net to settle (counter4 failed at 1.10 x raw otherwise).
- Vanilla: nothing here is MCHPRS-only; torch burnout (> 8 turn-offs / 30 rt) is a per-cycle glitch property, not a
  period one (P >= 300 rt); the VAN.BURN checks run on the at-speed run (published period).

## VexRiscv bring-up (2026-11-29, branch vexriscv)

LiteX `VexRiscv_Min` (unmodified, provenance in `examples/vexriscv/PROVENANCE.md`): RV32I,
machine mode (mstatus/mie/mip/mtvec/mepc/mcause, ecall/illegal/misaligned traps, timer and
external interrupts), two Wishbone masters, no caches. 11,768 cells (1,944 DFF; the 32x32
register file is 1,024 of them plus ~5.7k mux cells), 11,904 nets.
- `examples/vexriscv/prog/gen.py` writes `trap.hex` + `trap.exp` (expected stores, from the
  spec, not the RTL); `tb.v` is the RTL/gate testbench; `src/sim/wishbone_harness.rs` is the
  same bus model, cycle for cycle (`PinPort` trait in cpu_harness.rs). Traces diff equal:
  RTL = iverilog gate = our gate sim = MCHPRS.
- `sim-cpu --ideal --wb-program trap.hex --wb-expect trap.exp`, `sim-cpu-mc ... --wb-program`
  (+ `--trace-out`); flow script `examples/vexriscv/run_flow.sh` (gpl placement, defaults).
- Result on defaults, no AGNI_* env: hard pass 16 failed -> sink repair 0, 0 HARD, 0 router
  violations, 0 hold violations, STA period 2293 rt (before the clock-speed merge), lockstep 0/509
  cycles, CHECK PASS.
  ~15 min, 1.9 GB peak. After merging master 28ce8f3 (timing gpl, hold-planned high,
  observe_period): period 911 / 952 rt on gpl seeds 1 / 2, same verdicts, 13 min, 1.9 GB. `synth.sh` rejects caches (>4096-bit memories): Lite/standard/Full
  are size reports only.
- 3D evidence (`examples/vexriscv/route_stats.py` on an AGNI_DUMP_ROUTES dump): cells cover
  6.7% of the die, every layer < 8% filled, top 1% of nets carry 49% of the wire; the long
  nets are clk and the register-file read-address/select nets spanning the whole die.

## Register-file macro on its own tier (2026-12-01, branch macro-tier)

`AGNI_MEM_MACRO=1` maps 32x32 2R1W memories to the generated macro (`celllib/mem.rs regfile`).
`AGNI_MACRO_PLACE=tier` (default) | `edge` picks how it is placed:
- **tier**: `RfSpec.tier = TIER_D` (12). The flat body moves 12 blocks down (top at y -6, one air
  block under the lowest routed support at -4) and every pin gets a staircase riser up to y 0:
  inputs (north face, z 0): pin, repeater, 12-step descending staircase, repeater, old pin;
  outputs (south face): 12-step climbing staircase, repeater, pin. Footprint 388 x 20 x 259.
  Riser repeaters add 2 rt to C and inputs, 1 to outputs (setup/hold unchanged).
  `logic_keepout(def)` = the bounding boxes of block z-runs at y >= `LOGIC_TIER_MIN_Y` (-5): for
  the tier macro two 8-deep riser strips; the logic tier over the body is free. Router marks only
  those strips (grid bottom .. y 1) as cell interior; Abacus closes rows only over them;
  `effective_area` counts only them; gpl gets `macro.tier/keepout`, puts density only on the
  strips and does not edge-snap, so wirelength centres the macro under its cells.
- **edge**: the flat macro (388 x 8 x 229) walls off every routing layer, gpl snaps it to the
  nearer west/east die edge at it 100 (`--macro-snap-it`). Unchanged from 5457e5e.
- Only shapes with an MCHPRS proof are accepted: `mem::measured(abits, bits, tier)`. Tier proofs:
  `mem_rf_4x4_tier`, `mem_rf_4x4_tier_timing`, `mem_rf_tier_geometry`, ignored
  `mem_rf_32x32_tier{,_timing}` and `RF_TIER=12 mem_rf_clocked_sweep`.
- Results (tmp/tier, binary from 65cb994, defaults + AGNI_MEM_MACRO=1, new gpl runs for tier;
  edge rows are the 5457e5e runs in tmp/rfm). All: 0 failed, 0 HARD, 0 router/hold violations,
  lockstep + register-file content check clean, CHECK PASS in MCHPRS.

  | run | mode | die (gpl area) | schem | reg2reg | high | period | time / peak |
  |---|---|---|---|---|---|---|---|
  | picorv32 s11 | edge | 1872x1872 | 1870x12x1867 | 604 | 108 | 959 | 408 s / 878 MB |
  | picorv32 s11 | tier | 1808x1792 | 1807x21x1789 | 486 | 75 | **773** | 274 s / 934 MB |
  | VexRiscv s1 | edge | 1968x1968 | | 642 | 75 | 897 | 478 s / 958 MB |
  | VexRiscv s1 | tier | 1904x1888 | 1882x21x1874 | 553 | 70 | **791** | 369 s / 1056 MB |
  | VexRiscv s2 | edge | 1968x1968 | 1955x12x1952 | 570 | 73 | 804 | ~450 s |
  | VexRiscv s2 | tier | 1904x1888 | 1887x21x1874 | 526 | 62 | **736** | 381 s / 1060 MB |

  picorv32 s11 without the macro is 775 rt (reg2reg 504, high 69; rerun with the new binary: same route
  hash a2959afbd36e9a92, 617 s / 1780 MB). Edge mode with the new binary on
  the old placement is bit-identical (route hash 96c2337261ab5e09, 959 rt).
- Open: the riser strips are fixed north/south of the body, so a macro can only be placed with
  both strips inside the die; the clock still enters through one C pin riser (no spine from below).
  Several macros per design since branch multi-macro (docs/multi_macro.md).

## Ternary systolic array next to picorv32 (2026-12-03, branch ternary-sa)

`examples/rom/tsa.v` (`ts_pe`, `ts_array`, `tsa`), `pico_tsa.v` + `pico_tsa4.v` / `pico_tsa8.v`, `tsa_prog.py N`.
Design note and numbers: `docs/ternary_sa.md`.
- PE = conditional inverter + one adder: weight 2 bits (bit 0 nonzero, bit 1 negative, as weights/tnr), -x = ~x + carry-in;
  partial sum DW + clog2(N) + 1 bits. `ts_array` has sa-dma's `sd_array` ports/timing except `wd` = 2 bits per weight.
- MMIO = pico_sa's (WSEL/ACT/CLR/ACCj) + ACTb stores at 0x1000_0080 + 4b for N > 4. `run.sh pico_tsaN` (RF=1 for `_rf`)
  uses the generic `pico_tsa_tb.v` (TOP/NAME defines, as sa-dma's run.sh); `.exp` from Python ternary matrix maths.
- Results (all 0 failed / 0 HARD / 0 router / 0 hold, lockstep clean, CHECK PASS): **pico_tsa4_rf** 8,636 cells, 6 macros,
  1840x1824, 2.93M blocks, s1/s2 **673 / 682 rt**, 550 s / 1.07 GB; **pico_tsa8_rf** 16,274 cells, 10 macros, 2528²,
  4.7-5.0M blocks, s1/s2 **971 / 865 rt**, 930 s / 1.9 GB. int8 pico_sa_rf: 15,763 cells, 5.05M blocks, 827-864 rt.
  Array-only: 116-128 cells per ternary PE vs ~580 int8; 41-52k blocks per MAC/cycle vs 183k.
- Period bound: resetn input paths and clock spread over the die, not the PE. CPU-fed rate is 1 vector / 29 (4-wide)
  or 43 (8x8) cycles; next step is the DMA (sa-dma).

## Die size and timing weight defaults (2026-12-02, branch defaults-tw5-die)

Two defaults changed, both for large designs only (`celllib::is_large`, > 500 nets; the 7-design
suite routes bit-identically to master, sorted route-dump md5):
- **Die = padded utilisation 0.8 per layer** (`effective_area`, `DEFAULT_TARGET_UTIL`). Padded mass
  is counted as gpl counts it (`padded_mass`: (w + spacing_x) x row pitch per standard cell, body +
  spacing for a flat macro, riser strips for a tier macro); `AGNI_3D=1` divides it over the layers.
  The old rule (10/3 of the (w+8)(d+8) footprint) gave padded util ~0.47-0.53. Knobs:
  `AGNI_TARGET_UTIL=u` (0 = old rule), `AGNI_DIE_SCALE=f` still scales the OLD die (override).
  The die is never narrower than the port row (picorv32: 1648 wide).
- **Auto-grow**: a legalizer that runs out of room (`AreaTooSmall`: Abacus "no row can hold cell",
  macro does not fit, row legalizer) grows the die 10% per side and retries, up to 8 times
  (`with_die_growth`, warns "growing the die"). Never triggered in the runs below.
- **gpl `--timing-w 5`** (was 1).
- **`observe_period` counts input-launched paths** (`StaReport.in_settle`). SHA-256 s2 failed
  lockstep in 1 of 297 cycles: reset_n -> NOT -> OR -> OR -> a 512-sink DFFE enable net reached
  its far E pins after the global sample (legal for capture: in2reg subtracts the late flops' clock
  arrival). Same route, period 822 -> 847, lockstep clean. The STA lines print both bounds.

Results (logs: `tmp/defaults/` in the branch worktree, gitignored; `run.sh` = place-export + gpl +
route + sign-off + MCHPRS check, `rr.sh` = re-route a run's gpl placement). All new-default rows:
0 failed after sink repair, 0 HARD, 0 router / 0 hold violations, lockstep clean, CHECK PASS
(register-file content check too with the macro). Period = the run period in rt.

| design | die old -> new | padded util | period old -> new (gpl seeds) | reg2reg / high (new) | hard-pass failed (new) | time / peak (new) |
|---|---|---|---|---|---|---|
| picorv32 + macro | 1808x1792 -> 1648x1312 | 0.53 -> 0.795 | s1 780, s11 773 -> s1/2/3 **650 / 622 / 632**, s11 627 | 360-420 / 58-85 | 44-52 | 202-251 s / 740 MB (was 935) |
| VexRiscv + macro | 1904x1888 -> 1456x1456 | 0.47 -> 0.798 | s1 791, s2 736 -> **546 / 541 / 526** | 307-334 / 58-72 | 14-23 | 234-275 s / 770 MB (was 1060) |
| SERV (seq_synth) | 1984² -> 1520² | 0.47 -> 0.800 | s1 668 -> **585 / 552 / 577** | 299-331 / 53-61 | 40-45 | 252-277 s / 684 MB |
| SHA-256 (seq_synth) | 3024² -> 2304² | 0.46 -> 0.800 | s1 1398 -> **844 / 847 / 823** | 476-486 / 76-106 | 37-58 | 631-732 s / 1.6 GB (was 2.0) |
| picorv32, no macro | 2800² -> 2192x2176 | ~0.5 -> 0.798 | s11 775 -> s1 **763** | 368 / 72 | 41 | 444 s / 1317 MB (was 1780) |
| picorv32 + macro, `AGNI_3D=1` | 1280x1264/layer (scale 1) -> 1040² | 0.795/layer | s11 849 (tw 1), 664 (tw 5) -> s1/2 **504 / 511** | 311-323 / 56-66 | 15-26 | 216-247 s / 570 MB |

Old numbers: picorv32 s1 = this binary with `AGNI_TARGET_UTIL=0 --timing-w 1` (route 5362c8e6cf749894);
the rest are the earlier tables (tier macro, VexRiscv, SERV/SHA "e" runs of 2026-11-29, docs/3d_two_layers.md),
measured with the old `observe_period`. Only SHA-256 and picorv32 without the macro had the input-path bound
binding (h2 847 vs 822, n1 763 vs 701 under the old rule); every other rerun kept its period and route hash.

Timing weight on picorv32 + macro s1 (same die): tw 3 685, tw 5 650, tw 8 560 rt. No cliff at 5;
higher looks better (see open items). Util 0.95 (`AGNI_TARGET_UTIL=0.95`, 1648x1104) on s11: 606 vs 627 at 0.8.
GPU gpl is not reproducible at a fixed seed, so the earlier s11 538 (scale 0.6, tw 5) did not repeat.

## On-die ROM and a self-contained CPU (2026-12-02, branch mem-rom)

`$readmemh` ROMs become a generated tier macro; no env needed. Design notes and numbers: `docs/mem_rom.md`
(section 7).
- **Lowering** (`yosys_json::lower_rom`): any `$mem_v2` with `WR_PORTS 0` -> `$__AGNI_ROM_{words}x{bits}_{hash}`
  (ports C, A, D; INIT kept). Synchronous posedge read only, no enable/reset, 2^n words <= 4096, width <= 64.
  Combinational-read ROMs are an error. Synthesis: `examples/rom/run.sh` (`memory_map r:WR_PORTS>0`).
- **Macro** (`celllib/rom.rs`): repeater-per-1-bit wired-OR cell on a 3x4 pitch, regfile-style decoder,
  `tierize` at `ROM_TIER_D` 8 (body under the logic, pins on risers). The footprint does not depend on the
  contents. Forces `dff_fall` (panics with `AGNI_DFF=classic`) and needs the tier mode.
- **Timing per shape, at build time**: `celllib/macro_sta.rs` (STA over the macro's own blocks) + a redpiler
  corner spot check (`rom::spot_check`); cached in `AGNI_MACRO_CACHE` (default `%TEMP%/agni_macro_cache`,
  bump `rom::GEOMETRY_VERSION` when the layout changes). Access 41 / 58 rt for 32x16 / 64x32 (1-D); 256x32 126 rt 1-D, 90 rt as the 2-D ROM now picks (below).
- **Gate model**: `sim::redstone::Mem` with `write: None`; lockstep/clocked treat the ROM as a flop.
- **Small designs**: the 10/3 die counts only the riser strips, so a big ROM does not fit at first; master's
  auto-grow (`with_die_growth`) grows it (romseq: one step).
- **Flow**: `examples/rom/flow.sh DESIGN SEED OUT` (place-export, gpl, `sim-mc-lockstep --sta`). Examples:
  `romseq` (32x16 sequencer), `mac` (4-lane int8 MAC, 64x32 weights), `pico_soc` (picorv32 + 256x32
  instruction ROM, stores -> `out`/`nstores`; `pico_prog.py` assembles the program and the `.exp`).
- **Results** (rebased on 31042a9, all 0 failed / 0 HARD / 0 router / 0 hold, lockstep clean, CHECK PASS):
  romseq s1 164 rt (31 s), mac s1 316 rt (976², 59 s / 242 MB), **pico_soc s11 815 rt** (2192x2176,
  1506 cycles, the program's 32 stores ending in 123456789; only clk and resetn levers; 462 s / 1.56 GB).
- Without a ROM nothing changes: picorv32 t11 route-bench hash 3fb4e9c5a5aa49d7 on this branch and on 31042a9.
- Open: several macros per design: see "Several macros per design" below. The 1-D depth limit is solved by the
  column-muxed 2-D ROM ("Column-muxed 2-D ROM" below).

## Column-muxed 2-D ROM (2026-12-03, branch rom-2d)

ROMs pick a 2-D organisation per shape; no env needed. Design note and numbers: `docs/mem_rom.md` section 8.
- **Layout** (`rom::rom`, `RomSpec.mux` = log2 words per row): rows hold M words, columns bit-major (the M
  columns of a bit adjacent); M mux bands (pitch 4) south of the array, each a select row SELN_j decoded from
  the low address bits like a word row, and one gate per bit (subtract comparator on the bit line, side fed
  15 by a repeater reading a hub-powered solid when unselected). M = 1 is the old geometry block for block.
- The line beside each gate's select solid carries a repeater there: dust next to it made `macro_sta`'s
  conservative weak-power rule chain every bit's output through the next bit's gate (STA 2x measured).
  `macro_sta::Graph::critical_path` (and `RUST_LOG=trace` in `rom::sta`, test `rom_sta_path`) prints the path.
- **Pick** (`pick_mux`): the lowest `est_access` (repeater count on the geometry); STA = estimate + 17-18 and
  the pick is the STA argmin at 256/1024/4096 words. `macros.rom_mux: m` (`AGNI_ROM_MUX=m`) forces m (0 = 1-D) for comparisons.
  Small ROMs stay 1-D (romseq 32x16, mac 64x32, 16x32 weight ROMs).
- **Proof**: same flow (STA + redpiler spot check per shape at library build, cache key now
  `rom-v2-{w}x{b}-m{m}-t{tier}`); the spot check adds every column of the last row and of row 0.
- **Access x32 (STA, redpiler)**: 256 words 126 -> **90** (86, M=4); 1024: 386 -> **150** (146, M=8); 4096:
  1414 -> **265** (261, M=16). Also 1024x64 190 (M=4), 4096x64 346 (M=8). Blocks/bit 26-31 -> 18-20,
  footprint 22-25 -> 14-18 blocks²/bit; 4096x32 is 1642 x 1131.
- `pico_soc1k` (`pico_prog.py 1k`): picorv32 + 1024x32 ROM, code blocks at words 0/300/800/1010, tables at
  960 and 512+16k; 33 stores, 2026 cycles. Seed 11, all 0 failed / 0 HARD /
  0 router / 0 hold, lockstep clean, CHECK PASS: pico_soc1k 1-D **2014 rt** (ROM 185x4139 forces the die
  to 4272x4256, 2071 s, 4.5 GB) -> 2-D **841 rt** (2192 die, 935 s, 1.67 GB); pico_soc 823 -> 793 (its
  period is input-path/skew bound, not ROM bound; within placement spread); romseq 164, mac 306 unchanged
  (1-D picked); pico_dma4_rf s1 986 (master 900-1049); pico_sa_rf s1 1-D 854 -> 2-D 901 (s2 882; register
  paths 808 -> 677, input paths worse; mixed at 256 words, see mem_rom.md; `AGNI_ROM_MUX=0` restores 1-D). Logs in the rom-2d worktree's `tmp/r2/` (n_p1k, n_p1k1d, n_ps, ps1d, n_rs, n_mac, n_sa*, n_dma4).
- Container/composter cell: assessed, not built (column ADC, 7-block analog segments, composter level 7
  is not stable in vanilla, containers outside the vanilla palette). Next density step: R1x2 (two planes).

## Several macros per design; systolic array next to picorv32 (2026-12-03, branch multi-macro)

Any number of tier macros per design (register files and ROMs). Design note and numbers: `docs/multi_macro.md`.
- **Rule**: macro footprints (body + riser strips) are disjoint with one spacing between them; standard
  cells may cover any tier body. A body under another macro would be crossed by that macro's risers,
  and the RF/ROM bodies share depths (stacking = M2, not built).
- **Abacus** (`import.rs abacus_legalize`): largest macro first at its gpl target; a macro meeting an
  earlier one moves to the nearest free slot ("macro N moved from"); none -> `AreaTooSmall` -> die grows.
  One macro: identical to before. **gpl**: with >= 2 macros, overlapping footprints are pushed apart after
  every step. **Die**: with >= 2 macros, at least padded footprints / `MACRO_PACK` 0.5. STA/hold/lockstep/
  gate model were already per macro cell.
- `examples/rom/run.sh` counts ROMs; `RF=1` keeps the CPU register file for `AGNI_MEM_MACRO=1`
  (`*_rf_synth.json`); `flow.sh pico_soc_rf|pico_sa_rf SEED OUT` with `AGNI_MEM_MACRO=1`.
  Yosys from oss-cad-suite needs `oss-cad-suite/lib` on PATH and Windows paths (`C:/...`) for `PICORV32_V`.
- Examples: `rom2` (2 ROMs, 118 cells), `pico_soc_rf` (picorv32 + ROM + RF macro), `pico_sa` (`sa4.v`: 4x4 int8
  weight-stationary array, one 16x32 weight ROM per row, MMIO coprocessor; `pico_prog.py sa` writes the
  program, weights and the expected stores from the matrix arithmetic).
- Results (all 0 failed / 0 HARD / 0 router / 0 hold, lockstep clean, CHECK PASS): rom2 s1-3 144-152 rt;
  **pico_soc_rf s11 600 rt** (s1 584; was 815 with flops), 1488x1472, 191 s / 767 MB; **pico_sa_rf s1 864 rt**
  (s2 827), 15,763 cells + 6 macros, 2496x2496, 537 s / 1.87 GB. 0-1 macro unchanged: route hashes
  pico_soc s11 0792423f99ace96e (same counts on master); picorv32+macro p11 38523fd3fb83e1eb on master and
  this branch (with `AGNI_MEM_MACRO=1`; without it the register file silently became 1x1x1 placeholders).
- Open: small designs export gpl at spacing 8 but route at 4 (positions rescaled, legalizer moves macros);
  greedy macro slots, not a packer; pico_sa period bound by resetn input paths and clock skew.

## Vanilla Minecraft as the main target (2026-12-03, branch vanilla-compat)

The deliverable must work in vanilla Java Edition, not just MCHPRS. Audit, rules and open risks:
`docs/vanilla_compat.md`; rule class `VAN`/`ANA` in `docs/rule_deck.md`.

- **Switch:** `drc::vanilla_rules()`, ON by default; `AGNI_VANILLA=0` opts out (experiments
  only). design.yaml key: `signoff.vanilla_rules`.
- **Sign-off simulates the vanilla deliverable.** `McSim::load` settles the raw export in MCHPRS,
  writes `<stem>.vanilla.schem`, and simulates that file loaded unprimed, as a vanilla paste
  behaves. The settled file holds every block state, comparator `OutputSignal` and levers on
  the pads. A plain export loaded unprimed fails: counter4 3/11, xor 3/4. `McSim::load_primed`
  is the old load.
- `export-vanilla -n X.json -o X.schem` writes `X.schem`, `X.ports.json` and
  `X.forceload.mcfunction`. pico_soc spans 19,182 chunks. `build` also writes
  `<out>.vanilla.schem`.
- **Exporter:** palette ids are now varints (they were raw bytes, and 128+ states would corrupt
  the file). The palette is sorted. Block entities are written.
- **DRC rules, all free in QoR** (suite and pico_soc route bit-identically):
  - HARD: VAN.SUP.2, VAN.STACK.1, VAN.BLK.1, VAN.PRI.1, ANA.*. All are 0 today.
  - PRACTICE: VAN.PRI.2 and VAN.BURN.1. VAN.BURN.1 is a static burnout bound: 4,361 of
    28,614 pico_soc torches exceed it.
  - INFO: VAN.CHUNK.1.
- **Torch burnout** (vanilla: 8 turn-offs in 30 rt):
  - The static and per-cycle bounds (`sim::burnout`) are too loose to sign off. The per-cycle
    bound equals the static one on pico_soc.
  - The measurement decides: VAN.BURN.2, the vanilla rule applied to MCHPRS torch turn-offs. Since
    2026-12-23 redpiler logs them itself and every cycle is measured (section "Torch burnout
    measured on redpiler" below); before, the interpreted engine only.
  - pico_soc measured max 3 turn-offs per 30 rt over the full testbench, 0 burnouts; the suite max 4.
  - Sign-off policy `signoff.burnout` on the interpreted engine (`signoff.burnout.engine: interp`, or a
    world redpiler cannot log; 2026-12-04, docs/vanilla_compat.md 3.1): `window` (default) runs
    200 cycles of the published-period run on the interpreted engine (cycles 0-99 from reset + the 100
    hottest per the VAN.BURN.1 workload profile), the rest on redpiler (engine switch at the window edges:
    flush + `Compiler::reset` hands blocks and scheduled ticks back, a compile takes them); `full` = that
    whole run interpreted (release); `off` = UNVERIFIED (experiments). metrics `burnouts`, `burnout_window`.
  - MCHPRS fork at f6a82d6 (agni-torch-offs) since 2026-12-23; f5cd320 (agni-parity; redpiler runs pistons)
    from 2026-12-04, c682eec before.
- **Analog nets:** `(* agni_analog = L *)` on a wire. The router uses no repeater and keeps
  the strength budget to the sink. `RoutingResult.analog` predicts each sink strength. Test:
  predicted 3, MCHPRS 3.

## DMA-fed systolic array (2026-12-03, branch sa-dma)

Design note, prior-art survey and numbers: `docs/sa_dma.md`. One parameterised file, `examples/rom/sa_dma.v`
(`sd_dma`: N, DW, AW, QD, TERNARY, PE_RST), top `pico_dma.v`, wrappers `pico_dma4/8` (int8), `pico_tdma4/8`
(ternary `ts_array` from tsa.v), `pico_tdma8n` (ternary PEs without x/sum reset).
- **Buffers** = the proven 32x32 2R1W register-file macro (`AGNI_MEM_MACRO=1`): N/4 activation banks (DMA reads
  a whole vector per cycle on port 1, CPU reads back on port 2) + one result RAM per column (each column
  writes its own RAM on its own skewed cycle; port 2 reads the old word for accumulate). No reuse of an
  existing DMA: all surveyed ones are bus-mastering mem-to-mem engines (bus logic we don't need).
- **MMIO**: DESC0 0x40 {dst, sstride, len, src}, DESC1 0x44 {acc, wsel, dstride} = push, STATUS 0x48
  {busy, queued, done}, CAPS 0x4C, CTRL 0x50 run; buffer 0x1000, results 0x2000. Strides/addresses mod 2^AW.
  One vector per cycle across descriptors with the same weights; a weight switch costs 2N bubbles.
- `pico_prog.py dma|tdma N` writes program, weights and the expected stores from the matrix arithmetic;
  `run.sh pico_dma4|pico_dma8|pico_tdma8|pico_tdma8n` (RF=1) runs RTL tb, synthesis, netlist-vs-RTL vectors.
- Results (flow.sh, AGNI_MEM_MACRO=1, full bar): **pico_dma4_rf 900-1049 rt on s1-s3** (17.3k cells, 11 macros,
  2624², 2.2 GB); pico_dma8_rf s2 1574 rt (47.2k cells, 20 macros, 4352², 80 min / 6.1 GB; s1 had 2 HARD DRC:
  a routed wire on dff_fall's top-layer clock dust (4,1,3), fixed on branch router-short: no routed wire directly on a
  cell block; s1 now 1516 rt / 59 min / 6.2 GB, and 1508 rt on the old s1 placement, full bar); pico_tdma8_rf 924 / 1043 rt (18.2k cells); **pico_tdma8n_rf 860 / 928 rt** (16.5k cells, no PE x/sum
  reset; 0.069-0.074 MAC/rt streaming vs 0.0015 CPU-fed). Streaming MAC/rt vs CPU-fed: 24-28x (int8 4x4), 45-49x (ternary 8x8).
- sa4.v (pico_sa) skewed rows 0 and 1 by the same amount (fixed on router-short: i + 1 registers per row, as sa_dma.v;
  `sa4_tb.v` checks the accumulators cycle by cycle, run by `run.sh pico_sa`). pico_sa_rf s1 816 rt after the fix (15,919 cells).

## Cell library: comparator XOR, pulsed latches (2026-12-03, branch cell-lib)

Details, tables and the MCHPRS proofs: `docs/cell_lib.md`.

- **Comparator XOR (7x7 instead of 7x18): the DEFAULT since the integration of 2026-12-03**
  (`synthesis.cells.xor: cmp`; `synthesis.cells.xor: std` / `AGNI_CELL_XOR=std` selects the classic
  cell; results before/after in `docs/integration_2026-12-03.md`).
  - Bug fixed: the exporter left the cell's comparators on air, giving 586 HARD SUP.1 on hw1.
    `assemble_layout` now puts a support under cell comparators. DRC PIN.2 exempts supports
    under a cell's own blocks.
  - Default routes are unchanged: suite md5s are the same as master.
  - Results with cmp, all clean (0 HARD, 0 hold, lockstep, CHECK PASS):
    - hw1 period 175 -> 149, blocks -15%.
    - bnr 203 -> 185.
    - picorv32+macro 665 -> 548 and 635 -> 531, die -15%.
    - SHA-256 839 -> 798, die -15%.
    - tnr: 2 of 3 seeds win.
  - **Recommended as the default**: a one-line change in `CellLibrary::new`. It is not flipped on
    the branch because it changes every baseline.
- **Pulsed-latch flops (`synthesis.dff: pulse`, was `AGNI_DFF=pulse`; opt-in).**
  - Cells: 5x5 DFF / 9x5 DFFE, each with its own pulse generator. Setup 2 / hold 2 (E setup 3),
    c2q 3.
  - In-cell hold pads go to 0..6 rt, set after routing (`sim::hold::pad_pulse`,
    `RoutingResult.cell_pad`).
  - STA and hold are pulse-aware. Hold stays a hard sign-off check.
  - Suite: all 7 pass.
  - SERV and picorv32+macro FAIL hold. Clock arrival spans 3..256 rt, and a same-edge latch
    has no high-time margin.
  - Do not use it on large designs until there is a low-skew clock tree (see the doc's options).

## Macro placement: legalize + anneal in gpl (2026-12-03, branch macro-placer)

Research (the Partcl x HRT Macro Placement Challenge 2026, TILOS, DREAMPlace/RePlAce), design and
numbers: `docs/macro_placement.md`. Lessons used: analytical placement, then legalization, then a
local search on the real objective; fix the macros and re-place the cells around them.
- **gpl `--macro-place sa`** (opt-in; default `push` = master's behaviour, chosen 2026-12-03 because the
  period did not improve): only with >= 2 macros, all tier macros. When gpl
  converges, `tools/gpl/macro.py` legalizes the macros with exactly `abacus_legalize`'s rules
  (greedy from 3 orders, least displacement; shelf packing if none fits), anneals them (shift/swap/
  jump, every state legal) on HPWL of macro nets + `timing_w` x criticality-weighted arc length with
  the cells fixed, pins them, and runs 300 more iterations (`--macro-refine-it`) so the cells follow.
  Rust then never moves a macro on large designs. 0-1 macro and edge macros: old code path.
- `--macro-hold-w` (off): clock-skew proxy in the SA cost. `place.macro_pack: f` (was `AGNI_MACRO_PACK=f`; Rust, default 0.5):
  multi-macro die floor = padded macro footprints / f.
- `place.macro_legal` (2026-12-23, branch macro-pack, `docs/routing_3d.md` section 5.9): slots (default: one macro
  at a time to the nearest free slot, the die grows where there is none) / pack (`src/placer/macro_pack.rs`: all
  macros of a plane give way a little under the placer's arrangement) / auto (pack above 1 layer, on 1 layer only
  where the slots fail; proposed as the default). gpl `--macro-place pack` (`place.macro_place: pack`, opt-in) does
  the same inside gpl and then moves the cells.
- Benchmark designs: `examples/rom/gen_rombank.py` -> `rombank16`, `rombank32` (16/32 ROMs, 3 shapes,
  lanes in a ring), `rombank32b` (macro-bound die). `GPL_ARGS` passes gpl flags through `flow.sh`;
  `tools/gpl/macro_metrics.py` tabulates runs.
- Results (2 seeds each, every run 0 failed / 0 HARD / 0 router / 0 hold, lockstep clean, CHECK PASS):
  routed wire -2..-18% on rombank16/32/32b (rombank32b: 13-14 legalizer moves of up to 574 blocks ->
  0), +-0.7% on pico_soc_rf / pico_sa_rf. Period not better: reg2reg equal, but the hold-planned high
  time grows on the ROM banks (rombank16 322-331 -> 353-357 rt), pico_sa s1 849 -> 827, s2 862 -> 926.
  `AGNI_MACRO_PACK=0.7` on rombank32b: die 1632x1616 -> 1376², period 563-586 -> 489-540 rt.
- 0-1 macro unchanged: route hashes pico_soc s11 0792423f99ace96e, picorv32+macro p11 38523fd3fb83e1eb
  (`AGNI_MEM_MACRO=1`), from the repo root. Suite 7/7 both columns, `cargo test --release` 126 passed.
- Open: hold/clock skew in the macro cost (needs routed clock arrival), packing default, small-design
  spacing rescale (rom2 still gets one Rust move), N/S riser flip (needs a mirrored generator + proof).

## A GPU target: Vortex (2026-12-17, branch gpu-target)

Feasibility report, sizes, estimates and results: `docs/gpu_target.md`. Sources and licences:
`examples/vortex/PROVENANCE.md`. No change under `src/` or `tools/`.
- **Vortex** (vortexgpgpu/vortex v3.0, Apache-2.0): RTL not vendored, read from a clone at the pinned commit;
  configured by `-DVX_CFG_*` (`examples/vortex/vortex.cfg`). tiny-gpu has no licence: not usable.
- **Frontends**: Yosys + slang plugin for synthesis (`read_slang`; Yosys' own frontend cannot read it);
  sv2v v0.0.13 + iverilog for the RTL simulation (`vortex_sv2v.sh`, `sv2v_post.py`; 20-30 min to convert).
- **Sizes** (our recipe, DFFE kept, no caches / local memory / F, `MEM_BLOCK_SIZE=4` and 1 bank = a 32-bit
  word bus): 1 warp x 1 thread RV32I **26,130** cells; 2 warps x 1 34.7k; + M + Zicond 35.1k; 1 x 2 40.7k;
  2 x 2 52.9k; 1 x 4 66.0k. The default 512-bit x 2 bus costs 9.4k cells and 2,358 port bits. Vortex's
  own memories (17 small 1R1W queues and banks, 4.7 kbit) become flops; none needs a macro.
  `vortex_synth.sh VORTEX_DIR NAME TOP OUTDIR "FLAGS"` sizes any configuration.
- **`vx_soc`** (`examples/vortex/vx_soc.v`, `farm/designs/vx_soc.yaml`): the unmodified `Vortex` top + a host
  sequencer (DCR writes, `start`, wait for `busy`) + 256x32 kernel ROM macro + 32x32 result RAM (register-file
  macro). Two kernel launches (`vecadd` over 8 blocks, `fold` over a 4 x 2 grid), 24 words read back, on-die
  checksum -> `done` / `pass`; only clk and resetn levers. 24,563 cells + 2 macros, 5,351 cycles.
  `run.sh VORTEX_DIR OUTDIR [RTL.v]`: `vx_prog.py` (image, host table, expected words from Python), RTL sim,
  synthesis, netlist sim, vectors compared byte for byte. `RS=1`: the same kernels from `rs/kernels.rs`
  (rustc riscv32i target) pass on the RTL.
- **Kernel ABI**: the image starts with exactly five instructions (read the entry and argument CSRs, call,
  `wsync`, `tmc x0`); the scheduler re-enters a warp by rewinding the PC 20 bytes.
- **Pins tied to 1**: ABC left an AND with an input tied to 1; the flow has no tie cells and LVS fails it
  (`LVS.CONST1`) after routing. `run.sh` runs `opt -fast; abc; opt -fast` once more and `netlist_check.py`
  fails the build on a pin tied to 1 or a cell type outside the library.
- **Results** (gpl seed 1, defaults, binary of 496b85b; all 0 failed / 0 HARD / 0 router / 0 hold, LVS PASS,
  at-speed and every-pin runs clean over 5,352 cycles, 0 burnouts, CHECK PASS): flat 3088², 9.07M blocks,
  **695 rt**, 52 min / 3.2 GB; `place.layers: 4` 1552 x 1536, 7.95M blocks, **422 rt**, 45 min / 2.3 GB.
  Another placement of each (cut off in the every-pin run, all earlier checks clean): 663 / 403 rt.
  Sign-off is 29-33 min of that (5.3k cycles).
- Open: threads (1 x 2, then 2 x 2 at 4 layers) with a `split` / `join` and `wspawn` test kernel; data RAM
  beyond 32 words (several register-file macros, or a 1R1W RAM macro); seeds 2-3 and a farm entry;
  `signoff.burnout: full` not run; a pin tied to 1 should be rejected when the netlist is read.

## Layout vs schematic (2026-12-08, branch lvs)

`src/lvs/`, design note `docs/lvs.md`. Extracts the netlist from the exported schematic alone (blocks +
ports sidecar; never `RoutingResult`/`Placement`) and compares it with the Yosys netlist.
- Sign-off step `signoff.lvs` (default true) after every export that is simulated (`prepare_mc`, `sim-mc`,
  `export-vanilla`), on `<stem>.vanilla.schem`; fails sign-off like HARD DRC. CLI:
  `agni-pnr lvs -n X.json -s X.vanilla.schem [--config D.yaml] [--extract-out f] [--edit x,y,z=block]`.
- Checks: every cell template block for block (state ignored), each instance's internal conduction equals
  the template's in isolation (CTX), no unexplained blocks, no leaks into/out of cell interiors, and per
  driver a topology flood (shorts, conservative) + max-strength flood (opens/weak, conservative) over the
  DRC deck's static edge model. Info only: FLOAT, LEAK.SAME, PORT.UNBUILT.
- Ports sidecar now has `cells` (instance origins, used only to locate) and `const_outputs` (output bits
  tied to 0/1: no pad; `McSim::read_output` returns the constant). LVS found picorv32 p11's `eoi[0]` pad
  on the clock wire and `trace_data[7..9]` on a flop wire (constant outputs were advertised at unreserved
  pads).
- Runtime: suite < 0.01 s, p11 1.75 s, pico_soc 3.41 s; all PASS; p11 route_state_hash unchanged.

## Port strip evacuation and measured-burnout repair (2026-12-09, branch fix-2d-seeds)

Two flat (2D, defaults) failures on gpl seed 2. Both fixes only act when the old path fails, so every
passing route is bit-identical: suite (farm: routes identical), p11 route_state_hash 6c0f20dd73808367,
SERV s1/s3 and SHA-256 s1/s3 (hashes and periods equal to master).

- **Port strip** (`docs/port_strip.md`). SERV s2 left 3 pad nets unrouted. The rows north of the first
  cell row (z < 0) are the only way to pads and first-row pins, and long port nets ran east-west through
  them (the guide's ties go to the lowest z, and the strip is empty when port nets are routed), walling
  other pads in from the south, above and north. The tiers cannot fix that: every victim is another
  pad's long net and comes back through the strip (VictimStuck at depth 4-5, then RipCap).
  `Strip` / `StripCtx` (router/mod.rs): a strip cell farther than `route.strip.reach` (16) columns from
  both ends of a connection is through traffic. **Strip evacuation** (`route.strip.repair_cost` 4,
  `repair.rs evacuate`), only when the tiers end with a pad or first-row pin unrouted: snapshot, rip
  every branch with through traffic (frozen clock trees stay), price the strip, route the failed sinks
  first and then the ripped ones, tiers once more; kept only if fewer sinks fail, else the snapshot is
  restored bit for bit. SERV s2: 488 branches ripped, 25 s, 3 -> 0 unrouted, full bar, period 439 rt
  (route state e36b65e6786f4235).
- `route.strip.cost` (0 = off) prices through traffic from the hard pass on: SERV s2 45 -> 38 hard-pass
  failures and half the repair time, but 1 net still unrouted and every route with pads changes. Opt-in.
  `diag.repair_ckpt` saves / loads the state after the tiers (re-run the evacuation without them).
- **Measured-burnout repair** (`docs/vanilla_compat.md` 3.2, `src/sim/burn_repair.rs`,
  `clocked_cmds::signoff_rounds`). SHA-256 s2 measured 2 burnouts: the output torch of AND cell 4366 and
  the pin-B torch of NAND cell 4367, one ripple-carry chain, 8 turn-offs in 30 rt in cycle 154. Cause: a
  carry glitch train (pulses 1-3 rt wide every ~4.3 rt for 30-70 rt). A real vanilla hazard, and the
  rule is exact, so the measurement is not relaxed (other seeds stop at 7).
- A delay-4 repeater is a glitch filter: output on and off for >= 4 rt each, so a torch behind one
  filtered pin turns off <= 4 times in 30 rt and behind the merge of two <= 7 (NOT/AND/NAND/OR/NOR; no
  proof for XOR or a MUX select). Measured in MCHPRS (`prim_tests`: `repeater_delay_4_filters_glitch_trains`,
  `two_filtered_inputs_cannot_burn_a_torch`, `repeater_filter_delay_bounds`).
- On VAN.BURN.2 burnouts, each data pin into a burning torch's cell gets a filter: the nearest repeater
  upstream on its branch goes to delay 4, or a new repeater goes on the nearest cell where the router's
  rules allow one (flat straight-through, no branch point, nothing downstream touching the rest of the
  net). Then DRC, export, vanilla load, LVS, STA, hold plan and both sign-off runs are redone, and the
  burnout run measures the earlier windows again. At most `signoff.burnout.repair` rounds (2; 0 = off).
  STA counts a filter at 2D - 1 = 7 rt (`net_cell_arrivals_late`, `RoutingResult::filters`), hold at D.
  Clock nets, analog nets and macros are never touched; a torch only the clock reaches fails as before.
- SHA-256 s2 (same route, d931bb81798bca44): the first sign-off measures the 2 burnouts and the repair
  raises 3 route repeaters to 4 rt (nets 6219, 5672, 5673 into 4367.B, 4366.A, 4366.B); the second measures
  0 burnouts (most 7) over the same 200 cycles; period 527 rt unchanged, full bar, one more sign-off round
  (+25 min on a loaded machine). New repeaters are rare on real routes (nearly every branch has a repeater
  near its pin); `burn_repair::tests` put one on every branch of adder4 and counter4 (74 repeaters): deck,
  LVS and vectors pass.
- Same route with `signoff.burnout: full`: all 297 cycles measure the same 2 burnouts and no other, 0 after
  the 3 filters (most 7, on 120 torches). With `signoff.burnout.limit: 7` (experiment): 114 burnouts on 89
  torches -> 93 filters (1 new repeater) -> 15 on 12 other torches -> 13 filters -> 0 (most 6), full bar,
  period 527 rt, settled period 756 -> 781 rt.
- `signoff.burnout.limit` (8 = vanilla) lowers the limit for experiments. Diagnostics added on the way:
  `diag.burn_cycles` (measure given cycles only), `diag.burn_probe` (trace a cell's redstone around its
  hottest window), and the VAN.BURN.2 report lists the hottest torches with cell, nets and turn-off times.
- Metrics: `strip_evacuated`, `burn_repair` {rounds, filters, new_repeaters, burnouts_before}.
- Open: the evacuation starts only after all tiers have failed (19 min on SERV s2 before a 25 s fix);
  `window` mode measures 200 of SHA-256's 297 cycles (`signoff.burnout: full` for a release); 120 SHA-256
  torches sit at 7 of 8 on seed 2 (limit 7 would clear them at +2 sign-off rounds and a longer settled
  period); on a design under 500 nets the repair round runs the deck only with `signoff.drc: on`.

## Self-running CPU with a display and a vanilla clock (2026-12-17, branch cpu-display)

`docs/cpu_display.md` (the SoC, the program, the routed runs) and `docs/vanilla_clock.md` (the clock
generator, where it lives, its proof). One Rust change: the `sim-world` subcommand; routes are untouched
(suite: routes identical, p11 route_state_hash 6c0f20dd73808367).

- **`pico_disp`** (`examples/rom/pico_disp.v`, `farm/designs/pico_disp_rf.yaml`): unmodified picorv32 +
  64x32 program ROM + register-file macro + reset synchronizer + a display register: any store shows
  `mem_wdata[15:0]` as four BCD digits on 28 registered segments, 3 pads each
  (`seg[3 * (7 * d + s) + k]`); `----` in reset. 5,718 cells + 2 macros. Inputs: clk, resetn.
  `RF=1 examples/rom/run.sh pico_disp` (RTL TB over 10,050 values, synthesis, gate-level vectors equal).
- **Yosys turns constant decoders into memories**: a constant `case` (`proc_rom`) or a constant table
  indexed by a signal (`memory_bmux2rom`) becomes `$mem_v2`, i.e. one more ROM macro per instance with
  `RF=1`. Write small decoders as AND/OR of compares; `run.sh` asserts the memory count.
- **Program** (`pico_prog.py disp`): a BCD counter, 0000, 0001, ...; 8 cycles per update (addi 3 + sw 5),
  14 and 11 around a decade, 9.16 on average; the first value 10 edges after reset is taken in.
- **Routed, full bar on every run** (seed 1 unless noted): flat 456 rt (1365 x 21 x 1355, 7,310 chunks);
  4 layers 322 rt (695 x 57 x 666, 1,848 chunks; seeds 2, 3: 332, 315 rt); 6 layers 286 rt
  (635 x 81 x 627, 1,600 chunks); 8 layers 324 rt (526 x 101 x 493, 1,023 chunks). 6-8 min, <= 0.63 GB.
- **The clock generator is not in the netlist.** P and H come out of the sign-off of the design, sign-off
  needs to drive the pad itself, and a pulse ring is not synchronous logic. `tools/mc/clockgen.py`:
  `gen --period P --high H --design X.vanilla.schem` (a repeater ring of delay P holding one pulse H
  wide, plus a run latch: ten wall torches, 1 lever; any P, odd too), settle with `sim-world --settle-out`, `merge` (the clk
  pad's lever becomes a stone powered by the last repeater; the generator comes to the pad from the
  north or, when a net is in that column, from the west), `wave` (trace check).
- **`clockgen.attach` is the safety net**: every clock cell must be air in the design, no design block may
  touch one, nothing above the pad or beside its support, and the design's blocks may differ from the
  signed-off file only in the clock's cells. It refused 2 of 6 runs from the north (a long net north of
  the pad row at the pad's tier); both fit from the west.
- **`agni-pnr sim-world --schem X.schem --at T:lever=0|1,... [--watch ports] [--sample START:STEP:COUNT,...]
  [--interp all|A-B] --ticks N --out TRACE [--settle-out Y.schem]`** (`src/world_cmd.rs`): a schematic as it
  stands, loaded unprimed, scripted levers, port levels to a trace; VAN.BURN.2 on the interpreted ticks
  (since 2026-12-23, without `--interp`: on every tick, from redpiler's torch turn-off log).
  No netlist, no harness clock. `--watch` flushes redpiler every tick: small worlds only; use `--sample`
  on a design.
- **Proof** (`examples/rom/free_run.sh RUN OUT`, `pico_disp_check.py`): the merged schematic on its own
  clock with only the `run` and `resetn` levers: the clock at the pad exact to the tick in every cycle,
  the display values equal to `pico_disp.exp`, every pad equal to the RTL vectors cycle for cycle from the
  edge that takes reset in, the reset lever released at every phase of the clock, 0 burnouts. PASS on the
  flat, 4-, 6- and 8-layer runs.
- **Use**: force-load the build (`merge` writes `<out>.forceload.mcfunction`; the generator and the
  design must tick together), `run` on, wait three periods, `resetn` on. Since the latch generator
  (2026-12-23, docs/vanilla_clock.md section 2) `run` is a pause switch: off pauses the design (at most
  one more clock edge), on continues it, at any moment (`clockgen.py torture`: the lever moved at every
  phase, 18,120 cases, 0 faults). The first generator needed a wait of P + H before `run` on again.
- **Lamp digits** (2026-12-23, `farm/designs/pico_disp_lamps.yaml`, docs/cpu_display.md section 6): the
  84 segment pads sit in a digit field (`place.pads`, map from `examples/rom/pico_disp_pads.py`) with a
  redstone lamp under every output pad (`export.output_lamps`). 8 layers, seed 2: 302 rt, 523 x 101 x 514
  (533 wide with the generator from the west), full bar; on its own clock every lamp equals its pad in
  every cycle. `sim-world` samples lamps (`lamp(<port>)` columns). `tools/mc/loader.py PACK DESIGN
  --corner X Y Z --view-lamps` writes `agni:cpu`: force-load, wait until every chunk is loaded, place
  the tiles in batches, say "placed" only when every tile and every seam block is there, move the
  player in front of the lamps (tools/mc/README.md).
- Nothing here was run in the real game: the proof is MCHPRS, as for every design.

## Self-test inside the game (2026-12-23, branch selftest)

`docs/mc_selftest.md`. A data pack that tests a build in real Minecraft and prints PASS or FAIL in chat.
One Rust change: the `world-serve` subcommand; routes are untouched. **Not run in the game yet**: checked by
an interpreter of the pack's commands on MCHPRS.

- **`tools/mc/selftest.py OUT --jar ... --manifest M.json`**: the pack of `schem2pack.py` plus
  `agni:test_<design>`, `agni:test_all`, `agni:test_stop`. A test force-loads the build (rectangles of
  240 blocks: at most 256 chunks a command), waits for the chunks (`execute unless loaded`), checks the
  pads, saves the levers, runs the vectors of the `.tv` on the sign-off's schedule, restores, prints
  `PASS n/n` or the failing vectors with inputs, expected and actual bits. `--tests-only`: no tiles,
  and only `test_<design>`, `site_<design>`, `test_stop` (no `test_all`): `test_stop` and `zz/init`,
  `go`, `go1`, `stop1`, `stop_run` are the same text in every pack, so a designs pack and a tests pack
  can share a world. Regenerate every pack of a world when the generator changes.
- **Build id**: `schem2pack.schem_id(schem)` (31 bits of a SHA-256 of the content). The pack that
  places a build writes it into the world (score `#id_<design>`, objective `agni`) with the corner
  (storage `agni:site`); the test refuses another id and prints one gray line when there is none.
  `agni:site_<design>` records only a position it could read back (a marker in an unloaded chunk
  cannot be selected). Force-loading is asked and restored chunk by chunk.
- **One scheduled function** (`agni:zz/go`) dispatches by macro from storage `agni:t {x,y,z,d,s}`: a
  scheduled function runs as the server at world spawn, so every step is `execute positioned`. The
  place of a build is in storage `agni:site`, recorded by `agni:<design>` / `agni:all` (which here
  force-load before placing) or baked in from the manifest's `sites` (the CPU: 16 -59 16).
- **Lever write = `setblock <pos> minecraft:lever[face=floor,facing=north,powered=...]`** (default mode,
  never `strict`). The Minecraft Wiki guarantees block updates to the six neighbours of a block placed by
  a command; a click also updates the neighbours of the block under the lever, a command is not
  documented to. Guards: the generator's `AUDIT` (nothing may take power through the block under a
  lever) and a look at the wire beside the lever after every write (`#drv`, the `harness:` line).
- **A command is one redstone tick behind a click** (scheduled functions run before the block ticks
  of their game tick): combinational vectors get P + 2 rt (+ 2 with pad lamps); clocked designs keep
  P, H, in_lead and need `P - in_lead - clk2out >= 1` (generator stops otherwise).
- **`tools/mc/selftest_timing.py`** takes P, H, in_lead from `sim-mc-clocked --sta` and requires that
  run's settled schematic to equal the pack's, block for block. pack1: xor 7, counter4 27/13/11,
  adder4 49, sevenseg 33, alu4 65, shift8 35/17/13, mult4 87, calc 65 (needs `--anneal`).
- **`free_run` entry** (a design on its own clock, `clockgen.py`): pause the clock and hold reset, wait
  for the generator to rest (latch generator, sidecar `clock.lockout`: P + lockout + 16; the first
  generator without a latch: P + H + 8), start it, find the rise (latch: it must come 2 x `first_rise`
  - 4 .. + 8 game ticks after the lever), four clock reads a cycle against the sidecar's P and H, release
  reset, follow the pads once a cycle through the runs of equal outputs of the RTL vectors; each value
  must stay exactly its cycles. `"release": 0` for an active-high reset. The test leaves the clock
  paused and reset held.
- **Pads decide, lamps are checked** (`export.output_lamps`, sidecar `lamps`): the verdict is read at
  the pad wires; at the same read every lamp must show its pad (`lamps:` line), and a missing lamp
  fails the preflight. A lamp turns off 2 rt after its pad: never time a test by lamps.
- **Never remove force-loading from a latch generator that is not at rest** (a ring that loses its
  pulse with the latch set does not restart): the end of a test and `agni:test_stop` wait
  `rest_wait` first when the test added the force-loading (`#fnew`, functions `rest` / `unrest`, the
  pack stays busy). The lamp CPU installed in `redstone2`: `D:/agni-ops/selftest/pack_cpu_lamps_test`
  (tests only, 60 functions, no name of `D:/agni-ops/cpudisp/pack_final`, `pack_final_fix1` or
  `pack_final_v2`), 28,632 game ticks.
- **Tile seams: `place template` without `strict` runs shape updates** (and `strict` blocks are not
  shown by 26.4's client). A block whose support is in a tile placed later is removed by the game: 23
  wall torches of the lamp CPU. `schem2pack.seam_blocks` finds them (any direction);
  `loader.py` sets the support blocks before the first tile, sets and counts the seam blocks at the
  end (`NAME_seam`), counts one block per tile (`NAME_finish`) and only then says "placed"
  (`NAME_done`). It waits for the chunks by polling (`NAME_wait`, `execute unless loaded`), since
  `place template` fails silently on an unloaded chunk, and leaves no function that places every
  tile at the player. `mcfn.py` removes a block whose support is air when its tile lands;
  `tools/mc/loader_check.py --no-drops` is the check (light: 0.53 GB, 7 min for the CPU). Not
  modelled: wires and torches at a seam between two batches (a flip-flop may come up differently:
  reset after placing).
- **`/forceload` takes 256 chunks a command and a relative rectangle of 256 blocks is 17 x 17 chunks**
  unless its corner is on a chunk border: 240 blocks a rectangle (`selftest.py`, `clockgen.py merge`,
  `export-vanilla`), or chunk coordinates (`loader.py`).
- **`selftest_check_free.py`** compares the placed world with the schematic level by level and has
  `--mem-limit`: the lamp CPU check is 0.43 GB (0.12 python + 0.31 world-serve), 10 min, a light job.
  A small latch testbed needs no queue slot at all: `D:/agni-ops/selftest/free_latch` (counter4 with
  lamps, generator of 90 rt; 3 s). In a lamp build the pads of one segment touch: a cut-wire check
  must not take a neighbouring pad for the feeder.
- **`agni-pnr world-serve`** (`src/serve_cmd.rs`): an MCHPRS world on a stdin/stdout line protocol
  (`new`, `template`, `schem`, `put`, `setblock [strict] [lag]`, `use`, `get`, `dump`, `tick`, `burn`).
  `setblock` updates the block and its six neighbours only: the documented minimum.
- **`tools/mc/mcfn.py`**: interpreter of the commands the pack uses; unknown command = error. Models the
  order in a game tick, view and simulation distance, asynchronous force-loading, 256 chunks per
  forceload, 65,536 commands per chain; records every command the game would fail silently.
- **`tools/mc/selftest_check.py`** (pack1, 40 checks, 2 min): PASS 8/8 in four timing models (MCHPRS
  tick on even/odd game ticks x command lag on/off), player near and far, slow chunks; every design
  FAILs with an output feeder cut; wrong expected bit, a third of the period, a cut lever wire, stop
  in mid-test, mid-`test_all`, mid-placement. `selftest_check_free.py`: the same for a `free_run`.
- **Durations**: `test_all` of pack1 is 39,642 game ticks (33 min at 20/s; the calculator's 256
  vectors are 29). Use `/tick sprint`; everything is counted in game ticks.

## Torch burnout measured on redpiler; scheduled ticks per game tick (2026-12-23, branch burnfast)

VAN.BURN.2 no longer needs the interpreted engine. Docs: `docs/vanilla_compat.md` 3.3 (the log) and
3.4 (VAN.TICK.1), `docs/rule_deck.md` (VAN.TICK.1).

- **The log.** The MCHPRS fork (branch `agni-torch-offs` off `agni-parity`: a05667d, fd70521, 67904c8, f6a82d6)
  logs torch turn-offs in redpiler's direct backend (`Compiler::log_torch_offs`, `drain_torch_offs`: a
  list of (node, tick) pushed in the torch arm of `tick_node`; about 170 changed lines in the redpiler
  crate for the log, the tick counter and the scheduler fix together). `Engine::with_torch_log`
  drains it every tick, orders the tick's turn-offs by position as `McSim::tick` reports them and feeds the
  same `TorchMonitor`: the rule, the limit, the hot-torch report and the repair are untouched.
- **The fork revision**: `Cargo.toml` pins the five MCHPRS crates to f6a82d6 (branch `agni-torch-offs` of
  ashvin-verma/MCHPRS, was f5cd320). Its `cargo test --workspace` has 2 known failures, both older than the
  branch: `blocks::repeater_id_test` and `comparator_id_test` compare against outdated block-state ids.
- **Default changed: `signoff.burnout.engine: redpiler`.** The first sign-off run stays on redpiler and
  EVERY cycle is measured, in `window` mode too (the windows only rationed the interpreted engine).
  `interp` is the old measurement. A design that burns only outside the old windows now fails or enters
  the repair loop: that is what `full` always gave. Fallback: when `log_torch_offs` refuses (a world with
  pistons, an optimized compile) the windows are measured on the interpreted engine and the report says so.
  `diag.burn_probe` keeps the interpreted windows; `diag.burn_cycles` restricts the log too.
- **Equality is measured, not proven.** Both engines run a tick's scheduled ticks by priority, then in
  scheduling order, but the order in which one update schedules several ticks is each engine's own; a
  race could come out one glitch different. `diag.burn_compare: true` runs the burnout run on both
  engines over the same windows and fails unless the monitors are equal (it prints where they part).
  Run it when a new cell or macro type goes in. Every comparison so far is equal, digest for digest:
  p11 all 1,108 cycles (1,251,744 turn-offs), SHA-256 seed 2 before and after the burn repair (200 cycles,
  2.3 M each, the 2 burnouts in both), SERV seed 1 (200 cycles, 511,379), romseq, rombank16, rombank32b and the
  RAM macros of ramtest (all cycles), VexRiscv (wishbone harness), picorv32 under ISA programs, and the pico_tdma8n and vx_soc2 worlds in `sim-world` (table in 3.3).
- **Speed** (measured, loaded machine): p11's burnout run 155.0 s -> 30.1 s; SHA-256 seed 2 every cycle
  1,301.7 s -> 54 s, whole flow with a repair round 4,567 s -> 1,567 s; a 36k-cell world 157.0 s -> 2.9 s
  for the same 15,400 rt.
- **One real engine bug on the way** (fork a05667d): in parity mode redpiler ran overflow-list ticks (a
  burnt-out torch's 80 rt re-light check) after later ticks of the same priority; the interpreted engine
  runs the older first. `reset` handed them back to the world in the same wrong order (f6a82d6). Legacy
  mode, the default, has no such tick.
- **The window mode missed real burnouts.** The LM chip's sign-offs measured 200 of 2,983 cycles and saw at
  most 7 turn-offs (l4a, 544 rt) and 6 (l4a_m7, 557 rt, 33 glitch filters). Every cycle measured: one torch at 8
  in each, at cycles 1,609 and 2,120, both outside the windows (docs/vanilla_compat.md 3.3). A verdict from
  `window` mode on the interpreted engine says nothing about the other cycles.
- **A burnout figure holds for the vectors that were run.** The LM chip `l4a_e8` (signed off 2026-12-23, every
  cycle measured, at most 7) is good for its own text: three other prompts / seeds each burn a torch
  (docs/llm_chip.md 4.4). `sim-world --hot-out F` writes a run's hot torches, `signoff.burn_torches: F@7,G@7`
  filters them before the first round, `signoff.burn_period` caps the period they may cost (the torches at 8
  first, then by slack; every torch's fate is in the log). `world_cmd::tests::rom_swap` puts another program into
  a signed-off world without a new route. Limit 7 on that chip costs 16 % of the clock (631 against 544 rt).
- **The log equals the interpreted engine only on a world that agrees with itself.** Redpiler wakes a
  component when an input changes, the interpreted engine at any block update beside it: a stale component
  (a torch off on an unpowered block) can cost the log turn-offs. Never change a sign-off world with a bare
  `set_block`: update the neighbours after it (`Worlds::next` does since this branch; before, 1 of 72 broken
  worlds had fewer turn-offs in the log). `McSim::stale_ticks` finds such a world; `sim-world` warns.
- **VAN.TICK.1** (new, sign-off error): Java Edition runs at most 65,536 scheduled ticks per game tick
  [W: Tick#Scheduled_tick] and the page does not say what happens beyond; MCHPRS has no limit.
  `sim::burnout::SchedPeak` counts every redstone tick of the first sign-off run on either engine
  (`Compiler::scheduled_ticks_run` on redpiler), `sim-mc` and `sim-world` too; metrics `sched_ticks_peak`,
  `sched_ticks`. All delays are even in game ticks, so a redstone tick's count is one game tick's count.
  Measured peaks: p11 170, SHA-256 1,550, pico_lm 2,799, tpu16 1,294, vx_soc2 1,002 (all cycles): at most
  4.3 % of the limit. It measures one workload; the static ceiling is the count of
  repeaters, torches and comparators.
- **`sim-world` is also the capacity bench** (docs/capacity.md): `--tile NXxNZ` copies of a schematic in one
  world, `--optimize` (redpiler as an MCHPRS server compiles it: 0.06 to 0.07 GB per million placed blocks instead
  of 0.21 to 0.24, about 9 times the speed on the LM chip; ports are read at their lamps, burnout is NOT measured), `--tight`,
  `--lap`, `--mem-limit-gb`. It is not a sign-off mode.
- **`sim-world` measures by default now** (no `--interp`: every tick through the log; it measured nothing
  before) and prints how many torches reached 5, 6, 7, ... turn-offs and `VAN.BURN.2 digest`: the same lever script with and without `--interp all` gives
  the same digest when the engines agree. That checks any signed-off self-contained world (levers `clk`,
  `resetn`) on both engines without the flow, in a minute or two.

## Shift loop macro (branch shift-loop, 2026-12-23)

`docs/ram_macro.md` section 8. A store written and scanned in a fixed order (a key/value cache): one
chain of repeater latches per bit, one stage per word, moved one place per advance. 29.9 blocks^3 and
13.1 placed blocks per bit at 512 x 64, against 448 and 91 for the RAM macro.
- **Use**: RTL instances of `agni_shift #(.W, .L)` (or `agni_shift_bank`, which keeps all but one loop
  still); synthesis reads `examples/shift/agni_shift_bb.v` (a black box, L must be set); then
  `synthesis.memories.shift: macro`. Off by default. `examples/shift/demo.sh`, `farm/designs/shifttest.yaml`.
- **One rule keeps a stage safe**: along a chain the next latch's lock switches at most 1 rt after this
  latch's (`tl(next) <= tl(this) + d - 1`). Then no two ticks meet and nothing relies on a lock dropping
  a scheduled tick; it still works at +3, is decided by tick order at +4 and fails at +5 (the window map
  in 8.2). `shift::sta` checks every pair on the blocks. DRC reports VAN.PRI.2 (PRACTICE) on the
  chains: the tie it warns about never happens under this rule.
- **Ticks per game tick are the budget** (Java Edition runs 65,536 in the whole world): an advance of
  512 x 64 runs 270,978 ticks, at most 4,050 in one game tick (static = measured). `macros.shift_ticks`
  bounds the pick; a rail repeater at every stage is what spreads the wave. Never let two loops
  advance in one clock without adding their peaks.
- **In a chip** (8.8, 8.9): two loops of 512 x 64 at `place.layers: 4` pass the full bar at 200 rt
  (`farm/designs/shiftbig.yaml`, 7 min); a body of more than 4 layers, which is what the pick gives from
  128 x 32 up, always lies under the stack and its footprint sets the die (about 3,100 blocks^2 per kbit);
  `macros.shift_layers: 4` lets it go inside for 1.6 to 2.0 times the footprint. The clock high time
  comes from hold at the D pins; `signoff.hold_pad` covers macro pins (not run on a loop design).
- **Geometry change = bump `shift::GEOMETRY_VERSION`** (the timing cache is keyed by it).

## Depth-aware synthesis (2026-12-23, branch synth-depth)

Note, tables and the proposal: `docs/synth_depth.md`. **Opt-in** (`SYNTH=depth`): no netlist, baseline or
default changed; the only Rust change is a unit test.

- **Recipe**: `abc -g AND,NAND,OR,NOR,XOR,MUX -script ../synth/depth.abc t:$_DFF* %n` (`examples/synth/depth.abc`,
  `agni.genlib`). Select with `SYNTH=depth` in `examples/{rom,tpu,llm}/run.sh`, the `synth_*_depth.ys` scripts of
  picorv32 / serv / sha256, or `python tools/synth/synth.py DESIGN OUT`.
- **Causes, all in the abc call**: the default `-g` script runs `dc2`, which has no level control and
  re-ripples the Brent-Kung carries (picorv32: 34 levels before abc, 66 after); Yosys runs one abc per (clock,
  enable) domain (SERV 598 runs, SHA-256 24; the selection makes it one); the `-g` library is unit delay
  (`agni.genlib` has `delay_ticks` + 2 rt per hop; test `celllib::genlib_tests`).
- **Routed at 4 layers, medians, all on the full bar**: picorv32+macro 364 -> 261 rt, pico_soc_rf 340 -> 286,
  SERV 219 -> 196 (31% fewer cells), SHA-256 458 -> 394. 2D: 405 -> 402, 349 -> 301, 336 -> 322, SHA-256 602 -> 647.
- **Not for** SHA-256 (torches at 7 of 8 turn-offs, 8-19% more of them), pico_lm_rf (4%, noise), tpu16 (+9.8%
  cells, no gain), pico_tdma8n_rf at 4 layers (no change).
- **gpl `--in-rt`** (input arrival, 115 rt) is 40-150 rt late. `place.gpl_args: ["--in-rt", "0"]` at 4 layers: placement
  period -3 to -12% on 4 of 7 designs, no loss on the others. Not in 2D on picorv32+macro (+5 to 10%; use 60).
- Tools: `tools/synth/depth.py` (static depth), `equiv.sh` (formal equivalence), `verify.sh` (vectors against the
  RTL), `runs_table.py` (tables from run directories), `genlib.py` (regenerate the library).

## Weight tape: the tape bank macro and the wave ROM (2026-12-23, branch dense-rom)

`docs/dense_rom.md`: the study of dense static storage (sections 1-9), the tape bank as built with measured
numbers (section 12). Opt-in; without the settings every route is unchanged.

- **Cell** (`celllib/wave.rs`): a 4 rt pulse walks a chain of cells, each 1 sends it back on a bus; the address
  is the moment at which a latch opens. 6 blocks³ per bit in the array, static, palette blocks only (dust on glass
  in the ladders: `DRC.SUP.1` allows it). `macros.rom_wave: 1|2|4` = a random-access ROM of it: dense but about
  900 rt and 0.6M repeater changes a read at 1024 x 64, for contents read rarely.
- **Tape bank** (`celllib/bank.rs`, `synthesis.memories.tape: macro`): a wide-word synchronous ROM with a read
  enable, 7 planes x stacks along z, first latch row + output row (LATENCY 2). Default 32 bits x 3,584 words:
  body 104 x 16 x 698 = **10.13 blocks³ per bit**, 11.1 as a chip pays it (levels y -5..-21 under the logic:
  use this one in budgets), inner path **139 rt raw** (period >= 153), D final 104 rt after the fall.
  `macros.tape_out: early` = D 65 rt after the fall with an inner path of 178: better for an engine that reads D
  in its own first stage. `macros.tape_slots: 16` = inner path 90.
- **The inner path is a path of the design** (`BankTiming::period_floor` -> `StaReport::macro_floor`): in the raw
  period, in the CLOCK line, `SIGN-OFF FAIL` when a period given by hand is below it x margin.
- **RTL**: instantiate `agni_tape` (`examples/tape/agni_tape.v`; clk, rewind, advance, q; LANES, WIDTH, DEPTH,
  LATENCY, IMAGE, BANK_DEPTH). Pointer and bank mux are ordinary cells; `agni_tape_bank` is a black box in
  synthesis. The image path is relative to the netlist, its hash is in the run manifest. Do not black-box
  `agni_tape` itself.
- **Proof**: `bank::bank` reads every word back in redpiler at the raw floor when the library is built (34 s for the
  default bank), remembered in `macros.cache` by contents. `flow` puts TEMP into the run directory, so set
  `macros.cache` to keep proofs between runs.
- **Two rows, two windows** in the lockstep: the first row is compared by itself, because a wrong word read at the
  last edge never reaches a pin (`--break-mem CELL:WORD:BIT` shows it).
- Examples: `tapesum` (4 small banks, bank mux), `tape32` (one full default bank, 32-bit signature over a pass with
  a hold and a rewind); `examples/tape/run.sh`, `farm/designs/tapesum.yaml`, `tape32.yaml`. Full bar on seeds 1 and
  2: `tapesum` 142 rt (the tape sets it), `tape32` 178 rt (its own paths do), 196 with `early`. Both engines
  count the same torch turn-offs and scheduled ticks (`diag.burn_compare`).
- **Costs**: a read of the default bank is 18k scheduled ticks and about 8 ms of redpiler time; at most 1,759 in
  one game tick by the static bound (`CellLibrary::macro_tick_peak`), about 370 measured.
- A design of 200 to 500 nets around a full bank wants `flow.large_nets: 200` (the small-design router has no sink
  repair). Two or more banks: raise `place.macro_pack`, or the die gets twice their footprint.
