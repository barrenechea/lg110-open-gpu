//! The tiling differential harness: the Rust `lg1xx-hw` tiling and pitch-unify
//! functions against the C `lg1xx_state_map.c` ones, value for value, on the host.
//!
//! It covers the unit 14c pure-computation family, `pitch_uni_el`, `tile_perm`,
//! `tile_perm_linear` and `tile_addr`. The detile buffer functions and the fuzz
//! targets land with 14c-ii.
//!
//! `lg1xx-hw` is `no_std` with `forbid(unsafe_code)` and sits in the mesa profile,
//! which forbids build scripts, so the C state map cannot be linked into it. This
//! harness lives in `xtask`, which the `ci` `LoongArch` cross steps exclude and
//! which already drives a host `cc`. It is `forbid(unsafe_code)` too, so there is
//! no FFI: the harness generates a small C `main` that calls the C functions with
//! the arguments baked in, compiles it with `cc` next to `lg1xx_state_map.c`, runs
//! it, and compares its values with the Rust functions called in-process for the
//! same cases.
//!
//! `lg1xx_state_map.c` is not self-contained, so the harness supplies a stub
//! `util/u_debug.h` and stubs for the seven external `lg1xx_` functions it
//! references. The tile and pitch-unify functions this harness invokes call none
//! of them, so the stubs only satisfy the linker.
//!
//! The C reads its environment gates with `getenv`, which a `no_std` crate cannot
//! do, so every gate is an explicit parameter on the Rust side and the harness
//! drives both sides from one value: the C side via `setenv` before each call, the
//! Rust side via the argument. `LG1XX_PITCH_MIN64` gates the `pitch_uni_el`
//! fallback, and `LG1XX_TILE_XY_SWAP`, `LG1XX_TILE_MACRO_SWAP` and
//! `LG1XX_TILE_PERM_UNIFY` gate the tile addressing. Every case sets all four, so
//! no case inherits a stale gate left by a previous one. The two swap knobs use
//! the `lg1xx_env_truthy` rule and the unification is a string gate, but the
//! harness drives the knobs with `1`/`0` and the unification with its three C
//! strings, each read identically to the C.
//!
//! Unlike the SRD harness these functions return a scalar, so each case emits one
//! 64-bit value and the comparison is a single value, not a word list. The C side
//! casts every result to `unsigned long long`, so a `u32` and a `u64` result print
//! through one path.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;
use std::process::Command;

use lg1xx_hw::pitch::pitch_uni_el;
use lg1xx_hw::tile::{TileGates, TileUnify, tile_addr, tile_perm, tile_perm_linear};

/// The C state map source directory, relative to the repository root.
const STATE_MAP_DIR: &str = "src/userspace/mesa-lg1xx/src/gallium/drivers/lg1xx";

/// The stub `util/u_debug.h` the harness writes next to the generated `main.c`, so
/// `lg1xx_state_map.c` finds `debug_get_bool_option`. The tile and pitch-unify
/// path never calls it, so the stub only has to link. It mirrors the Mesa
/// default-when-unset semantics.
const STUB_U_DEBUG_H: &str = r"#ifndef STUB_U_DEBUG_H
#define STUB_U_DEBUG_H
#include <stdlib.h>
static inline int debug_get_bool_option(const char *name, int def) {
    const char *v = getenv(name);
    if (!v || !v[0]) return def;
    return v[0] != '0';
}
#endif
";

/// The fixed C prologue: the feature macro, the includes, the seven stubs and the
/// open of `main`. The per-case blocks are appended after it. The tile and
/// pitch-unify functions need no float or word helper, so there is no `emit`.
const PREAMBLE: &str = r#"/* setenv is POSIX and -std=c11 hides it on glibc without a feature macro. */
#define _DEFAULT_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "lg1xx_state_map.h"

/* Stubs for the seven external lg1xx functions lg1xx_state_map.c references.
 * The tile and pitch-unify functions this harness invokes call none of them, so
 * the stubs only satisfy the linker. lg1xx_rb_swap_fix stands in for the real
 * one in lg1xx_context.c:1325, which the tile path does not read. */
