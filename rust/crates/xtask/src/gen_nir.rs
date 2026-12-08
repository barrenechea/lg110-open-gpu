//! `cargo xtask gen-nir` generates the checked-in NIR intrinsic metadata table
//! under `lg1xx-nir-bindings` from the dev env's generated Mesa NIR sources, and
//! checks that the checked-in table matches a fresh regeneration.
//!
//! The isel constant pass reads the `store_output` `write_mask` and `component`
//! through the generated accessors, whose body is
//! `instr->const_index[nir_intrinsic_infos[instr->intrinsic].index_map[FLAG] - 1]`.
//! `nir_intrinsic_infos` is declared `extern "C"` in the bindings with no
//! definition and the cargo tests link no C library, so this tool generates the
//! static `index_map` data the accessors read into the bindings crate, following
//! the `gen-isa` checked-in-plus-check pattern.
//!
//! The source is the dev env Mesa build tree, which `setup.sh` generates and
//! git-ignores, so the run skips when the tree is absent the way the G2 and G5
//! gates skip. The full drift gate wiring, the `MaybeUninit::zeroed()`
//! `Default` regeneration and the `LoongArch` `va_list` check stay the deferred
//! `gen-nir` watch items in `RUST_PORT.md`.

use std::error::Error;
use std::fmt::Write;
use std::fs;

use crate::Paths;

/// The dev env Mesa build tree, relative to the repo root. `setup.sh` generates
/// it, and it is git-ignored, so the run skips when it is absent.
const MESA_BUILD_TREE: &str = "build/trees/mesa-lg1xx-build";

/// The generated NIR intrinsics source and header, relative to the build tree.
const NIR_INTRINSICS_C: &str = "src/compiler/nir/nir_intrinsics.c";
const NIR_INTRINSICS_H: &str = "src/compiler/nir/nir_intrinsics.h";

/// The generated module in the bindings crate, relative to the rust workspace.
const GENERATED_MODULE: &str = "crates/lg1xx-nir-bindings/src/nir_intrinsics_meta.rs";

/// `nir_num_intrinsics`, the number of `nir_intrinsic_infos` entries and rows of
/// the generated table. A source whose entry count differs fails generation so a
/// drifted Mesa tree cannot emit a short or misaligned table.
const INTRINSIC_COUNT: usize = 965;

/// `NIR_INTRINSIC_NUM_INDEX_FLAGS`, the number of index flags and the width of
/// each generated row. A source whose flag count differs fails generation.
const INDEX_FLAG_COUNT: usize = 93;

/// The largest `const_index` slot an `index_map` may name, `NIR_INTRINSIC_MAX_CONST_INDEX`.
/// Slots are 1-based positions, so a parsed slot above this fails generation.
const MAX_CONST_INDEX: u8 = 9;

/// The `nir_intrinsic_index_flag` sentinel, which names the flag count and is not
/// a flag itself. The parser skips it.
const NUM_INDEX_FLAGS_SENTINEL: &str = "NIR_INTRINSIC_NUM_INDEX_FLAGS";

/// Generates the table, or with `check` compares a fresh regeneration against
/// the checked-in file and fails on any difference. Skips when the dev env Mesa
/// build tree is absent.
pub(crate) fn run(paths: &Paths, check: bool) -> Result<(), Box<dyn Error>> {
    let tree = paths.repo.join(MESA_BUILD_TREE);
    let c_path = tree.join(NIR_INTRINSICS_C);
    let h_path = tree.join(NIR_INTRINSICS_H);
    if !c_path.exists() || !h_path.exists() {
        eprintln!(
            "gen-nir: skipping, {MESA_BUILD_TREE} is absent, run build/recipes/dev-env/setup.sh"
        );
        return Ok(());
    }

    let c_source = fs::read_to_string(&c_path)?;
    let h_source = fs::read_to_string(&h_path)?;
    let flags = parse_index_flags(&h_source)?;
    let table = parse_infos(&c_source, &flags, INTRINSIC_COUNT)?;
    let content = generate(&table);

    let generated_path = paths.workspace.join(GENERATED_MODULE);
    if check {
        let on_disk = fs::read_to_string(&generated_path)
            .map_err(|err| format!("cannot read {GENERATED_MODULE}: {err}"))?;
        if on_disk != content {
            return Err(format!(
                "{GENERATED_MODULE} is stale, run `cargo xtask gen-nir` after regenerating the Mesa tree"
            )
            .into());
        }
        eprintln!("gen-nir: {GENERATED_MODULE} matches {MESA_BUILD_TREE}");
        Ok(())
    } else {
        if let Some(parent) = generated_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&generated_path, content)?;
        eprintln!("gen-nir: wrote {}", generated_path.display());
        Ok(())
    }
}

