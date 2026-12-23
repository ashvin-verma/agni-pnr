# MCHPRS capacity: how large a build this machine simulates, and how fast

2026-12-23. The question: is a language-model chip of 1M to 5M ternary
weights runnable in MCHPRS on this machine at all (docs/arch_review.md section 5.3, the risk
"MCHPRS capacity and speed at 10^8 blocks")?

**Answer.**

- **It loads, with optimised redpiler.** The memory is the world (10 KB per 16^3 chunk section,
  empty or not) plus the redpiler graph. Wire-level redpiler (every dust block a node, today's
  sign-off mode) needs 0.24 GB per million placed blocks at the compile's peak and ends near
  110M blocks on an empty 31 GB machine. Optimised redpiler needs 0.06 to 0.07 GB per million.
  A chip with a 5M-weight ROM bank at today's density is 11 GB.
- **Speed follows what switches, not what is placed.** A ROM that is not read costs nothing; a
  chip that is not clocked costs nothing. The LM chip runs at 56k rt/s optimised (6.3k
  wire-level): **0.4 s per token**. A bigger chip of the same kind, whose ROM bank reads only
  the addressed macros, stays near 0.5 s per token at any weight count.
- **The first hard walls are not the simulator's**: the schematic file (2.1G blocks of volume,
  32,767 blocks a side) and our exporter.

Marks: **[M]** measured here, **[E]** estimated from the measurements, **[S]** read in the
source of the MCHPRS fork (rev f5cd320), not run. The tables of section 2.1 to 2.4 were taken
before the torch turn-off log came in; section 2.6 repeats four of their rows with it.

## 1. What was measured

**Worlds.** Copies of two signed-off builds, side by side with 16 blocks between them, in one
MCHPRS world, each copy on its own levers:

