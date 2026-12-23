#!/usr/bin/env python3
"""Train the character model of the LM chip (docs/llm_chip.md). Quantisation-aware: the
forward pass computes exactly the integers the chip computes (ternary weights, 4-bit
hidden activations); gradients pass straight through the rounding. lm_ref.py is the
integer reference of the result, lm_export.py turns it into ROMs and firmware.

Model (lm_ref.py): NF table lookups, each addressed by a hash of a few context symbols
(`--feats`, e.g. 0:5 = the newest symbol alone, 32 rows; 012:10 = the newest three, hashed
into 1024 rows); every row is H ternary weights; the rows are added, ReLU, and a ternary
H x 32 output layer scores the next symbol.

  python train.py --out lm_model.npz
"""
import argparse
import json
import math
import time

import numpy as np
import torch
import torch.nn.functional as F

import corpus
import lm_ref

FEATS = "0123:8,012:8,01:8,123:7,0:5,1:5,2:5"     # 992 ROM rows; docs/llm_chip.md section 2.3


def parse_feats(s):
    """"012:10,0:5" -> [([0, 1, 2], 10), ([0], 5)], largest table first."""
    out = []
    for f in s.split(","):
        pos, rb = f.split(":")
        out.append(([int(c, 16) for c in pos], int(rb)))
    out.sort(key=lambda f: -f[1])
    return out


def ternary(w):
    """BitNet b1.58 absmean quantiser with a straight-through gradient."""
    g = w.abs().mean().clamp(min=1e-8)
    q = (w / g).round().clamp(-1, 1)
    return w + (q - w).detach()


def tern_np(w):
    return (w / w.abs().mean()).round().clamp(-1, 1).to(torch.int8).cpu().numpy()


class Model(torch.nn.Module):
    def __init__(self, feats, h, v=32):
        super().__init__()
        self.feats, self.h = feats, h
        self.offs, rows = lm_ref.feat_offsets(feats)
        self.A = torch.nn.Parameter(torch.randn(rows, h))
        self.U = torch.nn.Parameter(torch.randn(v, h))
        self.log_alpha = torch.nn.Parameter(torch.tensor(math.log(0.05)))

    def rows_of(self, ctx):
        """(B, NF) ROM rows of contexts ctx (B, K), column 0 = newest."""
        cols = []
        for (pos, rb), off in zip(self.feats, self.offs):
            idx = torch.zeros(ctx.shape[0], dtype=torch.long, device=ctx.device)
            for p, s in zip(pos, lm_ref.feat_shifts(pos, rb)):
                idx ^= ctx[:, p] << s
            cols.append(idx + off)
        return torch.stack(cols, 1)

    def scores(self, ctx):
        """Integer-valued scores, as the chip's."""
        a = ternary(self.A)[self.rows_of(ctx)].sum(1)
        return torch.clamp(a, 0, lm_ref.ACT_MAX) @ ternary(self.U).t()

    def forward(self, ctx):
        return self.scores(ctx) * self.log_alpha.exp()


def windows(ids, k):
    """(N, K) contexts (column 0 = newest, spaces before the text) and (N,) targets."""
    pad = torch.full((k,), corpus.SPACE, dtype=ids.dtype, device=ids.device)
    return torch.cat([pad, ids]).unfold(0, k, 1)[:-1].flip(1), ids


def evaluate(model, ctx, tgt, bs=8192):
    model.eval()
    nll, hit = 0.0, 0
    with torch.no_grad():
        for i in range(0, len(tgt), bs):
            o = model(ctx[i:i + bs])
            nll += F.cross_entropy(o, tgt[i:i + bs], reduction="sum").item()
            hit += (o.argmax(1) == tgt[i:i + bs]).sum().item()
    model.train()
    return nll / len(tgt), hit / len(tgt)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--feats", default=FEATS, help="lookups: positions (hex digits, 0 = newest) : row bits")
    ap.add_argument("--h", type=int, default=64)
    ap.add_argument("--epochs", type=int, default=100)
    ap.add_argument("--bs", type=int, default=512)
    ap.add_argument("--lr", type=float, default=0.02)
    ap.add_argument("--seed", type=int, default=1)
    ap.add_argument("--out", default="")
    ap.add_argument("--device", default="cuda" if torch.cuda.is_available() else "cpu")
    a = ap.parse_args()
    torch.manual_seed(a.seed)
    dev = a.device
    tr, va = corpus.load()
    feats = parse_feats(a.feats)
    k = max(max(p) for p, _ in feats) + 1
    xtr, ytr = windows(torch.tensor(corpus.encode(tr), device=dev), k)
    xva, yva = windows(torch.tensor(corpus.encode(va), device=dev), k)
    model = Model(feats, a.h).to(dev)
    opt = torch.optim.Adam(model.parameters(), lr=a.lr)
    steps = a.epochs * (len(ytr) // a.bs)
    sched = torch.optim.lr_scheduler.OneCycleLR(opt, max_lr=a.lr, total_steps=steps, pct_start=0.1)
    best = (1e9, None, 0)
    t0 = time.time()
    for ep in range(a.epochs):
        perm = torch.randperm(len(ytr), device=dev)
        for i in range(0, len(perm) - a.bs + 1, a.bs):
            idx = perm[i:i + a.bs]
            loss = F.cross_entropy(model(xtr[idx]), ytr[idx])
            opt.zero_grad(set_to_none=True)
            loss.backward()
            opt.step()
            sched.step()
        vl, acc = evaluate(model, xva, yva)
        if vl < best[0]:
            best = (vl, {n: v.clone() for n, v in model.state_dict().items()}, ep + 1)
        if ep % 10 == 9 or ep == a.epochs - 1:
            print(f"epoch {ep + 1:3d}: validation {vl:.4f} nats, top-1 {acc:.4f}, {time.time() - t0:.0f} s", flush=True)
    model.load_state_dict(best[1])
    vl, acc = evaluate(model, xva, yva)
    tl, tacc = evaluate(model, xtr, ytr)
    A, U = tern_np(model.A.data), tern_np(model.U.data)
    res = {"feats": [[p, rb] for p, rb in feats], "h": a.h, "k": k, "val_nats": vl, "val_bits": vl / math.log(2), "val_top1": acc,
           "train_nats": tl, "train_top1": tacc, "alpha": model.log_alpha.exp().item(), "weights": int(A.size + U.size),
           "zero_A": float((A == 0).mean()), "zero_U": float((U == 0).mean()), "epochs": a.epochs, "best_epoch": best[2],
           "seed": a.seed, "lr": a.lr, "bs": a.bs, "train_chars": len(tr), "val_chars": len(va)}
    print("RESULT " + json.dumps(res), flush=True)
    if a.out:
        np.savez(a.out, A=A, U=U, alpha=np.float64(res["alpha"]), feats=json.dumps(res["feats"]), meta=json.dumps(res))


if __name__ == "__main__":
    main()
