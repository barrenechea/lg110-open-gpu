//! The SRD differential harness: the Rust `lg1xx-hw` SRD encoders against the C
//! `lg1xx_state_map.c` SRD encoders, word for word, on the host.
//!
//! `lg1xx-hw` is `no_std` with `forbid(unsafe_code)` and sits in the mesa profile,
//! which forbids build scripts, so the C state map cannot be linked into it. This
//! harness lives in `xtask`, which the `ci` `LoongArch` cross steps exclude and which
//! already drives a host `cc`. It is `forbid(unsafe_code)` too, so there is no FFI:
//! the harness generates a small C `main` that calls the C SRD encoders with the
//! arguments baked in, compiles it with `cc` next to `lg1xx_state_map.c`, runs it, and
//! compares its words with the Rust encoders called in-process for the same cases.
//!
//! `lg1xx_state_map.c` is not self-contained the way `lg1xx_encoder.c` is, so the
//! harness supplies a stub `util/u_debug.h` and stubs for the seven external `lg1xx_`
//! functions it references. The six `lg1xx_draw_state_*` setters are only called by
//! the non-SRD functions this harness does not invoke, so empty bodies suffice. The
//! seventh, `lg1xx_rb_swap_fix`, is a real gate the CB SRD reads, so the stub mirrors
//! the parse of the real one (`lg1xx_context.c:1325`).
//!
//! The C reads its environment gates with `getenv`, which a `no_std` crate cannot do,
//! so every gate is an explicit parameter on the Rust side and the harness drives both
//! sides from one value: the C side via `setenv` before each call, the Rust side via
//! the argument. `LG1XX_SRD_BASE_MASK` gates the `base_hi` mask of the VBO and
//! texture-buffer SRDs, and `LG1XX_RB_SWAP_FIX` gates the CB channel order.
//!
//! Unlike the encoder harness these SRD functions are `void` and always succeed, so
//! there is no error path to compare: one [`Case`] always produces its words on both
//! sides, and a divergence is a real encoding difference, not a harness artifact.
//!
//! The two image SRD mutators, `image_srd_pow2pad` and `image_srd_level`, take an
//! SRD and flags rather than state, so they sit outside this one-encoder-per-case
//! harness. They are unit-tested in `lg1xx-hw/src/srd.rs` against the C masks, and
//! a future C-side edit to either mask would need a differential case here.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::PathBuf;
use std::process::Command;

use lg1xx_hw::pitch::SrdPitchGates;
use lg1xx_hw::srd::{cb_srd, image_srd, image_srd_ex, sampler_srd, texbuf_srd, vbo_srd, zbuf_srd};
use lg1xx_hw::types::{PipeFbCbuf, PipeFbZbuf, PipeVbo};

/// The C state map source directory, relative to the repository root.
const STATE_MAP_DIR: &str = "src/userspace/mesa-lg1xx/src/gallium/drivers/lg1xx";

/// The stub `util/u_debug.h` the harness writes next to the generated `main.c`, so
/// `lg1xx_state_map.c` finds `debug_get_bool_option`. The SRD path never calls it, so
/// the stub only has to link. It mirrors the Mesa default-when-unset semantics.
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

/// The fixed C prologue: the feature macro, the includes, the `f_from_bits` and
/// `emit` helpers, the seven stubs, and the open of `main`. The per-case blocks are
/// appended after it.
const PREAMBLE: &str = r#"/* setenv is POSIX and -std=c11 hides it on glibc without a feature macro. */
#define _DEFAULT_SOURCE
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "lg1xx_state_map.h"

static float f_from_bits(uint32_t bits) {
    float f;
    memcpy(&f, &bits, sizeof(f));
    return f;
}

static void emit(int idx, int count, const uint32_t *out) {
    printf("%d %d", idx, count);
    for (int i = 0; i < count; i++) {
        printf(" %08x", out[i]);
    }
    printf("\n");
}

