#!/bin/sh
# Intermediate design suite: gate-level sim + MCHPRS physical sim.
cd "$(dirname "$0")/.."
BIN=${BIN:-./target/release/agni-pnr}
# FABRIC=lattice routes the MCHPRS column on the track lattice (src/lattice/)
FABRIC=${FABRIC:-maze}
echo "design      gate-level      mchprs"
echo "----------  --------------  --------------"
for d in xor_gate counter4 adder4 sevenseg alu4 shift8 mult4; do
  GL=$(RUST_LOG=error $BIN sim --netlist examples/${d}_synth.json --testbench examples/$d.tv 2>/dev/null | grep -E "passed" | tail -1)
  # settle-ticks is an upper bound (settle() stops early at quiescence), so
  # 128 is safe for every design; 40 truncated mult4's legitimate 69-cell
  # combinational propagation (vectors #3-#5 failed at 40, pass at 128).
  MC=$(RUST_LOG=error $BIN sim-mc --fabric $FABRIC --netlist examples/${d}_synth.json --testbench examples/$d.tv --anneal --settle-ticks 128 2>/dev/null | grep -E "passed" | tail -1)
  printf "%-11s %-15s %-15s\n" "$d" "${GL:-error}" "${MC:-error}"
done
