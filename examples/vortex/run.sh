#!/bin/sh
# vx_soc: kernel image + host table (vx_prog.py), synthesis with the agni-pnr
# recipe, simulation of the RTL and of the synthesized netlist with the same
# self-checking testbench, and the vectors (vx_soc.tv) the flow signs off on.
#
# Usage: run.sh VORTEX_DIR OUTDIR [VORTEX_RTL.v]
#   VORTEX_DIR     a clone of github.com/vortexgpgpu/vortex (see PROVENANCE.md)
#   OUTDIR         gets vx_soc_rf_synth.json / .v / .stat and the logs
#   VORTEX_RTL.v   optional: Vortex as plain Verilog from vortex_sv2v.sh. With
#                  it the RTL is simulated and vx_soc.tv is rewritten; without
#                  it only the netlist is simulated and compared to vx_soc.tv.
# Env: DFFE=0     DFF-only netlist (default keeps $_DFFE_PP_, as SERV / SHA-256)
#      MAXCYC=n   testbench cycle limit (default 20000)
#      RS=1       also build rs/kernels.rs (the same kernels in Rust; rustc with
#                 the riscv32i-unknown-none-elf target, as tools/isa) and run
#                 that image on the RTL: same expected words (needs VORTEX_RTL.v)
# Memories: the 256x32 ROM and the 32x32 2R1W result RAM of vx_soc.v stay
# $mem_v2 (ROM macro and register-file macro, `synthesis.memories.regfile:
# macro`); Vortex's own memories (17 small 1R1W queues and register banks,
# 4.7 kbit) become flops.
# Yosys with the slang plugin, iverilog, vvp, python in PATH (oss-cad-suite:
# its lib directory in PATH too on Windows).
set -e
abspath() { (cd "$1" && { pwd -W 2>/dev/null || pwd; }); }
V=$(abspath "${1:?VORTEX_DIR}")
mkdir -p "${2:?OUTDIR}"
OUT=$(abspath "$2")
RTL=$3
if [ -n "$RTL" ]; then RTL=$(abspath "$(dirname "$RTL")")/$(basename "$RTL"); fi
HERE=$(abspath "$(dirname "$0")")
cd "$HERE"
PY=python3; command -v $PY >/dev/null 2>&1 || PY=python
MAXCYC=${MAXCYC:-20000}
CONFIGS=$(cat vortex.cfg)
$PY vx_prog.py

# ---- RTL simulation (sv2v output + the wrapper)
if [ -n "$RTL" ]; then
  iverilog -g2012 -DMAXCYC=$MAXCYC -o "$OUT/vx_soc_rtl.vvp" vx_soc_tb.v vx_soc.v "$RTL"
  vvp -n "$OUT/vx_soc_rtl.vvp" +tv=vx_soc.tv | grep -v finish | tee "$OUT/vx_soc_rtl.log"
  grep -q "TB PASS" "$OUT/vx_soc_rtl.log"
fi

# ---- the kernels built from Rust, on the RTL (the ROM image differs, the results do not)
if [ -n "$RTL" ] && [ "$RS" = 1 ]; then
  mkdir -p "$OUT/rs"
  LD="-C link-arg=-Trs/link.ld -C link-arg=--no-relax -C link-arg=--nmagic -C link-arg=--no-gc-sections"
  rustc --edition 2021 --target riscv32i-unknown-none-elf -C opt-level=s -C panic=abort $LD -o "$OUT/rs/kernels.elf" rs/kernels.rs
  $PY vx_prog.py --elf "$OUT/rs/kernels.elf" --out "$OUT/rs"
  (cd "$OUT/rs"   # vx_soc_host.vh, vx_soc.hex and vx_soc.exp are read from here
   iverilog -g2012 -DMAXCYC=$MAXCYC -o vx_soc_rtl.vvp "$HERE/vx_soc_tb.v" "$HERE/vx_soc.v" "$RTL"
   vvp -n vx_soc_rtl.vvp +tv=vx_soc_rs.tv | grep -v finish | sed 's/^/rust kernels: /' | tee vx_soc_rtl.log
   grep -q "TB PASS" vx_soc_rtl.log)
