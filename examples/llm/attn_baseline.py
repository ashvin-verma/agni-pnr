#!/usr/bin/env python3
"""Float reference points for the cost model (docs/llm_chip.md): what a one-layer causal
transformer of chip-sized width scores on the same corpus and split as train.py. Not part
of the chip; nothing here is quantised.

  python attn_baseline.py --d 32 --ctx 16
"""
import argparse
import json
import math
import time

import torch
import torch.nn.functional as F

import corpus


class Block(torch.nn.Module):
    def __init__(self, d, heads, ctx):
        super().__init__()
        self.heads = heads
        self.qkv = torch.nn.Linear(d, 3 * d, bias=False)
        self.proj = torch.nn.Linear(d, d, bias=False)
        self.n1, self.n2 = torch.nn.LayerNorm(d), torch.nn.LayerNorm(d)
        self.mlp = torch.nn.Sequential(torch.nn.Linear(d, 4 * d), torch.nn.GELU(), torch.nn.Linear(4 * d, d))

    def forward(self, x):
        b, t, d = x.shape
        q, k, v = self.qkv(self.n1(x)).view(b, t, 3, self.heads, d // self.heads).permute(2, 0, 3, 1, 4)
        y = F.scaled_dot_product_attention(q, k, v, is_causal=True).transpose(1, 2).reshape(b, t, d)
        x = x + self.proj(y)
        return x + self.mlp(self.n2(x))


class Model(torch.nn.Module):
    def __init__(self, d, heads, ctx, layers, v=32):
        super().__init__()
        self.tok, self.pos = torch.nn.Embedding(v, d), torch.nn.Embedding(ctx, d)
        self.blocks = torch.nn.ModuleList([Block(d, heads, ctx) for _ in range(layers)])
        self.norm, self.head = torch.nn.LayerNorm(d), torch.nn.Linear(d, v, bias=False)

    def forward(self, ids):
        x = self.tok(ids) + self.pos(torch.arange(ids.shape[1], device=ids.device))
        for b in self.blocks:
            x = b(x)
        return self.head(self.norm(x))


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--d", type=int, default=32)
    ap.add_argument("--heads", type=int, default=2)
    ap.add_argument("--ctx", type=int, default=16)
    ap.add_argument("--layers", type=int, default=1)
    ap.add_argument("--epochs", type=int, default=20)
    ap.add_argument("--bs", type=int, default=256)
    ap.add_argument("--lr", type=float, default=3e-3)
    ap.add_argument("--seed", type=int, default=1)
    a = ap.parse_args()
    torch.manual_seed(a.seed)
    dev = "cuda" if torch.cuda.is_available() else "cpu"
    tr, va = corpus.load()
    tr = torch.tensor(corpus.encode(tr), device=dev)
    va = torch.tensor(corpus.encode(va), device=dev)
    model = Model(a.d, a.heads, a.ctx, a.layers).to(dev)
    params = sum(p.numel() for p in model.parameters())
    # training windows: every start, shuffled; all ctx positions predict (as a transformer trains)
    starts = len(tr) - a.ctx - 1
    steps = a.epochs * (starts // (a.bs * a.ctx // 4))
    opt = torch.optim.AdamW(model.parameters(), lr=a.lr, weight_decay=0.01)
    sched = torch.optim.lr_scheduler.OneCycleLR(opt, max_lr=a.lr, total_steps=steps, pct_start=0.1)
    off = torch.arange(a.ctx + 1, device=dev)
    t0 = time.time()
    for _ in range(steps):
        w = tr[torch.randint(0, starts, (a.bs, 1), device=dev) + off]
        loss = F.cross_entropy(model(w[:, :-1]).reshape(-1, 32), w[:, 1:].reshape(-1))
        opt.zero_grad(set_to_none=True)
        loss.backward()
        opt.step()
        sched.step()
    # validation: every symbol predicted from the ctx symbols before it (spaces before the text)
    model.eval()
    pad = torch.full((a.ctx,), corpus.SPACE, dtype=va.dtype, device=dev)
    w = torch.cat([pad, va]).unfold(0, a.ctx + 1, 1)
    nll, hit = 0.0, 0
    with torch.no_grad():
        for i in range(0, len(w), 4096):
            o = model(w[i:i + 4096, :-1])[:, -1]
            nll += F.cross_entropy(o, w[i:i + 4096, -1], reduction="sum").item()
            hit += (o.argmax(1) == w[i:i + 4096, -1]).sum().item()
    print("RESULT " + json.dumps({"d": a.d, "heads": a.heads, "ctx": a.ctx, "layers": a.layers, "params": params,
                                  "val_nats": nll / len(w), "val_top1": hit / len(w), "epochs": a.epochs,
                                  "s": round(time.time() - t0)}), flush=True)


if __name__ == "__main__":
    main()
