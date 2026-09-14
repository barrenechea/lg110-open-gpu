/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * P0 textured-draw texture/sampler state (E7 合成器带纹理路径).
 *
 * This is the driver-side half of the "1 texture + 1 sampler + sample() FS"
 * minimal pipeline: the sampler CSO (a copy of pipe_sampler_state) and the
 * helpers that turn a bound sampler view into the descriptors the FS sampler
 * references through the FS user-SGPR slots (slot 100/101 = FS s[0:1] image SRD,
 * 102/103 = FS s[2:3] sampler SRD; SGPR映射与DRAW语义.md §2.1).
 *
 * The descriptor byte layouts live in lg1xx_state_map.c (lg1xx_state_map_image_srd /
 * _sampler_srd / _texbuf_srd) so they stay stdint-only and standalone-testable.
 * This file only maps gallium pipe_format / pipe_sampler_state onto those pure
 * encoders and writes the results into the arena.
 */

#ifndef LG1XX_TEXTURE_H
#define LG1XX_TEXTURE_H

#include "pipe/p_state.h"

#include "lg1xx_state_map.h"

/* Sampler CSO: a by-value copy of pipe_sampler_state.  create_sampler_state
 * allocates it, bind_sampler_states records the pointer, delete frees it.
 * The filter/wrap fields flow into lg1xx_state_map_sampler_srd() at draw time
 * (the exact LG110 sampler-SRD field positions are [待验证]). */
struct lg1xx_sampler_state {
   struct pipe_sampler_state state;
};

/* Map a texture format to the image-SRD data/num-format pair (GCN SI/VI
 * reference values; [待验证] for the LG110 encoding).  out_dfmt/out_nfmt are
 * unchanged when the format is unmapped (caller supplies defaults). */
void lg1xx_texture_image_format(enum pipe_format fmt,
                                uint32_t *out_dfmt, uint32_t *out_nfmt);

/* Map a texture format to the MUBUF-format buffer-SRD dword3 (the §15.3
 * dst_sel+data_format+num_format field).  R32G32_FLOAT returns the
 * VBO-validated 0x0005f22c; RGBA8/BGRA8 return a best-effort value [待验证]. */
uint32_t lg1xx_texture_srd_format(enum pipe_format fmt);

/* Map a pipe_sampler_state's wrap modes to the GCN 3-bit clamp enum values
 * (REPEAT=0 .. CLAMP_TO_EDGE=4 ..; [待验证] the LG110 encoding). */
uint32_t lg1xx_texture_wrap(enum pipe_tex_wrap w);

/* Filter -> GCN filter enum (0=point, 1=linear).  [待验证]. */
uint32_t lg1xx_texture_filter(const struct pipe_sampler_state *s);

/* G-Mipmap: LAST_LEVEL 派生（image SRD word3[19:16]）。证据：闭源语料 texquad /
 * attr3（256² 满 mip 链，Mesa 18.3.6 恒分配 9 层）实测 word3=0x92080fac →
 * LAST_LEVEL=8；glmark2 desktop 的 210²/800×600 渲染纹理单层 → 0。
 * 语义 = last_level-first_level，夹 pipe_resource::last_level（不得取未分配层）
 * 与 4 bit。单纹理路径（view 0..0）与旧内联表达式逐字节等价（a3 mip-equiv）。 */
unsigned lg1xx_texture_last_level(const struct pipe_sampler_view *view);

/* G-Mipmap: MIP_FILTER 编码（sampler word2[27:26]，gfx7 SQ_IMG_SAMP_WORD2）。
 * **已接线**（phase9 closed_mipmap_mip_point 定谳）：闭源 nearest-mipmap 实测
 * word2 = 0x24000000 = 0x20000000|(1<<26) ⇒ bit26 = MIP_FILTER；调用方 =
 * lg1xx_context.c 三处 sampler SRD 供给（none 保持 0x20000000 → 零回归）。
 * T-MIP 审计补充：同一 dword 的 [23:20] 已被闭源 87/626 样本定谳为 XY 过滤位
 * （见下），故 [27:26] 的「2 bit MIP_FILTER」位域位置有同 dword 旁证；
 * LINEAR=2 取自 gfx7 枚举（SQ_TEX_MIP_FILTER NONE/POINT/LINEAR = 0/1/2），
 * **LG110 直证仍缺** → 真机 trilinear 档（报告 §5）定谳前不改语义。 */
uint32_t lg1xx_texture_mip_filter_word2(enum pipe_tex_mipfilter mf);

/* G-Mipmap 邻近项（T-MIP 审计）：XY_MAG/XY_MIN filter 位（sampler word2
 * [21:20]/[23:22]，gfx7 SQ_IMG_SAMP_WORD2 的 SQ_TEX_XY_FILTER：0=POINT,
 * 1=BILINEAR）。**闭源单变量定谳**：glmark2_closed_2attr（scene-desktop.cpp:122-123
 * 显式 MIN=MAG=GL_LINEAR）87 个 sampler SRD 实测 word2=0x20500000，而全部
 * NEAREST 档（texquad/attr3/multitex/vtf/texfmt/depthtex/fbo，626 个样本）
 * 实测 0x20000000 ⇒ 增量位 0x00500000 = MAG|MIN=BILINEAR。
 * 我方 word0[30:29] 的旧 filter 口径被同一语料证伪（719 个闭源样本恒 0），
 * 故 T-MIP 把「闭源口径」整组放在 LG1XX_SAMP_FILTER=1 门后（默认关 = 既有字节）。 */
uint32_t lg1xx_texture_xy_filter_word2(enum pipe_tex_filter mag,
                                       enum pipe_tex_filter min);

/* G-Mipmap 邻近项（T-MIP 审计）：image SRD word3[25] POW2_PAD。闭源定谳
 * = 资源**有 mip 链**（8 档 last_level=0 的样本恒 0：fbo_wt/depthtex 256²、
 * glmark2 210²/512²/800×600、texfmt 4²、multitex 2²、golden 1²；3 档
 * last_level=8 的满链样本恒 1：attr3/texquad/mipmap）。与 GCN 同款公式
 * （refs/mesa-18.3.6/.../si_state.c:3869 `S_008F1C_POW2_PAD(res->last_level > 0)`、
 * refs/mesa-modern/src/amd/common/ac_descriptors.c:462 `num_levels > 1`）一致。
 * 语义 = 「本资源的 mip 层按 2 的幂填充」，与格式/尺寸无关。 */
uint32_t lg1xx_texture_pow2_pad(const struct pipe_resource *tex);

/* T-MIP 特性宏：tools/isa/a3 的 SRD 字段断言用它做「补丁合并前/后都能编译」的门
 * （未合并时打印 skip，不判红）。 */
#define LG1XX_HAVE_SRD_FILTER_POW2PAD 1

#endif /* LG1XX_TEXTURE_H */
