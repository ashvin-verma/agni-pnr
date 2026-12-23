"""Images of the tape examples: ternary weights of 2 bits (00 = 0, 01 = +1,
11 = -1, about 40% zero) from a fixed xorshift, so the files are reproducible.
  tapesum.hex  96 words of two 4-bit lanes (lane 0 in the low digit)
  tape32.hex   3,584 words of one 32-bit lane"""
import sys


def weights(seed):
    x = seed
    while True:
        x ^= (x << 13) & 0xFFFFFFFF
        x ^= x >> 17
        x ^= (x << 5) & 0xFFFFFFFF
        r = x % 10
        yield 0 if r < 4 else (1 if r < 7 else 3)


def word(w, n):
    return sum(next(w) << (2 * i) for i in range(n))


design = sys.argv[1] if len(sys.argv) > 1 else "tapesum"
w = weights(0x9E3779B9)
with open(design + ".hex", "w", newline="\n") as f:
    if design == "tapesum":
        for _ in range(96):
            lanes = [word(w, 2) for _ in range(2)]
            f.write("%x%x\n" % (lanes[1], lanes[0]))
    else:
        for _ in range(3584):
            f.write("%08x\n" % word(w, 16))
