# Redstone as a process node: device catalogue, memory primitives, analog and pulse logic

Branch `device-primitives` (from master ac6076f). This is a study plus tests; no flow code or
default changed. Ground truth is MCHPRS rev 8734f72 as we embed it: the interpreted engine
(`mchprs_redstone`) and the redpiler direct backend (`mchprs_redpiler`). Vanilla Minecraft is not
the target.

Tests: `src/celllib/primitives_tests.rs`. Run
`cargo test --release primitives_tests -- --nocapture --test-threads=1` to print the `PRIM|` lines
quoted below. Each structure runs on up to three engines:

- **Interp**: the interpreted engine, which the celllib, mem and ROM tests use.
- **Rp**: redpiler, un-optimised. This is what `sim-mc-clocked`, lockstep and the macro spot
  checks use. Wires stay nodes, so analog levels on dust can be read.
- **RpOpt**: redpiler with `optimize: true`, which is what a real server runs after
  `/redpiler compile -o`. Dust is folded into weighted links, so only diodes, torches and lamps
  can be read.

All ten tests together run in under a second, so none is `#[ignore]`d. They run in the default
`cargo test --release`: 126 passed, 0 failed on this branch.

Marks:
- **[M]**: measured; the test name is given.
- **[S]**: read from the MCHPRS source.
- **[E]**: estimate.

The unit is the redstone tick (rt); a repeater at delay 1 takes 1 rt. "blocks²" is footprint;
"blocks³" also counts support blocks and layers.

## 0. Bottom line

- **Redstone has two "transistors": the repeater and the comparator.**
  - Everything that holds state is one of these two diodes, or a pending scheduled tick. A
    repeater holds its powered and locked flags; a comparator holds an output from 0 to 15.
  - Dust holds nothing: its power is recomputed from its neighbours every time.
  - A torch is an inverter with one bit of state.
- **There is no "1T1C" and no DRAM in the CMOS sense, because nothing leaks.**
  - Every static state is block state. It survives save/load and a redpiler compile; this was
    measured for a locked repeater.
  - The redstone analogue of *dynamic* memory is **state in flight**: symbols moving through a
    delay line or a ring. These need no refresh. They do cost simulation work on every tick, and
    they give only serial access.
- **The smallest static bit is a locked repeater S plus its lock repeater L.**
  - Its core is 1 x 2 blocks.
  - It held under 10k rt of input churn on all three engines.
  - The register-file macro is already this latch plus a read gate: 48 blocks²/bit in the array.
- **The densest storage is analog and serial.**
  - A comparator line carries 16-level symbols at one symbol per 2 rt.
  - Lanes sit at pitch 1 with no crosstalk (measured). That gives **0.5 blocks² per bit, 24x
    denser than the ROM's 12**, and the store is writable.
- **A container is a free, static, 16-level ROM cell.**
  - A barrel's comparator override reads back exactly on every engine. So does a composter's
    level 0-8, which is plain block state.
  - A 4-cell column on a dust bitline reads exactly in 2 rt. The stored values are
    pre-compensated for dust decay.
  - Redpiler turns containers into constants, so they cost nothing to simulate.
- **Missing from MCHPRS: pistons, observers, hoppers that move items, target-block power, and
  entities.**
  - MCHPRS does not know piston blocks at all. The observer block exists but never fires.
  - So there is no mechanical or observer-based memory, and no quasi-connectivity.
  - Torches never burn out.
- **Analog arithmetic is exact and cheap where it applies.**
  - Subtract, compare, max, saturating add (3 comparators, 3 rt), and constants made by wire
    length are exact on all 256 input pairs. Attenuation by wire length is free.
  - There is no gain stage, so the only analog multiply is gating by a single bit.
- **One rule shapes everything dynamic: the minimum symbol width is 2 rt.**
  - A component with a pending tick ignores further updates, so 1-rt pulses get merged.
  - This shows up in delay lines, rings and pulsed latches, on all three engines.

## 1. Device catalogue (MCHPRS rev 8734f72)

