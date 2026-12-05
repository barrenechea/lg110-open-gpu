//! `cargo xtask gen-isa` generates the checked-in ISA tables under
//! `lg1xx-isa/src/generated/` from `truth/isa/instbits.tsv`, and checks that the
//! checked-in tables match a fresh regeneration. The digest is hand-written so the
//! generator needs no crypto dependency and the trust anchor in the generated header
//! stays self-contained.

use std::error::Error;
use std::fmt::Write;
use std::fs;

use crate::Paths;

/// The source of the generated tables, relative to the repo root.
const INSTBITS_TSV: &str = "truth/isa/instbits.tsv";

/// The generated module, relative to the rust workspace.
const GENERATED_MODULE: &str = "crates/lg1xx-isa/src/generated/mod.rs";

/// The number of opcodes in `instbits.tsv`, which sets the enum and array size.
const OPCODE_COUNT: usize = 3669;

/// One `instbits.tsv` row: the opcode number, its `InstBits` and its name.
#[derive(Debug)]
struct Opcode {
    number: u16,
    instbits: u64,
    name: String,
}

/// Generates the tables, or with `check` compares a fresh regeneration against the
/// checked-in file and fails on any difference.
pub(crate) fn run(paths: &Paths, check: bool) -> Result<(), Box<dyn Error>> {
    let tsv_path = paths.repo.join(INSTBITS_TSV);
    let raw = fs::read(&tsv_path)?;
    let generated_path = paths.workspace.join(GENERATED_MODULE);
    let content = generate(&raw)?;

    if check {
        let on_disk = fs::read_to_string(&generated_path)
            .map_err(|err| format!("cannot read {GENERATED_MODULE}: {err}"))?;
        if on_disk != content {
            return Err(format!(
                "{GENERATED_MODULE} is stale, run `cargo xtask gen-isa` after editing {INSTBITS_TSV}"
            )
            .into());
        }
        eprintln!("gen-isa: {GENERATED_MODULE} matches {INSTBITS_TSV}");
        Ok(())
    } else {
        if let Some(parent) = generated_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&generated_path, content)?;
        eprintln!("gen-isa: wrote {}", generated_path.display());
        Ok(())
    }
}

/// The ci entry point: regenerate and compare, failing on a stale file.
pub(crate) fn check(paths: &Paths) -> Result<(), Box<dyn Error>> {
    run(paths, true)
}

/// The full content of `generated/mod.rs` for the given `instbits.tsv` bytes.
fn generate(tsv: &[u8]) -> Result<String, Box<dyn Error>> {
    let opcodes = parse(tsv)?;
    let sha = sha256_hex(tsv);
    let count = opcodes.len();

    let mut lines: Vec<String> = Vec::with_capacity(count + 16);
    lines.push("//! Generated ISA tables. `cargo xtask gen-isa` writes this file".to_owned());
    lines.push("//! from `truth/isa/instbits.tsv`. Do not edit it by hand.".to_owned());
    lines.push("//!".to_owned());
    lines.push(format!("//! Source `instbits.tsv` sha256: {sha}"));
    lines.push(String::new());
    lines.push(format!(
        "/// The {count} opcodes the closed compiler records, sorted by opcode number."
    ));
    lines.push(
        "#[expect(non_camel_case_types, reason = \"variant names mirror truth/isa/instbits.tsv\")]"
            .to_owned(),
    );
    lines.push("#[derive(Debug, Clone, Copy, PartialEq, Eq)]".to_owned());
    lines.push("#[repr(u16)]".to_owned());
    lines.push("#[rustfmt::skip]".to_owned());
    lines.push("pub enum McOpcode {".to_owned());
    lines.extend(
        opcodes
            .iter()
            .map(|opcode| format!("    {} = {},", opcode.name, opcode.number)),
    );
    lines.push("}".to_owned());
    lines.push(String::new());
    lines
        .push("/// The 64-bit `InstBits` of each `McOpcode`, indexed by opcode number.".to_owned());
    lines.push("#[rustfmt::skip]".to_owned());
    lines.push(format!("pub static INSTBITS: [u64; {count}] = ["));
    lines.extend(
        opcodes
            .iter()
            .map(|opcode| format!("    {},", hex_grouped(opcode.instbits))),
    );
    lines.push("];".to_owned());

    let mut out = lines.join("\n");
    out.push('\n');
    Ok(out)
}

