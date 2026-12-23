#!/bin/sh
# Size a Vortex (github.com/vortexgpgpu/vortex, Apache-2.0) configuration with
# the agni-pnr synthesis recipe. The RTL is NOT in this repository: clone it
# (see PROVENANCE.md for the commit this was measured at) and pass its path.
#
# Usage: vortex_synth.sh VORTEX_DIR NAME TOP OUTDIR "CONFIGS"
#   TOP      Vortex (whole GPU: KMU + cluster + socket + core + cache wrappers)
#            or VX_core_top (hw/unittest/core: one core, word-level cache ports)
#   CONFIGS  -DVX_CFG_... flags, as Vortex's own flows take them, e.g.
#            "-DVX_CFG_NUM_WARPS=1 -DVX_CFG_NUM_THREADS=1 -DVX_CFG_ICACHE_DISABLE
#             -DVX_CFG_DCACHE_DISABLE -DVX_CFG_LMEM_DISABLE -DVX_CFG_EXT_F_DISABLE"
# Reads the sources with Yosys' slang frontend (as Vortex's hw/syn/yosys does),
# without -DASIC, so every RAM stays a behavioural memory Yosys can report.
# Only upstream script run: ci/gen_config.py (TOML -> VX_config.vh / VX_types.vh).
set -e
V=$1; NAME=$2; TOP=$3; OUT=$4; CONFIGS=$5
HERE=$(cd "$(dirname "$0")" && pwd)
PY=python3; command -v $PY >/dev/null 2>&1 || PY=python
G=$OUT/gen_$NAME
mkdir -p "$G"
$PY -I "$V/ci/gen_config.py" --config "$V/VX_config.toml" --output "$G/VX_config.vh" --format verilog
XLEN=32 $PY -I "$V/ci/gen_config.py" --config "$V/VX_types.toml" --output "$G/VX_types.vh" --format verilog --resolved
R=$V/hw/rtl
DIRS="$R $R/libs $R/interfaces $R/core $R/mem $R/vm $R/cache"
case "$CONFIGS" in *EXT_F_DISABLE*) ;; *) DIRS="$DIRS $R/fpu" ;; esac
INC="-I $G -I $V/hw/dpi"
SRC=""
for d in $DIRS; do
  INC="$INC -I $d"
  for f in "$d"/*.sv; do
    case "$f" in */Vortex_axi.sv|*/VX_graphics.sv) continue ;; esac
    SRC="$SRC $f"
  done
done
case "$TOP" in VX_core_top) INC="$INC -I $V/hw/unittest/core"; SRC="$SRC $V/hw/unittest/core/VX_core_top.sv" ;; esac
DEFS=""
for c in -DVX_CFG_XLEN=32 -DVX_CFG_XLEN_32 -DNDEBUG -DSYNTHESIS -DYOSYS $CONFIGS; do
  DEFS="$DEFS -D ${c#-D}"
done
sh "$HERE/synth_report.sh" "$NAME" "$TOP" "$OUT" "plugin -i slang; read_slang --top $TOP --ignore-assertions $INC $DEFS $SRC"