void lg1xx_draw_state_init(struct lg1xx_draw_state *s) { (void)s; }
void lg1xx_draw_state_set_initiator(struct lg1xx_draw_state *s, unsigned prim,
                                    unsigned num_attrs, unsigned varying) {
    (void)s; (void)prim; (void)num_attrs; (void)varying;
}
void lg1xx_draw_state_set_vertex_count(struct lg1xx_draw_state *s, unsigned n) {
    (void)s; (void)n;
}
void lg1xx_draw_state_set_va(struct lg1xx_draw_state *s, unsigned lo_slot,
                              uint64_t va) {
    (void)s; (void)lo_slot; (void)va;
}
void lg1xx_draw_state_set_event_va(struct lg1xx_draw_state *s, uint64_t va1,
                                    uint64_t va2) {
    (void)s; (void)va1; (void)va2;
}
void lg1xx_draw_state_set_x11_patches(struct lg1xx_draw_state *s, uint64_t cb_va) {
    (void)s; (void)cb_va;
}
uint32_t lg1xx_rb_swap_fix(void) { return 1u; }

int main(void) {
"#;

/// One differential input: a typed value for one C function. Each variant mirrors
/// one C signature, so `c_call` and `rust_call` agree on the argument order by
/// construction. The gates are the environment values the C reads and the Rust
/// takes as parameters.
#[derive(Debug)]
enum Case {
    /// The pitch-unify helper, mirroring `lg1xx_pitch_uni_el`. `min64` is the
    /// resolved `LG1XX_PITCH_MIN64` gate the C reads inside `lg1xx_pitch_pow2_el`.
    PitchUni {
        width: u32,
        stride_bytes: u32,
        min64: bool,
    },
    /// The present-path tile-in index, mirroring `lg1xx_tile_perm`.
    TilePerm { x: u32, y: u32, gates: TileGates },
    /// The linear tile-in index, mirroring `lg1xx_tile_perm_linear`.
    TilePermLinear { x: u32, y: u32, gates: TileGates },
    /// The unified tile address, mirroring `lg1xx_tile_addr`.
    TileAddr {
        x: u32,
        y: u32,
        band_pitch: u32,
        linear_order: bool,
        gates: TileGates,
    },
}

impl Case {
    /// The family name, for the per-family parity summary.
    fn family(&self) -> &'static str {
        match self {
            Case::PitchUni { .. } => "pitch_uni",
            Case::TilePerm { .. } => "tile_perm",
            Case::TilePermLinear { .. } => "tile_perm_linear",
            Case::TileAddr { .. } => "tile_addr",
        }
    }

    /// The environment gate values for this case, as the `(min64, TileGates)` pair
    /// [`all_gate_stmts`] drives. A pitch-unify case carries only `min64`, so its
    /// tile gates take the C default, and a tile case carries only [`TileGates`],
    /// so its `min64` takes the C default off. Every case sets all four gates, so
    /// no case inherits a stale gate.
    fn gate_inputs(&self) -> (bool, TileGates) {
        match self {
            Case::PitchUni { min64, .. } => (*min64, TileGates::default()),
            Case::TilePerm { gates, .. }
            | Case::TilePermLinear { gates, .. }
            | Case::TileAddr { gates, .. } => (false, *gates),
        }
    }

    /// The result from the Rust function, driven by this case's values, widened to
    /// `u64` so one comparison path covers the `u32` and `u64` results.
    fn rust_call(&self) -> u64 {
        match self {
            Case::PitchUni {
                width,
                stride_bytes,
                min64,
            } => u64::from(pitch_uni_el(*width, *stride_bytes, *min64)),
            Case::TilePerm { x, y, gates } => u64::from(tile_perm(*x, *y, *gates)),
            Case::TilePermLinear { x, y, gates } => u64::from(tile_perm_linear(*x, *y, *gates)),
            Case::TileAddr {
                x,
                y,
                band_pitch,
                linear_order,
                gates,
            } => tile_addr(*x, *y, *band_pitch, *linear_order, *gates),
        }
    }

    /// The generated C block for this case, calling the C function with the
    /// arguments baked in and the environment gates set from the same values the
    /// Rust side takes.
    fn c_call(&self, idx: usize) -> String {
        let (min64, gates) = self.gate_inputs();
        let gate_stmts = all_gate_stmts(min64, gates);
        let call = match self {
            Case::PitchUni {
                width,
                stride_bytes,
                ..
            } => format!(
                "lg1xx_pitch_uni_el({}, {})",
                u32_arg(*width),
                u32_arg(*stride_bytes)
            ),
            Case::TilePerm { x, y, .. } => {
                format!("lg1xx_tile_perm({}, {})", u32_arg(*x), u32_arg(*y))
            }
            Case::TilePermLinear { x, y, .. } => {
                format!("lg1xx_tile_perm_linear({}, {})", u32_arg(*x), u32_arg(*y))
            }
            Case::TileAddr {
                x,
                y,
                band_pitch,
                linear_order,
                ..
            } => format!(
                "lg1xx_tile_addr({}, {}, {}, {})",
                u32_arg(*x),
                u32_arg(*y),
                u32_arg(*band_pitch),
                bool_arg(*linear_order)
            ),
        };
        format!(
            "    {{ {gate_stmts} printf(\"%d %llu\\n\", {idx}, (unsigned long long){call}); }}\n"
        )
    }
}

