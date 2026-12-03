//! MCHPRS proofs of the ROM macro (`rom.rs`).

use super::mem_tests::Rig;
use super::rom::*;
use super::{PortDirection, Pos3};

struct Xs(u64);
impl Xs {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn random_data(abits: i32, bits: i32, seed: u64) -> Vec<u64> {
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let mut r = Xs(seed);
    (0..1usize << abits).map(|_| r.next() & mask).collect()
}

/// Settle-based clocked reads through the pins (interpreted engine): every
/// word once, then random addresses. Outputs must not move while C is low
/// before the edge or while C is high, and must show the word captured at
/// the rise after the fall.
fn rom_random(abits: i32, bits: i32, tier: i32, mux: i32, extra: usize) {
    let data = random_data(abits, bits, 0x9E37_79B9 ^ (abits as u64) << 8 ^ bits as u64);
    let (def, _) = rom(&RomSpec { abits, bits, tier, mux }, &data);
    let mut lever = std::collections::HashMap::new();
    let mut lp = Vec::new();
    let mut outs = Vec::new();
    for p in &def.ports {
        match p.direction {
            PortDirection::Input => {
                lever.insert(p.name.clone(), lp.len());
                lp.push(Pos3::new(p.position.x, 0, p.position.z - 1));
            }
            PortDirection::Output => outs.push(p.position),
        }
    }
    let mut rig = Rig::new(&def.blocks, &lp);
    let read = |rig: &Rig| -> u64 { outs.iter().enumerate().fold(0, |v, (i, p)| v | ((rig.level(*p) > 0) as u64) << i) };
    let words = 1u64 << abits;
    // power-up: address flops at 0
    assert_eq!(read(&rig), data[0], "power-up output");
    let mut cur = data[0];
    let mut rng = Xs(0x5EED);
    let addrs: Vec<u64> = (0..words).chain((0..extra).map(|_| rng.next() % words)).collect();
    for (k, &a) in addrs.iter().enumerate() {
        for i in 0..abits {
            rig.set(lever[&format!("A[{}]", i)], a >> i & 1 == 1);
        }
        rig.settle(4000);
        assert_eq!(read(&rig), cur, "step {}: output moved with C low", k);
        rig.set(lever["C"], true);
        rig.settle(4000);
        assert_eq!(read(&rig), cur, "step {}: output moved while C high", k);
        rig.set(lever["C"], false);
        rig.settle(4000);
        cur = read(&rig);
        assert_eq!(cur, data[a as usize], "step {}: read word {}", k, a);
    }
    println!(
        "ROM {}x{} mux {} tier {}: {}x{}x{}, {} blocks, {} reads OK",
        words, bits, 1 << mux, tier, def.width, def.height, def.depth, def.blocks.len(), addrs.len()
    );
}

#[test]
fn mem_rom_16x8_flat() {
    rom_random(4, 8, 0, 0, 20);
}

#[test]
fn mem_rom_16x8_tier() {
    rom_random(4, 8, ROM_TIER_D, 0, 20);
}

#[test]
fn mem_rom_32x32_tier() {
    rom_random(5, 32, ROM_TIER_D, 0, 10);
}

/// Static timing from the blocks, checked in redpiler at its own corners.
fn rom_timing(abits: i32, bits: i32, mux: i32) {
    let t = sta(abits, bits, ROM_TIER_D, mux).unwrap();
    let worst = spot_check(abits, bits, ROM_TIER_D, mux, &t).unwrap();
    println!(
        "ROM {}x{} mux {} tier: STA access {} setup {} hold {} min high {} (guard included); redpiler worst access {}",
        1 << abits, bits, 1 << mux, t.access, t.setup, t.hold, t.min_high, worst
    );
    assert!(worst <= t.access);
}

#[test]
fn mem_rom_timing_16x8() {
    rom_timing(4, 8, 0);
}

#[test]
fn mem_rom_timing_64x16() {
    rom_timing(6, 16, 0);
}

#[test]
#[ignore] // ~1 min
fn mem_rom_timing_256x32() {
    rom_timing(8, 32, 0);
}

/// The spot check must catch a timing that is too optimistic.
#[test]
fn mem_rom_spot_check_rejects_short_access() {
    for mux in [0, 1] {
        let mut t = sta(4, 8, ROM_TIER_D, mux).unwrap();
        t.access /= 2;
        assert!(spot_check(4, 8, ROM_TIER_D, mux, &t).is_err());
        let mut t = sta(4, 8, ROM_TIER_D, mux).unwrap();
        t.hold = 0; // inputs replaced at the rise, inside the real hold window
        assert!(spot_check(4, 8, ROM_TIER_D, mux, &t).is_err());
    }
}

/// Tier geometry: pins at y 0 on the north/south faces, the body under
/// `LOGIC_TIER_MIN_Y`, two riser strips; pin strengths reachable.
#[test]
fn mem_rom_geometry() {
    for (ab, bits, mux) in [(4, 8, 0), (8, 32, 0), (4, 8, 2), (10, 32, 3)] {
        let data = random_data(ab, bits, 3);
        let (def, _) = rom(&RomSpec { abits: ab, bits, tier: ROM_TIER_D, mux }, &data);
        for p in &def.ports {
            assert_eq!(p.position.y, 0);
            let z = if p.direction == PortDirection::Input { 0 } else { def.depth - 1 };
            assert_eq!(p.position.z, z, "{}", p.name);
            if p.direction == PortDirection::Input {
                let s = super::input_min_strength(&def.blocks, p.position);
                assert!(s <= 8, "pin {} needs strength {}", p.name, s);
            }
        }
        let ko = super::mem::logic_keepout(&def);
        assert_eq!(ko.len(), 2, "{:?}", ko);
        let ymax = def.blocks.iter().filter(|b| b.pos.z > ko[0][3] && b.pos.z < ko[1][1]).map(|b| b.pos.y).max();
        assert!(ymax.unwrap() < super::mem::LOGIC_TIER_MIN_Y);
        println!("ROM {}x{}: {}x{}x{}, keep-out {:?}", 1 << ab, bits, def.width, def.height, def.depth, ko);
    }
}

#[test]
fn mem_rom_init_parse() {
    // 2 words x 4 bits, word 1 = 0xA, word 0 = 0x3 (MSB first)
    assert_eq!(contents_from_init("10100011", 2, 4), vec![0x3, 0xA]);
    assert_eq!(contents_from_init("x0100011", 2, 4), vec![0x3, 0x2]);
    assert_eq!(parse_name("$__AGNI_ROM_256x32_0123456789abcdef"), Some((8, 32)));
}

// ------------------------------------------------------------ 2-D (column mux)

#[test]
fn mem_rom_2d_16x8_flat() {
    for mux in 1..4 {
        rom_random(4, 8, 0, mux, 20);
    }
}

#[test]
fn mem_rom_2d_64x8_tier() {
    rom_random(6, 8, ROM_TIER_D, 2, 20);
}

#[test]
fn mem_rom_2d_32x32_tier() {
    rom_random(5, 32, ROM_TIER_D, 1, 10);
}

#[test]
fn mem_rom_timing_2d_16x8() {
    for mux in 1..4 {
        rom_timing(4, 8, mux);
    }
}

#[test]
fn mem_rom_timing_2d_64x16() {
    rom_timing(6, 16, 2);
}

/// Access vs depth, 1-D vs 2-D: STA of every mux ratio, the estimate and
/// the pick. `AGNI_ROM_SWEEP="abits:bits,..."` (default 256/1024/4096 x 32).
#[test]
#[ignore]
fn rom_sweep() {
    let spec = std::env::var("AGNI_ROM_SWEEP").unwrap_or_else(|_| "8:32,10:32,12:32".into());
    for sh in spec.split(',') {
        let (a, b) = sh.split_once(':').unwrap();
        let (ab, bits): (i32, i32) = (a.parse().unwrap(), b.parse().unwrap());
        let pick = pick_mux(ab, bits);
        let data = random_data(ab, bits, 7);
        for mux in 0..ab.min(6) {
            let t0 = std::time::Instant::now();
            let t = sta(ab, bits, ROM_TIER_D, mux).unwrap();
            let (def, _) = rom(&RomSpec { abits: ab, bits, tier: ROM_TIER_D, mux }, &data);
            let nb = def.blocks.len();
            println!(
                "SWEEP {}x{} M={:<3} STA access {:>4} setup {:>3} hold {:>3} high {:>3} | est {:>4} | {}x{}x{} | {} blocks, {:.1} blocks/bit, {:.1} blocks2/bit{} ({:.1}s)",
                1 << ab, bits, 1 << mux, t.access, t.setup, t.hold, t.min_high, est_access(ab, bits, mux),
                def.width, def.height, def.depth, nb, nb as f64 / ((1usize << ab) * bits as usize) as f64,
                (def.width * def.depth) as f64 / ((1usize << ab) * bits as usize) as f64,
                if mux == pick { "  <- pick" } else { "" }, t0.elapsed().as_secs_f64()
            );
        }
    }
}

/// Spot check of the picked shape (the library flow's proof), for the shapes
/// in `AGNI_ROM_SWEEP`.
#[test]
#[ignore]
fn rom_sweep_spot() {
    let spec = std::env::var("AGNI_ROM_SWEEP").unwrap_or_else(|_| "8:32,10:32".into());
    for sh in spec.split(',') {
        let (a, b) = sh.split_once(':').unwrap();
        let (ab, bits): (i32, i32) = (a.parse().unwrap(), b.parse().unwrap());
        let mux = std::env::var("AGNI_ROM_SWEEP_MUX").ok().and_then(|v| v.parse().ok()).unwrap_or(pick_mux(ab, bits));
        let t0 = std::time::Instant::now();
        rom_timing(ab, bits, mux);
        println!("SPOT {}x{} M={} done in {:.1}s", 1 << ab, bits, 1 << mux, t0.elapsed().as_secs_f64());
    }
}

/// Longest STA path of one address bit (debug: `AGNI_ROM_PATH="abits:bits:mux:flop"`).
#[test]
#[ignore]
fn rom_sta_path() {
    let v: Vec<i32> = std::env::var("AGNI_ROM_PATH").unwrap_or_else(|_| "6:16:2:0".into()).split(':').map(|x| x.parse().unwrap()).collect();
    let (ab, bits, mux, s) = (v[0], v[1], v[2], v[3] as usize);
    let ones = vec![u64::MAX; 1 << ab];
    let (def, meta) = rom(&RomSpec { abits: ab, bits, tier: ROM_TIER_D, mux }, &ones);
    let g = super::macro_sta::Graph::build(&def.blocks);
    let outs: Vec<Pos3> = def.ports.iter().filter(|p| p.direction == PortDirection::Output).map(|p| p.position).collect();
    let at: std::collections::HashMap<(i32, i32, i32), String> =
        def.blocks.iter().map(|b| ((b.pos.x, b.pos.y, b.pos.z), b.block.clone())).collect();
    for (p, t) in g.critical_path(meta.flop_q[s], &outs).unwrap() {
        println!("PATH {:>4} {:?} {}", t, p, at.get(&(p.x, p.y, p.z)).map(|s| s.as_str()).unwrap_or("?"));
    }
}
