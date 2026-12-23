//! Capacity bench helpers (docs/capacity.md): a ROM macro on its own as a
//! schematic, so `sim-world --tile` can build a ROM-dense world out of the
//! macro the flow places (same generator, same shape, real contents).

use anyhow::{ensure, Context, Result};
use std::collections::HashMap;
use std::path::PathBuf;

use crate::celllib::rom::{self, RomSpec};
use crate::celllib::{PortDirection, Pos3};

#[derive(clap::Args)]
pub struct RomSchemArgs {
    /// Words (a power of two, 2 .. 4096)
    #[arg(long)]
    words: usize,
    /// Bits per word (1 .. 64)
    #[arg(long)]
    bits: usize,
    /// Contents: a `$readmemh` file, one hex word per line, repeated if it is
    /// shorter than the ROM (default: alternating 0x5555.. / 0xAAAA.. words)
    #[arg(long)]
    hex: Option<PathBuf>,
    /// Column mux, log2 of the words per row (default: what the flow picks)
    #[arg(long)]
    mux: Option<i32>,
    /// A redstone lamp under every output pad (sidecar `lamps`), as
    /// `export.output_lamps` does for a design: outputs stay readable under
    /// `sim-world --optimize`
    #[arg(long)]
    lamps: bool,
    /// Raw schematic to write (+ its .ports.json: levers C and A[i], outputs
    /// D[b]); settle it with `sim-world --settle-out` before running it
    #[arg(short, long)]
    out: PathBuf,
}

pub fn rom_schem(a: &RomSchemArgs) -> Result<()> {
    ensure!(a.words.is_power_of_two() && (2..=4096).contains(&a.words), "--words {}: a power of two, 2 .. 4096", a.words);
    ensure!((1..=64).contains(&a.bits), "--bits {}: 1 .. 64", a.bits);
    let (abits, bits) = (a.words.trailing_zeros() as i32, a.bits as i32);
    let mux = a.mux.unwrap_or_else(|| rom::pick_mux(abits, bits));
    let mask = if a.bits == 64 { u64::MAX } else { (1u64 << a.bits) - 1 };
    let data: Vec<u64> = match &a.hex {
        Some(p) => {
            let text = std::fs::read_to_string(p).with_context(|| format!("--hex {}", p.display()))?;
            let words: Vec<u64> = text
                .split_whitespace()
                .map(|w| u64::from_str_radix(w, 16).with_context(|| format!("--hex {}: '{}' is not a hex word", p.display(), w)))
                .collect::<Result<_>>()?;
            ensure!(!words.is_empty(), "--hex {}: no words", p.display());
            (0..a.words).map(|i| words[i % words.len()] & mask).collect()
        }
        None => (0..a.words).map(|w| if w % 2 == 1 { 0xAAAA_AAAA_AAAA_AAAA & mask } else { 0x5555_5555_5555_5555 & mask }).collect(),
    };
    let ones: u64 = data.iter().map(|w| w.count_ones() as u64).sum();
    let (def, _) = rom::rom(&RomSpec { abits, bits, tier: rom::ROM_TIER_D, mux }, &data);

    // the macro's blocks; anything that needs a block under it and has none
    // gets one, as the harness does for a macro on its own (`place_cell_blocks`)
    let mut map: HashMap<Pos3, String> = HashMap::new();
    for b in &def.blocks {
        if crate::sim::mc::needs_support(&b.block) {
            map.insert(Pos3::new(b.pos.x, b.pos.y - 1, b.pos.z), "minecraft:sandstone".into());
        }
    }
    for b in &def.blocks {
        map.insert(b.pos, b.block.clone());
    }
    let mut lamp_at: Vec<(String, Pos3)> = Vec::new();
    if a.lamps {
        for p in def.ports.iter().filter(|p| p.direction == PortDirection::Output) {
            let below = Pos3::new(p.position.x, p.position.y - 1, p.position.z);
            let old = map.insert(below, "minecraft:redstone_lamp[lit=false]".into());
            ensure!(
                matches!(old.as_deref(), Some("minecraft:stone" | "minecraft:sandstone")),
                "--lamps: the block under pad {} is {:?}, not a plain support",
                p.name,
                old
            );
            lamp_at.push((p.name.clone(), below));
        }
    }
    let min = crate::export::write_schem_full(&a.out, &map, &[])?;
    let rel = |p: Pos3| [p.x - min.x, p.y - min.y, p.z - min.z];
    let side = |d: PortDirection| -> HashMap<String, [i32; 3]> {
        def.ports.iter().filter(|p| p.direction == d).map(|p| (p.name.clone(), rel(p.position))).collect()
    };
    let sidecar = crate::export::PortsSidecar {
        inputs: side(PortDirection::Input),
        outputs: side(PortDirection::Output),
        clock_pins: Vec::new(),
        cells: Default::default(),
        const_outputs: Default::default(),
        lamps: lamp_at.iter().map(|(n, p)| (n.clone(), rel(*p))).collect(),
    };
    std::fs::write(a.out.with_extension("ports.json"), serde_json::to_string_pretty(&sidecar)?)?;
    let max = map.keys().fold(min, |m, p| Pos3::new(m.x.max(p.x), m.y.max(p.y), m.z.max(p.z)));
    let (w, h, l) = (max.x - min.x + 1, max.y - min.y + 1, max.z - min.z + 1);
    let cells = a.words as u64 * a.bits as u64;
    println!(
        "ROM {} x {} (mux {}, tier {}): {} bits, {} ones; {} x {} x {} = {} blocks of volume, {} placed ({:.1} and {:.1} per bit) -> {}",
        a.words,
        a.bits,
        mux,
        rom::ROM_TIER_D,
        cells,
        ones,
        w,
        h,
        l,
        w as u64 * h as u64 * l as u64,
        map.len(),
        (w as u64 * h as u64 * l as u64) as f64 / cells as f64,
        map.len() as f64 / cells as f64,
        a.out.display()
    );
    Ok(())
}
