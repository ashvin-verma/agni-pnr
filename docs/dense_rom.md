# Dense weight store: study, prototypes and the wave ROM

Branch `dense-rom` (from master b9ae93f). Code: `src/celllib/wave.rs` (generator, proof),
`src/celllib/wave_tests.rs` and `src/celllib/dense_tests.rs` (MCHPRS prototypes),
`macros.rom_wave` (opt-in knob, `src/config.rs`); the tape bank: `src/celllib/bank.rs`,
`src/celllib/bank_tests.rs`, `src/netlist/tape.rs`, `examples/tape`, `synthesis.memories.tape: macro`.
**Sections 1 to 9 are the study and keep its estimates; the tape bank as built, with measured
numbers, is section 12.**

Every number carries its source: **[M]** measured here in MCHPRS (the test is named), **[U]**
measured by the user on a signed-off schematic, **[C]** quoted from another doc of this repo,
**[S]** read from the MCHPRS source (fork rev f5cd320), **[W]** documented on the Minecraft Wiki,
**[E]** estimated in this study and not measured; **[D]** is an estimate from the desk model (a
Python port of MCHPRS's interpreted rules for dust, repeaters, comparators and torches, kept in
`D:/agni-ops/dense-rom/desk_model/`; it is not MCHPRS and counts as an estimate). "blocks³ per
bit" is always bounding volume divided by stored bits, never placed blocks.

## 0. Bottom line

**Status: the wave ROM cell and the tape bank are proven in MCHPRS on both engines, the 64 kbit
ROM macro on redpiler, and the tape bank is signed off inside routed designs.** Section 5 has the
measurements of the ROM, section 12 those of the tape bank.

- **The target is reachable with static, digital, palette-only storage.** The wave ROM cell
  stores 2 bits in 3 x 2 x 2 blocks, planes directly on each other: 6.0 blocks³ per bit in the
  array. With all periphery a 1024 x 64 macro in 4 planes is 197 x 12 x 273 = **9.85 blocks³
  per bit** [M], 4096 x 64 is 9.28 [D], against 57 for today's ROM. Seven planes per stack give about
  7.8-8.5 [E]. Below 6 there are only cells with several bits per block (a barrel read by a
  comparator, about 4.5), which are outside the vanilla palette and analog.
- **How it works.** No word lines and no decoder: a pulse walks down a chain of cells, each
  1-cell sends it back along a bus, and the row address is the moment at which the output
  latch opens. That is the fixed read order turned into volume.
- **The price is access and events.** A random-access read of 1024 x 64 takes about 900 rt
  and about 0.57M repeater changes, because the whole wave runs for one word. As a drop-in ROM
  (`macros.rom_wave`, off by default) it suits contents that are read rarely.
- **For the weight stream the same planes should be organised as a tape** (section 7.2, T2):
  one wave is one word, access about 140-240 rt whatever the depth, about 8.7-9.5 blocks³ per
  bit, 1 G toggles per token at 2 Mbit or 0.02 G with a launch gate per group [E]. Built since,
  in a simpler form: section 12.
- **The shift loop** proposed in the RAM-macro work is about 18 blocks³ per bit, moves every
  bit on every clock (39 G toggles per token at 2 Mbit, growing with the square of the size)
  and keeps its contents as block state. Right for a memory that is written, not for weights
  (section 7.3).
- **Boxes** at 9.85: 0.5M ternary weights 9.9M blocks³, 1M 20M, 5.09M 100M (CraftGPT's whole
  machine: 439M). 1M weights are 32 macros on one tier of 1,584 x 1,092 x 12, about the area
  of the TPU die (section 8).
- **Decision** (section 9): the tape was chosen, with 32-bit words and an output register.

## 1. Why, and the target

- Today's ROM (R1, `rom.rs`): a 1024 x 64 macro on `pico_lm.schem` is 858 x 1083 blocks with a
  body 4 dense levels thick, **about 57 blocks³ per bit** [U]. Its array cell is 3 x 4 x 4 = 48.
- `docs/arch_review.md` listed "18-36 blocks³ per bit" for this ROM. That figure is placed
  blocks per bit, not volume; the tables there are corrected in this branch.
- CraftGPT (github.com/sammyuri/craftgpt, MIT; hand-built, 5.09M parameters) fits its whole
  machine in a 1020 x 260 x 1656 box = 439M blocks³. Its public emulator reads the matmul
  weights as one byte each, so about 41 Mbit: the whole machine is at most about 11 blocks³ per
  stored bit [U].
- 5.09M ternary weights at 2 bits are 10.2 Mbit. At 57 blocks³ per bit that is 580M blocks³,
  more than all of CraftGPT.

**Target:** at most 10 blocks³ per bit, periphery included, for a store of 64 kbit or more;
static (no simulation events when idle), digital at its pins, stackable, correct in vanilla
Java Edition (blocks from `VANILLA_PALETTE`, rule `VAN.BLK.1`, behaviour taken from public
documentation only).

**Freedom:** a transformer reads every weight once per token in a fixed order. Random access is
not needed, latency matters little, bits delivered per clock matters.

## 2. The interface a streaming datapath asks for

From the stage-3 TPU sign-off (`docs/tpu.md` section 7 on branch `tpu`) and the transformer
engine's tape (`examples/transformer/tf.v`, `tf_tape.py` on branch `transformer`):

| | ask |
|---|---|
| access | sequential only: `rewind` (word 0), `advance` (next word), hold while `advance` is low; one read port, no write; contents pre-arranged in consumption order |
| width | 512 bits per clock for a 16x16 array, as 8 lanes of 64 bits (or 16 of 32); 128 for 8x8, 2,048 for 32x32 |
| word format | 2 bits per ternary weight, one output bit per flop; a packed code (1.6 bits per weight) only if the store decodes it at its own outputs |
| latency | any fixed number of clocks (32 or more is fine), may differ per lane, must be exact |
| clock | the store must not set the period (the TPU runs at 263 rt); outputs registered; the read pipelined or bank-interleaved inside |
| depth | 1,953 to 3,906 words per lane for 0.5M to 1M weights, 1 to 2 Mbit in all |
| exception | the token embedding is a small random-access ROM (16-64 kbit) outside the stream |

Section 7 scores every candidate against these rows.

## 3. Survey on paper

Volume per bit of the array cell with its plane pitch, then what the periphery adds. "Palette"
= every block is in `VANILLA_PALETTE`.

| cell | how a bit is read | array blocks³ per bit | with periphery | static | palette | access | verdict |
|---|---|---|---|---|---|---|---|
| R1 today: repeater tap, wired-OR bit line | static word line, decoder | 48 (3 x 4 x 4) | 57 [U] | yes | yes | random; 265 rt for 4096 x 32 [C, `mem_rom.md`] | the baseline |
| R1 planes stacked tighter | same | 48: the 4 levels are the cell (row, its support, bit line, its support); pitch 4 already has no gap | 57 | yes | yes | same | no gain. R1 cannot shrink in plan either: z pitch 3 lets a tap's hub power the next word line, x pitch 2 couples a stub to two bit lines [E] |
| R2 torch ROM: active-low word line on a row of solids, a 1 = wall torch on the solid, bit line of dust under the torches | static word line | 16 (2 x 2 x 4) | about 19-20 [E] (same decoder as R1) | yes | yes | random, as R1 | every word exact in MCHPRS [M, section 5]. Not under 10 |
| no-torch crossing arrays: repeater or solid pass-through, glass-diode matrix | static word line | 18-20 [E] | 21-24 [E] | yes | yes | random | no better than the torch cell: any cell where a word line crosses a bit line needs both lines, their supports and an isolating element, and bottoms out at 16-18 |
| container read by a comparator (barrel, 16 levels = 4 bits; "barrel tape") | a token walks a chain; each cell puts its level on a comparator bus for 2 rt | 3.75 (15 per 4-bit cell) | about 4.5 [E] plus a 16-level converter per bus | yes | **no** (barrel block entities with items) | sequential, 4 rt per cell | exact in MCHPRS [M, section 5]. Densest found, but outside `VAN.BLK.1`, analog at the bus, and every cell is a block entity |
| composter read by a comparator (9 levels = 3 bits) | same | 5.0 | about 6 [E] | yes | no (composter) | sequential | no block entity, still outside the palette and analog |
| **wave ROM** (section 4): the word line is a travelling pulse, the row address is a time | a token walks a chain of cells; a bus brings the bits back serially; the output latch opens for one slot | **6.0** (3 x 2 x 2 per 2 bits) | **9.85** at 1024 x 64 [M]; 9.28 at 4096 x 64, 4 planes [D]; about 7.8-8.5 at 7 planes [E] | yes | yes | random by time: 3 rt per word of a plane | **the winner under the constraints** |
| locked-repeater shift loop (the data moves; `ram_macro.md` section 8) | shift | 16 [E, theirs] | about 18 [E, theirs] | no: every bit moves on every clock, and the contents are block state | yes | sequential, a few rt | not for weights: section 7.3 |
| repeater / comparator delay line | recirculating | 1-4 [C, `arch_review.md`] | | no: millions of events per tick at 1 Mbit | yes | sequential | ruled out: not static |

