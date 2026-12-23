# Designs in vanilla Minecraft (data pack)

`schem2pack.py` turns vanilla schematics from `agni-pnr export-vanilla` into a data pack. The pack
places each design in a singleplayer world with one command, so no mods or WorldEdit are needed.

```sh
agni-pnr export-vanilla --config farm/designs/adder4.yaml -n examples/adder4_synth.json -o out/adder4.schem
python tools/mc/schem2pack.py out/pack --jar "%APPDATA%/.minecraft/versions/26.4/26.4.jar" out/*.schem
# copy out/pack to <world>/datapacks/agni, then in game: /reload, /function agni:help
```

- **Functions:**
  - `agni:<design>` places the design with its minimum corner at `~2 ~1 ~2`. It also puts floating
    labels over the ports: inputs are green, clocks aqua and outputs gold. Input pads are levers.
  - `agni:all` places every design in rows.
  - `agni:clear_labels` removes the labels.
- **Tiles:** each design is cut into structure templates of at most 48 x 48 (x, z). The tiles are
  placed with `/place template`, which needs a world with commands enabled.
- **Version data from `--jar`:** the pack format (`pack_version.data_major`), the DataVersion
  (`world_version`) and the palette keys come from the game jar, read from `version.json` and from one
  of the game's own structure files.
  - The Minecraft Wiki documents the palette entries as `Name` / `Properties`.
  - The files inside the 26.4 jar use `id` / `properties`.
  - 26.4 places **air** for a `Name` / `Properties` palette. The command still reports
    "Placed template".
- **No `strict` by default:** `place template ... strict` (no block or shape updates) matches how
  sign-off loads the vanilla file. In 26.4 the client did not show the blocks it placed. Without
  `strict`, placement runs the normal updates. The file is the settled state, so inside a tile
  they change nothing. `--strict` restores the old behaviour.
- **Tile seams:** the updates do matter at a seam. A block that needs another block to stay (a
  wall torch, a lever, dust, a repeater) is removed by the game when that block is not there, and
  for a wall torch on a tile's edge it can be in a tile that the function places later.
  `schem2pack.seam_blocks` finds every such block of a schematic (any direction); each placing
  function sets the ones whose support comes later again after its last tile (`setblock ... keep`:
  only where the block is gone). The suite designs have none; the lamp CPU has 23.
- **Function files** are UTF-8 with LF line ends. Labels are summoned relative to the block the
  player stands in (`execute align xyz`), like the tiles.
- **`schem2pack.schem_id(schem)`** is a number (31 bits of a SHA-256 over size, block states and
  block entities) that names a schematic's content. A pack that places a build writes it into
  the world (score `#id_<design>` of objective `agni`) and the build's test refuses another id.
- `--keep-tiles` writes the functions for structure files that are in the pack already.
- **Tested** on 26.4 (data pack format 129, DataVersion 5136) with the 7 suite designs.

## Labels and worlds

- **Labels file:** `<design>.labels.json` next to the schematic (examples in `labels/`) can hold
  `title`, `desc`, `groups` (bus name -> label), `ports` (port bit -> label) and `areas` (label ->
  globs of port names). The pack shows a large title and description over the design, a group label
  over each bus, and one label per port bit. An area gets one big label just north of its pads, and
  those pads get no label of their own (for lamp digits, `place.pads` + `export.output_lamps`).
- **`make_world.py TEMPLATE NEW [floor_block]`** creates a flat creative world with commands on and
  the `file/agni` pack enabled. It copies an existing world's `level.dat` and `data/minecraft/*.dat`
  and rewrites the overworld generator in `world_gen_settings.dat` to `minecraft:flat` (bedrock,
  3 stone, a white concrete floor at y -60). Copy the pack to `<world>/datapacks/agni` afterwards.
  `nbtedit.py` is the lossless NBT reader/writer both scripts use.

## A clock for a clocked design

