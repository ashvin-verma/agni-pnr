# A ternary systolic array next to picorv32

Branch `ternary-sa` (from master e5e302b, 2026-12-03). The ternary successor of `pico_sa`
(docs/multi_macro.md §3), as recommended by docs/weights_3way.md §0: a weight-stationary array
of BitNet b1.58-style processing elements. Weights are in {-1, 0, +1}, 2 bits each, in per-row
ROMs; activations are int8; partial sums are wider. The coprocessor has the same MMIO interface as
`pico_sa`. Built at 4x4 and 8x8. No Rust changed.

## 0. Bottom line

- **4x4 ternary next to picorv32**: 8,636 cells (int8 `pico_sa_rf`: 15,763), 2.93M blocks
  (int8: 5.05M), die 1840x1824 (int8: 2496²), period 682 / 673 rt on gpl seeds 2 / 1 (int8: 827 / 864).
- **8x8 ternary fits** in about the same area as the int8 4x4: 16,274 cells, 4.73M blocks, die
  2528², period 865 / 971 rt (seeds 2 / 1). It has 4x the MACs per cycle (64 against 16) at
  1.0-1.1x the int8 period.
- **The array alone** (SoC minus `pico_soc_rf`, the same CPU + RF macro + program ROM): about
  51k blocks per MAC/cycle at 4x4 and 41k at 8x8, against 183k for the int8 array. The 3.6-4.5x
  matches the lane study's 5x (31k vs 157k).
- **Peak MAC/rt per million blocks** (whole SoC, slower seed): 0.0080 (4x4) and 0.0133 (8x8;
  0.0156 on s2) against 0.0037 for int8: 2.2x and 3.6x (4.1x seed for seed on s2). The 8x8 gains more because the CPU's fixed 2.1M blocks are shared over
  4x the MACs.
- **The CPU still feeds the array**: one ACT store every 29 cycles (4x4) or 43 cycles (8x8; two
  stores per vector), so the program runs at 2-3% of the array's peak. The DMA (branch `sa-dma`)
  is the fix; `ts_array` has `sd_array`'s ports and timing (section 2.3).

## 1. Design (`examples/rom/tsa.v`, `pico_tsa.v`)

### 1.1 Processing element (`ts_pe`)

- **Weight encoding**: 2 bits, as `examples/weights/tnr`. Bit 0 = nonzero, bit 1 = negative:
  `00` = 0, `01` = +1, `11` = -1. `10` also reads 0 and is never written.
- **Datapath**: `po <= pi + sext(xm) + cin`, where `xm = w0 ? (w1 ? ~x : x) : 0` and
  `cin = w0 & w1`. So -x is `~x + 1`, and the +1 is the adder's carry-in. A PE is a
  conditional inverter and one PW-bit adder; there is no multiplier.
- **Widths**: x is DW = 8 bits. A partial sum is PW = DW + clog2(N) + 1 bits, enough for
  |y| <= N x 128: 11 bits at 4x4 and 12 at 8x8. The int8 PE uses 18.
- **Registers**: a 2-bit stationary weight, x (8 bits, passes east) and the partial sum (PW bits,
  passes south). They have a synchronous reset, like `sa_pe`.
- **Cost**: synthesis of the array alone (`ts_array`, skew registers included) gives 1,856 cells
  for 4x4 (116 per PE), 7,937 for 8x8 (124) and 32,682 for 16x16 (128). About 24 of each PE's
  cells are flops. The int8 `sa4` is 10,053 cells, about 580 per PE.

### 1.2 Array (`ts_array`) and coprocessor (`tsa`)

- **`ts_array #(N, DW, PW)`**: the same structure, ports and timing as `sd_array` in branch
  `sa-dma`'s `sa_dma.v`. Only `wd` differs: 2 bits per weight (2N bits per row) instead of DW.
  - Row i's activation is skewed by i + 1 registers.
  - x moves one PE east per cycle and the partial sums move one PE south per cycle.
  - For a vector injected (`xv`) in cycle s, column j's sum is on `y` in cycle s + N + 1 + j.
  - Idle cycles carry x = 0.
