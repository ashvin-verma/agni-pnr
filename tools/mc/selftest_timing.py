"""Fill a self-test manifest with the sign-off's clock numbers.

    python tools/mc/selftest_timing.py --exe agni-pnr --in designs.json --out manifest.json --run-dir RUNS

For every design of `designs.json` this runs the clocked sign-off of the same route,

    agni-pnr sim-mc-clocked --config CONFIG -n NETLIST -t TV --sta [--anneal]

and takes `period`, `high`, `in_lead` (and `raw`, the STA period before the margin) from its
`clock:` line. The vectors must all pass there, and the settled schematic that run simulated must be
block for block the design's `schem` (the file the pack is made from): the numbers are then the
sign-off of exactly the build that stands in the world. A different binary or other flags route
differently; the comparison catches that.

`designs.json`: {"designs": [{"name", "schem", "tv", "config", "netlist", "anneal": bool}], "sites": {...}}.
Run it from the repository root (the configs name files relative to it).
"""
import argparse
import json
import os
import re
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import schem2pack as sp  # noqa: E402


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--exe", required=True)
    ap.add_argument("--in", dest="inp", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--run-dir", required=True, help="run directories and logs go here, one folder per design")
    a = ap.parse_args()
    man = json.load(open(a.inp))
    out = {"designs": [], "sites": man.get("sites", {})}
    ok = True
    for e in man["designs"]:
        name = e["name"]
        run = os.path.join(a.run_dir, name)
        os.makedirs(run, exist_ok=True)
        cmd = [a.exe, "sim-mc-clocked", "--config", e["config"], "-n", e["netlist"], "-t", e["tv"], "--sta", "--run-dir", run]
        if e.get("anneal"):
            cmd.append("--anneal")
        r = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
        log = r.stdout + r.stderr
        open(os.path.join(run, "signoff.log"), "w", encoding="utf-8").write(" ".join(cmd) + "\n" + log)
        m = re.search(r"clock: period=(\d+) rt high=(\d+) rt in_lead=(\d+) rt", log)
        raw = re.search(r"raw period (\d+) rt", log)
        c2o = re.search(r"STA: .*clk2out=(\d+)", log)
        passed = re.search(r"(\d+)/(\d+) passed", log)
        top = re.search(r'design\.top="([^"]+)"', log)
        if r.returncode != 0 or not (m and raw and passed and top):
            print(f"{name}: sign-off failed (exit {r.returncode}); see {run}/signoff.log", file=sys.stderr)
            ok = False
            continue
        # the settled file that run simulated (clocked_cmds::prepare_mc)
        top_name = re.sub(r"[^A-Za-z0-9]", "_", top.group(1))
        sim = os.path.join(tempfile.gettempdir(), f"{top_name}_maze_clocked.vanilla.schem")
        same = sp.read_schem(sim) == sp.read_schem(e["schem"])
        metrics = json.load(open(os.path.join(run, "metrics.json")))
        entry = dict(e)
        entry.update(period=int(m.group(1)), high=int(m.group(2)), in_lead=int(m.group(3)), raw=int(raw.group(1)),
                     clk2out=int(c2o.group(1)) if c2o else None,
                     signoff={"exe": a.exe, "git_rev": metrics.get("git_rev"), "route_hash": metrics.get("qor", {}).get("route_hash"),
                              "passed": passed.group(0), "schem_identical": same, "log": os.path.join(run, "signoff.log").replace("\\", "/")})
        out["designs"].append(entry)
        all_pass = passed.group(1) == passed.group(2)
        print(f"{name}: period {m.group(1)} rt, high {m.group(2)}, in_lead {m.group(3)}, raw {raw.group(1)}; {passed.group(0)}; "
              f"schematic {'identical to' if same else 'DIFFERS from'} {e['schem']}")
        if not same or not all_pass:
            ok = False
    json.dump(out, open(a.out, "w"), indent=1)
    if not ok:
        sys.exit("selftest_timing: not every design is signed off on the schematic of the pack")


if __name__ == "__main__":
    main()
