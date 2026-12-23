#!/usr/bin/env python3
"""GPU analytic global placement (ePlace/DREAMPlace-style) for agni-pnr.

problem.json (from `agni-pnr place-export`) -> positions.json
(cell name -> [x, z] footprint origin, plus the area it was computed in),
consumed by `agni-pnr ... --placement-init positions.json` which legalizes
(Abacus) and optionally refines with the slot annealer.

Objective:  WA-wirelength(pin positions)
          + lambda * [ electrostatic density energy (bilinear splat + FFT
                       Poisson, Neumann BC)
                     + pin_w * pin-density energy (same machinery applied to
                       the pin-count OVERFLOW above a per-bin cap) ]
Optimizer: Adam on cell centers, lambda grows until overflow < target.

Stacked logic layers (problem "tiers": N, from `place-export` with
`place.layers: N`): cells are first split between the layers by an
area-balanced FM min-cut (tools/gpl/fm.py; N = 2, or up to 8 by recursive
bisection and a best layer order: docs/routing_3d.md), then placed in one
(x, z) die with one density map per layer; a driver->sink arc costs VIA_RT per
layer crossed in placement STA. The output gets "tiers": {cell name: layer}.
A macro keeps the layer the problem names ("macro.layer", its pin layer); on
layer t >= 1 its body fills the layer below (t - 1) over its whole footprint.
--wall-w (off by default) makes that body a wall for the connections that
would change layer inside its footprint (tools/gpl/walls.py).
"""
import argparse
import copy
import json
import math
import time

import numpy as np
import torch

import fm
from macro import MacroPlacer
from walls import Walls


def load(path, dev):
    P = json.load(open(path))
    cells, ports, nets = P["cells"], P["ports"], P["nets"]
    n = len(cells)
    w = torch.tensor([c["w"] for c in cells], dtype=torch.float32)
    d = torch.tensor([c["d"] for c in cells], dtype=torch.float32)
    # flat pin table: owner cell (-1 = fixed port), offset / abs position
    pin_cell, pin_off, pin_net = [], [], []
    for ni, net in enumerate(nets):
        for (ci, pi) in net["eps"]:
            pin_net.append(ni)
            if ci < 0:
                pin_cell.append(-1)
                pin_off.append((ports[pi]["x"], ports[pi]["z"]))
            else:
                pin_cell.append(ci)
                p = cells[ci]["pins"][pi]
                pin_off.append((p["x"], p["z"]))
    t = lambda a, dt: torch.tensor(np.array(a), dtype=dt, device=dev)
    return dict(
        P=P, n=n, w=w.to(dev), d=d.to(dev),
        pin_cell=t(pin_cell, torch.long), pin_off=t(pin_off, torch.float32),
        pin_net=t(pin_net, torch.long), n_nets=len(nets),
        names=[c["name"] for c in cells],
    )


class Bins:
    """Uniform bin grid over [0, W] x [Z0, Z1] with bilinear splat/sample."""

    def __init__(self, W, Z0, Z1, nx, nz, dev):
        self.W, self.Z0, self.Z1, self.nx, self.nz = W, Z0, Z1, nx, nz
        self.bw = W / nx
        self.bh = (Z1 - Z0) / nz
        self.dev = dev
        fx = torch.fft.fftfreq(2 * nx, d=self.bw, device=dev) * 2 * math.pi
        fz = torch.fft.fftfreq(2 * nz, d=self.bh, device=dev) * 2 * math.pi
        k2 = fz[:, None] ** 2 + fx[None, :] ** 2
        k2[0, 0] = 1.0
        self.inv_k2 = 1.0 / k2
        self.inv_k2[0, 0] = 0.0

    def _idx(self, x, z):
        u = (x / self.bw - 0.5).clamp(0, self.nx - 1 - 1e-4)
        v = ((z - self.Z0) / self.bh - 0.5).clamp(0, self.nz - 1 - 1e-4)
        u0 = u.floor()
        v0 = v.floor()
        return u0.long(), v0.long(), u - u0, v - v0

    def splat(self, x, z, m, mp=None, M=1):
        """No-grad bilinear scatter of masses m -> M maps (M, nz, nx); `mp` is the
        map of every mass (None: all in map 0)."""
        u0, v0, fu, fv = self._idx(x, z)
        out = torch.zeros(M * self.nz * self.nx, device=self.dev)
        base = 0 if mp is None else mp * (self.nz * self.nx)
        for du, wu in ((0, 1 - fu), (1, fu)):
            for dv, wv in ((0, 1 - fv), (1, fv)):
                idx = base + (v0 + dv) * self.nx + (u0 + du)
                out.index_add_(0, idx, m * wu * wv)
        return out.view(M, self.nz, self.nx)

    def sample(self, field, x, z, mp=None):
        """Differentiable (w.r.t. x, z) bilinear sample of `field` (M, nz, nx), each
        point in its own map."""
        u0, v0, fu, fv = self._idx(x, z)
        f = field.reshape(-1)
        i0 = v0 * self.nx + u0
        if mp is not None:
            i0 = mp * (self.nz * self.nx) + i0
        a = f[i0]
        b = f[i0 + 1]
        c = f[i0 + self.nx]
        e = f[i0 + self.nx + 1]
        return (a * (1 - fu) + b * fu) * (1 - fv) + (c * (1 - fu) + e * fu) * fv

    def poisson(self, rho):
        """phi with  lap(phi) = -(rho - mean), Neumann BC (even extension); one
        solve per map of rho (M, nz, nx)."""
        mean = torch.stack([m.mean() for m in rho])
        r = rho - mean[:, None, None]
        top = torch.cat([r, r.flip(2)], 2)
        ext = torch.cat([top, top.flip(1)], 1)
        ph = torch.fft.ifft2(torch.fft.fft2(ext) * self.inv_k2).real
        return ph[:, : self.nz, : self.nx]


def wa_wirelength(px, pz, pin_net, n_nets, gamma):
    """Weighted-average WL summed over nets (x and z)."""
    total = 0.0
    for p in (px, pz):
        out = []
        for s in (1.0, -1.0):
            v = s * p / gamma
            mx = torch.full((n_nets,), -1e30, device=p.device).scatter_reduce(
                0, pin_net, v.detach(), "amax")
            e = torch.exp(v - mx[pin_net])
            den = torch.zeros(n_nets, device=p.device).index_add(0, pin_net, e)
            num = torch.zeros(n_nets, device=p.device).index_add(0, pin_net, p * e)
            out.append(num / den)
        total = total + (out[0] - out[1]).sum()
    return total


def hpwl(px, pz, pin_net, n_nets):
    t = 0.0
    for p in (px, pz):
        mx = torch.full((n_nets,), -1e30, device=p.device).scatter_reduce(0, pin_net, p, "amax")
        mn = torch.full((n_nets,), 1e30, device=p.device).scatter_reduce(0, pin_net, p, "amin")
        t = t + (mx - mn).sum()
    return t


# library `delay_ticks` (celllib); wires cost one repeater per ~13.5 blocks
GATE_RT = {"$_NOT_": 1, "$_AND_": 2, "$_OR_": 1, "$_XOR_": 4, "$_MUX_": 4, "$_NAND_": 1,
           "$_NOR_": 2, "$_PROBE_": 0}
BLOCKS_PER_RT = 13.5
# a layer change: 12-level staircase + about two repeaters
VIA_RT = 2.0
# input ports change this long after the clock lever rises, less the clock
# high time (hold plan of the routed picorv32: input delay ~190, high ~75)
IN_RT = 115.0


