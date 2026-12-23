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
`agni:site`); a manifest can give a fixed place (the CPU of `pack_cpu` stands at 16 -59 16). Builds
that were placed with the pack of `schem2pack.py` have no recorded place: place them again with this
pack, or record the corner by hand. A test of a design that has no place says so and does nothing.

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

1. **Find the build**: its corner from storage, into `agni:t {x, y, z, d, s}`.
2. **Force-load it**: `forceload add` in rectangles of at most 240 x 240 blocks, so one command never
   covers more than 16 x 16 = 256 chunks wherever the build stands. Chunks that were forced before
   the test stay forced after it (`forceload query` first).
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
design's restore.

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

The CPU of `pack_cpu` (`pico_disp`: picorv32, a decimal counter on four 7-segment digits) is not
driven vector by vector: it has a clock generator of its own and two levers, `run` and `resetn`
(docs/vanilla_clock.md). Its outputs are compared over time. A manifest entry with `free_run` makes
the same harness do that:

```json
{"designs": [{"name": "pico_disp", "schem": "final_l8_s1/pico_disp.schem", "tv": "examples/rom/pico_disp.tv",
              "free_run": {"run": "run", "reset": "resetn", "values": 3}}],
 "sites": {"pico_disp": [16, -59, 16]}}
```

The period and the high time come from the sidecar (`clock`: what `clockgen.py` built the ring for).
The expected outputs come from the RTL vectors (`pico_disp.tv`, one row per clock cycle): from the
cycle that takes reset in, the rows are cut into runs of equal outputs: `----` for 9 cycles, `0000`
for 14, `0001` for 8, `0002` for 8, ... The test:

1. force-loads, waits and checks the pads, as every test;
2. puts `resetn` and `run` off and waits P + H + 8 rt: the ring remembers a pulse for a period, and a
   lever that comes back sooner doubles the clock;
3. puts `run` on and looks at the wire beside the clock pad every game tick until it is high: the
   rise was in the tick before. No rise within two periods: FAIL;
4. from then on reads the clock four times a cycle, at the game ticks where a clock of exactly P and
   H must read low (the tick of the rise), high (a tick later), high (the tick of the fall), low (a
   tick later). Any other reading counts; the verdict line says `clock: period 324 rt and high 54 rt
   exact in each of N cycles` or FAIL with the count;
5. puts `resetn` on after the fall of cycle 3 (three periods of clock first);
6. reads the 85 pads in the tick of every rise (the state the last edge left, as sign-off samples)
   and follows the runs: the pads must equal the current run, or the next one. On a change the run
   that ended must have lasted exactly its cycles (the reset run is not counted: the lever is not on
   a clock edge), or the test says `0001 stayed for 7 cycles, 8 expected`. Pads that are neither
   print the cycle, the value that should show, the expected and the actual bits, and end the test;
7. ends when the run after the last value appears: `PASS 3/3`, each value shown for exactly its
   cycles. It then leaves the CPU stopped and in reset.

The comparison is cycle for cycle against the RTL without knowing which edge took reset in, and
it does not depend on when the levers moved. `values` sets the length: 3 values are 44 cycles of
324 rt, 30,110 game ticks: 25 minutes at 20 ticks per second, as long as the machine takes in a
sprint. The 1,023 chunks are force-loaded in 9 commands and polled on 1,120 columns per wait.
`"release": 0` in `free_run` is for a reset that is active high (the lever on holds the design).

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
  chunks per `forceload`, 65,536 commands per chain, asynchronous chunk loading, a view distance
  and a simulation distance around the player, and it records every command that would fail
  silently in the game (a write into a chunk that is not loaded, a read of a build whose chunks do
  not all tick).