/// A `setenv` statement driving one environment gate from the same value the Rust
/// side takes as its parameter.
fn setenv_stmt(name: &str, value: &str) -> String {
    format!("setenv(\"{name}\", \"{value}\", 1); ")
}

/// A `setenv` statement driving one boolean environment gate from the same value
/// the Rust side takes as its boolean gate parameter.
fn gate_stmt(name: &str, on: bool) -> String {
    setenv_stmt(name, if on { "1" } else { "0" })
}

/// The four `setenv` statements driving the pitch-unify and tile gates from the
/// same values the Rust side takes. The two swap knobs use the `lg1xx_env_truthy`
/// rule and the unification a string gate, but `1`/`0` and the three C strings
/// read identically to the C, which is what the harness drives.
fn all_gate_stmts(min64: bool, gates: TileGates) -> String {
    format!(
        "{}{}{}{}",
        gate_stmt("LG1XX_PITCH_MIN64", min64),
        gate_stmt("LG1XX_TILE_XY_SWAP", gates.xy_swap),
        gate_stmt("LG1XX_TILE_MACRO_SWAP", gates.macro_swap),
        setenv_stmt("LG1XX_TILE_PERM_UNIFY", gates.unify.c_value()),
    )
}

/// A C `uint32_t` argument in decimal, the value the Rust side passes unchanged.
fn u32_arg(value: u32) -> String {
    format!("{value}U")
}

