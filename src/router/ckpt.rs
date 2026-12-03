//! Hard-pass checkpoint/resume (diag.ckpt_save / diag.ckpt_load, were
//! AGNI_CKPT_SAVE / AGNI_CKPT_LOAD).
//!
//! The hard pass reads tube, band, full-state and cap knobs, so the
//! fingerprint includes `Config::layout_hash` (every placement and route key):
//! a checkpoint is only resumed under the config that produced it. Format: little-endian raw dumps;
//! bool arrays bit-packed, u32 arrays stored sparsely.
use super::*;
use std::io::{Read, Write};

const MAGIC: &[u8; 8] = b"AGNICKP1";

pub(super) fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn bools_as_bytes(v: &[bool]) -> &[u8] {
    // bool is guaranteed to be 1 byte holding 0 or 1
    unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len()) }
}

/// Fingerprint of everything the hard pass reads: grid pre-pass state,
/// endpoints, attempt mask, hard-pass config.
pub(super) fn fingerprint(
    grid: &OccupancyGrid,
    net_endpoints: &[NetEndpoints],
    attempt: &[bool],
    route_first_n: usize,
    config: &RouterConfig,
) -> String {
    let mut h = 0xcbf29ce484222325u64;
    let b = &grid.bounds;
    for v in [b.x0 as i64, b.y0 as i64, b.z0 as i64, b.nx as i64, b.ny as i64, b.nz as i64] {
        h = fnv(h, &v.to_le_bytes());
    }
    for v in &grid.cells {
        h = fnv(h, &v.to_le_bytes());
    }
    let mut hz: Vec<(u32, u32)> = grid.hazard_owner_map.iter().map(|(k, v)| (*k, *v)).collect();
    hz.sort_unstable();
    for (k, v) in hz {
        h = fnv(h, &k.to_le_bytes());
        h = fnv(h, &v.to_le_bytes());
    }
    let mut lv: Vec<Pos3> = grid.lever_cells.iter().copied().collect();
    lv.sort_by_key(|p| (p.x, p.y, p.z));
    for p in lv {
        for c in [p.x, p.y, p.z] {
            h = fnv(h, &c.to_le_bytes());
        }
    }
    for ne in net_endpoints {
        for c in [ne.net_id as i64, ne.source.x as i64, ne.source.y as i64, ne.source.z as i64,
                  ne.source_strength as i64, ne.half_perimeter as i64, ne.sinks.len() as i64] {
            h = fnv(h, &c.to_le_bytes());
        }
        for (p, m) in &ne.sinks {
            for c in [p.x, p.y, p.z, *m] {
                h = fnv(h, &c.to_le_bytes());
            }
        }
    }
    h = fnv(h, bools_as_bytes(attempt));
    // --placement-init (GPU placer): the grid hash above already reflects the
    // resulting placement, but also bind the init file content + refine temp.
    let args: Vec<String> = std::env::args().collect();
    let mut init_desc = String::from("none");
    for (i, a) in args.iter().enumerate() {
        if let Some(p) = a.strip_prefix("--placement-init=").or_else(|| {
            (a == "--placement-init").then(|| args.get(i + 1).map(|s| s.as_str())).flatten()
        }) {
            let ih = std::fs::read(p).map(|b| fnv(0xcbf29ce484222325, &b)).unwrap_or(0);
            init_desc = format!("{}:{:016x}", p, ih);
        }
        if a == "--refine-temp" || a.starts_with("--refine-temp=") {
            init_desc.push_str(&format!(" {}", a));
            if a == "--refine-temp" {
                init_desc.push_str(args.get(i + 1).map(|s| s.as_str()).unwrap_or(""));
            }
        }
    }
    h = fnv(h, init_desc.as_bytes());
    // every layout-deciding config key (route.tube, route.hard_band,
    // route.full_state, ...): a checkpoint never resumes under another config
    h = fnv(h, &crate::config::get().layout_hash().to_le_bytes());
    for c in [route_first_n as i64, config.max_iterations as i64, config.routing_layers as i64,
              config.isolation_gap as i64, config.bend_penalty as i64, config.via_penalty as i64,
              crate::celllib::is_large(net_endpoints.len()) as i64] {
        h = fnv(h, &c.to_le_bytes());
    }
    format!(
        "nets={} grid={}x{}x{} attempted={} first_n={} hash={:016x}",
        net_endpoints.len(), b.nx, b.ny, b.nz,
        attempt.iter().filter(|&&a| a).count(), route_first_n, h
    )
}

