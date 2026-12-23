# pico_disp: a self-running picorv32 with a decimal display

Branch `cpu-display` (2026-12-17). A CPU for a vanilla world that needs nobody at the controls:
picorv32 runs a program from an on-die ROM and shows a decimal count on four 7-segment digits.
Two levers: the clock generator's (docs/vanilla_clock.md) and reset.

## 1. The SoC (`examples/rom/pico_disp.v`)

- **Core:** the unmodified picorv32, default parameters (PICORV32_V, as `pico_soc`).
- **Memory:** a 64 x 32 program ROM (`$readmemh` -> ROM macro) on the look-ahead interface: the
  ROM reads `mem_la_addr` at the edge that raises `mem_valid`, so every transfer is answered in its
  first cycle (`mem_ready = 1`). 3 cycles per ALU instruction or jump, 5 per store. There is no
  RAM: the program lives in registers.
- **Register file:** the 32 x 32 macro (`RF=1` synthesis, `synthesis.memories.regfile: macro`).
- **Reset:** `resetn` goes through a two-flop synchronizer. In the world the lever flips at any
  moment of the clock period; the core and the display only see the registered copy.
- **Display:** any store updates it (the address is not decoded). `mem_wdata[15:0]` is four BCD
  digits, ones in bits 3:0. Each digit is decoded to seven segments and held in one flop per
  segment, so the pads see no decoder glitches. 10..15 are blank. In reset: `----`.
- **Pads:** `seg[83:0]`, 28 segments x 3 pads: `seg[3 * (7 * d + s) + k]`, d = digit (0 = ones),
  s = 0..6 for a..g, k = the pad copy. Three ports on one net route and pass LVS like any fanout.
  `trap` is the 85th output (always 0).
- **Netlist:** 5,718 cells (2,377 NAND, 1,299 AND, 682 OR, 548 DFF, 286 NOR, 241 MUX, 175 XOR,
  108 NOT) + 2 macros, 5,813 nets. Inputs: `clk`, `resetn`.

The decoder is written as an AND/OR of digit compares. A constant `case` (Yosys `proc_rom`) or a
constant table indexed by the digit (`memory_bmux2rom`) becomes a `$mem_v2`, which with `RF=1`
would turn into four more ROM macros; `run.sh` asserts the memory count (2) and caught both.

## 2. The program (`pico_prog.py disp`)

A decimal counter kept in BCD in software, 40 words:

```
        sw   x0, 0(x0)            # 0000
        li   x8, 0xA0 ; li x10, 0
loop:   addi x10, x10, 1 ; sw x10, 0(x0)        # nine times, unrolled
        addi x10, x10, 7                        # ...9 -> ...10: the ones wrap
        andi x5, x10, 0xF0 ; beq x5, x8, c100   # tens = 10?
show:   sw   x10, 0(x0) ; j loop
c100:   (the same carry for the hundreds and the thousands; 9999 -> 0000) ; j show
```

`pico_disp.hex` and `pico_disp.exp` (the 10,100 values the display must show, in order) come from
the generator's own arithmetic, not from the RTL.

**Cycles per update** (measured by the testbench over 10,050 values, 92,104 cycles):

| update | cycles | how often |
|---|---|---|
| within a decade (addi + sw) | 8 | 8 of 10 |
| ...9 -> ...0 (addi, andi, beq, sw) | 14 | 1 of 10 |
| ...0 -> ...1 (j, addi, sw) | 11 | 1 of 10 |
| tens carry / hundreds / thousands / wrap | 39 / 54 / 58 | every 100 / 1,000 / 10,000 |

9.16 cycles per value on average. 8 is the floor for a counter on this core: one ALU instruction
(3) and one store (5). The first value (0000) appears 10 clock edges after the edge that takes
`resetn` in.

## 3. Verification before routing

`RF=1 PICORV32_V=... examples/rom/run.sh pico_disp` (through `tmp/heavy.sh`):