Variants of the wave idea that were set aside, with the reason:

- **Token and data flowing the same way** (exit at the far end): every bit of a chain would
  reach the exit at the same time unless the chain is 3 rt per cell slower than the bus, which
  a 2-block cell cannot do. Flowing opposite ways gives the 6 rt per cell for free.
- **A token that waits in the chain** (a tape that advances one cell per clock): the waiting
  place is a latch per cell, which is the shift register above.
- **Several launch points along one chain** (short segments, one bus): the launch line would
  have to cross every bus column inside the plane's two levels, and a word's latency would
  depend on its segment (the bus is 2 rt per cell), which a schedule without handshakes cannot
  use. Planes are the right "segments": their bus exits reach the roof with no delay.
- **One wave per token, consumed as it comes** (no relaunch): the stream is one word per 3 rt,
  87 times faster than a 263 rt clock, so it would need a FIFO as large as the plane. The
  useful form of this idea is the other way round: let one wave be one word (section 7.2).

## 4. The wave ROM

### 4.1 Cell and plane

```
 one group = 3 columns (x)          one cell = 2 rows (z), 2 levels (parts, supports)

   chain A   bus   chain B          1-bit:  repeater (delay 4)  then a solid
   ───────   ───   ───────          0-bit:  repeater (delay 2)  then a repeater (delay 2)
   token ↑    ↓     token ↑         bus:    a dust beside the solid / 2nd repeater,
   (north)  (south) (north)                 a repeater (delay 2) beside the 1st
```

- A **token** (a 4 rt pulse) walks each chain at 4 rt per cell whatever the contents. In a
  1-cell it strong-powers the solid for 4 rt, and a strong-powered block powers the dust beside
  it [S, W]; a 0-cell's second repeater powers nothing beside it. The bus dust is a straight
  north-south run, so it does not power the chain blocks beside it.
- The **bus** flows the other way at 2 rt per cell, so the bits of one chain leave 6 rt apart.
  Chains A and B share the bus; B's token is 3 rt behind A's, so the bus shows A0 B0 A1 B1 ...,
  one symbol every 3 rt. **A word is one 3 rt slot of every group. The row address is a time.**
- Volume: 3 x 2 x 2 = 12 blocks³ for 2 bits = **6.0 blocks³ per bit**. Planes stack at pitch 2
  with no gap (supports of one plane lie directly on the parts of the plane below).
- **Symbols are 4 rt long in 3 rt slots on purpose.** With 3 rt symbols, two neighbouring 1s
  that come from different sources (chain A's solid, chain B's solid, the upstream bus
  repeater) hand over in one tick; turning off has the higher tick priority, so the bus dust
  dips inside the tick, and a repeater that sees the dip schedules a turn-off that lands on the
  next symbol boundary, where the order of same-priority ticks decides whether a symbol is
  lost. That order depends on the contents [E, from the repeater source; the first cell
  design had this flaw on paper and was changed before it was built]. With 4 rt symbols the 1s
  overlap by 1 rt and the dust never dips. The bus repeaters (delay 2) then only see highs of
  4 rt or more and lows of 2 rt or more. The one tie left, a low of exactly 2 rt, is settled by
  the repeater priority rule itself (turning off, -2, runs before another repeater turning on,
  -1) [S; W: Tick, scheduled tick priorities].

### 4.2 Planes, ladders and the latch

- South of the chain heads each plane has two tap repeaters per chain and a **launch line**
  along x (1 rt per group). A subtract comparator per plane, on a launch ladder in the west
  strip, lets the launch pulse into the selected plane only.
- Per group, in the bus column, a **glass ladder** (dust on glass, zig-zag over two rows)
  collects the bus exits of all planes and climbs to the roof. Dust on glass is powered from
  the dust one level lower but does not power it ("a non-conductive block cannot pass power
  downward", Java Edition [W: Redstone Dust]; `!side.is_transparent` [S]). So the ladder is a
  wired OR of the planes that never drives a bus backwards. It costs 1 signal strength per
  level, 2 per plane: **at most 7 planes per stack**.
- On the roof, per group: the ladder top, a data repeater locked by a lock repeater, the
  output wire. The **lock line** runs along x with the same 1 rt per group as the launch line,
  so every group sees its own slot. It is normally high and goes low for 3 rt, from 1 rt
  before the word's slot reaches the latch until the slot's last rt. The data repeater is
  unlocked as the slot starts and locked again before the next symbol can reach it, so nothing
  the latch depends on happens in the same tick as its lock (section 5 has the measured window
  and the 2 rt alternative). No read depends on the order of equal-priority ticks.

### 4.3 The macro (`wave::rom`): same pins as the classic ROM

Pins C, A[], D[] with the classic ROM's protocol (address captured in `dff_fall` flops, data
valid `access` rt after C falls), so the Yosys lowering, the gate-level model and the flow are
reused unchanged. Roof logic, over the array:

- **Pulse generator:** C's fall -> a 4 rt pulse (torch inverter and a comparator edge
  detector), delayed until every address-decoded level is in place at least 2 rt before the
  pulse it gates. The generator computes both sides of that from the repeaters it places and
  lengthens the delay chain until it holds.
- **Launch path:** the pulse goes down a staircase in the west strip to the launch ladder.
- **Strobe path, the address-to-time converter:** a band of binary-weighted delay stages.
  Stage k passes the pulse either straight on or through a chain 3 x 2^k rt longer, chosen by
  address bit k through two subtract comparators. After the last stage an edge detector and
  a torch make the 3 rt low pulse of the lock line. Launch and strobe are trimmed against
  each other by construction, so the lock opens in slot w for word w.
- **Plane decode** (2 or 4 planes): a decoder row per plane, as in the classic ROM, down the
  west strip to the plane's gate.
- Address bit 0 picks the chain, the next bits the row, the top bits the plane.

Access = fixed part + 3 rt x (words per plane) + 1 rt per group.

## 5. Measurements

Everything in this section was run in MCHPRS through `cargo test` (section 11), on the
interpreted engine and on redpiler unless a row says otherwise. Logs:
`D:/agni-ops/dense-rom/test2.log` to `test4.log`.

**Cell, planes, ladders and latch** (`wave_core_slots`, `wave_core_latch`: 5 groups, 6 cells
per chain, 3 planes; 6 data sets: random, ones, zeros, a lone 1, a lone 0, checkerboard) [M]:

| check | interpreted | redpiler |
|---|---|---|
| stream on every group's roof input, every plane selected in turn, every rt of the wave (5,040 samples) | 0 wrong | 0 wrong |
| latch reads of every word of every plane, in order and scrambled, outputs checked every rt (432 reads) | 0 wrong | 0 wrong |
| events left after a wave | none | none |

**The lock window** (`wave_core_window`, same core; wrong reads of 432 for every position
and width; "lead" = rt from the start of the word's slot at the lock line's first dust, launches
at every phase of a 5 rt cycle) [M]. Both engines give the same table:

| lock low for | lead -4 | -3 | -2 | -1 | 0 | 1 | 2 | 3 |
|---|---|---|---|---|---|---|---|---|
| 2 rt | 292 | 294 | 294 | 250 | 52 | **0** | 248 | 286 |
| 3 rt | 294 | 294 | 250 | **0** | **0** | 248 | 292 | 292 |
| 4 rt | 294 | 250 | **0** | **0** | 248 | 292 | 292 | 286 |

Why the table looks like this. Symbols are 4 rt long in 3 rt slots, so at a latch a 1 between
two 0s is high for 4 rt but a 0 between two 1s is low for only 2 rt. The latch takes the value
its input had when it was unlocked, and a turn-off also needs the input still low one rt later;
it must be locked again before the next symbol can reach its output. That leaves two instants
at which the lock may close, whatever the width: 3 or 4 rt after the slot starts.

- **2 rt, lead 1** (one position): unlocks in the second rt of the slot and locks as the next
  symbol's first rt ends. In that last rt the latch's own turn-off and the next symbol's rise
  fall in the same tick, and the read is right because a repeater that turns off ticks before
  one that turns on (priority -2 before -1 [W, Tick; S]).
- **3 rt, lead -1** (the earlier of two positions; **the built default**, `LOCK_LOW` and
  `LOCK_LEAD` in `wave.rs`): unlocks as the slot starts and locks before the next symbol
  arrives. Nothing at the latch happens in the same tick as something else; the only rule used
  is that a locked repeater does not change. It still reads correctly if the lock comes 1 rt
  late (lead 0, which is the 2 rt case again), not if it comes early.

The 2 rt pulse was the first built version (commit d68ff69: every proof below also passed
with it, 1 rt faster); it is kept only as this measured comparison. The same map from the desk
model [D], with the ticks of equal priority run in a shuffled order (2 seeds), is identical;
with the priorities ignored altogether no position works, because the bus itself relies on
them (section 4.1).

**In the game.** A lever or a clock edge can land on either game tick of a redstone tick.
The launch and the lock pulse of a read both start from the same edge of C, and every element
between them and the latch (repeater 1-4 rt, comparator 1 rt, torch 1 rt [W]) delays by a
whole number of redstone ticks, so an edge on the other game tick moves both by the same game
tick and the window does not move against the data. The only signals that cross from another
source are the address pins, and they have a setup and hold of several rt against C with 4 rt
of guard. MCHPRS has no half ticks, so this is an argument from the documented delays, not a
measurement.

**Macro through its pins** (`wave_rom_small`, `wave_rom_tier`, `wave_rom_256x64`,
`wave_rom_1024x64`: address applied exactly `setup` before the rise of C and replaced by its
complement `hold` after it; every word once in a scrambled order plus word 0 again; outputs
must not move while C is high and must end on the stored word within the access) [M]:

| shape | planes | box | blocks³ per bit | placed blocks per bit | engines | data sets | worst read / access with 4 rt guard |
|---|---|---|---|---|---|---|---|
| 8 x 3 | 1 | 37 x 6 x 50 | | | both | 5 | 60 / 64 rt |
| 32 x 4 | 2 | 54 x 8 x 67 | | | both | 5 | 88 / 92 rt |
| 64 x 5 | 4 | 62 x 12 x 77 | | | both | 5 | 90 / 94 rt |
| 32 x 4, roof 8 below the pins | 2 | 54 x 14 x 89 | | | redpiler | 1 | 91 / 95 rt |
| 256 x 64 | 4 | 197 x 12 x 119 | 17.17 | 6.09 | redpiler | 1 | 301 / 306 rt |
| **1024 x 64** | 4 | 197 x 12 x 273 | **9.85** | 5.70 | redpiler | 1 | 902 / 906 rt |

Setup 4, hold 7-14, clock high at least 18-25 rt (static timing of the address section, as for
the classic ROM). Successive reads start at every phase of 3 rt. The 1024 x 64 proof is 1,025
reads and took 267 s. `wave_rom_trace` checks that the pulse reaches the band and the lock
line falls at the rt the generator computed. The tiny shapes are far from 10 blocks³ per bit
because their roof logic is larger than their array (section 6).

**Core alone** (`wave_core_volume`: planes, ladders, plane gates, latches; no address
section) [M]: 64 groups x 128 cells x 4 planes: 197 x 11 x 261, 8.63 per bit, 5.59 placed; 64 x
64 x 7 planes: 197 x 17 x 133, 7.77 per bit, 5.66 placed.

**The desk model agrees.** A Python port of the generator simulated under a port of MCHPRS's
interpreted rules [D] gave the same worst reads and the same window table before any of this
ran (with the 2 rt pulse: 61, 88, 92 and 901 rt in both). Its figures are used below only
where MCHPRS has no counter: events.

**Boxes of other shapes** (generator port, no simulation; the three shapes that were also
built in MCHPRS have exactly these boxes) [D]:

| shape | planes | box | blocks³ per bit | access, without the 4 rt guard |
|---|---|---|---|---|
| 4096 x 64 | 4 | 197 x 12 x 1029 | 9.28 | 3,304 rt |
| 2048 x 64 | 4 | | 9.32 | 1,702 rt |
| 1024 x 64 | 4 | 197 x 12 x 273 | 9.85 | 902 rt |
| 1024 x 64 | 2 | | 12.43 | |
| 1024 x 64 | 1 | | 18.56 | |
| 1024 x 32 | 4 | 101 x 12 x 273 | 10.10 | 870 rt |
| 4096 x 32 | 4 | | 10.36 | |
| 512 x 64 | 4 | | 12.34 | 503 rt |
| 256 x 64 | 4 | 197 x 12 x 119 | 17.17 | 302 rt |
| 128 x 64 | 4 | | 26.84 | 204 rt |
| array only, 64 groups x 128 cells x 4 planes | 4 | 197 x 11 x 261 | 8.63 | |
| array only, 64 groups x 64 cells x 7 planes | 7 | 197 x 17 x 133 | 7.77 | |
| array only, 64 groups x 32 cells x 4 planes | 4 | 197 x 11 x 69 | 9.13 | |

"Array only" is `core`: planes, ladders, plane gates and latches, without the address
section. The 64 kbit target shape is the 1024 x 64 row.

**Events per read** [D]: diode toggles in one read of 1024 x 64, random contents: 572,919,
570,941 and 584,847 for words 1023, 0 and 677. No tick was pending after any read: the store
is static between reads.

**Torch ROM** (`dense_torch_rom`: 2 planes at pitch 4, 6 words of 5 bits) [M]: every word
exact on the interpreted engine, redpiler and optimised redpiler; select to sense 2 rt; array
cell 2 x 2 x 4 = 16 blocks³ per bit.

**Barrel tape** (`dense_barrel_tape`: 2 planes at pitch 2, 2 lanes of 8 cells, all 16 levels)
[M]: 320 bus samples exact on both engines, cell k on the bus end during [5 + 4k, 7 + 4k) rt;
array cell 5 x 3 x 2 per 2 cells = 15 blocks³ per 4-bit cell.

**Tape read path** (`wave_tape_small`, `wave_tape_32`; section 7.2) [M]: 3 lanes x 8 bits x 3 planes and 4 lanes x 32 bits x 4 planes, 6 data sets, every plane read three
times: 162 and 288 lane reads, 0 wrong on both engines, no events left afterwards. The last
latch settles 38 and 111 rt after the launch: 3 rt per bit of the word plus 14-15. Lock pulse
of 3 rt: right at the computed time and 1 rt later, wrong 1 rt earlier or 2 rt later (192-240
of 288 reads wrong); 2 rt: one position; 4 rt: two. The stack of 4 lanes is 17 x 9 x 36 for
512 bits.

## 6. What the limit is, and why

