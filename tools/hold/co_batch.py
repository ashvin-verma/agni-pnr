"""Clock-only route of every saved routed placement, one after the other, with the wall time and the
peak working set of each (the whole process tree). One heavy.sh job: python tools/hold/co_batch.py BIN OUT [extra --set ...]"""
import json, os, subprocess, sys, time
import ctypes
from ctypes import wintypes

k32 = ctypes.WinDLL("kernel32", use_last_error=True)
k32.CreateJobObjectW.restype = wintypes.HANDLE
k32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
k32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
k32.QueryInformationJobObject.argtypes = [wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD, ctypes.c_void_p]
k32.CloseHandle.argtypes = [wintypes.HANDLE]


class BASIC(ctypes.Structure):
    _fields_ = [("PerProcessUserTimeLimit", ctypes.c_int64), ("PerJobUserTimeLimit", ctypes.c_int64),
                ("LimitFlags", wintypes.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", wintypes.DWORD),
                ("Affinity", ctypes.c_size_t), ("PriorityClass", wintypes.DWORD), ("SchedulingClass", wintypes.DWORD)]


class IOC(ctypes.Structure):
    _fields_ = [(n, ctypes.c_uint64) for n in ("r", "w", "o", "rt", "wt", "ot")]


class EXT(ctypes.Structure):
    _fields_ = [("Basic", BASIC), ("IoInfo", IOC), ("ProcessMemoryLimit", ctypes.c_size_t),
                ("JobMemoryLimit", ctypes.c_size_t), ("PeakProcessMemoryUsed", ctypes.c_size_t),
                ("PeakJobMemoryUsed", ctypes.c_size_t)]


def job_peak(job):
    """(peak commit of one process, peak commit of the whole job), bytes"""
    e = EXT()
    if not k32.QueryInformationJobObject(job, 9, ctypes.byref(e), ctypes.sizeof(e), None):
        return 0, 0
    return e.PeakProcessMemoryUsed, e.PeakJobMemoryUsed

BIN, OUT = os.path.abspath(sys.argv[1]), sys.argv[2]
assert os.path.isfile(BIN), BIN
EXTRA = sys.argv[3:]
OLD = os.environ.get("RUNS", "tmp/r")   # the routed runs: RUNS/<group>/<design>_s<seed>/{positions.json,metrics.json,flow.log}
DES = ["serv", "picorv32_macro", "pico_soc_rf", "sha256", "pico_tdma8n_rf"]
only = os.environ.get("ONLY")
os.makedirs(OUT, exist_ok=True)
log = open(f"{OUT}/batch.tsv", "a")
for g in ("before", "after", "k8", "r2"):
    for d in DES:
        for s in (1, 2, 3):
            src = f"{OLD}/{g}/{d}_s{s}"
            rd = f"{OUT}/{g}_{d}_s{s}"
            if not os.path.exists(src + "/positions.json") or os.path.exists(rd + "/hold.json"):
                continue
            if only and not any(o in f"{g}_{d}_s{s}" for o in only.split(",")):
                continue
            os.makedirs(rd, exist_ok=True)
            if os.environ.get('DRY'):
                print(subprocess.run([BIN, 'config'], capture_output=True, text=True).returncode, rd)
                continue
            cmd = [BIN, "flow", "--config", f"farm/designs/{d}.yaml", "--set", f"place.init={src}/positions.json",
                   "--set", "test.kind=none", "--set", f"diag.hold_dump={rd}/hold.json", *EXTRA, "--run-dir", rd]
            t0 = time.time()
            job = k32.CreateJobObjectW(None, None)
            with open(rd + "/flow.log", "w") as f:
                p = subprocess.Popen(cmd, stdout=f, stderr=subprocess.STDOUT)
                k32.AssignProcessToJobObject(job, int(p._handle))
                p.wait()
            one, tree = job_peak(job)
            k32.CloseHandle(job)
            dt = time.time() - t0
            for root, _, files in os.walk(rd):
                for fn in files:
                    if fn.endswith((".schem", ".nbt", ".bin")):
                        os.remove(os.path.join(root, fn))
            line = f"{g}\t{d}\t{s}\t{p.returncode}\t{dt:.1f}\t{one / 2**20:.0f}\t{tree / 2**20:.0f}"
            print(line, flush=True)
            log.write(line + "\n"); log.flush()