A clocked design's `clk` pad is a lever that sign-off flips at the published period and high time.
`clockgen.py` builds the vanilla clock generator that does it in the world (a repeater ring holding
one pulse, and a latch through which the lever starts and stops it between pulses only; ten
torches, one lever) and attaches it to the pad. Circuit, timing, the checks and the MCHPRS proof:
`docs/vanilla_clock.md`.

```sh
python tools/mc/clockgen.py gen --period P --high H --design RUN/X_maze_clocked.vanilla.schem -o clock.raw.schem
agni-pnr sim-world --schem clock.raw.schem --settle-out clock.schem
python tools/mc/clockgen.py merge RUN/X_maze_clocked.vanilla.schem clock.schem -o X.schem
```

- `P` and `H` are `qor.period` and `qor.high` of the run's `metrics.json`.
- `X.schem` + `X.ports.json` go to `schem2pack.py` like any design. The levers are `run` (the clock)
  and the design's other inputs; `clk` is listed as an output (gold label) where the clock enters.
- `clockgen.py wave TRACE --period P --high H --ports clock.ports.json` checks a `sim-world --watch
  clk` trace tick by tick: every pulse H wide, two rises P apart or more, never less, whatever the
  lever did.
- `clockgen.py torture clock.schem --bin agni-pnr -o DIR` moves the lever at every phase of the
  period (off or on for 1 tick up to more than P + H, and toggled eight times in a row), runs each
  case in MCHPRS on the interpreted engine and checks it that way, with vanilla's burnout rule.
  A minute for a 300 rt clock; run it on every generator you ship.
- `examples/rom/free_run.sh RUN OUT` does all of it for `pico_disp` and proves the result in MCHPRS
  (`labels/pico_disp.labels.json` is copied next to the merged schematic).
- In the world: `run` on, wait three clock periods, then `resetn` on. `run` is a pause switch: off
  stops the clock after at most one more whole pulse, on continues it. There is no rule about when
  or how fast to flip it.
- The merged sidecar's `clock` entry has the generator's numbers (`first_rise`: lever to the first
  edge at the pad; `box`: its blocks, which `loader.py` places in one tick).

## Loading a large design (`loader.py`)

`/function agni:<design>` places every tile in one tick at the player's feet. For a design of a
hundred tiles and more that stalls the game, and a tile whose chunks are not loaded is not placed
(the command fails without a word). `loader.py` turns a pack that `schem2pack.py` made into a
loader for one design:

```sh
python tools/mc/schem2pack.py PACK --jar .../26.4.jar OUT/pico_disp.schem
python tools/mc/loader.py PACK pico_disp --corner 16 -59 16 --name cpu \
    --ports OUT/pico_disp.ports.json --view-lamps --done "Flip CLOCK on, ..."
python tools/mc/loader_check.py --exe agni-pnr --pack PACK --schem OUT/pico_disp.schem \
    --corner 16 -59 16 --name cpu --no-drops --out OUT/check [--tests TESTS_PACK]
```

- `/function agni:cpu` force-loads the design's chunks (rectangles of at most 16 x 16 chunks, in
  chunk coordinates computed from `--corner`) and starts `cpu_wait`, which looks every `--poll`
  ticks (20) whether every chunk is loaded (`execute unless loaded`) and then starts
  `cpu_build_0`. After `--timeout` looks (90) it places anyway and says so.
- `cpu_build_0`, `cpu_build_1`, ... place `--batch` tiles (12) every `--gap` ticks (10); the last
  batch adds the labels (replacing those of an earlier run: they carry the tag `agni_<design>`).
  Everything is placed at fixed world coordinates (`--corner` = where the schematic's minimum
  corner goes), so it works from anywhere.
- **Seams.** `cpu_build_0` first sets the block that every seam torch hangs on
  (`schem2pack.seam_blocks`), so the game finds it when the torch's tile lands before the tile of
  its support. `cpu_seam` sets every seam block that is gone all the same.
- **"placed" is said only when it is true.** `cpu_finish` counts one block of every tile; if one
  is missing it says how many tiles are in place and to run `cpu_build_0` again. Then `cpu_seam`
  counts the seam blocks. Only then `cpu_done` prints the closing message (`--done TEXT` and the
  lever positions) and records the build for the self-test: its id (`#id_<design>`) and its
  corner (storage `agni:site`).
