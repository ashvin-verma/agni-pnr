# Several macros per design, and a systolic MAC array next to picorv32

Branch `multi-macro` (from master ac6076f, 2026-12-02/03). Before this, a design could hold one hard
macro: Abacus refused a second one ("macros overlap"). Now any number of tier macros work together:
register-file macros and ROMs, and several ROMs. Roadmap stage 2 (docs/roadmap.md) needed it: the
CPU's instruction ROM, its register-file macro and the weight ROMs of a MAC array in one design. The
second half of this note is that design: picorv32 + a 4x4 int8 systolic array with six macros.

## 1. The rule: macro footprints are disjoint

Every macro keeps its whole footprint (x by z: body plus riser strips) one spacing (the placer's
cell spacing, 8 on large designs) away from every other macro's footprint. Standard cells and
routes may still cover any tier body; they lose only the riser strips, as with one macro.

Why a body may not sit under another macro (under its strips or its body):
- **A riser crosses the tiers.** A tier macro's pins sit at y 0 and every pin has a staircase riser
  down to its own body (12 levels for the register file, `mem::TIER_D`; 8 for a ROM,
  `rom::ROM_TIER_D`). If macro B's body lay under macro A's footprint, A's risers (under A's strip
  keep-outs) would pass through B's body and short against its blocks. A's strips are at the north
  and south edges of its footprint, so B could only fit between them, i.e. under A's own body.
- **The bodies share depths.** Both kinds of body start just below the logic tier
  (`LOGIC_TIER_MIN_Y` -5) and their depth ranges overlap (whole macro 20 high for the RF, 11 for a
  ROM), so two bodies at the same (x, z) collide in y. Stacking them would need tiers at different
  depths with longer risers for the lower one (option M2 of docs/mem_rom.md section 3), a per-design
  depth assignment and a new timing proof per riser length. Stage 2 does not need that: the six
  macro footprints of the systolic SoC below cover about 5% of its die.
- **One spacing is electrically enough.** Redstone couples at most one block away (a component powers
  the block it points into; a powered solid powers its neighbours), so 8 blocks of air between two
  bodies decouple them. The same spacing already separates standard cells.
- **Logic over a body is free.** The body is below the routing grid; the logic tier above it is not
  touched. This is unchanged and is why each extra macro costs only its riser strips in logic area.

## 2. Where each part handles it

