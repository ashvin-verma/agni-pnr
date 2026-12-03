#!/bin/sh
# Weight-storage study (docs/weights_3way.md): RTL vectors, synthesis, gate-level check.
# Usage: run.sh DESIGN          (after gen.py; yosys, iverilog, vvp, python in PATH)
# Writes DESIGN.tv (from the RTL), DESIGN_synth.json / .v / .stat. ROMs stay $mem_v2
# (agni-pnr lowers them to the ROM macro), as in examples/rom/run.sh.
set -e
cd "$(dirname "$0")"
D=$1
PY=python3; command -v $PY >/dev/null 2>&1 || PY=python
T=${TMPDIR:-/tmp}
iverilog -g2012 -o $T/${D}_rtl.vvp ${D}_tb.v $D.v
vvp -n $T/${D}_rtl.vvp | grep -v finish
$PY check.py $D $D.tv
NMEM=0; [ -f $D.hex ] && NMEM=1
yosys -q -p "read_verilog $D.v; synth -top $D -flatten -run begin:fine; memory_map r:WR_PORTS>0; techmap; opt; \
dfflegalize -cell \$_DFF_P_ 01; abc -g AND,NAND,OR,NOR,XOR,MUX; opt_clean; delete t:\$scopeinfo; opt_clean; \
select -assert-count $NMEM t:\$mem_v2; tee -q -o ${D}_synth.stat stat; write_json ${D}_synth.json; write_verilog -noattr ${D}_synth.v"
grep -E "^ +[0-9]+ +cells$|mem_v2|_DFF_P_|_XOR_|_MUX_|_AND_|_OR_|_NAND_|_NOR_|_NOT_" ${D}_synth.stat | head -12
iverilog -g2012 -o $T/${D}_gate.vvp ${D}_tb.v ${D}_synth.v
vvp -n $T/${D}_gate.vvp +tv=$T/${D}_gate.tv | grep -v finish
cmp -s $T/${D}_gate.tv $D.tv && echo "synthesized netlist: vectors equal the RTL" || { echo "synthesized netlist: vectors DIFFER"; exit 1; }