/// A C `bool` argument, `true` or `false`, the value the Rust side passes
/// unchanged. `<stdbool.h>` is in the C header, so both macros are defined.
fn bool_arg(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// The deterministic gate-coverage cases, the branches the environment gates open
/// and the arm where `tile_perm` and `tile_perm_linear` differ at `off`.
fn base_cases() -> Vec<Case> {
    vec![
        // pitch_uni_el stride arm: stride 512 -> 512 / 4 = 128, which differs
        // from the width-210 fallback 256, so the case discriminates the arm.
        Case::PitchUni {
            width: 210,
            stride_bytes: 512,
            min64: false,
        },
        // pitch_uni_el fallback arm, min64 off: width 210 -> 256.
        Case::PitchUni {
            width: 210,
            stride_bytes: 0,
            min64: false,
        },
        // pitch_uni_el fallback arm, min64 on: width 4 -> 64.
        Case::PitchUni {
            width: 4,
            stride_bytes: 0,
            min64: true,
        },
        // tile_perm present: x 0, y 1 -> the present index 2.
        Case::TilePerm {
            x: 0,
            y: 1,
            gates: TileGates {
                unify: TileUnify::Present,
                ..TileGates::default()
            },
        },
        // tile_perm readback: x 0, y 1 -> the readback index 4.
        Case::TilePerm {
            x: 0,
            y: 1,
            gates: TileGates {
                unify: TileUnify::Readback,
                ..TileGates::default()
            },
        },
        // tile_perm off: x 0, y 1 -> the present index 2, the old un-unified
        // semantics, which already returned present.
        Case::TilePerm {
            x: 0,
            y: 1,
            gates: TileGates {
                unify: TileUnify::Off,
                ..TileGates::default()
            },
        },
        // tile_perm with xy_swap: x 1, y 0 present -> the swapped index 2.
        Case::TilePerm {
            x: 1,
            y: 0,
            gates: TileGates {
                xy_swap: true,
                ..TileGates::default()
            },
        },
        // tile_perm_linear present: x 0, y 1 -> the present index 2.
        Case::TilePermLinear {
            x: 0,
            y: 1,
            gates: TileGates::default(),
        },
        // tile_perm_linear off: x 0, y 1 -> the readback index 4, which differs
        // from tile_perm at off. This is the arm the C keeps distinct.
        Case::TilePermLinear {
            x: 0,
            y: 1,
            gates: TileGates {
                unify: TileUnify::Off,
                ..TileGates::default()
            },
        },
        // tile_addr normal: x 1, y 5 -> 1*256 + 0*64 + 3*4 = 268.
        Case::TileAddr {
            x: 1,
            y: 5,
            band_pitch: 256,
            linear_order: false,
            gates: TileGates::default(),
        },
        // tile_addr with the macro swap: the band and column exchange,
        // 0*256 + 1*64 + 3*4 = 76.
        Case::TileAddr {
            x: 1,
            y: 5,
            band_pitch: 256,
            linear_order: false,
            gates: TileGates {
                macro_swap: true,
                ..TileGates::default()
            },
        },
        // tile_addr at off with the linear order: the readback index 5,
        // 1*256 + 0*64 + 5*4 = 276, versus 268 for the present index.
        Case::TileAddr {
            x: 1,
            y: 5,
            band_pitch: 256,
            linear_order: true,
            gates: TileGates {
                unify: TileUnify::Off,
                ..TileGates::default()
            },
        },
    ]
}

/// The bound on the random case count, so the harness stays fast.
const RANDOM_CASE_COUNT: usize = 200;

/// The random case seed, fixed so the harness is deterministic. The bytes spell
/// `TILE_HW`.
const RANDOM_SEED: u64 = 0x54_49_4c_45_5f_48_57;

/// A splitmix64 generator, the deterministic source of the random cases.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    /// The next 64-bit value.
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_79ea_c087);
        z ^ (z >> 31)
    }

    /// A value below `bound`, `bound` at least 1.
    fn below(&mut self, bound: u64) -> u64 {
        self.next_u64() % bound.max(1)
    }
}

/// A random `u32` below `bound`. INFALLIBLE: every caller passes a bound at most
/// `u32::MAX + 1`, so the masked result fits a `u32` and `try_from` never fails.
fn rand_u32(rng: &mut Rng, bound: u64) -> u32 {
    u32::try_from(rng.below(bound)).unwrap_or(u32::MAX)
}

/// A random [`TileGates`], each knob and the unification drawn independently.
fn random_gates(rng: &mut Rng) -> TileGates {
    TileGates {
        xy_swap: rng.below(2) == 0,
        macro_swap: rng.below(2) == 0,
        unify: match rng.below(3) {
            0 => TileUnify::Present,
            1 => TileUnify::Readback,
            _ => TileUnify::Off,
        },
    }
}