struct W(Vec<u8>);
impl W {
    fn u32(&mut self, v: u32) { self.0.extend_from_slice(&v.to_le_bytes()); }
    fn i32(&mut self, v: i32) { self.0.extend_from_slice(&v.to_le_bytes()); }
    fn u64(&mut self, v: u64) { self.0.extend_from_slice(&v.to_le_bytes()); }
    fn pos(&mut self, p: Pos3) { self.i32(p.x); self.i32(p.y); self.i32(p.z); }
    fn bools(&mut self, v: &[bool]) {
        self.u64(v.len() as u64);
        let mut cur = 0u8;
        for (i, &b) in v.iter().enumerate() {
            cur |= (b as u8) << (i & 7);
            if i & 7 == 7 {
                self.0.push(cur);
                cur = 0;
            }
        }
        if v.len() & 7 != 0 {
            self.0.push(cur);
        }
    }
    fn sparse(&mut self, v: &[u32]) {
        self.u64(v.len() as u64);
        let n = v.iter().filter(|&&x| x != 0).count();
        self.u64(n as u64);
        for (i, &x) in v.iter().enumerate() {
            if x != 0 {
                self.u32(i as u32);
                self.u32(x);
            }
        }
    }
    fn rle(&mut self, v: &[u32]) {
        self.u64(v.len() as u64);
        let mut runs: Vec<(u32, u32)> = Vec::new();
        for &x in v {
            match runs.last_mut() {
                Some((val, n)) if *val == x && *n < u32::MAX => *n += 1,
                _ => runs.push((x, 1)),
            }
        }
        self.u64(runs.len() as u64);
        for (val, n) in runs {
            self.u32(val);
            self.u32(n);
        }
    }
    fn poss(&mut self, v: &[Pos3]) {
        self.u64(v.len() as u64);
        for &p in v { self.pos(p); }
    }
}

struct R<'a>(&'a [u8], usize);
impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> &'a [u8] {
        let s = &self.0[self.1..self.1 + n];
        self.1 += n;
        s
    }
    fn u32(&mut self) -> u32 { u32::from_le_bytes(self.take(4).try_into().unwrap()) }
    fn i32(&mut self) -> i32 { self.u32() as i32 }
    fn u64(&mut self) -> u64 { u64::from_le_bytes(self.take(8).try_into().unwrap()) }
    fn pos(&mut self) -> Pos3 { let x = self.i32(); let y = self.i32(); let z = self.i32(); Pos3::new(x, y, z) }
    fn bools(&mut self) -> Vec<bool> {
        let n = self.u64() as usize;
        let bytes = self.take((n + 7) / 8);
        (0..n).map(|i| bytes[i >> 3] >> (i & 7) & 1 == 1).collect()
    }
    fn sparse(&mut self) -> Vec<u32> {
        let n = self.u64() as usize;
        let k = self.u64() as usize;
        let mut v = vec![0u32; n];
        for _ in 0..k {
            let i = self.u32() as usize;
            v[i] = self.u32();
        }
        v
    }
    fn rle(&mut self) -> Vec<u32> {
        let n = self.u64() as usize;
        let k = self.u64() as usize;
        let mut v = Vec::with_capacity(n);
        for _ in 0..k {
            let val = self.u32();
            let c = self.u32() as usize;
            v.resize(v.len() + c, val);
        }
        v
    }
    fn poss(&mut self) -> Vec<Pos3> {
        let n = self.u64() as usize;
        (0..n).map(|_| self.pos()).collect()
    }
}

fn dir_code(d: crate::celllib::Direction) -> u32 {
    use crate::celllib::Direction::*;
    match d { North => 0, South => 1, East => 2, West => 3, Up => 4, Down => 5 }
}
fn dir_from(c: u32) -> crate::celllib::Direction {
    use crate::celllib::Direction::*;
    [North, South, East, West, Up, Down][c as usize]
}

