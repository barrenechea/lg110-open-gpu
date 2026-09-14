/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * LG1xx shader compiler skeleton (M1 Track B, task B2).
 *
 * This is the compiler-module interface (architecture convention §1.1: the
 * compiler lives in its own module, replacing lg1xx_shader.h's static byte
 * arrays).  B2 only ships a stub backend that emits the two canonical minimal
 * shaders (fs_constcolor / vs_passthrough) byte-for-byte via the lg1xx_encoder
 * API; B3 will replace it with a real NIR walker and B4 with register
 * allocation + config (SGPR/VGPR/scratch) filling.
 *
 * Standalone-testable: this header depends only on <stdint.h> (like
 * lg1xx_state.h / lg1xx_encoder.h) and must NOT pull in Mesa/NIR headers yet —
 * the driver is not wired into meson, so B2 can be built with plain gcc.
 */

#ifndef LG1XX_COMPILER_H
#define LG1XX_COMPILER_H

#include <stdint.h>
#include <stddef.h>   /* size_t (lg1xx_nir_serialize) */
#include "lg1xx_state.h"  /* GOV-0166/B: struct lg1xx_fs_input (std-only header) */

/* Forward declaration so this header stays standalone (no NIR include needed
 * at the declaration site).  lg1xx_compile_nir() is only *defined* when
 * lg1xx_compiler.c is built with LG1XX_HAVE_NIR (meson wiring + the B3
 * standalone test); the header always stays <stdint.h>-only. */
struct nir_shader;

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ */
/* Shader stage (minimal VS/FS for B2; extend when more stages land)   */
/* ------------------------------------------------------------------ */
typedef enum lg1xx_shader_stage {
   LG1XX_STAGE_VS = 0,
   LG1XX_STAGE_FS = 1,
} lg1xx_shader_stage;

/* ------------------------------------------------------------------ */
/* GCN EXP target / channel-enable constants (verbatim; see the        */
/* shader .txt references under tools/isa/shaders/: POS0=12, PARAM0=32,
 * MRT0=0).                                                           */
/* ------------------------------------------------------------------ */
#define LG1XX_EXP_TGT_MRT0   0
#define LG1XX_EXP_TGT_POS0   12
#define LG1XX_EXP_TGT_PARAM0 32
#define LG1XX_EXP_EN_ALL     15   /* enable all four channels */

/* ------------------------------------------------------------------ */
/* NIR compiler options — PLACEHOLDER                                  */
/* ------------------------------------------------------------------ */
/*
 * Stand-in for Mesa's `nir_shader_compiler_options`.  B2 does not wire the
 * driver into meson, so this header must compile against only <stdint.h>;
 * therefore the real nir_shader_compiler_options type is NOT used here.  The
 * field list mirrors etnaviv_compiler.c:40-86's lower_* declaration set so the
 * B3 NIR walker can consult the same knobs today, and B3 will drop this struct
 * in favor of `nir_shader_compiler_options` once meson wiring lands (主线).
 *
 * Booleans are uint8_t; bitflag/count fields are uint32_t/uint16_t.
 */
struct lg1xx_nir_options {
   /* --- lowering / scalarisation (mirrors etnaviv lower_*) --- */
   uint8_t has_texture_scaling;
   uint8_t lower_fpow;
   uint8_t lower_fround_even;
   uint8_t lower_ftrunc;
   uint32_t float_mul_add16;   /* placeholder: nir_float_muladd_support flags */
   uint32_t float_mul_add32;
   uint32_t float_mul_add64;
   uint8_t lower_uadd_carry;
   uint8_t lower_usub_borrow;
   uint8_t lower_mul_high;
   uint8_t lower_bitops;
   uint8_t lower_bitfield_insert;
   uint8_t lower_flrp32;
   uint8_t lower_fmod;
   uint8_t lower_fdph;
   uint8_t lower_insert_byte;
   uint8_t lower_insert_word;
   uint8_t lower_fdiv;
   uint8_t lower_extract_byte;
   uint8_t lower_extract_word;
   uint8_t lower_fsign;
   uint8_t lower_ffloor;
   uint8_t lower_fceil;
   uint8_t lower_fsqrt;
   uint8_t lower_sincos;
   uint8_t lower_uniforms_to_ubo;
   uint32_t force_indirect_unrolling;  /* placeholder: nir_variable_mode mask */
   uint32_t max_unroll_iterations;
   uint16_t max_samples;

