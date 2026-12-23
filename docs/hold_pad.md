# Hold padding on the data wires (`signoff.hold_pad`) â€” status: opt-in (2026-12-17)

`signoff.hold_pad: true` slows the repeaters of data wires after routing so that the clock high
time comes down to its floor. Code: `src/sim/pad.rs` (`pad_wires`, called from `do_pnr` in
`src/main.rs` after the skew pass), late-arrival rule in `src/sim/clocked.rs` (`arrivals`),
`RoutingResult::pads`. Diagnostics: `diag.clock_only`, `diag.hold_dump`,
`diag.hold_pad_caps_only`.

Section 1 is the measurement that led here (can the placement pick see the clock high time by
routing the clock per candidate?), section 2 the pass, section 3 its results, section 4 what it
means for the placement pick and the macro placer, section 5 open items.

## 1. Can a clock-only route predict the clock high time?

The period is 1.10 x (reg2reg + high) on every large design: flops launch on the falling edge,
so Q moves `high` rt after the rise, and `high` is planned from the worst hold pair
(`hold_plan`, docs/signoff.md). gpl's placement STA sees reg2reg only. The idea measured here:
route only the clock net of each candidate placement, plan hold on that clock, and pick on
1.10 x (placement STA + predicted high).

### 1.1 Method

* `diag.clock_only: true`: the router attempts only the nets with a sink on a sequential cell's C
  pin. Every other net keeps its pin claims and lays no wire, so the clock is routed around the
  same pins as in the full route but with nothing else in its way.
* `diag.hold_dump: PATH` (`route-bench`): the hold problem as JSON: clock arrival per sequential
  cell, capture pins, the min-delay graph, routed wire delay and pin-to-pin distance of every
  connection, repeater chains.
* `tools/hold/holdlib.py` replays `hold::analyze` on a dump for any clock and any wire-delay model. The
  data wires are not routed, so their delay is modelled as distance / k blocks per rt.
* 42 routed placements of five designs (the runs of docs/gpl.md, `place.starts` study), each
  with its routed high and period.

### 1.2 Results (`python tools/hold/measure.py`, 42 placements)

Correlation of the predicted high with the routed high, per assumed data-wire speed k (blocks
per rt), and of 1.10 x (placement STA + predicted high) with the routed period:

| design | n | high, k=13.5 | high, k=15 | period, k=13.5 | period, k=15 | period, placement STA alone |
|---|---|---|---|---|---|---|
| SERV | 10 | -0.38 | -0.19 | +0.75 | +0.75 | +0.84 |
| picorv32+macro | 9 | +0.77 | +0.88 | +0.11 | +0.19 | -0.62 |
| pico_soc_rf | 8 | +0.68 | +0.80 | +0.35 | +0.47 | +0.03 |
| SHA-256 | 9 | +0.76 | +0.77 | +0.76 | +0.78 | +0.65 |
| pico_tdma8n_rf | 6 | +0.85 | +0.82 | +0.91 | +0.89 | +0.98 |
| pooled (each design scaled to its mean) | 42 | +0.53 | +0.60 | +0.72 | +0.74 | +0.70 |

k = 15 reproduces the mean routed high on four designs (SERV 54 against 55 routed, picorv32+macro
73 / 72, pico_soc_rf 71 / 72, pico_tdma8n_rf 83 / 83; SHA-256 needs k = 14: 73 / 76).

Picking out of each design's saved placements, the routed period of the pick is 346 / 411 / 344 /
488 / 443 rt by placement STA and 346 / 411 / **323** / 488 / 443 with the predicted high (best
possible 300 / 392 / 323 / 488 / 443). One design of five changes.

Cost of one clock-only route (whole process, from the netlist to the hold plan): SERV 4.0 s and
139 MB, SHA-256 9.1 s and 311 MB, picorv32+macro 24 s and 148 MB, pico_soc_rf 33 s and 162 MB,
pico_tdma8n_rf 51 s and 473 MB. A full route of the same placements takes 240-1530 s.

### 1.3 Why it predicts only half

* **The clock is the slow wire.** The clock net alone routes at 11.7-13.2 blocks per rt (a
  repeater at every branch), while the min-delay data paths behave like k = 15, the speed of a
  straight wire. Data launched near the clock port outruns the clock to the far flops: over
  2500 blocks that is about 205 rt of clock against 167 rt of data, and with the 16 rt margin
  that difference is the high. The high is a small difference of two large numbers, about 10 rt
  per 1.5 blocks/rt of k on SERV.