pub(super) fn save(
    path: &str,
    fp: &str,
    grid: &OccupancyGrid,
    routes: &HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: &[bool],
    queue: &std::collections::VecDeque<usize>,
    hard_fail_count: usize,
) -> std::io::Result<usize> {
    let mut w = W(Vec::new());
    w.0.extend_from_slice(MAGIC);
    w.u64(fp.len() as u64);
    w.0.extend_from_slice(fp.as_bytes());
    w.rle(&grid.cells);
    let mut hz: Vec<(u32, u32)> = grid.hazard_owner_map.iter().map(|(k, v)| (*k, *v)).collect();
    hz.sort_unstable();
    w.u64(hz.len() as u64);
    for (k, v) in hz {
        w.u32(k);
        w.u32(v);
    }
    let mut fz: Vec<u32> = grid.frozen.iter().copied().collect();
    fz.sort_unstable();
    w.u64(fz.len() as u64);
    for f in fz { w.u32(f); }
    assert!(grid.corridor_sinks.is_empty(), "checkpoint must precede corridor claims");
    w.poss(&[]);
    let mut ids: Vec<&NetId> = routes.keys().collect();
    ids.sort_unstable();
    w.u64(ids.len() as u64);
    for id in ids {
        w.u32(*id);
        let paths = &routes[id];
        w.u64(paths.len() as u64);
        for rp in paths {
            w.poss(&rp.cells);
            w.poss(&rp.claims);
            w.i32(rp.start_strength);
            w.i32(rp.sink_min);
            w.u64(rp.repeaters.len() as u64);
            for r in &rp.repeaters {
                w.pos(r.pos);
                w.u32(dir_code(r.facing));
                w.u32(r.delay as u32);
            }
        }
    }
    w.bools(fully_routed);
    w.u64(queue.len() as u64);
    for &q in queue { w.u64(q as u64); }
    w.u64(hard_fail_count as u64);
    let n = w.0.len();
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    f.write_all(&w.0)?;
    f.flush()?;
    Ok(n)
}

/// Restores state into the given structures. Err(msg) on mismatch/corruption.
pub(super) fn load(
    path: &str,
    fp: &str,
    grid: &mut OccupancyGrid,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    fully_routed: &mut Vec<bool>,
    queue: &mut std::collections::VecDeque<usize>,
) -> Result<usize, String> {
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .and_then(|mut f| f.read_to_end(&mut buf))
        .map_err(|e| format!("cannot read checkpoint {}: {}", path, e))?;
    if buf.len() < 16 || &buf[..8] != MAGIC {
        return Err(format!("{} is not an agni checkpoint", path));
    }
    let mut r = R(&buf, 8);
    let n = r.u64() as usize;
    let saved_fp = String::from_utf8_lossy(r.take(n)).to_string();
    if saved_fp != fp {
        return Err(format!(
            "checkpoint {} does not match this run (different placement/spacing/sample/config?)\n  checkpoint: {}\n  this run:   {}",
            path, saved_fp, fp
        ));
    }
    grid.cells = r.rle();
    let nh = r.u64() as usize;
    grid.hazard_owner_map = (0..nh).map(|_| { let k = r.u32(); (k, r.u32()) }).collect();
    let n = r.u64() as usize;
    for _ in 0..n {
        let f = r.u32();
        grid.freeze(f); // keeps frozen_bm in sync
    }
    // corridor state is empty at the checkpoint point (populated after it,
    // config-dependently); asserted on save, nothing to restore.
    assert!(r.poss().is_empty());
    let nr = r.u64() as usize;
    routes.clear();
    for _ in 0..nr {
        let id = r.u32();
        let np = r.u64() as usize;
        let mut paths = Vec::with_capacity(np);
        for _ in 0..np {
            let cells = r.poss();
            let claims = r.poss();
            let start_strength = r.i32();
            let sink_min = r.i32();
            let nrep = r.u64() as usize;
            let mut repeaters = Vec::with_capacity(nrep);
            for _ in 0..nrep {
                let pos = r.pos();
                let facing = dir_from(r.u32());
                let delay = r.u32() as u8;
                repeaters.push(RepeaterPlacement { pos, facing, delay });
            }
            paths.push(RoutedPath { cells, claims, start_strength, sink_min, repeaters });
        }
        routes.insert(id, paths);
    }
    *fully_routed = r.bools();
    let nq = r.u64() as usize;
    *queue = (0..nq).map(|_| r.u64() as usize).collect();
    Ok(r.u64() as usize)
}
