"""Build all test images. Usage: build.py OUTDIR PICORV32_DIR [n_random]

rustc (target riscv32i-unknown-none-elf, LLVM assembler + rust-lld) makes the
ELF; `.hex` is for $readmemh, `.exp` is the store sequence the ISS predicts.
Groups: rv32ui/ (official), dir/ (directed), alias/ (need --mem-alias),
trap/, prog/ (compiled), rnd/ and rnda/ (random; rnda needs --mem-alias).
"""
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

here = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, here)
import cpp
import gen
import iss

LD = """SECTIONS { . = 0; .text : { *(.text.start) *(.text .text.*) }
 .data : { . = ALIGN(16); *(.rodata .rodata.*) *(.data .data.*) *(.sdata .sdata.*) }
 .bss : { *(.bss .bss.* .sbss .sbss.*) }
 /DISCARD/ : { *(.eh_frame) *(.eh_frame_hdr) *(.riscv.attributes) } } ENTRY(_start)
"""
WORDS = 16384


def rustc(src, out, ld, *extra):
    cmd = ["rustc", "--edition", "2021", "--target", "riscv32i-unknown-none-elf", "-C", "panic=abort",
           "-C", "link-arg=-T" + ld, "-C", "link-arg=--no-relax", "-C", "link-arg=--nmagic", "-o", out, src, *extra]
    p = subprocess.run(cmd, capture_output=True, text=True)
    if p.returncode:
        raise SystemExit("%s\n%s" % (src, p.stderr[:3000]))


def asm(text, stem, ld):
    open(stem + ".s", "w", newline="\n").write(text)
    rs = stem + ".rs"
    open(rs, "w").write(
        '#![no_std]\n#![no_main]\ncore::arch::global_asm!(include_str!("%s.s"), options(raw));\n'
        "#[panic_handler]\nfn p(_: &core::panic::PanicInfo) -> ! { loop {} }\n" % os.path.basename(stem))
    rustc(rs, stem + ".elf", ld)


def finish(stem, alias):
    img = iss.load_elf(stem + ".elf")
    words = {}
    for a, b in img.items():
        words[a >> 2] = words.get(a >> 2, 0) | b << (8 * (a & 3))
    with open(stem + ".hex", "w") as f:
        last = None
        for w in sorted(words):
            if last is None or w != last + 1:
                f.write("@%x\n" % w)
            f.write("%08x\n" % words[w])
            last = w
    m = iss.Iss(img, WORDS, alias)
    res = m.run()
    with open(stem + ".exp", "w") as f:
        for s in m.stores:
            f.write("%08x %08x %x\n" % s)
    return res, m.n, m.counts


def main():
    out, pico = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
    nrnd = int(sys.argv[3]) if len(sys.argv) > 3 else 20
    os.makedirs(out, exist_ok=True)
    ld = os.path.join(out, "link.ld")
    open(ld, "w").write(LD)
    jobs = []

    def add(group, name, fn):
        d = os.path.join(out, group)
        os.makedirs(d, exist_ok=True)
        jobs.append((group, name, os.path.join(d, name), fn))

    tests = os.path.join(pico, "tests")
    skip = {"mul", "mulh", "mulhsu", "mulhu", "div", "divu", "rem", "remu"}  # no M extension
    for f in sorted(os.listdir(tests)):
        n = f[:-2]
        if f.endswith(".S") and n not in skip:
            add("rv32ui", n, lambda s, f=f: asm(cpp.Cpp([here]).run(os.path.join(tests, f)), s, ld))
    for n, t in gen.directed().items():
        add("alias" if n.startswith("a_") else "dir", n, lambda s, t=t: asm(t, s, ld))
    for n, t in gen.traps().items():
        add("trap", n, lambda s, t=t: asm(t, s, ld))
    for n, t in gen.quirks().items():
        add("quirk", n, lambda s, t=t: asm(t, s, ld))
    for n in ("sort", "crc", "fib", "muldiv", "sieve", "sha"):
        add("prog", "p_" + n, lambda s, n=n: rustc(
            os.path.join(here, "progs.rs"), s + ".elf", ld, "--cfg", n, "-C", "opt-level=s"))
    for k in range(nrnd):
        add("rnd", "r%03d" % k, lambda s, k=k: asm(gen.rnd(k, 150, False), s, ld))
        add("rnda", "ra%03d" % k, lambda s, k=k: asm(gen.rnd(1000 + k, 150, True), s, ld))

    def one(j):
        group, name, stem, fn = j
        fn(stem)
        return (group, name) + finish(stem, group in ("alias", "rnda"))

    bad, counts = 0, {}
    with ThreadPoolExecutor(4) as ex:
        for group, name, res, n, c in ex.map(one, jobs):
            want = "armed trap" if group == "trap" and name.startswith("t_") else "pass"
            if not res.startswith(want):
                bad += 1
                print("ISS: %s/%s -> %s" % (group, name, res))
            for k, v in c.items():
                counts.setdefault(k, {}).setdefault(group, 0)
                counts[k][group] += v
    print("%d images, %d with an unexpected ISS result" % (len(jobs), bad))
    for k in sorted(counts):
        print("  %-11s %s" % (k, " ".join("%s=%d" % x for x in sorted(counts[k].items()))))


main()
