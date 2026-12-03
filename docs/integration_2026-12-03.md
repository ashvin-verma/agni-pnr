# Integration of 2026-12-03: seven branches, then the comparator XOR default

Branch `integrate` from master a5cfbe8. Seven `--no-ff` merges in this order, then one commit
that makes the comparator XOR the default cell, then the new suite baseline.

| step | commit | branch / change |
|---|---|---|
| 1 | e1d94ac | run-layer: typed config, manifest/metrics, `flow`, `farm` (clean merge) |
| 2 | b5ca81e | clock-signoff: two-speed sign-off contract, margin 1.10, gpl timing weight 8 |
| 3 | 6bd4f53 | router-short: no wire on a cell block, route-only stacking audit, sa4 skew |
| 4 | d81803e | rom-2d: column-muxed 2-D ROM |
| 5 | ca381d2 | cell-lib: cmp support stone, PIN.2, pulsed latches (opt-in) |
| 6 | 6c04a1f | macro-placer: gpl `--macro-place sa` (opt-in) |
| 7 | 49b409b | mchprs-fork: MCHPRS fork c682eec, vanilla parity mode |
| 8 | 77d96ec | comparator XOR default (`synthesis.cells.xor: cmp`) |
| 9 | b3a889b | farm suite baseline with the cmp default |

## Conflicts and how they were resolved

- **clock-signoff x run-layer** (`clocked_cmds.rs`, `vec_lockstep.rs`): clock-signoff's run structure
  (`clock_plan`, `drive_runs`, `with_port!`) with run-layer's metrics moved into it: `lockstep_wrong`
  (in `lockstep_verdict` / `run_once`), a new `state_wrong` (at-speed state reads, in `state_verdict`),
  `clock_metrics` with the published period, `signoff_runs`, `check`, `run::exit`. Period sweeps restore
  the sign-off metrics afterwards (`run::metric_restore`) and record a `sweep` metric, so evidence runs
  never change the verdict's numbers. The farm treats `state_wrong` like `lockstep_wrong` (0 may not grow).
- **rom-2d x run-layer** (`rom.rs`): rom-2d's `timing(.., mux)` with run-layer's `macros.cache`.
  `run.sh` keeps both new cases (pico_soc1k, the pico_sa unit test).
- **cell-lib x run-layer / clock-signoff** (`celllib/mod.rs`, `clocked_cmds.rs`, `vec_lockstep.rs`):
  `synthesis.dff` gains `pulse`. Two semantic joins, no change without pulsed latches:
  `clock_plan` and sim-mc-clocked's every-net bound use `StaReport::settle_l()` (= settle + launch
  without pulse), and the at-speed `StatePlan` window uses launch 0 for pulsed-latch flops (macros keep
  the fall launch), as `StaReport::flop_launch` does.
- **macro-placer x run-layer** (`placer/mod.rs`): kept `place.macro_pack`, dropped the direct env read.
- **mchprs-fork x master's VAN.BURN.2** (`sim/mc.rs` `tick`): the fork replaces the hand-written tick
  loop with `mchprs_redstone::tick_world`, but the torch burnout monitor and the rt clock lived in that
  loop. Kept both: lit torches whose scheduled tick is due are collected before `tick_world`; the ones
  unlit afterwards are recorded as turn-offs. `sim-mc` checks VAN.BURN.2, then parity races.
- `tools/gpl/__pycache__` (modified on four branches, added on macro-placer) stays untracked.

## Environment variables -> config keys added by the merges

