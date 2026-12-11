//! The CB surface differential harness: the Rust `lg1xx-hw` `cb_surface` slot
//! writer against the C `lg1xx_state_map.c` `lg1xx_state_map_cb_surface`, slot
//! for slot, on the host.
//!
//! `lg1xx-hw` is `no_std` with `forbid(unsafe_code)` and sits in the mesa
//! profile, which forbids build scripts, so the C state map cannot be linked into
//! it. This harness lives in `xtask`, which the `ci` `LoongArch` cross steps
//! exclude and which already drives a host `cc`. It is `forbid(unsafe_code)` too,
//! so there is no FFI: the harness generates a small C `main` that fills a
//! `lg1xx_pipe_fb_cbuf`, zeroes a `lg1xx_draw_state`, calls the C
//! `lg1xx_state_map_cb_surface`, compiles it with `cc` next to
//! `lg1xx_state_map.c`, runs it, and compares all 128 slot dwords with the Rust
//! `cb_surface` called in-process for the same case.
//!
//! The C reads its environment gates with `getenv`, which a `no_std` crate cannot
//! do, so every gate is an explicit parameter on the Rust side and the harness
//! drives both sides from one value: the C side via `setenv` before each call, the
//! Rust side via the [`CbSurfaceGates`] argument. Every case sets all twelve
//! gates, so no case inherits a stale gate left by a previous one. The truthy
//! gates and the two string gates are driven with `1`/`0`, which read identically
//! to the C, and `LG1XX_RB_SWAP_FIX` with the resolved value `0`, `1` or `2`.
//!
//! `lg1xx_state_map.c` is not self-contained, so the harness supplies a stub
//! `util/u_debug.h` and stubs for the seven external `lg1xx_` functions it
//! references. The six `lg1xx_draw_state_*` setters are only called by the
//! non-`cb_surface` functions this harness does not invoke, so empty bodies
//! suffice. The seventh, `lg1xx_rb_swap_fix`, is a real gate the CB SRD reads, so
//! the stub mirrors the parse of the real one (`lg1xx_context.c:1325`).
//!
//! The `LG1XX_TRACE` arm of `cb_surface` (C `lg1xx_state_map.c:2179`) prints a
//! debug line to stderr and changes no slot, so the harness never sets it and
//! the slot comparison is unaffected. The Rust side carries no trace sink.
//!
//! `cb_surface` is `void` and always succeeds, so there is no error path to
//! compare: one [`Case`] always produces its slots on both sides, and a
//! divergence is a real slot difference, not a harness artifact.

use std::error::Error;
use std::path::PathBuf;
use std::process::Command;

use lg1xx_hw::apply::{CbSurfaceGates, cb_surface};
use lg1xx_hw::slots::STATE_SLOTS;
use lg1xx_hw::types::{DrawState, PipeFbCbuf};

/// The C state map source directory, relative to the repository root.
const STATE_MAP_DIR: &str = "src/userspace/mesa-lg1xx/src/gallium/drivers/lg1xx";

/// The stub `util/u_debug.h` the harness writes next to the generated `main.c`,
/// so `lg1xx_state_map.c` finds `debug_get_bool_option`. The `cb_surface` path
/// never calls it, so the stub only has to link. It mirrors the Mesa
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

/// The fixed C prologue: the feature macro, the includes, the `emit_slots`
/// helper, the seven stubs, and the open of `main`. The per-case blocks are
/// appended after it.
const PREAMBLE: &str = r#"/* setenv is POSIX and -std=c11 hides it on glibc without a feature macro. */
#define _DEFAULT_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "lg1xx_state_map.h"

static void emit_slots(int idx, const uint32_t *slots) {
    printf("%d", idx);
    for (int i = 0; i < LG1XX_STATE_SLOTS; i++) printf(" %08x", slots[i]);
    printf("\n");
}

/* Stubs for the seven external lg1xx functions lg1xx_state_map.c references.
 * The six draw_state setters are only called by the non-cb_surface functions
 * this harness does not invoke, so empty bodies suffice. lg1xx_rb_swap_fix
 * stands in for the real one in lg1xx_context.c:1325, which reads os_get_option.
 * The harness has no Mesa option list, so the stub reads the process env the
 * harness drives with setenv and mirrors the real parse (unset = 1, 0/off/no/
 * false = 0, 2 = 2, anything else = 1). */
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
uint32_t lg1xx_rb_swap_fix(void) {
    const char *e = getenv("LG1XX_RB_SWAP_FIX");
    if (!e || !e[0]) return 1u;
    if (e[0] == '0' && !e[1]) return 0u;
    if ((e[0] | 0x20) == 'o' && (e[1] | 0x20) == 'f' && (e[2] | 0x20) == 'f' && !e[3]) return 0u;
    if ((e[0] | 0x20) == 'n' && (e[1] | 0x20) == 'o' && !e[2]) return 0u;
    if ((e[0] | 0x20) == 'f' && (e[1] | 0x20) == 'a' && (e[2] | 0x20) == 'l'
        && (e[3] | 0x20) == 's' && (e[4] | 0x20) == 'e' && !e[5]) return 0u;
    if (e[0] == '2' && !e[1]) return 2u;
    return 1u;
}

