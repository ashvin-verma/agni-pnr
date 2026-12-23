#!/bin/sh
# Shift loop demonstrations: RTL vectors, synthesis with agni_shift as a black box, the
# synthesized netlist (with the behavioural loops) against the vectors. Needs yosys, iverilog
# and vvp on the PATH. Route and sign off with
#   agni-pnr flow --config farm/designs/shifttest.yaml
#   demo.sh [shifttest | shiftbig]   (four loops of 16 x 8, or two of 512 x 64)
set -e
cd "$(dirname "$0")"
D=${1:-shifttest}
case $D in shifttest) LOOPS=4 ;; shiftbig) LOOPS=2 ;; *) echo "unknown design $D"; exit 2 ;; esac
T=${TMPDIR:-/tmp}
iverilog -g2012 -s ${D}_tb -o $T/${D}_rtl.vvp ${D}_tb.v $D.v agni_shift_bank.v agni_shift.v
vvp -n $T/${D}_rtl.vvp +tv=$D.tv | grep -v finish
yosys -q -p "read_verilog $D.v agni_shift_bank.v agni_shift_bb.v; synth -top $D -flatten; \
dfflegalize -cell \$_DFF_P_ 01 -mince 9999 -minsrst 9999; abc -g AND,NAND,OR,NOR,XOR,MUX; opt_clean; delete t:\$scopeinfo; opt_clean; \
select -assert-count $LOOPS t:agni_shift; tee -q -o ${D}_synth.stat stat; write_json ${D}_synth.json; write_verilog -noattr ${D}_synth.v"
grep -E "cells$|agni_shift|DFF" ${D}_synth.stat | head -6
iverilog -g2012 -DGATE -s ${D}_tb -o $T/${D}_gate.vvp ${D}_tb.v ${D}_synth.v agni_shift.v
vvp -n $T/${D}_gate.vvp +tv=$T/${D}_gate.tv | grep -v finish
if cmp -s $T/${D}_gate.tv $D.tv; then echo "synthesized netlist: vectors equal the RTL"; else echo "synthesized netlist: vectors DIFFER"; exit 1; fi
