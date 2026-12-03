# Bigger memory macros and ROM: study and options

Sections 0-6: phase 1 report, branch `mem-rom` (from master 663c30f), no implementation code. Section 7: phase 2 results. The probes are
throwaway and live under `tmp/rom/` (not committed): `probe.rs` (a ROM array + decoder in
MCHPRS; to rerun, add `#[cfg(test)] #[path = "../../tmp/rom/probe.rs"] mod rom_probe;` after
`mod mem_tests;` in `src/celllib/mod.rs`, then `cargo test --release rom_probe`), `rom_test.v` + `rom.ys`
(how Yosys represents ROMs).
Numbers marked **[M]** were measured, either by these probes or in earlier runs (cited).
Numbers marked **[E]** are estimates made for this report.

## 0. Bottom line

- **ROM is cheap, and it is the lever.** A wired-OR ROM needs one repeater per 1-bit and
  nothing per 0-bit. It sits on a 3 x 4 pitch, so 12 blocks² per bit and 4 layers high.
  The register file needs 48 blocks² per bit per plane in its array, or 87 with its periphery.
  The probe passes in MCHPRS: 16x8, 64x16 and 256x32 ROMs (decoder + array) read every word correctly. Worst access is 14 / 34 / 104 rt **[M]**, which matches a repeater-count model to within 1 rt.
- **How contents get in: `$readmemh` in the RTL.** Yosys keeps it as a `$mem_v2` with
  `WR_PORTS 0`, the data in `INIT` and a synchronous read port **[M]**. That is the same
  lowering hook as the register file (`lower_mem`), with one new branch.
- **Latency is set by distance, not by depth.** Every 12-15 blocks of travel costs one
  repeater (1 rt). A read runs the address literals along z, the word line along x and the
  bit line along z. A far row has a long literal path and a short bit-line path, so together
  they cost the array depth only once:
  t ≈ t_io + Z/12 + X/12 + abits + 2 rt (exact on the probes). A 1-D array grows linearly
  with depth (1024 words: about 360 rt). A 2-D array (8 words per row plus a column mux) keeps
  a 4 KB ROM at about **135 rt [E]**. Today's CPU periods are
  730-960 rt, so this is affordable.
- **Sizes [E].** A 4 KB ROM (1024 x 32) is about **840 x 540 blocks**, 4-5 layers, about
  0.6 M blocks. A 1 KB RAM (256 x 32, 1RW) built from today's cell is about
  **600 x 800** (2 x 2 banks of 64 words), 6-8 layers, about 0.7 M blocks. Both fit side by side on the tier under
  picorv32's 1808 x 1792 logic die, which is 3.2 M blocks². Neither MCHPRS limit binds:
  the in-process `TestWorld` has no size limit (only host RAM, about +0.2-0.5 GB),
  and the real-server plot (512 x 512 x 384) is already exceeded by every CPU we route today.
- **Several macros per design is mostly a placement change.** Abacus, the router keep-out,
  `effective_area` and STA/hold already loop over `macros`. Two things block it today: a
  single bail (`import.rs` 319, "macros overlap") and gpl, which has no density between macro
  bodies on the tier. The clock is an ordinary net with one more sink per macro.
- **Recommendation: picorv32 running a program from an on-die ROM, built in stages.**
  1. Build the ROM macro and its MCHPRS proof.
  2. Use a small ROM consumer as the fast loop (a ROM-sequencer test, then a tiny MAC with
     weight ROM).
  3. Build picorv32 + instruction ROM + an MMIO output register, with the register file as
     flops. That needs **one** new macro and no multi-macro work. It is the first
     self-contained CPU in MCHPRS: clk and reset levers in, a result out.
  4. Then add multi-macro support and a 1RW RAM with byte lanes (data RAM + regfile macro).

  VexRiscv with an I-cache needs RAM (1R1W + read enable), three macros and 22 kbit before
  anything runs, and it shows no ROM. It comes later.

## 1. ROM

### 1.1 Bit cell

Every option keeps the register file's layer discipline (`mem.rs` header):
- rows along x at layer c, with their supports at c-1;
- columns along z at c-2, with their supports at c-3;
- layer changes by a two-step staircase or a strong-powered hub.

A selected word drives its 1-bits onto per-bit bit lines (wired OR), and the bit lines are
sensed at the south edge.

| option | cell | blocks² / bit | layers | per-bit blocks | risk |
|---|---|---|---|---|---|
| **R1 repeater tap (probed)** | WL row at z; for a 1-bit, a repeater at z+1 reads WL, strong-powers a hub at z+2, and the stub wire under the hub steps down onto the BL column. A 0-bit is empty. Pitch 3 (x) x 4 (z) | **12** | 4 (c..c-3) | 21-36 incl. decoder, 1-D [M]; ~17 in a 2-D array [E] | none: proven in MCHPRS, see 1.4 |
| R1m mirrored rows | rows in pairs back to back (hub z+2 / hub z+3 share the BL), pitch 3 x 3.5 | 10.5 | 4 | ~same | low: the two stubs are the same net. Not probed |
| R1x2 two planes | R1 stacked twice in y, as the register file stacks its 2 planes. Address literals rise to the second plane | **6** (footprint) | 9-10 | same | low: the register file already does this |
| R2 torch / no torch | WL = RSN (active low, no row torch). A 1-bit is a wall torch on a block the row powers. Unselected rows hold every torch off | ~12 | 4-5 | about the same | medium: not probed. In vanilla Minecraft, torches that toggle every access burn out (MCHPRS does not model burnout) |
| R3 analog container | a comparator reads a container whose fill encodes 4 bits; BL carries 0-15; a 16-level slicer per column | ~3 | 4 | 2-3 | high: block entities in the exporter, analog levels decay 1/block (no repeaters on BL), a slicer per column |
| R0 logic (today) | Yosys turns the ROM into a mux tree of standard cells | ~700 (picorv32 die / cells, padded) | 12 | 60+ | — |

