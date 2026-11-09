//! Soundness fuzzer for the G1 lattice, run in the real MCHPRS engine
//! (port of the architecture study's `lattice_fuzz.rs`; 0 failures in 4.1M
//! cross-net checks there). Reduced trial counts so `cargo test` takes
//! seconds; `AGNI_LATTICE_FUZZ_TRIALS=N` raises them.
//!
//! Each trial: random nets (lever source on layer 0 + 1..3 sinks) on a
//! 12x12x3 lattice, routed by a sequential BFS Steiner router that uses
//! exactly the template/claim model of `geom`, repeaters planned on flat
//! edges, built in MCHPRS. Each net is then driven alone: every wire of that
//! net must be lit, every wire of every other net must stay at 0, and after
//! release everything must return to 0 (no latch-up). The negative controls
//! (`mutate` 1/2/3, one via rule dropped each) must produce failures.

use super::geom::*;
use super::world::*;
use mchprs_blocks::blocks::Block;
use std::collections::{HashMap, HashSet, VecDeque};

const NI: i32 = 12;
const NJ: i32 = 12;
const NK: i32 = 3;

pub(crate) struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    pub fn range(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn inb(n: N) -> bool {
    n.0 >= 0 && n.0 < NI && n.1 >= 0 && n.1 < NJ && n.2 >= 0 && n.2 < NK
}

struct Router {
    claims: HashMap<P3, Vec<Req>>,
    mutate: u32,
}

impl Router {
    fn tpl(&self, u: N, v: N, k: Mv, net: u32) -> Vec<(P3, Req)> {
        let mut t = vec![];
        move_tpl_m(u, v, k, net, self.mutate, &mut t);
        t
    }
    fn ok(&self, tpl: &[(P3, Req)]) -> bool {
        tpl.iter().all(|(p, r)| compatible(self.claims.get(p).map(|v| v.as_slice()).unwrap_or(&[]), *r))
    }
    fn commit(&mut self, tpl: &[(P3, Req)]) {
        for (p, r) in tpl {
            self.claims.entry(*p).or_default().push(*r);
        }
    }
    fn uncommit(&mut self, tpl: &[(P3, Req)]) {
        for (p, q) in tpl.iter().rev() {
            if let Some(v) = self.claims.get_mut(p) {
                if let Some(i) = v.iter().rposition(|x| x == q) {
                    v.remove(i);
                }
            }
        }
    }
    fn moves(&self, u: N, net: u32, lever: bool, out: &mut Vec<(N, Mv)>) {
        out.clear();
        for (di, dj) in DIRS {
            let v = (u.0 + di, u.1 + dj, u.2);
            if inb(v) && self.ok(&self.tpl(u, v, Mv::Flat, net)) {
                out.push((v, Mv::Flat));
            }
            if lever {
                continue; // a lever cannot drive a staircase diagonal
            }
            let up = (u.0 + di, u.1 + dj, u.2 + 1);
            if inb(up) && self.ok(&self.tpl(u, up, Mv::Up, net)) {
                out.push((up, Mv::Up));
            }
            let dn = (u.0 + di, u.1 + dj, u.2 - 1);
            if inb(dn) && self.ok(&self.tpl(u, dn, Mv::Down, net)) {
                out.push((dn, Mv::Down));
            }
        }
    }
}

struct Net {
    src: N,
    sinks: Vec<N>,
    edges: Vec<(N, N, Mv)>,
    parent: HashMap<N, (N, Mv)>,
    nodes: Vec<N>,
}

fn route_net(r: &mut Router, id: u32, src: N, sinks: &[N]) -> Option<Net> {
    let mut tree: Vec<N> = vec![src];
    let mut tree_set: HashSet<N> = HashSet::new();
    tree_set.insert(src);
    let mut parent: HashMap<N, (N, Mv)> = HashMap::new();
    let mut edges = vec![];
    let mut committed: Vec<(P3, Req)> = vec![];
    let mut mv = Vec::new();
    for &s in sinks {
        if tree_set.contains(&s) {
            continue;
        }
        let mut prev: HashMap<N, (N, Mv)> = HashMap::new();
        let mut q: VecDeque<N> = tree.iter().copied().collect();
        let mut seen: HashSet<N> = tree_set.clone();
        let mut found = false;
        while let Some(u) = q.pop_front() {
            if u == s {
                found = true;
                break;
            }
            r.moves(u, id, u == src, &mut mv);
            for &(v, k) in mv.iter() {
                if seen.insert(v) {
                    prev.insert(v, (u, k));
                    q.push_back(v);
                }
            }
        }
        if !found {
            r.uncommit(&committed);
            return None;
        }
        let mut path = vec![];
        let mut v = s;
        while !tree_set.contains(&v) {
            let (u, k) = prev[&v];
            path.push((u, v, k));
            v = u;
        }
        path.reverse();
        for (u, v, k) in path {
            let t = r.tpl(u, v, k, id);
            if !r.ok(&t) {
                r.uncommit(&committed);
                return None; // path conflicts with itself
            }
            r.commit(&t);
            committed.extend(t);
            parent.insert(v, (u, k));
            tree.push(v);
            tree_set.insert(v);
            edges.push((u, v, k));
        }
    }
    Some(Net { src, sinks: sinks.to_vec(), edges, parent, nodes: tree })
}

fn pick(rng: &mut Rng, taken: &mut HashSet<N>, layer: i32) -> N {
    loop {
        let n = (rng.range(NI as usize) as i32, rng.range(NJ as usize) as i32, layer);
        if taken.insert(n) {
            return n;
        }
    }
}

#[derive(Default, Debug)]
pub(crate) struct FuzzStats {
    nets: usize,
    own_checks: usize,
    foreign_checks: usize,
    opens: usize,
    shorts: usize,
    latches: usize,
    vias: usize,
    reps: usize,
}

fn run(trials: usize, seed: u64, solid: bool, any_layer: bool, mutate: u32) -> FuzzStats {
    let mut st = FuzzStats::default();
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _trial in 0..trials {
        let nnets = 14 + rng.range(8);
        let mut taken: HashSet<N> = HashSet::new();
        let mut specs: Vec<(N, Vec<N>)> = vec![];
        for _ in 0..nnets {
            let s = pick(&mut rng, &mut taken, 0);
            let k = 1 + rng.range(3);
            let mut sinks = vec![];
            for _ in 0..k {
                let l = if any_layer { rng.range(NK as usize) as i32 } else { 0 };
                sinks.push(pick(&mut rng, &mut taken, l));
            }
            specs.push((s, sinks));
        }
        let mut r = Router { claims: HashMap::new(), mutate };
        let mut t = vec![];
        for (i, (s, ks)) in specs.iter().enumerate() {
            node_tpl(*s, i as u32, &mut t);
            for &k in ks {
                node_tpl(k, i as u32, &mut t);
            }
        }
        r.commit(&t);
        let mut order: Vec<usize> = (0..specs.len()).collect();
        for i in (1..order.len()).rev() {
            let j = rng.range(i + 1);
            order.swap(i, j);
        }
        let mut slots: Vec<Option<Net>> = (0..specs.len()).map(|_| None).collect();
        for &i in &order {
            let (s, ks) = &specs[i];
            slots[i] = route_net(&mut r, i as u32, *s, ks);
        }
        // strength planning: repeater on a flat edge once 10 blocks have passed
        let mut rep: HashMap<P3, crate::celllib::Direction> = HashMap::new();
        for slot in slots.iter_mut() {
            let mut good = true;
            let mut mine = vec![];
            if let Some(n) = slot.as_ref() {
                let mut children: HashMap<N, Vec<(N, Mv)>> = HashMap::new();
                for (&v, &(u, k)) in &n.parent {
                    children.entry(u).or_default().push((v, k));
                }
                let mut stack = vec![(n.src, 0i32)];
                while let Some((u, d)) = stack.pop() {
                    if d >= 16 {
                        good = false;
                    }
                    for &(v, k) in children.get(&u).map(|c| c.as_slice()).unwrap_or(&[]) {
                        let mut nd = d + 2;
                        if k == Mv::Flat && d >= 10 {
                            mine.push((edge_block(u, v), rep_facing(u, v)));
                            nd = 1;
                        }
                        stack.push((v, nd));
                    }
                }
            }
            if !good {
                *slot = None;
            } else {
                for (p, f) in mine {
                    rep.insert(p, f);
                }
            }
        }
        // live requirements of the surviving nets
        let mut live: HashMap<P3, Vec<Req>> = HashMap::new();
        let mut own: Vec<Vec<P3>> = vec![vec![]; specs.len()];
        for (i, n) in slots.iter().enumerate() {
            if let Some(n) = n {
                let mut t = vec![];
                node_tpl(n.src, i as u32, &mut t);
                for &k in &n.sinks {
                    node_tpl(k, i as u32, &mut t);
                }
                for &(u, v, k) in &n.edges {
                    move_tpl_m(u, v, k, i as u32, mutate, &mut t);
                    if k != Mv::Flat {
                        st.vias += 1;
                    }
                }
                for (p, q) in t {
                    if matches!(q, Req::Wire(_)) && p != pos(n.src) {
                        own[i].push(p);
                    }
                    let e = live.entry(p).or_default();
                    assert!(compatible(e, q), "router bug: incompatible claims at {:?}: {:?} + {:?}", p, e, q);
                    e.push(q);
                }
                own[i].sort();
                own[i].dedup();
            }
        }
        // build
        let mut sim = LatWorld::new((-2, -2, -2), (2 * NI + 2, 2 * NK + 2, 2 * NJ + 2));
        for (p, reqs) in &live {
            let b = if reqs.iter().any(|q| matches!(q, Req::Wire(_))) {
                match rep.get(p) {
                    Some(&f) => repeater_block(f),
                    None => wire_block(),
                }
            } else if reqs.contains(&Req::Stone) {
                Block::Stone {}
            } else if reqs.contains(&Req::SupportAny) {
                if solid {
                    Block::Stone {}
                } else {
                    Block::Glass {}
                }
            } else {
                continue; // Air / NonSolid: leave empty
            };
            sim.set(*p, b);
        }
        st.reps += rep.len();
        for n in slots.iter().flatten() {
            let p = pos(n.src);
            sim.set((p.0, p.1 - 1, p.2), Block::Stone {});
            sim.set(p, lever_block());
        }
        sim.prime();
        let routed: Vec<usize> = (0..slots.len()).filter(|&i| slots[i].is_some()).collect();
        st.nets += routed.len();
        for &j in &routed {
            for &p in &own[j] {
                if sim.power_at(p) != 0 {
                    st.latches += 1;
                }
            }
        }
        for &i in &routed {
            let src = slots[i].as_ref().unwrap().src;
            sim.lever(pos(src), true);
            for &p in &own[i] {
                st.own_checks += 1;
                if sim.power_at(p) <= 0 {
                    st.opens += 1;
                }
            }
            for &j in &routed {
                if j == i {
                    continue;
                }
                for &p in &own[j] {
                    st.foreign_checks += 1;
                    if sim.power_at(p) != 0 {
                        st.shorts += 1;
                    }
                }
            }
            sim.lever(pos(src), false);
            for &j in &routed {
                for &p in &own[j] {
                    if sim.power_at(p) != 0 {
                        st.latches += 1;
                    }
                }
            }
        }
    }
    st
}

fn trials(default: usize) -> usize {
    std::env::var("AGNI_LATTICE_FUZZ_TRIALS").ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn check_clean(st: &FuzzStats, what: &str) {
    println!("LATTICE_FUZZ {what}: {:?}", st);
    assert!(st.nets > 0 && st.vias > 0 && st.reps > 0, "{what}: fuzz exercised nothing: {:?}", st);
    assert_eq!((st.opens, st.shorts, st.latches), (0, 0, 0), "{what}: lattice templates unsound: {:?}", st);
}

#[test]
fn lattice_fuzz_glass_layer0() {
    check_clean(&run(trials(25), 1, false, false, 0), "glass/layer0");
}

#[test]
fn lattice_fuzz_solid_any_layer() {
    check_clean(&run(trials(25), 2, true, true, 0), "solid/any-layer");
}

#[test]
fn lattice_fuzz_glass_any_layer() {
    check_clean(&run(trials(25), 3, false, true, 0), "glass/any-layer");
}

/// Negative controls: dropping any one via rule must be caught by the checker.
#[test]
fn lattice_fuzz_negative_controls() {
    for m in 1..=3u32 {
        let st = run(trials(5), 7, false, true, m);
        println!("LATTICE_FUZZ mutate={m}: {:?}", st);
        assert!(st.opens + st.shorts + st.latches > 0, "mutation {m} went undetected: {:?}", st);
    }
}