   /* --- pack / unpack lowering (mirrors etnaviv) --- */
   uint8_t lower_pack_32_2x16_split;
   uint8_t lower_pack_64_2x32_split;
   uint8_t lower_pack_half_2x16;
   uint8_t lower_pack_snorm_2x16;
   uint8_t lower_pack_split;
   uint8_t lower_pack_unorm_2x16;
   uint8_t lower_unpack_32_2x16_split;
   uint8_t lower_unpack_64_2x32_split;
   uint8_t lower_unpack_half_2x16;
   uint8_t lower_unpack_snorm_2x16;
   uint8_t lower_unpack_unorm_2x16;

   /* --- bit search / integer helpers --- */
   uint8_t lower_find_lsb;
   uint8_t lower_ifind_msb;
   uint8_t lower_ufind_msb;
   uint8_t has_uclz;
   uint8_t no_integers;
};

/* ------------------------------------------------------------------ */
/* Compiler object (persists across compilations)                      */
/* ------------------------------------------------------------------ */
struct lg1xx_compiler {
   /* Placeholder for nir_shader_compiler_options (see above).  Replace with
    * the real Mesa type once meson wiring lands. */
   struct lg1xx_nir_options options;

   /* Future: disk cache, NIR RA context (B4), debug flags. */
};

/* ------------------------------------------------------------------ */
/* Compile input (B2 minimal; B3 replaces with a NIR shader pointer)   */
/* ------------------------------------------------------------------ */
/*
 * Minimal input for the B2 stub.  B3/A4 will instead pass `state->ir.nir`
 * (PIPE_SHADER_IR_NIR); the const_color field is reserved for A5's real
 * glClearColor wiring — the B2 stub does not consume it (it emits the canonical
 * reference shader verbatim), which is documented in lg1xx_compiler.c.
 */
struct lg1xx_compile_input {
   lg1xx_shader_stage stage;
   float const_color[4];   /* RGBA, FS only; unused by the B2 stub */
};

/* ------------------------------------------------------------------ */
/* Compile product: encoded code + config metadata                     */
/* ------------------------------------------------------------------ */
/*
 * Mirrors struct lg1xx_shader (lg1xx_shader.h:27) field convention: code /
 * num_dwords / code_size / config[10].  num_sgprs / num_vgprs / scratch_size
 * are the real register-allocator results (B4), mirrored as granulated counts
 * inside config[10] per the .LoongGPU.config format (docs/ISA参考.md §5 +
 * ac_binary.c).  The B2 fallback lg1xx_compile() still leaves them 0.
 */
