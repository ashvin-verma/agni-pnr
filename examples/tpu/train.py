"""Quantisation-aware training of the TPU MNIST model (ternary weights, DW-bit activations).

    python train.py MNIST.npz OUT.npz [--hidden 16,16] [--dw 4] [--shifts 3,2] [--seed 1] [--epochs 60]

Input: the central 24x24 crop of each image, 3x3 average-pooled to 8x8, pixel values 0..7 (the
preprocessing of tmp/codex-mnist/train.py, so test.npz is the same test set). Integer model, as
tpu_model.py computes it:
    a_l = b_l + W_l . h_(l-1)           W ternary, b int8, a wraps at AW bits (never, by training range)
    h_l = clamp(a_l >> s_l, 0, 2^DW-1)  hidden layers;  class = argmax a_L (lowest index wins ties)
Trained on 55,000 examples, checkpoint chosen on the last 5,000 training examples; the test set is
only read for the final report.
"""
import argparse
import sys
import numpy as np
import torch
from torch.nn import functional as F

p = argparse.ArgumentParser()
p.add_argument("data"); p.add_argument("out")
p.add_argument("--hidden", default="16"); p.add_argument("--dw", type=int, default=4)
p.add_argument("--shifts", default="3"); p.add_argument("--seed", type=int, default=1)
p.add_argument("--epochs", type=int, default=60); p.add_argument("--bias-max", type=int, default=127)
p.add_argument("--temp", type=float, default=16.0); p.add_argument("--init", type=float, default=0.5); p.add_argument("--lr", type=float, default=0.004); p.add_argument("--batch", type=int, default=256); p.add_argument("--aw", type=int, default=8); p.add_argument("--refine", type=int, default=6)
a = p.parse_args()
torch.manual_seed(a.seed)
dev = "cuda" if torch.cuda.is_available() else "cpu"
d = np.load(a.data)

def dataset(split):
    px = torch.from_numpy(d[split + "_images"]).reshape(-1, 1, 28, 28)
    x = F.avg_pool2d(px[:, :, 2:26, 2:26], 3).flatten(1)
    return (x * 7).round().to(dev), torch.from_numpy(d[split + "_labels"]).long().to(dev)

x, y = dataset("train")
tx, ty = dataset("test")
sizes = [64] + [int(v) for v in a.hidden.split(",")] + [10]
shifts = [int(v) for v in a.shifts.split(",")]
assert len(shifts) == len(sizes) - 2
Q = (1 << a.dw) - 1
W = [torch.nn.Parameter(torch.empty(o, i, device=dev).uniform_(-a.init, a.init)) for i, o in zip(sizes, sizes[1:])]
B = [torch.nn.Parameter(torch.zeros(o, device=dev)) for o in sizes[1:]]   # in units of BS
BS = 16.0
LT = torch.nn.Parameter(torch.tensor(float(np.log(a.temp)), device=dev))   # training-only logit temperature

def ste(v, q):
    return v + (q - v).detach()

AMAX = (1 << (a.aw - 1)) - 1      # accumulators are AW bits: every pre-activation must fit
pen = [0.0]

def forward(h, quant):
    pen[0] = 0.0
    for l, (w, b) in enumerate(zip(W, B)):
        wc = w.clamp(-1, 1)
        if quant:
            wc = ste(wc, wc.round())
        b = b * BS
        if quant:
            b = ste(b, b.round().clamp(-a.bias_max - 1, a.bias_max))
        h = F.linear(h, wc, b)
        pen[0] = pen[0] + F.relu(h.abs() - 0.8 * AMAX).pow(2).mean()
        if l < len(W) - 1:
            h = h / (1 << shifts[l])
            hq = h.floor() if quant else h
            h = ste(h, hq).clamp(0, Q)
    return h

def acc(xx, yy, quant=True):
    with torch.no_grad():
        return (forward(xx, quant).argmax(1) == yy).float().mean().item()

