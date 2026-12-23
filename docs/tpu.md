# A TPU-like accelerator (roadmap stage 3)

Branch `tpu` (from master 4078b1f, 2026-12-17). Stage 2 ended with a DMA engine that streams an
on-die buffer through a ternary systolic array while a picorv32 queues descriptors
(docs/sa_dma.md). This stage removes the CPU from the machine, in the spirit of TPU v1: a
controller that executes instructions from a ROM owns the array. It loads weight tiles, multiplies
tiles of a unified buffer by them, accumulates, applies bias + ReLU + shift + clamp, writes the
activations back to the unified buffer and puts the argmax of the last layer on a host port.

`tpu16` (16x16 array, 19,357 cells, 18 macros) classifies a batch of 32 MNIST test images from
reset in 247 clocks with only clk and resetn driven. Routed on four layers and signed off in
MCHPRS at **263 rt** (§5; gpl seed 1, seed 2 is 259 rt): 7.7 clocks and **2,030 rt per image**,
against 316,160 for the fast MNIST demo (156x) and 540,960 for its baseline (266x), at
9137 / 10000 test accuracy against their 8501.

Files: `examples/tpu/` (`tpu.v` the RTL, `tpu16.v` / `tpu8.v` the two builds, `tpu_prog.py` the
integer reference + assembler + scheduler, `tpu_tb.v`, `train.py`, `run.sh`),
`farm/designs/tpu16.yaml`, `farm/designs/tpu8.yaml`.

## 1. Architecture

```
 instruction ROM 16x40 --> dispatcher --+--------- go_mm ---------+------- go_act -------+
                                        |                         v                      v
 host ROM 128x48 (32 images x 4 tiles) -+--> 16 x 16 ternary  --> accumulators        ACT unit
 unified buffer, 2 RF (32 rows x 16 x 4b)+   systolic array       4 RF (32 rows x     (row counter)
        ^                                    ^        ^           16 columns x 8b)       |
        |                           weight ROMs    token          ^ bias ROMs 2 x 4x64   |
        |                           8 x (8 x 64)   (tile load)                           v
        +---- clamp(acc >> s, 0, 15) <---------------------------- accumulator row ------+--> argmax
                                                                                 out_valid, out_idx,
                                                                                 out_class, out_score
```

| unit | what it is | macros (tpu16) |
|---|---|---|
| dispatcher | `pc`, an instruction register and an 8-bit delay counter | instruction ROM 16x40 |
| host | the batch: tile t of image b at word 32 t + b, 16 pixels of 3 bits | host ROM 128x48 |
| MM unit | source / destination row counters; issues one source row per cycle | |
| array | N x N weight-stationary ternary PEs (`tp_array`, `tp_pe`); x moves east, partial sums move south | weight ROMs: 8 words (tiles) x 64 bits, one ROM per two array rows (8 ROMs) |
| accumulators | row = image, column = output; a row is `bias + sum over the layer's tiles`, mod 2^8 | 4 RF macros (4 columns x 8 bits per 32-bit word), bias ROMs 2 x (4 x 64) |
| ACT unit | reads one accumulator row per cycle: `clamp(acc >> s, 0, 15)` into the unified buffer, or the argmax of columns 0..9 to the host port | |
| unified buffer | row = image, 16 activations of 4 bits; the next layer's source | 2 RF macros |

18 macros: 6 register files (32x32 2R1W, the only RAM shape the flow has) and 12 ROMs. The 8x8
build (`tpu8`) is the same RTL with N = 8: 3 RF + 5 ROM.

### 1.1 Instructions and the static schedule

40-bit instructions, 16 of them:

| op | fields | does |
|---|---|---|
| MM | sel (host ROM / unified buffer), src, len, dst, first, bsel, ldw, wset | multiplies `len` source rows starting at `src` by weight tile `wset` (loaded just ahead of the first row if `ldw`) and adds the products to accumulator rows `dst..`; with `first` the row starts from bias set `bsel` instead of its old value |
| ACT | row, len, dst, wr, out, sh | reads `len` accumulator rows from `row`; `wr`: writes `clamp(acc >> sh, 0, 15)` to unified-buffer rows `dst..`; `out`: argmax to the host port |
| HALT | | `done` = 1 |
| NOP | | (a wait longer than 256 cycles) |

