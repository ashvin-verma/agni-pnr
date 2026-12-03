# Clock sign-off contract

Branch `clock-signoff` (from master 01b70bb, 2026-12-03). Investment #2 of docs/arch_review.md
(section 6.7, option C). Before this, the published clock was `max(raw STA x 1.25, observe_period)`:
the period at which every cell pin has settled before the next edge, so that lockstep could compare
every pin at one instant. That bound set the published number in 21 of 22 logged runs. It is a
property of the checker, not of the circuit.

## 1. The contract

A routed design passes at period P when all of these hold:

1. **At speed (P = raw STA x margin): the design's state.** One MCHPRS run at P. After every
   clock edge, every sequential cell output (flop Q, macro RD bit) and every register-file storage
   bit is read once inside its own stable window and must equal the gate model's state after the
   same edge. The output ports are compared every cycle 1 rt before the edge, and the harness's own
   checks (bus trace, program verdicts, expected vector outputs) run as before.
2. **Slow (P_s = max(P, observe_period)): every pin.** One more MCHPRS run on a fresh world at the
   period where every pin has settled before the edge; every cell pin, every port and every macro
   storage bit equal to the gate model every cycle (the old lockstep). When P >= observe_period
   this is the only run.
3. Unchanged: 0 failed nets, 0 HARD DRC, 0 router violations, 0 hold violations.

`--signoff lockstep` restores the old rule (one every-pin run at `max(raw x margin, settled)`).
Every run prints the old rule's number on the `CLOCK:` line, so before/after are on the same route.

### Why the at-speed check cannot miss a real failure

- State equivalence is an induction. If the state (all flops, all macro contents) and the inputs
  equal the gate model's at cycle k, the next state equals the gate model's next state exactly when
  every capture at edge k was right. A capture that went wrong (late D or enable, a corrupted
  write, a clock glitch, a double capture) leaves a wrong Q or storage bit, and that value stays
  wrong until the cell's next launch, i.e. for the whole window in which the check reads it. A late
  D pin that is captured with the right value is not a failure: the circuit's behaviour does not
  depend on it.
- The window. A cell whose clock reaches its C pin `ca` rt after the lever rises at E_k launches
  `launch` rt later (the clock high time for falling-launch flops and macros, 0 for classic
  flops) and its outputs are final `d` rt after that (clk->Q from the library, the measured macro
  access). The value captured at E_k is therefore visible from E_k + ca + launch + d until the next
  launch at E_{k+1} + ca + launch. The check keeps 2 rt (`STATE_GUARD`) on both sides; cells whose
  windows overlap share one sample instant, 1-3 per cycle on the CPUs. `ca` is the STA clock
  arrival, which equals the measured arrival on every flop (CLAUDE.md "Clock speed").
- What it gives up is only observability of combinational nodes whose errors never reach state or
  ports (faults masked by the vectors). Run 2 keeps that coverage at the slow period.
- Ports are sampled 1 rt before every edge, so the raw period must cover input -> output paths too:
  `suggested_cpu_period` now includes `apply + in2out + 1` (it had only been covered by
  `observe_period`).

### One input-delay rule

Both harnesses apply inputs at the hold-planned delay (`HOLD plan: ... input delay`): the smallest
delay after the edge with 16 rt of hold slack at every capturing pin, counting 1 rt per gate on the
shortest input path. The vector harness (`sim-mc-lockstep`) used `max(last clock arrival + 2, hold
plan)`, which on SHA-256 and the systolic SoC put the reset pin 345-411 rt after the edge and made
`in2reg + apply` the raw period. `--apply-delay-rt` overrides it in both.

## 2. Evidence

(filled below)

## 3. Vanilla Minecraft

(filled below)

## 4. Usage

```
sim-cpu-mc ... --sta --lockstep 0 [--sweep-frac 1.0,0.95,...] [--signoff two-speed|lockstep]
sim-mc-lockstep ... --sta [--sweep-frac ...] [--apply-delay-rt D]
```
- `--lockstep N` is needed for the state check on the CPU harness (without it the run checks the bus
  only, at the at-speed period).
- `--sweep-frac f1,f2,...`: after sign-off, the at-speed check again at f x raw STA on fresh worlds,
  highest first, stopping after two failures in a row. Never changes the verdict. `sim-cpu-mc
  --program ... --sweep-rt a,b` runs the programs at those periods with the at-speed check.
- `--break-net/--break-cell` now apply to every sim-cpu-mc run (fault injection).
