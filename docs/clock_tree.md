# Clock tree (`route.clock_tree`) — status: experimental, default off

`route.clock_tree: off | htree | fishbone` (keys under `route.tree`: `tile`, `rib`,
`min_sinks`, `reset`, `reset_min_sinks`, `balance`, `gpl_uniform_clock`).
Code: `src/router/ctree.rs`, hook in `src/router/mod.rs` (`route_guarded`,
`route_with_negotiation`), gpl clock model in `src/flow.rs` / `tools/gpl/gpl.py`.

## Design
* Each tree net (clock: >= `min_sinks` sinks on a sequential cell's C pin; reset with
  `tree.reset`) gets 3 private layers above the routing stack (y = top+2+3k); the
  generic router never enters them (`block_above`). The net is built before
  negotiation and frozen (repair never rips it).
* **htree**: pruned H-tree (Bakoglu; MMM recursive bisection, longer axis first, uniform
  leaf depth), one repeater count per depth (gap <= 13 → >= 2 strength at every line
  end) so every root→leaf path has the same repeater count; feeder from the clock
  port via ordinary A* to a straight run into the root; drops by A* from the leaf
  segment; then *balance*: raise unshared drop repeater delays (1→4 rt) up to the
  slowest drop (DME-style post-tuning). gpl's placement STA uses a uniform clock.
* **fishbone**: trunk from the port side, ribs every `rib` blocks; arrival grows
  monotonically with distance (≈ the old routed clock, which the placer's
  distance model already exploits as useful skew), no insertion delay near the port.
* STA / hold / burnout / timing graph all read `net_cell_arrivals`, so the real tree
  arrivals reach the at-speed contract and hold plan with no extra code.

## Sources
* H. B. Bakoglu, *Circuits, Interconnections and Packaging for VLSI*, 1990 (H-tree).
* M. Jackson, A. Srinivasan, E. Kuh, "Clock routing for high-performance ICs", DAC 1990 (MMM).
* T.-H. Chao et al., "Zero skew clock routing with minimum wirelength", IEEE TCAS-II 1992 (DME);
  J. Cong, A. Kahng, C.-K. Koh, C.-W. A. Tsao, "Bounded-skew clock and Steiner routing", ACM TODAES 1998.
* K. Han, A. B. Kahng, J. Li, "Optimal generalized H-tree topology and buffering for
  high-performance and low-power clock distribution", IEEE TCAD 2020 (TritonCTS 2.0 GH-tree);
  OpenROAD `src/cts/README.md`.
* J. P. Fishburn, "Clock skew optimization", IEEE Trans. Computers 1990 (useful skew).

## Results (full flow, 2026-12-04; logs `tmp/ct/runs/<run>.log`, `python tmp/ct/table.py <runs>`)
old = agni-base (8722ec8), htree = agni-ct2/ct3, fishbone = agni-ct3. Period in rt; "bar" = full bar.

| design | old s1 / s2 | htree s1 / s2 | fishbone s1 / s2 |
|---|---|---|---|
| SERV | 330 / 368 (arr 0..211, high 50) | 327 / 332 (arr 204..210, high 10) | 301 / 349 (arr 4..213, high 31) |
| picorv32+macro | 412 / 400 (arr 2..222, high 68) | 534 / 539 (arr 200..240, clk2out 430) | 412 / 393 |
| pico_soc | 469 / 399 | not run | s1 FAIL: clock net unrouted |
| pico_sa_rf | 406 / 444 | not run | FAIL / FAIL: clock net unrouted |
| SHA-256 | 542 / 515 | s1 aborted (insertion 329 rt) | s1 FAIL: clock net unrouted |
| pico_tdma8n_rf | 527 / 621 | not run | not run |
| rombank16 sa | 217 (high 29) | 215 (high 20) | 222 |
| rombank32b sa | 412 (r2r 335, high 39) | 479 (r2r 278, high 22, apply 201) | FAIL |

Pulsed latches (`synthesis.dff: pulse`, seed 1): SERV old FAIL (1873 hold pairs after pad, worst -27,
at-speed wrong), fishbone FAIL (457 pairs, -8), **htree full bar, 325 rt, 0 violating pairs**;
picorv32+macro old FAIL (383 pairs, -43), fishbone FAIL, htree FAIL (30 pairs at 1 flop, -16, macro capture).

Findings: (1) zero skew works (spread <= 7 rt) and makes hold trivial; (2) the H-tree's ~200 rt
insertion delay lands on in2reg apply delay and clk2out (ports are timed against the clock *port*),
and the zero-skew tree throws away the useful skew the placement relied on (picorv32 reg2reg +50);
(3) 5-16% of drops (tree layer -> y=0 pin, strength 5) fail sequential A*; sink repair fixes them on
SERV/picorv32 but not on the 1.6k-1.8k-flop designs. Default stays off.