Every instruction also carries **its own dispatch delay** (8 bits): the dispatcher counts it down
and fires. There are no handshakes, no status flags and no branches: `tpu_prog.py` knows every
latency of the machine and writes a schedule in which nothing reads a row before it is written.
MM and ACT are separate units that run side by side: an ACT is dispatched as soon as its *first*
row is ready and then follows the MM that produces its rows one cycle behind, row for row, and
the next layer's MM follows that ACT the same way.

Latencies the scheduler uses (d = the dispatch cycle of an instruction, k = the row):

| event | cycle |
|---|---|
| MM presents source row k (memory address) | d + 1 + k |
| that row's sums are readable in the accumulators | d + 1 + k + 2N + 2 |
| ACT presents accumulator row k | d + 1 + k |
| that row is readable in the unified buffer | d + 1 + k + 3 |
| that row's class is on the host port | d + 1 + k + 2 + ceil(log2(classes)) |
| a weight load or a bias-start tile after the one before | >= 2N - 1 cycles later |

The program for the three-layer model of §2 is 10 instructions (cycles count from the boot
dispatch, 2 clocks after reset release):

```
  d=   2 mm  host rows   0.. 31, tile 0, start from bias 0   layer 1: 64 inputs = 4 tiles of 16
  d=  34 mm  host rows  32.. 63, tile 1
  d=  66 mm  host rows  64.. 95, tile 2
  d=  98 mm  host rows  96..127, tile 3
  d= 132 act rows 0..31 >> 1 -> unified buffer               follows tile 3 row for row
  d= 135 mm  buffer rows 0..31, tile 4, start from bias 1    layer 2, follows the act
  d= 169 act rows 0..31 >> 1 -> unified buffer
  d= 172 mm  buffer rows 0..31, tile 5, start from bias 2    layer 3
  d= 206 act rows 0..31 -> argmax -> host port               results in cycles 213..244
  d= 244 halt                                                 done in cycle 245
```

The array takes a new row in 192 of those 245 cycles (6 tiles x 32 rows). The four tiles of
layer 1 run back to back: a tile's first row follows the last row of the tile before it without
a bubble.

### 1.2 Why no CPU

The call was "picorv32 issuing instruction blocks, or the controller running its own instruction
ROM". The ROM, for three reasons:

1. **The clock.** Every picorv32 SoC here runs at 480-971 rt because of the CPU's own register
   paths (reg2reg 330-470 rt) and resetn fan-out (docs/ternary_sa.md §2, docs/sa_dma.md §4). The
   TPU's longest path is one 8-bit adder (logic depth 14 cells). With the CPU on the die the
   accelerator would run at the CPU's period, 2-4x slower, for a host that executes ten
   instructions per batch. The fast MNIST demo showed the same thing from the other side: its
   smarter sequencer cut the clocks per image 3.0x (1127 -> 380) and lost 1.7x of that to the
   period (480 -> 832 rt).
2. **Area.** picorv32 + its register file + a program ROM is 5.7k cells and 2 macros (this whole
   design is 19.4k cells), to replace a 16-word ROM and an 8-bit counter.
3. **Nothing in the inner loop needs a decision.** The schedule is static, so the host's three
   jobs (deliver the batch, deliver the program, take the results) are a ROM, a ROM and a port.