/// One random case across the four families.
fn random_case(rng: &mut Rng) -> Case {
    match rng.below(4) {
        0 => Case::PitchUni {
            width: rand_u32(rng, 0x0002_0000),
            stride_bytes: rand_u32(rng, 0x0002_0000),
            min64: rng.below(2) == 0,
        },
        1 => Case::TilePerm {
            x: rand_u32(rng, 0x0002_0000),
            y: rand_u32(rng, 0x0002_0000),
            gates: random_gates(rng),
        },
        2 => Case::TilePermLinear {
            x: rand_u32(rng, 0x0002_0000),
            y: rand_u32(rng, 0x0002_0000),
            gates: random_gates(rng),
        },
        _ => Case::TileAddr {
            x: rand_u32(rng, 0x0002_0000),
            y: rand_u32(rng, 0x0002_0000),
            band_pitch: rand_u32(rng, 0x0002_0000),
            linear_order: rng.below(2) == 0,
            gates: random_gates(rng),
        },
    }
}

/// The random case set, deterministic from [`RANDOM_SEED`].
fn random_cases() -> Vec<Case> {
    let mut rng = Rng::new(RANDOM_SEED);
    (0..RANDOM_CASE_COUNT)
        .map(|_| random_case(&mut rng))
        .collect()
}

/// The parsed C output: one value per case, in case order.
type COutput = Vec<u64>;

/// Generates the C `main` that runs every case and prints one line per case.
fn generate_main(cases: &[Case]) -> String {
    let mut main = String::from(PREAMBLE);
    for (idx, case) in cases.iter().enumerate() {
        main.push_str(&case.c_call(idx));
    }
    main.push_str("    return 0;\n}\n");
    main
}

/// Parses the driver output, one `idx value` line per case, into the values.
fn parse_results(stdout: &str) -> Result<COutput, Box<dyn Error>> {
    let mut results = Vec::new();
    for (line_no, line) in stdout.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split_whitespace();
        let idx: usize = fields
            .next()
            .ok_or("driver line without an index")?
            .parse()
            .map_err(|e| format!("line {line_no}: bad index: {e}"))?;
        if idx != results.len() {
            return Err(format!("line {line_no}: index {idx} out of order").into());
        }
        let value: u64 = fields
            .next()
            .ok_or("driver line without a value")?
            .parse()
            .map_err(|e| format!("line {line_no}: bad value: {e}"))?;
        results.push(value);
    }
    Ok(results)
}

/// One case's comparison: the Rust and C values must agree.
fn compare_one(case: &Case, c: u64) -> Result<(), String> {
    let rust = case.rust_call();
    if rust != c {
        return Err(format!("value mismatch rust {rust}, C {c}"));
    }
    Ok(())
}

/// Compares the Rust and C results case by case and reports per-family parity,
/// returning the number of mismatching cases.
fn compare(cases: &[Case], c_results: &[u64]) -> Result<usize, Box<dyn Error>> {
    if c_results.len() != cases.len() {
        return Err(format!(
            "the driver produced {} results for {} cases",
            c_results.len(),
            cases.len()
        )
        .into());
    }
    let mut per_family: BTreeMap<&'static str, (usize, usize)> = BTreeMap::new();
    let mut mismatches = 0;
    for (idx, case) in cases.iter().enumerate() {
        let entry = per_family.entry(case.family()).or_default();
        entry.1 += 1;
        match compare_one(case, c_results[idx]) {
            Ok(()) => entry.0 += 1,
            Err(detail) => {
                mismatches += 1;
                eprintln!("  MISMATCH case {idx}: {detail}, case {case:?}");
            }
        }
    }

    let mut passed = 0;
    let mut total = 0;
    for (pass, count) in per_family.values() {
        passed += *pass;
        total += *count;
    }
    eprintln!(
        "tile-difftest: {passed}/{total} cases match across {} families",
        per_family.len()
    );
    for (family, (pass, count)) in &per_family {
        eprintln!("  {family}: {pass}/{count}");
    }

    Ok(mismatches)
}

