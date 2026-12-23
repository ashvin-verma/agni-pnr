//! Static timing of a generated macro from its own blocks: a power-flow
//! graph over dust components, repeaters, comparators, torches and solid
//! blocks, with redstone-tick delays on the components (repeater = its
//! delay setting, comparator and torch = 1, dust and solids = 0).
//!
//! Edges (who can change whose output):
//! - dust -> repeater / comparator whose input (rear, or a comparator side)
//!   is that dust; dust -> solid it sits on or touches sideways (weak
//!   power, conservative: also dust that does not point into the solid)
//! - repeater / comparator -> the block at its output side (dust, or a solid
//!   it strong-powers, or a component reading it)
//! - torch -> dust beside / below it, the block above it (strong power)
//! - solid -> components reading it (repeater/comparator input, attached
//!   torch); a strong-powered solid -> every adjacent dust
//! Locking (repeater side inputs) is not an edge: a lock never makes a
//! signal later than the path that carries it, and the latches inside the
//! input flops are entered and left at their pins.
//!
//! Longest / shortest delay between two dust positions is taken over the
//! sub-graph of nodes reachable from the source that reach a target; a
//! cycle there is an error (the caller analyses latch-free sections only).

use super::{BlockPlacement, Pos3};
use anyhow::{bail, Result};
use std::collections::{HashMap, VecDeque};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Wire,
    Solid,
    Rep { input: (i32, i32), delay: i32 },
    Cmp { input: (i32, i32) },
    WallTorch { attach: (i32, i32) },
    Torch,
    Other,
}

fn dir(s: &str) -> (i32, i32) {
    match s {
        "north" => (0, -1),
        "south" => (0, 1),
        "east" => (1, 0),
        "west" => (-1, 0),
        _ => (0, 0),
    }
}

fn prop<'a>(s: &'a str, k: &str) -> Option<&'a str> {
    let i = s.find(&format!("{}=", k))? + k.len() + 1;
    let rest = &s[i..];
    Some(rest.split(|c| c == ',' || c == ']').next().unwrap_or(""))
}

fn kind(s: &str) -> Kind {
    if s.contains("redstone_wire") {
        Kind::Wire
    } else if s.contains("repeater") {
        let d = dir(prop(s, "facing").unwrap_or(""));
        Kind::Rep { input: d, delay: prop(s, "delay").and_then(|v| v.parse().ok()).unwrap_or(1) }
    } else if s.contains("comparator") {
        Kind::Cmp { input: dir(prop(s, "facing").unwrap_or("")) }
    } else if s.contains("redstone_wall_torch") {
        let d = dir(prop(s, "facing").unwrap_or(""));
        Kind::WallTorch { attach: (-d.0, -d.1) }
    } else if s.contains("redstone_torch") {
        Kind::Torch
    } else if s.contains("sandstone") || s == "minecraft:stone" || s.contains("redstone_block") {
        Kind::Solid
    } else {
        Kind::Other
    }
}

type K = (i32, i32, i32);

pub struct Graph {
    /// node id per block position (wires: their dust component's node)
    node_of: HashMap<K, usize>,
    delay: Vec<i32>,
    succ: Vec<Vec<usize>>,
    pred: Vec<Vec<usize>>,
}