- **No function places everything at the player.** The loader removes `agni:<design>` (keeping
  what it read in `PACK/agni_loader.json`, so it can run again) and takes the design out of
  `agni:all`. In a pack with no other design `all`, `help` and `clear_labels` go too
  (`cpu_help`, `cpu_clear_labels` take their place), so the pack shares no function name with a
  pack of other designs in the same world.
- `--ports PORTS.json --view-lamps` (a design with `export.output_lamps`): the player is moved
  north of the lamps, looking south and down at them, to the lowest of a few viewpoints from which
  every lamp is in plain sight (rays cast through the schematic), onto a glass block.
  `pico_disp`'s digits are laid out for that reader (`examples/rom/pico_disp_pads.py --view north`).
- With `--ports` and a clock generator in the design, the tiles the generator touches all go into
  the first batch, so the generator is placed in one tick in its settled state.
- `loader_check.py` runs the pack in the command interpreter on an MCHPRS world: `agni:cpu` from
  an empty world to the closing message with the world equal to the schematic, chunks that load
  35 s late or one after another, chunks that never load (the red line, then the repair), a seam
  block and a tile block taken away, and with `--tests` the build's self-test on the placed
  world. The interpreter removes a block whose support is air when its tile lands
  (`mcfn.support_of`), as the game does; `--no-drops` asks that this never happens.

## Testing a build inside the game

`selftest.py` writes the pack of `schem2pack.py` plus a test of every design that the game runs
itself: `/function agni:test_<design>` flips the levers per vector of the design's `.tv` file on the
sign-off's schedule, reads the output pads and prints `PASS n/n` or the failing vectors;
`/function agni:test_all` runs every design, `/function agni:test_stop` stops and restores the
levers. How it works, what was checked in MCHPRS and what only the game can confirm:
`docs/mc_selftest.md`.

```sh
python tools/mc/selftest_timing.py --exe agni-pnr --in designs.json --out manifest.json --run-dir RUNS
python tools/mc/selftest.py out/pack --jar "%APPDATA%/.minecraft/versions/26.4/26.4.jar" --manifest manifest.json
python tools/mc/selftest_check.py --exe agni-pnr --pack out/pack --manifest manifest.json --version-json version.json --out out/check
```

- `selftest_timing.py` takes period, high time and input lead from `sim-mc-clocked --sta` and refuses
  them unless that run's schematic is block for block the one the pack places.
- `selftest_check.py` runs the pack's functions in `mcfn.py`, an interpreter of the commands the pack
  uses, on an MCHPRS world (`agni-pnr world-serve`): good builds must pass in four timing models,
  broken ones must fail.
- `--tests-only` writes the tests without tiles, to lay beside the pack a build was placed from. A
  manifest entry with `free_run` tests a design on its own clock (the CPU): clock period and high
  time every cycle, the displayed values and how many cycles each stays, every pad lamp against
  its pad. It pauses the clock with the `run` lever, waits for the generator to rest and starts it
  again; `selftest_check_free.py` checks such a pack (a light job also for the CPU).
- A pack of tests alone has `test_<design>`, `site_<design>`, `test_stop` and `zz/...`; no
  `test_all`. `test_stop` and the five functions `zz/init`, `go`, `go1`, `stop1`, `stop_run` are
  the same text in every pack of one generator version, so a designs pack and a tests pack in
  one world do not differ on a name they share. Regenerate both when the generator changes.
- In this pack `agni:<design>` and `agni:all` force-load the area before placing and record where
  each build stands and which build it is (`#id_<design>`); the tests need the place and check
  the id: a world that has another id is refused, a world with none gets a gray line.
- `agni:site_<design>` records a place only if it could read it back: for a position in a chunk
  that is not loaded it says so and keeps the old record.
- Force-loading: the test asks of every chunk whether it was forced before it adds its own, and
  removes exactly the others afterwards.
