//! The tape bank black box (`examples/tape/agni_tape.v`) on its way
//! from the Yosys netlist to the macro (`celllib::bank`): the macro cell's
//! type name and the image file.
//!
//! Yosys keeps `agni_tape_bank` as a cell with its parameters because the
//! module is `(* blackbox *)` under `SYNTHESIS` (which `read_verilog`
//! defines). `lower_tape` in `yosys_json.rs` turns each such cell into a
//! `$__AGNI_TAPE_{depth}x{bits}_L{latency}_{hash}` macro cell with ports C,
//! EN, A[i], D[b] and the contents in its INIT parameter (the layout of a
//! ROM's INIT: word w at bits [w*bits, (w+1)*bits) counted from the LSB).
//!
//! Image path rule: IMAGE as written if it is absolute, else relative to
//! the directory of the netlist JSON file. The file's hash is recorded in
//! the run manifest's `inputs` (`run::add_input`).
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

/// Module name of the black box in the netlist.
pub const MODULE: &str = "agni_tape_bank";
/// Is this cell type the black box? Yosys keeps its name, or (`read_verilog
/// -defer`) derives a `$paramod` module per set of parameters.
pub fn is_module(t: &str) -> bool {
    t == MODULE || is_derived(t)
}

/// The derived form: its parameters are the module's, not the cell's.
pub fn is_derived(t: &str) -> bool {
    t.starts_with("$paramod\\agni_tape_bank\\") || (t.starts_with("$paramod$") && t.ends_with("\\agni_tape_bank"))
}

/// Cell type prefix of the lowered macro.
pub const PREFIX: &str = "$__AGNI_TAPE_";
/// Shortest bank: below this the address pins of the netlist (clog2 DEPTH)
/// are fewer than the macro's (`agni_tape.v` pads its last bank to 32).
pub const MIN_DEPTH: usize = 17;
/// Deepest bank the generator builds: 7 planes of 32 stacks of 32 words.
pub const MAX_DEPTH: usize = 7 << 10;

/// What a tape macro's cell type says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapeName {
    pub depth: usize,
    pub bits: i32,
    pub latency: i32,
}

pub fn cell_type(depth: usize, bits: usize, latency: u64, hash: u64) -> String {
    format!("{}{}x{}_L{}_{:016x}", PREFIX, depth, bits, latency, hash)
}

pub fn parse_name(t: &str) -> Option<TapeName> {
    let s = t.strip_prefix(PREFIX)?;
    let mut it = s.split('_');
    let (d, b) = it.next()?.split_once('x')?;
    let l = it.next()?.strip_prefix('L')?;
    it.next()?;
    Some(TapeName { depth: d.parse().ok()?, bits: b.parse().ok()?, latency: l.parse().ok()? })
}

/// Address pins of the netlist cell: clog2(depth), at least 1.
pub fn addr_bits(depth: usize) -> usize {
    if depth <= 2 {
        1
    } else {
        (usize::BITS - (depth - 1).leading_zeros()) as usize
    }
}

/// The text of a string parameter in Yosys JSON. A plain string is written
/// as it is (with a space behind it if it could be read as a number); a
/// string put together by a concatenation, `{NAME, "_tape.hex"}`, is a
/// constant to Yosys and is written as its bits, first character first.
pub fn param_string(s: &str) -> String {
    let bits = s.as_bytes();
    if !bits.is_empty() && bits.len() % 8 == 0 && bits.iter().all(|b| matches!(b, b'0' | b'1')) {
        let text: Vec<u8> = bits.chunks(8).map(|c| c.iter().fold(0, |v, b| v << 1 | (b - b'0'))).skip_while(|c| *c == 0).collect();
        return String::from_utf8_lossy(&text).trim().to_string();
    }
    s.trim().to_string()
}

/// Where the image of a netlist at `netlist` (None: unknown) is read from.
pub fn image_path(image: &str, netlist: Option<&Path>) -> Result<PathBuf> {
    let p = Path::new(image.trim());
    if p.is_absolute() {
        return Ok(p.to_path_buf());
    }
    match netlist {
        Some(n) => Ok(n.parent().unwrap_or(Path::new("")).join(p)),
        None => bail!(
            "image {:?} is relative and the netlist was not read from a file (netlist::load / parse_yosys_json_at)",
            image
        ),
    }
}

/// The words of a `$readmemh` file as hex digit strings, by address:
/// whitespace-separated words, `_` inside a word, `//` and `/* */`
/// comments, `@hex` sets the next address. Unset addresses are None.
pub fn parse_image(text: &str) -> Result<Vec<Option<String>>> {
    // strip comments
    let mut s = String::with_capacity(text.len());
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
            s.push(' ');
        } else {
            s.push(b[i] as char);
            i += 1;
        }
    }
    let mut out: Vec<Option<String>> = Vec::new();
    let mut at = 0usize;
    for tok in s.split_whitespace() {
        if let Some(a) = tok.strip_prefix('@') {
            at = usize::from_str_radix(a, 16).with_context(|| format!("address {:?}", tok))?;
            continue;
        }
        let w: String = tok.chars().filter(|c| *c != '_').collect();
        if w.is_empty() || !w.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("word {:?} at address {} is not hex (x and z are not supported)", tok, at);
        }
        if out.len() <= at {
            out.resize(at + 1, None);
        }
        out[at] = Some(w);
        at += 1;
    }
    Ok(out)
}

