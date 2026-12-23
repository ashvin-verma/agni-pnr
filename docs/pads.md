# Pinned pads and pad lamps: a display you can read (2026-12-17)

Code: `pin_pads`, `Placement::open_sky`, `PinnedPad` in `src/placer/mod.rs`; `slim_pads` and the
open-sky block in `route_guarded`, `pin_claim_cells` in `src/router/mod.rs`; `ExportOpts`,
`lamp_blocks`, `Placed::Lamp` in `src/export/mod.rs`; `lamp_sources`, `check_pads` in
`src/drc/mod.rs`; step 7 in `src/lvs/mod.rs`; `McSim::lamp_states` in `src/sim/mc.rs`.
Tests: `src/pads_tests.rs`. Demo: `examples/demo/calc.*`.

Keys: `place.pads`, `place.pad_clearance`, `export.output_lamps`, `export.input_lamps`.
Rules: `DRC.PAD.1`, `ERC.LAMP.1`, `LVS.LAMP`.

All of it is off by default. Without `place.pads` and the lamp keys every design places, routes
and exports exactly as before (the 7-design suite and p11 are bit-identical, section 4).

## 1. Pinned pads (`place.pads`)

By default every port bit gets a pad on the port row: z = -5, 4 apart, in port order
(docs/port_strip.md). `place.pads` takes chosen port bits off the row and puts each where the
design wants it, so that output pads can form a picture: the segments of a digit.

```yaml
place:
  pads:                      # the map itself ...
    "seg[0]": [22, -26]      # port bit: [x, z]
    "seg[1]": [24, -24]
    "d[3]":   [16, -5]
  # pads: examples/demo/calc.pads.json    ... or the path of a JSON file with the same map
```

- **Coordinates** are placement coordinates: x east from the die's west edge (the first cell
  column is x 0), z south, the first cell row at z 0, the port row at z -5. A pinned pad is on
  layer 0 (y 0, the level of the port row) and must be on or north of the port row: **z <= -5**.
  North of the row there are no cells, so a pad field of any shape fits there. The die and the
  routing grid grow to hold it (the grid is the bounding box of cells and pads plus a margin).
- **Names** are port bits as in the sidecar and the test vectors: `name[i]` for a bus, `name`
  for a single bit. An unknown name is an error that lists the port bits.
- **Unlisted pads stay on the row.** The row closes up: the remaining bits are dealt 4 apart
  from x 0 in port order, as if the pinned ones did not exist. The die is no wider than the
  remaining row needs.
- **Several ports on one signal** (`assign seg_a0 = s, seg_a1 = s, seg_a2 = s;`) are several
  pads on one net. They may touch, and that is how a segment longer than one lamp is made.
- **A constant output** has no pad (docs/lvs.md); pinning it only logs a warning.

### What a pad reserves

| pad | reserves | why |
|---|---|---|
| on the port row | its block and support, and the lane x, z-2 .. z+1 of its column | the row's pads stand shoulder to shoulder; the lane is the pad's way out (unchanged) |
| pinned input (a lever in the world) | the same lane | the first hop off a lever must be flat (`ERC.DRV.1`), so a lever needs a reserved flat exit: a foreign wire diagonal to the pad already blocks two of its four. Measured on calc (row placement, pad field at x 10): with only the lever's own block reserved 3 to 7 nets stayed unrouted at the first spacing, with the lane none |
| pinned output | its own block and its support only | pads of a display stand one or two blocks apart; lanes there would overlap and seal each other. An output pad can be entered from any side or from below |

Isolation is unchanged: no foreign wire comes within one block (cardinal, y -1 .. +1) of a pad,
its support or its lane.

### Open sky (`place.pad_clearance`, default 3)

Nothing is routed above a pinned pad. For a pinned **output** pad the same holds for every column
within `pad_clearance` blocks of it (x and z): above pad level those columns are closed to all
nets, up to the top of the grid. A pinned **input** pad keeps only its own column open (a lever
has to be reached, not read from a distance).

Without this the router is free to run wires and their support stone over the pads and two to
five blocks high all around them: the lamps then sit at the bottom of shafts and can only be seen
from straight above. With it the lamps are the highest blocks of the display, and wires near them
are at pad level or below.

Consequence for the route: a wire reaches a pinned pad at pad level or from below (y -3 passes
under pads freely), never down a staircase. `DRC.PAD.1` (PRACTICE) reports any block above pad
level in the open sky.

### Rules checked at placement (errors, `pin_pads`)

- the name is a port bit of the netlist;
- z <= -5;
- no two pads on one block;
- what two pads of **different nets** reserve never touches (same block or flat neighbours).
  For two output pads that means: not neighbours; a diagonal or one block between them is
  enough. An input pad and a port-row pad count with their lane;