/// Reads `instbits.tsv` into opcodes sorted by number, rejecting a non-contiguous
/// `0..count` range or a name that is not a plain Rust identifier.
fn parse(tsv: &[u8]) -> Result<Vec<Opcode>, Box<dyn Error>> {
    let text = std::str::from_utf8(tsv)?;
    let mut opcodes = Vec::with_capacity(OPCODE_COUNT);

    for (line_no, line) in text.lines().enumerate() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let number = fields
            .next()
            .and_then(|value| value.parse::<u16>().ok())
            .ok_or_else(|| format!("line {}: bad opcode number", line_no + 1))?;
        let instbits_text = fields
            .next()
            .ok_or_else(|| format!("line {}: missing InstBits", line_no + 1))?;
        let instbits = u64::from_str_radix(
            instbits_text.strip_prefix("0x").unwrap_or(instbits_text),
            16,
        )
        .map_err(|err| {
            format!(
                "line {}: bad InstBits {instbits_text:?}: {err}",
                line_no + 1
            )
        })?;
        let name = fields
            .next()
            .ok_or_else(|| format!("line {}: missing name", line_no + 1))?;
        if fields.next().is_some() {
            return Err(format!("line {}: unexpected extra field", line_no + 1).into());
        }
        if !is_plain_ident(name) {
            return Err(format!(
                "line {}: name {name:?} is not a plain Rust identifier",
                line_no + 1
            )
            .into());
        }
        opcodes.push(Opcode {
            number,
            instbits,
            name: name.to_owned(),
        });
    }

    opcodes.sort_by_key(|opcode| opcode.number);
    if opcodes.len() != OPCODE_COUNT {
        return Err(format!("expected {OPCODE_COUNT} opcodes, found {}", opcodes.len()).into());
    }
    for (index, opcode) in opcodes.iter().enumerate() {
        if usize::from(opcode.number) != index {
            return Err(format!(
                "opcode numbers are not contiguous 0..{OPCODE_COUNT}, {} at index {index}",
                opcode.number
            )
            .into());
        }
    }
    Ok(opcodes)
}

/// A name is usable as an enum variant when it is non-empty, starts with an ASCII
/// letter or underscore, and holds only ASCII letters, digits and underscores.
/// The workspace denies `non_ascii_idents`, so a Unicode name would fail the build.
/// Keywords are not rejected: no instruction mnemonic is a keyword, and a keyword
/// name would fail the build loudly.
fn is_plain_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// A `u64` as `0x...` with underscores every four hex digits, or `0x0` for zero, so
/// the emitted literals stay readable to `clippy::unreadable_literal`.
fn hex_grouped(value: u64) -> String {
    let hex = format!("{value:x}");
    let len = hex.len();
    let mut out = String::with_capacity(len + len / 4 + 2);
    out.push_str("0x");
    for (index, digit) in hex.char_indices() {
        if index > 0 && (len - index) % 4 == 0 {
            out.push('_');
        }
        out.push(digit);
    }
    out
}

