# Layout vs schematic (LVS)

`src/lvs/` extracts the netlist from the built world alone and proves it equals the
post-synthesis netlist the flow consumed (`src/netlist`, after memory/ROM lowering). It is a
sign-off step (`signoff.lvs`, default on) and a subcommand:

```sh
agni-pnr lvs -n NETLIST.json -s RUN/X.vanilla.schem [--config design.yaml] [--extract-out sinks.txt]
```

Use the design's `--config` so the cell library is the one the layout was built with
(`synthesis.cells`, `synthesis.dff`, `synthesis.memories`). Exit code 1 on LVS FAIL.

## 1. Inputs, and what is NOT read

| input | used for |
|---|---|
| the `.schem` (sign-off: the settled `<stem>.vanilla.schem` that is simulated and shipped) | every block: cells, dust, repeaters, supports, levers |
| `<stem>.ports.json` | port pad positions, the origin of each cell instance (`cells`, new field), and the pad lamps (`lamps`, only with the lamp keys) |
| netlist + `CellLibrary::for_netlist` | the expected connectivity, cell templates, pin positions and strengths |

The router's `RoutingResult` (wires, repeaters, net ownership) and the placer's `Placement` are
never read. The cell origins in the sidecar only say where to look; every block there is checked
against the template, and a wrong origin shows up as a mismatch.

## 2. What is checked

1. **Cells** (`LVS.CELL.*`). Every netlist cell has a library cell and a location, and every
   block of its template is in the world. Blocks are compared by name, orientation, delay and
   comparator mode; run-time state (power, lit, powered, locked, dust side shapes) is ignored,
   because the settled export carries whatever state the circuit settled in. The only delay
   exemption is the pulsed-latch padding repeaters (`seq::PULSE_PADS`), whose delays are set
   after routing. Macros (register file, ROM) are cells like any other: their generated template
   is checked block for block, so a ROM bit (a repeater present or absent) is checked against the
   `INIT` contents in the netlist. Two instances owning one block is `LVS.CELL.OVERLAP`.
2. **Context** (`LVS.CELL.CTX`). For each instance, the conduction edges between its own blocks
   in the world must equal the edges of the template alone (with the exporter's support stones).
   This catches a cell whose blocks are all intact but whose behaviour a neighbour changes: dust
   beside a pin that re-shapes the pin dust so it no longer points into the torch block, a solid
   over a staircase, a routed wire on a cell's top dust.
3. **Unexplained blocks** (`LVS.BLOCK.*`). Outside the cell templates only these may exist:
   dust and repeaters (routing), a lever on an input pad, `minecraft:stone` directly under
   dust, a repeater, a comparator, a lever or a torch (exporter supports), and a
   `minecraft:redstone_lamp` directly under a pad that the sidecar lists under `lamps`
   (`export.output_lamps` / `input_lamps`, docs/pads.md). Anything else (a torch, a block of
   redstone, a piston, an observer, a stray stone, a lamp anywhere else) is flagged. Routing
   dust, repeaters and levers must stand on a solid block.
4. **Conduction graph**. Every dust, repeater, comparator, torch and lever is a node. The edges
   are the DRC deck's static "can power" relation (`drc::Layout::out_edges`, MCHPRS semantics,
   table in `docs/rule_deck.md` "Model") plus comparator side inputs from dust. Edges are
   directed: dust-dust is both ways, a repeater conducts only from its input to its output, a
   solid passes power from what powers it (weakly or strongly) to what reads it.
5. **Cells are opaque.** A pin's node is the pin block plus the cell's own dust connected to it.
   Any edge from outside an instance into its interior (`LVS.LEAK.IN`), or from its interior to
   anything outside it (`LVS.LEAK.OUT`), is an error, whatever net it belongs to.
6. **Nets**. From every driver (a cell output pin, an input-port lever) two floods run through
   routing blocks and through input-pin nodes (dust conducts through a pin; the cell interior is
   not entered):
   - **topology**: any edge, including repeater locks and comparator side inputs. Everything it
     touches counts as connected, which makes the short check conservative;
   - **strength**: max-strength propagation (dust -1 per block, repeater and lever 15, strongly
     powered solid 15, comparator passes its level). The start is the pin's `drive_strength` from
     the cell model (15 for levers). The arrival at each sink pin must reach the pin's
     `min_strength` (1 for output ports), which makes the open check conservative.
