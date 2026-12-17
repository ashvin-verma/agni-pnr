# The port strip: through traffic and strip evacuation (2026-12-09)

Code: `Strip`, `StripCtx`, `strip_zone` in `src/router/mod.rs`; `through_cells`, `evacuate`,
`Snapshot` and the second round in `run` in `src/router/repair.rs`. Keys: `route.strip.cost`,
`route.strip.reach`, `route.strip.repair_cost`.

## 1. The failure

SERV on gpl seed 2, flat (2D, defaults), ended with 3 unrouted nets (109, 110, 171) after 912 s of
sink repair. All three are at the port row. Seeds 1 and 3 route; so does seed 2 on four stacked
layers.

The port row is at `PORT_ROW_Z` = -5, pads 4 apart (pads pinned elsewhere by `place.pads`:
docs/pads.md). The first cell row starts at z = 0. The rows
z < 0 are the **port strip**: the only place a pad can be reached from, and where the input pins
of the first cell row (z = 0, entered from the north through their z-1 / z-2 stubs) are reached
from.

Nothing reserved the strip for that. What happened on seed 2, read from the route dump:

- Port nets are long. gpl puts the cells of a port net where the logic wants them: 235 port-net
  endpoints, mean distance in x from the pad 287 blocks (the die is 1520 wide). Near x = 512-720
  between 90 and 95 port nets span every 16-wide column. Seeds 1 and 3 look the same; seed 2 is
  the unlucky one of a systematic weakness, not a different placement.
- A long connection is planned by `guide_path` (greedy, 2 x Manhattan, searched back from the
  sink) and then routed inside a tube around the plan. Ties go to the lowest index, which is the
  lowest y, then the lowest z. For a connection that starts or ends at a pad the lowest z is the
  strip, which is empty when the first port nets are routed. So the east-west run of a pad's net
  stays in the strip, sometimes for hundreds of blocks.
- Isolation is cardinal and +-1 in y, so such runs stack around a foreign pad without touching it.
  Around the pad at (576, 0, -5): net 113 at y = 2 over the pad (z = -6), net 81 at y = 2 south
  of it (z = -2), net 77 at y = -1 north of it (z = -9), net 265 at y = 0, z = -1. The pad's own
  wire has no way out: south, above and north are taken.
- The repair tiers cannot fix it. A transaction frees one sink by ripping the nets in its way and
  must route every one of them again before it commits. Each victim is another pad's long net and
  comes back the way it went, through the strip, where it walls in the next pad. The log shows
  exactly that: `VictimStuck` on pad sinks at depth 4-5, then `RipCap`.

So the missing mechanism is not a better repair of one sink. The strip has to stay local: a net
may use it near its own pad or pin, and must do its long run somewhere else (any cell row's
channel, any layer).

## 2. The mechanism

**Strip.** `strip_zone`: the design has a strip when it has pads north of its first cell row;
`z_end` is that row's z. A cell is in the strip when z < `z_end`.

