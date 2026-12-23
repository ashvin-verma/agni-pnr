"""Integer reference, ROM images and instruction program of the TPU (examples/tpu/tpu.v, docs/tpu.md).

    python tpu_prog.py NAME --model model.npz --test test.npz [--first 0] [--n 16] [--rb 5]
    python tpu_prog.py NAME --synthetic SEED [--n 8]      (random model and images: smoke tests)
    python tpu_prog.py --accuracy --model model.npz --test test.npz

Writes NAME_i.hex (instructions), NAME_h.hex (host ROM: the batch of images), NAME_wRR.hex
(weights), NAME_bRR.hex (biases), NAME.exp (expected result stream: cycle, row, class, score)
and NAME_mem.exp (expected final unified-buffer and accumulator rows). Everything expected comes
from the integer arithmetic below, never from the RTL.

The machine (parameters as in tpu.v):
    a_l = b_l + W_l . h_(l-1)           W in {-1, 0, +1}, b AW bits, a wraps at AW bits
    h_l = clamp(a_l >> s_l, 0, 2^DW-1)  hidden layers
    class = argmax a_L[0:NCLS]          lowest index wins a tie
"""
import argparse
import sys
import numpy as np

B = 32                       # rows of the unified buffer and of the accumulators = images per batch (2^RB, set by --rb)
RB = 5
ILW = 40                     # instruction bits
OP_NOP, OP_MM, OP_ACT, OP_HALT = 0, 1, 2, 3


