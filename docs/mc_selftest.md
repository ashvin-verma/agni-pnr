# Testing a build inside Minecraft (`tools/mc/selftest.py`)

Every proof of a build so far was made in MCHPRS. This is the same test run by the game itself: a
data pack whose functions flip the input levers, wait, read the output pads and print PASS or FAIL
in chat. Nothing here has run in the real game yet; what was checked, and how, is in
[Checked without the game](#checked-without-the-game), and what only the game can tell is in
[What only the game can confirm](#what-only-the-game-can-confirm).

## Commands in the game

| command | what it does |
|---|---|
| `/function agni:<design>` | places the design next to you (lowest corner at `~2 ~1 ~2`) and records where it stands |
| `/function agni:all` | places every design of the pack, in rows |
| `/function agni:test_<design>` | tests one design: `agni test adder4: PASS 6/6`, or the failing vectors with inputs, expected and actual bits |
| `/function agni:test_all` | tests every design in turn, then one line per design and `agni test_all: PASS 8/8 designs` |
| `/function agni:test_stop` | stops a test or a placement; levers and force-loading go back to what they were |
| `/execute positioned X Y Z run function agni:site_<design>` | records by hand where a build stands (its lowest corner) |

A test needs the place of the build. `agni:<design>` and `agni:all` record it (command storage
`agni:site`), and so does a loader pack when its build stands (`loader.py`, `agni:cpu`); a manifest
can give a fixed place (the CPU stands at 16 -59 16). Builds that were placed with the pack of
`schem2pack.py` have no recorded place: place them again with this pack, or record the corner by
hand. A test of a design that has no place says so and does nothing. `agni:site_<design>` records
a place only if it could read it back: for a position in a chunk that is not loaded it prints a red
line and keeps the earlier record.

**Which build stands there.** A pack that places a build also writes the build's id into the world:
the score `#id_<design>` of objective `agni`, a number from the schematic's content
(`schem2pack.schem_id`). The test carries the id of the schematic its vectors belong to. Another id
in the world: `FAIL, the build in this world is not the one this test was made for`, and nothing is
touched. No id (a build pack from before 2026-12-23, or a place given by hand): one gray line, and
the test goes on with the check that the pads are where its build has them.

A pack made with `--tests-only` (the tests of a build that another pack placed) has
`test_<design>`, `site_<design>` and `test_stop` only: no `test_all`.

Everything runs in the overworld: a scheduled function runs there, whatever dimension you are in.

## Making the pack

```bash
# 1. the sign-off's clock numbers, for the route that is in the schematics
python tools/mc/selftest_timing.py --exe agni-pnr --in designs.json --out manifest.json --run-dir RUNS
# 2. the pack
python tools/mc/selftest.py OUT/pack --jar <.minecraft>/versions/26.4/26.4.jar --manifest manifest.json
# 3. run it in MCHPRS before it goes into a world
python tools/mc/selftest_check.py --exe agni-pnr --pack OUT/pack --manifest manifest.json \
    --version-json version.json --out OUT/check
```

`designs.json` lists, per design, the settled vanilla schematic (`agni-pnr export-vanilla`, with its
`.ports.json` sidecar), the vector file, and the config and netlist of the run:

```json
{"designs": [{"name": "counter4", "schem": "out/counter4.schem", "tv": "examples/counter4.tv",
              "config": "farm/designs/counter4.yaml", "netlist": "examples/counter4_synth.json", "anneal": false}]}
```

`selftest_timing.py` runs `agni-pnr sim-mc-clocked --sta` on each (the clocked sign-off: STA, hold
plan, every vector in MCHPRS), reads `clock: period=P rt high=H rt in_lead=L rt` and the STA line,
and compares the settled schematic that run simulated with `schem`, block for block. A different
binary or other flags route differently; the comparison refuses numbers that belong to another
route. The expected values come from the `.tv` file; nothing is written by hand.

Without the jar (`--version-json version.json --palette-keys id`): `version.json` is the file of
that name inside the jar; 26.4 reads structure palettes with `id` / `properties` keys
(`tools/mc/README.md`). `--tests-only` writes the test functions without tiles and placing
functions: a pack of a few hundred kilobytes to put next to the pack a large build was placed from.
Per design, `"max_vectors": N` takes N evenly spaced vectors (combinational designs only).

## How a test runs

1. **Find the build**: the id in the world must be the test's or absent; its corner from storage,
   into `agni:t {x, y, z, d, s}`.
2. **Force-load it**: `forceload add` in rectangles of at most 240 x 240 blocks, so one command never
   covers more than 16 x 16 = 256 chunks wherever the build stands. Chunks that were forced before
   the test stay forced after it: `forceload query` asks every chunk of the footprint before the
   first is added, and the end removes exactly the others, one by one.
3. **Wait for the chunks**: loading is asynchronous. The test polls `execute unless loaded` on one
   column per chunk of the footprint, every 5 ticks, and goes on when all are loaded. There is no
   time limit; `agni:test_stop` ends a wait that never ends.
4. **Check the build is there**: every lever pad holds a lever and every output pad redstone wire,
   or the test ends with `FAIL, no <design> at the recorded position`.
5. **Save the levers**, run the vectors, **restore the levers**, wait one period, release the
   force-loading, print the verdict.

One function, `agni:zz/go`, is ever scheduled. It reads the place, the design and the next step from
storage and runs `execute positioned <x>.0 <y> <z>.0 run function agni:zz/<design>/<step>` (a macro
line). A scheduled function runs as the server at world spawn, so every position in a step is
relative to that `positioned`; nothing depends on where the player is. Each step ends by naming the
next step and scheduling `go` again. `agni:test_stop` is `schedule clear agni:zz/go` and the
design's restore. `test_stop`, `zz/init`, `zz/go`, `zz/go1`, `zz/stop1` and `zz/stop_run` are the same
text in every pack of one generator version (a run of `test_all` that was stopped ends at a guard
in `zz/all_next`, not at a `schedule clear` that names it), so a designs pack and a tests pack in
one world never differ on a name they share. Regenerate both when the generator changes.

### The schedule

Times are in redstone ticks (rt) from the first step; a game tick is half a redstone tick, so every
`schedule` delay is twice the number and all of them are even.

Combinational design, vector k of n (`step` = P + 2, + 2 more when the pads have lamps):

| at | what |
|---|---|
| k x step | read and compare vector k - 1, then set the levers of vector k |
| n x step | read and compare the last vector |

Clocked design, vector k (the sign-off's schedule, `run_clocked_vectors` in `src/sim/clocked.rs`,
with its P, H and L):

| at | what |
|---|---|
| 0 | clock lever off |
| (k + 1) P - L | read and compare vector k - 1, then set the inputs of vector k |
| (k + 1) P | clock lever on |
| (k + 1) P + H | clock lever off |
| (n + 1) P - L | read and compare the last vector |

The clock lever is driven with the period and the high time of the sign-off, and the inputs go on
`in_lead` before the edge, as there. A combinational design gets 2 rt more than its sign-off period
per vector: see the latency below.

### Reading a pad

An output pad is redstone wire. `execute store success score #o<j> agni unless block <pad>
minecraft:redstone_wire[power=0]` gives 1 for any power above 0, which is how sign-off reads it. A
pad with a lamp (the calculator) is also checked on the lamp: `redstone_lamp[lit=true|false]`; a
lamp goes dark 2 rt after its power, hence the 2 rt more per vector. A vector's `x` output is not
compared. A failing vector prints its inputs, the expected bits and the bits that were read; the
first three in full, the rest counted.

### Setting a lever

```
setblock ~12 ~4 ~4 minecraft:lever[face=floor,facing=north,powered=true]
execute unless block ~13 ~4 ~4 minecraft:redstone_wire[power=15] run scoreboard players add #drv agni 1
```

The lever is written with `setblock` in its default mode (`replace`), with the `face` and `facing`
the schematic has. What the Minecraft Wiki says, and what follows:

- *Block update*: a block "placed with a command" sends block updates to its six immediate
  neighbours, in the order west, east, down, up, north, south. `setblock ... strict` (1.21.5+) sends
  none, so it is never used here.
- *Lever*: an active lever powers adjacent redstone dust and strongly powers the block it is
  attached to. A lever that a player flips updates its neighbours **and the neighbours of the block
  it is attached to**.
- So the command reaches the wire beside the lever (a direct neighbour), the block under it and the
  lamp under it. It is **not documented to reach the second ring**, the neighbours of the block
  under the lever. A component that takes its power through that block (a torch on its side, a
  repeater behind it) might not notice.

Two guards against that:

- The generator looks at the block under every lever and prints `AUDIT` for anything beside or under
  it that is not stone, glass, a lamp or air. The eight designs of pack1 and the CPU print none: every
  lever pad feeds one wire beside the lever.
- Every lever write is followed by a look at that wire: power 15 after "on", not 15 after "off", in
  the same tick. A write that did not move the wire counts in `#drv`, and the verdict is then FAIL
  with the line `harness: N lever writes did not move the wire beside the lever`. A wrong command
  form shows as that line, not as a wrong verdict on the design.

A `setblock` that changes nothing (the lever already has that state) fails and updates nothing; that
is what is wanted.

### Latency: a command is one redstone tick behind a click

The Minecraft Wiki's tick order: scheduled functions run before the block ticks of the same game
tick; a player's click is handled after them. A torch that a function's lever write schedules at game
tick G fires in the block ticks of G + 2, and a function that reads at G + 2N sees the block ticks up
to G + 2N - 1: N - 1 redstone ticks of progress, where sign-off (click, then N ticks, then read)
sees N. So:

- a combinational vector gets P + 2 rt instead of P;
- a clocked design keeps P, H and L (levers and clock are all commands, so they keep their distance
  from each other), and the pads are read L before the next edge: the generator needs
  `P - L - clk2out >= 1` and stops if it is not there (counter4 and shift8 have 4).

### `/tick rate`, `/tick sprint`, `/tick freeze`

Everything is counted in game ticks (`schedule function ... Nt`), nothing in seconds, so the test
is the same at any tick rate and in a sprint. `agni:test_all` prints its length in game ticks and
the `/tick sprint N` that covers it. The Wiki does not say whether scheduled functions run while the
game is frozen (`/tick freeze`): do not test frozen.

## A design on its own clock: the CPU

The CPU (`pico_disp`: picorv32, a decimal counter on four 7-segment digits of redstone lamps,
docs/cpu_display.md) is not driven vector by vector: it has a clock generator of its own and two
levers, `run` and `resetn` (docs/vanilla_clock.md). Its outputs are compared over time. A manifest
entry with `free_run` makes the same harness do that:

```json
{"designs": [{"name": "pico_disp", "schem": "D:/agni-ops/cpudisp/lamps_l8_s2/pico_disp.schem",
              "tv": "examples/rom/pico_disp.tv", "free_run": {"run": "run", "reset": "resetn", "values": 3}}],
 "sites": {"pico_disp": [16, -59, 16]}}
```

The clock's numbers come from the sidecar (`clock`: what `clockgen.py` built). For the build that
is installed: period 302 rt, high 54 rt, and the latch generator's `lockout` 147 and `first_rise`
43. The expected outputs come from the RTL vectors (`pico_disp.tv`, one row per clock cycle): from
the cycle that takes reset in, the rows are cut into runs of equal outputs: `----` for 9 cycles,
`0000` for 14, `0001` for 8, `0002` for 8, ... The test:

1. force-loads, waits and checks that the blocks it will touch are there, as every test: the two
   levers, the 85 pad wires, the wire beside the clock pad and the 85 lamps (173 blocks);
2. puts `resetn` off (reset held) and `run` off (the clock paused), and waits P + `lockout` + 16 =
   465 rt. The `run` lever is a pause switch: it may go off at any moment, the generator lets at
   most one more whole pulse through and comes to rest by itself, and from rest it answers a lever
   in a fixed time. (Measured on the generator alone, the lever off at each of the 302 phases of
   the period and on again W rt later: the pad rises 43 rt after the lever at every phase for W of
   400 and more; for W of 360 and less some phases answer later.) A sidecar without `lockout` is
   the first generator, which had no latch: there the wait is P + H + 8, because its ring doubled
   the clock when the lever came back sooner;
3. puts `run` on and looks at the wire beside the clock pad every game tick until it is high: the
   rise was in the tick before. No rise within `max(P, lockout + first_rise)` + 32 rt: FAIL. With
   a latch generator the rise must come 2 x `first_rise` - 4 to + 8 game ticks after the lever (82
   to 94; the timing models below give 85, 86 and 87), or the test fails with a line of its own:
   the pause did not bring the generator to rest, or it is not the generator of the sidecar;
4. from then on reads the clock four times a cycle, at the game ticks where a clock of exactly P and
   H must read low (the tick of the rise), high (a tick later), high (the tick of the fall), low (a
   tick later). Any other reading counts; the verdict line says `clock: period 302 rt and high 54 rt
   exact in each of N cycles` or FAIL with the count;
5. puts `resetn` on after the fall of cycle 3 (three periods of clock first);
6. reads the 85 pads in the tick of every rise (the state the last edge left, as sign-off samples)
   and follows the runs: the pads must equal the current run, or the next one. On a change the run
   that ended must have lasted exactly its cycles (the reset run is not counted: the lever is not on
   a clock edge), or the test says `0001 stayed for 7 cycles, 8 expected`. Pads that are neither
   print the cycle, the value that should show, the expected and the actual bits, and end the test;
7. at the same read compares every lamp with its pad: `lamps: each of the 85 lamps showed its pad
   in every cycle`, or FAIL with the number of reads where a lamp was dark under a powered pad or
   lit under a dark one;
8. ends when the run after the last value appears: `PASS 3/3`, each value shown for exactly its
   cycles. It then leaves the clock paused and reset held, and waits the 465 rt of step 2 again
   before it takes away force-loading that it added itself.

**Pads or lamps.** The verdict is read at the pad wires, the lamps are checked against them. The
pad wire is the signal that sign-off and the `.tv` rows describe, it is read the same way for every
design (`redstone_wire[power=0]` or not), and it changes in the tick the signal arrives. A lamp is
what the player sees, but it is one block later: it turns off 2 rt after its pad, so a test that
read only lamps would time rising and falling bits differently and would pass a lamp that is lit by
something else. Read at the rise of the clock the pads have been steady for most of a period, so
lamp and pad must agree there, and a lamp that is missing, dark or stuck fails the test by name.

**Force-loading and the latch.** A generator whose chunks stop ticking with a pulse in the ring and
the latch set may not start again (docs/vanilla_clock.md: the one state with no way out). The test
therefore pauses the clock and lets it come to rest before it removes force-loading, also on
`agni:test_stop`: if the test had added force-loading, the pack says so and stays busy for 930 game
ticks. In the installed world `agni:cpu` has force-loaded the whole build for good; the test asks
each of its chunks, finds them forced already, adds nothing and removes nothing.

The comparison is cycle for cycle against the RTL without knowing which edge took reset in, and
it does not depend on when the levers moved. `values` sets the length: 3 values are 44 cycles of
302 rt, 28,632 game ticks on a good build (32,124 at most): 24 minutes at 20 ticks per second.
The area is asked on 1,190 columns (35 x 34: every chunk of the footprint holds one, wherever the
corner lies in its chunk), for the force-loading and at every wait. `"release": 0` in `free_run` is for a reset that is
active high (the lever on holds the design).

## Checked without the game

Minecraft was not run. The pack's functions were executed by an interpreter with MCHPRS as the world:

- **`agni-pnr world-serve`** (`src/serve_cmd.rs`): an MCHPRS world behind a line protocol on
  stdin/stdout: place a structure tile or a schematic as it stands, `setblock` with the documented
  update (the block and its six neighbours, nothing more), `use` (a click: both rings), `get`,
  `dump`, `tick N` on the interpreted engine with the torch monitor of sign-off.
- **`tools/mc/mcfn.py`**: an interpreter for exactly the commands the pack uses (function with
  macros, schedule, scoreboard, data on storage and one entity path, execute if/unless
  score/block/loaded/data, store, positioned, align; setblock, forceload, place template, summon,
  kill, tellraw, title, tp). A command it does not know is an error, not a skip. It models the
  game's order within a tick (scheduled functions, block ticks, the player's commands), the 256
  chunks per `forceload`, 65,536 commands per chain, asynchronous chunk loading (also chunk by
  chunk), a view distance and a simulation distance around the player, and it records every
  command that would fail silently in the game (a write into a chunk that is not loaded, a read of
  a build whose chunks do not all tick).
- **Supports** (since 2026-12-23): `place template` without `strict` runs shape updates, and the
  game removes a block whose support is gone (the Wiki on the redstone torch: removed when "its
  attachment block is moved, removed, or destroyed"). The interpreter therefore removes a wall
  torch, a lever, dust, a repeater or a comparator whose support is air when its tile or its
  `setblock` lands (`mcfn.support_of`), and lists it. A tile is still placed as it stands
  otherwise: wire shapes and power at a seam between two tiles that land some ticks apart are not
  modelled.
- **Timing models**: the MCHPRS tick on even or on odd game ticks, and a command's change seen by
  the block ticks of its own game tick or one redstone tick later (the Wiki's order). Four models;
  the test must pass in all of them. The models bite: with the margins taken out (a combinational
  vector given exactly the raw STA period, a clocked pad read exactly `clk2out` after the edge) the
  two models without the lag still pass everything, and the two with it fail mult4 6/7, counter4
  8/11 and shift8 4/8.

`tools/mc/selftest_check.py` on the pack of the seven suite designs and the calculator
(`D:/agni-ops/selftest/pack1_v2`, 40 checks, all ok, 3 minutes; log in
`D:/agni-ops/selftest/check_full_v2`; `pack1` is the pack of the generator before 2026-12-23, same
tiles, same 40 checks):

- `agni:all` places 28 tiles; the blocks in the world equal the eight schematics, also with a view
  distance of 2 chunks and chunks that take 300 ticks to load.
- `agni:test_all` prints `PASS 8/8 designs` in the four timing models, with the player beside the
  builds and 5,000 blocks away, and with chunks that take 400 ticks to load: 9 runs, every vector
  of every design (the calculator's 256). No silent failure, no burnout, levers and force-loading as
  before, at most 157 commands in one chain.
- Each `agni:test_<design>` prints `PASS n/n`; with the lever written as a click the result is the same.
- Broken builds: with the wire that feeds one output pad removed, each of the eight designs prints
  FAIL with the failing vector (`agni test adder4: vector 4 of 6 FAILED: 1 pad bits wrong`, inputs,
  expected `cout=1 sum=0000`, actual `cout=0 sum=0000`). One wrong expected bit fails exactly that
  vector. counter4 and shift8 at a third of their period fail. A lever cut off from its wire fails
  with the harness line.
- `agni:test_stop` in the middle of a test, of `test_all` and of `agni:all`: levers and force-loading
  restored, nothing left scheduled, the next test passes. A second test while one runs is refused. A
  design that is not placed, a place without the build, force-loading from before the test, a place
  recorded by hand.

`tools/mc/loader_check.py` on the three packs of the lamp CPU (the schematic
`D:/agni-ops/cpudisp/lamps_l8_s2/pico_disp.schem`, corner 16 -59 16; the tiles of the three packs
are the same files):

| pack | result |
|---|---|
| `D:/agni-ops/cpudisp/pack_final` (the loader before 2026-12-23) | **fails**: the closing message comes, 23 wall torches are gone (all `facing=west` in the last x column of their tile, the sandstone they hang on in the next tile), 69 blocks differ from the schematic |
| `D:/agni-ops/cpudisp/pack_final_fix1` (a hand patch of it) | 6 of 6: the 23 torches are removed when their tiles land and set again by its last function; 46 blocks differ at the closing message and none 600 game ticks later; `agni:test_pico_disp` on that world: `PASS 3/3` |
| `D:/agni-ops/cpudisp/pack_final_v2` (`loader.py` now) | 9 of 9 with `--no-drops`: no block is ever without its support, the world equals the schematic at the closing message |

The rows of `pack_final_v2` (`D:/agni-ops/selftest/check_v2`, 7 minutes, 0.53 GB):

- `agni:cpu` typed 5,000 blocks away in an empty world: 1,122 chunks forced, the closing message
  after 130 game ticks, 1,409,348 blocks equal the schematic, the glass block under the viewpoint,
  no command that fails silently, at most 1,265 commands in one chain.
- The build's id (99623097) and corner are in the world; `agni:test_pico_disp` of
  `D:/agni-ops/selftest/pack_cpu_lamps_test` on that world: `PASS 3/3`.
- Every chunk 700 game ticks late, and the chunks one after another over 1,500 game ticks: the
  same result, after 810 and 1,570 game ticks.
- The eastern half of the chunks never loaded: after 90 looks `Placing anyway`, 55 of 132 tiles
  land, `agni: only 55 of 132 tiles of pico_disp are in place ... Run /function agni:cpu_build_0
  again`, no closing message. With the chunks loaded, `agni:cpu_build_0`: the closing message, the
  world equal to the schematic.
- A seam torch taken away, then `agni:cpu_finish`: it is back and the closing message comes. One
  tile's counted block taken away: `only 131 of 132 tiles`, no closing message.

`tools/mc/selftest_check_free.py` on the lamp CPU (`D:/agni-ops/selftest/check_cpu_lamps_v2`, 22
checks, all ok, 10 minutes, 0.43 GB), with `D:/agni-ops/cpudisp/pack_final_v2` as the base pack and
the tests-only pack `D:/agni-ops/selftest/pack_cpu_lamps_test` over it. (The same pack of tests
before the build id, on `pack_final` placed as it stands: 19 of 19,
`D:/agni-ops/selftest/check_cpu_lamps`.)

- `pack_final_v2`'s own `agni:cpu` places 132 tiles in 130 game ticks; the 1,409,348 blocks in the
  world equal the merged schematic (`D:/agni-ops/cpudisp/lamps_l8_s2/pico_disp.schem`); 1,122
  chunks stay force-loaded.
- The world has the build's id and the test knows it. With another id in the world the test
  refuses at once and touches nothing. `agni:site_pico_disp` for a place that is not loaded prints
  the red line and keeps the record; at the build's corner it records the corner and clears the
  id, and the last run of the check then prints the gray line and passes.
- `agni:test_pico_disp`, the player 9,000 blocks away, in each of the four timing models: `PASS
  3/3` (0000 for 14 cycles, 0001 and 0002 for 8), `clock: period 302 rt and high 54 rt exact in each
  of 44 cycles`, `lamps: each of the 85 lamps showed its pad in every cycle`, 28,632 game ticks,
  every one of the 14,316 redstone ticks on the interpreted engine, 0 burnouts (at most 2 turn-offs
  of a torch in 30 rt). First rise 85 to 87 game ticks after the lever. The chunks `agni:cpu` had
  forced stay forced; the CPU is left paused and in reset.
- Started with the clock running and reset released (the CPU counting, as a player leaves it), at
  two moments of the period: PASS, first rise 87.
- Broken builds, in each of the four timing models: with the wire that feeds a segment's three
  pads removed, FAIL in the first cycle where 0000 should show, with the expected and the actual
  bits; with one repeater of the clock ring a tick shorter, FAIL, `clock: 88 reads off a clock of
  period 302 rt, high 54 rt, in 44 cycles`.
- Lamps: a stone in place of one lamp, the test does not start (`1 of 173 pads are missing`); a
  lamp lit under a dark pad, FAIL with `lamps: 41 reads where a lamp did not show its pad`.
- `agni:test_stop` in the middle of a run: the clock paused, reset held, force-loading as before.
  Repaired: PASS again.
- On the world that the installed `pack_final_fix1` places (`D:/agni-ops/selftest/check_fix1_newtests`):
  the gray line (that pack writes no id), then `PASS 3/3` in 28,632 game ticks.

The same checks on two small designs made for it (counter4 with a clock generator from
`clockgen.py`, reset active high): `D:/agni-ops/selftest/free_latch` has the latch generator (90 rt,
with output lamps) and passes 22 of 22, also with every row run in each timing model and with the
test started at 180 moments of a running clock (first rise 47 to 49 game ticks for a `first_rise`
of 24); there the test adds the force-loading itself, and `agni:test_stop` keeps it until the clock
is at rest and refuses a new test meanwhile. `D:/agni-ops/selftest/free` has the first generator
(60 rt, no latch) and passes 20 of 20.

The port-row CPU of before (`final_l8_s1`, 324 rt, first generator) passed the same check with 6 of
6 (`PASS 3/3`, 44 cycles, 30,110 game ticks); that build is no longer the one in the world. Its
test pack would have started on the lamp CPU's world and failed at the preflight; with the build id
it is refused at the first line.

`cargo test serve_cmd`: the world server's `setblock` powers the wire beside a lever like a click,
`lag` delays what it schedules by one redstone tick, an identical state changes nothing, `strict`
updates nothing.

The long checks above ran with the binary built before the branch took in `cpu-display` and
`master` (neither changes the world server). With the binary of the merged tree (`cargo test
serve_cmd:: world_cmd::` passes) the two testbeds (22 of 22, 20 of 20), the placing, seam and test
rows of `pack_final_v2` (5 of 5, `D:/agni-ops/selftest/check_v2_merged_binary`) and the placing of
`pack_final_fix1` were repeated with the same results.

The sign-off numbers of pack1 (`selftest_timing.py`, binary of this branch; every schematic identical
to the file in `D:/agni-ops/mc`): xor_gate 7 rt, counter4 27/13/11, adder4 49, sevenseg 33, alu4 65,
shift8 35/17/13, mult4 87, calc 65. `agni:test_all` is 39,642 game ticks: 33 minutes at 20 ticks per
second, of which the calculator's 256 vectors are 29.

## What only the game can confirm

1. **Every function loads.** One line the game cannot parse drops the whole function. After
   `/reload`, the log names such lines; `/function agni:test_` must offer every test. The commands
   are plain and long in the game (function macros, `execute if loaded`, text components written as
   lists of compounds with quoted keys, valid both as JSON and as SNBT), but 26.4 has not read them.
2. **The lever write.** That `setblock` updates the wire beside the lever as the Wiki says. If it
   does not, every test fails with the `harness:` line.
3. **The latency.** That a function's change is one redstone tick behind a click and no more. The
   margins are 2 rt per combinational vector and 4 rt at the read of the clocked designs.
4. **Force-loading.** That a force-loaded chunk ticks redstone with no player near (the Wiki: load
   level 31, everything ticks but mob spawning), and that `execute if loaded` is true only then.
5. **The redstone itself**: lamp and comparator delays, update order, anything where the game and
   MCHPRS differ. This is what the test is for. A FAIL with `harness:` 0 on a build MCHPRS passes
   is such a difference; its failing vector is where to look.
6. **The CPU's clock generator** at the game's own tick order (the four reads per cycle and the
   first-rise window answer it), whether a 1,122-chunk build keeps ticking as one piece under
   `/tick sprint`, and how fast the game runs it there (`/tick sprint` reports its rate at the end).
7. **Tile seams.** Whether the game really removes a wall torch whose block comes with a later
   tile (`pack_final_v2` does not depend on it: the block is set first, and the last pass sets
   and counts the torches anyway). And what a build does between two batches of tiles, ten ticks
   apart: wires and torches at a seam see half a circuit for a moment. MCHPRS places a tile as it
   stands, so this is not modelled; a flip-flop may come up in another state than in the
   schematic. The CPU's first step is its reset for that reason, and the test holds reset before
   it reads anything.
8. **`/tick freeze`** is not covered.

## In the game, step by step

1. Copy `D:/agni-ops/selftest/pack1_v2` to `<world>/datapacks/agni_selftest` and remove (or disable)
   the old `agni` pack of that world: both define `agni:<design>`. A new flat creative world is
   simplest. (Not into the CPU's world while `pack_final_fix1` is its pack: the two share `all`,
   `help` and `clear_labels`. `pack_final_v2` shares no name with it.)
2. `/reload`. Look at the log (`logs/latest.log`) for errors that name `agni:`; type
   `/function agni:test_` and check that tab completion offers the eight designs, `test_all` and
   `test_stop`.
3. Stand on open ground: `/function agni:all`. Chat ends with `agni: placed every design`.
4. `/function agni:test_xor_gate` first: 72 game ticks. `agni test xor_gate: PASS 4/4`, or a
   `harness:` line (item 2 above), or failing vectors.
5. `/function agni:test_all`; `/tick sprint 42000` to skip the half hour. The last line is
   `agni test_all: PASS 8/8 designs`.
6. To see a failure: break one wire next to an output pad and run that design's test again.
7. The CPU (world `redstone2`, placed at 16 -59 16 by `agni:cpu` of the installed pack
   `pack_final_fix1`): copy `D:/agni-ops/selftest/pack_cpu_lamps_test` to
   `<world>/datapacks/agni_selftest`, a folder of its own beside `datapacks/agni`. It has no tiles
   and 60 functions: `agni:test_pico_disp`, `agni:test_stop`, `agni:site_pico_disp` and 57 under
   `agni:zz/`, none with a name of `pack_final`, `pack_final_fix1` or `pack_final_v2`. `/reload`,
   `/function agni:test_pico_disp`: 24 minutes at normal speed, or `/tick sprint 29000`. The levers
   may be in any position when the test starts; it leaves `run` and `resetn` off. On a world
   placed by `pack_final_fix1` the test first prints a gray line (that pack records no build id);
   on one placed by `pack_final_v2` it checks the id (99623097).
8. `pack_final_v2` in place of `pack_final_fix1` (same tiles, same corner): replace the folder
   `datapacks/agni`, `/reload`. The build that stands need not be placed again;
   `/function agni:cpu_finish` checks one block of each of the 132 tiles and the 119 seam torches,
   writes the id and prints the closing message. `agni:cpu` on an empty world does the whole job.
   The labels of the older pack carry the tag `agni` only: `/kill
   @e[type=minecraft:text_display,tag=agni]` once before `agni:cpu` places the build again, or
   they stay beside the new ones.

## Files

| file | what |
|---|---|
| `tools/mc/selftest.py` | the generator: manifest -> data pack |
| `tools/mc/selftest_timing.py` | sign-off numbers into a manifest, with the schematic identity check |
| `tools/mc/mcfn.py` | the command interpreter |
| `tools/mc/selftest_check.py` | the checks of a pack of vector-tested designs |
| `tools/mc/selftest_check_free.py` | the checks of a design on its own clock |
| `tools/mc/loader.py`, `tools/mc/loader_check.py` | the loader of a large build and its checks (`tools/mc/README.md`) |
| `src/serve_cmd.rs` | `agni-pnr world-serve` |
| `<pack>/agni_selftest.json` | what the generator decided: periods, pads, levers, game ticks |