Putting a CPU back as the host does not touch the TPU core: the host ROM becomes a RAM the CPU
fills (sa_dma's buffer), the instruction ROM a small RAM or queue it writes, the host port a
register it reads. That is the stage-4 interface (§6).

### 1.3 What keeps every path short

- **Static schedule**: the controller is a ROM, a down-counter and two row counters. No
  comparison against a status, no queue, no FSM with more than "busy".
- **Registered strobes**: the dispatch strobes (`go`, `go_mm`, `go_act`) are decoded one cycle
  early and registered, and each unit's busy flag is a flop, so no decode fans out to a unit.
- **resetn drives one flop** (`rst`). The array, the skew registers and the delay lines have no
  reset at all: they flush from their inputs before the first row can reach a RAM.
- **Macros between flops**: every macro pin is a flop's output; every macro output ends in a flop
  or one 2:1 mux.
- **Token weight load**: a one-bit token enters the array with a tile's first row and runs one
  cycle ahead of it along every array row; each PE latches its weight from the ROM word as the
  token passes. There is no global load net and no drain between tiles; the weight ROMs only have
  to hold their word for 2N - 1 cycles.
- **Bias by token too**: each accumulator group latches its biases when a second token in the
  delay line (the first row of a bias-start tile) reaches it, so the bias ROM address can change
  for the next layer while earlier rows are still in the array.
- **Pipelined tail**: accumulator read, add and write are three stages; the activation is one
  stage; the argmax tournament is one stage per level.

### 1.4 The array and the PE

`tp_pe`: a 2-bit weight register, the east-moving activation (4 bits), the load token and the
south-moving partial sum `po <= pi + x`, `pi - x` or `pi` (8 bits, one adder with carry-in). 64
cells, 15 of them flops (synthesised alone). The ternary PE of stage 2 (`tsa.v`: 8-bit
activations, 12-bit sums, resets, clear) is 116-128 cells.

Row i's activation is skewed by i + 1 registers so that a column's partial sum meets the right
vector in every row. Column j's sum leaves the array N + 2 + j cycles after the row's issue. The
accumulators take the columns in groups of four (one RF word): a group waits for its last column,
adds the old row or the bias, and writes, 2N + 2 cycles after the issue for the last group. A
delay line beside the array carries the row number, a valid bit and the two tokens.

## 2. Arithmetic and the model

```
    a_l = b_l + W_l . h_(l-1)   mod 2^8      W in {-1, 0, +1}, b 8 bits
    h_l = clamp(a_l >> s_l, 0, 15)           hidden layers (unsigned 4 bits)
    class = argmax a_L[0..9]                 lowest index wins a tie
```

**Everything is mod 2^8.** The partial sums in the array and the accumulators are 8 bits and wrap.
The result is exact whenever the true pre-activation lies in [-128, 127]; partial sums may wrap
on the way. Training keeps every pre-activation in range, so the hardware pays for 8 bits where
the worst case (64 inputs of 0..7 and a bias) needs 11: the PE is 64 cells instead of about 90 (9
cells per partial-sum bit), and four accumulator columns fit one 32-bit RF word (4 accumulator
macros instead of 8).

Input: the central 24x24 of an MNIST image, 3x3 average-pooled to 8x8, pixels 0..7 (the
preprocessing of the MNIST demo, so `test.npz` is the same test set).

Training (`train.py`, quantisation-aware, PyTorch): a short float warm-up, then latent weights
clamped to [-1, 1] and rounded with a straight-through estimator; integer biases; the integer
activation (floor shift, clamp) in the forward pass; a learnable logit temperature (training
only); a penalty on pre-activations beyond 0.8 x 127. Then a discrete refinement on the integer
model: every weight tries its two other values and every bias +-1, and a change is kept when the
training loss falls; the loss charges every pre-activation beyond +-119, which keeps them all
inside the accumulators (worth 1-2 points of accuracy). 55,000 images train, 5,000 validate
(checkpoint and model selection); the test set is only read for the final report.

| hidden | DW | shifts | seed | validation | test (integer reference) |
|---|---|---|---|---|---|
| 16 | 3 | 2 | 1 | 0.9162 | 8976 |
| 16 | 3 | 3 | 1 | 0.9040 | 8874 |
| 16 | 4 | 1 | 1 | 0.9182 | 8965 |
| 16 | 4 | 2 | 1 | 0.9134 | 8933 |
| 16 | 4 | 2 | 2 | 0.9190 | 8949 |
| 16, 16 | 3 | 2, 2 | 1 | 0.9202 | 8992 |
| 16, 16 | 4 | 2, 2 | 1 | 0.9214 | 9007 |
| 16, 16 | 4 | 2, 2 | 2 | 0.9154 | 8966 |
| 16, 16 | 4 | 2, 1 | 1 | 0.9314 | 9116 |
| 16, 16 | 4 | 2, 1 | 2 * | 0.9268 | 9020 |
| 16, 16 | 4 | 1, 0 | 1 * | 0.9264 | 9071 |
| **16, 16** | **4** | **1, 1** | **1** | **0.9352** | **9137** |
| 16, 16 | 4 | 1, 1 | 2 * | 0.9256 | 9035 |
| 16, 16 | 4 | 1, 1 | 3 * | 0.9292 | 9010 |
| 16, 16, 16 | 4 | 2, 2, 2 | 1 | 0.9258 | 9006 |

80 epochs and 8 refinement passes; * = 150 epochs and 16 passes (no better). Every model: 0
accumulator wraps on the 70,000 images. A second hidden layer is worth about one point, the
smaller shifts (more of the 8-bit sum kept) another; the seeds of one shape spread by about a
point.

Chosen on validation: **64-16-16-10, shifts 1 / 1, seed 1: 9137 / 10000** on the test set (the
other two seeds of this shape: 9035 and 9010) by the
integer reference (`python tpu_prog.py --accuracy`). The largest pre-activation is 109 over the
60,000 training images and 108 over the test set: no accumulator wraps on any of the 70,000
images. The MNIST demo's 64-8-10 ternary model is 8501 / 10000.

1,440 MACs per image (1,024 + 256 + 160) on 1,536 PE slots (6 tiles x 256): the array is 94 %
used while it streams.

## 3. Cost model and the array size

The array side N sets the cells, the macros, the tiles a model needs and the latency of every
layer. The model for each:

**Cells** = 64 N² (PEs) + 2 N (N + 1) (skew registers, DW = 4) + periphery (delay line,
accumulator adders, activation, argmax, control: 1.40k at N = 8, 2.43k at N = 16, about linear).
**RF macros** = N / 8 (buffer) + N / 4 (accumulators). **ROMs** = N² / 32 (weights) + N / 8
(biases) + host + instructions.

| N | PEs | cells (flops) | RF + ROM macros | status |
|---|---|---|---|---|
| 8 | 64 | 5,636 (1,690) | 3 + 5 | synthesised and routed (`tpu8`, §5) |
| **16** | 256 | **19,357 (5,269)** | 6 + 12 | synthesised and routed (`tpu16`, §5) |
| 32 | 1,024 | about 72k [E] | 12 + 39 (the 96-bit host word needs two ROMs) | not built |

**Clocks.** A layer of I inputs and O outputs is ceil(I / N) x ceil(O / N) tile passes. A layer
wider than N takes r = ceil(width / N) rows per image in the buffer and the accumulators, so the
batch and every pass shrink to 32 / r rows. A batch costs the passes x rows, plus per layer the
array latency 2N + 2 and 3 cycles of activation, plus about 12; weight loads are at least 2N - 1
cycles apart.

| N | 64-16-16-10: passes x rows | clocks per batch | clocks per image | PE slots used | images per clock per 1,000 cells | 64-32-32-10: clocks per image |
|---|---|---|---|---|---|---|
| 8 | 24 x 16 | about 460 [E] | about 29 [E] | 94 % | 0.0061 | about 65 [E] |
| **16** | 6 x 32 | **247** (RTL) | **7.7** | 94 % | 0.0067 | about 22 [E] |
| 32 | 4 x 32 | 310 (scheduler) | 9.7 | 35 % | 0.0014 | 9.7 |

[E] = from the formula; the compiler does not build layers wider than N (§6), and N = 8 would
also need an argmax over two rows.

**Period.** No path is longer than an 8-bit adder or a macro access and one mux, whatever N is:
the netlist's logic depth is 14 cells for both builds. Only the die grows with N (clock spread,
hence the high time and some register-path skew): 219 rt at N = 8, 263 rt at N = 16 (§5).

