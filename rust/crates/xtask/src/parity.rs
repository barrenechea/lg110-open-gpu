//! The parity corpus gate: the Rust and C++ compilers over the same serialized
//! NIR blobs, compared dword for dword.
//!
//! `cargo xtask parity-corpus` reads `rust/corpus/manifest.json`, verifies each
//! blob's sha256, builds a C++ replay that deserializes the blob and compiles it
//! through `lg1xx_aco_compile_nir`, builds the Rust replay (`rust/parity`, which
//! deserializes and compiles through `pipeline::compile_nir`), runs both under
//! `QEMU` on every entry and fails unless the dwords and the register counts
//! agree on 100% of the corpus. `cargo xtask corpus-capture` regenerates the
//! blobs and the manifest from the seed fixtures.
//!
//! The corpus starts from the p4 test fixture shapes and the serialized-NIR
//! replay path over the ACO path (`RUST_PORT.md` 6.2, unit 13z-ii). The
//! driver-produced half (glmark2-es2, CORNER, SHOW captured through the driver
//! under `LG1XX_DUMP_NIR`) lands with the meson wiring unit, because the crate is
//! not yet wired into the Mesa build and the driver capture needs that wiring.
//! That gap is recorded in `RUST_PORT.md`, a gap and not a defect.
//!
//! Both halves deserialize the same checked-in blob with the zeroed-options form
//! the driver replay uses (`lg1xx_nir_load`, `lg1xx_compiler.c:1020` to `:1069`),
//! so the two sides are driven from one value and a divergence is a real compiler
//! difference, not a harness artifact. The seed shapes are minimal hand-built
//! shaders that do not pass `nir_validate_shader`, so `NIR_DEBUG=novalidate` is
//! set for both halves. Validation is read-only and the dwords are unchanged.

use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};

use crate::{Paths, capture_stdout, cargo, gen_isa, run_command};

/// The corpus directory under the workspace, `rust/corpus`.
const CORPUS_DIR: &str = "corpus";
/// The manifest file name inside the corpus directory.
const MANIFEST: &str = "manifest.json";
/// The manifest format version this gate reads and writes.
const MANIFEST_VERSION: u64 = 1;
/// The blob file extension, shared with the C++ capture tool and pinned by a test.
const BLOB_EXT: &str = ".nirbin";
/// The compiled C++ parity tool, kept under the workspace target dir.
const PARITY_TOOL_DIR: &str = "target/parity";
/// The C++ tool source, shared by the capture and replay modes.
const PARITY_TOOL_SRC: &str = include_str!("parity_tool.cpp");

/// One seed fixture: the name of its blob, the `attr_src_formats` both
/// compilers receive and the env knobs to set for the run. The C++ tool source
/// builds the same names, and a test pins the two lists agree. One owner for
/// the manifest metadata.
struct Fixture {
    name: &'static str,
    attr_src_formats: &'static [u32],
    knobs: &'static [(&'static str, &'static str)],
}

/// The seed corpus. The p4 trivial shapes, both stages, one empty block each.
/// The driver-produced corpus lands with the meson wiring unit.
const FIXTURES: &[Fixture] = &[
    Fixture {
        name: "p4-trivial-vs",
        attr_src_formats: &[],
        knobs: &[],
    },
    Fixture {
        name: "p4-trivial-fs",
        attr_src_formats: &[],
        knobs: &[],
    },
];