* **SERV: the data routes decide.** Its binding pairs are long paths (121-173 rt, 6-8 gates).
  With the data wires unknown, the prediction carries no signal (-0.4 to -0.1 at every k). The
  real clock also differs from the clock-only one where it matters: the clock routes last and
  detours, so the binding capture flop sees it 3-25 rt later than predicted, 40 rt in one run.
* **Macro designs: the clock decides, but the other half is unknown.** Their binding pairs are
  short paths (6-65 rt, mostly one gate) across 56-100 rt of clock skew, and the clock-only
  route predicts their high well (+0.8 to +0.9 at k = 15). The period still correlates weakly,
  because the route adds 12-18% to the placement STA with a spread of 4-6% per placement, more
  than the placements of picorv32+macro differ by (1.3%).

So a clock-only route per candidate is cheap and sees the high on four designs of five, yet
the pick improves on one. It is not wired into `place.starts`.

## 2. The pass

Instead of predicting the high, take it out of the period. A pin that sees its data too early
against a late clock needs a later data edge, not a later launch of every flop in the design.

A routed wire's repeaters run at 1 rt and each may run at up to 4 rt with no block moved (the
exporter writes `repeater[delay=..]`; glitch filters and the useful-skew pass already do this).
`pad_wires`:

1. Builds the timing graph of the routed design: nets in topological order; per net its sinks
   (capture pin, gate input, output port) with the earliest and latest wire delay and the last
   repeater before the pin; the earliest falling-edge launch and the latest register and input
   launch per net. Hold is counted at 1 rt per gate as `hold::analyze`, setup with the library
   delays as `clocked::sta`.
2. Measures the high the design needs, reg2reg, in2reg, clk2out and in2out, and from those the
   latest time every net may change without any of the four growing (required times).
3. For a target high, one pass from the launch flops on. At each net, every sink gets a *want*
   (how much later the data must be for the neediest endpoint below it: the capture pin itself,
   or through the gate at 1 rt per gate) and an *allowance* (its required time less its latest
   arrival, less 3 rt for the stretch of section 2.1). The net's repeater tree is then assigned:
   from the driver down each repeater takes what every sink below it wants and allows; then each
   sink still short takes more from the repeaters above it, moving the other sinks below them
   within their allowance. The arrivals passed on to the next nets include what was given.
4. Binary search for the lowest target the pass reaches.
5. Applies the delays, builds the graph again from the routed design and measures it. If the
   high is above the plan or any of the four setup terms is later than before, everything is
   undone (never seen).

Clock nets, glitch filters (`RoutingResult::filters`) and the wires into output ports are never
slowed. The route itself is unchanged (`route_hash` does not cover repeater delays).

### 2.1 Timing of a slowed wire

A repeater at delay D passes every edge D rt later, so the earliest answer of a wire is the sum
of its delays (hold). At the latest, a 1 rt glitch before the final edge is first stretched to D
rt, so one repeater answers the last input change up to 2D - 1 rt later (the glitch-filter rule
of `burn_repair`). Along one wire this happens once: the pulse that left a D-repeater is D wide
and passes every repeater of delay <= D as it is. So the latest answer of a wire is the sum of
its delays plus (its largest slowed delay - 1). `clocked::net_cell_arrivals_late` applies this
to the repeaters in `RoutingResult::pads`; the pass plans with the full 3 rt per slowed wire.

Measured in the MCHPRS engine by `prim_tests::slowed_chain_settles_within_sum_plus_max`: nine
chains of 1-5 repeaters at delays 1-4; a 1 rt pulse comes out `max` rt wide, `sum` rt later;
over 300 random glitch trains per chain the first answer is never earlier than `sum` rt after
the first input change, the last answer never later than `sum + max - 1` rt after the last one,
and both bounds are reached. Unit tests of the assignment and of one pass on a small graph are in
`src/sim/pad.rs`; `tools/hold/padplan.py` is the same pass in Python on a `diag.hold_dump` file and
`tools/hold/fuzz.py` checks it on random graphs (400 graphs: the plan's high is the measured high, and
none of the four setup terms grows).

## 3. Results

### 3.1 Paired runs (same placement, same route, full sign-off in MCHPRS)