What this says:

- **Per cell, N = 8 and N = 16 are equal** on this model: both keep the array 94 % full, and
  time-multiplexing a small array costs nothing while its tiles are full. A bigger array buys
  absolute throughput, which is the goal here, for the same efficiency, and spreads the fixed parts
  (host ROM, instruction ROM, control, I/O) over more work.
- **Bigger stops paying when the widest layer no longer fills the array.** N = 32 runs this model
  with 35 % of its PE slots used and is slower per batch than N = 16: the per-layer latency and the
  weight-load spacing double while the batch stays at 32 rows. It pays for a 32-wide model (9.7
  against about 22 clocks per image), at 3.7x the cells.
- **N = 16 is inside what the flow routes comfortably**: 19.4k cells against the 16-18k-cell SoCs
  of stage 2 (15-30 min) and the 47k-cell pico_dma8_rf (59-80 min, 6 GB, flat). N = 32 at 72k
  cells and 51 macros is outside it.

So: **N = 16**, the width of the model's hidden layers, with a batch of 32 = the rows of the one
RAM macro.

## 4. Verification

- **Reference**: `tpu_prog.py` holds the integer arithmetic of §2 (numpy). From the model and the
  images it writes the ROM images, the schedule, the expected host-port stream (cycle, row, class,
  score for every result, and the cycle `done` rises) and the expected final contents of the
  unified buffer and the accumulators. Nothing expected comes from the RTL.
