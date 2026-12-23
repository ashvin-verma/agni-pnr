#!/bin/sh
# Check a synthesised netlist against the RTL (docs/synth_depth.md):
#   tools/synth/verify.sh DESIGN PREFIX      (PREFIX.v / PREFIX.json from tools/synth/synth.py)
# pico_soc_rf, pico_tdma8n_rf, serv, sha256: the design's own testbench on PREFIX.v (memories as
# Yosys' behavioural model); the vectors it writes must equal the RTL's (<design>.tv in git) on
# every bit the RTL defines (tvcmp.py) and the testbench's own checks must pass. SERV's flops
# start at 0 for this, as they do in redstone. picorv32_macro: the gate-level bus model
# (`agni-pnr sim-cpu --ideal`, AGNI=<binary>), CHECK PASS.
# Needs iverilog and vvp on PATH (oss-cad-suite).
set -e
D=$1; P=$2
ROOT=$(cd "$(dirname "$0")/../.." && pwd)
T=${TMPDIR:-/tmp}; N=$(basename "$P")
case $D in
  picorv32_macro)
    ${AGNI:-$ROOT/target/release/agni-pnr} sim-cpu --netlist $P.json --ideal --set synthesis.memories.regfile=macro \
      --run-dir $T/verify_$N 2>&1 | grep -E "CHECK" ; exit ;;
  pico_soc_rf) cd $ROOT/examples/rom; TB=pico_soc_tb.v; TV=pico_soc.tv; F="-DGATE" ;;
  pico_tdma8n_rf) cd $ROOT/examples/rom; TB=pico_dma_tb.v; TV=pico_tdma8n.tv; F="-DGATE -DTOP=pico_tdma8n -DNAME=\"pico_tdma8n\"" ;;
  serv) cd $ROOT/examples/serv; TB=serv_tb.v; TV=serv.tv; F="-DNWORDS=$(wc -l < prog.hex)"
    # the redstone flops power up 0 (the RTL vectors were made with SERV_CLEAR_RAM): same here
    sed -E 's/^( *reg [^=;]*);/\1 = 0;/' $P.v > $T/$N.init.v; P=$T/$N.init ;;
  sha256) cd $ROOT/examples/sha256; TB=sha256_tb.v; TV=sha256.tv; F="" ;;
  *) echo "unknown design $D"; exit 2 ;;
esac
iverilog -g2012 $F -o $T/$N.vvp $TB $P.v
vvp -n $T/$N.vvp +tv=$T/$N.tv | grep -v finish | tail -3
echo "$N: vectors $(python $ROOT/tools/synth/tvcmp.py $TV $T/$N.tv)"