/// The dev env Mesa source and build trees, relative to the repo root.
pub(crate) const MESA_SRC: &str = "build/trees/mesa-lg1xx-src";
pub(crate) const MESA_BUILD: &str = "build/trees/mesa-lg1xx-build";
/// The driver source dir under the Mesa source tree.
const DRV_DIR: &str = "src/gallium/drivers/lg1xx";
/// The ACO translation units compiled with the C++ cross compiler, the C++
/// reference objects.
const ACO_UNITS: &[&str] = &[
    "lg1xx_aco_ir",
    "lg1xx_aco_assembler",
    "lg1xx_aco_ra",
    "lg1xx_aco_scheduler",
    "lg1xx_aco_pipeline",
];
/// The ACO instruction selection unit, the C++ reference object.
const ACO_ISEL: &str = "lg1xx_aco/instruction_selection/lg1xx_aco_isel.cpp";
/// The C encoder, the byte-exact ISA table port, the C reference object.
const ENCODER_C: &str = "lg1xx_encoder.c";
/// The build-tree directories under the Mesa build tree that hold the C NIR
/// libraries, in link order. One owner for both the C++ tool link and the Rust
/// replay `RUSTFLAGS`, so a dev env library move fails one place, not two.
const NIR_LIB_DIRS: &[&str] = &[
    "src/compiler/nir",
    "src/compiler",
    "src/util",
    "src/util/blake3",
    "src/c11/impl",
];
/// The C NIR libraries both halves link, in the same order as [`NIR_LIB_DIRS`].
const NIR_LIBS: &[&str] = &["nir", "compiler", "mesa_util", "blake3", "mesa_util_c11"];

/// Builds the C++ parity tool: the ACO units, the isel unit, the C encoder and
/// the tool source, linked against the dev env cross libnir and its
/// dependencies, the shape the slice 13z-ii probe validated. Returns the
/// binary path.
fn build_parity_tool(paths: &Paths) -> Result<PathBuf, Box<dyn Error>> {
    let dir = paths.workspace.join(PARITY_TOOL_DIR);
    std::fs::create_dir_all(&dir)?;
    let src = dir.join("parity_tool.cpp");
    std::fs::write(&src, PARITY_TOOL_SRC)?;

    let drv = paths.repo.join(MESA_SRC).join(DRV_DIR);
    let cxx = cross_tool(paths, "g++");
    let cc = cross_tool(paths, "gcc");
    let incs = include_args(&paths.repo);
    let defs = [
        "-DLG1XX_HAVE_NIR",
        "-DHAVE_ENDIAN_H",
        "-DHAVE_PTHREAD",
        "-DHAVE_STRUCT_TIMESPEC",
    ];

    let mut objects: Vec<PathBuf> = Vec::new();
    for unit in ACO_UNITS {
        let obj = dir.join(format!("{unit}.o"));
        compile(
            &cxx,
            true,
            &defs,
            &incs,
            &drv.join("lg1xx_aco").join(format!("{unit}.cpp")),
            &obj,
        )?;
        objects.push(obj);
    }
    let isel_obj = dir.join("isel.o");
    compile(&cxx, true, &defs, &incs, &drv.join(ACO_ISEL), &isel_obj)?;
    objects.push(isel_obj);
    let encoder_obj = dir.join("encoder.o");
    compile(&cc, false, &defs, &incs, &drv.join(ENCODER_C), &encoder_obj)?;
    objects.push(encoder_obj);
    let tool_obj = dir.join("parity_tool.o");
    compile(&cxx, true, &defs, &incs, &src, &tool_obj)?;
    objects.push(tool_obj);

    let bin = dir.join("parity-tool");
    link(&cxx, &objects, &paths.repo.join(MESA_BUILD), &bin)?;
    Ok(bin)
}

/// The dev env cross compiler for `name`, `g++` or `gcc`.
fn cross_tool(paths: &Paths, name: &str) -> PathBuf {
    paths
        .repo
        .join(Paths::DEV_ENV)
        .join(Paths::DEV_ENV_BIN)
        .join(format!("{}{name}", Paths::CROSS_PREFIX))
}

