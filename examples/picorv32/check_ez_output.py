#!/usr/bin/env python3
"""Pass/fail checker for picorv32 testbench_ez output.

The embedded program increments mem[0x3fc] once per loop iteration.
PASS iff the sim log contains >= 3 writes to 0x3fc whose values
increment by exactly 1 each time.
"""
import re
import sys

WRITE_RE = re.compile(r"write\s+0x000003fc:\s+0x([0-9a-f]{8})")


def main() -> int:
    text = sys.stdin.read()
    values = [int(m, 16) for m in WRITE_RE.findall(text)]

    if len(values) < 3:
        print(f"CHECK FAIL: only {len(values)} writes to 0x3fc (need >= 3)")
        return 1

    for prev, cur in zip(values, values[1:]):
        if cur != prev + 1:
            print(f"CHECK FAIL: non-incrementing write sequence: {prev:#x} -> {cur:#x}")
            return 1

    print(f"CHECK PASS: {len(values)} incrementing writes to 0x3fc "
          f"({values[0]:#x} .. {values[-1]:#x})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
