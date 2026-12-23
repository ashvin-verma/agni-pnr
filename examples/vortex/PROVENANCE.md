# Vortex GPU (vx_soc)

* Upstream: https://github.com/vortexgpgpu/vortex commit `fcc488cdc9d1c3329e324fb5be6eb5fdf4fd4f75`
  (2026-12-09, `VERSION` 3.0), Apache License 2.0. Copyright 2019-2023 the Vortex authors
  (file headers).
* **The RTL is not in this repository.** The scripts here read a clone at that commit and use
  it unmodified (`hw/rtl/{.,libs,interfaces,core,mem,vm,cache}/*.sv` and the `.vh` headers:
  247 files, 2.5 MB). The licence would allow vendoring them (Apache-2.0 into an MIT repository:
  keep the licence text and the file headers, state changes; upstream has no NOTICE file); they
  are left out because of their size and because nothing is changed.

  ```sh
  git clone --filter=blob:none --no-checkout https://github.com/vortexgpgpu/vortex
  cd vortex && git sparse-checkout set ci hw/rtl hw/dpi && git checkout fcc488cdc9d1c3329e324fb5be6eb5fdf4fd4f75
  ```
* Only upstream script that is run: `ci/gen_config.py` (read before use: it turns
  `VX_config.toml` / `VX_types.toml` into `VX_config.vh` / `VX_types.vh`; plain Python, no
  network, no subprocess), with `python -I`. Nothing else of upstream's build is executed.
* Top: `Vortex` (`hw/rtl/Vortex.sv`): kernel management unit, one cluster, one socket, one core,
  the cache wrappers in bypass mode, the memory arbiter.
* Configuration (`vortex.cfg`; every other knob at upstream's default):

  | flag | meaning |
  |---|---|
  | `VX_CFG_NUM_CLUSTERS=1 VX_CFG_NUM_CORES=1` | one core |
  | `VX_CFG_NUM_WARPS=1 VX_CFG_NUM_THREADS=1` | one warp of one thread (upstream default 4 x 4) |
  | `VX_CFG_ICACHE_DISABLE VX_CFG_DCACHE_DISABLE VX_CFG_LMEM_DISABLE` | no caches, no local memory: the core's fetch and data requests go to the memory bus |
  | `VX_CFG_EXT_F_DISABLE VX_CFG_EXT_M_DISABLE VX_CFG_EXT_ZICOND_DISABLE` | RV32I + Zicsr + the Vortex GPU instructions (tmc, wspawn, split, join, bar, pred, wsync) |
  | `VX_CFG_MEM_BLOCK_SIZE=4 VX_CFG_PLATFORM_MEMORY_NUM_BANKS=1` | one 32-bit word memory port (default: two ports of 512-bit blocks) |

  plus `VX_CFG_XLEN=32 VX_CFG_XLEN_32 NDEBUG SYNTHESIS YOSYS` (as upstream's `hw/syn/yosys`), and
  no `ASIC`, so every RAM stays a behavioural memory.
* Frontends: synthesis reads the SystemVerilog with Yosys' slang plugin (`read_slang`, as upstream's
  Yosys flow). The RTL simulation uses a different frontend: sv2v v0.0.13
  (https://github.com/zachjs/sv2v, BSD-3-Clause; Windows release zip sha256
  `5fd5ae5177d88999e333db21cdfa1796e60e557586df10bc0bdd378b94e9eb71`) to plain Verilog, then
  iverilog. Mechanical changes on that path only, none touching logic: sv2v on Windows cannot
  write non-ASCII characters, so `vortex_sv2v.sh` feeds it a copy with those bytes (in comments and
  assertion messages) replaced by `-`; and `sv2v_post.py` removes the 121 elaboration-time
  `STATIC_ASSERT` blocks from the result (iverilog cannot evaluate some of their conditions) and
  declares four constant width functions at module level, dropping the hierarchical names sv2v
  refers to them by (iverilog does not resolve those).
* Written here, MIT like the rest of the repository: `vx_soc.v` (host sequencer, memories),
  `vx_prog.py` (the two kernels, assembled by `examples/rom/pico_prog.py`'s assembler, and the
  expected results from Python arithmetic), `vx_soc_tb.v`, the scripts. The kernel entry code
  follows the layout of upstream's `sw/kernel/src/vx_start.S` (five instructions; the hardware
  depends on their size) and is written out again in `vx_prog.py`, not copied.
* `vx_soc.tv` and the netlist (`vx_soc_rf_synth.json`, not in git) are derived from Vortex and
  stay under Apache-2.0.

## Other cores looked at

| core | licence | note |
|---|---|---|
| adam-maj/tiny-gpu (commit `02b6c2ce`, 2024-05-01) | **none** (no licence file; issue #7 "No License" open since 2024-04) | 21,032 cells at its default 2 cores x 4 threads, 5,257 at 1 x 2 (our recipe, after sv2v). Neither the RTL nor a netlist of it may be redistributed, so nothing of it is here. |
| VerticalResearchGroup/miaow | BSD-3-Clause | AMD Southern Islands compute unit in Verilog; far larger than Vortex's minimum. Not measured. |
| jbush001/NyuziProcessor | Apache-2.0 | 16-lane vector CPU for GPGPU work, SystemVerilog; needs caches. Not measured. |
| THU-DSP-LAB/ventus-gpgpu | MulanPSL-2.0 (permissive) | RISC-V vector GPGPU in Chisel. Not measured. |
| Jerc007/Open-GPGPU-FlexGrip- (FlexGripPlus) | MIT | VHDL (needs the GHDL plugin). Not measured. |
| asicguy/gplgpu | GPL-3.0 | fixed-function 2D/3D; copyleft, not for vendoring into an MIT repository. |

Licences as reported by the GitHub API on 2026-12-10.