int main(void) {
"#;

/// One differential input: a CB surface input and the gates the C reads and the
/// Rust takes as parameters.
#[derive(Debug)]
struct Case {
    cb: PipeFbCbuf,
    gates: CbSurfaceGates,
}

impl Case {
    /// The generated C block for this case: set the twelve gates, fill a
    /// `lg1xx_pipe_fb_cbuf`, zero a `lg1xx_draw_state`, call the C
    /// `lg1xx_state_map_cb_surface` and print all 128 slot dwords.
    fn c_call(&self, idx: usize) -> String {
        let gate_stmts = all_gate_stmts(&self.gates);
        let cb = &self.cb;
        format!(
            "    {{ {gate_stmts}\n\
             struct lg1xx_pipe_fb_cbuf cb;\n\
             cb.base_va = {base_va}ULL;\n\
             cb.width = {width}U;\n\
             cb.height = {height}U;\n\
             cb.pitch = {pitch}U;\n\
             cb.srd_format = {srd_format}U;\n\
             cb.size = {size}U;\n\
             cb.is_offscreen = {is_offscreen}U;\n\
             struct lg1xx_draw_state s;\n\
             memset(&s, 0, sizeof s);\n\
             lg1xx_state_map_cb_surface(&s, &cb);\n\
             emit_slots({idx}, s.slots);\n\
             }}\n",
            base_va = cb.base_va,
            width = cb.width,
            height = cb.height,
            pitch = cb.pitch,
            srd_format = cb.srd_format,
            size = cb.size,
            is_offscreen = cb.is_offscreen,
        )
    }

    /// The result from the Rust function: the 128 slot dwords, for one
    /// comparison against the C side.
    fn rust_call(&self) -> [u32; STATE_SLOTS] {
        let mut s = DrawState::default();
        cb_surface(&mut s, &self.cb, self.gates);
        s.slots
    }
}

/// A `setenv` statement driving one environment gate from the same value the
/// Rust side takes as its parameter.
fn setenv_stmt(name: &str, value: &str) -> String {
    format!("setenv(\"{name}\", \"{value}\", 1); ")
}

/// A `setenv` statement driving one boolean environment gate from the same value
/// the Rust side takes as its boolean gate parameter.
fn gate_stmt(name: &str, on: bool) -> String {
    setenv_stmt(name, if on { "1" } else { "0" })
}

/// The twelve `setenv` statements driving every gate `cb_surface` reads from the
/// same values the Rust side takes. The eleven boolean gates drive with `1`/`0`,
/// which read identically to the C truthy and string gates, and
/// `LG1XX_RB_SWAP_FIX` drives with the resolved value the Rust side passes.
fn all_gate_stmts(gates: &CbSurfaceGates) -> String {
    format!(
        "{}{}{}{}{}{}{}{}{}{}{}{}",
        gate_stmt("LG1XX_PITCH_UNIFY", gates.pitch_unify),
        gate_stmt("LG1XX_PITCH_MIN64", gates.pitch_min64),
        gate_stmt("LG1XX_SIZE_DERIVE", gates.size_derive),
        gate_stmt("LG1XX_S23_CONST", gates.s23_const),
        gate_stmt("LG1XX_SLOT_PARITY", gates.slot_parity),
        gate_stmt("LG1XX_STRIDE_TRUTH", gates.stride_truth),
        gate_stmt("LG1XX_PACK_WH_LEGACY", gates.pack_wh_legacy),
        gate_stmt("LG1XX_CB_GEOM_HW49", gates.cb_geom_hw49),
        gate_stmt("LG1XX_PAD_256", gates.pad_256),
        gate_stmt("LG1XX_CB_GEOM_DERIVE", gates.cb_geom_derive),
        gate_stmt("LG1XX_VIEWPORT_DERIVE", gates.viewport_derive),
        setenv_stmt("LG1XX_RB_SWAP_FIX", &gates.rb_swap_fix.to_string()),
    )
}

/// The deterministic gate-coverage cases, the branches each knob opens.
#[expect(
    clippy::too_many_lines,
    reason = "a flat table of cb_surface gate-coverage cases, one comment block per case"
)]
fn base_cases() -> Vec<Case> {
    vec![
        // Default gates on the capture cbuf: the byte-verified anchor path.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 256,
                height: 256,
                pitch: 0x400,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                is_offscreen: 0,
            },
            gates: CbSurfaceGates::default(),
        },
        // Zero width, height, pitch and size take the C defaults.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates::default(),
        },
        // T-S23-CONST: the closed constant slot 23 over a 512-wide surface.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 512,
                height: 256,
                pitch: 0x800,
                srd_format: 0x00c6_0000,
                size: 0x80000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                s23_const: true,
                ..CbSurfaceGates::default()
            },
        },
        // T-SLOT-PARITY: the clamp and the closed slot 39 over a 0x5000-wide
        // surface, past the 0x4000 clamp.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 0x5000,
                height: 0x4000,
                pitch: 0x400,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                slot_parity: true,
                ..CbSurfaceGates::default()
            },
        },
        // T-PACK-HW-WH legacy with the derive gates off: the legacy slot 38 and
        // the legacy slot 49 order.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 800,
                height: 600,
                pitch: 0xc80,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                pitch_unify: false,
                size_derive: false,
                pack_wh_legacy: true,
                ..CbSurfaceGates::default()
            },
        },
        // T-PACK-HW-WH legacy together with CB_GEOM_HW49: the HW49 knob wins.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 800,
                height: 600,
                pitch: 0xc80,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                pitch_unify: false,
                size_derive: false,
                pack_wh_legacy: true,
                cb_geom_hw49: true,
                ..CbSurfaceGates::default()
            },
        },
        // T-STRIDE-TRUTH: the real stride in elements over the legacy height.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 256,
                height: 256,
                pitch: 0x800,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                pitch_unify: false,
                size_derive: false,
                stride_truth: true,
                ..CbSurfaceGates::default()
            },
        },
        // T-CB-GEOM-ALIGN: the 256-aligned width with the derive gates off.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 300,
                height: 200,
                pitch: 0x400,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                pitch_unify: false,
                size_derive: false,
                pad_256: true,
                ..CbSurfaceGates::default()
            },
        },
        // T-CB-GEOM-ALIGN with T-STRIDE-TRUTH: the real stride over the align.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 300,
                height: 200,
                pitch: 0x800,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                pitch_unify: false,
                size_derive: false,
                pad_256: true,
                stride_truth: true,
                ..CbSurfaceGates::default()
            },
        },
        // T-SIZE-DERIVE with the unify off: the width-derived power of two.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 800,
                height: 600,
                pitch: 0xc80,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                pitch_unify: false,
                ..CbSurfaceGates::default()
            },
        },
        // T-PITCH-UNIFY reads the raw cb pitch: a zero stride falls back to the
        // width-derived pitch over a 512-wide surface.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 512,
                height: 256,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates::default(),
        },
        // T-PITCH-POW2 min64: the unified pitch floors at 64 elements.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 4,
                height: 4,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                pitch_min64: true,
                ..CbSurfaceGates::default()
            },
        },
        // T-FBO geometry derive alone: only slots 24/25.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 800,
                height: 600,
                pitch: 0xc80,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                size_derive: false,
                cb_geom_derive: true,
                ..CbSurfaceGates::default()
            },
        },
        // T-VIEWPORT-DERIVE alone: slots 24/25, 31 and 120..123.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 800,
                height: 600,
                pitch: 0xc80,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                size_derive: false,
                viewport_derive: true,
                ..CbSurfaceGates::default()
            },
        },
        // GOV-0467: rb_swap_fix 0 with an offscreen attachment takes the 0x00e4
        // format code.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_0211_0000,
                width: 256,
                height: 256,
                pitch: 0x400,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                is_offscreen: 1,
            },
            gates: CbSurfaceGates {
                rb_swap_fix: 0,
                ..CbSurfaceGates::default()
            },
        },
        // GOV-0466: rb_swap_fix 2 is the negative control, the format taken
        // verbatim like the default.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 256,
                height: 256,
                pitch: 0x400,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates {
                rb_swap_fix: 2,
                ..CbSurfaceGates::default()
            },
        },
        // T-SRD-BASE-MASK: a dirty high bit above the 16-bit cb mask.
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_0001_020d_0000,
                width: 256,
                height: 256,
                pitch: 0x400,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                ..PipeFbCbuf::default()
            },
            gates: CbSurfaceGates::default(),
        },
    ]
}

