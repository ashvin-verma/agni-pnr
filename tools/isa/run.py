"""Run image groups on RTL (iverilog) and on the gate-level netlist, compare
store sequences with the ISS and RTL/gate traces cycle by cycle.
Usage: run.py EXE IMGDIR PICORV32_DIR NETLIST OUTDIR [waits] [groups]"""
import glob
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

here = os.path.dirname(os.path.abspath(__file__))
exe, img, pico, net, out = [os.path.abspath(x) for x in sys.argv[1:6]]
waits = sys.argv[6] if len(sys.argv) > 6 else "0"
groups = sys.argv[7].split(",") if len(sys.argv) > 7 else ["rv32ui", "dir", "alias", "trap", "prog", "rnd", "rnda"]
os.makedirs(out, exist_ok=True)
vvp = os.path.join(out, "tb.vvp")
subprocess.check_call(["iverilog", "-g2012", "-o", vvp, "-s", "tb", os.path.join(here, "tb.v"),
                       os.path.join(pico, "picorv32.v")])
wa = ["+wait=" + waits]
if waits.startswith("rand"):
    _, m, s = waits.split(":")
    wa = ["+randmax=" + m, "+seed=" + s]
bad = 0
for g in groups:
    alias = g in ("alias", "rnda")
    hexs = sorted(glob.glob(os.path.join(img, g, "*.hex")))
    rd, gd = os.path.join(out, "rtl", g), os.path.join(out, "gate", g)
    os.makedirs(rd, exist_ok=True)

    def rtl(h):
        t = os.path.join(rd, os.path.basename(h)[:-4] + ".trace")
        subprocess.run(["vvp", vvp, "+hex=" + h, "+out=" + t] + wa + (["+alias"] if alias else []),
                       capture_output=True)
        return t

    with ThreadPoolExecutor(3) as ex:
        rt = list(ex.map(rtl, hexs))
    rtl_ok = {}
    if g == "quirk":  # the RTL leaves the ISA text here: it is the reference
        for h, t in zip(hexs, rt):
            st = [l.split()[2:] for l in open(t) if " W " in l]
            iss_exp = [l.split() for l in open(h[:-4] + ".iss")] if os.path.exists(h[:-4] + ".iss") else None
            if iss_exp is None:
                os.replace(h[:-4] + ".exp", h[:-4] + ".iss")
                iss_exp = [l.split() for l in open(h[:-4] + ".iss")]
            open(h[:-4] + ".exp", "w").write("".join(" ".join(x) + "\n" for x in st))
            print("  quirk %s: rtl %s | isa %s" % (os.path.basename(h), st, iss_exp))
    for h, t in zip(hexs, rt):
        L = open(t).read().split("\n")
        stores = [l.split()[2:] for l in L if " W " in l]
        exp = [l.split() for l in open(h[:-4] + ".exp")]
        why = None
        if not L[-2].endswith(" Pass"):
            why = L[-2]
        elif stores != exp:
            k = next((i for i in range(min(len(exp), len(stores))) if exp[i] != stores[i]), min(len(exp), len(stores)))
            why = "store %d: rtl %s iss %s" % (k, stores[k:k + 1], exp[k:k + 1])
        rtl_ok[h] = why
    cmd = [exe, "sim-cpu", "-n", net, "--ideal", "--wait-states", waits, "--trace-dir", gd,
           "--toggle-out", os.path.join(out, "toggle_%s.txt" % g),
           "--program", ",".join(hexs)] + (["--mem-alias"] if alias else [])
    if os.path.exists(os.path.join(out, "toggle_%s.txt" % g)):
        os.remove(os.path.join(out, "toggle_%s.txt" % g))
    p = subprocess.run(cmd, capture_output=True, text=True, errors="replace")
    open(os.path.join(out, "gate_%s.log" % g), "w").write(p.stdout + p.stderr)
    ver = {l.split()[1]: l for l in p.stdout.split("\n") if l.startswith("program ")}
    nr = ng = nt = 0
    cyc = 0
    for h in hexs:
        n = os.path.basename(h)[:-4]
        gl = ver.get(n, "no result")
        gok = " Pass after" in gl
        a = open(os.path.join(rd, n + ".trace")).read()
        gp = os.path.join(gd, n + ".trace")
        b = open(gp).read() if os.path.exists(gp) else ""
        same = a.split("\n") == b.split("\n")
        nr += rtl_ok[h] is None
        ng += gok
        nt += same
        cyc += int(a.split("\n")[-2].split()[0])
        if rtl_ok[h] or not gok or not same:
            bad += 1
            d = next((i for i, (x, y) in enumerate(zip(a.split("\n"), b.split("\n"))) if x != y), None)
            print("  %s/%s: rtl %s | gate %s | trace %s" % (
                g, n, rtl_ok[h] or "ok", "ok" if gok else gl.strip(),
                "same" if same else "differs at line %s" % d))
    print("%-7s %3d images, %7d cycles: rtl %d, gate %d, traces equal %d" % (g, len(hexs), cyc, nr, ng, nt))
    for l in p.stdout.split("\n"):
        if l.startswith("toggle"):
            print("        " + l)
sys.exit(bad > 0)
