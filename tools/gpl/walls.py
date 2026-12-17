"""Macro bodies inside the stack as walls (gpl --wall-w, docs/routing_3d.md section 5.6).

A tier macro whose pins are on layer t >= 2 has its body in layer t - 1 over its
whole footprint: no cell and no route there. The wirelength term is (x, z) only
and does not see it. Two kinds of driver -> sink connection pay for it:

  through: the two ends are on layers on opposite sides of the body's layer and
           both inside the footprint. The connection cannot change layer where
           it is; it leaves the footprint and comes back:
               room   = min over the four footprint edges of (edge - bounding box)
               detour = 2 * relu(room + margin)
  plane:   both ends are in the body's own layer, on opposite sides of the
           footprint in one axis and inside its extent in the other. The
           connection goes round the nearer end of the body:
               room   = min over the two edges of the other axis of (edge - bounding box)
               detour = 2 * relu(room + margin)

Walls.detour gives that length per connection, differentiable in the pin
positions and in the macro's own position (the wall moves with its macro).
gpl adds wall_w * detour to the objective (1 = a block of detour counts as a
block of wire), timing_w * criticality * detour for the arcs placement STA
calls critical, and detour / BLOCKS_PER_RT to the arc's delay in that STA.
Connections of the macro's own pins are left out (its pins are on the north
and south faces of the footprint), and so are connections of top-level ports
(their layer is dealt after legalization).
"""
import numpy as np
import torch


class Walls:
    def __init__(self, P, part, body, w, d, dev, margin=8.0):
        """part: layer per cell; body: {macro cell index: the layer its body fills};
        w, d: cell sizes (tensors)."""
        cells, nets = P["cells"], P["nets"]
        self.mac = list(body)
        layers = sorted(set(body.values()))
        src, dst, bod, kind = [], [], [], []
        pin = 0
        for net in nets:
            base = pin
            pin += len(net["eps"])
            drv = None
            for k, (ci, pi) in enumerate(net["eps"]):
                if ci >= 0 and cells[ci]["pins"][pi]["dir"] == "out":
                    drv = k
            if drv is None:
                continue  # driven by a port
            dc = net["eps"][drv][0]
            for k, (ci, _) in enumerate(net["eps"]):
                if k == drv or ci < 0:
                    continue
                lo, hi = min(part[dc], part[ci]), max(part[dc], part[ci])
                if lo == hi:
                    if lo not in layers:
                        continue
                elif hi - lo < 2:
                    continue
                for j, m in enumerate(self.mac):
                    if dc == m or ci == m:
                        continue
                    if lo < body[m] < hi or lo == hi == body[m]:
                        src.append(base + drv)
                        dst.append(base + k)
                        bod.append(j)
                        kind.append(lo == hi)
        self.n = len(src)
        self.src_np, self.dst_np = np.array(src, dtype=np.int64), np.array(dst, dtype=np.int64)
        self.src = torch.tensor(self.src_np, dtype=torch.long, device=dev)
        self.dst = torch.tensor(self.dst_np, dtype=torch.long, device=dev)
        self.bod = torch.tensor(np.array(bod, dtype=np.int64), dtype=torch.long, device=dev)
        self.plane = torch.tensor(np.array(kind, dtype=bool), dtype=torch.bool, device=dev)
        self.n_plane = int(self.plane.sum())
        self.mac_t = torch.tensor(self.mac, dtype=torch.long, device=dev)
        self.half = torch.stack([w[self.mac_t] / 2, d[self.mac_t] / 2], 1)
        self.margin = float(margin)
        self.crit = None  # per connection: timing_w x criticality (from_timing)
        self.t_idx = None

    def room(self, px, pz, pos):
        """Per connection: how deep it is in the wall, in blocks (> 0: forced
        round the body; the detour is twice this)."""
        c = pos[self.mac_t]
        lo, hi = (c - self.half)[self.bod], (c + self.half)[self.bod]
        xs, xd, zs, zd = px[self.src], px[self.dst], pz[self.src], pz[self.dst]
        x0, x1, z0, z1 = torch.minimum(xs, xd), torch.maximum(xs, xd), torch.minimum(zs, zd), torch.maximum(zs, zd)
        ex = torch.minimum(x0 - lo[:, 0], hi[:, 0] - x1)
        ez = torch.minimum(z0 - lo[:, 1], hi[:, 1] - z1)
        through = torch.minimum(ex, ez)
        # plane: across the footprint in x (then z decides), or in z (then x decides)
        none = torch.full_like(ex, -1e9)
        over_x = (x0 < lo[:, 0]) & (x1 > hi[:, 0])
        over_z = (z0 < lo[:, 1]) & (z1 > hi[:, 1])
        plane = torch.maximum(torch.where(over_x, ez, none), torch.where(over_z, ex, none))
        return torch.where(self.plane, plane, through)

    def detour(self, px, pz, pos):
        return 2.0 * torch.relu(self.room(px, pz, pos) + self.margin)

    def loss(self, px, pz, pos, wall_w):
        """wall_w x detour, plus the critical arcs' detour at their timing weight."""
        dt = self.detour(px, pz, pos)
        if self.crit is not None:
            return ((wall_w + self.crit) * dt).sum()
        return wall_w * dt.sum()

    def link_timing(self, timing):
        """Index of every connection among the placement-STA arcs (-1: not timed)."""
        key = {(int(s), int(t)): i for i, (s, t) in enumerate(zip(timing.src, timing.dst))}
        self.t_idx = np.array([key.get((int(s), int(t)), -1) for s, t in zip(self.src_np, self.dst_np)], dtype=np.int64)

    def arc_extra(self, n_arcs, px, pz, pos, blocks_per_rt):
        """Before an STA: the detours as extra delay per placement-STA arc."""
        with torch.no_grad():
            dt = self.detour(px, pz, pos).cpu().double().numpy()
        extra = np.zeros(n_arcs)
        ok = self.t_idx >= 0
        np.maximum.at(extra, self.t_idx[ok], dt[ok] / blocks_per_rt)
        return extra

    def set_crit(self, arc_w, timing_w):
        """After an STA: the arcs' criticality (`arc_w`, per arc) as a weight on their detour."""
        c = np.where(self.t_idx >= 0, arc_w[np.maximum(self.t_idx, 0)], 0.0) * timing_w
        self.crit = torch.tensor(c, dtype=torch.float32, device=self.src.device)

    def stats(self, px, pz, pos):
        """Per kind (through, plane): (candidate connections, of them forced round
        a body, their forced detour in blocks as `diag.wall_report` counts it:
        2 (room + 1))."""
        with torch.no_grad():
            e = self.room(px, pz, pos)
            out = []
            for sel in (~self.plane, self.plane):
                f = sel & (e >= 0)
                out.append((int(sel.sum()), int(f.sum()), float((2.0 * (e[f] + 1.0)).sum())))
            return out


