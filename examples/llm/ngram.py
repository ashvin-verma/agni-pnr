"""n-gram baselines on the same split (interpolated Witten-Bell), for docs/llm_chip.md."""
import math
from collections import defaultdict

import corpus


def fit(ids, n):
    tabs = [defaultdict(lambda: defaultdict(int)) for _ in range(n)]
    pad = [corpus.SPACE] * (n - 1)
    x = pad + ids
    for i in range(len(ids)):
        for o in range(n):
            tabs[o][tuple(x[i + n - 1 - o:i + n - 1])][x[i + n - 1]] += 1
    return tabs


def prob(tabs, hist, c, order):
    """Witten-Bell interpolated p(c | last `order` symbols of hist)."""
    if order < 0:
        return 1.0 / 32
    t = tabs[order].get(tuple(hist[len(hist) - order:]) if order else ())
    lower = prob(tabs, hist, c, order - 1)
    if not t:
        return lower
    n = sum(t.values())
    u = len(t)
    return (t.get(c, 0) + u * lower) / (n + u)


def main():
    tr, va = corpus.load()
    tr, va = corpus.encode(tr), corpus.encode(va)
    for n in range(1, 8):
        tabs = fit(tr, n)
        pad = [corpus.SPACE] * (n - 1)
        x = pad + va
        nll, hit = 0.0, 0
        for i in range(len(va)):
            h = x[i:i + n - 1]
            ps = [prob(tabs, h, c, n - 1) for c in range(32)]
            nll -= math.log(ps[va[i]])
            hit += max(range(32), key=lambda c: ps[c]) == va[i]
        print(f"{n}-gram: val {nll / len(va):.4f} nats ({nll / len(va) / math.log(2):.3f} bits) top1 {hit / len(va):.3f}", flush=True)


if __name__ == "__main__":
    main()
