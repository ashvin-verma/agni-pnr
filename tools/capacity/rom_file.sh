#!/bin/bash
# Capacity bench cross-check: the same ROM tiles as rom_tile.sh, but tiled into one schematic
# file by tile_schem.py and loaded by the standard loader (no --tile). The checked copy's reads
# and the world's size must equal the --tile run's.
# Usage: rom_file.sh ROM.schem HEX WORDS NX NZ OUT [sim-world flags]     (deletes the tiled file)
set -e
ROM=$1; HEX=$2; WORDS=$3; NX=$4; NZ=$5; O=$6; shift 6
HERE=$(cd "$(dirname "$0")" && pwd)
BIN=${BIN:-./target/release/agni-pnr}; PY=${PY:-python}
mkdir -p $O
N=$((NX * NZ)); K=$((N - 1))
$PY $HERE/tile_schem.py $ROM $NX $NZ --gap 16 -o $O/tiled.schem
eval "$($PY $HERE/rom_bench.py events --hex $HEX --words $WORDS --copies $N --check $K \
  --period ${PERIOD:-544} --high ${HIGH:-146} --idle ${IDLE:-100} --read ${READ:-60} --hold ${HOLD:-60} --one ${ONE:-100} \
  -o $O/events.txt --expect $O/expect.txt | grep -v '^#')"
# `*.name` (every copy) is --tile's: written out here
$PY - $O/events.txt $N <<'PYEOF'
import sys
path, n = sys.argv[1], int(sys.argv[2])
out = []
for line in open(path):
    f = line.split()
    if len(f) == 3 and f[1].startswith("*."):
        out += [f"{f[0]} c{k}.{f[1][2:]} {f[2]}\n" for k in range(n)]
    else:
        out.append(line)
open(path, "w", newline="\n").writelines(out)
PYEOF
echo "== $N x $ROM in one file: laps idle | (skip) | read | (skip) | hold | (skip) | one"
RUST_LOG=${RUST_LOG:-warn,mchprs_redpiler=trace} $BIN sim-world --schem $O/tiled.schem "$@" \
  --events $O/events.txt --sample $SAMPLE --lap $LAPS --ticks $TICKS --out $O/rom.trace --run-dir $O/run 2>&1 \
  | grep --line-buffered -vE "Printing circuit"
rm -f $O/tiled.schem
$PY $HERE/rom_bench.py check $O/rom.trace $O/expect.txt --prefix c$K.