/// The `-I` flags for the Mesa source and build trees and the driver dir, the
/// include set the slice 13z-ii probe used.
fn include_args(repo: &Path) -> Vec<String> {
    let mesa_src = repo.join(MESA_SRC);
    let mesa_build = repo.join(MESA_BUILD);
    let incs = [
        mesa_src.join("src"),
        mesa_src.join("src/compiler"),
        mesa_src.join("src/compiler/nir"),
        mesa_src.join("src/util"),
        mesa_src.join("include"),
        mesa_build.join("src"),
        mesa_build.join("src/compiler"),
        mesa_build.join("src/compiler/nir"),
        mesa_build.join("src/compiler/glsl"),
        mesa_build.join("src/util"),
        mesa_build.join("src/util/format"),
        mesa_build.join("src/c11"),
        mesa_build.join("include"),
        mesa_src.join(DRV_DIR),
    ];
    let mut args = Vec::new();
    for inc in incs {
        args.push("-I".to_string());
        args.push(inc.to_string_lossy().into_owned());
    }
    args
}

/// Compiles one source file with the cross tool, C++ or C.
fn compile(
    tool: &Path,
    cxx: bool,
    defs: &[&str],
    incs: &[String],
    src: &Path,
    obj: &Path,
) -> Result<(), Box<dyn Error>> {
    let mut command = Command::new(tool);
    if cxx {
        command.arg("-std=c++17");
    }
    command
        .args(defs)
        .args(incs)
        .arg("-c")
        .arg(src)
        .arg("-o")
        .arg(obj);
    run_command(command)?;
    Ok(())
}

/// Links the objects against the dev env cross libnir and its dependencies,
/// the link set the slice 13z-ii probe validated. The five libraries are
/// acyclic and the order below is topological, so no --start-group is needed,
/// the same as the Rust replay link.
fn link(
    cxx: &Path,
    objects: &[PathBuf],
    mesa_build: &Path,
    bin: &Path,
) -> Result<(), Box<dyn Error>> {
    let mut command = Command::new(cxx);
    command.args(objects);
    for dir in NIR_LIB_DIRS {
        command.arg("-L").arg(mesa_build.join(dir));
    }
    for lib in NIR_LIBS {
        command.arg(format!("-l{lib}"));
    }
    command.arg("-o").arg(bin);
    run_command(command)?;
    Ok(())
}

/// Regenerates the corpus blobs and the manifest from the seed fixtures.
pub(crate) fn capture(paths: &Paths) -> Result<(), Box<dyn Error>> {
    let corpus = paths.workspace.join(CORPUS_DIR);
    std::fs::create_dir_all(&corpus)?;
    let tool = build_parity_tool(paths)?;

    let mut command = qemu_command(&tool, paths);
    command.arg("capture").arg(&corpus);
    run_command(command)?;

    let mut entries = Vec::new();
    for fixture in FIXTURES {
        let blob = corpus.join(format!("{}{}", fixture.name, BLOB_EXT));
        let bytes =
            std::fs::read(&blob).map_err(|err| format!("cannot read {}: {err}", blob.display()))?;
        entries.push(json!({
            "name": fixture.name,
            "blob": format!("{}{}", fixture.name, BLOB_EXT),
            "sha256": gen_isa::sha256_hex(&bytes),
            "attr_src_formats": fixture.attr_src_formats,
            "knobs": fixture.knobs,
        }));
    }
    let manifest = json!({ "version": MANIFEST_VERSION, "entries": entries });
    let manifest_path = corpus.join(MANIFEST);
    std::fs::write(&manifest_path, serde_json::to_string_pretty(&manifest)?)?;
    eprintln!(
        "corpus-capture: wrote {} blobs and {MANIFEST}",
        FIXTURES.len()
    );
    Ok(())
}

