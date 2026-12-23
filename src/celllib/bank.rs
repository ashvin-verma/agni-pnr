//! Tape bank: the macro of the sequential weight store (docs/dense_rom.md,
//! section 7). A wide-word synchronous ROM built from wave ROM stacks
//! (`wave.rs`: the cell, the planes and the latch row are the proven ones)
//! with a read-enable pin and, for LATENCY 2, an output row.
//!
//! Pins: `C`, `EN`, `A[i]`, `D[b]`. A and EN are taken by falling-launch
//! flops inside the macro (as the ROM's address is).
//!
//!   first row   word <= EN ? image[A] : word      at every rise of C
//!   output row  D    <= word                      at every rise of C (LATENCY 2)
//!   LATENCY 1:  D = word
//!
//! The address is plain binary: slot (low bits), stack, plane (top bits).
//! `slots * stacks` is a power of two, so the valid range 0..words is
//! contiguous; an address at or past `words` reads 0.
//!
//! LATENCY 2: the read launched by one fall of C is captured by the output
//! row at the next fall. That inner path is a register-to-register path of
//! the design: `BankTiming::period_floor` is its raw length and the STA
//! applies the usual margin to it.
use super::mem::RfTiming;
use super::Pos3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BankSpec {
    /// word width, 1..=64
    pub bits: i32,
    /// words per plane of one stack (2 per cell row): 16 or 32
    pub slots: i32,
    /// stacks in a row; `slots * stacks` is a power of two
    pub stacks: i32,
    /// planes per stack, 1..=7
    pub planes: i32,
    /// 1 = D is the first row, 2 = D is the output row
    pub latency: i32,
    /// 0 = flat (pins on the roof), D > 0 = roof D blocks below the pin layer
    pub tier: i32,
}

impl BankSpec {
    /// address bits below the plane field
    pub fn low_bits(&self) -> i32 {
        (self.slots * self.stacks).trailing_zeros() as i32
    }
    pub fn plane_bits(&self) -> i32 {
        (32 - (self.planes as u32 - 1).leading_zeros()) as i32
    }
    /// address pins
    pub fn abits(&self) -> i32 {
        self.low_bits() + self.plane_bits()
    }
    /// stored words: 0..words is the valid address range
    pub fn words(&self) -> usize {
        (self.planes * self.stacks * self.slots) as usize
    }
    /// (plane, stack, slot) of an address, None past the last word (reads 0)
    pub fn locate(&self, addr: u64) -> Option<(i32, i32, i32)> {
        if addr as usize >= self.words() {
            return None;
        }
        let a = addr as i32;
        Some((a >> self.low_bits(), (a / self.slots) % self.stacks, a % self.slots))
    }
}

/// Is this a shape the generator builds?
pub fn fits(spec: &BankSpec) -> bool {
    (1..=64).contains(&spec.bits)
        && matches!(spec.slots, 16 | 32)
        && spec.stacks >= 1
        && (spec.slots * spec.stacks).count_ones() == 1
        && (1..=7).contains(&spec.planes)
        && matches!(spec.latency, 1 | 2)
        && spec.abits() <= 14
}

/// The shape for a bank of `depth` words of `bits` bits: the fewest planes
/// that hold it on 7 x 2^k words, with `slots` words per plane and stack.
pub fn shape(depth: usize, bits: i32, slots: i32, latency: i32, tier: i32) -> Option<BankSpec> {
    let mut per_plane = slots as usize;
    while 7 * per_plane < depth {
        per_plane *= 2;
    }
    let planes = depth.div_ceil(per_plane).max(1) as i32;
    let spec = BankSpec { bits, slots, stacks: (per_plane / slots as usize) as i32, planes, latency, tier };
    fits(&spec).then_some(spec)
}

/// Raw (no margin) estimate of the LATENCY 2 period floor of a shape, in
/// rt, for choosing a shape before anything is built. The built macro's
/// floor is `BankTiming::period_floor`.
pub fn floor_estimate(spec: &BankSpec) -> i32 {
    let per_stack = if spec.slots == 32 { 3 } else { 2 };
    40 + 3 * (spec.slots - 1) + (spec.bits - 1) + per_stack * spec.stacks + 7
}

/// What the flow needs to know about a built bank besides its blocks.
#[derive(Debug, Clone)]
pub struct BankMeta {
    pub spec: BankSpec,
    /// `spec.words()` words
    pub data: Vec<u64>,
    /// clock pin of every input flop (cell-relative)
    pub flop_c: Vec<(String, Pos3)>,
    /// Q and D pins of the input flops (cell-relative): A[0..abits], then EN
    pub flop_q: Vec<Pos3>,
    pub flop_d: Vec<Pos3>,
    /// the first row's output block of every bit (cell-relative): powered = 1
    pub row1: Vec<Pos3>,
    /// the output row's output block of every bit; empty with LATENCY 1
    pub row2: Vec<Pos3>,
}

/// Timing of a built bank, all in rt after C falls at the macro's C pin
/// (the flops inside launch on the fall), measured in MCHPRS plus `GUARD`.
#[derive(Debug, Clone, Copy)]
pub struct BankTiming {
    /// `access`: D final. `setup`/`hold`: A and EN around the rise of C.
    /// `min_high`: shortest proven clock high time.
    pub rf: RfTiming,
    /// earliest change of a D pin
    pub d_min: i32,
    /// the first row is final (the read launched by this fall, EN high)
    pub row1_ready: i32,
    /// earliest change of the first row
    pub row1_min: i32,
    /// LATENCY 2: the output row of a bit is open within [out_open, out_close)
    pub out_open: i32,
    pub out_close: i32,
    /// LATENCY 2: least period, before the STA's margin, at which the output
    /// row takes the word of the read before (0 with LATENCY 1)
    pub period_floor: i32,
    /// bound on scheduled block ticks of this bank in one game tick
    pub tick_peak: u32,
}

/// Build the macro. `data`: `spec.words()` words.
pub fn bank(_spec: &BankSpec, _data: &[u64]) -> (super::CellDef, BankMeta, BankTiming) {
    unimplemented!("tape bank generator: in progress on branch dense-rom")
}

/// Timing with its MCHPRS proof at library-build time.
pub fn timing(_spec: &BankSpec, _data: &[u64]) -> anyhow::Result<BankTiming> {
    anyhow::bail!("tape bank generator: in progress on branch dense-rom")
}
