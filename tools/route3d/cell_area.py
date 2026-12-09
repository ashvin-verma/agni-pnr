"""Cell-type histogram and raw / padded cell area of a Yosys JSON netlist (analysis only)."""
import json, sys

DIM = {  # (w, d) from src/celllib (default library: cmp XOR, fall flops)
    '$_NOT_': (1, 4), '$_NAND_': (3, 4), '$_AND_': (3, 7), '$_OR_': (3, 4), '$_NOR_': (3, 7),
    '$_XOR_': (7, 7), '$_XNOR_': (7, 7), '$_MUX_': (9, 14), '$_DFF_P_': (6, 7), '$_DFFE_PP_': (9, 10),
}


def main(path, sx=8, sz=8):
    j = json.load(open(path))
    mods = j['modules']
    top = max(mods.values(), key=lambda m: len(m.get('cells', {})))
    hist = {}
    for c in top['cells'].values():
        hist[c['type']] = hist.get(c['type'], 0) + 1
    n = sum(hist.values())
    raw = pad = 0
    maxd = max(DIM[t][1] for t in hist if t in DIM)
    pitch = maxd + sz
    unknown = {}
    for t, k in sorted(hist.items(), key=lambda kv: -kv[1]):
        if t in DIM:
            w, d = DIM[t]
            raw += k * w * d
            pad += k * (w + sx) * pitch
        else:
            unknown[t] = k
    pins = sum(len(c['connections']) for c in top['cells'].values())
    print(path)
    print(f"  cells={n}  pins={pins}  hist={dict(sorted(hist.items(), key=lambda kv: -kv[1]))}")
    print(f"  raw cell area (w*d)={raw:,}  mean {raw/max(1,n-sum(unknown.values())):.1f} blocks2/cell; row pitch={pitch}")
    print(f"  padded mass ((w+{sx})*pitch)={pad:,}  -> die at util 0.8 = {pad/0.8:,.0f}  (side {int((pad/0.8)**0.5)})")
    for s in (2, 3, 4):
        p2 = sum(k * (DIM[t][0] + s) * (DIM[t][1] + s) for t, k in hist.items() if t in DIM)
        print(f"  per-cell padding {s}: sum (w+{s})(d+{s}) = {p2:,}  side {int(p2**0.5)}  ({p2/raw:.2f}x raw)")
    if unknown:
        print("  not counted:", unknown)


if __name__ == '__main__':
    for p in sys.argv[1:]:
        main(p)
