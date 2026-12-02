#!/bin/sh
# ROM examples: contents, RTL vectors (<design>.tv), synthesis with ROMs kept
# as unmapped $mem_v2 cells (agni-pnr lowers them to the ROM macro; memories
# with a write port are mapped to flops as usual).
# Usage: run.sh romseq|mac|pico_soc      (yosys, iverilog, vvp, python in PATH)
# pico_soc needs the picorv32 RTL: PICORV32_V=<path>/picorv32.v (unmodified,
# github.com/YosysHQ/picorv32; the same file as examples/picorv32).
set -e
cd "$(dirname "$0")"
D=$1
PY=python3; command -v $PY >/dev/null 2>&1 || PY=python
$PY gen_hex.py
SRC=$D.v
if [ "$D" = pico_soc ]; then
  $PY pico_prog.py
  SRC="$D.v ${PICORV32_V:?set PICORV32_V to picorv32.v}"
fi
T=${TMPDIR:-/tmp}
iverilog -g2012 -o $T/${D}_rtl.vvp ${D}_tb.v $SRC
vvp -n $T/${D}_rtl.vvp | grep -v finish
yosys -q -p "read_verilog $SRC; synth -top $D -flatten -run begin:fine; memory_map r:WR_PORTS>0; techmap; opt; \
dfflegalize -cell \$_DFF_P_ 01; abc -g AND,NAND,OR,NOR,XOR,MUX; opt_clean; delete t:\$scopeinfo; opt_clean; \
select -assert-count 1 t:\$mem_v2; tee -q -o ${D}_synth.stat stat; write_json ${D}_synth.json; write_verilog -noattr ${D}_synth.v"
grep -E "^ +[0-9]+ +cells$|mem_v2|DFF_P" ${D}_synth.stat | head -4
# the synthesized netlist (ROM as Yosys' behavioural memory) with the same testbench
iverilog -g2012 -o $T/${D}_gate.vvp ${D}_tb.v ${D}_synth.v
vvp -n $T/${D}_gate.vvp +tv=$T/${D}_gate.tv | grep -v finish
cmp -s $T/${D}_gate.tv $D.tv && echo "synthesized netlist: vectors equal the RTL" || echo "synthesized netlist: vectors DIFFER"