/// The `nir_intrinsic_index_flag` names in enum order, `NIR_INTRINSIC_BASE`
/// first, with the `NIR_INTRINSIC_NUM_INDEX_FLAGS` sentinel skipped. The C enum
/// assigns implicit values 0, 1, 2, ... in declaration order, so the position in
/// this list is the flag's value.
fn parse_index_flags(header: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let end_marker = "} nir_intrinsic_index_flag;";
    let end = header
        .find(end_marker)
        .ok_or_else(|| format!("{NIR_INTRINSICS_H} lacks {end_marker}"))?;
    let start = header[..end]
        .rfind("typedef enum")
        .ok_or_else(|| format!("{NIR_INTRINSICS_H} has no enum before {end_marker}"))?;
    let body = &header[start..end];

    // The parser below maps each flag to its declaration position, which equals
    // its value only while the C enum assigns implicit values. An explicit
    // `= value` would shift the position away from the value and misalign every
    // row that maps the flag, so reject it instead of emitting a wrong table.
    if body.contains('=') {
        return Err(format!(
            "{NIR_INTRINSICS_H} index flag enum assigns an explicit value, the position parser needs implicit values"
        )
        .into());
    }

    let mut flags: Vec<String> = Vec::new();
    let mut word = String::new();
    for ch in body.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            word.push(ch);
        } else {
            flush_flag(&mut word, &mut flags);
        }
    }
    flush_flag(&mut word, &mut flags);

    if flags.len() != INDEX_FLAG_COUNT {
        return Err(format!(
            "expected {INDEX_FLAG_COUNT} index flags, found {}",
            flags.len()
        )
        .into());
    }
    Ok(flags)
}

/// Appends `word` to `flags` when it is a real flag, a `NIR_INTRINSIC_` identifier
/// that is not the count sentinel. The enum body holds only identifiers, commas,
/// braces and whitespace, so any other word is not a flag.
fn flush_flag(word: &mut String, flags: &mut Vec<String>) {
    if word.starts_with("NIR_INTRINSIC_") && word != NUM_INDEX_FLAGS_SENTINEL {
        flags.push(word.clone());
    }
    word.clear();
}

/// One parsed `nir_intrinsic_infos` entry's `index_map`, a row of the generated
/// table, `index_map[flag_value] = slot` for every flag the entry maps and `0`
/// for the rest.
type InfoRow = [u8; INDEX_FLAG_COUNT];

/// The `index_map` of every `nir_intrinsic_infos` entry, in array order, which is
/// the intrinsic enum order the C++ accessor indexes by. `expected_count` is the
/// number of entries the source must hold, `INTRINSIC_COUNT` for the real tree.
fn parse_infos(
    c_source: &str,
    flags: &[String],
    expected_count: usize,
) -> Result<Vec<InfoRow>, Box<dyn Error>> {
    let mut table: Vec<InfoRow> = Vec::new();
    let mut in_array = false;
    let mut current: Option<InfoRow> = None;

    for line in c_source.lines() {
        if !in_array {
            if line.starts_with("const nir_intrinsic_info nir_intrinsic_infos") {
                in_array = true;
            }
            continue;
        }
        // The array closes with a column-0 `};` before the next array.
        if line == "};" {
            break;
        }
        // Entries open with a column-0 `{` and close with a column-0 `},`. The
        // nested `src_components`, `indices` and `index_map` braces are indented,
        // so an exact column-0 match is an entry boundary.
        if line == "{" {
            current = Some([0; INDEX_FLAG_COUNT]);
            continue;
        }
        if line == "}," {
            if let Some(row) = current.take() {
                table.push(row);
            }
            continue;
        }
        if let Some((flag, slot)) = parse_index_map_entry(line)? {
            let value = flags
                .iter()
                .position(|name| *name == flag)
                .ok_or_else(|| format!("index_map names unknown flag {flag:?}"))?;
            if slot == 0 || slot > MAX_CONST_INDEX {
                return Err(format!(
                    "index_map for {flag:?} has slot {slot}, outside 1..{MAX_CONST_INDEX}"
                )
                .into());
            }
            if let Some(row) = current.as_mut() {
                row[value] = slot;
            }
        }
    }

    if table.len() != expected_count {
        return Err(format!(
            "expected {expected_count} nir_intrinsic_infos entries, found {}",
            table.len()
        )
        .into());
    }
    Ok(table)
}

