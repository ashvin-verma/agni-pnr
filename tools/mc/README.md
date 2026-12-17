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
  `strict`, placement runs the normal updates. The file is the settled state, so they change
  nothing. `--strict` restores the old behaviour.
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
