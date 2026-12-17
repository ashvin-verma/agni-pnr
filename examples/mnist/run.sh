#!/bin/sh
# RTL testbench, synthesis (register files as macros) and gate-level vectors for the MNIST SoC.
#   ./run.sh        baseline: CPU-scheduled DMA (examples/rom/sa_dma.v), ~1127 clocks per image
#   ./run.sh fast   fast demo: on-chip sequencer + overlapped loads (fast/sa_dma.v), ~380 clocks
set -e
cd "$(dirname "$0")"
R=../rom
SA=$R/sa_dma.v
if [ "${1:-}" = fast ]; then cd fast; R=../../rom; SA=sa_dma.v; fi
D=pico_tdma8n
SRC="$R/$D.v $R/pico_dma.v $SA $R/tsa.v ${PICORV32_V:?set PICORV32_V to picorv32.v}"
TBF="-DTOP=$D -DNAME=\"$D\""
T=${TMPDIR:-/tmp}
iverilog -g2012 $TBF -o $T/mnist_rtl.vvp $R/pico_dma_tb.v $SRC
vvp -n $T/mnist_rtl.vvp | grep -v finish | grep -v '^store '
# 20 memories: 8 weight ROMs, 2 activation banks, 8 result RAMs, the CPU register file, the
# program ROM. Case tables yosys turns into ROMs (memory_bmux2rom) are mapped back to gates.
NMEM=20; OUT=${D}_rf_synth
yosys -q -p "read_verilog $SRC; synth -top $D -flatten -run begin:fine; memory_map t:\$mem_v2 n:*bmux2rom* %i; techmap; opt; \
dfflegalize -cell \$_DFF_P_ 01; abc -g AND,NAND,OR,NOR,XOR,MUX; opt_clean; delete t:\$scopeinfo; opt_clean; \
select -assert-count $NMEM t:\$mem_v2; tee -q -o ${OUT}.stat stat; write_json ${OUT}.json; write_verilog -noattr ${OUT}.v"
grep -E "^ +[0-9]+ +cells$|mem_v2|DFF_P" ${OUT}.stat | head -4
iverilog -g2012 $TBF -DGATE -o $T/mnist_gate.vvp $R/pico_dma_tb.v ${OUT}.v
vvp -n $T/mnist_gate.vvp +tv=$T/mnist_gate.tv | grep -v finish
cmp -s $T/mnist_gate.tv $D.tv && echo "synthesized netlist: vectors equal the RTL" || { echo "synthesized netlist: vectors DIFFER"; exit 1; }
