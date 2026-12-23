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

A ring of repeaters whose total delay is P holds one pulse H wide, and a latch decides when a
pulse may be put in and when it is taken out. Flat, one level, repeaters / dust / stone / ten
wall torches / one lever (all inside `VANILLA_PALETTE`):

```
    return row   <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- <- .
    R    D' line -> -> -> -> -> -> -> -> -> -> -> -> A < . nL B < L > . .                  ^
    S1 < . T4 S4 < < < < < < < < < < < <  (H line)  .  ta              .                   ^
    T1                                              .  . > C tc . D < . tr Rs . tq Q < < < Q tap
    .                                               .        .      td                     ^
    S2 < . T0 S0 < < < < < < < < < < < <  (delay 1) . . . <  . . . .                       ^
    T2                                           run wire      R wire                      ^
    X  -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> -> .
    v   out column (repeaters) down to the stone on the clk pad
```

**The ring and its gate** read R, the run wire:

- T0 = NOT R ("stop"), behind N repeaters at delay 1. T4 = NOT (R after the H line: N repeaters,
  H + N - 1 rt in all).
- T1 = NOR(ring, T4). T2 = X = NOR(T1, stop) = (ring OR NOT R_delayed) AND R.
- R rises: X rises N + 3 ticks later and stays high until the H line lets go, one pulse H wide
  (the H line is H + N - 1 long). The pulse goes round the ring (out row, east column, return
  row: repeaters of P - 2 rt in all, plus T1 and T2) and comes back through the gate every P
  ticks for as long as R is high. R low: stop holds X low, and a pulse that arrives dies at T2.

**R is not the lever.** Wired straight to the lever, that gate would cut a pulse short when the
lever goes off mid-pulse (a high time of 1 .. H - 1 rt is a hold violation for the flops that
launch on the falling edge), put a second pulse into the ring when the lever comes back on
before the old one has died, and make a start pulse as short as the lever was off. The first
version of this generator did all three and asked the player to follow two rules. Now R is a
latch (the torches tc and td on the blocks C and D) that the lever L can move at two moments
only:

- **set:** R rises when L is on and D' is low. D' is the end of the H line, brought back east
  along the row under the return row (N + 2 repeaters, Dr ticks). It is low only when R has
  been low for H + N + Dr ticks: the H line has run empty and a killed pulse has left the
  gate. Then exactly one pulse is injected, however short the lever was on (the set pulse
  reaches the latch through a delay-4 repeater: a sliver becomes 4 ticks, which latches).
- **reset:** R falls when L is off while the pulse passes the **Q tap**, a dust in the east
  column that the pulse's front leaves `lead` ticks before it is back at the gate. The gate is
  shut before the front arrives, so the pulse dies whole.

Everything the lever does between those moments is not seen:

| the player | the clock |
|---|---|
| lever on, from rest | first rise at the pad N + K + 15 rt later (K = out column), then every P |
| lever off | at most one more whole pulse (one that had passed the tap), then none |
| lever on again before the pulse was killed | goes on as if nothing had happened: the next rise is P after the last |
| lever on again after the kill | starts anew once the H line is empty: at most `lockout` + N + K + 15 rt |
| a flick (on and off within a tick), chatter | each set is one whole pulse; the lever reaches the gates through delay-4 repeaters, so it changes at most once in 4 ticks |

So there is **no rule of use**: every pulse at the pad is H wide and two rises are never less
than P apart, whatever the lever does. The design never sees a short pulse or a short period,
which is all a synchronous design needs to keep its state: **the lever is a pause switch**, and
reset is needed only after placing.