How the catalogue was measured:
- Delays are timed from a lever edge to the element.
- "Pulse 1 / 2 rt" is the output width for a 1-rt and for a 2-rt input pulse.
- Area counts the element plus the support block it needs.
- Every delay and pulse figure is **[M] `prim_device_delays`**, and is identical on Interp, Rp
  and RpOpt.

| device | state it holds | delay | pulse 1 / 2 rt in -> out | inputs | outputs, fan-out | area | quirks |
|---|---|---|---|---|---|---|---|
| dust (wire) | none (power is recomputed) | 0 | follows its input | any adjacent source; takes the max (wired-OR, **bidirectional**) | anything it points into or that reads dust. Strength drops by 1 per block: [M] 15,14,...,1,0 over 16 blocks | 1x1, 2 high | a block powered by dust does not power other dust. Dust on dust conducts, which is not vanilla (docs/routing_primitives.md) |
| repeater, d = 1..4 | 1 bit (powered) and 1 pending tick. **When locked it holds forever** | d rt for rise and fall | d / max(d, 2) | back face only. **Only a diode facing into its side locks it**: [M] a powered wire on the side has no effect | front only: 15 into dust or a diode, or strongly into a solid | 1x1, 2 high | pulse extension: a pulse shorter than d comes out d wide. In chains, symbols narrower than 2 rt (d = 1) or d+1 rt (d >= 2) are lost: [M] `prim_delay_lines` |
| comparator (compare / subtract) | 4 bits (output 0-15) and 1 pending tick | 1 rt | 1 / 2 | back: dust, diode, solid (its strong power), or **a container's override, also through one solid block** ([S] far input). Side: max of dust, facing diodes, redstone block. [M] a lever or a lever-powered solid on the side is ignored | front: its own strength, lossless into dust, a diode or a solid | 1x1, 2 high | compare mode: out = back if back >= side, else 0. Subtract mode: out = max(back - side, 0). [M] all 256 input pairs |
| torch (floor or wall) | 1 bit | 1 rt | 1 / 2 (low pulses) | the block it hangs on (strong or dust power) | 15 to dust beside it; strongly powers the block above it | 1x1, plus its host block | **no burnout**: [M] toggled every rt for 400 rt, 400/400 correct on all engines |
| redstone block | constant 15 | — | — | — | 15 to adjacent dust and diodes. **It is a valid comparator side source** | 1 | not solid (it is transparent), so it does not relay power |
| lamp | 1 bit | on 0 rt, off 2 rt | 2 / 3 | any adjacent power | none; output only (it is solid, so it can relay strong power) | 1 | the 2-rt off-delay makes it a pulse stretcher, not usable as logic |
| lever | input bit | 0 | — | the player or the harness | 15; strongly powers its host block | 1, plus host | |
| stone button | input pulse | 0 | **10 rt** pulse [M] | the player or the harness | as lever | 1, plus host | the only built-in monostable |
| pressure plates | input bit | — | — | harness only (`set_pressure_plate`); no entity detection [S] | as lever, strong downwards | 1 | |
| barrel, furnace, hopper | constant 0-15 (block entity `comparator_override`) | — | — | none | read by a comparator's back: [M] 0..15 exact | 1 | **static and read-only**. A hopper moves no items [S]. Redpiler turns it into a constant node [S]. Our exporter writes no `BlockEntities` today |
| composter | constant 0-8 (block state `level`) | — | — | none | a comparator reads the level: [M] 0..8 | 1 | static and read-only. No block entity, so the exporter can write it as-is |
| cake | constant 14 - 2·bites [S] | | | | | 1 | |
| water cauldron | — | | | | **a comparator reads 0**: [M]. Vanilla reads the level | | it is missing from `has_override` |
| empty cauldron | — | | | | **MCHPRS panics** (`unreachable!` in `get_override`) when a comparator reads it: [M] `prim_engine_quirks` | | the compiler must never emit one |
| note block, iron trapdoor | 1 bit | 0 | | any adjacent power | none (outputs only) | 1 | |
| observer | **inert, never fires**: [M] 0 outputs over 10 toggles, on all engines | | | | | | the block exists and dust connects to its back. It has no behaviour and no redpiler node |
| piston, sticky piston, dropper, daylight detector, sculk sensor | **unknown to MCHPRS**: [M] `Block::from_name` returns None | | | | | | so there is no block movement, no quasi-connectivity and no BUD |
| target block, tripwire hook | inert; dust connects to them [S] | | | | | | |