impl Graph {
    pub fn build(blocks: &[BlockPlacement]) -> Graph {
        let mut at: HashMap<K, Kind> = HashMap::new();
        for b in blocks {
            at.insert((b.pos.x, b.pos.y, b.pos.z), kind(&b.block));
        }
        let is = |k: K, f: fn(&Kind) -> bool| at.get(&k).map_or(false, f);
        let wire = |k: &Kind| *k == Kind::Wire;
        let solid = |k: &Kind| *k == Kind::Solid;
        // dust components (Builder::check_nets rules)
        let wires: Vec<K> = at.iter().filter(|(_, k)| **k == Kind::Wire).map(|(p, _)| *p).collect();
        let widx: HashMap<K, usize> = wires.iter().enumerate().map(|(i, k)| (*k, i)).collect();
        let mut parent: Vec<usize> = (0..wires.len()).collect();
        fn find(p: &mut [usize], i: usize) -> usize {
            let mut r = i;
            while p[r] != r {
                r = p[r];
            }
            let mut j = i;
            while p[j] != r {
                let n = p[j];
                p[j] = r;
                j = n;
            }
            r
        }
        for (i, &(x, y, z)) in wires.iter().enumerate() {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                if let Some(&j) = widx.get(&(x + dx, y, z + dz)) {
                    let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                    parent[a] = b;
                }
                let up = (x + dx, y + 1, z + dz);
                if let Some(&j) = widx.get(&up) {
                    if !is((x, y + 1, z), solid) {
                        let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                        parent[a] = b;
                    }
                }
            }
        }
        let mut node_of: HashMap<K, usize> = HashMap::new();
        let mut delay: Vec<i32> = Vec::new();
        let mut root_node: HashMap<usize, usize> = HashMap::new();
        for (i, w) in wires.iter().enumerate() {
            let r = find(&mut parent, i);
            let n = *root_node.entry(r).or_insert_with(|| {
                delay.push(0);
                delay.len() - 1
            });
            node_of.insert(*w, n);
        }
        let mut keys: Vec<K> = at.keys().copied().filter(|k| at[k] != Kind::Wire).collect();
        keys.sort();
        for k in keys {
            let d = match at[&k] {
                Kind::Rep { delay, .. } => delay,
                Kind::Cmp { .. } | Kind::WallTorch { .. } | Kind::Torch => 1,
                _ => 0,
            };
            delay.push(d);
            node_of.insert(k, delay.len() - 1);
        }
        let n = delay.len();
        let mut succ: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut strong = vec![false; n];
        let mut edges: Vec<(usize, usize)> = Vec::new();
        let node = |k: K| node_of.get(&k).copied();
        for (&(x, y, z), kd) in &at {
            let me = node_of[&(x, y, z)];
            match *kd {
                Kind::Rep { input, .. } | Kind::Cmp { input } => {
                    let inp = (x + input.0, y, z + input.1);
                    let out = (x - input.0, y, z - input.1);
                    let mut ins = vec![inp];
                    if matches!(kd, Kind::Cmp { .. }) {
                        ins.push((x + input.1, y, z + input.0));
                        ins.push((x - input.1, y, z - input.0));
                    }
                    for p in ins {
                        if let Some(src) = node(p) {
                            match at[&p] {
                                Kind::Wire | Kind::Solid | Kind::WallTorch { .. } | Kind::Torch => edges.push((src, me)),
                                Kind::Rep { input: i2, .. } | Kind::Cmp { input: i2 } => {
                                    // a component whose output side is us
                                    if (p.0 - i2.0, p.1, p.2 - i2.1) == (x, y, z) {
                                        edges.push((src, me));
                                    }
                                }
                                Kind::Other => {}
                            }
                        }
                    }
                    if let Some(dst) = node(out) {
                        match at[&out] {
                            Kind::Wire => edges.push((me, dst)),
                            Kind::Solid => {
                                edges.push((me, dst));
                                strong[dst] = true;
                            }
                            _ => {}
                        }
                    }
                }
                Kind::WallTorch { .. } | Kind::Torch => {
                    let a = match *kd {
                        Kind::WallTorch { attach } => (x + attach.0, y, z + attach.1),
                        _ => (x, y - 1, z),
                    };
                    if let Some(src) = node(a) {
                        edges.push((src, me));
                    }
                    for p in [(x + 1, y, z), (x - 1, y, z), (x, y, z + 1), (x, y, z - 1), (x, y - 1, z)] {
                        if p != a && is(p, wire) {
                            edges.push((me, node_of[&p]));
                        }
                    }
                    let up = (x, y + 1, z);
                    if let Some(dst) = node(up) {
                        match at[&up] {
                            Kind::Solid => {
                                edges.push((me, dst));
                                strong[dst] = true;
                            }
                            Kind::Wire => edges.push((me, dst)),
                            _ => {}
                        }
                    }
                }
                Kind::Solid => {
                    // weak power from dust on top / beside
                    for p in [(x, y + 1, z), (x + 1, y, z), (x - 1, y, z), (x, y, z + 1), (x, y, z - 1)] {
                        if is(p, wire) {
                            edges.push((node_of[&p], me));
                        }
                    }
                }
                _ => {}
            }
        }
        // strong-powered solids feed every adjacent dust
        for (&(x, y, z), kd) in &at {
            if *kd != Kind::Solid || !strong[node_of[&(x, y, z)]] {
                continue;
            }
            let me = node_of[&(x, y, z)];
            for p in [(x + 1, y, z), (x - 1, y, z), (x, y, z + 1), (x, y, z - 1), (x, y + 1, z), (x, y - 1, z)] {
                if is(p, wire) {
                    edges.push((me, node_of[&p]));
                }
            }
        }
        let mut pred: Vec<Vec<usize>> = vec![Vec::new(); n];
        edges.sort();
        edges.dedup();
        for (a, b) in edges {
            if a != b {
                succ[a].push(b);
                pred[b].push(a);
            }
        }
        Graph { node_of, delay, succ, pred }
    }

    fn sub(&self, from: Pos3, to: &[Pos3]) -> Result<(usize, Vec<usize>, Vec<usize>)> {
        let k = |p: Pos3| (p.x, p.y, p.z);
        let Some(&s) = self.node_of.get(&k(from)) else { bail!("macro STA: no block at {:?}", from) };
        let mut tg = Vec::new();
        for t in to {
            match self.node_of.get(&k(*t)) {
                Some(&n) => tg.push(n),
                None => bail!("macro STA: no block at {:?}", t),
            }
        }
        let n = self.delay.len();
        let bfs = |starts: &[usize], adj: &Vec<Vec<usize>>| {
            let mut seen = vec![false; n];
            let mut q: VecDeque<usize> = VecDeque::new();
            for &s in starts {
                seen[s] = true;
                q.push_back(s);
            }
            while let Some(u) = q.pop_front() {
                for &v in &adj[u] {
                    if !seen[v] {
                        seen[v] = true;
                        q.push_back(v);
                    }
                }
            }
            seen
        };
        let f = bfs(&[s], &self.succ);
        let r = bfs(&tg, &self.pred);
        let keep: Vec<bool> = (0..n).map(|i| f[i] && r[i]).collect();
        // Kahn over the kept sub-graph
        let mut indeg = vec![0usize; n];
        for u in 0..n {
            if keep[u] {
                for &v in &self.succ[u] {
                    if keep[v] {
                        indeg[v] += 1;
                    }
                }
            }
        }
        let mut order = Vec::new();
        let mut q: VecDeque<usize> = (0..n).filter(|&u| keep[u] && indeg[u] == 0).collect();
        while let Some(u) = q.pop_front() {
            order.push(u);
            for &v in &self.succ[u] {
                if keep[v] {
                    indeg[v] -= 1;
                    if indeg[v] == 0 {
                        q.push_back(v);
                    }
                }
            }
        }
        let kept = keep.iter().filter(|&&b| b).count();
        if order.len() != kept {
            bail!("macro STA: the path {:?} -> {:?} passes a loop ({} of {} nodes ordered)", from, to, order.len(), kept);
        }
        Ok((s, order, tg))
    }

    /// The longest path from `from` to any of `to`: (a block of each node,
    /// arrival at that node), for debugging a pessimistic bound.
    pub fn critical_path(&self, from: Pos3, to: &[Pos3]) -> Result<Vec<(Pos3, i32)>> {
        let (s, order, tg) = self.sub(from, to)?;
        let n = self.delay.len();
        let mut hi = vec![i32::MIN; n];
        let mut prev = vec![usize::MAX; n];
        hi[s] = self.delay[s];
        for &u in &order {
            if hi[u] == i32::MIN {
                continue;
            }
            for &v in &self.succ[u] {
                if hi[u] + self.delay[v] > hi[v] {
                    hi[v] = hi[u] + self.delay[v];
                    prev[v] = u;
                }
            }
        }
        let mut pos_of = vec![Pos3::new(0, 0, 0); n];
        for (k, &i) in &self.node_of {
            pos_of[i] = Pos3::new(k.0, k.1, k.2);
        }
        let Some(&end) = tg.iter().filter(|&&t| hi[t] != i32::MIN).max_by_key(|&&t| hi[t]) else { return Ok(vec![]) };
        let mut path = Vec::new();
        let mut u = end;
        while u != usize::MAX {
            path.push((pos_of[u], hi[u]));
            u = prev[u];
        }
        path.reverse();
        Ok(path)
    }

    /// (shortest, longest) delay from the dust at `from` to any dust in
    /// `to` (each target separately: min over targets of the shortest, max
    /// of the longest). None if no target is reachable.
    pub fn delays(&self, from: Pos3, to: &[Pos3]) -> Result<Option<(i32, i32)>> {
        let (s, order, tg) = self.sub(from, to)?;
        if order.is_empty() {
            return Ok(None);
        }
        let n = self.delay.len();
        let mut lo = vec![i32::MAX; n];
        let mut hi = vec![i32::MIN; n];
        lo[s] = self.delay[s];
        hi[s] = self.delay[s];
        for &u in &order {
            if hi[u] == i32::MIN {
                continue;
            }
            for &v in &self.succ[u] {
                let (a, b) = (lo[u] + self.delay[v], hi[u] + self.delay[v]);
                lo[v] = lo[v].min(a);
                hi[v] = hi[v].max(b);
            }
        }
        let reach: Vec<usize> = tg.into_iter().filter(|&t| hi[t] != i32::MIN).collect();
        if reach.is_empty() {
            return Ok(None);
        }
        Ok(Some((reach.iter().map(|&t| lo[t]).min().unwrap(), reach.iter().map(|&t| hi[t]).max().unwrap())))
    }
}