- **`tsa #(N, DW, AW, WPFX)`**: the `sa4` coprocessor generalised to N.
  - One 16 x 2N ROM per row (`ts_wrom`, `WPFX_w<ii>.hex`): word k holds row i's N weights of set k.
  - WSEL registers the ROM address, and the PEs load the ROM word two edges later.
  - N column accumulators of AW = 24 bits add the bottom row every cycle.
- **ROM shapes**: 4x4 uses four 16x8 ROMs (65x11x107 blocks each, access 32 rt). 8x8 uses eight
  16x16 ROMs (89x11x107, access 34 rt). The int8 array used four 16x32 ROMs (access 38 rt).

### 1.3 SoC and program (`pico_tsa.v`, `pico_tsa4.v`, `pico_tsa8.v`, `tsa_prog.py`)

- **SoC**: picorv32, the 256x32 instruction ROM and the coprocessor on the native bus, as in
  `pico_sa.v`. The `_rf` netlist keeps the CPU register file for the register-file macro. That
  makes 6 macros at 4x4 and 10 at 8x8.
- **MMIO** is `pico_sa`'s map, with one addition for N > 4:

  | address | access | function |
  |---|---|---|
  | 0x1000_0000 | store | OUT |
  | 0x1000_0010 | store | WSEL |
  | 0x1000_0014 | store | ACT: x0..x3, and injects the vector |
  | 0x1000_0018 | store | CLR |
  | 0x1000_0020 + 4j | load | ACCj |
  | 0x1000_0080 + 4b | store | stages activation word b = x[4b..4b+3], b >= 1, before the ACT store |

- **Program and expected results**: `tsa_prog.py N` writes the program, the weight ROMs and
  `pico_tsaN.exp`. The expected stores come from integer ternary matrix arithmetic in Python, not
  from the RTL.
  - Weights: sets 0-12 are TWN-ternarised Gaussian rows (delta = 0.7 mean|w|; 37-38% zeros),
    set 13 is a checkerboard, set 14 is all +1 and set 15 is all -1.
  - Six jobs, 23 vectors in all. They include the corners: all -128 through all -1 and all +1
    (|y| = 128 N per vector, the PW bound), all 127, and alternating -128 / 127.
  - Each job ends with the N column results. Then come a checksum and 123456789: 26 stores at 4x4,
    50 at 8x8.
- **Testbench**: `pico_tsa_tb.v` (generic; `TOP` / `NAME` defines) checks every store and records
  `pico_tsaN.tv`. `run.sh pico_tsaN` runs the RTL testbench, synthesis, and the synthesised netlist
  under iverilog against the same `.tv`.

## 2. Results

Binary: this branch, which is master e5e302b, unmodified (`target-tsa/agni-tsa*.exe`).
- Flow: `AGNI_MEM_MACRO=1 bash examples/rom/flow.sh pico_tsaN_rf SEED OUT`. That runs place-export,
  gpl (defaults), and `sim-mc-lockstep --sta`: route, DRC/ERC sign-off, hold plan, the gate-level
  vectors, and MCHPRS on a real clock with every pin compared to gate level every cycle.
- Every row has 0 failed nets after sink repair, 0 HARD DRC (0 violations of any class), 0 router
  violations and 0 hold violations. Lockstep is clean, the gate-level vectors all pass, and CHECK PASS.
- Before the flow: RTL TB PASS (26 / 50 stores), and the synthesised netlist reproduces the RTL `.tv`.

| run | cells (DFF) | macros | die | schem | non-air blocks | hard-pass failed -> repair | reg2reg / high | period | cycles, lockstep | wall / peak | route hash |
|---|---|---|---|---|---|---|---|---|---|---|---|
| pico_tsa4_rf s2 | 8,636 (1,089) | RF + ROM 256x32 + 4x ROM 16x8 | 1840x1824 | 1844x21x1821 | 2,931,597 | 32 -> 0 | 330 / 126 | **682 rt** | 1875, 0 of 1876 differ (26,356 pins) | 541 s / 1.07 GB | 71dce47e4897dd50 |
| pico_tsa4_rf s1 | 8,636 (1,089) | same | 1840x1824 | 1843x21x1820 | 2,948,023 | 16 -> 0 | 346 / 132 | **673 rt** | 1875, 0 of 1876 differ | 552 s / 1.07 GB | abd252839c555db0 |
| pico_tsa8_rf s2 | 16,274 (2,449) | RF + ROM 256x32 + 8x ROM 16x16 | 2528x2528 | 2531x21x2522 | 4,733,634 | 76 -> 0 | 435 / 54 | **865 rt** | 3085, 0 of 3086 differ (49,532 pins) | 916 s / 1.89 GB | 09883b8945efd55a |
| pico_tsa8_rf s1 | 16,274 (2,449) | same | 2528x2528 | 2531x21x2520 | 4,973,802 | 46 -> 0 | 473 / 117 | **971 rt** | 3085, 0 of 3086 differ (49,532 pins) | 933 s / 1.92 GB | 240c44464cfcf75f |