/// Runs the parity corpus gate: verify the blobs, compile both halves on every
/// entry and compare.
pub(crate) fn run(paths: &Paths) -> Result<(), Box<dyn Error>> {
    let corpus = paths.workspace.join(CORPUS_DIR);
    let manifest_path = corpus.join(MANIFEST);
    let manifest: Value = serde_json::from_str(&std::fs::read_to_string(&manifest_path)?)?;
    let version = manifest["version"]
        .as_u64()
        .ok_or("manifest has no version")?;
    if version != MANIFEST_VERSION {
        return Err(
            format!("manifest version {version}, this gate reads {MANIFEST_VERSION}").into(),
        );
    }
    let entries = manifest["entries"]
        .as_array()
        .ok_or("manifest has no entries array")?;

    let manifest_names: Vec<&str> = entries
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    let fixture_names: Vec<&str> = FIXTURES.iter().map(|fixture| fixture.name).collect();
    if manifest_names != fixture_names {
        return Err(format!(
            "manifest entries {manifest_names:?} do not match the fixtures {fixture_names:?}"
        )
        .into());
    }

    for (i, entry) in entries.iter().enumerate() {
        let name = entry["name"].as_str().ok_or("entry without a name")?;
        let blob = entry["blob"]
            .as_str()
            .ok_or_else(|| format!("{name}: entry without a blob"))?;
        let want = entry["sha256"]
            .as_str()
            .ok_or_else(|| format!("{name}: entry without a sha256"))?;
        let bytes =
            std::fs::read(corpus.join(blob)).map_err(|err| format!("cannot read {blob}: {err}"))?;
        check_blob_sha256(name, want, &bytes)?;
        check_entry_metadata(entry, &FIXTURES[i])?;
    }

    let tool = build_parity_tool(paths)?;
    check_corpus_fresh(paths, &tool)?;
    let rust_replay = build_rust_replay(paths)?;

    let mut mismatches = 0;
    for entry in entries {
        let name = entry["name"].as_str().ok_or("entry without a name")?;
        let blob = entry["blob"]
            .as_str()
            .ok_or_else(|| format!("{name}: entry without a blob"))?;
        let formats = format_formats(&entry["attr_src_formats"])?;
        let knobs = read_knobs(entry)?;

        let cxx_out = run_replay(&tool, paths, &corpus.join(blob), &formats, &knobs)?;
        let rs_out = run_replay(&rust_replay, paths, &corpus.join(blob), &formats, &knobs)?;

        if replays_agree(&cxx_out, &rs_out) {
            eprintln!("  {name}: parity");
        } else {
            mismatches += 1;
            eprintln!("  MISMATCH {name}:\n    cxx  {cxx_out}\n    rust {rs_out}");
        }
    }

    if mismatches > 0 {
        return Err(format!("{mismatches} of {} corpus entries mismatch", entries.len()).into());
    }
    eprintln!(
        "parity-corpus: {}/{} entries match",
        entries.len(),
        entries.len()
    );
    Ok(())
}

/// Re-captures the corpus into a scratch dir and fails if any blob differs
/// from the checked-in corpus, so a changed fixture shape fails ci even when
/// nobody re-ran `corpus-capture`. The capture is deterministic, so a fresh
/// corpus and the checked-in one are byte-identical.
fn check_corpus_fresh(paths: &Paths, tool: &Path) -> Result<(), Box<dyn Error>> {
    let corpus = paths.workspace.join(CORPUS_DIR);
    let scratch = paths.workspace.join(PARITY_TOOL_DIR).join("freshness");
    std::fs::create_dir_all(&scratch)?;
    let mut command = qemu_command(tool, paths);
    command.arg("capture").arg(&scratch);
    run_command(command)?;
    for fixture in FIXTURES {
        let blob = format!("{}{}", fixture.name, BLOB_EXT);
        let fresh = std::fs::read(scratch.join(&blob))
            .map_err(|err| format!("cannot read the fresh {blob}: {err}"))?;
        let checked = std::fs::read(corpus.join(&blob))
            .map_err(|err| format!("cannot read {blob}: {err}"))?;
        if fresh != checked {
            return Err(format!(
                "{blob} differs from the checked-in corpus, re-run cargo xtask corpus-capture"
            )
            .into());
        }
    }
    Ok(())
}

