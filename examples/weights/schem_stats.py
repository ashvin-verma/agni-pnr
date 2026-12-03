"""Block counts of a Sponge v2 .schem: size, non-air blocks, and a breakdown by block
kind (repeater, comparator, torch, wire, solid). Usage: schem_stats.py FILE.schem"""
import gzip, struct, sys
from collections import Counter

def nbt(buf, i, tag):
    if tag == 1: return buf[i], i + 1
    if tag == 2: return struct.unpack_from(">h", buf, i)[0], i + 2
    if tag == 3: return struct.unpack_from(">i", buf, i)[0], i + 4
    if tag == 4: return struct.unpack_from(">q", buf, i)[0], i + 8
    if tag == 5: return None, i + 4
    if tag == 6: return None, i + 8
    if tag == 7:
        n = struct.unpack_from(">i", buf, i)[0]; i += 4
        return buf[i:i + n], i + n
    if tag == 8:
        n = struct.unpack_from(">H", buf, i)[0]; i += 2
        return buf[i:i + n].decode(), i + n
    if tag == 9:
        t = buf[i]; n = struct.unpack_from(">i", buf, i + 1)[0]; i += 5
        out = []
        for _ in range(n):
            v, i = nbt(buf, i, t); out.append(v)
        return out, i
    if tag == 10:
        d = {}
        while True:
            t = buf[i]; i += 1
            if t == 0: return d, i
            n = struct.unpack_from(">H", buf, i)[0]; name = buf[i + 2:i + 2 + n].decode(); i += 2 + n
            d[name], i = nbt(buf, i, t)
    if tag == 11:
        n = struct.unpack_from(">i", buf, i)[0]; i += 4
        return None, i + 4 * n
    if tag == 12:
        n = struct.unpack_from(">i", buf, i)[0]; i += 4
        return None, i + 8 * n
    raise ValueError(tag)

buf = gzip.open(sys.argv[1]).read()
root, _ = nbt(buf, 3 + struct.unpack_from(">H", buf, 1)[0], 10)
root = root.get("Schematic", root)
if "Blocks" in root:  # v3
    root = {**root, "Palette": root["Blocks"]["Palette"], "BlockData": root["Blocks"]["Data"]}
W, H, L = root["Width"] & 0xFFFF, root["Height"] & 0xFFFF, root["Length"] & 0xFFFF
pal = {v: k for k, v in root["Palette"].items()}
data = root["BlockData"]
cnt, i = Counter(), 0
while i < len(data):
    v, s = 0, 0
    while True:
        b = data[i]; i += 1
        v |= (b & 0x7F) << s; s += 7
        if not b & 0x80: break
    cnt[v] += 1
kinds = Counter()
for idx, n in cnt.items():
    name = pal[idx].split("[")[0].replace("minecraft:", "")
    k = ("air" if name == "air" else "repeater" if "repeater" in name else "comparator" if "comparator" in name
         else "torch" if "torch" in name else "wire" if name == "redstone_wire" else "lever" if name == "lever" else "solid")
    kinds[k] += n
nonair = sum(n for k, n in kinds.items() if k != "air")
print("size %dx%dx%d (x*y*z), volume %d, non-air %d: %s" % (W, H, L, W * H * L, nonair,
      ", ".join("%s %d" % (k, n) for k, n in sorted(kinds.items()) if k != "air")))