**Where the tap goes.** `plan()` places the tap and sizes the D' row from three inequalities,
each with 8 ticks or more to spare (C = repeaters of the tap's row, 1 in a ring of this size):

| inequality | why |
|---|---|
| lead >= H + N + 22 + C | a reset as late as the pulse's tail at the tap has shut the gate (tap row, tq, tr, the reset repeater 4, td, the R wire repeater, the stop row N, T0 and its repeater) before the front arrives |
| lead <= H + 2N + Dr + 7 | a killed pulse has left the gate before a new start pulse ends (R rises again `lockout` = H + N + Dr + 5 after it fell) |
| lead <= P - H - Dr - 10 | a pulse reaches the tap only when D' has long been high: a reset finds the H line full, so the next set waits for it to run empty, and set and reset never meet at the latch |

For P = 302, H = 54: N = 18, Dr = 70, lead = 131, lockout = 147; 42 x 2 x 12 blocks + the out
column, 151 repeaters + K. The two halves of the ring (out row to the tap: P - 2 - lead; tap to
the gate: lead) each have W + 3 repeaters of delay 1 to 4, which bounds the period: from
2H + 2N + 35 (179 for H = 54) to about five times the largest lead (850 for H = 54). `gen`
refuses a period outside that range and says which bound.

Timing, lever on at tick 0 from rest (measured, section 4):

| event | tick |
|---|---|
| L at the gates (the lever's repeater, 4) | 4 |
| set at the latch (nL 1, repeater 1, ta 1, the set repeater 4) | 11 |
| the run wire (C is strongly powered: its dust is the R wire; one repeater) | 12 |
| stop released at S2 (N repeaters, T0, 1 repeater) | N + 14 |
| X rises (T2) | N + 15 |
| the H line lets go of S1, T1 on, X falls | H + N + 15 |
| the pulse passes the tap | N + 15 + P - 2 - lead |
| X rises again | N + 15 + P |

Every later pulse is the first one after another turn of the ring (a repeater keeps the width
of any pulse at least as long as its delay, and gaps likewise: H >= 4 and P - H >= 4 are
checked; signed-off designs have H >= 54 and gaps of 230 and more, far from that limit).

**One state has no way out** but placing the generator again: R high with no pulse in the
ring. No lever sequence leads to it (the torture of section 4 never reaches it). A ring that
lost its pulse would: chunks that do not tick together, or a generator placed in two halves
some ticks apart. `tools/mc/loader.py` therefore places every tile the generator touches in one
tick, and running the first build function again re-places it in its settled state.

**The vanilla rules** (docs/vanilla_compat.md). The design's DRC does not see the generator, so
`clockgen.lint` asserts the structural ones on every generator it builds:

| rule | the generator |
|---|---|
| VAN.BLK.1 palette | stone, dust, repeaters, wall torches, one lever |
| DRC.SUP.1, VAN.SUP.2 supports | dust, repeaters and the lever stand on stone; the ten wall torches hang on stone |
| VAN.STACK.1 dust on dust | one level |
| VAN.PRI.1 head-on diodes | none: repeaters run in lines, and every turn goes through a dust |
| VAN.PRI.2 lock races | no diode points into a repeater's side, so nothing is ever locked |
| dust shape (audit 5) | lint computes which way every dust points (toward dust, torches and repeater ends; with one connection also the opposite way). The five dusts that must point into a block do (T1 -> S2, tc -> D, tq -> Rs, L -> Rs, R -> C: each a straight line from its source), and no other dust points into any block |
| strongly powered blocks | a block that a repeater points into powers the dust beside it. That happens at four places, all meant: S4 -> the D' line, C -> the R wire (a set shows on the run wire two ticks before the latch has turned), D and S2 -> their own input dust (no effect) |
| same-tick order (audit 9) | set needs L on and reset needs L off, and a reset comes only when D' has long been high (third inequality), so the latch never has both inputs moving; every other gate follows the ring or the run wire alone. The lever is not synchronized to the ring, and the torture moves it at every phase |
| burnout (VAN.BURN.2) | the torches of the ring and the latch turn off at most once per period; nL, ta and tr follow the lever through delay-4 repeaters, whose output stays on, and stays off, for 4 rt or more: one turn-off in 8 rt at most, 4 in 30, however the lever is hammered. Measured over the torture: at most 4 turn-offs of one torch in 30 rt (vanilla burns at 8) |
| initial state (audit 13) | settled like a design (`sim-world --settle-out`): R low, the ring empty; every run below loads the settled file with no priming |
| chunk loading (audit 14) | `merge` writes the forceload function for the grown box, and the generator's box into the sidecar (`clock.box`) for the loader |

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

**The generator alone.** `clockgen.py wave` checks a `--watch clk` trace (every tick) against
what the design needs of its clock, whatever the lever did: every pulse exactly H wide; two
rises P apart, or more with the lever off while the missing pulse passed the tap, never less;
no rise later than lead + K + 6 after the lever went off; with the lever on for good, a rise
within max(P, lockout + first rise) and then every P. `clockgen.py torture` moves the lever at
every phase of the period in three families and checks each run that way, on the interpreted
engine with vanilla's burnout rule:

- **blip off:** the clock running, the lever off for d ticks, on again;
- **blip on:** the clock at rest, the lever on for d ticks, off again;
- **chatter:** the lever toggled every d ticks eight times, then left on, and switched off a
  few periods later at a varying phase;

with d = 1, 2, 3, 4, 5, 6, 8, 11, 15, 21, 30, ... up to past P + H + lead.

| P / H, side | size, repeaters | torture | result |
|---|---|---|---|
| 302 / 54, west, K = 10 (pico_disp lamps, 8 layers) | 19 x 2 x 42, 161 | every phase: 18,120 cases, 96,640 lever moves, 109,703 pulses, 49.6 M rt | 0 faults, 0 burnouts, at most 4 turn-offs in 30 rt |
| 120 / 20, 179 / 54, 286 / 54, 456 / 68, 850 / 54, 1000 / 120 from the north; 200 / 40, 307 / 56, 600 / 54 from the west | 95 to 500 | every 11th phase: 561 to 6,006 cases each, 123,296 lever moves and 135,469 pulses in all | 0 faults, 0 burnouts, at most 4 turn-offs in 30 rt |
| 302 / 54: 60 periods, lever off in period 40, on again in period 44 | | `free_run.sh` step 1 | first rise 43 rt after the lever (N + K + 15), 57 pulses all 54 wide, 55 gaps of 302 and one of 1,201 |

The torture finds what the inequalities of section 2 are for. A 302 / 54 generator with one of
them broken on purpose, at every 13th phase (1,440 cases; the intact generator: 0 faults):

| broken | faults | seen |
|---|---|---|
| the second: the D' row at delay 1 (lockout 97; a lead of 131 against a bound of 117) | 778 | pulses 55 to 77 rt wide (most of them 60), rises 296 rt apart: a start pulse running into the killed one |
| the first: the tap 78 rt before the gate (bound 95) | 21 | pulses 2 to 4 rt wide, rises 150 rt apart: a kill that came too late |
| the third: the tap 184 rt before the gate (bound 168) | 1,172 | pulses 55 to 90 rt wide (most of them 63), rises 293 rt apart |

With the tap at 86 (9 short of the first bound) or at 174 (7 past the others) the same torture
still passes: that is the slack the bounds carry.

**The design on its own clock** (the merged schematic, two levers; `pico_disp_check.py`), on
routed runs of pico_disp (docs/cpu_display.md sections 5 and 6 have the numbers; the four runs
of section 5 were made with the first generator, the lamp design of section 6 with this one).
Checked in every cycle: clk at the pad is
0 / 1 / 1 / 0 at T + kP - 1, T + kP, T + kP + H - 1, T + kP + H (rise and fall exact to the
tick); the 84 segment pads, read one tick before each rising edge as sign-off reads ports, show
the values of `pico_disp.exp`; and from the edge that takes resetn in, every pad equals the RTL
vectors cycle for cycle. The reset lever is released at every phase of the clock in turn. All
pass, with 0 burnouts on the interpreted window (design and generator together).

**The design through a pause** (`free_run.sh` step 5, on the 8-layer lamp run of
docs/cpu_display.md section 6): the program running, the clock lever off for 1 tick up to three
periods and on again, 24 times at varying phases, no reset after any of them. The generator
alone runs the lever script first; every port of the merged world is then sampled around each of
its edges, and clk is watched at every tick of the merged world as well. 380 pulses, all 54 rt
wide; 362 rises 302 rt after the last one, 17 later than that (a pulse killed: 346 to 889 rt),
none sooner. Seven pauses changed nothing: the lever was back on before a pulse passed the tap,
or it was off for less than the 4 ticks its repeater passes on. Every pad equals the RTL vectors
in all 373 cycles after the reset release, every lamp its pad, 0 burnouts on an interpreted
window over three of the pauses. The design does not notice a pause.

Not covered by this proof: the items marked [U] in docs/vanilla_compat.md (vanilla behaviour
without documentation), which the design itself shares, and the real game: nothing here was run
in Minecraft. The generator's constructs are the cells' own (repeater chains, a torch on a
repeater-powered stone, dust between a torch and a stone, a lever beside dust) plus three: the
repeater-powered stone that feeds the pad's dust, documented as quoted in section 3 (S4 and C
feed dust the same way); a lever straight behind a repeater; and two torches that hold each
other off (the latch), each fed by the other's dust. MCHPRS ticks in redstone ticks: a lever
flipped on an odd game tick shifts everything behind it by half a redstone tick against the
ring, which MCHPRS cannot show. The margins of section 2 are 8 ticks and more, and a sliver at
the latch is stretched to 4 ticks by its repeater, but that case is argued, not run. Repeaters
pass the pulse unchanged because it is longer than any delay: a repeater "increases the length of
any shorter on-pulse to match the length of the repeater's delay" and "suppresses any shorter
off-pulse" [W: Redstone_Repeater#Signal_delay], and neither happens to a pulse of 54 rt or a gap
of 230 rt at delays of 1 to 4.

## 5. Starting the design in the world

0. Force-load the build (`<out>.forceload.mcfunction`, written by `merge`, run positioned at the
   paste point). The generator and the design have to tick together, and a build larger than the
   simulation distance only runs in part. `tools/mc/loader.py` does this and places the build.
1. Place the merged schematic. Both levers are off: `resetn` off = the design is held in reset.
2. Switch `run` on. The first clock edge follows within a few seconds; after the third edge the
   design shows its reset state (pico_disp: `----`).
3. Switch `resetn` on, at any moment. It is taken in by the next clock edge or the one after.
4. `run` off pauses the design (at most one more clock edge), `run` on continues it, at any
   moment and as often as you like. `resetn` off and on again starts the program over.

One clock period is P redstone ticks = P / 10 seconds at 20 TPS (`/tick rate` and `/tick sprint`
speed the world up; the generator and the design run on game ticks, so nothing changes for them).
If the clock ever stays dead with `run` on (section 2, the state with no way out), run the
loader's first build function again and start from step 2.
