"""tapesum.hex: 96 words of two 4-bit lanes (lane 0 in the low digit). Each
lane holds two ternary weights of 2 bits (00 = 0, 01 = +1, 11 = -1, about
40% zero), from a fixed xorshift so the file is reproducible."""
x = 0x9E3779B9
def rnd():
    global x
    x ^= (x << 13) & 0xFFFFFFFF
    x ^= x >> 17
    x ^= (x << 5) & 0xFFFFFFFF
    return x
def weight():
    r = rnd() % 10
    return 0 if r < 4 else (1 if r < 7 else 3)
with open("tapesum.hex", "w", newline="\n") as f:
    for k in range(96):
        lanes = [weight() | weight() << 2 for _ in range(2)]
        f.write("%x%x\n" % (lanes[1], lanes[0]))
