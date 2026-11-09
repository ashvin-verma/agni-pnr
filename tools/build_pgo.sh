#!/bin/bash
# Regenerate a PGO-optimised release binary at target/pgo/release/agni-pnr(.exe).
# Needs: rustup component add llvm-tools-preview
# Usage: tools/build_pgo.sh [placement.json]   (default: tmp/gpl/pos1.json from main checkout)
set -e
cd "$(dirname "$0")/.."
PLACE=${1:-C:/Users/ashvi/agni-pnr/tmp/gpl/pos1.json}
HOST=$(rustc -vV | sed -n 's/host: //p')
PROFDATA=$(ls ~/.rustup/toolchains/*/lib/rustlib/$HOST/bin/llvm-profdata* | head -1)
PGO_DIR=$PWD/target/pgo-data
rm -rf "$PGO_DIR"; mkdir -p "$PGO_DIR"
# 1) instrumented build
RUSTFLAGS="-Cprofile-generate=$PGO_DIR" cargo build --release --target-dir target/pgo-gen
BIN=$(ls target/pgo-gen/release/agni-pnr*  | grep -v '\.d$\|\.pdb$' | head -1)
# 2) training: GPU-placement routing (first 2000 nets) + small suite designs (negotiation, sims)
AGNI_ROUTE_FIRST_N=2000 RUST_LOG=info $BIN route-bench --netlist examples/picorv32/picorv32_synth.json --placement-init "$PLACE" --refine-temp 0 >/dev/null 2>&1
for d in alu4 mult4 counter4 sevenseg; do
  RUST_LOG=error $BIN sim-mc --netlist examples/${d}_synth.json --testbench examples/$d.tv --anneal --settle-ticks 128 >/dev/null 2>&1 || true
done
# 3) merge + optimised build
"$PROFDATA" merge -o "$PGO_DIR/merged.profdata" "$PGO_DIR"
RUSTFLAGS="-Cprofile-use=$PGO_DIR/merged.profdata -Cllvm-args=-pgo-warn-missing-function" cargo build --release --target-dir target/pgo
echo "built: target/pgo/release/agni-pnr"
