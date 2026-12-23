"""Integer reference of the LM chip's model (docs/llm_chip.md): what lm.v must compute,
bit for bit. Pure Python integers / numpy; nothing here comes from the RTL.

  ctx[0] is the newest symbol; before the text starts the context is all spaces.
  step i of NF: row_i = off_i + hash_i(ctx)        (feats[i] = [positions, row bits])
  a[j]     = sum_i A[row_i][j]                      A in {-1, 0, +1}
  h[j]     = min(max(a[j], 0), 15)
  s[v]     = sum_j U[v][j] * h[j]                   U in {-1, 0, +1}
  arg max: the lowest v with the largest s[v]
  sampler: the lowest v with the largest s[v] + NOISE[lfsr & 31]; before every one of the
           32 scores the 31-bit LFSR (x^31 + x^28 + 1) shifts 5 times
"""
import json
import math

import numpy as np

import corpus

ACT_MAX = 15
LFSR_RESET = 0x2545F491 & 0x7FFFFFFF


def feat_shifts(pos, rb):
    """Bit offset of every position's 5-bit code inside the rb-bit row index."""
    m = len(pos)
    if 5 * m <= rb:
        return [5 * i for i in range(m)]
    assert rb >= 5 and m > 1
    return [i * (rb - 5) // (m - 1) for i in range(m)]


def feat_index(ctx, pos, rb):
    idx = 0
    for p, s in zip(pos, feat_shifts(pos, rb)):
        idx ^= ctx[p] << s
    return idx


def feat_offsets(feats):
    """ROM row of every lookup's first row. Tables are 2^rb rows, in the order given
    (largest first, so every offset is a multiple of its table size)."""
    offs, o = [], 0
    for pos, rb in feats:
        assert o % (1 << rb) == 0, "order the lookups by table size, largest first"
        offs.append(o)
        o += 1 << rb
    return offs, o


def lfsr5(s):
    for _ in range(5):
        s = ((s << 1) | (((s >> 30) ^ (s >> 27)) & 1)) & 0x7FFFFFFF
    return s


def noise_table(alpha, temp):
    """32 Gumbel quantiles in score units: adding one to every score and taking the arg max
    samples from softmax(alpha * s / temp) (up to the 32-level quantisation)."""
    g = [-math.log(-math.log((k + 0.5) / 32)) for k in range(32)]
    return [min(31, round((x - g[0]) * temp / alpha)) for x in g]


class Ref:
    def __init__(self, path):
        d = np.load(path)
        self.feats = [(list(p), int(rb)) for p, rb in json.loads(str(d["feats"]))]
        self.A = d["A"].astype(np.int32)           # (rows, H)
        self.U = d["U"].astype(np.int32)           # (32, H)
        self.alpha = float(d["alpha"])
        self.offs, self.rows = feat_offsets(self.feats)
        assert self.A.shape[0] == self.rows
        self.h = self.A.shape[1]
        self.k = max(max(p) for p, _ in self.feats) + 1
        self.nf = len(self.feats)
        self.meta = json.loads(str(d["meta"])) if "meta" in d else {}

    def rows_of(self, ctx):
        return [o + feat_index(ctx, pos, rb) for (pos, rb), o in zip(self.feats, self.offs)]

    def scores(self, ctx):
        a = self.A[self.rows_of(ctx)].sum(0)
        h = np.clip(a, 0, ACT_MAX)
        return self.U @ h

    def pick(self, ctx, lfsr, noise=None):
        """(symbol, LFSR after the 32 scores). noise = None: arg max."""
        s = self.scores(ctx)
        best, sym = None, 0
        for v in range(32):
            lfsr = lfsr5(lfsr)
            c = int(s[v]) + (noise[lfsr & 31] if noise else 0)
            if best is None or c > best:
                best, sym = c, v
        return sym, lfsr

    def generate(self, prompt, n, lfsr=LFSR_RESET, noise=None, ctx=None):
        """Symbols written after `prompt` (a list of ids). Returns (ids, ctx, lfsr)."""
        ctx = list(ctx) if ctx else [corpus.SPACE] * self.k
        for t in prompt:
            ctx = [t] + ctx[:-1]
        out = []
        for _ in range(n):
            t, lfsr = self.pick(ctx, lfsr, noise)
            out.append(t)
            ctx = [t] + ctx[:-1]
        return out, ctx, lfsr

    def evaluate(self, ids):
        """Mean negative log likelihood (nats) and top-1 accuracy over a text."""
        ctx = [corpus.SPACE] * self.k
        nll, hit = 0.0, 0
        for t in ids:
            s = self.scores(ctx) * self.alpha
            s = s - s.max()
            nll -= s[t] - math.log(np.exp(s).sum())
            hit += int(np.argmax(s) == t)
            ctx = [t] + ctx[:-1]
        return nll / len(ids), hit / len(ids)


def main():
    import argparse
    ap = argparse.ArgumentParser(description="Score a model on the validation text with integers only and write a sample.")
    ap.add_argument("model")
    ap.add_argument("--prompt", default="alice ")
    ap.add_argument("--n", type=int, default=200)
    ap.add_argument("--temp", type=float, default=0.8, help="sampler temperature; 0 = arg max")
    ap.add_argument("--seed", type=lambda s: int(s, 0), default=LFSR_RESET)
    a = ap.parse_args()
    ref = Ref(a.model)
    _, val = corpus.load()
    nll, top1 = ref.evaluate(corpus.encode(val))
    print(f"{ref.rows} x {ref.h} + 32 x {ref.h} = {ref.A.size + ref.U.size} ternary weights, {ref.nf} lookups, context {ref.k}")
    print(f"validation ({len(val)} symbols): {nll:.5f} nats = {nll / math.log(2):.3f} bits per symbol, top-1 {100 * top1:.2f}%")
    noise = noise_table(ref.alpha, a.temp) if a.temp > 0 else None
    out, _, _ = ref.generate(corpus.encode(a.prompt), a.n, a.seed, noise)
    print(f"\"{a.prompt}\" + \"{corpus.decode(out)}\"")


if __name__ == "__main__":
    main()