class Timing:
    """Placement-time STA (same model as src/sim/timing.rs with distance-based
    wire delay): per driver->sink arc criticality for --timing-w.

    `reps` placements of the one netlist are timed at once (--starts): pin and
    cell positions come as (reps, pins) / (reps, cells) arrays, the period is one
    number per placement and the arc weights are (reps, arcs). `tier` is one layer
    list for all of them or one per placement."""

    def __init__(self, D, dev, tier=None, via_rt=VIA_RT, uniform_clock=False, in_rt=IN_RT, io_timing=True, out_slack=0.0,
                 reps=1):
        P = D["P"]
        cells, ports, nets = P["cells"], P["ports"], P["nets"]
        self.n = len(cells)
        self.K = reps
        src, dst, dst_cell, src_cell = [], [], [], []
        clk_port = None
        pin = 0
        # sequential: flops and hard macros (a macro's outputs launch
        # `macro.delay` rt after the edge, its inputs are capture pins)
        flop = np.array(["DFF" in c["type"] or "macro" in c for c in cells])
        for net in nets:
            base = pin
            pin += len(net["eps"])
            drv = None
            for k, (ci, pi) in enumerate(net["eps"]):
                if ci >= 0 and cells[ci]["pins"][pi]["dir"] == "out":
                    drv = k
            if drv is None and net["eps"][0][0] < 0:
                drv = 0  # input port
            if drv is None:
                continue
            clock = any(ci >= 0 and flop[ci] and cells[ci]["pins"][pi]["name"] == "C" for ci, pi in net["eps"])
            if clock:
                clk_port = base + drv
                continue
            for k, (ci, pi) in enumerate(net["eps"]):
                if k != drv:
                    src.append(base + drv)
                    dst.append(base + k)
                    src_cell.append(net["eps"][drv][0] if net["eps"][drv][0] >= 0 else self.n)
                    dst_cell.append(ci)
        self.src, self.dst = np.array(src), np.array(dst)
        self.sc, self.dc = np.array(src_cell), np.array(dst_cell)
        self.via_rt = via_rt
        self.set_tiers(tier)
        self.clk_port = clk_port
        # balanced clock tree (route.clock_tree): every flop sees the same arrival
        self.uniform_clock = uniform_clock
        # io_timing False: input arcs never critical, output ports not endpoints
        # (signoff.port_clock: tree times the I/O in the tree's own frame and the
        # skew schedule places that frame; only register paths are left to placement)
        self.io_timing = io_timing
        # rt of extra time before an output port is sampled (the I/O frame's edge
        # after the launching flops' own)
        self.out_slack = out_slack
        # virtual cell n drives the input ports
        flop = np.append(flop, True)
        self.flop = flop
        self.delay = np.array([float(c["macro"]["delay"]) if "macro" in c else 4.0 if f else float(GATE_RT.get(c["type"], 2))
                               for c, f in zip(cells, flop)] + [in_rt])
        # levels: arcs into combinational cells, by longest-path level
        self.end = (self.dc < 0) | flop[np.maximum(self.dc, 0)]
        lev = np.zeros(self.n + 1, int)
        comb = ~self.end
        for _ in range(500):
            new = lev.copy()
            np.maximum.at(new, self.dc[comb], lev[self.sc[comb]] + 1)
            if (new == lev).all():
                break
            lev = new
        al = np.where(comb, lev[np.maximum(self.dc, 0)], 0)
        self.levels = [np.nonzero(comb & (al == l))[0] for l in range(1, lev.max() + 1)]
        self.w = np.zeros((reps, len(src)))
        # extra delay per arc (rt), set by --wall-w: detours round macro bodies; (reps, arcs)
        self.extra = None
        # arcs of all placements in one list: placement r's pins start at r * pins
        off = np.arange(reps)[:, None] * pin
        self.tsrc = torch.tensor((self.src[None, :] + off).reshape(-1), device=dev)
        self.tdst = torch.tensor((self.dst[None, :] + off).reshape(-1), device=dev)
        self.tw = torch.zeros(reps * len(src), device=dev)
        self.dev = dev

    def set_tiers(self, tier, row=None):
        """Layer of every cell (the virtual input-port cell n and the clock port are
        on layer 0), for all placements or for placement `row`; one via per layer
        crossed (0 / 1 with two layers)."""
        if row is None:
            lt = np.zeros((self.K, self.n + 1), int)
            if tier is not None:
                t = np.asarray(tier, int)
                lt[:, : self.n] = t if t.ndim == 2 else t[None, :]
            self.lt = lt
            self.via = self.via_rt * np.abs(lt[:, self.sc] - lt[:, np.maximum(self.dc, 0)]) * (self.dc >= 0)
        else:
            self.lt[row, : self.n] = np.asarray(tier, int)
            l = self.lt[row]
            self.via[row] = self.via_rt * np.abs(l[self.sc] - l[np.maximum(self.dc, 0)]) * (self.dc >= 0)

    def sta(self, px, pz, cell_x, cell_z, rows=None):
        """Period per placement and slack per arc. Arrays are (k, pins) / (k, cells);
        `rows` names the placements they belong to (default: all, in order)."""
        rows = np.arange(self.K) if rows is None else np.asarray(rows)
        k = len(rows)
        wd = (np.abs(px[:, self.src] - px[:, self.dst]) + np.abs(pz[:, self.src] - pz[:, self.dst])) / BLOCKS_PER_RT + self.via[rows]
        if self.extra is not None:
            wd = wd + self.extra[rows]
        clk = np.zeros((k, self.n + 1))
        if self.clk_port is not None and not self.uniform_clock:
            cp = self.clk_port
            clk[:, : self.n] = (np.abs(cell_x - px[:, cp:cp + 1]) + np.abs(cell_z - pz[:, cp:cp + 1])) / BLOCKS_PER_RT
            clk[:, : self.n] += self.via_rt * self.lt[rows, : self.n]
        at = np.where(self.flop, clk + self.delay, -1e9)
        if not self.io_timing:
            at[:, self.n] = -1e9
        R = np.arange(k)[:, None]
        for a in self.levels:
            np.maximum.at(at, (R, self.dc[a][None, :]), at[:, self.sc[a]] + wd[:, a] + self.delay[self.dc[a]])
        e = np.nonzero(self.end if self.io_timing else self.end & (self.dc >= 0))[0]
        cap = np.where(self.dc[e] >= 0, clk[:, np.maximum(self.dc[e], 0)], self.out_slack)
        T = (at[:, self.sc[e]] + wd[:, e] - cap).max(axis=1) + 2
        rt = np.full((k, self.n + 1), 1e9)  # required at the cell OUTPUT
        np.minimum.at(rt, (R, self.sc[e][None, :]), T[:, None] - 2 + cap - wd[:, e])
        for a in reversed(self.levels):
            np.minimum.at(rt, (R, self.sc[a][None, :]), rt[:, self.dc[a]] - self.delay[self.dc[a]] - wd[:, a])
        dcm = np.maximum(self.dc, 0)
        req = np.where(self.end, 0.0, rt[:, dcm] - self.delay[dcm])
        req[:, e] = T[:, None] - 2 + cap
        if not self.io_timing:
            req[:, self.dc < 0] = 1e9
        slack = req - at[:, self.sc] - wd
        return T, slack

    def update(self, px, pz, cell_x, cell_z, span):
        T, slack = self.sta(px, pz, cell_x, cell_z)
        crit = np.clip(1.0 - slack / (span * T[:, None]), 0.0, 1.0) ** 2
        self.w = 0.6 * self.w + 0.4 * crit
        self.push_weights()
        return T, (crit > 0.25).sum(axis=1)

    def push_weights(self):
        self.tw = torch.tensor(self.w.reshape(-1), dtype=torch.float32, device=self.dev)

    def loss(self, px, pz):
        d = lambda p: torch.sqrt((p[self.tsrc] - p[self.tdst]) ** 2 + 100.0)
        return (self.tw * (d(px) + d(pz))).sum()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("problem")
    ap.add_argument("out")
    ap.add_argument("--iters", type=int, default=1500)
    ap.add_argument("--bins", type=int, default=64, help="bins per axis")
    ap.add_argument("--target-density", type=float, default=0.9,
                    help="allowed padded-area fill per bin (1 = rows full)")
    ap.add_argument("--stop-overflow", type=float, default=0.08)
    ap.add_argument("--pin-w", type=float, default=1.0, help="pin-density weight (0 = off)")
    ap.add_argument("--pin-cap", type=float, default=1.3,
                    help="pin cap per bin as a multiple of the mean pin density at target cell density")
    ap.add_argument("--lr", type=float, default=0.0, help="Adam lr (0 = auto, ~0.3 bin)")
    ap.add_argument("--lam-growth", type=float, default=1.03)
    ap.add_argument("--lam-ratio", type=float, default=0.05,
                    help="initial density weight: this share of |wirelength gradient| / |density gradient|")
    ap.add_argument("--lam-cal", choices=["centred", "clump"], default="centred",
                    help="where the density gradient of that ratio is measured: 'centred' (default) = the larger "
                         "of the starting clump as it stands and the clump moved onto the nearest bin centre; "
                         "'clump' = as it stands only (before 2026-12-10: on an even x even bin grid the clump "
                         "is on a bin corner, feels no force and the weight came out 35-160x too large)")
    ap.add_argument("--seed", type=int, default=0)
    ap.add_argument("--noise", type=float, default=0.02, help="init noise, fraction of area side")
    ap.add_argument("--timing-w", type=float, default=8.0,
                    help="weight of the critical driver->sink distances (0 = off)")
    ap.add_argument("--timing-span", type=float, default=0.2,
                    help="slack window, as a fraction of the period, that counts as critical")
    ap.add_argument("--macro-snap-it", type=int, default=100,
                    help="iteration at which hard macros move to the nearer west/east die edge and "
                         "stay fixed (pins are on their north/south faces; mid-die a macro walls off "
                         "north-south routes); <0 = leave them free")
    ap.add_argument("--via-rt", type=float, default=VIA_RT,
                    help="stacked layers: placement-STA delay of a layer change")
    ap.add_argument("--fm-tol", type=float, default=0.02,
                    help="stacked layers: allowed padded-mass imbalance between layers")
    ap.add_argument("--wall-w", type=float, default=0.0,
                    help="stacked layers with macro bodies inside the stack: weight of the detour of every "
                         "connection that has to leave a body's footprint to change layer, or to go round a "
                         "body in the body's own layer (1 = a block of detour counts as a block of wire; also "
                         "added to placement STA and to the critical arcs at --timing-w). 0 = off: bodies are "
                         "density only (tools/gpl/walls.py)")
    ap.add_argument("--wall-margin", type=float, default=8.0,
                    help="--wall-w: a connection counts as inside a footprint until it reaches this far out of it")
    ap.add_argument("--wall-start-it", type=int, default=100,
                    help="--wall-w: first iteration with the term (the first placement STA is at 100)")
    ap.add_argument("--macro-place", choices=["sa", "push", "pack"], default="push",
                    help="two or more tier macros: 'push' (default) = push overlapping footprints apart "
                         "(the Rust legalizer moves macros that still meet); 'sa' (opt-in) = once placement "
                         "converges, legalize the macros (abacus_legalize's rules), refine them by annealing "
                         "over HPWL + timing, pin them and keep placing the standard cells "
                         "(tools/gpl/macro.py). Opt-in until the cost has a skew term from routed clock "
                         "arrival (docs/macro_placement.md); 'pack' = once placement converges, the macros of "
                         "each plane (under / inside the stack) give way a little under the arrangement gpl "
                         "left until they are legal (tools/gpl/pack.py), are pinned there, and the standard "
                         "cells keep being placed (docs/routing_3d.md 5.9)")
    ap.add_argument("--macro-refine-it", type=int, default=300,
                    help="--macro-place sa / pack: standard-cell iterations after the macros are pinned")
    ap.add_argument("--macro-sa-moves", type=int, default=0, help="macro SA moves (0 = 800 per macro, >= 4000)")
    ap.add_argument("--macro-sa-secs", type=float, default=90.0, help="macro SA time budget")
    ap.add_argument("--macro-hold-w", type=float, default=0.0,
                    help="macro SA: weight of the clock-skew (hold) proxy, worst macro-to-flop skew beyond "
                         "16 rt within 6 comb levels (0 = off)")
    ap.add_argument("--in-rt", type=float, default=None,
                    help="placement-STA input arrival after the flops' clock (default %.0f: inputs at the lever's hold-planned "
                         "delay, flops clocked by distance from the port). With a balanced tree the I/O frame follows the "
                         "tree's clock (signoff.port_clock: tree) and inputs arrive a few rt after the flops' own edge" % IN_RT)
    ap.add_argument("--out-slack", type=float, default=0.0,
                    help="placement-STA: extra rt before output ports are sampled (default 0)")
    ap.add_argument("--io-untimed", action="store_true",
                    help="placement STA times register paths only: input ports never critical, output ports "
                         "not endpoints (route.tree.gpl_io_timing false: with signoff.port_clock tree the I/O is "
                         "timed in the tree's own frame, which the skew schedule places)")
    ap.add_argument("--clock-model", choices=["port", "uniform"], default="port",
                    help="placement-STA clock arrival: Manhattan distance from the clock port / 13.5 "
                         "(port, the routed ordinary clock net) or the same at every flop (uniform, "
                         "route.clock_tree: htree)")
    ap.add_argument("--pin", default=None,
                    help="JSON {cell name: [x, z] or [x, z, layer]}: cells held at these origins (and on "
                         "that layer) for the whole run (experiment: tools/route3d/chain_stack.py)")
    ap.add_argument("--starts", type=int, default=1,
                    help="multi-start: this many placements of the netlist at once, in one batch on the GPU "
                         "(start r is the placement of seed + r x start-stride alone); the one with the best "
                         "placement STA period is written (docs/gpl.md). 1 = off")
    ap.add_argument("--start-stride", type=int, default=1000,
                    help="seed of start r = seed + r x this. 1000 keeps the starts of seeds 1, 2, 3 apart (a "
                         "stride of 1 would give them 7 of 8 starts in common); screen.py --batch uses 1")
    ap.add_argument("--start-lam", default="1",
                    help="--starts: multipliers of lam-ratio that the starts take in turn, e.g. \"1,4\": every "
                         "second start begins with 4x the density weight. Designs differ in the weight they "
                         "want (docs/gpl.md section 1.2); starts that differ in it cover both")
    ap.add_argument("--start-fm", type=int, default=1,
                    help="--starts with stacked layers: 1 (default) = every start has its own layer partition "
                         "(FM seeded as the start); 0 = all share the partition of the seed")
    ap.add_argument("--restarts", type=int, default=0,
                    help="warm restarts after convergence: each one goes back to the best state so far, lowers "
                         "the density weight, resets Adam and anneals the step by a cosine (SGDR), and the "
                         "best state by placement STA period is kept (docs/gpl.md). 0 = off")
    ap.add_argument("--restart-it", type=int, default=120, help="iterations per restart cycle")
    ap.add_argument("--restart-back", type=int, default=60,
                    help="a restart divides the density weight by lam-growth to this power (the growth of this "
                         "many iterations is undone, so cells can pass each other again)")
    ap.add_argument("--restart-noise", type=float, default=0.5,
                    help="a restart moves every standard cell by Gaussian noise of this many bins (basin hopping)")
    ap.add_argument("--restart-from", choices=["best", "own"], default="best",
                    help="--starts with --restarts: every start restarts from the best state of all of them "
                         "(best) or from its own best (own)")
    ap.add_argument("--restart-lr-min", type=float, default=0.1,
                    help="the cosine of a restart cycle ends at this share of the step size")
    ap.add_argument("--stats", default=None,
                    help="write a JSON with, per start: its seed, lambda0, the overflow at iteration 100, the state "
                         "at its own convergence (what one run alone writes) and its best state after every "
                         "restart cycle (tools/gpl/screen.py --batch reads it: N seeds in one process)")
    ap.add_argument("--trace", default=None,
                    help="write a JSON list, one entry per placement STA (every 10 iterations): iteration, and "
                         "per start the period, HPWL, overflow and density weight")
    ap.add_argument("--device", choices=["auto", "cuda", "cpu"], default="auto",
                    help="auto = the GPU if there is one")
    ap.add_argument("--threads", type=int, default=0, help="CPU threads (0 = torch's default)")
    ap.add_argument("--deterministic", type=int, default=1,
                    help="1 (default) = torch's deterministic algorithms: the scatter-adds sum in a fixed order, so "
                         "a seed gives the same placement every time on one machine and torch build; 0 = the "
                         "faster unordered ones (before 2026-12-10: a seed did not repeat on the GPU)")
    ap.add_argument("--compile", action="store_true")
    ap.add_argument("--log-every", type=int, default=50)
    a = ap.parse_args()

    if a.threads > 0:
        torch.set_num_threads(a.threads)
    if a.deterministic:
        torch.use_deterministic_algorithms(True, warn_only=True)
    dev = "cuda" if a.device != "cpu" and torch.cuda.is_available() else "cpu"
    if a.device == "cuda" and dev != "cuda":
        ap.error("--device cuda: no GPU")
    torch.manual_seed(a.seed)
    t0 = time.time()
    D = load(a.problem, dev)
    P = D["P"]
    n = D["n"]  # cells of one placement
    # K placements of the netlist side by side in every tensor: placement r owns
    # cells r * n .. (r + 1) * n - 1, and likewise for pins, nets and density
    # particles. They share nothing, so one objective (the sum) and one Adam place
    # them all independently. K = 1 is the single placement, operation for operation.
    K = max(1, a.starts)
    keep_best = K > 1 or a.restarts > 0
    if keep_best and a.macro_place != "push":
        ap.error(f"--macro-place {a.macro_place} places one placement: not with --starts or --restarts")
    W, Z = float(P["area"]["x"]), float(P["area"]["z"])
    sx, sz = float(P["spacing"]["x"]), float(P["spacing"]["z"])
    pitch = float(P["row_pitch"])
    w, d = D["w"], D["d"]
    pin_cell, pin_off, pin_net, n_nets = D["pin_cell"], D["pin_off"], D["pin_net"], D["n_nets"]
    n_pins = len(pin_cell)
    fixed = pin_cell < 0
    cidx = pin_cell.clamp(min=0)
    movable_pin = (~fixed).float()

    # padded footprint = what the legalizer actually reserves (x: w+spacing,
    # z: one full row pitch; a hard macro reserves its whole body + spacing)
    is_macro = torch.tensor(["macro" in c for c in P["cells"]], device=dev)
    # tier macros (body under the logic tier) block only their riser strips
    tier_keep = {i: c["macro"]["keepout"] for i, c in enumerate(P["cells"])
                 if "macro" in c and c["macro"].get("tier", 0) > 0}
    is_edge_macro = torch.tensor(["macro" in c and i not in tier_keep for i, c in enumerate(P["cells"])],
                                 device=dev)
    # place.row_classes: a cell carries "pitch", the row of its own depth class
    cpitch = torch.tensor([float(c.get("pitch", pitch)) for c in P["cells"]], device=dev)
    mass = torch.where(is_macro, (w + sx) * (d + sz), (w + sx) * cpitch)
    for i, ko in tier_keep.items():
        mass[i] = float(sum((r[2] - r[0] + 1 + sx) * (r[3] - r[1] + 1 + sz) for r in ko))
    tiers = int(P.get("tiers", 1))
    pins = json.load(open(a.pin)) if a.pin else {}
    # pin layer of every macro (place-export decides it: macros in the stack)
    mac_layer = {i: int(c["macro"].get("layer", 0)) for i, c in enumerate(P["cells"]) if "macro" in c}
    # a tier macro on layer t >= 1 has its body in layer t - 1 over its whole footprint:
    # mass of that layer for the partition's balance and for its density map
    body = {i: t - 1 for i, t in mac_layer.items() if t >= 1 and i in tier_keep}
    body_mass = {i: float((w[i] + sx) * (d[i] + sz)) for i in body}

    def partition(seed, log):
        if tiers < 2:
            return [0] * n
        nets_c = [[ci for ci, _ in net["eps"] if ci >= 0] for net in P["nets"]]
        fixed_t = dict(mac_layer)
        fixed_t.update({i: int(pins[c["name"]][2]) for i, c in enumerate(P["cells"])
                        if len(pins.get(c["name"], ())) > 2})
        if tiers == 2:
            return fm.partition(n, nets_c, mass.cpu().tolist(), fixed_t, tol=a.fm_tol, seed=seed, log=log)
        fm_mass = mass.cpu().tolist()
        for j, i in enumerate(body):
            fixed_t[n + j] = body[i]
            fm_mass.append(body_mass[i])
        return fm.partition_k(n + len(body), nets_c, fm_mass, fixed_t, tiers, tol=a.fm_tol, seed=seed, log=log)[:n]

    # layer of every cell, per placement: each start its own FM seed (--start-fm 0: all the first list)
    seed_of = lambda r: a.seed + r * a.start_stride
    parts = [partition(a.seed, lambda m: print(m, flush=True))]
    for r in range(1, K):
        parts.append(partition(seed_of(r), lambda m: None) if a.start_fm and tiers >= 2 else parts[0])
    part = parts[0]
    if tiers > 2 and body:
        print(f"[gpl] macros per pin layer: {[sum(1 for t in mac_layer.values() if t == l) for l in range(tiers)]}"
              f", {len(body)} bodies inside the stack", flush=True)
    # bins must be at least ~2 padded cells wide / 1.5 rows tall, else a single
    # cell overflows its own bin (tiny designs)
    nbx = int(max(2, min(a.bins, W / (2.0 * float((w + sx).mean())))))
    nbz = int(max(2, min(a.bins, Z / (1.5 * pitch))))
    bins = Bins(W, 0.0, Z, nbx, nbz, dev)
    bin_area = bins.bw * bins.bh
    # density particles: a cell bigger than a bin is split into a grid of
    # sub-masses over its padded footprint (one particle per standard cell).
    # pc_fix: the layer of a macro body's particles, -1 = the layer of the cell
    pc_cell, pc_off, pc_mass, pc_fix = [], [], [], []
    wl_, dl_, ml_ = w.cpu().tolist(), d.cpu().tolist(), mass.cpu().tolist()
    for i in range(n):
        if i in tier_keep:
            # particles over each strip, offsets relative to the cell center
            for r in tier_keep[i]:
                rw, rd = r[2] - r[0] + 1 + sx, r[3] - r[1] + 1 + sz
                kx = max(1, math.ceil(rw / bins.bw))
                kz = max(1, math.ceil(rd / bins.bh))
                for ix in range(kx):
                    for iz in range(kz):
                        pc_cell.append(i)
                        pc_off.append((r[0] + (ix + 0.5) / kx * rw - wl_[i] / 2,
                                       r[1] + (iz + 0.5) / kz * rd - dl_[i] / 2))
                        pc_mass.append(rw * rd / (kx * kz))
                        pc_fix.append(-1)
            if i in body:
                # the body: the whole padded footprint, in the layer below the pins
                rw, rd = wl_[i] + sx, dl_[i] + sz
                kx = max(1, math.ceil(rw / bins.bw))
                kz = max(1, math.ceil(rd / bins.bh))
                for ix in range(kx):
                    for iz in range(kz):
                        pc_cell.append(i)
                        pc_off.append(((ix + 0.5) / kx * rw - rw / 2, (iz + 0.5) / kz * rd - rd / 2))
                        pc_mass.append(rw * rd / (kx * kz))
                        pc_fix.append(body[i])
            continue
        kx = max(1, math.ceil((wl_[i] + sx) / bins.bw)) if P["cells"][i].get("macro") else 1
        kz = max(1, math.ceil((dl_[i] + sz) / bins.bh)) if P["cells"][i].get("macro") else 1
        for ix in range(kx):
            for iz in range(kz):
                pc_cell.append(i)
                pc_off.append(((ix + 0.5) / kx * (wl_[i] + sx) - (wl_[i] + sx) / 2,
                               (iz + 0.5) / kz * (dl_[i] + sz) - (dl_[i] + sz) / 2))
                pc_mass.append(ml_[i] / (kx * kz))
                pc_fix.append(-1)
    rep = torch.arange(K, device=dev)[:, None]
    part_t = torch.tensor(parts, dtype=torch.long, device=dev)  # (K, n)
    pc_cell0 = torch.tensor(pc_cell, dtype=torch.long, device=dev)
    pc_fix = torch.tensor(pc_fix, dtype=torch.long, device=dev)
    # one density (and pin-density) map per placement and layer: map r * tiers + layer
    M = K * tiers
    pc_tier = torch.stack([torch.where(pc_fix >= 0, pc_fix, part_t[r][pc_cell0]) for r in range(K)])
    pc_map = (rep * tiers + pc_tier).reshape(-1)
    pc_cell = (pc_cell0[None, :] + rep * n).reshape(-1)
    pc_off = torch.tensor(pc_off, dtype=torch.float32, device=dev).repeat(K, 1)
    pc_mass = torch.tensor(pc_mass, dtype=torch.float32, device=dev).repeat(K)
    cap_mass = a.target_density * bin_area
    total_mass = mass.sum() + sum(body_mass.values())
    util = float(total_mass / (W * Z))
    n_mov_pins = int(movable_pin.sum())
    pin_tier = torch.where(fixed[None, :], torch.zeros_like(cidx)[None, :], part_t[:, cidx])  # (K, pins)
    mov = torch.nonzero(~fixed).flatten()
    mov_all = (mov[None, :] + rep * n_pins).reshape(-1)
    mov_map = (rep * tiers + pin_tier[:, mov]).reshape(-1)
    mov_ones = torch.ones(len(mov_all), device=dev)
    pin_mass = float(mass.mean()) / max(1.0, n_mov_pins / n)
    print(f"[gpl] {n} cells, {n_nets} nets, {n_pins} pins, area {W:.0f}x{Z:.0f}, "
          f"padded util {util:.3f}, bins {nbx}x{nbz}, layers {tiers}, dev {dev}", flush=True)
    if K > 1:
        print(f"[gpl] {K} starts in one batch (seeds {', '.join(str(seed_of(r)) for r in range(min(K, 3)))}"
              f"{', ..' if K > 3 else ''}"
              f"{', each with its own layer partition' if a.start_fm and tiers >= 2 else ''})", flush=True)

    # the K placements' pins, nets and cell boxes, placement after placement
    cidx_a = (cidx[None, :] + rep * n).reshape(-1)
    fixed_a = fixed.repeat(K)
    pin_off_a = pin_off.repeat(K, 1)
    pin_net_a = (pin_net[None, :] + rep * n_nets).reshape(-1)
    pin_rep = rep.expand(K, n_pins).reshape(-1)
    nets_a = K * n_nets
    mac_mask = is_macro.repeat(K)

    # init: centered blob + noise (center = origin + (w/2, d/2))
    cx, cz = [], []
    for r in range(K):
        torch.manual_seed(seed_of(r))
        cx.append(torch.full((n,), W / 2, device=dev) + (torch.rand(n, device=dev) - .5) * a.noise * W)
        cz.append(torch.full((n,), Z / 2, device=dev) + (torch.rand(n, device=dev) - .5) * a.noise * Z)
    pos = torch.stack([torch.cat(cx), torch.cat(cz)], 1).requires_grad_(True)
    half = torch.stack([w / 2, d / 2], 1).repeat(K, 1)
    lim_lo = half
    lim_hi = torch.stack([W - w / 2, Z - d / 2], 1).repeat(K, 1)
    lr = a.lr if a.lr > 0 else 0.3 * bins.bw
    pin_idx0 = [i for i, c in enumerate(P["cells"]) if c["name"] in pins]
    pin_idx = (torch.tensor(pin_idx0, dtype=torch.long, device=dev)[None, :] + rep * n).reshape(-1)
    if pin_idx.numel():
        pin_pos = torch.tensor([pins[P["cells"][i]["name"]][:2] for i in pin_idx0],
                               dtype=pos.dtype, device=dev).repeat(K, 1) + half[pin_idx]
        with torch.no_grad():
            pos[pin_idx] = pin_pos
    opt = torch.optim.Adam([pos], lr=lr, betas=(0.9, 0.99))

    pin_total_cap = None
    in_rt = a.in_rt if a.in_rt is not None else IN_RT
    timing = Timing(D, dev, parts, a.via_rt, a.clock_model == "uniform", in_rt, not a.io_untimed, a.out_slack,
                    reps=K) if a.timing_w > 0 else None
    n_arcs = len(timing.src) if timing is not None else 0
    # macro bodies inside the stack as walls (off: `walls` stays None and nothing below changes);
    # one per placement (its own arc weights)
    walls = None
    wall_on = False
    if a.wall_w > 0 and body:
        walls = []
        for r in range(K):
            if r > 0 and parts[r] is parts[0]:
                walls.append(copy.copy(walls[0]))
                continue
            walls.append(Walls(P, parts[r], body, w, d, dev, a.wall_margin))
            if timing is not None:
                walls[r].link_timing(timing)
        print(f"[gpl] walls: {len(body)} bodies, {walls[0].n - walls[0].n_plane} connections straddle a body's layer, "
              f"{walls[0].n_plane} are in one, weight {a.wall_w}, margin {a.wall_margin}", flush=True)

    def of(t, r, m):
        """Placement r's part of a tensor that holds m items per placement."""
        return t[r * m:(r + 1) * m]

    def np_k(t, m):
        return t.detach().cpu().double().numpy().reshape(K, m)

    def rsum(t):
        """Per placement: the sum of a per-item tensor."""
        return t.sum().reshape(1) if K == 1 else t.reshape(K, -1).sum(1)

    def run_sta(update):
        """Placement STA of all placements: (period per placement, ...)."""
        with torch.no_grad():
            px, pz = pins_xy(pos)
            if walls is not None and wall_on:
                timing.extra = np.stack([walls[r].arc_extra(n_arcs, of(px, r, n_pins), of(pz, r, n_pins),
                                                            of(pos, r, n), BLOCKS_PER_RT) for r in range(K)])
            a_ = [np_k(px, n_pins), np_k(pz, n_pins), np_k(pos[:, 0], n), np_k(pos[:, 1], n)]
        if not update:
            return timing.sta(*a_)
        res = timing.update(*a_, a.timing_span)
        if walls is not None:
            for r in range(K):
                walls[r].set_crit(timing.w[r], a.timing_w)
        return res

    def pins_xy(p):
        base = p[cidx_a] - half[cidx_a]  # origin of owning cell
        xy = torch.where(fixed_a[:, None], pin_off_a, base + pin_off_a)
        return xy[:, 0], xy[:, 1]

    def hpwl_k(px, pz):
        """HPWL per placement."""
        t = 0.0
        for p in (px, pz):
            mx = torch.full((nets_a,), -1e30, device=dev).scatter_reduce(0, pin_net_a, p, "amax")
            mn = torch.full((nets_a,), 1e30, device=dev).scatter_reduce(0, pin_net_a, p, "amin")
            t = t + rsum(mx - mn)
        return t

    def terms(p, gam, lam_d, lam_p):
        """The objective summed over the placements. gam, lam_d, lam_p: one number
        per placement (WA smoothing, density weight, pin-density weight). Also
        returns the WA wirelength (summed), and per placement the overflow and the
        pin overflow, and the pin positions."""
        nonlocal pin_total_cap
        px, pz = pins_xy(p)
        g = gam[0] if K == 1 else torch.tensor(gam, dtype=torch.float32, device=dev)[pin_rep]
        wl = wa_wirelength(px, pz, pin_net_a, nets_a, g)
        with torch.no_grad():
            pp = p[pc_cell].detach() + pc_off
            rho = bins.splat(pp[:, 0], pp[:, 1], pc_mass, pc_map, M)
            phi = bins.poisson(rho)
            ovf = [sum(torch.clamp(rho[r * tiers + t] - cap_mass, min=0).sum() / total_mass for t in range(tiers))
                   for r in range(K)]
            if any(l > 0 for l in lam_p):
                if pin_total_cap is None:
                    # pins per bin if cells were spread at exactly the target density
                    pin_total_cap = a.pin_cap * n_mov_pins / float(total_mass) * cap_mass
                pcn = bins.splat(px[mov_all], pz[mov_all], mov_ones, mov_map, M)
                over = torch.clamp(pcn - pin_total_cap, min=0) * pin_mass
                phi_p = bins.poisson(over)
                pin_ovf = [float(sum(over[r * tiers + t].sum() for t in range(tiers)) / pin_mass / n_mov_pins)
                           for r in range(K)]
            else:
                phi_p, pin_ovf = None, [0.0] * K
        pp = p[pc_cell] + pc_off
        den = rsum(pc_mass * bins.sample(phi, pp[:, 0], pp[:, 1], pc_map))
        loss = wl + (torch.tensor(lam_d, dtype=torch.float32, device=dev) * den).sum()
        if a.timing_w > 0:
            loss = loss + a.timing_w * timing.loss(px, pz)
        if walls is not None and wall_on:
            for r in range(K):
                loss = loss + walls[r].loss(of(px, r, n_pins), of(pz, r, n_pins), of(p, r, n), a.wall_w)
        if phi_p is not None:
            pden = rsum(pin_mass * bins.sample(phi_p, px[mov_all], pz[mov_all], mov_map))
            loss = loss + (torch.tensor(lam_p, dtype=torch.float32, device=dev) * pden).sum()
        return loss, wl, ovf, pin_ovf, px, pz

    # --- lambda calibration: balance gradient norms at start
    gam = [4.0 * bins.bw] * K
    zero_k, one_k = [0.0] * K, [1.0] * K
    p0 = pos.detach().clone().requires_grad_(True)
    _, wl0, _, _, _, _ = terms(p0, gam, zero_k, zero_k)
    g_wl = rsum(torch.autograd.grad(wl0, p0)[0].abs())

    def density_grad(shift):
        q = (pos.detach() + shift).requires_grad_(True)
        l1, wl1, _, _, _, _ = terms(q, gam, one_k, zero_k)
        return rsum(torch.autograd.grad(l1 - wl1, q)[0].abs())

    g_clump = density_grad(torch.zeros(2, device=dev))
    # The density force is the slope of a potential sampled bilinearly between bin
    # centres. A clump that sits on a bin corner (an even number of bins: the die
    # centre) loads the four bins round it alike, the potential between their
    # centres is flat and the clump feels almost no force: the ratio came out
    # 35-160x too large (docs/gpl.md). So the force is also measured with the
    # clump moved onto the nearest bin centre, where every cell feels the field
    # one bin from the clump, and the larger of the two is used. On a grid that is
    # odd on both axes the two are the same measurement.
    bsz = torch.tensor([bins.bw, bins.bh], device=dev)
    with torch.no_grad():
        pp0 = pos.detach()[pc_cell] + pc_off
        if K == 1:
            cen = (pc_mass[:, None] * pp0).sum(0) / pc_mass.sum()
            shift = (torch.floor(cen / bsz) + 0.5) * bsz - cen
            shift_c = shift
        else:
            # every start by its own clump: no start's weight depends on another's noise
            pm = pc_mass.reshape(K, -1, 1)
            cen = (pm * pp0.reshape(K, -1, 2)).sum(1) / pm.sum(1)
            shift_k = (torch.floor(cen / bsz) + 0.5) * bsz - cen
            shift_c = shift_k.repeat_interleave(n, dim=0)
            shift = shift_k[0]
    g_cen = density_grad(shift_c) if a.lam_cal == "centred" else g_clump
    g_d = torch.maximum(g_clump, g_cen)
    lams = [float(g_wl[r] / max(g_d[r], 1e-9)) * a.lam_ratio for r in range(K)]
    lam_mult = [float(v) for v in a.start_lam.split(",")]
    if any(m != 1.0 for m in lam_mult):
        lams = [l * lam_mult[r % len(lam_mult)] for r, l in enumerate(lams)]

    def fk(v, f=".0f"):
        """One number, or for several placements their median and range."""
        v = [float(x) for x in v]
        if K == 1:
            return format(v[0], f)
        return f"{format(float(np.median(v)), f)} ({format(min(v), f)}..{format(max(v), f)})"

    print(f"[gpl] lambda0={float(np.median(lams)):.3e}  setup {time.time()-t0:.1f}s", flush=True)
    print(f"[gpl] density weight: wirelength gradient {fk(g_wl, '.3e')}, density gradient at the start "
          f"{fk(g_clump, '.3e')}, with the clump on a bin centre {fk(g_cen, '.3e')} "
          f"(x{float((g_cen / g_clump.clamp(min=1e-30)).median()):.1f}; shift {shift[0] / bins.bw:+.2f}, "
          f"{shift[1] / bins.bh:+.2f} bins); calibration {a.lam_cal}", flush=True)

    t_start = time.time()
    macro_idx0 = torch.nonzero(is_edge_macro).flatten()
    macro_idx = (macro_idx0[None, :] + rep * n).reshape(-1)
    macro_fix = None
    # several macros: their whole footprints (tier macros: body + riser
    # strips) must stay apart (the legalizer keeps one spacing between them;
    # docs/multi_macro.md). Density only sees a tier macro's strips, so after
    # every step overlapping footprints are pushed apart along the shallower
    # axis (z with one extra row pitch for the legalizer's row snap). With
    # 0-1 macros nothing changes. Macros in the stack (pin layer >= 1) form a
    # second plane: only macros of the same plane have to stay apart.
    all_mac = [i for i, c in enumerate(P["cells"]) if "macro" in c]
    plane = [min(mac_layer.get(i, 0), 1) for i in all_mac]
    sep = None
    if len(all_mac) >= 2:
        sep_hw = [(wl_[i] + 2 * sx) / 2 for i in all_mac]  # 2 spacings: the legalizer clamps x >= sx
        sep_hd = [(dl_[i] + sz + pitch) / 2 for i in all_mac]
        sep_edge = [bool(is_edge_macro[i]) for i in all_mac]
        sep_lo = [(wl_[i] / 2, dl_[i] / 2) for i in all_mac]
        sep_hi = [(W - wl_[i] / 2, Z - dl_[i] / 2) for i in all_mac]

        def sep(p, edge_fixed):
            any_moved = False
            for r in range(K):
                idx = [i + r * n for i in all_mac] if r else all_mac
                q = p[idx].detach().cpu().double().tolist()
                k = len(all_mac)
                mob = [0.0 if (edge_fixed and sep_edge[i]) else 1.0 for i in range(k)]
                moved_any = False
                for _ in range(50):
                    moved = False
                    for i in range(k):
                        for j in range(i + 1, k):
                            if mob[i] + mob[j] == 0 or plane[i] != plane[j]:
                                continue
                            dx, dz = q[j][0] - q[i][0], q[j][1] - q[i][1]
                            ox = sep_hw[i] + sep_hw[j] - abs(dx)
                            oz = sep_hd[i] + sep_hd[j] - abs(dz)
                            if ox <= 0 or oz <= 0:
                                continue
                            ax, o = (0, ox) if ox / W < oz / Z else (1, oz)
                            d = (dx, dz)[ax]
                            s = 1.0 if d > 0 or (d == 0 and i < j) else -1.0
                            fi, fj = mob[i] / (mob[i] + mob[j]), mob[j] / (mob[i] + mob[j])
                            q[i][ax] -= s * o * fi
                            q[j][ax] += s * o * fj
                            moved = True
                    for i in range(k):
                        for ax in (0, 1):
                            q[i][ax] = min(max(q[i][ax], sep_lo[i][ax]), sep_hi[i][ax])
                    if not moved:
                        break
                    moved_any = True
                if moved_any:
                    p[idx] = torch.tensor(q, dtype=p.dtype, device=p.device)
                    any_moved = True
            return any_moved
    # macro legalization + refinement (tools/gpl/macro.py): only with two or
    # more macros, all on the tier (edge macros keep their edge snap)
    mp_on = a.macro_place != "push" and len(all_mac) >= 2 and all(i in tier_keep for i in all_mac)
    mp_fix = None  # pinned macro centres once placed
    mp_end = None  # last iteration once the macros are pinned

    def place_macros(it):
        with torch.no_grad():
            px, pz = pins_xy(pos)
            org = (pos[all_mac] - half[all_mac]).cpu().double().numpy()
        mp = MacroPlacer(P, all_mac, W, Z, sx, sz, pitch, log=lambda m: print(m, flush=True), plane=plane)
        # pack: the macros give way a little under gpl's arrangement, plane by plane, and are
        # pinned there; sa: the slots (one plane) or the packing, then the anneal
        leg = mp.legalize(org[:, 0], org[:, 1]) if a.macro_place == "sa" and len(set(plane)) == 1 else None
        if leg is None:
            leg = mp.pack(org[:, 0], org[:, 1])
        if leg is None:
            print(f"[gpl] it {it}: macro legalization found no slot; macros left to the Rust legalizer", flush=True)
            return None
        X, R = leg
        disp = np.abs(X - org[:, 0]) + np.abs(R * pitch - org[:, 1])
        if a.macro_place == "pack":
            print(f"[gpl] it {it}: {len(all_mac)} macros packed (mean displacement {disp.mean():.0f}, max "
                  f"{disp.max():.0f}); pinned", flush=True)
            cen = np.stack([X + mp.w / 2.0, R * pitch + mp.d / 2.0], 1)
            return torch.tensor(cen, dtype=pos.dtype, device=pos.device)
        arcs = None
        if timing is not None:
            run_sta(True)
            arcs = (timing.src, timing.dst, timing.w[0].copy())
        mp.build_cost(pin_cell.cpu().numpy(), pin_off.cpu().double().numpy(), pin_net.cpu().numpy(), n_nets,
                      px.cpu().double().numpy(), pz.cpu().double().numpy(), arcs, a.timing_w)
        if timing is not None and timing.clk_port is not None and a.macro_hold_w > 0:
            cxy = pos.detach().cpu().double().numpy()
            mp.build_hold(timing.sc, timing.dc, timing.flop, cxy[:, 0], cxy[:, 1],
                          (float(px[timing.clk_port]), float(pz[timing.clk_port])), a.macro_hold_w)
        c0 = mp.total(X, R)
        h0 = mp._hold_cost(range(len(all_mac)), X.astype(float), (R * pitch).astype(float))
        X, R = mp.anneal(X, R, seed=a.seed, moves=a.macro_sa_moves or None, budget_s=a.macro_sa_secs)
        disp2 = np.abs(X - org[:, 0]) + np.abs(R * pitch - org[:, 1])
        print(f"[gpl] it {it}: {len(all_mac)} macros legalized (mean displacement {disp.mean():.0f}, max "
              f"{disp.max():.0f}) and annealed (cost {c0:.0f} -> {mp.total(X, R):.0f}, displacement from gpl "
              f"mean {disp2.mean():.0f}, max {disp2.max():.0f}; skew proxy {h0:.0f} -> "
              f"{mp._hold_cost(range(len(all_mac)), X.astype(float), (R * pitch).astype(float)):.0f}); pinned", flush=True)
        cen = np.stack([X + mp.w / 2.0, R * pitch + mp.d / 2.0], 1)
        return torch.tensor(cen, dtype=pos.dtype, device=pos.device)

    # --- best state per placement (--starts / --restarts): from its convergence on,
    # every placement STA (10 iterations) is a candidate if the placement is as
    # spread as a converged one; the lowest period wins, then the lowest HPWL
    stable = [0] * K
    done = [False] * K
    ovf_ok = [a.stop_overflow * 0.5] * K
    snaps = [None] * K
    trace = []
    last_o = [1.0] * K
    lams0 = list(lams)
    first = [None] * K   # per start: the state at its own convergence (what one run alone writes)
    ovf100 = [None] * K
    cycles = []          # after every restart cycle: the best period and its HPWL per start

    def consider(it, T, o, px, pz, force=False):
        h = [float(v) for v in hpwl_k(px, pz)]
        if a.trace:
            trace.append({"it": it, "sta": None if T is None else [float(v) for v in T], "hpwl": h,
                          "ovf": list(o), "lam": list(lams)})
        if not keep_best:
            return h
        for r in range(K):
            if not (done[r] and o[r] <= ovf_ok[r]) and not (force and snaps[r] is None):
                continue
            sc = float(T[r]) if T is not None else h[r]
            if snaps[r] is None or (sc, h[r]) < (snaps[r]["score"], snaps[r]["hpwl"]):
                snaps[r] = {"score": sc, "hpwl": h[r], "ovf": o[r], "it": it, "lam": lams[r],
                            "pos": of(pos.detach(), r, n).clone(), "part": parts[r],
                            "tw": None if timing is None else timing.w[r].copy(),
                            "mfix": None if macro_fix is None else of(macro_fix, r, len(macro_idx0)).clone()}
        return h

    def consider_now(it, force=False):
        """The state as it stands (after the last step) as a candidate; returns
        per placement the period, the HPWL and the overflow."""
        with torch.no_grad():
            _, _, ovf, _, px, pz = terms(pos, gam, zero_k, zero_k)
            T = run_sta(False)[0] if timing is not None else None
            o = [float(v) for v in ovf]
            return T, consider(it, T, o, px, pz, force), o

    def one_step(it):
        nonlocal wall_on, macro_fix, last_o
        if walls is not None and it >= a.wall_start_it:
            wall_on = True
        T_now = None
        if a.timing_w > 0 and it >= 100 and it % 10 == 0:
            T_now, n_crit = run_sta(True)
            if it % a.log_every == 0:
                print(f"[gpl] it {it:5d}  placement STA period {fk(T_now)}  critical arcs {fk(n_crit)}", flush=True)
        # gamma schedule: wide while overflowing, sharpen as cells spread
        opt.zero_grad(set_to_none=True)
        loss, wl, ovf, pin_ovf, px, pz = terms(pos, gam, lams, [l * a.pin_w for l in lams])
        o = [float(v) for v in ovf]
        if (keep_best or a.trace) and it % 10 == 0 and (T_now is not None or timing is None):
            with torch.no_grad():
                consider(it, T_now, o, px, pz)
        loss.backward()
        opt.step()
        with torch.no_grad():
            pos[:, 0] = torch.max(torch.min(pos[:, 0], lim_hi[:, 0]), lim_lo[:, 0])
            pos[:, 1] = torch.max(torch.min(pos[:, 1], lim_hi[:, 1]), lim_lo[:, 1])
            if macro_idx.numel() and a.macro_snap_it >= 0 and it >= a.macro_snap_it:
                if macro_fix is None:
                    macro_fix = pos[macro_idx].clone()
                    hw = half[macro_idx, 0]
                    lo, hi = hw + sx, W - hw - sx
                    macro_fix[:, 0] = torch.where(macro_fix[:, 0] - lo < hi - macro_fix[:, 0], lo, hi)
                    print(f"[gpl] it {it}: macros fixed at the die edge, centers "
                          f"{macro_fix[: len(macro_idx0)].cpu().tolist()}", flush=True)
                pos[macro_idx] = macro_fix
            if pin_idx.numel():
                pos[pin_idx] = pin_pos
            if mp_fix is not None:
                pos[all_mac] = mp_fix
            elif sep is not None:
                sep(pos, macro_fix is not None)
        for r in range(K):
            # lambda schedule: grow while overflow above target
            if o[r] > a.stop_overflow * 0.5:
                lams[r] *= a.lam_growth
            gam[r] = max(0.5, 2.0 * bins.bw * min(1.0, 0.1 + 3 * o[r])) * 1.0
        if it % a.log_every == 0 or it == a.iters - 1:
            with torch.no_grad():
                h = hpwl_k(px, pz)
            more = "" if K == 1 else (f"  ({K} starts: hpwl {float(h.min()):.0f}..{float(h.max()):.0f}  "
                                      f"ovf {min(o):.3f}..{max(o):.3f})")
            print(f"[gpl] it {it:5d}  hpwl {float(h.median()):12.0f}  ovf {float(np.median(o)):.3f}  "
                  f"pin_ovf {float(np.median(pin_ovf)):.3f}  lam {float(np.median(lams)):.2e}  "
                  f"gamma {float(np.median(gam)):.1f}  t {time.time()-t_start:.1f}s{more}", flush=True)
        if it == 100:
            ovf100[:] = o
        last_o = o
        return o

    it = -1
    for it in range(a.iters + (a.macro_refine_it if mp_on else 0)):
        if mp_end is not None and it > mp_end:
            print(f"[gpl] {a.macro_refine_it} iterations with the macros pinned; stop", flush=True)
            break
        if mp_on and mp_fix is None and mp_end is None and it == a.iters:
            mp_fix = place_macros(it)
            mp_end = it + a.macro_refine_it
            if mp_fix is None:
                break
        o = one_step(it)
        if mp_end is not None:
            continue
        if it > 100 and it % 10 == 0 and (macro_fix is None or it > a.macro_snap_it + 100):
            # require a few more iterations of wl refinement at stable overflow
            newly = []
            for r in range(K):
                if done[r] or not o[r] < a.stop_overflow:
                    continue
                stable[r] += 1
                if stable[r] >= 5:
                    done[r] = True
                    newly.append(r)
                    ovf_ok[r] = max(ovf_ok[r], o[r])
                    who = "" if K == 1 else f"start {r}: "
                    print(f"[gpl] {who}overflow {o[r]:.3f} < {a.stop_overflow} at it {it}; "
                          f"{'stop' if K == 1 else 'converged'}", flush=True)
            if newly and keep_best:
                T, h, o2 = consider_now(it + 1)
                for r in newly:
                    first[r] = {"sta": None if T is None else float(T[r]), "hpwl": h[r], "ovf": o2[r], "it": it + 1}
            if all(done):
                if mp_on:
                    mp_fix = place_macros(it)
                    mp_end = it + a.macro_refine_it
                    if mp_fix is not None:
                        continue
                break

    if keep_best:
        T, h, o2 = consider_now(it + 1, force=True)
        for r in range(K):
            if first[r] is None:  # stopped by --iters
                first[r] = {"sta": None if T is None else float(T[r]), "hpwl": h[r], "ovf": o2[r], "it": it + 1}
        done = [True] * K

        def best_line(tag):
            sc = [s["score"] for s in snaps]
            return (f"[gpl] {tag}: best placement STA period per start {[round(v) for v in sc]}, "
                    f"HPWL {[round(s['hpwl'] / 1e3) for s in snaps]}k, found at it {[s['it'] for s in snaps]}  "
                    f"t {time.time()-t_start:.1f}s")

        print(best_line(f"it {it + 1}, all converged"), flush=True)
        lr_min = a.restart_lr_min * lr
        for c in range(a.restarts):
            # --- warm restart: back to the best state (of all starts, or each start's
            # own), the density weight lowered, noise on the cells, Adam's moments
            # cleared and the step annealed by a cosine over the cycle
            best = min(range(K), key=lambda r: (snaps[r]["score"], snaps[r]["hpwl"]))
            with torch.no_grad():
                for r in range(K):
                    s = snaps[best if a.restart_from == "best" else r]
                    of(pos, r, n).copy_(s["pos"])
                    lams[r] = s["lam"] / a.lam_growth ** a.restart_back
                    gam[r] = max(0.5, 2.0 * bins.bw * min(1.0, 0.1 + 3 * s["ovf"])) * 1.0
                    if timing is not None:
                        timing.w[r] = s["tw"]
                    if macro_fix is not None and s["mfix"] is not None:
                        of(macro_fix, r, len(macro_idx0)).copy_(s["mfix"])
                    if s["part"] is not parts[r]:
                        # the state of a start with another layer partition comes with its layers
                        parts[r] = s["part"]
                        part_t[r] = torch.tensor(parts[r], dtype=torch.long, device=dev)
                        pc_tier[r] = torch.where(pc_fix >= 0, pc_fix, part_t[r][pc_cell0])
                        pin_tier[r] = torch.where(fixed, torch.zeros_like(cidx), part_t[r][cidx])
                        of(pc_map, r, len(pc_cell0)).copy_(r * tiers + pc_tier[r])
                        of(mov_map, r, len(mov)).copy_(r * tiers + pin_tier[r][mov])
                        if timing is not None:
                            timing.set_tiers(parts[r], row=r)
                        if walls is not None:
                            walls[r] = Walls(P, parts[r], body, w, d, dev, a.wall_margin)
                            if timing is not None:
                                walls[r].link_timing(timing)
                if a.restart_noise > 0:
                    # every start draws from its own stream: with --restart-from own a start's
                    # chain of restarts does not depend on the starts beside it
                    noise = torch.empty_like(pos)
                    for r in range(K):
                        gen = torch.Generator(device=dev).manual_seed(1_000_003 * (c + 1) + seed_of(r))
                        of(noise, r, n).copy_(torch.randn((n, 2), generator=gen, device=dev))
                    noise *= a.restart_noise * bsz
                    noise[mac_mask] = 0.0
                    pos.add_(noise)
                    pos[:, 0] = torch.max(torch.min(pos[:, 0], lim_hi[:, 0]), lim_lo[:, 0])
                    pos[:, 1] = torch.max(torch.min(pos[:, 1], lim_hi[:, 1]), lim_lo[:, 1])
                if pin_idx.numel():
                    pos[pin_idx] = pin_pos
            if timing is not None:
                timing.push_weights()
                if walls is not None:
                    for r in range(K):
                        walls[r].set_crit(timing.w[r], a.timing_w)
            opt = torch.optim.Adam([pos], lr=lr, betas=(0.9, 0.99))
            for t in range(a.restart_it):
                it += 1
                for g in opt.param_groups:
                    g["lr"] = lr_min + 0.5 * (lr - lr_min) * (1.0 + math.cos(math.pi * t / a.restart_it))
                one_step(it)
            consider_now(it + 1)
            cycles.append({"sta": [s["score"] for s in snaps], "hpwl": [s["hpwl"] for s in snaps]})
            print(best_line(f"restart {c + 1}/{a.restarts} from {'start ' + str(best) if a.restart_from == 'best' else 'own best'}"),
                  flush=True)
        # every placement back at its best state; the best of them is the result
        pick = min(range(K), key=lambda r: (snaps[r]["score"], snaps[r]["hpwl"]))
        with torch.no_grad():
            for r in range(K):
                of(pos, r, n).copy_(snaps[r]["pos"])
                if snaps[r]["part"] is not parts[r]:
                    parts[r] = snaps[r]["part"]
                    if timing is not None:
                        timing.set_tiers(parts[r], row=r)
        ovf_fin = snaps[pick]["ovf"]
        print(f"[gpl] picked start {pick} (seed {seed_of(pick)}) of {K}, state of it {snaps[pick]['it']}: "
              f"placement STA period {snaps[pick]['score']:.0f}, HPWL {snaps[pick]['hpwl']:.0f}, "
              f"overflow {ovf_fin:.3f}", flush=True)
    else:
        pick = 0
        ovf_fin = last_o[0]
    part = parts[pick]

    with torch.no_grad():
        px, pz = pins_xy(pos)
        h = float(hpwl_k(px, pz)[pick])
        orig = of(pos - half, pick, n).cpu().numpy()
    sta_fin = None
    if timing:
        wall_on = False
        timing.extra = None
        sta_fin = float(run_sta(False)[0][pick])
        print(f"[gpl] placement STA period (dist/{BLOCKS_PER_RT}, skew incl., high excl.): {sta_fin:.0f}", flush=True)
    if body:
        # what the bodies cost this placement, with or without the term (log only)
        wr = (walls[pick] if walls is not None and not (keep_best and a.start_fm)
              else Walls(P, part, body, w, d, dev, a.wall_margin))
        with torch.no_grad():
            pxb, pzb, posb = of(px, pick, n_pins), of(pz, pick, n_pins), of(pos, pick, n)
            (n_c, n_in, forced), (p_c, p_in, p_forced) = wr.stats(pxb, pzb, posb)
            line = (f"[gpl] walls: {n_c} connections straddle a body's layer, {n_in} of them inside its footprint "
                    f"(forced detour {forced:.0f} blocks); {p_c} are in a body's layer, {p_in} of them across its "
                    f"footprint ({p_forced:.0f} blocks)")
            if timing:
                if wr.t_idx is None:
                    wr.link_timing(timing)
                wr.margin = 1.0
                ex = np.zeros((K, n_arcs))
                ex[pick] = wr.arc_extra(n_arcs, pxb, pzb, posb, BLOCKS_PER_RT)
                timing.extra = ex
                line += f", placement STA period with it {float(run_sta(False)[0][pick]):.0f}"
                timing.extra = None
        print(line, flush=True)
    dt = time.time() - t_start
    mem = torch.cuda.max_memory_allocated() / 2**20 if dev == "cuda" else 0
    print(f"[gpl] done: HPWL {h:.0f} overflow {ovf_fin:.3f} iters {it+1} "
          f"time {dt:.1f}s peak GPU mem {mem:.0f} MiB", flush=True)
    out = {"area": P["area"], "hpwl_continuous": h, "gpu_seconds": dt,
           "cells": {nm: [float(orig[i, 0]), float(orig[i, 1])] for i, nm in enumerate(D["names"])}}
    if sta_fin is not None:
        out["placement_sta"] = sta_fin
    if keep_best:
        out["starts"] = K
        out["restarts"] = a.restarts
        out["picked"] = {"start": pick, "seed": seed_of(pick), "it": snaps[pick]["it"],
                         "per_start_sta": [s["score"] for s in snaps]}
    if tiers > 1:
        out["tiers"] = {nm: int(part[i]) for i, nm in enumerate(D["names"])}
    json.dump(out, open(a.out, "w"))
    if a.stats:
        if not keep_best:
            first[0] = {"sta": sta_fin, "hpwl": h, "ovf": ovf_fin, "it": it + 1}
        json.dump({"seed": a.seed, "stride": a.start_stride, "starts": K, "restarts": a.restarts, "bins": [nbx, nbz], "lambda0": lams0,
                   "ovf100": ovf100, "first": first, "cycles": cycles, "pick": pick, "iters": it + 1,
                   "seconds": dt,
                   "best": [{k: s[k] for k in ("score", "hpwl", "ovf", "it")} for s in snaps] if keep_best else None},
                  open(a.stats, "w"))
    if a.trace:
        json.dump(trace, open(a.trace, "w"))


if __name__ == "__main__":
    main()
