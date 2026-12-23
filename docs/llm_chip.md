# LM chip: a neural network that writes text (stage 4, v0)

Branch `llm` (2026-12-17), from `pads-merge` c42f4f3. No Rust changes.

`pico_lm` is a chip that writes English-looking text one character at a time with a neural
network and shows the last eight characters on a line of redstone lamps. picorv32 runs a 35-word
program from an on-die ROM (prompt, sampler seed, "write n symbols"); a coprocessor does the
network: 65,536 ternary weights in ROM macros, integer activations, a seeded sampler. The
symbols the chip writes in MCHPRS are the symbols of a Python integer reference, lamp for lamp.

**Result** (`place.layers: 4`, defaults, seed 1, section 4.2): 0 failed nets, 0 HARD, 0 router
and hold violations, LVS PASS, at speed and every-pin lockstep clean over the whole demo (2,983
cycles), 0 torch burnouts measured over every cycle (at most 7 turn-offs in 30 rt, vanilla burns at 8),
CHECK PASS: run `l4a_e8`, 2026-12-23. The first sign-off (`l4a`, 2026-12-17, the same route) measured
burnout over 200 of the 2,983 cycles, found none and missed one torch that reaches 8; one repeater
slowed from 1 to 4 rt repairs it, and the clock did not change (section 4.3). **This build is good for
its own text only**: with another prompt or seed in the program ROM another torch reaches 8 (section
4.4). 11,935 cells and 7 macros in 1521 x 57 x 1722 blocks (7.7M
blocks, 10,573 chunks). The clock is 544 rt and a symbol takes 42 clocks = 22,848 rt: **38
minutes per symbol in a vanilla world (1.6 per hour), 3.1 s in MCHPRS (1,170 per hour)**. With
its clock generator attached (`tools/mc/clockgen.py`), the chip runs the whole demo in MCHPRS
on two levers and nothing else, and starts cleanly with the reset lever moved at any tick of
the clock period (section 6.1). The demo is the prompt `alice ` and 66 written
symbols:

    alice of the didn't fell it seemed to her the said have it is a too much

The lamps end on `too much`. It is not a transformer: section 1 says why, section 8 what is
missing.

Files: `examples/llm/` (model, reference, exporter, RTL, testbenches, `run.sh`),
`farm/designs/pico_lm_rf.yaml`, `farm/designs/lmdisp.yaml` (the lamp line alone).

## 1. Cost model: which network, on which hardware

One token costs `clocks x period` redstone ticks. At 20 TPS a redstone tick is 0.1 s, so a
1,000-clock token at 450 rt is 12.5 hours in a vanilla world. The architecture was picked to make
`clocks per token` small at a ROM size the flow routes today. The period was assumed to be the
CPU's (about 450 rt) for every candidate; the routed chip is at 544 rt (section 4.2).

### 1.1 The starting point: firmware on `pico_tdma8n`

`pico_tdma8n` (picorv32 + DMA-fed 8x8 ternary systolic array, docs/sa_dma.md) is the proven
hardware. The MNIST demo on it (branch `mnist-demo`) is the calibration: a 64-8-10 network is 10
tiles of 8x8 (592 MACs).

| MNIST variant | clocks per image | clocks per 8x8 tile | MAC per clock | period |
|---|---|---|---|---|
| baseline: the CPU writes every DMA descriptor | 1127 | 113 | 0.5 | 480 rt |
| fast: an on-chip layer sequencer | 380 | 38 | 1.6 | 832 rt |

A weight-stationary array is built for batches: one vector per clock **after** the weights are in
place. A language model runs at batch 1, every tile has different weights, and a weight switch
costs 2N = 16 clocks of bubbles per tile (docs/sa_dma.md), so the array itself tops out at
64 / 17 = 3.8 MAC per clock, and the CPU glue (about 6.5 clocks per instruction) eats most of
that. The smallest useful character MLP (4 symbols x 8-dim embedding -> 64 -> 32) is 4,096 MACs =
64 tiles:

| candidate | MACs per token | weight ROM | clocks per token | rt per token | per token at 20 TPS |
|---|---|---|---|---|---|
| A. MLP 32-64-32 on `pico_tdma8n`, CPU-scheduled | 4,096 | 8.2 kbit + 256-bit embedding | about 7,200 | 3.5M (480 rt) | 4 days |
| A'. the same with the MNIST "fast" sequencer | 4,096 | the same | about 2,400 | 2.0M (832 rt) | 55 hours |
| B. **this chip**: hashed n-gram tables + one ternary layer on a neuron-serial engine | 448 row adds + 2,048 | 131 kbit | **42** | 22.8k (544 rt) | 38 minutes |
| C. one attention layer, d = 32, 16 symbols of context, on an engine like B | about 13,300 ternary + 1,000 integer x integer | 30 kbit | about 300 | 135k (450 rt) | 3.8 hours |

Rows A and A' are estimates from the measured per-tile costs above; row C is an estimate
(section 1.3); row B is measured.

### 1.2 The engine: 64 MACs per clock at batch 1

Two observations remove the weight-switch bubbles and the CPU from the inner loop.

- **The first layer of a character model is a table lookup.** Its input is one-hot, so
  "matrix times input" is "read one row". A ROM macro reads a row of H ternary weights per
  clock; H small up/down counters add it. No multipliers, no weight movement. Making the tables
  n-gram tables (the row address is a hash of the last 2, 3, 4 symbols) puts most of the
  model's knowledge into ROM bits, which are the cheapest thing this flow has (14 blocks^2 per
  bit, docs/mem_rom.md), and costs one clock per table.
- **The output layer has 32 neurons.** Read one neuron's H ternary weights per clock from a
  32-row ROM and put all H hidden activations through one adder tree: one score per clock, the
  arg max is a running compare. 32 clocks, H MACs each.

Per symbol: NF lookups + 32 scores + 3 pipeline clocks = **NF + 35 clocks**, 42 for the
model of section 2, at 64 MAC per clock in both phases. picorv32 only starts it and reads the
result, so it stays what it is good at: the control plane (prompt, seed, how many symbols, the
check points of the testbench).

### 1.3 Attention: counted, not built