- RTL testbench (`pico_disp_tb.v`): reads only the 84 pads + trap, decodes the segments back to
  digits, checks the three copies of every segment, `----` in reset and every display change
  against `pico_disp.exp`: 10,050 values, through the 9999 -> 0000 wrap. PASS.
- Synthesis with the register file and the ROM kept as memories (2 `$mem_v2`); the gate-level
  netlist passes the same testbench and its vectors equal the RTL's (`pico_disp.tv`, the first
  1,000 cycles: the count reaches 0105).

## 4. Routed and signed off (`farm/designs/pico_disp_rf.yaml`)

`agni-pnr flow --config farm/designs/pico_disp_rf.yaml --set place.seed=S [--set place.layers=N]`.
Every run meets the full bar: 0 failed nets (after repair), 0 HARD DRC, 0 router violations, LVS
PASS, 0 hold violations, lockstep 0 of 1,001 cycles differ, VAN.BURN.2 0 burnouts, vectors
1000/1000, CHECK PASS.

| run | period (raw / reg2reg / high) | schematic x, y, z | blocks | chunks | max turn-offs / 30 rt | wall / RSS | route state |
|---|---|---|---|---|---|---|---|
| flat, seed 1 | **456 rt** (414 / 346 / 68) | 1365 x 21 x 1355 | 1,729,114 | 7,310 (86 x 85) | 5 | 446 s / 628 MB | 0fb42b15fc02081e |
| 4 layers, seed 1 | **322 rt** (292 / 238 / 54) | 695 x 57 x 666 | 1,454,966 | 1,848 (44 x 42) | 3 | 345 s / 414 MB | b69184a58610cec5 |
| 4 layers, seed 2 | 332 rt (301 / 247 / 54) | 697 x 57 x 666 | 1,478,552 | 1,848 | 3 | 365 s / 415 MB | bea75a8c21836c0e |
| 4 layers, seed 3 | 315 rt (286 / 231 / 55) | 699 x 57 x 666 | 1,496,702 | 1,848 | 3 | 363 s / 424 MB | 4868b8be7a7dfca4 |
| 6 layers, seed 1 | **286 rt** (260 / 206 / 54) | 635 x 81 x 627 | 1,494,046 | 1,600 (40 x 40) | 3 | 418 s / 438 MB | c853f962265223b1 |
| 8 layers, seed 1 | 324 rt (294 / 240 / 54) | 526 x 101 x 493 | 1,417,808 | **1,023** (33 x 31) | 3 | 385 s / 454 MB | ce86465964a96ccf |

- Period = ceil(raw STA x 1.10). The every-pin runs passed at 498 / 384 / 398 / 370 / 340 / 366 rt.
- Four layers take a quarter of flat's ground area (1,848 chunks against 7,310) and 29% off the
  period. 6 layers is the fastest of these runs and 8 layers the smallest footprint, on one seed
  each. The three 4-layer seeds span 315 to 332 rt: 8 layers (324) is inside that spread, 6 layers
  (286) is 9% under it, and one seed does not say whether that holds.
- Burnout is measured in window mode (200 of the 1,000 cycles on the interpreted engine).
- At 20 TPS a redstone tick is 0.1 s: one clock cycle takes 28.6 s (6 layers) to 45.6 s (flat),
  so at normal speed a new number appears every 4 minutes (8 cycles; 6 minutes flat). `/tick rate`
  and `/tick sprint` speed the world up; the chip and its clock run on game ticks.

## 5. On its own clock

`examples/rom/free_run.sh RUN OUT` builds the clock generator for the run's period and high time,
fits it to the routed design, merges the two and runs the result in MCHPRS with `agni-pnr
sim-world`: the merged schematic loaded unprimed, as sign-off loads the vanilla deliverable, and
nothing driving it but the two levers. `pico_disp_check.py` reads the trace:

- **clock:** at the pad, 0 / 1 / 1 / 0 at T + kP - 1, T + kP, T + kP + H - 1, T + kP + H in every
  cycle (every rise exactly P after the last, every pulse exactly H wide);
- **display:** the pads, read one tick before each rising edge as sign-off reads ports, show four
  digits on three equal pads each, and the values are the head of `pico_disp.exp`;
- **cycles:** from the edge that takes `resetn` in, every pad equals the RTL vectors cycle for
  cycle (the alignment is found, not assumed: `resetn` is flipped at an arbitrary tick);
- **reset at every phase:** the lever is released once at every phase of the clock period and
  switched off again 40 cycles later; each time the count starts at 0000 and the display is back
  at `----` by the fourth edge after the lever goes off;
- **burnout:** the first 20,000 rt (the clock starting, the reset release and the first 40 to 60
  cycles of the program) on the interpreted engine with vanilla's rule.

These four runs were made with the first generator (the lever straight on the ring's gate, two
rules of use). The generator has a latch now and no rules (docs/vanilla_clock.md section 2);
section 6 has a run with it.

| run | clock (P / H), side | long run: 1,100 cycles | reset sweep | burnout window |
|---|---|---|---|---|
| 4 layers, seed 1 | 322 / 54, north | clock exact in 1,100 cycles; 0000 .. 0119; 994 cycles = RTL vectors | 322 releases (every phase): 15,461 clock cycles exact, 1,128 values, 12,720 cycles = RTL | 0 burnouts, max 2 / 30 rt |
| 6 layers, seed 1 | 286 / 54, west | the same: 1,100 / 0000 .. 0119 / 994 | 286 releases (every phase): 13,733 clock cycles exact, 1,011 values, 11,307 cycles = RTL | 0 burnouts, max 3 / 30 rt |
| 8 layers, seed 1 | 324 / 54, west | the same | 324 releases (every phase): 15,557 clock cycles exact, 1,138 values, 12,802 cycles = RTL | 0 burnouts, max 2 / 30 rt |
| flat, seed 1 | 456 / 68, north | the same | 64 releases (phases 0..448): 3,077 clock cycles exact, 222 values, 2,526 cycles = RTL | 0 burnouts, max 2 / 30 rt |

The release is taken in by the first clock edge after the lever, or by the second when the lever
moves in the last ticks before an edge; either way the count starts clean, which is what the
synchronizer is for. A third case showed on the 8-layer lamp run of section 6: a lever moved 1 to
5 rt after an edge at the pad is taken in by that edge, because the clock reaches the
synchronizer's flop a few ticks after it rises at the pad (sign-off applies its inputs 22 rt
after the edge on that run for the same reason). `pico_disp_check.py` looked only at the edges
after the lever until then and called those five releases a failure; it now tries the edge
before the lever as well and says how often and how late.

**The deliverable** is `OUT/pico_disp.schem` + `pico_disp.ports.json` (+ `pico_disp.labels.json`
for the pack: title, lever names, segment names; + `pico_disp.forceload.mcfunction`), ready for
`tools/mc/schem2pack.py`. The whole build, generator included, has to tick together (1,000 to
1,900 chunks: more than the default simulation distance covers), so run the forceload function at
the paste point first.

**Startup** (docs/vanilla_clock.md section 5): both levers off after placing; `run` on; wait three
clock periods (the display shows `----`); `resetn` on. 0000 appears 10 periods later. (On the
4-layer run `resetn` on before `run` starts cleanly as well, because the synchronizer's flops are
0 in the placed file; the order above does not depend on that.)

## 6. The digits (`farm/designs/pico_disp_lamps.yaml`)

The 84 segment pads are pinned as four seven-segment digits in one flat field north of the chip
(`place.pads`), and the block under every output pad is a redstone lamp (`export.output_lamps`;
docs/pads.md has both features). The digits are read from above.

**The pad map.** `examples/rom/pico_disp_pads.py` writes `examples/rom/pico_disp.pads.json` (port
bit -> [x, z]) and the labels, and prints the picture, so the geometry is checked before any
route:

```
    .aaa.......aaa.......aaa.......aaa.          showing 1234:
    f...b.....f...b.....f...b.....f...b              ...........###.......###...........
    f...b.....f...b.....f...b.....f...b              ....#.........#.........#.....#...#
    f...b.....f...b.....f...b.....f...b              ....#.........#.........#.....#...#
    ...................................              ....#.........#.........#.....#...#
    .ggg.......ggg.......ggg.......ggg.              ...................................
    ...................................              ...........###.......###.......###.
    e...c.....e...c.....e...c.....e...c              ...................................
    e...c.....e...c.....e...c.....e...c              ....#.....#.............#.........#
    e...c.....e...c.....e...c.....e...c              ....#.....#.............#.........#
    .ddd.......ddd.......ddd.......ddd.              ....#.....#.............#.........#
                                                     ...........###.......###...........
```

- A digit is 5 x 11 pads, a segment is its three pads side by side (pads of one net may touch;
  pads of two nets are never flat neighbours: the corners of a digit and the rows above and
  below `g` stay empty). Five free columns between digits: 35 x 11 in all, x 16..50, z -20..-10
  in pad coordinates.
- The picture is what the reader sees. The reader stands **north** of the field and looks south
  (the default, `--view north`): thousands at the east end, segment `a` in the southern row.
  `--view south` is the mirror image, for a reader standing on the chip.
- `clk`, `resetn` and `trap` stay on the port row. No lamps under the levers
  (`export.input_lamps` off): the clock generator replaces the clk lever by a stone and
  `clockgen.attach` wants stone under it.

**Routed** with stacked layers, which pinned pads had not been through before:

| run | result | period (raw / reg2reg / high) | schematic x, y, z | blocks | chunks | wall / RSS | route state |
|---|---|---|---|---|---|---|---|
| 8 layers, seed 2 | **full bar** | **302 rt** (274 / 220 / 54) | 523 x 101 x 514 | 1,408,944 | **1,089** (33 x 33) | 564 s / 395 MB | a05d7fb060a57d34 |
| 6 layers, seed 1 | full bar | 307 rt (279 / 223 / 56) | 637 x 81 x 637 | 1,498,638 | 1,600 (40 x 40) | 354 s / 438 MB | a7e783e9db24fa35 |
| 8 layers, seed 1 | 1 net unrouted | | | | | | |
| 8 layers, seed 3 | 1 net unrouted | | | | | | |
| 4 layers, seed 1 | 3 nets unrouted | | | | | | |

- Full bar as in section 4: 0 failed nets after repair (44 and 37 before), 0 HARD, 0 router
  violations, LVS PASS, 0 hold violations, lockstep 0 of 1,001, 0 burnouts (at most 3 turn-offs
  per torch in 30 rt), vectors 1000/1000, CHECK PASS; every-pin runs at 355 and 368 rt.
- Against the pads on the port row (section 4): on 6 layers, same seed, the field costs 21 rt
  (307 against 286, 7%). The 8-layer runs are different seeds (302 with the field on seed 2,
  324 without it on seed 1) and do not compare; the 8-layer footprint grows by two chunk rows
  (33 x 33 against 33 x 31).
- Two of three 8-layer seeds and the one 4-layer seed tried leave nets unrouted. On 8 layers
  seed 1 it is a segment's own net (`segr` of seg[69..71], thousands `c`: three pads on the
  side of the digit that faces the next one); the other two runs were not looked at. Pinned
  pads on a stack are not robust yet; a different seed was enough here.
- `place.layers` above 8 is rejected (1 to 8).

