# A DMA-fed systolic array (roadmap stage 2 -> 3)

Branch `sa-dma` (from master b7c5807, 2026-12-03). pico_sa (docs/multi_macro.md) fed its 4x4 array
one activation vector per CPU store, about 10 CPU cycles per vector. Here a small DMA engine streams
an on-die activation buffer into the array at one vector per cycle and writes every result to on-die
result RAMs; the CPU fills the buffer, queues descriptors over MMIO, polls a status register and reads
the results back. Array, buffers and DMA are one parameterised Verilog file (`examples/rom/sa_dma.v`).

## 1. Prior art: reuse or adapt?

Surveyed before settling the design (2026-12-03, web). None is worth reusing unmodified: all are
bus-mastering memory-to-memory engines whose logic goes to the bus protocol (bursts, outstanding
transactions, alignment, arbitration). Our engine reads a private synchronous RAM and writes private
RAMs: it is an address generator plus a valid strobe, and every gate costs about 40+ blocks.

| design | area (published) | descriptor | transfer model | CPU side | licence | fits picorv32 native bus? |
|---|---|---|---|---|---|---|
| [PULP uDMA](https://github.com/pulp-platform/udma_core) ([doc](https://core-v-mcu-documentation.readthedocs.io/en/latest/doc-src/udma_subsystem.html)) | 15.4 kGE ([iDMA paper](https://arxiv.org/html/2305.05240v2) table V) | per-channel registers SADDR / SIZE / CFG, shadow "next" + live copy | 1 RX + 1 TX channel per peripheral, 1-D, "continuous" auto-reload | APB config, done events | Solderpad 0.51 | no (APB + TCDM) |
| [PULP iDMA](https://github.com/pulp-platform/iDMA) | < 2 kGE smallest backend; ND midend ~11 kGE | 1-D backend request {src, dst, len}; register or in-memory frontends | frontend / midend / backend split; ND midend = per-dim {reps, strides} | generated register frontends; AXI, OBI, TL-UH backends | Solderpad 0.51 | close via OBI, but the legalizer / decoupling FIFOs are wasted on a local SRAM |
| [OpenTitan DMA](https://opentitan.org/book/hw/ip/dma/index.html) | not published (large: inline SHA-2, range checks) | registers SRC/DST/SIZE/CHUNK/CONTROL(go)/STATUS | 1 channel, 1-D, inc / fixed / wrap | TL-UL, IRQs or polling | Apache-2.0 | no (TL-UL) |
| [LiteX WishboneDMAReader/Writer](https://github.com/enjoy-digital/litex/blob/master/litex/soc/cores/dma.py) | not published (tiny FSM + FIFO) | CSRs base / length / enable / loop; done | 1 stream per instance, 1-D | CSR polling | BSD-2 | no (Migen, Wishbone) |
| [Xilinx AXI CDMA / DataMover](https://docs.amd.com/r/en-US/pg034-axi-cdma) | per-device tables | SA, DA, BTT (write starts); SG descriptors in memory | 1 channel, linked list | AXI-Lite, IRQ | proprietary | no |
| [OpenCores wb_dma](https://opencores.org/projects/wb_dma) | not published (up to 31 channels) | per-channel CSR / size / addr / masks; 4-word in-memory descriptors | linked list, circular buffers, priorities | Wishbone, IRQs | BSD-style | no |
| [Arm PL230 / DMA-230](https://www.arm.com/products/silicon-ip-system/embedded-system-design/dma-230) | 3-10 k gates (Arm) | 4-word control structure per channel in memory (end pointers, packed control word) | 1-32 channels, ping-pong, scatter-gather | APB / AHB, IRQs | proprietary | no |

Decision: **our own RTL, with their ideas**:
- iDMA's split, in miniature: the MMIO registers are the frontend, a descriptor queue + address
  counters the midend, the RAM read strobe + a valid/address delay line aligned with the array's skew
  the backend.
- uDMA's shadow / live registers and PL230's ping-pong become a QD-deep descriptor queue: the CPU
  queues the next job while one runs.
- PL230's compact control words: a descriptor is two 32-bit stores.
- OpenTitan/LiteX-style polled status (busy, queue fill, done count) and a run bit; no interrupts.
- Skipped: in-memory linked lists, multi-channel arbitration, bursts, alignment, outstanding
  transactions.

## 2. Design (`examples/rom/sa_dma.v`, `pico_dma.v`)

```
           MMIO (picorv32 native bus, one wait state)
 CPU ──┬── DESC0/DESC1 ──> descriptor queue (QD) ──> engine: src/dst address counters, len, strides
       ├── ACT rows ──W──> activation buffer: NB = N*DW/32 banks of 2^AW x 32 (2R1W)
       │                    port 1 = DMA read (all banks, one row per cycle), port 2 = CPU read-back
       │                              │ one N-vector per cycle
       │                              v
       │                   N x N weight-stationary array (input skew, sums move south)
       │                    weights: one 16 x N*DW ROM per row, selected per descriptor
       │                              │ column j's sum leaves the bottom N + 1 + j cycles after entry
       │                              v
       └── RES rows <──R── N result RAMs (one per column, 2^AW x 32)
                            write port = column j's sum (+ old word in acc mode), at row dst + v*dstride
                            port 1 = CPU read, port 2 = old word for accumulation
```

**Parameters**: `N` (array side; N*DW a multiple of 32), `DW` (signed data width, 8 tested), `AW`
(buffer depth 2^AW; 5 = the proven 32x32 register-file macro), `QD` (descriptor queue depth). The
CPU can read them back from `CAPS`.

**Buffers: the 32x32 2R1W register-file macro (option a).** The only proven writable shape is 32x32
2R1W (`mem::measured`); its two read ports are both used. Activation buffer: N*DW/32 banks side by
side, so an N-vector is one row read from every bank in one cycle (N=4: 1 bank, N=8: 2). Results:
one RAM per column. Each column's sum leaves the array on its own cycle (the skew), so each column
writes its own RAM, one row per cycle, without a deskew buffer, and keeps all 2*DW+log2 N bits
(sign-extended to 32). Accumulation reads the old word on port 2 one cycle ahead. The RAM is
write-first, so `dstride 0` + `acc` (every vector summed into one row) also works. Cost: N/4 + N
macros of 388x259 blocks each. A wider proven shape (32x64, or a 1R1W) would halve the count at N=8;
that is option (b), not built. Flops (c) would cost 1,024 flops per buffer.

**Descriptor and registers** (two stores per descriptor):

| offset | dir | contents |
|---|---|---|
| 0x0040 DESC0 | W | `{dst[31:24], sstride[23:16], len[15:8], src[7:0]}` (staged) |
| 0x0044 DESC1 | W | `{acc[16], wsel[11:8], dstride[7:0]}`; pushes `{DESC1, DESC0}` onto the queue |
| 0x0048 STATUS | R | `{busy[16], queued[15:8], done[7:0]}`; done = descriptors whose last result is written |
| 0x004C CAPS | R | `{N, DW, AW, QD}` |
| 0x0050 CTRL | W | `run[0]`: the engine takes descriptors only while 1 (0 after reset) |
| 0x1000 + 4(row*NB + bank) | RW | activation buffer |
| 0x2000 + 4(col*2^AW + row) | R | result RAM of column col |

Addresses and strides are taken mod 2^AW (rings; stride 255 = -1). A descriptor streams `len` vectors
`src, src+sstride, ...` with weight set `wsel` and writes vector v's results to row `dst + v*dstride`.
The address fields are 8 bits, so the same map holds up to 256-row buffers.

**Engine.** IDLE / DRAIN / LOAD / RUN. In RUN it issues one buffer row per cycle (RAM read address =
the src counter). A descriptor with the weight set already loaded is taken in the cycle the previous
one issues its last vector, so descriptors follow back to back. A new weight set first waits until
the last vector has passed every PE (2N-1 cycles after its issue), then selects the ROM word; the PEs
load it 2 cycles later and streaming resumes: 2N bubbles per weight switch. A delay line carries
`{valid, acc, last, dst}` beside the data (2N+1 stages); column j writes at stage N+1+j, and `done`
counts at the last stage. `run` lets the CPU queue QD descriptors before the engine starts, so the
first QD stream without a gap even though the CPU needs about 30 cycles per descriptor push.

**Bug found in sa4.v (pico_sa).** Its input skew gives rows 0 and 1 the same delay (one register
each), so row 1 met the previous vector's partial sum. pico_sa summed every vector of a job into one
accumulator, so the sums were still right and the test could not see it. sa_dma.v gives row i i+1
registers; per-vector results expose any skew error.

**Ternary option (`TERNARY=1`).** The same engine drives `ts_array` (tsa.v, branch ternary-sa): 2-bit
weights (bit 0 nonzero, bit 1 negative), row ROMs 16 x 2N, partial sums DW + log2 N + 1 bits; the
result RAM words stay 32 bits. `PE_RST=0` drops the reset on the ternary PEs' x and partial-sum
registers (the weight keeps it): after reset the skew registers feed x = 0, so the PEs flush within
N cycles, long before the first descriptor. `pico_tdma8n` = 8x8 ternary with `PE_RST=0`.

**Gate cost** (`tmp/dma/cost/cost.sh`, per module, memories as macros): DMA control + result adders
(`sd_dma` without the array) 2,137 cells / 246 flops at N=4 and 3,416 / 311 at N=8, plus 38 cells of
write-first bypass per RAM. That is 19% of the int8 4x4 coprocessor (11.9k cells: 16 PEs x 586) and
9% at 8x8 (42.3k: 64 x 593). Most of it scales with N: the N 32-bit accumulate adders and the result
read mux; the queue (2 x 49 flops) and FSM are fixed.

## 3. Program and checks (`pico_prog.py dma|tdma N`)

The CPU copies 32 activation vectors from its ROM into the buffer, reads one row back (port 2) and
`CAPS`, queues 7 descriptors (QD = 2, then `run`; the rest as queue slots free), polls `done`, reads
all 32 x N result words, stores each to OUT, then a checksum and 123456789. The descriptors cover:
a 16-vector stream, a second descriptor with the same weights (back to back with it: 24 vectors in
24 cycles), a weight switch to the int8 corners (ternary: set 15 = all -1), stride 3, an accumulate
descriptor onto those rows (K tiling), a 5-vector reduction into one row (`dstride 0` + acc), and
stride -1 with source and destination wrapping. `dma_model` computes the expected result RAMs from
the matrix arithmetic alone (ternary weights from `tsa_prog.tsa_weights`); 132 stores for N=4, 261
for N=8.

Every design: RTL testbench passes against the Python stores; the synthesized netlist under
iverilog gives the RTL's vectors (`run.sh`, `RF=1`).

## 4. Results

Binary: built from b7c5807 (this branch's first base, `CARGO_TARGET_DIR=target-dma`; sa-dma changes no Rust and gpl is the same on master 01468f5, but master's Rust has moved since, so these runs are not master-binary runs). Flow:
`AGNI_MEM_MACRO=1 BIN=... bash examples/rom/flow.sh <design>_rf SEED OUT` from the worktree root
(place-export, gpl defaults, `sim-mc-lockstep --placement-init --refine-temp 0 --sta`). Logs in
`tmp/dma/{d4,d8,t8,t8n}/` (gitignored). Every PASS row: 0 failed nets after sink repair, 0 HARD DRC,
0 router violations, 0 hold violations, lockstep 0 differing cycles over the whole program, CHECK
PASS. Wall times were taken on a loaded machine (6-12 jobs sharing it).

| design | cells / flops | macros | die | blocks | seed: period (reg2reg / high) | cycles | wall / peak |
|---|---|---|---|---|---|---|---|
| **pico_dma4_rf** (int8 4x4) | 17,336 / 1,417 | 6 RF + 5 ROM | 2624² | 6.50-6.58M | s1 945 (375/132), s2 **900** (404/101), s3 1049 (449/140) | 4497 | 1123-1219 s / 2.2 GB |
| pico_dma8_rf (int8 8x8) | 47,182 / 3,326 | 11 RF + 9 ROM | 4352² | 17.6M | s1 **SIGN-OFF FAIL** (0 failed nets, 2 HARD: ERC.SHORT.3 + DRC.SUP.1, one wire of net 32458 on net 2's wire at (663,1-2,601)); s2 **1574** (605/157) PASS | 7871 | 2889 s / 3.1 GB (s1), 4787 s / 6.1 GB (s2) |
| **pico_tdma8n_rf** (ternary 8x8, PE_RST 0) | 16,531 / 2,510 | 11 RF + 9 ROM | 2608x2592 | 8.0-8.1M | s1 **860** (432/124), s2 928 (448/66) | 7871 | 1627-1774 s / 2.6 GB |
| **pico_tdma8_rf** (ternary 8x8, PE resets) | 18,171 / 2,510 | 11 RF + 9 ROM | 2704x2688 | 8.2-8.8M | s1 1043 (486/107), s2 **924** (377/76) | 7871 | 1582-1783 s / 2.7 GB |

Logs: `tmp/dma/d4/pico_dma4_rf_s{1,2,3}.log`, `tmp/dma/d8/pico_dma8_rf_s{1,2}.log`,
`tmp/dma/t8n/pico_tdma8n_rf_s{1,2}.log`, `tmp/dma/t8/pico_tdma8_rf_s{1,2}.log`.

## 5. Throughput

| | MAC/cycle streaming | cycles per vector | period (best / worst seed) | MAC/rt streaming |
|---|---|---|---|---|
| pico_sa (int8 4x4, CPU-fed, multi_macro.md) | 16 | 29 (lw + sw + loop, measured in RTL) | 827 / 864 | 0.00067 / 0.00064 |
| **pico_dma4** (int8 4x4, DMA) | 16 | **1** | 900 / 1049 | **0.0178 / 0.0153** (24-28x) |
| pico_dma8 (int8 8x8, DMA) | 64 | 1 | 1574 | 0.041 |
| pico_tsa8 (ternary 8x8, CPU-fed, ternary_sa.md) | 64 | 43 | 865 / 971 | 0.0017 / 0.0015 |
| pico_tdma8 (ternary 8x8, DMA, PE resets) | 64 | 1 | 924 / 1043 | 0.069 / 0.061 (40-46x) |
| **pico_tdma8n** (ternary 8x8, DMA, PE_RST 0) | 64 | **1** | 860 / 928 | **0.074 / 0.069** (45-49x) |

- **One vector per cycle** while a descriptor (or several with the same weight set) streams: the
  testbench's longest run is 24 back-to-back vectors (the two first descriptors).
- **Latency** of one matrix-vector product: issue to the last column written = 2N + 2 cycles
  (10 for N=4, 18 for N=8); the results of consecutive vectors overlap, so the cost per product is
  1 cycle.
- **Weight switch**: 2N bubbles (drain + ROM select + load).
- **The test program's DMA phase**: 43 vectors in 361 cycles from first to last issue (0.12
  vectors/cycle). The engine is idle most of that time: the CPU needs about 30 cycles to push a
  descriptor, the queue holds 2, and 3 of the 7 descriptors switch weights. Larger descriptors (or a
  deeper queue, or a descriptor list in the buffer) close that gap; the array side is already at
  1/cycle.
- **The ternary gap** (CPU-fed 0.0015 MAC/rt against a peak of 0.066-0.074): the DMA streams at
  0.061-0.069 MAC/rt with the PE resets (pico_tdma8, 924-1043 rt) and 0.069-0.074 without
  (pico_tdma8n, 860-928 rt), i.e. it closes the whole gap while streaming; the DMA adds no
  period over the CPU-fed SoC (865-971 rt). Averaged over this test program's DMA phase it reaches
  0.12 x 64 / 928 = 0.008 MAC/rt, 5x the CPU-fed rate, limited by descriptor issue, not the array.

## 6. Scaling with N

| | int8 N=4 | int8 N=8 | ternary N=8 (PE_RST 0) |
|---|---|---|---|
| cells (SoC) | 17,336 | 47,182 (2.7x) | 16,531 |
| die | 2624² | 4352² (2.75x area) | 2608x2592 |
| blocks | 6.5M | 17.6M | 8.0M |
| period | 900-1049 | 1574 (1 seed) | 860-928 |
| MAC/rt streaming | 0.015-0.018 | 0.041 | 0.069-0.074 |
| route + sign-off / whole flow | 808-887 s / 19-20 min | 3481 s / 80 min | 961-1103 s / 27-30 min |
| peak memory | 2.2 GB | 3.1-6.1 GB | 2.6 GB |

**Cheaper ternary PE** (`PE_RST=0`): 18,171 -> 16,531 SoC cells (-1,640, 26 per PE, -9% of the SoC),
8.2-8.8M -> 8.0-8.1M blocks, die 2704x2688 -> 2608x2592, period 924 / 1043 -> 860 / 928 rt on the same
seeds; same vectors, lockstep clean.

int8 8x8 quadruples the PEs (37.9k cells of 47k) and the period grows 1.6x (clock arrival 6..668 rt
over a 4352-block die), so MAC/rt grows 2.5x. The ternary 8x8 has the int8 4x4's size and period at
4x its MACs. N=16 int8 would need a 128-bit weight ROM row (ROM width limit 64: split the row) and
4 activation banks; ternary N=16 (32-bit ROM rows) fits the current generator.

## 7. Open issues

- **pico_dma8_rf s1: 2 HARD DRC after routing** (one wire resting on a foreign wire, ERC.SHORT.3 +
  DRC.SUP.1 at (663, 1..2, 601), nets 2 and 32458). The router reported 0 violations; the sign-off
  deck caught it. Router internals (another branch owns them); s2 is clean.
- Descriptor issue limits the program-level rate (above); a descriptor list read from the buffer
  (PL230-style scatter-gather) or QD > 2 would fix it at some flops per entry.
- Buffers are the 32x32 2R1W register-file macro, the only proven writable shape: N/4 + N RF macros
  (11 at N=8). A 32x64 or 1R1W shape (option b, needs an MCHPRS proof like `mem::measured`) would
  halve them.
- The weight ROMs limit int8 N to 8 (row width 8N <= 64); weights are read-only (a weight-load
  channel into writable weight RAMs is the next step for real models).
- pico_sa's `sa4.v` has the row-1 skew bug described in section 2 (harmless for its accumulate-all test).
