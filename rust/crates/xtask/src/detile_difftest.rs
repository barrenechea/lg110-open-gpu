//! The detile differential harness: the Rust `lg1xx-hw` readback detile buffer
//! functions against the C `lg1xx_state_map.c` ones, byte for byte, on the host.
//!
//! It covers the unit 14c-ii detile family, `detile_rgba8_pitch` and
//! `detile_rgba8`. The tile and pitch-unify functions are covered by the sibling
//! `tile_difftest` harness. This one adds the two buffer functions that turn a
//! tiled readback into a linear buffer.
//!
//! `lg1xx-hw` is `no_std` with `forbid(unsafe_code)` and sits in the mesa profile,
//! which forbids build scripts, so the C state map cannot be linked into it. This
//! harness lives in `xtask`, which the `ci` `LoongArch` cross steps exclude and
//! which already drives a host `cc`. It is `forbid(unsafe_code)` too, so there is
//! no FFI: the harness generates a small C `main` that fills a deterministic src
//! buffer, calls the C detile function into a zeroed dst buffer, compiles it with
//! `cc` next to `lg1xx_state_map.c`, runs it, and compares its return value and
//! dst bytes with the Rust functions called in-process for the same cases.
//!
//! The src buffer is filled by one formula on both sides, `src[i] = i * 131 + 57`
//! truncated to a byte, so the C and the Rust read identical input bytes. The dst
//! buffer is `w * h * 4` bytes, zeroed on both sides, and the harness compares it
//! byte for byte together with the return value. A case whose src is too short or
//! whose width or height is invalid returns false on both sides and leaves the dst
//! untouched, which the comparison also checks.
//!
//! `lg1xx_state_map.c` is not self-contained, so the harness supplies a stub
//! `util/u_debug.h` and stubs for the seven external `lg1xx_` functions it
//! references. The detile functions call none of them, so the stubs only satisfy
//! the linker.
//!
//! The C reads its environment gates with `getenv`, which a `no_std` crate cannot
//! do, so every gate is an explicit parameter on the Rust side and the harness
//! drives both sides from one value: the C side via `setenv` before each call, the
//! Rust side via the argument. `lg1xx_detile_rgba8_pitch` reads the three tile
//! gates through `lg1xx_tile_addr`, and `lg1xx_detile_rgba8` additionally reads
//! the pitch gates through `lg1xx_image_srd_pitch`. Every case sets all eight gates,
//! so no case inherits a stale gate left by a previous one. The swap knobs use the
//! `lg1xx_env_truthy` rule and the unification a string gate, but the harness drives
//! the knobs with `1`/`0` and the unification with its three C strings, each read
//! identically to the C.
//!
//! Unlike the SRD harness these functions return a `bool` and write a buffer, so
//! each case emits its return value followed by the dst bytes and the comparison is
//! a return value plus a byte buffer, not a single scalar.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;
use std::process::Command;

use lg1xx_hw::pitch::SrdPitchGates;
use lg1xx_hw::tile::{TileGates, TileUnify, detile_rgba8, detile_rgba8_pitch};

/// The C state map source directory, relative to the repository root.
const STATE_MAP_DIR: &str = "src/userspace/mesa-lg1xx/src/gallium/drivers/lg1xx";

/// The stub `util/u_debug.h` the harness writes next to the generated `main.c`, so
/// `lg1xx_state_map.c` finds `debug_get_bool_option`. The detile path never calls
/// it, so the stub only has to link. It mirrors the Mesa default-when-unset
/// semantics.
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

/// The fixed C prologue: the feature macro, the includes, the `fill_src` helper,
/// the seven stubs and the open of `main`. The per-case blocks are appended after
/// it. The detile functions need no float or word helper, so there is no `emit`.
const PREAMBLE: &str = r#"/* setenv is POSIX and -std=c11 hides it on glibc without a feature macro. */
#define _DEFAULT_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "lg1xx_state_map.h"

/* The deterministic src fill, the same formula the Rust side uses, so both read
 * identical input bytes. */
static void fill_src(uint8_t *src, unsigned len) {
    for (unsigned i = 0; i < len; i++) src[i] = (uint8_t)(i * 131u + 57u);
}