- **6.0 is the floor of this cell family.** A bit costs its 2 chain blocks, half of the 2 bus
  blocks it shares, and their supports. A third chain on the same bus has no free side of the
  bus dust to feed (the block under the dust would have to be a chain cell, and dust cannot
  rest on a repeater). Pitch 1 planes are impossible for repeaters and dust. Only more levels
  per cell go lower: the barrel cell stores 4 bits in one block and reaches 3.75, outside the
  palette.
- **The periphery is mostly the roof.** The array is 8 levels at 4 planes; the roof adds 4
  (supports, the pin level, and two levels because decoder rows cross the literal columns as
  in the classic ROM). That alone is x 1.5. West strip and south periphery add about 3 %, the
  rows north of the array a few rows. So 4 planes give 9.2-9.9 and 7 planes about 7.9-8.5 [E].
  The ROM lowering wants a power-of-two plane count; a tape does not.
- **7 planes per stack** (ladder strength). More needs a regenerating repeater in every
  group's ladder, which does not fit in the two ladder rows; a spacer layer of 2-4 levels
  between sub-stacks would do it at +14-29 % volume [E, not built]. Stacking whole macros (18
  levels each at 7 planes) fills 250 levels with 13 macros today.
- **Access grows with the words per plane** (3 rt each), not with distance. A 1024 x 64 store
  in 4 planes needs about 900 rt, three and a half 263 rt clocks. The classic ROM reads 4096 x
  32 in 265 rt. This is the price of the density, and it is why section 7 interleaves banks.
- **A read costs a whole wave, and its events grow with the square of the chain length.**
  Every 1-bit sends a pulse down the bus through every repeater between it and the exit.
  Diode toggles per group per read, random contents [D]: 240 at 16 cells, 650 at 32, 2,700 at
  64, 9,900 at 128 (all-zero or all-one contents: 3 to 4 per stored bit, the bus hardly moves).
  A read of the 1024 x 64 macro is therefore about 0.6M toggles (0.54M with ternary contents,
  40 % zeros), for one word. The store is static, so it costs nothing when idle, but as a
  random-access ROM it wastes the wave: 255 of its 256 words pass the latch unused. Section
  7.2 is about using all of them.
- **Small shapes are periphery-bound today.** The roof logic is laid out as one column along
  z, so a shape with fewer than about 128 cells per chain is as long as its roof logic, not
  its array (256 x 64: 119 rows for a 64-row array) [E]. Folding the delay band across the
  roof would fix it; not done.

## 7. As a weight tape: the candidates against the interface

What "sequential" buys: none of the dense digital cells needs a decoder per word any more, but
only the wave cell turns the fixed order into volume. A walking select (a one-hot ring) only
replaces the row decoder of a crossing array, which is not where the volume is.

### 7.1 Every candidate against every row

| | R1 today | torch ROM | wave ROM as built, one per lane | T1: wave ROM banks, interleaved | T2: wave store, a word along time (proposed) | barrel tape |
|---|---|---|---|---|---|---|
| sequential, rewind, advance, hold | yes: a counter drives the address; hold = keep the address | same | same | same, plus a phase counter | yes: a page counter (or a ring); hold = no launch, the latches keep the word | sequential by nature; rewind = wait for the token to leave; **no hold** (the token keeps walking) |
| 64 bits per lane per clock | yes | yes | only if the access fits the clock: 32 words per plane at 263 rt [E] | **yes**: each bank is read every K-th clock | **yes**: one wave = one word | 4 bits per cell per 4 rt: plenty, through a 16-level converter per bus |
| 2 bits per weight, one bit per flop | yes | yes | yes | yes | yes: the 64 capture latches are the registered outputs | no: 16 levels per cell, decoded at the store's edge |
| fixed, exact latency | 1 clock | 1 clock | 1 clock, which is then at least the access | K clocks, exact | 1 clock for 32-bit words (about 140 rt), 1 or 2 for 64-bit words (about 240 rt) [E] | fixed |
| must not set the period | sets it: 265 rt for 4096 x 32 [C] | as R1 | **sets it**: about 900 rt for 1024 words | does not, with K x 263 rt >= access (K = 4 for 1024-word banks) | does not for 32-bit words; tight for 64 | does not |
| depth 1,953-3,906 words per lane | yes | yes | yes, at 3,300 rt access for 4096 words [D] | 4 banks x 1024 | 448 words per stack of 7 planes x 64 groups; 9 stacks per lane | any |
| blocks³ per bit with periphery | 57 [U] | about 19-20 [E] | 9.85 (1024 words) [M], 9.28 (4096 words) [D] | the same banks | about 8.7 (64-bit words) to 9.5 (32-bit) [E] | about 4.5 [E] |
| diode toggles per token, 2 Mbit [E] | of the order of 0.1 G (thousands per read, not counted) | as R1 | as T1 | **17-20 G** (0.55-0.63M per read [D] x 31,250 reads) | about 1.0-1.3 G (every group of the page's plane fires); about 0.02 G with a launch gate per group | not counted |
| static, digital, palette | yes | yes | yes | yes | yes | static; analog bus; barrels are outside `VAN.BLK.1` |
| token embedding (random access, 16-64 kbit) | yes (today) | yes | yes: 1024 x 64 is the shape proven here | n/a | yes, with a group decoder instead of a ring | no |
| built here | (exists) | prototype, section 5 | yes, section 5 | the bank, yes; enable, mux and multi-cycle timing, no | no: the planes are the built ones, the roof is new | prototype, section 5 |

### 7.2 Two ways to make a tape from the proven planes

**T1, banks read in turn.** A lane is K wave ROMs; bank j holds the words w with w mod K = j
and is read every K-th clock, so it has K clocks for one read. K = 4 banks of 1024 x 64 in 4
planes cover 3,906 words at 263 rt (access about 906 rt [D], 4 clocks = 1,052 rt). What is
missing: a launch enable on the macro (today it launches on every fall of C, and two waves in
one plane collide on the bus), a K:1 output mux per bit (192 mux2 cells per lane at K = 4
[E]), and a declared multi-clock access in STA and in the clocked models. No new redstone.
Its cost is simulation: every read is a full wave of a 128-cell plane for one word, 17-20 G
diode toggles per token for 2 Mbit [E].

**T2, a word along time.** Turn the array round: a word is not one slot of all 64 groups but
the 64 slots of one group. Chains are 32 cells long (64 slots, 192 rt), a plane holds one
word per group, and a read launches one wave and captures all of it:

- the page (plane, group) is the address: the plane gate exists; the group is picked on the
  roof by gating each group's ladder top (a one-hot ring for a tape, a decoder for a ROM);
- the picked stream runs along an exit line to one end of the roof and then past 64 latches;
  a lock pulse travels with it, 3 rt per latch slower, so latch j opens in slot j. This is the
  latch of section 4.2, proven slot by slot in section 5, used 64 times in one wave;
- the launch line and the exit line flow the same way with the same delay per group, so the
  latency is the same for every group (the trick the launch and lock lines already use);
- nothing in the planes changes, and the address-to-time band of the built macro is not
  needed. Access = fixed part + 3 rt x word bits, whatever the depth: about 240 rt for 64-bit
  words, about 140 rt for 32-bit words (16 lanes of 32, which the interface allows) [E].

Estimated box of a stack, 7 planes x 64 groups: 198 x 18 x 70 for 448 words of 64 bits (8.7
blocks³ per bit) or 198 x 18 x 38 for 448 words of 32 bits (9.5) [E]. 2 Mbit is 72 or 144
stacks, about 18-20M blocks³, 1.0M blocks² of floor at 18 levels [E]. Toggles per token: about
1.0-1.3 G, because every group of the page's plane still fires and only one is captured [E
from D]. A gate that launches one group only would bring that to about 0.02 G, less than
today's ROM; inside the 3-column group pitch that gate is an open layout problem (a subtract
gate needs a full-strength level at its side, and a ladder gives a decaying one).