**Update order [S]** (`repeater.rs`, `comparator.rs`, redpiler `update.rs`):
- Every scheduled tick has a priority:
  - Highest: a repeater facing a diode.
  - Higher: a repeater turning off.
  - High: a repeater turning on, or a comparator facing a diode.
  - Normal: everything else.
- Ticks due at the same time run in priority order, first in first out within a priority.
- Consequences:
  - A lock repeater facing its data repeater wins a same-tick race. `mem.rs` and `seq.rs` rely
    on this.
  - An edge detector whose side repeater has delay 1 produces no pulse at all (section 3).
- A component with a pending tick ignores further updates until that tick runs. This is the
  minimum-symbol-width rule.

**Engines.** Every boolean behaviour above is identical on Interp, Rp and RpOpt. Every test that
can read booleans runs all three. The engines differ only in what can be *read*:
- Redpiler `flush` writes powered flags and dust power, but never a comparator's output
  strength [S]. So an analog value has to be read on a dust block after the comparator, which
  works under Rp.
- RpOpt removes dust nodes entirely, so analog levels can only be seen through a diode. [M] The
  barrel row in `prim_mem_container_rom` reads only 0 or 15 under RpOpt.

Our harnesses run Rp, so nothing measured here behaves differently in our sign-off. Vanilla
differs in at least these ways: torch burnout, pistons, observers, the water-cauldron override,
dust on dust, and quasi-connectivity.

## 2. Memory primitives

Reference points:
- ROM (R1 repeater tap): 12 blocks²/bit, 4 layers, 21-36 blocks/bit, read in 41-126 rt.
- Register-file array: 48 blocks²/bit (87 with periphery), 186 blocks/bit, read in 81 rt for
  32x32.
- `$_DFF_P_` cell: 6 x 7 = 42 blocks².

Sources: docs/mem_rom.md and the celllib.

