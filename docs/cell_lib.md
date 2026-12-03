# Cell library improvements: comparator XOR, pulsed-latch flops

Branch `cell-lib` (rebased on master f5195c1). Two library changes, each measured end to end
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


## 2. Pulsed-latch registers (`AGNI_DFF=pulse`, experimental, off by default)

### The cells (`src/celllib/seq.rs`)

- **Latch lane:** D wire -> 2 pad repeaters -> S repeater -> Q. S is locked by an L repeater
  facing its side. Lock line = NOT C (torch) OR C delayed by one repeater (`PULSE_REP_DELAY` = 3
  ticks). S is open for 2 rt starting 2 rt after the C rise. The C fall makes no second pulse.
- **One pulse generator per flop**, inside the cell. Footprint: `$_DFF_P_` 5x5 (Q at z=4, c2q 3 rt),
  `$_DFFE_PP_` 9x5. The enable drives the latch's own lock through a wall torch (E lane at x=8).
  Compare: the fall flop is 5x9 / 9x9.
- **Hold padding in the cell:** each D/E lane has 2 pad repeaters, base delay 1. After routing,
  `sim::hold::pad_pulse` raises them by 0..6 rt per pin (`RoutingResult.cell_pad`,
  `celllib::seq::pad_delays`). The exporter writes the delays (`export::apply_cell_pads`). Each
  padded rt adds 1 rt of setup and removes 1 rt of hold. STA and hold both read the pad
  (`sim::hold::pad_of`).
- **Timing model:**
  - D: setup 2, hold 2.
  - E: setup 3, hold 2. E acts through its torch.
  - c2q: 3.
  - The rule is correct iff `S delay <= pulse <= S delay + h`, with at least 1 rt of logic between
    latches.
- **STA / hold** (`sim/clocked.rs`, `sim/hold.rs`):
  - Pulsed latches launch and capture on the rise. Macros keep launching on the fall, so there
    is a second STA pass for macro-launched paths (`reg2reg_mac`, `settle_mac`).
  - The period floor includes `2 * PULSE_MIN_HALF`.
  - Hold is analysed per capture pin, minus its pad. It is a hard check at sign-off, unchanged.

### MCHPRS proof (all pass; `cargo test --release -- pulse_ --nocapture`)

| test | what | result |
|---|---|---|
| `gate_dff_pulse`, `gate_dffe_pulse` | random D/E vs gate model, every input at strengths {1, 2, 8, 15} | pass |
| `pulse_pins` | pin strength needed / given | D 1, C 3, E 1; Q drives 15 |
| `pulse_capture_window` | D change at offset o from C rise, captured? | D: captured for o <= 0, not for o >= +1 (both edges) -> setup 2 / hold 2 keep 2 / 1 rt margin. E: captured for o <= -2 (rise) / -1 (fall), not for o >= 0 -> setup 3 |
| | c2q | 3 rt = `delay_ticks` |
| `pulse_chain_hold_rule` | latch -> h rt logic -> latch, sweep h and clock skew | every case with model slack >= 0 is correct in MCHPRS (asserted); printed list of correct-at-negative-slack cases is empty, i.e. the model is exact on this sweep |
| `pulse_min_widths` | random D, C high / low widths | works from high 2 rt, low 3 rt; `PULSE_MIN_HALF` = 6 kept as margin |

Vanilla:
- Torch burnout: each flop torch toggles twice per clock period (2 turn-offs per >= 12 rt).
  Vanilla allows 8 in 30 rt, so there is no risk at any legal period.
- Same-tick races: the pulse is 2 rt wide and the hold analysis demands `PAD_TARGET` = 2 rt
  of slack, so no capture depends on MCHPRS tick priority.
- The pad repeaters are ordinary repeaters with a delay state.

### End-to-end results (binary `tmp/cl/agni-pl1.exe` = this branch rebased on master f5195c1)

| design | flops | die | period | hold | lockstep / CHECK |
|---|---|---|---|---|---|
| 7-design suite | pulse | counter4 807 -> 754 wire, shift8 748 -> 737; rest have no flops (same routes as master) | — | 0 violations (worst flop slack 4 / 2 rt, no pads needed) | **all 7 pass gate level + MCHPRS, 0 HARD** |
| SERV s1 | default (= fall, large design) | 1520x1520 | 579 | 0 viol | 0 of 3870 differ, PASS |
| SERV s1 | fall | 1520x1520 | 574 | 0 viol | PASS |
| SERV s1 | **pulse** | 1520x1520 | (483 by STA) | **2696 pairs / 334 of 1336 flops violate, worst -28 after padding**; PAD padded 1279 pins, 802 needed > 6 rt | **FAIL** (diverges at cycle 1) |
| picorv32+macro s1 | fall (default) | 1648x1312 | 665 | 0 viol | PASS |
| picorv32+macro s1 | **pulse** | 1648x1296 | (557 by STA) | **441 pairs / 24 capture cells violate, worst -56 (into the RF macro WE)**; 63 flop pins need > 6 rt, 48 macro pins cannot be padded | **FAIL** (RF contents at cycle 16) |

Routing is clean on every run: 0 failed nets, 0 HARD, 0 router violations.

### Why it fails at scale: clock skew, not the cell

The clock tree on these dies has arrival times of 3..256 rt (SERV) and 3..230 rt (picorv32).
- The **fall flop** launches half a period after the capture edge, so its hold margin is the
  clock high time. That is why large designs already switch to it (`LARGE_DESIGN_NETS`).
- A **pulsed latch** launches and captures on the same edge. Hold slack is
  `c2q + path - skew - 2`. Every pair whose capture clock arrives more than about path + 1 rt
  after its launch clock violates.
- On SERV, 7,412 pairs violate before padding. Most need 7-40 rt, more than 2 in-cell
  repeaters (6 rt) can add.
- The period gain the STA shows (SERV 574 -> 483, picorv32 665 -> 557) is real only once hold
  is met.

### Options (design fork; nothing changed by default)

1. **Low-skew clock first (recommended).** Balance clock arrivals with a skew-bounded tree
   (H-tree or matched-delay spine) so `max |skew|` between connected flops is under about 3 rt.
   Pulsed latches then need almost no padding, as the suite shows. The tree costs repeaters
   and area, and it belongs to the clock-signoff / router owners. Pulsed latches are only worth
   it on top of that tree.
2. **Router min-delay padding.** Detour or add repeaters on hold-critical nets after routing,
   driven by `pad_pulse`'s per-pin deficit. Small for 7-40 rt deficits, but it touches the
   router and repair (another agent's area), and it adds the delay to setup on the same paths.
3. **Deeper in-cell pad** (4 repeaters: 0..14 rt, +2 blocks of cell length). Cheap and local,
   but it still leaves the 20-40 rt tail on SERV and the macro pins.
4. **Hybrid:** pulsed latches only in small, low-skew designs (the suite) or in clock regions
   with a local tree; fall flops elsewhere. Low value: small designs are not period-bound by
   the flop.

Recommendation: keep `AGNI_DFF=pulse` as an opt-in experiment. Do not use it on large designs
until there is a low-skew clock tree (option 1), then re-measure (option 2 as the fallback for the
residue). The cells, timing model, padding hook and hold sign-off are in place and proven in
MCHPRS; the sign-off catches the failure (hold is never waived), so the flag cannot silently
produce a broken build.