/// SHA-256 (FIPS 180-4) as lowercase hex, with the `H` and `K` constants derived from
/// the first primes so nothing is hand-copied.
#[expect(
    clippy::as_conversions,
    reason = "a usize slice length always fits the u64 SHA-256 bit count"
)]
fn sha256_hex(data: &[u8]) -> String {
    let primes = first_primes(64);
    let mut state = [0u32; 8];
    for (slot, prime) in state.iter_mut().zip(primes.iter()) {
        *slot = frac_bits(f64::from(*prime).sqrt());
    }
    // f64::cbrt precision varies by platform and libm. The 32-bit truncation is far
    // from the rounding boundary for these primes, and the standard vectors pin it.
    let keys: Vec<u32> = primes
        .iter()
        .map(|&prime| frac_bits(f64::from(prime).cbrt()))
        .collect();

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0x00);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());

    for block in message.chunks(64) {
        let mut schedule = [0u32; 64];
        for (word, chunk) in schedule.iter_mut().zip(block.chunks(4)) {
            *word = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for index in 16..64 {
            let sigma0 = schedule[index - 15].rotate_right(7)
                ^ schedule[index - 15].rotate_right(18)
                ^ (schedule[index - 15] >> 3);
            let sigma1 = schedule[index - 2].rotate_right(17)
                ^ schedule[index - 2].rotate_right(19)
                ^ (schedule[index - 2] >> 10);
            schedule[index] = schedule[index - 16]
                .wrapping_add(sigma0)
                .wrapping_add(schedule[index - 7])
                .wrapping_add(sigma1);
        }

        let mut working = state;
        for round in 0..64 {
            let sigma1 = working[4].rotate_right(6)
                ^ working[4].rotate_right(11)
                ^ working[4].rotate_right(25);
            let ch = (working[4] & working[5]) ^ (!working[4] & working[6]);
            let temp1 = working[7]
                .wrapping_add(sigma1)
                .wrapping_add(ch)
                .wrapping_add(keys[round])
                .wrapping_add(schedule[round]);
            let sigma0 = working[0].rotate_right(2)
                ^ working[0].rotate_right(13)
                ^ working[0].rotate_right(22);
            let maj =
                (working[0] & working[1]) ^ (working[0] & working[2]) ^ (working[1] & working[2]);
            let temp2 = sigma0.wrapping_add(maj);
            working[7] = working[6];
            working[6] = working[5];
            working[5] = working[4];
            working[4] = working[3].wrapping_add(temp1);
            working[3] = working[2];
            working[2] = working[1];
            working[1] = working[0];
            working[0] = temp1.wrapping_add(temp2);
        }

        for (state_word, working_word) in state.iter_mut().zip(working) {
            *state_word = state_word.wrapping_add(working_word);
        }
    }

    state
        .iter()
        .fold(String::with_capacity(64), |mut digest, word| {
            let _ = write!(digest, "{word:08x}");
            digest
        })
}

/// The first 32 bits of the fractional part of `x`, the SHA-256 constant rule.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the fractional part is in [0, 1), so the product is below 2^32 and fits u32"
)]
fn frac_bits(x: f64) -> u32 {
    const TWO_POW_32: f64 = 4_294_967_296.0;
    (x.fract() * TWO_POW_32) as u32
}

/// The first `count` primes, by trial division. The first 64 primes all fit in a
/// `u32`, which is the width `f64::from` accepts for the SHA-256 constants.
fn first_primes(count: usize) -> Vec<u32> {
    let mut primes = Vec::with_capacity(count);
    let mut candidate = 2u32;
    while primes.len() < count {
        if is_prime(candidate) {
            primes.push(candidate);
        }
        candidate += 1;
    }
    primes
}

