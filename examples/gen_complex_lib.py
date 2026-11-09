#!/usr/bin/env python3
"""Generate a Liberty file for area-aware abc mapping to the agni cell set.
area = (w+halo) * (d+halo), footprints from src/celllib/mod.rs.
Usage: gen_agni_lib.py [halo] > agni_cells.lib

Adding a cell (one line):
  1. Add a row to CELLS below: name -> (width, depth, liberty_function, input_pins).
     Output pin is always Y; function uses Liberty syntax (! & | ^ and parens).
     Footprint must match the celllib definition in src/celllib/.
  2. Add a matching wrapper line to examples/agni_map.v that instantiates the
     `$_NAME_` cell type the Rust netlist parser registers (so mapped output
     loads unchanged in agni-pnr and in iverilog via yosys write_verilog).
  3. Regenerate: python3 examples/gen_agni_lib.py > examples/agni_cells.lib
Sequential cells (DFF variants) need an ff() group and go in the DFF section
at the bottom (dfflibmap maps them; abc skips sequential cells)."""
import sys

# halo = per-cell routing overhead; fewer cells/nets beat raw footprint area
halo = int(sys.argv[1]) if len(sys.argv) > 1 else 40
CELLS = {  # name: (w, d, function, inputs)
    "NOT": (1, 4, "!A", "A"),
    "BUF": (50, 50, "A", "A"),  # abc needs a buffer to exist; huge area so it is never picked
    "NAND": (3, 4, "!(A&B)", "AB"),
    "OR": (3, 4, "(A|B)", "AB"),
    "AND": (3, 7, "(A&B)", "AB"),
    "NOR": (3, 7, "!(A|B)", "AB"),
    "XOR": (7, 18, "(A^B)", "AB"),
    "MUX": (9, 14, "((A&!S)|(B&S))", "ABS"),
    # complex cells (src/celllib/complex.rs)
    "XNOR": (7, 15, "!(A^B)", "AB"),
    "ANDNOT": (3, 8, "(A&!B)", "AB"),
    "ORNOT": (3, 5, "(A|!B)", "AB"),
    "AOI3": (6, 10, "!((A&B)|C)", "ABC"),
    "OAI3": (5, 9, "!((A|B)&C)", "ABC"),
    "AOI4": (7, 10, "!((A&B)|(C&D))", "ABCD"),
    "OAI4": (7, 9, "!((A|B)&(C|D))", "ABCD"),
    "NAND3": (5, 5, "!(A&B&C)", "ABC"),
    "NAND4": (7, 5, "!(A&B&C&D)", "ABCD"),
    "AND3": (5, 8, "(A&B&C)", "ABC"),
    "AND4": (7, 8, "(A&B&C&D)", "ABCD"),
    "OR3": (5, 5, "(A|B|C)", "ABC"),
    "OR4": (7, 5, "(A|B|C|D)", "ABCD"),
    "NOR3": (5, 8, "!(A|B|C)", "ABC"),
    "NOR4": (7, 8, "!(A|B|C|D)", "ABCD"),
}
DFF = (6, 7)
o = [
    "library(agni_cells) {",
    "  delay_model : table_lookup;",
    '  lu_table_template(scalar) { variable_1 : input_net_transition; index_1("0.1"); }',
    '  time_unit : "1ns";',
    "  capacitive_load_unit(1,pf);",
    '  voltage_unit : "1V";',
    '  current_unit : "1mA";',
    '  pulling_resistance_unit : "1kohm";',
    '  leakage_power_unit : "1nW";',
    "  default_cell_leakage_power : 0;",
]
for n, (w, d, f, ins) in CELLS.items():
    o.append(f"  cell(AGNI_{n}) {{ area : {(w + halo) * (d + halo)};")
    for p in ins:
        o.append(f"    pin({p}) {{ direction : input; capacitance : 1; }}")
    o.append(f'    pin(Y) {{ direction : output; function : "{f}";')
    for p in ins:
        o.append(
            f'      timing() {{ related_pin : "{p}"; '
            'cell_rise(scalar) { values("1.0"); } cell_fall(scalar) { values("1.0"); } '
            'rise_transition(scalar) { values("0.1"); } fall_transition(scalar) { values("0.1"); } }'
        )
    o.append("    }")
    o.append("  }")
w, d = DFF
o += [
    f"  cell(AGNI_DFF) {{ area : {(w + halo) * (d + halo)};",
    '    ff(IQ,IQN) { clocked_on : "C"; next_state : "D"; }',
    "    pin(C) { direction : input; clock : true; capacitance : 1; }",
    "    pin(D) { direction : input; capacitance : 1; }",
    '    pin(Q) { direction : output; function : "IQ"; }',
    "  }",
    "}",
]
print("\n".join(o))