One pre-norm block with d = 32, 2 heads, 16 symbols of context, a 4d MLP and a key / value
cache, per token: Q, K, V and output projections 4 d^2 = 4,096 MACs; MLP 8 d^2 = 8,192;
unembedding 1,024: about 13,300 ternary MACs. Attention scores and the weighted sum of values
are another 2 x 16 x 32 = 1,024 products of two activations: real multipliers, not sign flips.
Plus a softmax over 16 scores, two normalisations, and a 16 x 64-byte read / write cache. On
this engine (64 MAC per clock) that is about 210 clocks of ternary work and, with 16 integer
multipliers, 64 more: **about 300 clocks per token, 7 times this chip**, for 15k weights.

Float reference points on the same corpus and split (`attn_baseline.py`: one pre-norm block,
AdamW, 60 epochs, nothing quantised), with the clocks they would take on this engine:

| model | weights | validation nats | top-1 | MACs per token | clocks per token |
|---|---|---|---|---|---|
| one layer, d = 32, 2 heads, 16 symbols (float) | 15,200 | 1.480 | 54.5% | 13.3k ternary + 1.0k integer | about 300 |
| one layer, d = 64, 4 heads, 32 symbols (float) | 56,000 | 1.365 | 58.5% | 51.2k ternary + 4.1k integer | about 1,100 |
| this chip (ternary weights, integer activations) | 65,536 | 1.463 | 56.1% | 0.4k row adds + 2.0k ternary | 42 |

So at d = 32 attention is no better than the hashed tables (1.48 against 1.46 nats) at 7 times
the clocks, and at d = 64 it is clearly better (1.37) at about 25 times the clocks, both before
whatever ternary weights and integer activations take away, which was not measured. Attention
spends compute to save weights; on this fabric weights are cheap (ROM) and compute is not. It
becomes the right step with more MACs per clock (stage 3's TPU datapath) or a faster clock.

## 2. The model

### 2.1 Corpus and symbols

- **Text:** Lewis Carroll, *Alice's Adventures in Wonderland* (1865) and *Through the
  Looking-Glass* (1871). Both are in the public domain. Source: Project Gutenberg ebooks 11 and
  12 (`corpus.py` downloads them and strips the Project Gutenberg header and licence footer; the
  text itself is not in git).
- **32 symbols:** `a-z`, space, `, . ' ! ?`. Lower case; dashes become spaces, `;` and `:`
  commas, everything else is dropped (`corpus.normalise`).
- **Split:** the last tenth of each book is validation: 267,712 training and 29,741 validation
  characters.

### 2.2 Architecture (`lm_ref.py` is the definition)

```
ctx[0..K-1]  the last K symbols, ctx[0] newest (spaces before the text)
row_i = off_i + hash_i(ctx)            i = 0 .. NF-1     one ROM row per lookup
a[j]  = sum_i A[row_i][j]              A in {-1, 0, +1}  H sums, |a| <= NF
h[j]  = max(a[j], 0)                   0 .. 15
s[v]  = sum_j U[v][j] * h[j]           U in {-1, 0, +1}  32 scores
next  = arg max_v s[v]                 or arg max_v (s[v] + NOISE[lfsr & 31])
```

- A lookup is `positions:rowbits`. `0:5` is the newest symbol alone (32 rows); `012:8` is the
  newest three symbols hashed into 256 rows. The hash is XOR of the 5-bit codes, each shifted by
  a fixed amount (`lm_ref.feat_shifts`): in hardware it is wires and a few XOR gates.
- No biases, no multipliers, no normalisation. The only non-integer number is `alpha`, the
  scale of the scores in the training loss; the chip needs it only to size the sampler's noise.
- **Sampler:** Gumbel-max. A 31-bit LFSR (x^31 + x^28 + 1, seed in a register) shifts 5 times
  before every score; the 5 new bits pick one of 32 Gumbel quantiles, already scaled to score
  units for a temperature T (`lm_ref.noise_table`: `round((g_k - g_0) T / alpha)`), which is
  added to the score. The arg max of the noisy scores is a sample from `softmax(alpha s / T)` up
  to the 32-level quantisation. Ties go to the lowest symbol. Same seed, same text.

### 2.3 Training (`train.py`)

Quantisation-aware from the first step: the forward pass computes the chip's integers (BitNet
b1.58 absmean ternary weights, clamped integer sums), gradients pass straight through the
rounding, Adam with a one-cycle schedule. The saved model is the int8 arrays `A`, `U` and
`alpha`; `lm_ref.Ref.evaluate` scores them with integer arithmetic only.

Baselines on the same split (`ngram.py`, interpolated Witten-Bell n-grams, validation):

| model | nats per symbol | top-1 |
|---|---|---|
| unigram | 2.916 | 19.0% |
| bigram | 2.296 | 30.7% |
| trigram | 1.790 | 44.1% |
| 4-gram | 1.459 | 54.2% |
| 5-gram | 1.346 | 59.5% |
| 6-gram | 1.350 | 61.5% |

What the sweeps said (validation nats; ternary, H = 64 unless noted; 40 epochs):

| lookups (U_n = the newest n symbols, one 32-row table each) | L1 rows | L1 ROM | H | nats | top-1 |
|---|---|---|---|---|---|
| U8 | 256 | 32 kbit | 64 | 1.826 | |
| U8 | 256 | 64 / 128 kbit | 128 / 256 | 1.689 / 1.563 | |
| U8, a second ternary hidden layer of 64 (64 more clocks per symbol) | 256 | 32 kbit | 64 | 1.743 | |
| U8 + `01:10` + `012:10` + `0123:10` | 3,328 | 426 kbit | 64 | 1.402 | |
| U8 + `01:10` + `012:11` + `0123:11` | 5,376 | 688 kbit | 64 | 1.373 | |
| U8 + `01:8` + `012:8` + `0123:8` | 1,024 | 131 kbit | 64 | 1.494 | 55.6% |
| the same, 100 epochs / tabulation hash instead of XOR-shift | 1,024 | 131 kbit | 64 | 1.488 / 1.499 | |
| U7 + `01:8` + `012:8` + `0123:8` | 992 | 127 kbit | 64 | 1.490 | 55.5% |
| U4 + `01:8` + `012:8` + `0123:8` | 896 | 115 kbit | 64 | 1.490 | 55.4% |
| U1 + `01:7` + `012:8` + `0123:9` + `01234:6` | 992 | 127 kbit | 64 | 1.487 | 56.1% |
| U3 + `01:7` + `012:8` + `0123:9` | 992 | 127 kbit | 64 | 1.471 | 56.1% |
| U3 + `01:7` + `012:8` + `0123:8` + `01234:8` | 992 | 127 kbit | 64 | 1.473 | 56.5% |
| U3 + `01:8` + `012:8` + `0123:8` + `02:7` | 992 | 127 kbit | 64 | 1.462 | 56.0% |
| **U3 + `01:8` + `012:8` + `0123:8` + `123:7`** | 992 | 127 kbit | 64 | **1.459** | 56.3% |
| U3 + `01:7` + `012:8` + `0123:8` + `3210:8` (a second hash of the same four) | 992 | 127 kbit | 64 | 1.462 | 56.4% |
| U3 + `01:7` + `02:7` + `012:8` + `0123:8` + `123:7` | 992 | 127 kbit | 64 | 1.457 | 56.2% |
| U3 + `01:7` + `02:7` + `012:7` + `013:7` + `023:7` + `0123:8` | 992 | 127 kbit | 64 | 1.457 | 56.2% |