**Built since as section 12, in a simpler arrangement** (a word stays one slot of all groups; what
follows is the paper design). When this was written T2 was not built and not modelled. What it
reuses is proven here: the cell, the planes,
the ladders, the plane gate, the latch and its window. What is new: the group select on the
roof, the exit line, the 64-latch capture row and the merge of a lane's stacks. Layout notes
from the paper design, for whoever builds it [E]:

- Group gate: a subtract comparator behind each ladder top, its side fed at full strength
  (a repeater or dust straight from one), because the ladder top is as weak as 1.
- Capture row: pitch 4 columns per latch, so 64 latches need 256 columns (86 groups) and 32
  latches need 128. The data line gives 1 rt per latch, the lock line 4 rt per latch at y 2
  (dust, delay-2 repeater, dust, delay-2 repeater), so that the outputs leave under it.
- A 2 rt low pulse on a line that is normally high only survives repeaters
  of delay 1, or of delay 2 whose input is dust: a delay-3 or delay-4 repeater swallows it, and
  so does a delay-2 repeater fed directly by another repeater (that one's ticks run first)
  [S, `repeater.rs`]. The built lock line uses delay 1 with dust between.

**Packed codes** (5 trits per byte, 1.6 bits per weight) save 20 % of the bits and cost a
256-entry decoder per 5 weights at the outputs: about 7 decoders per 64-bit lane. At 1M
weights the decoders cost more than the bits saved [E]; not recommended before 2-3M weights.
The 40 % zero weights save events (a 0 sends nothing down the bus), not volume.

### 7.3 Moving the data instead of the select: the shift loop

**Built since** (`docs/ram_macro.md` section 8, for the key/value cache): 29.9 blocks³ per bit at
512 x 64 and 270,978 scheduled ticks per advance, against 10.13 and 18,041 per read for the tape
bank. The comparison below was made with estimates; its verdict stands.

A candidate from the RAM-macro work (`docs/ram_macro.md` section 8, at the time an
estimate by hand, not built): one chain per bit of the word, one stage per word, shifted one
place per clock. The stage is the library flop's master and slave repeaters, with the two lock
lines shared along the chain as rails. Its figures [E, theirs]: 16 blocks³ per bit in the
array, about 18 with turns, rails and head, 13 placed blocks per bit, access 10-15 rt at any
depth. As a weight tape it meets every row of section 2: sequential by nature, `rewind` by
making the loop as long as a token, `advance` by gating the rails, any width, 1 clock of
latency, and it does not set the period.

**Volume.** The wave cell is denser with static contents: 6.0 in the array against 16, and
with periphery 9.85 for the 1024 x 64 macro [D, generator geometry] or 8.7-9.5 for the T2 tape
[E] against 18. Half the box.

**Events.** Counted from their stage [E]: 2 lock repeaters per bit switch on and off every
clock (4 changes), the 2 data repeaters change when the next bit differs (1 change for random
bits), so 5 repeater changes per bit per clock, 6 at most. The rails add 2 dust blocks per
bit that change twice per clock (vanilla and the interpreted engine; redpiler folds dust into
its links). Every stored bit pays this on every clock, so the count per token is bits x clocks
per token, and it grows with the square of the store:

| per token [E] | 1.0 Mbit (0.5M weights, 1,953 clocks) | 2.0 Mbit (1M, 3,906 clocks) | 10.2 Mbit (5.09M, 19,922 clocks at 512 bits) |
|---|---|---|---|
| shift loop, one loop per lane | 9.8 G (5M per clock) | 39 G (10M per clock) | about 1,000 G (51M per clock) |
| shift loop in segments of 64 words, only the one under the head moves | 0.32 G | 0.64 G | 3.3 G |
| T1, wave ROM banks | 8.9 G | 17-20 G | about 95 G |
| T2, wave store, no group gate | 0.5-0.65 G | 1.0-1.3 G | 5-6.6 G |
| T2 with a launch gate per group | 0.01 G | 0.02 G | 0.1 G |

- MCHPRS. The datapath alone needs 3,906 x 263 rt per token at 2 Mbit, 18-68 s at the 15k-57k
  rt/s recorded for today's designs [C, `arch_review.md`]. The one-loop store adds 10M repeater
  changes per clock. The 1024 x 64 proof gives a rate: about 0.59 G changes in 242.5 s, 2.4M per
  second on redpiler when the world is stepped 1 rt at a time and the outputs are read every rt
  [M; an upper bound on the cost of a change]. At that rate the one-loop store is about 4 s per
  clock and 4.5 hours per token, T1 about 2 hours, T2 seconds [E from M].
  Either way the store, not the datapath, sets the simulation time, by one to two orders of
  magnitude, and it gets worse with the square of the size. T1 has the same problem at half
  the count; that is why section 9 does not recommend it either.
- Vanilla server. The clock is 26 s of game time at any size, so nobody waits for a token in
  real time; what matters is whether the game still does what MCHPRS says. Java Edition runs
  at most 65,536 scheduled ticks per game tick, and the wiki does not say what happens to the
  rest [W, Tick]. Every repeater change is a scheduled tick, and a rail edge reaches every bit
  of its phase at once: N bits on one rail phase are N scheduled ticks in one game tick. So a
  shift store may put at most 65,536 bits on one phase: 1 Mbit needs 16 or more rail phases,
  10 Mbit 156 or more, which means a clock that travels along the chains and a sign-off that
  counts ticks per game tick. MCHPRS has no such cap [S: no limit in its tick scheduler], so
  it would pass a store that the game may not run correctly. The same rule applies to the
  wave stores: the busiest tick of one 1024 x 64 read has 1,469 repeater changes (622 on
  average over the read) [D], so about 44 such waves in flight together reach the cap. T1 at
  2 Mbit (32 macros, all in flight) stays under it at about 47k; T1 at 10 Mbit does not. T2
  has one short wave per lane whatever the size of the store, a few hundred changes per tick
  per lane [E].
  A server that cannot finish a game tick in 50 ms slows down but stays correct [W, Tick];
  with 10M repeater and 8M dust changes around each clock edge at 2 Mbit, it would.

**Contents as block state.** The bits of a shift loop are the powered and locked states of
its repeaters. Three consequences:

- the schematic has to carry those states, and every tool that loads it (the exporter, the
  sign-off world, a paste into a server) has to keep them: a store pasted without states is
  empty;
- a wrong value never heals. A flipped data repeater is one wrong bit for good; a lost or
  doubled rail edge on one segment shifts that segment by a place against the others, which
  is every word of it wrong from then on. A world save keeps the damage; the repair is to
  paste the store again;
- the contents can be proven once at library build (turn the loop once and compare), but
  the layout no longer shows them, so no check of the built world against the netlist can
  confirm them afterwards. In the wired stores a bit is which blocks stand in the cell (a
  delay-4 repeater and a solid, or two delay-2 repeaters): a glitch gives one wrong word once,
  the next read is right, and the contents can be read off the schematic.

**A new primitive in the flow.** True for the shift loop, and equally true for T2: neither is
a `$mem_v2`. Both need a black-box cell with `rewind` and `advance` and a model for the
lockstep check whose word index moves every clock. Only option A (the ROM knob) needs no flow
work, and it is not a tape.

**Hybrids.** The two that were suggested are what T2 already is:

- *Shifting only the select along rows of wired bits* is the wave cell: the token that walks
  down a chain is the select, and the cells it passes are the wired bits. T2 uses every step
  of that walk (one launch reads a whole word along time), which is why it needs about 650
  toggles per 64-bit word [D] where the loop needs 5 per bit per clock for every bit it holds.
- *A small shifted window over static storage* is T2's capture row: 64 latches per lane that
  turn the stream of one group into a word. It is opened by a travelling lock pulse and not by
  a clock, because the slots are 3 rt apart and a clocked stage cannot shift that fast.
- Where the shift stage does fit in T2 is the page select: a one-hot ring per lane (64 groups
  + 7 planes + 9 stacks = 80 stages, about 400 changes per clock per lane against 1.25M for a
  shifted lane). `rewind` re-seeds the ring from a constant, so a glitch in it lasts one token
  at most. A binary page counter and decoder from today's library does the same with no new
  redstone.

**Verdict.** For weights, which are never written, the shift loop is twice the volume of the
wave store, costs 30 to 2,000 times the events of T2 at 2 Mbit (without and with the group
gate), and gives up static contents. Its one
advantage is access: a few rt at any depth, where T2 needs 140-240 rt. For a store that is
written at run time (the key/value cache it is being built for) it is the right device, and
no ROM can replace it there.

## 8. The box for 0.5M, 1M and 5M ternary weights

2 bits per weight. Wave ROM at the density of the 1024 x 64 macro (9.85 blocks³
per bit [M], 4 planes, 197 x 12 x 273 per macro); "7 planes" is the same footprint at 18 levels
[E]. R1 at 57 [U]. Barrel tape at 4.5 [E].

| weights | bits | R1 today | wave ROM, 4 planes | wave ROM, 7 planes [E] | barrel tape [E] |
|---|---|---|---|---|---|
| 0.5M | 1.0 Mbit | 57M | 9.9M | 8.5M | 4.5M |
| 1M | 2.0 Mbit | 114M | 20M | 17M | 9M |
| 5.09M (CraftGPT's count) | 10.2 Mbit | 580M | 100M | 87M | 46M |

As boxes of 1024 x 64 macros (198 x 273 footprint, 12 levels):

- 0.5M weights = 16 macros: 4 x 4 of them, 792 x 1,092 x 12.
- 1M weights = 32 macros: 8 x 4, 1,584 x 1,092 x 12. That is 1.73M blocks² at 12 levels,
  about the area of the TPU die (1.86M blocks², `tpu.md`), so the weights fit on one macro
  tier under the die. With today's ROM the same bits are 23M blocks² [C, `tpu.md`].
- 5.09M weights = 156 macros: five such tiers, 1,584 x 1,092 x 60 = 104M blocks³, a quarter of
  CraftGPT's whole box (439M). Stacking macro bodies in several tiers is not something the
  flow does today; this is a volume estimate.

## 9. Options and recommendation

*(As written before the decision. C was chosen, with 32-bit words, an output register and a read
enable; section 12 has what came of it.)*

This is a real trade-off, so the work stops here with options. The cell meets the target; how
to organise it for the weight stream is a choice between flow work and redstone work.

| | option | blocks³ per bit | what it needs | cost and risk |
|---|---|---|---|---|
| A | **Wave ROM as built**, opt-in drop-in for today's ROM (`macros.rom_wave`) | 9.85 at 1024 x 64 [M] | nothing more | slow and event-heavy as a random-access ROM: about 900 rt and 0.6M toggles per read at 1024 x 64. Fine for a ROM read rarely (the embedding), wrong for one read every clock |
| B | **T1 tape**: K banks of A per lane | as A | launch enable pin, output mux, multi-clock access in STA and the models | flow work only, but 17-20 G toggles per token at 2 Mbit [E]: the store would dominate simulation time |
| C | **T2 tape**: a word along time, same planes, new roof | about 8.7-9.5 [E] | group select, exit line, capture row, stack merge; a new macro kind with rewind and advance | redstone and generator work of about the size of this macro; one clock, no band, 15 times fewer events than B, 1,000 times fewer with a group launch gate |
| D | **Barrel tape** | about 4.5 [E] | barrels with items in the exporter and in `VANILLA_PALETTE`, a 16-level converter per bus, analog margins | block entities by the million, analog; a different kind of machine |
| E | **Shift loop** (RAM-macro work, section 7.3) | about 18 [E, theirs] | a new cell with its contents as block state, clock rails in phases, a model for the lockstep check | 39 G toggles per token at 2 Mbit in one loop per lane, growing with the square of the size; contents not static. Access of a few rt at any depth |

**Recommendation.** Keep A as it is: it proves the cell and it is the dense ROM for contents
that are read rarely. For the weight stream go to C, not B. B looks cheaper because it reuses
the macro, but it reads a 256-word wave to deliver one word, and that shows up as simulation
time on every token. C uses the same proven planes the way the fixed read order suggests. D
only if the palette rule is relaxed; it halves the volume again and is the only candidate
below 6. E is the device for memories that are written (the key/value cache); for weights it
is twice the volume of C and far more events, with contents that a glitch can change for good.

The decision that is the user's: C (a second macro, redstone work) or B (flow work, slow
simulation), and for C whether words are 64 bits (8 lanes, access close to the 263 rt clock)
or 32 bits (16 lanes, access about half a clock).

## 10. Not done, and known gaps

- Not run in the game. Everything is MCHPRS (interpreted engine and redpiler), as for every
  other macro of this repo. The behaviours the cell relies on are documented (section
  "Sources"), and none depends on the order of equal-priority ticks.
- T1 of section 7.2 (interleaved banks of the ROM) is not built. T2 is, as section 12.
- No flow run with the knob on: the macro is proven stand-alone (pins, protocol, every word),
  and the library hook is in place, but no design was placed and routed with it in this
  branch. Its body is 2 x planes + 4 levels thick instead of 4; whether the macro tier and
  the exporter accept that depth is untested.
- More than 7 planes per stack, and plane counts that are not a power of two.
- The roof floorplan for short chains; a thinner roof (3 levels instead of 4).
- Events per read come from the desk model [D], not from MCHPRS.

## 11. Commands

```
# prototypes and proofs (MCHPRS, both engines); the WAVE| and DENSE| lines are quoted above
cargo test --profile fast -- wave_ dense_ --nocapture
# the 64 kbit macro, every word, and the 256 x 64 shape
cargo test --profile fast -- wave_rom_ --ignored --nocapture
# the tape bank: small shapes, tier, floor sweep, the shape table; then the full banks
cargo test --profile fast -- bank_ --nocapture
cargo test --profile fast -- bank_default bank_latency1 --ignored --nocapture
# the routed tape designs (RTL, vectors and netlist first: examples/tape/run.sh tapesum | tape32)
agni-pnr flow --config farm/designs/tapesum.yaml --set macros.cache=DIR
agni-pnr flow --config farm/designs/tape32.yaml --set macros.cache=DIR [--set macros.tape_out=early]
```

A design opts in with `macros.rom_wave: 4` (1, 2 or 4 planes) in its `design.yaml`; unset, every
ROM is the classic one and nothing changes.

## 12. The tape bank as built

T2 of section 7.2 as a macro: `src/celllib/bank.rs`, proofs in `src/celllib/bank_tests.rs`.
Where this section and the estimates of sections 7 and 8 disagree, this section is right.

### 12.1 What it is

A wide-word synchronous ROM with a read enable: pins C, EN, A[], D[].

```
  first row    word <= EN ? image[A] : word     at every rise of C
  output row   D    <= word                     at every rise of C   (LATENCY 2)
  LATENCY 1:   D = word
```

The step counter is not in the macro. `examples/tape/agni_tape.v` is a pointer in ordinary cells,
one bank per lane (or several with a select mux), and the behavioural model of the bank. EN low is
a hold: no launch, no strobe, both rows keep their words. A rewind is the counter's business.

Shape: `planes` (1..7) x `stacks` (a power of two, at most 32) x `slots` (16 or 32 words per plane
of a stack). A bank of 7 x 2^k words is full. An address past the last word reads 0.

### 12.2 Layout

- **Stacks stand one behind the other along z**, not side by side: a word is all groups of one
  slot, as in the wave ROM, so the array is as wide as the word (3 blocks per bit) and the depth
  grows with the words. (Section 7.2 proposed a word along time in one group. This is the same wave
  with the roles of group and slot exchanged; it needs no group gate, no exit line across the
  groups and no 64-latch capture row, only the latch row that was already proven.)
- **Select strip** (8 columns west of the array): the launch line LT, the lock line LK, the stack
  address rails and the lock line LK2 of the output row lie one above the other in column 0, the
  plane lines in column 4. Each stack has a roof gate (the launch passes if no rail mismatches its
  number: a glass ladder is the wired OR) and one plane gate per plane.
- **One latency for all stacks.** All lines along z carry their repeaters on the same rows. The
  launch walks south to its stack and the word walks the rest of the way on exit lines over the
  roof, so launch plus exit is the same rt for every stack, and the lock pulse, which walks the
  whole way, needs no knowledge of the stack. The generator asserts it.
- **Output row** (LATENCY 2): a second latch row south of the first. Its lock pulse comes from its
  own edge detector on C's fall, not gated by EN, and walks past the stacks like everything else.
  That walk is why the inner path is short: the data and the pulse that takes it travel together.
- **Head**: the wave ROM's pulse generator, an EN gate, the rail and plane decoder rows, the delay
  band (3 rt per slot). The upper planes' decoder rows lie over the band's repeater chains.

### 12.3 Timing contract

All in rt after C's fall at the pin; 4 rt of guard on every edge except where noted.

| number | meaning | where it goes |
|---|---|---|
| `access`, `d_min` | D final, D's earliest change | STA, hold |
| `setup`, `hold`, `min_high` | A and EN around C's rise, clock high | STA, hold, high plan |
| `period_floor` | the word launched by one fall is at the output latch as that unlocks after the next fall | a register-to-register path in the raw period, x 1.10, in the CLOCK line; sign-off fails below it |
| `row1_ready`, `row1_min` | the first row's window | lockstep (its own sample window) and the settled period |
| `out_hold` | rt from the output row's close to the first row's earliest change | asserted >= 4 when the library is built |
| `tick_peak` | bound on scheduled ticks in one game tick, any contents | exported per shape (`CellLibrary::macro_tick_peak`) |

The first row may show a glitch of 1 rt inside its own opening window: a latch that unlocks can
still see the tail of the slot before. With LATENCY 2 nothing looks at it then (the output row is
closed, and was never seen to glitch in any run). With LATENCY 1 it is on D, inside the access time.

### 12.4 Measured numbers per shape

32-bit words unless noted, 7 planes, 32 slots, on the macro tier (`ROM_TIER_D` 8, riser repeaters
included). Boxes, windows and floors come from the built blocks (`bank_shapes`); the shapes marked
* were run word by word in MCHPRS (12.5). "early" is `macros.tape_out: early`.

| shape | bare body | bare, per bit | in a chip, per bit | D final | inner path raw, x 1.10 | row hold | ticks per game tick |
|---|---|---|---|---|---|---|---|
| **3,584 x 32** * (default) | 104 x 16 x 698 | **10.13** | **11.1** | 104 | 139, 153 | 38 | 1,759 |
| 3,584 x 32 early * | same | 10.13 | 11.1 | 65 | 178, 196 | 54 | 1,759 |
| 3,584 x 32, 16 slots | 104 x 16 x 761 | 11.04 | 12.1 | 122 | 90, 100 | 37 | 1,998 |
| 1,792 x 32 | 104 x 16 x 406 | 11.78 | 13.2 | 80 | 139, 153 | 38 | 1,203 |
| 1,792 x 32 early * | same | 11.78 | 13.2 | 47 | 172, 190 | 48 | 1,203 |
| 1,792 x 32, 16 slots, LATENCY 1 * | 104 x 16 x 431 | 12.51 | 14.0 | 173 | none | none | 1,239 |
| 7,168 x 32 | 111 x 16 x 1278 | 9.90 | 10.7 | 152 | 143, 158 | 42 | 2,859 |
| 3,584 x 64 | 200 x 16 x 698 | 9.74 | 10.7 | 136 | 139, 153 | 38 | 3,274 |
| 2,048 x 32, 4 planes | 104 x 14 x 680 | 15.11 | 16.7 | 103 | 138, 152 | 37 | 1,739 |

Setup 4, hold 15-18, clock high at least 26-29 rt for all of them.

**Which volume to use.** Three numbers can be quoted for the default bank:

- **10.13**, the bare body (104 x 16 x 698): compare cells and generators with it.
- 14.36, the body with its risers as a box from the pins down (104 x 22 x 720).
- **11.1**, what the bank adds to a chip: use this one in a chip's budget. The body lies under the
  logic tier. Of the 22 levels of the box above, the top 5 (y -4 to 0) are levels the chip has
  anyway: they carry its cells' supports and its wires, and are closed only over the two riser
  strips. The bank adds the levels from y -5 (one level of air) to -21: 17 levels x 104 x 720.
  A bank with nothing over it costs 14.4.

A die with two or more macros is also given at least twice their footprint by default
(`place.macro_pack` 0.5). A chip whose area is mostly weights has to raise that, or its budget
doubles.

**Against the estimates.** Volume: 9.4 expected with the head, 10.13 built. The array with its
select strip is 8.4; the head's 95 rows and the 27 rows of the last roof gate and the two latch rows
make the rest. Inner path: 221 expected, 139 built, because the output row's pulse and the word
travel together. D: about 45 expected, 104 built, for the same reason.

**Why D is late, and the early variant.** The output row is at the D pins, and the word already
crosses the long lines before it, inside the full period. What is late is the row's lock pulse: C
enters on the north face and the row is on the south face, 700 rows away. On the data's repeater
grid the pulse needs 48 rt for the stacks and 1 rt per bit across the row. The early variant takes
the pulse from C with one repeater instead of an edge detector, runs its line with a repeater every
16 rows (the longest run dust carries) and crosses the row with one repeater per four bits. That
moves 39 rt from D to the inner path at 3,584 words and 33 at 1,792; the volume does not change and
the hold of the row grows.

- The aim was D at or under 50 rt with an inner path at or under 200 raw. It holds at 1,792 words
  (47 and 172) and **not at 3,584** (65 and 178): about 42 of the 65 rt are the pulse on 700 rows of
  dust, so no fall-triggered pulse gets there. The default therefore stays `late`.
- For an engine that reads D in its own first stage `early` is still the better setting. With tpu16's
  figures (raw 221 rt, clock high 54) the time left after D is 63 rt with `late` and 102 rt with
  `early`, and the inner path (178) is below the raw period either way.
- D at the north face, beside C, was worked out and not built: the word would then cross the bank
  twice inside the period, about 240 rt raw at 3,584 words.
- Taking the output row's pulse from C's rise instead of its fall would give D 104 rt after the
  *rise* (50 after the fall at a clock high of 54) with an inner path of 139 + high. It needs outputs
  that launch on the rise in the STA and the hold plan; not built.

### 12.5 Proof

`bank::run` clocks the whole macro through its pins in MCHPRS: A and EN are applied exactly `setup`
before C's rise and replaced by their complement `hold` after it, C is high for `min_high`, and the
period is the **raw floor itself**, without the sign-off's margin. Both rows are read at every rt
and every bit may change only in its own two rt. The clocks (`proof_ops`): every address once in a
scrambled order, addresses past the last word included; then the tape as it is used: from word 0
over a stack border, a hold of 40 clocks with the address moving, on, a rewind and the same words
again; then the last plane border and the last word.

| run | engine | contents | clocks | wrong |
|---|---|---|---|---|
| 9 small shapes (1 to 7 planes, 1 to 4 stacks, both slot counts, both latencies, early) | redpiler | 7 each: random, ternary, ones, zeros, a lone 1, a lone 0, checkerboard | 97-448 each | 0 |
| the same 9 shapes | interpreted | the same 7 each | 97-448 each | 0 |
| 3 small shapes on the tier (late, early, LATENCY 1) | both | random | 256 each | 0 |
| **3,584 x 32** | redpiler | random; ternary | 4,288 each | 0 |
| **3,584 x 32** | interpreted | random | 4,288 | 0 |
| 3,584 x 32 early | redpiler | random | 4,288 | 0 |
| 1,792 x 32 early | redpiler | random | 2,240 | 0 |
| 1,792 x 32, LATENCY 1 | redpiler and interpreted | random | 2,176 each | 0 |

Where it breaks (`bank_floor_sweep`, `bank_default_floor`): the claimed floor carries 4 rt of guard. At
3,584 x 32 the reads are right down to 4 rt below it (135 rt) and wrong from 5 rt below (11 of 4,288
clocks at 134, 104 at 133). The small shapes fail from 5 or 6 rt below.

When a design is built, `bank::bank` repeats the proof on redpiler with the design's own words, at
the raw floor (both rows looked at when they must be final and just before they may change), and
remembers it in `macros.cache` by shape and contents.

### 12.6 In the flow

`synthesis.memories.tape: macro` (off by default). A netlist with an `agni_tape_bank` and the
setting off is an error that names it.

- **RTL**: `agni_tape` in `examples/tape/agni_tape.v`, pins `clk, rewind, advance, q`, parameters
  LANES, WIDTH, DEPTH, LATENCY, IMAGE and BANK_DEPTH (3584). It holds the pointer, the banks and,
  with several banks per lane, the select mux. `agni_tape_bank` is a black box under synthesis and
  the model of the macro in simulation.
- **Lowering** (`netlist/tape.rs`, `yosys_json::lower_tape`): one `$__AGNI_TAPE_{depth}x{bits}_L{n}_{hash}`
  per bank, with the words of the image file in INIT. The path is relative to the netlist; the
  file's hash goes into the run manifest's `inputs`. The image must have exactly the declared lines.
  Both forms Yosys gives the black box are taken: the plain cell, and the `$paramod...` module that
  `read_verilog -defer` derives (its parameters are then the module's). Leave `agni_tape` itself out
  of `blackbox` commands.
- **Shape**: 7 planes, the densest slot count whose floor x margin meets
  `signoff.period.period_rt`; `macros.tape_slots` forces it, `macros.tape_out` picks the row.
- **STA**: `macro_floor` is a path of the raw period and stands in the CLOCK line; a period given by
  hand below it x margin is `SIGN-OFF FAIL`. The every-pin run waits until the first rows are final.
- **Lockstep**: the first row is compared in its own window at speed, and with every pin in the
  every-pin run; the output row is the D pins. `--break-mem CELL:WORD:BIT` removes the block of a
  stored bit.
- **DRC**: dust on glass is allowed (`DRC.SUP.1`; the ladders), as in the game [W: Redstone Dust,
  placement]. LVS checks every block of the macro, so the contents too.
- `CellLibrary::macro_tick_peak` gives the bound of scheduled ticks per game tick of a bank.

**Routed designs** (gpl, full sign-off):

| design | row | seed | cells, banks | die | period (raw) | set by | clocks | most ticks in one game tick |
|---|---|---|---|---|---|---|---|---|
| `tapesum`: 2 lanes x 4 bits x 96 words in banks of 64 and 32, bank mux, checksum | late | 1, 2 | 128 + 4 | 272 x 272, 288 x 272 | **142, 142** (129) | the tape's inner path | 238 | 62 |
| `tape32`: one full default bank, 32-bit signature | late | 1, 2 | 202 + 1 | 224 x 752 | **178, 178** (161) | the design's own paths (tape 139) | 3,721 | 366, 367 |
| the same | early | 1 | 202 + 1 | 224 x 752 | **196** (178) | the tape's inner path | 3,721 | 361 |

All of them: 0 failed nets, 0 HARD, 0 router and 0 hold violations, 0 wrong state bits at speed, 0 of
all cycles different in the every-pin run (first rows included), 0 burnouts over every cycle, LVS PASS,
CHECK PASS. `tapesum` runs over its 96 words with a hold, a rewind and a second pass with gaps; `tape32`
over all 3,584 words with a hold of 12 clocks, a rewind and the first 100 words again. Logs:
`D:/agni-ops/dense-rom/runs/f_*.log`, and again bit for bit on the final merge, `g_*.log`.

**Engine check** (`diag.burn_compare`, the first macro of wave cells to go through it): redpiler and the
interpreted engine agree on every torch turn-off of the 200 cycles compared (18,635 on `tapesum`,
27,398 on `tape32`) and on the number of scheduled ticks of the whole run (812,225 and 84,010,177).

`tape32` sets `flow.large_nets: 200`: with 237 nets on a die 750 rows deep the small-design router, which
has no sink repair, leaves a net open. A single macro that would not fit the die even after its eight
growth steps now raises the die to its own size (`placer::effective_area`); before, this was an error.

Refusals and faults, on `tapesum` (logs in `D:/agni-ops/dense-rom/runs`):

| case | result |
|---|---|
| `synthesis.memories.tape: none` | error: "the banks of a weight tape need synthesis.memories.tape: macro" |
| 32 slots forced, period 141 rt (floor 129 raw) | `SIGN-OFF FAIL: ... 129 rt raw x margin 1.1 = 142 rt` |
| the block of a stored bit removed | both sign-off runs fail |
| the same, the word read at the last edge of the run, so that it never reaches D | all 436 pins and 16 ports agree, the first-row check fails: CHECK FAIL |

The last case is why the first row is compared by itself. The vector harness did not do that in its
every-pin run at first; the at-speed run did.

### 12.7 The box and the events for 0.5, 1 and 2 Mbit

Default banks, volume as a chip pays it (11.1 per bit of a full bank).

| store | banks (exact) | bare bodies, blocks³ | in a chip, blocks³ | floor, blocks² | bank reads per pass | scheduled ticks per pass | redpiler time per pass |
|---|---|---|---|---|---|---|---|
| 0.5 Mbit (0.26M ternary weights) | 5 (4.6) | 5.8M | **6.4M** | 0.37M | 16,384 | 0.30 G | 2.2 min |
| 1 Mbit (0.52M) | 10 (9.1) | 11.6M | **12.7M** | 0.75M | 32,768 | 0.59 G | 4.4 min |
| 2 Mbit (1.05M) | 19 (18.3) | 22.1M | **24.2M** | 1.42M | 65,536 | 1.18 G | 8.7 min |

- Events: one read of the default bank is **18,041 scheduled ticks** with ternary weights (19,387 with
  random bits), a clock without a read 897 (the address moving), counted on the interpreted engine
  (`bank_default_events`). A pass reads every word once. Section 7's estimate for this organisation
  was 1.0-1.3 G at 2 Mbit; the T1 tape would have cost 17-20 G and the shift loop 39 G.
- The most in one game tick is 406 per bank measured, 1,759 by the static bound. The game allows
  65,536 in the whole world: by the bound that is 37 banks read in the same clock, by the
  measurement 160. A chip with 16 lanes is at 6,500 (28,000 by the bound).
- Simulation: 8 ms per bank read on redpiler (the proof of a whole bank, 4,288 clocks, takes 23-34 s). The
  store of a 2 Mbit pass is some minutes of simulation on one core, which is more than section 7
  expected of T2 ("seconds").
- 2 Mbit as 16 lanes is one default bank per lane (1.84 Mbit) or a second, short bank behind each.
- With today's ROM (57 per bit) 2 Mbit is 120M blocks³.

### 12.8 Not done

- D at or under 50 rt with 3,584 words (12.4).
- A head shorter than 95 rows. It uses 4 of the body's 16 levels.
- Two or more bodies on top of each other under one die.
- The proof at library build is one bank after the other: a design with many distinct banks spends
  23-34 s per default bank the first time.
- Nothing here was run in the real game.

## Sources

- MCHPRS (github.com/MCHPR/MCHPRS, this repo's pinned fork at rev f5cd320): `redstone/repeater.rs`,
  `redstone/wire.rs`, `redstone/comparator.rs` for repeater ticks and priorities, dust power
  rules and comparator inputs [S].
- Minecraft Wiki (minecraft.wiki): Redstone Dust (placement on glass; "A non-conductive block
  cannot pass power downward" in Java Edition; a conductive block above the lower dust cuts a
  diagonal), Redstone Repeater, Redstone Comparator (container reading), Tick (scheduled tick
  priorities of repeaters) [W].
- CraftGPT by sammyuri (github.com/sammyuri/craftgpt, MIT): parameter count, bounding box and the
  emulator's weight format, as quoted in the task [U]. Its world was not downloaded.
- No game code was read or decompiled; nothing here was run in the game itself.