/// The bound on the random case count, so the harness stays fast.
const RANDOM_CASE_COUNT: usize = 300;

/// The random case seed, fixed so the harness is deterministic. The bytes spell
/// `CBSURF`.
const RANDOM_SEED: u64 = 0x43_42_53_55_52_46;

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

/// A random [`CbSurfaceGates`], each gate drawn independently.
fn random_gates(rng: &mut Rng) -> CbSurfaceGates {
    CbSurfaceGates {
        pitch_unify: rng.below(2) == 0,
        pitch_min64: rng.below(2) == 0,
        size_derive: rng.below(2) == 0,
        s23_const: rng.below(2) == 0,
        slot_parity: rng.below(2) == 0,
        stride_truth: rng.below(2) == 0,
        pack_wh_legacy: rng.below(2) == 0,
        cb_geom_hw49: rng.below(2) == 0,
        pad_256: rng.below(2) == 0,
        cb_geom_derive: rng.below(2) == 0,
        viewport_derive: rng.below(2) == 0,
        rb_swap_fix: rand_u32(rng, 3),
    }
}

/// One random case. The width and height run to 1024 and include zero so the
/// default arm is reached, the pitch runs to 0x2000 and includes zero, and the
/// size runs to 0x100000 and includes zero. The base VA is a full random `u64` so
/// the SRD high-bit mask is exercised, and the format is a full random `u32` so
/// the verbatim and offscreen arms are exercised.
fn random_case(rng: &mut Rng) -> Case {
    Case {
        cb: PipeFbCbuf {
            base_va: rng.next_u64(),
            width: rand_u32(rng, 1025),
            height: rand_u32(rng, 1025),
            pitch: rand_u32(rng, 0x2001),
            srd_format: rand_u32(rng, u64::from(u32::MAX) + 1),
            size: rand_u32(rng, 0x10_0001),
            is_offscreen: rand_u32(rng, 2),
        },
        gates: random_gates(rng),
    }
}