- with stacked layers (`place.layers` > 1): the open sky of a pinned pad must not cover the lane
  of a port-row pad of an upper layer.

### Laying out a display (what the calc demo needed)

- **Segments one block apart** from the next segment, lamps of one segment touching. A digit of
  three-lamp segments is 5 wide and 11 tall; 5 free columns between two digits.
- **Levers 4 apart** (their lanes need the room, like the port row).
- **Use the annealer** (`place.engine: anneal` under `flow`, `--anneal` for `sim-mc` and
  `export-vanilla`; `place.engine` is read by `flow` only). It pulls the cells to the pads. With
  it calc routes at the first or second spacing of the small-design ladder at all five x
  positions tried for the pad field (0, 10, 20, 30, 46), with the display's bottom row 5 rows
  and 11 rows north of the lever row, in a few seconds. On the plain row placement the same
  design needs 1.7 times the wire (6519 against 3807 blocks, 11 rows), and an earlier version
  of the pad field (5 rows, one more lamp) failed the first spacing at 2 of 5 positions; a
  failed spacing cost one to two minutes of negotiation there.
- **Put the pad field over the cells** (x between 0 and the die width).
- Output nets reach the display at pad level or below, so near a display they cannot use the
  layers above. A display right behind the lever row is the tightest case: its nets pass
  between the levers' lanes or under them (y -3).
- A design whose pads are all pinned has no port row, so its die is no longer as wide as the
  row would be (calc: 128 x 128 die).

### Other paths

- `place.engine: gpl`, `place-export`, `place.init`: every placement path takes the pad positions
  from `place()`, so pinned pads reach gpl as fixed terminals at their pinned (x, z) and come
  back unchanged. `deal_port_layers` (3 or more layers) only re-deals pads that share a column
  of the port rows; a pinned pad is alone in its column.
- `--fabric lattice`: not supported, the lattice fabric places its own pads. `place.pads` or a
  lamp key with it is an error.
- Not tried: a pinned clock pad, clock trees (`route.clock_tree`) over an open-sky zone (the tree
  layers are closed there too).
- Pinned pads with stacked layers, tried on `pico_disp` (84 pinned output pads in a 35 x 11 lamp
  field, `farm/designs/pico_disp_lamps.yaml`, docs/cpu_display.md section 6): 6 layers seed 1
  and 8 layers seed 2 pass the full bar; 8 layers seeds 1 and 3 leave 1 net unrouted and 4
  layers seed 1 leaves 3 (on 8 layers seed 1 the net of one lamp segment, three pads on the
  side of a digit that faces the next one). Try another seed or stack height before anything else.

## 2. Lamps (`export.output_lamps`, `export.input_lamps`)

With `export.output_lamps` the support block under every output pad is a
`minecraft:redstone_lamp` instead of stone: lit while the output is 1. `export.input_lamps` does
the same under every input pad: the lever stands on a lamp that is lit while the lever is on. Both
work with or without `place.pads`.

The lamp is part of the signed-off artifact: `assemble_layout` places it (`Placed::Lamp`), so the
DRC deck, the raw export, the settled vanilla export, LVS and MCHPRS all see it. The sidecar
lists the lamps (`lamps`: port bit -> position, the block under the pad); a sidecar without lamps
has no such key and is byte-identical to before. A constant output has no pad and gets no lamp.

### The lamp

MCHPRS (the fork the sign-off runs, `redstone_lamp_should_be_lit` in `crates/redstone`) and
vanilla (Minecraft Wiki, "Redstone Lamp") agree on everything the flow relies on; measured in
`pads_tests::lamp_in_mchprs`:

| behaviour | MCHPRS | vanilla (wiki) | consequence |
|---|---|---|---|
| a lamp is an opaque full block and conducts like one | `is_solid`, `is_cube` | "acts like an opaque block ... conducts redstone power" | dust and levers stand on it as on stone; in the electrical model it is a solid (`Blk::Solid`), and a lever on a lamp powers the dust beside it exactly as on stone (measured: 15) |
| lit by dust on top of it or pointing at it, a repeater or comparator facing it, an adjacent power component | lit when any of the 6 neighbours gives it power | the wiki's activation list | the pad's own dust (or lever) lights it |
| lit by an adjacent **powered block** | a solid neighbour passes on what powers it, dust on top included | "an adjacent powered block" | **a lamp face to face with a dust-powered lamp lights too** (measured), and so does a lamp beside any block with powered dust on it. Lamps of two nets must never touch |
| a lit lamp is not a power source | its neighbour's neighbour stays dark (measured) | not listed as a power component | lamps do not chain |
| on at once, off 2 redstone ticks later | scheduled tick, delay 2 | "activates instantly, but takes 4 ticks to turn off" (Java, game ticks) | the display lags a falling output by 2 rt; nothing reads a lamp |

