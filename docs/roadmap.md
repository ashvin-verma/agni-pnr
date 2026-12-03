# Roadmap

Target progression, set 2026-12-02. Each stage builds on the memory macros, 3D stacking and clock work of the one before.

| stage | target | needs | status |
|---|---|---|---|
| 1 | **CPU** running from on-die ROM, self-contained in MCHPRS (only clk/reset levers) | ROM macro, regfile macro, tiered placement | **done 2026-12-02**: picorv32 runs a program from an on-die 256x32 ROM in MCHPRS with only clk/resetn (815 rt, CHECK PASS, lockstep clean); see docs/mem_rom.md |
| 2 | **CPU + systolic array** (MAC array coprocessor) | MAC cells, weight ROM, multiple macros per design | first block done: 4-lane int8 MAC with a 64x32 weight ROM passes in MCHPRS (316 rt); next: multi-macro, column-mux ROM, a MAC array |
| 3 | **TPU-like architecture**: weight-stationary array, weight ROM/SRAM, activation buffer, sequencer | parameterised 1RW/1R1W RAMs with banking, multi-macro tiers, faster clock | not started |
| 4 | **LLM chip**: a small transformer in redstone, compiled from Verilog | large ROM/SRAM, tiled place and route, about 400–700 rt clock | not started |

Reference points (2026-12-01 research): CraftGPT is 5.1M params and about 439M blocks, hand-built,
about 2 h per response at 40,000x in MCHPRS. Rough estimates for ours: 64 MACs at 700 rt is about
35 min per token; 256 MACs at 400 rt is about 5 min per token.
