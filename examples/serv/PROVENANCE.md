# serv_rf_top (SERV bit-serial RV32I, flop register file)

* Upstream: https://github.com/olofk/serv commit f200eb2ed7b69ac1c6b8eddd47654522aeee5ce8, ISC licence.
  `third_party/serv/*.v` are unmodified copies of `rtl/*.v`.
* Top `serv_rf_top`, all parameters at their defaults (RESET_PC 0, CSR on, MDU off, RF_WIDTH 2).
  The 576x2 register-file memory becomes flops, so this is the enable-flop-heavy choice.
* Chosen, with sha256, before any synthesis or place/route run. Placement seeds fixed: gpl.py `--seed` 1, 2, 3.