/// Parses one `[NIR_INTRINSIC_FLAG] = slot,` line of an `index_map`, or `None`
/// for any other line. Only `index_map` uses the bracketed `flag = slot` form, so
/// this never matches the bare `indices` or `src_components` lists. Once a line
/// opens with a `[NIR_INTRINSIC_` flag its value must parse, a malformed slot is
/// drift and fails loudly instead of dropping the entry into a silent zero row.
fn parse_index_map_entry(line: &str) -> Result<Option<(String, u8)>, Box<dyn Error>> {
    let line = line.trim();
    if !line.starts_with('[') {
        return Ok(None);
    }
    let Some(bracket_end) = line.find(']') else {
        return Ok(None);
    };
    let flag = line[1..bracket_end].trim();
    if !flag.starts_with("NIR_INTRINSIC_") {
        return Ok(None);
    }
    let rest = line[bracket_end + 1..].trim();
    let Some(rest) = rest.strip_prefix('=') else {
        return Ok(None);
    };
    let slot_str = rest.trim().trim_end_matches(',').trim();
    let slot = slot_str
        .parse::<u8>()
        .map_err(|err| format!("index_map slot {slot_str:?} for {flag:?} does not parse: {err}"))?;
    Ok(Some((flag.to_owned(), slot)))
}

