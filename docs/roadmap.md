# Roadmap

Target progression, set 2026-12-02. Each stage builds on the memory macros, 3D stacking and clock work of the one before.

| stage | target | needs | status |
|---|---|---|---|
| 1 | **CPU** running from on-die ROM, self-contained in MCHPRS (only clk/reset levers) | ROM macro, regfile macro, tiered placement | **done 2026-12-02**: picorv32 runs a program from an on-die 256x32 ROM in MCHPRS with only clk/resetn (815 rt, CHECK PASS, lockstep clean); see docs/mem_rom.md |
| 2 | **CPU + systolic array** (MAC array coprocessor) | MAC cells, weight ROM, multiple macros per design | **done 2026-12-03** (branch multi-macro): picorv32 + 4x4 int8 weight-stationary systolic array, per-row weight ROMs, register-file macro + instruction ROM (6 macros, 15.8k cells), program checked against Python, CHECK PASS and lockstep clean in MCHPRS at 864 / 827 rt; see docs/multi_macro.md. Next: column-mux ROM, feeding the array faster than one vector per CPU store |
| 2a | weight-storage study: hardwired vs ROM + MAC vs in-ROM binary, 16x16 layer | `examples/weights/`, docs/weights_3way.md | **done 2026-12-03**: all designs CHECK PASS in MCHPRS. Hardwired logic is 2-4x faster per block at 256 weights but costs 40-230x the ROM's blocks per weight and stops winning above ~1-2k weights. Plan: ROM + ternary adder lanes (5x cheaper per MAC than int8, needs QAT); no in-ROM compute macro |
| 3 | **TPU-like architecture**: weight-stationary array, weight ROM/SRAM, activation buffer, sequencer | parameterised 1RW/1R1W RAMs with banking, multi-macro tiers, faster clock | not started |
| 4 | **LLM chip**: a small transformer in redstone, compiled from Verilog | large ROM/SRAM, tiled place and route, about 400–700 rt clock | not started |

Reference points (2026-12-01 research): CraftGPT is 5.1M params and about 439M blocks, hand-built,
about 2 h per response at 40,000x in MCHPRS. Rough estimates for ours: 64 MACs at 700 rt is about
35 min per token; 256 MACs at 400 rt is about 5 min per token.
