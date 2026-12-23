# MCHPRS capacity: how large a build this machine simulates, and how fast

Branch `capacity` (2026-12-23). The question: is a language-model chip of 1M to 5M ternary
weights runnable in MCHPRS on this machine at all (docs/arch_review.md section 5.3, the risk
"MCHPRS capacity and speed at 10^8 blocks")?

STATUS: draft. Worlds of one chip and one ROM are measured; the larger worlds (section 2) are
queued behind other jobs and their rows are marked pending.

Marks: **[M]** measured here, **[E]** estimated from the measurements, **[S]** read in the
source of the MCHPRS fork (rev f5cd320), not run.

## 1. What was measured

**Worlds.** Copies of two signed-off builds, side by side with 16 blocks between them, in one
MCHPRS world, each copy on its own levers:

| build | box | placed blocks | what it is |
|---|---|---|---|
| LM chip | 1521 x 57 x 1732 | 7,664,506 | `pico_lm` with its clock generator (docs/llm_chip.md section 6.1): 3.42M dust, 2.41M stone, 1.45M sandstone, 351k repeaters, 23k torches, 5.7k comparators. Levers `run`, `resetn` |
| ROM | 854 x 10 x 1083 | 1,174,130 | one 1024 x 64 ROM macro (mux 2, tier 8: the shape of the LM chip's first-layer ROMs, contents `examples/llm/lm_l1_0.hex`), a lever on the clock and on each address pin, a lamp under each output. 17.9 placed blocks and 14.1 blocks^2 per bit |

**Tool.** `sim-world --tile NXxNZ` reads the schematic once and pastes it NX x NZ times into
one world (copy K = IX * NZ + IZ, ports `cK.name`, lever `*.name` = every copy), the same
`TestWorld` and redpiler the sign-off harness uses. `--lap` times stretches of the run (port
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
against the contents (`rom_bench.py check`).

**Two redpiler modes.**

- **wire-level**: `CompilerOptions::default()`, every dust block a node. Today's sign-off mode.
- **optimised**: `optimize: true` (`sim-world --optimize`). Dust is not a node: a link carries
  the distance, and the passes DedupLinks, ConstantFold, UnreachableOutput, ConstantCoalesce and
  Coalesce shrink the graph further. A port that is dust has no state to read; it is read at its
  lamp (both builds have a lamp under each output pad).

**The machine.** Ryzen 7 7700X (8 cores, 16 threads), 31.1 GB RAM, Windows 11. About ten other
jobs ran during every measurement: all 16 logical CPUs busy, 4 to 9 GB of RAM free. The LM chip
alone ran at 6.2k to 6.5k rt/s here and at 7,425 rt/s on the idle machine (docs/llm_chip.md), so
**the rates below are about 15% under an idle machine's**. Memory numbers do not depend on load.

## 2. Results

All [M]. GB = the process's private commit: after the world is loaded, after the compile, and
the highest point of the run. "sections" are 16^3 chunk sections of the world.

### 2.1 LM chip

| copies | placed blocks | world, blocks | sections | redpiler | nodes / links | load s | compile s | GB loaded | GB compiled | GB peak | rt/s all | rt/s one | ms per port read | check |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 7.7M | 1552 x 96 x 1760 | 64,020 | wire-level | 3.80M / 4.85M | 9.5 | 21.9 | 0.63 | 1.15 | 2.03 | 6.2k | 6.5k | 23 | PASS |
| 1 | 7.7M | 1552 x 96 x 1760 | 64,020 | optimised | 270k / 363k | 11.4 | 7.2 | 0.63 | 0.69 | 0.76 | 55.9k | 57.6k | 4 | PASS |
| 1 | 7.7M | 1536 x 64 x 1744 (tight) | 41,856 | optimised | 270k / 363k | 9.7 | 7.1 | 0.41 | 0.47 | 0.55 | 53.1k | 56.8k | 4 | PASS |
| 2, 4, more | pending | | | | | | | | | | | | | |

Idle (no lever moved): 58M to 62M rt/s in every run: the engine has no events and skips ahead.

### 2.2 ROM

| copies | placed blocks | world, blocks | sections | redpiler | nodes / links | load s | compile s | GB loaded | GB compiled | GB peak | rt/s read | rt/s hold | rt/s one | check |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 1.2M | 880 x 48 x 1120 | 11,550 | wire-level | 573k / 982k | 0.6 | 2.7 | 0.11 | 0.20 | 0.36 | 56.6k | 19M | 56.5k | PASS |
| 1 | 1.2M | 880 x 48 x 1120 | 11,550 | optimised | 44k / 74k | 0.5 | 0.9 | 0.11 | 0.13 | 0.15 | 688k | 46M | 575k | PASS |
| 4 to 32 | pending | | | | | | | | | | | | | |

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
| LM chip, harness margins | 64,020 (36,171 hold a block) | 643 | 10.04 |
| LM chip, `--tight` | 41,856 (36,001) | 421 | 10.06 |
| ROM, harness margins | 11,550 (3,625) | 117 | 10.1 |

**10.05 KB per section = 2.45 bytes per block of world volume**, of which 80% is
`changed_blocks`. The harness margins (8 to 16 blocks at the sides, 16 below, 16 to 32 above)
cost the LM chip two of its six section layers: `--tight` drops them (a block outside the world
reads as air, as the margin does).

**Redpiler, wire-level** [M]. One node per dust block and per component: 0.50 nodes per placed
block (LM chip 3.80M of 7.66M, ROM 573k of 1.17M).

| | nodes | after the compile | at the compile's peak |
|---|---|---|---|
| LM chip | 3,801,743 | +530 MB = 139 B per node | +1,439 MB = 379 B per node |
| ROM | 572,729 | +90 MB = 157 B per node | +248 MB = 433 B per node |

After the compile [S]: the backend's `Node` is 64 bytes (aligned to a cache line), plus the
node's block list, the position map and 4 bytes per link. The peak is the compile graph
(petgraph `StableGraph`, about 90 B per node and 44 B per link, and three position hash maps),
which lives until the backend is built: **the compile needs 2.7 times what the run needs**.

**Redpiler, optimised** [M]. The dust never becomes a node: LM chip 380k nodes identified, 270k
after Coalesce (14 times fewer than wire-level); ROM 75k, then 44k.

| | nodes | after the compile | at the compile's peak |
|---|---|---|---|
| LM chip | 269,796 | +61 MB | +140 MB |
| ROM | 43,773 | +13 MB | +32 MB |

So with optimised redpiler **the world is nine tenths of the memory**, and what dominates it is
an array of block changes that this harness never uses.

**Compile time** [M]. LM chip, wire-level 21.9 s: IdentifyNodes 3.0 s (every cell of the box),
InputSearch 15.2 s (follows the dust from every node), backend 2.1 s. Optimised 7.2 s:
IdentifyNodes 2.8 s, InputSearch 2.3 s, Coalesce 0.4 s.

**Reading ports** [M]. `flush` walks every node, so one sample of the ports costs 23 ms on the
wire-level LM chip and 4 ms optimised: 36% of the wire-level run's wall time at two samples per
cycle. Big worlds should sample less (`lm_tile.sh` with `SAMPLES=edge`).

## 4. Cost per million placed blocks

From the one-copy runs [M]; the multi-copy rows will show whether they add up.

| | LM chip (logic) | ROM |
|---|---|---|
| world, harness margins | 84 MB | 100 MB |
| world, tight | 55 MB | 31 MB (one section layer) |
| redpiler wire-level, run / compile peak | 69 / 188 MB | 77 / 211 MB |
| redpiler optimised, run / compile peak | 8 / 18 MB | 11 / 27 MB |
| compile, wire-level | 2.9 s | 2.3 s |
| compile, optimised | 0.94 s | 0.77 s |
| schematic read | 3.6 B per block of volume at the peak; 1 s per 17M to 20M blocks of volume | |

Speed is not a cost per block: the engine is event-driven, so only what switches costs time.

| | host time per 544 rt clock | |
|---|---|---|
| | wire-level | optimised |
| the LM chip running (its 4 ROMs included) | 86 ms (6.3k rt/s) | 9.6 ms (56.5k rt/s) |
| one 1024 x 64 ROM reading a new word | 9.6 ms | 0.79 ms |
| one ROM clocked with its address held | under 0.1 ms | under 0.1 ms |
| anything with no lever moving | 0 | 0 |

Optimised redpiler runs the LM chip **9 times faster** than wire-level and the ROM 12 times.

## 5. Limits

**In MCHPRS** [S]:

| limit | value | where | reached at |
|---|---|---|---|
| redpiler nodes | 2^27 = 134,217,728 | `ForwardLink::new`: `assert!(id.index() < (1 << 27))` (node id in 27 bits of a `u32`) | wire-level: 270M placed blocks. Optimised: not in sight |
| schematic side | 32,767 blocks | `Width`, `Height`, `Length` are NBT shorts read as `i16` (our `write_schem_full` casts to `i16` too) | 38 ROM macros in a row |
| schematic volume | 2^31 - 1 bytes of `BlockData` | NBT byte array length is an `i32`; one byte per block up to 128 block states, two above | 2.1G blocks of volume: 14 LM chips. MCHPRS computes the volume in `u32` and wraps at 4.29G |
| inputs of one node | 255 of each kind | `compile_node`: panics "Exceeded the maximum number of default inputs" | optimised only (a dust node has few inputs); not hit by the ROM or the chip |
| block state id | 15 bits | `changed_blocks` is `i16` | no redstone block |
| world size | none | `TestWorld` takes any chunk count; coordinates are `i32` | memory |
| world height | none in `TestWorld` | | (vanilla: 384) |
| plot of the MCHPRS server | 512 x 384 x 512 | `PLOT_SCALE = 5`, `PLOT_SECTIONS = 24`, compile-time | the LM chip does not fit a stock plot; the harness does not use plots |

**On this machine** [E], from section 4: see section 6. Wire-level redpiler ends near 80M to
100M placed blocks on an empty 31 GB machine (the compile's peak, 0.2 to 0.3 GB per million
blocks with the world); optimised redpiler is limited by the world, 31 to 55 MB per million
blocks when the box is tight.

## 6. Chips of 0.25M, 1M and 5M ternary weights

[E], `tools/capacity/model.py`. The chip is the LM chip's logic plus a bank of 1024 x 64 ROM
macros at 2 bits per weight. Three ROM densities: the bare macro as measured (18 placed blocks
per bit), 36 per bit (the upper figure for a ROM with its routing in a chip), and the target of
10 per bit. Wire-level nodes follow the placed blocks; the optimised graph follows the bits. The
world is counted with the ROM bank one section layer high and the logic four ("in a box": all of
it four layers high, what `TestWorld` allocates when the bank lies beside a 57-block-high die).

| weights | ROM density | macros | placed blocks | wire-level nodes | wire-level RAM, peak | optimised RAM, peak | the same in a box |
|---|---|---|---|---|---|---|---|
| 0.25M | bare macro (18/bit) | 8 | 17M | 8.2M | 3.9 GB | 1.0 GB | 1.9 GB |
| 0.25M | in a chip (36/bit) | 8 | 26M | 12.6M | 6.1 GB | 1.3 GB | 3.0 GB |
| 0.25M | target (10/bit) | 8 | 13M | 6.2M | 3.0 GB | 0.9 GB | 1.4 GB |
| 1M | bare macro (18/bit) | 31 | 43M | 21.3M | 10.3 GB | 2.6 GB | 5.9 GB |
| 1M | in a chip (36/bit) | 31 | 80M | 38.9M | 18.8 GB | 3.7 GB | 10.3 GB |
| 1M | target (10/bit) | 31 | 28M | 13.6M | 6.5 GB | 2.1 GB | 3.9 GB |
| 5M | bare macro (18/bit) | 153 | 187M | 91.2M | 44.2 GB | 10.8 GB | 27.1 GB |
| 5M | in a chip (36/bit) | 153 | 368M | 179.4M (over 2^27) | 87.0 GB | 16.3 GB | 49.2 GB |
| 5M | target (10/bit) | 153 | 108M | 52.6M | 25.5 GB | 8.3 GB | 17.5 GB |

**Do they load on 31 GB?**

- **0.25M and 1M weights: yes, in both modes**, at every density (1M wire-level at 36 per bit
  needs 19 GB: a machine with little else running).
- **5M weights: only with optimised redpiler**: 8 to 16 GB, if the world gives the ROM bank one
  section layer. Wire-level needs 44 GB at today's density (and passes the node limit at 36 per
  bit); at 10 per bit it needs 26 GB, which an empty machine has and this one, shared, does not.
- A 5M chip stored as one schematic with a flat ROM bank beside a 57-high die is 8G blocks of
  volume: past the file format (2.1G) and the loader. It has to be stacked in y or loaded as
  several schematics (section 7).

**How long is one token?** Token time is `clocks x (logic + ROMs that read)`, and a ROM that is
not being read costs nothing, so it follows the work per token, not the weight count:

| chip | clocks per token | optimised | wire-level |
|---|---|---|---|
| the LM chip today (65,536 weights) [M] | 42 | **0.40 s** | 3.6 s (3.1 s on an idle machine) |
| the same engine, bigger tables: any weight count, 2 macros read per clock, the rest hold [E] | 42 | 0.5 s | 4.4 s |
| the same, no address gating: all 153 macros of a 5M bank read every clock [E] | 42 | 5.5 s | 66 s |
| dense, every weight once per token at 64 MAC per clock: 0.25M / 1M / 5M [E] | 3.9k / 15.6k / 78k | 44 s / 3 min / 15 min | 7 min / 27 min / 2.3 h |

In a vanilla world at 20 TPS the LM chip's token is 38 minutes (docs/llm_chip.md); MCHPRS
optimised is 5,700 times faster than that.

## 7. Cheap changes that move the limit

1. **Optimised redpiler for whole-chip runs** (`sim-world --optimize`, in this branch). 14 times
   fewer nodes, 9 times the speed, a third of the compile time, and the LM chip's free run passes
   port for port in all 2,970 cycles [M]. It is not today's sign-off mode: ports must be lamps,
   repeaters or torches, since dust has no state.
2. **A tight world** (`--tight`, in this branch): no margin. LM chip 643 -> 421 MB [M].
3. **Per-chunk height** (`--trim`, in this branch, pending its first run): the harness gives
   every chunk only the sections up to its highest block. `Chunk.sections` is public and a block
   above a chunk's sections reads as air. This is what lets a low ROM bank lie beside a high die
   without paying four section layers for it: 27 GB -> 11 GB for the 5M chip [E].
4. **Several schematics into one world** instead of one file: `--tile` does it for copies of one
   file; a list of (file, offset) is the same code. It removes the 32,767-block and 2.1G-volume
   limits of the file and the 3.6 bytes per block of volume the loader needs.
5. **Fewer port reads**: one read walks every node.
6. Not done, in the fork: a `ChunkSection` that allocates `changed_blocks` only when a client is
   connected would cut the world to a fifth. Small, but it is a change to MCHPRS' storage.

The exporter is outside this study, but it will be the first to run out [S]: `write_schem_full`
holds a `HashMap<Pos3, String>` of every block and a `u32` per block of volume
(docs/arch_review.md, "layout store and exporter for 10^8 blocks").

## 8. Reproduce

```
cargo build --release
B=target/release/agni-pnr
# one job at a time through tmp/heavy.sh, HEAVY_PEAK_GB and --mem-limit-gb from the table
BIN=$B bash tools/capacity/lm_tile.sh 1 1 OUT/lm1                     # wire-level
BIN=$B bash tools/capacity/lm_tile.sh 2 2 OUT/lm4ot --optimize --tight
BIN=$B bash tools/capacity/rom_make.sh 1024 64 examples/llm/lm_l1_0.hex OUT/rom
BIN=$B bash tools/capacity/rom_tile.sh OUT/rom/rom.schem examples/llm/lm_l1_0.hex 1024 4 4 OUT/rom16ot --optimize --tight
python tools/capacity/table.py --lm LOG...     python tools/capacity/table.py --rom LOG...
python tools/capacity/model.py
bash tools/capacity/smoke.sh OUT/smoke         # the flags on a three-block line
```

`--mem-limit-gb G` stops a run (exit 3) as soon as the process has more than G GB allocated.
Logs of the runs in this document: `D:/agni-ops/capacity/logs`.
