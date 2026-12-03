# Stage 2: how to store and use NN weights in redstone (three-way study)

Branch `weights-3way` (from master ac6076f), 2026-12-03. Roadmap stage 2 experiment: one
16x16 layer `y = W x` with fixed weights from a seed, built three ways and run through the
full flow into MCHPRS. Then an extrapolation to stage 3/4 sizes.

Numbers marked **[M]** were measured in the runs below. Numbers marked **[E]** are estimates
made for this report from the measured ones (the formula is given next to each).

## 0. Bottom line

- **Hardwired weights (Taalas-style) win on throughput per block, but only while the layer is
  tiny.** A hardwired 16x16 layer computes all 256 MACs every cycle. Per block it is 2-4x
  faster than a ROM-fed design of the same precision **[M]**. But one int8 weight costs about
  127 cells and about 43k blocks. That is about 220x the blocks of the same weight in the ROM
  **[M]**. Ternary is about 24 cells (10k blocks) per weight and binary about 3.8 cells (1k blocks).
  The clock period also grows with die size, about 60 + side/4 rt **[M, fit]**.
- **ROM + MAC lanes is the only approach that reaches stage 3/4 sizes.** A weight in the ROM costs 18-25 blocks per bit **[M]**
  and it sits on the tier under the logic. Throughput is set by the lanes, not the weights.
  At equal block budget, a ROM-fed lane array beats hardwired logic once the layer has about
  0.7k (int8), 2.4k (ternary) or 1.3k (binary) weights **[E]**. Above about 10^4 weights,
  hardwired logic does not fit anything we can route or simulate.
- **Ternary weights with int8 activations are the best lane.** That is BitNet b1.58-style
  {-1, 0, 1} weights: a lane is an adder tree, not a multiplier. Per MAC/cycle it is 5x
  cheaper in blocks than an int8 multiply lane (31k vs 157k blocks) **[M]**. It needs 2 bits
  per weight in the ROM instead of 8, and runs at the same period (410-427 rt vs 435-468) **[M]**.
  The cost is accuracy. Post-training ternarisation of a random Gaussian layer keeps cosine
  0.90 to the float result (int8: 0.9999), and the argmax of 16 outputs agrees 63% of the time.
  So it needs quantisation-aware training.
- **In-ROM binary compute: binary XNOR/popcount lanes next to the ROM are the cheapest
  throughput of all** (2.9 MAC/rt per Mblock vs 0.014 for int8 ROM+MAC) **[M]**. But binary
  weights and activations lose the most (cosine 0.65, argmax 35%). **No custom macro.**
  Moving the XNOR onto the bit lines saves nothing, because the popcount adders absorb it. An
  AND-form lane (what a bit line gated by x_j gives) is *bigger*: 588 vs 441 cells,
  143k vs 108k blocks **[M]**. The popcount dominates, and it has to be logic.
- **Recommendation.**
  - Stage 2/3: build a weight-stationary array of ternary adder lanes, each fed by its own
    ROM slice, and keep one int8 MAC lane type for layers that need
    fidelity.
    Several macros per design have since landed on master (branch multi-macro, `pico_sa`:
    a 4x4 int8 weight-stationary array with one 16x32 ROM per row), so this design is the
    natural next step after `pico_sa`, with ternary lanes in place of its int8 MACs.
  - Hardwire only small fixed layers (≤ ~1k binary/ternary weights), and only where
    throughput matters.
  - Do not build a custom in-ROM compute macro.

## 1. Workload and designs

`examples/weights/gen.py` (seed 1) draws W (16x16) and activations from N(0,1) and quantises
them:
- int8: symmetric per tensor; activations clipped at 4 sigma;
- ternary: TWN, delta = 0.7 mean|w| per row, scale = mean of the kept |w|;
- binary: sign, scale = mean|w| per row.

For each design it writes the RTL, the ROM hex, a stimulus file, a testbench that records the
`.tv` from the RTL, and `<design>.ref.json` (expected outputs from a Python model).
`check.py` checks the RTL `.tv` against the Python reference, and `run.sh` checks that the
synthesised netlist reproduces the `.tv` exactly. Every design below passed both.