**Pick R1 now, R1x2 later.** R1 is the RF read path with the latch removed. C is replaced by
a plain repeater, and the select is active high, so each row ends in one torch (RSN -> WL).
R1x2 halves the footprint once the tier has height to spare. R3 is the only big density jump
(4x), but it brings in analog transport. Park it.

Content-independent footprint: a 0-bit and a 1-bit occupy the same reserved cell. The ROM
body is therefore the same shape for any contents, which allows a **ROM patch without re-PnR**:
rewrite only the repeaters inside the macro body in the routed .schem (and the INIT in the
netlist) to load a new program. This matters for a CPU demo that runs many programs.

### 1.2 How contents get in

| option | how | verdict |
|---|---|---|
| **C1 `$readmemh` -> `$mem_v2` INIT** | RTL `initial $readmemh("p.hex", mem); always @(posedge clk) q <= mem[a];`. Yosys gives `$mem_v2` with `WR_PORTS 0`, `RD_CLK_ENABLE 1`, `RD_EN 1'1` and an 8192-bit `INIT` for 256x32 **[M]** (`tmp/rom/rom.ys`). The flow keeps memories unmapped (as `synth_macro.ys` already does). `lower_mem` gets a ROM branch: `$__AGNI_ROM_{w}x{b}_{hash}` with ports C, A[i], D[b], and the INIT copied into the cell parameters | **use** |
| C2 async-read ROM | `assign q = mem[a]` gives `RD_CLK_ENABLE 0` **[M]**. That needs a combinational macro arc in STA/hold (today macros are sequential only) | reject at first (clear error); a later "comb ROM" variant is possible |
| C3 case-statement ROM | small `case` tables stay logic: 8 entries became `$pmux` **[M]**. Yosys `proc_rom` only converts larger ones | fine as is (they are small) |
| C4 external hex sidecar (`--rom-init`) | the netlist has an empty ROM and the contents come from a CLI file | no: two sources of truth, breaks gate-level vs RTL equality |

The cell type must carry a content hash, because `CellLibrary.macros` is keyed by type and two
ROMs of one shape with different contents are different geometries. The gate-level model
(`redstone.rs`, beside `Mem`) reads INIT. The hold/STA treatment is the register file's: input
flops `dff_fall`, measured access after the fall, setup/hold from the capture windows.

### 1.3 Density, latency, decode scaling

