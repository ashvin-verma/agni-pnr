# A vanilla clock for a signed-off design

Branch `cpu-display` (2026-12-17). Sign-off drives the clock pad from a harness: a lever flipped
at the published period P with the hold-planned high time H (docs/signoff.md). In a vanilla
world nobody flips that lever. This note is the clock generator that does, where it lives in the
flow, and its proof in MCHPRS. The example is `pico_disp` (docs/cpu_display.md).

## 1. Where it belongs: beside the chip, not in the netlist

The generator is a generated structure (`tools/mc/clockgen.py`), built after sign-off from the
run's `metrics.json` (`qor.period`, `qor.high`) and attached to the clk pad of the run's
`<stem>.vanilla.schem`. It is not part of the compiled design, for four reasons:

- **P and H are results of sign-off.** P = ceil(raw STA x 1.10) and H comes from the hold plan of
  the routed design. A generator inside the netlist would have to be sized by the sign-off of the
  design that contains it.
- **Sign-off needs the pad.** STA, the hold plan, both sign-off runs and the burnout windows drive
  clk from outside and time everything against that lever. A design that clocks itself cannot be
  run at two speeds, cannot be swept, and has no cycle the harness can count.
- **It is not synchronous logic.** A ring that holds a pulse is a loop with no flop in it: STA,
  LVS and the gate model have nothing to say about it. It needs its own proof (section 4), which
  is cheap because the structure is 300 blocks.
