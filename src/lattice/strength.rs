//! Repeater planner for lattice trees.
//!
//! Strength model: a move u -> v (flat or via) is two dust blocks, so
//! s(edge) = s(u) - 1 and s(v) = s(u) - 2. A repeater can sit on any flat
//! edge block; it reads the dust behind it (needs s(u) >= 1) and drives v at
//! 15. Vias cannot hold repeaters. Every dust block must stay >= 1 and every
//! sink must arrive with at least its pin's minimum.
//!
//! `need(v)` = least strength at v that lets its whole subtree be satisfied
//! with repeaters allowed on any flat edge. Top-down, repeaters are placed as
//! late as possible: a flat child gets a repeater only when s(v) - 2 would
//! drop below need(child). Clock nets are then padded so every root-to-sink
//! path carries the same repeater count (dust is 0 rt and every repeater is
//! exactly 1 rt, so skew is 0 by construction).

use super::geom::*;
use super::route::{LNet, Tree};
use std::collections::{HashMap, HashSet};

pub fn plan(net: &LNet, t: &Tree) -> Option<Vec<(N, N, u8)>> {
    let mut children: HashMap<N, Vec<(N, Mv)>> = HashMap::new();
    for (&v, &(u, k)) in &t.parent {
        children.entry(u).or_default().push((v, k));
    }
    let sink_min: HashMap<N, i32> = net.sinks.iter().map(|&(n, m)| (n, m.max(1))).collect();
    // post-order
    let mut order = vec![];
    let mut stack = vec![net.src];
    while let Some(u) = stack.pop() {
        order.push(u);
        for &(v, _) in children.get(&u).map(|c| c.as_slice()).unwrap_or(&[]) {
            stack.push(v);
        }
    }
    let mut need: HashMap<N, i32> = HashMap::new();
    for &u in order.iter().rev() {
        let mut n = sink_min.get(&u).copied().unwrap_or(1);
        for &(v, k) in children.get(&u).map(|c| c.as_slice()).unwrap_or(&[]) {
            let nv = need[&v];
            if nv > 15 {
                if std::env::var("AGNI_LATTICE_DIAG").is_ok() {
                    eprintln!("DIAG strength: net {} needs {} at {:?} (via chain too long)", net.name, nv, v);
                }
                return None;
            }
            let c = match k {
                Mv::Flat => 1,
                _ => nv + 2,
            };
            n = n.max(c);
        }
        need.insert(u, n);
    }
    if net.src_strength < need[&net.src] {
        if std::env::var("AGNI_LATTICE_DIAG").is_ok() {
            eprintln!("DIAG strength: net {} needs {} at source, has {}", net.name, need[&net.src], net.src_strength);
        }
        return None;
    }
    let mut reps: Vec<(N, N, u8)> = vec![];
    let mut stack = vec![(net.src, net.src_strength)];
    while let Some((u, s)) = stack.pop() {
        for &(v, k) in children.get(&u).map(|c| c.as_slice()).unwrap_or(&[]) {
            let nv = need[&v];
            let sv = if k == Mv::Flat && s - 2 < nv {
                reps.push((u, v, 1));
                15
            } else {
                s - 2
            };
            debug_assert!(sv >= nv);
            stack.push((v, sv));
        }
    }
    if net.clock {
        equalize(net, &children, &mut reps)?;
    }
    Some(reps)
}

type RepMap = HashMap<(N, N), u8>;

