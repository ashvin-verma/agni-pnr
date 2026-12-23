#!/bin/bash
# Capacity bench, LM chip tiles (docs/capacity.md): NX x NZ copies of the signed-off LM chip
# with its clock generator (docs/llm_chip.md section 6.1), each copy on its own two levers.
#   idle     nothing switched on
#   all      every copy runs the demo (prompt, then the text)
#   one      the clocks of all copies but the last are switched off; the last one finishes
# The last copy (the highest coordinates and node numbers) is traced through its whole demo and
# checked like a free run of the chip alone: clock, every port of every cycle against the RTL
# vectors, the text.
# Usage: lm_tile.sh NX NZ OUT [sim-world flags, e.g. --optimize]
#   From the environment: BIN, PY, SCHEM (the chip with its generator; needs its ports.json),
#   TV / TOK (vectors and symbols), ALL_AT / ALL_N (the "all" stretch: first cycle and cycles),
#   SAMPLES=full|edge (the clock edge checked in every cycle, or in the first 200).
# Run through tmp/heavy.sh with HEAVY_PEAK_GB set from docs/capacity.md; pass the same number as
# --mem-limit-gb so a run that outgrows its prediction stops itself.
set -e
NX=$1; NZ=$2; O=$3; shift 3
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=${BIN:-./target/release/agni-pnr}; PY=${PY:-python}
SCHEM=${SCHEM:-D:/agni-ops/llm/vanilla_e8/pico_lm.schem}
LLM=$HERE/../../examples/llm
TV=${TV:-$LLM/pico_lm.tv}; TOK=${TOK:-$LLM/pico_lm.tok}
mkdir -p $O
read P LAT <<< "$($PY -c "import json,sys; c=json.load(open(sys.argv[1]))['clock']; print(c['period'], c['first_rise'])" ${SCHEM%.schem}.ports.json)"
N=$((NX * NZ)); K=$((N - 1))
CYC=$((14 + 6 + $(grep -c "^1 |" $TV)))
IDLE=100000; T0=$((IDLE + 20)); R0=$((T0 + LAT))
A0=${ALL_AT:-400}; AN=${ALL_N:-200}
OFF=$((R0 + (A0 + AN + 10) * P + 7))
AT="$T0:*.run=1,$((R0 + 14 * P + 123 % P)):*.resetn=1"
for ((j = 0; j < K; j++)); do AT="$AT,$OFF:c$j.run=0"; done
LAPS="$IDLE,$((R0 + A0 * P)),$((R0 + (A0 + AN) * P)),$((R0 + (A0 + AN + 100) * P)),$((R0 + CYC * P))"
# two samples per cycle check the clock edge as well; reading ports costs one pass over every
# redpiler node, so big worlds take the second sample in the first 200 cycles only
if [ "${SAMPLES:-full}" = full ]; then SAMPLE="$((R0 - 1)):$P:$CYC,$R0:$P:$CYC"; else SAMPLE="$((R0 - 1)):$P:$CYC,$R0:$P:200"; fi
echo "== $N x $SCHEM: period $P rt, first rise $R0, $CYC cycles; all = cycles $A0..$((A0 + AN)), the others off at $OFF"
echo "== laps: idle | start | all | (switch-off) | one"
echo "== flags: $*"
RUST_LOG=${RUST_LOG:-warn,mchprs_redpiler=trace} $BIN sim-world --schem $SCHEM --tile ${NX}x${NZ} --trace-copy $K "$@" \
  --at "$AT" --sample $SAMPLE --lap $LAPS --ticks $((R0 + CYC * P)) --out $O/free.trace --run-dir $O/run 2>&1 \
  | grep --line-buffered -vE "Printing circuit"
$PY $LLM/lm_free_check.py $O/free.trace --period $P --rise0 $R0 --ports ${SCHEM%.schem}.ports.json --tv $TV --tok $TOK