**Through traffic.** A connection (one sink routed onto its net's tree) uses the strip free of
charge within `route.strip.reach` (16) columns of either of its two ends: the sink, and the tree
cell it is routed to (`StripCtx`: the two x coordinates). A strip cell farther than that from
both ends is through traffic and costs `cost` extra per cell, in the guide and in the detailed
search. Local use is free, so pad access and first-row pin access are not made more expensive.

**`route.strip.cost`** (default 0 = off) applies that from the hard pass on. It is a global change
of the search and changes every route with pads, so it is not the default (section 4).

**Strip evacuation** (`route.strip.repair_cost`, default 4; 0 = off) is the default mechanism. It
only runs when the repair tiers end with a failed sink in the strip region (a pad, or a pin of the
first cell row: sink z <= `z_end`), on a design that has a strip and no global strip cost:

1. Snapshot the routing state (grid words run-length coded, the route store, the per-net flags).
2. Rip every branch that has through traffic in the strip (`through_cells`: strip cells out of
   reach of both ends of the branch), with the later branches of its net that hang off it
   (`rip_closure`). Frozen clock trees are left alone.
3. Set the strip cost (`repair_cost`) for every search from here on.
4. Route the sinks again under the hard rules: the failed ones first (the strip is as empty as it
   gets), then the ripped ones in routing order. A ripped net pays for the strip now and takes its
   long run through the cell rows.
5. Run the repair tiers once more for whatever is left.
6. Keep the result only if fewer sinks are unrouted than before step 2; otherwise restore the
   snapshot exactly and report the failure as before.

A design the tiers close never gets here, so every route that passed before is bit-identical
(section 3). The evacuation is deterministic (no hash-order dependence, no time budget).

Metrics: `strip_evacuated` (branches ripped) when it ran. Log lines: `strip evacuation (z < ..,
reach .., cost ..): ...` and `strip evacuation kept: ...` or `... no gain: the routing before it is
restored`.

`diag.repair_ckpt` (diagnosis only): saves the state after the tiers when they end with failed
sinks, and loads it on the next run, so that the evacuation can be re-run without the 15 minutes
of tiers before it.

## 3. Results

SERV, gpl seed 2, flat, defaults (the placement of the failing run; the machine ran about ten
other jobs, so the times are loaded-machine times):

| | hard pass | after the tiers | evacuation | result | place and route |
|---|---|---|---|---|---|
| master 90f3665 | 45 nets fail | 3 nets, 3 sinks | - | **3 nets unrouted**, route state 7c690a0affd4412e | 1369 s |
| this change | 45 | 3 nets, 3 sinks (1154 s) | 488 branches ripped; 456 sinks routed again at once, the other 35 by tier 0; 25 s | **0 unrouted**, route state e36b65e6786f4235 | 1499 s |

Sign-off of that route: 0 HARD, 0 router violations, 0 hold violations, LVS PASS, state run at 439
rt and every-pin run at 537 rt both clean, 0 burnouts (most turn-offs in 30 rt: 3), CHECK PASS.
Raw STA 399 rt, period 439 rt (seeds 1 and 3: 362 and 345; this placement also needs more wire,
58.7k repeaters against 56.4k and 56.0k before any evacuation). The evacuation added 125 repeaters
(58,728 -> 58,853).

Unchanged, because the tiers close them and the evacuation never starts (route state hash, route
hash and period equal to master): SERV seed 1 e29385830233e785 (362 rt) and seed 3
771b15ffbdbb2e0b (345 rt); picorv32 + macro p11 6c0f20dd73808367 (474 rt); SHA-256 seeds 1-3
(269b38ce472de616, d931bb81798bca44, 84d7361d28693f42); the 7-design suite (farm: routes identical).

Unit tests (`router::repair::tests`): `strip_cost_sends_through_traffic_round` (a net between two
far columns stays out of the strip once it is priced, a pad's own net keeps its strip cells) and
`strip_evacuation_frees_a_pad` (a pad walled in by a through net is routed after the evacuation;
the snapshot restores the state bit for bit).

## 4. Why the strip cost is not on from the hard pass

`route.strip.cost: 4` from the hard pass on the same SERV seed 2 placement: 38 nets fail the hard
pass instead of 45 and repair takes 643 s instead of 1369 s of place-and-route, but one net is
still unrouted at the end, and every route of every design with pads changes (the picorv32
reference route among them). Evacuation after the fact closes the design and leaves every passing
route alone. The global cost stays as an opt-in key for experiments; making it a default would
need the usual seeds 1-3 sweep of every large design.

## 5. Limits

- The strip is the north pad row. Pads placed elsewhere (`route.tree.clock_port: mid` puts the
  clock pad at the middle of the north edge, still in the row) are covered; a design with pads on
  another edge would need its own strip.
- A first-row pin walled in by local traffic (connections with an end within `reach`) is not
  helped; that is the tiers' job, as before.
- If the evacuation does not reduce the failed sinks, the routing is restored and the run fails as
  it did before. gpl could also keep port-net cells nearer their pads (a placement cost on port
  nets); not done here, the placer is being changed elsewhere.