/// The random case set, deterministic from [`RANDOM_SEED`].
fn random_cases() -> Vec<Case> {
    let mut rng = Rng::new(RANDOM_SEED);
    (0..RANDOM_CASE_COUNT)
        .map(|_| random_case(&mut rng))
        .collect()
}

/// One parsed C result: the 128 slot dwords.
#[derive(Debug, PartialEq)]
struct CCase {
    slots: Vec<u32>,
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

/// Parses the driver output, one `idx slot-dwords` line per case.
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
        let mut slots = Vec::new();
        for token in fields {
            let slot = u32::from_str_radix(token, 16)
                .map_err(|e| format!("line {line_no}: bad slot {token}: {e}"))?;
            slots.push(slot);
        }
        if slots.len() != STATE_SLOTS {
            return Err(format!(
                "line {line_no}: {} slots, expected {STATE_SLOTS}",
                slots.len()
            )
            .into());
        }
        results.push(CCase { slots });
    }
    Ok(results)
}

/// One case's comparison: the Rust and C slot arrays agree.
fn compare_one(case: &Case, c: &CCase) -> Result<(), String> {
    let rust = case.rust_call();
    if c.slots.len() != rust.len() {
        return Err(format!(
            "slot count mismatch rust {}, C {}",
            rust.len(),
            c.slots.len()
        ));
    }
    for (idx, (a, b)) in rust.iter().zip(c.slots.iter()).enumerate() {
        if a != b {
            return Err(format!("slot {idx} mismatch rust {a:#010x}, C {b:#010x}"));
        }
    }
    Ok(())
}

/// Compares the Rust and C results case by case, returning the number of
/// mismatching cases.
fn compare(cases: &[Case], c_results: &[CCase]) -> Result<usize, Box<dyn Error>> {
    if c_results.len() != cases.len() {
        return Err(format!(
            "the driver produced {} results for {} cases",
            c_results.len(),
            cases.len()
        )
        .into());
    }
    let mut mismatches = 0;
    for (idx, case) in cases.iter().enumerate() {
        if let Err(detail) = compare_one(case, &c_results[idx]) {
            mismatches += 1;
            eprintln!("  MISMATCH case {idx}: {detail}, case {case:?}");
        }
    }
    eprintln!(
        "cb-surface-difftest: {}/{} cases match",
        cases.len() - mismatches,
        cases.len()
    );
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
        .join("target/cb-surface-difftest")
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
            "cc failed to build the cb-surface differential driver. The generated C is at {}. \
             cc said: {}",
            dir.display(),
            String::from_utf8_lossy(&compile.stderr)
        )
        .into());
    }

    let ran = Command::new(&bin_path).output()?;
    if !ran.status.success() {
        return Err(format!(
            "the cb-surface differential driver exited with {}. The generated C is at {}",
            ran.status,
            dir.display()
        )
        .into());
    }
    let c_results = parse_results(&String::from_utf8_lossy(&ran.stdout))?;
    Ok((c_results, dir))
}

