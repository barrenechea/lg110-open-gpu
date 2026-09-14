/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * Shader-object CSO for the LG1xx gallium driver (A4).
 *
 * M0b embedded the raw `.text` dwords of four offline-compiled shaders here as
 * static byte arrays.  A4 (M1) replaces those arrays with a real compile path:
 * `lg1xx_context.c` calls `lg1xx_compile_nir()` (see lg1xx_compiler.c) on the
 * NIR input from `pipe_shader_state`, and owns the resulting heap-allocated
 * `code` in a `struct lg1xx_shader`.  The static byte arrays are gone; only the
 * struct definition and the M0b fallback config remain.
 *
 * `struct lg1xx_shader` mirrors the compiler product's field convention
 * (code / num_dwords / code_size / config[10]); `config` is the 40-byte
 * `.LoongGPU.config` (SGPR/VGPR/scratch counts, see 逆向/参考/ISA参考.md §5),
 * which the driver reads to size the shader resource descriptor — it is NOT
 * embedded in the IB.
 */

#ifndef LG1XX_SHADER_H
#define LG1XX_SHADER_H

#include <stdint.h>
#include <stdbool.h>

#include "lg1xx_state.h"  /* GOV-0166/B: struct lg1xx_fs_input (std-only header) */

/* Forward decl so this header stays <stdint.h>-only. */
struct nir_shader;

/* == LG1XX_MAX_VERTEX_ATTRS (lg1xx_state_map.h); duplicated here so this header
 * stays standalone. */
#define LG1XX_SHADER_MAX_ATTRS 16

struct lg1xx_shader {
   const uint32_t *code;      /* .text machine code, dwords (little-endian),
                               * heap-allocated; freed by delete_*_state */
   unsigned num_dwords;
   unsigned code_size;        /* bytes */
   /* CR-A-002: 真实 VGPR 计数（= RA 峰值 index + 1；ACO 或线性 RA 产物）。
    * 0 = 无真值（oracle / LG1XX_VS_BIN 直塞 / B2 stub 回退），调用方据此回落。
    * slot68 byte1 派生用：round4(num_vgprs) = ((num_vgprs + 3) & ~3)。 */
   unsigned num_vgprs;
   /* CR-A-003: 真实 SGPR 计数（lg1xx_compiler.h:160；m0/vcc/exec 不计）。
    * 0 = 无真值（oracle / LG1XX_VS_BIN 直塞 / B2 stub / 签名重编未成功）
    * ⇒ 调用方回落 init byte0=0x10。
    * slot68 byte0 派生：round16(num_sgprs) = (num_sgprs + 15) & ~15u
    * （闭源公式 `(u32@VS+0xd8 + 0x0F) & 0xF0`；slot68-bitfield-closed.md §2.1）。 */
   unsigned num_sgprs;
   /* slot92/93/96 FS-head truth (see lg1xx_compiler.h): ps_input_ena is the FS
    * input mask E; ps_input_vgprs is its weight-table count (slot93 byte1).
    * 0 = no truth (oracle / LG1XX_FS_BIN / B2 stub / VS). */
   uint32_t ps_input_ena;
   unsigned ps_input_vgprs;
   uint32_t config[10];       /* .LoongGPU.config, driver-side metadata */

   /* Ownership of `code`.  true  = malloc'd by this CSO (ACO product, oracle
    * product, or a copied LG1XX_VS_BIN/LG1XX_FS_BIN payload) and released by
    * lg1xx_delete_shader_state(); false = borrowed (legacy static-buffer
    * injection), never freed.  Added by the shader-oracle work: the pre-oracle
    * LG1XX_VS_BIN/LG1XX_FS_BIN path pointed `code` at a caller-owned static
    * buffer while delete_shader_state() called free() on it. */
   bool code_owned;
   /* Provenance for the draw-time slot69/93 code-size derivation and evidence:
    * set when the code came from the shader oracle / the golden-bin override. */
   bool code_is_oracle;
   bool code_is_bin_override;

   /* A3 format-feed: the retained (already-lowered) NIR plus the vertex-element
    * src_format signature the code was compiled for.  create_vs_state runs
    * BEFORE bind_vertex_elements_state, so the first compile has no src_format
    * and the VS is recompiled at draw time (lg1xx_emit_draw) when the bound
    * vertex_elements change.  `nir` is borrowed (owned by st/program, alive for
    * the shader CSO's lifetime); NULL for FS / B2 fallback shaders. */
   struct nir_shader *nir;
   uint32_t attr_src_formats[LG1XX_SHADER_MAX_ATTRS];
   unsigned num_attr_formats;

   /* G-MultiTex: FS 实际引用到的纹理单元位掩码（bit i = nir_tex.texture_index
    * == i），来自 lg1xx_program.tex_units_mask（编译期 NIR 普查）。draw 路径
    * 据此只为会被采样的 unit 写 image/sampler SRD；0 = 无信息（oracle / BIN
    * 直塞 / B2 stub / VS）→ 供给退化为按绑定视图数。 */
   uint32_t tex_units_mask;
   /* P4a carriers (see lg1xx_compiler.h): spi_ps_input_addr is E after the
    * explicit `if (!addr) addr = ena` fallback; face/ancillary default -1.
    * Appended at the END of the struct on purpose: every pre-P4a field keeps
    * its offset, so a stale object cannot misinterpret the layout. */
   uint32_t spi_ps_input_addr;
   unsigned max_simd_waves;
   unsigned num_input_sgprs;
   signed char face_vgpr_index;
   signed char ancillary_vgpr_index;
   /* GOV-0166/B: per-FS-input SPI map, copied from lg1xx_program at shader
    * creation.  0 = no information (oracle / BIN / stub / VS) => the draw path
    * passes NULL and the (default-off) consumer writes nothing. */
   unsigned num_fs_inputs;
   struct lg1xx_fs_input fs_inputs[LG1XX_MAX_FS_INPUTS];
};

/* .LoongGPU.config — the M0b fallback value (no kernel args, no scratch), also
 * byte-identical to lg1xx_compiler.c's lg1xx_default_config.  A4's fallback
 * path pins the shader config to these exact bytes when there is no NIR input
 * or when lg1xx_compile_nir() fails. */
static const uint32_t lg1xx_shader_config[10] = {
   0x0000b848, 0x00ac0000, 0x0000b84c, 0x00000080, 0x0000b860,
   0x00000000, 0x00000004, 0x00000000, 0x00000008, 0x00000000,
};

#endif /* LG1XX_SHADER_H */