| primitive | cell | blocks² / bit | blocks³ / bit | write | read | destructive read? | retention | levels | test |
|---|---|---|---|---|---|---|---|---|---|
| master/slave DFF (today) | 4 repeaters and a torch, 6x7 | 42 | 84 | on the clock edge; clk->Q 4 rt | Q is always valid | no | static | 2 | celllib `gate_dff` |
| register file (today) | latch S, lock L, read gate C/P, hub; 8x6 per plane | 48 (87 with periphery) | 186 | in a write window after the fall | 81 rt (32x32) | no | static | 2 | `mem_tests` |
| ROM R1 (today) | 1 repeater per 1-bit, 3x4 | 12 | 21-36 | at build time | 41-126 rt | no | static, read-only | 2 | `rom_tests` |
| **repeater-lock latch (S + L)** | data repeater S, lock repeater L on its side | **2** for the core (1x2); ~6 in a write-only array [E] | 4 for the core | D must change at least S-delay rt before the lock lever. [M] window: k <= -1 for S d=1, k <= -2 for S d=2. Hold time 0 | D->Q = S delay; unlock->Q = S delay + 1 | no | static: 0 errors over 10k rt of D churn. [M] It also survives a redpiler compile of the world | 2 | [M] `prim_mem_repeater_latch` (all engines) |
| **pulsed latch** (S + L; a shared lock line dropped for p rt per clock) | S, L, and lock-line dust | ~3 (1 x 3 including the lock line), plus one pulse generator per clock region | ~6 | **correct iff S delay <= p <= S delay + h**, where h is the minimum latch-to-latch delay. [M] 0/60 errors inside the window, 31-58/60 outside. With h = 0 it races at every p | Q follows S delay after the lock opens | no | static | 2 | [M] `prim_pulsed_latch` (all engines) |
| torch RS latch | 2 wall torches and 6 dust, 4x3 | 12 | 24 | a 1-rt set or reset pulse; Q in 1 rt (reset) or 2 rt (set) | Q = torch T1 | no | static: held 5000 rt idle | 2 | [M] `prim_mem_torch_rs_latch` (all engines) |
| **comparator ring, static** | 4 comparators and 4 solid corners, 3x3. A subtract comparator clears it; an injector writes the max | 2.25 (9 blocks² per 4-bit value) | 3 | clear for 2 rt, then hold the value at least 4 rt (one lap) | 0 rt at a corner tap, plus 1 rt for the reader | no | static: all 15 levels held 2000 rt | **16** | [M] `prim_mem_comparator_ring` |
| comparator ring, dynamic | the same ring with two 2-rt symbols circulating | 1.1 (8 bits per 9 blocks²) | 1.5 | inject the symbols in order | wait up to 4 rt | no | circulated for 4000 rt. **1-rt symbols merge**: [M] 13,4,9,7 came back as 4,9,13,13 | 16 | [M] `prim_mem_comparator_ring` |
| **comparator delay line** | 1 comparator per rt; lanes at pitch 1 | **0.5** (2 bits per comparator) | 1 | serial: 1 symbol per 2 rt per lane | serial; latency = line length | no | dynamic (in flight). Exact over 490 rt with 2-rt and 3-rt symbols; 225-231 errors with 1-rt symbols | 16 | [M] `prim_delay_lines` |
| repeater delay line | d=1 repeaters, lanes at pitch 1 | 2 (d=1, 2-rt symbols); 1.25 (d=4, 5-rt symbols) | 4 (d=1); 2.5 (d=4) | serial | serial | no | dynamic. Minimum symbol 2 rt at d=1, **d+1 rt at d >= 2**: [M] 3 rt at d=2, 5 rt at d=4 | 2 | [M] `prim_delay_lines` |
| **container analog ROM** | barrel or composter -> subtract gate comparator (side input = row select) -> solid hub above a dust bitline one layer down; pitch 3 x 3 | 9 per cell; ~3 per bit at 3 bits/cell [E] | ~5 [E] | at build time (block entity or block state) | 2 rt from select to sense: [M] 32/32 exact on a 4-row column | no | static, read-only, free to simulate | 16 minus the bitline length (values stored pre-compensated) | [M] `prim_mem_container_rom` |
| piston (block-movement) memory | — | — | — | — | — | — | **not available**: MCHPRS has no pistons | | [M] `prim_engine_quirks` |
| observer pulse storage | — | — | — | — | — | — | **not available**: the observer is inert | | [M] `prim_engine_quirks` |

Notes on the table:
- **A write into a comparator ring is a max.**
  - The injector and the ring's last comparator both strongly power the same corner block, so
    the ring keeps the larger value.
  - A write is therefore "clear, then inject for one full lap".
  - Injecting for only 2 rt stores the pattern v,v,0,0, not v. The first run of the test did
    exactly that.
- **The container column trades levels for length.**
  - Each block of dust between a cell and the sense comparator costs one level, so a cell stores
    `v + distance`.
  - In the measured column (rows at z = 0, 3, 6, 9) the far cell has 6 usable levels and the
    near one has 16.
  - A practical layout keeps segments to at most 7 blocks (8 levels, 3 bits). Segments merge
    through comparator hubs, where the max is free.
- **An analog cell needs an ADC per column to feed digital logic.**
  - A successive-approximation slicer costs a compare, a repeater and a subtract per bit, about
    3 rt per bit.
  - Total: 9-12 rt and about 60-80 blocks² per column [E], built from measured parts.
- **"Volatile" means nothing here.**
  - All state is block state and is saved with the world. Pending ticks are saved too.
  - Only symbols in flight (delay lines, dynamic rings) depend on the circuit keeping running.

