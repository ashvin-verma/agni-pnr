#!/bin/sh
# RTL sim (writes sha256.tv), then both synthesized netlists with the same testbench.
set -e
cd "$(dirname "$0")"
T=${TMPDIR:-/tmp}; S=../../third_party/sha256_secworks
iverilog -g2012 -o $T/sha_rtl.vvp sha256_tb.v $S/*.v
vvp $T/sha_rtl.vvp +tv=sha256.tv
for n in sha256_synth sha256_seq_synth; do
  iverilog -g2012 -o $T/$n.vvp sha256_tb.v $n.v
  echo "== $n"; vvp $T/$n.vvp +tv=$T/$n.tv
  cmp sha256.tv $T/$n.tv && echo "vectors identical to the RTL's" || true
done