struct lg1xx_program {
   uint32_t *code;         /* malloc'd .text machine code, dwords (LE) */
   unsigned num_dwords;
   unsigned code_size;     /* bytes = num_dwords * 4 */
   uint32_t config[10];    /* .LoongGPU.config, driver-side metadata */
   unsigned num_sgprs;     /* real general-SGPR count (m0/vcc/exec uncounted) */
   unsigned num_vgprs;     /* real VGPR count = peak index + 1 */
   unsigned scratch_size;  /* bytes; 0 = no scratch (B4 never spills) */
   /* G-MultiTex: FS 实际引用到的纹理单元集合（bit i = nir_tex.texture_index==i）。
    * 由 lg1xx_compile_nir 在 lowering 之后普查 NIR 得出；draw 路径据此只供给
    * 会被采样的 unit 的 image/sampler SRD。0 = 无信息（非 FS / 无 NIR）→ 调用方
    * 退化为按绑定视图数供给。 */
   uint32_t tex_units_mask;
   /* slot92/93/96 FS-head alignment: closed authority = gsgpu_dri.so
    * FUN_ram_0027eb60 (ELF 0x17eb60) FS block, which reads the compiled shader:
    *   slot92 byte0 = round16(config.num_sgprs) [FS+0xd8], byte1 =
    *                  round4(config.num_vgprs) [FS+0xdc];
    *   slot93 byte1 = si_shader_info.num_input_vgprs [FS+0x135];
    *   slot96 = SPI_PS_INPUT_ADDR [FS+0xf8] | SPI_PS_INPUT_ENA [FS+0xf4] << 16.
    * This driver's compiler is ours, so the input mask is derived here (the
    * faithful analogue of the closed compiler emitting R_0286CC/R_0286D0 into
    * .LoongGPU.config).  ps_input_ena = E = A (monolithic NIR has no
    * InitialPSInputAddr => attr == 0 => ADDR := ENA).  0 = no information. */
   uint32_t ps_input_ena;
   unsigned ps_input_vgprs;  /* weight-table count of ps_input_ena => slot93 b1 */
   /* ---- P4a: upstream si_shader_config / si_shader_info carriers ----------
    * Closed labels (A-163 field map + FUN_ram_0027eb60 @ELF 0x17eb60):
    *   spi_ps_input_addr  = config.spi_ps_input_addr  [FS+0xF8 / R_0286D0]
    *   max_simd_waves     = config.max_simd_waves     [FS+0xF0]
    *   num_input_sgprs    = info.num_input_sgprs      [FS+0x134]
    *   face_vgpr_index    = info.face_vgpr_index      [FS+0x136] (signed char)
    *   ancillary_vgpr_index = info.ancillary_vgpr_index [FS+0x137] (signed char)
    * spi_ps_input_addr is filled by the explicit upstream fallback
    * `if (!addr) addr = ena` (si_shader.c:5219-5220 @ closed 0x18f1dc).
    * max_simd_waves is field-only: its writer si_calculate_max_simd_waves
    * (si_shader.c:5389-5443 @ closed 0x1881a8) needs ac_get_max_simd_waves()
    * / chip_class, which this tree does not model; nothing consumes it here. */
   uint32_t spi_ps_input_addr;
   unsigned max_simd_waves;
   unsigned num_input_sgprs;
   signed char face_vgpr_index;
   signed char ancillary_vgpr_index;
   /* GOV-0166/B: per-FS-input SPI map, filled by lg1xx_compile_nir from the FS
    * NIR (one entry per distinct load_interpolated_input; param_offset =
    * nir_intrinsic_base, the same value emit_interp() feeds to v_interp as
    * attrN).  0 = no information (non-FS / !nir / stub / oracle / BIN) => the
    * state-mapper consumer writes nothing.  Appended last. */
   unsigned num_fs_inputs;
   struct lg1xx_fs_input fs_inputs[LG1XX_MAX_FS_INPUTS];
};

/* ------------------------------------------------------------------ */
/* API                                                                 */
/* ------------------------------------------------------------------ */
/* Allocate a compiler and initialise its options.  Returns NULL on OOM. */
struct lg1xx_compiler *lg1xx_compiler_create(void);

void lg1xx_compiler_destroy(struct lg1xx_compiler *compiler);

/* B2 stub backend.  Encodes the canonical reference shader for the input
 * stage using lg1xx_encoder, fills *out, and returns 0 on success or -1 on
 * error (unsupported stage / OOM).  On success, *out owns `out->code`
 * (release with lg1xx_program_destroy).  compiler->options is reserved for
 * B3/B4 and currently ignored. */
int lg1xx_compile(const struct lg1xx_compiler *compiler,
                  const struct lg1xx_compile_input *input,
                  struct lg1xx_program *out);

