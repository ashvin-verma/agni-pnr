"""Typed NBT read/write (lossless round trip) for editing a world's level.dat / player .dat."""
import gzip, io, struct
END, BYTE, SHORT, INT, LONG, FLOAT, DOUBLE, BYTES, STRING, LIST, COMPOUND, INTS, LONGS = range(13)

def read(data):
    f = io.BytesIO(data)
    rd = lambda fmt: struct.unpack(">" + fmt, f.read(struct.calcsize(">" + fmt)))[0]
    def rstr(): n = rd("H"); return f.read(n).decode("utf-8")
    def payload(t):
        if t == BYTE: return rd("b")
        if t == SHORT: return rd("h")
        if t == INT: return rd("i")
        if t == LONG: return rd("q")
        if t == FLOAT: return rd("f")
        if t == DOUBLE: return rd("d")
        if t == BYTES: return f.read(rd("i"))
        if t == STRING: return rstr()
        if t == LIST:
            et, n = rd("b"), rd("i"); return (et, [payload(et) for _ in range(n)])
        if t == COMPOUND:
            out = {}
            while True:
                tt = rd("b")
                if tt == END: return out
                k = rstr(); out[k] = (tt, payload(tt))
        if t == INTS: return [rd("i") for _ in range(rd("i"))]
        if t == LONGS: return [rd("q") for _ in range(rd("i"))]
        raise ValueError(t)
    assert rd("b") == COMPOUND
    name = rstr()
    return name, payload(COMPOUND)

def write(name, root):
    b = io.BytesIO()
    put = lambda fmt, *v: b.write(struct.pack(">" + fmt, *v))
    def s(x): e = x.encode("utf-8"); put("H", len(e)); b.write(e)
    def tag(t, v):
        if t == BYTE: put("b", v)
        elif t == SHORT: put("h", v)
        elif t == INT: put("i", v)
        elif t == LONG: put("q", v)
        elif t == FLOAT: put("f", v)
        elif t == DOUBLE: put("d", v)
        elif t == BYTES: put("i", len(v)); b.write(v)
        elif t == STRING: s(v)
        elif t == LIST:
            et, items = v; put("b", et if items else END); put("i", len(items))
            for it in items: tag(et, it)
        elif t == COMPOUND:
            for k, (tt, vv) in v.items(): put("b", tt); s(k); tag(tt, vv)
            put("b", END)
        elif t == INTS: put("i", len(v)); [put("i", x) for x in v]
        elif t == LONGS: put("i", len(v)); [put("q", x) for x in v]
        else: raise ValueError(t)
    put("b", COMPOUND); s(name); tag(COMPOUND, root)
    return b.getvalue()

def load(path):
    raw = gzip.decompress(open(path, "rb").read())
    name, root = read(raw)
    assert write(name, root) == raw, f"{path}: round trip differs"
    return name, root

def save(path, name, root):
    with gzip.open(path, "wb") as f: f.write(write(name, root))
