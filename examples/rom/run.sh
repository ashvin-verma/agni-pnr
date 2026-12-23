#!/bin/sh
# ROM examples: contents, RTL vectors (<design>.tv), synthesis with ROMs kept
# as unmapped $mem_v2 cells (agni-pnr lowers them to the ROM macro; memories
# with a write port are mapped to flops as usual).
# Usage: run.sh romseq|mac|rom2|pico_soc|pico_soc1k|pico_disp|pico_sa|pico_tsa4|pico_tsa8|pico_dma4|pico_dma8|pico_tdma8|rombank16|rombank32|rombank32b   (yosys, iverilog, vvp, python in PATH)
# pico_soc / pico_sa need the picorv32 RTL: PICORV32_V=<path>/picorv32.v
# (unmodified, github.com/YosysHQ/picorv32; the same file as examples/picorv32).
# RF=1: also keep the CPU register file as a $mem_v2 (for the register-file
# macro, AGNI_MEM_MACRO=1) and write <design>_rf_synth.json instead.
# SYNTH=depth: map with the depth-aware recipe (../synth/depth.abc on the cell library's own
# delays, docs/synth_depth.md) instead of Yosys' default area script, and write
# <design>[_rf]_depth_synth.json. The RTL, the vectors and every check are the same.
set -e
cd "$(dirname "$0")"
D=$1
PY=python3; command -v $PY >/dev/null 2>&1 || PY=python
$PY gen_hex.py
case $1 in
  rombank*b) N=${1#rombank}; $PY gen_rombank.py $(( ${N%b} / 4 )) big ;;
  rombank*) $PY gen_rombank.py $(( ${1#rombank} / 4 )) ;;
esac
SRC=$D.v
case $D in
  pico_soc) $PY pico_prog.py; SRC="$D.v ${PICORV32_V:?set PICORV32_V to picorv32.v}" ;;
  pico_soc1k) $PY pico_prog.py 1k; SRC="$D.v ${PICORV32_V:?set PICORV32_V to picorv32.v}" ;;
  pico_disp) $PY pico_prog.py disp; SRC="$D.v ${PICORV32_V:?set PICORV32_V to picorv32.v}" ;;
  pico_sa) $PY pico_prog.py sa; SRC="$D.v sa4.v ${PICORV32_V:?set PICORV32_V to picorv32.v}"
    # the array alone, cycle by cycle (row skew; the job sums cannot see it)
    iverilog -g2012 -o ${TMPDIR:-/tmp}/sa4_unit.vvp sa4_tb.v sa4.v
    vvp -n ${TMPDIR:-/tmp}/sa4_unit.vvp | grep -v finish | tee ${TMPDIR:-/tmp}/sa4_unit.log
    grep -q "SA4 UNIT PASS" ${TMPDIR:-/tmp}/sa4_unit.log ;;
  pico_tsa[0-9]*) N=${D#pico_tsa}; $PY tsa_prog.py $N
    SRC="$D.v pico_tsa.v tsa.v ${PICORV32_V:?set PICORV32_V to picorv32.v}"
    TBF="-DTOP=$D -DNAME=\"$D\""; TB=pico_tsa_tb.v
    NROM=$((1 + N)) ;;   # program + one weight ROM per row
  pico_dma[0-9]*|pico_tdma[0-9]*) N=${D##*dma}; N=${N%n}   # pico_tdma8n: PEs without x/sum reset
    case $D in pico_t*) $PY pico_prog.py tdma $N; TSRC=tsa.v ;; *) $PY pico_prog.py dma $N; TSRC= ;; esac
    case $D in *n) cp pico_tdma$N.exp $D.exp ;; esac
    SRC="$D.v pico_dma.v sa_dma.v $TSRC ${PICORV32_V:?set PICORV32_V to picorv32.v}"
    TBF="-DTOP=$D -DNAME=\"$D\""; TB=pico_dma_tb.v
    # ROMs: program + one weight ROM per row; RAMs: N/4 activation banks + N result columns
    NROM=$((1 + N)); NRAM=$((N / 4 + N)) ;;
esac
T=${TMPDIR:-/tmp}
TB=${TB:-${D}_tb.v}
iverilog -g2012 $TBF -o $T/${D}_rtl.vvp $TB $SRC
vvp -n $T/${D}_rtl.vvp | grep -v finish
# memories in the design: every ROM, plus the register file with RF=1
# (plus the design's own RAMs, NRAM, which are kept for the macro with RF=1)
NROM=${NROM:-$(cat $SRC | grep -c '^ *initial \$readmemh' || true)}
NRAM=${NRAM:-0}
if [ "$RF" = 1 ]; then MAP=""; NMEM=$((NROM + 1 + NRAM)); OUT=${D}_rf_synth; else MAP="memory_map r:WR_PORTS>0;"; NMEM=$NROM; OUT=${D}_synth; fi
ABC="abc -g AND,NAND,OR,NOR,XOR,MUX"
if [ "$SYNTH" = depth ]; then ABC="$ABC -script ../synth/depth.abc"; OUT=${OUT%_synth}_depth_synth; fi
yosys -q -p "read_verilog $SRC; synth -top $D -flatten -run begin:fine; $MAP techmap; opt; \
dfflegalize -cell \$_DFF_P_ 01; $ABC; opt_clean; delete t:\$scopeinfo; opt_clean; \
select -assert-count $NMEM t:\$mem_v2; tee -q -o ${OUT}.stat stat; write_json ${OUT}.json; write_verilog -noattr ${OUT}.v"
grep -E "^ +[0-9]+ +cells$|mem_v2|DFF_P" ${OUT}.stat | head -4
# the synthesized netlist (memories as Yosys' behavioural model) with the same testbench
iverilog -g2012 $TBF -DGATE -o $T/${D}_gate.vvp $TB ${OUT}.v
vvp -n $T/${D}_gate.vvp +tv=$T/${D}_gate.tv | grep -v finish
cmp -s $T/${D}_gate.tv $D.tv && echo "synthesized netlist: vectors equal the RTL" || echo "synthesized netlist: vectors DIFFER"