/// Builds, runs and compares the CB surface differential harness. Wired into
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

    /// A capture case for the comparison side of a test.
    fn capture_case() -> Case {
        Case {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                width: 256,
                height: 256,
                pitch: 0x400,
                srd_format: 0x00c6_0000,
                size: 0x40000,
                is_offscreen: 0,
            },
            gates: CbSurfaceGates::default(),
        }
    }

    #[test]
    fn compare_one_passes_on_matching_slots() {
        let case = capture_case();
        let slots = case.rust_call();
        assert!(
            compare_one(
                &case,
                &CCase {
                    slots: slots.to_vec()
                }
            )
            .is_ok()
        );
    }

    #[test]
    fn compare_one_fails_on_a_slot_mismatch() {
        let case = capture_case();
        let mut slots = case.rust_call();
        if let Some(first) = slots.first_mut() {
            *first = first.wrapping_add(1);
        }
        assert!(
            compare_one(
                &case,
                &CCase {
                    slots: slots.to_vec()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn compare_one_fails_on_a_slot_count_mismatch() {
        let case = capture_case();
        assert!(compare_one(&case, &CCase { slots: vec![0u32] }).is_err());
    }

    /// Builds one driver line for a case: the case index followed by
    /// `STATE_SLOTS` slot dwords, each an eight-digit hex field, the shape the C
    /// `emit_slots` prints.
    fn driver_line(idx: usize) -> String {
        let slots: Vec<String> = (0..STATE_SLOTS).map(|slot| format!("{slot:08x}")).collect();
        format!("{idx} {}", slots.join(" "))
    }

    #[test]
    fn parse_results_reads_one_result_line() {
        let results = parse_results(&driver_line(0)).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].slots[3], 3);
    }

    #[test]
    fn parse_results_rejects_a_short_slot_line() {
        assert!(parse_results("0 00000000 00000001\n").is_err());
    }

    #[test]
    fn parse_results_rejects_an_out_of_order_index() {
        let line = format!("{}\n{}", driver_line(0), driver_line(2));
        assert!(parse_results(&line).is_err());
    }

    #[test]
    fn parse_results_rejects_a_bad_slot_token() {
        let line = format!("{} zz", driver_line(0));
        assert!(parse_results(&line).is_err());
    }

    #[test]
    fn compare_rejects_a_driver_result_count_mismatch() {
        let cases = vec![capture_case()];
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
    fn base_cases_cover_every_gate() {
        // Every gate knob is driven on in at least one base case, so a gate that
        // only the random cases reach would not be load-bearing here.
        let cases = base_cases();
        let mut on = std::collections::BTreeSet::new();
        let mut rb = std::collections::BTreeSet::new();
        for case in &cases {
            rb.insert(case.gates.rb_swap_fix);
            if case.gates.s23_const {
                on.insert("s23_const");
            }
            if case.gates.slot_parity {
                on.insert("slot_parity");
            }
            if case.gates.stride_truth {
                on.insert("stride_truth");
            }
            if case.gates.pack_wh_legacy {
                on.insert("pack_wh_legacy");
            }
            if case.gates.cb_geom_hw49 {
                on.insert("cb_geom_hw49");
            }
            if case.gates.pad_256 {
                on.insert("pad_256");
            }
            if case.gates.cb_geom_derive {
                on.insert("cb_geom_derive");
            }
            if case.gates.viewport_derive {
                on.insert("viewport_derive");
            }
            if case.gates.pitch_min64 {
                on.insert("pitch_min64");
            }
            if !case.gates.pitch_unify {
                on.insert("pitch_unify_off");
            }
            if !case.gates.size_derive {
                on.insert("size_derive_off");
            }
        }
        for gate in [
            "s23_const",
            "slot_parity",
            "stride_truth",
            "pack_wh_legacy",
            "cb_geom_hw49",
            "pad_256",
            "cb_geom_derive",
            "viewport_derive",
            "pitch_min64",
            "pitch_unify_off",
            "size_derive_off",
        ] {
            assert!(on.contains(gate), "no base case drives {gate}");
        }
        assert!(rb.contains(&0), "no base case drives rb_swap_fix 0");
        assert!(rb.contains(&2), "no base case drives rb_swap_fix 2");
    }
}
