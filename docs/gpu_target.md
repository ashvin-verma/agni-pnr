# A GPU target: Vortex (2026-12-17, branch gpu-target)

Question: does an open GPU fit the flow, and what is the smallest configuration worth bringing up?
Target: [Vortex](https://github.com/vortexgpgpu/vortex) (Apache-2.0), a RISC-V GPGPU: RV32/64 cores
that run warps of threads, plus a kernel management unit (KMU) that launches a kernel over a grid of
blocks. Sources, licence and the exact configuration: `examples/vortex/PROVENANCE.md`.

## 0. Result

- **Vortex fits.** Its minimum configuration (1 core, 1 warp x 1 thread, RV32I plus the GPU
  instructions, no caches, a 32-bit memory bus) is **26,130 cells** with our recipe, between
  pico_tdma8n_rf (16.5k) and pico_dma8_rf (47.2k). 2 threads are 40.7k, 2 warps x 2 threads 52.9k,
  4 threads 66.0k; M + Zicond add 9.0k.
- **Its memories need no new macro.** 17 small queues and register banks, 4.7 kbit, become flops.
  The kernel ROM and the result RAM of the SoC use the ROM macro and the register-file macro.
- **No flow change.** Synthesis script, wrapper, kernels, testbench, design yaml; nothing under
  `src/` or `tools/`.
- **`vx_soc`** (24.6k cells + 2 macros; only `clk` and `resetn` levers) launches two kernels over
  16 blocks, reads 24 result words back and checks them on the die. RTL (sv2v + iverilog) and the
  synthesized netlist (slang + Yosys) agree on every output of all 5,351 cycles. The same kernels
  written in Rust build with the rustc target the repository already uses and pass on the RTL.
- **The flow closes it, flat and at 4 layers, with the full bar** (defaults, gpl seed 1): 0 failed
  nets, 0 HARD DRC, 0 router violations, LVS PASS, 0 hold violations, the at-speed run and the
  every-pin lockstep clean in MCHPRS over all 5,352 cycles (the vectors carry `done` and `pass`),
  0 burnouts, CHECK PASS. Flat: 3088 x 3088, 9.07M blocks, period **695 rt**, 52 min, 3.2 GB.
  `place.layers: 4`: 1552 x 1536, 7.95M blocks, **422 rt**, 45 min, 2.3 GB (section 7).

## 1. Candidates and licences

| core | licence | usable here | size with our recipe |
|---|---|---|---|
| **Vortex** (vortexgpgpu/vortex, v3.0, commit `fcc488cd`) | Apache-2.0 | yes: read unmodified from a clone; netlists and vectors derived from it stay Apache-2.0 | 26.1k cells at the minimum (section 3) |
| tiny-gpu (adam-maj/tiny-gpu) | **none** | no: no licence file (upstream issue #7), so neither RTL nor netlist may be redistributed | 21,032 cells at its default 2 cores x 4 threads; 5,257 at 1 x 2 (measured, not kept) |
| MIAOW (BSD-3), Nyuzi (Apache-2.0), Ventus (MulanPSL-2.0), FlexGripPlus (MIT, VHDL) | permissive | not measured: each is larger than Vortex's minimum or needs caches / another frontend | |
| GPLGPU | GPL-3.0 | no (copyleft, fixed-function) | |

tiny-gpu would be the fallback on size alone (a teaching design: 8-bit data, 16-bit instructions,
11 opcodes, no launch model beyond a thread count). It is ruled out by its missing licence, and
Vortex fits, so it is not needed.

## 2. Reading Vortex

Vortex is SystemVerilog with packages, interfaces and unpacked-array ports. Yosys' own frontend
cannot read it. Two frontends that can, both used:

- **Yosys + slang** (`plugin -i slang; read_slang`, in oss-cad-suite): what upstream's own
  `hw/syn/yosys` flow uses. Synthesis goes through it. 25 to 40 s per configuration, under 3 GB.
- **sv2v v0.0.13** to plain Verilog, then iverilog: the RTL simulation, so that the reference the
  netlist is compared with does not come from the frontend that produced the netlist. sv2v inlines
  every module with an interface port: 57 modules, 5 MB, most of it the top; 20 to 30 minutes and
  1.7 GB to convert, then 7 s to compile and 3 s to simulate. Two mechanical fixes were needed, in
  `vortex_sv2v.sh` and `sv2v_post.py`, neither touching logic: sv2v on Windows cannot write
  non-ASCII characters (comments and messages; replaced in a copy), and iverilog cannot evaluate
  the elaboration-time assertions (removed) or resolve four constant width functions by
  hierarchical name (declared at module level instead). (Verilator, upstream's simulator, needs
  a C++ compiler; none is installed here.)

Configuration is by `-DVX_CFG_...` defines over the defaults of `VX_config.toml`;
`ci/gen_config.py` (the only upstream script run, read first) turns the TOML files into headers.
`examples/vortex/vortex_synth.sh` sizes any configuration with our recipe
(`synth -flatten -run begin:fine; memory_map; techmap; opt; dfflegalize; abc -g AND,NAND,OR,NOR,XOR,MUX`)
and lists every memory before it is mapped (`mem_report.py`). Without upstream's `ASIC` define all
RAMs stay behavioural, so Yosys sees them as `$mem_v2`.

## 3. Sizes

Cells of the flow's library (AND, NAND, OR, NOR, XOR, NOT, MUX, DFF, DFFE). F extension off
everywhere; caches and local memory off (the core's requests go straight to the memory bus).
"Bus" is the top-level memory port: upstream's default is two ports of 512-bit blocks
(`MEM_BLOCK_SIZE` 64 bytes, 2 banks), "32" is `MEM_BLOCK_SIZE=4`, one bank.

| top / configuration | bus | flop cells | cells | of them flops | memories (all to flops) |
|---|---|---|---|---|---|
| `Vortex`, 1 warp x 1 thread, RV32I | 512 x 2 | DFF only | 46,165 | 12,905 | 17, 4,706 bits |
| same | 512 x 2 | DFFE | 35,482 | 12,906 | same |
| **same (chosen)** | **32** | **DFFE** | **26,130** | **8,438** | **17, 4,706 bits** |
| `Vortex`, 2 warps x 1 thread, RV32I | 32 | DFFE | 34,654 | 11,135 | 18, 6,556 bits |
| `Vortex`, 1 x 1, RV32IM + Zicond | 32 | DFFE | 35,133 | 8,899 | 18, 4,730 bits |
| `Vortex`, 1 x 2, RV32I | 32 | DFFE | 40,688 | 13,813 | 24, 7,815 bits |
| `Vortex`, 2 x 2, RV32I (upstream's "tinygpu" shape without M) | 32 | DFFE | 52,887 | 17,797 | 25, 10,748 bits |
| `Vortex`, 1 x 4, RV32I | 32 | DFFE | 65,974 | 22,344 | 26, 13,958 bits |
| `VX_core_top` (one core, no KMU / cluster), 1 x 1 | - | DFF only | 29,919 | 7,842 | 16, 4,690 bits |
| `VX_core_top`, 2 x 2 | - | DFF only | 64,991 | 16,721 | 24, 10,772 bits |
| `VX_core_top`, 1 x 4 | - | DFF only | 85,335 | 21,467 | 25, 13,838 bits |

For scale: upstream's own Yosys baseline (ASAP7 cells, `ci/baselines`) is 690k cells for a core at
8 x 8 and 1.44M for the top at 4 x 4 with caches and FPU.

What sets the size at the minimum:

- **The bus width.** With 512-bit blocks the top has 2,358 port bits and the memory arbiter and
  bypass paths are 512 bits wide: 9.4k cells, and a port row 9,440 blocks long (the die may not be
  narrower than its port row). A 4-byte block gives a 32-bit word bus and 310 port bits.
- **Enable flops.** 75% of the flops have an enable; keeping `$_DFFE_PP_` (as SERV and SHA-256 do)
  saves 23% of the cells.
- **Threads cost more than warps or the KMU.** A second thread adds 14.6k cells (a register file
  and a lane of the datapath), a second warp 8.5k, M + Zicond 9.0k. The KMU, cluster, socket and
  memory arbiter around one core are about 3k (`VX_core_top` 1 x 1 with DFFE is 23,023).

## 4. Memories

The chosen configuration has 17 memories, 4,706 bits. None fits a macro and none needs one:

| memory | shape | ports | to |
|---|---|---|---|
| dispatcher buffers (ALU, LSU, SFU) | 3 x (4 x 178) | 1R sync / 1W | flops |
| LSU request buffer, request queue | 8 x 57, 4 x 75 | 1R sync / 1W | flops |
| instruction buffer | 4 x 98 | 1R sync / 1W | flops |
| CTA context | 1 x 264 | 1R sync / 1W | flops |
| **register file** | 4 banks of 8 x 32 | 1R sync, read-first / 1W with byte enables | flops (1,024) |
| barrier state, phase | 8 x 9, 8 x 1 | 1R sync / 1W | flops |
| fetch tag store | 1 x 32 | 1R **async** / 1W | flops |
| warp / CTA bookkeeping | 1 x 4, 1 x 2 | 1R sync / 1W | flops |
| a decode table Yosys turned into a ROM | 8 x 2 | read only | logic (`memory_map`) |

The two macros the library has are not what these are: the register-file macro is 32 x 32 with two
read ports and a whole-word write enable (Vortex reads one operand per cycle per bank and writes
with byte enables); the ROM macro wants a read-only memory of at least a few hundred bits to pay
for its decoder. As flops they are 4.7k of the 8.4k flops and are already in the cell counts.

What the SoC around the GPU needs, and gets from the library as it is:

- **Kernel ROM**, 256 x 32, synchronous read: the 2-D ROM macro (458 x 315 footprint).
- **Result RAM**, 32 x 32, two read ports (GPU, host read-back), one write port: the register-file
  macro (388 x 259).

What is missing for larger configurations:

| wanted | why | missing |
|---|---|---|
| data RAM beyond 32 words | any kernel with more than a handful of outputs; a stack | a denser 1R1W RAM macro (the register-file macro costs 388 x 259 per kilobit); or several register-file macros (multi-macro placement exists) |
| I/D caches (upstream default 16 KiB each) | none on-die: with the ROM and RAM one or two cycles away a cache only adds cells | nothing: leave them off |
| M extension | multiplies in index arithmetic and most real kernels | 9.0k cells with Zicond (section 3) |
| F extension | float kernels | not measured (FPU with fused multiply-add, divide, square root); expect tens of thousands of cells |
| more threads / warps | the point of a GPU | cells: section 3 |

## 5. Die, blocks, time and memory

Rule of thumb from the measured designs (flat, defaults, utilisation 0.8): the die is about 400
blocks² per cell (SERV 436, SHA-256 411, pico_tsa8_rf 393, pico_dma8_rf 401), peak RSS about
0.31 GB per million blocks² of die (1.6 GB at 5.3M, 1.9 at 6.4M, 2.2 at 6.9M, 6.2 at 18.9M), and
route + sign-off time grows from 130 s per million (SHA-256, 5.3M) to 190-250 s per million
(pico_dma8_rf, 18.9M). `place.layers: 4` divides the footprint by about 4 and, on the measured
designs, gives 0.69-0.84x the blocks, 0.56-0.76x the RSS and 0.28-0.97x the route time
(docs/routing_3d.md).

Estimated before the first run, for `vx_soc` (then 24.8k cells, 2 macros; place-export gives the
die): flat 3104 x 3088 = 9.6M blocks², 3.0 GB, 24-30 min to route; at 4 layers 1552², 1.7-2.3 GB.
Measured (section 7, two netlists, on a machine with a varying load): flat 3.2 GB and 19-22 min;
4 layers 2.2-2.3 GB and 14-18 min. The rule holds, so for the larger configurations (cells from
section 3; area with the cells, RSS with the area, time with area^1.3, from the slower pair of
`vx_soc` runs):

| configuration | cells | flat die | flat RSS | flat place + route | 4-layer die | 4-layer RSS | 4-layer place + route |
|---|---|---|---|---|---|---|---|
| 1 x 1 RV32I (`vx_soc`, measured) | 24.6k | 3088² | 3.2 GB | 19-22 min | 1552 x 1536 | 2.2-2.3 GB | 14-18 min |
| 1 x 1 + M + Zicond, or 2 warps x 1 | 35k | ~3,600² | ~4.3 GB | ~33 min | ~1,800² | ~3.0 GB | ~27 min |
| 1 x 2 | 40.7k | ~3,900² | ~4.9 GB | ~40 min | ~1,950² | ~3.5 GB | ~32 min |
| 2 x 2 | 52.9k | ~4,400² | ~6.4 GB | ~56 min | ~2,200² | ~4.5 GB | ~45 min |
| 1 x 4 | 66.0k | ~4,900² | ~8.0 GB | ~75 min | ~2,450² | ~5.7 GB | ~60 min |

Cross-check: pico_dma8_rf, 47.2k cells and 20 macros, measured 4352², 6.2 GB, 59-80 min.
Sign-off comes on top and scales with the test's cycle count: 33 min flat and 29 min at 4 layers
for `vx_soc`'s 5,352 cycles (section 7); its memory peak is within 10% of the route's (3.19
against 3.11 GB flat, 2.34 against 2.18 GB at 4 layers). The machine
has 6 to 15 GB free depending on what else runs, so 2 x 2 is the largest that fits flat and 1 x 4
needs the 4-layer stack.

## 6. Test strategy

**What "works" means.** A CPU has CHECK PASS: a program stores a magic number. The GPU equivalent
is a kernel launch: the host programs the KMU's device configuration registers (startup address,
kernel entry, argument pointer, grid and block dimensions), pulses `start`, waits for `busy` to
fall, and reads the output buffer. `vx_soc` does all of it on the die, like `pico_soc`, so the
only levers are `clk` and `resetn`:

- a host sequencer (a table of DCR writes from `vx_prog.py`, a `start` pulse, a wait for `busy` to
  rise and fall as upstream's `sim/rtlsim` does) launches **two kernels**;
- after each launch it reads the result RAM back word by word on the RAM's second read port onto
  the outputs `out` / `nout` and adds the words up;
- at the end `done` rises and `pass` = (sum == the expected checksum).

Launch 1 is `vecadd` over a grid of 8 blocks (`c[i] = a[i] + b[i]`, `i` = the block index CSR;
upstream's `tests/kernel/vecadd` in miniature). Launch 2 is `fold` over a 4 x 2 grid: 2-D block
index, loads of launch 1's results from the RAM, a loop whose trip count depends on the block, a
branch taken for some blocks and not others. 24 words are read back. The expected words come from
Python arithmetic in `vx_prog.py`, not from any simulation.

What this exercises: the KMU launch and the DCR bus, CTA dispatch over 1-D and 2-D grids with warp
re-entry (the scheduler rewinds the PC over the entry window for every block after the first),
`wsync` and `tmc`, the CSRs a kernel reads, fetch, decode, ALU, branches, loads and stores, both
memory macros. What it cannot: `wspawn`, `split` / `join`, barriers and anything else that needs a
second thread or warp.

**Checks, in order.**

1. RTL (sv2v + iverilog) with `vx_soc_tb.v`: every word read back equals `vx_soc.exp`, `done` and
   `pass` rise; writes `vx_soc.tv` (inputs and outputs of every cycle).
2. Synthesized netlist (slang + Yosys), same testbench: its vectors must equal the RTL's byte for
   byte (`cmp`). Two frontends, so a frontend bug shows as a difference.
3. The flow, `test.kind: vectors`: the routed design in MCHPRS against `vx_soc.tv` on the output
   ports every cycle, every pin against the gate model (lockstep), and the rest of the bar.

**Kernel toolchain.** Upstream builds kernels with a RISC-V GCC or LLVM toolchain, its runtime
(`sw/kernel`) and newlib. None of that is needed for kernels of this size:

- today: `vx_prog.py` assembles the image with the 60-line RV32I encoder `pico_prog.py` already
  has, plus the CSR reads and the two GPU instructions (51 words);
- next: **rustc with the `riscv32i-unknown-none-elf` target, as `tools/isa` uses.**
  `examples/vortex/rs/kernels.rs` is the same two kernels in Rust (`#![no_std]`, the entry window
  in `global_asm!` with `.insn` for the GPU instructions, block-index CSRs through `asm!`).
  One rustc command and an 8-line linker script; `vx_prog.py --elf` takes the code and the
  kernel addresses from the ELF and refuses an image that touches the stack pointer. Measured:
  52 words against 51 by hand, the entry window is the same five words, and the image passes on
  the RTL with the same 24 words (done at cycle 5,147 instead of 5,343). It is not the image in
  the ROM of the routed design; `RS=1 run.sh` runs it.

What a kernel needs from the image is small and fixed by the hardware: the entry window at the
startup address must be exactly five instructions (read the kernel entry and argument CSRs, call,
`wsync`, `tmc x0`), because the scheduler re-enters a reused warp by rewinding the PC by 20 bytes.
A kernel that calls other functions needs a stack pointer per thread, which needs data RAM
(section 4).

## 7. Bring-up: vx_soc

`examples/vortex/vx_soc.v`: the unmodified `Vortex` top + the host sequencer + ROM + RAM.
No flow or Rust change was needed: synthesis config, wrapper and test only, so every existing
design routes as before by construction (`git diff 496b85b --stat` has no file under `src/` or
`tools/`).

**Bus and memory.** Vortex's memory bus is request valid/ready (read or write, word address,
data, byte enables, tag) and response valid/ready (data, tag echoed); writes are not answered.
The wrapper accepts one request at a time, reads ROM and RAM on the accepting edge and answers a
read the cycle after, holding the address until the response is taken. Address bit 28 selects
the RAM. Stores are whole words (the RAM macro has one write enable); the kernels only store
words. Reset comes from a flop (`rst <= !resetn`), so the lever feeds one pin.

**Synthesis** (`run.sh`): slang reads Vortex, Yosys' own frontend reads `vx_soc.v`, then the
recipe with `memory_map` on everything except the ROM and the RAM. One thing was new: ABC proved
three signals constant and left gates fed by constants (an AND with an input tied to 1, a MUX
with an input tied to 0, a flop with D tied to 0). The flow has no tie cells; a pin tied to 1
fails LVS (`LVS.CONST1`, the first flow runs stopped there after routing clean), and none of the
earlier designs had one. `run.sh` now runs `opt`, ABC and `opt` once more after the first ABC
pass, and `netlist_check.py` fails the build on a cell type outside the library or a pin tied
to 1. After it no cell input is tied to a constant at all.

Netlist: **24,563 cells** (AND 4,802, NAND 3,472, OR 1,308, NOR 791, XOR 774, NOT 391, MUX 5,394,
DFFE 5,636, DFF 1,995) + the ROM and RAM macros, 24,661 nets, 45 port bits. (The first netlist,
with the constant-fed gates, was 24,786 cells.) Vortex alone is 26,130; inside the SoC the inputs
the wrapper ties off (the command-processor port, the DCR read/write select) let some logic fall
away.

**Simulation.** RTL (sv2v + iverilog) and the synthesized netlist both read back the 24 expected
words and raise `done` and `pass` at cycle 5,343 of 5,351 (540 instructions over 16 blocks: about
10 cycles per instruction with one warp and no caches). The two vector files are equal byte for
byte, every output on every cycle.

**Flow runs** (`farm/designs/vx_soc.yaml` as committed, defaults, gpl seed 1, binary of master
496b85b; the machine was shared with other farms, so times are upper bounds).

Both configurations meet the full bar (runs of 2026-12-17):

| | flat | `place.layers: 4` | ratio |
|---|---|---|---|
| die | 3088 x 3088 | 1552 x 1536 per layer (box 1562 x 57 x 1540) | 0.25 |
| blocks / wire blocks / repeaters | 9.07M / 3.91M / 254k | 7.95M / 3.35M / 214k | 0.88 / 0.86 / 0.85 |
| failed nets: hard pass -> after repair | 48 -> **0** | 58 -> **0** | |
| HARD DRC / router violations | **0 / 0** | **0 / 0** | |
| LVS | **PASS** (59,866 of 59,866 connections) | **PASS** | |
| hold violations (129,586 flop pairs) | **0** (worst slack 16) | **0** (worst slack 16) | |
| clock: raw STA / period P / every pin settled | 631 / **695** / 938 rt (reg2reg 536, high 95) | 383 / **422** / 555 rt (reg2reg 312, high 71) | 0.61 |
| at-speed run at P in MCHPRS, 5,352 cycles | ports equal to the vectors on all 230,007 checks; 0 of 52.3M state reads wrong | same | |
| every-pin run at the settled period | **clean**: 0 of 5,352 cycles differ (84,482 pins + 43 ports each) | **clean** | |
| self-check | `done` and `pass` rise in MCHPRS on the RTL's cycle (they are outputs in the vectors) | same | |
| burnouts, 200 cycles measured | **0** (most 3 turn-offs per torch in 30 rt; vanilla burns at 8) | **0** (most 4) | |
| verdict | **CHECK PASS** | **CHECK PASS** | |
| place + route / whole flow | 1,128 s / 3,113 s (52 min) | 863 s / 2,677 s (45 min) | 0.76 / 0.86 |
| peak RSS | 3.19 GB | 2.34 GB | 0.73 |
| route state hash | `0a36454c883c5f8f` | `9d6a980f400e9e53` | |

- The state check reads 9,775 bits each cycle: the flops, the ROM's read data, the RAM's contents
  and read data.
- Sign-off costs more than place and route for a test this long: 33 of the 52 minutes flat and 29
  of 45 at 4 layers (the workload profile 2.5 min, the at-speed run 14-16 min of which the
  interpreted burnout window is 8-9, the every-pin run 9 min, the rest export, deck, LVS and STA).
- The burnout measurement is the default window: cycles 0-99 and the 100 hottest (3957-4056) of
  5,352. `signoff.burnout: full` measures all of them and was not run.
- In the world the test is 5,352 cycles x 695 rt = 3.72M rt flat, 2.26M rt at 4 layers. At
  vanilla's 10 rt per second that is 4.3 and 2.6 days; one instruction takes 12 and 7 minutes.

A second placement of each. gpl on the GPU is not bit-reproducible at a fixed seed, and the runs
of 2026-12-10 on this netlist had other placements. A session loss cut them off inside the
every-pin run, so they have no verdict; everything before it was clean (0 HARD, 0 router
violations, LVS PASS, 0 hold violations, at-speed ports and state equal over all 5,352 cycles,
0 burnouts). Periods: **663 rt** flat (raw 602, settled 919; 9.09M blocks) and **403 rt** at 4
layers (raw 366, settled 542; 7.95M blocks): a spread of 5% between placements.

The first netlist, the one with the pin tied to 1, also routed clean both ways (50 -> 0 and
74 -> 0 failed nets, 0 HARD, 0 router violations; 9.76M and 7.99M blocks). Its sign-off stopped
at LVS (`LVS.CONST1`; 60,333 of 60,334 connections matched) before any simulation. Nothing
earlier in the flow rejects a pin tied to 1.

## 8. Recommendation

**Which GPU: Vortex.** It is the only candidate that is a real GPGPU (a launch model, warps and
threads, an instruction set extension, an upstream software stack and test suite), has a
compatible licence, and reaches the size of the designs the flow already closes.

**Which configuration, in order:**

1. **1 warp x 1 thread, RV32I, no caches, 32-bit bus: `vx_soc`, 24.6k cells.** Built and signed
   off here, flat and at 4 layers (section 7). It proves the frontend path, the launch model and
   the SoC around it; place and route is under two SHA-256 runs, the whole flow 45-52 min. It
   is a GPU in protocol, not yet in parallelism: one thread.
2. **1 warp x 2 threads (40.7k cells; place and route about 40 min and 4.9 GB flat, 32 min and
   3.5 GB at 4 layers).** The first configuration where the thread mask, `tmc`, `split` / `join`
   and per-thread CSRs do something. Same wrapper; the test needs a kernel that forks and joins.
3. **2 warps x 2 threads (52.9k cells; about an hour and 6.4 GB flat, 45 min and 4.5 GB at 4
   layers).** Upstream's smallest named configuration; adds `wspawn` and barriers. This is
   pico_dma8_rf's size, which the flow has closed.
4. M (9k cells) when a kernel needs to multiply; F only with a reason.

From 2 on, use `place.layers: 4`: on `vx_soc` it gave 0.61x the period, 0.73x the memory and a
quarter of the footprint at 0.88x the blocks.

**What must be built first, by configuration:**

| for | needed | size of the work |
|---|---|---|
| 1 (done here) | nothing in the flow; on the synthesis side the constant cleanup and `netlist_check.py` (section 7) | |
| 2, 3 | a test kernel with `split` / `join` (2) and `wspawn` + a barrier (3), its expected values, and the host table; nothing in the flow | a day: `vx_prog.py` / `rs/kernels.rs` |
| 2, 3 with real kernels | data RAM: a stack per thread and more than 32 words of output | several register-file macros now (388 x 259 each); a 1R1W RAM macro generator with its MCHPRS proofs for anything past a few hundred words |
| every run | sign-off time: 29-33 min for the 5.3k-cycle test, more than place and route, and it grows with the die and the cycle count | shorter tests per launch, or the every-pin run on a sample of launches |
| every design | a pin tied to 1 is found by LVS, after 20 minutes of routing | a check where the flow reads the netlist (it already knows the rule); or tie cells |
| routine use | a farm entry, seeds 2 and 3, `signoff.burnout: full` once (the netlist is in the corpus directory) | about an hour of machine time per run |

Not needed: caches (section 4), a C toolchain (section 6), vendoring the RTL (PROVENANCE.md).

## 9. Reproduce

```sh
# a Vortex clone at the pinned commit (examples/vortex/PROVENANCE.md), then, from the repo root:
V=path/to/vortex
# size any configuration: cells, flops, memories
sh examples/vortex/vortex_synth.sh $V NAME Vortex OUTDIR "-DVX_CFG_NUM_WARPS=1 ..."
# RTL as plain Verilog (20 min), then RTL sim, synthesis, netlist sim, vectors
SV2V=path/to/sv2v sh examples/vortex/vortex_sv2v.sh $V Vortex OUTDIR/vortex_sv2v.v "$(cat examples/vortex/vortex.cfg)"
RS=1 sh examples/vortex/run.sh $V OUTDIR OUTDIR/vortex_sv2v.v
cp OUTDIR/vx_soc_rf_synth.json C:/Users/ashvi/agni-pnr/tmp/corpus/
# the flow
agni-pnr flow --config farm/designs/vx_soc.yaml [--set place.layers=4] [--set place.seed=2]
```
