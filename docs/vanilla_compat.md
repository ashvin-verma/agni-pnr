# Vanilla Minecraft compatibility

Branch `vanilla-compat` (from master b7c5807). Sign-off runs in MCHPRS (rev 8734f72), which
differs from vanilla Java Edition in several places. Until the MCHPRS fork with closer vanilla
parity lands, the compiler must avoid every behaviour that differs between the two, and say so
where it cannot check. This note is the audit, the rules that enforce it (rule class `VAN` in
`docs/rule_deck.md`), and the analog-net groundwork (class `ANA`).

Sources: the MCHPRS source we embed (`~/.cargo/git/checkouts/mchprs-*/8734f72/crates/redstone`),
docs/primitives.md (section 1, engines), docs/routing_primitives.md, and vanilla's
redstone behaviour (wire, diodes, comparators, torches)
as recalled, not re-checked: every vanilla claim below is **[V]** (from the vanilla
behaviour, to be confirmed in-game) unless it says measured. MCHPRS claims are **[S]** (read in the
source) or **[M]** (measured in a test here).

## 1. Audit

Status: **safe** = same behaviour for everything we emit; **risky** = can differ, guarded by a
rule or an assumption; **broken** = differs today, fixed on this branch.

| # | behaviour | MCHPRS | vanilla | what we emit / depend on | status | rule / fix |
|---|---|---|---|---|---|---|
| 1 | dust directly on dust | conducts (`calculate_power` reads Top/Bottom wires) [S] | impossible: dust needs a sturdy top face, so the upper dust pops on its first update [V] | router: no pure vertical moves (VIA.1); exporter puts stone under every wire. Cells: none | safe (verified) | `VAN.STACK.1` (any nets, including same-net stacks) + `DRC.SUP.1`: **0 on the suite and pico_soc** |
| 2 | unsupported dust, repeater, comparator, standing torch | stays [S] | pops on update [V] | exporter adds stone; cells and macros are built on sandstone/stone | safe (verified) | `DRC.SUP.1`: 0 |
| 3 | wall torch on a non-solid block | stays [S] | pops [V] | cells and macros | safe (verified) | new `VAN.SUP.2`: 0 |
| 4 | staircase reads: up-diagonal needs `!up.is_solid && !side.is_transparent` [S] vs vanilla side conducts and up does not [V]; down-diagonal `!side.is_solid` vs side does not conduct | | | only stone/sandstone as supports and heads; both predicates agree on them (and on air, glass, diodes, torches) | safe | `VAN.BLK.1` palette (below) keeps it that way |
| 5 | dust shape: who a dust points into | recomputed on every read (`get_regulated_sides`), a stored dot stays a dot [S] | the same (dot preserved) [V] | routed dust is written as a cross; `mem.rs` writes some dust with no properties (a dot), identically handled | safe | — |
| 6 | torch burnout | none: 400 toggles in 400 rt all correct [M, primitives] | a torch that turns off for the 8th time within 60 game ticks (30 rt) burns out for 160 gt [V] | every torch of every cell and macro; glitches, the clock, input changes, power-up | **risky** (bounded; measured far from the limit) | `VAN.BURN.1` static and per-cycle bounds; `VAN.BURN.2` measured (section 3) |
| 7 | tick priority of a diode facing a diode | Highest for **any** diode in front [S] | EXTREMELY_HIGH unless the front diode faces back at it (head-on) [V] | no head-on diode pairs | safe (verified) | new `VAN.PRI.1`: 0 |
| 8 | other priorities: repeater off (VERY_HIGH), on (HIGH), comparator facing a diode (HIGH), torch (NORMAL) | same mapping [S] | [V] | the DFF / register-file lock repeaters win their races by priority or by delay | safe | — |
| 9 | same-tick, same-priority order | FIFO by insertion; insertion follows MCHPRS's update order (turbo dust) [S] | FIFO by insertion; insertion follows vanilla's neighbour-update order [V] | a lock race where both the lock repeater and the locked repeater face a diode would be decided by that order | **risky where present** | new `VAN.PRI.2` (PRACTICE) counts such pairs: see section 4 |
| 10 | quasi-connectivity, BUD, observers, pistons | not implemented [M] | exist [V] | none emitted | safe | `VAN.BLK.1` forbids them |
| 11 | comparator overrides (containers, cauldrons, cake, ...) | partial; water cauldron reads 0, empty cauldron panics [M] | full [V] | no containers emitted | safe | `VAN.BLK.1` |
| 12 | comparator block entity (output signal) | `BlockEntity::Comparator` [S] | stored output signal [V] | comparators in `mem.rs` (read gates); the plain exporter writes no block entities, a fresh one reads 0 | **broken** in a plain paste (see 13); fixed by the settled export | `export-vanilla` writes `OutputSignal` for every comparator |
| 13 | **initial state of a pasted region** | the harness primes every block (`McSim::load` calls `update` on all of them, then settles) | nothing re-evaluates a pasted block until a neighbour changes [V]: torches lit, wires at 0, repeaters off, as written | the plain `.schem` is unsettled | **broken** [M]: loading the plain schem without priming, counter4 passes 3/11 vectors and xor 3/4 | **`export-vanilla`** writes the MCHPRS-settled state (all wire powers, torch/repeater/lock states, levers on the input pads, comparator outputs). Unprimed load of it: counter4 11/11, xor 4/4 (`sim::vanilla_tests`) |
| 14 | chunk loading | everything ticks | only chunks within simulation distance of a player, or force-loaded, tick redstone [V]. Simulation distance tops out at 32 chunks (512 blocks); pico_soc spans 139x138 chunks | whole die | **broken** without force-loading | `VAN.CHUNK.1` (INFO) reports the chunk count; `export-vanilla` writes `<out>.forceload.mcfunction` (tiles of 16x16 chunks, vanilla's per-command limit is 256) |
| 15 | Sponge palette ids above 127 | MCHPRS decodes varints [S] | WorldEdit decodes varints [V] | the exporter wrote one raw byte per block: a palette of 128+ states would have corrupted the file (MCHPRS too). Today's palettes are smaller | was latent | exporter now writes varints; palette sorted (deterministic file) |
| 16 | lever power, torch power, strong/weak power through solids | [S] | same rules [V] | levers only as harness inputs on pads | safe | existing HOT/DRV rules |
| 17 | repeater lock by a side diode only | `get_power_on_side` diodes only [S] | side inputs from diodes only [V] | DFF, register file | safe | — |
| 18 | comparator side inputs | dust, facing diodes, redstone block [M] | dust, redstone block, any signal source's direct signal [V] (a lever or torch beside it gives 0 either way) | `mem.rs` read gates (repeater side input) | safe | — |
| 19 | game-tick parity | every event on whole redstone ticks | a player's lever flip can land on an odd game tick, shifting that input by half a redstone tick | only relative timing of inputs to the clock matters; hold margin is 16 rt | safe | — |
| 20 | `maxChainedNeighborUpdates` (1,000,000) | none | one update chain stops there [V] | dust components are bounded by strength 15 between diodes (a few hundred blocks at most) | safe | — |
| 21 | simulation speed | redpiler, ~10^5-10^6 rt/s | 10 rt/s at 20 TPS if the server keeps up; picorv32's 145k repeaters and 25k+ dust will lag (MSPT > 50 only slows time, it does not change results) | | not a correctness issue | use `/tick sprint` (1.20.3+) |
| 22 | build height | any | -64..319 (1.18+) | macros reach 12 blocks below the logic | safe if pasted above y = -50 | — |

## 2. The VAN and ANA rule classes

Checker: `src/drc/mod.rs` (`RULES`), run wherever the DRC runs (`--drc`, `AGNI_DRC=1`, default on
large designs, and in `export-vanilla`). All are free in QoR: no router behaviour changed.

| ID | class | rule | default |
|---|---|---|---|
| VAN.SUP.2 | HARD | wall torch attached to a non-solid block | on |
| VAN.STACK.1 | HARD | dust directly on dust, any nets | on |
| VAN.BLK.1 | HARD | a cell or macro block outside `VANILLA_PALETTE` (air, stone, sandstone, redstone wire, repeater, comparator, redstone torch / wall torch, lever, redstone block, glass) | on |
| VAN.PRI.1 | HARD | a diode facing a diode that faces back at it | on |
| VAN.PRI.2 | PRACTICE | lock race tied on priority | on (reported) |
| VAN.BURN.1 | PRACTICE | static torch burnout bound (all sources toggle every cycle) | on (reported) |
| VAN.CHUNK.1 | INFO | chunks spanned | on |
| ANA.REP.1 | HARD | repeater or comparator on an analog net | on (only analog nets) |
| ANA.LEN.1 | HARD | analog sink loses more than the net's budget | on |
| ANA.STR.1 | HARD | analog sink strength (DRC max-propagation) differs from the router's prediction | on |

Outside the DRC (they need the clock or a simulation):

- **VAN.BURN.1 (workload)**, `sim::burnout::BurnDyn`: the per-cycle bound over the run's actual
  toggles, printed by `sim-mc-lockstep`. Report only (see section 3 for why).
- **VAN.BURN.2 (measured)**: the exact vanilla rule applied to every torch turn-off in MCHPRS
  (`McSim::tick`, interpreted engine only: redpiler does not expose torches). A sign-off error
  wherever it runs: `sim-mc` (the suite) and `sim-mc-lockstep --backend interp`. On the
  redpiler backend the run prints `VAN.BURN.2 not measured ... UNVERIFIED`.

### The switch: vanilla rules are the default

`drc::vanilla_rules()`: **on by default**; `AGNI_VANILLA=0` opts out (experiments only). Suggested
design.yaml key: `signoff.vanilla_rules` (bool, default true). When on:

- **Every simulation runs the vanilla deliverable.** `McSim::load` exports as before, settles the
  raw export in MCHPRS (primed), writes `<stem>.vanilla.schem` (every block state, comparator
  `OutputSignal` block entities, levers on the input pads) and simulates that file loaded with no
  priming, the way a WorldEdit paste behaves in vanilla. The harness's priming pass, an
  MCHPRS-only behaviour the flow relied on, is now only a step inside the compiler.
  `McSim::load_primed` keeps the old load for experiments and the settle step itself.
- `build` also writes `<out>.vanilla.schem`.
- `export-vanilla` writes the settled schem, ports and the forceload mcfunction.

Cost: no QoR cost (no route changes: all 7 suite designs and pico_soc route bit-identically). Run
time: a second load and a settle per simulation (pico_soc: about 20 s (4.35M blocks, 51 block states in the palette) and one extra world in
memory during the settle).

## 3. Torch burnout

Vanilla: every time a lit torch turns off, it records the game time; if
it now has 8 records within the last 60 game ticks it burns out. In redstone ticks: **8 turn-offs
within 30 rt**. A torch toggles at most once per rt, so at least 15 toggles in a 30-rt window are
needed.

Three checks, from cheap and loose to exact:

1. **Static bound** (`burnout::analyze`, DRC and every clocked command). Each net carries the set
   of rt slots (mod the period) where it can change: flop Q at clock arrival + clk->Q (+ high for
   falling-edge launch), inputs at the apply time, the clock at its rise and fall. A sink sees the
   set shifted by its routed wire delay. Inside a cell, each input-to-torch and input-to-output path
   shifts it by that path's delay; all distinct path delays count (from
   `macro_sta::Graph::delay_sets`, the cell's own blocks), which is exactly where glitches come
   from. A torch with more than 14 slots in some 31-slot window could reach 8 turn-offs.
   - Macros are modelled as registered (data pins change once, at the fall).
   - It ignores logical masking. On pico_soc 4,150 of 28,614 torches exceed it.
2. **Workload bound** (`burnout::BurnDyn`, in `sim-mc-lockstep`). The same propagation, once per
   cycle, with only the sources that toggled in that cycle (gate-level values), and masking: an
   AND/NAND output is quiet if an input with no event holds 0, OR/NOR at 1, a MUX with a quiet
   select passes only the selected input. Windows span cycle boundaries.
3. **Measurement** (`TorchMonitor`, VAN.BURN.2): the vanilla rule itself on MCHPRS's torch
   turn-offs (interpreted engine).

Results (pico_soc; the suite is in section 5):

| check | pico_soc, base placement (811 rt) | pico_soc, flow.sh seed 11 (831 rt) |
|---|---|---|
| static bound, torches > 14 slots | 4,361 of 28,614 | 4,126 |
| per-cycle workload bound, > 14 slots | 1,066 | 902 |
| measured (VAN.BURN.2), full testbench, interp | max 3 turn-offs per torch in 30 rt, 3.76M turn-offs, 0 burnouts (1.22M rt in 38 min) | not run (redpiler) |

The bounds count every rt at which a torch's inputs can change, so a cell with many internal
path delays (XOR: 31 slots) is flagged even when its value changes once. Both stay report-only:
making either HARD would fail every CPU we have, while the measurement leaves a margin of 5 (3 of 8).
Tightening the bound needs a value-and-time simulation, which is what the interpreted MCHPRS run
already is.

## 4. Analog nets

`(* agni_analog = L *)` on a Verilog wire (Yosys netname attribute `agni_analog`; a bare flag
means L = 14) makes the net carry a 0..15 strength value. `Netlist::analog_nets`.

- Router (`src/router/mod.rs`): the net's sinks must arrive at `drive - L` or more; A* never places
  a repeater on it, prunes any state whose strength reaches 0, and rejects an arrival whose
  commit-time plan needs a repeater. No other net is affected (defaults unchanged).
- Bookkeeping: `router::analog_arrivals` gives each sink's predicted strength (driver strength
  minus the dust blocks on the routed tree path) in `RoutingResult.analog`, and adds router
  violations `[analog-repeater]`, `[analog-open]`, `[analog-length]`.