**What the reader sees.** The lamps are one level under the pads at the bottom tier (8 layers:
lamps at y 8 of the schematic, the field at x 24..58, z 7..17, the chip south of it). The sky
above every pad is open (`place.pad_clearance` 3), but nets pass just outside the clearance, 7
to 8 blocks high 4 blocks from the field, so the digits are not readable from the ground. From
above they are: `tools/mc/loader.py --view-lamps` casts rays from a few viewpoints north of the
field through the schematic and takes the lowest one from which all 84 lamps are in sight (8
layers: 24 blocks above the lamps and 14 north of the field; 6 layers: 16 above, the lowest
viewpoint it tries).

**On its own clock** (`free_run.sh`, section 5; `pico_disp_check.py` now also compares every
lamp with its pad one tick before each edge: lit exactly when the pad is powered):

| run | generator | long run | lamps | reset sweep | clock lever |
|---|---|---|---|---|---|
| 6 layers, seed 1 | the first one (section 5), 307 / 56, west | clock exact in 1,100 cycles; 0000 .. 0119; 994 cycles = RTL | 85 lamps (84 segments + trap) = their pads in all 1,099 cycles; all 84 seen lit and dark | 307 releases (every phase): 14,741 clock cycles exact, 12,124 cycles = RTL; 0 burnouts, max 3 / 30 rt | not tried |
| 8 layers, seed 2 | the latch generator (docs/vanilla_clock.md section 2), 302 / 54, west; lever torture at every phase: 18,120 cases, 0 faults | clock exact in 1,100 cycles; 0000 .. 0119; 994 cycles = RTL; 0 burnouts, max 2 / 30 rt | 85 lamps = their pads in all 1,099 cycles, in the 14,500 of the sweep and the 379 of the pause run; all 84 seen lit and dark | 302 releases (every phase): 14,501 clock cycles exact, 1,063 values, 11,935 cycles = RTL; 297 taken in by the first edge after the lever, 5 by the edge before it (section 5) | 24 pauses of 1 to 911 rt, no reset: 380 pulses all 54 rt wide, 362 rises 302 rt after the last, 17 later (346 to 889 rt), none sooner; 0000 .. 0040; 373 cycles = RTL; 0 burnouts, max 2 / 30 rt |

The 8-layer run is the deliverable, with the generator of docs/vanilla_clock.md section 2: the
clock lever is a pause switch. Step 5 of `free_run.sh` is the proof of that on the design: while
the program runs, the lever goes off for 1 tick up to three periods and on again, 24 times at
varying phases, with no reset after any of them. The clock's edges are not on a grid in that
run, so clk is watched at every tick and every port is sampled around each edge where it is.
17 of the 24 pauses kill a pulse (the next rise comes 346 to 889 rt after the last), 7 change
nothing, and every pad equals the RTL vectors in all 373 cycles after the reset release: the
count goes on where it stopped.

**The pack.** `tools/mc/schem2pack.py` turns `OUT/pico_disp.schem` + `.ports.json` +
`.labels.json` into a data pack: 132 structure tiles and ten labels (the title, the two levers,
`clock`, `trap` and one label per digit: the labels file groups the 84 pads into four `areas`).
`tools/mc/loader.py PACK pico_disp --corner X Y Z --name cpu --ports ... --view-lamps` adds
`/function agni:cpu`: it force-loads the 1,122 chunks, moves the player to the viewpoint, waits
until every chunk is loaded and places the tiles 12 at a time (the generator's tiles in the first
batch, so the generator lands in one tick), then the labels. The message with the lever positions
comes only when one block of every tile and the 119 wall torches on tile seams are counted in
place (23 of them hang on a block of a tile that is placed later; the game removes such a torch,
so the loader sets those blocks first and the torches again at the end: `tools/mc/README.md`). The levers are on the west face, on the tiers of their pads: at 8 layers `run` at
y 33 and `resetn` at y 21 of the schematic.

At 20 TPS a clock cycle of 302 rt takes 30 s: `----` shows 90 s after `run` on, 0000 five
minutes after `resetn` on, and the count goes up every 4 minutes (8 cycles; 5.5 and 7 minutes
around a decade). `/tick rate` speeds it up.