**Decoder.** It is the register file's, unchanged:
- every address bit gives a true and an inverted literal column (slot pitch 8);
- each row is the wired OR of the abits literals that MISMATCH it (abits taps per row, each
  a staircase + diode inside the row's free z+1..z+2 band);
- a repeater drives the row into a solid, and a wall torch on its far side gives the word
  line WL.

Decoder width = 8·abits + 4 blocks. Taps cost no area: they sit in the row band. Predecoding
(2-bit groups) halves the taps but needs the same number of columns, so it is not worth it.

**Latency model.** A signal needs one repeater (1 rt) per 12-15 blocks. The address literals
come from the north and the bit lines are sensed at the south. A far row therefore has a long
literal path and a short bit-line path, and a near row the opposite. Their sum is the array
depth **once**, not twice:
  t ≈ t_io + Z/12 + X/12 + abits + 2 (torch, tap diode) + t_mux
where Z is the array depth (4 per row) and X the array width (3 per stored bit per row).
- t_io is the input flop's launch after the fall plus the output path, about 10-20 rt (RF).
- The probe has no flops and no mux (levers straight onto the literals). There the model
  gives 13 rt for 16x8 against **14 measured**, and 34 rt for 64x16 against **34 measured**.
- For 256x32 the model gives 85 + 8 + 8 + 2 = 103 rt, and the probe measured **104 rt** (1-D, Z = 1024).

Organisations for 1024 x 32 (4 KB) **[E]**, t without t_io:

| organisation | array X x Z | footprint | t |
|---|---|---|---|
| 1-D, 1024 rows x 32 | 96 x 4096 | 183 x 4101 (generated, [M]) | ~360 rt |
| 2-D, 256 rows x 4 words (4:1 mux) | 384 x 1024 | ~460 x 1050 | ~130 rt |
| **2-D, 128 rows x 8 words (8:1 mux)** | 768 x 512 | **~840 x 540** | **~120 rt** |
| 2-D, 64 rows x 16 words, decoder in the middle (WL both ways) | 2 x 768 x 256 | ~1620 x 290 | ~100 rt, too wide |

**Column mux.** Interleave the M columns of one output bit so that they are adjacent. Each
column's BL end goes through a subtract comparator whose side is the column-select line. This
is exactly the RF read gate C/P, with select active low from M literal lines. The M outputs
wired-OR into the output over 3·M blocks, about 2 rt. The mux adds M select lines along x at
the south edge, decoded like rows.

### 1.4 Minimal first proof (probe done, real proof is phase 2)

**Probe [M].** `tmp/rom/probe.rs` builds R1 with the register file's `Builder`. That gives
net-labelled wires, so `check_nets` panics on a short. It also has levers on the literal
columns and senses the BL ends. It runs in MCHPRS (the interpreted engine, `mem_tests::Rig`):
| shape | footprint | blocks | test | worst access (address change -> outputs final) |
|---|---|---|---|---|
| 16 x 8 | 63 x 69 | 4,634 | 16 settled reads + 40 timed changes OK | 14 rt |
| 64 x 16 | 103 x 261 | 31,769 | 64 + 40 OK | 34 rt |
| 256 x 32 | 167 x 1029 | 213,824 | 256 + 30 OK (20 s, interpreted engine) | 104 rt |

All three passed first time with no shorts (`check_nets`). The cell, the decoder taps and the
row torch work as designed. Block counts with random data (about 50% ones) come to 26-36 per
bit for these 1-D shapes. Most of that is the per-row decoder (8·abits blocks of row plus
supports) and the literal columns. In a wide 2-D array that share drops to about 17-18 per
bit [E]. For comparison, the RF is 186 blocks per bit [M] (`rom_probe_rf_sizes`).

**Phase-2 proof, in order:**
1. `rom(RomSpec)` in `celllib/mem.rs`, reusing `dff_fall` input capture, literal columns,
   `row_tap`, `tierize`.
2. `mem_rom_*` tests: every word read after settling plus random timed address changes
   (the probe, but through the macro pins with clocked capture). Then a `rf_timing`-style
   capture-window sweep for A[i] and access after the fall.
3. Gate-level `Rom` model in `redstone.rs` and the `lower_mem` ROM branch.
4. Flow: `examples/rom/` with a tiny ROM sequencer
   (`always @(posedge clk) {q, pc} <= {rom[pc], pc+1}`, plus some logic on q). Run it through
   `sim-mc-lockstep` with a clocked `.tv` from iverilog (RTL == gate == MCHPRS every pin,
   every cycle). That is the "ROM in MCHPRS with a gate-level and lockstep check".

## 2. Bigger and parameterised RAMs

### 2.1 Port configurations

The RF plane is already a 1W1R array (`plane()`), with 48 blocks² per bit (pitch 8 x 6). The
two-port RF is two planes stacked in y, with the same footprint per bit and twice the blocks.

| config | build from today's code | footprint / bit (array) | needs | used by |
|---|---|---|---|---|
| 2R1W | as today | 48 | — | regfiles |
| **1R1W** | one plane; read and write literal columns as today | 48, half the RF's blocks and height | read enable (I$), see below | VexRiscv I$ data/tags, FIFOs |
| **1RW** | one plane; LK and RSN taps from ONE set of literals (decoder width halves). Write-first, or read-first by gating RSN with !WE | 48 (decoder 8·abits instead of 16·abits) | byte lanes for CPUs | picorv32 data RAM, D$ |

- **Byte lanes.** Split every LK row into k segments, each segment locked by its own
  `nwen_k` literal (3 more literal columns for 4 lanes, plus 1 inline diode per segment).
  The alternative is k separate 8-bit macros, which needs multi-macro support and costs 4
  decoders.
- **Read enable** (VexRiscv I$/tags have `if (rden) q <= mem[a]`). There are two ways:
  - Hold the address: make the RA input flops enable flops (`dffe_fall` is already in the
    library). This is exact unless the held word is written while rden is low. The output
    then shows the new data, where the RTL keeps the old.
  - **Hold the data:** add one output enable flop per bit that loads only after a read with
    rden high. It is exact and cheap (32 flops). It adds no cycle, but adds the flop's
    clock-to-Q to the access.

  Pick the data hold. Alternatively, Yosys `memory_libmap` can emulate rden in logic.

### 2.2 Denser RAM cell (optional)

The 8 x 6 cell holds S, L, C, P, a hub and a stub. It also has two columns (WBL, RBL) and two
rows (LK, RSN). A 1RW cell could share one bit line for write and read, which the latch allows
because L locks S. That would remove one column, so x drops from 8 to about 6 and the cell to
about 36 blocks² **[E]**. It is unproven, and it changes the write-first behaviour. Not needed
for the first targets.

### 2.3 Banking and tiling (bounded latency)

The RF is 1-D: depth adds 6 blocks per word to both the literal columns and the RBL, so about
1 rt per word. At 256 words, 1-D would be about 300 rt **[E]**. Options:

| option | how | latency 256x32 1RW **[E]** | cost |
|---|---|---|---|
| T1 column mux (as ROM) | 64 rows x 4 words; the read gate becomes a per-column select; LK rows split per word (the write must lock the other 3 words of the row): a 4-segment LK row, i.e. the byte-lane mechanism again | ~150 rt | LK segments, column-select literals |
| **T2 side-by-side banks** | B banks of 1-D sub-arrays (≤ 64 words), each with its own literal columns. The bank bits are just more taps in each row's mismatch OR, so no new logic: a row of bank k has abits taps. Outputs wired-OR along x through one diode per bank | ~100-140 rt (64-word banks: Z = 384) | B x decoder width (8·abits each), output OR span |
| T3 hierarchical bit lines | local RBL per 16-32 words, then a gated global RBL | ~120 rt | new gate per segment; more design |

**T2 is the natural one.** It is "the same 1-D generator, called B times, with a longer tap
list per row". The only new piece is the wired-OR output combiner (one diode per bank per
bit). T1 comes later, for squarer footprints.

