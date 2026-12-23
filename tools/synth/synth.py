#!/usr/bin/env python3
"""Synthesise a reference design with a named recipe (docs/synth_depth.md).

    python tools/synth/synth.py DESIGN OUT_PREFIX [--recipe area|depth] [--lcu bk|ks|hc|sk]
                                [--hop H] [--abc NAME|"script"] [--dff dff|dffe] [--synth OPTS] [--keep]

DESIGN: picorv32_macro | pico_soc_rf | pico_tdma8n_rf | serv | sha256 (the farm designs; the
front end of each is the one of its example folder: examples/picorv32/synth_macro.ys,
examples/rom/run.sh with RF=1, examples/serv/synth_dffe.ys, examples/sha256/synth_dffe.ys).
Writes OUT_PREFIX.json / .v / .stat / .ys / .log and prints the static depth (tools/synth/depth.py).

Recipes (the mapping step only; everything before it is the design's own script):
  area   `abc -g AND,NAND,OR,NOR,XOR,MUX`: Yosys' default script (dc2 rewrites for area with no
         level control) on Yosys' unit-delay gate library. Today's flow.
  depth  the same gates, mapped by examples/synth/depth.abc on examples/synth/agni.genlib (the
         celllib's delays + a wire hop, padded cell mass as area). The default.
The other options are the experiment axes of the study:
  --lcu   carry lookahead of $alu: bk = Yosys' techmap (Brent-Kung), ks / hc / sk = +/choices
  --hop   rt of wire charged per gate in the genlib (default 2)
  --abc   a script name from ABC below, or a literal abc script (the library is read before it)
  --dff   dffe keeps enable flops ($_DFFE_PP_) on designs that legalise to $_DFF_P_ only
  --one / --split  one abc run for all logic, or one per clock-enable domain (see the code)
  --synth extra options of Yosys' `synth` (e.g. -arith_tree: carry-save trees for add chains)
Needs yosys on PATH (oss-cad-suite: put its `lib` and `bin` on PATH) and, for the picorv32
designs, PICORV32_V=<path>/picorv32.v.
"""
import argparse
import os
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
sys.path.insert(0, HERE)
import depth as depth_mod  # noqa: E402
import genlib as genlib_mod  # noqa: E402

GATES = "AND,NAND,OR,NOR,XOR,MUX"
SERV = "serv_aligner serv_alu serv_bufreg serv_bufreg2 serv_compdec serv_csr serv_ctrl serv_decode serv_immdec " \
       "serv_mem_if serv_rf_if serv_rf_ram serv_rf_ram_if serv_rf_top serv_state serv_top"
