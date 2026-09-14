/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * Provisional descriptor/constant arena for M0b. Mirrors the closed-source
 * driver's handle8 (16 MB descriptor/constant BO, VA base 0x1010c0000), but
 * the exact layout is still being reverse-engineered by the capture lab, so
 * the offsets below follow docs/命令流捕获分析.md §9.2 and
 * tools/isa/shaders/README.md §6 and may change in M1.
 */

#ifndef LG1XX_ARENA_H
#define LG1XX_ARENA_H

#include <stdint.h>

#include "lg1xx/drm/lg1xx_winsys.h"
#include "lg1xx_shader.h"

/* Provisional offsets (capture-derived). First frame writes fs_constcolor at
 * +0x2800 (user spec §11.3) with a single secondary descriptor at +0xe0. */
#define LG1XX_ARENA_SHADER_CODE_OFFSET 0x2800  /* shader .text area */
#define LG1XX_ARENA_FS_OFFSET          0x2800  /* fs_constcolor (first frame) */
#define LG1XX_ARENA_VS_OFFSET          0x2c00  /* vs_passthrough (FS + 0x400) */
#define LG1XX_ARENA_DESC_OFFSET        0x00e0  /* descriptor-table entries */
#define LG1XX_ARENA_VBO_DESC_OFFSET    0x1700  /* §42: VBO vertex-fetch buffer SRD */
#define LG1XX_ARENA_VBO_DESC_OFFSET2   0x1900  /* §43: alt VBO SRD location (+0x200) */
/* §70: 闭源渲染配方的描述符偏移（m0b_invivo 实测 slot84→+0x2b00、slot82→+0x2c00）——
 * handle12 的 s_load_dwordx4 s[0:3], s[8:9] 基址来自描述符槽，SRD 必须在其目标处。 */
#define LG1XX_ARENA_VBO_DESC_OFFSET3   0x1800  /* slot82/B 的目标（belt） */
#define LG1XX_ARENA_VBO_DESC_OFFSET4   0x2b00  /* 闭源 slot84/C 实际偏移 */
#define LG1XX_ARENA_VBO_DESC_OFFSET5   0x2c00  /* 闭源 slot82/B 实际偏移 */

/* P0 带纹理路径：FS 采样用的 MIMG image SRD（8 dword）与 sampler SRD（4 dword）
 * 写入 arena 的固定偏移。闭源纹理 draw 捕获权威布局（textured_closed/arena.bin）：
 * image SRD @0x3400（32B），sampler SRD @0x3430（=+0x30，16B）；FS 的
 * s_load_dwordx8/x4 偏移 0 / 0x30 与之对齐。 */
#define LG1XX_ARENA_IMG_SRD_OFFSET    0x3400
#define LG1XX_ARENA_SAMP_SRD_OFFSET   0x3430

struct lg1xx_arena {
   struct lg1xx_winsys *ws;
   struct lg1xx_bo *bo;
   void *map;             /* CPU mapping */
   uint64_t va;           /* GPU VA base */
   uint64_t size;
};

struct lg1xx_arena *lg1xx_arena_create(struct lg1xx_winsys *ws, uint64_t size);
void lg1xx_arena_destroy(struct lg1xx_arena *arena);

uint64_t lg1xx_arena_va(struct lg1xx_arena *arena);
struct lg1xx_bo *lg1xx_arena_bo(struct lg1xx_arena *arena);

/* Write a shader's .text at (va_base + offset); returns the shader's GPU VA. */
uint64_t lg1xx_arena_write_shader(struct lg1xx_arena *arena, uint64_t offset,
                                  const struct lg1xx_shader *sh);

/* A4: write a 4-dword shader resource descriptor at (va_base + offset):
 *   dword0 = target_va[31:0]   (.text base, SPI_SHADER_PGM_LO)
 *   dword1 = target_va[63:32]  (SPI_SHADER_PGM_HI)
 *   dword2 = RSRC1 = config[1] (VGPRS[5:0] / SGPRS[9:6] / FLOAT_MODE / ...)
 *   dword3 = RSRC2 = config[3] (SCRATCH_EN / USER_SGPR / baseline bit7)
 * The SGPR/VGPR/scratch counts come from sh->config[10] (the .LoongGPU.config,
 * see 逆向/参考/ISA参考.md §5); the M0b fallback config keeps the minimal
 * shader constants. */
void lg1xx_arena_write_shader_desc(struct lg1xx_arena *arena, uint64_t offset,
                                   uint64_t target_va,
                                   const struct lg1xx_shader *sh);

/* §42: write the VBO vertex-fetch buffer SRD at 0x1700.
 * Format (captured, §20-validated): {base_lo, base_hi | stride<<16,
 * num_records(=byte size), format}. */
void lg1xx_arena_write_vbo_desc(struct lg1xx_arena *arena, uint64_t vbo_va,
                                uint32_t stride, uint32_t num_records,
                                uint32_t format);

/* Multi-attribute VBO SRD writing (2attr vec2, 方案 C single chain): write one
 * 4-dword buffer SRD per attribute, each with its own base (unified base +
 * src_offset) and its own num_records (= BO_size − attr base offset, 闭源
 * 逐属性递减语义, Q3/P2 定谳).  Landing:
 *   attr0 -> DESC_C locations 0x1700/0x1900/0x2b00 (slot 84/85 -> VS s[8:9])
 *   attr1 -> single-chain C+0x10  0x1710/0x2b10     (same s[8:9] chain, +0x10)
 *   DESC_B 0x1800/0x2c00 (slot 82/83 -> s[6:7]) stay ALL-ZERO (closed-source
 *   2attr semantics: that area is unused).
 * count==1 writes attr0 to all five legacy offsets (byte-identical single-attr
 * path).  attr2 (0x2880, slot 80/81) is NOT wired in this driver yet. */
void lg1xx_arena_write_vbo_descs(struct lg1xx_arena *arena,
                                 const uint64_t *attr_base_va,
                                 const uint32_t *attr_stride,
                                 const uint32_t *attr_num_records,
                                 const uint32_t *attr_format,
                                 unsigned count);

/* E-9b(a): after LG1XX_ARENA_IMPORT loads the closed-source arena snapshot
 * (16 MB, VA base 0x1010c0000) byte-for-byte into this arena, rebase the
 * arena-internal absolute VAs it carries.  The render-time descriptor heap has
 * exactly one such field: the shader resource descriptor at +0xe0 whose base is
 * 0x1010c3c00 (arena+0x3c00).  Any (lo,hi) pair with base_hi==1 whose base VA
 * falls inside the closed-source 16 MB window [0x1010c0000, 0x1020c0000) is
 * rebased to this arena's base; the VBO fetch SRD (base 0x102110000, a separate
 * BO) is deliberately left untouched here and patched to the builder VBO by
 * lg1xx_arena_write_vbo_desc() in the draw path. */
void lg1xx_arena_rebase_imported(struct lg1xx_arena *arena);

#endif /* LG1XX_ARENA_H */
