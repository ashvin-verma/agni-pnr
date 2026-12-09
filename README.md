# agni-pnr

A place-and-route compiler that turns Verilog into Minecraft redstone.

```
design.v ─[Yosys]─> netlist.json ─[agni-pnr: place, route, sign-off]─> design.schem
                                                                         │
                                                  simulated and checked in MCHPRS
```

agni-pnr synthesizes a design with Yosys and maps it onto a library of redstone cells. It places the cells (analytic global placement plus macro tiers), routes the nets with a negotiated-congestion maze router that inserts repeaters, and writes a Sponge `.schem`. Every result is then signed off by simulating the built world in [MCHPRS](https://github.com/MCHPR/MCHPRS) (through a [fork](https://github.com/ashvin-verma/MCHPRS/tree/agni-parity) with a vanilla-parity mode). The sign-off checks functional results against gate-level simulation cycle by cycle, at a clock period derived from static timing.

## What it can build

All of these pass sign-off: 0 failed nets, 0 hard DRC/ERC violations, 0 hold violations, lockstep against gate-level sim, and a program self-check in MCHPRS. Periods are in redstone ticks (rt).

| design | what | period |
|---|---|---|
| picorv32 + register-file macro | RV32 CPU running a program | 474 rt |
| pico_soc | picorv32 running from an on-die instruction ROM; only clk/reset are external | 431–483 rt |
| pico_sa_rf | CPU plus a 4x4 int8 weight-stationary systolic array, with weight ROMs | 406–444 rt |
| pico_tdma8n_rf | CPU plus a DMA-fed 8x8 ternary ({-1,0,+1}) systolic array | 527–621 rt |
| SERV, SHA-256 | bit-serial RISC-V core, hash core | 330–368, 515–542 rt |

There's also a 7-design regression suite (adders, ALU, counter, shifter, multiplier, 7-segment decoder) in `examples/`.

The long-term goal is a CPU, then a CPU with a systolic array, then a TPU-like accelerator, then a small LLM chip. See [docs/roadmap.md](docs/roadmap.md).

## Features

- **Cells and macros:** standard cells (including a comparator XOR and pulsed latches), register-file macros, and 2-D column-mux ROMs. Macros are placed in tiers, with an optional annealer (`place.macro_place: sa`).
- **Router:** negotiated-congestion A* with automatic repeater insertion. It audits geometry against a DRC/ERC rule deck ([docs/rule_deck.md](docs/rule_deck.md)). An optional H-tree or fishbone clock tree is available (`route.clock_tree`, off by default).
- **Stacked layers:** `place.layers: 4` stacks four copies of the cell-and-wire layer, joined by staircases the router already builds. On SERV this cuts the footprint to 0.26x, blocks to 0.7x and the period to 0.54-0.62x. It is opt-in, and recommended for wire-bound and macro-heavy designs ([docs/routing_3d.md](docs/routing_3d.md)).
- **Layout vs schematic:** sign-off reads the netlist back out of the built world and proves it matches the synthesized netlist ([docs/lvs.md](docs/lvs.md)).
- **Timing:** STA and a hold-fix plan. The sign-off contract checks state at the published period, then checks every pin at the settled period ([docs/signoff.md](docs/signoff.md)).
- **Vanilla compatibility:** the build obeys vanilla redstone rules. That covers block support, quasi-connectivity hazards, and torch burnout (measured in an interpreted-engine window by default). It writes a settled `.vanilla.schem` and forceload helpers ([docs/vanilla_compat.md](docs/vanilla_compat.md)). The vanilla rules come from public documentation only (the Minecraft Wiki and community specs).
- **Run layer:** typed YAML config with dotted keys and `--set` overrides. Each run writes `manifest.json` and `metrics.json`. A `farm` command runs QoR matrices against a baseline ([docs/config.md](docs/config.md)).

## Requirements

- Rust (stable). Cargo fetches the MCHPRS crates from the fork automatically.
- [Yosys](https://github.com/YosysHQ/yosys); Icarus Verilog (`iverilog`, `vvp`) for pre-synthesis simulation.
- Python 3 with `numpy` and `torch`, for the global placer in `tools/gpl/`.

## Quick start

```sh
cargo build --release

# Regression suite: gate-level sim, then place, route and simulate in MCHPRS
sh examples/run_suite.sh

# A full flow from a design config (synthesis, place, route, sign-off)
./target/release/agni-pnr flow --config farm/designs/counter4.yaml
./target/release/agni-pnr flow --config farm/designs/picorv32_macro.yaml --set place.seed=2

# A QoR matrix against a baseline
./target/release/agni-pnr farm farm/suite.yaml
```

Design configs live in `farm/designs/`, and every key is documented in [docs/config.md](docs/config.md). Each run directory holds the `.schem`, the `.vanilla.schem`, a port map, `manifest.json` and `metrics.json`.

## Layout

| path | contents |
|---|---|
| `src/netlist/` | Yosys JSON parser and netlist IR |
| `src/celllib/` | cell and macro definitions (gates, flops, register file, ROM) |
| `src/placer/`, `tools/gpl/` | placement: legalizer and annealer in Rust, analytic global placer in Python |
| `src/router/` | maze router, negotiation, repair, clock tree |
| `src/sim/` | redstone and gate-level sim, MCHPRS harness, lockstep, hold, burnout |
| `src/export/` | `.schem` writer |
| `examples/` | Verilog, testbenches and synthesized netlists (CPU, ROM, systolic-array and DMA designs under `examples/rom/`) |
| `farm/` | design configs and QoR baselines |
| `docs/` | design notes and results |

## Status

This is a hobby project under active development, so interfaces and defaults change often. Results in `docs/` are dated.

## License

MIT. See [LICENSE](LICENSE).
