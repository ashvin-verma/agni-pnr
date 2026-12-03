"""Writes the ROM contents of the ROM examples (deterministic)."""
import random

random.seed(7)
with open("romseq.hex", "w") as f:
    f.write("\n".join("%04x" % random.getrandbits(16) for _ in range(32)) + "\n")
# mac: 64 words of 4 signed int8 weights
with open("mac.hex", "w") as f:
    f.write("\n".join("%08x" % random.getrandbits(32) for _ in range(64)) + "\n")
# rom2 (two ROMs in one design): 32 x 16 and 16 x 8
with open("rom2a.hex", "w") as f:
    f.write("\n".join("%04x" % random.getrandbits(16) for _ in range(32)) + "\n")
with open("rom2b.hex", "w") as f:
    f.write("\n".join("%02x" % random.getrandbits(8) for _ in range(16)) + "\n")
