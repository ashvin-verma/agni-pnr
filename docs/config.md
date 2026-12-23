# Run configuration, run directories and the regression farm

The run layer (docs/arch_review.md, investment 1). Three parts:

1. **`design.yaml`**: one typed configuration (`src/config.rs`) for every knob the flow reads.
   It replaces the 94 `AGNI_*` environment variables, which still work for one transition
   release as a deprecated override.
2. **Run directory**: every command writes `manifest.json` (what ran, on what) and `metrics.json`
   (what came out).
3. **Farm**: `agni-pnr farm MATRIX.yaml` runs designs x seeds x configs in parallel through
   `tmp/heavy.sh`, prints a QoR table and diffs it against a stored baseline with QoR envelopes.

## 1. Configuration

### Resolution order

Later wins:

1. defaults (the `Default` impls in `src/config.rs`; identical to the old built-in defaults);
2. each `--config FILE` (repeatable: a base file plus an overlay);
3. deprecated `AGNI_*` env vars (each one set logs `deprecated: AGNI_X=v -> config key k`);
4. each `--set key=value` (value parsed as a YAML scalar: `--set place.seed=3`,
   `--set route.tube.enable=false`).

`--config`, `--set` and `--run-dir` are global flags: they work with every subcommand
(`route-bench`, `sim-cpu-mc`, `sim-mc-lockstep`, ...), not only `flow`.
`agni-pnr config [--env-table]` prints the resolved configuration as YAML.

Unknown keys, wrong types and invalid env values are errors (an env value the old code would have
silently ignored, such as `AGNI_CHECK=2x` or `AGNI_3D=yes`, now stops the run).

`Option` keys (`~`/null in YAML) mean "auto": the code picks the value it picked before when the
env var was unset, mostly by design size (`flow.large_nets`, 500 nets).

### Format

YAML with Hammer-style namespaces. Nested maps and flattened dotted keys both work:

```yaml
design:
  top: picorv32
  netlist: C:/Users/ashvi/agni-pnr/tmp/corpus/picorv32_macro.json
synthesis:
  memories: {regfile: macro}   # was AGNI_MEM_MACRO=1
place.seed: 3                  # Hammer-style flattened key
place.timing_weight: 8
test:
  kind: cpu
  cycles: 1100
```

### Sections