### 2.4 Timing model per shape

| option | how | build-time cost | trust |
|---|---|---|---|
| P1 fixed menu (today) | `mem::measured` table plus ignored proofs per shape | none, but each new shape is a manual proof (minutes to hours in the interpreted engine) | full, rigid |
| P2 fitted model | measure 4-6 shapes, fit t = a + b·Z + c·X + d·abits (it is repeater counts, so it is linear). Guard +4 | none | good inside the fitted range; extrapolation is a risk |
| **P3 structural STA + redpiler corner proof** | (a) compute access / setup / hold from the macro's own block graph: a repeater/torch/comparator delay walk from each input pin to each output, the same model the router STA already trusts (measured = STA on picorv32's clock). (b) At library build, run the macro alone in redpiler on a few corner reads (row 0 / last, bit 0 / last, each address bit's capture window) and check STA ≥ measured | per new shape: redpiler compile of ~0.1-0.5 M blocks, about 5-30 s, plus about 20-50k rt of stimulus, about 1-5 s **[E]**; cache by shape hash | high: STA is the model, MCHPRS checks it |
| P4 full proof per shape at build | random write/read + full capture-window sweep in redpiler | 1-5 min per shape **[E]** | full, slow |

**Recommend P3.** It turns "only measured shapes" into "any shape whose STA the build-time
corner run agrees with". P4 stays available as an `#[ignore]` test per shape class.
Infrastructure note: the existing redpiler path (`clocked.rs`) loads a .schem + ports sidecar.
Exporting a one-macro design and running `sim-mc-lockstep` on it is already a proof harness.

## 3. Multiple macros per design

What already loops over `macros`: Abacus row closing (`import.rs abacus_legalize`), the router
keep-out (`router/mod.rs` ~2083), `effective_area` (`placer/mod.rs` 155), STA (`timing.rs` 121),
hold (`hold.rs` 114), the gate-level `Mem` list, and lockstep content checks. **What blocks:**
- `import.rs` 319 bails on any two macro bodies overlapping (including tier bodies, which only
  share the tier);
- gpl puts density only on the riser strips of a tier macro, so it will happily stack two
  tier bodies;
- `lower_memories` / `measured` are per type (fine).

| option | how | cost | notes |
|---|---|---|---|
| **M1 one tier, macro packer** | all macro bodies on the tier (top at -6). gpl gets a second density map for tier bodies (the 3D study's per-tier density map). After gpl, a small macro legalizer (shelf packing by gpl target, then a nudge to clear overlaps) fixes positions before Abacus. Riser strips of every macro must lie inside the die and must not overlap another macro's strip | ~1 week **[E]**; reuses tier/keep-out code | best wirelength. Bodies may sit side by side under the logic |
| M2 stacked tiers | macro k at depth 12 + Δ·k (Δ = body height + 2). No 2D body overlap check between tiers. Only the deeper macro's riser strips must not pass through a shallower body (a strip-vs-body footprint check) | ~3-4 days **[E]** | longer risers (+1 rt per ~14 steps). Many big memories stack without area. Height grows ~10-20 per macro (TestWorld: free; server: 384 tall) |
| M3 composite macro | the generator builds one cell with several arrays (e.g. ROM + RAM + RF) and shared periphery | per-design generator | no flow change, but poor placement (one rigid block) and pins far from their logic |

**Riser strips.** Inputs on the north face, outputs on the south (a fixed orientation). For a
ROM the north strip is narrow (abits + 1 pins). With several macros, the strips are the only
thing the logic tier loses, so M1 costs little logic area. Allowing a 180° rotation (inputs
south) would help the packer. It is a cheap generator flag: mirror z before `tierize`.

**Clock into each macro.** The clock is an ordinary routed net. Each macro adds one C-pin sink
(through its riser, +2 rt). Internal clock arrival is measured (3..28 rt on the 32x32 RF), and
hold uses the measured window. Nothing new is needed for 2-4 macros. With M2 deep tiers the
C riser grows (+1 rt per ~14 levels), which STA picks up from the macro's own timing.

**Recommend M1** (one tier, packer). M2 is the follow-up when several large memories (the LLM
chip) exceed the die area.

## 4. Targets

| target | memories | needs (new) | unlocks | size **[E]** |
|---|---|---|---|---|
| **T-A picorv32 + instruction ROM (+ data RAM)** | ROM 256-1024 x 32 (1-4 KB); later RAM 256 x 32 1RW + 4 byte lanes; RF 32x32 2R1W (macro or flops) | ROM macro. Stage 1 uses the flop regfile: **1 macro, no multi-macro**. Stage 2: 1RW RAM + byte lanes + M1 | the first **self-contained CPU** in MCHPRS: clk/reset levers in, an MMIO output register out (lamps). Programs swap by ROM patch. Same lockstep infra (`sim-mc-lockstep`) | logic 11.5k cells as today; ROM tier ~840 x 540 under it |
| T-B VexRiscv Lite with I$ | I$ data 512 x 32 (16 kbit) + tags 64 x 23, both 1R1W with read enable; RF 2R1W | parameterised 1R1W RAM, rden, banking (512 deep), **3 macros** (M1) | caches; VexRiscv standard configs (Full D$ needs byte lanes: 4 x 1024 x 8) | 16.9 kbit RAM ≈ 1.0 M blocks² ≈ 1000 x 1000 tier |
| T-C tiny MAC array with weight ROM | weight ROM e.g. 256 x 32 (4 int8 weights/word); 4 lanes of 8x8 MAC + 20-bit acc | ROM macro only (1 macro) | the LLM-chip path: weights in ROM, int8 MACs; also the **fast loop** (< 3k cells, minutes per run) | ROM 1 KB: 167 x 1029, 104 rt (1-D, as probed) |

**Recommend T-A, with T-C as its fast loop.** The ROM macro is the single primitive on the
critical path of both the CPU and the LLM directions:
- it is the cheapest new macro (no write timing, 4x the density of RAM);
- picorv32 + ROM needs nothing else new in stage 1;
- the outcome (a CPU that runs a program entirely inside Minecraft) is the clearest
  milestone.

T-B is mostly a RAM/multi-macro exercise with no ROM in it, so it follows naturally after
T-A stage 2 has built 1RW/1R1W and M1.

For T-A stage 1:
- **Program.** picorv32 shares one bus for fetch and data, so the ROM also serves `.rodata`
  loads. Stores go to the MMIO register (the `tools/isa` protocol: `0x20000000` = result).
  Programs must avoid the stack (asm or leaf `-O2` code). Stage 2 adds the RAM for stack and
  data and runs the full `tools/isa` suite.
- **Wrapper.** `mem_valid` -> ROM address on the rise -> `mem_ready` one cycle later. picorv32's
  `mem_addr` is a register, so the ROM input flops capture a stable address.

## 5. Sizes and limits

| item | organisation | footprint (x x z) | layers | blocks | read **[E]** |
|---|---|---|---|---|---|
| RF 32x32 2R1W (today) | 1-D, 2 planes | 388 x 229 flat; 388 x 20 x 259 tier | 8 / 20 | 190,610 flat / 193,970 tier (186 / bit) [M] | 81 rt [M] |
| **ROM 4 KB** (1024 x 32) | R1, 128 rows x 8:1 | **~840 x 540** | 4-5 | **~0.6 M** (~18 / bit) | ~135 rt (120 + t_io) |
| ROM 4 KB, R1x2 | two planes | ~840 x 290 | 9-10 | ~0.6 M | same |
| ROM 1 KB (256 x 32) | R1, 1-D | 167 x 1029 [M] (or 64 rows x 4: ~460 x 280) | 4 | 213,574 [M] | 104 rt [M] + t_io |
| **RAM 1 KB** (256 x 32 1RW) | 4 banks x 64 words (T2) | ~4 x (260+40) x 400 ≈ **1200 x 400** (or 2 x 2 banks: ~600 x 800) | 6-8 | ~0.7 M (~85 / bit, one plane) | ~110-140 rt |
| RAM 16 kbit (VexRiscv I$) | 8 banks x 64 | ~1200 x 800 | 6-8 | ~1.4 M | ~150 rt |
| LLM-scale ROM, 64 KB | R1x2, banked | ~1800 x 1800 | 10 | ~9 M | ~250 rt per bank access (pipelined) |

**Limits.**
- **MCHPRS in-process (`TestWorld`, `McSim::load`).** Sized from the schematic, with no
  fixed limit. Chunk storage is palette-compressed (a few bits per block): a 2000 x 2000 x 40
  world is about 160 M positions, about 100-200 MB. Redpiler (un-optimised, so wires stay
  nodes) costs roughly one node per wire/component. A 4 KB ROM + 1 KB RAM adds about 1.3 M
  blocks, about 0.7 M nodes, about **+0.2-0.5 GB [E]**. That is on top of today's peaks
  (picorv32 tier, whole flow 934 MB [M]), so it fits the 5 GB lane.
- **Router grid.** The tier body is below the grid (y -4..7). Only the riser strips are
  marked, so router memory does not grow with the macro.
- **Real MCHPRS server.** Plot = `PLOT_SCALE` 5 = 512 x 512 blocks, 24 sections = 384 tall
  (`crates/core/src/plot/mod.rs`, compile-time constants). Every CPU we route (1800-1900 wide)
  already exceeds one plot. Viewing in a server needs `PLOT_SCALE` 7 (2048) whatever the
  memories are. Height is not binding: logic 12 + tier 20 + M2 stacks.
- **Vanilla Minecraft.** Not a target (torch burnout, update order). Unchanged by this work.

## 6. Proposed phase 2 (after the decision)

1. ROM macro: `RomSpec {abits, bits, col_mux, tier}`, R1 cell, decoder + torch rows, column
   mux, `tierize`. MCHPRS tests: random reads and the capture-window/access sweep.
2. Timing P3: structural macro STA plus a redpiler corner check; extend `measured` to
   "STA-derived, MCHPRS-checked".
3. Netlist: `lower_mem` ROM branch (`WR_PORTS 0`, INIT, sync read), the `$__AGNI_ROM_*_hash`
   type, the gate-level `Rom` model.
4. `examples/rom/` sequencer and a tiny MAC with weight ROM: `sim-mc-lockstep` clean.
5. picorv32 SoC wrapper + ROM program (MMIO result), CHECK PASS in MCHPRS. Then the ROM-patch
   command.
6. Then 1RW RAM + byte lanes, banks (T2), multi-macro M1, and the full `tools/isa` suite on
   the SoC.


## 7. Phase 2 results (2026-12-02, rebased on master 31042a9)

Built: steps 1-3 of section 0 (ROM macro, ROM sequencer + MAC, picorv32 with an on-die
instruction ROM). Not built: multi-macro, 1RW RAM, column mux (the ROM is 1-D, so access
grows with depth).

**What landed.**
- `src/celllib/rom.rs`: the generator (R1 cell, regfile-style decoder, `tierize` at
  `ROM_TIER_D` 8), `$__AGNI_ROM_{words}x{bits}_{hash}` naming, INIT parsing.
- Timing is derived per shape at build time and cached (`AGNI_MACRO_CACHE`, default
  `%TEMP%/agni_macro_cache`, key `rom-v{GEOMETRY_VERSION}-{w}x{b}-t{tier}`):
  - `src/celllib/macro_sta.rs`: a static analysis of the macro's own blocks (dust components,
    repeaters, comparators, torches, strong-powered solids; weak power counted conservatively).
    It gives access, setup, hold and the minimum high time.
  - `rom::spot_check`: a redpiler run of the macro alone. Corner addresses are applied exactly
    `setup` rt before the rise and changed exactly `hold` rt after it, with the clock high
    for `min_high`. Outputs must not move while C is high and must be final `access` rt after
    the fall. A shape whose STA numbers fail the spot check is rejected.
  - STA vs redpiler access: 16x8 32 / 28, 32x16 41 / 37, 64x16 54 / 50, 256x32 126 STA.
    The 4 rt difference is the `GUARD`.
- `yosys_json::lower_rom`: a `$mem_v2` with no write ports becomes the ROM cell. Only
  synchronous, posedge, enable-free, reset-free reads of power-of-2 depth up to 4096 and
  width up to 64 are accepted. Combinational-read ROMs are rejected with an error.
- Gate-level model: `sim::redstone::Mem` now covers ROMs; the address flops power up at 0.
  Lockstep and the clocked harness treat the ROM as a flop.
- Placement: tier macro as in section 2, through the same Abacus/gpl path as the register
  file. A ROM body larger than the 10/3 die of a small design is handled by master's
  auto-grow (romseq: "macro does not fit the 208x192 die" -> grown once to 240x224). No
  change to `effective_area` / `padded_mass` was needed.

**Results.** Flow `examples/rom/flow.sh DESIGN SEED OUT` = place-export, gpl (defaults,
`--timing-w 5`), `sim-mc-lockstep --placement-init --refine-temp 0 --sta` (route, DRC/ERC
sign-off, hold report, MCHPRS run on a real clock, every pin vs gate level every cycle,
vectors). Binary from this branch rebased on 31042a9. All rows: 0 failed nets after sink
repair, 0 HARD DRC, 0 router violations, 0 hold violations, lockstep clean, CHECK PASS.
Logs in `tmp/rom/runs2/` (gitignored).

| design | cells | ROM | access | die | schem | reg2reg / high | period | wall / peak |
|---|---|---|---|---|---|---|---|---|
| romseq s1 (`AGNI_DRC=1`) | 93 | 32x16 | 41 rt | 240x224 (grown) | 217x17x227 | 111 / 20 | 164 rt | 31 s / < 0.1 GB |
| mac s1 (`AGNI_DRC=1`) | 2,367 | 64x32 | 58 rt | 976x976 | 979x17x968 | 190 / 43 | 316 rt | 59 s / 242 MB |
| pico_soc s11 | 11,571 | 256x32 | 126 rt | 2192x2176 | 2197x17x2180 | 370 / 135 | 815 rt | 462 s / 1.56 GB |

- pico_soc: 1506 cycles, 0 of 1507 lockstep cycles differ (36,928 pins), the program's 32
  stores arrive in order, ending with 123456789 on `out` and `nstores` = 32. The CPU has only
  the clk and resetn levers. The register file is flops. Period 815 is bound by input paths
  (resetn, 815) over register paths (770); high 135 comes from the hold plan (worst min-path slack at
  high 0 is -119 rt; cause not yet analysed).
- No ROM, same behaviour: picorv32 `route-bench --placement-init tmp/clk/t11.json --refine-temp 0`
  gives route hash 3fb4e9c5a5aa49d7 with both this branch and master 31042a9 (0 failed, ~470 s).
  The 7-design suite is 7/7 at gate level and in MCHPRS; `cargo test --release` 116 passed.
- No ROM, same behaviour: picorv32 `route-bench --placement-init tmp/clk/t11.json --refine-temp 0`
  gives route hash 3fb4e9c5a5aa49d7 with both this branch and master 31042a9 (0 failed, ~470 s).
  The 7-design suite is 7/7 at gate level and in MCHPRS; `cargo test --release` 116 passed.
- Before the rebase (663c30f base, `--timing-w 1`, die 10/3 rule): romseq 178 rt (needed
  `--max-chunks 16`), mac 389 rt on a 1312² die.

**Open.**
- A 1-D ROM's access grows with depth (256 words: 126 rt; 1024 would be ~360). A column mux
  (section 1.3) is the next step for bigger programs.
- pico_soc's high time (135) is set by hold, not by the ROM's own minimum (23); worth a look
  before a timing push.
- gpl still sees the small die before the legalizer grows it on small designs with a big ROM;
  harmless here, but the macro can start outside gpl's die.
- Done on branch multi-macro (docs/multi_macro.md): ROM + register-file macro, several ROMs.

## 8. Column-muxed 2-D ROM (2026-12-03, branch rom-2d)

The 1-D ROM's access grew with depth (one row per word, 4 blocks per word of bit line).
Built: the column-muxed organisation of section 1.3, the same R1 bit cell, any mux ratio,
picked per shape. Code: `celllib/rom.rs` (`RomSpec.mux`, `pick_mux`, `est_access`),
tests `celllib/rom_tests.rs`.

**Organisation.** With M = 2^m words per row, row r holds words r·M .. r·M+M-1; the low m
address bits pick the column. Columns are bit-major (column b·M + j = bit b of word j), so
the M columns of one output bit are adjacent. Word rows decode the high abits-m bits
(the same taps, RSN, row torch and WL as before). South of the last row sit M mux bands, one
per column index j, at the word-row pitch 4:
- a select row SELN_j at layer c, decoded from the low address bits exactly like a word
  row's RSN (low = selected), running across the whole array;
- one gate per output bit, at layer c-2 on column j's bit line: a subtract comparator (rear
  = a repeater ending the bit line, so 15), side = a repeater P2 reading a solid that is
  powered by the stub wire under a hub, which a repeater P reading SELN_j strong-powers.
  SELN high: side 15, out 0. Low: out = the bit line;