7. **Compare** with the netlist:
   - `LVS.OPEN`: an expected driver -> sink connection that the strength flood does not
     deliver.
   - `LVS.WEAK`: the sink is reached, but below its minimum strength.
   - `LVS.SHORT`: a driver touches a sink of another net, a constant-0 / undriven sink, or an
     unconnected pin.
   - `LVS.CONTENTION`: a driver touches another driver's output node, or one routing block is
     touched from two drivers.
   - `LVS.CONST1`: a sink tied to constant 1 (no design has one; nothing could drive it).
   - `LVS.PORT` / `LVS.PIN`: a port bit without a pad, a pad of an unknown port, a pad that is not
     a lever (input) or dust (output), a pin position without an element of its cell, a netlist
     connection to a pin the template does not have.
   - `LVS.LAMP`: a pad lamp can be lit by something the driver of its pad's net does not drive.
     The sources are the DRC deck's `lamp_sources` (dust on top or pointing in, a diode facing
     it, an adjacent torch or lever, whatever powers a solid next to it); each one other than
     the pad itself must be reached from that driver and from no other. A listed lamp that is
     missing, or not directly under its pad, is `LVS.PORT`. With a lamp key on in the config
     (`lvs::Opts::lamps`; the sign-off and the `lvs` command read `export.output_lamps` /
     `input_lamps`), a pad the key covers that is not listed with a lamp is `LVS.PORT` too.
   - `LVS.FLOAT` (info, does not fail): routing blocks no driver reaches.
   - `LVS.LEAK.SAME` (info): a cell's output driver (an interior element with a designed edge
     into an output pin node of its own cell, e.g. the NOT's torch) also powers a routing block
     directly, and that block belongs to the same driver's net (that output's flood reached it,
     nothing else did). No new connection: the element's state is that output. Seen once each on
     p11 and pico_soc: a NOT whose output route turns back past the torch's side.
   - `LVS.PORT.UNBUILT` (info): only for sidecars written before `const_outputs` existed: a
     constant-0 output whose advertised pad holds nothing.

LVS PASS = no finding except the info rules.

**Constant outputs.** An output bit tied to 0/1 in the netlist has no driver, and the router
never reserves its pad. The sidecar lists it under `const_outputs` (name -> value) and not under
`outputs`; `McSim::read_output` returns the constant, as the clocked harnesses already did
(`clocked::const_output_bits`). LVS checks the value against the netlist and expects no pad.
A constant output named in `place.pads` is the exception: the netlist reader gives it a tie cell
and a net, so it is an ordinary output with a pad (docs/pads.md, "Constant outputs"), and LVS
needs the design's config to read the same netlist.
Before this, the sidecar advertised a pad position for each of them, and LVS found 4 of
picorv32's 102 constant outputs sitting on other nets' wires (`eoi[0]` on the clock,
`trace_data[7..9]` on a flop output): a user reading those advertised ports would have seen a
clock or a register, not 0. The harnesses never read them, so no simulation could see it.

## 3. What is proven, and what is assumed

Proven from the blocks: every cell instance is the library cell (block for block, and with the
same internal conduction as in isolation); no block exists that is not a cell, routing or a
support; the static conduction graph connects exactly the netlist's driver -> sink pairs, each at
the strength its sink needs, and connects nothing else (no shorts, no contention, no leaks into
or out of a cell except through its pins).

Assumed, and where the evidence comes from:
- **Cell function**: that a library cell computes its gate (or a macro its memory) is the
  celllib MCHPRS tests' job (truth tables, DFF sequences, macro proofs and spot checks), not
  LVS's. LVS proves the world contains those exact cells in an undisturbed context.
- **Pin strengths**: `min_strength` / `drive_strength` come from the cell geometry
  (`celllib::compute_port_models`, test `port_strength_model`).
- **Timing** (delays, races, pulse widths, hold) is STA's, the lockstep's and the hold check's;
  LVS ignores repeater delays in routing.
- **Dynamic behaviour**: the graph is "can power", not "powers now". A path that exists but is
  always blocked (e.g. a permanently locked repeater) still counts as connected for shorts and,
  for a lock edge, not for opens.

## 4. Soundness gaps and how they are handled

- **Static model, MCHPRS semantics.** The edge set is the DRC deck's model of MCHPRS (rev noted
  in `src/drc/mod.rs`), with micro-tests in `src/drc/mc_tests.rs`. Vanilla rules it does not
  model (vanilla tick order, update order) are outside LVS; vanilla-only geometry is the VAN
  DRC class.
