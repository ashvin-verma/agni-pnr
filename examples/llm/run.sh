#!/bin/sh
# RTL testbench, synthesis (ROMs and the CPU register file kept as memories for the macros)
# and gate-level vectors of the LM chip (docs/llm_chip.md).
#   ./run.sh            pico_lm: picorv32 + program ROM + the LM coprocessor + lamp line
#   ./run.sh lmdisp     the lamp line alone (display unit test)
# Needs lm_export.py's files (ROMs, lm_gen.vh, lm_fn.vh, firmware, expected values), yosys,
# iverilog and vvp on PATH, and for pico_lm PICORV32_V = the unmodified
# examples/picorv32/sweep/picorv32.v.
set -e
cd "$(dirname "$0")"
D=${1:-pico_lm}
T=${TMPDIR:-/tmp}
NCH=$(sed -n 's/^`define LM_NCH //p' lm_gen.vh)
NR=$(( $(sed -n 's/^`define LM_H //p' lm_gen.vh) / 32 ))
case $D in
  lmdisp) SRC="lmdisp.v lm.v"; NMEM=1 ;;
  # memories: first- and output-layer ROMs, the font ROM, the program ROM, the CPU register file
  pico_lm) SRC="lm.v ${PICORV32_V:?set PICORV32_V to picorv32.v}"; NMEM=$((2 * NR + 3)) ;;
  *) echo "usage: run.sh [pico_lm|lmdisp]"; exit 2 ;;
esac
# only vvp's own "$finish called at ..." line is dropped: every line of the testbench is shown
# (a plain `grep -v finish` hid "FAIL: program did not finish cleanly"). The verdict is the
# "TB PASS" line, looked for in the log, never a pipeline's exit status.
NOFIN='[$]finish called at'
iverilog -g2012 -s ${D}_tb -o $T/${D}_rtl.vvp ${D}_tb.v $SRC
vvp -n $T/${D}_rtl.vvp | grep -v "$NOFIN" | tee $T/${D}_rtl.log
grep -q "TB PASS" $T/${D}_rtl.log || { echo "RTL testbench: FAIL"; exit 1; }
OUT=${D}_synth; [ $D = pico_lm ] && OUT=${D}_rf_synth
# SYNTH=depth: map with the depth-aware recipe (../synth/depth.abc, docs/synth_depth.md) instead of
# Yosys' default area script, and write <design>[_rf]_depth_synth.json. Same RTL, vectors and checks.
ABC="abc -g AND,NAND,OR,NOR,XOR,MUX"
if [ "$SYNTH" = depth ]; then ABC="$ABC -script ../synth/depth.abc"; OUT=${OUT%_synth}_depth_synth; fi
# Case tables that yosys turns into combinational ROMs (proc_rom, memory_bmux2rom) go back
# to gates; every other memory stays for a macro.
yosys -q -p "read_verilog $SRC; synth -top $D -flatten -run begin:fine; memory_map t:\$mem_v2 n:*bmux2rom* %i; \
memory_map t:\$mem_v2 n:*proc_rom* %i; techmap; opt; \
dfflegalize -cell \$_DFF_P_ 01; $ABC; opt_clean; delete t:\$scopeinfo; opt_clean; \
select -assert-count $NMEM t:\$mem_v2; tee -q -o ${OUT}.stat stat; write_json ${OUT}.json; write_verilog -noattr ${OUT}.v"
grep -E "^ +[0-9]+ +cells$|mem_v2|DFF_P" ${OUT}.stat | head -4
# the synthesized netlist (memories as yosys' behavioural model) under the same testbench
iverilog -g2012 -s ${D}_tb -o $T/${D}_gate.vvp ${D}_tb.v ${OUT}.v
if [ $D = pico_lm ]; then
  vvp -n $T/${D}_gate.vvp +tv=$T/${D}_gate.tv | grep -v "$NOFIN" > $T/${D}_gate.log || true
  tail -2 $T/${D}_gate.log
  grep -q "TB PASS" $T/${D}_gate.log || { echo "synthesized netlist: testbench FAIL"; grep FAIL $T/${D}_gate.log | head -5; exit 1; }
  cmp -s $T/${D}_gate.tv $D.tv && echo "synthesized netlist: vectors equal the RTL" || { echo "synthesized netlist: vectors DIFFER"; exit 1; }
else
  vvp -n $T/${D}_gate.vvp | grep -v "$NOFIN" | tee $T/${D}_gate.log
  grep -q "TB PASS" $T/${D}_gate.log || { echo "synthesized netlist: testbench FAIL"; exit 1; }
  echo "synthesized netlist: passes the same vectors"
fi