- **RTL testbench** (`tpu_tb.v`): checks every `out_valid` against the stream, cycle-exact, then
  the 32 unified-buffer rows and 32 accumulator rows, and writes the vectors (`.tv`: resetn in,
  the host port out, one line per clock).
- **Synthesis** (`run.sh`): Yosys to the cell library with the memories kept (`memory_map` only on
  what is not a ROM or a register file; 18 `$mem_v2` asserted for tpu16); the synthesised netlist
  under iverilog must reproduce the RTL's vectors wherever the RTL is defined (the host port is x
  until the first reset edge).
- **Negative checks** (by hand): one changed weight-ROM word or bias-ROM word fails the testbench.
- `tpu8` is the same RTL at N = 8 with a random 32-8-8-8 model (`--synthetic`), the flow smoke test.
- Sign-off is the usual one: `test.kind: vectors` runs the vectors in MCHPRS at the STA period
  with the state check, then the every-pin lockstep run against the gate-level model.

## 5. Results

Binary: built from this branch at 86f2718 (no Rust changes against master 4078b1f;
`CARGO_TARGET_DIR=D:/agni-ops/target-tpu`, binary hash a387e131aa671ba9). Flow:
`agni-pnr flow --config farm/designs/<design>.yaml --set place.seed=S` through `tmp/heavy.sh`, on
a machine shared with other jobs. Run directories and logs: `D:/agni-ops/tpu/` (not in the repo).

| run | cells (flops) | macros | die per layer | box | blocks | hard-pass failed -> repaired | reg2reg / high | period | sign-off | wall / peak |
|---|---|---|---|---|---|---|---|---|---|---|
| tpu8 s1 (4 layers) | 5,636 (1,690) | 3 RF + 5 ROM | 768 x 768 | 774 x 57 x 772 | 2,031,053 | 27 -> 0 | 142 / 57 | **219 rt** (raw STA 199) | 0 failed nets, 0 HARD, 0 router / hold violations, 228 / 228 vectors, at-speed state 0 wrong, every-pin lockstep 0 of 229 cycles (17,808 pins, 268 rt), 0 burnouts (max 3 turn-offs per torch in 30 rt), LVS PASS, CHECK PASS | 536 s / 0.65 GB |
| **tpu16 s1** (4 layers) | 19,357 (5,269) | 6 RF + 12 ROM | 1360 x 1360 | 1366 x 57 x 1363 | 6,211,166 (2.17M wire, 135k repeaters) | 117 -> 0 | 167 / 72 | **263 rt** (raw STA 239) | 0 failed nets, 0 HARD, 0 router / hold violations, 255 / 255 vectors, at-speed state 0 wrong of 4.7M reads, every-pin lockstep 0 of 256 cycles (60,286 pins, 385 rt), 0 burnouts (max 4), LVS PASS (39,950 connections), CHECK PASS | 2,097 s / 1.54 GB |
| tpu16 s2 (4 layers) | 19,357 (5,269) | 6 RF + 12 ROM | 1360 x 1360 | 1368 x 57 x 1371 | 6,226,562 (2.18M wire, 136k repeaters) | 112 -> 0 | 168 / 67 | **259 rt** (raw STA 235) | 0 failed nets, 0 HARD, 0 router / hold violations, 255 / 255 vectors, at-speed state 0 wrong of 4.7M reads, every-pin lockstep 0 of 256 cycles (60,286 pins, 376 rt), 0 burnouts (max 4), LVS PASS (39,950 connections), CHECK PASS | 2,520 s / 1.63 GB |
| tpu16b64 s1 (4 layers; batch of 64, 2026-12-23) | 19,422 (5,318) | 10 RAM (64 x 32) + 12 ROM | 1392 x 1392 | 1401 x 57 x 1392 | 7,289,567 | 83 -> 0 | 166 / 86 | **278 rt** (raw STA 252) | 0 failed nets, 0 HARD, 0 router / hold violations, 437 / 437 vectors, at-speed state 0 wrong, every-pin lockstep with macro contents 0 of 438 cycles (60,586 pins, 403 rt), 0 burnouts in the 200 cycles measured (max 4), LVS PASS (40,251 connections), CHECK PASS | 2,357 s / 1.71 GB |

