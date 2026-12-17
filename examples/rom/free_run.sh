#!/bin/bash
# pico_disp on its own clock (docs/vanilla_clock.md): build the clock generator for a signed-off
# run's published period and high time, attach it to the run's vanilla schematic, and prove the
# result in MCHPRS with nothing but the two levers driving the world.
# Usage: free_run.sh RUN_DIR OUT [CYCLES] [EPISODES]
#   RUN_DIR   an `agni-pnr flow --config farm/designs/pico_disp_rf.yaml` run (metrics.json,
#             *.vanilla.schem + its ports sidecar)
#   OUT       gets clock.raw.schem, clock.schem (settled), pico_disp.schem + pico_disp.ports.json
#             (the design with its clock: the vanilla deliverable) and the traces
#   CYCLES    clock cycles of the long run (1100: past the RTL vectors)
#   EPISODES  reset releases of the phase sweep (default: the period, i.e. every phase once)
#   BIN (agni-pnr binary), PY (python with numpy), SIDE (auto|north|west: where the generator
#   comes to the clk pad from, clockgen.py gen --side) from the environment.
# Run from the repo root through tmp/heavy.sh. Exit 0 = every check passed.
set -e
RUN=$1; O=$2; N=${3:-1100}
BIN=${BIN:-./target/release/agni-pnr}; PY=${PY:-python}
HERE=$(dirname "$0"); GEN="$PY $HERE/../../tools/mc/clockgen.py"
mkdir -p $O
V=$(ls $RUN/*.vanilla.schem | head -1)
read P H <<< "$($PY -c "import json,sys; q=json.load(open(sys.argv[1]))['qor']; print(q['period'], q['high'])" $RUN/metrics.json)"
E=${4:-$P}
echo "== $V: period $P rt, high $H rt"

# 1. the generator alone: settle, 60 periods, a stop and a restart, all on the interpreted engine
$GEN gen --period $P --high $H --design $V --side ${SIDE:-auto} -o $O/clock.raw.schem
$BIN sim-world --schem $O/clock.raw.schem --settle-out $O/clock.schem --watch clk --interp all \
  --at 7:run=1,$((40 * P + 17)):run=0,$((44 * P)):run=1 --ticks $((60 * P)) --out $O/clock.trace --run-dir $O/run_clock \
  | grep -E "settled|sim-world|BURN"
$GEN wave $O/clock.trace --period $P --high $H

# 2. design + generator
$GEN merge $V $O/clock.schem -o $O/pico_disp.schem
cp $HERE/../../tools/mc/labels/pico_disp.labels.json $O/pico_disp.labels.json
LAT=$($PY -c "import json,sys; c=json.load(open(sys.argv[1]))['clock']; print(c['h_line_repeaters'] + 3 + c['out_column'])" $O/pico_disp.ports.json)

# 3. the long run: clock lever at tick 20, resetn lever mid-cycle a few cycles later
T0=20; R0=$((T0 + LAT))
S="$((R0 - 1)):$P:$N,$R0:$P:$N,$((R0 + H - 1)):$P:$N,$((R0 + H)):$P:$N"
$BIN sim-world --schem $O/pico_disp.schem --at $T0:run=1,$((R0 + 5 * P + 123)):resetn=1 --sample $S \
  --ticks $((R0 + N * P + H)) --interp 0-20000 --out $O/free.trace --run-dir $O/run_free | grep -E "sim-world|BURN"
$PY $HERE/pico_disp_check.py $O/free.trace --period $P --high $H --rise0 $R0 --exp $HERE/pico_disp.exp --tv $HERE/pico_disp.tv

# 4. the reset lever at every phase of the clock: E releases, the lever off again 40 cycles
#    later (also at a varying phase), 48 cycles per episode
if [ "$E" -gt 0 ]; then
  AT="$T0:run=1"
  for ((i = 0; i < E; i++)); do
    r=$((R0 + (5 + 48 * i) * P + (i * P / E)))
    AT="$AT,$r:resetn=1,$((r + 40 * P + (i * 131) % P)):resetn=0"
  done
  M=$((5 + 48 * E))
  S="$((R0 - 1)):$P:$M,$R0:$P:$M,$((R0 + H - 1)):$P:$M,$((R0 + H)):$P:$M"
  $BIN sim-world --schem $O/pico_disp.schem --at $AT --sample $S --ticks $((R0 + M * P + H)) \
    --out $O/reset.trace --run-dir $O/run_reset | grep -E "sim-world|BURN"
  $PY $HERE/pico_disp_check.py $O/reset.trace --period $P --high $H --rise0 $R0 --exp $HERE/pico_disp.exp --tv $HERE/pico_disp.tv
fi
echo "== $O/pico_disp.schem + $O/pico_disp.ports.json: clock lever 'run', reset lever 'resetn'"
