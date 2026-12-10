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

    def splat(self, x, z, m):
        """No-grad bilinear scatter of masses m -> (nz, nx) map."""
        u0, v0, fu, fv = self._idx(x, z)
        out = torch.zeros(self.nz * self.nx, device=self.dev)
        for du, wu in ((0, 1 - fu), (1, fu)):
            for dv, wv in ((0, 1 - fv), (1, fv)):
                idx = (v0 + dv) * self.nx + (u0 + du)
                out.index_add_(0, idx, m * wu * wv)
        return out.view(self.nz, self.nx)

    def sample(self, field, x, z):
        """Differentiable (w.r.t. x, z) bilinear sample of `field`."""
        u0, v0, fu, fv = self._idx(x, z)
        f = field.reshape(-1)
        a = f[v0 * self.nx + u0]
        b = f[v0 * self.nx + u0 + 1]
        c = f[(v0 + 1) * self.nx + u0]
        e = f[(v0 + 1) * self.nx + u0 + 1]
        return (a * (1 - fu) + b * fu) * (1 - fv) + (c * (1 - fu) + e * fu) * fv

    def poisson(self, rho):
        """phi with  lap(phi) = -(rho - mean), Neumann BC (even extension)."""
        r = rho - rho.mean()
        top = torch.cat([r, r.flip(1)], 1)
        ext = torch.cat([top, top.flip(0)], 0)
        ph = torch.fft.ifft2(torch.fft.fft2(ext) * self.inv_k2).real
        return ph[: self.nz, : self.nx]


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
    wire delay): per driver->sink arc criticality for --timing-w."""

    def __init__(self, D, dev, tier=None, via_rt=VIA_RT, uniform_clock=False, in_rt=IN_RT, io_timing=True, out_slack=0.0):
        P = D["P"]
        cells, ports, nets = P["cells"], P["ports"], P["nets"]
        self.n = len(cells)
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
        # layer of every cell, virtual input-port cell n and the clock port on layer 0
        lt = np.zeros(self.n + 1, int) if tier is None else np.append(np.asarray(tier, int), 0)
        self.lt = lt
        self.via_rt = via_rt
        # one via per layer crossed (0 / 1 with two layers)
        self.via = via_rt * np.abs(lt[self.sc] - lt[np.maximum(self.dc, 0)]) * (self.dc >= 0)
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
        self.w = np.zeros(len(src))
        # extra delay per arc (rt), set by --wall-w: detours round macro bodies
        self.extra = None
        self.tsrc = torch.tensor(self.src, device=dev)
        self.tdst = torch.tensor(self.dst, device=dev)
        self.tw = torch.zeros(len(src), device=dev)
        self.dev = dev

    def sta(self, px, pz, cell_x, cell_z):
        wd = (np.abs(px[self.src] - px[self.dst]) + np.abs(pz[self.src] - pz[self.dst])) / BLOCKS_PER_RT + self.via
        if self.extra is not None:
            wd = wd + self.extra
        clk = np.zeros(self.n + 1)
        if self.clk_port is not None and not self.uniform_clock:
            clk[: self.n] = (np.abs(cell_x - px[self.clk_port]) + np.abs(cell_z - pz[self.clk_port])) / BLOCKS_PER_RT
            clk[: self.n] += self.via_rt * self.lt[: self.n]
        at = np.where(self.flop, clk + self.delay, -1e9)
        if not self.io_timing:
            at[self.n] = -1e9
        for a in self.levels:
            np.maximum.at(at, self.dc[a], at[self.sc[a]] + wd[a] + self.delay[self.dc[a]])
        e = np.nonzero(self.end if self.io_timing else self.end & (self.dc >= 0))[0]
        cap = np.where(self.dc[e] >= 0, clk[np.maximum(self.dc[e], 0)], self.out_slack)
        T = float((at[self.sc[e]] + wd[e] - cap).max()) + 2
        rt = np.full(self.n + 1, 1e9)  # required at the cell OUTPUT
        np.minimum.at(rt, self.sc[e], T - 2 + cap - wd[e])
        for a in reversed(self.levels):
            np.minimum.at(rt, self.sc[a], rt[self.dc[a]] - self.delay[self.dc[a]] - wd[a])
        req = np.where(self.end, 0.0, rt[np.maximum(self.dc, 0)] - self.delay[np.maximum(self.dc, 0)])
        req[e] = T - 2 + cap
        if not self.io_timing:
            req[self.dc < 0] = 1e9
        slack = req - at[self.sc] - wd
        return T, slack

    def update(self, px, pz, cell_x, cell_z, span):
        T, slack = self.sta(px, pz, cell_x, cell_z)
        crit = np.clip(1.0 - slack / (span * T), 0.0, 1.0) ** 2
        self.w = 0.6 * self.w + 0.4 * crit
        self.tw = torch.tensor(self.w, dtype=torch.float32, device=self.dev)
        return T, int((crit > 0.25).sum())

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
    ap.add_argument("--wall-fm", type=int, default=0,
                    help="--wall-w: 1 = the layer partition pulls a net cut by an earlier split to adjacent layers "
                         "(terminal propagation), so fewer nets skip a layer and can have a body between their ends; "
                         "0 (default) = the partition is the one without --wall-w. Measured, no gain "
                         "(docs/routing_3d.md 5.6)")
    ap.add_argument("--wall-start-it", type=int, default=100,
                    help="--wall-w: first iteration with the term (the first placement STA is at 100)")
    ap.add_argument("--macro-place", choices=["sa", "push"], default="push",
                    help="two or more tier macros: 'push' (default) = push overlapping footprints apart "
                         "(the Rust legalizer moves macros that still meet); 'sa' (opt-in) = once placement "
                         "converges, legalize the macros (abacus_legalize's rules), refine them by annealing "
                         "over HPWL + timing, pin them and keep placing the standard cells "
                         "(tools/gpl/macro.py). Opt-in until the cost has a skew term from routed clock "
                         "arrival (docs/macro_placement.md)")
    ap.add_argument("--macro-refine-it", type=int, default=300,
                    help="--macro-place sa: standard-cell iterations after the macros are pinned")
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
    ap.add_argument("--compile", action="store_true")
    ap.add_argument("--log-every", type=int, default=50)
    a = ap.parse_args()

    dev = "cuda" if torch.cuda.is_available() else "cpu"
    torch.manual_seed(a.seed)
    t0 = time.time()
    D = load(a.problem, dev)
    P = D["P"]
    n = D["n"]
    W, Z = float(P["area"]["x"]), float(P["area"]["z"])
    sx, sz = float(P["spacing"]["x"]), float(P["spacing"]["z"])
    pitch = float(P["row_pitch"])
    w, d = D["w"], D["d"]
    pin_cell, pin_off, pin_net, n_nets = D["pin_cell"], D["pin_off"], D["pin_net"], D["n_nets"]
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
    if tiers >= 2:
        nets_c = [[ci for ci, _ in net["eps"] if ci >= 0] for net in P["nets"]]
        fixed_t = dict(mac_layer)
        fixed_t.update({i: int(pins[c["name"]][2]) for i, c in enumerate(P["cells"])
                        if len(pins.get(c["name"], ())) > 2})
        if tiers == 2:
            part = fm.partition(n, nets_c, mass.cpu().tolist(), fixed_t, tol=a.fm_tol, seed=a.seed,
                                log=lambda m: print(m, flush=True))
        else:
            fm_mass = mass.cpu().tolist()
            for j, i in enumerate(body):
                fixed_t[n + j] = body[i]
                fm_mass.append(body_mass[i])
            if a.wall_w > 0 and body and a.wall_fm:
                # bodies as walls: fewer nets that skip a layer (fm.py, terminal propagation)
                part = fm.partition_k(n + len(body), nets_c, fm_mass, fixed_t, tiers, tol=a.fm_tol, seed=a.seed,
                                      log=lambda m: print(m, flush=True), terminals=True)[:n]
            else:
                part = fm.partition_k(n + len(body), nets_c, fm_mass, fixed_t, tiers, tol=a.fm_tol, seed=a.seed,
                                      log=lambda m: print(m, flush=True))[:n]
            if body:
                print(f"[gpl] macros per pin layer: {[sum(1 for t in mac_layer.values() if t == l) for l in range(tiers)]}"
                      f", {len(body)} bodies inside the stack", flush=True)
    else:
        part = [0] * n
    cell_tier = torch.tensor(part, dtype=torch.long, device=dev)
    # bins must be at least ~2 padded cells wide / 1.5 rows tall, else a single
    # cell overflows its own bin (tiny designs)
    nbx = int(max(2, min(a.bins, W / (2.0 * float((w + sx).mean())))))
    nbz = int(max(2, min(a.bins, Z / (1.5 * pitch))))
    bins = Bins(W, 0.0, Z, nbx, nbz, dev)
    bin_area = bins.bw * bins.bh
    # density particles: a cell bigger than a bin is split into a grid of
    # sub-masses over its padded footprint (one particle per standard cell)
    pc_cell, pc_off, pc_mass, pc_tier = [], [], [], []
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
                        pc_tier.append(part[i])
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
                        pc_tier.append(body[i])
            continue
        kx = max(1, math.ceil((wl_[i] + sx) / bins.bw)) if P["cells"][i].get("macro") else 1
        kz = max(1, math.ceil((dl_[i] + sz) / bins.bh)) if P["cells"][i].get("macro") else 1
        for ix in range(kx):
            for iz in range(kz):
                pc_cell.append(i)
                pc_off.append(((ix + 0.5) / kx * (wl_[i] + sx) - (wl_[i] + sx) / 2,
                               (iz + 0.5) / kz * (dl_[i] + sz) - (dl_[i] + sz) / 2))
                pc_mass.append(ml_[i] / (kx * kz))
                pc_tier.append(part[i])
    pc_cell = torch.tensor(pc_cell, dtype=torch.long, device=dev)
    pc_tier = torch.tensor(pc_tier, dtype=torch.long, device=dev)
    pc_sel = [pc_tier == t for t in range(tiers)]
    pc_off = torch.tensor(pc_off, dtype=torch.float32, device=dev)
    pc_mass = torch.tensor(pc_mass, dtype=torch.float32, device=dev)
    cap_mass = a.target_density * bin_area
    total_mass = mass.sum() + sum(body_mass.values())
    util = float(total_mass / (W * Z))
    n_mov_pins = int(movable_pin.sum())
    pin_tier = torch.where(fixed, torch.zeros_like(cidx), cell_tier[cidx])
    pin_sel = [(~fixed) & (pin_tier == t) for t in range(tiers)]
    pin_mass = float(mass.mean()) / max(1.0, n_mov_pins / n)
    print(f"[gpl] {n} cells, {n_nets} nets, {len(pin_cell)} pins, area {W:.0f}x{Z:.0f}, "
          f"padded util {util:.3f}, bins {nbx}x{nbz}, layers {tiers}, dev {dev}", flush=True)

    # init: centered blob + noise (center = origin + (w/2, d/2))
    cx = torch.full((n,), W / 2, device=dev) + (torch.rand(n, device=dev) - .5) * a.noise * W
    cz = torch.full((n,), Z / 2, device=dev) + (torch.rand(n, device=dev) - .5) * a.noise * Z
    pos = torch.stack([cx, cz], 1).requires_grad_(True)
    half = torch.stack([w / 2, d / 2], 1)
    lim_lo = half
    lim_hi = torch.stack([W - w / 2, Z - d / 2], 0).T if False else torch.stack([W - w / 2, Z - d / 2], 1)
    lr = a.lr if a.lr > 0 else 0.3 * bins.bw
    pin_idx = torch.tensor([i for i, c in enumerate(P["cells"]) if c["name"] in pins], dtype=torch.long, device=dev)
    if pin_idx.numel():
        pin_pos = torch.tensor([pins[P["cells"][i]["name"]][:2] for i in pin_idx.tolist()],
                               dtype=pos.dtype, device=dev) + half[pin_idx]
        with torch.no_grad():
            pos[pin_idx] = pin_pos
    opt = torch.optim.Adam([pos], lr=lr, betas=(0.9, 0.99))

    pin_total_cap = None
    in_rt = a.in_rt if a.in_rt is not None else IN_RT
    timing = Timing(D, dev, part, a.via_rt, a.clock_model == "uniform", in_rt, not a.io_untimed, a.out_slack) if a.timing_w > 0 else None
    # macro bodies inside the stack as walls (off: `walls` stays None and nothing below changes)
    walls = None
    wall_on = False
    if a.wall_w > 0 and body:
        walls = Walls(P, part, body, w, d, dev, a.wall_margin)
        if timing is not None:
            walls.link_timing(timing)
        print(f"[gpl] walls: {len(body)} bodies, {walls.n - walls.n_plane} connections straddle a body's layer, "
              f"{walls.n_plane} are in one, weight {a.wall_w}, margin {a.wall_margin}", flush=True)

    def run_sta(update):
        with torch.no_grad():
            px, pz = pins_xy(pos)
            if walls is not None and wall_on:
                walls.to_timing(timing, px, pz, pos, BLOCKS_PER_RT)
            a_ = [v.cpu().double().numpy() for v in (px, pz, pos[:, 0], pos[:, 1])]
        if not update:
            return timing.sta(*a_)
        r = timing.update(*a_, a.timing_span)
        if walls is not None:
            walls.from_timing(timing, a.timing_w)
        return r

    def pins_xy(p):
        base = p[cidx] - half[cidx]  # origin of owning cell
        xy = torch.where(fixed[:, None], pin_off, base + pin_off)
        return xy[:, 0], xy[:, 1]

    def terms(p, gamma, lam_d, lam_p):
        nonlocal pin_total_cap
        px, pz = pins_xy(p)
        wl = wa_wirelength(px, pz, pin_net, n_nets, gamma)
        # one density (and pin-density) map per layer: stacked layers share
        # (x, z) but each has its own rows
        with torch.no_grad():
            pp = p[pc_cell].detach() + pc_off
            phis, ovf = [], 0.0
            for sel in pc_sel:
                rho = bins.splat(pp[sel, 0], pp[sel, 1], pc_mass[sel])
                phis.append(bins.poisson(rho))
                ovf = ovf + torch.clamp(rho - cap_mass, min=0).sum() / total_mass
            if lam_p > 0:
                if pin_total_cap is None:
                    # pins per bin if cells were spread at exactly the target density
                    pin_total_cap = a.pin_cap * n_mov_pins / float(total_mass) * cap_mass
                phi_ps, over_sum = [], 0.0
                for sel in pin_sel:
                    pc = bins.splat(px[sel], pz[sel], torch.ones(int(sel.sum()), device=dev))
                    over = torch.clamp(pc - pin_total_cap, min=0) * pin_mass
                    phi_ps.append(bins.poisson(over))
                    over_sum = over_sum + over.sum()
                pin_ovf = float(over_sum / pin_mass / n_mov_pins)
            else:
                phi_ps, pin_ovf = None, 0.0
        pp = p[pc_cell] + pc_off
        den = 0.0
        for sel, phi in zip(pc_sel, phis):
            den = den + (pc_mass[sel] * bins.sample(phi, pp[sel, 0], pp[sel, 1])).sum()
        loss = wl + lam_d * den
        if a.timing_w > 0:
            loss = loss + a.timing_w * timing.loss(px, pz)
        if walls is not None and wall_on:
            loss = loss + walls.loss(px, pz, p, a.wall_w)
        if phi_ps is not None:
            for sel, phi_p in zip(pin_sel, phi_ps):
                loss = loss + lam_p * (pin_mass * bins.sample(phi_p, px[sel], pz[sel])).sum()
        return loss, wl, ovf, pin_ovf, px, pz

    # --- lambda calibration: balance gradient norms at start
    gamma = 4.0 * bins.bw
    p0 = pos.detach().clone().requires_grad_(True)
    _, wl0, _, _, _, _ = terms(p0, gamma, 0.0, 0.0)
    g_wl = torch.autograd.grad(wl0, p0)[0].abs().sum()
    p0 = pos.detach().clone().requires_grad_(True)
    l1, wl1, _, _, _, _ = terms(p0, gamma, 1.0, 0.0)
    g_d = torch.autograd.grad(l1 - wl1, p0)[0].abs().sum()
    lam = float(g_wl / max(g_d, 1e-9)) * 0.05
    lam0 = lam
    print(f"[gpl] lambda0={lam:.3e}  setup {time.time()-t0:.1f}s", flush=True)

    t_start = time.time()
    best = None
    macro_idx = torch.nonzero(is_edge_macro).flatten()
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
            q = p[all_mac].detach().cpu().double().tolist()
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
                p[all_mac] = torch.tensor(q, dtype=p.dtype, device=p.device)
            return moved_any
    # macro legalization + refinement (tools/gpl/macro.py): only with two or
    # more macros, all on the tier (edge macros keep their edge snap)
    mp_on = a.macro_place == "sa" and len(all_mac) >= 2 and all(i in tier_keep for i in all_mac)
    mp_fix = None  # pinned macro centres once placed
    mp_end = None  # last iteration once the macros are pinned

    def place_macros(it):
        with torch.no_grad():
            px, pz = pins_xy(pos)
            org = (pos[all_mac] - half[all_mac]).cpu().double().numpy()
        mp = MacroPlacer(P, all_mac, W, Z, sx, sz, pitch, log=lambda m: print(m, flush=True))
        leg = mp.legalize(org[:, 0], org[:, 1])
        if leg is None:
            print(f"[gpl] it {it}: macro legalization found no slot; macros left to the Rust legalizer", flush=True)
            return None
        X, R = leg
        disp = np.abs(X - org[:, 0]) + np.abs(R * pitch - org[:, 1])
        arcs = None
        if timing is not None:
            run_sta(True)
            arcs = (timing.src, timing.dst, timing.w.copy())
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

    for it in range(a.iters + (a.macro_refine_it if mp_on else 0)):
        if mp_end is not None and it > mp_end:
            print(f"[gpl] {a.macro_refine_it} iterations with the macros pinned; stop", flush=True)
            break
        if mp_on and mp_fix is None and mp_end is None and it == a.iters:
            mp_fix = place_macros(it)
            mp_end = it + a.macro_refine_it
            if mp_fix is None:
                break
        if walls is not None and it >= a.wall_start_it:
            wall_on = True
        if a.timing_w > 0 and it >= 100 and it % 10 == 0:
            T_now, n_crit = run_sta(True)
            if it % a.log_every == 0:
                print(f"[gpl] it {it:5d}  placement STA period {T_now:.0f}  critical arcs {n_crit}", flush=True)
        # gamma schedule: wide while overflowing, sharpen as cells spread
        opt.zero_grad(set_to_none=True)
        loss, wl, ovf, pin_ovf, px, pz = terms(pos, gamma, lam, lam * a.pin_w)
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
                    print(f"[gpl] it {it}: macros fixed at the die edge, centers {macro_fix.cpu().tolist()}", flush=True)
                pos[macro_idx] = macro_fix
            if pin_idx.numel():
                pos[pin_idx] = pin_pos
            if mp_fix is not None:
                pos[all_mac] = mp_fix
            elif sep is not None:
                sep(pos, macro_fix is not None)
        o = float(ovf)
        if it % 5 == 0 or True:
            # lambda schedule: grow while overflow above target
            if o > a.stop_overflow * 0.5:
                lam *= a.lam_growth
        gamma = max(0.5, 2.0 * bins.bw * min(1.0, 0.1 + 3 * o)) * 1.0
        if it % a.log_every == 0 or it == a.iters - 1:
            with torch.no_grad():
                h = float(hpwl(px, pz, pin_net, n_nets))
            print(f"[gpl] it {it:5d}  hpwl {h:12.0f}  ovf {o:.3f}  pin_ovf {pin_ovf:.3f}  "
                  f"lam {lam:.2e}  gamma {gamma:.1f}  t {time.time()-t_start:.1f}s", flush=True)
        if mp_end is not None:
            continue
        if it > 100 and o < a.stop_overflow and it % 10 == 0 and (macro_fix is None or it > a.macro_snap_it + 100):
            # require a few more iterations of wl refinement at stable overflow
            stable = getattr(main, "_stable", 0) + 1
            main._stable = stable
            if stable >= 5:
                print(f"[gpl] overflow {o:.3f} < {a.stop_overflow} at it {it}; stop", flush=True)
                if mp_on:
                    mp_fix = place_macros(it)
                    mp_end = it + a.macro_refine_it
                    if mp_fix is not None:
                        continue
                break

    with torch.no_grad():
        px, pz = pins_xy(pos)
        h = float(hpwl(px, pz, pin_net, n_nets))
        orig = (pos - half).cpu().numpy()
    if timing:
        wall_on = False
        timing.extra = None
        print(f"[gpl] placement STA period (dist/{BLOCKS_PER_RT}, skew incl., high excl.): {run_sta(False)[0]:.0f}", flush=True)
    if body:
        # what the bodies cost this placement, with or without the term (log only)
        wr = walls if walls is not None else Walls(P, part, body, w, d, dev, a.wall_margin)
        with torch.no_grad():
            (n_c, n_in, forced), (p_c, p_in, p_forced) = wr.stats(px, pz, pos)
            line = (f"[gpl] walls: {n_c} connections straddle a body's layer, {n_in} of them inside its footprint "
                    f"(forced detour {forced:.0f} blocks); {p_c} are in a body's layer, {p_in} of them across its "
                    f"footprint ({p_forced:.0f} blocks)")
            if timing:
                if wr.t_idx is None:
                    wr.link_timing(timing)
                wr.margin = 1.0
                wr.to_timing(timing, px, pz, pos, BLOCKS_PER_RT)
                line += f", placement STA period with it {run_sta(False)[0]:.0f}"
                timing.extra = None
        print(line, flush=True)
    dt = time.time() - t_start
    mem = torch.cuda.max_memory_allocated() / 2**20 if dev == "cuda" else 0
    print(f"[gpl] done: HPWL {h:.0f} overflow {float(ovf):.3f} iters {it+1} "
          f"time {dt:.1f}s peak GPU mem {mem:.0f} MiB", flush=True)
    out = {"area": P["area"], "hpwl_continuous": h, "gpu_seconds": dt,
           "cells": {nm: [float(orig[i, 0]), float(orig[i, 1])] for i, nm in enumerate(D["names"])}}
    if tiers > 1:
        out["tiers"] = {nm: int(part[i]) for i, nm in enumerate(D["names"])}
    json.dump(out, open(a.out, "w"))


if __name__ == "__main__":
    main()
