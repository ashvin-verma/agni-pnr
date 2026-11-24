//! Parallel hard pass: speculative search against an immutable snapshot,
//! in-order commit with read-region validation. See `route_hard_pass`.
//!
//! Search/commit split:
//! * SEARCH = `route_net` run on a `SpecGrid` (copy-on-write overlay over the
//!   shared `&OccupancyGrid` snapshot, per-worker `AstarScratch`). It never
//!   writes the live grid; its would-be writes land in the overlay (so later
//!   branches of the same multi-sink net see earlier ones, exactly as in the
//!   sequential code) and in an ordered op log.
//! * COMMIT = replay the op log (`mark` / `mark_claim`) on the live grid in
//!   net order.
//!
//! Soundness: a search reads grid cells only inside the union of its A*
//! windows (+1 cell x/z neighbour margin for passability/headroom/support
//! reads; y is whole-column) and the dead-pocket ball. That x/z rectangle is
//! recorded (`note_read_rect`). A speculative result is committed only if no
//! earlier commit of the same batch wrote (x,z) inside that rectangle;
//! otherwise the net is re-searched on the live grid. Non-grid inputs are
//! immutable during the hard pass (corridor/lever/frozen tables, config,
//! `ne`); thread-local diagnostics are captured per search and replayed.
use super::*;

#[derive(Default)]
pub(super) struct IdxHasher(u64);
impl std::hash::Hasher for IdxHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x100000001b3);
        }
    }
    fn write_usize(&mut self, i: usize) {
        self.0 = (i as u64).wrapping_mul(0x9E3779B97F4A7C15);
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum SpecOp {
    Mark(Pos3),
    Claim(Pos3),
}

/// Copy-on-write overlay (full packed cell words) over a grid snapshot.
pub(super) struct SpecGrid<'a> {
    base: &'a OccupancyGrid,
    ov: HashMap<usize, u32, std::hash::BuildHasherDefault<IdxHasher>>,
    ops: Vec<SpecOp>,
    /// inclusive x/z rectangle covering every cell this search may read
    rect: [i32; 4],
    /// tube searches' read tiles (AGNI_SPEC_TILES=1); reads = rect + tiles
    tiles: Vec<TileMask>,
    tile_mode: bool,
}

impl<'a> SpecGrid<'a> {
    fn new(base: &'a OccupancyGrid) -> Self {
        Self {
            base,
            ov: HashMap::default(),
            ops: Vec::new(),
            rect: [i32::MAX, i32::MIN, i32::MAX, i32::MIN],
            tiles: Vec::new(),
            tile_mode: spec_tiles(),
        }
    }
}

impl GridView for SpecGrid<'_> {
    #[inline(always)]
    fn base(&self) -> &OccupancyGrid {
        self.base
    }
    #[inline(always)]
    fn word(&self, i: usize) -> u32 {
        if self.ov.is_empty() {
            return self.base.cells[i];
        }
        match self.ov.get(&i) {
            Some(&w) => w,
            None => self.base.cells[i],
        }
    }
    fn mark(&mut self, pos: Pos3, net_id: NetId) {
        self.ops.push(SpecOp::Mark(pos));
        if let Some(idx) = self.base.bounds.index(pos) {
            let w = self.word(idx);
            let code = net_to_occ(net_id);
            assert!(code < OCC_SUPPORT_BLOCKER, "net id exceeds packed occ range");
            self.ov
                .insert(idx, (w & !OCC_MASK & !F_CLAIMED) | code | F_IS_WIRE);
        }
        let below = Pos3::new(pos.x, pos.y - 1, pos.z);
        if let Some(bidx) = self.base.bounds.index(below) {
            if self.occ(bidx) == 0 {
                let w = self.word(bidx);
                self.ov.insert(bidx, (w & !OCC_MASK) | OCC_SUPPORT_BLOCKER);
            }
        }
    }
    fn mark_claim(&mut self, pos: Pos3, net_id: NetId) {
        self.ops.push(SpecOp::Claim(pos));
        if let Some(idx) = self.base.bounds.index(pos) {
            if self.occ(idx) == 0 {
                let w = self.word(idx);
                let code = net_to_occ(net_id);
                assert!(code < OCC_SUPPORT_BLOCKER, "net id exceeds packed occ range");
                self.ov.insert(idx, (w & !OCC_MASK) | code | F_CLAIMED);
            }
        }
    }
    fn note_read_rect(&mut self, x0: i32, x1: i32, z0: i32, z1: i32) {
        self.rect[0] = self.rect[0].min(x0);
        self.rect[1] = self.rect[1].max(x1);
        self.rect[2] = self.rect[2].min(z0);
        self.rect[3] = self.rect[3].max(z1);
    }
    fn tile_reads(&self) -> bool {
        self.tile_mode
    }
    fn note_read_tiles(&mut self, m: TileMask) {
        self.tiles.push(m);
    }
}

