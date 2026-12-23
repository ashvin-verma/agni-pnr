#!/bin/sh
# Vortex RTL -> plain Verilog with sv2v (github.com/zachjs/sv2v, v0.0.13), for
# an RTL simulation in iverilog that does not go through Yosys' slang frontend
# (the one synthesis uses). Same sources, include paths and defines as
# vortex_synth.sh. sv2v inlines every module that has an interface port (the
# result is 57 modules, 5 MB, most of it the top); it takes 20 to 30 minutes
# and 1.7 GB.
#
# Usage: vortex_sv2v.sh VORTEX_DIR TOP OUT.v "CONFIGS"      (SV2V=path/to/sv2v)
#
# sv2v on Windows cannot write characters outside its console code page (the
# sources have a few in assertion messages and comments), so it reads a copy
# with every non-ASCII byte replaced by '-'. Nothing else is changed.
set -e
V=$1; TOP=$2; OUT=$3; CONFIGS=$4
HERE=$(cd "$(dirname "$0")" && pwd)
SV2V=${SV2V:-sv2v}
PY=python3; command -v $PY >/dev/null 2>&1 || PY=python
W=$(dirname "$OUT")
G=$W/gen_sv2v
C=$W/src_ascii
mkdir -p "$G" "$C"
$PY -I "$V/ci/gen_config.py" --config "$V/VX_config.toml" --output "$G/VX_config.vh" --format verilog
XLEN=32 $PY -I "$V/ci/gen_config.py" --config "$V/VX_types.toml" --output "$G/VX_types.vh" --format verilog --resolved
R=$V/hw/rtl
DIRS=". libs interfaces core mem vm cache"
case "$CONFIGS" in *EXT_F_DISABLE*) ;; *) DIRS="$DIRS fpu" ;; esac
$PY -I -c '
import os, sys
src, dst = sys.argv[1], sys.argv[2]
for d in sys.argv[3:]:
    os.makedirs(os.path.join(dst, d), exist_ok=True)
    for f in os.listdir(os.path.join(src, d)):
        p = os.path.join(src, d, f)
        if os.path.isfile(p) and f.endswith((".sv", ".vh", ".v")):
            b = open(p, "rb").read()
            open(os.path.join(dst, d, f), "wb").write(bytes(c if c < 128 else 45 for c in b))
' "$R" "$C" $DIRS
mkdir -p "$C/dpi"; cp "$V"/hw/dpi/*.vh "$C/dpi/"
INC="-I$G -I$C/dpi"
PKG=""; IFS_=""; SRC=""
for d in $DIRS; do
  INC="$INC -I$C/$d"
  for f in "$C/$d"/*.sv; do
    case "$f" in
      */Vortex_axi.sv|*/VX_graphics.sv) continue ;;
      *_pkg.sv) PKG="$PKG $f" ;;
      *_if.sv) IFS_="$IFS_ $f" ;;
      *) SRC="$SRC $f" ;;
    esac
  done
done
DEFS=""
for c in -DVX_CFG_XLEN=32 -DVX_CFG_XLEN_32 -DNDEBUG -DSYNTHESIS -DYOSYS $CONFIGS; do
  DEFS="$DEFS $c"
done
"$SV2V" --top "$TOP" $INC $DEFS $PKG $IFS_ $SRC -w "$OUT"
# the elaboration-time checks iverilog cannot evaluate (see sv2v_post.py)
$PY -I "$HERE/sv2v_post.py" "$OUT"
echo "$(grep -c "^endmodule" "$OUT") modules"