Why lamps of different nets cannot touch in a routed design: pads of different nets are never
neighbours (the placement rule above; row pads are 4 apart), and the isolation ring keeps every
foreign wire and its support one block away from a pad and from the block under it. The lamp only
replaces that block.

### Checks

- **Palette**: `minecraft:redstone_lamp` is in `VANILLA_PALETTE` (`VAN.BLK.1`).
- **DRC** `ERC.LAMP.1` (HARD): everything that can light a lamp (`Layout::lamp_sources`: dust on
  top or pointing in, a diode facing it, an adjacent torch or lever, and whatever powers a solid
  next to it) must be on the pad's net.
- **LVS** (docs/lvs.md): a lamp outside the cells is explained only directly under a pad the
  sidecar lists under `lamps`; any other lamp is `LVS.BLOCK.UNEXPLAINED`, a listed lamp that is
  missing or not under its pad is `LVS.PORT`. `LVS.LAMP`: everything that can light the lamp,
  other than the pad itself, must be reached from the driver of the pad's net and from no other
  driver. The pad's own connection is the ordinary open / short check.
- **MCHPRS** (`sim-mc`, `McSim::run_test_vector`): after every vector each lamp must be lit
  exactly when its pad is powered; a wrong lamp fails the vector as `lamp(<port>)`. `sim-mc`
  prints the lamps, the wrong states, and how many lamps the vectors showed both lit and dark.
- Fault injection (`pads_tests`): a foreign repeater facing a lamp gives `ERC.LAMP.1` and
  `LVS.LAMP`; a block in the open sky `DRC.PAD.1`; a lamp turned to stone or listed under the
  wrong pad `LVS.PORT`; lamps missing from the sidecar and a stray lamp `LVS.BLOCK.UNEXPLAINED`;
  a lamp forced to the wrong state fails `lamp_mismatches`.

A lamp changes no logic and no timing: it is not a consumer, and it replaces a block that was
already a conductive solid. The lamp keys are export options, so the route is the same with and
without them. sevenseg with lamps under all 11 pads of its port row: 0 HARD, LVS PASS, 5/5
vectors, 11 lamps right.

## 3. The demo: `calc`

`examples/demo/calc.v`: A[3:0] and B[3:0] on levers, sum = A + B (0 .. 30) in decimal on two
7-segment digits. Binary to BCD (compare with 10, 20, 30), two decoders, leading zero blanked.
Every segment is three output ports on one signal, so three lamps. The tens digit shows blank,
1, 2 or 3; its segment f is never lit, would be a constant output without a pad, and has no
port. 65 cells, 73 nets, 8 levers, 39 output pads on 11 nets (tens a, d and g are one signal).

`gen_calc.py` writes the pad map (`calc.pads.json`), all 256 vectors (`calc.tv`) and the names
for the data pack tool (`calc.labels.json`: title, description, a name per port):

```
z -20        .aaa.     .aaa.       tens digit (no f), ones digit
             ....b     f...b
             ....b     f...b
             ....b     f...b
             .....     .....
             .ggg.     .ggg.
             .....     .....
             e...c     e...c
             e...c     e...c
             e...c     e...c
z -10        .ddd.     .ddd.

z  -5   A8 A4 A2 A1    B8 B4 B2 B1     levers at x 46 .. 78, most significant bit on the west
```

```sh
agni-pnr flow --config examples/demo/calc.yaml --run-dir RUN      # route, sign-off, 256 vectors in MCHPRS
agni-pnr export-vanilla --anneal --config examples/demo/calc.yaml -n examples/demo/calc_synth.json -o OUT/calc.schem
```

Result (2026-12-17, defaults, spacing 4): 0 failed nets, 3779 wire blocks, 210 repeaters, 0 HARD
DRC, LVS PASS (162/162 connections), 256/256 vectors in MCHPRS, 47 lamps with 0 wrong states
and every lamp seen both lit and dark, at most 4 turn-offs per torch in 30 rt (vanilla burns at
8), 122 x 10 x 84 blocks. `flow` and `export-vanilla` give the same file. It is the settled
state with all levers off, so it shows " 0".

Not in the display: the data pack tool floats a name over every pad, which is right for levers
and wrong for 39 lamps; it needs a way to leave the names of a display out.

## 4. What stayed the same

- 7-design suite: routes identical to the baseline (`farm/suite.yaml`).
- p11 (picorv32, macro register file): `route_state_hash` 6c0f20dd73808367.
- The pin-claim code for row pads, the port strip and the sidecar of a design without lamps are
  untouched; the new router code runs only when `Placement::pinned` is not empty.
