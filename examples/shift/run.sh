#!/bin/sh
# Behavioural model of the shift loop and its bank: sh run.sh (Icarus Verilog on the PATH)
set -e
cd "$(dirname "$0")"
iverilog -g2012 -o shift_tb.vvp shift_tb.v agni_shift_bank.v agni_shift.v
vvp -n shift_tb.vvp