| design | approach | weights / activations | structure | MACs per cycle | cycles per vector |
|---|---|---|---|---|---|
| `hw8` / `hw8c` | 1 hardwired | int8 / int8 | x register, 16 constant dot products (`*` constants / explicit CSD shift-add), y register | 256 | 1 |
| `hw8c_r2` | 1 hardwired | int8 / int8 | 2 rows of `hw8c` (2x16 slice, full flow) | 32 | 1 |
| `hw3` | 1 hardwired | ternary / int8 | y_i = sum(+x_j) - sum(-x_j), zeros vanish | 256 | 1 |
| `hw1` | 1 hardwired | binary / binary | y_i = popcount(x XNOR w_i); XNOR with a constant is a wire or NOT | 256 | 1 |
| `mv8` | 2 ROM + MAC | int8 / int8 | `examples/rom/mac.v` (64x32 ROM, 4 int8 MAC lanes), 19-bit accumulators cleared each pass; x streams one per cycle | 4 | 64 |
| `tnr` | 2/3 ROM + ternary lanes | ternary / int8 | 8x64 ROM (2 rows x 16 weights x 2 bits per word), 2 lanes of 16 +-x adders | 32 | 8 |
| `bnr` | 3 ROM + XNOR/popcount | binary / binary | 4x64 ROM (4 rows per word), 4 lanes of XNOR + 16-input popcount | 64 | 4 |
| `bna` | 3 variant | binary / binary | as `bnr`, popcount(xnor) = 2 popcount(w AND x) - popcount(x) + (16 - popcount(w)) | 64 | 4 |

Yosys drops ROM bit columns that are constant over all words, so `bnr`'s 4x64 ROM is built
as 4x53 and `tnr`'s 8x64 as 8x59.

## 2. Results

Flow: `examples/rom/flow.sh DESIGN SEED OUT` with `DIR=examples/weights`. That runs
place-export, gpl (defaults), then `sim-mc-lockstep --sta`: route, DRC/ERC sign-off, hold
report, a clocked MCHPRS run with every pin compared to gate level every cycle, and the
vectors. Binary built from ac6076f. Logs are in `tmp/w3/` (gitignored); the run table in §5.

**Every row below except hw8c (16x16) [M]:** 0 failed nets after sink repair, 0 HARD DRC, 0 router violations, 0
hold violations, lockstep 0 cycles differ, MCHPRS ports equal the expected values, CHECK PASS.
The 16x16 hardwired int8 row is synthesis plus a route that had not finished (see §4.4).

| design | cells | ROM (blocks) | die | schem (x*y*z) | non-air blocks | period rt (s1 / s2) | MAC/rt | rt per vector | latency rt | hard-pass nets to negotiate | wall / peak |
|---|---|---|---|---|---|---|---|---|---|---|---|
| hw1 | 968 | - | 480² | 485x12x492 | 251,282 | 184 / 199 | 1.39 | 184 | 368 | 8 / 985 | 29 s / 81 MB |
| hw3 | 6,234 | - | 1600x1584 | 1605x12x1592 | 2,635,026 | 483 / 566 | 0.53 | 483 | 966 | 41 / 6363 | 364 s / 753 MB |
| hw8c_r2 (2x16) | 4,460 | - | 1360x1344 | 1362x12x1358 | 1,525,030 | 425 | 0.075 | 425 | 850 | 23 / 4589 | 164 s / 374 MB |
| hw8c (16x16 int8) | 32,472 | - | 3632² | not reached | ~11M [E] | not reached (fit: ~970 [E]) | (0.26 [E]) | | | 337 / 32601 (1,601 sinks) | hard pass 1 h 40 min; sink repair ~7 sinks/min, still running at handback (~1.9 GB) |
| mv8 | 2,390 | 64x32 (49,947) | 976² | 979x17x964 | 679,742 | 435 / 468 | 0.0092 | 27,840 | 28,275 | 8 / 2431 | 88 s / 289 MB |
| tnr | 2,915 | 8x59 (10,339) | 1088x1072 | 1091x17x1072 | 1,002,424 | 427 / 410 | 0.075 | 3,416 | 3,843 | 60 / 3103 | 191 s / 387 MB |
| bnr | 441 | 4x53 (5,379) | 336x320 | 340x17x312 | 108,073 | 204 / 212 | 0.31 | 816 | 1,020 | 12 / 511 | 31 s / 45 MB |
| bna | 588 | 4x53 (5,379) | 384x368 | 388x17x355 | 143,511 | 239 | 0.27 | 956 | 1,195 | 18 / 658 | 25 s / 57 MB |
| mac (examples/rom, calibration) | 2,367 | 64x32 | 976² | | | 301 (doc: 316) | | | | | 70 s / 288 MB |

Notes:
- **Period** is the run period of the clocked MCHPRS run: STA register/input paths, settled
  pins, hold-planned high time. MAC/rt, rt per vector and latency use the s1 period.