/* NIR serialize / replay (LG1XX_HAVE_NIR only).  lg1xx_nir_dump writes a
 * nir_shader to `path` (Mesa nir_serialize blob, variables kept) and returns 0
 * on success / -1 on failure; lg1xx_nir_load reads it back into a ralloc'd
 * shader (release with ralloc_free) or returns NULL.  Used by the driver's
 * LG1XX_DUMP_NIR capture and the offline replay harness (tools/isa/m2b): dump
 * the RAW st/mesa NIR, then replay it through lg1xx_nir_prepare (which runs
 * nir_lower_io_to_scalar) + lg1xx_compile_nir to byte-compare the VS fetch
 * prologue.  The loaded shader's nir->options is NULL; set it to a valid
 * nir_shader_compiler_options before lg1xx_nir_prepare.  Not available without
 * LG1XX_HAVE_NIR (undefined symbol). */
struct nir_shader *lg1xx_nir_load(void *mem_ctx, const char *path);
int lg1xx_nir_dump(const struct nir_shader *nir, const char *path);

/* In-memory twin of lg1xx_nir_dump (LG1XX_SHADER_ORACLE): same blob format,
 * written to a malloc'd buffer (caller frees) instead of a file, so the
 * shader-oracle path can hash the runtime shader for its cache key and ship it
 * to the out-of-process helper as evidence.  Returns 0 on success, -1 on
 * failure.  Only available under LG1XX_HAVE_NIR. */
int lg1xx_nir_serialize(const struct nir_shader *nir, void **out_data,
                        size_t *out_size);

/* P0 textured path: run the pre-compile NIR lowering the ACO isel expects.
 * Real st/mesa GLSL arrives with vector IO/ALU and (for FS) a nir_tex; the isel
 * resolves per-component load_input/load_interpolated_input and vecN ALU, so
 * scalarize IO + ALU first (idempotent if st already did it).  tex instructions
 * are left for the isel's nir_tex handling.  Only available under
 * LG1XX_HAVE_NIR (like lg1xx_compile_nir). */
void lg1xx_nir_prepare(struct nir_shader *nir);

/* B3: minimal NIR -> LG1xx instruction-selection walker.  Walks a (lowered)
 * nir_shader and maps load_const / store_output / load_interpolated_input /
 * load_input / ALU (mov/fadd/fmul) / endpgm onto lg1xx_encoder emit calls.
 * Only available when lg1xx_compiler.c was compiled with LG1XX_HAVE_NIR;
 * otherwise this is an undefined symbol (callers must use lg1xx_compile()).
 *
 * On success returns 0 and fills *out (out->code owned by the caller, release
 * with lg1xx_program_destroy): num_sgprs / num_vgprs / scratch_size carry the
 * real register-allocator counts and config[10] encodes them (granulated) per
 * the .LoongGPU.config format.  On register exhaustion the RA prints
 * "spill unsupported" to stderr and returns -1 (no spill, no scratch).
 *
 * `attr_src_formats` / `num_attr_formats` carry the per-attribute
 * pipe_vertex_element.src_format values (as uint32_t, indexed by vertex-element
 * slot) so the VS isel can derive each attribute's logical component count from
 * the SAME source as the arena VBO SRD (lg1xx_vbo_srd_format) instead of from
 * NIR input variables (which nir_lower_io_to_scalar destroys).  Pass NULL/0
 * when the formats are not yet known (FS, B2/B3 fallback, create_vs_state
 * before bind_vertex_elements_state): the isel then falls back to
 * max(nir_intrinsic_component)+1, the pre-format-feed behaviour. */
int lg1xx_compile_nir(const struct lg1xx_compiler *compiler,
                      struct nir_shader *nir,
                      struct lg1xx_program *out,
                      const uint32_t *attr_src_formats,
                      uint32_t num_attr_formats);

/* Release a program's owned code buffer (idempotent; safe to call twice). */
void lg1xx_program_destroy(struct lg1xx_program *prog);

#ifdef __cplusplus
}
#endif

#endif /* LG1XX_COMPILER_H */