def wrap(v, bits):
    m = 1 << bits
    return ((v + m // 2) & (m - 1)) - m // 2


def forward(model, x, aw):
    """x: (images, inputs) ints. Returns (hidden activations per layer, final scores)."""
    h = np.asarray(x, dtype=np.int64)
    q = (1 << int(model["dw"])) - 1
    acts = []
    nl = len(model["w"])
    for l, (w, b) in enumerate(zip(model["w"], model["b"])):
        h = wrap(h @ w.T + b, aw)
        if l < nl - 1:
            h = np.clip(h >> int(model["shifts"][l]), 0, q)
            acts.append(h)
    return acts, h


def load_model(path):
    d = np.load(path)
    nl = sum(1 for k in d.files if k.startswith("w"))
    return {"w": [d[f"w{l}"].astype(np.int64) for l in range(nl)], "b": [d[f"b{l}"].astype(np.int64) for l in range(nl)],
            "shifts": [int(v) for v in d["shifts"]], "dw": int(d["dw"])}


def synthetic(seed, n, dw, ncls):
    """A random two-hidden-layer model whose sums stay inside the accumulators."""
    r = np.random.default_rng(seed)
    sizes = [4 * n, n, n, ncls]
    w = [r.choice([-1, 0, 1], size=(o, i), p=[0.2, 0.6, 0.2]) for i, o in zip(sizes, sizes[1:])]
    b = [r.integers(-20, 20, size=o) for o in sizes[1:]]
    return {"w": w, "b": b, "shifts": [1, 0], "dw": dw}, r.integers(0, 8, size=(B, sizes[0]))


class Machine:
    def __init__(s, n, dw=4, xw=3, aw=8, ncls=10):
        s.n, s.dw, s.xw, s.aw, s.ncls = n, dw, xw, aw, ncls
        s.g = 32 // aw                 # columns per accumulator RAM
        s.lv = (ncls - 1).bit_length() # argmax levels
        s.rpr = 32 // n                # array rows per weight ROM word (64 bits)
        assert n % 8 == 0 and 64 % (2 * n) == 0 and ncls <= n and aw == 8

    def program(s, model, images):
        """Tiles, ROM words, the statically scheduled instruction list and the expected stream."""
        n = s.n
        assert images.shape[0] == B and images.max() < (1 << s.xw) and images.min() >= 0
        assert model["dw"] <= s.dw
        tiles, biases = [], []
        ins = []                      # (kind, fields)
        nl = len(model["w"])
        for l, (w, b) in enumerate(zip(model["w"], model["b"])):
            o, i = w.shape
            assert o <= n and np.abs(w).max() <= 1 and np.abs(b).max() < (1 << (s.aw - 1))
            k = -(-i // n)
            wp = np.zeros((n, k * n), dtype=np.int64)
            wp[:o, :i] = w
            biases.append(np.concatenate([b, np.zeros(n - o, dtype=np.int64)]))
            for t in range(k):
                tiles.append(wp[:, n * t:n * t + n].T)        # [input row][output column]
                # layer 0 reads the host ROM (tile t of image b at word B t + b), later layers the unified buffer
                assert l == 0 or k == 1, "a hidden layer wider than the array needs more buffer rows"
                ins.append(("mm", dict(sel=int(l > 0), src=B * t if l == 0 else 0, len=B, dst=0, first=int(t == 0),
                                       bsel=l, ldw=1, wset=len(tiles) - 1, layer=l, last=t == k - 1)))
            if l < nl - 1:
                ins.append(("act", dict(row=0, len=B, dst=0, wr=1, out=0, sh=model["shifts"][l])))
            else:
                ins.append(("act", dict(row=0, len=B, dst=0, wr=0, out=1, sh=0)))
        ins.append(("halt", {}))
        assert len(tiles) <= 8 and len(biases) <= 4

        # ---- static schedule. d = dispatch cycle; an MM issues row k in cycle d + 1 + k, an ACT
        # reads accumulator row k in cycle d + 1 + k. Cycle numbers count from the boot NOP's dispatch.
        lat_acc = 2 * n + 2           # issue -> the row's last accumulator group is readable
        lat_ub = 3                    # ACT read -> the unified-buffer row is readable
        lat_out = 2 + s.lv            # ACT read -> out_valid
        d_prev, mm_free, act_free, ld_last, first_last, acc_ready, ub_ready, out_last = 0, 0, 0, -10 ** 6, -10 ** 6, 0, 0, 0
        code, sched, stream = [], [], []
        # instruction fields (tpu.v): src RB + 2 bits from bit 11, len RB + 1 bits, dst RB bits, first / wr, ...
        len_lo = 11 + RB + 2
        dst_lo = len_lo + RB + 1
        f_lo = dst_lo + RB
        assert f_lo + 7 <= ILW
        for kind, f in ins:
            d = d_prev + 2
            if kind == "mm":
                d = max(d, mm_free, ld_last + 2 * n - 1 - 1)   # the weight ROMs hold 2N - 1 cycles
                if f["first"]:
                    d = max(d, first_last + 2 * n - 1 - 1)      # and so do the bias ROMs
                if f["sel"]:
                    d = max(d, ub_ready - 1)
                c = d + 1
                mm_free = c + f["len"] - 1                  # may dispatch in the last issue cycle
                ld_last = c
                if f["first"]:
                    first_last = c
                if f["last"]:
                    acc_ready = c + lat_acc                # row 0; row k is k later, as the reader is
                word = OP_MM << 8 | f["sel"] << 10 | f["src"] << 11 | f["len"] << len_lo | f["dst"] << dst_lo | f["first"] << f_lo \
                    | f["bsel"] << f_lo + 1 | f["ldw"] << f_lo + 3 | f["wset"] << f_lo + 4
            elif kind == "act":
                d = max(d, act_free, acc_ready - 1)
                a = d + 1
                act_free = a + f["len"] - 1
                if f["wr"]:
                    ub_ready = a + lat_ub
                if f["out"]:
                    stream += [a + k + lat_out for k in range(f["len"])]
                    out_last = a + f["len"] - 1 + lat_out
                word = OP_ACT << 8 | f["row"] << 10 | f["len"] << len_lo | f["dst"] << dst_lo | f["wr"] << f_lo | f["out"] << f_lo + 1 \
                    | f["sh"] << f_lo + 2
            else:
                d = max(d, out_last)                       # done rises the cycle after the last result
                word = OP_HALT << 8
            delay = d - d_prev - 1
            while delay > 255:                             # a longer wait: NOPs
                code.append(OP_NOP << 8 | 255); delay -= 256
            assert delay >= 1
            code.append(word | delay)
            sched.append((kind, d, f))
            d_prev = d
        s.sched, s.tiles, s.biases, s.code, s.done_cycle = sched, tiles, biases, code, d_prev + 1

        acts, scores = forward(model, images, s.aw)
        cls = scores[:, :s.ncls].argmax(1)
        s.expect = [(cyc, k, int(cls[k]), int(scores[k, cls[k]])) for k, cyc in enumerate(stream)]
        ub = np.zeros((B, n), dtype=np.int64)
        if acts:
            ub[:, :acts[-1].shape[1]] = acts[-1]
        acc = np.zeros((B, n), dtype=np.int64)
        acc[:, :scores.shape[1]] = scores
        s.ub, s.acc, s.scores, s.cls = ub, acc, scores, cls
        s.images = images
        return s

    def write(s, name):
        n = s.n
        def hexfile(path, words, bits):
            with open(path, "w", encoding="ascii", newline="\n") as f:
                for w in words:
                    f.write(f"{int(w) & ((1 << bits) - 1):0{(bits + 3) // 4}x}\n")
        hexfile(f"{name}_i.hex", s.code + [OP_HALT << 8 | 1] * (16 - len(s.code)), ILW)
        # host ROM: word B t + b = inputs n t .. n t + n - 1 of image b, XW bits each
        kt = s.images.shape[1] // n
        words = []
        for t in range(4):
            for b in range(B):
                words.append(sum(int(s.images[b, n * t + i]) << (s.xw * i) for i in range(n)) if t < kt else 0)
        hexfile(f"{name}_h.hex", words, n * s.xw)
        # weight ROM rr: word k = rows rpr*rr .. of tile k; row i at bits [2n q +: 2n], weight j at [2j +: 2]
        enc = {0: 0, 1: 1, -1: 3}
        for rr in range(n // s.rpr):
            words = []
            for k in range(8):
                v = 0
                if k < len(s.tiles):
                    for q in range(s.rpr):
                        for j in range(n):
                            v |= enc[int(s.tiles[k][s.rpr * rr + q][j])] << (2 * n * q + 2 * j)
                words.append(v)
            hexfile(f"{name}_w{rr:02}.hex", words, 64)
        # bias ROM rr: word l = biases of columns 8 rr .. 8 rr + 7 of layer l
        for rr in range(n // 8):
            words = []
            for l in range(4):
                words.append(sum((int(s.biases[l][8 * rr + j]) & 255) << (8 * j) for j in range(8)) if l < len(s.biases) else 0)
            hexfile(f"{name}_b{rr:02}.hex", words, 64)
        with open(f"{name}.exp", "w", encoding="ascii", newline="\n") as f:
            for cyc, k, c, sc in s.expect:
                f.write(f"{cyc} {k} {c} {sc & 255}\n")
            f.write(f"{s.done_cycle} 255 255 255\n")
        with open(f"{name}_mem.exp", "w", encoding="ascii", newline="\n") as f:
            for r in range(B):
                f.write(f"{sum(int(s.ub[r, j]) << (s.dw * j) for j in range(n)):0{n * s.dw // 4}x}\n")
            for r in range(B):
                f.write(f"{sum((int(s.acc[r, j]) & 255) << (s.aw * j) for j in range(n)):0{n * s.aw // 4}x}\n")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("name", nargs="?")
    p.add_argument("--model"); p.add_argument("--test"); p.add_argument("--first", type=int, default=0)
    p.add_argument("--synthetic", type=int); p.add_argument("--n", type=int, default=16)
    p.add_argument("--ncls", type=int, default=10); p.add_argument("--accuracy", action="store_true")
    p.add_argument("--rb", type=int, default=5, help="log2 images per batch (rows of the buffers)")
    a = p.parse_args()
    global B, RB
    RB, B = a.rb, 1 << a.rb
    if a.synthetic is not None:
        model, images = synthetic(a.synthetic, a.n, 4, a.ncls)
        labels = None
    else:
        model = load_model(a.model)
        t = np.load(a.test)
        if a.accuracy:
            _, sc = forward(model, t["x"], 8)
            print(f"layers {[w.shape for w in model['w']]} shifts {model['shifts']} dw {model['dw']}: "
                  f"{int((sc.argmax(1) == t['y']).sum())} / {len(t['y'])} test images correct")
            return
        images, labels = t["x"][a.first:a.first + B], t["y"][a.first:a.first + B]
    m = Machine(a.n, ncls=a.ncls).program(model, images)
    m.write(a.name)
    last = m.expect[-1][0]
    print(f"{a.name}: {len(m.tiles)} weight tiles, {len(m.code)} instructions, results in cycles {m.expect[0][0]}..{last} "
          f"after the boot dispatch, done at {m.done_cycle}")
    for kind, d, f in m.sched:
        print(f"  d={d:4d} {kind} " + " ".join(f"{k}={v}" for k, v in f.items() if k not in ("layer", "last")))
    if labels is not None:
        print(f"  batch: {int((m.cls == labels).sum())} of {B} images classified as labelled")


if __name__ == "__main__":
    main()