/* Stubs for the seven external lg1xx functions lg1xx_state_map.c references.
 * The detile functions this harness invokes call none of them, so the stubs only
 * satisfy the linker. lg1xx_rb_swap_fix stands in for the real one in
 * lg1xx_context.c:1325, which the detile path does not read. */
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

/// One differential input: a typed value for one C detile function. Each variant
/// mirrors one C signature, so `c_call` and `rust_call` agree on the argument
/// order by construction. The gates are the environment values the C reads and the
/// Rust takes as parameters.
#[derive(Debug)]
enum Case {
    /// The explicit-pitch detile, mirroring `lg1xx_detile_rgba8_pitch`. `pitch_el`
    /// is the explicit pitch in elements, a C argument rather than a gate.
    DetilePitch {
        src_len: usize,
        w: u32,
        h: u32,
        pitch_el: u32,
        gates: TileGates,
    },
    /// The width-derived detile, mirroring `lg1xx_detile_rgba8`. It forwards to
    /// the explicit-pitch function with `pitch_el = image_srd_pitch(w)`, so it
    /// carries the pitch gates that drive that derivation.
    DetileDerived {
        src_len: usize,
        w: u32,
        h: u32,
        srd: SrdPitchGates,
        gates: TileGates,
    },
}

impl Case {
    /// The family name, for the per-family parity summary.
    fn family(&self) -> &'static str {
        match self {
            Case::DetilePitch { .. } => "detile_pitch",
            Case::DetileDerived { .. } => "detile_derived",
        }
    }

    fn w(&self) -> u32 {
        match self {
            Case::DetilePitch { w, .. } | Case::DetileDerived { w, .. } => *w,
        }
    }

    fn h(&self) -> u32 {
        match self {
            Case::DetilePitch { h, .. } | Case::DetileDerived { h, .. } => *h,
        }
    }

    fn src_len(&self) -> usize {
        match self {
            Case::DetilePitch { src_len, .. } | Case::DetileDerived { src_len, .. } => *src_len,
        }
    }

    /// The dst buffer length, `w * h * 4` bytes. INFALLIBLE: the harness bounds
    /// `w` and `h` to at most 64, so the product fits a `usize` and `try_from`
    /// never fails.
    fn dst_len(&self) -> usize {
        let bytes = u64::from(self.w()) * u64::from(self.h()) * 4;
        usize::try_from(bytes).unwrap_or(usize::MAX)
    }

    /// The src buffer length as a `u32` for the C `unsigned` argument. INFALLIBLE:
    /// the harness bounds `src_len` below `u32::MAX`, so it always converts.
    fn src_len_u32(&self) -> u32 {
        u32::try_from(self.src_len()).unwrap_or(u32::MAX)
    }

    /// The environment gate values for this case, as the `(SrdPitchGates,
    /// TileGates)` pair [`all_gate_stmts`] drives. An explicit-pitch case carries
    /// no pitch gates of its own, so its `SrdPitchGates` take the C default and the
    /// harness sets them anyway to leave no stale gate. Every case sets all eight
    /// gates.
    fn gate_inputs(&self) -> (SrdPitchGates, TileGates) {
        match self {
            Case::DetilePitch { gates, .. } => (SrdPitchGates::default(), *gates),
            Case::DetileDerived { srd, gates, .. } => (*srd, *gates),
        }
    }

    /// The result from the Rust function: the return value and the dst buffer, for
    /// one comparison against the C side.
    fn rust_call(&self) -> (bool, Vec<u8>) {
        let src = fill_src(self.src_len());
        let mut dst = vec![0u8; self.dst_len()];
        let ret = match self {
            Case::DetilePitch {
                w,
                h,
                pitch_el,
                gates,
                ..
            } => detile_rgba8_pitch(&src, *w, *h, *pitch_el, &mut dst, *gates),
            Case::DetileDerived {
                w, h, srd, gates, ..
            } => detile_rgba8(&src, *w, *h, &mut dst, *srd, *gates),
        };
        (ret, dst)
    }

    /// The generated C block for this case: set the gates, fill a deterministic
    /// src, allocate and zero a dst, call the C function and print its return value
    /// followed by the dst bytes.
    fn c_call(&self, idx: usize) -> String {
        let (srd, tile) = self.gate_inputs();
        let gate_stmts = all_gate_stmts(srd, tile);
        let src_len = u32_arg(self.src_len_u32());
        let w = u32_arg(self.w());
        let h = u32_arg(self.h());
        let call = match self {
            Case::DetilePitch { pitch_el, .. } => format!(
                "lg1xx_detile_rgba8_pitch((const void *)src, (uint64_t)src_len, {w}, {h}, {}, \
                 (void *)dst)",
                u32_arg(*pitch_el)
            ),
            Case::DetileDerived { .. } => format!(
                "lg1xx_detile_rgba8((const void *)src, (uint64_t)src_len, {w}, {h}, (void *)dst)"
            ),
        };
        format!(
            "    {{ {gate_stmts}\n\
             unsigned src_len = {src_len};\n\
             uint8_t *src = (uint8_t *)malloc(src_len);\n\
             fill_src(src, src_len);\n\
             unsigned dst_len = {w} * {h} * 4u;\n\
             uint8_t *dst = (uint8_t *)calloc(dst_len, 1);\n\
             int ret = {call};\n\
             printf(\"%d %d\", {idx}, ret);\n\
             for (unsigned i = 0; i < dst_len; i++) printf(\" %02x\", dst[i]);\n\
             printf(\"\\n\");\n\
             free(src); free(dst); }}\n"
        )
    }
}