/// AGNI_SPEC_TILES=1: tube searches record their reads as tile sets, so a
/// long net's speculation conflicts only with writes inside its tube, and
/// long nets become eligible for speculation by estimated tube volume.
fn spec_tiles() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| std::env::var("AGNI_SPEC_TILES").map(|v| v == "1").unwrap_or(false))
}

pub(super) struct SpecResult {
    ok: bool,
    paths: Vec<RoutedPath>,
    ops: Vec<SpecOp>,
    rect: [i32; 4],
    tiles: Vec<TileMask>,
    fails: Vec<SinkFail>,
}

/// Read-only search of one hard-pass net against an immutable snapshot.
fn speculate_net(
    base: &OccupancyGrid,
    astar: &mut AstarScratch,
    ne: &NetEndpoints,
    config: &RouterConfig,
    bounded_fallback: bool,
) -> SpecResult {
    DIAG_FAILS.with(|c| *c.borrow_mut() = Some(Vec::new()));
    let mut g = SpecGrid::new(base);
    let mut routes: HashMap<NetId, Vec<RoutedPath>> = HashMap::new();
    let (ok, _) = route_net(&mut g, astar, ne, config, &mut routes, None, bounded_fallback);
    let fails = DIAG_FAILS.with(|c| c.borrow_mut().take().unwrap_or_default());
    SpecResult {
        ok,
        paths: routes.remove(&ne.net_id).unwrap_or_default(),
        ops: g.ops,
        rect: g.rect,
        tiles: g.tiles,
        fails,
    }
}

/// AGNI_NET_RETRY=1 (docs/routing_plan_long_nets.md change 4a): a multi-sink
/// net that fails some sinks in the hard pass is re-searched with its failed
/// sinks first; the attempt with fewer failed sinks is committed.
pub(super) fn net_retry() -> bool {
    static E: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *E.get_or_init(|| std::env::var("AGNI_NET_RETRY").map(|v| v == "1").unwrap_or(false))
}

/// Write-through view of the live grid that journals every cell word it
/// changes, so a whole `route_net` can be rolled back exactly (support solids
/// included, unlike `rip_net`). Reads go straight to the grid: full speed.
pub(super) struct JournalGrid<'a> {
    pub(super) g: &'a mut OccupancyGrid,
    pub(super) log: Vec<(usize, u32)>,
}

impl JournalGrid<'_> {
    pub(super) fn save(&mut self, pos: Pos3) {
        if let Some(i) = self.g.bounds.index(pos) {
            self.log.push((i, self.g.cells[i]));
        }
    }
    pub(super) fn rollback(&mut self) {
        while let Some((i, w)) = self.log.pop() {
            self.g.cells[i] = w;
        }
    }
}

impl GridView for JournalGrid<'_> {
    #[inline(always)]
    fn base(&self) -> &OccupancyGrid {
        self.g
    }
    #[inline(always)]
    fn word(&self, i: usize) -> u32 {
        self.g.cells[i]
    }
    fn mark(&mut self, pos: Pos3, net_id: NetId) {
        self.save(pos);
        self.save(Pos3::new(pos.x, pos.y - 1, pos.z));
        self.g.mark(pos, net_id);
    }
    fn mark_claim(&mut self, pos: Pos3, net_id: NetId) {
        self.save(pos);
        self.g.mark_claim(pos, net_id);
    }
}

