#!/bin/bash
# Gate-level iverilog sim of a synthesized VexRiscv netlist with tb.v.
# Usage: run_gate.sh NETLIST.v OUTPREFIX [exp]
W=$(cygpath -m "$(cd "$(dirname "$0")" && pwd)")
export PATH=/c/Users/ashvi/oss-cad-suite/bin:/c/Users/ashvi/oss-cad-suite/lib:$PATH
N=$(cygpath -m "$1"); O=$(cygpath -m "$2"); E=${3:-$W/prog/trap.exp}
iverilog -g2012 -o $O.vvp -s tb $W/tb.v $N || exit 1
vvp -n $O.vvp +hex=$W/prog/trap.hex +exp=$E +out=$O.trace