- the gate's output joins bit b's output line: band 0's runs south as the output line,
  band j's runs west along the band (over columns 1..j-1, which ended in earlier bands).
- The line just east of each gate (the next column's bit line, or the next bit's output
  line) carries a repeater beside the gate's select solid and a cap solid over it, so no dust
  touches the solid. Without that repeater, `macro_sta`'s conservative weak-power rule saw a
  false path chaining every bit's output into the next bit's gate (64x16 M=4: STA 99 rt vs 50
  measured); with it STA is again measured + 4 (the guard) on every shape.
- M = 1 is the original geometry, block for block.

**Choosing M.** `est_access` counts repeaters on the geometry (array depth Z = 4·rows + 4·M,
width X = 8·abits + 6 + 3·bits·M + 3·M, one per 12 blocks, plus abits, plus 3 for the mux) and
`pick_mux` takes the lowest (ties to the narrower array). STA = estimate + 17-18 on every shape
swept, and the estimate's pick is the STA argmin at 256, 1024 and 4096 words.
`AGNI_ROM_MUX=m` forces a ratio for comparisons. Small ROMs stay 1-D (romseq 32x16, mac 64x32,
the 16x32 systolic weight ROMs): there 2-D does not pay.

**Timing and proof.** Unchanged flow: STA from the blocks plus the redpiler spot check per
shape, cached (`GEOMETRY_VERSION` 2, key `rom-v2-{w}x{b}-m{m}-t{tier}`). The spot check adds,
with a mux, every column of the last row and of row 0 to the corner addresses. A shape is used
only after its spot check passes (`CellLibrary::add_rom` -> `rom::timing`).

