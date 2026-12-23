# Parameterised RAM macro

Branch `ram-macro`, 2026-12-23. Code: `src/celllib/ram.rs` (generator, plane pick, static
timing, bench and spot check), `src/celllib/ram_tests.rs` (proofs), `yosys_json::lower_ram`
(lowering). Background: `docs/mem_rom.md` sections 2 and 3 (the plan this follows), `docs/tpu.md`
(the design that needed it).

Tags: **[M]** measured (built blocks, MCHPRS or a routed run), **[S]** static timing from the
macro's blocks, **[E]** estimate.

## 0. Bottom line

State of this commit (the regression bar, the tpu runs and sections 6, 7 and 9 follow in the
next commits on this branch):

- The macro is built and proven per shape (static timing from its own blocks, then a redpiler
  run at exactly that timing); the unit proofs of section 2.3 pass on both engines.
- The flow around it works end to end on the test design `ramtest` (a 64 x 16 RAM and a
  32 x 8 memory with two read ports: three macros): LVS, every-pin lockstep with the storage
  repeaters compared every cycle, hold, torch burnout, at 218 rt with 2 planes and 199 rt
  with 4 planes under the stack (section 6).
- Section 5 has the measured size and the static timing of 22 shapes from 32 x 32 to
  1024 x 32 and 256 x 64.
- For a store that is read and written in a fixed order there is a second macro, the shift loop
  (section 8, branch `shift-loop`): 29.9 blocks^3 and 13.1 placed blocks per bit at 512 x 64 against
  448 and 90.8 here.

## 1. What it is

`$__AGNI_RAM_{words}x{bits}_`: `2^abits` words (2 to 4096) of 1 to 64 bits, one synchronous
write port (WE, WA, WD) and one synchronous read port (RA -> RD), write-first: a read of the
word written at the same edge returns the new data. Ports are one bit each: C, WE, `WA[i]`,
`WD[b]`, `RA[i]` on the north face, `RD[b]` on the south face. Opt-in:
`synthesis.memories.ram: macro`.

Every input is captured in a falling-launch flop (`dff_fall`) inside the macro, as in the
register file and the ROM: captured on C's rise, launched after C's fall. RD is final `access`
rt after the fall. The flow sees a sequential cell with four numbers per shape (access, input
setup, input hold, shortest clock high time), exactly as for the other two macros.

### 1.1 Cell and plane