Period bound:
- 4x4 is bound by input paths (resetn): s2 682 against 642 for register paths, s1 660 against 650
  (run period 673). The high time (126-132) is set by hold.
- 8x8 s2 is bound by input paths (845; register paths 711), s1 by both (971 / 929). The clock
  arrives over 2..406 rt across the 2528 die.
- This is the same limit `pico_sa` had (docs/multi_macro.md §5). The arrays' own reg2reg is not
  the bound.

### 2.1 Comparison with the int8 array

`pico_sa_rf` is from docs/multi_macro.md (s1 864 rt, s2 827 rt). Its blocks are measured on the s2
schem (`tmp/mm/psa` of the multi-macro worktree, examples/weights/schem_stats.py).
- "Array" = the SoC minus `pico_soc_rf`: 5,673 cells and 2,121,322 blocks (s1 schem). That is the
  same picorv32 + RF macro + 256x32 program ROM.
- Peak = one vector per cycle (N² MACs per cycle). CPU-fed = the programs' measured ACT spacing:
  29 cycles per vector for the 4-wide designs, 43 for 8x8. MAC/rt uses the slower seed's period.

| design | cells | array cells | blocks | array blocks | die | period (s1 / s2) | MAC/cycle | peak MAC/rt | peak MAC/rt per Mblock (SoC / array) | array blocks per MAC/cycle | CPU-fed MAC/rt |
|---|---|---|---|---|---|---|---|---|---|---|---|
| pico_sa_rf (int8 4x4) | 15,763 | 10,090 | 5.05M | 2.93M | 2496² | 864 / 827 | 16 | 0.0185 | 0.0037 / 0.0063 | 183k | 0.00064 |
| pico_tsa4_rf (ternary 4x4) | 8,636 | 2,963 | 2.93M | 0.81M | 1840x1824 | 673 / 682 | 16 | 0.0235 | 0.0080 / 0.029 | 51-52k | 0.00081 |
| pico_tsa8_rf (ternary 8x8) | 16,274 | 10,601 | 4.73M | 2.61M | 2528² | 971 / 865 | 64 | 0.066 (s2 0.074) | 0.0133 / 0.023 (s2 0.0156 / 0.028) | 41-45k | 0.00153 |

What the weights cost:
- **ROM bits per weight**: 2 instead of 8. The 4x4 ROMs hold 512 bits (int8: 2048). The 8x8 ROMs
  hold 2048 bits for 1,024 weights.
- **ROM blocks**: four 16x8 ROMs are about 21k placed blocks, against about 33k for four 16x32
  (multi_macro.md). These ROMs are periphery-bound, so a quarter of the bits costs only about
  0.6x the blocks.
- **Accuracy**: unchanged from docs/weights_3way.md §3. Ternary needs quantisation-aware
  training; post-training ternarisation keeps cosine 0.90.

### 2.2 Scaling with N

| N | SoC cells | array-only synth (`ts_array`) | cells per PE | die | blocks | period | peak MAC/rt |
|---|---|---|---|---|---|---|---|
| 4 | 8,636 | 1,856 | 116 | 1840x1824 | 2.93-2.95M | 673-682 | 0.0235 |
| 8 | 16,274 | 7,937 | 124 | 2528² | 4.73-4.97M | 865-971 | 0.066-0.074 |
| 16 | ~46k [E] (`tsa` 41,120 + 5.7k CPU) | 32,682 | 128 | ~4.2k² [E] | ~12M [E] | ~1.2-1.4k [E] | ~0.2 [E] |

- **Cells** grow as N² (8 bits more of skew and 1 more partial-sum bit per doubling; per PE
  116 -> 124 -> 128).
