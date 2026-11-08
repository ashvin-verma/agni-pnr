#!/bin/sh
# GPU global placement -> legalize -> MCHPRS ground truth for the 7-design suite.
# Usage: BIN=./target/release/agni-pnr PY=~/agni_gpl/bin/python tools/gpl/run_suite_gpl.sh
cd "$(dirname "$0")/../.."
BIN=${BIN:-./target/release/agni-pnr}
PY=${PY:-$HOME/agni_gpl/bin/python}
OUT=${OUT:-work}
mkdir -p "$OUT"
for d in xor_gate counter4 adder4 sevenseg alu4 shift8 mult4; do
  $BIN place-export --netlist examples/${d}_synth.json --out $OUT/$d.problem.json >/dev/null
  $PY tools/gpl/gpl.py $OUT/$d.problem.json $OUT/$d.pos.json --iters 800 >/dev/null 2>&1
  MC=$(RUST_LOG=error $BIN sim-mc --netlist examples/${d}_synth.json --testbench examples/$d.tv \
       --placement-init $OUT/$d.pos.json --settle-ticks 128 2>/dev/null | grep -E "passed" | tail -1)
  printf "%-11s %s\n" "$d" "${MC:-error}"
done
