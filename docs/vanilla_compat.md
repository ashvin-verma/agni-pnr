# Vanilla Minecraft compatibility

Branch `vanilla-compat` (from master b7c5807). Sign-off runs in MCHPRS (rev 8734f72), which
differs from vanilla Java Edition in several places. Until the MCHPRS fork with closer vanilla
parity lands, the compiler must avoid every behaviour that differs between the two, and say so
where it cannot check. This note is the audit, the rules that enforce it (rule class `VAN` in
`docs/rule_deck.md`), and the analog-net groundwork (class `ANA`).

Sources. Vanilla behaviour comes from public documentation only: the Minecraft Wiki
(minecraft.wiki) and the Sponge schematic specification. Each vanilla claim carries one of these tags:

- **[W: page#section]**: stated on that Minecraft Wiki page (`https://minecraft.wiki/w/<page>`),
  read on 2026-12-03. **[W*]** means the claim rests on a page section that was only skimmed;
  re-read it before relying on it.
- **[Spec]**: the Sponge schematic v2 specification,
  `https://github.com/SpongePowered/Schematic-Specification/blob/master/versions/schematic-2.md`.
- **[U]**: no documentation found. **Unverified; needs an in-game test.**

MCHPRS claims are **[S]** (read in the MCHPRS source we embed,
`~/.cargo/git/checkouts/mchprs-*/8734f72/crates/redstone`) or **[M]** (measured in a test here,
docs/primitives.md section 1, docs/routing_primitives.md).

## 1. Audit

Status: **safe** = same behaviour for everything we emit; **risky** = can differ, guarded by a
rule or an assumption; **broken** = differs today, fixed on this branch.

| # | behaviour | MCHPRS | vanilla | what we emit / depend on | status | rule / fix |
|---|---|---|---|---|---|---|
| 1 | dust directly on dust | conducts (`calculate_power` reads Top/Bottom wires) [S] | dust drops when its attachment block is removed [W: Redstone_Dust#Breaking]; whether dust can rest on dust at all [U] (the documented placement surfaces are conductive blocks, glass and upside-down slabs [W*: Redstone_Dust#Placement]) | router: no pure vertical moves (VIA.1); exporter puts stone under every wire. Cells: none | safe (verified) | `VAN.STACK.1` (any nets, including same-net stacks) + `DRC.SUP.1`: **0 on the suite and pico_soc** |
| 2 | unsupported dust, repeater, comparator, standing torch | stays [S] | dropped when the attachment block is moved, removed or destroyed [W: Redstone_Repeater#Breaking, Redstone_Comparator#Breaking, Redstone_Torch#Breaking]; support-requiring blocks check on a post-placement update [W: Block_update#Post_placement_update] | exporter adds stone; cells and macros are built on sandstone/stone | safe (verified) | `DRC.SUP.1`: 0 |
| 3 | wall torch on a non-solid block | stays [S] | dropped when its attachment block goes [W: Redstone_Torch#Breaking]; which blocks can hold a wall torch [U] | cells and macros | safe (verified) | new `VAN.SUP.2`: 0 |
| 4 | staircase reads (dust one block up or down diagonally) | up-diagonal needs `!up.is_solid && !side.is_transparent`; down-diagonal `!side.is_solid` [S] | a conductive block above the lower dust cuts the upward connection [W*: Redstone_Dust#Behavior]; stone is conductive, glass is not [W: Redstone_Torch#Placement, Redstone_Torch#Activation]; sandstone [U] (the Conductivity page should cover it); the exact down-diagonal rule [U] | only stone/sandstone as supports and heads, plus glass | safe if sandstone conducts like stone [U] | `VAN.BLK.1` palette (below) keeps it that way |
| 5 | dust shape: who a dust points into | recomputed on every read (`get_regulated_sides`), a stored dot stays a dot [S] | an unconnected dust is a cross; right-click toggles a dot (Java) [W*: Redstone_Dust#Placement]; a dot/cross change sends neighbour updates [W: Block_update#Neighbor_changed_update]; whether a dot is kept when neighbours change [U] | routed dust is written as a cross; `mem.rs` writes some dust with no properties (a dot) | safe if dots persist [U] | — |
| 6 | torch burnout | none: 400 toggles in 400 rt all correct [M, primitives] | burns out when forced to turn off more than eight times in 60 game ticks (the version history says 8 times); stays out until fewer than eight changes fall in the last 60 ticks; may relight after 160 game ticks, or on a block update [W: Redstone_Torch#Behavior]. We use the stricter reading: 8 turn-offs in 30 rt | every torch of every cell and macro; glitches, the clock, input changes, power-up | **risky** (bounded; measured far from the limit) | `VAN.BURN.1` static and per-cycle bounds; `VAN.BURN.2` measured (section 3) |
| 7 | tick priority of a diode facing a diode | Highest for **any** diode in front [S] | priorities run from -3 (extremely high) to 3; -3 for a repeater whose front diode faces left, right or the same way, not when the front diode faces back at it (head-on) [W: Tick#Order_and_priority; the table extracts garbled, re-read it] | no head-on diode pairs | safe (verified) | new `VAN.PRI.1`: 0 |
| 8 | other priorities: repeater turning off before turning on, comparator facing a diode high, torch normal | same mapping [S] | repeater -1/-2 by state, comparator 0, or -1 with a diode in front, every other block 0 [W: Tick#Order_and_priority] | the DFF / register-file lock repeaters win their races by priority or by delay | safe | — |
| 9 | same-tick, same-priority order | FIFO by insertion; insertion follows MCHPRS's update order (turbo dust) [S] | ticks run by priority, then by scheduling order [W: Tick#Order_and_priority]; the order in which neighbour updates schedule them [U] | a lock race where both the lock repeater and the locked repeater face a diode would be decided by that order | **risky where present** | new `VAN.PRI.2` (PRACTICE) counts such pairs: 0 on pico_soc |
| 10 | quasi-connectivity, BUD, observers, pistons | not implemented [M] | quasi-connectivity is a property of dispensers, droppers and pistons only [W: Tutorial:Quasi-connectivity] | none emitted | safe | `VAN.BLK.1` forbids them |
| 11 | comparator overrides (containers, cauldrons, cake, ...) | partial; water cauldron reads 0, empty cauldron panics [M] | containers and other blocks give comparator readings [W*: Redstone_Comparator] | no containers emitted | safe | `VAN.BLK.1` |
| 12 | comparator block entity (output signal) | `BlockEntity::Comparator` [S] | the comparator keeps its output strength in block data `OutputSignal` [W*: Redstone_Comparator, block data section] | comparators in `mem.rs` (read gates); the plain exporter writes no block entities | **broken** in a plain paste (see 13); fixed by the settled export | `export-vanilla` writes `OutputSignal` for every comparator |
| 13 | **initial state of a pasted region** | the harness primes every block (`McSim::load` calls `update` on all of them, then settles) | a block placed checks itself, which is not a block update [W: Block_update#Self_update]; a block placed by a command sends neighbour updates [W: Block_update#Neighbor_changed_update]; what a WorldEdit paste sends [U] | the plain `.schem` is unsettled: torches lit, wires at 0, repeaters off | **broken** [M] if nothing re-evaluates: loading the plain schem without priming, counter4 passes 3/11 vectors and xor 3/4 | **`export-vanilla`** writes the MCHPRS-settled state (all wire powers, torch/repeater/lock states, levers on the input pads, comparator outputs), correct with or without updates. Unprimed load of it: counter4 11/11, xor 4/4 (`sim::vanilla_tests`) |
| 14 | chunk loading | everything ticks | redstone runs within simulation distance, at most 32 chunks [W: Simulation_distance#Ticking, Simulation_distance#Range_of_simulation_distance; that page is flagged as outdated]; force-loaded chunks process all updates except mob spawning, lightning and fire spread; one `/forceload add` covers at most 256 chunks [W: Commands/forceload]. pico_soc spans 139x138 chunks | whole die | **broken** without force-loading | `VAN.CHUNK.1` (INFO) reports the chunk count; `export-vanilla` writes `<out>.forceload.mcfunction` (tiles of 16x16 chunks) |
| 15 | Sponge palette ids above 127 | MCHPRS decodes varints [S] | BlockData is a varint array of palette indices; BlockEntities carry Pos and Id [Spec] | the exporter wrote one raw byte per block: a palette of 128+ states would have corrupted the file (MCHPRS too). Today's palettes are smaller | was latent | exporter now writes varints; palette sorted (deterministic file) |
| 16 | lever power, torch power, strong/weak power through solids | [S] | the same rules [U] in detail (the component pages describe them in general terms) | levers only as harness inputs on pads | safe [U] | existing HOT/DRV rules |
| 17 | repeater lock by a side diode only | `get_power_on_side` diodes only [S] | locked by a powered repeater or comparator facing its side [W: Redstone_Repeater#Signal_locking]; that nothing else locks it [U] | DFF, register file | safe | — |
| 18 | comparator side inputs | dust, facing diodes, redstone block [M] | side inputs count only if strongly powering the side; a redstone block beside it counts (Java) [W: Redstone_Comparator#Usage]; dust, lever and torch beside it [U] | `mem.rs` read gates (repeater side input) | safe [U] | — |
| 19 | game-tick parity | every event on whole redstone ticks | "redstone tick" (2 game ticks) is a community term, not an engine unit [W: Tick#Redstone_tick]; when player input lands [U] | only relative timing of inputs to the clock matters; hold margin is 16 rt | safe | — |
| 20 | neighbour-update chain limit | none | server property `max-chained-neighbor-updates`, default 1,000,000: further updates are skipped [W: Server.properties#Keys] | dust components are bounded by strength 15 between diodes (a few hundred blocks at most) | safe | — |
| 21 | simulation speed | redpiler, ~10^5-10^6 rt/s | 20 game ticks per second at most [U]; picorv32's 145k repeaters and 25k+ dust will lag (a slow server only slows time) | | not a correctness issue | `/tick sprint` (1.20.3+) [U] |
| 22 | build height | any | -64..319 (1.18+) [U: not checked against the wiki] | macros reach 12 blocks below the logic | safe if pasted above y = -50 | — |
| 23 | scheduled ticks per game tick | no limit [S] | "In Java Edition, the maximum number of scheduled ticks per game tick is 65,536" [W: Tick#Scheduled_tick]; what happens to the ticks beyond it [U] (the page does not say) | every repeater, torch, comparator and lamp change is a scheduled tick; a clock edge of a large design schedules many at once | measured since 2026-12-23: far below (section 3.4) | new `VAN.TICK.1` (sign-off error at 65,536) |

## 2. The VAN and ANA rule classes

Checker: `src/drc/mod.rs` (`RULES`), run wherever the DRC runs (`--drc`, `AGNI_DRC=1`, default on
large designs, and in `export-vanilla`). All are free in QoR: no router behaviour changed.

| ID | class | rule | default |
|---|---|---|---|
| VAN.SUP.2 | HARD | wall torch attached to a non-solid block | on |
| VAN.STACK.1 | HARD | dust directly on dust, any nets | on |
| VAN.BLK.1 | HARD | a cell or macro block outside `VANILLA_PALETTE` (air, stone, sandstone, redstone wire, repeater, comparator, redstone torch / wall torch, lever, redstone block, glass, and since 2026-12-17 the redstone lamp: the block under a pad with `export.output_lamps` / `input_lamps`, an opaque block that conducts like stone [W: Redstone_Lamp], docs/pads.md) | on |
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
  (`McSim::tick` on the interpreted engine; since 2026-12-23 redpiler's own turn-off log,
  section 3.3). A sign-off error wherever it runs: `sim-mc` (the suite) and, per
  `signoff.burnout` (section 3.1), the published-period run of `sim-mc-lockstep` and `sim-cpu-mc`.
- **VAN.TICK.1 (measured)**: fewer than 65,536 scheduled ticks in any game tick
  (`sim::burnout::SchedPeak`, section 3.4). Counted on every redstone tick of the same runs, on
  either engine; a sign-off error at the limit.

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

Vanilla [W: Redstone_Torch#Behavior]: a torch burns out when forced to turn off more than eight
times in 60 game ticks (the version history says 8 times; we use 8). In redstone ticks: **8
turn-offs within 30 rt**. A torch toggles at most once per rt, so at least 15 toggles in a 30-rt window are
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
   turn-offs. They come from redpiler's own turn-off log (since 2026-12-23, section 3.3) or
   from the interpreted engine; both give the same turn-offs at the same ticks.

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

### 3.1 Sign-off policy: `signoff.burnout` (2026-12-04)

Since 2026-12-23 the turn-offs are counted by redpiler itself (`signoff.burnout.engine:
redpiler`, the default; section 3.3): the first sign-off run stays on redpiler from start to end
and every cycle of it is measured, in `window` mode too. The windows of this section ration the
interpreted engine: they apply with `signoff.burnout.engine: interp`, and when the backend cannot
log a world's torches.

Function is checked by the fast lockstep (redpiler). Burnout is measured during the **first
sign-off run** (the at-speed run, at the published period: the shortest period, so the densest
windows), on the same world and the same stimulus. On the interpreted engine:

| `signoff.burnout` | cycles on the interpreted engine | use |
|---|---|---|
| `window` (default) | `window` (200) cycles in all: with `hot` (default true) the first half from reset (reset and the start of the program) and the second half at the stretch where the VAN.BURN.1 workload estimate is highest; with `hot: false` all of them from reset. The rest of the run on redpiler | every sign-off |
| `full` | the whole run | release |
| `off` | none; prints `VAN.BURN.2 not measured (signoff.burnout = off) ... UNVERIFIED` and a config warning | experiments |

`signoff.burnout.window` (default 200) is in cycles: one clock period, i.e. one test vector or one
CPU bus cycle. It is the total: two full 200-cycle windows took 7.2 min on pico_soc (below), over the
5-minute budget, so the hot window shares the 200 cycles with the reset window. `signoff.burnout: full` is short for `signoff.burnout.mode: full`. Flags of the
sign-off subcommands: `--burnout window|full|off --burnout-window N --burnout-hot true|false`.
With `--backend interp` (`signoff.engine: mchprs-interp`) the whole run is measured (`full`).

How it runs (`clocked_cmds::BurnPlan`, `Engine::with_interp_windows`):
- The engine switches at the window edges: `Compiler::reset` writes redpiler's blocks and pending
  scheduled ticks back into the world, and a compile takes the world and its scheduled ticks back.
  Each window starts 30 rt early so that the monitor sees the turn-offs the first cycle adds to.
- The hot window comes from the VAN.BURN.1 workload profile (`BurnDyn::per_cycle`): per cycle, the
  torches over the safe bound and the sum of all torches' slots, computed on the gate model alone
  before the MCHPRS runs (`burnout::hot_window`: the stretch with the most torch-cycles over the
  bound, then the most slots, outside the first window). `sim-mc-lockstep` always computed the
  profile; the CPU harnesses now compute it in their gate-level pass.
- A burnout fails sign-off (`SIGN-OFF FAIL: VAN.BURN.2`). metrics.json: `burnouts` and
  `burnout_window` (`mode`, `windows` [start, end) in cycles, `hot_score`, `cycles_measured`,
  `cycles`, `period`, `torch_offs`, `max_offs_30rt`, `interp_rt`, `interp_s`, `compiles`,
  `compile_s`). The farm already requires `burnouts` to stay 0.
- Not measured in `window` mode: the cycles outside the windows. The workload bound says where the
  glitch density is highest, so the hot window covers the worst stretch the bound can see; `full`
  closes the gap for a release.

Measured cost (2026-12-04, binary of this change, MCHPRS fork f5cd320; machine shared with ~10
other jobs, so the interpreted engine ran at 350-930 rt/s; logs `C:/Users/ashvi/agni-pnr/tmp/burn/`):

| run | windows (cycles) | interpreted rt / time | compiles | VAN.BURN.2 | wall (whole flow) |
|---|---|---|---|---|---|
| pico_soc s11, 431 rt, `window` (default) | 0-99, 1280-1379 hot | 86k rt / 245 s | 2 / 21 s | 480k turn-offs, max 3 per 30 rt, 0 burnouts | 1024 s (psoc11b) |
| pico_soc s11, two full 200-cycle windows (first version) | 0-199, 1281-1480 hot | 172k rt / 415 s | 2 / 16 s | 978k, max 3, 0 | 1147 s (psoc11) |
| picorv32+macro p11, 474 rt, `window` | 0-99, 412-511 hot | 95k rt / 102 s | 2 / 10 s | 220k, max 3, 0 | 533 s (p11b) |
| picorv32+macro p11, two 200-cycle windows | 0-199, 435-634 hot | 190k rt / 204 s | 2 / 9 s | 447k, max 3, 0 | 620 s (p11) |
| romseq, 122 rt, `full` vs `window` 20 | all 122 vs 0-9, hot | 15k rt / 7 s vs 4.9k / 2 s | 0 vs 2 | max 4 both, 0 | |

`full` is now only the first run interpreted (the every-pin run stays on redpiler): pico_soc 650k rt,
about 20 min at the 535 rt/s the 38-minute run reached (that run interpreted every run, 1.22M rt), ~30
min on a loaded machine (estimates from the measured rates, not run). The window's maximum (3 turn-offs per torch per 30 rt) equals the full-testbench
measurement of section 3 on pico_soc.

The plan this section ended with, measuring in the fast run itself, is section 3.3.

### 3.2 Measured-burnout repair: glitch filters (2026-12-09)

Code: `src/sim/burn_repair.rs`, `clocked_cmds::signoff_rounds`. Keys: `signoff.burnout.repair`
(rounds, default 2; 0 = off), `signoff.burnout.limit` (default 8).

**The failure.** SHA-256 on gpl seed 2, flat, routes and passes LVS, and VAN.BURN.2 measures 2
burnouts in the 200-cycle window (cycle 154 of 297, 465 rt into a 527-rt cycle):

| torch | cell | turn-offs (rt) |
|---|---|---|
| output torch (1,0,5) | 4366 `$_AND_`, nets A 5672, B 5673, Y 6219 | 81593, 81597, 81601, 81606, 81610, 81615, 81619, 81623 |
| pin-B torch (2,0,2) | 4367 `$_NAND_`, nets A 5878, B 6219, Y 6220 | 81598, 81602, 81607, 81611, 81615, 81620, 81624, 81628 |

Both cells are in one ripple-carry chain of the round adder, one driving the other. The
`diag.burn_probe` trace of their pins shows a glitch train on both inputs of cell 4366: pulses 1-3
rt wide every 4.3 rt on average, for 30-70 rt. That is the carry rippling: each stage re-evaluates
one carry-stage delay after the one below, and on this route the stage delay is short enough for
8 turn-offs to fit in 30 rt (7 gaps of 4.29 rt). The same window on seeds 1 and 3, and on the
stacked routes of seed 2, tops out at 7; 87 torches reach 7 on seed 2. It is a real vanilla
hazard, not a measurement artefact: the torch would burn on the adder's critical path and stay off
long enough to corrupt the capture. Which seed crosses the line is luck; the rule is exact, so
the measurement is not relaxed.

Why not avoid it earlier: the static and workload bounds (items 1 and 2 above) flag 2,400-3,900
torches of this design, so they cannot drive placement or routing; a library-wide filter (every
input pin behind a slow repeater) would change every route and add delay to every path for the
sake of two torches. The measurement is exact and already there, so the repair starts from it.

**A repeater is a glitch filter.** At delay D a repeater answers an input change D rt later and
ignores the input while that answer is pending (MCHPRS `crates/redstone/src/repeater.rs`:
`on_neighbor_updated` schedules a tick only when none is pending; `tick` turns the repeater on
whatever the input is by then and, if the input is off again, schedules the turn-off D rt later.
[W: Redstone_Repeater]: a pulse shorter than the delay is lengthened to the delay). So:

- its output is on for >= D rt and off for >= D rt at a time: at most one rise per 2D rt;
- behind a 2-input cell, the merge of two filtered pins rises at most once per D + 1 rt (a rise
  needs both low, and the pin that rose then stays high for D);
- with D = 4: a torch fed by one filtered pin turns off at most 4 times in 30 rt, a torch behind
  the merge of two at most 7 (the 8th would be 35 rt after the first). Vanilla burns at 8.

That bound covers the torches of NOT, AND, NAND, OR and NOR cells: each is fed by a pin or by the
merge (an OR) of first-level torches. It is not a proof for a torch behind a non-monotone function
of its pins (an XOR, a MUX select with both data pins toggling): two filtered pins can still give
one turn-off per D rt there, 8 within 28 rt. The filter still removes every pulse shorter than D,
and in every case the repaired design is measured again; a burnout that survives the rounds fails
sign-off as before.

Measured in the engine (`prim_tests`: `repeater_delay_4_filters_glitch_trains`,
`two_filtered_inputs_cannot_burn_a_torch`, `repeater_filter_delay_bounds`): a 2-on/2-off train
burns a torch through a delay-1 repeater and gives at most 4 turn-offs per 30 rt through delay 4;
random and out-of-phase trains on two filtered pins stay at or below 7.

**The repair** (`burn_repair::apply`), for each torch the measurement saw reach the limit:

1. Find its cell and, from the cell's own graph (`burnout::cell_sets`), the input pins with a path
   to that torch. Clock pins and analog nets are skipped (a clock is glitch-free and its repeater
   delays are the clock schedule; an analog net has no repeaters by contract). A torch inside a
   macro, or one that no data pin reaches, is not treated: sign-off fails as before.
2. Per pin, on the routed branch that ends at it: the nearest repeater upstream gets delay 4. A
   branch without one gets a new repeater at the cell nearest the pin where the router's own rules
   allow one: flat and straight-through, on no other branch, and with no cell downstream of it
   conduction-adjacent to the rest of the net (the repeater-bypass and cross-stage rules). If the
   branch has no such cell, the branch it starts on is searched the same way, up to the driver.
3. Nothing else changes: one block state, or one dust block that becomes a repeater.

**The loop** (`signoff_rounds`). A sign-off that ends in VAN.BURN.2 burnouts hands the torches to
the repair; then everything downstream of the router is redone on the edited routing: DRC, export,
the vanilla load, LVS, the physical link check, STA, hold plan, clock plan, both sign-off runs. The
burnout run measures its own windows plus every window an earlier round measured, so the repair is
judged on the cycles that burned. At most `signoff.burnout.repair` rounds (2); if burnouts remain,
or a round cannot add a filter, sign-off fails with the same `SIGN-OFF FAIL: VAN.BURN.2` as before.
A design without a measured burnout is signed off once and is not touched.

**Timing.** Through a filter a change arrives D rt later at the earliest and 2D - 1 rt later at the
latest (a glitch that rises 1 rt before the final fall is first stretched to D rt, then answered).
Hold uses D (`net_cell_arrivals`: more slack than before the repair); the sign-off STA uses 2D - 1
(`net_cell_arrivals_late`, repeaters listed in `RoutingResult::filters`), so the published period
and the settled period grow by what the filtered paths need. `repeater_filter_delay_bounds`
measures both bounds.

metrics.json: `burn_repair` = `{rounds, filters, new_repeaters, burnouts_before}` when the repair
ran; `burnouts` is the last round's measurement. `route_hash` / `route_state_hash` describe the
route before the filters.

**`signoff.burnout.limit`** (default 8, 2..8): turn-offs in 30 rt that count as a burnout. 8 is
vanilla's rule. A lower limit is a stricter measurement, for experiments: every SHA-256 run
measured so far has torches at 7, and the filter's own bound for a two-pin torch is 7, so at 7 the
repair runs on every SHA-256 seed and has no guarantee to converge (on seed 2 it does, in the two
rounds allowed: Results). The default stays at the rule itself.

Limits. The repair treats torches of standard cells fed by data pins. A torch inside a macro, or
one only the clock reaches (a flop's own torches), fails sign-off as before. On designs under the
large-design threshold the DRC deck is off by default; an edited routing is then checked by LVS,
the physical link check and both sign-off runs, and by the deck with `signoff.drc: on`.

**Results** (2026-12-09; the machine ran about ten other jobs, so the times are loaded-machine times).

SHA-256, gpl seed 2, flat, defaults. The route is master's (route state d931bb81798bca44): the
repair works after routing.

| | VAN.BURN.2 over cycles 0-99 and 126-225 | period | sign-off |
|---|---|---|---|
| master 90f3665 | 2 burnouts; torches at 8: 2, at 7: 87, at 6: 829 | 527 rt | SIGN-OFF FAIL |
| this change, first round | the same 2 burnouts, then 3 filters, all of them repeaters of the route set from 1 to 4 rt: (994,0,1426) on net 6219 into 4367.B, (1013,2,1428) on net 5672 into 4366.A, (1024,-3,1429) on net 5673 into 4366.B | | repair |
| this change, after the repair | **0 burnouts**; at 7: 87, at 6: 823 | 527 rt | 0 HARD, LVS PASS, 0 hold violations, state run at 527 rt and every-pin run at 756 rt clean, CHECK PASS |

Raw STA (479 rt) and the settled period (756 rt) did not move: the three pins are not on the
longest paths. The repair costs one more sign-off round: 4,567 s wall against 3,053 / 3,109 s for
seeds 1 / 3 on the same machine, nearly all of it the 200 interpreted cycles (1,578 s per round).

Seeds 1 and 3 of SHA-256 (most 7 turn-offs, 0 burnouts), SERV seeds 1-3 and picorv32 + macro p11
(most 3) never enter the loop: route hashes, periods and verdicts equal master's.

Every cycle (`signoff.burnout: full`, same route, route loaded from a checkpoint, 2,723 s). All 297
cycles interpreted measure the same 2 burnouts and no other (at 8: 2, at 7: 120, at 6: 872): the
97 cycles outside the default windows hid nothing. After the same 3 filters: 0 burnouts over the
297 cycles (at 7: 120, at 6: 866), period 527 rt, both runs clean, CHECK PASS.

More torches at once (`signoff.burnout.limit: 7`, same route, default windows, 3,442 s). An
experiment on how far the repair carries, not a setting:

| round | measured | repair |
|---|---|---|
| 1 | 114 burnouts on 89 torches (at 8: 2, at 7: 87) | 93 filters: 92 repeaters of the route raised, 1 new repeater ((1319,2,1714) on net 5909 into 4314.B) |
| 2 | 15 burnouts on 12 torches, all at 7 and none of them among the 89 (their glitch trains changed behind the new filters) | 13 filters, all raised |
| 3 | 0 burnouts, at most 6 turn-offs (at 6: 704) | |

Every edited design: 0 HARD, LVS PASS. The last: 0 hold violations, state run at 527 rt, every-pin
run at 781 rt, lockstep clean, CHECK PASS. Raw STA stays 479 rt (period 527); the settled period
goes 756 -> 775 -> 781 rt as filters land on slow-settling paths. The same limit on cycles 150-158
only (`diag.burn_cycles`): 15 burnouts on 12 torches, 13 filters, then at most 6 (settled 763 rt).

New repeaters. On these routes nearly every branch already has a repeater near its pin, so the
new-repeater path is rare (adder4: 1 of 24 pins; counter4: none; SHA-256 seed 2: none at limit 8,
1 of 106 at limit 7). It is tested on its own (`burn_repair::tests`): `filters_on_every_pin_keep_small_designs_correct` filters every
data pin into every torch of adder4 and counter4 (24 and 18 filters), and
`a_new_filter_on_every_branch_keeps_small_designs_correct` puts a new delay-4 repeater on every
branch of every data net, at the site the repair would choose (45 of 45 and 29 of 30 branches).
The edited designs pass the deck (0 HARD), LVS, the physical link check and their vectors in
MCHPRS.

### 3.3 Measuring on redpiler: the torch turn-off log (2026-12-23)

Code: MCHPRS fork, branch `agni-torch-offs` off `agni-parity` (`Compiler::log_torch_offs`,
`Compiler::drain_torch_offs`, `DirectBackend::tick_node`, `tests/torch_offs.rs`, PARITY.md
section 3); here `Engine::with_torch_log` (`src/sim/clocked.rs`) and `clocked_cmds::BurnPlan`.
Keys: `signoff.burnout.engine` (`redpiler`, the default, or `interp`), `diag.burn_compare`.

**Why.** VAN.BURN.2 needs every torch turn-off with its tick. Only the interpreted engine showed
them, and it runs at 100-900 rt/s on these designs against thousands on redpiler: the 200 cycles of
`window` mode were most of a sign-off (SHA-256: 1,578 s of 1,612 s of the at-speed run, section
3.2), `full` took 20-40 minutes, and a burnout repair round paid it again.

**The log.** A torch changes state in one place in redpiler's direct backend, the torch arm of
`tick_node`. With the log on, a lit torch that turns off there is pushed to a list as (node, tick
since the compile); `drain_torch_offs` hands the list over as (block position, tick) and empties
it. Nothing else changes: the same nodes, the same ticks, the same updates, so the run with the
log is the run without it (`log_does_not_change_the_run`). `log_torch_offs(true)` answers whether
the log is exact for this compile, and refuses otherwise:

- a compile with `optimize` (constant folding removes torches, coalescing merges them): agni
  compiles without it, so every torch block is one node with one block;
- a region with pistons (they move and break torches).

The rule stays where it was. `Engine` drains the log after every redpiler tick, orders the tick's
turn-offs by position as `McSim::tick` reports them, and gives them to the same `TorchMonitor`
with the same timestamps; the monitor, its limit (`signoff.burnout.limit`), the hot-torch report
and the repair read nothing else. The engine also checks, per turn-off, that redpiler's tick
count is its own.

**What changes in a sign-off.** With `signoff.burnout.engine: redpiler` (default):

- the first sign-off run stays on redpiler from start to end: no interpreted ticks, no engine
  switches, one compile;
- **every cycle is measured**, in `window` mode too (the windows only rationed the interpreted
  engine); `window` and `full` differ only when the interpreted engine measures. `off` still
  measures nothing;
- `diag.burn_cycles` measures the given cycles only, on the log too; `diag.burn_probe` reads the
  world every tick and so keeps the interpreted windows;
- a repair round (section 3.2) measures all cycles again, so the cycles that burned are always
  among them;
- `sim-world` without `--interp` measures every tick through the log (it measured nothing before);
  with `--interp` it is unchanged. It prints how many torches reached how many turn-offs, drives a
  clock lever by itself (`--clock clk:PERIOD:HIGH:FIRST`) and can keep the measurement to tick
  ranges (`--measure A-B`), so the at-speed run of a signed-off world can be measured again, every
  cycle of it, without the flow.

A design that burns only outside the old windows now fails or enters the repair loop where the
default `window` run passed it before. That is the measurement `full` always gave.

**Fallback.** When `log_torch_offs` refuses (a world with pistons: no agni design has one today),
the engine hands the world back as it was and measures as before, on the interpreted engine over
the `signoff.burnout` windows, and the report says so (`torch_log_falls_back_to_interp`).
`signoff.burnout.engine: interp` asks for that directly.

**Equality with the interpreted engine.** Both engines turn a torch off in the same event: the
scheduled tick of a lit torch that finds its block powered. Both run the ticks of one redstone
tick by priority and then in scheduling order, and redpiler is built to produce the same block
states tick for tick, so the events should be the same. That is an argument, not a proof: the
order in which one update schedules several ticks is each engine's own, and where two ticks of
the same priority in the same tick affect each other (a race, PARITY.md section 7) a glitch could
come out one turn-off different. So equality is checked, not assumed:

- fork tests (`tests/torch_offs.rs`): a 5-torch circuit (inverter chain, a second inverter behind
  a repeater, a wall-torch NOR of the two) under a random lever train for 1,500 rt, in legacy mode
  and with in-world burnout: the log equals the interpreted engine's turn-offs torch by torch and
  tick by tick, drained every 1, 7 or 1,500 ticks;
- `sim::vanilla_tests::torch_log_matches_interp`: routed counter4, shift8, adder4 and alu4, every
  input flipped every 1-2 rt so that torches burn: the monitors are equal (counts, worst window,
  burnouts, first burnout, every hot torch, and a digest over every turn-off's position and
  tick), over the whole run, over windows that start mid-burst, and at limit 5;
  `torch_log_matches_interp_in_parity_mode`: counter4, adder4 and alu4 with torches that burn out
  in the world; `torch_log_runs_inside_the_lamp_sample`: a world with a pad lamp, driven through
  `Engine::advance_to_sample`;
- `clocked_cmds::tests`: the default plan measures every cycle, a burnout outside the interpreted
  windows reaches the repair loop, and `diag.burn_compare` fails when the two engines are given
  different runs;
- `diag.burn_compare: true` on a real sign-off: the burnout run is made twice, first on redpiler
  with the log, then on the interpreted engine, both over the `signoff.burnout` windows, and
  sign-off fails unless the two monitors are equal (`VAN.BURN.2 engine check: ... EQUALS ...`,
  metric `burn_compare`). On a difference it prints the first turn-off the two lists disagree
  on and the torches whose counts differ.

The fork test found one real difference, in redpiler and not in the log: with in-world burnout
(parity mode, `signoff.parity`, off by default) a burnt-out torch's re-light check waits 80 rt in
the scheduler's overflow list, and redpiler ran such ticks after the ticks of the same priority
that were scheduled later, where the interpreted engine runs the older one first. The wall-torch
NOR then lit for one tick that the interpreted engine does not have (549 turn-offs against 548).
Fixed in the fork (`TickScheduler::take_far`, commit a05667d); legacy mode, the default that
sign-off runs in, has no tick that far ahead and was equal before the fix. The hand-back had the
same mistake: `reset` gave the world the overflow ticks last, so leaving redpiler for the
interpreted engine in parity mode (`signoff.burnout.engine: interp` with windows) could light the
same torch for one tick. Fixed in f6a82d6
(`leaving_redpiler_keeps_the_order_of_a_re_light_check`, which fails without it).

**What equality needs: a world that agrees with itself.** Redpiler re-evaluates a component when
one of its inputs changes, the interpreted engine at any block update beside it. In a world where
every component's state fits its inputs the two are the same. A component that does not fit (a
torch off on a block without power) wakes at the next update nearby on the interpreted engine and
perhaps never on redpiler, and then the log can hold fewer turn-offs. Sign-off worlds are settled
before they are loaded, so they start consistent. Two ways to an inconsistent world existed:

- fault injection (`--break-net`, `--break-cell`, `--break-mem`) took a block out without block
  updates. Of 72 worlds with one block taken out that way (counter4 and alu4, inputs hammered) 3
  differed, one of them with fewer turn-offs in the log (5,169 against 5,209). `Worlds::next` now
  updates the neighbours, as breaking a block in the game does: no difference on the same worlds
  (`a_broken_world_measures_the_same_on_both_engines`);
- `sim-world` on a schematic that was never settled: it now warns (`McSim::stale_ticks`), and
  `--interp all` measures such a world.

**Measured: equality (2026-12-23).** Every comparison made came out equal. "Digest" is the
monitor's hash over the position and tick of every turn-off.

| design | compared | rt compared | turn-offs, log / interpreted | max per torch in 30 rt | burnouts | how |
|---|---|---|---|---|---|---|
| fork test circuit (5 torches), legacy and in-world burnout | whole run | 1,500 | equal, torch by torch and tick by tick | – | – | `tests/torch_offs.rs` |
| counter4, shift8, adder4, alu4, inputs hammered | whole run, 4 windows, limit 5 | 2,400 | 1,951 / 5,212 / 3,617 / 10,592, each equal | 8 / 8 / 12 / 6 | 1,632 / 3,264 / 295 / 0 | `torch_log_matches_interp` |
| picorv32 p11 (5,589 cells) | cycles 0-99 and 412-511 (hot) | 94,830 | 219,804 / 219,804 | 3 / 3 | 0 / 0 | `diag.burn_compare`, digest 0949c6b71c7c1fd7 on both; also the interpreted figure of 2026-12-09 |
| picorv32 p11 | all 1,108 cycles (`signoff.burnout: full`) | 525,613 | 1,251,744 / 1,251,744 | 3 / 3 | 0 / 0 | `diag.burn_compare`, digest a1576d6dbdd426c7 on both |
| SHA-256 seed 2 (12,868 cells), as routed | all 297 cycles | 156,532 | 3,256,905 / 3,256,905 | 8 / 8 | 2 / 2, the first at (1022, 20, 1456) rt 81623 in both | log today against the interpreted `full` run archived 2026-12-09 (section 3.2); the hot-torch histogram (8: 2, 7: 120, 6: 872, 5: 519) is the same |
| SHA-256 seed 2, after the 3 filters | all 297 cycles | 156,532 | 3,250,152 / 3,250,152 | 7 / 7 | 0 / 0 | the same pair of runs (7: 120, 6: 866, 5: 523 in both) |
| SHA-256 seed 2, as routed | cycles 0-99 and 126-225 (hot) | 105,430 | 2,325,393 / 2,325,393 | 8 / 8 | 2 / 2, the first at (1022, 20, 1456) rt 81623 in both | `diag.burn_compare`, digest ad85ec698feee1f8 on both |
| SHA-256 seed 2, after the 3 filters | the same cycles | 105,430 | 2,320,501 / 2,320,501 | 7 / 7 | 0 / 0 | `diag.burn_compare`, digest 3f4fbc68b541e646 on both |
| SERV seed 1 (5,343 cells) | cycles 0-99 and 1852-1951 (hot) of 3,869 | 72,430 | 511,379 / 511,379 | 3 / 3 | 0 / 0 | `diag.burn_compare`, digest 3685079bf55cde4a on both |
| romseq (93 cells) | all 122 cycles | 15,989 | 10,431 / 10,431 | 5 / 5 | 0 / 0 | `diag.burn_compare`, digest c8251479b7bc6fcf on both |
| rombank16 (1,600 cells) | all 122 cycles | 28,781 | 252,688 / 252,688 | 7 / 7 | 0 / 0 | the same, digest 82a1a8fd2d30cb89 on both |
| rombank32b (3,448 cells) | all 122 cycles | 50,306 | 673,122 / 673,122 | 7 / 7 | 0 / 0 | the same, digest 7c917e634f8e55dc on both |
| ramtest: three RAM macros | all 364 cycles | 79,569 | 83,793 / 83,793 | 4 / 4 | 0 / 0 | `diag.burn_compare`, digest 47da8f71260dfa95 on both |
| VexRiscv + register-file macro, wishbone harness | cycles 0-99, 275-374 (hot) of 509 | 80,230 | 299,265 / 299,265 | 5 / 5 | 0 / 0 | `diag.burn_compare`, digest f2d1423c4d4a17e2 on both |
| picorv32 p11, program harness (3 programs) | cycles 0-99, 1956-2055 (hot) of 2,967 | 94,830 | 239,994 / 239,994 | 4 / 4 | 0 / 0 | `diag.burn_compare`, digest cdf0bd669c5dee75 on both |
| pico_tdma8n SoC (16,169 cells), signed-off world | 60 cycles on its own clock | 28,810 | 213,294 / 213,294 | 3 / 3 | 0 / 0 | `sim-world` with and without `--interp all`, digest a1257062ea0b8849 on both |
| vx_soc2 GPU SoC (36,255 cells, 115,556 torches), signed-off world | 30 cycles on its own clock | 15,400 | 458,847 / 458,847 | 2 / 2 | 0 / 0 | the same, digest c3a85fd1ae1d9944 on both |

SHA-256 seed 2 is the design that burns (section 3.2): the log finds the same two burnouts at
the same torch and tick, the repair inserts the same 3 filters, and the second round is clean
with the same counts.

**What the windows missed.** The `window` mode of section 3.1 spends half its cycles where the
VAN.BURN.1 workload estimate is highest, on the assumption that the worst glitch trains are there.
They are not always. The LM chip (pico_lm, 11,935 cells, 2,983 cycles) was signed off twice with 200
cycles measured (0-99 and the hot window 1974-2073). Every cycle of the same worlds under the same
levers (`sim-world --clock`, 2026-12-23):

| build | measured in its sign-off | every cycle: most turn-offs in 30 rt | torches at 8 / 7 / 6 | the burnout |
|---|---|---|---|---|
| l4a, 544 rt (2026-12-17) | 200 cycles: at most 7, 0 burnouts | **8** | 1 / 192 / 384 | rt 875,715 (cycle 1,609) |
| l4a_m7, 557 rt, 33 glitch filters at limit 7 | 200 cycles: at most 6, 0 burnouts | **8** | 1 / 135 / 400 | rt 1,181,312 (cycle 2,120) |

| l4a_e8, 544 rt: l4a signed off again with every cycle measured, 1 filter | 2,983 of 2,983 cycles: at most 7 | 7 | 0 / 192 / 384 | none |

The first two builds may not ship; the third replaces them (docs/llm_chip.md section 4.3). The filters of the second treated the torches the windows showed, and another
torch burns elsewhere. Two checks of the measurement on l4a: kept to the sign-off's own 200 cycles the
replay gives the sign-off's figures exactly (1,016,589 turn-offs; 27 torches at 7, 270 at 6, 411 at
5), and the interpreted engine over rt 875,000-876,800 sees the same eight turn-offs of the same
torch at the same ticks (and those of l4a_m7 over rt 1,180,600-1,182,400). So a `window`
verdict covers the cycles it measured and no others, and the workload estimate is no safe guide to
where a torch burns.

**Every cycle of the other builds (2026-12-23).** The published and installed builds whose signed-off
world is still on disk, replayed with the levers of their sign-off's at-speed run (period, high time,
input delay and vectors read from the run itself), every tick measured by the log. Besides the LM
chip above, no torch of any of them passes 5:

| build | cells | measured in its sign-off | most turn-offs then | every cycle: rt | turn-offs | most in 30 rt | torches at 6 / 7 / 8 | verdict |
|---|---|---|---|---|---|---|---|---|
| lamp-digit CPU on its clock generator (`lamps_l8_s2`), published free run | 5,718 | 200 of 1,000 cycles | 3 | 332,317 (1,100 cycles) | 1,348,723 | 3 | 0 / 0 / 0 | clean |
| the same, one full count (about 92,100 cycles, then the program repeats) | 5,718 | – | – | 27,817,104 | 115,582,772 | 3 | 0 / 0 / 0 | clean |
| tpu16 seed 1 | 19,357 | 200 of 256 | 4 | 67,385 | 1,913,907 | 4 | 0 / 0 / 0 | clean |
| tpu16 seed 2 | 19,357 | 200 of 256 | 4 | 66,354 | 1,915,276 | 4 | 0 / 0 / 0 | clean |
| tpu16b64 seed 1 | 19,422 | 200 of 438 | 4 | 121,838 | 3,455,729 | 4 | 0 / 0 / 0 | clean |
| tpu8 seed 1 | 5,636 | 200 of 229 | 3 | 50,183 | 541,927 | 3 | 0 / 0 / 0 | clean |
| tpu8 on RAM macros | 5,639 | 200 of 229 | 4 | 45,167 | 569,146 | 4 | 0 / 0 / 0 | clean |
| vx_soc2 GPU SoC | 36,255 | 200 of 5,781 | 3 | 2,965,661 | 92,876,134 | 4 | 0 / 0 / 0 | clean |
| pico_tdma8n, MNIST | 16,169 | 200 of 1,128 | 4 | 541,494 | 4,199,638 | 4 | 0 / 0 / 0 | clean |
| pico_tdma8n, fast MNIST | 18,950 | 200 of 380 | 4 | 316,991 | 1,459,053 | 4 | 0 / 0 / 0 | clean |
| pico_tdma8n_rf (546 rt) | 16,531 | not measured | – | 4,297,604 | 30,458,243 | 5 (11 torches) | 0 / 0 / 0 | clean |
| pico_soc seed 11 (483 rt) | 11,571 | not measured | – | 727,880 | 3,736,456 | 3 | 0 / 0 / 0 | clean |
| LM chip `l4a_e8` on its clock generator, the whole demo text (free run) | 11,935 | 2,983 of 2,983 | 7 | 1,626,874 | 22,746,492 | 7 | 384 / 192 / 0 | clean |
| pico_disp flat, seed 1 | 5,718 | 200 of 1,000 | 5 | 456,455 | 1,239,891 | 5 (3 torches) | 0 / 0 / 0 | clean |
| pico_disp, the seven stacked runs (4, 6 and 8 layers) | 5,718 | 200 of 1,000 each | 3 each | 286,285 to 332,331 | 1,203,586 to 1,269,777 | 3 each | 0 / 0 / 0 | clean |

Not in the table: `vx_soc` (no signed-off world kept). Each figure holds for the stimulus of that run.
Logs: `D:/agni-ops/burnfast/logs/every_*.log`.

**What a burnout figure covers.** Every figure here is for the vectors that were run: another program or
other data makes other glitch trains. Where the reserve is large this matters little: the CPUs, the
systolic arrays, the GPU and the displays stand at 3 to 5 turn-offs of 8. Where it is one turn-off it
matters: SHA-256 (at most 7 on its vectors) and the LM chip, whose repaired build is clean on its own
text and burns another torch with another prompt or seed (docs/llm_chip.md section 4.4). A design like
that is signed off for its workload. Filters for the torches of several workloads (`sim-world
--hot-out`, `signoff.burn_torches`, `signoff.burn_period` to bound the cost) lower the risk and do not
remove it: on the LM chip they took the torches at 7 from about 190 to about 25 for 2 % of the clock,
and one of four texts still burned one torch.

**Measured: time (2026-12-23).** Wall time of the same measurement on both engines. The machine
was shared with other jobs all day, so compare within a row; "archived" figures are sign-offs of
2026-12-09 to 2026-12-23 on the interpreted engine.

| design | measurement | interpreted (old) | turn-off log (new) | ratio |
|---|---|---|---|---|
| picorv32 p11 | the burnout run in `window` mode: 200 of 1,108 cycles measured, 525,613 rt run | 155.0 s (127 s interpreted + 11 s compiles + the rest on redpiler) | 30.1 s | 5.1x |
| picorv32 p11 | the burnout run, every cycle (525,613 rt) | 732.0 s | 36.2 s | 20x |
| SHA-256 seed 2 | the burnout run, every cycle (156,532 rt) | 1,301.7 s (archived) | 54 s | 24x |
| SHA-256 seed 2 | the burnout run in `window` mode (200 of 297 cycles measured, 156,532 rt run), round 1 / round 2 | 1,505.0 s / 1,888.2 s | 74.1 s / 51.4 s | 20x / 37x |
| SERV seed 1 | the burnout run in `window` mode: 200 of 3,869 cycles measured, 1,400,939 rt run | 408.5 s (267 s interpreted + 11 s compiles + the rest on redpiler) | 130.0 s | 3.1x |
| SERV seed 1 | the burnout run, every cycle (1,400,939 rt) | not run | 153.0 s | |
| rombank16 / rombank32b | the burnout run, every cycle (28,781 / 50,306 rt) | 195.8 s / 1,055.8 s | 5.1 s / 19.8 s | 38x / 53x |
| pico_tdma8n, 28,810 rt | every tick, `sim-world` | 112.6 s | 1.4 s | 80x |
| vx_soc2, 15,400 rt | every tick, `sim-world` | 157.0 s | 2.9 s | 54x |

What a whole sign-off gains is the interpreted time of its burnout runs, once per repair round:

| design | flow | old (window mode, 200 cycles measured) | new (default, every cycle measured) |
|---|---|---|---|
| picorv32 p11 | whole flow | about 686 s today (estimated: the `diag.burn_compare` flow, 716 s, less its extra log run of 30 s); 696.4 s archived | 576 s |
| SHA-256 seed 2 | whole flow, one repair round | 4,567.2 s (archived) | 1,566.9 s |

Designs signed off by others in the old mode, and the same worlds replayed here on their own
clock with the log (`sim-world`, levers `clk` and `resetn` only):

| design | old: 200 cycles interpreted, in its sign-off | new: `sim-world` with the log |
|---|---|---|
| pico_lm (picorv32 + LM chip, 11,935 cells) | 108,830 rt in 978.4 s | 900 cycles, 489,610 rt in 62.9 s |
| tpu16 (19,357 cells) | 52,630 rt in 1,002.9 s | all 256 cycles, 67,338 rt in 18.9 s |
| vx_soc2 (36,255 cells) | 102,630 rt in 828 s | 200 cycles, 102,610 rt in 15.3 s |

### 3.4 Scheduled ticks per game tick: VAN.TICK.1 (2026-12-23)

Code: `sim::burnout::SchedPeak` (carried by the torch monitor), `McSim::tick`, `Engine::tick`,
`BurnPlan::verdict`; MCHPRS fork `Compiler::scheduled_ticks_run` (PARITY.md section 14).

**The limit.** "In Java Edition, the maximum number of scheduled ticks per game tick is 65,536"
[W: Tick#Scheduled_tick]. The page gives the order (by priority, then by scheduling order; block
ticks before fluid ticks) and the place in the game loop (per dimension). It does not say what
becomes of the ticks beyond the maximum, nor whether the maximum is per dimension [U]. MCHPRS has
no limit [S]. A design with more ticks due in one game tick passes MCHPRS and does something
unknown in the game.

**What counts.** A repeater, a torch, a comparator and a lamp (to turn off) each ask for a
scheduled tick when their input changes, and act in it; dust asks for none. So the count of a
game tick is the number of those components that switch, or re-check, at once: a clock edge
through a wide register, and the wave of logic behind it. A repeater, torch or comparator has
at most one tick pending [S: `pending_tick_at`] (a lamp can hold several; lamps stand only under
pads), so a design with fewer than 65,536 of them cannot come near the limit under MCHPRS's
scheduling; the CPU designs have more, and for them only a measurement says how many switch
together.

**The measurement.** Every redstone tick of the first sign-off run (the at-speed run at the
published period, the whole testbench: not only the cycles a burnout window covers), on whichever
engine runs the tick:

- interpreted engine: the tick entries due before `tick_world` (`ticks_left <= 1`);
- redpiler: the node ticks it runs (`Compiler::scheduled_ticks_run`). Without `optimize` a node
  is a component, and the two counts are equal tick for tick (fork test
  `scheduled_tick_count_equals_the_interpreted_engine`; `torch_log_matches_interp` here; the
  totals and peaks of both engines are in the `diag.burn_compare` line, which fails if they
  differ). Pad lamps are the exception: a lit lamp that lost its power asks for a tick at every
  block update on the interpreted engine and at every input change on redpiler, so with
  `export.output_lamps` redpiler's count can be lower by a few ticks per lamp.

`sim-mc` and `sim-world` count their runs the same way. The report line follows the VAN.BURN.2
line: `VAN.TICK.1 measured (...): at most N scheduled ticks in one redstone tick (rt T), ...`;
metrics `sched_ticks_peak` and `sched_ticks`; `SIGN-OFF FAIL: VAN.TICK.1` at 65,536 or more. No
repair follows a failure: the fix is a design that switches less at once.

**Redstone ticks and game ticks.** One MCHPRS redstone tick is two game ticks. Repeaters (2, 4, 6
or 8 game ticks), torches (2), comparators (2) and lamps (4, to turn off) all wait an even number
of game ticks [W: the component pages], so whatever an input change causes stays on that input's
game-tick parity. With inputs that change on redstone-tick boundaries, as the testbench drives
them and as a clock generator of even period does, every scheduled tick of one MCHPRS redstone
tick is due in the same game tick: the count per redstone tick is the count per game tick, not
half of it. Inputs moved on the other parity (a hand on a lever) put their share on the odd game
tick.

**What it does not cover.** The stimulus of that run and nothing else: a workload that switches
more components in one tick is not seen (the static ceiling is the component count above). Other
scheduled ticks in the same world (water, other redstone) add to the game's count. And that
MCHPRS schedules a tick exactly where vanilla does is [S] for the fork, [U] against the game.

**Measured (2026-12-23).** Every design is far below the limit; the largest peak is 4.3 % of it.

| design | cells | run | peak scheduled ticks in one redstone tick | where | mean per rt | of 65,536 |
|---|---|---|---|---|---|---|
| picorv32 p11 (regfile macro) | 5,589 | sign-off: 1,108 cycles at 474 rt | 170 | rt 18,248, cycle 38 | 36 | 0.26 % |
| SHA-256 seed 2 | 12,868 | sign-off: 297 cycles at 527 rt | 1,550 (1,549 after the filters) | rt 98,451, cycle 186 | 266 | 2.4 % |
| SERV seed 1 | 5,343 | sign-off: 3,869 cycles at 362 rt | 453 | rt 399,528, cycle 1,103 | 75 | 0.69 % |
| rombank32b | 3,448 | sign-off: 122 cycles at 409 rt | 1,108 | rt 19,487, cycle 47 | 337 | 1.7 % |
| pico_tdma8n SoC | 16,169 | `sim-world` replay, 60 cycles at 480 rt | 449 | rt 28,132, cycle 58 | 113 | 0.7 % |
| pico_lm (picorv32 + LM chip) | 11,935 | replay, all 2,983 cycles at 544 rt | 2,799 | rt 526,909, cycle 968 | 306 | 4.3 % |
| tpu16 | 19,357 | replay, all 256 cycles at 263 rt | 1,294 | rt 49,654, cycle 188 | 486 | 2.0 % |
| vx_soc2 GPU SoC (115,556 torches) | 36,255 | replay, all 5,781 cycles at 513 rt | 1,002 | rt 2,681,210, cycle 5,226 | 319 | 1.5 % |

The sign-off rows cover the whole testbench; the replays cover the cycles given (a signed-off,
self-contained world on its published clock, reset released in cycle 4), so a later cycle of the
longer programs could be higher. The interpreted engine counted the same in every comparison of
section 3.3 (p11: 19,071,214 ticks and a peak of 170 on both; pico_tdma8n and vx_soc2: the same
totals, peaks and peak ticks). The peak does not follow the cell count: it follows how much
switches on one edge (pico_lm's 2,799 against vx_soc2's 1,002 on three times the cells), which is
what a dense memory that moves many bits at once would raise.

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
4. Flip the input levers. Clocked designs need a clock with the period and high time the run
   printed: `tools/mc/clockgen.py` builds one from repeaters and torches and attaches it to the clk
   pad (docs/vanilla_clock.md), started by a lever.

## 7. Open risks that need vanilla testing

- Everything marked [U] above, and the [W*] rows. In particular:
  - whether sandstone conducts like stone;
  - the down-diagonal dust rule;
  - whether dust dots persist;
  - comparator side inputs;
  - the exact priority table cells.
- Insertion order inside a tick (audit 9) for any VAN.PRI.2 pair.
- WorldEdit's paste side effects: whether it fires neighbour updates while pasting (then a partly
  pasted region updates itself, which should converge back to the settled state) and whether it
  places supported blocks after their supports.
- Comparator block entities through WorldEdit (`OutputSignal` in Sponge v2 `BlockEntities`).
- Torch burnout over a long run in vanilla timing (the measurement is MCHPRS ticks with vanilla's
  rule applied).
- Server performance with 18k+ force-loaded chunks.
