# AgniPnR rule deck (DRC / ERC)

The physical and electrical rules for redstone layouts, written as an IC-style
deck. Each rule has an ID, a category, a class, its parameters, the reason for
it, where the router enforces it today, and what the ground truth is. The IDs
follow the taxonomy in `docs/rule_gap_audit.md` §3 (SP / SUP / VIA / HR / PIN /
REP, and STR / HOT / DRV / DIO / LOOP / SHAPE / SHORT / OPEN), prefixed with
`DRC.` or `ERC.`.

* **Checker**: `src/drc/` (`RULES` is the same table in code). It is an
  independent sign-off pass on the **final** layout. It reads the exported block
  map (`export::assemble_layout`, exactly what the `.schem` holds), the net
  ownership of each routed block and cell pin, and the `CellPort` strength
  model. It never reads the router's occupancy grid.
* **CLI**: `agni-pnr drc -n X.json [--anneal]` runs place, route and DRC. Adding
  `--drc` (or setting `AGNI_DRC=1`) to `route-bench`, `sim-mc` or `build`
  prints the per-rule summary after PnR. Knobs: `AGNI_DRC_STUB_DEPTH` (D for
  PIN.1, default 2), `AGNI_DRC_EXAMPLES` (examples printed per rule, default 8),
  and `AGNI_DRC_PROBE=x,y,z` (dumps the 3x3x3 block neighbourhood).
* **Ground truth**: `src/drc/mc_tests.rs` has 18 micro-tests in real MCHPRS
  (rev 8734f72, interpreted engine). Most tests build a violating layout and a
  compliant twin, run the DRC on both, then run both in-world. Earlier
  measurements in `src/sim/prim_tests.rs` (see `docs/routing_primitives.md`)
  are cited as [prim]. Run them with
  `cargo test --release drc::mc_tests -- --nocapture` (prints `GT|` lines).

Classes:

* **HARD**: violating it physically breaks the circuit. A HARD rule marked
  "MCHPRS-insensitive" breaks only in vanilla Minecraft. The `VAN` class
  (below) collects the vanilla-only rules.
* **PRACTICE**: a router-model or good-practice constraint. Violating it does
  not by itself break anything. Where the micro-tests show the underlying
  physics is more permissive, the rule is marked **over-conservative**: that
  margin is lost routing capacity. Router behaviour was *not* changed.
* **INFO**: reported for context, not a violation of the layout.

Code references are `src/router/mod.rs` at e9f0a4a unless noted. `A*` means
search-time enforcement (passability or expansion). `CK` means the commit-time
checker (`check_path_invariants` / `validate_routes`), which is **off above
2000 nets** (`mod.rs:2636`, audit C3).

## Model the checker uses (MCHPRS semantics)

These are the static "can power" edges between blocks. Each element (wire,
repeater, comparator, torch, lever) gets a potential key: its net, or a unique
cell-internal node. The keys are found by flooding each pin's net through its
cell's own wires; a cell torch or repeater takes the key of the node it drives.
An edge between different origins, or between two cell instances, is legal only
if the potentials agree. Edges inside one cell instance count as designed and
are trusted, because the gate tests in `src/sim/mc.rs` verify celllib.

| Source | Drives |
|---|---|
| wire | Wires on flat cardinal faces. Staircase diagonals when the cell above the LOWER wire is not solid (plus the not-transparent side-block test for the up read). A wire stacked directly on a wire. The solid below it, and solids its dynamically recomputed shape points into (weak). A diode whose input faces it. |
| torch (floor/wall) | All 6 neighbours except its attach block. The block above it (strong). |
| floor lever | All 6 neighbours. Its attach block (strong). |
| repeater / comparator | Its front block: a wire, an aligned diode, a perpendicular repeater (lock), or a solid (strong). |
| weakly powered solid | Diodes reading it and torches attached to it. |
| strongly powered solid | The same consumers, plus every wire on its 6 faces. |