/// The deterministic src fill, the same formula as the C `fill_src`, so both sides
/// read identical input bytes. Each byte is `i * 131 + 57` truncated to a byte.
fn fill_src(len: usize) -> Vec<u8> {
    let mut src = vec![0u8; len];
    for (i, byte) in src.iter_mut().enumerate() {
        // INFALLIBLE: the harness bounds len below 2^32, so the index fits a u32,
        // and the masked value always fits a u8.
        let idx = u32::try_from(i).unwrap_or(u32::MAX);
        let value = idx.wrapping_mul(131).wrapping_add(57) & 0xff;
        *byte = u8::try_from(value).unwrap_or(0);
    }
    src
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

/// The eight `setenv` statements driving the pitch and tile gates from the same
/// values the Rust side takes. Four pitch gates drive `lg1xx_image_srd_pitch`,
/// which `lg1xx_detile_rgba8` reads, and the three tile gates drive
/// `lg1xx_tile_addr`, which both detile functions read. The fifth,
/// `LG1XX_SRD_PITCH_POW2`, is set to leave no stale gate but the detile path does
/// not read it. The swap knobs use the `lg1xx_env_truthy` rule and the
/// unification a string gate, but `1`/`0` and the three C strings read identically
/// to the C, which is what the harness drives.
fn all_gate_stmts(srd: SrdPitchGates, tile: TileGates) -> String {
    format!(
        "{}{}{}{}{}{}{}{}",
        gate_stmt("LG1XX_SRD_PITCH_POW2", srd.srd_pitch_pow2),
        gate_stmt("LG1XX_PITCH_UNIFY", srd.pitch_unify),
        gate_stmt("LG1XX_PITCH_MIN64", srd.pitch_min64),
        gate_stmt("LG1XX_SRD_PITCH_ALIGN", srd.srd_pitch_align),
        gate_stmt("LG1XX_PAD_256", srd.pad_256),
        gate_stmt("LG1XX_TILE_XY_SWAP", tile.xy_swap),
        gate_stmt("LG1XX_TILE_MACRO_SWAP", tile.macro_swap),
        setenv_stmt("LG1XX_TILE_PERM_UNIFY", tile.unify.c_value()),
    )
}

/// A C `unsigned` argument in decimal with a `U` suffix, the value the Rust side
/// passes unchanged.
fn u32_arg(value: u32) -> String {
    format!("{value}U")
}

/// The deterministic gate-coverage cases, the branches the validation, the
/// read-bounds check and the pitch derivation open.
#[expect(
    clippy::too_many_lines,
    reason = "a flat table of detile gate-coverage cases, one comment block per case"
)]
fn base_cases() -> Vec<Case> {
    vec![
        // Explicit-pitch detile, readback on a full 4x4 tile: the readback index
        // makes the detile the identity.
        Case::DetilePitch {
            src_len: 65536,
            w: 4,
            h: 4,
            pitch_el: 16,
            gates: TileGates {
                unify: TileUnify::Readback,
                ..TileGates::default()
            },
        },
        // Explicit-pitch detile, present (default): the 2x2 sub-block order.
        Case::DetilePitch {
            src_len: 65536,
            w: 8,
            h: 8,
            pitch_el: 16,
            gates: TileGates::default(),
        },
        // Explicit-pitch detile with xy_swap.
        Case::DetilePitch {
            src_len: 65536,
            w: 8,
            h: 8,
            pitch_el: 32,
            gates: TileGates {
                xy_swap: true,
                ..TileGates::default()
            },
        },
        // Explicit-pitch detile with macro_swap.
        Case::DetilePitch {
            src_len: 65536,
            w: 8,
            h: 8,
            pitch_el: 32,
            gates: TileGates {
                macro_swap: true,
                ..TileGates::default()
            },
        },
        // Explicit-pitch detile at off: the readback linear order differs from
        // present, the arm the C keeps distinct.
        Case::DetilePitch {
            src_len: 65536,
            w: 8,
            h: 8,
            pitch_el: 32,
            gates: TileGates {
                unify: TileUnify::Off,
                ..TileGates::default()
            },
        },
        // Explicit-pitch detile, invalid zero width.
        Case::DetilePitch {
            src_len: 65536,
            w: 0,
            h: 4,
            pitch_el: 16,
            gates: TileGates::default(),
        },
        // Explicit-pitch detile, invalid zero height.
        Case::DetilePitch {
            src_len: 65536,
            w: 4,
            h: 0,
            pitch_el: 16,
            gates: TileGates::default(),
        },
        // Explicit-pitch detile, invalid width not a multiple of four.
        Case::DetilePitch {
            src_len: 65536,
            w: 5,
            h: 4,
            pitch_el: 16,
            gates: TileGates::default(),
        },
        // Explicit-pitch detile, invalid zero pitch.
        Case::DetilePitch {
            src_len: 65536,
            w: 4,
            h: 4,
            pitch_el: 0,
            gates: TileGates::default(),
        },
        // Explicit-pitch detile, short src: P * bands = 256 > 64, the read-bounds
        // check rejects it.
        Case::DetilePitch {
            src_len: 64,
            w: 4,
            h: 4,
            pitch_el: 16,
            gates: TileGates::default(),
        },
        // Explicit-pitch detile, src exactly P * bands = 256: the read-bounds check
        // passes on the boundary.
        Case::DetilePitch {
            src_len: 256,
            w: 4,
            h: 4,
            pitch_el: 16,
            gates: TileGates::default(),
        },
        // Width-derived detile, default pitch gates: the derived pitch forwards to
        // the explicit-pitch function.
        Case::DetileDerived {
            src_len: 65536,
            w: 4,
            h: 8,
            srd: SrdPitchGates::default(),
            gates: TileGates {
                unify: TileUnify::Readback,
                ..TileGates::default()
            },
        },
        // Width-derived detile with min64: the derived pitch floors at 64.
        Case::DetileDerived {
            src_len: 65536,
            w: 4,
            h: 8,
            srd: SrdPitchGates {
                pitch_min64: true,
                ..SrdPitchGates::default()
            },
            gates: TileGates::default(),
        },
        // Width-derived detile with unify off: the derived pitch is the masked
        // width, so a wrong pitch would change the band offset and the output.
        Case::DetileDerived {
            src_len: 65536,
            w: 8,
            h: 4,
            srd: SrdPitchGates {
                pitch_unify: false,
                ..SrdPitchGates::default()
            },
            gates: TileGates::default(),
        },
    ]
}