/// Pad a clock tree so every sink sees the same total repeater delay.
/// Bottom-up: each subtree reports its (equal) delay; lighter children get
/// extra delay-1 repeaters on free flat edges of their chain (recursing into
/// every branch below a branch point). Only when a chain runs out of free
/// flat edges does it raise the delay setting (up to 4 rt) of repeaters on
/// that chain. Dust is 0 rt and a repeater is exactly its delay setting, so
/// the skew is 0 rt by construction.
fn equalize(net: &LNet, children: &HashMap<N, Vec<(N, Mv)>>, reps: &mut Vec<(N, N, u8)>) -> Option<()> {
    let mut rep: RepMap = reps.iter().map(|&(u, v, d)| ((u, v), d)).collect();
    let sinks: HashSet<N> = net.sinks.iter().map(|s| s.0).collect();
    let diag = std::env::var("AGNI_LATTICE_DIAG").is_ok();
    fn count(u: N, ch: &HashMap<N, Vec<(N, Mv)>>, sinks: &HashSet<N>, rep: &mut RepMap, diag: bool) -> Option<i32> {
        let kids = ch.get(&u).cloned().unwrap_or_default();
        if kids.is_empty() {
            return Some(0);
        }
        if sinks.contains(&u) {
            if diag {
                eprintln!("DIAG clock: sink {:?} is not a leaf", u);
            }
            return None; // clock sinks must be leaves
        }
        let mut sub: Vec<(N, Mv, i32)> = vec![];
        for &(v, k) in &kids {
            let c = count(v, ch, sinks, rep, diag)? + rep.get(&(u, v)).copied().unwrap_or(0) as i32;
            sub.push((v, k, c));
        }
        let target = sub.iter().map(|s| s.2).max().unwrap();
        for &(v, k, c) in &sub {
            if target > c && !pad(u, v, k, target - c, ch, sinks, rep) {
                if diag {
                    eprintln!("DIAG clock pad: cannot add {} rt below {:?}->{:?}", target - c, u, v);
                }
                return None;
            }
        }
        Some(target)
    }
    /// Add `missing` rt to every root-to-sink path below edge a -> b.
    fn pad(a: N, b: N, k: Mv, missing: i32, ch: &HashMap<N, Vec<(N, Mv)>>, sinks: &HashSet<N>, rep: &mut RepMap) -> bool {
        let saved = rep.clone();
        let (mut a, mut b, mut k, mut missing) = (a, b, k, missing);
        let mut flat: Vec<(N, N)> = vec![];
        loop {
            if k == Mv::Flat {
                flat.push((a, b));
                if !rep.contains_key(&(a, b)) {
                    rep.insert((a, b), 1);
                    missing -= 1;
                }
            }
            if missing == 0 {
                return true;
            }
            let next = ch.get(&b).cloned().unwrap_or_default();
            if next.is_empty() || sinks.contains(&b) {
                break;
            }
            if next.len() > 1 {
                let before = rep.clone();
                if next.iter().all(|&(c, kk)| pad(b, c, kk, missing, ch, sinks, rep)) {
                    return true;
                }
                *rep = before;
                break;
            }
            a = b;
            b = next[0].0;
            k = next[0].1;
        }
        // out of free flat edges: raise delay settings on this chain
        for e in &flat {
            let d = rep.get_mut(e).unwrap();
            let add = (4 - *d as i32).min(missing);
            *d += add as u8;
            missing -= add;
            if missing == 0 {
                return true;
            }
        }
        *rep = saved;
        false
    }
    count(net.src, children, &sinks, &mut rep, diag)?;
    let mut v: Vec<(N, N, u8)> = rep.into_iter().map(|((u, w), d)| (u, w, d)).collect();
    v.sort();
    *reps = v;
    Some(())
}

/// (sink, repeater count, total repeater delay in rt) from the source.
pub fn path_rep_counts(net: &LNet, t: &Tree) -> Vec<(N, usize, usize)> {
    let reps: HashMap<(N, N), u8> = t.reps.iter().map(|&(u, v, d)| ((u, v), d)).collect();
    net.sinks
        .iter()
        .map(|&(s, _)| {
            let (mut c, mut dl) = (0, 0);
            let mut v = s;
            while let Some(&(u, _)) = t.parent.get(&v) {
                if let Some(&d) = reps.get(&(u, v)) {
                    c += 1;
                    dl += d as usize;
                }
                v = u;
            }
            (s, c, dl)
        })
        .collect()
}