| part | what changed |
|---|---|
| Abacus macro placement (`placer/import.rs abacus_legalize`) | macros go largest first, each at its gpl target snapped to a row (the old rule). A macro whose footprint meets an earlier one moves to the nearest free slot: x at the target, abutting an earlier macro on either side, or at a die edge; any row; least squared displacement. Logged as `macro N moved from .. to ..`. No slot: `AreaTooSmall`, so the die grows (`with_die_growth`). With one macro the placement is the old one exactly. `macros_clear` now also checks macro against macro. |
| riser keep-outs | every macro's strips close the rows they meet (Abacus), the router grid (`router/mod.rs`) and gpl density; all three were already per cell. |
| gpl (`tools/gpl/gpl.py`) | with two or more macros, after every step overlapping footprints are pushed apart along the shallower axis (x with two spacings, z with one spacing plus one row pitch for the legalizer's clamp and row snap); edge macros count as fixed after their edge snap. Density still sees only a tier macro's strips. Nothing changes with 0-1 macros. |
| die size (`placer/mod.rs effective_area`) | with two or more macros the die is at least the padded footprints over `MACRO_PACK` (0.5) and each side at least the largest macro plus margins. `padded_mass` is unchanged (it counts the strips, as gpl does). 0-1 macro: old rule. Auto-grow covers the rest. |
| STA, hold, lockstep, gate model | already per cell, nothing changed: every macro's C pin is a capture endpoint with its own clock arrival, its outputs launch at its own access time, hold uses each macro's measured hold, the clock high is the largest `min_high`, the low time covers the longest access, `sim::redstone::Mem` holds one memory per macro cell and lockstep checks every register-file macro's contents. The runs below exercise all of it with up to six macros. |
| synthesis (`examples/rom/run.sh`) | counts the ROMs in the source instead of asserting one memory; `RF=1` keeps the CPU register file as a `$mem_v2` for the register-file macro (`<design>_rf_synth.json`). `flow.sh DESIGN_rf` uses that netlist with the plain design's vectors (set `AGNI_MEM_MACRO=1`). |

**Same behaviour with 0-1 macro** (route hashes on saved placements, `route-bench --placement-init P
--refine-temp 0`, branch binary): pico_soc s11 (one ROM) `0792423f99ace96e` = the mem-rom run;
picorv32 + register-file macro p11 `38523fd3fb83e1eb` = the defaults-tw5-die run. Suite 7/7 at gate
level and in MCHPRS, `cargo test --release` 116 passed.

## 3. The systolic MAC array (`examples/rom/sa4.v`, `pico_sa.v`)

- **Array**: 4x4 weight-stationary PEs (`sa_pe`): a stationary int8 weight, x moves one PE east per
  cycle, an 18-bit partial sum moves one PE south per cycle with x*w added. Row i's activation is
  skewed by i cycles, so column j's dot product leaves the bottom row 3 + j cycles after injection.
  Idle cycles carry x = 0, so four 24-bit column accumulators add the bottom row every cycle without
  a valid bit.
- **Weights**: one 16 x 32 ROM per row (`sa_w<i>.hex`): word k holds row i's four weights of set k.
  Selecting set k registers the ROM address; the PEs load the ROM word two edges later.
- **Coprocessor**: memory-mapped on picorv32's bus beside the 256 x 32 instruction ROM: stores to
  WSEL / ACT / CLR (0x1000_0010/14/18), loads from ACC0..3 (0x1000_0020..2C), and the OUT register
  (0x1000_0000) whose stores the testbench and the `.tv` see.
- **Program** (`pico_prog.py sa`): four jobs (weight sets 0, 5, 15, 9; 4, 3, 4 and 6 vectors; set 15
  and job 3 hold the int8 corners -128/127). Per job: select weights, clear, stream the vectors,
  read the four accumulators and store each to OUT; then a checksum and 123456789. The 18 expected
  stores come from the matrix arithmetic in Python (`expected_sa`), not from the RTL.
- **Size**: 15,763 cells (1,269 flops) + 6 macros: register file 32x32, instruction ROM 256x32, four
  weight ROMs 16x32 (access 38 rt each).

## 4. Results

Binary: this branch (`tmp/mm/agni-mm1.exe`, from 367f7dc's sources). Flow: `examples/rom/flow.sh` =
place-export, gpl (defaults), `sim-mc-lockstep --placement-init --refine-temp 0 --sta` (route,
DRC/ERC sign-off, hold plan, MCHPRS on a real clock, every pin vs gate level every cycle, the
vectors). Every row: 0 failed nets after sink repair, 0 HARD DRC, 0 router violations, 0 hold
violations, lockstep clean, CHECK PASS. Logs in `tmp/mm/` of the branch worktree (gitignored).

| design | macros | cells | die | schem | reg2reg / high | period | wall / peak |
|---|---|---|---|---|---|---|---|
| rom2 s1 / s2 (`AGNI_DRC=1`) / s3 (`AGNI_DRC=1`) | 2 ROMs (32x16, 16x8) | 118 | 240x224 | 234x17x226 | 101 / 20, 95 / 20, 83 / 26 | 152 / 144 / 145 rt | 19-29 s / < 0.1 GB |
| **pico_soc_rf s11** | RF + ROM 256x32 | 5,673 | 1488x1472 | 1493x21x1458 | 340 / 119 | **600 rt** | 191 s / 767 MB |
| pico_soc_rf s1 | RF + ROM 256x32 | 5,673 | 1488x1472 | 1492x21x1458 | 340 / 103 | 584 rt | 258 s / 769 MB |
| **pico_sa_rf s1** | RF + ROM 256x32 + 4 ROMs 16x32 | 15,763 | 2496x2496 | 2501x21x2498 | 414 / 110 | **864 rt** | 537 s / 1.87 GB |
| pico_sa_rf s2 | same | 15,763 | 2496x2496 | 2499x21x2494 | 437 / 134 | 827 rt | 592 s / 1.90 GB |

- pico_soc_rf runs the same program as pico_soc (1506 cycles, 32 stores ending in 123456789) with the
  register file in the macro: 600 rt against 815 rt with flops (mem-rom branch, s11), die 1488x1472
  against 2192x2176, 767 MB against 1.56 GB. Lockstep 0 of 1507 cycles differ (17,358 pins).
- pico_sa_rf: 1055 cycles, the 18 stores in order (`.tv` from the RTL, which matched the Python
  expectation), 0 of 1056 lockstep cycles differ (47,864 pins). gpl kept the six macros apart: no
  legalizer move was needed. Period bound: input paths (resetn, 864) over register paths (734) on s1.
- rom2: the legalizer moved the smaller ROM on every seed (see open issues).
- Peaks are the flow's sampled peak working set of the binary's process name; with parallel runs of
  one binary they can include another run (rom2 s3 shares a name with pico_sa s1; the pico_sa s2
  and pico_soc_rf s1 runs used their own names).

## 5. Open issues

- Small designs (< 1000 cells) export the gpl problem at spacing 8 but route at spacing 4 first, so
  gpl's die is larger than the routed die and positions are rescaled (rom2: 304x304 -> 240x224).
  The rescaling shrinks the gap gpl kept between macros, so Abacus moves a macro. Harmless (it found
  a slot every time) but gpl's separation is not what the legalizer sees on small designs. Pre-existing
  mismatch; the fix would be to export at the routed spacing.
- Macros under the logic cannot stack (M2); a riser strip still has a fixed orientation (inputs north).
  With 3 or more stacked layers a macro can instead sit inside the stack, its body in the layer under
  its pins (`macros.stack`, docs/routing_3d.md section 5.5): two planes of macros, each with disjoint
  footprints.
- The macro slot search is greedy (largest first, nearest slot); fine for a handful of macros, not a
  packer. With tens of macros (stage 3 banks) a real macro placer in gpl would be needed.
  Measured on pico_tdma8n_rf at 4 layers (20 macros, docs/routing_3d.md section 5.8): the slots
  run out on 1 placement of 16 at `place.macro_pack` 0.5 and on 6 of 16 at 0.6, and the die then
  grows by 10% per side. Since 2026-12-23 the legalizer packs instead (`src/placer/macro_pack.rs`,
  docs/routing_3d.md section 5.9): every pair of macros keeps the relation the placer gave it
  (west-of or north-of) where the die allows, and all macros give way a little. Above 1 layer
  that is the rule; on 1 layer the slot search still runs first, so flat routes are unchanged,
  and the packing takes over only where the slots find no room (`place.macro_legal`).
- pico_sa's period is bound by the resetn input paths and the clock tree (arrival 2..409 rt over a
  2496-block die); the array's own reg2reg is not the limit. The high time (110-134) comes from hold.
- The array is fed by the CPU (one vector per store, about 10 CPU cycles each), so it is far from
  its 1 vector/cycle throughput; a DMA or a vector buffer is stage 3 work.
  Done on branch sa-dma (docs/sa_dma.md): a DMA streams an activation buffer at 1 vector/cycle.
  sa4.v's input skew also gives rows 0 and 1 the same delay (see sa_dma.md section 2).