fn is_prime(value: u32) -> bool {
    if value < 2 {
        return false;
    }
    if value.is_multiple_of(2) {
        return value == 2;
    }
    let mut divisor = 3u32;
    while divisor * divisor <= value {
        if value.is_multiple_of(divisor) {
            return false;
        }
        divisor += 2;
    }
    true
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::{first_primes, frac_bits, hex_grouped, is_plain_ident, parse, sha256_hex};

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn sha256_handles_a_multi_block_input() {
        // 1,000,000 'a' bytes is a well-known SHA-256 vector that spans many blocks.
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn sha256_covers_the_padding_branches() {
        // 55 and 56 bytes hit the two padding residues the empty, "abc" and 1 MB
        // vectors miss: 55 needs no zero pad, and 56 is the smallest length whose
        // padding spills into a second block (63 zero pad bytes).
        assert_eq!(
            sha256_hex(&[b'a'; 55]),
            "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318"
        );
        assert_eq!(
            sha256_hex(&[b'a'; 56]),
            "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"
        );
    }

    #[test]
    fn constants_come_from_the_primes() {
        assert_eq!(first_primes(8), vec![2u32, 3, 5, 7, 11, 13, 17, 19]);
        // H0 is frac(sqrt(2)) * 2^32, the standard 0x6a09e667.
        assert_eq!(frac_bits(2f64.sqrt()), 0x6a09_e667);
    }

    #[test]
    fn plain_ident_rejects_bad_names() {
        assert!(is_plain_ident("V_ADD_F32_e64_vi"));
        assert!(is_plain_ident("_lead"));
        assert!(!is_plain_ident(""));
        assert!(!is_plain_ident("9lead"));
        assert!(!is_plain_ident("has-dash"));
        assert!(!is_plain_ident("has space"));
        assert!(!is_plain_ident("café"));
    }

    #[test]
    fn hex_grouping_keeps_readable_literals() {
        assert_eq!(hex_grouped(0), "0x0");
        assert_eq!(hex_grouped(0xe108_7000), "0xe108_7000");
        assert_eq!(hex_grouped(0xd115_0000), "0xd115_0000");
        assert_eq!(hex_grouped(1), "0x1");
        assert_eq!(hex_grouped(0xffff_ffff_ffff_ffff), "0xffff_ffff_ffff_ffff");
    }

    fn synthetic_tsv(numbers: &[u16]) -> String {
        numbers.iter().fold(String::new(), |mut tsv, number| {
            let _ = writeln!(tsv, "{number}\t0x0\tV_{number}");
            tsv
        })
    }

    #[test]
    fn parse_rejects_a_malformed_row() {
        let cases = [
            (b"notanumber\t0x0\tV_A\n".to_vec(), "bad opcode number"),
            (b"0\n".to_vec(), "missing InstBits"),
            (b"0\t0x0\n".to_vec(), "missing name"),
            (b"0\tnothex\tV_A\n".to_vec(), "bad InstBits"),
            (b"0\t0x0\t9lead\n".to_vec(), "not a plain Rust identifier"),
            (b"0\t0x0\tV_A\textra\n".to_vec(), "unexpected extra field"),
        ];
        for (tsv, expected) in cases {
            let err = parse(&tsv).unwrap_err().to_string();
            assert!(err.contains(expected), "{err} lacks {expected:?}");
        }
    }

    #[test]
    fn parse_rejects_a_wrong_row_count() {
        let tsv = synthetic_tsv(&(0..2u16).collect::<Vec<_>>());
        let err = parse(tsv.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("expected 3669 opcodes"), "{err}");
    }

    #[test]
    fn parse_rejects_non_contiguous_numbers() {
        // 3669 rows, but 3668 is missing and 3669 is present, so the numbers skip.
        let numbers: Vec<u16> = (0..3668u16).chain([3669u16]).collect();
        let tsv = synthetic_tsv(&numbers);
        let err = parse(tsv.as_bytes()).unwrap_err().to_string();
        assert!(err.contains("not contiguous"), "{err}");
    }

    #[test]
    fn parse_accepts_a_contiguous_table() {
        // Rows arrive unsorted (100 and 200 swapped), so the test pins that parse
        // sorts by number and aligns the tables with the opcode numbers.
        let mut numbers = (0..3669u16).collect::<Vec<_>>();
        numbers.swap(100, 200);
        let tsv = synthetic_tsv(&numbers);
        let opcodes = parse(tsv.as_bytes()).unwrap();
        assert_eq!(opcodes.len(), 3669);
        assert_eq!(opcodes[100].number, 100);
        assert_eq!(opcodes[100].name, "V_100");
        assert_eq!(opcodes[200].number, 200);
        assert_eq!(opcodes[200].name, "V_200");
        assert_eq!(opcodes[1356].name, "V_1356");
        assert_eq!(opcodes[3668].number, 3668);
    }
}