- **Die side** grows about as the square root of the cells (1.37x from N = 4 to 8 for 1.88x the
  cells).
- **The period grows with the die**, through clock arrival spread and resetn fan-out, not through
  the PE: 673-682 -> 865-971 rt here (reg2reg 330-346 -> 435-473). The array's reg2reg is set by one PW-bit adder plus wire, not by N,
  as in a real systolic array.
- **Peak MAC/rt still grows about 3x per doubling** of N (4x the MACs, 1.3-1.4x the period).
- **16x16** [E] would be about 46k cells: above the 32k-cell hw8c layer that did not finish routing
  in hours (docs/weights_3way.md §4.4). Not attempted. Options are in section 3.

### 2.3 Behind the DMA (branch `sa-dma`)

`ts_array` keeps `sd_array`'s ports (`clk, resetn, ld, wd, xv, x, y`), parameters `(N, DW, PW)`
and timing (column j at s + N + 1 + j). To put it behind `sd_dma`:
- the row ROMs become `16 x 2N`: `sd_wrom #(.W(2 * N))`, with `wq` of width 2N² instead of N²·DW;
- PW becomes DW + clog2(N) + 1. The result RAMs sign-extend y_j to 32 bits, so nothing else changes.

This is two lines in `sd_dma`, or a `TERNARY` parameter there. It is not done here, because that
file belongs to `sa-dma`.

## 3. Design fork: what next for the ternary array

1. **Put it behind the DMA (recommended next).** CPU feeding wastes 97-98% of the array: 29-43
   cycles per vector against 1. Once `sa-dma` lands, the DMA streams one vector per cycle. Then
   8x8 ternary gives 64 MAC/cycle at 865-971 rt, 0.066-0.074 MAC/rt, for about the int8 4x4's
   blocks: 100x the CPU-fed int8 rate.
   Small change, large win.
2. **8x16 or 16x8 instead of 16x16.** Half the 16x16 cost (~25k cells total), within the
   proven 16k-cell P&R range only with sharding. Rectangular arrays keep the CPU fraction low.
3. **Cheaper PE.** Drop the synchronous reset on x / partial-sum registers (idle x = 0 and the
   skew registers' reset flush them in N cycles; CLR precedes every job): about 20 AND cells of
   ~116 per PE (~17%). Or keep the partial sum in carry-save form and resolve per column:
   fewer XOR levels per PE but 2x the south-flowing flops. Both are small next to (1).
4. **Fix the period, not the PE.** The bound is resetn input paths and clock spread across the
   die, as for every large design here. A registered / tree-buffered reset or a clock spine tuned
   for tier macros helps every design.

Recommendation: (1), then (3) as a cheap follow-up; (2) once the DMA's buffers are banked for it.

## 4. Commands, logs

```sh
# RTL TB + synthesis (RF kept for the macro) + synthesised netlist vs RTL (from the worktree root):
export PATH=<oss-cad-suite>/lib:<oss-cad-suite>/bin:$PATH PICORV32_V=C:/.../picorv32.v RF=1 TMPDIR=$PWD/tmp
HEAVY_PEAK_GB=1 tmp/heavy.sh sh examples/rom/run.sh pico_tsa4     # or pico_tsa8
# full flow:
AGNI_MEM_MACRO=1 BIN=<agni-pnr> HEAVY_PEAK_GB=1.5 tmp/heavy.sh bash examples/rom/flow.sh pico_tsa4_rf SEED OUT
AGNI_MEM_MACRO=1 BIN=<agni-pnr> HEAVY_PEAK_GB=2.2 tmp/heavy.sh bash examples/rom/flow.sh pico_tsa8_rf SEED OUT
python examples/weights/schem_stats.py OUT/pico_tsaN_maze_clocked.schem
```

Logs (in the worktree, gitignored):
- flow summaries: `tmp/tsa_flow{4,8}_s{1,2}.out`;
- full logs: `tmp/tsa/r{4,8}s{1,2}/pico_tsa{4,8}_rf_s{1,2}.log`;
- array-only synthesis: `tmp/syn/` (`syn.sh`; `tsa{4,8,16}.stat`, `tsarr{4,8,16}.stat`, `sa4.stat`).
