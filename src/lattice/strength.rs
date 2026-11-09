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
use std::collections::HashMap;

pub fn plan(net: &LNet, t: &Tree) -> Option<Vec<(N, N)>> {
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
        return None;
    }
    let mut reps = vec![];
    let mut stack = vec![(net.src, net.src_strength)];
    while let Some((u, s)) = stack.pop() {
        for &(v, k) in children.get(&u).map(|c| c.as_slice()).unwrap_or(&[]) {
            let nv = need[&v];
            let sv = if k == Mv::Flat && s - 2 < nv {
                reps.push((u, v));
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

/// Pad a clock tree so every sink sees the same repeater count. Bottom-up:
/// each subtree reports its (equal) count; lighter children get extra
/// repeaters on the unbranched chain hanging off their parent edge.
fn equalize(net: &LNet, children: &HashMap<N, Vec<(N, Mv)>>, reps: &mut Vec<(N, N)>) -> Option<()> {
    let mut rep: std::collections::HashSet<(N, N)> = reps.iter().copied().collect();
    let sinks: std::collections::HashSet<N> = net.sinks.iter().map(|s| s.0).collect();
    fn count(
        u: N,
        ch: &HashMap<N, Vec<(N, Mv)>>,
        sinks: &std::collections::HashSet<N>,
        rep: &mut std::collections::HashSet<(N, N)>,
    ) -> Option<i32> {
        let kids = ch.get(&u).cloned().unwrap_or_default();
        if kids.is_empty() {
            return Some(0);
        }
        if sinks.contains(&u) {
            return None; // clock sinks must be leaves
        }
        let mut sub: Vec<(N, Mv, i32)> = vec![];
        for &(v, k) in &kids {
            let c = count(v, ch, sinks, rep)? + rep.contains(&(u, v)) as i32;
            sub.push((v, k, c));
        }
        let target = sub.iter().map(|s| s.2).max().unwrap();
        for &(v, k, c) in &sub {
            let mut missing = target - c;
            // the unbranched chain starting with edge u -> v
            let (mut a, mut b, mut kk) = (u, v, k);
            while missing > 0 {
                if kk == Mv::Flat && !rep.contains(&(a, b)) {
                    rep.insert((a, b));
                    missing -= 1;
                    if missing == 0 {
                        break;
                    }
                }
                let next = ch.get(&b).cloned().unwrap_or_default();
                if next.len() != 1 || sinks.contains(&b) {
                    return None;
                }
                a = b;
                b = next[0].0;
                kk = next[0].1;
            }
        }
        Some(target)
    }
    count(net.src, children, &sinks, &mut rep)?;
    *reps = rep.into_iter().collect();
    Some(())
}

/// Repeater count on the path from the source to each sink.
pub fn path_rep_counts(net: &LNet, t: &Tree) -> Vec<(N, usize)> {
    let reps: std::collections::HashSet<(N, N)> = t.reps.iter().copied().collect();
    net.sinks
        .iter()
        .map(|&(s, _)| {
            let mut c = 0;
            let mut v = s;
            while let Some(&(u, _)) = t.parent.get(&v) {
                if reps.contains(&(u, v)) {
                    c += 1;
                }
                v = u;
            }
            (s, c)
        })
        .collect()
}