/// Bits [lsb, lsb + width) of a hex word (width <= 64; bits past the
/// word's digits are 0).
pub fn word_bits(hex: &str, lsb: usize, width: usize) -> u64 {
    let d = hex.as_bytes();
    let mut v = 0u64;
    for k in 0..width {
        let bit = lsb + k;
        let Some(pos) = d.len().checked_sub(1 + bit / 4) else { break };
        let nib = (d[pos] as char).to_digit(16).unwrap_or(0) as u64;
        v |= (nib >> (bit % 4) & 1) << k;
    }
    v
}

/// The bank's words: bits [lsb +: width] of lines offset .. offset+depth-1.
/// `lines`: the image must have exactly this many words, each of at most
/// `line_bits` bits; a bank line at or past `lines` reads 0 (a padded last
/// bank).
pub fn bank_words(
    image: &[Option<String>],
    lines: usize,
    line_bits: usize,
    offset: usize,
    depth: usize,
    lsb: usize,
    width: usize,
) -> Result<Vec<u64>> {
    if image.len() != lines {
        bail!("the image has {} words, the design says LINES = {}", image.len(), lines);
    }
    let mut out = Vec::with_capacity(depth);
    for a in offset..offset + depth {
        let Some(slot) = image.get(a) else {
            out.push(0);
            continue;
        };
        let Some(w) = slot else { bail!("the image does not set word {}", a) };
        let t = w.trim_start_matches('0');
        let used = if t.is_empty() { 0 } else { 4 * t.len() - (3 - (t.as_bytes()[0] as char).to_digit(16).unwrap().ilog2() as usize) };
        if used > line_bits {
            bail!("image word {} has {} bits, LINE_BITS = {}", a, used, line_bits);
        }
        out.push(word_bits(w, lsb, width));
    }
    Ok(out)
}

/// INIT bit string of the words (MSB first, as a ROM's).
pub fn init_bits(words: &[u64], bits: usize) -> String {
    let mut s = String::with_capacity(words.len() * bits);
    for w in words.iter().rev() {
        for b in (0..bits).rev() {
            s.push(if w >> b & 1 == 1 { '1' } else { '0' });
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tape_name_round_trip() {
        let t = cell_type(3584, 32, 2, 0xdead_beef);
        assert_eq!(t, "$__AGNI_TAPE_3584x32_L2_00000000deadbeef");
        assert_eq!(parse_name(&t), Some(TapeName { depth: 3584, bits: 32, latency: 2 }));
        assert_eq!(parse_name("$__AGNI_ROM_16x8_0000"), None);
        assert_eq!(parse_name("$__AGNI_TAPE_3584x32_L2"), None);
        assert_eq!((addr_bits(1), addr_bits(2), addr_bits(3), addr_bits(32), addr_bits(33), addr_bits(3584)), (1, 1, 2, 5, 6, 12));
    }

    #[test]
    fn tape_image_words() {
        let img = parse_image("// two lanes of 8 bits\n00a5 /* x */ 1_2_34\n@3 ffff\n").unwrap();
        assert_eq!(img, vec![Some("00a5".into()), Some("1234".into()), None, Some("ffff".into())]);
        assert_eq!(word_bits("1234", 0, 8), 0x34);
        assert_eq!(word_bits("1234", 8, 8), 0x12);
        assert_eq!(word_bits("1234", 4, 8), 0x23);
        assert_eq!(word_bits("1234", 12, 8), 0x01);
        assert_eq!(word_bits("ffffffffffffffffffffffff", 30, 64), u64::MAX);
        // lane 1 of lines 0..1; a line past the image reads 0
        let two: Vec<Option<String>> = vec![Some("00a5".into()), Some("1234".into())];
        assert_eq!(bank_words(&two, 2, 16, 0, 3, 8, 8).unwrap(), vec![0x00, 0x12, 0]);
        assert_eq!(bank_words(&two, 2, 16, 1, 1, 0, 8).unwrap(), vec![0x34]);
        assert!(bank_words(&two, 3, 16, 0, 2, 0, 8).is_err(), "LINES must match the file");
        assert!(bank_words(&two, 2, 12, 0, 2, 0, 8).is_err(), "a word wider than LINE_BITS");
        assert!(bank_words(&img, 4, 16, 0, 4, 0, 8).is_err(), "an unset word");
        assert!(parse_image("12 xz").is_err());
        let init = init_bits(&[0x1, 0x2, 0xf], 4);
        assert_eq!(init, "111100100001");
        assert_eq!(crate::celllib::rom::contents_from_init(&init, 3, 4), vec![0x1, 0x2, 0xf]);
    }

    #[test]
    fn tape_image_parameter() {
        assert_eq!(param_string("tape.hex"), "tape.hex");
        assert_eq!(param_string("01010101 "), "01010101"); // a file of that name
        let bits: String = "\0\0tf_tape.hex".bytes().map(|b| format!("{:08b}", b)).collect();
        assert_eq!(param_string(&bits), "tf_tape.hex");
        assert_eq!(param_string(""), "");
    }

    #[test]
    fn tape_image_path_rule() {
        let n = Path::new("some/dir/top_synth.json");
        assert_eq!(image_path("w.hex", Some(n)).unwrap(), Path::new("some/dir").join("w.hex"));
        assert_eq!(image_path("sub/w.hex", Some(Path::new("top.json"))).unwrap(), Path::new("sub/w.hex"));
        assert!(image_path("w.hex", None).is_err());
        let abs = std::env::temp_dir().join("w.hex");
        assert_eq!(image_path(abs.to_str().unwrap(), None).unwrap(), abs);
    }
}
