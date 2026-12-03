# Several macros per design

Branch `multi-macro` (from master ac6076f, 2026-12-02). Before this, a design could hold one hard
macro: Abacus refused a second one ("macros overlap"). Now any number of tier macros work together:
register-file macros and ROMs, and several ROMs. Roadmap stage 2 (docs/roadmap.md) needs it: the
CPU's instruction ROM, its register-file macro and the weight ROMs of a MAC array in one design.

## 1. The rule: macro footprints are disjoint

Every macro keeps its whole footprint (x by z: body plus riser strips) one spacing (`AGNI_SPACING_X/Z`,
8) away from every other macro's footprint. Standard cells and routes may still cover any tier body;
they lose only the riser strips, as with one macro.

Why bodies may not sit under each other's logic, or under each other at all:
- **A riser crosses the tiers.** A tier macro's pins sit at y 0 and every pin has a staircase riser down
  to its own body (12 levels for the register file, 8 for a ROM). If macro B's body lay under macro A's
  footprint, A's risers (and the strip keep-out above them) would pass through B's body, and the body
  blocks would short them. The riser strips are at the north and south edges of the footprint, so
  "only the strips must be clear" would still have to place B under A's body between A's strips.
- **The bodies share depths.** The register-file body spans y -6..-25 and the ROM body y -6..-13 or so
  (tiers 12 and 8). Two bodies at the same (x, z) collide in y. Stacking them would need tiers at
  different depths and longer risers for the lower one (option M2 of docs/mem_rom.md section 3), a
  per-design depth assignment, and a new proof per riser length. Nothing in stage 2 needs that: the
  footprints of all six macros of the systolic SoC cover a few percent of the die.
- **One spacing is electrically enough.** Redstone interacts at most one block away (a component
  powers the block it points into, a powered solid powers its neighbours), so with 8 blocks of air
  between two bodies nothing couples. The same spacing already separates standard cells.
- **Logic over a body is free.** The body is below the routing grid; the logic tier above it is not
  touched. This is unchanged and is why several macros cost only their riser strips in logic area.

## 2. Where each part handles it

| part | what changed |
|---|---|
| Abacus macro placement (`placer/import.rs abacus_legalize`) | macros go largest first, each at its gpl target snapped to a row (old rule). A macro whose footprint meets an earlier one moves to the nearest free slot (x at the target, abutting an earlier macro on either side, or a die edge; any row; least squared displacement). No slot: `AreaTooSmall`, so the die grows (`with_die_growth`). With one macro the placement is the old one exactly. `macros_clear` now also checks macro against macro. |
| riser keep-outs | every macro's strips close the rows they meet (Abacus), the router grid (`router/mod.rs`, already per cell) and gpl density (already per cell). |
| gpl (`tools/gpl/gpl.py`) | with two or more macros, after every step overlapping macro footprints are pushed apart along the shallower axis (z with one extra row pitch for the legalizer's row snap); edge macros count as fixed after their snap. Density still sees only a tier macro's strips. Nothing changes with 0-1 macros. |
| die size (`placer/mod.rs effective_area`) | with two or more macros the die is at least the macros' padded footprints over `MACRO_PACK` (0.5), and each side at least the largest macro plus margins. `padded_mass` is unchanged (it counts the strips, as gpl does). 0-1 macro: old rule. Auto-grow covers the rest. |
| STA, hold, lockstep, gate model | already per cell: every macro's C pin is a capture endpoint with its own clock arrival, its outputs launch at its own access time, the hold plan uses each macro's measured hold, the clock high is the largest `min_high`, the clock low covers the longest access; `sim::redstone::Mem` holds one memory per macro cell, lockstep checks every register-file macro's contents. Nothing needed changing; the multi-macro runs below exercise it. |
| synthesis (`examples/rom/run.sh`) | counts the ROMs in the source instead of asserting one memory; `RF=1` keeps the CPU register file as a `$mem_v2` for the register-file macro (`<design>_rf_synth.json`). |
