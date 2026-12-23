#!/bin/bash
# Capacity bench smoke test: the sim-world flags of docs/capacity.md on a three-block line
# (lever, repeater, dust), a few megabytes. Usage: smoke.sh OUT_DIR   (BIN, PY from the environment)
set -e
O=$1; BIN=${BIN:-./target/release/agni-pnr}; PY=${PY:-python}
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p $O
$PY - "$O" "$HERE" <<'PYEOF'
import json, os, sys
sys.path.insert(0, os.path.join(sys.argv[2], "..", "mc"))
import clockgen as cg
o = sys.argv[1]
rep = "minecraft:repeater[delay=3,facing=west,locked=false,powered=false]"
blocks = {(x, 0, 0): cg.STONE for x in range(4)}
blocks.update({(0, 1, 0): cg.WIRE, (1, 1, 0): cg.WIRE, (2, 1, 0): rep, (3, 1, 0): cg.WIRE})
blocks[(3, 0, 0)] = "minecraft:redstone_lamp[lit=false]"
cg.write_blocks(os.path.join(o, "line.raw.schem"), blocks)
json.dump({"inputs": {"a": [0, 1, 0]}, "outputs": {"y": [3, 1, 0], "r": [2, 1, 0]}, "clock_pins": [], "lamps": {"y": [3, 0, 0]}},
          open(os.path.join(o, "line.raw.ports.json"), "w"))
open(os.path.join(o, "ev.txt"), "w").write("# lever script\n5 *.a 1\n20 c5.a 0   # the traced copy\n")
PYEOF
run() { echo "-- $*"; $BIN sim-world "$@" --run-dir $O/run | grep -vE "^mem|VAN.BURN"; }
run --schem $O/line.raw.schem --settle-out $O/line.schem --at 5:a=1,20:a=0 --watch y,r --sample 10:10:2 --ticks 40 --out $O/t0.trace
run --schem $O/line.schem --tile 3x2 --tile-gap 2 --trace-copy 5 --events $O/ev.txt --watch y,r --sample 10:10:2 --lap 10,30 --ticks 40 --out $O/t1.trace
run --schem $O/line.schem --tile 3x2 --tile-gap 2 --tight --optimize --trace-copy 5 --events $O/ev.txt --watch y,r --sample 10:10:2 --ticks 40 --out $O/t2.trace
run --schem $O/line.schem --tile 3x2 --tight --optimize --io-only --trace-copy 5 --events $O/ev.txt --watch y --sample 10:10:2 --ticks 40 --out $O/t3.trace
# the tiled traces of copy 5 equal the single run's; the optimised one reads y at its lamp (on at
# once, off 2 rt late)
for t in t0 t1 t2 t3; do echo "$t: $(grep -v '^#' $O/$t.trace | tr '\n' ';')"; done
cmp <(grep -v '^#' $O/t0.trace) <(grep -v '^#' $O/t1.trace) && echo "SMOKE tile = single: PASS"