- **ROM bits buy quality, hidden width less so.** Position tables alone stop at 1.83 nats (a
  trigram's level) however long the context; hashed n-gram tables reach a 4-gram's 1.46 in
  127 kbit and pass it with more rows. The budget was set by area: the first-layer ROM is
  already 73% of the chip's cell area (all macros together 87%), so the model stays at
  1,024 x 128 bits.
- **At a fixed 992 rows the mix matters by 0.03 nats.** Old position tables are worth nothing
  next to n-gram tables (U7 = U4). A table over a second view of the same symbols (`123`, `02`,
  the reversed hash) is worth more than a bigger table or a 5-gram table: collisions of one hash
  are resolved by the other. Past seven or eight lookups nothing more comes.
- A better hash (tabulation) is no better than XOR-shift, which is free in hardware.
- 992 rows, not 1,024: the last ROM row is the engine's idle address (section 3).

### 2.4 The model on the chip

| | |
|---|---|
| lookups | `0123:8`, `012:8`, `01:8`, `123:7`, `0:5`, `1:5`, `2:5`: NF = 7, the last 4 symbols |
| first layer | 992 rows x 64 ternary weights = 63,488 (41.8% zeros), 2 ROMs of 1024 x 64 bits |
| output layer | 32 x 64 ternary weights = 2,048 (32.3% zeros), 2 ROMs of 32 x 64 bits |
| weights | **65,536 ternary** (131 kbit of ROM, 16 kB) |
| training | 100 epochs, batch 512, Adam 0.02 one-cycle, seed 1; about 3 minutes on one GPU |
| validation | **1.463 nats = 2.11 bits per symbol, top-1 56.1%** (training text 1.353, 58.1%) |
| integer reference on the validation text | 1.46294 nats, 56.09%: the training script's numbers |
| `alpha` | 0.2114 |

That is level with the interpolated 4-gram (1.459), which keeps a count for every 4-gram of the
training text; the chip sees the same four symbols of context through 992 hashed rows.

Text, prompt `alice `, sampler at T = 0.8, default seed 0x2545F491 (`lm_ref.Ref.generate`; the
first 66 symbols are what the chip writes in sign-off):

```
alice of the didn't fell it seemed to her the said have it is a too much as your best was a
little went it such march here was she come of the felt it said in a little better. are kitty.
```

Arg max instead of the sampler falls into a loop at once (`alice the cat the cat the cat`):
the sampler is not decoration. T = 0.8 was picked by eye from 0.4 .. 1.0 on that one seed.

## 3. Hardware (`examples/llm/lm.v`)

```
            +--------------------------- pico_lm ---------------------------+
 clk  ----->|  picorv32 <-> program ROM 256x32                              |
 resetn --->|      |  MMIO: TOK (prompt), SEED, GEN n, STAT, OUT            |
            |      v                                                        |
            |  lm_core                                                      |
            |   ctx (4 symbols) --hash--> L1 ROMs (rows x 2H bits)          |
            |        ^                      | one row per clock             |
            |        |                 H up/down counters --ReLU--+         |
            |        |                                            v         |
            |        |      L2 ROMs (32 x 2H bits) ---> H-input adder tree  |
            |        |                                  | one score / clock |
            |        +--- symbol <--- running arg max <-+<-- LFSR noise     |
            |   symbol --> font ROM (32 x 35) --> 8 x 35 pixel flops        |
            |                                     px[279:0] --> lamp pads   |
            +----------------------------------------------------------------+
```

- **Weights:** 2 bits each (bit 0 nonzero, bit 1 negative), 64-bit ROM words, H / 32 ROMs per
  layer side by side. All ROMs are plain `$mem_v2` with a registered read: ROM macros.
- **Layer 1:** in cycle `cnt` = 32 - NF .. 31 the address is `lm_addr(cnt, ctx)` (generated,
  `lm_fn.vh`); the row arrives one clock later and each of the H 5-bit counters steps by +1, 0
  or -1 (a toggle chain: bit i flips when all lower bits are 1 going up, 0 going down; 38 cells
  per hidden unit with its ReLU, where an adder with an enable takes 52).
  Outside the lookup cycles the address is the last ROM row, which the exporter keeps all zero,
  so the counters hold with no enable.
- **Layer 2:** `lm_tree` adds H terms of 5 bits in log2(H) levels. A negative weight enters as
  the one's complement of its activation; the +1 that completes the two's complement goes into
  the carry-in of one adder of the tree (H - 1 adders take H - 1 of the carries, the last one
  goes into the adder that adds the sampler's noise). One score per clock, registered; then
  noise, a signed compare with the best so far, and the symbol index. The LFSR steps on every
  score in both modes.
- **Timing of one symbol:** NF lookups, 32 scores, 3 clocks of pipeline. In the last cycle the
  new symbol shifts into the context and, if more symbols were asked for, the next lookup
  starts in the same edge.
- **Lamp line** (`lm_disp`): 8 characters of 5 x 7 pixel flops, each flop an output port on a
  pinned lamp pad (docs/pads.md), and one 32 x 35 font ROM macro. A symbol that enters the
  context addresses the ROM; on the next clock the line shifts one character and the glyph
  enters at the newest end. Reset shifts blanks in, so 8 clocks of reset clear the line.
  Section 4.1 has the two things the lamp field taught: where the pixels have to live, and
  which way the line has to run.
- **MMIO** (picorv32 native bus, one wait state):

| address | | |
|---|---|---|
| 0x1000_0000 | W | OUT: the testbench's check points (`out`, `nstores`) |
| 0x1000_0004 | W | TOK: append a symbol to the context (the prompt) |
| 0x1000_0008 | W | GEN: write `[7:0]` more symbols; bit 8: 1 = sampler, 0 = arg max |
| 0x1000_000C | W | SEED: the sampler's LFSR |
| 0x1000_0010 | R | STAT: `busy` (bit 31), the last symbol `[12:8]`, symbols so far `[7:0]` |

- **Firmware** (`lm_export.py`, assembled with `examples/rom/pico_prog.py`): seed, push the
  prompt, two single-symbol GENs each followed by a STAT -> OUT store, one GEN for the rest,
  STAT -> OUT, the pass marker 123456789. 35 words.

### 3.1 Verification

- `lm_export.py` writes the expected symbols (`pico_lm.tok`) and stores (`pico_lm.exp`) from
  `lm_ref.py`, which is integer Python and knows nothing of the RTL.
- `pico_lm_tb.v` checks every store, every symbol, and the 280 lamps against the font table from
  the clock after each symbol until the next; it records `pico_lm.tv`, the vectors of the
  sign-off (all ports, the 280 lamp pads included, every cycle).
- `run.sh` synthesises with the ROMs and the CPU register file kept as memories and runs the
  gate netlist under the same testbench: its vectors must equal the RTL's byte for byte.
- `lmdisp.v` / `lmdisp_tb.v` / `farm/designs/lmdisp.yaml`: the lamp line alone, vectors from the
  Python font table. Routed as a two-character cut (CHECK PASS) and used for the hard-pass
  probes of section 4.1; not signed off at 8 characters.
- None of these passes on nothing. Both testbenches fail on a missing, empty or cut file of
  vectors or expected values; `run.sh` shows every line a testbench prints and goes on only
  after its `TB PASS`; `lm_export.py` refuses a GEN count that does not fit its 8 bits (bit 8
  is the sampler switch).

## 4. Place, route, sign-off

### 4.1 The lamp field: 280 independent lamps

The calc and pico_disp displays are seven-segment digits: every segment is a short line that a
wire can reach from outside the digit. A 5 x 7 dot matrix is 35 independent lamps, 7 deep,
with open sky over all of them (`place.pad_clearance`): a wire reaches a lamp at pad level or
from the one level under it (the grid ends at y -4), never from above. Three things followed.

- **Pitch 4.** Lamps of different nets may not touch and no foreign wire may pass next to a
  pad, so at pitch 4 exactly one wire fits between two lamps at pad level, and a wire coming up
  from y -3 has a 3 x 3 pocket to climb in. Pitch 2 leaves no way in to the inner lamps.
- **The line runs north from the die, not along its edge.** Counted per 4-block column: one
  lamp is reached directly, one by the track between the lamps, two by the two tracks
  underneath, so about 4 lamps deep from one side. Along the die's north edge the far side of
  a 7-deep field is the routing grid's 8-block margin. Turned by 90 degrees the line has free
  grid on both long sides (everything north of the die is empty) and every lamp is at most 4
  from a side. A row along the edge was still routing after 17 minutes on the display unit
  test (`lmdisp`, 600 cells), at pitch 4 and at pitch 3; both were stopped. So the lamp line
  is read from the west, facing east: the newest character is next to the die, the oldest 212
  blocks north, the top of a glyph is east.
- **The pixels are flops, not ROM outputs.** The first version had no pixel flops: one font
  ROM macro per character, addressed by the context, its 35 outputs wired to the lamps. In
  placement the eight macros landed wherever macros fit, 1,100 blocks from their lamps; moving
  the lamp field to them cost a third of the clock (placement STA 335 -> 455 rt). 280 flops and
  one font ROM are 600 cells and place like any logic: the placer lines the flops up in the
  first row of the die's north edge, facing the free strip the lamp wires run in.

**What the router does with a lamp field** (measured, not designed for): the hard pass leaves
most lamp nets to sink repair, in every field tried. Display unit test, all 8 characters, the
flow stopped after the hard pass (`RUST_LOG=info`, `diag.fail_diag`):

| lamp field (280 lamps) | lamp nets the hard pass fails |
|---|---|
| line running north, pitch 4, 8 blocks between characters (the chip's) | 172 |
| the same at pitch 6 x 6 | 130 |
| pitch 8 along the line, 4 across | 126 |
| row along the die's edge, columns 8 apart, rows 4 apart | 91 |
| the same with `route.strip.cost: 4` (no through traffic in the port strip) | 64 |

Every one is reported as a sealed pocket, and more room does not cure it. The pads are
sealed by the lamps routed before them. Between two rows of lamps one wire fits at pad level,
and a wire in that lane closes it for every other net; a row of seven lamps has two such lanes,
shared with its neighbours, and five inner lamps. The rest have to come up from the one level underneath, through the same
lanes. The hard pass routes nets in order of length and never takes a wire back, so the lanes
go to whoever comes first. The order shows in the failures: of the unit's 642 nets the first
333 (short, no lamps) all route; of the next groups of 111, 14% and 72% fail; of the last 87,
95%. Sink repair then routes each sealed pad by ripping the wires in its
way: 30 of 30 on a two-character cut (82 s), all 217 hard-pass failures of the chip below, at
about 3 s per sink. It works, and it is where the route time goes.

One suspicion was tested and is wrong. The pocket filter (`sink_pocket_sealed`) and the guide
search (`guide_path`) in `src/router/mod.rs` start their reverse searches at the sink's north
neighbour, the entry rule of a cell pin, while a pinned output pad may be entered from any side
(docs/pads.md). A build that starts them from all four sides of a pinned pad
(`D:/agni-ops/llm/padfix.patch`, not in this branch) fails 172 nets where the stock binary
fails 178 on the chip's lamp line, and repairs no faster (47 sinks in 290 s): the pads are
sealed from every side. What a lamp field needs is an escape order (inner lamps first, as in
a BGA breakout); more ways into a pad do not help.

### 4.2 The chip

`farm/designs/pico_lm_rf.yaml`, binary of `pads-merge` c42f4f3, defaults, seed 1. Netlist:
11,935 cells (1,319 flops), 12,317 nets, 7 macros (2 first-layer ROMs 1024 x 64, 2
output-layer ROMs 32 x 64, font ROM 32 x 35, program ROM 256 x 32, register file 32 x 32),
336 ports, 280 of them lamp pads. The macros are 87% of the cell area.

| | `place.layers: 4` |
|---|---|
| die / box (x, y, z) | 1520 x 1504 / 1521 x 57 x 1722 |
| blocks, repeaters | 7,663,364, 150,713 |
| chunks to force-load | 10,573 |
| nets failed in the hard pass -> after sink repair | 217 -> **0** |
| DRC / ERC HARD, router violations, hold violations | **0, 0, 0** |
| LVS | **PASS** (24,776 of 24,776 connections) |
| clock | **544 rt** (raw STA 494 = reg2reg 348 + high 146, x 1.1) |
| at speed, 544 rt | 0 of 2,983 cycles differ on the ports, 0 of 11.2M state reads wrong |
| lockstep, every pin, 678 rt | **0 of 2,983 cycles differ** (36,757 pins + 334 ports each) |
| burnouts, 200 of 2,983 cycles (0-99 and 1974-2073; the sign-off of 2026-12-17) | 0 (at most 7 turn-offs of one torch in 30 rt; vanilla burns at 8) |
| burnouts, all 2,983 cycles (2026-12-23) | **1**: a torch at 8 turn-offs, rt 875,685 to 875,715 (cycle 1,609), schematic (506, 25, 939); 192 more torches reach 7 and 384 reach 6 |
| CHECK | **PASS** |
| place and route / whole flow / peak memory | 2,403 s / 4,716 s / 2.5 GB |

The vectors are the whole demo: reset, the prompt, 66 symbols written, every port in every
cycle, the 280 lamp pads among them (`pico_lm.tv`, 2,982 cycles from the RTL; the symbols
in it are the integer reference's). Run `D:/agni-ops/llm/runs/l4a`, log `runs/l4a.log`.
One seed; a second was queued and withdrawn (the machine's queue was 70 jobs deep). A flat run
of the same seed (die 2128 x 2128, placement estimate 300 rt against 364) was stopped after 92
minutes in routing without a result; place and route of the four layers took 40 minutes.

**What sets the clock.** Not the logic: 146 of the 494 raw rt are the clock's high time, and
the hold plan sets it. A ROM macro launches on the falling edge, and its worst hold pair is
first-layer ROM 1 -> an accumulator flop: the ROM takes its clock beside the clock pad
(arrival 28 rt), the flop sits past the far corner of the same 858 x 1083 macro on the top
layer (arrival 203 rt), the data path between them is 40 rt. The clock is a plain routed net
(arrivals 2 .. 240 rt), so a macro a thousand blocks across has that skew to its own
consumers built in. The same skew is in the 348 rt of reg2reg. The adder tree is busy rather
than slow: its NAND torches are the ones at 7 turn-offs in 30 rt.

### 4.3 Torch burnout, every cycle measured (2026-12-23)

Vanilla burns out a torch at its 8th turn-off within 30 rt. The sign-off of 2026-12-17 (build `l4a`,
544 rt) and the free run of section 6.1 measured windows only, on the interpreted engine: 200 of 2,983
cycles, and 74,400 rt of the free run. Both saw at most 7 and reported 0 burnouts. Redpiler's torch
turn-off log (docs/vanilla_compat.md section 3.3) measures every cycle of the same worlds under the
levers of the sign-off run:

| build | clock | sign-off's 200 cycles: most turn-offs | all 2,983 cycles: most turn-offs | torches at 8 / 7 / 6 / 5 | where |
|---|---|---|---|---|---|
| `l4a`, the published one | 544 rt | 7 | **8: one torch burns out** | 1 / 192 / 384 / 394 | rt 875,685 to 875,715, cycle 1,609, torch at schematic (506, 25, 939) |
| `l4a_m7`: the same route, 33 glitch filters on the torches the windows showed at 7 | 557 rt | 6 | **8: one torch burns out** | 1 / 135 / 400 / 401 | rt 1,181,282 to 1,181,312, cycle 2,120, torch at (466, 25, 1225) |

The interpreted engine, run around both places, sees the same two burnouts at the same ticks. The two torches are not the
same one: filtering the torches the windows showed did not reach the one that burns. Neither build
is fit for a vanilla world.

**Signed off again, every cycle measured** (run `l4a_e8`, burnout limit 8, the same placement; the
route is `l4a`'s, route_state_hash 7e4320804265916f, and the exported world of the first round equals
`l4a`'s in all 149,292,234 blocks):

| round | most turn-offs in 30 rt | torches at 8 / 7 / 6 / 5 | repair |
|---|---|---|---|
| 1 | 8: the torch of cycle 1,609, and no other | 1 / 192 / 384 / 394 | 1 glitch filter: the repeater before pin A of cell 1784 (net 2725), 1 -> 4 rt |
| 2 | 7: **0 burnouts in 2,983 of 2,983 cycles** | 0 / 192 / 384 / 394 | |

The rest of the bar on the repaired design: 0 HARD, 0 router and 0 hold violations, LVS PASS, at-speed
run (544 rt) and every-pin run (678 rt) clean, 2,982 of 2,982 vectors, 334 lamps with 0 errors, CHECK
PASS. Raw STA 494 rt, period 544 rt and settled period 678 rt are what they were.

The repaired torch is in the output layer's adder tree (`lm_tree`: everything behind it ends in the
score register `lm.sr`), and so are all the hot torches the report lists. 192 torches stand one
turn-off below the limit. The figure holds for this prompt and this seed; section 4.4 changes them.

### 4.4 Other texts: the reserve of one turn-off is not enough (2026-12-23)

Prompt and seed are words of the program ROM. A ROM macro's size and pins do not depend on its
contents, so another text needs no new route: the ROM's blocks are exchanged in the signed-off world,
which is then settled again (`world_cmd::tests::rom_swap`; with the unchanged program the world comes
back identical in all 149,292,234 blocks). Each world wrote exactly the symbols of the integer
reference for its prompt and seed, with every lamp equal to its pad. Every tick measured on the route
of `l4a_e8`:

| text | prompt, seed | most turn-offs in 30 rt | torches at 8 / 7 | text written |
|---|---|---|---|---|
| t0 (published) | `alice `, 0x2545F491 | 7 | 0 / 192 | `alice of the didn't fell it seemed to her the said have it is a too much` |
| t1 | `alice `, 1 | **8** | 1 / 173 | `alice was looked one the seem about of the ler. alice. why, but the said` |
| t2 | `the king `, 0x1234567 | **8** | 3 / 195 | `the king the queen she was looked alice throught day, it was beginning out,` |
| t3 | `she said `, 0x7ABCDEF1 | **8** | 1 / 189 | `she said the othere's no you did the cryally happen to her hands, i shaud o` |

Four torches reach 8 on one text or another. All four stand at 7 on the published text. Over the four
texts 275 torches reach 7 or more, 109 of them on every text and 60 on one only: the list still grows
with each text.

**A build with one more turn-off of reserve costs 16 % of the clock** (run `l4a_e7`,
`signoff.burnout.limit: 7`, stopped after its second round): the first round filtered all 193 torches
at 7 and more with 195 filters, reg2reg went from 348 to 427 rt and the period from 544 to 631 rt; 8
torches still reached 7 on the published text. A filter costs its path up to 6 rt, and several sit in
series on one path of the adder tree.

**Filters only where the period has room** (run `l4a_w555`: `signoff.burn_torches` with the torches at 7
or more of all four texts and the one `l4a_e8` repairs, 276 in all; `signoff.burn_period: 555`). The
repair takes the torches at 8 first, then the others from the most slack to the least, and takes back
a filter that would pass 555 rt. 206 torches got one, 1 stood behind a filter already, and 69 found no
room, one of the torches at 8 among them (cell 1784 pin B, slack 2 rt). Up to 18 listed pins lie in
series on one path of the tree. The period goes from 544 to 555 rt (2 %), the settled period stays 678
rt, and the whole bar passes on the published text (0 HARD, LVS PASS, 0 hold violations, both runs
clean, CHECK PASS). The four texts on it, every tick measured, each text equal to the reference:

| text | `l4a_e8`: torches at 8 / 7 | `l4a_w555`: torches at 8 / 7 |
|---|---|---|
| t0 (published) | 0 / 192 | 0 / 24 |
| t1 | 1 / 173 | **1** / 18 |
| t2 | 3 / 195 | 0 / 22 |
| t3 | 1 / 189 | 0 / 27 |

The torch that still burns on t1 is another one again, at schematic (444, 25, 1247): at 7 on every
text before, 12 rt of slack, no room for its filter (cell 3586 pin B). Of the 38 torches that still
reach 7 or more, 31 are among the 69 without room and 7 are new. The log of the run lists all 276 with
their pins, slack and fate (`burn torch` lines of `D:/agni-ops/llm/runs/l4a_w555.log`).

So 2 % of the clock removes almost nine in ten of the torches at the edge, and not all of them. **This
chip is signed off per text**: `vanilla_e8` for the published one. `l4a_w555` has no clock generator
and no free run; it is the better start for a chip whose program is to change, and each program still
has to be measured. A guess, not tried: the lasting repair is an adder tree with shorter carry chains,
where these glitch trains start, rather than more filters. (`l4a_w555` was made by the binary of branch
`burnfast-lm-exp`, 737779f: the two repair options on the router of 9cacd8c, so that the route and its
checkpoint are `l4a_e8`'s.)

## 5. Speed

One symbol is NF + 35 = 42 clocks; the clock is 544 rt, so **one symbol = 22,848 rt**.

| where | rt per second | per symbol | symbols per hour | the demo (prompt + 66 symbols, 2,982 clocks = 1.62M rt) |
|---|---|---|---|---|
| vanilla, 20 TPS | 10 | 38.1 min | **1.58** | 45 hours |
| MCHPRS, the chip on its own clock generator (section 6.1; the run of 12-17: idle machine, 20,000 rt of it interpreted) | 7,425 | 3.1 s | **1,170** | 3.7 min |
| MCHPRS, sign-off's lockstep run (every pin read every cycle; machine shared with 8 other jobs) | 6,345 | 3.6 s | 1,000 | 4.3 min |

In the demo the prompt's six letters appear 11 clocks apart (CPU stores). The first two
written symbols are single requests, each followed by a status read that the CPU stores to
OUT; the other 64 are one burst. So the first three come after 53, 71 and 71 clocks, the rest
exactly 42 clocks apart. On a vanilla server that is the first prompt letter 29 minutes after
reset is released, the first written symbol after 2.1 hours, from the fourth on one every 38
minutes.

The model of section 1 said 42 clocks at the CPU's period. The clocks are as planned; the
period is 544 rt where the placement estimate was 364, for the reason in section 4.2 (the
clock's high time). Against the firmware MLP on `pico_tdma8n` (row A' of section 1.1, 2.0M rt
per token) the chip is 87 times faster per token with 16 times the weights.

## 6. In a vanilla world

`D:/agni-ops/llm/` (outside the repo):

| files | |
|---|---|
| `vanilla/pico_lm.schem`, `.ports.json`, `.labels.json`, `.forceload.mcfunction` | **superseded**: the chip of 2026-12-17 (`l4a`), one of whose torches would burn out in vanilla (section 4.3; `SUPERSEDED.txt` beside it). It differs from `vanilla_e8/` in one block of 150 million: the repeater at (504, 23, 947), 1 tick here and 4 there. 1521 x 57 x 1732 blocks, levers `run` (the clock) and `resetn`, 334 lamps; labels for the data pack tool (`tools/mc/schem2pack.py` on branch `mc-pack`: title, how to start it, one area label over the lamp line); 49 `forceload add` commands for 10,670 chunks |
| `vanilla_e8/pico_lm.schem`, `.ports.json`, `.labels.json`, `.forceload.mcfunction` | **the one to paste**: the chip of run `l4a_e8` with its clock generator attached, the schematic the free run of section 6.1 was made on. Size, levers, lamps and labels as above; 56 `forceload add` commands (rectangles of 240 blocks, which stay under the command's 256 chunks wherever the paste point lies) |
| `free_e8/` | the run that made and proved `vanilla_e8/` |
| `free_l4a/` | the run that made and proved `vanilla/` (section 6.1): the generator alone (`clock.schem`), its traces, `free.trace` |
| `signoff/pico_lm.schem`, `.ports.json`, `.labels.json`, `.forceload.mcfunction` | the sign-off's own vanilla export, without a generator: the clock is the lever `clk`, one on / off per step |
| `signoff/metrics.json`, `signoff/flow.log` | the sign-off run's QoR and log |

Coordinates below are those of `vanilla_e8/pico_lm.schem` (and of `vanilla/pico_lm.schem`).

- **Where to stand.** The lamp line is in the north-west of the build: 24 blocks wide (x 257 ..
  281), 212 long (z 18 .. 230), lamps at y 12 with their pads on top, nothing above them. Stand west of it and face east, or fly over it: the oldest character is at the
  north end (left), the newest next to the chip (right), the top of a glyph is east (away from
  you). The four layers of the chip rise 44 blocks behind the south end.
- **Levers.** `run` at (63, 25, 1), on the generator in the north-west corner (71 x 2 x 239
  blocks along the west edge, at the height of the second layer); `resetn` at (49, 25, 238).
- **Chunks.** 10,670 chunks have to stay loaded: the `.forceload.mcfunction` file.
  Nobody here has run a vanilla server with that many force-loaded chunks of redstone
  (docs/vanilla_compat.md lists it as open); a slow server only slows the clock.
- **Clock.** Sign-off drives `clk` from a harness: 544 rt per cycle, 146 rt high. In a world
  the generator does that; section 6.1.
- **Reset.** `resetn` off for at least 12 clocks (4 for the CPU, 8 more shift the lamp line
  blank), then on. A pasted world starts in the settled reset state, lamps dark.
- **Vanilla parity** rests on the flow's sign-off (docs/vanilla_compat.md, public
  documentation only): 0 burnouts over every cycle of the demo (section 4.3), lamps lit by their own
  pad only (`ERC.LAMP.1` 0), nothing above the lamps (`DRC.PAD.1` 0). A lamp turns off 2 rt
  after its pad (docs/pads.md); nothing reads a lamp.

### 6.1 On its own clock

`examples/llm/free_run.sh RUN OUT` builds the clock generator (`tools/mc/clockgen.py`,
docs/vanilla_clock.md) for the run's period and high time, checks it alone (60 periods, a stop
and a restart, then the lever torture), attaches it to the run's vanilla schematic and runs
the result in MCHPRS twice, with nothing but the two levers driving the world:

- **The whole text.** The clock lever at tick 20, the reset lever 14 clocks later, 123 rt after
  a clock edge, then the whole demo. `lm_free_check.py` checks the clock at the pad in every
  cycle, every port of every cycle against the RTL vectors, every lamp of the ports sidecar
  against its pad (a trace with a lamp column missing fails), the text against the integer
  reference and the final lamps against the font. Vanilla's burnout rule is applied to every torch
  turn-off of every tick, design and generator together (redpiler's turn-off log). Until 12-23 two
  stretches were measured, on the interpreted engine: the first 20,000 rt and 100 cycles of the
  burst (`WORK=A-B` still does that). The run fails unless the measurement covers every tick and
  holds a whole symbol computed and a lamp changing.
- **The reset lever at every phase.** `resetn` goes from its pad straight to the flops of the
  CPU, the engine and the lamp line: there is no synchroniser. So the lever is released 544
  times, once at every tick of the clock period, and switched off again 37 clocks later (at a
  phase that varies too). After each release the chip has to start as the vectors do, every
  port of every cycle from the edge that takes the release in until the lever goes off: that
  holds the first prompt symbol (cycle 32) and its glyph on the lamps (cycle 33). `PHASES="p q"`
  releases at chosen phases only.

A stage that fails fails the script. sim-world prints its burnout line and only then exits
non-zero, so the script checks sim-world's own exit status, not that of a filter on its output.

**Result, run `l4a_e8`**, the build to paste, 544 rt / 146 rt (`D:/agni-ops/llm/runs/free_e8.log`,
2026-12-23, one binary for every stage: the release build of 9cacd8c):

| | |
|---|---|
| generator | the same as for `l4a` below; CLOCK WAVE PASS, CLOCK TORTURE PASS (4,488 lever cases, 0 faults) |
| merge | the merged schematic equals `l4a`'s but for one block, the repeater of section 4.3 |
| the chip on it | 1,626,874 rt; 2,990 rising edges at the pad, each exactly 544 rt after the last |
| ports | **2,970 of 2,970 cycles equal the RTL vectors port for port** (334 ports), from the 15th edge |
| lamps | all 334 lamps lit exactly when their pad is powered, in all 2,970 cycles (991,980 samples) |
| text | `alice of the didn't fell it seemed to her the said have it is a too much` = the integer reference; the lamps end on `too much` |
| burnouts | **0, measured over all 1,626,874 rt**, design and generator together: 22,746,492 torch turn-offs, at most 7 of one torch in 30 rt (192 torches at 7, 384 at 6), 72 symbols entering the lamp line, 66 of them computed by the engine |
| reset, six phases | released 0, 495, 507, 519, 531 and 543 rt after a clock edge, phases at which the release is taken in one edge later, and followed for 149 cycles each: past the first symbol the engine writes (cycle 140). **All six start as the vectors do** (894 cycles port for port, 334 lamps); 0 burnouts, at most 7 |
| verdict | **FREE RUN PASS**, **RESET SWEEP PASS** (six phases) |

The sweep over all 544 phases was not repeated for this build. It differs from `l4a` in the delay of
one repeater on a data wire inside the output layer's adder tree; no reset or clock net passes through
it. The sweep of `l4a` below stands for the other phases.

**Result, run `l4a`**, 544 rt / 146 rt (`D:/agni-ops/llm/runs/gen_fresh.log`, `free2_long.log`,
`free2_sweep.log`, 12-23). The generator rows are from the binary of master 75af6a1. The two
long runs used the cpu-display build of 12-17 (acb45c1 with uncommitted changes), the one
behind the first free run and behind `pico_disp`'s, on a schematic that is, unpacked, byte for
byte the one this tree's generator and master's binary produce. On `pico_disp`'s free run the
two binaries write the same trace (1,100 cycles, 86 ports and 85 lamps), byte for byte:

| | |
|---|---|
| generator | 71 x 2 x 239 blocks, 532 repeaters, 10 torches, attached to the `clk` pad from the north; first rise 294 rt after the lever |
| generator alone | 57 pulses, every one 146 rt wide, rises 544 rt apart, a stop and a restart clean: CLOCK WAVE PASS |
| lever torture | 4,488 lever cases at every 8th phase, 23,936 lever moves, 27,068 pulses, 22.2M rt: 0 faults, 0 burnouts (at most 4 turn-offs of one torch in 30 rt): CLOCK TORTURE PASS |
| merge | 457 generator blocks inside the design's box (the stone on the `clk` pad, the out column and its supports), every other design block unchanged; 10 rows added in the north |
| the chip on it | 1,626,874 rt, 74,400 of them interpreted. 2,990 rising edges at the pad, each exactly 544 rt after the last |
| ports | **2,970 of 2,970 cycles equal the RTL vectors port for port** (334 ports), from the 15th edge, 421 rt after the reset lever |
| lamps | all 334 lamps of the sidecar lit exactly when their pad is powered, in all 2,970 cycles |
| text | `alice of the didn't fell it seemed to her the said have it is a too much` = the integer reference; the lamps end on `too much` |
| burnouts | 0 in the 74,400 interpreted rt, design and generator together (the burnout of section 4.3 lies outside them): 896,798 torch turn-offs, at most 7 of one torch in 30 rt (vanilla burns at 8, and 7 is what sign-off measured). The first stretch is 37 cycles with no symbol in them; the second, ticks 1,075,802 to 1,130,202, is 100 cycles in which 3 symbols enter the lamp line, 2 of them computed from start to end inside it, and the lamps change 5 times |
| reset at every phase | 544 releases at 544 phases, 14.2M rt: **all 544 start as the vectors do** (19,808 cycles compared port for port; 334 lamps, 6.6M samples). The release is taken in at the first clock edge after the lever when the lever moves 1 to 494 rt after an edge, and one edge later when it moves in the last 49 rt before an edge or on the edge's own tick |
| verdict | **FREE RUN PASS**, **RESET SWEEP PASS** |

What the sweep shows and what it does not. The lever was released at every tick of the period
and the CPU started cleanly each time: the same cycles up to the first symbol and its lamps,
one clock later at 50 of the 544 phases. Each release was followed for 35 cycles or more and
no further. That covers the CPU and the bus handshake (`ready` follows the CPU's first fetch),
and it ends before the engine is first asked for a symbol (cycle 98; the first written symbol
comes at cycle 140): the engine at work after a release was seen at one phase only, the whole
text above. For the other phases the RTL carries the argument. Every register of the engine
and the lamp line that reset sets keeps exactly that value until the CPU first writes to the
engine (`lm.v`: with `run` at 0 and no write from the CPU, `cnt`, `dv2` and `sv` are loaded
with the value they hold and `ctx`, `lfsr`, `rem` and `ntok` are not loaded; the lamp line
shifts only on a symbol), so it cannot matter at which edge each of those flops leaves reset; the registers reset does not set (`acc`, `best`, the score pipeline) are loaded
afresh in every symbol. The review's gate-level enumeration says the same: only a few CPU
flops can see the release differently, and every case starts cleanly or one clock later.
`pico_disp`'s every-phase run is no evidence here: it has a two-flop synchroniser in front of
picorv32, this chip has none.

Not run: a pause in the middle of the text (the clock lever off and on while the chip writes),
a release followed through a written symbol at every phase (142 clocks per release instead of
37, three times the sweep's ticks; six phases were, on `l4a_e8`), and the real
game (docs/vanilla_clock.md lists what MCHPRS cannot show).

Starting it in a world is section 5 of docs/vanilla_clock.md: force-load, paste, `run` on,
wait 12 clocks (11 minutes at 20 TPS; `/tick sprint` shortens it), `resetn` on, at any moment.

## 7. Reproduce

```sh
cd examples/llm
export PATH=<oss-cad-suite>/lib:<oss-cad-suite>/bin:$PATH PICORV32_V=<picorv32.v>
python train.py --out lm_model.npz    # 100 epochs, about 3 minutes on a GPU
python lm_ref.py lm_model.npz         # integer reference: validation nats, top-1, a sample
python lm_export.py lm_model.npz      # ROMs, firmware, expected symbols and stores, pad map, labels
sh run.sh                             # RTL testbench, synthesis, gate netlist under the same testbench
sh run.sh lmdisp                      # the lamp line alone
cd ../..
tmp/heavy.sh agni-pnr flow --config farm/designs/pico_lm_rf.yaml --set place.layers=4 --run-dir RUN
tmp/heavy.sh bash examples/llm/free_run.sh RUN OUT    # the chip on its own clock, in MCHPRS: the
                                                      # generator alone, the whole text, the reset
                                                      # lever at every phase (section 6.1)
```

`python ngram.py` prints the n-gram baselines, `python attn_baseline.py --d 32 --ctx 16
--epochs 60` a float transformer reference point. `LLM_CORPUS` names the directory the two
books are cached in (default `examples/llm/corpus_cache`, not in git).

## 8. Open

- **Attention.** Section 1.3 is a count, not a design. The honest next model is one block at
  d = 32 .. 64 on a datapath with more MACs per clock: the hashed tables stay as the embedding
  (they are a learned n-gram embedding already), attention reads further back than 4 symbols.
  What ternary weights and integer activations cost a block this small is not measured.
- **Port to stage 3's TPU datapath** (branch `tpu`) once it lands: the LM engine is one
  fixed schedule (lookups, then 32 neurons); a weight-stationary array with a sequencer and
  an activation buffer should run the output layer and any hidden layer, and makes layers
  wider than 64 affordable. The lookups stay ROM reads.
- **The clock.** 544 rt, of which 146 are the clock's high time and that is skew, not logic
  (section 4.2): the first-layer ROMs are 858 x 1083 blocks each, the clock is one routed net
  with arrivals from 2 to 240 rt, and a ROM that launches on the falling edge has to wait for
  its latest consumer. Three things would shorten it, none tried here: a balanced clock
  (`route.clock_tree` is experimental and off), ROM outputs registered next to the macro, so
  the pair that sets the hold plan is 30 blocks apart instead of a thousand, or first-layer
  ROMs split into smaller macros (four 512 x 64 instead of two 1024 x 64). The flat
  placement estimates 300 rt against 364 for four layers, but its route was not finished
  (section 4.2).
- **Lamp fields and the router** (section 4.1): the hard pass fails most lamp nets and sink
  repair recovers them at about 3 s per sink. The lanes of a lamp field are a fixed, countable
  resource, so the order could be planned (inner lamps first, the level underneath assigned
  before pad level) instead of found by ripping. Entering pads from all four sides in the
  pocket filter was tried and changes nothing.
- **The CPU is idle while the engine writes.** picorv32 starts a burst and polls; a symbol
  never touches it. A 20-instruction sequencer would do and saves the CPU, the program ROM
  and the register file, but no clocks.
- **More ROM.** 1.46 -> 1.40 nats costs 3.3 times the first-layer bits (section 2.3): two more
  ROM tiers, no more clocks. The limit is area and route time, not timing.
- **The lamp line** is 8 symbols because 280 pads already take a 225-block strip; a longer line
  wants a multiplexed display (row scan), which the eye would see flicker at 20 TPS, or simply
  more strip. Lower case only; the font has no descenders.
- **Sampler quality:** 32 noise levels from 5 LFSR bits per score. Enough for text at T = 0.8;
  not a calibrated sampler.
