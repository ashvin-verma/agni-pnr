//! Cell prototypes of the dense weight store study (docs/dense_rom.md):
//! small arrays of the cells that were compared with the wave ROM, built
//! with the `Proto` harness and run on its three engines. Run with
//! `--nocapture` for the `DENSE|...` lines quoted in the doc.

use super::*;

fn span(pr: &Proto) -> (i32, i32, i32) {
    let lo = pr.placed.iter().fold((i32::MAX, i32::MAX, i32::MAX), |a, p| (a.0.min(p.x), a.1.min(p.y), a.2.min(p.z)));
    let hi = pr.placed.iter().fold((i32::MIN, i32::MIN, i32::MIN), |a, p| (a.0.max(p.x), a.1.max(p.y), a.2.max(p.z)));
    (hi.0 - lo.0 + 1, hi.1 - lo.1 + 1, hi.2 - lo.2 + 1)
}

/// Torch ROM plane (random access, word lines active low): WL dust along x
/// at y+2 on a row of solids (y+1) every 2 z; a 1-bit is a wall torch on
/// the south face of the WL's solid; the bit line is dust along z at y,
/// right under the torches, every 2 x. Returns the WL levers.
fn torch_plane(pr: &mut Proto, y: i32, data: &[Vec<bool>]) -> Vec<usize> {
    let (rows, cols) = (data.len() as i32, data[0].len() as i32);
    let mut levers = vec![];
    for r in 0..rows {
        for x in -1..=(2 * cols - 2) {
            pr.wire(x, y + 2, 2 * r);
        }
        levers.push(pr.lever(-2, y + 2, 2 * r));
        for c in 0..cols {
            if data[r as usize][c as usize] {
                pr.wtorch(2 * c, y + 1, 2 * r + 1, D::South);
            }
        }
    }
    for c in 0..cols {
        for z in 0..=(2 * rows) {
            pr.wire(2 * c, y, z);
        }
        pr.rep(2 * c, y, 2 * rows + 1, D::North, 1);
    }
    levers
}

/// R2, the torch cell: 2 x 2 x 4 = 16 blocks^3 per bit. Two stacked planes
/// (pitch 4), every word of both read through its word line; the other
/// plane and the unselected rows stay dark.
#[test]
fn dense_torch_rom() {
    let (rows, cols) = (6usize, 5usize);
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut planes: Vec<Vec<Vec<bool>>> = vec![];
    for _ in 0..2 {
        let mut d: Vec<Vec<bool>> = (0..rows).map(|_| (0..cols).map(|_| rnd() & 1 == 1).collect()).collect();
        d[0] = vec![true; cols];
        d[1] = vec![false; cols];
        d[2] = (0..cols).map(|c| c == 2).collect();
        d[3] = (0..cols).map(|c| c != 2).collect();
        planes.push(d);
    }
    for mode in ALL {
        let mut pr = Proto::new();
        let lv: Vec<Vec<usize>> = (0..2).map(|k| torch_plane(&mut pr, 4 * k as i32, &planes[k])).collect();
        let (w, h, dz) = span(&pr);
        let mut d = pr.build(mode);
        for k in 0..2 {
            for &l in &lv[k] {
                d.set(l, true);
            }
        }
        d.settle(40);
        let sense = |d: &mut Dut, k: usize| -> Vec<bool> { (0..cols).map(|c| d.on(2 * c as i32, 4 * k as i32, 2 * rows as i32 + 1)).collect() };
        let mut worst = 0;
        for k in 0..2 {
            for r in 0..rows {
                assert!(sense(&mut d, 0).iter().chain(sense(&mut d, 1).iter()).all(|v| !v), "{:?} idle", mode);
                d.set(lv[k][r], false);
                let mut lat = 0;
                for t in 1..=8 {
                    d.tick();
                    if sense(&mut d, k) != planes[k][r] {
                        lat = t;
                    }
                    assert!(sense(&mut d, 1 - k).iter().all(|v| !v), "{:?} plane {} row {}: the other plane moved", mode, k, r);
                }
                assert_eq!(sense(&mut d, k), planes[k][r], "{:?} plane {} row {}", mode, k, r);
                worst = worst.max(lat + 1);
                d.set(lv[k][r], true);
                d.settle(20);
            }
        }
        println!(
            "DENSE|torch|{:?}|2 planes x {} words x {} bits: every word exact, select -> sense {} rt; array cell 2 x 2 x 4 = 16 blocks^3/bit (this test with levers and sense: box {} x {} x {})",
            mode, rows, cols, worst, w, h, dz
        );
    }
}