- **Latency** is from x captured to the last y of the vector:
  - hardwired: 2 edges;
  - mv8: 65 cycles (ROM read + 64 steps; the first 4 outputs are ready after 17);
  - tnr: 9 cycles; bnr: 5 cycles.
- Peaks are the agni-pnr working set sampled every 3 s by flow.sh, so short runs may read low.
  gpl (python/torch) is not included.
- **mv8 vs mac.** mac.v's 16-bit accumulators would overflow on a 16-term int8 dot product,
  so mv8's are 19 bits wide and are cleared at the start of each pass. That costs 435-468 rt
  against mac's 301 (rerun with the same binary). The int8 multiply-accumulate is the critical
  path in both.

**Synthesis only [M]** (`examples/weights/*_synth.stat`):

| design | cells | of which DFF | cells per weight |
|---|---|---|---|
| hw8 (16x16, `*` constants) | 37,450 | 448 | 146 |
| hw8c (16x16, CSD shift-add) | 32,472 | 448 | 127 |
| hw8_r2 / hw8c_r2 (2x16) | 5,187 / 4,460 | 168 | 162 / 139 |
| hw3 | 6,234 | 336 | 24.4 |
| hw1 | 968 | 96 | 3.8 |

For int8, the explicit CSD form beats Yosys' own constant-multiply folding by 13%. CSD needs
2.4 nonzero digits per weight, against 3.9 set bits in two's complement.
Zero weights vanish: 0.8% of the int8 weights and 42% of the ternary ones.

## 3. Accuracy versus float, and what binary/ternary lose

`examples/weights/accuracy.json`: 2000 fresh N(0,1) input vectors through the seed-1 layer,
each quantised result dequantised with its scales and compared with the float result.
This is post-training quantisation of a random layer, with no retraining. It is the
pessimistic case for ternary and binary: trained low-bit networks (TWN, XNOR-Net, BitNet b1.58)
recover most of the gap.

| scheme | used by | cosine to float | relative L2 error | argmax of 16 agrees | sign agrees |
|---|---|---|---|---|---|
| int8 W, int8 x | hw8*, mv8 | 0.9999 | 0.012 | 99.0% | 99.6% |
| ternary W, int8 x | hw3, tnr | 0.904 | 0.43 | 62.6% | 86.2% |
| binary W, int8 x | (not built) | 0.804 | 0.60 | 47.6% | 80.1% |
| binary W, binary x | hw1, bnr, bna | 0.654 | 0.76 | 35.1% | 72.4% |

What is lost:
- **Ternary** keeps the sign and drops magnitude: one scale per row, and the 42% smallest
  weights become 0.
- **Binary weights** also lose the zeros.
- **Binary activations** lose the input's magnitude as well: every x_j counts as ±1. That
  costs about as much again as binarising W.

int8 is effectively lossless at this size.

## 4. Analysis

### 4.1 Storage density (blocks per stored weight)

| precision | hardwired [M] | ROM [M] | ratio |
|---|---|---|---|
| int8 | ~43k (hw8c_r2: 1.53 M blocks / 32 weights, input flops included; 16x16 est. ~43k from 32,472 cells) | 8 bits x 24.4 = 195 (mv8 ROM 49,947 / 2048 bits) | ~220x |
| ternary | 10.3k (hw3) | 2 bits x 22 = 44 (tnr ROM 10,339 / 472 bits) | ~230x |
| binary | 982 (hw1) | 25 (bnr ROM 5,379 / 212 bits) | ~40x |

These small ROMs are periphery-heavy. A 256x32 ROM measured 26 blocks/bit, and a 2-D
organisation is estimated at about 18 (docs/mem_rom.md §1.4). The ROM also sits on the tier
under the logic, so it costs height, not logic die area.

### 4.2 Throughput per block (MAC/rt per million blocks) [M]

| precision | hardwired | ROM-fed | hardwired advantage |
|---|---|---|---|
| int8 | 0.049 (hw8c_r2) | 0.014 (mv8) | 3.6x |
| ternary | 0.20 (hw3) | 0.075 (tnr) | 2.7x |
| binary | 5.5 (hw1) | 2.9 (bnr) | 1.9x |

At 16x16, hardwired logic is the faster use of blocks at every precision. Ternary is about 4x
better than int8 per block, and binary another 25x.

### 4.3 Why hardwired logic stops winning (period grows with the die)

The hardwired designs are wire-bound. Each x_j is broadcast to every row, and each row's sum
spans the array. Period against die side **[M]**:
- hw1: 480, 184-199 rt;
- hw8c_r2: 1360, 425 rt;
- hw3: 1600, 483 rt;
- hw8c 16x16: die 3632², the fit predicts ~970 rt (not measured, see §2).

