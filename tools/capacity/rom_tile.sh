#!/bin/bash
# Capacity bench, ROM tiles (docs/capacity.md): NX x NZ copies of one ROM macro, each with its
# own clock and address levers, clocked like a chip's weight store (one read per period).
# Stretches: idle | every copy reads a new word each period | every copy clocked, address held
# | only the last copy reads. The last copy's outputs are checked against the contents in
# every period.
# Usage: rom_tile.sh ROM.schem HEX WORDS NX NZ OUT [sim-world flags, e.g. --optimize]
#   ROM.schem: `agni-pnr rom-schem` settled by `sim-world --settle-out` (rom_make.sh).
#   From the environment: BIN, PY, PERIOD (544), HIGH (146), IDLE / READ / HOLD / ONE (periods).
# Run through tmp/heavy.sh with HEAVY_PEAK_GB set from docs/capacity.md; pass the same number as
# --mem-limit-gb so a run that outgrows its prediction stops itself.
set -e
ROM=$1; HEX=$2; WORDS=$3; NX=$4; NZ=$5; O=$6; shift 6
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=${BIN:-./target/release/agni-pnr}; PY=${PY:-python}
mkdir -p $O
N=$((NX * NZ)); K=$((N - 1))
eval "$($PY $HERE/rom_bench.py events --hex $HEX --words $WORDS --copies $N --check $K \
  --period ${PERIOD:-544} --high ${HIGH:-146} --idle ${IDLE:-100} --read ${READ:-60} --hold ${HOLD:-60} --one ${ONE:-100} \
  -o $O/events.txt --expect $O/expect.txt | grep -v '^#')"
echo "== $N x $ROM: laps idle | (skip) | read | (skip) | hold | (skip) | one"
echo "== flags: $*"
RUST_LOG=${RUST_LOG:-warn,mchprs_redpiler=trace} $BIN sim-world --schem $ROM --tile ${NX}x${NZ} --trace-copy $K "$@" \
  --events $O/events.txt --sample $SAMPLE --lap $LAPS --ticks $TICKS --out $O/rom.trace --run-dir $O/run 2>&1 \
  | grep --line-buffered -vE "Printing circuit"
$PY $HERE/rom_bench.py check $O/rom.trace $O/expect.txt