/// One group of the barrel tape (analog, 4 bits per cell) at level y:
/// columns bus W, cell W, chain, cell E, bus E; cell k at z = 3k..3k+2.
/// Chain: two repeaters and a solid S the token strong-powers. Cell: a
/// barrel, a comparator reading it (CC) that points into the side of the
/// gate comparator G (subtract, rear = S): G gives 15 - barrel while the
/// token is on S, so the barrel holds 15 - value. Bus: a solid hub in
/// front of G and two comparators towards the head (max at the hubs, no
/// loss). Returns the token lever.
fn barrel_group(pr: &mut Proto, y: i32, west: &[u8], east: &[u8]) -> usize {
    for k in 0..west.len() as i32 {
        let z = 3 * k;
        pr.rep(2, y, z, D::North, 1);
        pr.rep(2, y, z + 1, D::North, 1);
        pr.solid(2, y, z + 2);
        for (xc, xb, rear, v) in [(3, 4, D::West, east[k as usize]), (1, 0, D::East, west[k as usize])] {
            pr.barrel(xc, y, z, 15 - v);
            pr.cmp(xc, y, z + 1, D::North, false);
            pr.cmp(xc, y, z + 2, rear, true);
            pr.solid(xb, y, z + 2);
            pr.cmp(xb, y, z + 1, D::South, false);
            pr.cmp(xb, y, z, D::South, false);
        }
    }
    pr.wire(0, y, -1);
    pr.wire(4, y, -1);
    pr.lever(2, y, -1)
}

/// The barrel tape: two stacked planes (pitch 2) of one group with 8 cells
/// a side, all 16 levels present. A 2 rt token reads both sides of a plane;
/// the level of cell k must be on the bus end during [5 + 4k, 7 + 4k) rt
/// and 0 otherwise, and the other plane must stay at 0.
#[test]
fn dense_barrel_tape() {
    let k = 8usize;
    let vals: [[Vec<u8>; 2]; 2] = [
        [(0..k as u8).collect(), (0..k as u8).map(|i| 15 - i).collect()],
        [(0..k as u8).map(|i| (i * 7 + 3) % 16).collect(), (0..k as u8).map(|i| (i * 5 + 15) % 16).collect()],
    ];
    for mode in UNOPT {
        let mut pr = Proto::new();
        let lv: Vec<usize> = (0..2).map(|p| barrel_group(&mut pr, 2 * p as i32, &vals[p][0], &vals[p][1])).collect();
        let (w, h, dz) = span(&pr);
        let mut d = pr.build(mode);
        let mut samples = 0;
        let mut bad = 0;
        for p in 0..2 {
            d.settle(40);
            d.set(lv[p], true);
            // [read plane][side] -> (got, want) per rt
            let mut series: Vec<Vec<(Vec<u8>, Vec<u8>)>> = vec![vec![(vec![], vec![]); 2]; 2];
            for t in 1..=(8 + 4 * k as i64) {
                if t == 3 {
                    d.set(lv[p], false);
                }
                d.tick();
                for q in 0..2 {
                    for (side, x) in [(0usize, 0), (1usize, 4)] {
                        let got = d.read(x, 2 * q as i32, -1);
                        let s = t - 5;
                        let want = if q == p && s >= 0 && s % 4 < 2 && (s / 4) < k as i64 { vals[p][side][(s / 4) as usize] } else { 0 };
                        series[q][side].0.push(got);
                        series[q][side].1.push(want);
                        samples += 1;
                    }
                }
            }
            for q in 0..2 {
                for side in 0..2 {
                    let (got, want) = &series[q][side];
                    if got != want {
                        bad += 1;
                        let hex = |v: &Vec<u8>| v.iter().map(|x| format!("{:x}", x)).collect::<String>();
                        println!("DENSE|barrel|MISMATCH {:?} token in plane {}, bus of plane {} side {} (one hex digit per rt from rt 1):", mode, p, q, side);
                        println!("  got  {}", hex(got));
                        println!("  want {}", hex(want));
                    }
                }
            }
        }
        assert_eq!(bad, 0, "{:?}: bus levels differ (see the MISMATCH lines)", mode);
        println!(
            "DENSE|barrel|{:?}|2 planes x 2 lanes x {} cells, 16 levels: {} bus samples exact (cell k on the bus end during [5 + 4k, 7 + 4k) rt, 4 rt per cell); box with lever and read wires {} x {} x {}; array cell 5 x 3 x 2 per 2 cells = 15 blocks^3 per 4-bit cell",
            mode, k, samples, w, h, dz
        );
    }
}
