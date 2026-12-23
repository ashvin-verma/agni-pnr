#!/bin/bash
# Capacity bench, any clocked chip with levers `clk` and `resetn` and no clock generator
# (docs/capacity.md): NX x NZ copies, clocked from the lever script. Size, memory, compile time
# and rate only: no port is checked.
#   idle | all: every copy clocked (reset released after 8 cycles) | one: only the last copy
# Usage: clk_tile.sh CHIP.schem PERIOD NX NZ OUT [sim-world flags]     (CYCLES: per stretch, 150)
set -e
SCHEM=$1; P=$2; NX=$3; NZ=$4; O=$5; shift 5
BIN=${BIN:-./target/release/agni-pnr}; PY=${PY:-python}
mkdir -p $O
N=$((NX * NZ)); K=$((N - 1)); C=${CYCLES:-150}
IDLE=20000; T0=$((IDLE + 100))
$PY - $O/events.txt $P $C $T0 $K <<'PYEOF'
import sys
out, p, c, t0, k = sys.argv[1], *map(int, sys.argv[2:])
ev = [(t0 + 8 * p + p // 4, "*.resetn", 1)]
for i in range(2 * c):
    who = "*" if i < c else f"c{k}"
    ev += [(t0 + i * p, f"{who}.clk", 1), (t0 + i * p + p // 2, f"{who}.clk", 0)]
open(out, "w", newline="\n").writelines(f"{t} {n} {v}\n" for t, n, v in sorted(ev, key=lambda e: e[0]))
PYEOF
echo "== $N x $SCHEM: period $P rt, $C cycles per stretch; laps idle | (skip) | all | (skip) | one"
echo "== flags: $*"
RUST_LOG=${RUST_LOG:-warn,mchprs_redpiler=trace} $BIN sim-world --schem $SCHEM --tile ${NX}x${NZ} --trace-copy $K "$@" \
  --events $O/events.txt --lap $IDLE,$((T0 + 20 * P)),$((T0 + C * P)),$((T0 + (C + 20) * P)),$((T0 + 2 * C * P)) \
  --sample $((T0 + P - 1)):$P:20 --ticks $((T0 + 2 * C * P)) --out $O/clk.trace --run-dir $O/run 2>&1 \
  | grep --line-buffered -vE "Printing circuit"
