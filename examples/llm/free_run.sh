#!/bin/bash
# The LM chip on its own clock (docs/llm_chip.md section 6.1): build the clock generator
# (tools/mc/clockgen.py, docs/vanilla_clock.md) for a signed-off run's period and high time,
# attach it to the run's vanilla schematic, and prove the result in MCHPRS with nothing but the
# two levers driving the world: the whole demo text, every port of every cycle against the RTL
# vectors, every lamp against its pad, and the reset lever at every phase of the clock.
# Usage: free_run.sh RUN_DIR OUT
#   RUN_DIR   an `agni-pnr flow --config farm/designs/pico_lm_rf.yaml` run (metrics.json,
#             *.vanilla.schem + its ports sidecar)
#   OUT       gets clock.raw.schem, clock.schem (settled), pico_lm.schem + pico_lm.ports.json +
#             pico_lm.labels.json (the design with its clock: the vanilla deliverable), traces
#             and the log of every sim-world call
#   From the environment:
#     BIN       the agni-pnr binary (default: target/release/agni-pnr of this tree)
#     PY        python with numpy
#     SIDE      auto|north|west: clockgen.py gen --side
#     TORTURE_STEP  every n-th phase in the generator's lever torture (default 1)
#     TV, TOK   the vectors and symbols the run was signed off with (default: this directory's)
#     RESUME    set: OUT already holds clock.schem and the merged pico_lm.schem; skip steps 1, 2
#     LONG      0 = skip step 3, the whole text
#     WORK      A-B: run these ticks of step 3 and the first 20,000 on the interpreted engine and
#               measure torch burnout there only (the way before 2026-12-23). Default: unset, the
#               whole run on redpiler and every tick measured through its torch turn-off log
#     EPISODES  reset releases of step 4 (default: the period, every phase once; 0 = skip)
#     PHASES    "p q ...": step 4 at these phases of the clock only (rt after an edge), instead of
#               EPISODES
#     REL       clocks from a release to the lever going off again in step 4 (default 37)
# Run through tmp/heavy.sh. Exit 0 = every stage ran and every check passed.
#
# pipefail and sim(): a stage that fails fails the script. sim-world prints its summary and its
# burnout line and only then exits non-zero on a burnout, so its status must not be replaced by
# the status of a filter on its output.
set -euo pipefail
[ $# -ge 2 ] || { echo "usage: free_run.sh RUN_DIR OUT"; exit 2; }
RUN=$1; O=$2
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=${BIN:-$HERE/../../target/release/agni-pnr}; PY=${PY:-python}
GEN="$PY $HERE/../../tools/mc/clockgen.py"
TV=${TV:-$HERE/pico_lm.tv}; TOK=${TOK:-$HERE/pico_lm.tok}
mkdir -p $O
V=$(ls $RUN/*.vanilla.schem); V=${V%%$'\n'*}
PH=$($PY -c "import json,sys; q=json.load(open(sys.argv[1]))['qor']; print(q['period'], q['high'])" $RUN/metrics.json)
read P H <<< "$PH"
echo "== $V: period $P rt, high $H rt"

# sim LOG ARGS...: sim-world with its whole output in LOG and its summary lines shown
sim() {
  local log=$1; shift
  if ! "$BIN" sim-world "$@" > "$log" 2>&1; then
    cat "$log"
    echo "FAIL: sim-world exited non-zero ($log)"
    exit 1
  fi
  grep -E "settled|sim-world|BURN|WARNING" "$log"
}

if [ -z "${RESUME:-}" ]; then
  # 1. the generator alone: settle, 60 periods, a stop and a restart, on the interpreted engine;
  #    then every lever move at every phase: every pulse whole, two rises never closer than P
  $GEN gen --period $P --high $H --design $V --side ${SIDE:-auto} -o $O/clock.raw.schem
  rm -f $O/clock.schem $O/clock.trace
  sim $O/clock.log --schem $O/clock.raw.schem --settle-out $O/clock.schem --watch clk --interp all \
    --at 7:run=1,$((40 * P + 17)):run=0,$((44 * P)):run=1 --ticks $((60 * P)) --out $O/clock.trace --run-dir $O/run_clock
  $GEN wave $O/clock.trace --period $P --high $H --ports $O/clock.ports.json
  $GEN torture $O/clock.schem --bin $BIN --step ${TORTURE_STEP:-1} -o $O/torture

  # 2. design + generator
  $GEN merge $V $O/clock.schem -o $O/pico_lm.schem
fi
cp $HERE/pico_lm.labels.json $O/pico_lm.labels.json
LAT=$($PY -c "import json,sys; print(json.load(open(sys.argv[1]))['clock']['first_rise'])" $O/pico_lm.ports.json)
T0=20; R0=$((T0 + LAT))
RSTV=$(grep -c "^0 |" $TV)     # reset cycles of the vectors
NV=$(grep -c "^1 |" $TV)       # cycles after reset

# 3. the whole text: clock lever at tick 20, resetn lever 14 clocks later, 123 rt after an edge
#    (8 clocks of reset clear the lamps), then every cycle of the vectors. Vanilla's burnout
#    rule is applied to every torch turn-off of every tick, design and generator together. The
#    run fails unless the measurement covered every tick (with WORK: both interpreted windows)
#    and the checker finds a whole symbol computed and a lamp changing inside it.
if [ "${LONG:-1}" != 0 ]; then
  N=$((14 + 6 + NV)); TICKS=$((R0 + N * P))
  rm -f $O/free.trace
  LEVERS=(--at $T0:run=1,$((R0 + 14 * P + 123)):resetn=1 --sample $((R0 - 1)):$P:$N,$R0:$P:$N)
  if [ -n "${WORK:-}" ]; then
    sim $O/free.log --schem $O/pico_lm.schem "${LEVERS[@]}" --ticks $TICKS --interp 0-20000,$WORK \
      --out $O/free.trace --run-dir $O/run_free
    IR=$(sed -n 's/^sim-world: .* (\([0-9]*\) interpreted).*/\1/p' $O/free.log)
    WANT=$((20000 + ${WORK#*-} - ${WORK%-*})); SEEN=0-20000,$WORK
  else
    sim $O/free.log --schem $O/pico_lm.schem "${LEVERS[@]}" --ticks $TICKS \
      --out $O/free.trace --run-dir $O/run_free
    IR=$(sed -n 's/^VAN.BURN.2 measured (redpiler turn-off log, \([0-9]*\) rt).*/\1/p' $O/free.log)
    WANT=$TICKS; SEEN=0-$TICKS
  fi
  [ "${IR:-0}" -ge $WANT ] || { echo "FAIL: torch burnout measured over ${IR:-0} rt, $WANT wanted ($SEEN)"; exit 1; }
  $PY $HERE/lm_free_check.py $O/free.trace --period $P --rise0 $R0 --tv $TV --tok $TOK \
    --ports $O/pico_lm.ports.json --work $SEEN
fi

# 4. the reset lever at every phase of the clock: E releases, release i at phase i P / E, the
#    lever off again REL clocks later (also at a varying phase), the next release REL + RST
#    clocks after this one (the chip sees reset at 9 edges or more; 8 clear the lamp line). After
#    every release the chip has to start as the vectors do, for REL - 2 cycles at least.
#    REL = 37 holds the first prompt symbol (cycle 32) and its glyph on the lamps (cycle 33),
#    REL = 47 the second symbol too: 11 clocks more per release for two more instructions of
#    the kinds the first symbol already needed. REL = 150 holds the first symbol the engine
#    writes (cycle 140).
E=${EPISODES:-$P}; REL=${REL:-37}; RST=11
PHL=(${PHASES:-}); [ ${#PHL[@]} -gt 0 ] && E=${#PHL[@]}
if [ "$E" -gt 0 ]; then
  AT="$T0:run=1"
  for ((i = 0; i < E; i++)); do
    r=$((R0 + (14 + (REL + RST) * i) * P + ${PHL[i]:-$((i * P / E))}))
    AT="$AT,$r:resetn=1,$((r + REL * P + (i * 131) % P)):resetn=0"
  done
  M=$((14 + (REL + RST) * E))
  rm -f $O/reset.trace
  sim $O/reset.log --schem $O/pico_lm.schem --at $AT --sample $((R0 - 1)):$P:$M,$R0:$P:$M \
    --ticks $((R0 + M * P)) --out $O/reset.trace --run-dir $O/run_reset
  $PY $HERE/lm_free_check.py $O/reset.trace --period $P --rise0 $R0 --tv $TV --ports $O/pico_lm.ports.json \
    --sweep $E --min-cycles $((REL - 2))
fi
echo "== $O/pico_lm.schem + $O/pico_lm.ports.json: clock lever 'run', reset lever 'resetn'"