Saved placements of the `place.starts` study, routed again with `signoff.hold_pad: true`. The
route is bit-identical to the saved run (`route_hash`). Every row has the full bar: 0 failed nets,
0 HARD, 0 router violations, 0 hold violations, at-speed state and ports clean, lockstep clean,
CHECK PASS, 0 burnouts, LVS PASS. Periods are the sign-off period (raw STA x 1.10) in rt.

| design | placement | period before | period with the pass | change | clock high | floor | reg2reg | repeaters slowed | capture pins still short | wall s, before / with |
|---|---|---|---|---|---|---|---|---|---|---|
| SERV | k8 s3 | 346 | **293** | -15.3% | 70 -> 22 | 5 | 244 | 720 (+1880 rt) | 921 | 831 / 855 |
| SERV | after s1 | 315 | **310** | -1.6% | 41 -> 36 | 5 | 245 | 7 (+11 rt) | 1784 | 1177 / 1050 |
| picorv32+macro | k8 s1 | 419 | **386** | -7.9% | 84 -> 54 | 54 | 289 | 243 (+676 rt) | 0 | 607 / 622 |
| pico_soc_rf | after s1 | 384 | **361** | -6.0% | 89 -> 68 | 54 | 260 | 60 (+161 rt) | 37 | 634 / 610 |
| SHA-256 | before s2 | 488 | **450** | -7.8% | 47 -> 13 | 5 | 396 | 895 (+2300 rt) | 692 | 4284 / 3793 |
| pico_tdma8n_rf | after s2 | 500 | **475** | -5.0% | 77 -> 54 | 54 | 377 | 32 (+86 rt) | 0 | 3765 / 3130 |

6 placements, mean period 409 -> 379 rt (-7.2%).

The pass itself takes 0.9-3.8 s. reg2reg, in2reg, clk2out and in2out are the same before and
after in every run. The SHA-256 placement needs one burn-repair round (two glitch filters) with
the pass as without it, and the period after the repair is the same 450 rt.

Regression with the pass off (the default): `cargo test --release` 197 passed (192 + the five
new tests); the suite routes identically (`farm farm/suite.yaml`, 7 of 7); the saved p11
placement keeps `route_state_hash 6c0f20dd73808367` on the full bar.

### 3.2 What stops the high above its floor

* **picorv32+macro, pico_tdma8n_rf**: nothing; the high is the register-file macro's own minimum
  (54 rt = 50 measured + 4 guard, `src/celllib/mem.rs`).
* **SERV**: one kind of net. The register file is 1152 flops whose D pins hang on two nets of
  576 capture pins each. On the placement of the `after s1` run the capture clocks on such a net
  arrive between 38 and 211 rt and the pins sit 48 to 2268 blocks from the driver. One wire tree
  serves pins that need the data late (late clock, hold) and pins that need it early (early
  clock, setup), and a repeater on the trunk moves every pin below it. With `z` = wire delay
  minus clock arrival per pin, hold binds at the smallest `z` on the net and setup at the
  largest, so for that net reg2reg + high >= 17 rt + (largest z - smallest z), whatever the
  trunk repeaters are set to. Only delay that belongs to one pin can close that spread. After
  the pass the binding pair is a path into such a pin on both SERV runs (`after s1`: 4010 ->
  4470.D, 148 rt and 2 gates, clock 33 -> 206, high 36; `k8 s3`: 4010 -> 4519.D, 128 rt and 2
  gates, clock 26 -> 165, high 22). The pair that bound `after s1` before the pass (into an E
  pin through 6 gates) is repaired.
* **pico_soc_rf**: 37 capture pins keep the high at 68, 14 rt above the macro's minimum; the
  binding pair after the pass is an 83 rt path of 6 gates across 140 rt of clock skew
  (clock 67 -> 207).
* **SHA-256**: 13 rt; the binding pair is a 24 rt path of 3 gates across 27 rt of clock skew:
  too few repeaters on it.

How much delay of its own each of these pins needs has not been sized yet. `tools/hold/padplan.py`
has the variants (N more repeaters on each capture pin's own branch; reg2reg allowed to grow by a
few rt; an exact assignment per net, which on random graphs reaches the same high as the greedy
one) and needs a full-route dump of the design (`diag.hold_dump`, section 6).

## 4. What it means

