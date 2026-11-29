#!/bin/bash
# run.sh TAG NETLIST POS [extra args]: route + sign-off + MCHPRS lockstep on the wishbone program; logs peak RAM
cd /c/Users/ashvi/agni-pnr; T=$1; N=$2; POS=$3; shift 3; R=tmp/vex; B=tmp/bin/agni-vex.exe
P=.claude/worktrees/vexriscv/examples/vexriscv/prog
env | grep ^AGNI_
t0=$(date +%s); export RUST_LOG=info TEMP=$(cygpath -w $PWD/$R) TMP=$(cygpath -w $PWD/$R)
$B sim-cpu-mc -n $N --placement-init $POS --refine-temp 0 --sta --compare-gate-level --lockstep 0 --cycles 20000 \
  --wb-program $P/trap.hex --wb-expect $P/trap.exp --trace-out $R/mc_$T.trace "$@" > $R/run_$T.log 2>&1 & p=$!
pk=0; while kill -0 $p 2>/dev/null; do m=$(powershell.exe -NoProfile -Command "(Get-Process agni-vex -EA SilentlyContinue | Measure-Object PeakWorkingSet64 -Max).Maximum/1MB -as [int]" | tr -d '\r'); [ "${m:-0}" -gt $pk ] && pk=$m; sleep 5; done
wait $p; rc=$?
echo "== $T exit $rc $(( $(date +%s)-t0 ))s peak ${pk}MB"
grep -aE "hard pass: .*need|parallel hard|state hash|sink repair|HOLD \(lib|STA:|router violations|sign-off:|HARD  +[1-9]|SIGN-OFF|lockstep:|gate-level|wishbone|CHECK|^ran|physical viol|Error|panicked|failed to route|auto-grown|area|placement" $R/run_$T.log | sed 's/^\[[^]]*\] //' | cut -c1-260 | head -60
