#!/bin/sh
# RAM macro test design (docs/ram_macro.md): RTL vectors, synthesis with the memories kept for
# the RAM macros, gate-level vectors against the RTL.
#   run.sh [ramtest]
# Needs yosys, iverilog, vvp and python on PATH. Route and sign off with
#   agni-pnr flow --config farm/designs/ramtest.yaml
set -e
cd "$(dirname "$0")"
D=${1:-ramtest}
PY=${PY:-python}
T=${TMPDIR:-/tmp}
iverilog -g2012 -s ${D}_tb -o $T/${D}_rtl.vvp ${D}_tb.v $D.v
vvp -n $T/${D}_rtl.vvp +tv=$D.tv | grep -v finish
OUT=${D}_synth
NMEM=$(grep -c "^ *ram_[12]r " $D.v)
yosys -q -p "read_verilog $D.v; synth -top $D -flatten -run begin:fine; memory_map t:\$mem_v2 n:*bmux2rom* %i; techmap; opt; \
dfflegalize -cell \$_DFF_P_ 01; abc -g AND,NAND,OR,NOR,XOR,MUX; opt_clean; delete t:\$scopeinfo; opt_clean; \
select -assert-count $NMEM t:\$mem_v2; tee -q -o ${OUT}.stat stat; write_json ${OUT}.json; write_verilog -noattr ${OUT}.v"
grep -E "^ +[0-9]+ +cells$|mem_v2|DFF_P" ${OUT}.stat | head -4
iverilog -g2012 -DGATE -s ${D}_tb -o $T/${D}_gate.vvp ${D}_tb.v ${OUT}.v
vvp -n $T/${D}_gate.vvp +tv=$T/${D}_gate.tv | grep -v finish
# equal wherever the RTL is defined (x = a word that was never written)
$PY - $T/${D}_gate.tv $D.tv <<'PYEOF'
import sys
g, r = [open(p).read().split("\n") for p in sys.argv[1:3]]
bad = len(g) != len(r) or any(len(a) != len(b) or any(y != "x" and x != y for x, y in zip(a, b)) for a, b in zip(g, r))
nx = sum(l.count("x") for l in r if "|" in l)
print("synthesized netlist: vectors DIFFER" if bad else f"synthesized netlist: vectors equal the RTL ({sum('|' in l for l in r)} cycles, {nx} don't-care bits)")
sys.exit(bad)
PYEOF