**The placement pick (`place.starts`).** Where the pass brings the high to its floor, the period
is 1.10 x (reg2reg + a constant), and reg2reg is what the placement STA estimates: the pick
needs no clock route. What the STA cannot see is the route: routed reg2reg is 1.12-1.18 x the
placement STA with a spread of 4-6% per placement (correlation over the 42 runs: SERV +0.90,
pico_tdma8n_rf +0.93, SHA-256 +0.61, pico_soc_rf +0.41, picorv32+macro -0.17, where the
placements differ by 1.3%). Where a residue stays (SERV), it comes from the data routes of a few
wide nets, which a clock-only route does not show either (section 1.3).

**The macro placer (docs/macro_placement.md, open issue 2).** The issue was that macro moves change
the period through the high, by way of the clock tree, and that the Manhattan proxy
(`--macro-hold-w`) did not capture it. With the pass the high of picorv32+macro and
pico_tdma8n_rf is the macro's own minimum whatever the clock tree does, so the macro cost needs
no clock term on those designs: reg2reg is the whole of what a macro move can change. Two
things remain for that issue: the macro's minimum high itself (54 rt, a cell matter), and
pico_soc_rf, where 14 rt above the floor are left. If the macro placer is to see the clock
anyway, the clock-only route is the tool for a last check between a few finished macro
placements (24-51 s each; predicted high against routed high +0.8 to +0.9 on the three macro
designs); it is too slow for the annealer's inner loop.

## 5. Open items

1. **Default.** `signoff.hold_pad` is off. Turning it on changes the period of every large
   design (down) and the block states of a few hundred repeaters, never the route. It needs the
   user's approval, and a wider paired run first (section 3.1 is six placements).
2. **Delay that belongs to one pin** (section 3.2). A repeater slowed on a shared trunk cannot
   serve a net whose pins see the clock up to 170 rt apart. Candidates: new repeaters on the
   pin's own branch (`burn_repair` already turns a dust block into a repeater where the
   router's rules allow one, `Tree::site`; each new repeater adds 1-4 rt for that pin alone);
   padding repeaters inside the falling-launch flop cells, as the pulsed-latch flops have
   (`PULSE_PAD_MAX`, 6 rt per pin, at the price of a larger cell). The number of legal sites
   per pin has not been counted yet.
3. **Clock side.** `route.tree.skew` (docs/clock_tree.md) schedules the clock repeaters of the
   same routed design; it runs before this pass. The two together on the default clock have not
   been measured.
4. **Trading reg2reg for high.** The pass never lets reg2reg grow. Where 1 rt more reg2reg would
   buy several rt of high the sum would drop; not built.
5. **The macro's minimum high** (54 rt) is now the whole high on two designs.
6. **Pulsed latches** (`synthesis.dff: pulse`): the pass only runs for falling-launch flops. The
   same wire padding is the data-path pad that docs/clock_tree.md, open item (c), asks for
   (hold into macro capture pins).
7. **At a high of 5 rt** the falling-edge launch buys nothing more; rising-launch flops with
   this padding would save the stage and the 5 rt. Not reached on any design yet.

## 6. Reproduce

```
# the clock-only route of one saved placement, with the hold problem (section 1)
agni-pnr flow --config farm/designs/serv.yaml --set place.init=POSITIONS.json --set test.kind=none \
    --set diag.clock_only=true --set diag.hold_dump=tmp/co/clk/X/hold.json --run-dir tmp/co/clk/X
python tools/hold/co_batch.py BIN tmp/co/clk --set diag.clock_only=true   # every saved placement, one job
python tools/hold/measure.py                                              # section 1.2

# hold padding on a saved placement, full sign-off (section 3.1)
agni-pnr flow --config farm/designs/serv.yaml --set place.init=POSITIONS.json --set signoff.hold_pad=true \
    --run-dir tmp/pf/pad/<group>_<design>_s<seed>
python tools/hold/padtable.py pad                                         # paired table against the saved runs

# offline: the pass and its what-if variants on a full-route dump
agni-pnr flow --config farm/designs/serv.yaml --set place.init=POSITIONS.json --set test.kind=none \
    --set diag.hold_dump=tmp/co/full/X/hold.json --run-dir tmp/co/full/X
python tools/hold/padplan.py tmp/co/full/X/hold.json
python tools/hold/fuzz.py 400
```

The scripts read the saved routed runs from `$RUNS/<group>/<design>_s<seed>/` (default `tmp/r`):
the 42 runs of the `place.starts` study of docs/gpl.md (groups `before`, `after`, `k8`, `r2`).
