# sha256 (secworks SHA-256 core with its 32-bit bus wrapper)

* Upstream: https://github.com/secworks/sha256 commit 837c5cc396f001d18f2c765721c585716eb439ae, BSD 2-clause.
  `third_party/sha256_secworks/*.v` are unmodified copies of `src/rtl/*.v`.
* Top `sha256`. Datapath-heavy (seven 32-bit adders, wide high-fanout muxes), about 1,800 flops, few pads.
  Upstream uses asynchronous reset and the cell library has none, so synthesis maps async-reset flops
  to sync-reset flops (`adff2sdff.v`; RTL unchanged; same behaviour when reset_n is low across a clock edge).
  (yosys `async2sync` was rejected before any place/route run: it also puts a reset mux on every Q.)
* Known answers: FIPS 180-2 vectors ("abc", and the two-block 448-bit message).
* Chosen, with serv, before any synthesis or place/route run. Placement seeds fixed: gpl.py `--seed` 1, 2, 3.