**Access vs depth, x 32 bits** (`rom_sweep`, `rom_sweep_spot`; STA includes the input flops
and the 4 rt guard; [M] redpiler = spot check worst access; blocks with random contents):

| words | 1-D (M=1) STA | 2-D pick | 2-D STA | redpiler | 1-D footprint | 2-D footprint | blocks/bit 1-D -> 2-D | blocks²/bit 1-D -> 2-D |
|---|---|---|---|---|---|---|---|---|
| 256 | 126 | M=4 | **90** | 86 | 169 x 1067 | 458 x 315 | 26.3 -> 20.1 | 22.0 -> 17.6 |
| 1024 | 386 | M=8 | **150** | 146 | 185 x 4139 | 858 x 587 | 28.5 -> 18.9 | 23.4 -> 15.4 |
| 4096 | 1414 | M=16 | **265** | 261 | 201 x 16427 | 1642 x 1131 | 30.8 -> 18.3 | 25.2 -> 14.2 |

Full sweep (STA, rt): 256: M=1/2/4/8/16/32 = 126/95/90/114/177/312; 1024: 386/227/158/150/197/324;
4096: 1414/743/418/282/265/360. Small shapes (redpiler worst in brackets): 16x8 M=1/2/4/8 =
32 (28) / 35 (31) / 38 (34) / 48 (44); 64x16 M=1 and M=4 both 54 (50).

