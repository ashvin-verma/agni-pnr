#!/bin/bash
# Synthesize an unmodified LiteX VexRiscv variant to the agni-pnr cell set.
# Usage: synth.sh VARIANT OUTDIR [map|nomap]
#   map   (default): same recipe as examples/picorv32/synth.ys. Memories (the
#         32x32 register file) become $_DFF_P_ + mux trees; enables become D-muxes
#         ($_DFF_P_ only, so the large-design falling-launch DFF applies).
#         Memories above MAX_MEM_BITS (default 4096) are REJECTED: cache RAM
#         would turn into tens of thousands of flops.
#   nomap: size report only; memories stay $mem_v2 and are counted in bits.
#   macro: like map, but memories stay unmapped $mem_v2 cells for the
#         register-file hard macro (flow needs AGNI_MEM_MACRO=1, which
#         rejects any memory shape the macro does not implement).
# Fails if any cell outside {NOT AND NAND OR NOR XOR MUX DFF_P} survives.
set -e
V=$1; O=$2; MODE=${3:-map}
H=$(cygpath -m "$(cd "$(dirname "$0")" && pwd)")
export PATH=/c/Users/ashvi/oss-cad-suite/bin:/c/Users/ashvi/oss-cad-suite/lib:$PATH
MAX_MEM_BITS=${MAX_MEM_BITS:-4096}
mkdir -p "$O"; O=$(cygpath -m "$(cd "$O" && pwd)")
bits=$(yosys -q -p "read_verilog $H/upstream/$V.v; hierarchy -top VexRiscv; proc; flatten; memory -nomap; select t:\$mem_v2; tee -q -o $O/${V}_membits.txt dump" >/dev/null; \
  awk '/cell \$mem_v2/{c=1} c&&/parameter .WIDTH /{w=$3} c&&/parameter .SIZE /{s=$3} /^ *end$/&&c{if(w&&s)print w*s; c=0;w=0;s=0}' "$O/${V}_membits.txt")
[ -n "$bits" ] || { echo "ERROR: memory scan failed" >&2; exit 2; }
echo "memories (bits each): $(echo $bits | tr '\n' ' ')"
if [ "$MODE" = map ] || [ "$MODE" = macro ]; then
  MM=memory_map; SEL=""; [ "$MODE" = macro ] && { MM=""; SEL="t:\$mem_v2 %u"; }
  for b in $bits; do
    if [ "$b" -gt "$MAX_MEM_BITS" ]; then
      echo "REJECTED: $V has a ${b}-bit memory (cache/RAM); mapping it to flops exceeds MAX_MEM_BITS=$MAX_MEM_BITS. Use a cacheless variant or 'nomap' for a size report." >&2
      exit 3
    fi
  done
  yosys -l "$O/${V}_synth.log" -p "
read_verilog $H/upstream/$V.v
synth -top VexRiscv -flatten -run begin:fine
$MM
techmap
opt
dfflegalize -cell \$_DFF_P_ 01
abc -g AND,NAND,OR,NOR,XOR,MUX
opt_clean
delete t:\$scopeinfo
opt_clean
tee -o $O/${V}_synth.stat stat
select -assert-none t:* t:\$_NOT_ t:\$_AND_ t:\$_NAND_ t:\$_OR_ t:\$_NOR_ t:\$_XOR_ t:\$_MUX_ t:\$_DFF_P_ %u %u %u %u %u %u %u $SEL %d
write_json $O/${V}_${MODE/map/synth}.json
write_verilog -noattr $O/${V}_${MODE/map/synth}.v
" >/dev/null
else
  yosys -l "$O/${V}_nomap.log" -p "
read_verilog $H/upstream/$V.v
synth -top VexRiscv -flatten -run begin:fine
techmap
opt
dfflegalize -cell \$_DFF_P_ 01
abc -g AND,NAND,OR,NOR,XOR,MUX
opt_clean
delete t:\$scopeinfo
opt_clean
tee -o $O/${V}_nomap.stat stat
" >/dev/null
fi
L="$O/${V}_synth.log"; [ "$MODE" = nomap ] && L="$O/${V}_nomap.log"
grep -iE "warning|error" "$L" | sort | uniq -c | sort -rn > "$O/${V}_warnings.txt" || true
echo "warnings/errors: $(wc -l < "$O/${V}_warnings.txt") distinct lines -> $O/${V}_warnings.txt"
