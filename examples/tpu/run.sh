#!/bin/sh
# TPU (docs/tpu.md): ROM images and expected results from the integer reference, RTL testbench,
# synthesis with the memories kept for the macros, gate-level vectors against the RTL.
#   run.sh tpu16     the 16 x 16 TPU with the MNIST model (model.npz) on test images 0..31
#   run.sh tpu8      the 8 x 8 build with a random model (flow smoke test)
#   run.sh tpu16b64  tpu16 with a batch of 64 (test images 0..63): 64-row buffers in RAM macros
# Needs yosys, iverilog, vvp and python (numpy) on PATH; tpu16 also needs TEST_NPZ, the processed
# MNIST test set (tmp/codex-mnist/test.npz, not in git). SKIP_SYNTH=1 stops after the RTL testbench.
set -e
cd "$(dirname "$0")"
D=${1:-tpu16}
PY=${PY:-python}   # a python with numpy (oss-cad-suite ships a python3 without it)
RB=5
case $D in
  tpu16) N=16; $PY tpu_prog.py $D --model model.npz --test "${TEST_NPZ:?set TEST_NPZ to the processed MNIST test set (test.npz)}" ;;
  tpu8) N=8; $PY tpu_prog.py $D --synthetic 1 --n 8 --ncls 8 ;;
  tpu16b64) N=16; RB=6; $PY tpu_prog.py $D --rb 6 --model model.npz --test "${TEST_NPZ:?set TEST_NPZ to the processed MNIST test set (test.npz)}" ;;
  *) echo "unknown design $D"; exit 1 ;;
esac
T=${TMPDIR:-/tmp}
SRC="$D.v tpu.v"
TBF="-DTOP=$D -DNAME=\"$D\" -DN=$N -DRB=$RB"
iverilog -g2012 $TBF -s tpu_tb -o $T/${D}_rtl.vvp tpu_tb.v $SRC
vvp -n $T/${D}_rtl.vvp | grep -v finish | tee $T/${D}_rtl.log
grep -q "TB PASS" $T/${D}_rtl.log
[ -n "$SKIP_SYNTH" ] && exit 0
# memories: N*N/32 weight ROMs, N/8 bias ROMs, the instruction ROM, the host ROM;
# N/8 unified-buffer banks and N/4 accumulator RAMs (register-file macros; RAM macros at RB > 5).
# Case tables yosys turns into ROMs (memory_bmux2rom) are mapped back to gates.
NMEM=$((N * N / 32 + N / 8 + 2 + N / 8 + N / 4)); OUT=${D}_synth
# SYNTH=depth: map with the depth-aware recipe (../synth/depth.abc, docs/synth_depth.md) instead of
# Yosys' default area script, and write <design>_depth_synth.json. Same RTL, vectors and checks.
ABC="abc -g AND,NAND,OR,NOR,XOR,MUX"
if [ "$SYNTH" = depth ]; then ABC="$ABC -script ../synth/depth.abc"; OUT=${D}_depth_synth; fi
yosys -q -p "read_verilog $SRC; synth -top $D -flatten -run begin:fine; memory_map t:\$mem_v2 n:*bmux2rom* %i; techmap; opt; \
dfflegalize -cell \$_DFF_P_ 01; $ABC; opt_clean; delete t:\$scopeinfo; opt_clean; \
select -assert-count $NMEM t:\$mem_v2; tee -q -o ${OUT}.stat stat; write_json ${OUT}.json; write_verilog -noattr ${OUT}.v"
grep -E "^ +[0-9]+ +cells$|mem_v2|DFF_P" ${OUT}.stat | head -4
iverilog -g2012 $TBF -DGATE -s tpu_tb -o $T/${D}_gate.vvp tpu_tb.v ${OUT}.v
vvp -n $T/${D}_gate.vvp +tv=$T/${D}_gate.tv | grep -v finish | tee $T/${D}_gate.log
grep -q "TB PASS" $T/${D}_gate.log
# equal wherever the RTL is defined (x = don't care: the outputs before the first reset edge)
$PY - $T/${D}_gate.tv $D.tv <<'PYEOF'
import sys
g, r = [open(p).read().split("\n") for p in sys.argv[1:3]]
bad = len(g) != len(r) or any(len(a) != len(b) or any(y != "x" and x != y for x, y in zip(a, b)) for a, b in zip(g, r))
nx = sum(l.count("x") for l in r if "|" in l)
print("synthesized netlist: vectors DIFFER" if bad else f"synthesized netlist: vectors equal the RTL ({len(r) - 5} cycles, {nx} don't-care bits)")
sys.exit(bad)
PYEOF