Everything in this table is measured. Both gpl seeds tried for tpu16 pass the full bar (2 of 2),
4 rt apart. Each tpu16 box is 86 x 86 = 7,396 chunks; the wall time of s1 is 28 s of gpl, 773 s
of place and route and 1,003 s of burnout measurement on the interpreted engine (s2 ran beside
s1 and other jobs).

**tpu16b64** doubles the batch: the unified buffer and the accumulators hold 64 rows in the RAM macros
of docs/ram_macro.md instead of 32 in register files. 8% fewer rt per image for 17% more blocks: the
batch pays the pipeline's fill and the weight loads once for 64 images instead of 32, and the longer
clock (high time 86 rt against 72) takes back 6%. Its first route failed sign-off (1 HARD, 2 router
violations) and exposed a router bug, fixed in 52a2d2b: a clock branch crossed itself at a repeater.
This row is the same placement with the fixed router. Run: `D:/agni-ops/selfcross/tpu16b64_s1`.

The period of s1 is register paths (167 rt: the clock arrives over 2..229 rt across the die) plus the
clock high time that hold needs (72 rt); no input path and no controller path is near it.

### 5.1 Throughput

| | model, test accuracy | clocks per image | period | rt per image | against the fast demo | useful MAC per rt |
|---|---|---|---|---|---|---|
| MNIST demo, baseline (picorv32 schedules the 8x8 array) | 64-8-10, 8501 | 1127 | 480 rt | 540,960 | 0.58x | 0.0011 |
| MNIST demo, fast (on-chip layer sequencer) | 64-8-10, 8501 | 380 | 832 rt | 316,160 | 1x | 0.0019 |
| **tpu16** s1 | 64-16-16-10, **9137** | **7.72** (247 for 32 images) | **263 rt** | **2,030** | **156x** | **0.71** (peak 0.97) |
| tpu16 s2 | the same | the same | 259 rt | 1,999 | 158x | 0.72 |
| tpu16b64 s1 (RAM macros, batch of 64) | the same | **6.70** (429 for 64 images) | 278 rt | **1,863** | **170x** | 0.77 |

- Measured: 247 clocks from reset release to `done` for the batch of 32 (RTL, gate level and the
  MCHPRS vectors agree with the cycle the reference predicts), the period, and so the rt per
  image; the accuracy is the integer reference over the 10,000 test images, and the 32 images
  of the routed run (30 of them classified as labelled) match it bit for bit, scores included.
  The RTL also matches the reference on seven more batches (256 images in all).
- The target was 10x the fast demo per image at equal or better accuracy; this is 156x with 6.4
  points more accuracy, on 0.33x the die of the baseline (1360 x 1360 on four layers against
  2384 x 2368 on one) and 0.78x its blocks (6.21M against 7.99M).
- Where it comes from: 49x fewer clocks per image than the fast demo (the batch shares every
  weight load and every wait; the array takes a new row in 78 % of the clocks) and a 3.2x shorter
  period (no CPU on the die, no controller path).
- Throughput, not latency: one image alone would take 213 clocks (scheduler estimate, not run),
  56,000 rt, 5.6x less than the fast demo.
- 1,440 useful MACs per image: 46,080 in 247 x 263 rt. Stage 2's best streaming rate was
  0.069-0.074 MAC per rt (pico_tdma8n, 64 MACs per clock at 860-928 rt, docs/sa_dma.md).

## 6. Open

