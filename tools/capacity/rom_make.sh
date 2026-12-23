#!/bin/bash
# Capacity bench: one ROM macro as a settled schematic with levers on its pins.
# Usage: rom_make.sh WORDS BITS HEX OUT_DIR   ->  OUT_DIR/rom.schem (+ .ports.json)
# Run through tmp/heavy.sh (the 1024 x 64 macro: about 2 GB).
set -e
BIN=${BIN:-./target/release/agni-pnr}
mkdir -p $4
$BIN rom-schem --words $1 --bits $2 --hex $3 --lamps -o $4/rom.raw.schem --run-dir $4/run_gen
$BIN sim-world --schem $4/rom.raw.schem --settle-out $4/rom.schem --run-dir $4/run_settle
