# VexRiscv sources

Pre-generated Verilog, unmodified, from LiteX's VexRiscv package:

- Repository: https://github.com/litex-hub/pythondata-cpu-vexriscv
- Commit: `642ecfed1c84460555d6d803d660cc60cfc1ecb6` (2026-06-02)
- Path: `pythondata_cpu_vexriscv/verilog/`
- Core source (submodule `ext/VexRiscv`): https://github.com/SpinalHDL/VexRiscv
  at `b6118e5cc2a33323425df6455697139021d50c72`; the files' headers say
  SpinalHDL v1.9.4 (git head 270018552577f3bb8e5339ee2583c9c22d324215), VexRiscv
  git hash 8542a5786b26857f3ef830ae9e72eec031df42d3.
- License: MIT (`upstream/LICENSE`, from the same commit). VexRiscv itself is MIT.

| file | generator flags (`upstream/Makefile`) | sha256 (LF, as fetched) |
|---|---|---|
| VexRiscv_Min.v  | `--iCacheSize 0 --dCacheSize 0 --mulDiv false --singleCycleShift false --singleCycleMulDiv false --bypass false --prediction none` | 758874a989724fe2b92a5413b43265c9a5129638fee9d7358fcd6724992b598f |
| VexRiscv_Lite.v | `--iCacheSize 2048 --dCacheSize 0 --mulDiv true --singleCycleShift false --singleCycleMulDiv false` | 90e0b8f5912df2532d12bc766b110a632c1b85dd82b8aecd431d715c25f4cbbe |
| VexRiscv.v      | defaults (4 KiB I$ + 4 KiB D$, M, bypass, single-cycle shift/mul) | 29be0fd1072159749ada7bd16c410456830a302bec39480f1f4fe1a07da3372b |
| VexRiscv_Full.v | `--csrPluginConfig all` (defaults + full CSR set) | 1ee38dc4b0f3a2ce08de9df1f8e2bb8fceb628a89adb7f624f38ae44cebe9fcc |

Also fetched: `upstream/Makefile`, `upstream/GenCoreDefault.scala` (the generator,
for the plugin list). Git may check the `.v` files out with CRLF on Windows; the
blobs are the LF bytes above.

## What the chosen variant (Min) implements

GenCoreDefault with `csrPluginConfig = "small"`:
`CsrPluginConfig.small(mtvecInit).copy(mtvecAccess = WRITE_ONLY, ecallGen = true, wfiGenAsNop = true)`,
plus `DecoderSimplePlugin(catchIllegalInstruction = true)`, `DBusSimplePlugin(catchAddressMisaligned = true)`,
`ExternalInterruptArrayPlugin` (mask CSR 0xBC0, pending CSR 0xFC0).

- Machine mode only: mstatus (MIE/MPIE/MPP), mie, mip, mtvec (write-only, direct),
  mepc (RW), mcause/mtval (read-only), mret, ecall.
- Traps: ecall (11), illegal instruction (2), misaligned load/store/branch.
  `ebreakGen` is false in the small config, so EBREAK is not decoded and traps as
  illegal instruction (cause 2), not breakpoint (3). The test program expects that.
- Interrupts: timer (`timerInterrupt`, cause 0x80000007), external through the
  32-bit LiteX array (cause 0x8000000B), software input exists.
- RV32I, no M, no bypass, iterative shifter, no caches: two Wishbone-classic
  masters (iBus read-only, dBus with SEL), synchronous active-high reset, one clock.
- Register file: 32x32 memory with synchronous read (mapped to flops).