1. **A real host.** The batch and the program are ROMs and the result is a port, so the run is one
   batch from reset. The next step is the same core behind a CPU (or pads): the host ROM as a RAM
   the host fills, the instruction ROM as a small RAM or queue, the host port as a readable
   register, and a `start` that reruns the program. The core's timing does not depend on it.
2. **Batches only.** One image costs about 213 clocks (the weight loads are 2N - 1 cycles apart
   and every layer waits 2N + 2 cycles for the array), 32 cost 247. Latency was not a goal.
3. **Model width = array width.** `tpu_prog.py` takes layers of at most N outputs and hidden
   layers of at most N inputs (a wider layer needs several buffer rows per image and an argmax
   over several rows). 64-32-32-10 needs that, or N = 32 (§3).
4. **One RAM shape.** The unified buffer and the accumulators are 32x32 2R1W register files
   because that is the only RAM macro: 32 rows fix the batch, and the unified buffer's second
   read port is unused (kept alive with a `keep` wire). A 1R1W RAM of other shapes (wider words,
   64-128 rows) would cut the buffer macros and lift the batch.
5. **Weights are ROM.** Eight tiles per build, fixed at synthesis: the netlist depends on the model
   (Yosys drops ROM columns that are constant). Writable weights are a RAM with the same port.
6. **Fully connected only.** No convolution, pooling or residual add; all three are instruction
   and address-generation work on the same data path.
7. **Clock.** The runs use the default routed clock. The H-tree with useful skew
   (docs/clock_tree.md: 6-37 % off the period of six designs, experimental) is not tried here; a
   design that is all short register paths, with 30 % of its period spent on clock high time and
   a 227 rt spread of clock arrival, is its best case.

## 7. Streaming weights for a transformer (0.5-1M ternary weights)

The question for stage 4: what does this datapath need so that many ROMs feed it weights in
parallel, with a fixed read order per token. Everything in this section is an estimate [E] except
the numbers quoted from §5 and from docs/mem_rom.md.

**Why today's weight path does not carry over.** Here a tile is loaded once and used for 32
vectors, so the weight ROMs deliver 512 bits every 32 clocks (16 bits per clock) and the ROM word
only has to hold for 2N - 1 = 31 clocks while the token walks the array. A transformer generating
one sequence uses every weight exactly once per token: batch 1. Loaded tile by tile, the array
would do 256 MACs per 31 clocks, 8 MAC per clock instead of 256, and 1M weights would cost about
121,000 clocks per token. At batch 1 the weights have to arrive at the rate they are used:
**2 bits per clock for every MAC per clock**.

**What changes in the datapath** (small, and all on the weight side of the PE):

1. **A weight tape instead of a tile select.** Each PE latches a new 2-bit weight every clock;
   the load token and its mux go (the PE gets a few cells smaller). The skew is baked into the ROM
   layout: PE (i, j) meets the row issued in clock t at clock t + i + j + const, so the compiler
   writes each PE's weights into its two bit columns in the order that PE consumes them. Nothing
   in the array has to wait for a word to hold, and the 2N - 1 spacing between tiles disappears.
2. **One counter addresses every weight ROM.** No tile field in the instruction; `advance` when
   the MM unit issues a row, `rewind` at the start of a token.
3. **A loop instruction**: an MM with an outer and an inner count and a source / destination
   stride, so a d x d matrix ((d / 16)² tiles) is one instruction and the program stays a
   few dozen instructions per transformer block.
4. **Accumulate in place.** Consecutive tiles of one output slice add into the same accumulator
   row; the three-stage read-add-write loop needs a forwarding path (or the compiler orders the
   tiles so a row recurs at least 3 clocks apart, which it can whenever a matrix has 3 or more
   output slices).
5. **Signed activations and wider sums**: the residual stream is signed (sign extension in the PE,
   no cost) and a fan-in of 128-256 needs 12 or more accumulator bits unless the model is trained
   into 8 as here (9 cells per PE per bit; 2 accumulator columns per RF word instead of 4).

The array, the buffer, the accumulators, the activation unit and the static schedule stay. The
LM chip's neuron-serial engine (docs/llm_chip.md, a ROM row into an adder tree) consumes the same
stream; the interface below does not depend on which engine sits behind it.

**The interface I want from the weight store:**