## 3. Analog and pulse primitives

All rows are **[M]**, exact on all 16x16 input pairs, on Interp and Rp. The inputs come from a
15-lever "DAC" through a buffer comparator; the DAC is a dust line where lever k alone gives
level k. The settle times include that buffer.

| op | cell | latency | area | test |
|---|---|---|---|---|
| a - b (saturating at 0) | 1 subtract comparator, b on the side | 1 rt (+1 buffer) | 1 | `prim_analog_alu` |
| a >= b ? a : 0 (threshold) | 1 compare comparator | 1 rt | 1 | `prim_analog_alu` |
| max(a, b) | two drivers strongly power one solid hub; any reader sees the max | 0 rt at the hub (+1 for the reader) | 1 | `prim_analog_alu` |
| min(a + b, 15) | C1 = 15 - a (redstone block on its back), C2 = C1 - b, C3 = 15 - C2 | 3 rt | 3 comparators plus constant sources, ~3x3 | `prim_analog_alu` |
| constant k | a redstone block or repeater, then 15 - k blocks of dust | 0 | 15 - k dust | `prim_device_delays` (wire) |
| 15 - x (analog NOT) | subtract comparator with a constant 15 on its back | 1 rt | 1 | part of the add |
| x · b, with b a single bit | subtract comparator with NOT b (15 or 0) on its side | 1 rt | 1 | the same mechanism as the ROM gate |
| x · y (multi-bit) | **not possible in one analog stage**: nothing amplifies | — | — | — |
| rising-edge detector | subtract comparator; the signal on its back, and the signal through a delay-d repeater on its side | the pulse starts 1 rt after the edge (2 rt through the output repeater). **Width d for d >= 2; no pulse at all for d = 1.** No pulse on the falling edge | 3 plus dust | `prim_pulse_logic` (all engines) |
| pulse extender / monostable | one repeater: any short pulse comes out d rt wide | d | 1 | `prim_device_delays` |
| 10-rt monostable | stone button | 10 rt | 1 | `prim_device_delays` |

**What the physics gives for free (CMOS has to pay for these):**
- wired-OR, and analog max, on dust;
- subtraction and threshold comparison in one 1-rt device;
- constants and attenuation from wire length;
- a non-volatile latch;
- no leakage, so nothing static ever needs refresh;
- no burnout, and no fan-out limit on dust beyond geometry.

**Constraints CMOS does not have:**
- **Decay.** Strength drops 1 per block, so a repeater or comparator is needed at least every
  15 blocks. For analog signals every re-drive is a comparator hop and costs 1 rt.
- **Dust connects to everything adjacent, in both directions.** Isolation and diodes take area;
  see docs/routing_primitives.md.
- **Diodes have one input face and one output face**, so every turn needs a corner block.
- **Minimum symbol width.** It is 2 rt in general, and d+1 rt through a delay-d repeater.
- **Same-tick races are decided by tick priority**, not by analog margins.
- **Comparator side inputs** accept only dust, facing diodes and redstone blocks.
- **No gain in analog.**
- **Dynamic state costs simulation time.** Every element of a running delay line is an event
  every 2 rt; a static latch costs nothing [S, redpiler scheduler].

## 4. Recommendations: what to turn into compiler cells or macros next

They are ranked by expected gain on roadmap stages 2-4 (systolic array, TPU-like, LLM chip). In
those stages weight storage is most of the area.