/* Stubs for the seven external lg1xx functions lg1xx_state_map.c references.
 * The six draw_state setters are only called by the non-SRD functions this
 * harness does not invoke, so empty bodies suffice. lg1xx_rb_swap_fix stands
 * in for the real one in lg1xx_context.c:1325, which reads os_get_option. The
 * harness has no Mesa option list, so the stub reads the process env the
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

/// One differential input: a typed value for one SRD encoder. Each variant mirrors one
/// C `lg1xx_state_map_*_srd` signature, so `c_call` and `rust_call` agree on the
/// argument order by construction. `mask` and `rb_swap_fix` are the environment gates
/// the C reads and the Rust takes as parameters.
#[derive(Debug)]
#[expect(
    clippy::large_enum_variant,
    reason = "the Vbo variant carries the full PipeVbo mirror with its per-attribute arrays, larger than the other SRD inputs"
)]
enum Case {
    Vbo {
        vbo: PipeVbo,
        mask: bool,
    },
    Cb {
        cb: PipeFbCbuf,
        rb_swap_fix: u32,
    },
    Zbuf {
        zb: PipeFbZbuf,
    },
    Texbuf {
        base_va: u64,
        stride: u32,
        num_records: u32,
        srd_format: u32,
        mask: bool,
    },
    Sampler {
        wrap_s: u32,
        wrap_t: u32,
        wrap_r: u32,
        filter: u32,
        min_lod: f32,
        max_lod: f32,
        mip_filter_bits: u32,
    },
    /// The image SRD with the width-derived pitch, mirroring
    /// `lg1xx_state_map_image_srd`. The `pitch` argument is discarded by the C
    /// encoder and derived from the width, so it only exercises that path.
    Image {
        base_va: u64,
        width: u32,
        height: u32,
        depth: u32,
        pitch: u32,
        data_format: u32,
        num_format: u32,
        last_level: u32,
        gates: SrdPitchGates,
    },
    /// The explicit-pitch and explicit-layout image SRD, mirroring
    /// `lg1xx_state_map_image_srd_ex`. `pitch_el`, `dst_sel` and `tiled` are
    /// passed through, so this exercises the real-pitch arm and the layout flags.
    ImageEx {
        base_va: u64,
        width: u32,
        height: u32,
        depth: u32,
        pitch_el: u32,
        data_format: u32,
        num_format: u32,
        last_level: u32,
        dst_sel: u32,
        tiled: u32,
        gates: SrdPitchGates,
    },
}

impl Case {
    /// The family name, for the per-family parity summary.
    fn family(&self) -> &'static str {
        match self {
            Case::Vbo { .. } => "vbo",
            Case::Cb { .. } => "cb",
            Case::Zbuf { .. } => "zbuf",
            Case::Texbuf { .. } => "texbuf",
            Case::Sampler { .. } => "sampler",
            Case::Image { .. } => "image",
            Case::ImageEx { .. } => "image_ex",
        }
    }

    /// The encoded words from the Rust encoder, driven by this case's values.
    fn rust_call(&self) -> Vec<u32> {
        match self {
            Case::Vbo { vbo, mask } => vbo_srd(vbo, *mask).to_vec(),
            Case::Cb { cb, rb_swap_fix } => cb_srd(cb, *rb_swap_fix).to_vec(),
            Case::Zbuf { zb } => zbuf_srd(zb).to_vec(),
            Case::Texbuf {
                base_va,
                stride,
                num_records,
                srd_format,
                mask,
            } => texbuf_srd(*base_va, *stride, *num_records, *srd_format, *mask).to_vec(),
            Case::Sampler {
                wrap_s,
                wrap_t,
                wrap_r,
                filter,
                min_lod,
                max_lod,
                mip_filter_bits,
            } => sampler_srd(
                *wrap_s,
                *wrap_t,
                *wrap_r,
                *filter,
                *min_lod,
                *max_lod,
                *mip_filter_bits,
            )
            .to_vec(),
            Case::Image {
                base_va,
                width,
                height,
                depth,
                pitch,
                data_format,
                num_format,
                last_level,
                gates,
            } => image_srd(
                *base_va,
                *width,
                *height,
                *depth,
                *pitch,
                *data_format,
                *num_format,
                *last_level,
                *gates,
            )
            .to_vec(),
            Case::ImageEx {
                base_va,
                width,
                height,
                depth,
                pitch_el,
                data_format,
                num_format,
                last_level,
                dst_sel,
                tiled,
                gates,
            } => image_srd_ex(
                *base_va,
                *width,
                *height,
                *depth,
                *pitch_el,
                *data_format,
                *num_format,
                *last_level,
                *dst_sel,
                *tiled,
                *gates,
            )
            .to_vec(),
        }
    }

    /// The generated C block for this case, calling the C SRD encoder with the
    /// arguments baked in and the environment gates set from the same values the Rust
    /// side takes.
    #[expect(
        clippy::too_many_lines,
        reason = "one match arm per C SRD encoder signature, seven in total, each with its own argument list and environment gates, so the function is long by construction"
    )]
    fn c_call(&self, idx: usize) -> String {
        match self {
            Case::Vbo { vbo, mask } => {
                let gate = gate_stmt("LG1XX_SRD_BASE_MASK", *mask);
                let decl = struct_decl(
                    "lg1xx_pipe_vbo",
                    "vbo",
                    &[
                        ("base_va", u64_arg(vbo.base_va)),
                        ("stride", u32_arg(vbo.stride)),
                        ("num_records", u32_arg(vbo.num_records)),
                        ("srd_format", u32_arg(vbo.srd_format)),
                    ],
                );
                format!(
                    "    {{ {gate}{decl}\n     uint32_t out[4];\n     \
                     lg1xx_state_map_vbo_srd(&vbo, out);\n     emit({idx}, 4, out); }}\n"
                )
            }
            Case::Cb { cb, rb_swap_fix } => {
                let gate = setenv_stmt("LG1XX_RB_SWAP_FIX", &rb_swap_fix.to_string());
                let decl = struct_decl(
                    "lg1xx_pipe_fb_cbuf",
                    "cb",
                    &[
                        ("base_va", u64_arg(cb.base_va)),
                        ("srd_format", u32_arg(cb.srd_format)),
                        ("is_offscreen", u32_arg(cb.is_offscreen)),
                    ],
                );
                format!(
                    "    {{ {gate}{decl}\n     uint32_t out[2];\n     \
                     lg1xx_state_map_cb_srd(&cb, out);\n     emit({idx}, 2, out); }}\n"
                )
            }
            Case::Zbuf { zb } => {
                let decl = struct_decl(
                    "lg1xx_pipe_fb_zbuf",
                    "zb",
                    &[
                        ("base_va", u64_arg(zb.base_va)),
                        ("srd_format", u32_arg(zb.srd_format)),
                    ],
                );
                format!(
                    "    {{ {decl}\n     uint32_t out[2];\n     \
                     lg1xx_state_map_zbuf_srd(&zb, out);\n     emit({idx}, 2, out); }}\n"
                )
            }
            Case::Texbuf {
                base_va,
                stride,
                num_records,
                srd_format,
                mask,
            } => {
                let gate = gate_stmt("LG1XX_SRD_BASE_MASK", *mask);
                format!(
                    "    {{ {gate}uint32_t out[4];\n     \
                     lg1xx_state_map_texbuf_srd({}, {}, {}, {}, out);\n     \
                     emit({idx}, 4, out); }}\n",
                    u64_arg(*base_va),
                    u32_arg(*stride),
                    u32_arg(*num_records),
                    u32_arg(*srd_format),
                )
            }
            Case::Sampler {
                wrap_s,
                wrap_t,
                wrap_r,
                filter,
                min_lod,
                max_lod,
                mip_filter_bits,
            } => format!(
                "    {{ uint32_t out[4];\n     \
                 lg1xx_state_map_sampler_srd({}, {}, {}, {}, f_from_bits(0x{:08x}u), \
                 f_from_bits(0x{:08x}u), {}, out);\n     emit({idx}, 4, out); }}\n",
                u32_arg(*wrap_s),
                u32_arg(*wrap_t),
                u32_arg(*wrap_r),
                u32_arg(*filter),
                min_lod.to_bits(),
                max_lod.to_bits(),
                u32_arg(*mip_filter_bits),
            ),
            Case::Image {
                base_va,
                width,
                height,
                depth,
                pitch,
                data_format,
                num_format,
                last_level,
                gates,
            } => {
                let gates_c = pitch_gate_stmts(*gates);
                format!(
                    "    {{ {gates_c}uint32_t out[8];\n     \
                     lg1xx_state_map_image_srd({}, {}, {}, {}, {}, {}, {}, {}, out);\n     \
                     emit({idx}, 8, out); }}\n",
                    u64_arg(*base_va),
                    u32_arg(*width),
                    u32_arg(*height),
                    u32_arg(*depth),
                    u32_arg(*pitch),
                    u32_arg(*data_format),
                    u32_arg(*num_format),
                    u32_arg(*last_level),
                )
            }
            Case::ImageEx {
                base_va,
                width,
                height,
                depth,
                pitch_el,
                data_format,
                num_format,
                last_level,
                dst_sel,
                tiled,
                gates,
            } => {
                let gates_c = pitch_gate_stmts(*gates);
                format!(
                    "    {{ {gates_c}uint32_t out[8];\n     \
                     lg1xx_state_map_image_srd_ex({}, {}, {}, {}, {}, {}, {}, {}, {}, {}, out);\n     \
                     emit({idx}, 8, out); }}\n",
                    u64_arg(*base_va),
                    u32_arg(*width),
                    u32_arg(*height),
                    u32_arg(*depth),
                    u32_arg(*pitch_el),
                    u32_arg(*data_format),
                    u32_arg(*num_format),
                    u32_arg(*last_level),
                    u32_arg(*dst_sel),
                    u32_arg(*tiled),
                )
            }
        }
    }
}

/// A `setenv` statement driving one environment gate from the same value the Rust
/// side takes as its parameter.
fn setenv_stmt(name: &str, value: &str) -> String {
    format!("setenv(\"{name}\", \"{value}\", 1); ")
}

/// A `setenv` statement driving one boolean environment gate from the same value the
/// Rust side takes as its boolean gate parameter (`mask` or a [`SrdPitchGates`] field).
fn gate_stmt(name: &str, on: bool) -> String {
    setenv_stmt(name, if on { "1" } else { "0" })
}

/// The five `setenv` statements driving the image SRD pitch gates from the same
/// values the Rust side takes in [`SrdPitchGates`]. Every image case sets all five,
/// so no case inherits a stale gate left by a previous one. The C parses each gate
/// differently (`LG1XX_PITCH_UNIFY` on unless the value starts with `0`, the rest
/// `lg1xx_env_truthy` or on only when the value starts with `1`), but `1` and `0`
/// read identically under every parse, which is what the harness drives.
fn pitch_gate_stmts(gates: SrdPitchGates) -> String {
    format!(
        "{}{}{}{}{}",
        gate_stmt("LG1XX_SRD_PITCH_POW2", gates.srd_pitch_pow2),
        gate_stmt("LG1XX_PITCH_UNIFY", gates.pitch_unify),
        gate_stmt("LG1XX_PITCH_MIN64", gates.pitch_min64),
        gate_stmt("LG1XX_SRD_PITCH_ALIGN", gates.srd_pitch_align),
        gate_stmt("LG1XX_PAD_256", gates.pad_256),
    )
}

/// A C `uint64_t` argument in decimal, the value the Rust side passes unchanged.
fn u64_arg(value: u64) -> String {
    format!("{value}ULL")
}

/// A C `uint32_t` argument in decimal, the value the Rust side passes unchanged.
fn u32_arg(value: u32) -> String {
    format!("{value}U")
}

/// A C struct definition with a designated initializer, `.name = value` pairs. The
/// fields the encoder ignores are left out, so C zeroes them and the Rust side leaves
/// them at their `Default`, and both agree.
fn struct_decl(struct_name: &str, var: &str, fields: &[(&str, String)]) -> String {
    let inits: Vec<String> = fields
        .iter()
        .map(|(name, value)| format!(".{name} = {value}"))
        .collect();
    format!("struct {struct_name} {var} = {{ {} }};", inits.join(", "))
}

/// The deterministic capture and gate-coverage cases, the byte-verified anchors and
/// the branches the environment gates open.
#[expect(
    clippy::too_many_lines,
    reason = "a flat table of capture and gate-coverage cases, one comment block per case"
)]
fn base_cases() -> Vec<Case> {
    vec![
        // The byte-verified VBO capture: base 0x1020d0000, stride 8, num_records 24,
        // format 0x0005f22c => {0x020d0000, 0x00080001, 0x18, 0x0005f22c}.
        Case::Vbo {
            vbo: PipeVbo {
                base_va: 0x0001_020d_0000,
                stride: 8,
                num_records: 24,
                srd_format: 0x0005_f22c,
                ..PipeVbo::default()
            },
            mask: false,
        },
        // T-SRD-BASE-MASK off: a dirty high bit passes through raw.
        Case::Vbo {
            vbo: PipeVbo {
                base_va: 0x0000_0101_0000_0000,
                stride: 8,
                num_records: 24,
                srd_format: 0x0005_f22c,
                ..PipeVbo::default()
            },
            mask: false,
        },
        // T-SRD-BASE-MASK on: the same dirty high bit masks to 8 bits.
        Case::Vbo {
            vbo: PipeVbo {
                base_va: 0x0000_0101_0000_0000,
                stride: 8,
                num_records: 24,
                srd_format: 0x0005_f22c,
                ..PipeVbo::default()
            },
            mask: true,
        },
        // A stride at the shift boundary: stride << 16 overflows the u32 to zero.
        Case::Vbo {
            vbo: PipeVbo {
                base_va: 0x0001_020d_0000,
                stride: 0x0001_0000,
                num_records: 24,
                srd_format: 0x0005_f22c,
                ..PipeVbo::default()
            },
            mask: false,
        },
        // The byte-verified CB capture: base_hi 1 with BGRA8 => {0x020d0000,
        // 0x00c60001}, gate on (the default).
        Case::Cb {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                srd_format: 0x00c6_0000,
                ..PipeFbCbuf::default()
            },
            rb_swap_fix: 1,
        },
        // GOV-0200 gate off with an offscreen attachment: the 0x00e4 code.
        Case::Cb {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                srd_format: 0x00c6_0000,
                is_offscreen: 1,
                ..PipeFbCbuf::default()
            },
            rb_swap_fix: 0,
        },
        // GOV-0200 gate off, on-screen: the format passes through.
        Case::Cb {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                srd_format: 0x00c6_0000,
                ..PipeFbCbuf::default()
            },
            rb_swap_fix: 0,
        },
        // GOV-0200 gate on with an offscreen attachment: the format still passes
        // through, is_offscreen ignored.
        Case::Cb {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                srd_format: 0x00c6_0000,
                is_offscreen: 1,
                ..PipeFbCbuf::default()
            },
            rb_swap_fix: 1,
        },
        // GOV-0466 explicit 2 negative control: behaves like 1.
        Case::Cb {
            cb: PipeFbCbuf {
                base_va: 0x0001_020d_0000,
                srd_format: 0x00c6_0000,
                is_offscreen: 1,
                ..PipeFbCbuf::default()
            },
            rb_swap_fix: 2,
        },
        // The byte-verified Z capture: D24 with base_hi 1 => {0x02110000,
        // 0x25000001}.
        Case::Zbuf {
            zb: PipeFbZbuf {
                base_va: 0x0001_0211_0000,
                srd_format: 0x2500_0000,
                ..PipeFbZbuf::default()
            },
        },
        // The Z base_hi mask is 16 bits: a high bit above bit 47 is masked off.
        Case::Zbuf {
            zb: PipeFbZbuf {
                base_va: 0x0001_0001_0000_0000,
                srd_format: 0x2500_0000,
                ..PipeFbZbuf::default()
            },
        },
        // The texture-buffer SRD reuses the VBO layout: the same capture.
        Case::Texbuf {
            base_va: 0x0001_020d_0000,
            stride: 8,
            num_records: 24,
            srd_format: 0x0005_f22c,
            mask: false,
        },
        // T-SRD-BASE-MASK on for the texture buffer: a dirty high bit masks.
        Case::Texbuf {
            base_va: 0x0000_0101_0000_0000,
            stride: 8,
            num_records: 24,
            srd_format: 0x0005_f22c,
            mask: true,
        },
        // The byte-verified sampler capture: point, clamp_to_edge =>
        // {0x00000012, 0x00f00000, 0x20000000, 0x00000000}.
        Case::Sampler {
            wrap_s: 2,
            wrap_t: 2,
            wrap_r: 0,
            filter: 0,
            min_lod: 0.0,
            max_lod: 0.0,
            mip_filter_bits: 0,
        },
        // The filter mode reaches word0[30:29].
        Case::Sampler {
            wrap_s: 2,
            wrap_t: 2,
            wrap_r: 0,
            filter: 3,
            min_lod: 0.0,
            max_lod: 0.0,
            mip_filter_bits: 0,
        },
        // G-Mipmap: bit 26 of mip_filter_bits reaches word2.
        Case::Sampler {
            wrap_s: 0,
            wrap_t: 0,
            wrap_r: 0,
            filter: 0,
            min_lod: 0.0,
            max_lod: 0.0,
            mip_filter_bits: 0x0400_0000,
        },
        // The byte-verified image capture: 256x256 RGBA8, base 0x1020d0000,
        // default gates (unify on) => {0x020d0000, 0x80a00001, 0x40400100,
        // 0x92080fac, 0x00200001, 0, 0, 0}. The pitch argument is discarded.
        Case::Image {
            base_va: 0x0001_020d_0000,
            width: 256,
            height: 256,
            depth: 1,
            pitch: 0,
            data_format: 0x0a,
            num_format: 0,
            last_level: 8,
            gates: SrdPitchGates {
                pitch_unify: true,
                ..SrdPitchGates::default()
            },
        },
        // SRD-ALIGN P2 gate on: the closed max(64, next_pow2) anchor, width 4
        // floors at 64, so word4 = 64 << 13 | 1 = 0x00080001.
        Case::Image {
            base_va: 0x0001_020d_0000,
            width: 4,
            height: 4,
            depth: 1,
            pitch: 0,
            data_format: 0x0a,
            num_format: 0,
            last_level: 0,
            gates: SrdPitchGates {
                srd_pitch_pow2: true,
                ..SrdPitchGates::default()
            },
        },
        // Unify off, no align: the masked width, 210, the old un-padded path.
        Case::Image {
            base_va: 0x0001_020d_0000,
            width: 210,
            height: 210,
            depth: 1,
            pitch: 0,
            data_format: 0x0a,
            num_format: 0,
            last_level: 0,
            gates: SrdPitchGates {
                pitch_unify: false,
                ..SrdPitchGates::default()
            },
        },
        // Unify off, align on: round 210 up to 256.
        Case::Image {
            base_va: 0x0001_020d_0000,
            width: 210,
            height: 210,
            depth: 1,
            pitch: 0,
            data_format: 0x0a,
            num_format: 0,
            last_level: 0,
            gates: SrdPitchGates {
                pitch_unify: false,
                srd_pitch_align: true,
                ..SrdPitchGates::default()
            },
        },
        // Unify off, pad256 on: the same round-up to 256.
        Case::Image {
            base_va: 0x0001_020d_0000,
            width: 210,
            height: 210,
            depth: 1,
            pitch: 0,
            data_format: 0x0a,
            num_format: 0,
            last_level: 0,
            gates: SrdPitchGates {
                pitch_unify: false,
                pad_256: true,
                ..SrdPitchGates::default()
            },
        },
        // Unify on with min64 on: width 4 floors at 64, so word4 = 0x00080001.
        Case::Image {
            base_va: 0x0001_020d_0000,
            width: 4,
            height: 4,
            depth: 1,
            pitch: 0,
            data_format: 0x0a,
            num_format: 0,
            last_level: 0,
            gates: SrdPitchGates {
                pitch_unify: true,
                pitch_min64: true,
                ..SrdPitchGates::default()
            },
        },
        // SRD-ALIGN real-pitch arm: pitch_el 0x400 is used, not the width, so
        // word4 = 0x400 << 13 | 1 = 0x00800001.
        Case::ImageEx {
            base_va: 0x0001_020d_0000,
            width: 256,
            height: 256,
            depth: 1,
            pitch_el: 0x400,
            data_format: 0x0a,
            num_format: 0,
            last_level: 8,
            dst_sel: 0x0fac,
            tiled: 1,
            gates: SrdPitchGates {
                pitch_unify: true,
                ..SrdPitchGates::default()
            },
        },
        // Tiled off: word1 bit31 clears, the staging-copy layout.
        Case::ImageEx {
            base_va: 0x0001_020d_0000,
            width: 256,
            height: 256,
            depth: 1,
            pitch_el: 0,
            data_format: 0x0a,
            num_format: 0,
            last_level: 8,
            dst_sel: 0x0fac,
            tiled: 0,
            gates: SrdPitchGates {
                pitch_unify: true,
                ..SrdPitchGates::default()
            },
        },
        // T-FMT: the closed depth-texture swizzle 0x324 reaches word3[11:0].
        Case::ImageEx {
            base_va: 0x0001_020d_0000,
            width: 256,
            height: 256,
            depth: 1,
            pitch_el: 0,
            data_format: 0x0a,
            num_format: 0,
            last_level: 8,
            dst_sel: 0x324,
            tiled: 1,
            gates: SrdPitchGates {
                pitch_unify: true,
                ..SrdPitchGates::default()
            },
        },
    ]
}

/// The bound on the random case count, so the harness stays fast.
const RANDOM_CASE_COUNT: usize = 200;

/// The random case seed, fixed so the harness is deterministic.
const RANDOM_SEED: u64 = 0x53_52_44_5f_48_57;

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

/// One random case across the seven SRD families.
fn random_case(rng: &mut Rng) -> Case {
    match rng.below(7) {
        0 => Case::Vbo {
            vbo: PipeVbo {
                base_va: rng.next_u64(),
                stride: rand_u32(rng, 0x0002_0000),
                num_records: rand_u32(rng, u64::from(u32::MAX) + 1),
                srd_format: rand_u32(rng, u64::from(u32::MAX) + 1),
                ..PipeVbo::default()
            },
            mask: rng.below(2) == 0,
        },
        1 => Case::Cb {
            cb: PipeFbCbuf {
                base_va: rng.next_u64(),
                srd_format: rand_u32(rng, u64::from(u32::MAX) + 1),
                is_offscreen: rand_u32(rng, 2),
                ..PipeFbCbuf::default()
            },
            rb_swap_fix: rand_u32(rng, 3),
        },
        2 => Case::Zbuf {
            zb: PipeFbZbuf {
                base_va: rng.next_u64(),
                srd_format: rand_u32(rng, u64::from(u32::MAX) + 1),
                ..PipeFbZbuf::default()
            },
        },
        3 => Case::Texbuf {
            base_va: rng.next_u64(),
            stride: rand_u32(rng, 0x0002_0000),
            num_records: rand_u32(rng, u64::from(u32::MAX) + 1),
            srd_format: rand_u32(rng, u64::from(u32::MAX) + 1),
            mask: rng.below(2) == 0,
        },
        4 => Case::Sampler {
            wrap_s: rand_u32(rng, u64::from(u32::MAX) + 1),
            wrap_t: rand_u32(rng, u64::from(u32::MAX) + 1),
            wrap_r: rand_u32(rng, u64::from(u32::MAX) + 1),
            filter: rand_u32(rng, u64::from(u32::MAX) + 1),
            min_lod: f32::from_bits(rand_u32(rng, u64::from(u32::MAX) + 1)),
            max_lod: f32::from_bits(rand_u32(rng, u64::from(u32::MAX) + 1)),
            mip_filter_bits: rand_u32(rng, u64::from(u32::MAX) + 1),
        },
        5 => Case::Image {
            base_va: rng.next_u64(),
            width: rand_u32(rng, 0x0002_0000),
            height: rand_u32(rng, 0x0002_0000),
            depth: rand_u32(rng, u64::from(u32::MAX) + 1),
            pitch: rand_u32(rng, u64::from(u32::MAX) + 1),
            data_format: rand_u32(rng, u64::from(u32::MAX) + 1),
            num_format: rand_u32(rng, u64::from(u32::MAX) + 1),
            last_level: rand_u32(rng, u64::from(u32::MAX) + 1),
            gates: SrdPitchGates {
                srd_pitch_pow2: rng.below(2) == 0,
                pitch_unify: rng.below(2) == 0,
                pitch_min64: rng.below(2) == 0,
                srd_pitch_align: rng.below(2) == 0,
                pad_256: rng.below(2) == 0,
            },
        },
        _ => Case::ImageEx {
            base_va: rng.next_u64(),
            width: rand_u32(rng, 0x0002_0000),
            height: rand_u32(rng, 0x0002_0000),
            depth: rand_u32(rng, u64::from(u32::MAX) + 1),
            pitch_el: rand_u32(rng, u64::from(u32::MAX) + 1),
            data_format: rand_u32(rng, u64::from(u32::MAX) + 1),
            num_format: rand_u32(rng, u64::from(u32::MAX) + 1),
            last_level: rand_u32(rng, u64::from(u32::MAX) + 1),
            dst_sel: rand_u32(rng, u64::from(u32::MAX) + 1),
            tiled: rand_u32(rng, 2),
            gates: SrdPitchGates {
                srd_pitch_pow2: rng.below(2) == 0,
                pitch_unify: rng.below(2) == 0,
                pitch_min64: rng.below(2) == 0,
                srd_pitch_align: rng.below(2) == 0,
                pad_256: rng.below(2) == 0,
            },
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

/// The parsed C output: one word list per case, in case order.
type COutput = Vec<Vec<u32>>;

/// Generates the C `main` that runs every case and prints one line per case.
fn generate_main(cases: &[Case]) -> String {
    let mut main = String::from(PREAMBLE);
    for (idx, case) in cases.iter().enumerate() {
        main.push_str(&case.c_call(idx));
    }
    main.push_str("    return 0;\n}\n");
    main
}

/// Parses the driver output, one `idx count words...` line per case, into the words.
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
        let count: i32 = fields
            .next()
            .ok_or("driver line without a count")?
            .parse()
            .map_err(|e| format!("line {line_no}: bad count: {e}"))?;
        let mut words = Vec::new();
        for word in fields {
            words.push(
                u32::from_str_radix(word, 16)
                    .map_err(|e| format!("line {line_no}: bad word {word}: {e}"))?,
            );
        }
        let expected = usize::try_from(count).map_err(|e| format!("line {line_no}: {e}"))?;
        if words.len() != expected {
            return Err(format!("line {line_no}: count {count} but {} words", words.len()).into());
        }
        results.push(words);
    }
    Ok(results)
}

/// Renders words as hex, for the mismatch report.
fn hex_words(words: &[u32]) -> String {
    words
        .iter()
        .map(|w| format!("{w:08x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// One case's comparison: the Rust and C words must agree in count and value.
fn compare_one(case: &Case, c: &[u32]) -> Result<(), String> {
    let words = case.rust_call();
    if words.len() != c.len() {
        return Err(format!(
            "word count rust {} C {}: rust [{}], C [{}]",
            words.len(),
            c.len(),
            hex_words(&words),
            hex_words(c)
        ));
    }
    if words != c {
        return Err(format!(
            "word mismatch rust [{}], C [{}]",
            hex_words(&words),
            hex_words(c)
        ));
    }
    Ok(())
}

/// Compares the Rust and C results case by case and reports per-family parity,
/// returning the number of mismatching cases.
fn compare(cases: &[Case], c_results: &[Vec<u32>]) -> Result<usize, Box<dyn Error>> {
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
        "srd-difftest: {passed}/{total} cases match across {} families",
        per_family.len()
    );
    for (family, (pass, count)) in &per_family {
        eprintln!("  {family}: {pass}/{count}");
    }

    Ok(mismatches)
}

/// Builds the C driver for `cases`, runs it and parses its output into one word list
/// per case. The caller owns the returned directory: the harness keeps it on a
/// mismatch so the generated C can be inspected.
fn build_and_run(
    cases: &[Case],
    paths: &crate::Paths,
) -> Result<(COutput, PathBuf), Box<dyn Error>> {
    let main_src = generate_main(cases);
    let dir = paths
        .workspace
        .join("target/srd-difftest")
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
            "cc failed to build the SRD differential driver. The generated C is at {}. \
             cc said: {}",
            dir.display(),
            String::from_utf8_lossy(&compile.stderr)
        )
        .into());
    }

    let ran = Command::new(&bin_path).output()?;
    if !ran.status.success() {
        return Err(format!(
            "the SRD differential driver exited with {}. The generated C is at {}",
            ran.status,
            dir.display()
        )
        .into());
    }
    let c_results = parse_results(&String::from_utf8_lossy(&ran.stdout))?;
    Ok((c_results, dir))
}

/// Builds, runs and compares the SRD differential harness. Wired into `cargo xtask ci`.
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

    /// A VBO case for the C-success side of a comparison.
    fn vbo_case() -> Case {
        Case::Vbo {
            vbo: PipeVbo {
                base_va: 0x0001_020d_0000,
                stride: 8,
                num_records: 24,
                srd_format: 0x0005_f22c,
                ..PipeVbo::default()
            },
            mask: false,
        }
    }

    /// A C word list for a result.
    fn c_words(words: &[u32]) -> Vec<u32> {
        words.to_vec()
    }

    #[test]
    fn compare_one_passes_on_matching_words() {
        assert!(
            compare_one(
                &vbo_case(),
                &c_words(&[0x020d_0000, 0x0008_0001, 0x0000_0018, 0x0005_f22c])
            )
            .is_ok()
        );
    }

    #[test]
    fn compare_one_fails_on_a_word_value_mismatch() {
        assert!(
            compare_one(
                &vbo_case(),
                &c_words(&[0x020d_0000, 0x0008_0001, 0x0000_0018, 0x0005_f22d])
            )
            .is_err()
        );
    }

    #[test]
    fn compare_one_fails_on_a_word_count_mismatch() {
        assert!(compare_one(&vbo_case(), &c_words(&[0x020d_0000, 0x0008_0001])).is_err());
    }

    #[test]
    fn parse_results_reads_one_result_line() {
        let results = parse_results("0 2 00000001 00000002\n").unwrap();
        assert_eq!(results, vec![vec![1, 2]]);
    }

    #[test]
    fn parse_results_skips_blank_lines() {
        let results = parse_results("\n0 1 00000001\n\n").unwrap();
        assert_eq!(results, vec![vec![1]]);
    }

    #[test]
    fn parse_results_rejects_an_out_of_order_index() {
        assert!(parse_results("0 1 00000001\n2 1 00000002\n").is_err());
    }

    #[test]
    fn parse_results_rejects_a_count_that_does_not_match_the_words() {
        assert!(parse_results("0 2 00000001\n").is_err());
    }

    #[test]
    fn parse_results_rejects_a_bad_word() {
        assert!(parse_results("0 1 zz\n").is_err());
    }

    #[test]
    fn compare_rejects_a_driver_result_count_mismatch() {
        let cases = vec![vbo_case()];
        assert!(compare(&cases, &[]).is_err());
    }

    #[test]
    fn random_cases_are_deterministic() {
        // The generated C is compared rather than the cases, because a random f32
        // immediate can be NaN and NaN is not equal to itself. The generated C
        // renders each float as a stable bit pattern, so identical runs match.
        assert_eq!(
            generate_main(&random_cases()),
            generate_main(&random_cases())
        );
    }

    #[test]
    fn each_case_set_covers_every_family() {
        // base_cases alone reaches all 7 families, so a union test would pass even
        // if random_cases regressed to nothing. Assert each set on its own so every
        // one is load-bearing.
        for cases in [base_cases(), random_cases()] {
            let mut families: Vec<&str> = cases.iter().map(Case::family).collect();
            families.sort_unstable();
            families.dedup();
            assert_eq!(families.len(), 7, "a case set does not reach all families");
        }
    }
}
