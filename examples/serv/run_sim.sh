#!/bin/sh
# RTL sim (writes serv.tv), then both synthesized netlists with the same testbench.
# SERV_CLEAR_RAM zeroes the register file at time 0, as the redstone flops power up.
set -e
cd "$(dirname "$0")"
T=${TMPDIR:-/tmp}; S=../../third_party/serv
python3 prog.py 2>/dev/null || python prog.py
D="-DNWORDS=$(wc -l < prog.hex)"
iverilog -g2012 $D -DSERV_CLEAR_RAM -o $T/serv_rtl.vvp serv_tb.v $S/*.v
vvp $T/serv_rtl.vvp +tv=serv.tv
for n in serv_synth serv_seq_synth; do
  iverilog -g2012 $D -o $T/$n.vvp serv_tb.v $n.v
  echo "== $n"; vvp $T/$n.vvp +tv=$T/$n.tv
done