/// The bound on the random case count, so the harness stays fast.
const RANDOM_CASE_COUNT: usize = 200;

/// The random case seed, fixed so the harness is deterministic. The bytes spell
/// `DETILE`.
const RANDOM_SEED: u64 = 0x44_45_54_49_4c_45;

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

/// A random [`SrdPitchGates`], each gate drawn independently.
fn random_srd(rng: &mut Rng) -> SrdPitchGates {
    SrdPitchGates {
        srd_pitch_pow2: rng.below(2) == 0,
        pitch_unify: rng.below(2) == 0,
        pitch_min64: rng.below(2) == 0,
        srd_pitch_align: rng.below(2) == 0,
        pad_256: rng.below(2) == 0,
    }
}

/// One random case across the two families. The width is a multiple of four and at
/// most 64, the height at most 64, and the src is generously large so every tile
/// address lands inside it for any gate combination.
fn random_case(rng: &mut Rng) -> Case {
    let w = 4 * (1 + rand_u32(rng, 16));
    let h = 1 + rand_u32(rng, 64);
    let src_len = 65536;
    match rng.below(2) {
        0 => Case::DetilePitch {
            src_len,
            w,
            h,
            pitch_el: rand_u32(rng, 64) + 1,
            gates: random_gates(rng),
        },
        _ => Case::DetileDerived {
            src_len,
            w,
            h,
            srd: random_srd(rng),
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

/// One parsed C result: the return value and the dst bytes.
#[derive(Debug, PartialEq)]
struct CCase {
    ret: bool,
    dst: Vec<u8>,
}

/// Generates the C `main` that runs every case and prints one line per case.
fn generate_main(cases: &[Case]) -> String {
    let mut main = String::from(PREAMBLE);
    for (idx, case) in cases.iter().enumerate() {
        main.push_str(&case.c_call(idx));
    }
    main.push_str("    return 0;\n}\n");
    main
}

/// Parses the driver output, one `idx ret dst-bytes` line per case.
fn parse_results(stdout: &str) -> Result<Vec<CCase>, Box<dyn Error>> {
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
        let ret_field = fields.next().ok_or("driver line without a return value")?;
        let ret = match ret_field {
            "0" => false,
            "1" => true,
            other => return Err(format!("line {line_no}: bad return value {other}").into()),
        };
        let mut dst = Vec::new();
        for token in fields {
            let byte = u8::from_str_radix(token, 16)
                .map_err(|e| format!("line {line_no}: bad dst byte {token}: {e}"))?;
            dst.push(byte);
        }
        results.push(CCase { ret, dst });
    }
    Ok(results)
}

/// One case's comparison: the Rust and C return values and dst buffers agree.
fn compare_one(case: &Case, c: &CCase) -> Result<(), String> {
    let (rust_ret, rust_dst) = case.rust_call();
    if rust_ret != c.ret {
        return Err(format!("return mismatch rust {rust_ret}, C {}", c.ret));
    }
    if c.dst.len() != case.dst_len() {
        return Err(format!(
            "dst length mismatch rust {}, C {}",
            rust_dst.len(),
            c.dst.len()
        ));
    }
    if rust_dst != c.dst {
        let first = rust_dst
            .iter()
            .zip(c.dst.iter())
            .position(|(a, b)| a != b)
            .unwrap_or(0);
        return Err(format!("dst buffer mismatch at byte {first}"));
    }
    Ok(())
}

/// Compares the Rust and C results case by case and reports per-family parity,
/// returning the number of mismatching cases.
fn compare(cases: &[Case], c_results: &[CCase]) -> Result<usize, Box<dyn Error>> {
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
        match compare_one(case, &c_results[idx]) {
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
        "detile-difftest: {passed}/{total} cases match across {} families",
        per_family.len()
    );
    for (family, (pass, count)) in &per_family {
        eprintln!("  {family}: {pass}/{count}");
    }

    Ok(mismatches)
}

/// Builds the C driver for `cases`, runs it and parses its output. The caller owns
/// the returned directory: the harness keeps it on a mismatch so the generated C
/// can be inspected.
fn build_and_run(
    cases: &[Case],
    paths: &crate::Paths,
) -> Result<(Vec<CCase>, PathBuf), Box<dyn Error>> {
    let main_src = generate_main(cases);
    let dir = paths
        .workspace
        .join("target/detile-difftest")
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
            "cc failed to build the detile differential driver. The generated C is at {}. \
             cc said: {}",
            dir.display(),
            String::from_utf8_lossy(&compile.stderr)
        )
        .into());
    }

    let ran = Command::new(&bin_path).output()?;
    if !ran.status.success() {
        return Err(format!(
            "the detile differential driver exited with {}. The generated C is at {}",
            ran.status,
            dir.display()
        )
        .into());
    }
    let c_results = parse_results(&String::from_utf8_lossy(&ran.stdout))?;
    Ok((c_results, dir))
}