| | ask | why |
|---|---|---|
| bits per clock | **512** (8 lanes x 64 bits, or 16 x 32), one word per array clock | 2 bits x 256 PEs. It scales linearly: 128 bits per clock feeds an 8x8 array, 2,048 a 32x32 one |
| word format | 2 bits per weight (nonzero, negative), one fixed bit pair per PE in every word | each store output bit drives exactly one PE flop: no bus, no decode in the array. A packed code (5 trits per byte, 1.6 bits per weight) is welcome if the store decodes it at its own outputs |
| depth | 0.5-1M weights = 1,953-3,906 words per lane (1-2 Mbit in all), plus a few percent of padding | 12 address bits, the depth the ROM lowering already takes |
| access pattern | **sequential only**: `rewind` to word 0 at the start of a token, `advance` = next word, hold while `advance` is low | the order is fixed when the model is compiled. No random access, no write, one read port. A walking select or a counter is enough; no address has to be routed to the datapath |
| hold | wanted | the array waits 2N + 5 clocks between dependent matrices and during attention; without a hold those clocks become zero padding in the ROM (about 20 % more bits) |
| latency | **any fixed number of clocks**, different per lane if that helps, 32 or more is fine | the schedule is static, so `advance` is simply issued that many clocks early. It has to be exact: nothing in the datapath handshakes |
| clock | must not set the period: outputs registered at the store's edge, the read pipelined or interleaved inside | the array's longest path is an 8-bit adder or a macro access + one mux (the register file's 85 rt today). A 4096 x 32 ROM as one cycle is 265 rt of access (docs/mem_rom.md); with the latency allowance it can take K clocks, or be K banks read in turn |
| placement | lanes along the array's edge, one 64-bit lane per two array rows, or under it in the stack | the 512 wires are the same ones the eight weight ROMs drive today |

One exception to the fixed order: the token embedding is a row picked by the symbol, a small
random-access ROM (64-256 symbols x d x 2 bits = 16-64 kbit at d = 128) outside the stream.

**What it would buy** (0.82M weights: d = 128, 4 blocks of attention + MLP, a 256-symbol
unembedding):

| weight bandwidth | engine | clocks per token | rt per token at 263 rt |
|---|---|---|---|
| 16 bits per clock (today's tile loads) | this array | about 100,000 | 26M (30 days at 20 TPS) |
| **512 bits per clock** | this array with a weight tape | about 3,200 + 600 of waits + attention: **about 4,000** | **1.05M (29 hours at 20 TPS)** |
| 2,048 bits per clock | four of these arrays (one 32x32 array waits twice as long) | about 800 + 600 of waits: about 1,500 | 0.39M (11 hours at 20 TPS) |

At today's ROM density (14 blocks² per bit for the 2-D 4096-word shape, docs/mem_rom.md) 1.64
Mbit is 23M blocks² of macro footprint, 12 times this die's 1.86M (3 times even when stacked
four high): the weights, not the array, are the chip. That is the case for denser storage, and a sequential, pipelined, hold-and-rewind tape
is the least demanding thing a store can be asked for.

**Not weights, and not solved here:** attention needs activation x activation products (q . k and
the weighted sum of v: about 2 x context x d per block per token, 16k at context 64) or a hard
attention that turns them into a select; the key / value cache is RAM (context x d x 2 x 4 bits
per block: 262 kbit for 4 blocks at context 64, against 1 kbit per register-file macro), which is
the second storage problem; normalisation and softmax need shift-only forms.

## 8. Commands

```
# model (GPU or CPU; MNIST as mnist.npz with train_images / train_labels / test_images / test_labels)
python examples/tpu/train.py mnist.npz examples/tpu/model.npz --hidden 16,16 --shifts 1,1 --seed 1 --epochs 80 --lr 0.002 --refine 8
python examples/tpu/tpu_prog.py --accuracy --model examples/tpu/model.npz --test test.npz

# ROMs, RTL testbench, synthesis, gate-level vectors (test.npz: the processed test set, not in the repo)
TEST_NPZ=test.npz sh examples/tpu/run.sh tpu16
sh examples/tpu/run.sh tpu8

# place, route, sign-off
agni-pnr flow --config farm/designs/tpu16.yaml --set place.seed=1 --run-dir OUT
```
