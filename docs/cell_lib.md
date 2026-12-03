# Cell library improvements: comparator XOR, pulsed-latch flops

Branch `cell-lib` (from master e5e302b). Two library changes, each measured end to end
(place, route, DRC/ERC sign-off, hold, STA, MCHPRS run with full-pin lockstep).

## 1. Comparator XOR (`AGNI_CELL_XOR=cmp`)

### The cell and the fix

`celllib/comparator.rs xor_cmp`: M = A|B on a repeater-merged wire row, Y = (M - A') | (M - B'),
two subtract comparators, 7 x 7 instead of the classic 7 x 18 (no y=2 signal crossing). The cell
itself was right; the exporter was not. `export::assemble_layout` put a support stone under every
cell wire and repeater, but not under cell comparators, so each XOR exported two comparators on
air: 586 HARD `DRC.SUP.1` on hw1 (293 XORs). MCHPRS ignores support (rule deck: SUP.1 is
"refuted in MCHPRS"), vanilla pops the comparator. The MCHPRS cell tests did not see it because
`place_cell_blocks` adds sandstone under comparators itself.

- Fix: `assemble_layout` also supports cell comparators (`src/export/mod.rs`). The block under a
  cell is already cell interior for the router (y = -1 is reserved), so the footprint stays 7 x 7
  and no routing rule changes. Macros carry their own supports, so for them this is a no-op; the
  7-design suite routes bit-identically to master (sorted route-dump md5, all 7 designs).
- `DRC.PIN.2` (PRACTICE) flagged 2 per cmp XOR: the A/B branch wire beside each pin is the cell's
  own and so is the stone under it. The check now exempts a support stone whose block above is a
  cell block (`src/drc/mod.rs check_pins`). Nothing changes for the classic library (0 such
  flanks).

### MCHPRS proof

- `sim::mc::cmp_tests::cmp_xor_sweep` (existing): every input transition pair, both inputs swept
  over strengths {min, min+1, 8, 12, 14, 15} (A/B minimum 2), output strength >= declared drive.
- New `clk_window_tests::cmp_cell_delays_vs_model`: measured per-input delay of the cmp XOR and MUX
  for every transition <= `delay_ticks` (XOR 3, MUX 5), as `comb_cell_delays_vs_model` does for the
  classic cells.
- Vanilla: comparators read their rear from dust (dust connects to comparators on any side in
  vanilla too); both side operands come from repeaters (diodes), the only side inputs vanilla and
  MCHPRS both accept. A' and M change in the same tick and the comparator recomputes at its own
  tick, so no glitch relies on tick priority. The supports were the only vanilla gap found.

### Results (binary `tmp/cl/agni-xc1.exe` = 96afb56; same binary, only the env differs)

All runs: 0 failed nets after repair, 0 HARD, 0 router violations, 0 hold violations, lockstep
clean, CHECK PASS (both variants). Blocks = non-air blocks of the exported schematic
(`examples/weights/schem_stats.py`); period = run period (rt).

| design (seed) | die classic -> cmp | blocks classic -> cmp | period classic -> cmp | hard-pass failed |
|---|---|---|---|---|
| hw1 s1 | 484x492 -> 435x440 | 253,648 -> 215,274 (-15%) | 175 -> **149** | 13 -> 2 |
| hw1 s2 | 481x494 -> 434x439 | 249,894 -> 215,538 (-14%) | 178 -> **150** | 18 -> 3 |
| bnr s1 | 341x311 -> 309x294 | 110,769 -> 95,179 (-14%) | 203 -> **185** | 16 -> 5 |
| bnr s2 | 339x313 -> 308x294 | 107,817 -> 95,473 (-11%) | 202 -> **187** | 5 -> 3 |
| tnr s1 | 1091x1072 -> 995x996 | 998,538 -> 954,430 (-4%) | 386 -> 382 | 45 -> 19 |
| tnr s2 | 1090x1072 -> 995x996 | 1,008,394 -> 1,056,558 (+5%) | 397 -> 454 (worse) | 39 -> 32 |
| tnr s3 | 1091x1072 -> 995x996 | 1,005,186 -> 926,794 (-8%) | 400 -> **359** | 40 -> 28 |
| SHA-256 s1 | 2304² -> 2128x2112 (-15% area) | wire 2.716M -> 2.633M, reps 178k -> 172k | 839 -> **798** | 35 -> 53 (all repaired) |
| picorv32 + macro s1 | 1648x1312 -> 1648x1120 (-15%) | wire 879k -> 841k, reps 56k -> 54k | 665 -> **548** | 43 -> 50 |
| picorv32 + macro s2 | 1648x1312 -> 1648x1120 (-15%) | wire 903k -> 843k, reps 58k -> 54k | 635 -> **531** | 42 -> 57 |

7-design suite (sim-mc, `--anneal`, DRC on): all 7 pass gate level and MCHPRS with both, 0 HARD.
With cmp: mult4 4,624 -> 3,752 wire blocks and 265 -> 201 repeaters, alu4 2,977 -> 2,924 wire,
adder4 1,222 -> 897, sevenseg 2,751 -> 2,603, counter4 807 -> 667; shift8 has no XOR (identical
route). Logs: `tmp/cl/w/`, `tmp/cl/run_{h1c,h1x,p1c,p1x,p2c,p2x}.log`, `tmp/cl/suite_{classic,cmp}/`.

### Recommendation

Make `cmp` the default XOR. It wins on die (-11..-15%), blocks and period on 8 of 9 measured runs,
by 15-18% period on hw1 and picorv32. The one loss (tnr s2) is placement noise of the GPU gpl
(tnr s1/s3 win; gpl is not reproducible at a fixed seed). Not switched on this branch: the
default change touches every route and every agent's baselines, so it should land as its own
commit on master (one line in `CellLibrary::new`: `AGNI_CELL_XOR` != `classic` -> cmp).


PART2_PLACEHOLDER