**Against the latency model** (section 1.3, t ≈ t_io + Z/12 + X/12 + abits + 2): it holds for
both organisations once the mux bands are counted in Z and the select row in X; t_io (input
flop launch after the fall, output riser, guard) comes to 18 rt. Phase 1 estimated 1024 x 32
at ~120 rt + t_io ≈ 135 with M=8; measured STA 150 (redpiler 146). The 1-D 1024 estimate
(~360 + t_io) measured 386.

**Denser cell (optional item, not built).** The container/composter analog ROM
(docs/primitives.md: ~3 blocks²/bit [E] vs R1's 12) was assessed and not prototyped; it is not
cheap enough for this branch:
- It needs a column ADC (successive approximation, ~10 rt and ~70 blocks² per column [E])
  and bit-line segments of at most ~7 blocks (each dust block costs one level), so the
  2-D structure built here (long bit lines with repeaters, digital gates) does not carry over:
  every segment would need a comparator hub, and nothing in the column may be a repeater
  (`ANA.REP.1` on the vanilla-compat branch).
- Vanilla: barrels need block entities, which the exporter does not write. Composters are plain
  block state (`level` 0-8), but vanilla schedules a tick on a composter placed at level 7 and
  turns it into 8 (ready) [V, recalled, not re-read], so only 8 levels (0-6, 8) are stable: 3 bits
  per cell. Containers are also outside the vanilla-compat `VAN.BLK.1` palette. MCHPRS turns
  containers into constants, so a prototype would pass in MCHPRS while its vanilla behaviour
  stays unproven.
- Recommendation: R1x2 (two stacked R1 planes, section 1.1: 6 blocks²/bit footprint, digital,
  same tests) is the cheaper next density step for the stage 3/4 weight ROMs; the analog cell only
  pays together with an analog consumer (primitives.md item 3).

**End to end** (rebased on master f5195c1 / a5cfbe8 for the _rf rows, vanilla rules on; seed 11; logs in the worktree's
`tmp/r2/`, gitignored). Every run: 0 failed after sink repair, 0 HARD (non-HARD hits are
VAN.BURN.1 PRACTICE and VAN.CHUNK.1 INFO from the vanilla deck), 0 router violations, 0 hold
violations, gate level all vectors, lockstep 0 differing cycles, CHECK PASS.

| design | ROM | access | period (rt) | register / input paths | wall, peak | log |
|---|---|---|---|---|---|---|
| pico_soc (256x32) | 1-D (`AGNI_ROM_MUX=0`) | 126 | 823 | 764 / 823 | 972 s, 1.56 GB | `ps1d/` (base 01468f5) |
| pico_soc (256x32) | 2-D, M=4 | 90 | **793** | 756 / 793 | 824 s, 1.59 GB | `n_ps/` |
| pico_soc1k (1024x32) | 1-D (`AGNI_ROM_MUX=0`) | 386 | 2014 | 1886 / 1827 | 2071 s, 4.50 GB | `n_p1k1d/` |
| pico_soc1k (1024x32) | 2-D, M=8 | 150 | **841** | 793 / 841 | 935 s, 1.67 GB | `n_p1k/` |
| pico_sa_rf (256x32 + 4x 16x32 + RF) | 1-D (`AGNI_ROM_MUX=0`) | 126 | 854 (s1) | 808 / 854 | 664 s, 1.90 GB | `n_sa1d/` |
| pico_sa_rf | 2-D, M=4 | 90 | 901 (s1), 882 (s2; master s2 827) | 677 / 901, 714 / 882 | 602 s, 1.87 GB | `n_sa/`, `n_sa2/` |
| pico_dma4_rf (256x32 + 11 macros) | 2-D, M=4 | 90 | 986 (s1; master s1-s3 900-1049) | 738 / 986 | 1016 s, 2.25 GB | `n_dma4/` |
| romseq (32x16) | 1-D (pick) | 41 | 164 | 141 / 55 | 35 s | `n_rs/` |
| mac (64x32) | 1-D (pick) | 58 | 306 | 306 / 231 | 136 s | `n_mac/` |

pico_soc's period is set by the input paths (resetn to ~1600 flops) and the clock arrival
spread (up to ~350 rt), not by the ROM: the ROM read sits inside a 380 rt reg2reg budget either
way, so the 36 rt access gain is not what moves the period; 823 -> 793 is within the
placement-to-placement spread of these runs (one seed each; not a claimed 30 rt gain). romseq and mac keep the 1-D geometry block for
block (same cache key family, `-m0`), periods 164 and 306 (309 on the old base). `cargo test
--release` 136 passed; 7-design suite 7/7 at gate level and in MCHPRS.

**256 words is the one mixed case.** The 2-D macro is better on every macro metric (access
126 -> 90, 180k -> 144k blocks², register paths of every design that uses it shorter: pico_soc
764 -> 756, pico_sa_rf 808 -> 677), but these designs' periods are set by input paths (resetn
to every flop) and clock skew, which move with the floorplan: pico_soc 823 -> 793, pico_sa_rf
854 -> 901 on the same seed and base (s2 882 vs master's 827), pico_dma4_rf 986 inside master's
900-1049. One seed per point; the effect on period is within placement spread in both
directions. The pick stays access-optimal (M=4); `AGNI_ROM_MUX=0` restores the 1-D macro. The
alternative (keep 1-D up to 256 words, 2-D from 512) is a one-line change in `pick_mux`.

At 1024 words the ROM decides the design: the 1-D macro (185 x 4139) does not fit the 2192 die,
legalization grows it 7 times to 4272 x 4256 (util 0.21), the logic spreads, and every path
lengthens (reg2reg 1114, clock arrival up to 707 rt): **2014 rt**. The 2-D macro (858 x 587) fits
the same 2192 die as pico_soc: **841 rt, 2.4x faster**, 2.2x less wall time, 2.7x less memory
(the 1-D run peaked at 4.5 GB against the 2.2 GB declared to heavy.sh).
