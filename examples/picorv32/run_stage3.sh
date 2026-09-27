#!/bin/sh
# Stage 3: post-synth gate-level sim (same reference testbench, our netlist).
set -e
cd "$(dirname "$0")"
test -f picorv32_synth.v || { echo "run 'yosys -s synth.ys' first"; exit 1; }
iverilog -o /tmp/picorv32_stage3 \
    ../../third_party/picorv32/testbench_ez.v \
    picorv32_synth.v
vvp /tmp/picorv32_stage3 | python3 check_ez_output.py
