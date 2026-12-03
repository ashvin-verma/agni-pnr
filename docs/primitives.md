# Redstone as a process node: device catalogue, memory primitives, analog and pulse logic

Branch `device-primitives` (from master ac6076f). A study plus tests; no flow or default changed.
Ground truth is MCHPRS rev 8734f72 as embedded here: the interpreted engine (`mchprs_redstone`) and
the redpiler direct backend (`mchprs_redpiler`). Vanilla Minecraft is not the target.

Tests: `src/celllib/primitives_tests.rs`. Run
`cargo test --release primitives_tests -- --nocapture --test-threads=1` to print the `PRIM|` lines
quoted below. Every test runs each structure on three engines:

- **Interp**: the interpreted engine, as the celllib/mem/ROM tests use it;
- **Rp**: redpiler, un-optimised, as `sim-mc-clocked`, lockstep and the macro spot checks use it
  (wires stay nodes, so analog levels on wires can be read);
- **RpOpt**: redpiler with `optimize: true`, what a real server runs after `/redpiler compile -o`
  (wires are folded into weighted links; only diodes, torches and lamps can be read).

Marks: **[M]** = measured, with the test name; **[S]** = read from the MCHPRS source; **[E]** = estimate.
rt = redstone tick (repeater delay 1).

PLACEHOLDER_BODY