/// The full content of the generated module: the header prose and the table.
fn generate(table: &[InfoRow]) -> String {
    let mut out = String::with_capacity(table.len() * 200 + 512);
    out.push_str("//! Generated NIR intrinsic metadata. `cargo xtask gen-nir` writes\n");
    out.push_str("//! this file from the dev env Mesa build tree's `nir_intrinsics.c` and\n");
    out.push_str("//! `nir_intrinsics.h`. Do not edit it by hand. The run skips when the\n");
    out.push_str("//! build tree is absent, and the full drift gate is a deferred `gen-nir`\n");
    out.push_str("//! watch item, see RUST_PORT.md.\n");
    out.push('\n');
    out.push_str("/// The `index_map` of each NIR intrinsic, indexed by intrinsic enum value\n");
    let _ = writeln!(
        out,
        "/// `0..{}`, each row the `NIR_INTRINSIC_NUM_INDEX_FLAGS` index-flag slots.",
        INTRINSIC_COUNT - 1
    );
    out.push_str("/// The row for intrinsic `i` is `nir_intrinsic_infos[i].index_map`, and\n");
    out.push_str("/// `row[flag]` is the 1-based `const_index` slot the flag lives at, `0`\n");
    out.push_str("/// when the intrinsic does not map it. Ported data for the\n");
    out.push_str("/// `nir_intrinsic_write_mask` and `nir_intrinsic_component` accessors.\n");
    out.push_str("#[rustfmt::skip]\n");
    let _ = writeln!(
        out,
        "pub static NIR_INTRINSIC_INDEX_MAP: [[u8; {INDEX_FLAG_COUNT}]; {}] = [",
        table.len()
    );
    for row in table {
        let cells: Vec<String> = row.iter().map(ToString::to_string).collect();
        out.push_str("    [");
        out.push_str(&cells.join(", "));
        out.push_str("],\n");
    }
    out.push_str("];\n");
    out
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;

    use super::{
        INDEX_FLAG_COUNT, generate, parse_index_flags, parse_index_map_entry, parse_infos,
    };

    fn synthetic_header() -> String {
        let mut body = String::from("typedef enum {\n");
        for index in 0..INDEX_FLAG_COUNT {
            let _ = writeln!(body, "   NIR_INTRINSIC_FLAG_{index},");
        }
        body.push_str("   NIR_INTRINSIC_NUM_INDEX_FLAGS,\n} nir_intrinsic_index_flag;\n");
        body
    }

    #[test]
    fn flag_parser_keeps_enum_order_and_skips_the_sentinel() {
        let flags = parse_index_flags(&synthetic_header()).unwrap();
        assert_eq!(flags.len(), INDEX_FLAG_COUNT);
        assert_eq!(flags[0], "NIR_INTRINSIC_FLAG_0");
        assert_eq!(flags[INDEX_FLAG_COUNT - 1], "NIR_INTRINSIC_FLAG_92");
        assert!(!flags.iter().any(|f| f == "NIR_INTRINSIC_NUM_INDEX_FLAGS"));
    }

    #[test]
    fn flag_parser_rejects_a_missing_enum() {
        let err = parse_index_flags("no enum here").unwrap_err().to_string();
        assert!(err.contains("lacks"), "{err}");
    }

    #[test]
    fn flag_parser_rejects_a_wrong_flag_count() {
        let header = synthetic_header().replace("NIR_INTRINSIC_FLAG_92,", "");
        let err = parse_index_flags(&header).unwrap_err().to_string();
        assert!(err.contains("expected 93 index flags"), "{err}");
    }

    #[test]
    fn flag_parser_rejects_an_explicit_value() {
        // An explicit value would shift the flag position away from its value,
        // so the position parser rejects it instead of misaligning every row.
        let header =
            synthetic_header().replace("NIR_INTRINSIC_FLAG_5,", "NIR_INTRINSIC_FLAG_5 = 50,");
        let err = parse_index_flags(&header).unwrap_err().to_string();
        assert!(err.contains("explicit value"), "{err}");
    }

    #[test]
    fn index_map_entry_parser_reads_bracketed_slots() {
        assert_eq!(
            parse_index_map_entry("      [NIR_INTRINSIC_BASE] = 1,").unwrap(),
            Some(("NIR_INTRINSIC_BASE".to_owned(), 1))
        );
        assert_eq!(parse_index_map_entry("   .name = \"x\",").unwrap(), None);
        assert_eq!(
            parse_index_map_entry("      NIR_INTRINSIC_BASE,").unwrap(),
            None
        );
        assert_eq!(
            parse_index_map_entry("   .src_components = {").unwrap(),
            None
        );
    }

    #[test]
    fn index_map_entry_parser_rejects_an_unparseable_slot() {
        // A slot above the u8 range, a hex value or a negative is drift,
        // the parser must fail instead of dropping the entry into a silent
        // zero row.
        for slot in ["300", "0x2", "-1"] {
            let line = format!("      [NIR_INTRINSIC_BASE] = {slot},");
            let err = parse_index_map_entry(&line).unwrap_err().to_string();
            assert!(err.contains("does not parse"), "{err}");
        }
    }

    fn synthetic_c(entries: &[(&str, &[(&str, u8)])]) -> String {
        let mut out =
            String::from("const nir_intrinsic_info nir_intrinsic_infos[nir_num_intrinsics] = {\n");
        for (name, map) in entries {
            out.push_str("{\n   .name = \"");
            out.push_str(name);
            out.push_str("\",\n");
            if !map.is_empty() {
                out.push_str("   .index_map = {\n");
                for (flag, slot) in *map {
                    out.push_str("      [");
                    out.push_str(flag);
                    out.push_str("] = ");
                    out.push_str(&slot.to_string());
                    out.push_str(",\n");
                }
                out.push_str("    },\n");
            }
            out.push_str("   .flags = 0,\n},\n");
        }
        out.push_str("};\n");
        out.push_str("const char *nir_intrinsic_index_names[93] = {\n   \"base\",\n};\n");
        out
    }

    fn flags() -> Vec<String> {
        (0..INDEX_FLAG_COUNT)
            .map(|index| format!("NIR_INTRINSIC_FLAG_{index}"))
            .collect()
    }

    #[test]
    fn info_parser_reads_rows_in_array_order() {
        let source = synthetic_c(&[
            ("abort", &[]),
            (
                "store_output",
                &[("NIR_INTRINSIC_FLAG_1", 3), ("NIR_INTRINSIC_FLAG_10", 4)],
            ),
        ]);
        let rows = parse_infos(&source, &flags(), 2).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0], [0; INDEX_FLAG_COUNT]);
        assert_eq!(rows[1][1], 3);
        assert_eq!(rows[1][10], 4);
        assert_eq!(rows[1][0], 0);
    }

    #[test]
    fn info_parser_rejects_a_wrong_entry_count() {
        let source = synthetic_c(&[("abort", &[])]);
        let err = parse_infos(&source, &flags(), 965).unwrap_err().to_string();
        assert!(err.contains("expected 965"), "{err}");
    }

    #[test]
    fn info_parser_rejects_an_unknown_flag() {
        let source = synthetic_c(&[("x", &[("NIR_INTRINSIC_NOPE", 1)])]);
        let err = parse_infos(&source, &flags(), 1).unwrap_err().to_string();
        assert!(err.contains("unknown flag"), "{err}");
    }

    #[test]
    fn info_parser_rejects_a_slot_out_of_range() {
        let source = synthetic_c(&[("x", &[("NIR_INTRINSIC_FLAG_0", 0)])]);
        let err = parse_infos(&source, &flags(), 1).unwrap_err().to_string();
        assert!(err.contains("outside 1..9"), "{err}");

        let source = synthetic_c(&[("x", &[("NIR_INTRINSIC_FLAG_0", 10)])]);
        let err = parse_infos(&source, &flags(), 1).unwrap_err().to_string();
        assert!(err.contains("outside 1..9"), "{err}");
    }

    #[test]
    fn generate_emits_one_row_per_intrinsic() {
        let table = vec![[0; INDEX_FLAG_COUNT], {
            let mut row = [0; INDEX_FLAG_COUNT];
            row[1] = 3;
            row
        }];
        let content = generate(&table);
        assert!(content.contains("pub static NIR_INTRINSIC_INDEX_MAP: [[u8; 93]; 2] = ["));
        // Two rows, so two `],` cell closings after the header.
        assert_eq!(content.matches("],\n").count(), 2);
    }
}