SHA = "sha256 sha256_core sha256_k_constants sha256_w_mem"
PICO = "{PICORV32_V}"
DFF, DFFE = "-cell $_DFF_P_ 01", "-cell $_DFF_P_ 01 -cell $_DFFE_PP_ 01"
# cwd (the $readmemh files are found from there), sources, top, flatten, commands before techmap,
# dfflegalize cells, memories kept for the macros, drop $scopeinfo
DESIGNS = {
    "picorv32_macro": ("examples/picorv32", [PICO], "picorv32", False, [], DFF, 1, False),
    "pico_soc_rf": ("examples/rom", ["pico_soc.v", PICO], "pico_soc", True, [], DFF, 2, True),
    "pico_tdma8n_rf": ("examples/rom", ["pico_tdma8n.v", "pico_dma.v", "sa_dma.v", "tsa.v", PICO], "pico_tdma8n",
                       True, [], DFF, 20, True),
    "serv": ("examples/serv", ["../../third_party/serv/%s.v" % s for s in SERV.split()], "serv_rf_top", True,
             ["memory_map"], DFFE, 0, False),
    "sha256": ("examples/sha256", ["../../third_party/sha256_secworks/%s.v" % s for s in SHA.split()], "sha256",
               True, ["techmap -map adff2dffe.v", "memory_map"], DFFE, 0, False),
}
LCU = {"bk": None, "ks": "kogge-stone", "hc": "han-carlson", "sk": "sklansky"}
# Every script starts from Yosys' own preamble (strash, fraig, scorr) and ends in &nf; only the
# technology-independent part in between differs.
PRE = "strash; &get -n; &fraig -x; &put; scorr; "
ABC = {
    # Yosys' default: dc2 has no level control, which turns every carry tree into a ripple chain
    "area": PRE + "dc2; dretime; strash; &get -n; &dch -f; &nf; &put",
    # no rewriting: structural choices and the mapper only
    "keep": PRE + "strash; &get -n; &dch -f; &nf; &put",
    # level-preserving rewriting (resyn2), then choices
    "resyn": PRE + "balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; refactor -z; rewrite -z; "
                   "balance; strash; &get -n; &dch -f; &nf; &put",
    # AIG synthesis with choices (delay relaxation 20%), no SOP balancing
    "synch2": PRE + "&get -n; &st; &synch2; &nf; &put",
    # delay-driven SOP balancing, then choices
    "ifg": PRE + "&get -n; &st; &if -g -K 6; &st; &dch -f; &nf; &put",
    # delay-driven SOP balancing between two rounds of AIG synthesis
    "sopb": PRE + "&get -n; &st; &syn2; &if -g -K 6; &st; &synch2; &nf; &put",
}


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("design", choices=sorted(DESIGNS))
    ap.add_argument("out")
    ap.add_argument("--recipe", choices=["area", "depth"], default="depth")
    ap.add_argument("--lcu", choices=sorted(LCU), default="bk")
    ap.add_argument("--hop", type=float, default=2)
    ap.add_argument("--abc")
    ap.add_argument("--dff", choices=["dff", "dffe"])
    ap.add_argument("--xor", type=int, default=3, help="XOR delay_ticks in the genlib (3 = comparator XOR)")
    ap.add_argument("--mux", type=int, default=4, help="MUX delay_ticks in the genlib (4 = standard MUX)")
    ap.add_argument("--stock-lib", action="store_true", help="map on Yosys' unit-delay library (with --abc)")
    ap.add_argument("--one", action="store_true",
                    help="map all logic in one abc run (flops left out of abc's selection); the depth "
                         "recipe does on designs with enable flops")
    ap.add_argument("--split", action="store_true",
                    help="depth recipe on enable flops: one abc run per clock-enable domain, as the area recipe")
    ap.add_argument("--synth", default="", help="extra options of the `synth` command, e.g. \"-arith_tree\"")
    ap.add_argument("--keep", action="store_true", help="keep the genlib and abc script next to the output")
    a = ap.parse_args()

    cwd, srcs, top, flatten, pre, dff, nmem, noscope = DESIGNS[a.design]
    if a.dff:
        dff = DFFE if a.dff == "dffe" else DFF
    pico = os.environ.get("PICORV32_V", "")
    if any(PICO in s for s in srcs) and not pico:
        sys.exit("set PICORV32_V to picorv32.v")
    srcs = [s.replace(PICO, pico) for s in srcs]
    out = os.path.abspath(a.out).replace("\\", "/")
    os.makedirs(os.path.dirname(out), exist_ok=True)

    if a.recipe == "area" and not a.abc:
        mapcmd = "abc -g %s" % GATES
    elif a.recipe == "depth" and not a.abc and a.hop == 2 and (a.xor, a.mux) == (3, 4):
        # the checked-in recipe: examples/synth/depth.abc on examples/synth/agni.genlib
        syn = os.path.join(ROOT, "examples", "synth").replace("\\", "/")
        open(out + ".abc", "w").write(open(syn + "/depth.abc").read().replace("../synth/agni.genlib", syn + "/agni.genlib"))
        mapcmd = "abc -g %s -script %s.abc" % (GATES, out)
    else:
        script = ABC.get(a.abc or "keep", a.abc)
        lib = ""
        if not a.stock_lib:
            genlib_mod.write(out + ".genlib", a.hop, {"XOR": a.xor, "MUX": a.mux})
            lib = "read_library %s.genlib; " % out
        open(out + ".abc", "w").write(lib + script + "\n")
        mapcmd = "abc -g %s -script %s.abc" % (GATES, out)
    # Yosys' abc pass maps the logic of every (clock, enable) domain in its own abc run, each to its
    # own best delay: 24 runs on SHA-256 and 598 on SERV, which keep enable flops. Without the
    # flops in abc's selection there are no domains and abc sees every path whole. Designs with
    # plain flops only are one domain either way.
    one = a.one or (a.recipe == "depth" and dff == DFFE and not a.split)
    if one:
        mapcmd += " t:$_DFF* %n"
    tm = "techmap" if LCU[a.lcu] is None else "techmap -map +/techmap.v -map +/choices/%s.v" % LCU[a.lcu]
    ys = ["read_verilog " + " ".join(srcs),
          "synth -top %s%s%s -run begin:fine" % (top, " -flatten" if flatten else "", " " + a.synth if a.synth else "")]
    ys += pre + [tm, "opt", "dfflegalize " + dff, mapcmd, "opt_clean"]
    if noscope:
        ys += ["delete t:$scopeinfo", "opt_clean"]
    ys += ["select -assert-count %d t:$mem_v2" % nmem, "tee -q -o %s.stat stat" % out,
           "write_json %s.json" % out, "write_verilog -noattr %s.v" % out]
    open(out + ".ys", "w").write("\n".join(ys) + "\n")
    for attempt in range(3):
        r = subprocess.run([shutil.which("yosys") or "yosys", "-q", "-l", out + ".log", "-s", out + ".ys"],
                           cwd=os.path.join(ROOT, cwd), capture_output=True, text=True)
        # Windows: abc's output file is sometimes still locked when Yosys reads it; run again
        if r.returncode == 0 or "Can't open ABC output file" not in r.stdout + r.stderr:
            break
    if r.returncode:
        sys.exit("yosys failed: %s\n%s" % (out + ".log", (r.stdout + r.stderr)[-2000:]))
    res = depth_mod.analyse(out + ".json", top, hop=2, npaths=3)
    print("%s: %d cells (%d seq), mass %.2fM | levels %d, gates %d rt, gates+2/hop %d rt | ends within 10%% %d"
          % (os.path.basename(out), res["cells"], res["seq"], res["mass"] / 1e6, res["levels"], res["gates"],
             res["gates_hop"], res["ends_90"]))


if __name__ == "__main__":
    sys.setrecursionlimit(100000)
    main()
