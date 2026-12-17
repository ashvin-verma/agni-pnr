#!/bin/bash
# The LM chip on its own clock (docs/llm_chip.md section 6.1): build the clock generator of branch
# cpu-display (docs/vanilla_clock.md there) for a signed-off run's period and high time, attach
# it to the run's vanilla schematic, and prove the result in MCHPRS with nothing but the two
# levers driving the world: the whole demo text, every port of every cycle against the RTL
# vectors, every lamp against its pad.
# Usage: free_run.sh RUN_DIR OUT
#   RUN_DIR   an `agni-pnr flow --config farm/designs/pico_lm_rf.yaml` run (metrics.json,
#             *.vanilla.schem + its ports sidecar)
#   OUT       gets clock.raw.schem, clock.schem (settled), pico_lm.schem + pico_lm.ports.json +
#             pico_lm.labels.json (the design with its clock: the vanilla deliverable), traces
#   From the environment: BIN (an agni-pnr binary with `sim-world`), CLOCKGEN (tools/mc/clockgen.py
#   of branch cpu-display), PY, SIDE (auto|north|west: clockgen.py gen --side), TV / TOK (the
#   vectors and symbols the run was signed off with; default: this directory's), RESUME (set:
#   OUT already holds clock.schem and the merged pico_lm.schem; only the long run and its check).
# Run through tmp/heavy.sh. Exit 0 = every check passed.
set -e
RUN=$1; O=$2
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=${BIN:-./target/release/agni-pnr}; PY=${PY:-python}
GEN="$PY ${CLOCKGEN:-$HERE/../../tools/mc/clockgen.py}"
TV=${TV:-$HERE/pico_lm.tv}; TOK=${TOK:-$HERE/pico_lm.tok}
mkdir -p $O
V=$(ls $RUN/*.vanilla.schem | head -1)
read P H <<< "$($PY -c "import json,sys; q=json.load(open(sys.argv[1]))['qor']; print(q['period'], q['high'])" $RUN/metrics.json)"
echo "== $V: period $P rt, high $H rt"

if [ -z "$RESUME" ]; then
# 1. the generator alone: settle, 60 periods, a stop and a restart, on the interpreted engine;
#    then every lever move at every phase: every pulse whole, two rises never closer than P
$GEN gen --period $P --high $H --design $V --side ${SIDE:-auto} -o $O/clock.raw.schem
$BIN sim-world --schem $O/clock.raw.schem --settle-out $O/clock.schem --watch clk --interp all \
  --at 7:run=1,$((40 * P + 17)):run=0,$((44 * P)):run=1 --ticks $((60 * P)) --out $O/clock.trace --run-dir $O/run_clock \
  | grep -E "settled|sim-world|BURN"
$GEN wave $O/clock.trace --period $P --high $H --ports $O/clock.ports.json
$GEN torture $O/clock.schem --bin $BIN --step ${TORTURE_STEP:-1} -o $O/torture

# 2. design + generator
$GEN merge $V $O/clock.schem -o $O/pico_lm.schem
fi
cp $HERE/pico_lm.labels.json $O/pico_lm.labels.json
LAT=$($PY -c "import json,sys; print(json.load(open(sys.argv[1]))['clock']['first_rise'])" $O/pico_lm.ports.json)

# 3. the whole text: clock lever at tick 20, resetn lever mid-cycle 14 clocks later (8 clocks
#    of reset clear the lamps), then every cycle of the vectors
N=$((14 + 6 + $(grep -c "^1 |" $TV)))
T0=20; R0=$((T0 + LAT))
$BIN sim-world --schem $O/pico_lm.schem --at $T0:run=1,$((R0 + 14 * P + 123 % P)):resetn=1 \
  --sample $((R0 - 1)):$P:$N,$R0:$P:$N --ticks $((R0 + N * P)) --interp 0-20000 \
  --out $O/free.trace --run-dir $O/run_free | grep -E "sim-world|BURN"
$PY $HERE/lm_free_check.py $O/free.trace --period $P --rise0 $R0 --tv $TV --tok $TOK
echo "== $O/pico_lm.schem + $O/pico_lm.ports.json: clock lever 'run', reset lever 'resetn'"
