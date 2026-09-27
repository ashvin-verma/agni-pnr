#!/bin/sh
# Stage 1: pre-synth logic sim of the reference core.
set -e
cd "$(dirname "$0")"
iverilog -o /tmp/picorv32_stage1 \
    ../../third_party/picorv32/testbench_ez.v \
    ../../third_party/picorv32/picorv32.v
vvp /tmp/picorv32_stage1 | python3 check_ez_output.py
