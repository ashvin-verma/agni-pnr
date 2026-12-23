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
#   PAUSES    0 = skip step 5, the clock lever switched off and on while the program runs
#   BIN (agni-pnr binary), PY (python with numpy), SIDE (auto|north|west: where the generator
#   comes to the clk pad from, clockgen.py gen --side), TORTURE_STEP (every n-th phase in the
#   lever torture, default 1) from the environment.
# Run from the repo root through tmp/heavy.sh. Exit 0 = every stage ran and every check passed.
#
# pipefail: every sim-world call below is piped into a grep that keeps its summary lines.
# sim-world prints its summary and its burnout line and only then exits non-zero on a burnout;
# without pipefail the pipeline's status was grep's, and the script went on to check the trace.
set -eo pipefail
RUN=$1; O=$2; N=${3:-1100}
BIN=${BIN:-./target/release/agni-pnr}; PY=${PY:-python}
HERE=$(dirname "$0"); GEN="$PY $HERE/../../tools/mc/clockgen.py"
mkdir -p $O
V=$(ls $RUN/*.vanilla.schem | head -1)
read P H <<< "$($PY -c "import json,sys; q=json.load(open(sys.argv[1]))['qor']; print(q['period'], q['high'])" $RUN/metrics.json)"
E=${4:-$P}
echo "== $V: period $P rt, high $H rt"

# 1. the generator alone: settle, 60 periods, a stop and a restart, all on the interpreted engine;
#    then every lever move at every phase (the lever off or on for 1 .. P + H ticks, and toggled
#    eight times): every pulse whole, two rises never closer than P, no torch near burning out
$GEN gen --period $P --high $H --design $V --side ${SIDE:-auto} -o $O/clock.raw.schem
$BIN sim-world --schem $O/clock.raw.schem --settle-out $O/clock.schem --watch clk --interp all \
  --at 7:run=1,$((40 * P + 17)):run=0,$((44 * P)):run=1 --ticks $((60 * P)) --out $O/clock.trace --run-dir $O/run_clock \
  | grep -E "settled|sim-world|BURN"
$GEN wave $O/clock.trace --period $P --high $H --ports $O/clock.ports.json
$GEN torture $O/clock.schem --bin $BIN --step ${TORTURE_STEP:-1} -o $O/torture

# 2. design + generator
$GEN merge $V $O/clock.schem -o $O/pico_disp.schem
cp $HERE/../../tools/mc/labels/pico_disp.labels.json $O/pico_disp.labels.json
LAT=$($PY -c "import json,sys; print(json.load(open(sys.argv[1]))['clock']['first_rise'])" $O/pico_disp.ports.json)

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

# 5. the clock lever as a pause switch: the program running, the lever off for 1 tick up to
#    three periods and on again, 24 times at varying phases, and no reset after any of them.
#    The clock's edges are not on a grid here: the generator alone runs the lever script first
#    (its edges at the pad are the design's: nothing feeds back), every port is sampled around
#    each of those edges, and clk is watched at every tick of the design's run as well.
if [ "${PAUSES:-1}" != 0 ]; then
  D=(1 2 3 5 9 17 33 $H $((H + 1)) 97 131 150 200 $((P - H)) $((P - 1)) $P $((P + 1)) $((P + H)) $((P + 131)) $((2 * P + 77)) $((3 * P + 5)) 4 60 250)
  AT="$T0:run=1"
  for ((i = 0; i < ${#D[@]}; i++)); do
    t=$((R0 + (30 + 14 * i) * P + (i * 37) % P))
    AT="$AT,$t:run=0,$((t + D[i])):run=1"
  done
  TEND=$((R0 + (50 + 14 * ${#D[@]}) * P))
  $BIN sim-world --schem $O/clock.schem --at $AT --watch clk --ticks $TEND --interp all \
    --out $O/pause_clock.trace --run-dir $O/run_pause_clock | grep -E "sim-world|BURN"
  $GEN wave $O/pause_clock.trace --period $P --high $H --ports $O/clock.ports.json
  S=$($GEN samples $O/pause_clock.trace --high $H)
  W=$((R0 + 210 * P))   # the interpreted window: three pauses, one of them a whole period long
  $BIN sim-world --schem $O/pico_disp.schem --at $AT,$((R0 + 5 * P + 123)):resetn=1 --watch clk --sample $S \
    --ticks $TEND --interp $W-$((W + 32 * P)) --out $O/pause.trace --run-dir $O/run_pause | grep -E "sim-world|BURN"
  $PY $HERE/pico_disp_check.py $O/pause.trace --period $P --high $H --rise0 $R0 --exp $HERE/pico_disp.exp --tv $HERE/pico_disp.tv
fi
echo "== $O/pico_disp.schem + $O/pico_disp.ports.json: clock lever 'run', reset lever 'resetn'"