/// Builds, runs and compares the detile differential harness. Wired into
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

    /// An explicit-pitch detile case for the comparison side of a test.
    fn detile_pitch_case() -> Case {
        Case::DetilePitch {
            src_len: 65536,
            w: 4,
            h: 4,
            pitch_el: 16,
            gates: TileGates::default(),
        }
    }

    #[test]
    fn compare_one_passes_on_matching_results() {
        let case = detile_pitch_case();
        let (ret, dst) = case.rust_call();
        assert!(compare_one(&case, &CCase { ret, dst }).is_ok());
    }

    #[test]
    fn compare_one_fails_on_a_return_mismatch() {
        let case = detile_pitch_case();
        let (ret, dst) = case.rust_call();
        assert!(compare_one(&case, &CCase { ret: !ret, dst }).is_err());
    }

    #[test]
    fn compare_one_fails_on_a_dst_mismatch() {
        let case = detile_pitch_case();
        let (ret, dst) = case.rust_call();
        let mut bad = dst.clone();
        if let Some(first) = bad.first_mut() {
            *first = first.wrapping_add(1);
        }
        assert!(compare_one(&case, &CCase { ret, dst: bad }).is_err());
    }

    #[test]
    fn parse_results_reads_one_result_line() {
        let results = parse_results("0 1 ab cd\n").unwrap();
        assert_eq!(
            results,
            vec![CCase {
                ret: true,
                dst: vec![0xab, 0xcd],
            }]
        );
    }

    #[test]
    fn parse_results_reads_an_empty_dst() {
        let results = parse_results("0 0\n").unwrap();
        assert_eq!(
            results,
            vec![CCase {
                ret: false,
                dst: vec![]
            }]
        );
    }

    #[test]
    fn parse_results_skips_blank_lines() {
        let results = parse_results("\n0 1 ab\n\n").unwrap();
        assert_eq!(
            results,
            vec![CCase {
                ret: true,
                dst: vec![0xab],
            }]
        );
    }

    #[test]
    fn parse_results_rejects_an_out_of_order_index() {
        assert!(parse_results("0 1\n2 0\n").is_err());
    }

    #[test]
    fn parse_results_rejects_a_bad_return_value() {
        assert!(parse_results("0 2\n").is_err());
    }

    #[test]
    fn parse_results_rejects_a_bad_dst_byte() {
        assert!(parse_results("0 1 zz\n").is_err());
    }

    #[test]
    fn compare_rejects_a_driver_result_count_mismatch() {
        let cases = vec![detile_pitch_case()];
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
        // base_cases alone reaches both families, so a union test would pass even
        // if random_cases regressed to nothing. Assert each set on its own so every
        // one is load-bearing.
        for cases in [base_cases(), random_cases()] {
            let mut families: Vec<&str> = cases.iter().map(Case::family).collect();
            families.sort_unstable();
            families.dedup();
            assert_eq!(families.len(), 2, "a case set does not reach all families");
        }
    }

    #[test]
    fn fill_src_matches_the_c_formula() {
        // The C fills src[i] = (uint8_t)(i * 131 + 57). This pins the Rust copy
        // against the known values, so a Rust-side change fails here, and a C-side
        // change fails the harness at ci runtime when the two outputs are
        // compared. 0*131+57 = 57, 1*131+57 = 188, 2*131+57 = 319 truncates to 63.
        let src = fill_src(8);
        assert_eq!(src[0], 57u8);
        assert_eq!(src[1], 188u8);
        assert_eq!(src[2], 63u8);
    }
}
