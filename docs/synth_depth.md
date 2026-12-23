# Depth-aware synthesis (`SYNTH=depth`, `examples/synth/depth.abc`)

Status: opt-in (`SYNTH=depth`), nothing uses it by default. Proposal in section 9. Branch `synth-depth`,
2026-12-17 to 2026-12-23.

Today's netlists are deep because of the mapping script, not because of the designs: Yosys' default
abc script rewrites for size and turns every carry into a ripple chain (picorv32: 34 levels going
in, 66 coming out). The recipe is the same script without that pass, on a gate library with this
project's delays, and one abc run for the whole design. The logic is proven equivalent and the
flops, ports and memories are the same cells.

| design | cells | static depth (rt) | 2D period by seed, today -> depth: median | 4 layers period by seed, today -> depth: median |
|---|---|---|---|---|
| picorv32+macro | 5589 -> 5675 (+2%) | 264 -> 86 | 405 / 431 / 403 -> 402 / 380 / 455: **405 -> 402** (0.99x) | 364 / 361 / 382 -> 250 / 261 / 268: **364 -> 261** (0.72x) |
| pico_soc_rf | 5673 -> 5717 (+1%) | 264 -> 83 | 384 / 349 / 347 -> 280 / 321 / 301: **349 -> 301** (0.86x) | 326 / 355 -> 296 / 277: **340 -> 286** (0.84x) |
| pico_tdma8n_rf | 16531 -> 16864 (+2%) | 264 -> 83 | 547 -> 487: **547 -> 487** (0.89x) | not run |
| SERV | 5343 -> 3700 (-31%) | 108 -> 84 | 315 / 403 / 336 -> 326 / 322 / 295: **336 -> 322** (0.96x) | 215 / 223 -> 207 / 184: **219 -> 196** (0.89x) |
| SHA-256 | 12868 -> 11939 (-7%) | 309 -> 203 | 602 -> 647: **602 -> 647** (1.07x) | 477 / 439 -> 384 / 403: **458 -> 394** (0.86x) |

(period in rt; every run counted here meets the full bar. Section 7.)

- **CPUs and SERV gain at 4 layers**: 0.72x (picorv32+macro), 0.84x (pico_soc_rf), 0.89x (SERV), on every
  seed run. In 2D pico_soc_rf gains (0.86x), SERV little and picorv32+macro nothing: there wires across
  the die set the period, not gates.
- **SHA-256** is faster at 4 layers (0.86x) and slower in 2D (1.07x, one seed), and its torches switch
  more: it stays one turn-off short of burning out, as today, and one of three runs needed a repair.
- **tpu16 and pico_lm_rf** (screens only) gain nothing and 4%, which is about the noise.
- **Torch turn-offs** fall 4 to 20% on the CPU designs and SERV and rise 8 to 19% on SHA-256 (7.1).
- **gpl's input arrival** (a constant 115 rt) is wrong by 40 to 150 rt. 0 shortens the placement period
  at 4 layers by 3 to 12% on four of seven designs and hurts none; in 2D no one value fits (8.3).
- **Proposed** (section 9): the recipe for picorv32+macro, pico_soc_rf and SERV at 4 layers, as new farm
  files beside today's; input arrival 0 on stacks of 3 or more layers. The p11 reference stays on
  today's netlist. No baseline or saved placement moves.

## 1. Why today's netlists are deep

Every reference design is mapped by `abc -g AND,NAND,OR,NOR,XOR,MUX` after
`synth -run begin:fine; techmap; opt; dfflegalize`. Three things in that one line cost depth, and
the third also costs cells. None of them is the carry architecture.

### 1.1 `dc2` turns every carry tree into a ripple chain

Yosys' `techmap` already builds a parallel-prefix carry: `$alu` -> `$lcu` -> `_90_lcu_brent_kung`
(`+/techmap.v`). picorv32 before abc has 34 topological levels (`ltp -noff`). After abc it has 66.

The script Yosys gives abc for `-g` is

    strash; &get -n; &fraig -x; &put; scorr; dc2; dretime; strash; &get -n; &dch -f; &nf; &put

`dc2` rewrites the AIG for size with level updates off (`dc2 -h`: "-l toggle updating level
[default = no]"). The smallest form of a carry is a ripple chain, so that is what comes out, whatever
went in:

| block alone, flops both sides | recipe | carry asked for | levels | gates + 2 rt/hop | cells |
|---|---|---|---|---|---|
| 32-bit adder | area (today) | Brent-Kung | 62 | 190 | 227 |
| 32-bit adder | area (today) | Kogge-Stone | 46 | 156 | 301 |
| 32-bit adder | area (today) | Sklansky | 59 | 184 | 235 |
| 32-bit adder | depth | Brent-Kung | 18 | 58 | 291 |
| 32-bit adder | depth | Kogge-Stone | 11 | 37 | 530 |
| 32-bit adder | depth | Sklansky | 12 | 40 | 351 |
| 64-bit incrementer | area (today) | Brent-Kung | 63 | 253 | 190 |
| 64-bit incrementer | depth | Brent-Kung | 11 | 35 | 270 |

So `techmap -map +/choices/kogge-stone.v` (or han-carlson, sklansky) changes nothing while `dc2` is
in the script: the first lever of the brief has no effect on its own.

### 1.2 With enable flops, Yosys maps every clock-enable domain in its own abc run

`abc` sorts the selected cells into (clock, enable) domains and starts one abc process per domain
("Summary of detected clock domains" in the log). This Yosys (0.70+360) does so without `-dff`; the
flops themselves are not passed to abc. A design legalised to `$_DFF_P_` only is one domain. SERV
and SHA-256 keep their enable flops (`$_DFFE_PP_`):

| design | abc runs | largest run (cells) |
|---|---|---|
| picorv32+macro, pico_soc_rf | 1 | all |
| pico_tdma8n_rf | 2 | 19217 of 19303 |
| SHA-256 | 24 | 3146 |
| SERV | 598 | 2322, then 116, 77, 66 ... |

Each run is mapped to its own best delay and never sees a whole path; logic shared by two domains
cannot be shared across the cut. On SERV that costs 1163 cells (5343 -> 4180 with the same area
script in one run). Leaving the flops out of abc's selection (`abc ... t:$_DFF* %n`) leaves no
domains and one run.

### 1.3 The `-g` library is unit delay with areas that are not ours

Yosys writes `stdcells.genlib` for `-g`: every gate delay 1, areas NOT 2, AND/NAND/OR/NOR 4, XOR 5,
MUX 4. The redstone library (docs/cell_lib.md) is AND / NOR 2 rt, NAND / OR / NOT 1 rt, XOR 3 rt,
MUX 4 rt, and a MUX (9x14) is three times a NAND (3x4). `examples/synth/agni.genlib` has the same gate
names with the library's numbers, so Yosys reads the result back unchanged:

    delay = delay_ticks + 2 rt   (a hop of wire per gate; routed hops are 2.2-2.5 rt)
    area  = (width + 8) x 22     (padded mass: x spacing 8, row pitch 22)

`tools/synth/genlib.py` writes the file; the test `celllib::genlib_tests::genlib_matches_library`
fails if the cell library and the file drift apart. The size of the hop matters little (1 to 4 rt
give the same depth within 3%, section 5). The library alone, with `dc2` left in, gives 201 rt on
picorv32 instead of 264; the script alone on Yosys' library gives 110 against 86 with both.

## 2. The recipe

    techmap; opt; dfflegalize ...                       # as before
    abc -g AND,NAND,OR,NOR,XOR,MUX -script ../synth/depth.abc [t:$_DFF* %n]

`examples/synth/depth.abc`:

    read_library ../synth/agni.genlib
    strash; &get -n; &fraig -x; &put; scorr; strash; &get -n; &dch -f; &nf; &put

That is Yosys' own script without `dc2` (and without `dretime`, which did nothing: the network abc
gets is combinational). Structural choices (`&dch`) and the mapper's area recovery (`&nf`) stay.
The selection `t:$_DFF* %n` is for netlists with enable flops (1.2); on plain-flop designs it only
reorders abc's inputs.

