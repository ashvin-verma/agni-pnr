#!/bin/sh
# Tape examples: the tape model's testbench, the image, RTL vectors
# (<design>.tv) and synthesis with every tape bank kept as a black box
# (agni_tape_bank is `(* blackbox *)` under SYNTHESIS; agni-pnr lowers the
# cells to the tape macro (synthesis.memories.tape: macro) and reads the
# image itself, next to the netlist).
# Usage: run.sh tapesum|tape32   (yosys, iverilog, vvp, python in PATH;
#        oss-cad-suite on Windows: its bin and lib folders both, before the rest)
set -e
cd "$(dirname "$0")"
D=${1:-tapesum}
PY=python3; command -v $PY >/dev/null 2>&1 || PY=python
T=${TMPDIR:-/tmp}
iverilog -g2012 -o $T/tape_tb.vvp tape_tb.v agni_tape.v
vvp -n $T/tape_tb.vvp | grep -v finish
$PY gen_tape.py $D
SRC="$D.v agni_tape.v"
iverilog -g2012 -o $T/${D}_rtl.vvp ${D}_tb.v $SRC
vvp -n $T/${D}_rtl.vvp | grep -v finish
# the netlist and its statistics are written only by a yosys run that works
rm -f ${D}_synth.json ${D}_synth.stat ${D}_synth.v
yosys -q -p "read_verilog $SRC; synth -top $D -flatten -run begin:fine; memory_map; techmap; opt; \
dfflegalize -cell \$_DFF_P_ 01; abc -g AND,NAND,OR,NOR,XOR,MUX; opt_clean; delete t:\$scopeinfo; opt_clean; \
select -assert-none t:\$mem_v2; select -assert-min 1 t:agni_tape_bank; tee -q -o ${D}_synth.stat stat; \
write_json ${D}_synth.json; write_verilog -noattr ${D}_synth.v"
grep -E "^ +[0-9]+ +cells$|agni_tape_bank|DFF_P" ${D}_synth.stat | head -4
# the synthesized netlist (banks as their behavioural model) with the same testbench
iverilog -g2012 -DGATE -s ${D}_tb -o $T/${D}_gate.vvp ${D}_tb.v ${D}_synth.v agni_tape.v
vvp -n $T/${D}_gate.vvp +tv=$T/${D}_gate.tv | grep -v finish
cmp -s $T/${D}_gate.tv $D.tv && echo "synthesized netlist: vectors equal the RTL" || { echo "synthesized netlist: vectors DIFFER"; exit 1; }
