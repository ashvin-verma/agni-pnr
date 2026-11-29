#!/bin/bash
# Phase-1 memory-macro experiment (no flow defaults touched). Run via tmp/heavy.sh (light lane).
# Usage: check.sh OUTDIR
# 1. VexRiscv_Min / _Lite synthesized with memories kept as macros (memory_libmap with agni_mem.lib,
#    and the fully parametric alternative: $mem_v2 kept unmapped), cell stats.
# 2. VexRiscv_Min gate-level iverilog (tb.v, trap program) for both forms; trace must equal the RTL trace.
# 3. picorv32 (memory kept) vs RTL, differential random-instruction sim (pico_diff_tb.v).
set -u
export PATH=/c/Users/ashvi/oss-cad-suite/bin:/c/Users/ashvi/oss-cad-suite/lib:$PATH
H=$(cygpath -m "$(cd "$(dirname "$0")" && pwd)"); X=$H/../vexriscv; U=$X/upstream
P=${PICORV32_V:-C:/Users/ashvi/agni-pnr/examples/picorv32/sweep/picorv32.v}
mkdir -p "$1"; cd "$1"
TAIL='techmap; opt; dfflegalize -cell $_DFF_P_ 01; abc -g AND,NAND,OR,NOR,XOR,MUX; opt_clean; delete t:$scopeinfo; opt_clean'
syn() { # top src out map
  yosys -q -p "read_verilog $2; synth -top $1 -flatten -run begin:fine; $4 $TAIL; tee -q -o $3.stat stat; write_json $3.json; write_verilog -noattr $3.v" >/dev/null 2>&1 || echo "yosys $3 FAILED"
  echo "$3: $(grep -E '^ +[0-9]+ +cells$' $3.stat | awk '{print $1}') cells; $(grep -E 'AGNI|mem_v2|\$_DFF_P_' $3.stat | awk '{printf "%s %s  ", $2, $1}')"
}
syn VexRiscv $U/VexRiscv_Min.v min_lib "memory_libmap -lib $H/agni_mem.lib; memory_map;"
syn VexRiscv $U/VexRiscv_Min.v min_keep ""
syn VexRiscv $U/VexRiscv_Lite.v lite_lib "memory_libmap -lib $H/agni_mem.lib; memory_map;"
syn VexRiscv $U/VexRiscv_Lite.v lite_keep ""
iverilog -g2012 -o rtl.vvp -s tb $X/tb.v $U/VexRiscv_Min.v && vvp -n rtl.vvp +hex=$X/prog/trap.hex +exp=$X/prog/trap.exp +out=rtl.trace | grep CHECK
for v in min_lib min_keep; do
  src=$v.v; [ $v = min_lib ] && src="$v.v $H/rf_model.v"
  iverilog -g2012 -o $v.vvp -s tb $X/tb.v $src && vvp -n $v.vvp +hex=$X/prog/trap.hex +exp=$X/prog/trap.exp +out=$v.trace | grep CHECK
  cmp -s $v.trace rtl.trace && echo "$v: trace == RTL trace" || echo "$v: trace DIFFERS from RTL"
done
for v in pico_lib pico_keep; do
  m=""; [ $v = pico_lib ] && m="memory_libmap -lib $H/agni_mem.lib; memory_map;"
  yosys -q -p "read_verilog $P; synth -top picorv32 -flatten -run begin:fine; $m $TAIL; tee -q -o $v.stat stat; rename picorv32 picorv32_gate; write_verilog -noattr $v.v" >/dev/null 2>&1
  echo "$v: $(grep -E '^ +[0-9]+ +cells$' $v.stat | awk '{print $1}') cells"
  iverilog -g2012 -o $v.vvp -s ptb $H/pico_diff_tb.v $P $v.v $H/rf_model.v $H/ar_model.v && vvp -n $v.vvp | grep DIFF
done
