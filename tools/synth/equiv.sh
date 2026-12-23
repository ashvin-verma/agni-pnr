#!/bin/sh
# Formal check that two synthesised netlists of one design are the same machine:
#   tools/synth/equiv.sh GOLD.json GATE.json TOP
# Yosys `equiv_make` pairs every wire and cell the two netlists share by name (ports, memories,
# and the flops, named after the register bit they drive: both netlists come from one front end,
# so the state elements are the same), `equiv_simple`
# proves by SAT that each pair is driven by the same function of the shared state and the
# inputs. Passing means the two netlists have the same next-state and output functions, so every
# cycle is the same from any state. No retiming is involved on either side.
# Needs yosys on PATH.
set -e
GOLD=$1; GATE=$2; TOP=$3
T=${TMPDIR:-/tmp}; L=$T/equiv_$(basename "$GATE" .json).log
yosys -q -l "$L" -p "read_json $GOLD; rename $TOP gold; read_json $GATE; rename $TOP gate; \
rename -wire gold/t:\$_DFF*_ gate/t:\$_DFF*_; equiv_make gold gate eq; hierarchy -top eq; equiv_simple; equiv_status -assert" > /dev/null 2>&1 \
  && echo "$(basename "$GATE"): $(grep 'Of those cells' "$L" | sed 's/^ *//')" \
  || { echo "$(basename "$GATE"): NOT EQUIVALENT (or not proven), see $L"; grep -E "Unproven|ERROR" "$L" | head -5; exit 1; }
