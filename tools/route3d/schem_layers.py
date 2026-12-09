"""Per-y-level composition of a Sponge v2 .schem (analysis only)."""
import gzip, struct, sys
import numpy as np


def read_nbt(buf):
    pos = 0

    def u8():
        nonlocal pos
        v = buf[pos]
        pos += 1
        return v

    def i16():
        nonlocal pos
        v = struct.unpack_from('>h', buf, pos)[0]
        pos += 2
        return v

    def i32():
        nonlocal pos
        v = struct.unpack_from('>i', buf, pos)[0]
        pos += 4
        return v

    def i64():
        nonlocal pos
        v = struct.unpack_from('>q', buf, pos)[0]
        pos += 8
        return v

    def s():
        nonlocal pos
        n = struct.unpack_from('>H', buf, pos)[0]
        pos += 2
        v = buf[pos:pos + n].decode('utf-8', 'replace')
        pos += n
        return v

    def payload(t):
        nonlocal pos
        if t == 1:
            return u8()
        if t == 2:
            return i16()
        if t == 3:
            return i32()
        if t == 4:
            return i64()
        if t == 5:
            pos += 4
            return None
        if t == 6:
            pos += 8
            return None
        if t == 7:
            n = i32()
            v = np.frombuffer(buf, dtype=np.uint8, count=n, offset=pos)
            pos += n
            return v
        if t == 8:
            return s()
        if t == 9:
            et = u8()
            n = i32()
            return [payload(et) for _ in range(n)]
        if t == 10:
            d = {}
            while True:
                tt = u8()
                if tt == 0:
                    break
                name = s()
                d[name] = payload(tt)
            return d
        if t == 11:
            n = i32()
            pos += 4 * n
            return None
        if t == 12:
            n = i32()
            pos += 8 * n
            return None
        raise ValueError(t)

    t = u8()
    s()
    return payload(t)


def decode_varints(a):
    cont = a >= 128
    if not cont.any():
        return a.astype(np.int32)
    starts = np.ones(len(a), dtype=bool)
    starts[1:] = ~cont[:-1]
    idx = np.nonzero(starts)[0]
    lo = (a[idx] & 0x7f).astype(np.int32)
    two = cont[idx]
    hi = np.zeros(len(idx), dtype=np.int32)
    hi[two] = a[idx[two] + 1].astype(np.int32) << 7
    return lo | hi


def classify(name):
    n = name.split('[')[0].replace('minecraft:', '')
    if n == 'air':
        return 'air'
    if n == 'redstone_wire':
        return 'wire'
    if n == 'repeater':
        return 'rep'
    if n == 'comparator':
        return 'cmp'
    if 'torch' in n:
        return 'torch'
    if n == 'lever':
        return 'lever'
    return 's:' + n


def main(path):
    root = read_nbt(gzip.open(path, 'rb').read())
    if 'Schematic' in root:
        root = root['Schematic']
    W, H, L = root['Width'], root['Height'], root['Length']
    pal = root['Palette']
    data = decode_varints(root['BlockData'])
    assert len(data) == W * H * L, (len(data), W, H, L)
    grid = data.reshape(H, L, W)
    kinds = {}
    for name, i in pal.items():
        kinds.setdefault(classify(name), []).append(i)
    print(f"{path}\n  W(x)={W} H(y)={H} L(z)={L}  footprint={W*L:,}  volume={W*H*L:,}  palette={len(pal)}")
    cls = sorted(kinds)
    lut = np.zeros(max(pal.values()) + 1, dtype=np.int8)
    for ci, c in enumerate(cls):
        for i in kinds[c]:
            lut[i] = ci
    g = lut[grid]
    tot = {c: 0 for c in cls}
    shown = [c for c in cls if c != 'air']
    print("  y   " + " ".join(f"{c[:12]:>12}" for c in shown) + "   wire+rep fill%")
    for y in range(H):
        cnt = np.bincount(g[y].ravel(), minlength=len(cls))
        for ci, c in enumerate(cls):
            tot[c] += int(cnt[ci])
        w = sum(int(cnt[ci]) for ci, c in enumerate(cls) if c in ('wire', 'rep'))
        print(f"  {y:3d} " + " ".join(f"{int(cnt[cls.index(c)]):>12,}" for c in shown) + f"   {100*w/(W*L):6.2f}")
    nonair = sum(v for c, v in tot.items() if c != 'air')
    print("  total " + ", ".join(f"{c}={v:,}" for c, v in tot.items() if c != 'air'))
    print(f"  non-air blocks={nonair:,}  ({100*nonair/(W*H*L):.2f}% of volume)")
    wire_ci = [ci for ci, c in enumerate(cls) if c in ('wire', 'rep')]
    iswire = np.isin(g, wire_ci)
    percol = iswire.sum(axis=0)
    print(f"  columns with >=1 wire/rep: {100*(percol>0).mean():.1f}%  mean wires/column={percol.mean():.3f}  max={percol.max()}")
    hist = np.bincount(percol.ravel())
    print("  wires-per-column histogram:", {i: int(v) for i, v in enumerate(hist)})
    T = 16
    Lc, Wc = (L // T) * T, (W // T) * T
    for y in range(H):
        t = iswire[y, :Lc, :Wc].reshape(Lc // T, T, Wc // T, T).sum(axis=(1, 3))
        if t.sum() == 0:
            continue
        print(f"  y={y:2d} tile({T}x{T}) wire cells: mean={t.mean():6.1f} p50={np.percentile(t,50):5.0f} p90={np.percentile(t,90):5.0f} p99={np.percentile(t,99):5.0f} max={t.max():4d}  (pitch-2 capacity 128)")
    allw = iswire[:, :Lc, :Wc].reshape(H, Lc // T, T, Wc // T, T).sum(axis=(0, 2, 4))
    print(f"  all-y tile wire cells: mean={allw.mean():.1f} p50={np.percentile(allw,50):.0f} p90={np.percentile(allw,90):.0f} p99={np.percentile(allw,99):.0f} max={allw.max()}")


if __name__ == '__main__':
    for p in sys.argv[1:]:
        main(p)