impl Graph {
    /// Node of the block at `p` (wires: their dust component).
    pub fn node_at(&self, p: Pos3) -> Option<usize> {
        self.node_of.get(&(p.x, p.y, p.z)).copied()
    }

    pub fn n_nodes(&self) -> usize {
        self.delay.len()
    }

    /// Every path delay (rt, including each entered node's own delay) from
    /// the block at `from` to every node, below `cap`: one bitset of
    /// `cap.div_ceil(64)` words per node. Cycles reachable from `from` are
    /// cut at their DFS back edge: in a cell they come from the conservative
    /// side-dust weak-power edge (a torch's output dust "feeding" its own
    /// attach block), not from real feedback (latches feed back through
    /// locks, which are not edges).
    pub fn delay_sets(&self, from: Pos3, cap: usize) -> Option<Vec<Vec<u64>>> {
        let s = self.node_at(from)?;
        let words = cap.div_ceil(64);
        let n = self.delay.len();
        // iterative DFS: postorder, back edges dropped
        let mut state = vec![0u8; n];
        let mut post = Vec::new();
        let mut tree: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut st = vec![(s, 0usize)];
        state[s] = 1;
        while let Some((u, k)) = st.pop() {
            if k < self.succ[u].len() {
                st.push((u, k + 1));
                let v = self.succ[u][k];
                match state[v] {
                    0 => {
                        state[v] = 1;
                        tree[u].push(v);
                        st.push((v, 0));
                    }
                    2 => tree[u].push(v), // forward / cross edge: keep
                    _ => {}               // back edge: cycle, drop
                }
            } else {
                state[u] = 2;
                post.push(u);
            }
        }
        let mut set = vec![vec![0u64; words]; n];
        let d0 = self.delay[s].max(0) as usize;
        if d0 < cap {
            set[s][d0 / 64] |= 1 << (d0 % 64);
        }
        for &u in post.iter().rev() {
            if set[u].iter().all(|&x| x == 0) {
                continue;
            }
            let src = set[u].clone();
            for &v in &tree[u] {
                let d = self.delay[v].max(0) as usize;
                for (w, &x) in src.iter().enumerate() {
                    let mut x = x;
                    while x != 0 {
                        let t = w * 64 + x.trailing_zeros() as usize + d;
                        x &= x - 1;
                        if t < cap {
                            set[v][t / 64] |= 1 << (t % 64);
                        }
                    }
                }
            }
        }
        Some(set)
    }
}