- **The signed-off file stays the signed-off file.** The merge changes one block of the design
  (the clk pad's lever becomes a stone) and adds blocks only where the design has air; it checks
  both (section 3). Everything sign-off measured is still what is in the world.

So the flow is:

```sh
agni-pnr flow --config farm/designs/X.yaml --run-dir RUN          # sign-off: qor.period, qor.high
python tools/mc/clockgen.py gen --period P --high H --design RUN/X_maze_clocked.vanilla.schem -o clock.raw.schem
agni-pnr sim-world --schem clock.raw.schem --settle-out clock.schem   # the settled state, as for a design
python tools/mc/clockgen.py merge RUN/X_maze_clocked.vanilla.schem clock.schem -o X.schem
python tools/mc/schem2pack.py PACK --jar ... X.schem              # X.schem + X.ports.json (+ X.labels.json)
```

The merged schematic has two levers, `run` (the clock) and the design's own `resetn`.

## 2. The circuit

A ring of repeaters whose total delay is P holds one pulse H wide. Flat, one level, repeaters /
dust / stone / four wall torches / one lever (all inside `VANILLA_PALETTE`):

```
    return row   <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- .
    R                                                                              ^
    S1 < . T4 S4 < < < < < < < < < < < < < < < < < <  (H line)  . run wire        ^
    T1                                                          L lever           ^
    .                                                           .                 ^
    S2 < . T0 S0 < < < < < < < < < < < < < < < < < <  (delay 1) .                 ^
    T2                                                                            ^
    X  -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> .
    v   out column (repeaters) down to the stone on the clk pad
```

- T0 = NOT run ("stop"), behind N repeaters at delay 1. T4 = NOT (run after the H line: N
  repeaters, H + N - 1 rt in all).
- T1 = NOR(ring, T4). T2 = X = NOR(T1, stop) = (ring OR NOT run_delayed) AND run.
- Every gate input is a repeater pointing into the torch's stone, except T1 -> S2, which is one
  dust between the torch and the stone (the library's NOT -> NOT pattern). No dust has to point
  sideways into a block, no repeater is locked, and no two diodes face each other.

Timing, lever on at tick 0 (measured, section 4):

| event | tick |
|---|---|
| stop released at S2 (N repeaters, T0, 1 repeater) | N + 2 |
| X rises (T2) | N + 3 |
| the H line lets go of S1 (H + N - 1, T4, 1 repeater) | H + N + 1 |
| T1 on, X falls | H + N + 2, H + N + 3 |
| the pulse is back at S1 (ring repeaters: P - 2 rt) | N + 3 + P - 2 |
| X rises again (T1, T2) | N + 3 + P |

The first pulse is H wide because the H line is H + N - 1 long; every later one is the same pulse
after another turn of the ring (a repeater keeps the width of any pulse at least as long as its
delay, and gaps likewise: H >= 4 and P - H >= 4 are checked; signed-off designs have H >= 54 and
gaps of 230 and more, far from that limit). The ring has M = 2W + 7 repeaters
whose delays add up to P - 2 (any P from M + 2 to 4M + 2: odd periods too), N = ceil((H - 1) / 3).
For P = 322, H = 54: 129 repeaters, 39 x 2 x 19 blocks.

Lever off: stop holds X low from N + 3 ticks later and the pulse in the ring dies at T2.

**The vanilla rules** (docs/vanilla_compat.md). The design's DRC does not see the generator, so
`clockgen.lint` asserts the structural ones on every generator it builds:

| rule | the generator |
|---|---|
| VAN.BLK.1 palette | stone, dust, repeaters, wall torches, one lever |
| DRC.SUP.1, VAN.SUP.2 supports | dust, repeaters and the lever stand on stone; the four wall torches hang on stone |
| VAN.STACK.1 dust on dust | one level |
| VAN.PRI.1 head-on diodes | none: repeaters run in lines, and every turn goes through a dust |
| VAN.PRI.2 lock races | no diode points into a repeater's side, so nothing is ever locked |
| dust shape (audit 5) | every dust lies between a source and a repeater's back, except the one that feeds S2: a straight line from T1 with nothing beside it (the library's NOT -> NOT pattern) |
| same-tick order (audit 9) | no gate has two inputs that change in the same tick: after the first pulse the H line and the stop row are constant, and each gate follows the ring alone |
| burnout (VAN.BURN.2) | T1 and T2 turn off once per period, T0 and T4 once per lever flip. Measured: at most 1 turn-off per torch in 30 rt (vanilla burns at 8) |
| initial state (audit 13) | settled like a design (`sim-world --settle-out`), and every run below loads the settled file with no priming |
| chunk loading (audit 14) | `merge` writes the forceload function for the grown box |

**Two rules of use**, both measured (section 4):

1. **Restart: leave the lever off for at least P + H ticks** (one clock period and a bit; "a
   minute" covers every design so far) before switching on again. The ring is a memory: switched
   on while the old pulse is still in it, it carries two pulses and the clock runs at a multiple
   of its rate until the lever has been off that long.
2. **Stopping can cut one pulse short** (the lever is not synchronized to the ring). A short high
   time is a hold violation for the falling-edge-launch flops, so the state after a stop is not
   trusted: hold reset when the clock is started again (the startup sequence does).

## 3. Attaching it to the pad

Sign-off's clock is the lever on the clk pad: it powers the dust beside it at 15 in the tick it
flips. The merge keeps that exactly:

- the lever becomes a **stone**, strongly powered by the last repeater of the out column, so the
  pad's dust neighbours still get 15 in the tick the clock edge arrives. Documented on both sides:
  an active lever "powers any adjacent redstone dust (including beneath the lever) to power level
  15" and "strongly powers its attachment block" [W: Lever#Behavior]; "a conductive block powered
  by a redstone repeater is called strongly-powered" and "a strongly-powered conductive block can
  power adjacent redstone dust, as well as other redstone components" [W:
  Redstone_Repeater#Signal_transmission]. The two differ in what they reach above and below,
  which the checks below close;
- the out column is a straight line of repeaters from two cells outside the design's box to the
  pad: inside the box the clock adds only repeaters and their supports, no dust;
- the rest of the generator sits outside the box at the pad's level, two empty cells from it.

**Which side.** The pad row is 8 rows inside the box on a tiered design, and a long net sometimes
runs through the rows north of it at the pad's level (two of the six pico_disp runs). `gen
--design` fits the generator to the routed design: the out column comes from the **north** (the
drawing above, the body north of the box and east of the pad's column), or, when that column is
not free, from the **west** (the same circuit mirrored in the x = z diagonal: the out column runs
east along the pad row, the body lies west of the box). The first side that passes every check
below is taken; with no free side `gen` stops and says what is in the way. (A clk pad far from
both edges would need a routed feed; the placer puts clk first in the port row, so it is not.)

The checks (`clockgen.attach`, run by `gen --design` on the raw generator and again by `merge` on
the settled one) refuse the file unless:

- the pad holds a lever, and nothing is above it (a powered stone feeds what is above it; the
  lever did not);
- nothing but stone or air is beside the pad's support block (the lever powered its support; the
  stone does not);
- every cell the clock occupies is air in the design, and no new stone sits on design dust (it
  would cut a staircase connection);
- no design block touches a clock block: beside it, above or below it, or one level up or down
  beside it (the pad itself excepted: its dust neighbours are the clock net);
- the design's blocks differ from the signed-off file only in the cells the clock occupies.

The sidecar of the merged file lists the levers `run` and `resetn` (`clk` is now an output: the
last repeater of the out column) and the clock's parameters.

## 4. Proof in MCHPRS

`agni-pnr sim-world` (src/world_cmd.rs) runs a schematic as it stands: loaded unprimed, the way
sign-off loads the vanilla deliverable, with scripted lever flips, and records port levels at
every tick (`--watch`) or at sample ticks (`--sample`). There is no netlist and no harness clock.
`examples/rom/free_run.sh RUN_DIR OUT` runs all of the following for a `pico_disp` flow run.

**The generator alone** (`clockgen.py wave` on a `--watch clk` trace, every tick):

| P / H | blocks | result |
|---|---|---|
| 449 / 70, 450 / 65, 351 / 58, 601 / 110, 523 / 89, 300 / 4, 97 / 31, 60 / 10 | 82 to 230 repeaters | 31 pulses, lever off mid-run, on again 3 periods later, 7 more: every period P, every pulse H, on the interpreted engine and on redpiler (identical traces); at most 1 torch turn-off in 30 rt (2 at H = 4) |
| 322 / 54 (pico_disp, 4 layers, seed 1) | 129 repeaters | 100 periods: period 322, high 54, first rise 31 rt after the lever |
| 322 / 54, lever off at 46 phases of the clock, on again P + H (+0, +1, +5) later | | 138 runs: all clean |
| 322 / 54, lever off for 100 rt (less than P) | | two pulses in the ring, period 161: the restart rule |

**The design on its own clock** (the merged schematic, two levers; `pico_disp_check.py`), on four
routed runs of pico_disp: 322 / 54 and 456 / 68 from the north, 286 / 54 and 324 / 54 from the
west (docs/cpu_display.md section 5 has the numbers). Checked in every cycle: clk at the pad is
0 / 1 / 1 / 0 at T + kP - 1, T + kP, T + kP + H - 1, T + kP + H (rise and fall exact to the
tick); the 84 segment pads, read one tick before each rising edge as sign-off reads ports, show
the values of `pico_disp.exp`; and from the edge that takes resetn in, every pad equals the RTL
vectors cycle for cycle. The reset lever is released at every phase of the clock in turn. All
four pass, with 0 burnouts on the interpreted window (design and generator together).

Not covered by this proof: the items marked [U] in docs/vanilla_compat.md (vanilla behaviour
without documentation), which the design itself shares, and the real game: nothing here was run
in Minecraft. The generator's constructs are the cells' own (repeater chains, a torch on a
repeater-powered stone, dust between a torch and a stone, a lever beside dust) plus one: the
repeater-powered stone that feeds the pad's dust, documented as quoted in section 3. Repeaters
pass the pulse unchanged because it is longer than any delay: a repeater "increases the length of
any shorter on-pulse to match the length of the repeater's delay" and "suppresses any shorter
off-pulse" [W: Redstone_Repeater#Signal_delay], and neither happens to a pulse of 54 rt or a gap
of 230 rt at delays of 1 to 4.

## 5. Starting the design in the world

0. Force-load the build (`<out>.forceload.mcfunction`, written by `merge`, run positioned at the
   paste point). The generator and the design have to tick together, and a build larger than the
   simulation distance only runs in part.
1. Place the merged schematic. Both levers are off: `resetn` off = the design is held in reset.
2. Switch `run` on. The first clock edge follows within a few seconds; after the third edge the
   design shows its reset state (pico_disp: `----`).
3. Switch `resetn` on, at any moment. It is taken in by the next clock edge or the one after.
4. To stop: `run` off. To start again: wait at least one period + high time (a minute), `resetn`
   off, `run` on, wait three edges, `resetn` on.

One clock period is P redstone ticks = P / 10 seconds at 20 TPS (`/tick rate` and `/tick sprint`
speed the world up; the generator and the design run on game ticks, so nothing changes for them).
