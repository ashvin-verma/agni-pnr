#!/bin/bash
# ROM example flow: place-export -> gpl (seed S) -> sim-mc-lockstep (route,
# sign-off, MCHPRS run on a real clock, every pin vs gate level, vectors).
# Usage: flow.sh DESIGN SEED OUTDIR [extra sim-mc-lockstep args]
#   BIN (agni-pnr binary), PY (python with torch), DIR (default examples/rom), GPL_ARGS (extra gpl.py args) from the environment;
#   CHUNKS=n sets the minimum die to n x n chunks (optional: a die too small
#   for the ROM body is grown by the legalizer, with_die_growth).
#   DESIGN may end in _rf (netlist <design>_rf_synth.json from RF=1 run.sh,
#   register file kept for the macro): set AGNI_MEM_MACRO=1; the vectors are
#   the plain design's.
# Run from the repo root through tmp/heavy.sh. Prints exit code, wall time
# and the peak working set of the agni-pnr process (give BIN a unique file
# name: the peak is taken over every process of that name).
D=$1; S=$2; O=$3; shift 3
BIN=${BIN:-./target/release/agni-pnr}; PY=${PY:-python}
DIR=${DIR:-examples/rom}
N=$DIR/${D}_synth.json; TV=$DIR/${D%_rf}.tv
mkdir -p $O
G=""; [ -n "$CHUNKS" ] && G="--max-chunks-x $CHUNKS --max-chunks-z $CHUNKS"
export RUST_LOG=info TEMP=$(cygpath -w $PWD/$O) TMP=$(cygpath -w $PWD/$O)
t0=$(date +%s)
$BIN $G place-export --netlist $N --out $O/$D.prob.json > $O/${D}_s$S.export.log 2>&1 || { echo "place-export failed"; tail -5 $O/${D}_s$S.export.log; exit 1; }
$PY tools/gpl/gpl.py --seed $S $GPL_ARGS $O/$D.prob.json $O/${D}_s$S.pos.json > $O/${D}_s$S.gpl.log 2>&1 || { echo "gpl failed"; tail -5 $O/${D}_s$S.gpl.log; exit 1; }
$BIN $G sim-mc-lockstep --netlist $N --testbench $TV --placement-init $O/${D}_s$S.pos.json --refine-temp 0 --sta "$@" > $O/${D}_s$S.log 2>&1 & p=$!
exe=$(basename $BIN .exe)
pk=0; while kill -0 $p 2>/dev/null; do m=$(powershell.exe -NoProfile -Command "(Get-Process $exe -EA SilentlyContinue | Measure-Object PeakWorkingSet64 -Max).Maximum/1MB -as [int]" | tr -d '\r'); [ "${m:-0}" -gt $pk ] && pk=$m; sleep 3; done
wait $p; rc=$?
echo "== $D s$S exit $rc $(( $(date +%s)-t0 ))s peak ${pk}MB log $O/${D}_s$S.log"
grep -aE "macro |macro timing|placement-init|hard pass: .*need|state hash|sink repair:|DRC/ERC|router violations|HOLD|STA:|lockstep|vectors|gate-level|PASS|FAIL|Error|panicked|failed to route|auto-grown" $O/${D}_s$S.log | sed 's/^\[[^]]*\] //' | cut -c1-240 | head -40
exit $rc