impl Graph {
    /// Add an edge the block scan does not create (a repeater LOCK: the
    /// locking repeater at `from` decides when the latch at `to` can follow
    /// its input). False if either block is missing.
    pub fn add_edge(&mut self, from: Pos3, to: Pos3) -> bool {
        let (Some(a), Some(b)) = (self.node_at(from), self.node_at(to)) else { return false };
        if a != b && !self.succ[a].contains(&b) {
            self.succ[a].push(b);
            self.pred[b].push(a);
        }
        true
    }

    /// (shortest, longest) arrival at every node on a path from the block at
    /// `from` to any block in `to` (each entered node's own delay included,
    /// as `delays`); `i32::MAX` / `i32::MIN` for every other node. A loop on
    /// such a path is an error (`sub`).
    pub fn arrivals(&self, from: Pos3, to: &[Pos3]) -> Result<(Vec<i32>, Vec<i32>)> {
        let (s, order, _) = self.sub(from, to)?;
        let n = self.delay.len();
        let mut on = vec![false; n];
        for &u in &order {
            on[u] = true;
        }
        let mut lo = vec![i32::MAX; n];
        let mut hi = vec![i32::MIN; n];
        if !on[s] {
            return Ok((lo, hi));
        }
        lo[s] = self.delay[s];
        hi[s] = self.delay[s];
        for &u in &order {
            if hi[u] == i32::MIN {
                continue;
            }
            for &v in &self.succ[u] {
                if on[v] {
                    lo[v] = lo[v].min(lo[u] + self.delay[v]);
                    hi[v] = hi[v].max(hi[u] + self.delay[v]);
                }
            }
        }
        Ok((lo, hi))
    }
}