def _self_test():
    """The cases of src/sim/walls.rs `classes`, as the placer sees them
    (python tools/gpl/walls.py)."""
    pin = lambda dr: {"dir": dr}
    # cells 0 and 1 are the driver and the sink; cell 6 is the macro, body in layer 2
    cells = [{"pins": [pin("out"), pin("in")]} for _ in range(6)] + [{"pins": [pin("in")], "macro": {}}]
    net = {"eps": [[0, 0], [1, 1]]}
    w = torch.tensor([4.0] * 6 + [100.0])
    d = torch.tensor([4.0] * 6 + [100.0])
    pos = torch.tensor([[0.0, 0.0]] * 6 + [[150.0, 100.0]])  # footprint x 100..200, z 50..150
    xz = lambda a, b: (torch.tensor([a[0], b[0]], dtype=torch.float32), torch.tensor([a[1], b[1]], dtype=torch.float32))
    # (driver layer, sink layer, driver xz, sink xz, kind, detour at margin 0)
    cases = [
        (3, 1, (150, 60), (150, 60), "through", 20),   # over and under the body, 10 from the z edge
        (3, 0, (110, 100), (120, 100), "through", 20),
        (3, 1, (150, 60), (90, 60), "through", 0),     # one end outside: it changes layer there
        (2, 2, (90, 60), (210, 70), "plane", 20),      # in the body's layer, across it in x
        (2, 2, (90, 40), (210, 70), "plane", 0),       # round the corner
        (3, 3, (150, 60), (150, 90), None, 0),         # no wall between them
        (3, 2, (150, 60), (90, 60), None, 0),
    ]
    for i, (la, lb, a, b, kind, want) in enumerate(cases):
        wl = Walls({"cells": cells, "nets": [net]}, [la, lb, 0, 0, 0, 0, 3], {6: 2}, w, d, "cpu", margin=0.0)
        if kind is None:
            assert wl.n == 0, (i, wl.n)
            continue
        assert wl.n == 1 and bool(wl.plane[0]) == (kind == "plane"), (i, wl.n)
        got = float(wl.detour(*xz(a, b), pos)[0])
        assert abs(got - want) < 1e-4, (i, got, want)
    # the macro's own connections are left out
    wl = Walls({"cells": cells, "nets": [{"eps": [[0, 0], [6, 0]]}]}, [1, 0, 0, 0, 0, 0, 3], {6: 2}, w, d, "cpu")
    assert wl.n == 0
    # the wall moves with its macro: the gradient reaches the macro's position
    wl = Walls({"cells": cells, "nets": [net]}, [3, 1, 0, 0, 0, 0, 3], {6: 2}, w, d, "cpu")
    p = pos.clone().requires_grad_(True)
    wl.loss(*xz((150, 60), (150, 60)), p, 1.0).backward()
    # descent moves the body south (+z), off the pair
    assert float(p.grad[6, 1]) < 0 and float(p.grad[6, 0]) == 0, p.grad[6]
    print("walls: self-test ok")


if __name__ == "__main__":
    _self_test()