| section | contents |
|---|---|
| `design` | `top`, `netlist`, `verilog` and `synth_script` (provenance), `clock` |
| `synthesis` | `dff` (auto / fall / classic / pulse), `cells.xor` (cmp = comparator XOR, default since 2026-12-03 / std = classic), `cells.mux` (std / cmp), `memories.regfile` (none / macro), `memories.ram` (none / macro: a `$mem_v2` with 1 write and 1 or 2 read ports becomes one generated 1R1W RAM macro per read port, docs/ram_macro.md), `memories.tape` (none / macro: every `agni_tape_bank` black box becomes a tape bank macro with the words of its image file, docs/dense_rom.md section 12), `memories.shift` (none / macro: every instance of the black-box module `agni_shift`, a store read and written in a fixed order, becomes a generated shift loop macro, docs/ram_macro.md section 8) |
| `flow` | `large_nets` (the size gate, 500) |
| `place` | `engine` (gpl / anneal / rows), `seed`, `timing_weight`, `macro_place` (push / sa / pack: gpl `--macro-place`; pack = gpl packs the macros plane by plane once it has converged and pins them, docs/routing_3d.md section 5.9), `wall_weight` (1, on since 2026-12-10; 0 = off; gpl `--wall-w`: a body inside the stack is a wall, every connection it forces round pays wall_weight x its detour, 1 = as a block of wire; needs `layers` >= 3 and a body inside, else nothing changes; docs/routing_3d.md section 5.7; its other gpl flags go through `gpl_args`: `--wall-margin` 8, `--wall-start-it` 100), `starts` (1 = off; gpl `--starts`: this many placements of the netlist in one batch on the GPU, start r seeded `seed` + 1000 r, the one with the best placement STA period is routed; 8 costs 1.4-2.1x the gpl time of 1, 3-17 s (3.5x with the wall term); a probable gain that is not yet shown on routed periods, so off: docs/gpl.md sections 3 and 5.3; not with `macro_place: sa`), `restarts` (0 = off; gpl `--restarts`: warm restarts from the best state after convergence, the best state by placement STA kept; not recommended, it trades wire for gpl's own period and one of three routed SERV runs left 2 nets: docs/gpl.md sections 4.3 and 5.3), `gpl_args` (extra `gpl.py` arguments, e.g. `["--pin", "pins.json"]`, `["--lam-ratio", "0.1"]` or `["--start-lam", "1,4"]`; an odd `--bins` is no longer needed for the density weight: docs/gpl.md section 1), `init` (saved positions), `refine_temp`, `layers` (1; 2 = 3D; 3 to 8 = the tier stack, opt-in; **4 is recommended** for wire-bound and macro-heavy designs such as SERV, SHA-256 and the systolic-array designs, while logic-deep CPUs stay at 1 for now: docs/routing_3d.md section 7), `target_util`, `macro_pack` (0.5: with two or more macros in a plane the die holds at least their padded footprints / macro_pack; 0.6 to 0.8 were measured at 4 layers and are not the default: with the slot search a design with many macros finds no room on the tighter die and the die grows, and with the packing pico_soc_rf still pays period for the smaller die, docs/routing_3d.md sections 5.8 and 5.9), `macro_legal` (slots: macros of one plane that overlap at their targets move one at a time to the nearest free slot, and the die grows where there is none; pack: all of them give way a little under the placer's arrangement; auto: pack above 1 layer, and on 1 layer slots with pack where the slots find no room; docs/routing_3d.md section 5.9), `die_scale`, `spacing_x/z`, `spacing_z_override`, `only_spacing`, `port_pitch`, `max_chunks`, `row_classes` (false; true = denser rows: every row as deep as its own depth class instead of the deepest cell of the design, docs/routing_3d.md section 5.6), `pads` (unset; pinned pads, docs/pads.md: a map port bit -> `[x, z]`, or the path of a JSON file with that map; a pinned pad leaves the port row and stands at (x, 0, z), z <= -5; an output pad reserves only its own block, an input pad keeps the row's lane; nothing is routed above a pinned pad; a map in a later `--config` file replaces an earlier one whole, also when written flat as `place.pads: {...}`; a constant output named here gets a pad driven by a tie cell, so the netlist depends on this key; a pad that no wire could reach is an error), `pad_clearance` (3; with `pads`: nothing is routed above pad level within this many blocks of a pinned output pad, 0 = only the pad's own column; an error if z + pad_clearance reaches the cell rows at z 0) |
| `macros` | `placement` (tier / edge), `cache`, `rom_mux` (2-D ROM words per row, log2; auto), `rom_wave` (unset; 1, 2 or 4 = build every ROM that fits as a wave ROM with that many planes, docs/dense_rom.md: 6 blocks³ per bit in the array, access 3 rt per word of a plane), `tape_slots` (unset; 16 or 32 = words per plane of one stack for every tape bank, docs/dense_rom.md section 7; unset = 32 with the output row unless its period floor x `signoff.period.margin` is above `signoff.period.period_rt` and 16 meets it, 16 without the output row), `tape_out` (late / early: a tape bank with an output row has D final late after the clock's fall with the shortest inner path, or early with an inner path longer by about as much; docs/dense_rom.md section 12.4), `ram_planes` (RAM macro: stacked planes, a power of two; auto = lowest estimated access, at most 2 planes up to 128 words, at most 16 above; a RAM of more than 2 planes stays under the stack), `shift_ticks` (4096: most scheduled block ticks one shift loop may run per game tick; layers and rail repeaters are picked for the smallest box within it), `shift_layers` (auto; 1 to 8 stacked layers for every loop), `stack` (auto / off / all: with 3 or more layers, macros whose bodies go inside the stack; auto = those that shrink the die by `stack_step_gain` (0.02) each and `stack_min_gain` (0.10) together, docs/routing_3d.md) |
| `route` | penalties, `y_confine` (stacked layers: windows keep to the connection's layers + n; unset = 0 above 2 layers, else off), `climb_h` (for a connection that changes layer the heuristic counts a level as a staircase step; unset = on above 2 layers) (docs/routing_3d.md), stub depths, hazard rule, corridors, bands, `full_state`, `cap`, `tube`, `strip` (the port strip, docs/port_strip.md: `cost` 0 = extra search cost per cell for through traffic in the rows north of the first cell row, from the hard pass on; `reach` 16 = columns around a connection's two ends where the strip is free; `repair_cost` 4 = strip evacuation, only when sink repair leaves a pad or a first-row pin unrouted, 0 = off), `timing_route`, `negotiation`, `repair`, `parallel`, `spine`, `clock_tree` (off / htree / fishbone: low-skew H-tree on its own layers, docs/clock_tree.md), `tree` (`tile` 32, `min_sinks` 32, `reset` false, `reset_min_sinks` 64, `balance` true, `gpl_uniform_clock` true, `gpl_io_timing` true: false = gpl times register paths only, `gpl_io_slack` 0: S > 0 = gpl's inputs arrive S - 2 rt before the flops' clock, `skew` false: useful-skew clock repeater delays after routing, `clock_port` row / mid: clock pad at the north edge middle, `gap` 13: H-tree repeater gap, at most 14), `lattice` |
| `export` | `output_lamps` (false; the block under every output pad is a redstone lamp, lit while the output is 1), `input_lamps` (false; the same under every input pad's lever) (docs/pads.md; not part of the layout hash: the route does not change. With a key on: a covered pad without its lamp fails the export and LVS, an unpinned constant-1 output is refused, and every MCHPRS sign-off judges the lamps against their pads: metrics `lamps`, `lamp_errors`, `lamp_samples`, `lamps_toggled`) |
| `signoff` | `engine`, `parity`, `vanilla_rules`, `drc` (auto / on / off), `drc_stub_depth`, `drc_examples` (also LVS examples per rule), `lvs` (true: layout-vs-schematic on the exported schematic, docs/lvs.md), `router_check`, `contract` (two-speed / lockstep, `--signoff`, docs/signoff.md), `port_clock` (pad / tree: I/O timed against the lever or against the earliest clock arrival, docs/clock_tree.md), `period` (policy sta / fixed, `margin` (1.10), `period_rt`, `high_rt`, `hold_margin_rt`, `apply_delay_rt`, `sweep_rt`, `sweep_frac` (`--sweep-frac`)), `lockstep` (`enable`, `dump`, `settle_watch`), `burnout` (`engine` redpiler / interp: where torch turn-offs are counted, redpiler's own turn-off log over every cycle (default; falls back to interp when the backend cannot log) or the interpreted engine over the `mode` windows, docs/vanilla_compat.md section 3.3; `mode` window / full / off, `window` (200 cycles) and `hot` (true) ration the interpreted engine; `signoff.burnout: full` sets the mode; section 3.1; `repair` (2): rounds of the measured-burnout repair, glitch filters on the pins into a burning torch's cell and a new sign-off, 0 = a measured burnout fails at once; `limit` (8, 2..8): turn-offs in 30 rt that count as a burnout, 8 = vanilla; section 3.2), `burn_torches` (`FILE[@N][,...]`: lists of `sim-world --hot-out`, torches measured with other programs on the same route; they get glitch filters before the first round), `burn_period` (the longest period those filters may lead to; a torch without room keeps none and is listed), `timing_report`, `hold_pad` (false; true: after routing, slow the repeaters of the data wires that reach capture pins too early, 1 -> up to 4 rt with no block moved and within the setup slack of everything they feed, so that the clock high time comes down towards its floor while reg2reg, in2reg, clk2out and in2out stay; docs/hold_pad.md) |
| `test` | `kind` (none / settle / vectors / cpu / wishbone), `vectors`, `settle_ticks`, `max_vectors`, `programs`, `wb_program`, `wb_expect`, `cycles`, `reset_cycles`, `extra_args` |
| `diag` | sampling, dumps, checkpoints (`ckpt_save` / `ckpt_load`: the hard pass; `repair_ckpt`: the state after the sink-repair tiers, written when they end with failed sinks and loaded when the file exists), probes (`burn_cycles` "a-b,c-d": measure torch burnout over these cycles only; `burn_probe` "x,y,z;...": trace the redstone components of the cells at these route positions around their hottest windows, on the interpreted engine; `burn_compare`: run the torch-burnout run twice, on redpiler with its turn-off log and on the interpreted engine, over the same windows, and fail unless both saw the same turn-offs, metric `burn_compare`), `tree_only` (stop after the clock trees), `wall_report` (after routing: the connections forced round a macro body inside the stack, their wire, repeater delay and share of the period; docs/routing_3d.md section 5.7), `clock_only` (route only the clock nets on the placement: every other net keeps its pin claims and lays no wire), `hold_dump` (path: the hold problem of the routed design as JSON, for `route-bench`), `hold_pad_caps_only` (`signoff.hold_pad` on wires that end in capture pins alone; all three docs/hold_pad.md) (never part of a signed-off result) |
| `tools` | `python`, `gpl` |

`place.*` keys other than the old env knobs (`engine`, `seed`, `timing_weight`, `init`, ...), `signoff.period`,
`signoff.lockstep.enable/dump` and `test.*` are read by `flow` only; the other subcommands keep their
CLI flags for these. Their CLI defaults equal the config defaults (unit test
`flow::tests::clock_cli_defaults_match_config`): `--sta-margin 1.10`, `--signoff two-speed`.

### Sign-off engine and vanilla rules

`signoff.engine`:

| value | meaning | status |
|---|---|---|
| `mchprs-redpiler` | the MCHPRS fork (branch agni-torch-offs, f6a82d6, 2026-12-23; f5cd320 of agni-parity before) in legacy mode (= upstream MCHPRS), un-optimised redpiler, in process (default, today's sign-off) | built |
| `mchprs-interp` | the same fork, interpreted engine | built |
| `mchprs-fork-vanilla` | the fork in vanilla parity mode (redpiler); same as `signoff.parity: true` | built |
| `vanilla` | a vanilla Minecraft server | not yet: error |

`signoff.vanilla_rules` (default `true`, was `AGNI_VANILLA`, `0` = off) selects the vanilla rule
set (`drc::vanilla_rules()`): VAN/ANA DRC classes, `McSim::load` pastes the settled vanilla
schematic, torch burnout (VAN.BURN.2, measured on the published-period run per `signoff.burnout`) fails sign-off, and `build` also writes
`<out>.vanilla.schem`. Vanilla is the main flow; `false` is the MCHPRS-only rule set.

`signoff.parity` (default `false`, was `AGNI_VANILLA_PARITY=1`; also on with
`engine: mchprs-fork-vanilla`) puts every MCHPRS world in the fork's vanilla parity mode: torch
burnout in-world, no dust-to-dust vertical conduction, and a tick-order race check (`sim-mc` fails
on a race, metric `races`). Off gives upstream MCHPRS behaviour bit for bit.

An engine or rule set this build does not have is an error at startup, never a fallback.

### Silent-degradation guards

Errors (the run stops):
- a netlist cell type without a library definition (`CellLibrary::check_netlist`, called before
  placement and in `place-export`; `placer::cell_def_for` panics as a backstop). The case that
  motivated it: an unmapped `$mem_v2` register file became 160 1x1x1 NOT cells and `route-bench`
  reported "0 failed nets" for a CPU without a register file. The message names
  `synthesis.memories.regfile: macro`;
- an invalid env value, unknown key, `place.layers` outside 1 to 8, `target_util` outside [0, 1],
  `period.policy: fixed` without `period_rt`, an unavailable engine, `macro_pack` outside (0, 1];
- `signoff.period.in_lead_rt` with `test.kind: vectors` (that harness derives the input delay).

Warnings (logged at start and stored in `manifest.json` as `config_warnings`): net sampling
(`diag.route_first_n/route_sample/route_strata`), a wall-clock negotiation bound, router check or
DRC switched off, `route.cell_top_guard` off, `die_scale` overriding `target_util`, a checkpoint resume, `place.init` with a seed.

The hard-pass checkpoint fingerprint (`src/router/ckpt.rs`) includes `Config::layout_hash` (every
synthesis, flow, place, macros and route key), so a checkpoint never resumes under another config.

### Environment variable -> key

Every `AGNI_*` name the code read, generated from `src/config.rs` (`agni-pnr config --env-table`).
Booleans: `on1` = the old code tested `== "1"`, `off0` = `!= "0"`, `present` = set at all.

| env var | key | value |
|---|---|---|
| `AGNI_DFF` | `synthesis.dff` | fall, classic, auto, pulse |
| `AGNI_CELL_XOR` | `synthesis.cells.xor` | cmp, std |
| `AGNI_CELL_MUX` | `synthesis.cells.mux` | cmp, std |
| `AGNI_MEM_MACRO` | `synthesis.memories.regfile` | 1 -> macro, 0 -> none |
| `AGNI_LARGE_NETS` | `flow.large_nets` | integer |
| `AGNI_3D` | `place.layers` | 1 -> 2, 0 -> 1 |
| `AGNI_TARGET_UTIL` | `place.target_util` | number |
| `AGNI_MACRO_PACK` | `place.macro_pack` | number |
| `AGNI_DIE_SCALE` | `place.die_scale` | number |
| `AGNI_SPACING_X` | `place.spacing_x` | integer |
| `AGNI_SPACING_Z` | `place.spacing_z` | integer |
| `AGNI_SPACING_Z_OVERRIDE` | `place.spacing_z_override` | integer |
| `AGNI_ONLY_SPACING` | `place.only_spacing` | integer |
| `AGNI_PORT_PITCH` | `place.port_pitch` | integer |
| `AGNI_MACRO_PLACE` | `macros.placement` | tier, edge |
| `AGNI_MACRO_CACHE` | `macros.cache` | string |
| `AGNI_ROM_MUX` | `macros.rom_mux` | integer |
| `AGNI_VIA_PENALTY` | `route.via_penalty` | integer |
| `AGNI_BEND_PENALTY` | `route.bend_penalty` | integer |
| `AGNI_STRICT_HAZARD` | `route.strict_hazard` | on1 |
| `AGNI_PIN_STUB_DEPTH` | `route.pin_stub_depth` | integer |
| `AGNI_SRC_STUB_DEPTH` | `route.src_stub_depth` | integer |
| `AGNI_PIN_SUPPORT_CLAIMS` | `route.pin_support_claims` | off0 |
| `AGNI_CORRIDOR_MIN` | `route.corridor_min` | integer |
| `AGNI_CORRIDOR_OWNED` | `route.corridor_owned` | off0 |
| `AGNI_BAND` | `route.band` | off0 |
| `AGNI_VANILLA` | `signoff.vanilla_rules` | off0 |
| `AGNI_HARD_BAND` | `route.hard_band` | off0 |
| `AGNI_SINK_BOOST` | `route.sink_boost` | off0 |
| `AGNI_CELL_TOP_GUARD` | `route.cell_top_guard` | off0 |
| `AGNI_MAX_ITER` | `route.max_iter` | integer |
| `AGNI_FULL_STATE_RETRY` | `route.full_state.retry` | on1 |
| `AGNI_FULL_STATE_POPS` | `route.full_state.pops` | integer |
| `AGNI_CAP_MODE` | `route.cap.mode` | fixed, window |
| `AGNI_CAP_MULT` | `route.cap.mult` | integer |
| `AGNI_TUBE` | `route.tube.enable` | on1 |
| `AGNI_TUBE_MIN` | `route.tube.min_dist` | integer |
| `AGNI_TUBE_TILE` | `route.tube.tile` | integer |
| `AGNI_TUBE_DILATE` | `route.tube.dilate` | integer |
| `AGNI_TIMING_ROUTE` | `route.timing_route.enable` | on1 |
| `AGNI_TR_NETS` | `route.timing_route.nets` | integer |
| `AGNI_TR_ROUNDS` | `route.timing_route.rounds` | integer |
| `AGNI_TR_WINDOW` | `route.timing_route.window_pct` | integer |
| `AGNI_NEG` | `route.negotiation.large` | on1 |
| `AGNI_NEG_PROCESS_CAP` | `route.negotiation.process_cap` | integer |
| `AGNI_NEG_MAX_SECS` | `route.negotiation.max_secs` | number |
| `AGNI_NEG_NO_IMPROVE` | `route.negotiation.no_improve` | integer |
| `AGNI_NEG_VICTIM_FIRST` | `route.negotiation.victim_first` | off0 |
| `AGNI_SINK_REPAIR` | `route.repair.enable` | on1 |
| `AGNI_REPAIR_POPS` | `route.repair.pops` | integer |
| `AGNI_REPAIR_SINK_POPS` | `route.repair.sink_pops` | integer |
| `AGNI_REPAIR_TRIES` | `route.repair.tries` | integer |
| `AGNI_REPAIR_PENALTY` | `route.repair.penalty` | integer |
| `AGNI_REPAIR_FREEZE` | `route.repair.freeze` | integer |
| `AGNI_REPAIR_RIPS` | `route.repair.rips` | integer |
| `AGNI_REPAIR_PASSES` | `route.repair.passes` | integer |
| `AGNI_REPAIR_TIER` | `route.repair.tier` | integer |
| `AGNI_REPAIR_VERIFY` | `route.repair.verify` | on1 |
| `AGNI_PAR_MIN_NETS` | `route.parallel.min_nets` | integer |
| `AGNI_THREADS` | `route.parallel.threads` | integer |
| `AGNI_PAR_BATCH` | `route.parallel.batch` | integer |
| `AGNI_PAR_VERIFY` | `route.parallel.verify` | on1 |
| `AGNI_SPEC_TILES` | `route.parallel.spec_tiles` | on1 |
| `AGNI_NET_RETRY` | `route.parallel.net_retry` | on1 |
| `AGNI_CLOCK_SPINE` | `route.spine.enable` | on1 |
| `AGNI_SPINE_MIN_SINKS` | `route.spine.min_sinks` | integer |
| `AGNI_SPINE_PAD_DELAYS` | `route.spine.pad_delays` | on1 |
| `AGNI_SPINE_BALANCE` | `route.spine.balance` | on1 |
| `AGNI_SPINE_OTHERS` | `route.spine.others` | on1 |
| `AGNI_SPINE_NOPAD` | `route.spine.nopad` | present |
| `AGNI_SPINE_STUB_MAX` | `route.spine.stub_max` | integer |
| `AGNI_SPINE_Y` | `route.spine.y` | integer |
| `AGNI_SPINE_REP` | `route.spine.rep` | integer |
| `AGNI_LATTICE_LAYERS` | `route.lattice.layers` | integer |
| `AGNI_LATTICE_GAP_X` | `route.lattice.gap_x` | integer |
| `AGNI_LATTICE_GAP_Z` | `route.lattice.gap_z` | integer |
| `AGNI_DRC` | `signoff.drc` | 1 -> on, 0 -> off |
| `AGNI_DRC_STUB_DEPTH` | `signoff.drc_stub_depth` | integer |
| `AGNI_DRC_EXAMPLES` | `signoff.drc_examples` | integer |
| `AGNI_CHECK` | `signoff.router_check` | off0 |
| `AGNI_VANILLA_PARITY` | `signoff.parity` | on1 |
| `AGNI_LOCKSTEP_SETTLE` | `signoff.lockstep.settle_watch` | on1 |
| `AGNI_TIMING` | `signoff.timing_report` | integer |
| `AGNI_PROF` | `diag.prof` | on1 |
| `AGNI_FAIL_DIAG` | `diag.fail_diag` | string |
| `AGNI_DUMP_ROUTES` | `diag.dump_routes` | string |
| `AGNI_ROUTE_FIRST_N` | `diag.route_first_n` | integer |
| `AGNI_ROUTE_SAMPLE` | `diag.route_sample` | integer |
| `AGNI_ROUTE_STRATA` | `diag.route_strata` | string |
| `AGNI_CKPT_SAVE` | `diag.ckpt_save` | string |
| `AGNI_CKPT_LOAD` | `diag.ckpt_load` | string |
| `AGNI_DRC_PROBE` | `diag.drc_probe` | string |
| `AGNI_DRC_LOOP_DUMP` | `diag.drc_loop_dump` | present |
| `AGNI_STACK_AUDIT` | `diag.stack_audit` | on1 |
| `AGNI_MC_PULSE` | `diag.mc_pulse` | present |
| `AGNI_LATTICE_DIAG` | `diag.lattice_diag` | present |
| `AGNI_LATTICE_VERBOSE` | `diag.lattice_verbose` | present |
| `AGNI_LATTICE_FUZZ_TRIALS` | `diag.lattice_fuzz_trials` | integer |

Not mapped (test-only, never read by a flow): `OFF`, `RF_TIER`, `RF_POINTS` and similar knobs of
ignored tests in `src/celllib/mem_tests.rs`, and `AGNI_ROM_SWEEP`, `AGNI_ROM_SWEEP_MUX`, `AGNI_ROM_PATH` of the
ignored sweeps in `src/celllib/rom_tests.rs`. `TEMP`/`TMP` (the temp dir) are the OS's.

## 2. Run directory

`--run-dir DIR` (default `runs/<UTC yyyymmdd-hhmmss>-<command>-<pid>/`, gitignored).

`manifest.json`, written at start:
- `git_rev` (embedded at build time by `build.rs`; `+dirty` when tracked files differed),
  `binary`, `binary_hash` (FNV-1a 64 of the executable);
- `command`, `argv`, `cwd`, `started_utc`;
- `config` (fully resolved), `config_hash`, `config_non_default`, `config_sources` (files, env vars
  with their keys and values, `--set`s), `config_warnings`;
- `inputs`: FNV-1a 64 of every file named on the command line or in the config (netlist,
  positions, vectors, programs).

`metrics.json`, written at exit (normal end, `run::exit`, error or panic):
- `status` (ok / fail / error / panic), `exit_code`, `wall_s`, `peak_rss_mb` (peak working set,
  read in-process with `K32GetProcessMemoryInfo`), `git_rev`, `binary_hash`, `config_hash`;
- `qor`:

| key | from |
|---|---|
| `top`, `cells`, `nets` | netlist |
| `die`, `die_grow_steps` | `placer::effective_area` |
| `extent` | bounding box of cells and wires |
| `hard_failed` | nets left after the hard pass |
| `repair_failed_before`, `route_state_hash` | sink repair (large designs) |
| `strip_evacuated` | branches with through traffic ripped by the strip evacuation, when it ran (docs/port_strip.md) |
| `failed_nets`, `router_violations`, `wire_blocks`, `repeaters` | final route |
| `route_hash` | FNV-1a 64 of the sorted route dump (wires, repeaters, cell positions): the same content the suite's bit-identity check compares |
| `drc_hard` | DRC/ERC deck HARD count (when the deck ran) |
| `lvs`, `lvs_errors`, `lvs_s` | layout-vs-schematic verdict (PASS / FAIL), failing findings, seconds (docs/lvs.md) |
| `hold_violations` | hold sign-off |
| `reg2reg`, `raw_period`, `period`, `high` | STA and the clock used |
| `lockstep_wrong` | cycles with any pin differing |
| `burnouts` | VAN.BURN.2 measured torch burnouts (`sim-mc`: interpreted engine; the clocked sign-offs: the published-period run per `signoff.burnout`, every cycle through redpiler's turn-off log, or the windows on the interpreted engine) |
| `burnout_window` | the burnout measurement: `mode`, `engine` (redpiler = the turn-off log, interp), `windows` ([start, end) cycles), `hot_score`, `cycles_measured`, `cycles`, `period`, `torch_offs`, `max_offs_30rt`, `offs_sig` (digest of every turn-off, position and tick), `logged_rt`, `run_s` (wall time of the burnout run), `interp_rt`, `interp_s`, `compiles`, `compile_s` |
| `burn_compare` | `diag.burn_compare`: `equal`, and per engine (log, interpreted) `torch_offs`, `max_offs_30rt`, `burnouts`, `hot_torches`, `offs_sig`, `sched_ticks`, `sched_ticks_peak`; `log_run_s`, `interp_run_s` |
| `offs_sig` | `sim-world`: digest of every measured torch turn-off (position and tick); the same script on redpiler's log and with `--interp all` gives the same value |
| `sched_ticks_peak` | VAN.TICK.1: the most scheduled ticks in one redstone tick (= one game tick, docs/rule_deck.md) of the first sign-off run, or of a `sim-mc` / `sim-world` run; vanilla runs at most 65,536 per game tick, sign-off fails at that |
| `sched_ticks` | VAN.TICK.1 detail: `peak_rt` (the tick of the peak), `counted_rt`, `total` (scheduled ticks in them), `limit` |
| `burn_repair` | measured-burnout repair, when it ran: `rounds`, `filters`, `new_repeaters`, `burnouts_before` (docs/vanilla_compat.md section 3.2); `burnouts` is then the last round's measurement, and the route hashes describe the route before the filters |
| `vectors` | vectors passed (`settle`, `vectors`) |
| `shift_loops` | per shift loop shape: `layers`, `seg`, `ticks_peak` (static bound of the scheduled ticks one loop runs in a game tick), `ticks_per_advance` (docs/ram_macro.md 8.4) |
| `lamps`, `lamp_errors`, `lamp_samples`, `lamps_toggled` | pad lamps (`export.output_lamps` / `input_lamps`, docs/pads.md): lamps in the world, lamp states that differ from their pad (any fails the check), vectors or output samples at which they were judged, lamps seen both lit and dark; `lamp_errors` and `lamp_samples` add up over the sign-off runs of a command |
| `check` | PASS / FAIL |
| `seed`, `place_engine`, `positions_hash`, `gpl_s`, `signoff_argv` | `flow` |
| `gpl_sta`, `gpl_hpwl` | gpl's own placement STA period (rt) and HPWL of the placement it wrote (`flow` with `place.engine: gpl`; docs/gpl.md section 6 for how well the period predicts the routed one) |
| `error`, `panic` | on failure |

## 3. Flow

```sh
agni-pnr flow --config farm/designs/pico_soc.yaml --set place.seed=2 --run-dir tmp/r/psoc_s2
```

1. Placement: `place.init` if set; else `place.engine: gpl` runs `place-export` in process and
   `python tools/gpl/gpl.py --seed S [--timing-w W] [--wall-w place.wall_weight] [--starts place.starts] [--restarts place.restarts] [gpl_args]` (`problem.json`, `positions.json`,
   `gpl.log` in the run dir); `anneal` / `rows` place inside the sign-off command.
2. Sign-off: the subcommand `test.kind` names, with flags built from the config
   (`flow --dry-run` prints them): `none` -> `route-bench`, `settle` -> `sim-mc`, `vectors` ->
   `sim-mc-lockstep`, `cpu` -> `sim-cpu-mc --compare-gate-level --lockstep N`, `wishbone` ->
   `sim-cpu-mc --wb-program`.
3. `TEMP`/`TMP` point at the run dir (schematics, macro timing cache unless `macros.cache`), as
   `examples/rom/flow.sh` did, so parallel runs never share a schematic file.

## 4. Farm

```sh
agni-pnr farm farm/suite.yaml                     # 7-design suite, exact route hashes
agni-pnr farm farm/full.yaml                      # suite + 5 large designs x seeds 1-3
agni-pnr farm farm/full.yaml --only pico --bin tmp/x/agni-x.exe
agni-pnr farm farm/full.yaml --collect-only       # re-read run dirs, table + diff only
agni-pnr farm farm/full.yaml --update-baseline    # store this run as the baseline
```

Run it from the repository root (design paths are relative to it). The farm itself is light and
is not queued; each job is `bash tmp/heavy.sh <bin> flow --config D [--config C...] --set ...
--run-dir OUT/<design>/<config>/s<seed>` with `HEAVY_PEAK_GB` = the design's `peak_gb`.
`--jobs` (8) bounds how many wait in the queue at once; heavy.sh decides what runs.

Matrix file:

```yaml
baseline: farm/baselines/full.json
seeds: [1, 2, 3]                 # gpl designs only; anneal / place.init designs run once
configs:                         # default: one config named "default"
  - {name: default}
  - {name: tw8, sets: [place.timing_weight=8]}
envelope: {period_pct: 5, wire_blocks_pct: 5, repeaters_pct: 5, wall_pct: 50, rss_pct: 25,
           wall_min_s: 10, rss_min_mb: 64, exact: false}   # these are the defaults
designs:
  - {name: pico_soc, config: farm/designs/pico_soc.yaml, peak_gb: 2}
  - {name: serv, config: farm/designs/serv.yaml, peak_gb: 1.2, seeds: [1], sets: [...]}
heavy: /c/Users/ashvi/agni-pnr/tmp/heavy.sh   # default
bash: C:/Program Files/Git/bin/bash.exe      # default (not WSL's bash)
```

Output: `OUT/results.json` (one row per run: metrics flattened), the table, and the diff.

**The cross-commit oracle is a QoR envelope, not bit-identical routes** (arch_review 6.8), because
a gpl seed is a sample, not a reference: until 2026-12-10 GPU gpl did not repeat at a fixed seed; it does now
(`--deterministic 1`, docs/gpl.md section 3.4), on one machine and torch build, but any change to gpl still moves
every placement. Per (design, config):
- `check` may not go from all-PASS to any FAIL;
- `failed_nets`, `drc_hard`, `router_violations`, `hold_violations`, `lockstep_wrong`, `burnouts`, `lamp_errors`
  may not go from 0 to non-zero;
- the median over seeds of `period`, `wire_blocks`, `repeaters`, `wall_s`, `peak_rss_mb` must be at
  most the baseline's worst seed x (1 + tolerance); wall time and RSS may also always grow by
  `wall_min_s` / `rss_min_mb` (sub-second suite jobs are noise);
- route hashes are reported (`routes identical` / `routes changed`); with `exact: true` (the suite,
  and refactors run on saved placements) a change is a regression.

Corpus: the 7-design suite and pico_soc / pico_soc_rf are tracked. picorv32 + register-file macro,
SERV and SHA-256 netlists are not; the design files read them from
`C:/Users/ashvi/agni-pnr/tmp/corpus/` (copied from `tmp/rfm/` and the design2 branch).