/// Builds the C driver for `cases`, runs it and parses its output into one value
/// per case. The caller owns the returned directory: the harness keeps it on a
/// mismatch so the generated C can be inspected.
fn build_and_run(
    cases: &[Case],
    paths: &crate::Paths,
) -> Result<(COutput, PathBuf), Box<dyn Error>> {
    let main_src = generate_main(cases);
    let dir = paths
        .workspace
        .join("target/tile-difftest")
        .join(format!("all-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    std::fs::create_dir_all(dir.join("util"))?;
    std::fs::write(dir.join("main.c"), &main_src)?;
    std::fs::write(dir.join("util/u_debug.h"), STUB_U_DEBUG_H)?;
    let bin_path = dir.join("driver");

    let state_map_dir = paths.repo.join(STATE_MAP_DIR);
    let state_map_c = state_map_dir.join("lg1xx_state_map.c");
    let compile = Command::new(crate::HOST_CC)
        .args(["-std=c11", "-DNDEBUG"])
        .arg("-I")
        .arg(&state_map_dir)
        .arg("-I")
        .arg(&dir)
        .arg(dir.join("main.c"))
        .arg(&state_map_c)
        .arg("-o")
        .arg(&bin_path)
        .output()?;
    if !compile.status.success() {
        return Err(format!(
            "cc failed to build the tiling differential driver. The generated C is at {}. \
             cc said: {}",
            dir.display(),
            String::from_utf8_lossy(&compile.stderr)
        )
        .into());
    }

    let ran = Command::new(&bin_path).output()?;
    if !ran.status.success() {
        return Err(format!(
            "the tiling differential driver exited with {}. The generated C is at {}",
            ran.status,
            dir.display()
        )
        .into());
    }
    let c_results = parse_results(&String::from_utf8_lossy(&ran.stdout))?;
    Ok((c_results, dir))
}

/// Builds, runs and compares the tiling differential harness. Wired into
/// `cargo xtask ci`.
pub(crate) fn run(paths: &crate::Paths) -> Result<(), Box<dyn Error>> {
    let mut cases = base_cases();
    cases.extend(random_cases());
    let (c_results, dir) = build_and_run(&cases, paths)?;
    let mismatches = compare(&cases, &c_results)
        .map_err(|err| format!("{err}. The generated C is at {}", dir.display()))?;
    if mismatches > 0 {
        return Err(format!(
            "{mismatches} of {} cases mismatch. The generated C is at {}",
            cases.len(),
            dir.display()
        )
        .into());
    }
    drop(std::fs::remove_dir_all(&dir));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tile-address case for the comparison side of a test.
    fn tile_addr_case() -> Case {
        Case::TileAddr {
            x: 1,
            y: 5,
            band_pitch: 256,
            linear_order: false,
            gates: TileGates::default(),
        }
    }

    #[test]
    fn compare_one_passes_on_matching_values() {
        assert!(compare_one(&tile_addr_case(), 268).is_ok());
    }

    #[test]
    fn compare_one_fails_on_a_value_mismatch() {
        assert!(compare_one(&tile_addr_case(), 269).is_err());
    }

    #[test]
    fn parse_results_reads_one_result_line() {
        let results = parse_results("0 268\n").unwrap();
        assert_eq!(results, vec![268]);
    }

    #[test]
    fn parse_results_skips_blank_lines() {
        let results = parse_results("\n0 268\n\n").unwrap();
        assert_eq!(results, vec![268]);
    }

    #[test]
    fn parse_results_rejects_an_out_of_order_index() {
        assert!(parse_results("0 268\n2 276\n").is_err());
    }

    #[test]
    fn parse_results_rejects_a_bad_value() {
        assert!(parse_results("0 zz\n").is_err());
    }

    #[test]
    fn compare_rejects_a_driver_result_count_mismatch() {
        let cases = vec![tile_addr_case()];
        assert!(compare(&cases, &[]).is_err());
    }

    #[test]
    fn random_cases_are_deterministic() {
        assert_eq!(
            generate_main(&random_cases()),
            generate_main(&random_cases())
        );
    }

    #[test]
    fn each_case_set_covers_every_family() {
        // base_cases alone reaches all 4 families, so a union test would pass even
        // if random_cases regressed to nothing. Assert each set on its own so every
        // one is load-bearing.
        for cases in [base_cases(), random_cases()] {
            let mut families: Vec<&str> = cases.iter().map(Case::family).collect();
            families.sort_unstable();
            families.dedup();
            assert_eq!(families.len(), 4, "a case set does not reach all families");
        }
    }
}