best, best_state = 0, None
for quant, epochs, lr in [(False, a.epochs // 3, 0.01), (True, a.epochs, a.lr)]:
    opt = torch.optim.Adam(W + B + [LT], lr=lr)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, epochs)
    for ep in range(epochs):
        for ids in torch.randperm(55000, device=dev).split(a.batch):
            opt.zero_grad()
            (F.cross_entropy(forward(x[ids], quant) / LT.exp(), y[ids]) + 0.01 * pen[0]).backward()
            opt.step()
            with torch.no_grad():
                for w in W:
                    w.clamp_(-1.2, 1.2)
        sched.step()
        s = acc(x[55000:], y[55000:], quant)
        if quant and s > best:
            best = s
            best_state = ([w.detach().clamp(-1, 1).round().cpu().numpy().astype(int) for w in W],
                          [(b.detach() * BS).round().clamp(-a.bias_max - 1, a.bias_max).cpu().numpy().astype(int) for b in B])
    print("quant" if quant else "float", "validation", round(s, 4), "best", round(best, 4), flush=True)

Wq, Bq = best_state

# Discrete coordinate refinement on the 55,000 training examples (integer forward, exact):
# every weight tries its two other values and every bias +-1; a change is kept when the
# cross-entropy at the learned temperature falls. The pass with the best validation is kept.
Wt = [torch.tensor(w, device=dev, dtype=torch.float32) for w in Wq]
Bt = [torch.tensor(b, device=dev, dtype=torch.float32) for b in Bq]
T = float(LT.detach().exp())

over = [0.0]

def iforward(h):
    over[0] = 0.0
    for l, (w, b) in enumerate(zip(Wt, Bt)):
        h = h @ w.T + b
        over[0] += F.relu(h.abs() - (AMAX - 8)).sum().item()
        if l < len(Wt) - 1:
            h = torch.div(h, 1 << shifts[l], rounding_mode="floor").clamp(0, Q)
    return h

def iloss():
    r = F.cross_entropy(iforward(x[:55000]) / T, y[:55000]).item()
    return r + over[0]

def ival():
    return (iforward(x[55000:]).argmax(1) == y[55000:]).float().mean().item()

with torch.no_grad():
    best = ival(); keep = ([w.clone() for w in Wt], [b.clone() for b in Bt])
    cur = iloss()
    for rp in range(a.refine):
        changed = 0
        for t, cands in [(w, None) for w in reversed(Wt)] + [(b, 1) for b in reversed(Bt)]:
            flat = t.view(-1)
            for i in torch.randperm(flat.numel()).tolist():
                o = float(flat[i]); pick = o
                for v in ([-1.0, 0.0, 1.0] if cands is None else [o - 1, o + 1]):
                    if v == o or abs(v) > a.bias_max:
                        continue
                    flat[i] = v
                    r = iloss()
                    if r < cur:
                        cur, pick = r, v
                flat[i] = pick
                changed += pick != o
        s = ival()
        print("refine", rp, "changed", changed, "loss", round(cur, 4), "validation", round(s, 4), flush=True)
        if s > best:
            best = s; keep = ([w.clone() for w in Wt], [b.clone() for b in Bt])
        if not changed:
            break
Wq = [w.cpu().numpy().astype(int) for w in keep[0]]
Bq = [b.cpu().numpy().astype(int) for b in keep[1]]

def reference(h):
    """The hardware's arithmetic: accumulators wrap at AW bits."""
    amax = wraps = 0
    for l, (w, b) in enumerate(zip(Wq, Bq)):
        h = h @ w.T + b
        amax = max(amax, int(np.abs(h).max()))
        wr = ((h + AMAX + 1) & (2 * AMAX + 1)) - AMAX - 1
        wraps += int((wr != h).sum()); h = wr
        if l < len(Wq) - 1:
            h = np.clip(h >> shifts[l], 0, Q)
    return h, amax, wraps

h, amax, wraps = reference(tx.cpu().numpy().astype(int))
correct = int((h.argmax(1) == ty.cpu().numpy()).sum())
_, amax_tr, wraps_tr = reference(x.cpu().numpy().astype(int))
print(f"hidden {a.hidden} dw {a.dw} aw {a.aw} shifts {a.shifts} seed {a.seed}: validation {best:.4f} test {correct}/10000 "
      f"max|a| test {amax} train {amax_tr} wraps test {wraps} train {wraps_tr}", flush=True)
out = {"shifts": np.array(shifts), "dw": np.array(a.dw), "aw": np.array(a.aw)}
for l, (w, b) in enumerate(zip(Wq, Bq)):
    out[f"w{l}"] = w; out[f"b{l}"] = b
np.savez(a.out, **out)