The bit cell, the row decoders and the write window are the register file's, block for block
(`mem::plane`, `mem::row_tap`): a repeater latch S locked by L from the word's LK row, a read
gate (a subtract comparator C, switched off by P from the word's RSN row), a hub and a stub
onto the read bit line; 8 x 6 blocks per bit, rows two levels above the bit lines. A row's LK
line is the wired OR of "write disabled or the window is closed" (nwen) and one mismatch
literal per write-address bit; its RSN line is the wired OR of one mismatch literal per
read-address bit. The cell has the register file's MCHPRS proofs behind it and the picorv32 and tpu
sign-offs. A denser cell was not attempted (section 3).

### 1.2 Banks stacked in y

The words are split over `P = 2^planes` identical planes of `words / P` rows, 4 levels apart
(the register file's plane pitch): plane 0 on top, with the input flops, plane p under it.

- **No bank decoder.** A row taps the mismatch literals of the whole address, plane bits
  included, so only the addressed row of the addressed plane opens its lock or its read gate.
  The bank select costs the row no logic, only `planes` more taps.
- **Trunks.** Each literal column (nwen, both polarities of every address bit) and each write
  bit line runs along z on the bit-line level of every plane. Plane 0's column is the register
  file's. One block east of it a trunk steps down 4 levels per plane: a 4-step staircase, a
  repeater, a branch west into that plane's column. No dust run is longer than 13 blocks.
- **Read combiner.** Only the addressed plane's read bit line can be high. South of the array
  each plane's line runs on to its own z, turns west through a diode into a trunk that climbs
  from the lowest plane to the output pin, one repeater per plane: a wired OR.

Depth costs height, not footprint and not bit-line length: with P planes the columns are
`words / P` rows long and the lowest plane's signals pass P - 1 more repeaters each way.

### 1.3 Pins and tier

Slots along x at pitch 8, one flop each: WE, WA, then the WD flops over their array columns,
then RA. The clock pin sits between the two middle WD slots and feeds a spine along x; the
write window is the clock taken at the far west end of that spine through three delay-4
repeaters (the register file's scheme).

`mem::tierize` at depth 8 (`RAM_TIER_D`, the ROM's): plane 0's top is one air block under the
lowest routed support, every pin rises on a staircase to the pin layer, and the logic tier loses
only the two riser strips. `MacroInfo.tier` carries the depth of the lowest plane,
`8 + 4 (P - 1)`: with two planes that is 12, the register file's, so the body fits one layer of
a stack (`place.layers` >= 3, docs/routing_3d.md 5.5). A RAM of more than two planes is deeper
than a layer and always stays under the stack (`placer::macro_layers`).

### 1.4 How many planes

`ram::pick_planes`: the plane count with the lowest estimated access (`est_access`: one
repeater per 12 blocks of column, bit line and row, one per plane), at most 2 planes up to 128
words (so the macro can go inside a stack) and at most 16 above. `macros.ram_planes: n` forces
n planes for every RAM of a run.

| words x bits | planes (auto) | why |
|---|---|---|
| 32 x 8 | 2 | 2 planes at most up to 128 words: the body stays as deep as the register file's |
| 64 x 16 | 2 |  |
| 64 x 32 | 2 |  |
| 128 x 32 | 2 |  |
| 256 x 32 | 8 | the lowest estimate |
| 512 x 32 | 8 | 8 and 16 planes tie in the estimate; the lower count wins |
| 1024 x 32 | 16 |  |
| 256 x 64 | 8 |  |
| 1024 x 64 | 16 |  |
| 4096 x 64 | 16 | the cap: 256 rows per plane |

The estimate only ranks plane counts; the numbers the flow uses come from the static timing of
the shape that was picked (2.1). Against the static access of section 5: above 128 words the
pick is the fastest plane count in every swept shape. Up to 128 words the cap of 2 planes
costs 4 to 12 rt (64 x 32: 91 rt against 87 in 4 planes; 128 x 32: 109 against 97), which
`macros.ram_planes: 4` buys back when the macro does not have to fit inside a stack.

## 2. Timing per shape

As for the ROM, a shape is accepted when its static timing, taken from its own blocks, passes
a redpiler run of the macro alone at exactly that timing. Both run once per shape at library
build and are cached (`macros.cache`, key `ram-v{GEOMETRY_VERSION}-{w}x{b}-p{P}-t{tier}`).

### 2.1 Static timing (`ram::sta_detail`)

`macro_sta::Graph` over the macro's blocks, with one added edge per cell, L -> S: a lock is not
a signal path, but the moment a lock opens is the moment the latch can follow its input.
`Graph::add_edge` and `Graph::arrivals` are the two additions to the shared file. All numbers
are relative to the C pin; an input flop's Q changes 2 to 4 rt after its own clock falls.

| number | rule |
|---|---|
| access | the latest of the read path (RA flop -> RSN row -> gate -> bit line -> combiner) and the write-through paths (window, WE, WA -> LK row -> L -> S, and WD -> S, then the read path), + 4 |
| setup, hold | the flops' 2 / -1 against the clock spread and the pin risers, + 4 |
| window opens late enough | at every lock the delayed clock's fall arrives at least 2 rt after the write enable and every address literal have settled. A shape that fails is rejected, not padded |
| shortest clock high | at every lock the delayed clock's rise has arrived before the next data, address or write enable can; and the clock spread + 12; + 4 |
| shortest clock low | the data and the open lock are both at the cell before the lock can close; must not exceed the access (checked) |

The high time is the number that grows with the word width: the window closes from the west
end of a row while the write data of the next cycle enters each column directly.

Static numbers of the shapes the tests build (rt; "engine" is the worst access the spot
check saw in redpiler at exactly these numbers):

| shape | planes | access | read | write-through | setup | hold | min high | min low | engine |
|---|---|---|---|---|---|---|---|---|---|
| 8 x 4 | 1 | 43 | 33 | 43 | 5 | 9 | 28 | 7 | 39 |
| 16 x 4 | 2 | 47 | 37 | 47 | 5 | 10 | 30 | 7 | 43 |
| 16 x 4 | 4 | 49 | 39 | 49 | 5 | 10 | 30 | 7 | 45 |
| 32 x 8 | 8 | 63 | 53 | 63 | 5 | 13 | 35 | 7 | 59 |
| 64 x 32 | 2 | 91 | 81 | 91 | 5 | 26 | 55 | 7 | 87 |

The write-through path is the critical one in every shape (the read path + 10 rt: the lock,
the latch and the way back onto the read gate), and the engine is 4 rt inside the static
access everywhere: the guard. `ram_min_high_sweep` lowers the high time below the static one
until the spot check fails: it passes down to 7 rt below and fails at 8 (16 x 4: 30 static,
passes down to 23; 32 x 8 in 2 planes: 35 and 28; 64 x 32: 55 and 48), so the rule is 3 rt
beyond its guard of 4 and not optimistic **[M]**.

### 2.2 Spot check (`ram::Bench`, `ram::spot_check`)

The macro alone in MCHPRS. Each cycle applies WE, WA, WD and RA exactly `setup` rt before the
rise and replaces all of them by their complement exactly `hold` rt after it; the clock is high
exactly the shortest high time. The outputs must not move while C is high, must be final
`access` rt after the fall, and must equal a write-first model; every storage repeater is
compared with the model (after every cycle up to 16 kbit, after the last cycle above).

Stimulus at the shape's corners (first and last word of every plane, every one-hot address and
its complement): write then read with both checkerboards, the written word read at the same
edge, reads with a blocked write of the opposite data aimed at the word read, overwrites while
another corner is read, back-to-back writes to addresses one bit apart with all ones and all
zeros, and clocks with the write enable low while both addresses and the data wander.

### 2.3 Tests (`cargo test ram_tests::`)

All on both the interpreted engine and redpiler where the test says "both". Results of
`cargo test --profile fast ram_tests::` (9 passed, 9 ignored) and of the ignored ones that were run:

| test | what | result |
|---|---|---|
| `ram_geometry` | pins on the two faces at y 0, input pin strength <= 8, dust nets connected (`Builder::check_nets`), the bounding boxes of seven shapes up to 256 x 64 in 16 planes | pass |
| `ram_timing_8x4`, `ram_timing_16x4_planes`, `ram_timing_32x8_p8` | static timing, then the spot check at exactly that timing | pass (table in 2.1) |
| `ram_every_cell_8x4`, `ram_every_cell_16x4_planes` | **write then read of every cell**: four passes (a checkerboard ascending, the other phase descending, then both complements), each word read at the edge that writes it, then every word read back while a blocked write of the complement is aimed at it. Every storage repeater is compared with the model after every cycle, so a write that disturbs any other word fails in that cycle (**neighbour disturbance**). 8 x 4 on both engines, 16 x 4 in 2 planes on redpiler and in 4 planes on both | pass: 64 / 128 / 128 cycles, 32 / 64 / 64 storage bits compared per cycle, worst access 39 / 43 / 45 against 43 / 47 / 49 static |
| `ram_hold_many_clocks` | **hold of unselected words**: the memory filled with random words, then 400 clocks in which every fourth clock rewrites word 5 (all ones and all zeros in turn) and the others have the write enable low while both addresses and the data wander; every storage repeater compared after every cycle; 16 x 4 in 2 and 4 planes | pass |
| `ram_random_16x4` | 300 random cycles: writes two clocks in three, the read address on the write address one time in four and next to it one time in four; 2 and 4 planes | pass |
| `ram_spot_check_rejects_bad_timing` | the negative control: the spot check must fail with half the access, with hold 0 and with a high time of 8 rt; 16 x 4 in 1 and 2 planes | pass (all six are rejected) |
| `ram_timing_64x32` (ignored, 1 min) | as the timing tests, a shape of the size the tpu uses | pass: static 91, engine 87 |
| `ram_min_high_sweep` (ignored) | the high time lowered until the spot check fails, three shapes | pass (2.1) |
| `ram_sweep`, `ram_sweep_1024x64` (ignored, 4 and 1.5 min) | build and time the 23 shapes of section 5 | pass |
| `ram_timing_1024x32` (ignored, 5 min) | the deepest shape, 16 planes, 3.5 M blocks: static timing, then the spot check at exactly that timing | pass: static 143, engine 139 (268 cycles) |
| `ram_every_cell_64x8_p8` (ignored) | every cell of 64 x 8 in 8 planes, as above | pass: 512 cycles, 512 storage bits compared per cycle, engine 63 against 67 static |
| `ram_random_64x32` (ignored) | 400 random cycles on 64 x 32 in 2 planes | pass: engine 87 against 91 static |

**Read during write**: the word being written is read at the same edge in every-cell and in
the spot check of every shape (the new data must come out, within the static access: it is the
critical path); a word is read while a blocked write of the opposite data is aimed at it; and
one corner is read while another is overwritten (2.2).

Not run: `ram_timing_128x32` (between two shapes that are), `ram_sweep_4096` (4096 words:
10 M blocks and more per shape, several GB).

## 3. Choices

### 3.1 Organisation

Four ways to hold `words x bits` with this cell. Geometry numbers are exact (the generator's
formulas); timing in this table is an estimate except where section 5 gives the static number.

| organisation | 1024 x 32 footprint (x x z) | what the worst path travels | cost |
|---|---|---|---|
| one plane, 1-D (the register file's) | 428 x about 6,200 | 6,144 blocks of column and bit line: about 600 rt **[E]** | nothing new; unusable above about 128 words |
| one plane, column mux (M words per row, as the 2-D ROM) | about 2,730 x 860 at M = 8 | 2,560 blocks of row: about 170 rt of row travel alone **[E]** | a write must lock the other M - 1 words of its row: a second lock per cell (a new, larger cell) or segmented LK rows with a decoder per segment |
| side-by-side banks (docs/mem_rom.md 2.3 T2) | about 6,850 x 430 at 16 banks | 428 blocks of row per bank, then an output OR across 6,400 blocks | every bank repeats the flops' literal columns: 16 x 168 blocks of decoder width |
| **planes stacked in y** (built) | **428 x 613** at 16 planes | 384 blocks of column, 428 of row, 15 trunk repeaters each way | height: 4 levels per plane, 70 in all; more than 2 planes cannot go inside a stack |

The cell is 48 blocks^2 per bit, so any single-plane arrangement of 32 kbit is at least 1,250
blocks on a side and pays 80 rt or more of travel in each direction before any logic. Stacking
is the mem_rom.md banking idea turned by 90 degrees: the banks share one set of input flops and
literal columns (a trunk each instead of a copy each) and the combiner is 6 blocks per plane
instead of a bank width. What it gives up is the height.

### 3.2 Cell

The register file's cell, unchanged. A shared-bit-line cell (docs/mem_rom.md 2.2, about 36
blocks^2 instead of 48) would save a quarter of the array but needs its own proofs and gives up
write-first; a per-cell second lock (what an in-plane column mux needs, 3.1) makes the cell
larger. Neither was built: the array is not what limits a deep RAM here, the row and column
travel is, and stacking removes it without touching the cell.

### 3.3 Ports

- **1R1W** is what is built: separate read and write addresses, write-first.
- **Two read ports** (the register-file shape at other depths, the tpu's accumulators) are
  lowered to two macros that share the write port. Storage is the same as in the register
  file, which also keeps one copy per read port; what is duplicated is the write side's flops
  and pins (`1 + abits + bits` of each). A true 2R macro would save those and nothing else.
- **1RW** (one address for both) would share one decoder: `8 abits` less width, which is 48 of
  364 blocks at 64 x 32 and 80 of 684 at 1024 x 64 (12-13%), and half the address pins. The
  cell and the planes are the same, the timing proof is not (the write window and the read gate
  then hang on the same literals). Worth adding with the first design that reads or writes but
  never both in a cycle, together with byte lanes (a CPU data RAM); the tpu and a streaming
  accelerator need both addresses.
- Not supported, and rejected with a reason by the lowering: read enable, read reset,
  per-bit or per-byte write enables, initial contents, asynchronous reads, more than one write
  port, and read-first (old data) collision behaviour.

## 4. The flow around it

| step | what |
|---|---|
| lowering | `yosys_json::lower_ram`, on with `synthesis.memories.ram: macro`. A `$mem_v2` with one write port and one or two read ports, everything on one positive clock, synchronous reads, 2^n words <= 4096, width <= 64, one whole-word write enable, RD_EN tied 1, no resets, no INIT, and a collision read that is new data or undefined. Two read ports give two macros that share the write port (`name` and `name$r1`). A register-file shape still goes to the register file when `synthesis.memories.regfile: macro` is also on. Anything else is an error that names the reason |
| library | `CellLibrary::add_ram`: plane pick, timing (2), pin strengths from the blocks, keep-out strips; forces the falling-launch flops, tier placement only |
| gate model | `sim::redstone::Mem` with one read port (`MacroKind::Ram`) |
| sign-off | the at-speed state run reads every RD bit and every storage repeater in its stable window, the every-pin run compares them each cycle (`PinMap.mems`: one copy per word) |
| LVS, DRC, hold, burnout | nothing new: a macro is a cell with a block template and four timing numbers. The only torches are one inverter per address and write-enable flop, one turn-off per cycle |
| stack | `placer::macro_layers`: a body deeper than a layer never goes inside the stack |
| config | `synthesis.memories.ram` (none / macro), `macros.ram_planes` (auto); docs/config.md. No environment variables |

Without the knob nothing changes: `lower_memories` only reaches `lower_ram` with
`synthesis.memories.ram: macro`, and the library only builds a RAM for a `$__AGNI_RAM_` cell.
The regression bar (tests, the 7-design suite with identical routes, p11) is recorded in
section 6.

**The every-pin vector run compares macro contents** (`vec_lockstep::run_once`). The CLOCK line
of a vector sign-off has always said "state, macro contents and ports", but a design whose plan
is a single every-pin run (no faster at-speed run, as `ramtest`) compared pins and ports only.
It now compares every storage repeater of every macro (`PinMap.mems`: register files and RAMs)
with the gate model before every edge, and the summary line counts pins or ports and contents
separately. `sim-mc-lockstep --break-mem CELL:WORD:BIT` removes one storage repeater before
every run, for proving the check (section 6).

## 5. Shapes

Every row is a macro built by the generator and timed from its own blocks (`cargo test --profile
fast ram_sweep -- --ignored`, 216 s for 22 shapes, and `ram_sweep_1024x64`, 78 s): the size and the block count are counted
**[M]**, the timing is static **[S]**. x, y, z are the bounding box, tier risers included; "placed
blocks" is every block the macro places (supports and periphery included); footprint is x * z,
box is x * y * z, both divided by the bits stored. Setup is 5 rt and the write-through access is
the read access + 10 in every row, so "access" (the number the flow uses) is "read" + 10.
"(auto)" marks what `pick_planes` chooses.

| words x bits | planes | x | y | z | placed blocks | blocks per bit | footprint per bit | box per bit | access | read | hold | min high |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 32 x 32 | 1 | 348 | 10 | 247 | 95,725 | 93.5 | 83.9 | 839 | 87 | 77 | 25 | 53 |
| 32 x 32 | 2 (auto) | 348 | 14 | 157 | 98,681 | 96.4 | 53.4 | 747 | 81 | 71 | 25 | 53 |
| 64 x 32 | 1 | 364 | 10 | 439 | 190,279 | 92.9 | 78.0 | 780 | 105 | 95 | 26 | 55 |
| 64 x 32 | 2 (auto) | 364 | 14 | 253 | 193,347 | 94.4 | 45.0 | 630 | 91 | 81 | 26 | 55 |
| 64 x 32 | 4 | 364 | 22 | 181 | 203,571 | 99.4 | 32.2 | 708 | 87 | 77 | 26 | 55 |
| 128 x 32 | 1 | 380 | 10 | 823 | 384,929 | 94.0 | 76.4 | 764 | 139 | 129 | 27 | 57 |
| 128 x 32 | 2 (auto) | 380 | 14 | 445 | 388,109 | 94.8 | 41.3 | 578 | 109 | 99 | 27 | 57 |
| 128 x 32 | 4 | 380 | 22 | 277 | 398,781 | 97.4 | 25.7 | 565 | 97 | 87 | 27 | 57 |
| 128 x 32 | 8 | 380 | 38 | 229 | 433,517 | 105.8 | 21.2 | 807 | 97 | 87 | 27 | 57 |
| 256 x 32 | 1 | 396 | 10 | 1591 | 785,659 | 95.9 | 76.9 | 769 | 205 | 195 | 28 | 59 |
| 256 x 32 | 2 | 396 | 14 | 829 | 788,951 | 96.3 | 40.1 | 561 | 143 | 133 | 28 | 59 |
| 256 x 32 | 4 | 396 | 22 | 469 | 800,071 | 97.7 | 22.7 | 499 | 115 | 105 | 28 | 59 |
| 256 x 32 | 8 (auto) | 396 | 38 | 325 | 836,279 | 102.1 | 15.7 | 597 | 107 | 97 | 28 | 59 |
| 256 x 32 | 16 | 396 | 70 | 325 | 964,567 | 117.7 | 15.7 | 1100 | 115 | 105 | 28 | 59 |
| 512 x 32 | 2 | 412 | 14 | 1597 | 1,613,729 | 98.5 | 40.2 | 562 | 209 | 199 | 29 | 61 |
| 512 x 32 | 4 | 412 | 22 | 853 | 1,625,297 | 99.2 | 21.4 | 472 | 149 | 139 | 29 | 61 |
| 512 x 32 | 8 (auto) | 412 | 38 | 517 | 1,662,977 | 101.5 | 13.0 | 494 | 125 | 115 | 29 | 61 |
| 512 x 32 | 16 | 412 | 70 | 421 | 1,796,513 | 109.7 | 10.6 | 741 | 125 | 115 | 29 | 61 |
| 1024 x 32 | 8 | 428 | 38 | 901 | 3,361,099 | 102.6 | 11.8 | 447 | 159 | 149 | 30 | 63 |
| 1024 x 32 | 16 (auto) | 428 | 70 | 613 | 3,499,883 | 106.8 | 8.0 | 560 | 143 | 133 | 30 | 63 |
| 1024 x 64 | 16 (auto) | 684 | 70 | 613 | 5,950,731 | 90.8 | 6.4 | 448 | 175 | 165 | 46 | 87 |
| 256 x 64 | 4 | 652 | 22 | 469 | 1,396,967 | 85.3 | 18.7 | 411 | 147 | 137 | 44 | 83 |
| 256 x 64 | 8 (auto) | 652 | 38 | 325 | 1,457,239 | 88.9 | 12.9 | 491 | 139 | 129 | 44 | 83 |

What the table says:

- **Placed blocks per bit are flat**: 93 to 118 at 32 bits, 85 to 89 at 64, whatever the depth
  and the plane count. A further bit column costs 73 blocks per bit (256 x 64 against 256 x 32
  in 4 planes: 596,896 blocks for 8,192 bits); the decoder columns, the flops and the trunks
  are the rest, and their share shrinks as the word gets wider.
- **Footprint per bit falls with the planes** (84 blocks^2 in one plane of 32 x 32, 8 in the
  sixteen of 1024 x 32); the box per bit does not. Its minimum per shape is 747 blocks^3 per
  bit at 32 x 32, 499 at 256 x 32, 447 at 1024 x 32 and 411 at 256 x 64, reached with planes of
  32 to 128 rows; with shorter planes it rises again (the flop row, the trunks and the combiner
  are paid per macro, and 16 planes are 70 levels high whatever the rows).
- **Access against depth**: in one plane it grows by 6 blocks of column per word (87, 105,
  139, 205 rt at 32, 64, 128, 256 words of 32 bits). At the best plane count it is 81, 87, 97,
  107, 125, 143 rt from 32 to 1024 words: a doubling of the depth costs 6 to 18 rt.
- **The deepest shape is also proven in the engine**: 1024 x 32 in 16 planes, 3.5 M blocks,
  spot check in redpiler at exactly its static timing: worst access 139 rt against 143 static
  (`ram_timing_1024x32`, 268 cycles, 290 s) **[M]**. 1024 x 64 (5.95 M blocks) has its static
  timing only.
- **Hold and the clock high time follow the width**: hold 25 to 30 rt and high 53 to 63 rt at
  32 bits (1 and 2 rt more per address bit: two more flop slots), 44 and 83 at 256 x 64, 46 and
  87 at 1024 x 64. The hold is the clock's travel along the flop row
  against the pin risers; the high time is the write window closing from the west end of a row
  while the next data enters each column (2.1).

## 6. Demonstrations

`examples/ram` (`ramtest.v`, `run.sh`, `farm/designs/ramtest.yaml`): a 64 x 16 memory with one
read port and a 32 x 8 memory with two (three RAM macros, 1,536 storage bits), written and read
by a counter and an LFSR in four modes (fill with the written word read at the same edge,
rewrite reading the word of the clock before, hold, scattered writes and reads), 364 vectors
recorded from the RTL; the synthesised netlist is checked against them before the flow.

| run | planes | cells | die | box (x y z) | blocks | period (raw, reg2reg) | high | result |
|---|---|---|---|---|---|---|---|---|
| seed 1 | 2 (auto) | 253 | 480 x 480 | 475 x 21 x 466 | 335,358 | 218 rt (198, 122) | 43 | CHECK PASS: LVS 635/635 connections, gate level 364/364, lockstep 0 of 365 cycles differ (863 pins, 54 ports, 1,536 storage bits per cycle), 0 hold violations, 0 burnouts (at most 4 turn-offs per torch in 30 rt), 0 failed nets |
| seed 1, `macros.ram_planes: 4` | 4, under the stack | 253 | 432 x 416 | 423 x 29 x 422 | 332,784 | 199 rt (180, 104) | 43 | CHECK PASS, the same checks (this run predates the contents compare of the every-pin run) |

The tpu runs (tpu8 with RAM macros in place of its register files, tpu16 with a batch of 64),
the proof of the contents compare and the regression bar are being run on the commit that
merges master; their results replace this paragraph.

## 7. Numbers for a transformer

Filled in with the 1024 x 64 measurement and the tpu comparison (next commit).

## 8. Shift loop: a store read and written in address order

State: **built, proven per shape, opt-in** (`synthesis.memories.shift: macro`, off by default).
Code: `src/celllib/shift.rs` (generator, activity, pick, static timing, bench and spot check),
`src/celllib/shift_tests.rs` (proofs), `yosys_json::lower_shift` (lowering), `examples/shift`
(behavioural model, bank, demonstration). Tags as above: **[M]** measured, **[S]** static from
the macro's own blocks, **[E]** estimate.

Question: a key/value cache is written once per token and scanned from entry 0 at every step.
Does giving up random access buy density? Keeping the RAM cell and replacing the decoders by a
walking one-hot select does not: it removes the literal columns (168 of 684 blocks of width at
1024 x 64) and leaves the cell, the bit lines and the access. Moving the data instead of the
select does: a shift loop, one chain per bit of the word, one stage per word.

### 8.1 Stage, passes and rails

```
one layer from above; data runs along z, 2 blocks per word; the pattern repeats every 8 in x

 x:   -2    -1     0     1     2     3     4     5     6
      rail  lock  lane a lock  rail  lock lane b lock  rail
      B                        A                       B
 z=0   .     .     M  <- [<]   ==    [>] -> M    .     .       M: master, locked while rail A is high
 z=1   ==    [>] -> S    .     ==    .      S <- [<]   ==      S: slave, locked while rail B is high
 z=2   ==    .     M  <- [<]   ==    [>] -> M    .     ==
 z=3   ==    [>] -> S    .     ==    .      S <- [<]   ==

 M, S: repeaters in a row, each fed by the one before it (no dust in the chain), delay 2
 [<] [>]: lock repeaters (delay 1) reading the rail, facing into the side of M or S
 ==: rail dust along z; A = the gated clock, B = its inverse; a repeater every `seg` stages
```

- A stage is the library flop's master and slave and nothing else: 2 x 4 blocks of floor, 6
  components and their 6 supports. Layers are 2 levels apart (each floor is the ceiling of the
  layer below): **16 blocks^3 and 12 placed blocks per bit** in the array.
- **Passes.** Lane a of the top layer runs south from the D pin; a dust U-turn at the south end
  sends the chain back north in lane b; at the north end it steps down one layer in the same
  lane (two dust, the lower one on the block that feeds the next master: no delay). The lanes
  swap roles from layer to layer. The last layer has a single pass, so Q comes out on the south
  face. With NL layers there are 2 NL - 1 passes of n stages; a length that does not divide is
  made up by shorter hairpins (`shift::passes`): every length is built exactly.
- **The output latch** is one more master behind the last slave: Q changes after the fall,
  never while C is high. It then climbs to the pin layer in a 2 x 2 dust spiral, 4 rows deep
  with the pin (a straight stair of 20 levels would be 20 rows).
- **Clock.** ADV goes through a latch that is transparent while C is low. A repeater R with C on
  its input is *locked* while the latched ADV is low: G, its output, has a whole pulse per
  advancing clock and nothing at all otherwise. (The plan was a two-torch AND; this is one
  repeater and one torch, and the torch only moves when ADV does.) G runs down the layers in a
  dust spiral with no delay, which limits the loop to 8 layers (two dust strengths each). A feed
  row per layer spreads it along x, one repeater per 16 blocks; a tap per rail makes A (two
  repeaters) and B (a repeater and a torch), 2 rt each; then the rails carry it south, one
  repeater every `seg` stages.
- **The first shift after a hold has the timing of any other shift**, and there is nothing to
  restart: R's lock has settled before C rises.
- **Pins** (fixed, as the model of 8.6): C, ADV, `D[W]` on the north face, `Q[W]` on the south
  face, all at x pitch 8, C and ADV midway between two D pins. The whole clock head sits under
  the D stairs, in the 8 rows they need anyway.

### 8.2 Why a stage is safe, and by how much

`tl(x)` = when the lock repeater of latch x switches after an edge at the C pin. Along the chain
the next latch must be locked before this one, which the same edge opens, can move:

    tl(next) <= tl(this) + d(this) - 1        d = 2, so the next lock is at most 1 rt later

This one rule covers both edges (a rise: S(k) opens, M(k+1) locks; a fall: M(k) opens, S(k)
locks). It makes the order of ticks inside one redstone tick irrelevant and does not rely on a
lock dropping a tick that is already scheduled. The geometry never gives more than 1:
both rails step between the same two stages, and a feed-row repeater always sits behind an A tap
and in front of a B tap. `shift::sta` checks every pair of every chain on the blocks and rejects
a shape that fails.

**The working window**, mapped on the 2 x 15 loop with a rail repeater between every two stages
(`shift_window`, 44 points: rail B's locks -5 to +5 rt against rail A's, 1 to 4 rt per rail
repeater; both engines; the interpreted one in vanilla parity with every same-tick group run in
both orders) **[M]**. "Later" is the worst `tl(next) - tl(this)` in the loop:

| the next lock switches later by | result, both engines | why |
|---|---|---|
| **1 rt or less (the macro)** | right, no two ticks meet | the next latch is shut before its input moves |
| 2 rt | right | its input moves in the tick that locks it; the tick is or is not scheduled, and is dropped if it is |
| 3 rt | right | the tick is scheduled, and the lock drops it |
| 4 rt | right at 6 points of 8 | the tick and the lock fall together: the order decides |
| 5 rt and more | wrong | the word runs through two stages |

The map itself (in brackets the worst lag, rt):

| B later than A by | rail 1 rt | rail 2 rt | rail 3 rt | rail 4 rt |
|---|---|---|---|---|
| -5 | fails (+6) | fails (+7) | fails (+8) | fails (+9) |
| -4 | fails (+5) | fails (+6) | fails (+7) | fails (+8) |
| -3 | by order (+4) | fails (+5) | fails (+6) | fails (+7) |
| -2 | right, ticks meet (+3) | by order (+4) | fails (+5) | fails (+6) |
| -1 | right, ticks meet (+2) | right (+3) | fails (+4) | fails (+5) |
| **0** | **right (+1)** | right, ticks meet (+2) | right (+3) | fails (+4) |
| **+1** | **right (+1)** | right (+1) | right, ticks meet (+2) | right (+3) |
| +2 | right, ticks meet (+2) | right, ticks meet (+2) | right, ticks meet (+2) | right, ticks meet (+2) |
| +3 | right, ticks meet (+3) | right (+3) | right (+3) | right (+3) |
| +4 | by order (+4) | by order (+4) | by order (+4) | by order (+4) |
| +5 | fails (+5) | fails (+5) | fails (+5) | fails (+5) |

The macro uses the two bold points and no others. Clock widths, advances back to back
(`shift_widths`) **[M]**: right from 3 rt high and 3 rt low, or 4 high and 2 low; wrong at 2 high
or 1 low. The static need is 3 to 4 rt each, 7 to 8 with the guard.

### 8.3 Contents at time zero, reset

All zeros: the settled state with C and ADV low (A low, B high, every latch off) is exactly that.
There is no reset pin; a design's reset does not touch the contents. A loop is cleared by one
turn of writes, and the bank's position counters may only be reset while every loop is at its
start (power-up). An image at time zero is not built.

### 8.4 Activity and the 65,536 limit

Java Edition runs at most 65,536 scheduled block ticks per game tick (Minecraft Wiki, Tick), one
budget for the whole world. Every component here waits an even number of game ticks, so all the
ticks of a redstone tick fall into one game tick.

- **The macro exports its bound** (`ShiftTiming::peak`, run metric `shift_loops`): the ticks per
  rt after each edge, every latch changing (`shift::activity`, a formula; `sta` counts the same
  on the blocks), and the most that a rise and a fall can add up to for any clock that is high
  for at least `min_high` and low for at least the access. `min_high` is what the latches need
  or, if longer, what keeps that sum within the budget. D pins that move add at most one tick
  per bit in the rt they change.
- **Measured** on the interpreted engine, rt by rt (`shift_tick_profile`) **[M]**: 16 x 4 runs 656
  ticks per advance, 40 x 8 2,542, 33 x 24 5,512, each equal to the static profile in every rt;
  the peak at the shortest high time is within the bound. Sign-off's own count is VAN.TICK.1
  (branch burnfast).
- **A held loop is still** (`shift_hold_is_still`) **[M]**: with ADV and D steady a clock costs 4
  ticks, two repeaters at the gate up and down; with ADV and D moving, their own repeaters and
  the first masters, and nothing past the gate.
- **The pick** (`shift::pick`): of 1 to 8 layers and a rail repeater every 8, 4, 2 or 1 stages,
  the smallest box whose ticks per edge stay within `macros.shift_ticks` (4,096, 1/16 of the
  world's limit). The peak follows word width x layers and the speed of the rails, not the
  length; `macros.shift_layers` fixes the layers.

Shapes (`shift_sweep`): sizes and block counts are counted **[M]**, timing and ticks are static
**[S]**. x, y, z include the pin risers; the box is x * y * z per bit. "seg" = stages per rail
repeater; the peak is the bound for any clock at or above the high time given, and its share of
65,536. D setup is 1 to 2, ADV setup 10, ADV hold 5 and min low 7 to 8 rt in every shape.

| words x bits | layers | seg | x | y | z | placed blocks | blocks per bit | box per bit | access | D hold | min high | ticks per advance | peak | of the limit |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 16 x 8 | 2 | 8 | 70 | 10 | 28 | 2,748 | 21.5 | 153.1 | 16 | 12 | 8 | 966 | 139 | 0.2% |
| 64 x 16 | 3 | 8 | 134 | 12 | 42 | 15,946 | 15.6 | 66.0 | 19 | 14 | 8 | 6,870 | 784 | 1.2% |
| 128 x 32 | 6 | 8 | 262 | 18 | 40 | 61,044 | 14.9 | 46.1 | 24 | 18 | 8 | 27,312 | 1,769 | 2.7% |
| 256 x 32 | 7 | 8 | 262 | 20 | 56 | 113,006 | 13.8 | 35.8 | 25 | 18 | 8 | 53,218 | 3,400 | 5.2% |
| 512 x 32 | 8 | 2 | 262 | 22 | 86 | 215,202 | 13.1 | 30.3 | 40 | 18 | 16 | 118,036 | 3,969 | 6.1% |
| 1024 x 32 | 8 | 2 | 262 | 22 | 154 | 417,118 | 12.7 | 27.1 | 57 | 18 | 33 | 234,052 | 3,997 | 6.1% |
| 256 x 64 | 7 | 8 | 518 | 20 | 56 | 225,390 | 13.8 | 35.4 | 33 | 26 | 16 | 106,370 | 3,400 | 5.2% |
| **512 x 64** (32 kbit) | 8 | 1 | 518 | 22 | 86 | 429,282 | 13.1 | 29.9 | 65 | 26 | 34 | 270,978 | 4,050 | 6.2% |
| 1024 x 64 (64 kbit) | 8 | 1 | 518 | 22 | 154 | 832,158 | 12.7 | 26.8 | 99 | 26 | 68 | 537,952 | 4,078 | 6.2% |

**Period floor** of a loop on its own, min high + access: 24 rt at 16 x 8, 33 at 256 x 32, 49 at
256 x 64, 99 at 512 x 64 and 167 at 1024 x 64 (262 for the RAM of 1024 x 64). In a design the Q mux,
the recirculate mux and the wires between them come on top.

**What fills the box** of 512 x 64, 29.9 blocks^3 per bit: 17.5 the array (16 for the stages, 1.1
for the unused lane of the last layer, 0.4 rounding of the pass length); 6.6 the six levels
between the pins and the top layer, over the whole array, which is the space the logic and its
wires use above every tier macro (without them the body is 21.8); 5.5 the two ends (8 rows north:
D stairs with the clock head under them; 8 rows south: U-turns 3, gap 1, Q spiral and pin 4); 0.3
the side margins. By the same formula 10 layers would give 28.8 and 12 layers 29.4: the limit of
8 costs nothing. Longer loops do better, 26.8 at 1024 x 64.

**What the rail speed buys** for 512 x 64 in 8 layers: with a repeater every 2 stages the access is
48 instead of 65 and the high time 20 instead of 34, but the peak is 6,592 (10.1%); every 8
stages 35, 17 and 6,564. Fewer layers cost box and access: 4 layers 36.3 blocks^3 per bit,
access 105, peak 3,718. (Formula values, not built.)

### 8.5 The flow around it

| step | what |
|---|---|
| RTL | the named module `agni_shift #(.W, .L)` (clk, adv, d, q). Synthesis reads `examples/shift/agni_shift_bb.v` (a black box) for the macro or `agni_shift.v` for flops: the same RTL runs either way. Instances must set L |
| lowering | `yosys_json::lower_shift` with `synthesis.memories.shift: macro`: one `$__AGNI_SHIFT_{L}x{W}_` cell per instance, W to 64, L to 4096. A constant input, a missing L or a width that does not fit is an error that names it. Without the knob the cell has no definition and `check_netlist` says which knob it needs |
| library | `CellLibrary::add_shift`: pick, static timing, spot check at exactly that timing, cached per shape (`shift-v1-...`); forces the falling-launch flops, tier placement only. ADV and D have their own setup and hold (`capture_pins`) |
| period | min low is below the access in every shape (checked), so the flow's floor, launch + access, covers it; the high time takes `macro_min_high` |
| gate model | `sim::redstone::Mem` with `shift`: the words are kept by place and rotated on an advancing edge, Q = the last one |
| lockstep | `PinMap.mems`: word i = the slaves of stage i. The model rotates with the loop, so the map stays the same. The every-pin run compares all of them before every edge; the at-speed run reads them from `settle` after the rise to the next rise |
| LVS, DRC, hold, burnout | a macro like the others |
| stack | the body is 6 + 2 (NL - 1) levels deep: up to 4 layers it is as deep as the register file and may go inside a stack, above that it stays under it (`placer::macro_layers`) |

Limits: one clock, one word in and one word out per advance, contents 0 at power-up, 64 bits per
macro.

### 8.6 Model and bank

`examples/shift/agni_shift.v` (the macro's behaviour and its exact latency),
`agni_shift_bank.v` (K loops, one ADV each, the Q mux, the recirculate / write mux, rewind),
`shift_tb.v`: `sh examples/shift/run.sh`, 643 checks, 0 errors **[M]**; six deliberate faults in
the two models each fail it. Recirculation and writing are a 2:1 mux per bit in standard cells
outside the macro: the macro itself only shifts. Loops of 32 to 64 kbit, banked so that **one
advances per clock**: every advance moves every bit, and the design sees one loop's profile.

Latency: number the rising edges that sample ADV = 1 as advancing edges 0, 1, 2, ... The word
on D at advancing edge k is on Q after advancing edge k + L - 1 (in the macro: after the
falling edge of that cycle) and stays until the next advance; a register on Q that shares ADV
captures it at advancing edge k + L. Edges with ADV low change nothing and do not count.

### 8.7 Proofs (`cargo test shift_tests::`)

"Both" = the interpreted engine and redpiler. The bench (`shift::Bench`) applies ADV and D exactly
their setup before the rise, replaces them by their complements exactly their hold after it, and
compares Q and every stored word with a model.

| test | what | result **[M]** |
|---|---|---|
| `shift_geometry` | 34 shapes, 1 to 8 layers: pins on the two faces, the box the pick assumes, no shorted nets, every stage once; static timing passes; the tick profile counted on the blocks equals the formula's | pass |
| `shift_every_stage_small` | six shapes (bits x stages 4 x 8, 4 x 16, 3 x 13, 4 x 15, 2 x 16, 2 x 40 in 1 to 4 layers): random words, runs of advances back to back, single steps, stops of 1 to 40 clocks, 258 to 290 clocks each; every stored word compared after every clock; both; the interpreted run in vanilla parity with the race check | pass, 0 races, access 4 rt inside the static number everywhere (the guard) |
| `shift_window`, `shift_widths` | the maps of 8.2; both | pass |
| `shift_tick_profile`, `shift_hold_is_still` | 8.4; interpreted | pass |
| `shift_spot_check_rejects` | negative controls: half the access, D hold 0, ADV setup 1, 1 rt high; one lock repeater removed at the first master, a slave, a master and the output latch | all eight rejected |
| `shift_timing_64x8` | the spot check every shape gets (`shift::spot_check`, redpiler): two turns and stops of 1, 2 and 7 clocks, C at its shortest high and in every third clock high until D has changed under it | pass: static 17, engine 13 |
| `shift_timing_256x32` (ignored, 4 s) | the same | pass: static 25, engine 21 |
| `shift_timing_512x64` (ignored, 140 s) | the same: 32 kbit, every word written, turned and read out | pass: static 65, engine 61 |
| `shift_ticks_512x64` (ignored) | one turn on redpiler, then the tick count of an advance on the interpreted engine | 270,978 ticks per advance, peak 4,050 in one rt at the shortest high: both exactly the static numbers |
| `shift_timing_1024x64` (ignored, 15 min on a busy machine) | the same: 64 kbit | pass: static 99, engine 95 |
| `netlist::yosys_json::tests::shift_loops_*` | the four black boxes of the demonstration lowered and run on the gate model against the RTL's 658 vectors; refusals name their reason | pass |

### 8.8 Demonstration

`examples/shift/shifttest.v` (`demo.sh`, `farm/designs/shifttest.yaml`): an `agni_shift_bank` of
four 16 x 8 loops (512 bits) under a command port: stop, read and move on, replace and move on,
rewind. The word written at an address is a function of the address or its complement, and every
word read is compared with it in the design (`err` is sticky and never rises). 658 vectors recorded
from the RTL: the bank filled, scanned at full rate, part of a scan with stops and a rewind from
inside loop 1, a scan with stops of up to 12 clocks, 14 words replaced across a loop boundary, a stop
of 40 clocks, a rewind, a scan, everything rewritten and scanned again: 306 words read and checked,
32 stops. The synthesized netlist (217 cells, 4 of them loops) equals the RTL on all of them.

| run | loop | die, box (x y z) | blocks | period (raw, reg2reg), high | result **[M]** |
|---|---|---|---|---|---|
| seed 1 | 2 layers (the pick) | 368 x 352, 350 x 17 x 340 | 75,315 | 159 rt (144, 113), 31 | CHECK PASS: 0 failed nets, 0 HARD, 0 router and 0 hold violations, LVS 515/515 connections, every-pin run 0 of 659 cycles differ (744 pins, 16 ports, 512 storage bits per cycle), 658/658 vectors, 0 burnouts (at most 3 turn-offs per torch in 30 rt) |
| seed 2, `macros.shift_layers: 4`, `signoff.period.margin: 1.0` | 4 layers | 368 x 352, 350 x 21 x 333 | 78,681 | 139 rt (139, 113), 26 | CHECK PASS, the same checks; the margin of 1.0 brings the period under the settling time of 155 rt, so the state is also read at speed: 0 of 370,454 reads wrong at 139 rt, then the every-pin run at 155 rt, 0 of 659 cycles differ |

**The checks see a fault**: seed 1 again with the slave of loop 1, stage 9, bit 3 removed
(`--break-mem bank.g_loop[1].u:9:3`, 120 vectors). At 144 rt the at-speed run has 550 of 67,560
state reads wrong; in the every-pin run the contents differ from clock 29, as soon as the
first word written to loop 1 has reached that stage, in 92 of 121 clocks; a pin or port differs in 86
of them. CHECK FAIL both times (and again at 159 rt, where only the every-pin run is made).

**DRC reports VAN.PRI.2** (PRACTICE, 960 in seed 1): the lock repeater and the latch it locks both
face a repeater, so their ticks have the same priority, and if they fell into one tick the order would
decide. Under the rule of 8.2 they never do, and the race check of 8.7 finds none.

### 8.9 Against the RAM

262 kbit (4096 x 64):

| | RAM: 4 macros of 1024 x 64, 16 planes **[M]**, **[S]** | loop: 8 macros of 512 x 64 **[M]**, **[S]** |
|---|---|---|
| placed blocks | 23.8 M (90.8 per bit) | 3.43 M (13.1 per bit) |
| box | 117 M blocks^3 (448 per bit) | 7.84 M blocks^3 (29.9 per bit) |
| footprint | 1.68 M blocks^2 | 0.36 M blocks^2 |
| height | 70 levels | 22 levels |
| access, hold, min high | 175, 46, 87 rt | 65, 26, 34 rt |
| read | any word, 1 clock | in order; a scan of t words is t clocks rounded up to 512 |
| scheduled ticks | a row and a column per access | 270,978 per advancing clock, at most 4,050 per game tick; none in the 7 loops that hold |

The loop takes 1/15 of the RAM's box and 1/7 of its blocks. Against the estimates this section had
before it was built (512 x 64): box 29.9 per bit for 38.7, blocks 13.1 for 12.4, access 65 rt for
78, high 34 for 45, peak 4,050 for 3,328, ticks per advance 270,978 for 268,928. The box is
smaller because the clock head sits under the D stairs and Q climbs in a spiral; the peak is
higher because it is now the worst sum of a rise and a fall, and because 8 layers run at once
where the estimate had 7.

What it costs: a scan is whole loops (reading t words from the start costs t clocks rounded up
to a multiple of L, and going back to word 0 costs the rest of the current turn, the bank's
`busy`); no word can be read twice or out of order without another turn; and every advance
moves the whole loop.

Denser still, and not recommended: one latch per bit with an unlock pulse of exactly 1 rt
travelling against the data (about 5 blocks^3 per bit), which hangs correctness on a pulse
width; and a free-running repeater delay line (2 blocks^3 per bit), which has no static state
for the per-cycle sign-off to compare.

## 9. Open

Filled in with the final results (next commit).