/// One journaled hard-pass `route_net`: (ok, paths, failed sinks).
fn route_net_journaled(
    j: &mut JournalGrid,
    astar: &mut AstarScratch,
    ne: &NetEndpoints,
    config: &RouterConfig,
    bounded_fallback: bool,
) -> (bool, Vec<RoutedPath>, Vec<SinkFail>) {
    DIAG_FAILS.with(|c| *c.borrow_mut() = Some(Vec::new()));
    let mut r: HashMap<NetId, Vec<RoutedPath>> = HashMap::new();
    let (ok, _) = route_net(j, astar, ne, config, &mut r, None, bounded_fallback);
    let fails = DIAG_FAILS.with(|c| c.borrow_mut().take().unwrap_or_default());
    (ok, r.remove(&ne.net_id).unwrap_or_default(), fails)
}

/// Hard-pass `route_net` on the live grid with the failed-sinks-first retry.
/// The first attempt is journaled; if it fails some sinks, it is rolled back
/// and the net is re-routed with the failed sinks first. If that is not
/// strictly better it is rolled back too and the first attempt is re-run
/// (deterministic on the identical grid). Without AGNI_NET_RETRY, or for
/// single-sink nets, this is plain `route_net`.
pub(super) fn route_net_retrying(
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    ne: &NetEndpoints,
    config: &RouterConfig,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    bounded_fallback: bool,
) -> bool {
    if !net_retry() || !bounded_fallback || ne.sinks.len() < 2 {
        return route_net(grid, astar, ne, config, routes, None, bounded_fallback).0;
    }
    let saved = DIAG_FAILS.with(|c| c.borrow_mut().take());
    let mut j = JournalGrid { g: grid, log: Vec::new() };
    let (mut ok, mut paths, mut fails) =
        route_net_journaled(&mut j, astar, ne, config, bounded_fallback);
    if !ok && !fails.is_empty() {
        prof::add(&prof::RETRY_RUNS, 1);
        let n_first = fails.len();
        let failed: HashSet<Pos3> = fails.iter().map(|f| f.sink).collect();
        j.rollback();
        SINK_FIRST.with(|c| *c.borrow_mut() = Some(failed));
        let second = route_net_journaled(&mut j, astar, ne, config, bounded_fallback);
        SINK_FIRST.with(|c| *c.borrow_mut() = None);
        if second.0 || second.2.len() < n_first {
            prof::add(&prof::RETRY_WINS, 1);
            if second.0 {
                prof::add(&prof::RETRY_FIXED, 1);
            }
            (ok, paths, fails) = second;
        } else {
            j.rollback();
            (ok, paths, fails) = route_net_journaled(&mut j, astar, ne, config, bounded_fallback);
        }
    }
    DIAG_FAILS.with(|c| *c.borrow_mut() = saved);
    if !paths.is_empty() {
        routes.entry(ne.net_id).or_default().extend(paths);
    }
    DIAG_FAILS.with(|c| {
        if let Some(v) = c.borrow_mut().as_mut() {
            v.extend(fails);
        }
    });
    ok
}