- Checks: ANA.REP.1, ANA.LEN.1 and ANA.STR.1 above. Wired-OR with another net is already a HARD
  short (ERC.SHORT.*); a same-net shortcut (two branches touching) would make the propagated
  strength exceed the tree prediction, which ANA.STR.1 catches.
- Test `router::analog_tests::analog_net_exact_strength_in_mchprs`: a -> NOT -> y with y analog,
  routed, exported, run in MCHPRS: predicted 3, measured 3 (y high), 0 (y low), no repeater, 0
  ANA violations. `analog_budget_too_small_fails_instead_of_repeating`: with a 2-block budget the
  net fails rather than taking a repeater.
- Not done: analog cells (docs/primitives.md section 3: subtract, max, saturating add) and their
  port model; sink repair and the parallel router are not analog-aware (the violations above
  catch it if they ever touch an analog net).

## 5. Validation

Logs under `.claude/worktrees/vanilla-compat/tmp/vc/` (not committed).

- `cargo test --release`: 131 passed, 0 failed, 12 ignored (vanilla load as default;
  `tmp/vc/cargo_test2.log`). New tests: `sim::vanilla_tests` (2), `router::analog_tests` (2),
  `sim::burnout::window_counts`.
- Suite, gate level and MCHPRS, base binary (b7c5807) vs this branch with vanilla rules on (every
  MCHPRS run on the settled vanilla schem, unprimed): all 7 pass in both, and the route dump md5
  is identical for every design (`tmp/vc/suite_base`, `tmp/vc/suite_van`). Measured burnout
  (interp): max 1-4 turn-offs per torch in 30 rt, 0 burnouts.