A fit: **P_h ≈ 60 + 0.25 x side rt**, with side = sqrt(N x die area per weight).
Die area per weight [M]: 900 (binary), 9.9k (ternary), 52k (int8, the 16x16 hw8c die / 256).

A ROM-fed lane keeps its period if the array is systolic: activations hop between neighbours,
and every lane reads its own ROM slice. Compare the two at the same block budget (the hardwired
design's, N x b_h). The ROM side spends almost all of it on lanes: L ≈ N x b_h / b_L lanes.
- b_h = hardwired blocks per weight; b_L = blocks per MAC/cycle of a lane (lane blocks
  without the ROM, divided by MACs per cycle).
- Measured b_L: int8 157k, ternary 31k, binary 1.6k.
- Then throughput(hardwired) / throughput(ROM) = P_r x b_L / (P_h(N) x b_h).
- Hardwired wins while P_h(N) < P_r x b_L / b_h.

| precision | P_r x b_L / b_h | P_h reaches it at side | crossover N **[E]** |
|---|---|---|---|
| int8 | 435 x 157k / 43k ≈ 1590 rt | ~6.1k | **~700 weights** |
| ternary | 427 x 31k / 10.3k ≈ 1290 rt | ~4.9k | **~2.4k weights** |
| binary | 208 x 1.6k / 982 ≈ 340 rt | ~1.1k | **~1.3k weights** |

Caveats on this crossover:
- It assumes the ROM side has the bandwidth. Each int8 lane needs 8 bits per cycle, and
  today's macro gives one 64-bit word per access, with one macro per design.
- It also assumes ROM access stays under the lane period (column mux, docs/mem_rom.md §1.3).
- Below the crossover, hardwired logic only wins if it fits at all (next section).

### 4.4 Feasibility caps

- **Place and route [M].** The largest designs routed to CHECK PASS before this study had
  12.9k cells (SHA-256, ~12 min, 1.6 GB). The 16x16 hardwired int8 layer (32,472 cells, 32,601 nets) needed 1 h 40 min for the hard pass alone and left 337 nets / 1,601 sinks to repair (2x16 slice: 23 / 26; picorv32: ~40); repair ran at ~7 sinks/min, so a full run is several hours **[M]**.
  - int8 hardwired: one 16x16 layer (256 weights) is already 32k cells.
  - ternary: about 500 weights per 13k cells; binary: about 3.4k.
- **Blocks [E].** CraftGPT, the hand-built 5.1M-parameter reference, is about 439M blocks.
  Hardwired logic at that block count holds about 10k int8, 43k ternary or 450k binary weights.

### 4.5 Stage 3/4 extrapolation [E]

Assumptions:
- ROM at 18-25 blocks/bit; lanes at the measured b_L and P_r; hardwired at the measured b_h,
  with P_h from the fit.
- "Pass" = every weight used once (one layer-vector product, or one token through a model of
  N weights).

| N weights | ROM blocks int8 / ternary / binary | hardwired blocks int8 / ternary / binary | ROM-fed pass time | hardwired pass time |
|---|---|---|---|---|
| 256 (this study) | 50k / 10k / 5k [M] | 11M / 2.6M / 0.25M [M] | int8 4 lanes 27.8k rt [M]; ternary 32 MAC/cycle 3.4k rt [M] | 184-483 rt [M]; int8 ~970 [E] |
| 4k | 0.6-0.8M / 0.15-0.2M / 0.07-0.1M | 176M / 42M / 4M | ternary, 8 lanes (128 MAC/cycle, ~4M blocks of lanes): 32 cycles ≈ 14k rt | int8 ~3.7k rt (out of P&R reach); binary ~550 rt |
| 64k | 9-13M / 2.3-3.2M / 1.2-1.6M | 2.8G / 0.66G / 63M | ternary, 64 lanes (1024 MAC/cycle, ~32M blocks): 64 cycles ≈ 27k rt | binary ~2k rt, 0.25M cells |
| 1M | 144-200M / 36-50M / 18-25M | 43G / 10G / 1G | ternary, 64 lanes: 1k cycles ≈ 0.42M rt; int8, 64 lanes (10M blocks): 16k cycles ≈ 7M rt | binary ~7.6k rt, but 3.8M cells and 1G blocks |
| 5M (CraftGPT size) | 0.7-1.0G / 180-250M / 90-125M | 215G / 52G / 5G | ternary, 256 lanes (4k MAC/cycle, ~130M blocks): 1.2k cycles ≈ 0.52M rt | not buildable |

Which approach wins where:
- **< ~1k weights, throughput-critical, fixed:** hardwired binary/ternary (a classifier head,
  a demo net). Int8 hardwired only below ~200 weights, because of P&R.
- **~1k to ~10^5 weights:** ROM + lanes. Ternary lanes give 5x more MACs per block than int8.
  Binary lanes give another ~40x if the net is trained binary.
- **≥ 10^5 weights (stage 3/4):** ROM + lanes only.
  - The pass time is set by the lane count and the period.
  - The block count is set by the ROM: 18-25 blocks/bit, so ternary weights halve to quarter it
    against int8.
  - At 5M ternary weights the ROM alone is 180-250M blocks, the same order as CraftGPT's 439M
    for the whole machine.

### 4.6 In-ROM compute: sketch and verdict

The obvious in-ROM binary cell gates a bit line by x_j (an AND), or stores dual-rail w/~w with x_j
selecting the rail (an XNOR, the register file's comparator read gate). Either saves the
XNOR stage next to the ROM. The measurements say this is not worth a macro:
- **The XNOR is already almost free.** bnr has 151 `$_XOR_` cells for 64 XNORs plus four
  16-input popcounts. ABC merges the XNOR into the first full-adder level of the popcount.
- **The AND form is worse.** `bna` computes `2·popcount(w∧x) − popcount(x) + (16 − popcount(w))`,
  which is exactly what x-gated bit lines would deliver. It is bigger and slower than `bnr`:
  - cells: 588 vs 441;
  - blocks: 143k vs 108k;
  - period: 239 vs 204 rt.

  It needs the shared popcount(x), a per-row constant mux and a final subtract **[M]**.
- **Dual-rail storage doubles the array** (+12 blocks² per bit), so it only pays off for very
  shallow ROMs (fewer than ~10-16 rows per lane **[E]**). Weight ROMs at scale are deep.
- **Redstone has no cheap analog accumulate.** Signal strength combines by max, not sum, so a
  popcount (or any sum) has to be adders in logic.

So no macro was probed. The remaining in-ROM lever is density, not compute: R1x2 two-plane ROM
(6 blocks²/bit) or the analog container cell (4 bits per cell), docs/mem_rom.md §1.1.

### 4.7 Side finding: the comparator XOR cell

XOR-heavy logic (adders, popcounts) dominates every lane here. The classic `$_XOR_` is 7x18;
the comparator alternate (`AGNI_CELL_XOR=cmp`, 7x7) would cut the footprint a lot. A test run of
hw1 with it fails sign-off: 586 HARD `DRC.SUP.1`, comparators resting on air
(`tmp/w3/runs_xc/hw1_s1.log`). Giving that cell its support blocks is a cheap library
follow-up. It is not done here.

## 5. Commands, logs, reproduction

```sh
cd examples/weights && python gen.py            # seed 1, 16x16; --rows 2 --suffix _r2 --only hw8,hw8c for the slice
# per design (yosys/iverilog in PATH; on this machine oss-cad-suite/lib must precede bin in PATH):
HEAVY_LANE=light HEAVY_PEAK_GB=0.5 tmp/heavy.sh sh examples/weights/run.sh DESIGN
# full flow (from the repo root):
BIN=<agni-pnr> DIR=examples/weights HEAVY_PEAK_GB=<0.3-1.0> tmp/heavy.sh bash examples/rom/flow.sh DESIGN SEED OUT
python examples/weights/schem_stats.py OUT/<top>_maze_clocked.schem   # size and block counts
```

HEAVY_PEAK_GB used: 0.3-0.6 for hw1/bnr/bna/mv8/tnr, 0.9-1.0 for hw8c_r2/hw3, 5 for hw8c.
Logs (in the worktree, gitignored):
- flow summaries: `tmp/w3/flow_<design>_s<seed>.out`;
- full logs: `tmp/w3/runs/<design>_s1.log`, `tmp/w3/runs2/<design>_s2.log`,
  `tmp/w3/runs_mac/mac_s1.log`;
- synthesis: `tmp/w3/syn_<design>.log`.

Route state hashes (s1):

| design | hash |
|---|---|
| bnr | 4e3d093acf7928b0 |
| hw1 | 641fbda5ced626b4 |
| hw3 | 9efb9943949a80d7 |
| hw8c_r2 | 38a04e2c1f6862b7 |
| mv8 | 7218167aefe6eac4 |
| tnr | c5fc0e3555a7cb8b |

GPU gpl is not bit-reproducible at a fixed seed, so reruns can differ.

No flow code changed. `examples/rom/flow.sh` only gained the `DIR` variable (default
`examples/rom`, so existing uses are unchanged).
