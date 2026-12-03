#!/bin/sh
# Clocked MCHPRS suite: each design must PASS at the STA-derived period
# (both engines, with cycle-by-cycle gate-level compare) and FAIL at a
# deliberately too-short period (proves the harness detects timing failure).
# usage: examples/run_clocked_suite.sh [short_divisor=3]
cd "$(dirname "$0")/.."
BIN=${BIN:-./target/release/agni-pnr}
DIV=${1:-3}
# name synth-json tv anneal-flag
run() {
  name=$1; json=$2; tv=$3; an=$4
  for be in redpiler interp; do
    out=$(RUST_LOG=error $BIN sim-mc-clocked -n examples/$json -t examples/$tv $an --sta --compare-gate-level --backend $be 2>&1)
    st=$?
    raw=$(echo "$out" | sed -n 's/.*raw period \([0-9]*\) rt.*/\1/p')
    echo "$name [$be] STA-period run exit=$st: $(echo "$out" | grep -E 'passed|compare' | tr '\n' ' ')"
  done
  short=$(( (raw + DIV - 1) / DIV ))
  [ "$short" -lt 8 ] && short=8
  out=$(RUST_LOG=error $BIN sim-mc-clocked -n examples/$json -t examples/$tv $an --period-rt $short --compare-gate-level 2>&1)
  st=$?
  echo "$name too-short period=$short rt exit=$st (must be 1): $(echo "$out" | grep -E 'passed|FIRST' | tr '\n' ' ')"
}
run counter4  counter4_synth.json       counter4.tv  --anneal
run counter4e counter4e_seq_synth.json  counter4e.tv --anneal
run shift8    shift8_synth.json         shift8.tv    --anneal
run shift8e   shift8e_seq_synth.json    shift8e.tv   ""
run mult4     mult4_synth.json          mult4.tv     --anneal

# CPU-style bus model inside MCHPRS (tiny picorv32-interface design)
for be in redpiler interp; do
  out=$(RUST_LOG=error $BIN sim-cpu-mc -n examples/tinycpu_seq_synth.json --sta --cycles 80 --reset-cycles 4 --compare-gate-level --lockstep 0 --backend $be 2>&1)
  echo "tinycpu [$be] sim-cpu-mc STA period exit=$?: $(echo "$out" | grep -E 'clock:|ran |compare|at-speed state|lockstep:|CHECK' | tr '
' ' ')"
done
out=$(RUST_LOG=error $BIN sim-cpu-mc -n examples/tinycpu_seq_synth.json --period-rt 60 --apply-delay-rt 36 --cycles 80 --reset-cycles 4 --compare-gate-level 2>&1)
echo "tinycpu too-short period=60 exit=$? (must be 1): $(echo "$out" | grep -E 'ran |FIRST|CHECK' | tr '
' ' ')"
# two-speed sign-off (docs/signoff.md): the at-speed state check alone must catch a too-short period
# (the every-pin run is at the settled period, so it cannot be what fails here)
out=$(RUST_LOG=error $BIN sim-cpu-mc -n examples/tinycpu_seq_synth.json --period-rt 87 --cycles 80 --reset-cycles 4 --lockstep 0 2>&1)
echo "tinycpu at-speed too-short period=87 exit=$? (must be 1): $(echo "$out" | grep -E 'at-speed state|^RUN|CHECK' | tr '
' ' ')"
