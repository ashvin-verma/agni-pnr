#!/bin/bash
# RTL sim of VexRiscv_Min with the trap/irq program
W=/c/Users/ashvi/agni-pnr/.claude/worktrees/vexriscv/examples/vexriscv
O=/c/Users/ashvi/agni-pnr/tmp/vex
export PATH=/c/Users/ashvi/oss-cad-suite/bin:/c/Users/ashvi/oss-cad-suite/lib:$PATH
V=${1:-VexRiscv_Min}
iverilog -g2012 -o $O/rtl_$V.vvp -s tb $W/tb.v $W/upstream/$V.v || exit 1
vvp -n $O/rtl_$V.vvp +hex=$W/prog/trap.hex +exp=$W/prog/trap.exp +out=$O/rtl_$V.trace