/// Runs one replay binary on one blob under QEMU and returns its normalized
/// output. Both halves run with validation off, since the seed shapes fail
/// `nir_validate_shader` and `nir_deserialize` aborts on failure
/// (`nir_serialize.c:2391`). Validation is read-only, so the dwords are
/// unchanged.
fn run_replay(
    bin: &Path,
    paths: &Paths,
    blob: &Path,
    formats: &str,
    knobs: &[(&str, &str)],
) -> Result<String, Box<dyn Error>> {
    let mut command = qemu_command(bin, paths);
    command.arg(blob);
    if !formats.is_empty() {
        command.arg(formats);
    }
    command.env("NIR_DEBUG", "novalidate");
    for (name, value) in knobs {
        command.env(name, value);
    }
    let out = capture_stdout(command)?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// Builds the Rust replay crate for the `LoongArch` target with the dev env
/// cross linker and the C NIR libraries through `RUSTFLAGS`, the link set the
/// slice 13z-ii probe validated. Returns the binary path.
fn build_rust_replay(paths: &Paths) -> Result<PathBuf, Box<dyn Error>> {
    let manifest_path = paths.workspace.join("parity/Cargo.toml");
    let target_dir = paths.workspace.join("target/parity-replay");
    let mut command = cargo(&paths.workspace, None, &["build", "--locked"]);
    command
        .arg("--manifest-path")
        .arg(&manifest_path)
        .arg("--target")
        .arg(Paths::LOONGARCH)
        .arg("--target-dir")
        .arg(&target_dir)
        .env(
            crate::target_env(Paths::LOONGARCH, "LINKER"),
            paths.cross_gcc(),
        )
        .env("RUSTFLAGS", rust_link_flags(paths));
    run_command(command)?;
    Ok(target_dir.join(Paths::LOONGARCH).join("debug/lg1xx-parity"))
}

/// The `RUSTFLAGS` link set for the Rust replay: the same libraries the C++
/// tool links, in the same topological order. rustc forwards each `-l` to the
/// linker, which resolves the archives in command-line order, and these five
/// are acyclic, so no --start-group is needed. cargo splits `RUSTFLAGS` on
/// whitespace and does not honour quotes, so a repo path containing a space
/// would split one `-L` flag in two (recorded as a watch item in
/// `RUST_PORT.md`).
fn rust_link_flags(paths: &Paths) -> String {
    let build = paths.repo.join(MESA_BUILD);
    let mut flags: Vec<String> = Vec::new();
    for dir in NIR_LIB_DIRS {
        flags.push(format!("-L{}", build.join(dir).display()));
    }
    for lib in NIR_LIBS {
        flags.push(format!("-l{lib}"));
    }
    flags.join(" ")
}

/// Builds a command that runs a `LoongArch` binary under `QEMU` against the
/// dev env sysroot, the form the slice 13z-ii probe used.
fn qemu_command(bin: &Path, paths: &Paths) -> Command {
    let mut command = Command::new("qemu-loongarch64");
    command.arg("-L").arg(paths.sysroot()).arg(bin);
    command
}

/// Renders the `attr_src_formats` array as the comma-separated lowercase hex
/// the C++ tool parses. An absent field is no formats. A present-but-non-array
/// field or a non-numeric element is an error, matching `read_knobs`.
fn format_formats(value: &Value) -> Result<String, String> {
    if value.is_null() {
        return Ok(String::new());
    }
    let formats = value.as_array().ok_or("attr_src_formats is not an array")?;
    let mut parts = Vec::new();
    for item in formats {
        let number = item
            .as_u64()
            .ok_or("attr_src_formats entry is not a number")?;
        parts.push(format!("{number:x}"));
    }
    Ok(parts.join(","))
}

/// Reads the `knobs` manifest array into (name, value) pairs, treating an
/// absent field as no knobs and a present-but-non-array field or a malformed
/// pair as an error, the same strictness `format_formats` applies.
fn read_knobs(entry: &Value) -> Result<Vec<(&str, &str)>, Box<dyn Error>> {
    let knobs = &entry["knobs"];
    if knobs.is_null() {
        return Ok(Vec::new());
    }
    let knobs = knobs.as_array().ok_or("knobs is not an array")?;
    let mut out = Vec::new();
    for knob in knobs {
        let name = knob[0].as_str().ok_or("knob without a name")?;
        let value = knob[1].as_str().ok_or("knob without a value")?;
        out.push((name, value));
    }
    Ok(out)
}

/// True when the C++ and Rust replays produced byte-identical output for one
/// corpus entry, the parity decision the gate compares.
fn replays_agree(cxx_out: &str, rs_out: &str) -> bool {
    cxx_out == rs_out
}

/// Checks one blob's bytes against the sha256 the manifest pins, returning the
/// error the gate reports on a mismatch.
fn check_blob_sha256(name: &str, want: &str, bytes: &[u8]) -> Result<(), String> {
    let got = gen_isa::sha256_hex(bytes);
    if got == want {
        Ok(())
    } else {
        Err(format!("{name}: blob sha256 {got}, manifest says {want}"))
    }
}

/// Checks one manifest entry's compile metadata against its seed fixture: the
/// blob name, the `attr_src_formats` and the env knobs must agree, so a stale or
/// hand-edited manifest fails the gate instead of running with the wrong inputs.
fn check_entry_metadata(entry: &Value, fixture: &Fixture) -> Result<(), Box<dyn Error>> {
    let name = entry["name"].as_str().unwrap_or("?");
    let blob = entry["blob"]
        .as_str()
        .ok_or_else(|| format!("{name}: entry without a blob"))?;
    let want_blob = format!("{}{}", fixture.name, BLOB_EXT);
    if blob != want_blob {
        return Err(format!("{name}: manifest blob {blob}, fixtures {want_blob}").into());
    }
    let manifest_formats = format_formats(&entry["attr_src_formats"])?;
    let fixture_formats = format_formats(&serde_json::to_value(fixture.attr_src_formats)?)?;
    if manifest_formats != fixture_formats {
        return Err(format!(
            "{name}: manifest attr_src_formats {manifest_formats}, fixtures {fixture_formats}"
        )
        .into());
    }
    let manifest_knobs = read_knobs(entry)?;
    let fixture_knobs = fixture.knobs;
    if manifest_knobs != fixture_knobs {
        return Err(format!(
            "{name}: manifest knobs {manifest_knobs:?}, fixtures {fixture_knobs:?}"
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixture names and stages the C++ tool source builds, in source
    /// order, read from its `FIXTURES[]` array.
    fn cpp_tool_fixtures() -> Vec<(&'static str, &'static str)> {
        let mut fixtures = Vec::new();
        let mut in_array = false;
        for line in PARITY_TOOL_SRC.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("static const Fixture FIXTURES[]") {
                in_array = true;
                continue;
            }
            if !in_array {
                continue;
            }
            if trimmed == "};" {
                break;
            }
            let Some(rest) = trimmed.strip_prefix("{ \"") else {
                continue;
            };
            let Some(name_end) = rest.find('"') else {
                continue;
            };
            let name = &rest[..name_end];
            let after_name = &rest[name_end + 1..];
            let Some(comma) = after_name.find(',') else {
                continue;
            };
            let stage_field = &after_name[comma + 1..];
            let stage = stage_field
                .find('}')
                .map_or(stage_field, |end| &stage_field[..end])
                .trim();
            fixtures.push((name, stage));
        }
        fixtures
    }

    #[test]
    fn fixture_names_and_stages_match_the_cpp_tool_source() {
        let cpp = cpp_tool_fixtures();
        let xtask: Vec<&'static str> = FIXTURES.iter().map(|fixture| fixture.name).collect();
        let cpp_names: Vec<&'static str> = cpp.iter().copied().map(|(name, _)| name).collect();
        assert_eq!(xtask, cpp_names);
        assert_eq!(
            cpp,
            vec![
                ("p4-trivial-vs", "MESA_SHADER_VERTEX"),
                ("p4-trivial-fs", "MESA_SHADER_FRAGMENT"),
            ]
        );
    }

    #[test]
    fn blob_extension_matches_the_cpp_tool_source() {
        // The C++ capture tool names each blob with a "%s/%s<ext>" snprintf
        // format. Pull the extension it appends and pin it to BLOB_EXT so the
        // Rust and C++ halves cannot drift apart.
        let after_anchor = PARITY_TOOL_SRC
            .split_once("\"%s/%s")
            .map_or("", |(_, rest)| rest);
        let ext = after_anchor.split_once('"').map_or("", |(head, _)| head);
        assert_eq!(
            ext, BLOB_EXT,
            "the C++ tool blob extension differs from BLOB_EXT"
        );
    }

    #[test]
    fn format_formats_renders_a_hex_list() {
        let entry = json!({ "attr_src_formats": [16, 32] });
        assert_eq!(format_formats(&entry["attr_src_formats"]).unwrap(), "10,20");
        let absent = json!({});
        assert_eq!(format_formats(&absent["attr_src_formats"]).unwrap(), "");
        let non_numeric = json!({ "attr_src_formats": [16, "zz"] });
        assert!(format_formats(&non_numeric["attr_src_formats"]).is_err());
        let not_an_array = json!({ "attr_src_formats": 16 });
        assert!(format_formats(&not_an_array["attr_src_formats"]).is_err());
    }

    #[test]
    fn read_knobs_errors_on_a_non_array() {
        let non_array = json!({ "knobs": 5 });
        assert!(read_knobs(&non_array).is_err());
    }

    #[test]
    fn read_knobs_reads_a_pair_list() {
        let entry = json!({ "knobs": [["LG1XX_VTF", "1"]] });
        assert_eq!(read_knobs(&entry).unwrap(), vec![("LG1XX_VTF", "1")]);
        let empty = json!({});
        assert_eq!(read_knobs(&empty).unwrap(), Vec::<(&str, &str)>::new());
    }

    #[test]
    fn replays_agree_detects_a_one_word_divergence() {
        let same = "words 1 00000000\nregs 0 0";
        assert!(replays_agree(same, same));
        assert!(!replays_agree(same, "words 1 00000001\nregs 0 0"));
    }

    #[test]
    fn check_blob_sha256_detects_a_corrupted_blob() {
        let bytes = b"a serialized nir blob";
        let good = gen_isa::sha256_hex(bytes);
        assert!(check_blob_sha256("f", &good, bytes).is_ok());
        assert!(check_blob_sha256("f", "00", bytes).is_err());
    }

    #[test]
    fn check_entry_metadata_pins_blob_formats_and_knobs_to_the_fixture() {
        const FORMATS: &[u32] = &[16, 32];
        const KNOBS: &[(&str, &str)] = &[("A", "1")];
        let fixture = Fixture {
            name: "x",
            attr_src_formats: FORMATS,
            knobs: KNOBS,
        };
        let good = json!({
            "name": "x",
            "blob": "x.nirbin",
            "attr_src_formats": [16, 32],
            "knobs": [["A", "1"]]
        });
        assert!(check_entry_metadata(&good, &fixture).is_ok());
        let bad_blob = json!({
            "name": "x",
            "blob": "y.nirbin",
            "attr_src_formats": [16, 32],
            "knobs": [["A", "1"]]
        });
        assert!(check_entry_metadata(&bad_blob, &fixture).is_err());
        let bad_formats = json!({
            "name": "x",
            "blob": "x.nirbin",
            "attr_src_formats": [16],
            "knobs": [["A", "1"]]
        });
        assert!(check_entry_metadata(&bad_formats, &fixture).is_err());
        let bad_knobs = json!({
            "name": "x",
            "blob": "x.nirbin",
            "attr_src_formats": [16, 32],
            "knobs": []
        });
        assert!(check_entry_metadata(&bad_knobs, &fixture).is_err());
    }
}