/// Worker count. AGNI_THREADS overrides. Default: min(cpus/2, 8). Each
/// worker's `AstarScratch` is pooled per search (a few MB, proportional to one
/// search's footprint, not the chip), so memory no longer limits the count;
/// half the logical CPUs leaves headroom for the main thread / other work and
/// speculation hit-rate falls off past ~8 workers (more conflict re-runs).
pub(super) fn par_threads() -> usize {
    if let Some(n) = std::env::var("AGNI_THREADS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
    {
        return n.max(1);
    }
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    (cpus / 2).clamp(1, 8)
}

/// Heuristic only (never affects results): nets whose search windows are
/// huge are expensive and nearly always conflict, so route them directly
/// instead of speculating.
fn spec_eligible(grid: &OccupancyGrid, ne: &NetEndpoints) -> bool {
    let (mut x0, mut x1, mut z0, mut z1) = (ne.source.x, ne.source.x, ne.source.z, ne.source.z);
    for (s, _) in &ne.sinks {
        x0 = x0.min(s.x);
        x1 = x1.max(s.x);
        z0 = z0.min(s.z);
        z1 = z1.max(s.z);
    }
    let m = WINDOW_MARGIN_LARGE as i64;
    let dx = (x1 - x0) as i64 + 2 * m + 1;
    let dz = (z1 - z0) as i64 + 2 * m + 1;
    let ny = grid.bounds.ny as i64;
    if dx * dz * ny <= 6_000_000 {
        return true;
    }
    let tc = tube_cfg();
    if !(spec_tiles() && tc.on) {
        return false;
    }
    // estimated read volume with tubes: long sinks read a tube of
    // (2*dilate+1) tiles across along their length, short ones a margin-16
    // window (distances measured from the source: an upper bound for the
    // nearest-tree distance the router actually uses)
    let (t, w) = (tc.tile as i64, 2 * tc.dilate as i64 + 1);
    let ms = WINDOW_MARGIN_SMALL as i64;
    let mut est = 0i64;
    for (s, _) in &ne.sinks {
        let d = manhattan(&ne.source, s) as i64;
        if d >= tc.min_dist as i64 {
            est += (d / t + 1 + 2 * tc.dilate as i64) * w * t * t * ny;
        } else {
            let ddx = (s.x - ne.source.x).abs() as i64 + 2 * ms + 1;
            let ddz = (s.z - ne.source.z).abs() as i64 + 2 * ms + 1;
            est += ddx * ddz * ny;
        }
    }
    est <= 6_000_000
}

/// Hard pass over `order` (net indices in routing order). Bit-identical to
/// routing them sequentially: batches of nets are searched in parallel on
/// the batch-start snapshot, then committed strictly in order; a net's
/// speculative result is used only if no earlier commit of the batch wrote
/// inside its read rectangle, otherwise it is re-searched on the live grid.
/// `on_done(idx, ok)` is called for every net in order.
#[allow(clippy::too_many_arguments)]
pub(super) fn route_hard_pass(
    grid: &mut OccupancyGrid,
    astar: &mut AstarScratch,
    net_endpoints: &[NetEndpoints],
    order: &[usize],
    config: &RouterConfig,
    routes: &mut HashMap<NetId, Vec<RoutedPath>>,
    bounded_fallback: bool,
    threads: usize,
    on_done: &mut dyn FnMut(usize, bool),
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let verify = std::env::var("AGNI_PAR_VERIFY")
        .map(|v| v == "1")
        .unwrap_or(false);
    let batch = std::env::var("AGNI_PAR_BATCH")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(8 * threads)
        .max(1);
    let mut scratches: Vec<AstarScratch> =
        (0..threads).map(|_| AstarScratch::new(grid.len())).collect();
    let (mut hits, mut conflicts, mut skipped) = (0usize, 0usize, 0usize);
    let (mut batches, mut singleton_batches) = (0usize, 0usize);
    let mut pos = 0usize;
    while pos < order.len() {
        let chunk = &order[pos..(pos + batch).min(order.len())];
        pos += chunk.len();
        batches += 1;

        // ---- parallel speculative search on the batch-start snapshot ----
        let eligible: Vec<bool> = chunk
            .iter()
            .map(|&i| spec_eligible(grid, &net_endpoints[i]))
            .collect();
        let n_spec = eligible.iter().filter(|&&e| e).count();
        if n_spec <= 1 {
            singleton_batches += 1;
        }
        let mut specs: Vec<Option<SpecResult>> = (0..chunk.len()).map(|_| None).collect();
        if n_spec > 0 {
            let next = AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<SpecResult>>> = (0..chunk.len())
                .map(|_| std::sync::Mutex::new(None))
                .collect();
            let snapshot: &OccupancyGrid = grid;
            std::thread::scope(|sc| {
                for scratch in scratches.iter_mut() {
                    let (next, slots, eligible) = (&next, &slots, &eligible);
                    sc.spawn(move || loop {
                        let k = next.fetch_add(1, Ordering::Relaxed);
                        if k >= chunk.len() {
                            break;
                        }
                        if !eligible[k] {
                            continue;
                        }
                        let r = speculate_net(
                            snapshot,
                            scratch,
                            &net_endpoints[chunk[k]],
                            config,
                            bounded_fallback,
                        );
                        *slots[k].lock().unwrap() = Some(r);
                    });
                }
            });
            for (k, m) in slots.into_iter().enumerate() {
                specs[k] = m.into_inner().unwrap();
            }
        }

        // ---- in-order commit with read-region validation ----
        let mut written: Vec<(i32, i32)> = Vec::new();
        for (k, &idx) in chunk.iter().enumerate() {
            let ne = &net_endpoints[idx];
            let spec = specs[k].take();
            let valid = match &spec {
                None => {
                    skipped += 1;
                    false
                }
                Some(r) => {
                    let hit = written.iter().any(|&(x, z)| {
                        (x >= r.rect[0] && x <= r.rect[1] && z >= r.rect[2] && z <= r.rect[3])
                            || r.tiles.iter().any(|m| m.contains_xz(x, z))
                    });
                    if hit {
                        conflicts += 1;
                    }
                    !hit
                }
            };
            let before = routes.get(&ne.net_id).map(|v| v.len()).unwrap_or(0);
            let ok;
            // a failed multi-sink speculation goes through the live retry
            let retry = net_retry()
                && bounded_fallback
                && ne.sinks.len() > 1
                && spec.as_ref().is_some_and(|r| !r.ok);
            if valid && !verify && !retry {
                let r = spec.unwrap();
                hits += 1;
                for op in &r.ops {
                    match *op {
                        SpecOp::Mark(p) => {
                            grid.mark(p, ne.net_id);
                            written.push((p.x, p.z));
                        }
                        SpecOp::Claim(p) => {
                            grid.mark_claim(p, ne.net_id);
                            written.push((p.x, p.z));
                        }
                    }
                }
                if !r.paths.is_empty() {
                    routes.entry(ne.net_id).or_default().extend(r.paths);
                }
                DIAG_FAILS.with(|c| {
                    if let Some(v) = c.borrow_mut().as_mut() {
                        v.extend(r.fails);
                    }
                });
                ok = r.ok;
            } else {
                ok = route_net_retrying(grid, astar, ne, config, routes, bounded_fallback);
                if let Some(paths) = routes.get(&ne.net_id) {
                    for p in &paths[before..] {
                        for c in p.cells.iter().chain(p.claims.iter()) {
                            written.push((c.x, c.z));
                        }
                    }
                }
                if valid && verify {
                    // AGNI_PAR_VERIFY: the speculative result must equal live
                    let r = spec.unwrap();
                    hits += 1;
                    let live_paths: &[RoutedPath] = routes
                        .get(&ne.net_id)
                        .map(|v| &v[before..])
                        .unwrap_or(&[]);
                    assert_eq!(r.ok, ok, "AGNI_PAR_VERIFY: ok differs for net {}", ne.net_id);
                    assert_eq!(
                        format!("{:?}", r.paths),
                        format!("{:?}", live_paths),
                        "AGNI_PAR_VERIFY: paths differ for net {}",
                        ne.net_id
                    );
                }
            }
            on_done(idx, ok);
        }
    }
    let scratch_mb: f64 = scratches.iter().map(|s| s.bytes() as f64).sum::<f64>() / 1e6;
    let hw_t = scratches.iter().map(|s| s.high_water().0).max().unwrap_or(0);
    let hw_p = scratches.iter().map(|s| s.high_water().1).max().unwrap_or(0);
    log::info!(
        "worker scratch high-water (max over workers): {} chunks touched by one search, {} pooled chunks",
        hw_t, hw_p
    );
    log::info!(
        "parallel hard pass: {} threads, {} nets in {} batches ({} with <=1 speculable net): \
         {} speculation hits, {} conflict re-runs, {} unspeculated (large); \
         hit rate {:.1}%; worker scratch {:.0} MB total",
        threads,
        order.len(),
        batches,
        singleton_batches,
        hits,
        conflicts,
        skipped,
        100.0 * hits as f64 / order.len().max(1) as f64,
        scratch_mb
    );
}