fi

# ---- synthesis
G=$OUT/gen_vx_soc
mkdir -p "$G"
$PY -I "$V/ci/gen_config.py" --config "$V/VX_config.toml" --output "$G/VX_config.vh" --format verilog
XLEN=32 $PY -I "$V/ci/gen_config.py" --config "$V/VX_types.toml" --output "$G/VX_types.vh" --format verilog --resolved
R=$V/hw/rtl
INC="-I $G -I $V/hw/dpi"
SRC=""
for d in $R $R/libs $R/interfaces $R/core $R/mem $R/vm $R/cache; do
  INC="$INC -I $d"
  for f in "$d"/*.sv; do
    case "$f" in */Vortex_axi.sv|*/VX_graphics.sv) continue ;; esac
    SRC="$SRC $f"
  done
done
DEFS=""
for c in -DVX_CFG_XLEN=32 -DVX_CFG_XLEN_32 -DNDEBUG -DSYNTHESIS -DYOSYS $CONFIGS; do
  DEFS="$DEFS -D ${c#-D}"
done
if [ "$DFFE" = 0 ]; then LEG='dfflegalize -cell $_DFF_P_ 01'; N=vx_soc_rf_dff_synth
else LEG='dfflegalize -cell $_DFF_P_ 01 -cell $_DFFE_PP_ 01'; N=vx_soc_rf_synth; fi
cat > "$OUT/$N.ys" <<EOF
plugin -i slang
read_slang --top Vortex --ignore-assertions $INC $DEFS $SRC
read_verilog -I . vx_soc.v
hierarchy -check -top vx_soc
synth -top vx_soc -flatten -run begin:fine
delete t:\$scopeinfo
select -assert-count 1 t:\$mem_v2 c:rom %i
select -assert-count 1 t:\$mem_v2 c:ram.m %i
memory_map t:\$mem_v2 c:rom %d c:ram.m %d
techmap
opt
$LEG
abc -g AND,NAND,OR,NOR,XOR,MUX
opt -fast -nodffe -nosdff
abc -g AND,NAND,OR,NOR,XOR,MUX
opt -fast -nodffe -nosdff
opt_clean
select -assert-count 2 t:\$mem_v2
tee -q -o $OUT/$N.stat stat
write_json $OUT/$N.json
write_verilog -noattr $OUT/$N.v
EOF
yosys -q -l "$OUT/$N.log" "$OUT/$N.ys" 2>&1 | grep -v "^Warning: Wire .* is used but has no driver" | tail -5 || true
grep -E "^ +[0-9]+ +cells$|mem_v2|DFF" "$OUT/$N.stat" | head -5
# ABC proves some signals constant (here: one flop's D and two gate inputs) and leaves the
# gates. The flow has no tie cells (a pin tied to 1 fails LVS.CONST1), so `opt` folds them, ABC
# maps what opt rewrote, and a last `opt` folds anything the second ABC run proved.
$PY -I netlist_check.py "$OUT/$N.json"

# ---- the synthesized netlist (memories as Yosys' behavioural model), same testbench
iverilog -g2012 -DMAXCYC=$MAXCYC -o "$OUT/${N}_gate.vvp" vx_soc_tb.v "$OUT/$N.v"
vvp -n "$OUT/${N}_gate.vvp" +tv="$OUT/${N}_gate.tv" | grep -v finish | tee "$OUT/${N}_gate.log"
grep -q "TB PASS" "$OUT/${N}_gate.log"
cmp -s "$OUT/${N}_gate.tv" vx_soc.tv && echo "synthesized netlist: vectors equal the RTL" || echo "synthesized netlist: vectors DIFFER from vx_soc.tv"
