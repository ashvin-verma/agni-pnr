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
  wherever it runs: `sim-mc` (the suite) and, per `signoff.burnout` (section 3.1), a window of
  the published-period run of `sim-mc-lockstep` and `sim-cpu-mc`.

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

### 3.1 Sign-off policy: `signoff.burnout` (2026-12-04)

Function is checked by the fast lockstep (redpiler). Burnout is measured on the interpreted
engine during the **first sign-off run** (the at-speed run, at the published period: the
shortest period, so the densest windows), on the same world and the same stimulus:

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

Long-term: measure in the fast run itself. The fork's redpiler records torch turn-off times only in
parity mode (`DirectBackend::torch_toggles`, for in-world burnout, which changes behaviour); in legacy
mode it keeps none. A fork change that needs nothing else from agni: an opt-in turn-off log in
`DirectBackend::tick_node` (`NodeType::Torch`, powered -> unpowered, with a tick counter kept in
legacy mode too) and `Compiler::drain_torch_offs() -> Vec<(BlockPos, u64)>` (node -> first block
position), or the vanilla counter (8 in 30 rt) kept per node in the backend with only the burnout
count exposed. agni runs redpiler unoptimised, so every torch is a node. `Engine` would then feed
`TorchMonitor` from redpiler and `window` could measure every cycle at redpiler speed.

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
