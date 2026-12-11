//! The pure helpers of the parity replay binary, split from the bin so the
//! host `cargo test --lib` runs them without the C NIR library the bin links.
//! See `main.rs` for the replay itself and the crate root for why this crate is
//! a standalone workspace root.

/// Parses a comma-separated list of hex `u32` values, the `attr_src_formats`
/// the driver passes to the compiler. An optional `0x` or `0X` prefix is
/// accepted, matching the C++ `strtoul` base-16 parse. An empty string is no
/// formats.
pub fn parse_formats(spec: &str) -> Result<Vec<u32>, String> {
    let mut formats = Vec::new();
    for part in spec.split(',') {
        // The C++ trims space and tab by hand, skips an empty token, then
        // strtoul skips leading whitespace (C isspace: is_ascii_whitespace
        // plus vertical tab). Mirror that order so a whitespace-only token
        // reaches the parse and is rejected, not skipped.
        let part = part.trim_matches([' ', '\t']);
        if part.is_empty() {
            continue;
        }
        let part = part.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\u{000b}');
        let digits = part
            .strip_prefix("0x")
            .or_else(|| part.strip_prefix("0X"))
            .unwrap_or(part);
        let value = u32::from_str_radix(digits, 16)
            .map_err(|err| format!("bad attr_src_format {part:?}: {err}"))?;
        formats.push(value);
    }
    Ok(formats)
}

#[cfg(test)]
mod tests {
    use super::parse_formats;

    #[test]
    fn parse_formats_reads_a_hex_list() {
        assert_eq!(parse_formats("0x10, 0x20").unwrap(), vec![0x10, 0x20]);
    }

    #[test]
    fn parse_formats_treats_an_empty_string_as_no_formats() {
        assert_eq!(parse_formats("").unwrap(), Vec::<u32>::new());
        assert_eq!(parse_formats(" , ").unwrap(), Vec::<u32>::new());
    }

    #[test]
    fn parse_formats_rejects_a_non_hex_value() {
        assert!(parse_formats("0x10, zz").is_err());
    }

    #[test]
    fn parse_formats_trims_like_the_cpp_parse() {
        // strtoul skips a leading newline, so it parses; a trailing newline is
        // not trimmed by hand, so from_str_radix rejects it.
        assert_eq!(parse_formats("\n0x10").unwrap(), vec![0x10]);
        assert!(parse_formats("0x10\n").is_err());
    }

    #[test]
    fn parse_formats_rejects_a_whitespace_only_token() {
        // The C++ hand trim leaves a newline token and strtoul performs no
        // conversion, so the endptr check rejects it. A space or tab token is
        // trimmed to empty and skipped instead.
        assert!(parse_formats("\n").is_err());
        assert!(parse_formats("0x10,\n,0x20").is_err());
    }
}