- pico_soc on the base run's placement (`--placement-init tmp/vc/base/pico_soc_s11.pos.json
  --refine-temp 0`): route state hash 4f6b0ac60113a632 both, period 811 both, 0 failed, 0 HARD,
  0 hold, lockstep 0/1507 on the vanilla deliverable, CHECK PASS (`tmp/vc/base`, `tmp/vc/van`).
- `bash examples/rom/flow.sh pico_soc 11 tmp/vc/flow` (final binary): 0 failed, 0 HARD, router
  violations 0, 0 hold, lockstep 0/1507, CHECK PASS, period 831 rt (the base flow run gave 811;
  GPU gpl is not reproducible run to run, so the placement differs: on a fixed placement the
  period is identical).
- pico_soc, base placement, `--backend interp`, full 1506 vectors on the vanilla deliverable:
  lockstep 0/1507, CHECK PASS, VAN.BURN.2 max 3 turn-offs per 30 rt, 0 burnouts
  (`tmp/vc/van3i/pico_soc.log`).

## 6. How to put a design into vanilla

1. `agni-pnr export-vanilla -n X_synth.json -o X.schem [--anneal | --placement-init P --refine-temp 0]`
   writes `X.schem` (settled, levers on the input pads), `X.ports.json` and
   `X.forceload.mcfunction`.
2. Paste with WorldEdit at a point P: `//schem load X`, `//paste` (the schematic's minimum corner
   lands at P; it has no offset).
3. Put the mcfunction in a datapack and run `execute positioned P run function <ns>:x.forceload`.
4. Flip the input levers. Clocked designs need a clock: a lever flipped by hand, or a command-block
   clock with the period and high time the run printed.

## 7. Open risks that need vanilla testing

- Everything marked [V] above: in particular the priority exception for head-on diodes and the
  staircase predicates on our two support blocks.
- Insertion order inside a tick (audit 9) for any VAN.PRI.2 pair.
- WorldEdit's paste side effects: whether it fires neighbour updates while pasting (then a partly
  pasted region updates itself, which should converge back to the settled state) and whether it
  places supported blocks after their supports.
- Comparator block entities through WorldEdit (`OutputSignal` in Sponge v2 `BlockEntities`).
- Torch burnout over a long run in vanilla timing (the measurement is MCHPRS ticks with vanilla's
  rule applied).
- Server performance with 18k+ force-loaded chunks.