Nothing sequential changes. The flops, their reset values, the ports and the memories are the same
cells as before; abc gets combinational logic only (its `scorr` reports "The network is
combinational"). No retiming.

How to select it:

| design | today | depth |
|---|---|---|
| `examples/rom/run.sh <design>` (pico_soc, pico_tdma8n, ...) | `RF=1 sh run.sh pico_soc` | `SYNTH=depth RF=1 sh run.sh pico_soc` -> `<design>_rf_depth_synth.json` |
| `examples/tpu/run.sh <design>` (tpu16, tpu8) | `sh run.sh tpu16` | `SYNTH=depth sh run.sh tpu16` -> `tpu16_depth_synth.json` |
| `examples/llm/run.sh` (pico_lm, lmdisp) | `sh run.sh` | `SYNTH=depth sh run.sh` -> `pico_lm_rf_depth_synth.json` |
| picorv32+macro | `examples/picorv32/synth_macro.ys` | `synth_macro_depth.ys` |
| SERV | `examples/serv/synth_dffe.ys` | `synth_dffe_depth.ys` |
| SHA-256 | `examples/sha256/synth_dffe.ys` | `synth_dffe_depth.ys` |
| any of the first five, for experiments | `python tools/synth/synth.py DESIGN OUT --recipe area` | `python tools/synth/synth.py DESIGN OUT` |

`SYNTH=depth` writes its netlist next to today's under another name (`*_depth_synth.json`), so the
committed netlists, the farm files that name them and every baseline stay as they are; a run takes
the new netlist with `--set design.netlist=<file>`. `examples/synth/area.abc` is Yosys' default
script written out, for comparisons on one library. The flow reads the netlist as before
(`design.netlist`); there is no new config key and no change in the Rust flow.

Tools (`tools/synth/`): `synth.py` (one design, one recipe, every experiment axis of this note),
`depth.py` (static depth of a netlist: levels, gate delay, gate delay + a hop per level, the deepest
endpoints by register name), `genlib.py`, `verify.sh` (testbench vectors against the RTL's),
`equiv.sh` (formal equivalence of two netlists of one design), `runs_table.py` (the tables below).

## 3. Static depth

Worst path of the netlist alone (`python tools/synth/depth.py NETLIST --io`): topological levels, gate
delay (sum of `delay_ticks`), and gate delay + 2 rt per level, which is what the path costs when every
hop is a short routed wire. Classes: input port to register / register to register / into an output
port. Padded mass = sum of (width + 8) x 22, the area the placer has to find. The last column counts
the register and port endpoints whose worst path is within 10% / 25% of the design's worst.

| design | synthesis | cells | padded mass | levels | gate delay (rt) | gates + 2 rt/level | in2reg / reg2reg / out | endpoints within 10% / 25% |
|---|---|---|---|---|---|---|---|---|
| picorv32+macro | today (reference netlist) | 5589 | 1.43M | 66 | 132 | **264** | 206 / 264 / 16 | 14 / 39 |
| picorv32+macro | depth | 5675 (1.02x) | 1.49M (1.04x) | 28 | 44 | **86** (0.33x) | 78 / 86 / 15 | 34 / 77 |
| pico_soc_rf | today | 5673 | 1.45M | 66 | 132 | **264** | 206 / 264 / 0 | 14 / 41 |
| pico_soc_rf | depth | 5717 (1.01x) | 1.50M (1.03x) | 26 | 43 | **83** (0.31x) | 78 / 83 / 0 | 40 / 79 |
| pico_tdma8n_rf (MNIST chip) | today | 16531 | 4.40M | 66 | 132 | **264** | 204 / 264 / 0 | 14 / 40 |
| pico_tdma8n_rf (MNIST chip) | depth | 16864 (1.02x) | 4.54M (1.03x) | 25 | 43 | **83** (0.31x) | 76 / 83 / 0 | 151 / 384 |
| SERV | today (598 abc runs) | 5343 | 1.56M | 27 | 54 | **108** | 23 / 108 / 17 | 6 / 13 |
| SERV | today's script, one abc run | 4180 (0.78x) | 1.32M (0.84x) | 23 | 50 | **96** (0.89x) | 19 / 96 / 18 | 8 / 13 |
| SERV | depth script, 598 abc runs | 4987 (0.93x) | 1.52M (0.97x) | 27 | 54 | **108** (1.00x) | 22 / 108 / 17 | 6 / 11 |
| SERV | depth | 3700 (0.69x) | 1.23M (0.79x) | 23 | 40 | **84** (0.78x) | 21 / 84 / 18 | 11 / 14 |
| SHA-256 | today (24 abc runs) | 12868 | 3.59M | 87 | 145 | **309** | 33 / 309 / 63 | 9 / 24 |
| SHA-256 | today's script, one abc run | 12595 (0.98x) | 3.41M (0.95x) | 83 | 134 | **298** (0.96x) | 25 / 298 / 39 | 9 / 26 |
| SHA-256 | depth script, 24 abc runs | 12778 (0.99x) | 3.63M (1.01x) | 58 | 110 | **219** (0.71x) | 35 / 219 / 59 | 20 / 41 |
| SHA-256 | depth | 11939 (0.93x) | 3.37M (0.94x) | 65 | 99 | **203** (0.66x) | 25 / 203 / 36 | 50 / 109 |

- The three picorv32 designs lose two thirds of their depth for 1-2% more cells (3-4% more mass). Their
  worst path was one and the same 66-level ripple, the 64-bit counters `count_cycle` / `count_instr`
  (a 64-bit incrementer alone maps to 63 levels, section 1.1); it is 25-28 levels now.
- SERV is bit-serial and has no long carry. Its gain is the single abc run: 31% fewer cells, 21% less
  mass, a 22% shorter path. The two causes are separable in the table: the script without the single
  run does nothing for SERV (108 -> 108), the single run without the script gives 96.
- SHA-256 keeps 65 levels. The round adds five to seven 32-bit words through a chain of two-input
  adders (`t1 = h + e1 + ch + k + w`, `a = t1 + t2`). Every adder is a tree now, but the trees are in
  series. Merging them (carry-save) is an arithmetic change in front of the mapper: section 5 and
  section 10.
- More endpoints sit near the worst path afterwards (picorv32 14 -> 34 within 10%). The mapper recovers
  area on every path up to the worst delay of the design, so a short path is made as slow as the budget
  allows. Section 5 has what it costs to stop that.

## 4. Is it the same machine?

Three checks, all on the netlists that were routed.

1. **Formal equivalence with today's netlist.** `tools/synth/equiv.sh TODAY.json DEPTH.json TOP`:
   Yosys pairs the two netlists by the names they share (the ports, the memories, and the flops, named
   after the register bit they drive: both netlists come from one front end, so the state elements are
   the same cells) and proves by SAT that every pair is driven by the same function of the state and
   the inputs. Equal next-state and output functions mean the same behaviour in every cycle from any
   state, reset included.

   | design | today's netlist | depth netlist | pairs proven | unproven | time |
   |---|---|---|---|---|---|
   | picorv32+macro | `tmp/corpus/picorv32_macro.json` | `picorv32_macro.keep.json` | 1699 | 0 | 4 s |
   | pico_soc_rf | `examples/rom/pico_soc_rf_synth.json` | `pico_soc_rf.keep.json` | 1768 | 0 | 3 s |
   | pico_tdma8n_rf | `examples/rom/pico_tdma8n_rf_synth.json` | `pico_tdma8n_rf.keep.json` | 11142 | 0 | 12 s |
   | SERV | `tmp/corpus/serv_seq_synth.json` | `serv.depth.json` | 4924 | 0 | 6 s |
   | SHA-256 | `tmp/corpus/sha256_seq_synth.json` | `sha256.depth.json` | 7686 | 0 | 903 s |

2. **Gate-level simulation against the RTL** (`tools/synth/verify.sh DESIGN PREFIX`): the design's own
   testbench on the synthesised Verilog; its checks pass and the vectors it writes equal the RTL's
   (`<design>.tv`, the file the flow signs off against) on every bit the RTL defines. pico_soc_rf: 32
   stores checked over 1506 cycles; pico_tdma8n_rf: TB PASS, vectors equal; SERV: 613,568 defined bits
   equal; SHA-256: 22,534 bits equal. picorv32+macro has no vector file: the gate-level bus model
   (`agni-pnr sim-cpu --ideal`) gives CHECK PASS.

3. **The flow's own bar on every routed run** (section 7): lockstep against the gate-level netlist,
   the at-speed state check, LVS and CHECK in MCHPRS at the published period.

The reset and I/O contract cannot move: abc is handed combinational logic only. The flops, their
initial values, the ports and the memories are the cells the front end made.

The default path is untouched (the only Rust change is the unit test of 1.3). On this branch with
master 7bf140a merged: `cargo test --release` 253 passed, 0 failed; the 7-design suite routes
identically; picorv32+macro p11 `route_state_hash` 6c0f20dd73808367, full bar.

## 5. What else was tried

Static numbers are cells / gate delay + 2 rt per level; the recipe is 5675 / 86 on picorv32+macro,
3700 / 84 on SERV, 11939 / 203 on SHA-256. "Placed" is the mean placement STA of 16 gpl seeds
(section 6), recipe first.

| lever | static | placed | verdict |
|---|---|---|---|
| Parallel-prefix carry under today's script (`techmap -map +/choices/<x>.v`) | adder alone: no change (1.1) | | nothing: `dc2` undoes it |
| Sklansky carry under the depth script | picorv32 5951 / 68, SHA-256 12501 / 178 | picorv32 249 -> 264 (2D), 180 -> 173 (4 layers); SHA-256 medians 451 -> 450, 308 -> 310 | no: 5% more cells for a static gain that placement does not keep |
| Han-Carlson | picorv32 6000 / 70 | | as Sklansky |
| Kogge-Stone | picorv32 6796 / 64, SHA-256 13709 / 178 | SHA-256 medians 451 -> 455, 308 -> 315 | no: 15-20% more cells |
| SOP balancing before the choices (`&if -g -K 6; &st; &dch -f; &nf`) | picorv32 5966 / 63, pico_soc_rf 6047 / 62, tdma 17566 / 62, SERV 3851 / 58, SHA-256 13541 / 163 | picorv32 249 -> 285, 180 -> 172; pico_soc_rf 196 -> 226, 190 -> 190; SERV 195 -> 194, 138 -> 139; tdma 343 -> 320, 298 -> 274; SHA-256 medians 451 -> 462, 308 -> 319 | no: 4-13% more cells; placed it is better on the MNIST chip and on picorv32+macro at 4 layers, worse in 2D on both CPU designs and on SHA-256. Routed on picorv32+macro at 4 layers: seed 1 leaves 1 net unrouted, seed 2 is 290 rt against 261 for the recipe |
| AIG synthesis with choices instead of `&dch` (`&st; &synch2; &nf`) | picorv32 5402 / 84, pico_soc_rf 5440 / 84, tdma 16893 / 84, SERV 3731 / 70, SHA-256 12126 / 209 | picorv32 249 -> 256, 180 -> 182; pico_soc_rf 196 -> 197, 190 -> 184; SERV 195 -> 205, 138 -> 139; tdma 343 -> 372, 298 -> 299; SHA-256 medians 451 -> 341, 308 -> 316 | no: 3-5% fewer cells than the recipe on the picorv32 designs at the same static depth and the same placed period, not routed there. On SHA-256 in 2D its screen is 15-25% better, but the placements that give it carry more wire (HPWL 2.03M against 1.74M for the recipe and 1.93M today), and the one routed attempt (seed 1, HPWL 2.31M against 1.88M today and 1.67M with the recipe) was stopped in routing after 100 minutes, six times the routing time of the other two netlists on that seed; at 4 layers it screens no better than the recipe |
| SOP balancing between two rounds of AIG synthesis (`&syn2; &if -g; &st; &synch2`) | picorv32 6064 / 71, SHA-256 14067 / 228 (24 runs) | picorv32 249 -> 261, 180 -> 181 | no |
| `synth -arith_tree` (Yosys' carry-save trees for add chains) | SHA-256 216 against 219 (both 24 runs), picorv32 86, tdma 16906 / 86 | | nothing measurable: 216 against 219 on SHA-256, no change on the CPUs |
| Level-aware rewriting in place of `dc2`: `dc2 -l` | 5876 / 165; twice 5842 / 195 | | no: half the gain, more cells |
| `resyn2` (balance, rewrite, refactor) before the choices | 5922 / 99 | | no |
| `compress2rs`-style area script on our library | 5650 / 201 | | no |
| No structural choices (`&nf` straight after `strash`) | 6531 / 102; SHA-256 12833 / 210 | | no: the choices are worth 13% of the cells and 16% of the depth on picorv32 |
| Mapper without area recovery (`map -r`) | 6621 / 86; endpoints within 10% of the worst 34 -> 6 | picorv32 249 -> 254, 180 -> 176 | no: the worst path is the same; 17% more cells and 10% more wire buy slack on paths that were not critical, and the placed period does not move |
| A delay target for the mapper (`&nf -D`, `map -D`) | the same netlist | | nothing: the mapper relaxes a target it cannot meet to the best it found |
| Wire hop in the library: 0 / 1 / 2 / 3 / 4 rt | 5828 / 93, 5713 / 88, 5675 / 86, 5633 / 87, 5629 / 89 | | 2 rt kept: 1 to 4 rt are within 3% of each other, no hop is 8% deeper with 3% more cells |
| Enable flops on the CPUs (`dfflegalize -cell $_DFFE_PP_`, one abc run) | picorv32 5479 / 86, pico_soc_rf 5496 / 83, tdma 16606 / 85 | not screened | open (section 10): 3-4% fewer cells at the same depth |
| Carry-save SHA-256 round by hand (RTL experiment, vectors equal) | merged round sums 12454 / 179 (Sklansky 12854 / 159); with carry-save W 13254 / 138 (Sklansky 13591 / 120) | not screened | open (section 10): a change to the design's RTL, not a synthesis option |

## 6. Placement screens (gpl only, 16 seeds)

Placement STA is gpl's own estimate for the placement it returns: wire at 13.5 blocks per rt, clock
skew by distance from the clock port, clock high not included, inputs arriving 115 rt after the
flops' clock. Mean +- standard error over 16 seeds, median in brackets. "today" is the reference
netlist the flow routes now.

| design | layers | today | depth | `&synch2` | SOP balancing | Sklansky | Kogge-Stone |
|---|---|---|---|---|---|---|---|
| picorv32+macro | 2D | 263 +- 1 (263) | 249 +- 2 (246) | 256 +- 2 (251) | 285 +- 0 (285) | 264 +- 1 (266) | - |
| picorv32+macro | 4 | 251 +- 3 (252) | 180 +- 2 (178) | 182 +- 2 (181) | 172 +- 3 (171) | 173 +- 2 (174) | - |
| pico_soc_rf | 2D | 230 +- 5 (227) | 196 +- 7 (182) | 197 +- 2 (194) | 226 +- 6 (236) | - | - |
| pico_soc_rf | 4 | 238 +- 4 (234) | 190 +- 4 (193) | 184 +- 2 (182) | 190 +- 2 (190) | - | - |
| pico_tdma8n_rf | 2D | 394 +- 14 (380) | 343 +- 10 (343) | 372 +- 15 (377) | 320 +- 11 (308) | - | - |
| pico_tdma8n_rf | 4 | 299 +- 10 (289) | 298 +- 13 (322) | 299 +- 13 (317) | 274 +- 12 (271) | - | - |
| SERV | 2D | 233 +- 4 (234) | 195 +- 2 (195) | 205 +- 2 (207) | 194 +- 1 (195) | - | - |
| SERV | 4 | 141 +- 3 (138) | 138 +- 1 (139) | 139 +- 1 (140) | 139 +- 1 (140) | - | - |
| SHA-256 | 2D | 403 +- 3 (401) | 499 +- 47 (451) | 348 +- 5 (341) | 518 +- 46 (462) | 499 +- 43 (450) | 465 +- 6 (455) |
| SHA-256 | 4 | 351 +- 5 (352) | 311 +- 3 (308) | 319 +- 5 (316) | 322 +- 5 (319) | 313 +- 5 (310) | 326 +- 6 (315) |

The same with the I/O arcs left out (`--io-untimed`: register-to-register paths only):

| design | layers | today | depth | `&synch2` | SOP balancing | Sklansky |
|---|---|---|---|---|---|---|
| picorv32+macro | 2D | 240 +- 1 (241) | 191 +- 2 (189) | 199 +- 3 (200) | 213 +- 2 (209) | 190 +- 1 (189) |
| picorv32+macro | 4 | 227 +- 4 (225) | 142 +- 2 (143) | - | 134 +- 2 (132) | - |

- **Register paths gain what the static depth promises once the die is small.** picorv32+macro,
  register paths only: 240 -> 191 in 2D (-20%), 227 -> 142 at 4 layers (-37%).
- **With the I/O arcs in, part of that is hidden**: 263 -> 249 in 2D, 251 -> 180 at 4 layers. gpl's
  period is the worst of four classes of path, and on picorv32+macro in 2D all four end within 10 rt
  of each other (seed 1 with the recipe: reg2reg 241, in2reg 233, clk2out 233, in2out 237). Section 8.3.
- SERV: 233 -> 195 in 2D with 24% less wire (HPWL 439k -> 332k); at 4 layers the period estimate does
  not move (141 -> 138) and the wire does (262k -> 206k).
- pico_tdma8n_rf is noisy (standard error 10-15 rt, range 216-385 at 4 layers): the 20 macros decide
  the seed. 2D 394 -> 343; 4 layers 299 -> 298.
- SHA-256 in 2D gets **worse** with the recipe (median 401 -> 451) and better with the `&synch2`
  variant (341). Section 8.3 has the reason: the netlists differ in how the bus read multiplexer is
  built, and gpl's input-arrival constant makes that multiplexer its critical path.

### 6.1 The two newer chips (screens only)

tpu16 (docs/tpu.md, no CPU: a 16x16 ternary systolic array, signed off at 263 rt on 4 layers) and
pico_lm_rf (docs/llm_chip.md, picorv32 + the LM coprocessor, 544 rt on 4 layers) came to master
after the routed runs of section 7. Both are built by their own `run.sh`, which now takes
`SYNTH=depth`; with it the gate-level vectors equal the RTL's (tpu16: 255 cycles, TB PASS;
pico_lm: 2,982 cycles, TB PASS) and the netlists are proven equivalent to the committed ones
(`tools/synth/equiv.sh`: tpu16 20,640 pairs, pico_lm_rf 5,376, none unproven).

| | cells today -> depth | levels | static depth (rt) | endpoints within 10% of the worst |
|---|---|---|---|---|
| tpu16 | 19357 -> 21260 (+9.8%) | 18 -> 14 | 63 -> 48 | 209 -> 528 of 3357 |
| pico_lm_rf | 11935 -> 11633 (-2.5%) | 66 -> 41 | 264 -> 129 | 14 -> 45 of 1398 |

tpu16 has no deep logic to cut: its worst path is one processing element's ternary add into an
8-bit partial sum, 18 levels, against 66 in a picorv32 design. What the recipe changes there is the
area: `dc2` is the area pass of Yosys' script, and without it the array's 256 elements are each a
few cells larger. Mapping variants on tpu16 (cells / static depth): the recipe 21260 / 48; a delay
target for the mapper (`&nf -D 56`) 20822 / 56, (`-D 64`, `-D 80`) 20241 / 62; Yosys' area script
on our library (`area.abc`) 19727 / 60; `&synch2` 21992 / 47. None is smaller than today's netlist.

Placement screens at 4 layers, 16 gpl seeds (R = register-launched paths, I = input-launched paths
without an input arrival, as in 8.3; gpl's own figure is the period it minimises, inputs at 115):

| design | layers | netlist | placed with `--in-rt` | register paths (R) | input paths (I) | period, inputs at 0 | at 115 | HPWL |
|---|---|---|---|---|---|---|---|---|
| pico_lm_rf | 4 | today | 115 | 366 +- 8 | 208 +- 8 | 366 +- 8 | 366 +- 8 | 1629k |
| pico_lm_rf | 4 | today | 0 | 365 +- 6 | 257 +- 9 | 365 +- 6 | 377 +- 8 | 1626k |
| pico_lm_rf | 4 | depth | 115 | 350 +- 7 | 180 +- 5 | 350 +- 7 | 350 +- 7 | 1603k |
| pico_lm_rf | 4 | depth | 0 | 354 +- 8 | 242 +- 7 | 354 +- 8 | 369 +- 8 | 1601k |
| tpu16 | 4 | today | 115 | 164 +- 4 | 1 +- 0 | 164 +- 4 | 164 +- 4 | 1566k |
| tpu16 | 4 | today | 0 | 164 +- 4 | 1 +- 0 | 164 +- 4 | 164 +- 4 | 1564k |
| tpu16 | 4 | depth | 115 | 163 +- 5 | 1 +- 0 | 163 +- 5 | 163 +- 5 | 1643k |
| tpu16 | 4 | depth | 0 | 158 +- 5 | 1 +- 0 | 158 +- 5 | 158 +- 5 | 1644k |

- **tpu16: no change.** Register paths 164 +- 4 -> 163 +- 5 (medians 164 -> 161), with 10% more
  cells and 5% more wire. The chip has no data inputs (only `clk` and `resetn`), so the input
  arrival does not matter either. The recipe is not for this design; not routed.
- **pico_lm_rf: 4%, about the noise.** Register paths 366 +- 8 -> 350 +- 7 with the default input
  arrival and 365 +- 6 -> 354 +- 8 with 0 (medians 359 / 363 -> 342 / 342), with 2.5% fewer cells
  and 2% less wire. The shift is 1.1 to 1.5 standard errors and half the seed-to-seed spread
  (standard deviation 24 to 32 rt), so one routed seed could not confirm it; not routed. The
  chip's clock is not set by logic depth: of the 494 raw rt of its routed run 146 are the clock's
  high time and the 348 of reg2reg carry the same macro-to-consumer skew (docs/llm_chip.md 4.2).
  Halving the CPU's static depth (264 -> 129 rt) therefore shows as 4% here where it shows as 28%
  on picorv32+macro at 4 layers.

## 7. Routed

Every run is the full flow (`agni-pnr flow`, gpl placement, default configuration of the design's
farm file plus the netlist, the seed and `place.layers`), signed off in MCHPRS. Period = 1.10 x raw
STA; raw STA = reg2reg + clock high on every run but three of the recipe's on picorv32+macro (2D
seeds 2 and 3, 4 layers seed 3), where a flop-to-port path is 2 to 9 rt above it (8.2). The tables
give medians over the seeds both netlists have; "bar n/n" = runs that meet the full bar (0 failed
nets, 0 HARD, 0 router / hold violations, lockstep clean, 0 burnouts in the windows of 7.1, LVS PASS,
CHECK PASS). Blocks are the placed blocks of the schematic; "hard-pass failed" is the routability signal (nets the
first routing pass left for the repair tiers); route times are on a loaded machine (4-9 jobs in
parallel, on different days) and only orders of magnitude.

**2D**

| design | synthesis | period by seed | period | raw STA | reg2reg | high | cells | blocks | die | hard-pass failed | route s | bar |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| picorv32+macro | today | 405 / 431 / 403 | **405** | 368 | 307 | 67 | 5589 | 2.01M | 1648x1120 | 46 | 385 | 3/3 |
| picorv32+macro | depth | 402 / 380 / 455 | **402** (0.99x) | 365 | 286 | 79 | 5675 | 2.25M | 1648x1152 | 26 | 376 | 3/3 |
| pico_soc_rf | today | 384 / 349 / 347 | **349** | 317 | 251 | 67 | 5673 | 1.94M | 1360x1360 | 18 | 280 | 3/3 |
| pico_soc_rf | depth | 280 / 321 / 301 | **301** (0.86x) | 273 | 202 | 67 | 5717 | 2.05M | 1392x1376 | 18 | 340 | 3/3 |
| pico_tdma8n_rf | today | 547 | **547** | 497 | 393 | 104 | 16531 | 7.72M | 2400x2400 | 140 | 1236 | 1/1 |
| pico_tdma8n_rf | depth | 487 | **487** (0.89x) | 442 | 376 | 66 | 16864 | 7.78M | 2432x2432 | 116 | 707 | 1/1 |
| SERV | today | 315 / 403 / 336 | **336** | 305 | 245 | 63 | 5343 | 1.87M | 1408x1392 | 44 | 1253 | 3/3 |
| SERV | depth | 326 / 322 / 295 | **322** (0.96x) | 292 | 237 | 47 | 3700 | 1.44M | 1248x1248 | 41 | 322 | 3/3 |
| SHA-256 | today | 602 | **602** | 547 | 456 | 91 | 12868 | 5.58M | 2128x2112 | 30 | 1079 | 1/1 |
| SHA-256 | depth | 647 | **647** (1.07x) | 588 | 511 | 77 | 11939 | 5.14M | 2064x2048 | 40 | 983 | 1/1 |

**4 layers** (`place.layers: 4`)

| design | synthesis | period by seed | period | raw STA | reg2reg | high | cells | blocks | die | hard-pass failed | route s | bar |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| picorv32+macro | today | 364 / 361 / 382 | **364** | 330 | 276 | 54 | 5589 | 1.52M | 688x672 | 20 | 218 | 3/3 |
| picorv32+macro | depth | 250 / 261 / 268 | **261** (0.72x) | 237 | 179 | 58 | 5675 | 1.67M | 704x688 | 30 | 252 | 3/3 |
| pico_soc_rf | today | 326 / 355 | **340** | 309 | 244 | 64 | 5673 | 1.63M | 720x720 | 20 | 220 | 2/2 |
| pico_soc_rf | depth | 296 / 277 | **286** (0.84x) | 260 | 194 | 66 | 5717 | 1.72M | 720x720 | 20 | 214 | 2/2 |
| SERV | today | 215 / 223 | **219** | 198 | 172 | 26 | 5343 | 1.33M | 704x704 | 22 | 221 | 2/2 |
| SERV | depth | 207 / 184 | **196** (0.89x) | 178 | 146 | 32 | 3700 | 1.06M | 624x624 | 16 | 118 | 2/2 |
| SHA-256 | today | 477 / 439 | **458** | 416 | 376 | 40 | 12868 | 3.91M | 1072x1056 | 44 | 880 | 2/2 |
| SHA-256 | depth | 384 / 403 | **394** (0.86x) | 358 | 322 | 35 | 11939 | 3.90M | 1040x1024 | 50 | 885 | 2/2 |

Per run (in2reg + apply and clk2out are the other terms of the raw period):

| design | synthesis | seed | bar | raw STA | reg2reg | high | in2reg + apply | clk2out | period | cells | blocks | die | hard-pass failed | route s | peak MB |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| picorv32+macro | today | 1 | pass | 368 | 307 | 61 | 169 + 127 | 285 | **405** | 5589 | 2.01M | 1648x1120 | 72 | 420 | 732 |
| picorv32+macro | today | 2 | pass | 391 | 314 | 77 | 146 + 140 | 281 | **431** | 5589 | 2.04M | 1648x1120 | 42 | 385 | 731 |
| picorv32+macro | today | 3 | pass | 366 | 299 | 67 | 160 + 137 | 276 | **403** | 5589 | 2.01M | 1648x1120 | 46 | 368 | 732 |
| picorv32+macro | depth | 1 | pass | 365 | 286 | 79 | 157 + 137 | 283 | **402** | 5675 | 2.25M | 1648x1152 | 25 | 367 | 741 |
| picorv32+macro | depth | 2 | pass | 345 | 276 | 64 | 171 + 139 | 280 | **380** | 5675 | 2.26M | 1648x1152 | 27 | 376 | 738 |
| picorv32+macro | depth | 3 | pass | 413 | 321 | 83 | 146 + 140 | 329 | **455** | 5675 | 2.24M | 1648x1152 | 26 | 388 | 739 |
| pico_soc_rf | today | 1 | pass | 349 | 260 | 89 | 103 + 58 | 55 | **384** | 5673 | 1.94M | 1360x1360 | 18 | 334 | 745 |
| pico_soc_rf | today | 2 | pass | 317 | 251 | 66 | 122 + 45 | 157 | **349** | 5673 | 1.91M | 1360x1360 | 16 | 280 | 743 |
| pico_soc_rf | today | 3 | pass | 315 | 248 | 67 | 105 + 50 | 67 | **347** | 5673 | 1.94M | 1360x1360 | 18 | 241 | 745 |
| pico_soc_rf | depth | 1 | pass | 254 | 190 | 64 | 68 + 51 | 49 | **280** | 5717 | 2.02M | 1392x1376 | 18 | 280 | 752 |
| pico_soc_rf | depth | 2 | pass | 291 | 224 | 67 | 153 + 29 | 160 | **321** | 5717 | 2.09M | 1392x1376 | 20 | 340 | 751 |
| pico_soc_rf | depth | 3 | pass | 273 | 202 | 71 | 53 + 52 | 62 | **301** | 5717 | 2.05M | 1392x1376 | 11 | 373 | 752 |
| pico_tdma8n_rf | today | 1 | pass | 497 | 393 | 104 | 208 + 82 | 179 | **547** | 16531 | 7.72M | 2400x2400 | 140 | 1236 | 2537 |
| pico_tdma8n_rf | today | 2 | pass | 454 | 377 | 77 | 204 + 56 | 258 | **500** | 16531 | 7.64M | 2400x2400 | 91 | 1101 | 2539 |
| pico_tdma8n_rf | today | 3 | pass | 513 | 429 | 84 | 246 + 61 | 315 | **565** | 16531 | 7.59M | 2400x2400 | 149 | 1205 | 2537 |
| pico_tdma8n_rf | depth | 1 | pass | 442 | 376 | 66 | 180 + 53 | 177 | **487** | 16864 | 7.78M | 2432x2432 | 116 | 707 | 2559 |
| SERV | today | 1 | pass | 286 | 245 | 41 | 52 + 77 | 166 | **315** | 5343 | 1.86M | 1408x1392 | 40 | 570 | 699 |
| SERV | today | 2 | pass | 366 | 298 | 68 | 96 + 89 | 187 | **403** | 5343 | 1.92M | 1408x1392 | 44 | 1253 | 699 |
| SERV | today | 3 | pass | 305 | 242 | 63 | 55 + 75 | 162 | **336** | 5343 | 1.87M | 1408x1392 | 51 | 1418 | 700 |
| SERV | depth | 1 | pass | 296 | 253 | 43 | 51 + 68 | 137 | **326** | 3700 | 1.42M | 1248x1248 | 41 | 322 | 497 |
| SERV | depth | 2 | pass | 292 | 237 | 55 | 41 + 67 | 139 | **322** | 3700 | 1.45M | 1248x1248 | 45 | 280 | 500 |
| SERV | depth | 3 | pass | 268 | 221 | 47 | 47 + 74 | 151 | **295** | 3700 | 1.44M | 1248x1248 | 35 | 340 | 498 |
| SHA-256 | today | 1 | pass | 547 | 456 | 91 | 267 + 76 | 381 | **602** | 12868 | 5.58M | 2128x2112 | 30 | 1079 | 1473 |
| SHA-256 | today | 2 | pass | 528 | 450 | 78 | 234 + 96 | 365 | **581** | 12868 | 5.93M | 2128x2112 | 31 | 1155 | 1540 |
| SHA-256 | today | 3 | pass | 508 | 440 | 68 | 241 + 77 | 368 | **559** | 12868 | 5.72M | 2128x2112 | 41 | 1098 | 1502 |
| SHA-256 | depth | 1 | pass | 588 | 511 | 77 | 280 + 119 | 419 | **647** | 11939 | 5.14M | 2064x2048 | 40 | 983 | 1386 |

| design | synthesis | seed | bar | raw STA | reg2reg | high | in2reg + apply | clk2out | period | cells | blocks | die | hard-pass failed | route s | peak MB |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| picorv32+macro | today | 1 | pass | 330 | 276 | 54 | 150 + 59 | 228 | **364** | 5589 | 1.52M | 688x672 | 20 | 218 | 415 |
| picorv32+macro | today | 2 | pass | 328 | 274 | 54 | 165 + 53 | 231 | **361** | 5589 | 1.51M | 688x672 | 19 | 260 | 410 |
| picorv32+macro | today | 3 | pass | 347 | 293 | 54 | 172 + 62 | 212 | **382** | 5589 | 1.57M | 688x672 | 30 | 203 | 449 |
| picorv32+macro | depth | 1 | pass | 227 | 173 | 54 | 74 + 56 | 166 | **250** | 5675 | 1.67M | 704x688 | 31 | 252 | 437 |
| picorv32+macro | depth | 2 | pass | 237 | 179 | 58 | 80 + 57 | 172 | **261** | 5675 | 1.68M | 704x688 | 30 | 303 | 467 |
| picorv32+macro | depth | 3 | pass | 243 | 181 | 60 | 68 + 57 | 182 | **268** | 5675 | 1.61M | 704x688 | 30 | 245 | 425 |
| pico_soc_rf | today | 1 | pass | 296 | 233 | 63 | 115 + 45 | 71 | **326** | 5673 | 1.65M | 720x720 | 16 | 223 | 455 |
| pico_soc_rf | today | 2 | pass | 322 | 256 | 66 | 151 + 33 | 119 | **355** | 5673 | 1.60M | 720x720 | 24 | 218 | 456 |
| pico_soc_rf | depth | 1 | pass | 269 | 198 | 71 | 88 + 58 | 56 | **296** | 5717 | 1.71M | 720x720 | 15 | 220 | 468 |
| pico_soc_rf | depth | 2 | pass | 251 | 189 | 62 | 82 + 41 | 92 | **277** | 5717 | 1.73M | 720x720 | 25 | 208 | 474 |
| SERV | today | 1 | pass | 195 | 172 | 23 | 18 + 42 | 134 | **215** | 5343 | 1.32M | 704x704 | 19 | 185 | 420 |
| SERV | today | 2 | pass | 202 | 172 | 30 | 14 + 45 | 133 | **223** | 5343 | 1.35M | 704x704 | 25 | 257 | 585 |
| SERV | depth | 1 | pass | 188 | 151 | 37 | 15 + 44 | 106 | **207** | 3700 | 1.05M | 624x624 | 18 | 120 | 368 |
| SERV | depth | 2 | pass | 167 | 140 | 27 | 15 + 43 | 124 | **184** | 3700 | 1.08M | 624x624 | 14 | 117 | 367 |
| SHA-256 | today | 1 | pass | 433 | 390 | 43 | 162 + 53 | 296 | **477** | 12868 | 3.92M | 1072x1056 | 41 | 883 | 1082 |
| SHA-256 | today | 2 | pass | 399 | 363 | 36 | 161 + 50 | 306 | **439** | 12868 | 3.91M | 1072x1056 | 46 | 877 | 1089 |
| SHA-256 | today | 3 | pass | 465 | 427 | 38 | 191 + 60 | 315 | **512** | 12868 | 3.92M | 1072x1056 | 67 | 980 | 1087 |
| SHA-256 | depth | 1 | pass | 349 | 315 | 34 | 156 + 44 | 267 | **384** | 11939 | 3.79M | 1040x1024 | 56 | 762 | 1084 |
| SHA-256 | depth | 2 | pass | 366 | 330 | 36 | 159 + 48 | 253 | **403** | 11939 | 4.01M | 1040x1024 | 45 | 1008 | 1085 |

- **picorv32+macro**: 364 -> 261 rt at 4 layers (0.72x), every seed better (reg2reg 276 -> 179).
  Unchanged in 2D, 405 -> 402 (8.2). Cost: 86 cells (+1.5%), 12% more blocks in 2D and 10% more at
  4 layers, a slightly larger die: a prefix tree is more wire than a chain (gpl's wirelength +10-12%).
- **pico_soc_rf**: 349 -> 301 in 2D (0.86x), 340 -> 286 at 4 layers (0.84x). 44 cells (+0.8%), 6% more
  blocks.
- **SERV**: 336 -> 322 in 2D (0.96x), 219 -> 196 at 4 layers (0.89x). 31% fewer cells, 23% and 20%
  fewer blocks, 21% less die (1408x1392 -> 1248x1248, 704x704 -> 624x624).
- **SHA-256**: 458 -> 394 at 4 layers on seeds 1 and 2 (0.86x), with 7% fewer cells and the same
  blocks. In 2D it is slower on the one seed that was run, 602 -> 647 (1.07x); 8.3 has the reason.
  Seeds 2 and 3 of the recipe in 2D: not run.
- **pico_tdma8n_rf**: 547 -> 487 in 2D on seed 1 (0.89x; today's seeds 2 and 3 are 500 and 565). 2%
  more cells, 1% more blocks. Not routed at 4 layers: the 16-seed screen sees no change there
  (299 -> 298, section 6).
- **Routability**: hard-pass failures move both ways within the seeds' spread (2D: 46 -> 26,
  18 -> 18, 44 -> 41, 140 -> 116; 4 layers: 20 -> 30, 20 -> 20, 22 -> 16, 44 -> 50); sink repair
  clears all of them and every routed run of the recipe meets the full bar (burnouts counted over
  the windows of 7.1).

### 7.1 Measured torch turn-offs

A torch that turns off 8 times in 30 rt burns out in the vanilla game. Sign-off measures it
(VAN.BURN.2, docs/vanilla_compat.md 3.1): every torch's turn-offs over a window of 200 cycles (the
first 100 and the 100 busiest) on the interpreted engine. From the last measurement of each run
above, on the seeds both netlists have:

| design | layers | synthesis | seeds | turn-offs in the measured window, by seed | per cycle | most per torch in 30 rt, by seed | torches at 7 / 6 / 5, by seed | interpreted s |
|---|---|---|---|---|---|---|---|---|
| picorv32+macro | 2D | today | 1,2,3 | 216k / 218k / 222k | 1.1k | 3 / 3 / 4 | - ; - ; - | 129 / 130 / 132 |
| picorv32+macro | 2D | depth | 1,2,3 | 201k / 198k / 201k | 1.0k | 3 / 3 / 3 | - ; - ; - | 111 / 124 / 129 |
| picorv32+macro | 4 | today | 1,2,3 | 224k / 222k / 223k | 1.1k | 3 / 2 / 2 | - ; - ; - | 98 / 99 / 88 |
| picorv32+macro | 4 | depth | 1,2,3 | 198k / 200k / 200k | 1.0k | 3 / 3 / 3 | - ; - ; - | 83 / 91 / 77 |
| pico_soc_rf | 2D | today | 1,2,3 | 226k / 226k / 225k | 1.1k | 3 / 3 / 3 | - ; - ; - | 121 / 120 / 124 |
| pico_soc_rf | 2D | depth | 1,2,3 | 213k / 209k / 215k | 1.1k | 3 / 3 / 3 | - ; - ; - | 130 / 139 / 126 |
| pico_soc_rf | 4 | today | 1,2 | 226k / 223k | 1.1k | 3 / 3 | - ; - | 108 / 90 |
| pico_soc_rf | 4 | depth | 1,2 | 212k / 211k | 1.1k | 3 / 3 | - ; - | 93 / 84 |
| pico_tdma8n_rf | 2D | today | 1 | 789k | 3.9k | 5 | 0 / 0 / 6 | 395 |
| pico_tdma8n_rf | 2D | depth | 1 | 760k | 3.8k | 5 | 0 / 0 / 26 | 359 |
| SERV | 2D | today | 1,2,3 | 506k / 456k / 485k | 2.4k | 3 / 3 / 2 | - ; - ; - | 252 / 250 / 228 |
| SERV | 2D | depth | 1,2,3 | 388k / 386k / 388k | 1.9k | 3 / 3 / 3 | - ; - ; - | 195 / 192 / 195 |
| SERV | 4 | today | 1,2 | 461k / 486k | 2.4k | 3 / 4 | - ; - | 164 / 149 |
| SERV | 4 | depth | 1,2 | 390k / 383k | 1.9k | 3 / 3 | - ; - | 144 / 126 |
| SHA-256 | 2D | today | 1 | 2368k | 12k | 7 | 62 / 784 / 640 | 1607 |
| SHA-256 | 2D | depth | 1 | 2811k | 14k | 7 | 118 / 840 / 622 | 1437 |
| SHA-256 | 4 | today | 1,2 | 1975k / 2139k | 10k | 7 / 7 | 52 / 773 / 673 ; 89 / 722 / 643 | 1102 / 1129 |
| SHA-256 | 4 | depth | 1,2 | 2224k / 2233k | 11k | 7 / 7 | 79 / 832 / 674 ; 82 / 800 / 757 | 1356 / 1559 |

- **The CPUs glitch less.** picorv32+macro 9% and 11% fewer turn-offs (2D, 4 layers), pico_soc_rf
  6%, pico_tdma8n_rf 4%, SERV 20% and 18% (it has 31% fewer cells). No torch of these designs is
  above 5 in either netlist on these seeds (pico_tdma8n_rf is at 5 in both; today's seed 2 has one
  torch at 6). The interpreted window is the slow part of sign-off and its time
  follows the turn-offs and the shorter period (picorv32+macro at 4 layers 98 / 99 / 88 s ->
  83 / 91 / 77 s; SERV in 2D 252 / 250 / 228 -> 195 / 192 / 195; the machine's load differed between
  runs).
- **SHA-256 glitches more, and it is the design at the limit.** Today's netlist has 52 to 89
  torches at 7 turn-offs, one short of burning, on all six routed runs. With the recipe the total is
  19% higher in 2D and 8% higher at 4 layers although the netlist has 7% fewer cells, there are more
  torches at 6 on all three paired seeds (784 -> 840, 773 -> 832, 722 -> 800) and more at 7 on two
  (62 -> 118, 52 -> 79; 89 -> 82 on the third). The recipe's 4-layer seed 2 first measured 8 on one
  torch; the measured-burnout repair put one glitch filter on it and the second measurement is the
  7 of the table. None of today's six runs needed that.
- **These are windows.** A window says nothing about the cycles outside it: both signed-off builds of the
  LM chip had at most 7 and 6 in theirs and burn a torch in another cycle (docs/vanilla_compat.md). At 7 in
  the window SHA-256 may do the same, with either netlist; its count over every cycle: not run.
  pico_soc_rf with the recipe has at most 3 over all its 1,506 cycles (9.1).
- A parallel-prefix carry is shallower, not quieter. The likely reason (not isolated here): a ripple
  chain's glitch train runs along one wire, while a prefix tree's reconverging paths give each sum
  bit several chances to toggle. A design
  whose burnout margin is one turn-off in its adders (SHA-256; the LM chip, docs/llm_chip.md) should
  not expect help from the recipe and may need the repair.

## 8. What binds now, and chain columns

### 8.1 Gates are no longer what the period is made of

`signoff.timing_report: 12` makes the flow recompute the raw period with one component removed, and
print what the 12 worst endpoints are made of (medians over the runs):

| design | synthesis | runs | raw STA | with no wire delay | with no gate delay | with no skew | worst 12 endpoints: gates rt (levels) | wire rt (blocks) | skew rt |
|---|---|---|---|---|---|---|---|---|---|
| picorv32+macro | today, 2D | 1 | 368 | 242 | 356 | 442 | 41 (27) | 191 (2505) | 48 |
| picorv32+macro | depth, 2D | 3 | 365 | 248 | 363 | 394 | 17 (11) | 151 (1739) | 97 |
| picorv32+macro | today, 4 layers | 3 | 330 | 178 | 273 | 380 | 115 (60) | 180 (2634) | -45 |
| picorv32+macro | depth, 4 layers | 3 | 237 | 169 | 222 | 267 | 30 (16) | 113 (1408) | 29 |
| pico_soc_rf | depth, 2D | 3 | 273 | 197 | 259 | 325 | 20 (13) | 96 (1283) | 61 |
| pico_soc_rf | today, 4 layers | 2 | 309 | 194 | 252 | 386 | 124 (62) | 175 (2518) | -66 |
| pico_soc_rf | depth, 4 layers | 2 | 260 | 186 | 238 | 287 | 22 (15) | 124 (1612) | 29 |
| pico_tdma8n_rf | depth, 2D | 1 | 442 | 310 | 407 | 421 | 31 (10) | 131 (1767) | 117 |
| SERV | depth, 2D | 3 | 292 | 184 | 275 | 309 | 15 (6) | 148 (1537) | 61 |
| SERV | today, 4 layers | 2 | 198 | 130 | 176 | 206 | 25 (13) | 74 (992) | 60 |
| SERV | depth, 4 layers | 2 | 178 | 118 | 168 | 184 | 16 (9) | 67 (822) | 51 |
| SHA-256 | depth, 2D | 1 | 588 | 362 | 580 | 592 | 6 (4) | 247 (2601) | 237 |
| SHA-256 | depth, 4 layers | 2 | 358 | 191 | 312 | 352 | 73 (44) | 199 (2712) | 28 |

- picorv32+macro at 4 layers, today: the worst endpoints carry 115 rt of gates on 60 levels and
  180 rt of wire. That is the ripple chain: 60 cells in a row cannot be next to each other and next
  to their flops at once, so the chain is 2634 blocks long. gpl saves what it can with skew (-45 rt:
  the capturing flop is clocked later than the launching one).
- With the recipe: 30 rt of gates on 16 levels and 113 rt of wire. Taking **all** gate delay away
  would lower the raw period by 15 rt (237 -> 222); taking all wire delay away, by 68.
- pico_soc_rf at 4 layers: gates 124 -> 22 rt, wire 175 -> 124 rt, and the skew that helped the
  chain (-66) is against the new worst paths (+29). Period 340 -> 286.
- SERV never had the gates: 25 rt on 13 levels at 4 layers today, 16 rt on 9 with the recipe. What
  it gains is the die (31% fewer cells): 1408x1392 -> 1248x1248 in 2D, 704x704 -> 624x624 at 4
  layers.
- In 2D picorv32+macro is not gate-bound even today: no gate delay at all would give 356 rt of 368
  (8.2).

So a further cut of logic depth (Sklansky, SOP balancing: section 5) has nothing left to act on, and
the recipe's effect on the period is set by how much of the design's worst-path wire was the
chain's.

### 8.2 2D: three kinds of path within 20 rt, and the recipe removes one

Today's netlist in 2D, seed 1 (period 405; rerun with the timing report, same route), `TIMING #`
lines of the flow log:

    368 = high 61 + skew  -9 + c2q 4 + gates 12 (9)  + wire 298 (2654 blocks) + setup 2    cpu_state -> register-file read -> cpu_state
    354 = high 61 + skew -88 + c2q 4 + gates 82 (61) + wire 293 (3816 blocks) + setup 2    latched_branch -> reg_next_pc, a ripple carry
    347 = high 61 + skew 168 + c2q 4 + gates  8 (2)  + wire 105 (1367 blocks) + setup 1    flop -> port mem_la_addr[30]

(the wire of the first includes the macro's 85 rt of read access). The die is 1648 x 1120, the
width being the port row, and a path that crosses it is 200-300 rt of wire whatever its gates: with
all gate delay taken away this run would be at 356 rt of 368. The ripple chain is one of three kinds
of path within 20 rt of each other, and gpl holds it there with 88 rt of skew.

The recipe removes that one. What its three seeds end on:

    365 = high 79 + skew  49 + c2q 4 + gates 26 (22) + wire 205 (2999 blocks) + setup 2    count_cycle -> count_cycle          (seed 1)
    345 = high 64 + skew 137 + c2q 4 + gates  4 (1)  + wire 135 (1178 blocks) + setup 1    reg_op1[6] -> port pcpi_rs1[6]      (seed 2)
    413 = high 83 + skew 147 + c2q 4 + gates  4 (1)  + wire 174 (1139 blocks) + setup 1    reg_op1[8] -> port pcpi_rs1[8]      (seed 3)

- The flops of `reg_op1` drive the ALU and the ports `pcpi_rs1[k]` on the die edge. That one net
  (12-13 loads) costs 123-167 rt over 760-1010 blocks, and the path to the port has at most one gate.
  No synthesis reaches it.
- The 64-bit counter is still there on seed 1, as 22 levels with 136 blocks of wire per level. In
  gpl's model that placement has reg2reg 241 and in2out 237 (in2reg 233, clk2out 233): the counter
  is as short as the placer's input floor asks for (8.3).

picorv32+macro in 2D is therefore unchanged: 405 -> 402 (reg2reg 307 -> 286, clk2out 281 -> 283).
pico_soc_rf has no bus on its ports (clk2out 49-160 rt) and gains in 2D: 349 -> 301.

### 8.3 The placer times the inputs with a constant from an older hold plan

gpl returns the placement whose worst path is shortest over four classes: reg2reg, clk2out, and the
two that start at an input port. Inputs are taken to arrive `IN_RT` = 115 rt after the flops' clock
(`tools/gpl/gpl.py`: "hold plan of the routed picorv32: input delay ~190, high ~75"). At sign-off the
inputs change `apply` rt after the lever's rise and the flops launch `high` rt after it, so in gpl's
frame the inputs arrive at `apply - high`. On the routed runs of section 7:

| design | layers | today: `apply - high` by seed | depth: `apply - high` by seed | in2reg + apply | raw period | least slack of the input class |
|---|---|---|---|---|---|---|
| picorv32+macro | 2D | 66 / 63 / 70 | 58 / 75 / 57 | 286 to 310 | 345 to 413 | 35 |
| picorv32+macro | 4 | 5 / -1 / 8 | 2 / -1 / -3 | 125 to 234 | 227 to 347 | 97 |
| pico_soc_rf | 2D | -31 / -21 / -17 | -13 / -38 / -19 | 105 to 182 | 254 to 349 | 109 |
| pico_soc_rf | 4 | -18 / -33 | -13 / -21 | 123 to 184 | 251 to 322 | 123 |
| pico_tdma8n_rf | 2D | -22 / -21 / -23 | -13 | 233 to 307 | 442 to 513 | 194 |
| SERV | 2D | 36 / 21 / 12 | 25 / 12 / 27 | 108 to 185 | 268 to 366 | 147 |
| SERV | 4 | 19 / 15 | 7 / 16 | 58 to 60 | 167 to 202 | 109 |
| SHA-256 | 2D | -15 / 18 / 9 | 42 | 318 to 399 | 508 to 588 | 189 |
| SHA-256 | 4 | 10 / 14 / 22 | 10 / 12 | 200 to 251 | 349 to 465 | 149 |

The constant is 40 to 150 rt late on every design, and at sign-off the input class has 97 rt of
slack or more on every run except picorv32+macro's in 2D (35 to 127). In the placer it is critical:
on picorv32+macro at 4 layers (recipe, seed 1) gpl's classes are in2reg 178, reg2reg 165, clk2out
156, in2out 147. gpl's period is the first, so it has no reason to shorten a register path that is
under it, and a register path under that floor is free to grow up to it.

While the ripple chains were 60 levels deep this did not matter: reg2reg was the placer's worst
class by a margin. With the recipe it shows in two places:

- **How much of the gain the CPUs keep.** Register paths alone improve 20% in 2D and 37% at 4
  layers on picorv32+macro (section 6); with the input classes in, gpl reports 5% and 28%.
- **SHA-256 in 2D.** The design reads its registers back through a bus multiplexer, an
  input-to-output path (`address` -> `read_data`). abc builds it as a tree of 2:1 MUX cells in
  today's netlist and with `&synch2` (`address[0]` feeds 132 cells directly), and as a decoder with
  AND-OR planes with the recipe (no address bit feeds more than 12). In gpl's model the recipe's
  seed 1 has in2out 461 on top (reg2reg 420, in2reg 377, clk2out 359) where today's three seeds have
  reg2reg 395-413 on top and in2out 355-378. gpl works on the multiplexer, the register paths are
  left at 420 and route to 511: period 647 against 602 today on that seed, with 105 rt of slack at
  sign-off on the path the placer worked on (in2out 363 + apply 119 of a raw period of 588).

`place.gpl_args: ["--in-rt", "N"]` sets the constant today, with no code change. SHA-256 in 2D,
16 gpl seeds, placement STA mean +- s.e. (median):

| SHA-256, 2D | today | depth | `&synch2` |
|---|---|---|---|
| default (`IN_RT` 115) | 403 +- 3 (401) | 499 +- 47 (451) | 348 +- 5 (341) |
| `--in-rt 0` | 383 +- 3 (382) | 374 +- 2 (376) | 305 +- 6 (299) |

With the inputs at their real arrival the recipe's netlist places like today's and its spread is
gone.

**Every design, 16 seeds.** A patched copy of gpl (outside the tree) recorded for each placement R, the
period of the paths launched by a register, and I, the longest path from an input port without its
arrival. With the inputs arriving d rt after the clock the placement's period is max(R, I + d). The
table gives that period at the median `apply - high` of the routed runs, for gpl's 115 and for another
constant, paired by seed (mean +- standard error of the 16 differences; "input-bound" = placements
made with the new constant whose worst path starts at an input):

| layers | design | arrival at sign-off (rt) | netlist | gpl with | period 115 -> it | change per seed | better | wirelength | input-bound |
|---|---|---|---|---|---|---|---|---|---|
| 4 | picorv32+macro | -3 to 8, median 2 | today | 0 | 250 -> 227 | -22.9 +- 4.8 (-9.1%) | 14 of 16 | -0.0% | 0 of 16 |
| 4 | picorv32+macro | -3 to 8, median 2 | depth | 0 | 166 -> 151 | -15.1 +- 1.4 (-9.1%) | 16 of 16 | +0.8% | 0 of 16 |
| 4 | pico_soc_rf | -33 to -13, median -19 | today | 0 | 237 -> 219 | -18.5 +- 3.3 (-7.8%) | 16 of 16 | +1.3% | 0 of 16 |
| 4 | pico_soc_rf | -33 to -13, median -19 | depth | 0 | 178 -> 157 | -21.4 +- 4.5 (-12.0%) | 16 of 16 | +0.2% | 0 of 16 |
| 4 | pico_tdma8n_rf | not routed here, 0 used | today | 0 | 296 -> 294 | -2.8 +- 2.7 (-0.9%) | 10 of 16 | +0.2% | 0 of 16 |
| 4 | pico_tdma8n_rf | not routed here, 0 used | depth | 0 | 298 -> 297 | -0.9 +- 1.1 (-0.3%) | 11 of 16 | -0.3% | 0 of 16 |
| 4 | SERV | 7 to 19, median 15 | today | 0 | 138 -> 131 | -7.6 +- 3.5 (-5.5%) | 14 of 16 | +3.0% | 0 of 16 |
| 4 | SERV | 7 to 19, median 15 | depth | 0 | 128 -> 124 | -4.0 +- 1.3 (-3.1%) | 13 of 16 | +7.0% | 0 of 16 |
| 4 | SHA-256 | 10 to 22, median 12 | today | 0 | 351 -> 327 | -23.5 +- 5.7 (-6.7%) | 13 of 16 | -14.6% | 0 of 16 |
| 4 | SHA-256 | 10 to 22, median 12 | depth | 0 | 307 -> 280 | -27.0 +- 5.8 (-8.8%) | 14 of 16 | -12.7% | 0 of 16 |
| 4 | pico_lm_rf | not routed here, 0 used | today | 0 | 366 -> 365 | -0.9 +- 3.6 (-0.3%) | 10 of 16 | -0.1% | 0 of 16 |
| 4 | pico_lm_rf | not routed here, 0 used | depth | 0 | 350 -> 354 | +4.1 +- 2.7 (+1.2%) | 3 of 16 | -0.1% | 0 of 16 |
| 4 | tpu16 | no data inputs | today | 0 | 164 -> 164 | -0.3 +- 2.8 (-0.2%) | 9 of 16 | -0.1% | 0 of 16 |
| 4 | tpu16 | no data inputs | depth | 0 | 163 -> 158 | -4.5 +- 3.8 (-2.8%) | 9 of 16 | +0.1% | 0 of 16 |
| 2D | picorv32+macro | 57 to 75, median 63 | today | 0 | 258 -> 283 | +24.9 +- 2.1 (+9.6%) | 0 of 16 | +2.7% | 16 of 16 |
| 2D | picorv32+macro | 57 to 75, median 63 | depth | 0 | 243 -> 254 | +11.1 +- 2.0 (+4.6%) | 2 of 16 | +1.9% | 16 of 16 |
| 2D | picorv32+macro | 57 to 75, median 63 | today | 60 | 258 -> 254 | -4.7 +- 1.6 (-1.8%) | 12 of 16 | +1.6% | 3 of 16 |
| 2D | picorv32+macro | 57 to 75, median 63 | depth | 60 | 243 -> 219 | -23.8 +- 2.0 (-9.8%) | 16 of 16 | +0.5% | 1 of 16 |
| 2D | pico_soc_rf | -38 to -13, median -20 | today | 0 | 230 -> 235 | +5.0 +- 2.4 (+2.2%) | 3 of 16 | +0.4% | 0 of 16 |
| 2D | pico_soc_rf | -38 to -13, median -20 | depth | 0 | 187 -> 176 | -11.2 +- 2.3 (-6.0%) | 15 of 16 | +1.8% | 0 of 16 |
| 2D | pico_tdma8n_rf | -23 to -13, median -21 | today | 0 | 394 -> 394 | +0.3 +- 0.7 (+0.1%) | 5 of 16 | -0.0% | 0 of 16 |
| 2D | pico_tdma8n_rf | -23 to -13, median -21 | depth | 0 | 343 -> 343 | -0.4 +- 1.1 (-0.1%) | 7 of 16 | -0.0% | 0 of 16 |
| 2D | SERV | 12 to 36, median 25 | today | 0 | 233 -> 221 | -11.7 +- 5.4 (-5.0%) | 11 of 16 | -2.4% | 0 of 16 |
| 2D | SERV | 12 to 36, median 25 | depth | 0 | 195 -> 201 | +6.4 +- 2.7 (+3.3%) | 5 of 16 | -0.2% | 0 of 16 |
| 2D | SHA-256 | -15 to 42, median 13 | today | 0 | 403 -> 383 | -19.9 +- 4.9 (-4.9%) | 14 of 16 | -14.3% | 0 of 16 |
| 2D | SHA-256 | -15 to 42, median 13 | depth | 0 | 469 -> 374 | -94.7 +- 49.2 (-20.2%) | 16 of 16 | -25.7% | 0 of 16 |

- **At 4 layers 0 is right for every design.** The routed arrivals are within -33 to 22 rt of the
  clock. picorv32+macro, pico_soc_rf, SERV and SHA-256 gain 3.1 to 12.0% on both netlists (2.2 to 10.7
  standard errors); pico_tdma8n_rf, pico_lm_rf and tpu16 stay within 1.5 standard errors of zero, the
  worst being +1.2%. No placement becomes input-bound. The result is the same at either end of each
  design's range of arrivals.
- **In 2D there is no one value.** The routed arrivals span -38 to 75 rt. With 0 picorv32+macro is 9.6
  and 4.6% worse, because its inputs do arrive about 63 rt late and all 16 placements end up
  input-bound; with 60 the recipe's netlist gains 9.8% on it. SHA-256 gains with 0, pico_tdma8n_rf does
  not move, and pico_soc_rf and SERV gain on one netlist and lose on the other.
- **So a default that depends on the layer count is justified, as a stand-in for the arrival.** The
  arrival follows the size of the die and of its clock tree, and 4 layers halve the die's side. The
  better rule would take the arrival from the placement itself (section 10).
- The wirelength barely moves except on SHA-256 (13 to 15% shorter at 4 layers) and SERV (3 to 7%
  longer at 4 layers).

### 8.4 pico_tdma8n_rf: paths between memory macros

The MNIST chip has 20 macros (11 register-file macros, 9 ROMs). Its worst endpoints after the recipe
(2D, seed 1):

    439 = high 66 + skew 125 + c2q 85 + gates 32 (8) + wire 129 (1723 blocks) + setup 2    result RAM of column 7 -> CPU register file

The path starts with 85 rt of macro access, has 8 gates, and runs between two macros whose places
set the wire and the skew (launch clock at 258 rt, capture at 133): synthesis has 32 rt of the
439. Period 547 -> 487 on that seed. At 4 layers the screens see no change (299 -> 298, section 6)
and no run was routed.

### 8.5 Chain columns

docs/routing_3d.md (question 2 of its section 6) proposes chain columns as a 1-2 week placement
feature: find the bit-slice chains, pin each as a column of aligned cells, place the rest around
them. Its experiment on picorv32+macro at 4 layers, on dense rows (`synthesis.cells.mux: cmp`,
`place.spacing_z_override: 6`), against this note's runs on default rows:

| picorv32+macro, 4 layers | period by seed | worst-path wire |
|---|---|---|
| today's netlist, default rows (routing_3d.md section 5.3) | 380 / 341 / 398 | 172 rt |
| today's netlist, default rows, this note | 364 / 361 / 382 | 180 rt |
| today's netlist, dense rows | 368 / 328 / 346 | 152 rt |
| today's netlist, dense rows + the two counter chains pinned as columns | 302 / 304 / 304 | 71-80 rt |
| **depth recipe, default rows, nothing pinned** | **250 / 261 / 268** | 113 rt |

**Depth-aware synthesis makes chain columns unnecessary.** The columns shortened the wire of a
60-cell chain; the recipe removes the chain. Nothing in the netlist is deeper than 28 cells (the
64-bit counters are 28 levels: 11 as a block alone, then relaxed by the mapper to the design's worst
delay), the worst endpoints carry 16 levels and 113 rt of wire with nothing pinned (8.1), and the
period is 14% under the columns' (median 261 against 304) with no placement feature, no pin file
and no dense rows. It also carries to pico_soc_rf, where the columns did not (371 rt with the
columns broken up by the macro's rows, 322 on dense rows without them; the recipe on default rows:
296 / 277 against 326 / 355 with today's netlist).

What is left of the counters is not a chain to pin: on the recipe's runs they are still among the
worst endpoints of some seeds (count_instr at 4 layers seed 1: 11-19 levels, 77-90 rt of wire),
as a prefix tree whose 64 flops the placer has no reason to pull together (8.3).

## 9. Recommendation

The recipe stays opt-in on this branch: no script, farm file, baseline or default changes until the
proposal is accepted. Its two parts can be decided separately.

### 9.1 Proposal 1: the recipe for picorv32+macro, pico_soc_rf and SERV, at 4 layers

| design | today's netlist, 2D (today's farm file) | today's netlist, 4 layers | recipe, 4 layers | seeds at 4 layers |
|---|---|---|---|---|
| picorv32+macro | 405 rt, 2.01M blocks | 364 rt, 1.52M | **261 rt**, 1.67M | 3 |
| pico_soc_rf | 349 rt, 1.94M | 340 rt, 1.63M | **286 rt**, 1.72M | 2 |
| SERV | 336 rt, 1.87M | 219 rt, 1.33M | **196 rt**, 1.06M | 2 |

(medians; every seed of each of the three designs is faster with the recipe at 4 layers.) Cells
+1.5%, +0.8% and -31%, turn-offs -11%, -6% and -18% at 4 layers. The netlists are proven equivalent
to today's (section 4). The runs of section 7 counted burnouts over 200 cycles only; pico_soc_rf's
seed 1 was signed off again with the check that counts every cycle (2026-12-23): the same route bit for
bit, 296 rt, 1,645,006 turn-offs over 1,506 cycles, at most 3 per torch in 30 rt (vanilla burns at 8),
0 burnouts, full bar. picorv32+macro and SERV: not run with that check; their windows show at most 3
too.

At 4 layers and not in 2D, because in 2D picorv32+macro gains nothing (405 -> 402) and SERV little
(336 -> 322). docs/config.md keeps "logic-deep CPUs" at one layer; the ripple chains were the reason,
and with the recipe picorv32+macro is 36% faster at 4 layers than today's 2D default.

Designs that keep today's netlist:

| design | why |
|---|---|
| SHA-256 | faster at 4 layers (458 -> 394 on two seeds) but at the burnout limit: 8-19% more turn-offs, the worst torch at 7 of 8, and one of the three recipe runs needed a repair round (7.1). Slower in 2D on the seed that was run (602 -> 647). Worth another look once a run has counted its burnouts on every cycle; not run |
| pico_lm_rf | the 16-seed screen moves by 4%, 1.1 to 1.5 standard errors (6.1); its clock is set by skew and the high time |
| pico_tdma8n_rf | no change at 4 layers (299 -> 298 over 16 seeds), where docs/routing_3d.md section 7 puts it. In 2D the recipe is faster on the one seed routed (547 -> 487) and in the screen (394 -> 343) |
| tpu16, tpu8, tpu16b64 | not depth-bound: 9.8% more cells for the same register paths on tpu16 (6.1); the other two not run |
| the 7-design suite, the demos, `examples/weights`, Vortex, VexRiscv | not measured |

Not proposed either: **chain columns** (8.5: the recipe on default rows is faster than the columns
experiment) and **a deeper cut of logic** (Sklansky or Kogge-Stone carries, SOP balancing: section 5;
gates are 15-31 rt of the worst paths of the CPU designs and SERV now, 8.1).

### 9.2 What changes for a user

The flow, the configuration keys and the Rust code do not change: a netlist is an input. Accepting
proposal 1 adds files and changes none:

| | today | with proposal 1 |
|---|---|---|
| build a netlist | `RF=1 sh examples/rom/run.sh pico_soc` | the same, or with `SYNTH=depth` in front for the recipe (on this branch already) |
| run a CPU or SERV | `--config farm/designs/pico_soc_rf.yaml` (2D, today's netlist) | the same still works and still gives today's result; the recommended run is `--config farm/designs/pico_soc_rf_depth.yaml`: the recipe's netlist, `place.layers: 4` |
| a new design | the mapping line `abc -g AND,NAND,OR,NOR,XOR,MUX` | a CPU or anything with long carries: add `-script ../synth/depth.abc t:$_DFF* %n`; check with `tools/synth/depth.py` and a gpl screen first |

New files: `farm/designs/{picorv32_macro,pico_soc_rf,serv}_depth.yaml`, added with the merge of this branch
(2026-12-23) with the netlists of the runs above (same content hash as in their manifests).

### 9.3 Netlists

No committed netlist is overwritten. Today's files are the fixtures of saved placements and of every
number in the docs, so the recipe's netlists go beside them under their own names:

| design | today's netlist (stays) | in git | recipe's netlist (new) | to git |
|---|---|---|---|---|
| picorv32+macro | `tmp/corpus/picorv32_macro.json`, 5589 cells | no | `tmp/corpus/picorv32_macro_depth.json`, 5675 cells | no |
| pico_soc_rf | `examples/rom/pico_soc_rf_synth.json`, 5673 cells | yes | `examples/rom/pico_soc_rf_depth_synth.json`, 5717 cells, 3.4 MB | yes |
| SERV | `tmp/corpus/serv_seq_synth.json`, 5343 cells | no | `tmp/corpus/serv_seq_depth_synth.json`, 3700 cells | no |

The other picorv32 netlists in git (`examples/rom/pico_{soc,soc1k,disp_rf,sa_rf,dma4_rf,tsa4_rf,
tsa8_rf,tdma8_rf}_synth.json`, `examples/mnist/*`, `examples/picorv32/*`) were not measured and stay.

### 9.4 Baselines and reference placements

| | with proposal 1 |
|---|---|
| picorv32+macro p11 (`route_state_hash` 6c0f20dd73808367) | **stays on today's netlist, in 2D**: `farm/designs/picorv32_macro.yaml` and `tmp/corpus/picorv32_macro.json` keep their names and contents, so the saved placement and the hash stay |
| saved placements in `tmp/refs` | none moves. 19 of them name the cells of today's picorv32+macro netlist, 5 those of SERV's and 5 those of SHA-256's; overwriting a netlist in place would break its set. None is of pico_soc_rf |
| `farm/baselines/suite.json` (exact routes), `smoke.json` | do not move: no design of theirs is involved |
| `farm/full.yaml`, `farm/stack.yaml` | have no recorded baseline. They keep today's netlists; the three `_depth` files can be added as rows |
| sign-off vectors (`*.tv`) | do not change, they come from the RTL |
| periods quoted in CLAUDE.md and the docs | stay true for today's netlists; section 7 has the recipe's |

### 9.5 Proposal 2: gpl's input arrival 0 on a stack

`IN_RT` in `tools/gpl/gpl.py` is 115 rt for every design. Proposed: **0 with 3 or more layers, 115 in
2D as today**; `--in-rt` still overrides it. The case is in 8.3: at 4 layers 0 shortens the
placement period by 3 to 12% on four designs and leaves three as they are, on both netlists. In 2D
the sign-off arrival is spread over -38 to 75 rt and 0 makes picorv32+macro 5 to 10% worse. Only 4
layers was measured; that 3 and 5 to 8 behave alike is an assumption (3 is where the other stack
rules start).

One routed run, pico_soc_rf with the recipe at 4 layers, seed 1: **296 -> 247 rt** (0.83x), reg2reg 198 ->
153, high 71 in both, on the full bar with burnouts counted on every cycle (at most 3 turn-offs per
torch). It costs 5% more wire (638k -> 669k) and 4% more blocks (1.71M -> 1.77M). The input class
keeps 53 rt of slack (in2reg 135 + apply 36 of a raw period of 224). One seed of one design; the
screen's mean for this case is -12%.

What moves: every new gpl placement at 3 or more layers (tpu8, tpu16 and tpu16b64 set
`place.layers: 4` in their farm files; on tpu16 the screen shows no change). What does not: 2D
placements, saved placements (`place.init`), p11, the suite (annealer) and `smoke.json` (2D). It
helps today's netlists as much as the recipe's, so it does not depend on proposal 1.

### 9.6 Cost

Routed, medians over the seeds both netlists have (section 7):

| design | cells | blocks 2D | blocks 4 layers | die 2D | die 4 layers |
|---|---|---|---|---|---|
| picorv32+macro | +1.5% | 2.01M -> 2.25M (+12%) | 1.52M -> 1.67M (+10%) | 1648x1120 -> 1648x1152 | 688x672 -> 704x688 |
| pico_soc_rf | +0.8% | 1.94M -> 2.05M (+6%) | 1.63M -> 1.72M (+6%) | 1360x1360 -> 1392x1376 | 720x720 -> 720x720 |
| SERV | -31% | 1.87M -> 1.44M (-23%) | 1.33M -> 1.06M (-20%) | 1408x1392 -> 1248x1248 | 704x704 -> 624x624 |
| pico_tdma8n_rf | +2.0% | 7.72M -> 7.78M (+1%) | not run | 2400x2400 -> 2432x2432 | not run |
| SHA-256 | -7.2% | 5.58M -> 5.14M (-8%) | 3.91M -> 3.90M (0%) | 2128x2112 -> 2064x2048 | 1072x1056 -> 1040x1024 |

Synthesis needs no more abc runs than before (SERV 598 -> 1, SHA-256 24 -> 1). Hard-pass failures did
not move outside the seeds' spread.

## 10. Open

1. **gpl's input arrival from the placement itself** (8.3).
   At sign-off it is `apply - high`, which comes from the hold plan of the routed clock. An estimate
   from the placement's own clock-skew model would replace the constant in 2D too, where 0, 60 and
   115 are each right for some design. Not built.
2. **A register whose output is also a port, and other nets that cross the die** (8.2): after the
   recipe the worst paths are one or two long nets with a handful of gates. That is placement and
   routing (where the flop sits between its loads; net topology), or duplicating the driver, not
   logic depth.
3. **The clock is 37% of what is left**: at 4 layers picorv32+macro's worst endpoints carry clock
   high 58 rt and skew 29 rt of a raw period of 237 (medians, 8.1). The H-tree (docs/clock_tree.md) was not run with
   the recipe.
4. **A recipe for designs that are not depth-bound** (tpu16, 6.1): the area pass (`dc2`) is worth
   10% of the cells there and its depth costs nothing. What is wanted is one script that keeps the
   area pass off the carries only; `dc2 -l`, a delay target for the mapper and the area script on
   our library do not give it (section 5, 6.1). Until then the choice is per design.
5. **The mapper relaxes every path to the design's worst delay.** The 64-bit counters are 11 levels
   as a block and 28 in picorv32, because 86 rt is allowed. Mapping without area recovery keeps the
   short paths short at 17% more cells, and the placed period does not move (254 / 176 against
   249 / 180, section 5).
6. **SHA-256's adders in series.** A hand-written carry-save round (experiment, not in the tree)
   reaches 138 rt of static depth against 203, and 120 with a Sklansky final adder. It is an
   arithmetic rewrite in front of the mapper; `synth -arith_tree` does not find it. Not placed or
   routed.
7. **Fewer cells on the CPUs at the same depth**: enable flops (`$_DFFE_PP_`, one abc run) give 3-4%
   fewer cells (picorv32+macro 5479, pico_soc_rf 5496), `&synch2` in place of `&dch` 5% fewer
   (5402, 5440), both at the recipe's static depth and, for `&synch2`, the same screens. Neither is
   routed.
8. **Yosys' result depends on how the session starts** (identifier order): the same commands give
   5675 or 5718 cells on picorv32+macro (86 or 83 rt). Differences of that size between two recipes
   are noise.
9. **Not routed**: pico_tdma8n_rf at 4 layers (the screens see no change there; its worst paths
   start in a memory macro, 8.4) and on more than one seed in 2D; SHA-256 in 2D on more than one
   seed; tpu16 and pico_lm_rf with the recipe (screens only, 6.1); picorv32+macro and SERV with the
   input arrival at 0; any design at 3 or at 5 to 8 layers with the recipe.
10. **Burnouts on every cycle.** The runs of section 7 counted them over 200 cycles (7.1). Sign-off counts
   every cycle since 2026-12-23 (docs/vanilla_compat.md). With it: pico_soc_rf with the recipe
   at 4 layers (9.1, 9.5), at most 3. SHA-256, which sits at 7 of 8 in the windows with both netlists: not
   run.

## 11. Reproduce

Tools: Yosys 0.70+360 with its bundled abc, iverilog (oss-cad-suite: `bin` and `lib` on PATH);
`PICORV32_V=<path>/picorv32.v` for the picorv32 designs. The flow binary for the runs of section 7 is
master 4078b1f; the two confirmations of 9.1 and 9.5 ran on this branch with master d305ebc merged.

    # netlists (OUT.json / .v / .stat / .ys / .log), static depth printed at the end
    python tools/synth/synth.py picorv32_macro OUT/picorv32_macro.keep            # the recipe
    python tools/synth/synth.py picorv32_macro OUT/picorv32_macro.area --recipe area
    python tools/synth/synth.py sha256 OUT/sha256.synch2 --abc synch2 --one       # a named variant
    python tools/synth/synth.py picorv32_macro OUT/p.sk --lcu sk                  # Sklansky carry
    python tools/synth/depth.py OUT/*.json --io                                   # section 3

    # the same netlists from the design folders
    SYNTH=depth RF=1 sh examples/rom/run.sh pico_soc          # pico_soc_rf_depth_synth.json
    (cd examples/serv && yosys -q -s synth_dffe_depth.ys)     # serv_seq_depth_synth.json

    # section 4
    sh tools/synth/equiv.sh TODAY.json OUT/serv.depth.json serv_rf_top
    sh tools/synth/verify.sh serv OUT/serv.depth

    # section 6: one placement problem per netlist, 16 gpl seeds
    agni-pnr place-export --config farm/designs/serv.yaml [--set place.layers=4] --netlist N.json --out P.json
    python tools/gpl/screen.py P.json SCREENS serv.keep.2d --seeds 1-16 --batch [-- --wall-w 1]   # --wall-w 1 with layers
    python tools/gpl/screen.py --table SCREENS serv.corpus.2d serv.keep.2d

    # section 7: routed, one run directory per seed
    agni-pnr flow --config farm/designs/serv.yaml --set design.netlist=N.json --set place.seed=1 \
        [--set place.layers=4] --set signoff.timing_report=12 --run-dir RUNS/keep_2d/serv_s1
    python tools/synth/runs_table.py --rows --floors today=RUNS/base_2d depth=RUNS/keep_2d

Data of this note (outside git): netlists `D:/agni-ops/synth/nl/<design>.<tag>.json` (`keep` = the
recipe; for SERV and SHA-256 `keep` = `depth` = one abc run, `*_split` = one run per domain),
placement problems `prob/`, screens `screen/`, routed runs `r/<tag>_<2d|l4>/<design>_s<seed>/`.
Today's 2D runs are `tmp/r/after` of the gpl-restarts worktree (the same code and defaults).
