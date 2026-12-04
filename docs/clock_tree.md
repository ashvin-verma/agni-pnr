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

## Results (full flow, logs in `tmp/ct/runs/<run>.log`, table: `python tmp/ct/table.py`)
See the subagent report; summary: htree removes skew (spread ≤ 7 rt, clock high 54→10 on
SERV) but adds ~200 rt insertion delay and removes the useful skew the placement relies on:
SERV period 327/332 vs 330/368 (old), picorv32+macro 534/539 vs 412/400 (old).
fishbone: clock drops fail on picorv32 (net unroutable after repair).