Net-level checks (LVS-style):

* Max-strength propagation runs from each driver over its own net's blocks:
  wire -1 per hop; repeater, lever and strong relay give 15. This produces the
  OPEN and STR results.
* An iterative Tarjan SCC over the same directed graph finds LOOPs: a repeater
  inside a non-trivial SCC means its output reaches its own input.

## Rule summary

32 rules: DRC 12 (5 HARD, 7 PRACTICE), ERC 20 (19 HARD, 1 INFO); plus DRC.PAD.1 (PRACTICE) and
ERC.LAMP.1 (HARD) for pinned pads and pad lamps (docs/pads.md, 2026-12-17).
MCHPRS ground truth (18 micro-tests):

* 13 HARD rules are **verified** by violating/compliant pairs: HR.1, SHORT.1,
  SHORT.2, HOT.1-4, DRV.1, DRV.2, SHAPE.1, STR.2, LOOP.1, LOOP.2, and HOT.3's
  bottom face (the audit's R1 up-out guard).
* 4 more rest on existing tests: SHORT.3 and VIA.1 [prim], DRV.3
  `lever_wire_power`, DIO.3/4 `probe_repeater_orientation`.
* 1 HARD rule is **refuted in MCHPRS**: SUP.1, whose effect is vanilla-only.
* 6 constraints are **over-conservative** (lost capacity):
  * REP.1: down-in (R1) and up-out (R1) both work;
  * SP.1 at repeater sides (R8);
  * SP.2 when capped (R4);
  * router lever first hop: down-diagonal is live (R8);
  * router headroom on output pins (R6).
* Assumed: OWN.1, OWN.2 (harness code), SP.4 width, DIO.5, SHAPE.2.

### DRC (geometric)

| ID | Class | Rule | Params | Rationale | Enforced today | Ground truth |
|---|---|---|---|---|---|---|
| DRC.OWN.1 | HARD | One owner per block. No net/net overlap, no routed block inside a cell body, no repeater overwriting a cell block. | – | The exporter keeps only one block, so the other owner silently loses (audit C4: ownership consistency). | By construction; never checked | assumed |
| DRC.OWN.2 | HARD (sim-mc harness) | Every top-level input-port pad holds its own net's routed wire. | – | `McSim::load` (`sim/mc.rs`) swaps **every** input pad for a floor lever, whatever block is there. If a foreign wire or support sits on an unused pad, the swap cuts that net, unsupports it, or drives it (DRV.3). | **none**: pads of input nets with no sinks get no `pin_claim_cells` reservation (the net is skipped at `mod.rs:1972`) | by construction of the harness. Found on picorv32 (below) |
| DRC.VIA.1 | HARD | Every path step is a unit horizontal move with \|dy\|≤1. There are no pure vertical moves. | VIA_DY=1 | A vertical move is not a dust connection in vanilla (MCHPRS conducts dust-on-dust, see SHORT.3). A gap is an open. | A* `mod.rs:5096-5110` (12 moves) | [prim] `cross_wire_stack_negative` |
| DRC.HR.1 | HARD | Staircase headroom: the cell above the lower step is not solid and not a wire. | HR=1 cell | A solid there cuts both diagonal reads. | A* `5215-5236`; CK `[headroom]` 3933-3975; export skips the support (`export::assemble_layout`) | **verified** `gt_headroom`: solid head gives 0, air gives 12. Router side over-conservative: a staircase may start on an output pin (`gt_output_pin_up_exit`, R6), but the router counts bbox air as solid |
| DRC.SUP.1 | HARD (vanilla) | Every wire, repeater, standing torch and lever has a solid block below; dust may also lie on glass (the ladders of the tape bank and the wave ROM, since 2026-12-23). | – | Vanilla pops unsupported dust; glass is a documented surface for dust [W: Redstone_Dust#Placement]. | A* `646-671` (since 2026-12-03 also: no cell block directly below, the interior sentinel is not a support); CK `[support]` 3846-3870 (incl. "rests on a cell block"), route-only CK `[stack]` (`route_geometry_audit`: routed wire on routed wire, from the paths, not the grid); export adds stone | **refuted in MCHPRS** `gt_support_mchprs_insensitive`: floating wire still reads 12 (G10). MCHPRS-insensitive, kept for vanilla |
| DRC.REP.1 | PRACTICE | Repeater input and output are same-y, same-net conductors (flat-in, flat-out). | – | A one-way diode only reads its back block and drives its front block. | A* `at_straight_flat` 5361; planner 5596; CK `[repeater]` 4011-4032 | **over-conservative** (audit R1): down-in fires from the support of the higher wire (`gt_repeater_down_in`, 14). Up-out through a solid with dust on top also fires (`gt_repeater_into_step`, 13), but needs ERC.HOT.3 (side and bottom faces of that solid go hot, verified) |
| DRC.SP.1 | PRACTICE | No foreign routed conductor cardinally adjacent at the same level. | SP_SAME pitch 2 | Same-level dust always merges (ERC.SHORT.1). | A* isolation `721-750`; CK `[isolation]` 3900-3930 | dust/dust: verified via SHORT.1. **Over-conservative at repeater sides** (`gt_repeater_side_pitch1`: foreign wire beside a repeater reads 0; audit R8) |
| DRC.SP.2 | PRACTICE | No foreign routed conductor cardinally adjacent one level up or down. | SP_DIAG pitch 2 | Uncapped diagonals merge (ERC.SHORT.2). | same as SP.1 | **over-conservative when capped** (`gt_short_diagonal_and_cap`: a solid above the lower wire isolates (0); uncapped gives 11; [prim] `isolation_diagonal_matrix`, `bus_density` pitch-1 capped lattice; audit R4) |
| DRC.SP.4 | PRACTICE | No routed conductor within cardinal ±1y of a foreign cell block. Cell blocks within ±1y of a pin are owned by that pin's net. | SP_CELL=2, HAZ_OWN_R=1 | Keeps traffic off torch-attach solids, torches and internal dust (electrical reasons HOT.4, DRV.2, SHORT). | A* `728-733`; hazard marking 1913-1928; `own_hazards` 2006-2023 | electrical reasons verified (HOT.4, DRV.2); keep-out width assumed |
| DRC.PIN.1 | PRACTICE | Pin stub / contact enclosure: no foreign routed conductor in an input pin's north approach column `(x, y-1..y+1, z-1 .. z-(D+1))`. | **D** = `AGNI_DRC_STUB_DEPTH` (default 2). Router: `AGNI_PIN_STUB_DEPTH`, code default 1 | Routability, like a contact pitch or enclosure rule: a pin has one exit, due north. With a D-deep private stub, isolation keeps foreign wire off z-(D+1), but a foreign E-W wire at z-(D+2) still seals the owner's approach. The default check depth of 3 = D+1 flags exactly that seal. | `pin_claim_cells` 2096-2104 (stub ±1, both sides), 2133-2142 (input extension), `pin_stub_depth` 2192-2200 | not a physical rule (no MCHPRS meaning) |
| DRC.PIN.2 | PRACTICE | Input-pin air guards: the E/W flanks at pin y and y-1 hold no routed wire or support. | GUARD_DX=±1, GUARD_DY={0,-1} | Any flank connection bends the pin (ERC.SHAPE.1). | claims 2129-2132; CK `[pin-leaf]` 3812-3840 | reason verified (SHAPE.1) |
| DRC.PIN.3 | PRACTICE | An input pin is a leaf entered flat from due north. It has no other routed feeder. | – | Same as PIN.2. | A* 5146-5157, leaf 614-618; CK `[north-entry]` / `[no-through-pin]` 3790-3811 | reason verified (SHAPE.1) |
| DRC.PAD.1 | PRACTICE | No block above pad level in the open sky of a pinned pad: the pad's own column, and for an output pad every column within `place.pad_clearance`. | `place.pad_clearance` (3) | A display of lamps must not be covered or walled in; a lever must stay reachable (docs/pads.md). | router: those cells are closed (`route_guarded`, after the pin claims) | not a physical rule; `pads_tests::digit_drc_and_faults` |

### ERC (electrical)

| ID | Class | Rule | Params | Rationale | Enforced today | Ground truth |
|---|---|---|---|---|---|---|
| ERC.SHORT.1 | HARD | No flat cardinal dust contact between different potentials. | – | Dust merges. | via SP.1 | **verified** `gt_short_flat`: 11 vs 0 |
| ERC.SHORT.2 | HARD | No staircase-diagonal contact between potentials when the head is non-solid. | – | G1/G2. | via SP.2 | **verified** `gt_short_diagonal_and_cap`: 11 vs 0 |
| ERC.SHORT.3 | HARD (MCHPRS) | No dust directly on dust between potentials. | – | MCHPRS reads dust on its vertical faces. | via SUP.1 (routed on routed: CK `[stack]`; routed on cell dust: A* + CK `[support]` cell-block rule; pico_dma8_rf s1 had a wire on dff_fall's top-layer clock dust (4,1,3)) | [prim] `cross_wire_stack_negative` |
| ERC.HOT.1 | HARD | Torch strong power: no foreign consumer touches the block above a torch. | reach: block above | A wire on top of it reads 15 permanently. | A* `672-680` (2-below only); CK 3873-3882 | **verified** `gt_strongpower_torch`: 15 vs 0 |
| ERC.HOT.2 | HARD | Lever strong power: no foreign consumer on the faces of an input lever's attach block. | reach: attach block | This is the mult4 a[3]/b[0] bug. | A* `681-698` (reactive guard); CK 3885-3896 | **verified** `gt_strongpower_lever`: 13 vs 0 |
| ERC.HOT.3 | HARD | Repeater-driven solid: no foreign consumer on any face of a solid a repeater fires into. | reach: 6 faces | The solid is strongly powered. | **none** (router never builds up-out) | **verified** side 14, bottom 13 (`gt_repeater_into_step`; audit R1 up-out guard) |
| ERC.HOT.4 | HARD | Weak power: a solid weakly powered by dust (on top of it, or pointed into by it) is not read by a foreign torch or diode. | – | Kills a cell's torch: the cell-boundary hazard. | via SP.4 | **verified** `gt_weakpower_cell_hazard`: torch 15 goes to 0 vs stays 15 |
| ERC.DRV.1 | HARD | A lever cannot power an up-diagonal, so the first hop off an input lever must not climb. | – | G7. | A* `5135-5143` (forbids **any** dy≠0) | **verified** `gt_lever_first_hop`: 0 vs 13. Router side over-conservative: a down-diagonal is live (`gt_lever_down_diagonal`, 14; audit R8) |
| ERC.DRV.2 | HARD | A torch directly powers no adjacent foreign wire or diode. | 6 faces minus attach | G8. | via SP.4 | **verified** `gt_torch_adjacent`: 13 vs 0 |
| ERC.DRV.3 | HARD | A lever directly powers no adjacent foreign wire or diode. | 6 faces | G7. | via the port isolation ring | existing `lever_wire_power` (lever drives adjacent dust) |
| ERC.LAMP.1 | HARD | Everything that can light a pad lamp (`export.output_lamps` / `input_lamps`) is on the pad's net: dust on top of it or pointing at it, a diode facing it, an adjacent torch or lever, and whatever powers a solid next to it. | 6 faces | The lamp is the display; lit by another net it shows a wrong value while every pad still reads right. | pads of different nets never touch (`pin_pads`), and the isolation ring covers the block under a pad | **verified** `pads_tests::lamp_in_mchprs`: a lamp beside a dust-powered lamp or stone lights; fault in `digit_drc_and_faults` |
| ERC.DIO.3 | HARD | A repeater's input is driven only by its own net. | – | – | planner facing; `verify_physical` (`sim/mc.rs`) | existing `probe_repeater_orientation` |
| ERC.DIO.4 | HARD | A repeater's output drives only its own net. | – | – | same; CK `[repeater-crossing]` 4050-4090 | same |
| ERC.DIO.5 | HARD | A repeater never faces into the side of a foreign repeater (that locks it). | – | G6. | none | assumed (lock semantics underpin the verified `gate_dff`) |
| ERC.SHAPE.1 | HARD | A cell wire keeps every designed pointing into a cell consumer solid. Recomputed MCHPRS shape, final layout vs cell alone. | – | A bent pin stops powering the gate. | via PIN.2/PIN.3 | **verified** `gt_pin_bend`: bent NOT stays 15 with its input on |
| ERC.SHAPE.2 | HARD | A cell wire gains no pointing into a cell consumer solid. | – | An extra input path. | via SP.4 | assumed (G4/G9) |
| ERC.OPEN.1 | HARD | Every sink the router claims routed is reached from its driver through the final blocks. | – | LVS. | `failed_nets` only | by construction. Catches HR.1 and DRV.1 opens in their tests |
| ERC.OPEN.UNROUTED | INFO | A sink the router itself left unrouted. | – | – | `failed_nets` | – |
| ERC.STR.2 | HARD | Arrival strength at each sink is ≥ `CellPort::min_strength`. Driver strength is `drive_strength`; a lever gives 15. | min 1..5, drive 10..15 | Internal fan-out starves (XOR≥3, MUX≥4, DFF C≥5). | A* prune 5427-5433, pop-time plan 4955-4975; **not in CK** (audit C4) | **verified** `gt_strength_xor`: arrival 2 gives XOR=0, arrival 3 gives 15 |
| ERC.LOOP.1 | HARD | No repeater inside a same-net feedback loop within its own branch. | – | Diode bypass self-latch (mult4 net 3). | A* `rep_dist` 5294-5340 (A*'s own sites, audit C2); CK `[repeater-bypass]` 3980-4009 | **verified** `gt_latch_bypass`: stays 12 after release vs 0 |
| ERC.LOOP.2 | HARD | No repeater inside a feedback loop closed by **another branch** of the same net. | – | Audit C1. | **none (A* or CK)** | **verified** `gt_latch_cross_branch`: stays 13 after release vs 0 |
| ERC.LOOP.3 | HARD | No repeater inside a feedback loop closed through a cell's own dust behind the net's pin (staircase contact with e.g. a DFF clock rail on the cell edge). | - | picorv32 seed 14: 1 latched clock pin, every cycle wrong in lockstep while the bus trace still matched. | `strict_hazard` (large designs): own routed wire may not touch cell dust behind a pin | `gt_latch_through_cell` |

### VAN (vanilla parity) and ANA (analog nets)

Added on branch `vanilla-compat`; the audit behind them is `docs/vanilla_compat.md`. Every rule
here is a check only: none changes a route, so none costs QoR. MCHPRS cannot verify them (that is
the point); their ground truth is public documentation (Minecraft Wiki, tags as in `docs/vanilla_compat.md`), and in-game tests where the documentation is silent.

| ID | Class | Rule | Rationale | Enforced today | Ground truth |
|---|---|---|---|---|---|
| VAN.SUP.2 | HARD | A wall torch's attach block is solid. | Vanilla pops it. | celllib by construction | [W: Redstone_Torch#Breaking] |
| VAN.STACK.1 | HARD | No dust directly on dust, any nets (same net included). | MCHPRS conducts dust-on-dust; in vanilla the upper dust is unsupported. Complements SHORT.3 (different potentials only) and SUP.1. | router: VIA.1 + exporter supports | [U] dust on dust (in-game test); MCHPRS side [prim] `cross_wire_stack_negative` |
| VAN.BLK.1 | HARD | Every cell/macro block is in `VANILLA_PALETTE`. The palette includes `minecraft:redstone_lamp`, the block under a pad with the lamp keys (docs/pads.md). | Pistons, observers, containers, cauldrons etc. behave differently or not at all in MCHPRS. | celllib | [M] `prim_engine_quirks` (MCHPRS side) |
| VAN.PRI.1 | HARD | No diode faces a diode that faces back at it. | MCHPRS gives a diode facing any diode Highest priority; vanilla excludes the head-on case. | celllib, router (repeaters only face dust) | [S] `repeater.rs` vs [W: Tick#Order_and_priority] |
| VAN.PRI.2 | PRACTICE | A lock race is not tied on priority (the locked repeater does not also face a diode). | A tie is decided by insertion order, i.e. by update order, which differs. | – | [S] / [W: Tick#Order_and_priority] scheduling order; update order [U] |
| VAN.BURN.1 | PRACTICE | Static torch burnout bound: at most 14 event slots in any 30 rt at each torch. | Vanilla burns a torch out at 8 turn-offs in 60 game ticks. The static bound ignores logical masking (a screen); the per-cycle workload bound (`BurnDyn`, sign-off error with `AGNI_VANILLA=1`) and the measurement VAN.BURN.2 (`TorchMonitor`, sign-off error; every cycle of the first sign-off run from redpiler's torch turn-off log since 2026-12-23, before that wherever the interpreted engine ran) decide. | – | [W: Redstone_Torch#Behavior]; measured margins in vanilla_compat.md |
| VAN.TICK.1 | HARD | Fewer than 65,536 scheduled ticks in any game tick. | Java Edition runs at most 65,536 scheduled ticks per game tick, and the Wiki does not say what becomes of the rest. MCHPRS has no limit: a design over it passes MCHPRS and may misbehave in the game. A measurement, not a layout check: `sim::burnout::SchedPeak` counts the scheduled ticks of every redstone tick of the first sign-off run (the at-speed run, on whichever engine runs each tick: the tick entries due on the interpreted engine, the node ticks run on redpiler, equal tick for tick in `torch_log_matches_interp`; pad lamps alone can count a few ticks less there), and of every `sim-mc` and `sim-world` run. Game ticks: one MCHPRS redstone tick is two game ticks, and repeaters (2-8), torches (2), comparators (2) and lamps (4) all wait an even number of game ticks, so with inputs that change on redstone ticks every scheduled tick of a redstone tick falls in the same game tick; the count per redstone tick is the count per game tick. It covers the stimulus of that run only: a workload that switches more at once is not seen. | sign-off error `SIGN-OFF FAIL: VAN.TICK.1` at 65,536 or more; metrics `sched_ticks_peak`, `sched_ticks` | [W: Tick#Scheduled_tick] "In Java Edition, the maximum number of scheduled ticks per game tick is 65,536." |
| VAN.CHUNK.1 | INFO | Chunks the build spans. | Vanilla ticks redstone only in loaded chunks; `export-vanilla` writes forceload commands. | – | [W: Simulation_distance, Commands/forceload] |
| ANA.REP.1 | HARD | No repeater or comparator on an analog net. | It regenerates the strength: the value is lost. | A* (no repeater sites on analog nets) | analog test |
| ANA.LEN.1 | HARD | Analog sink loss <= the net's dust budget. | – | A* sink minimum = drive - budget | analog test |
| ANA.STR.1 | HARD | Analog sink strength from the DRC's max-propagation equals the router's tree prediction. | A merge or same-net shortcut changes the value. | – | `analog_net_exact_strength_in_mchprs`: predicted 3, MCHPRS 3 |

Rules from the audit taxonomy that have no final-layout check: SP.3 (covered by
SUP.1 + SHORT.3), SP.5 (claim halos are router-internal), EN.1, SUP.2/3, HR.2
(their effects show up as HR.1, SUP.1 or SHORT), PIN.4-7, REP.2 / DIO.1 / DIO.2
(their electrical effect is ERC.OPEN / DIO.3-4), STR.1 / STR.3 (inputs to the
STR.2 propagation), GRID and READ.

## Results (fast-profile build, master defaults, same flags as the suite's MCHPRS column)

Suite (`agni-pnr drc -n examples/<d>_synth.json --anneal`): **0 HARD on all 7
designs.** The only hits are DRC.PIN.1 (PRACTICE, D=2): xor 0, counter4 8,
adder4 6, sevenseg 22, alu4 24, shift8 4, mult4 29. Every hit is a foreign
conductor at depth exactly 3, the "sealing" geometry that
`AGNI_PIN_STUB_DEPTH=2` would forbid.

The DRC disagrees with the router's own checker once, on alu4. The router flags
`net 37 [repeater-bypass]` at (65,-1,65)~(64,0,65). That cell is a **repeater**,
and dust does not connect diagonally to a repeater, so there is no loop. This is
a false positive in the router checker: its `conduct_adjacent` treats repeater
cells as dust. MCHPRS agrees with the DRC (alu4 is 6/6 in-world).

### picorv32 (full route, `route-bench --placement-init tmp/gpl/pos1.json --refine-temp 0 --drc`, master defaults, AGNI_THREADS=4)

Route: 25117 wires, 145359 repeaters, 194 failed nets, 590 s. DRC: 2.36M
elements checked in **3.0 s** (single thread, ~0.5 GB extra).
**72 HARD**, 7265 total:

| rule | count | what it is |
|---|---|---|
| ERC.LOOP.2 | **4** | **Audit C1 confirmed: cross-branch repeater-bypass latches**, on nets 2 (the clock), 588, 1323 and 3937. Example net 3937: the repeater at (2611,0,1768) faces W on branch 10371, and branch 10372 runs at pitch 1 along z=1767, touching both the input cell (2610,1768) and the output cell (2612,1768). The router has no guard for this, in A* or in CK. |
| ERC.OPEN.1 | 3 | Nets 8, 175 and 180 are cut in-world because their wires run along the I/O row over the pads of **unused** input ports. picorv32 has 67 unused input bits (irq, pcpi_*). Those nets have no sinks, so the router never reserves their pads, and the sim-mc harness turns each pad into a lever. |
| DRC.OWN.2 | 17 | The pads behind the OPEN.1 cases: foreign wires on unused input pads. |
| ERC.DRV.3 | 41 | Harness levers on pads touching foreign wires: unused pads plus the pads of failed nets. |
| DRC.SUP.1 | 7 | Wires whose support pad became a lever (vanilla-only). |
| ERC.OPEN.UNROUTED | 446 (INFO) | Sinks of the 194 nets the router reported failed. |
| DRC.SP.1 / SP.2 | 29 / 45 | All at the I/O row, next to harness levers (PRACTICE). |
| DRC.REP.1 | 1 | A repeater fed by a harness lever (I/O row). |
| DRC.PIN.1 (D=2) | 6672 | A foreign conductor at depth 3 of an input pin's approach column: the geometry that seals pins when `AGNI_PIN_STUB_DEPTH`=1. |

Zero SHORT, HOT.1-4, DRV.1/2, DIO, SHAPE, STR.2, LOOP.1, VIA, HR or OWN.1 on
2.36M elements. Where the router's own rules apply, the router's output is clean.
The HARD findings fall in the two places no router rule covers: cross-branch
loops (C1) and unused-port pads (OWN.2). Router behaviour was not changed. The
fixes would be a stage-id guard (audit C1) and reserving or harness-skipping
pads of sink-less inputs.