1. **A weight-stream macro: a comparator (or repeater) delay-line memory that feeds the systolic
   array.**
   - Why serial access is fine: a weight-stationary or weight-streaming array reads its weights
     in a fixed order.
   - Density:
     - Analog comparator lanes: 0.5 blocks²/bit, **about 24x denser than the ROM** (12) and
       about 100x denser than the register file.
     - Digital repeater lanes: 2 blocks²/bit, 6x denser than the ROM. They feed today's digital
       MAC cells with no ADC.
   - The store is writable: load it once from a ROM or the CPU, then let it circulate.
   - Bandwidth: 1 symbol per 2 rt per lane. That is far more than a 300-600 rt clock consumes,
     so one lane can serve many MACs or be time-multiplexed.
   - Costs and risks:
     - Simulation load: every stored symbol is one redpiler event per 2 rt [E].
     - The lane length must hold a whole number of 2-rt symbols per clock period.
     - The macro needs its own timing. Its STA is trivial (latency = length).
     - A ring needs corner hubs (measured).
   - Compiler work:
     - a macro generator like `rom.rs` (lanes, a load port, a tap per MAC row);
     - a gate-level model (a circular buffer);
     - lowering, from a Verilog shift-register idiom or an explicit `$__AGNI_WSTREAM` cell.
2. **An analog ROM for weights: a composter or barrel feeding a gate comparator.**
   - Density: about 3 blocks²/bit at 3 bits per cell [E], **about 4x denser than R1**.
   - It is static and read-only, and free in redpiler because its cells are constants.
   - Composter levels (0-8) are plain block state, so the exporter needs no block-entity
     support. Barrels give 16 levels but need `BlockEntities` in the .schem.
   - It needs either a column ADC (about 10 rt and 70 blocks² per column [E]) or an analog
     consumer (item 3).
   - It fits the existing ROM decoder: the select row drives the gate comparator's side input.
3. **Analog 4-bit arithmetic cells.** These are saturating add (3 comparators, 3 rt), max/ReLU,
   threshold, and 1-bit gating.
   - Use: in binary or ternary networks, a popcount or accumulate of at most 15, and ReLU,
     become 1-3 comparators instead of a digital adder tree.
   - Comparison: a 4-bit digital ripple add is about 4 full adders built from XOR cells, around
     12-16 rt [E].
   - Expected gain: several-fold in area and latency on the accumulate path.
   - Limits: saturation, and no multiply. This suits low-precision layers only.
   - Compiler work:
     - new cell types with an analog port model, where a port carries a level rather than a
       bit (the router already has `min_strength`);
     - a routing rule: **an analog net may not contain more dust than its margin, and no
       repeaters**.
4. **Pulsed-latch registers** in place of the master/slave DFF: S + L per bit, and one edge
   detector per clock region.
   - Flop area: ~3 blocks² per bit instead of 42, **about 10x smaller**.
   - clk->Q is the S delay (1-2 rt) instead of 4 rt.
   - The measured rule is **S delay <= p <= S delay + h**. With S at d=1 and a 2-rt pulse, every
     flop-to-flop path needs h >= 1 rt, and any real path through one cell has that.
   - The area gain is small today: flops are a few percent of a CPU die (picorv32 has 1601
     DFFs). It grows for pipeline-heavy array designs.
   - Risks: the pulse must be generated near the flops, because 1-rt pulses die in repeater
     chains (2-rt pulses survive). Hold analysis gains a term p - S delay.
5. **A comparator ring as a 16-level static register** (2.25 blocks²/bit, written by a clear
   followed by a one-lap inject). Worth doing only if an analog datapath appears; otherwise not
   worth a cell.

Not recommended:
- torch RS latches: 12 blocks²/bit, no gain over S + L;
- lamps as logic: the 2-rt off-delay;
- anything that needs pistons, observers or entities, since MCHPRS has none of them.

## 5. Tests added

`src/celllib/primitives_tests.rs` provides:
- a `Proto` builder;
- a `Dut` runner that drives the same build on Interp, Rp or RpOpt;
- a buffered 15-level analog source (the "DAC").

The tests are `prim_device_delays`, `prim_engine_quirks`, `prim_mem_repeater_latch`,
`prim_mem_torch_rs_latch`, `prim_mem_comparator_ring`, `prim_delay_lines`,
`prim_mem_container_rom`, `prim_analog_alu`, `prim_pulse_logic` and `prim_pulsed_latch`. All of
them run in under 1 s and are part of the default `cargo test`. No flow code or default changed.