- **Quasi-connectivity, observers, pistons, droppers, containers, redstone blocks, slabs used as
  conductors**: not modelled. None may appear outside a cell (`LVS.BLOCK.UNEXPLAINED`); inside
  a cell they are part of the checked template and covered by the cell tests.
- **Soft power** (dust weakly powering the block under it and the blocks it points into) is
  modelled, including the dust shape recomputed from the world. Weak power never reaches dust;
  strong power (torch below, repeater front, lever attach) reaches dust on all six faces.
- **Comparator side inputs** from dust and repeaters are edges (repeater -> perpendicular
  repeater is a lock edge). Both count for shorts only, never as a signal path.
- **Strength through cell interiors is not computed**: a driver's strength starts at the pin
  block; cell dust behind an output pin is not seeded (conservative for opens).
- **Analog nets** (`agni_analog`) get the digital check only (reached at strength >= the pin
  minimum); their exact sink strength is the DRC's ANA class.
- **Diagonal dust**: up-steps need a non-solid block above the lower dust and a
  non-transparent side block; down-steps need a non-solid side block. Glass and other
  transparent blocks only appear inside cells.
- **Coordinates**: the sidecar is schematic-relative. If a settled file had dropped its minimum
  layer the pads would not land on dust/levers and `LVS.PORT` would fire, never a silent shift.

## 5. Where it runs, runtime and results

`lvs::signoff` runs after the export in `prepare_mc` (sim-cpu-mc, sim-mc-lockstep,
sim-mc-clocked), `sim-mc` and `export-vanilla`, on the file sign-off simulates (`lvs_target`:
`<stem>.vanilla.schem`, or the raw export with vanilla rules off). Failure stops sign-off
before simulation, like HARD DRC. Metrics `lvs`, `lvs_errors`, `lvs_s`.

Runtime (read + check, release build, 2026-12-08). It needs no extra memory peak on the large
runs (p11 722 MB, pico_soc 1475 MB, same as without it), so the default is **on**:

| design | cells | blocks | elements | connections | LVS | time |
|---|---|---|---|---|---|---|
| 7-design suite | 1-69 | 112-8,684 | 56-4,342 | 3-146 | PASS | < 0.01 s each |
| romseq (ROM macro) | 93 | 39,106 | 19,443 | 219 | PASS | 0.03 s |
| picorv32 + RF macro, p11 placement | 5,589 | 1.94 M | 971 k | 11,669 | PASS | 1.75 s |
| pico_soc (ROM macro) | 11,571 | 4.02 M | 2.01 M | 25,367 | PASS | 3.41 s |

Fault injection (unit tests in `src/lvs/tests.rs`, and `lvs --edit` on real runs):

| fault | caught as |
|---|---|
| dust removed in front of an input pin (adder4) | `LVS.OPEN` (+ the orphaned support as UNEXPLAINED) |
| dust bridging two nets 2 blocks apart (adder4) | `LVS.SHORT` x3, `LVS.CONTENTION` x26 |
| routing repeater turned around (adder4) | `LVS.OPEN` (+ `LVS.FLOAT` downstream) |
| NAND torch removed / replaced by a redstone block / turned | `LVS.CELL.MISMATCH` (+ CTX) |
| dust beside an input pin, every cell block intact (adder4) | `LVS.CELL.CTX` only: 45/45 connections still "match" |
| stray torch; support removed under routing dust (xor_gate) | `LVS.BLOCK.UNEXPLAINED`; `LVS.BLOCK.UNSUPPORTED` |
| one repeater removed in the romseq ROM body (`--edit 9,1,31=minecraft:air`) | `LVS.CELL.MISMATCH` + `LVS.CELL.CTX` |
| pad lamps (sevenseg as a digit, `src/pads_tests.rs`): lamp turned to stone; listed under the wrong pad; not listed; a stray lamp under routing dust; an undriven repeater facing a lamp; one lamp turned to stone and taken off the list, with the lamp key known to LVS | `LVS.PORT`; `LVS.PORT`; `LVS.BLOCK.UNEXPLAINED` x11; `LVS.BLOCK.UNEXPLAINED`; `LVS.LAMP`; `LVS.PORT` (clean without the key) |

**Found in existing layouts:** the constant-output pads (section 2, "Constant outputs"): on
picorv32 p11, `eoi[0]`'s advertised pad held the clock wire and `trace_data[7..9]` a flop's
output wire. Fixed in the sidecar (no routing change; p11 route_state_hash 6c0f20dd73808367 is
unchanged). The alternative, building a real tie-0 pad for each constant output, costs routing
and changes routes. Nothing else: every other connection on every design matched.
