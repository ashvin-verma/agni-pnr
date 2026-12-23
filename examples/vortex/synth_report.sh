#!/bin/sh
# Size a design with the agni-pnr synthesis recipe (the one examples/rom/run.sh
# and examples/picorv32 use) and list its memories before they are mapped.
#
# Usage: synth_report.sh NAME TOP OUTDIR READ_CMD...
#   READ_CMD   the Yosys command(s) that load the sources, e.g.
#              "read_verilog a.v b.v"  or  "plugin -i slang; read_slang --top T ..."
# Env: KEEP_MEM=1   leave every memory as $mem_v2 in the final netlist (for the
#                   macros); default maps them all to flops, as `memory_map` does
#      DFFE=1       keep enable flops ($_DFFE_PP_), as SERV / SHA-256 do
# Writes OUTDIR/NAME.premap.json (memories), NAME.mem.txt (mem_report.py),
# NAME.stat, NAME_synth.json.
# Yosys from oss-cad-suite needs oss-cad-suite/lib on PATH (Windows).
set -e
NAME=$1; TOP=$2; OUT=$3; shift 3
HERE=$(cd "$(dirname "$0")" && pwd)
PY=python3; command -v $PY >/dev/null 2>&1 || PY=python
mkdir -p "$OUT"
if [ "$KEEP_MEM" = 1 ]; then MAP=""; else MAP="memory_map"; fi
if [ "$DFFE" = 1 ]; then LEG='dfflegalize -cell $_DFF_P_ 01 -cell $_DFFE_PP_ 01'; else LEG='dfflegalize -cell $_DFF_P_ 01'; fi
cat > "$OUT/$NAME.ys" <<EOF
$*
hierarchy -check -top $TOP
synth -top $TOP -flatten -run begin:fine
delete t:\$scopeinfo
select t:\$mem_v2
write_json -selected $OUT/$NAME.premap.json
select -clear
$MAP
techmap
opt
$LEG
abc -g AND,NAND,OR,NOR,XOR,MUX
opt_clean
tee -q -o $OUT/$NAME.stat stat
write_json $OUT/${NAME}_synth.json
EOF
yosys -q -l "$OUT/$NAME.log" "$OUT/$NAME.ys" 2>&1 | grep -v "^Warning: Wire .* is used but has no driver" | tail -5 || true
$PY "$HERE/mem_report.py" "$OUT/$NAME.premap.json" > "$OUT/$NAME.mem.txt"
sed -n '/cells$/,$p' "$OUT/$NAME.stat" | grep -E "cells$|\\$"
cat "$OUT/$NAME.mem.txt"