| env var | key | default |
|---|---|---|
| (`--signoff`) | `signoff.contract` (two-speed / lockstep) | two-speed |
| (`--sweep-frac`) | `signoff.period.sweep_frac` | [] |
| (`--sta-margin`) | `signoff.period.margin` | 1.10 (was 1.25) |
| `AGNI_CELL_TOP_GUARD` | `route.cell_top_guard` (false is a config warning) | true |
| `AGNI_STACK_AUDIT` | `diag.stack_audit` | false |
| `AGNI_ROM_MUX` | `macros.rom_mux` | auto |
| `AGNI_DFF=pulse` | `synthesis.dff: pulse` | auto |
| `AGNI_MACRO_PACK` | `place.macro_pack` (run-layer's key, now the only reader) | 0.5 |
| (gpl `--macro-place`) | `place.macro_place` (push / sa) | push |
| `AGNI_VANILLA_PARITY` | `signoff.parity`; also on with `signoff.engine: mchprs-fork-vanilla` | false |
| `AGNI_CELL_XOR` | `synthesis.cells.xor` | **cmp** (was std) |

`signoff.engine: mchprs-fork-vanilla` is now a real engine (redpiler with parity on). `grep -rn
'env::var' src` lists only `config.rs` (the table) and ignored tests (`mem_tests.rs`, `rom_tests.rs`).
Tests: the CLI clock defaults equal the config defaults; every env-table row is in docs/config.md.

## Results

Binaries: `tmp/int/agni-int-pre.exe` (49b409b) and `tmp/int/agni-int-cmp.exe` (the cmp commit's tree).
Logs and run directories under `C:/Users/ashvi/agni-pnr/tmp/int/`. Period = published (at-speed) period;
"every-pin" = the slower structural run of the two-speed contract. Wall = metrics.json `wall_s`
(flow runs) or `time` (others).

| run | cmp | result | period (every-pin) | raw STA | route state hash | die | wall | peak | log |
|---|---|---|---|---|---|---|---|---|---|
| cargo test --release | before | 154 passed, 0 failed, 15 ignored | | | | | 2m16 | | test_pre.log |
| cargo test --release | after | 154 passed, 0 failed, 15 ignored | | | | | 2m31 | | test_cmp.log |
| run_suite.sh (7 designs) | before | 7/7 gate level, 7/7 MCHPRS | | | | | 23 s | | suite_pre.log |
| run_suite.sh (7 designs) | after | 7/7 gate level, 7/7 MCHPRS | | | | | 11 s | | suite_cmp.log |
| farm suite.yaml | before | 7 PASS, routes identical to baseline (exact) | | | | | 62 s | | farm_suite_pre.log |
| farm suite.yaml | after | 7 PASS; 6 routes changed (shift8 has no XOR), all fewer wires; re-baselined | | | | | 53 s | | farm_suite_cmp.log |
| picorv32+macro p11 (saved placement) | before | full bar, CHECK PASS | 489 (627) | 444 | 44773f82a1e61be7 (= router-short) | 1648x1312 | 261 s | 769 MB | p11_pre.log, p11_pre/ |
| picorv32+macro p11 (saved placement) | after | full bar, CHECK PASS | 474 (607) | 430 | 6c0f20dd73808367 | 1648x1120 | 307 s | 721 MB | p11_cmp.log, p11_cmp/ |
| pico_soc s11 (gpl, full flow) | after | full bar, 1506/1506 vectors, CHECK PASS | 483 (670) | 439 | 92c7dca19dcef4d7 | 2016x2016 | 546 s | 1482 MB | psoc11_cmp.log, psoc11_cmp/ |
| pico_tdma8n_rf s1 (gpl, full flow, regfile macros) | after | full bar, 7870/7870 vectors, 16,531 cells, CHECK PASS | 546 (737) | 496 | bd58416cda5f236c | 2400x2400 | 1524 s | 2539 MB | tdma8n_s1_cmp.log, tdma8n_s1_cmp/ |

Full bar = 0 failed nets, 0 HARD DRC, 0 router violations, 0 hold violations, at-speed state and
ports clean, every-pin lockstep clean (register-file contents too), CHECK PASS.

For comparison (earlier binaries, old contract: margin 1.25, every pin at one period): pico_soc s11 793-815 rt,
pico_tdma8n_rf s1 860 rt (CLAUDE.md). The new numbers combine the two-speed contract, margin 1.10, gpl
timing weight 8 and the comparator XOR, so they are not a cmp-only delta; p11 on one saved placement is
(489 -> 474 rt, every-pin 627 -> 607).

Suite wire blocks with the cmp XOR (baseline -> now): xor 45 -> 33, counter4 807 -> 667,
adder4 1222 -> 897, sevenseg 2751 -> 2603, alu4 2977 -> 2924, mult4 4624 -> 3752, shift8 748 (same).

## Open

- `farm/baselines/smoke.json` (counter4, shift8, romseq) was not re-baselined: it predates the cmp
  default and will report changed routes for the designs with an XOR.
- VAN.BURN.2 is measured only on the interpreted engine; redpiler sign-off runs (all above) print
  `UNVERIFIED`, as before the merge.
- The p11 saved placement was made for the classic-XOR die (1648x1312); with the cmp default the die
  is 1648x1120 and the positions are legalized into it.