- **Timing models**: the MCHPRS tick on even or on odd game ticks, and a command's change seen by
  the block ticks of its own game tick or one redstone tick later (the Wiki's order). Four models;
  the test must pass in all of them. The models bite: with the margins taken out (a combinational
  vector given exactly the raw STA period, a clocked pad read exactly `clk2out` after the edge) the
  two models without the lag still pass everything, and the two with it fail mult4 6/7, counter4
  8/11 and shift8 4/8.

`tools/mc/selftest_check.py` on the pack of the seven suite designs and the calculator
(`D:/agni-ops/selftest/pack1`, 40 checks, all ok, 2 minutes; log in `D:/agni-ops/selftest/check_full`):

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

`tools/mc/selftest_check_free.py` on the CPU (`D:/agni-ops/selftest/check_cpu`, 6 checks, all ok),
with the real `D:/agni-ops/mc/pack_cpu` as the base pack and the tests-only pack
`D:/agni-ops/selftest/pack_cpu_test` over it:

- `pack_cpu`'s own `agni:cpu` places 132 tiles; the 1,418,094 blocks in the world equal the merged
  schematic (`D:/agni-ops/cpudisp/final_l8_s1/pico_disp.schem`).
- `agni:test_pico_disp`, the player 9,000 blocks away: `PASS 3/3` (0000 for 14 cycles, 0001 and 0002
  for 8), `clock: period 324 rt and high 54 rt exact in each of 44 cycles`, 30,110 game ticks, every
  one of the 15,055 redstone ticks on the interpreted engine, 0 burnouts. The chunks `agni:cpu` had
  forced stay forced; the CPU is left stopped and in reset.
- With a wire beside a segment pad removed: FAIL in the first cycle that is compared, with the
  expected and the actual bits. With one repeater of the clock ring a tick shorter: FAIL, `clock: 88
  reads off a clock of period 324 rt, high 54 rt, in 44 cycles`. Repaired: PASS again.

The same checks on a small design made for it (counter4 with a clock generator of 60 rt from
`clockgen.py`, reset active high; `D:/agni-ops/selftest/free`): 6 of 6 in each of the four timing
models.

`cargo test serve_cmd`: the world server's `setblock` powers the wire beside a lever like a click,
`lag` delays what it schedules by one redstone tick, an identical state changes nothing, `strict`
updates nothing.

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
6. **The CPU's clock ring** at the game's own tick order (the four reads per cycle answer it), and
   whether a 1,023-chunk build keeps ticking as one piece under `/tick sprint`.
7. **`/tick freeze`** is not covered.

## In the game, step by step

1. Copy `D:/agni-ops/selftest/pack1` to `<world>/datapacks/agni_selftest` and remove (or disable) the
   old `agni` pack of that world: both define `agni:<design>`. A new flat creative world is simplest.
2. `/reload`. Look at the log (`logs/latest.log`) for errors that name `agni:`; type
   `/function agni:test_` and check that tab completion offers the eight designs, `test_all` and
   `test_stop`.
3. Stand on open ground: `/function agni:all`. Chat ends with `agni: placed every design`.
4. `/function agni:test_xor_gate` first: 72 game ticks. `agni test xor_gate: PASS 4/4`, or a
   `harness:` line (item 2 above), or failing vectors.
5. `/function agni:test_all`; `/tick sprint 42000` to skip the half hour. The last line is
   `agni test_all: PASS 8/8 designs`.
6. To see a failure: break one wire next to an output pad and run that design's test again.
7. The CPU (world `redstone2`, placed by `pack_cpu` at 16 -59 16): copy
   `D:/agni-ops/selftest/pack_cpu_test` to `<world>/datapacks/agni_selftest` (it has no tiles and
   does not replace `pack_cpu`), `/reload`, `/function agni:test_pico_disp`, `/tick sprint 33000`.

## Files

| file | what |
|---|---|
| `tools/mc/selftest.py` | the generator: manifest -> data pack |
| `tools/mc/selftest_timing.py` | sign-off numbers into a manifest, with the schematic identity check |
| `tools/mc/mcfn.py` | the command interpreter |
| `tools/mc/selftest_check.py` | the checks of a pack of vector-tested designs |
| `tools/mc/selftest_check_free.py` | the checks of a design on its own clock |
| `src/serve_cmd.rs` | `agni-pnr world-serve` |
| `<pack>/agni_selftest.json` | what the generator decided: periods, pads, levers, game ticks |