| build | box | placed blocks | what it is |
|---|---|---|---|
| LM chip | 1521 x 57 x 1732 | 7,664,506 | `pico_lm` with its clock generator (docs/llm_chip.md section 6.1): 3.42M dust, 2.41M stone, 1.45M sandstone, 351k repeaters, 23k torches, 5.7k comparators. Levers `run`, `resetn` |
| ROM | 854 x 10 x 1083 | 1,174,130 | one 1024 x 64 ROM macro (mux 2, tier 8: the shape of the LM chip's first-layer ROMs, contents `examples/llm/lm_l1_0.hex`) from `agni-pnr rom-schem`: a lever on the clock and on each address pin, a lamp under each output. 17.9 placed blocks and 14.1 blocks^2 per bit |

**Tool.** `sim-world --tile NXxNZ` reads the schematic once and pastes it NX x NZ times into
one world (copy K = IX * NZ + IZ, ports `cK.name`, lever `*.name` = every copy): the same
`TestWorld` and redpiler as the sign-off harness. `--lap` times stretches of the run (port
reading excluded), and the process's memory (private commit and its peak) is printed after the
schematic, the world and the compile. `tools/capacity/lm_tile.sh` and `rom_tile.sh` drive it,
`table.py` turns the logs into the tables below.

**Stretches.**

- LM chip: nothing switched on for 100,000 rt | **all** copies run the demo (cycles 400 to 600)
  | the clocks of all copies but the last are switched off and **one** finishes the demo.
- ROM: idle | **read**: every copy gets a new pseudo-random address and a clock pulse every
  544 rt | **hold**: clock pulses, address held | **one**: only the last copy reads.

**Checks.** The last copy (highest coordinates, last nodes) is checked in every run. LM chip:
the free-run check of docs/llm_chip.md (`lm_free_check.py`): the clock's 2,990 edges, 334 ports
in 2,970 cycles against the RTL vectors, the text. ROM: the 64 outputs before every next edge
against the contents (`rom_bench.py check`), 600 reads (220 in the largest worlds).

**Two redpiler modes.**

- **wire-level**: `CompilerOptions::default()`, every dust block a node. Today's sign-off mode.
- **optimised**: `optimize: true` (`sim-world --optimize`). Dust is not a node: a link carries
  the distance, and the passes DedupLinks, ConstantFold, UnreachableOutput, ConstantCoalesce and
  Coalesce shrink the graph further. A port that is dust has no state to read; it is read at its
  lamp (both builds have a lamp under each output pad).

**The machine.** Ryzen 7 7700X (8 cores, 16 threads, 32 MB of L3), 31.1 GB RAM, Windows 11.
About ten other jobs ran during every measurement: 37% to 100% of the 16 logical CPUs busy, 4 to
13 GB of RAM free. The LM chip alone, wire-level, ran at 6.2k to 6.5k rt/s here and at 7,425 rt/s
on the idle machine (docs/llm_chip.md): **rates are 15% under an idle machine's and move by a
third between runs**. Compare rates inside a row; memory does not depend on load.

## 2. Results

All [M]. GB = the process's private commit: after the world is loaded, after the compile, and
the highest point of the run. "sections" are 16^3 chunk sections of the world. "tight": the
world has no margin around the build (`--tight`).

### 2.1 LM chip

| copies | placed blocks | world, blocks | sections | redpiler | nodes / links | load s | compile s | GB loaded | GB compiled | GB peak | rt/s all | rt/s one | ms per port read | check |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 7.7M | 1552 x 96 x 1760 | 64,020 | wire-level | 3.80M / 4.85M | 9.5 | 21.9 | 0.63 | 1.15 | 2.03 | 6.2k | 6.5k | 23 | PASS |
| 2 | 15.3M | 3072 x 64 x 1744 (tight) | 83,712 | wire-level | 7.60M / 9.70M | 8.7 | 39.7 | 0.82 | 1.86 | 3.63 | 2.5k | 5.7k | 47 | PASS |
| 1 | 7.7M | 1552 x 96 x 1760 | 64,020 | optimised | 270k / 363k | 11.4 | 7.2 | 0.63 | 0.69 | 0.76 | 55.9k | 57.6k | 4 | PASS |
| 1 | 7.7M | 1536 x 64 x 1744 (tight) | 41,856 | optimised | 270k / 363k | 9.7 | 7.1 | 0.41 | 0.47 | 0.55 | 53.1k | 56.8k | 4 | PASS |
| 2 | 15.3M | 3088 x 96 x 1760 | 127,380 | optimised | 540k / 726k | 9.9 | 20.0 | 1.25 | 1.36 | 1.52 | 30.7k | 79.6k | 4 | PASS |
| 4 | 30.7M | 3072 x 64 x 3488 (tight) | 167,424 | optimised | 1.08M / 1.45M | 10.2 | 29.7 | 1.64 | 1.87 | 2.18 | 9.8k | 59.4k | 11 | PASS |
| 6 | 46.0M | 4608 x 64 x 3488 (tight) | 251,136 | optimised | 1.62M / 2.18M | 12.0 | 34.5 | 2.46 | 2.79 | 3.38 | 5.1k | 49.2k | 16 | PASS |
| 8 | 61.3M | 6144 x 64 x 3488 (tight) | 334,848 | optimised | 2.16M / 2.90M | 14.6 | 52.4 | 3.28 | 3.73 | 4.36 | 3.4k | 57.5k | 18 | PASS |

Idle (no lever moved): 58M to 69M rt/s in every run: the engine has no events and skips ahead.

### 2.2 ROM

| copies | placed blocks | world, blocks | sections | redpiler | nodes / links | load s | compile s | GB loaded | GB compiled | GB peak | rt/s read | rt/s hold | rt/s one | check |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 1.2M | 880 x 48 x 1120 | 11,550 | wire-level | 573k / 982k | 0.5 | 2.5 | 0.11 | 0.20 | 0.36 | 47.0k | 19.5M | 57.0k | PASS |
| 4 | 4.7M | 1760 x 48 x 2208 | 45,540 | wire-level | 2.29M / 3.93M | 0.7 | 11.1 | 0.45 | 0.80 | 1.42 | 8.2k | 6.0M | 66.3k | PASS |
| 4, as one schematic file | 4.7M | 1760 x 48 x 2208 | 45,540 | wire-level | 2.29M / 3.93M | 2.2 | 11.6 | 0.45 | 0.80 | 1.42 | 12.5k | 6.3M | 70.5k | PASS |
| 8 | 9.4M | 3472 x 16 x 2192 (tight) | 29,729 | wire-level | 4.58M / 7.86M | 0.8 | 18.4 | 0.32 | 1.02 | 2.26 | 5.0k | 3.3M | 68.2k | PASS |
| 12 | 14.1M | 3472 x 16 x 3296 (tight) | 44,702 | wire-level | 6.87M / 11.79M | 1.1 | 30.8 | 0.48 | 1.32 | 2.90 | 2.2k | 1.9M | 52.7k | PASS |
| 1 | 1.2M | 880 x 48 x 1120 | 11,550 | optimised | 44k / 74k | 0.4 | 0.8 | 0.11 | 0.13 | 0.15 | 806k | 53.1M | 724k | PASS |
| 1 | 1.2M | 864 x 16 x 1088 (tight) | 3,672 | optimised | 44k / 74k | 0.4 | 0.7 | 0.04 | 0.05 | 0.07 | 697k | 32.7M | 576k | PASS |
| 1 | 1.2M | 864 x 16 x 1088 (tight) | 3,672 | optimised, io only | 43k / 73k | 0.5 | 0.7 | 0.04 | 0.05 | 0.07 | 869k | 44.1M | 906k | PASS |
| 4 | 4.7M | 1760 x 48 x 2208 | 45,540 | optimised | 175k / 296k | 0.6 | 2.8 | 0.45 | 0.50 | 0.57 | 93.9k | 27.0M | 789k | PASS |
| 16 | 18.8M | 3472 x 16 x 4384 (tight) | 59,458 | optimised | 700k / 1.19M | 1.2 | 10.6 | 0.63 | 0.81 | 1.11 | 17.1k | 7.3M | 475k | PASS |
| 16 | 18.8M | 3472 x 16 x 4384 (tight) | 59,458 | optimised, io only | 688k / 1.17M | 1.2 | 12.6 | 0.63 | 0.81 | 1.11 | 16.1k | 7.3M | 627k | PASS |
| 32 | 37.6M | 6944 x 16 x 4384 (tight) | 118,916 | optimised | 1.40M / 2.37M | 2.0 | 22.3 | 1.26 | 1.62 | 2.21 | 2.8k | 1.7M | 368k | PASS |
| 48 | 56.4M | 6944 x 16 x 6592 (tight) | 178,808 | optimised | 2.10M / 3.56M | 3.2 | 35.5 | 1.90 | 2.42 | 3.23 | 2.0k | 1.2M | 303k | PASS |
| 64 | 75.1M | 6944 x 16 x 8784 (tight) | 238,266 | optimised | 2.80M / 4.74M | 4.9 | 53.6 | 2.53 | 3.23 | 4.42 | 1.5k | 959k | 387k | PASS |

32 ROMs are 2.1M bits, the ROM of a chip with 1.05M ternary weights; 64 ROMs hold 2.1M
weights in 75M blocks. "As one schematic file":
the four copies tiled into one `.schem` by `tools/capacity/tile_schem.py` and loaded by the
standard loader, as a cross-check of `--tile`: same world, same memory, same reads.
`io_only` (redpiler keeps only levers and lamps in step with the world) changes nothing here.

### 2.3 Rate and activity

Host milliseconds per 544 rt clock **per copy** (544 / rate / copies), from the rows above:

| | copies in the world | every copy active | one copy active |
|---|---|---|---|
| LM chip, wire-level | 1 | 87 | 84 |
| | 2 | 107 | 96 |
| LM chip, optimised | 1 | 9.7 | 9.4 |
| | 2 | 8.9 | 6.8 |
| | 4 | 13.9 | 9.2 |
| | 6 | 17.7 | 11.1 |
| | 8 | 20.3 | 9.5 |
| ROM read, wire-level | 1 | 11.6 | 9.6 |
| | 4 | 16.5 and 10.9 | 8.2 and 7.7 |
| | 8 | 13.6 | 8.0 |
| | 12 | 20.6 | 10.3 |
| ROM read, optimised | 1 | 0.67 to 0.78 | 0.75 to 0.94 |
| | 4 | 1.45 | 0.69 |
| | 16 | 2.0 | 0.87 to 1.14 |
| | 32 | 6.0 | 1.5 |
| | 48 | 5.6 | 1.8 |
| | 64 | 5.8 | 1.4 |
| ROM, clock only, address held | 8 to 64 | 0.01 to 0.02 | |

1. **Idle costs nothing.** The one active copy runs about as fast among 63 idle ones as alone
   (the ROM: 0.7 to 1.8 ms per read; the LM chip: 7 to 11 ms per clock). Redpiler's tick only
   visits scheduled nodes.
2. **A clocked ROM whose address holds costs nothing** (10 to 20 microseconds per clock).
3. **Activity at the same time costs more than its sum**, most of all in optimised mode: the
   ROM's read goes from 0.7 ms alone to 6 ms each when 32, 48 or 64 read at once and levels off
   there; the LM chip goes from 9.4 to 20 ms each when 8 run at once. Wire-level starts
   slower and loses less (ROM 12 -> 14 to 21 ms, LM chip 87 -> 107 ms). This fits the node array
   leaving the cache [E]: a backend node is 64 bytes, so one optimised ROM is 2.8 MB and 32 are
   90 MB against 32 MB of L3, while one wire-level ROM is 37 MB to begin with. With many ROMs
   reading at once, optimised redpiler is two to four times as fast as wire-level, not twelve.

### 2.4 A third build: the stage-3 TPU chip

`tpu16` (master 75af6a1, `tpu16_maze_clocked.vanilla.schem`: 6,226,562 placed blocks, 19,357
cells), alone, harness margins (1408 x 96 x 1408, 46,464 sections). Only its `clk` lever was
toggled, at 376 rt, and `resetn` released: **no port was checked** (its outputs are dust without
lamps, which optimised redpiler cannot read). `tools/capacity/clk_tile.sh`.

| redpiler | nodes / links | compile s | GB loaded | GB compiled | GB peak | rt/s clocked |
|---|---|---|---|---|---|---|
| wire-level | 3.11M / 3.60M | 18.4 | 0.46 | 0.86 | 1.48 | 4.3k to 6.3k |
| optimised | 261k / 354k | 6.1 | 0.46 | 0.50 | 0.58 | 30k to 38k |

Per block it costs what the LM chip costs, within 10% (section 4): the figures are not one
chip's accident.

### 2.5 Correctness

Every LM chip and ROM run above passes its check on the last copy: the LM chip's free run port for port in all
2,970 cycles, in both modes and in every world size; the ROM's reads against its contents. The
optimised runs read the ports at their lamps, so they also show that optimised redpiler computes
what wire-level redpiler does at the ports of this chip.

### 2.6 With the torch turn-off log

`sim-world` now measures torch burnout on every tick of a wire-level run through redpiler's
turn-off log (docs/vanilla_compat.md section 3.3; fork rev f6a82d6). `--optimize` measures none:
its passes merge torches, so a turn-off would not belong to one torch. Four rows again [M], same
arguments, each check PASS:

| run | GB peak, before -> now | rt/s all or read, before -> now | rt/s one, before -> now | most turn-offs in 30 rt |
|---|---|---|---|---|
| LM chip, wire-level | 2.03 -> 2.05 | 6.2k -> 14.0k | 6.5k -> 12.0k | 7, no burnout |
| LM chip, optimised | 0.76 -> 0.76 | 55.9k -> 110.9k | 57.6k -> 109.2k | not measured |
| ROM, wire-level | 0.36 -> 0.36 | 47.0k -> 81.8k | 57.0k -> 76.7k | 1 |
| 4 ROMs, wire-level | 1.42 -> 1.42 | 8.2k -> 16.7k | 66.3k -> 81.9k | 1 |

- **The log costs no memory worth planning for**: 3 to 13 MB at the peak (under 1%).
- **The rates say nothing about the log's cost.** The optimised run, which has no log, doubled as
  well, most likely because the machine was much less busy (the two revisions were not run side by
  side). At 109k rt/s a token of the LM chip takes **0.21 s** optimised, and 1.9 s
  wire-level at 12.0k. The token times of section 6 are from the busy machine.
- **The LM chip here is `vanilla_e8`**, the package signed off over every cycle. The one of
  sections 2.1 to 2.4 (`vanilla`) has one repeater at 1 rt instead of 4, and its free run burns
  one torch (8 turn-offs, rt 977,117); its ports are right all the same, because MCHPRS does not
  burn torches out. A port check does not replace the burnout measurement.

## 3. Where the memory goes

**Reading the schematic** [M]. `mchprs_schematic::load_schematic` holds the NBT byte array, a
copy and a bit buffer at once: 534 MB at the peak for the LM chip's 150M cells = **3.6 bytes per
block of volume**, in 7 to 9 s. 130 MB (7 bits per cell for 70 block states) stay until the
paste is done.

**The world** [M] [S]. `TestWorld::new` allocates every chunk section of the box, and a
`ChunkSection` is a bit buffer (4 bits per block at first, 2 KB) plus
`changed_blocks: [i16; 4096]` (8 KB). `TestWorld` writes every block into `changed_blocks` and
nothing flushes them into the bit buffer, so a section costs the same full or empty:

| world | sections | MB | KB per section |
|---|---|---|---|
| LM chip, harness margins | 64,020 (36,171 hold a block) | 643 | 10.28 |
| LM chip, tight | 41,856 (36,001) | 421 | 10.30 |
| 4 LM chips, tight | 167,424 | 1,679 | 10.27 |
| ROM, harness margins | 11,550 (3,625) | 117 | 10.37 |
| 32 ROMs, tight (one section layer) | 118,916 | 1,294 | 11.14 |

**10.3 KB per section = 2.5 bytes per block of world volume** (MB and KB are 2^20 and 2^10
bytes throughout), of which 80% is `changed_blocks`.
The harness margins (8 to 16 blocks at the sides, 16 below, 16 to 32 above) cost the LM chip two
of its six section layers and the ROM two of three: `--tight` drops them (a block outside the
world reads as air, as the margin does).

**Redpiler, wire-level** [M]. One node per dust block and per component: 0.50 nodes per placed
block (LM chip 3.80M of 7.66M, ROM 573k of 1.17M).

| | nodes | after the compile | at the compile's peak |
|---|---|---|---|
| LM chip | 3,801,743 | +530 MB = 146 B per node | +1,439 MB = 397 B per node |
| ROM | 572,729 | +91 MB = 167 B per node | +249 MB = 456 B per node |
| 4 ROMs | 2,290,916 | +361 MB = 165 B per node | +992 MB = 454 B per node |
| 8 ROMs | 4,581,832 | +724 MB = 166 B per node | +1,986 MB = 455 B per node |
| 12 ROMs | 6,872,748 | +862 MB = 132 B per node | +2,478 MB = 378 B per node |
| 2 LM chips | 7,603,486 | +1,060 MB = 146 B per node | +2,879 MB = 397 B per node |

After the compile [S]: the backend's `Node` is 64 bytes (aligned to a cache line), plus the
node's block list, the position map and 4 bytes per link. The peak is the compile graph
(petgraph `StableGraph`, about 90 B per node and 44 B per link, and three position hash maps),
which lives until the backend is built: **the compile needs 2.7 times what the run needs**.

**Redpiler, optimised** [M]. The dust never becomes a node: LM chip 380k nodes identified, 270k
after Coalesce (14 times fewer than wire-level); ROM 75k, then 44k (13 times fewer).

| | nodes | after the compile | at the compile's peak |
|---|---|---|---|
| LM chip | 269,796 | +61 MB | +140 MB |
| 2 LM chips | 539,592 | +117 MB | +277 MB |
| 4 LM chips | 1,079,184 | +234 MB | +554 MB |
| 6 LM chips | 1,618,776 | +339 MB | +944 MB |
| 8 LM chips | 2,158,368 | +467 MB | +1,107 MB |
| ROM | 43,773 | +13 MB | +32 MB |
| 16 ROMs | 700,368 | +182 MB | +484 MB |
| 32 ROMs | 1,400,736 | +363 MB | +968 MB |
| 48 ROMs | 2,101,104 | +531 MB | +1,355 MB |
| 64 ROMs | 2,801,472 | +717 MB | +1,927 MB |

Both modes add up linearly with the copies. With optimised redpiler **the world is nine tenths
of the memory**, and what dominates it is an array of block changes that this harness never
uses.

**Compile time** [M]. LM chip, wire-level 21.9 s: IdentifyNodes 3.0 s, InputSearch 15.2 s
(follows the dust from every node), backend 2.1 s. Optimised 7.2 s: IdentifyNodes 2.8 s,
InputSearch 2.3 s, Coalesce 0.4 s. Linear in the copies: 0.66 to 0.84 s per ROM from 1 to 64
ROMs optimised, 2.3 to 2.8 s wire-level; 5.8 to 10 s per LM chip optimised, 20 to 22 s
wire-level.

**Reading ports** [M]. `flush` walks every node, so one sample of the ports costs 23 ms on the
wire-level LM chip and 4 ms optimised: 36% of the wire-level run's wall time at two samples per
cycle. Big worlds should sample less (`lm_tile.sh` with `SAMPLES=edge`).

## 4. Cost per million placed blocks

[M], from the tables of section 2.

| | LM chip | TPU chip | ROM |
|---|---|---|---|
| nodes wire-level / optimised, per placed block | 0.50 / 0.035 | 0.50 / 0.042 | 0.49 / 0.037 |
| world, harness margins | 84 MB | 75 MB | 100 MB |
| world, tight | 55 MB | | 34 MB (one section layer) |
| redpiler wire-level, run / compile peak | 69 / 188 MB | 66 / 167 MB | 61 to 77 / 176 to 211 MB |
| redpiler optimised, run / compile peak | 8 / 18 to 21 MB | 7 / 20 MB | 9 to 12 / 24 to 27 MB |
| **everything at the peak, tight world, wire-level** | **0.24 GB** | | **0.21 to 0.24 GB** |
| **everything at the peak, tight world, optimised** | **0.07 GB** | | **0.06 GB** |
| compile, wire-level | 2.6 to 2.9 s | 3.0 s | 2.0 to 2.4 s |
| compile, optimised | 0.75 to 1.3 s | 0.98 s | 0.56 to 0.71 s |
| schematic read | 3.6 B per block of volume at the peak; 1 s per 17M to 20M blocks of volume | | |

Speed is not a cost per block (section 2.3): per 544 rt clock, the LM chip costs 86 ms of host
time wire-level and 9.6 ms optimised (6.3k and 56k rt/s); a ROM macro that reads costs 8 to 17
ms wire-level and 0.7 to 6 ms optimised; everything that holds still costs nothing.

## 5. Limits

**In MCHPRS** [S]:

| limit | value | where | reached at |
|---|---|---|---|
| redpiler nodes | 2^27 = 134,217,728 | `ForwardLink::new`: `assert!(id.index() < (1 << 27))` (the node id has 27 bits of a `u32`) | wire-level: 270M placed blocks. Optimised: not in sight |
| schematic side | 32,767 blocks | `Width`, `Height`, `Length` are NBT shorts read as `i16` (our `write_schem_full` casts to `i16` too) | 37 ROM macros in a row |
| schematic volume | 2^31 - 1 bytes of `BlockData` | NBT byte array length is an `i32`; one byte per block up to 128 block states, two above | 2.1G blocks of volume: 14 LM chips. MCHPRS also computes the volume in `u32`, which wraps at 4.29G |
| inputs of one node | 255 of each kind | `compile_node` panics: "Exceeded the maximum number of default inputs" | optimised only (a dust node has few inputs); not hit by the ROM or the chip |
| block state id | 15 bits | `changed_blocks` is `i16` | no redstone block |
| world size | none | `TestWorld` takes any chunk count; coordinates are `i32` | memory |
| world height | none in `TestWorld` | | (vanilla: 384 blocks) |
| a chunk's sections | all of the box | `for_each_block_optimized` indexes `chunk.sections[y]` unchecked | a world cannot be lower where the build is lower (section 7) |
| plot of the MCHPRS server | 512 x 384 x 512 | `PLOT_SCALE = 5`, `PLOT_SECTIONS = 24`, compile-time | the LM chip does not fit a stock plot; the harness does not use plots |

**On this machine** [E], from section 4:

| | per million placed blocks, at the peak | all 31 GB free | largest world run here |
|---|---|---|---|
| wire-level | 0.21 to 0.24 GB | about 110M blocks | 15.3M blocks (2 LM chips), 3.6 GB [M] |
| optimised, tight world | 0.06 to 0.07 GB | about 400M blocks | 75.1M blocks (64 ROMs), 4.4 GB; 61.3M (8 LM chips), 4.4 GB [M] |

No run ran out of memory, and none was meant to: every run carried `--mem-limit-gb` (it stops
itself above its declared peak) and none tripped it. Each peak was predicted from the smaller
runs before it was queued: none came out more than 3% above its prediction (and one 17% below). The world sizes stop where they do because the machine is shared: 8 to 13 GB were
free, and the job queue starts a job only when its peak plus 1.5 GB is free beyond what the
jobs just started have reserved, which was about 4 GB. **10^8 blocks in one world was not run**
(6 GB at the peak, optimised); memory, compile time and the cost of idle copies are linear from
1 to 64 copies, so the figure for it is an extrapolation of a straight line.

## 6. Chips of 0.25M, 1M and 5M ternary weights

[E], `tools/capacity/model.py`. The chip is the LM chip's logic plus a bank of 1024 x 64 ROM
macros at 2 bits per weight. Three ROM densities: the bare macro as measured (18 placed blocks
per bit; 57 blocks of volume per bit for its 4 layers), 36 per bit (the upper figure for a ROM
with its routing in a chip), and the target of 10 per bit. Wire-level nodes follow the placed
blocks; the optimised graph follows the bits. The world is counted two ways: the ROM bank one
section layer per layer of macros and the logic four ("stacked": what a bank stacked to the
die's height costs, 5 macros of 10 blocks in 57), and "in a box": a flat bank beside the
57-block-high die, where `TestWorld` allocates four layers over all of it.

| weights | ROM density | macros | placed blocks | wire-level nodes | wire-level, GB at the peak | optimised, GB at the peak | optimised, flat bank in a box |
|---|---|---|---|---|---|---|---|
| 0.25M | bare macro (18/bit) | 8 | 17M | 8.2M | 4.0 | 1.1 | 1.9 |
| 0.25M | in a chip (36/bit) | 8 | 26M | 12.6M | 6.1 | 1.4 | 3.0 |
| 0.25M | target (10/bit) | 8 | 13M | 6.2M | 3.0 | 0.9 | 1.4 |
| 1M | bare macro (18/bit) | 31 | 43M | 21.3M | 10.4 | 2.6 | 5.9 |
| 1M | in a chip (36/bit) | 31 | 80M | 38.9M | 19.1 | 3.9 | 10.4 |
| 1M | target (10/bit) | 31 | 28M | 13.6M | 6.6 | 2.1 | 3.9 |
| 5M | bare macro (18/bit) | 153 | 187M | 91.2M | 44.8 | 11.1 | 27.4 |
| 5M | in a chip (36/bit) | 153 | 368M | 179.4M (over 2^27) | 88.2 | 17.2 | 50.0 |
| 5M | target (10/bit) | 153 | 108M | 52.6M | 25.8 | 8.4 | 17.6 |

**Do they load on 31 GB?**

- **0.25M and 1M weights: yes, in both modes**, at every density (1M wire-level at 36 per bit
  needs 19 GB: a machine with little else running).
- **5M weights: only with optimised redpiler**, 8 to 17 GB with a stacked bank. Wire-level needs
  45 GB at today's density (and passes the node limit at 36 per bit); at 10 per bit it needs
  26 GB, which an empty machine has and this one, shared, does not.
- A flat bank beside the die is the expensive shape: 27 GB at 5M weights, and as one schematic
  8G blocks of volume, past the file format (2.1G). The bank has to be stacked in y, or the chip
  loaded as several schematics (section 7).

**How long is one token?** Token time is `clocks x (logic + the ROMs that read)`:

| weights | macros | clocks | token, optimised | token, wire-level |
|---|---|---|---|---|
| 0.25M, tables, gated bank | 8 | 42 | 0.5 s | 4.4 s |
| 0.25M, tables, every macro reads | 8 | 42 | 2.3 s | 9.1 s |
| 0.25M, dense, 64 MAC per clock | 8 | 3,906 | 50.0 s | 7 min |
| 1M, tables, gated bank | 31 | 42 | 0.5 s | 4.4 s |
| 1M, tables, every macro reads | 31 | 42 | 8.1 s | 25.4 s |
| 1M, dense, 64 MAC per clock | 31 | 15,625 | 3 min | 27 min |
| 5M, tables, gated bank | 153 | 42 | 0.5 s | 4.4 s |
| 5M, tables, every macro reads | 153 | 42 | 38.9 s | 2 min |
| 5M, dense, 64 MAC per clock | 153 | 78,125 | 17 min | 2.3 h |

- "tables, gated bank" is the LM chip's engine with bigger tables: 42 clocks, two macros (128
  bits) read per clock, the others hold their address. **The weight count does not matter.**
  The LM chip itself, measured: **0.40 s per token optimised, 3.6 s wire-level** (3.1 s on an
  idle machine).
- "every macro reads": the same chip with the address on every macro of the bank, at the 6 ms
  per macro where 32 to 64 macros reading at once level off (17 ms wire-level).
- "dense": every weight used once per token on today's 64 MAC per clock. A wider datapath
  shortens the clock count and widens the active set by the same factor, so it does not change
  the estimate much, and section 2.3 says it will be worse per event once it leaves the cache.

So the design rule for the weight store is the one docs/arch_review.md asks for: **count events
per clock, not blocks per bit**. A bank must not see the address on macros it does not read.

In a vanilla world at 20 TPS the LM chip's token is 38 minutes (docs/llm_chip.md); optimised
MCHPRS is 5,600 times faster than that.

## 7. Cheap changes that move the limit

1. **Optimised redpiler for whole-chip runs** (`sim-world --optimize`). 14 times
   fewer nodes, 9 times the speed, a third of the compile time, and the LM chip's free run passes
   port for port [M]. It is not today's sign-off mode: ports must be lamps, repeaters or
   torches, since dust has no state, and torch burnout is not measured (section 2.6).
2. **A tight world** (`--tight`). LM chip 643 -> 421 MB, ROM 117 -> 37 MB [M].
3. **Several schematics into one world** instead of one file. `--tile` does it for copies of one
   file; a list of (file, offset) is the same code [E]. It removes the 32,767-block and
   2.1G-volume limits of the file and most of the 3.6 bytes per block of volume the loader
   needs.
4. **Fewer port reads**: one read walks every node.
5. **In the chip, not the harness**: stack the ROM bank to the die's height and gate its
   address (section 6).
6. **Tried, does not work without a fork change: a world that is lower where the build is
   lower.** `Chunk.sections` is public, and a block above a chunk's sections reads as air, so the
   harness can give each chunk only the sections it needs. Redpiler then panics in
   `for_each_block_optimized`, which indexes `chunk.sections[y]` for every section of the
   bounds [M]:
   `mchprs_world lib.rs:337:26: index out of bounds: the len is 2 but the index is 2`.
   Two `.get(y)` in the fork would allow it; it would make a flat bank beside a high die cost
   one section layer instead of four (27 -> 11 GB at 5M weights [E]).
7. **Not done, in the fork**: a `ChunkSection` that allocates `changed_blocks` only when a
   client is connected would cut the world to a fifth [E]. It is a change to MCHPRS' storage.

The exporter is outside this study, but it will be the first to run out [S]: `write_schem_full`
holds a `HashMap<Pos3, String>` of every block and a `u32` per block of volume
(docs/arch_review.md, "layout store and exporter for 10^8 blocks").

## 8. Reproduce

```
cargo build --release
B=target/release/agni-pnr
# one job at a time through tmp/heavy.sh, HEAVY_PEAK_GB and --mem-limit-gb from the tables
BIN=$B bash tools/capacity/lm_tile.sh 1 1 OUT/lm1                     # wire-level
BIN=$B SAMPLES=edge bash tools/capacity/lm_tile.sh 2 2 OUT/lm4ot --optimize --tight
BIN=$B bash tools/capacity/rom_make.sh 1024 64 examples/llm/lm_l1_0.hex OUT/rom
R="OUT/rom/rom.schem examples/llm/lm_l1_0.hex 1024"
BIN=$B READ=200 HOLD=200 ONE=200 bash tools/capacity/rom_tile.sh $R 4 4 OUT/rom16ot --optimize --tight
BIN=$B bash tools/capacity/rom_file.sh $R 2 2 OUT/rom4f      # tiled into one file first
python tools/capacity/table.py --lm LOG...     python tools/capacity/table.py --rom LOG...
python tools/capacity/model.py
bash tools/capacity/smoke.sh OUT/smoke         # the flags on a three-block line, seconds
cargo test --release sim_world                 # the same as unit tests
```

`--mem-limit-gb G` stops a run (exit 3) as soon as the process has more than G GB allocated.
Logs of the runs in this document: `D:/agni-ops/capacity/logs`, of section 2.6
`D:/agni-ops/capacity/merged`.

## 9. Open

- Sign-off policy: whole-chip runs on optimised redpiler with port-level checks, as
  docs/arch_review.md recommends, are what makes 10^8 blocks cheap. Nothing here compares the
  two modes inside the chip, only at its ports.
- 10^8 blocks in one world: not run; the largest are 75M (64 ROMs) and 61M (8 LM chips).
- The rates were taken on a busy machine. The idle-machine figures are higher by 15% or more;
  the cache effect of section 2.3 was not separated from the other jobs' use of the same cache.
- No world here is one large chip: the copies do not talk to each other. A real chip's long
  wires and wide buses are in the LM chip's numbers only as far as that chip has them.
