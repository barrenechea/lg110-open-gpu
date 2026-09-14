/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * P0 textured-draw texture/sampler format mapping (E7).  See lg1xx_texture.h.
 */

#include "lg1xx_texture.h"

/* ------------------------------------------------------------------ *
 * G-TexFmt: 纹理格式映射规格表（单一来源）                              *
 *                                                                     *
 * 每一行的 dfmt/nfmt 都必须有**捕获证据**才允许 verified=true。当前     *
 * 工作区语料（tools/drm/capture 全 78 个目录，全部 image SRD 由           *
 * tools/isa/a3/test_state_map.c::test_capture_texfmt_evidence 全量扫描）结论： *
 *   - 103 份 image SRD 全部 dfmt=0x0A (8_8_8_8) / nfmt=0 (UNORM)；      *
 *   - 0 份非 8888 格式；0 份 SRGB/SNORM/FLOAT 纹理；                     *
 *   - 尺寸覆盖 210²/256²/512²/800×600（说明 dfmt 与尺寸无关，已闭合）。  *
 * 故只有 8888 与 32_32/FLOAT 两条 verified；R8G8B8_UNORM 等**无样本**，  *
 * dfmt/nfmt 保持 UNKNOWN，绝不臆造：lg1xx_texture_image_format() 遇到    *
 * 它们时**不改写** out 参数（调用方默认 8_8_8_8/UNORM），由 context 在    *
 * LG1XX_TRACE 下打印 [dbg-tex] UNMAPPED 提示。                          *
 *                                                                     *
 * 定向捕获设计（定谳 R8G8B8_UNORM 的 LG110 dfmt/nfmt + pitch）：        *
 *   客户端 tools/egl/m3_textured_quad.c 加 M3Q_FMT=rgb8（GL_RGB/        *
 *   GL_UNSIGNED_BYTE，256²），闭源栈 + LD_PRELOAD=ib_capture.so 抓一帧； *
 *   取 arena+0x3400 的 8dw image SRD：word1[25:20]=dfmt、[29:26]=nfmt、  *
 *   word4 pitch 元素数。R8G8B8 若 HW 无原生 8_8_8（AMD GCN 图像枚举无    *
 *   8_8_8，只有 8_8_8_8），预期闭源会**上传转 RGBA8**（4B/texel）→ 该     *
 *   结果本身即是「RGB8 需 CPU 侧转 RGBA8」的定谳，无需映射新 dfmt。       *
 * ------------------------------------------------------------------ */
#define LG1XX_TEX_FMT_DFMT_UNKNOWN 0xffffffffu

struct lg1xx_tex_format_spec {
   unsigned   pipe_fmt;      /* enum pipe_format value */
   uint32_t   dfmt;          /* image SRD word1[25:20]; UNKNOWN = 无样本 */
   uint32_t   nfmt;          /* image SRD word1[29:26]; UNKNOWN = 无样本 */
   bool       verified;      /* true = 有捕获样本，允许写入 SRD */
   const char *note;
};

static const struct lg1xx_tex_format_spec lg1xx_tex_format_specs[] = {
   /* --- verified: 闭源 image SRD 逐字节（8_8_8_8 / UNORM） --- */
   { PIPE_FORMAT_R8G8B8A8_UNORM, LG1XX_TEX_DFMT_8_8_8_8, LG1XX_TEX_NFMT_UNORM,
     true, "capture: 8_8_8_8 UNORM (arena+0x3400 golden)" },
   { PIPE_FORMAT_B8G8R8A8_UNORM, LG1XX_TEX_DFMT_8_8_8_8, LG1XX_TEX_NFMT_UNORM,
     true, "dfmt 同 8_8_8_8；通道序靠 dst_sel，BGRA 恒等 swizzle 未定谳" },
   { PIPE_FORMAT_R8G8B8X8_UNORM, LG1XX_TEX_DFMT_8_8_8_8, LG1XX_TEX_NFMT_UNORM,
     true, "X8 按 8_8_8_8 采样（alpha 未定义，与闭源 RGBA8 同编码）" },
   { PIPE_FORMAT_B8G8R8X8_UNORM, LG1XX_TEX_DFMT_8_8_8_8, LG1XX_TEX_NFMT_UNORM,
     true, "dfmt 同 8_8_8_8；BGRA/X8 swizzle 未定谳" },
   /* --- verified: R32G32_FLOAT（VBO buffer-SRD 真机 + 图像同编码） --- */
   { PIPE_FORMAT_R32G32_FLOAT,   LG1XX_TEX_DFMT_32_32,   LG1XX_TEX_NFMT_FLOAT,
     true, "32_32 FLOAT（§15.3 VBO-validated 0x0005f22c 同 dfmt/nfmt）" },
   /* --- verified: 可采样深度纹理 Z16（phase9 closed_depthtex_dt_z16 定谳） ---
    * 闭源 pass-B 采样 image SRD = 02110000 81500001 40400100 90000324 ⇒
    * word1=0x81500001 → dfmt=(>>20)&0x3f=**0x15**、nfmt=(>>26)&0xf=0(UNORM)。
    * 注意：作 FBO 深度附件时走 slot66/67 的 D24 码 0x2500（lg1xx_zbuf_srd_format
    * 不动）；两者是不同用途。Z24S8/Z32F 作可采样纹理未捕获 → 保持 UNKNOWN。 */
   { PIPE_FORMAT_Z16_UNORM,      LG1XX_TEX_DFMT_Z16,     LG1XX_TEX_NFMT_UNORM,
     true, "capture: 深度纹理 dfmt=0x15/nfmt=0（closed_depthtex_dt_z16）" },

   /* --- spec-only: 无样本，dfmt/nfmt 未知（禁止臆造） --- */
   { PIPE_FORMAT_R8G8B8_UNORM,   LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: crate-base.png RGB8；GCN 图像枚举无 8_8_8 → 需定向捕获（见上方设计）" },
   { PIPE_FORMAT_R8_UNORM,       LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: 单通道纹理未出现在语料" },
   { PIPE_FORMAT_R8G8_UNORM,     LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: 双通道纹理未出现在语料" },
   { PIPE_FORMAT_R16_FLOAT,      LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: half 格式未出现在语料" },
   { PIPE_FORMAT_R16G16_FLOAT,   LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: half 格式未出现在语料" },
   { PIPE_FORMAT_R16G16B16A16_FLOAT, LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: half4 格式未出现在语料" },
   { PIPE_FORMAT_R32_FLOAT,      LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: 单通道 float 纹理未出现在语料" },
   { PIPE_FORMAT_R32G32B32_FLOAT, LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: float3 纹理未出现在语料（32_32_32 仅 VBO SRD 见过）" },
   { PIPE_FORMAT_R32G32B32A32_FLOAT, LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: float4 纹理未出现在语料" },
   { PIPE_FORMAT_R8G8B8A8_SRGB,  LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: SRGB nfmt 未出现在语料（nfmt 值待捕获）" },
   { PIPE_FORMAT_B8G8R8A8_SRGB,  LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: SRGB nfmt 未出现在语料" },
   { PIPE_FORMAT_R8G8B8A8_SNORM, LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: SNORM nfmt 未出现在语料" },
   { PIPE_FORMAT_S8_UINT_Z24_UNORM, LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: shadow 用 depth texture 采样格式未捕获" },
   { PIPE_FORMAT_Z32_FLOAT,      LG1XX_TEX_FMT_DFMT_UNKNOWN, LG1XX_TEX_FMT_DFMT_UNKNOWN,
     false, "NO SAMPLE: depth float 采样格式未捕获" },
};

static const struct lg1xx_tex_format_spec *
lg1xx_tex_format_lookup(unsigned pipe_fmt)
{
   unsigned i;

   for (i = 0; i < sizeof(lg1xx_tex_format_specs) /
                   sizeof(lg1xx_tex_format_specs[0]); i++) {
      if (lg1xx_tex_format_specs[i].pipe_fmt == pipe_fmt)
         return &lg1xx_tex_format_specs[i];
   }
   return NULL;
}

bool
lg1xx_texture_format_mapped(unsigned pipe_fmt)
{
   const struct lg1xx_tex_format_spec *s = lg1xx_tex_format_lookup(pipe_fmt);

   return s && s->verified;
}

const char *
lg1xx_texture_format_spec_note(unsigned pipe_fmt)
{
   const struct lg1xx_tex_format_spec *s = lg1xx_tex_format_lookup(pipe_fmt);

   return s ? s->note : "UNKNOWN FORMAT: not in spec table; caller default kept";
}

void
lg1xx_texture_image_format(enum pipe_format fmt,
                           uint32_t *out_dfmt, uint32_t *out_nfmt)
{
   /* 只有 verified 行才改写 out；无样本格式保持调用方默认（8_8_8_8/UNORM）。
    * 行为与改动前逐字节一致：8888 四变体 → 8_8_8_8/UNORM、R32G32_FLOAT →
    * 32_32/FLOAT、其余不变。 */
   const struct lg1xx_tex_format_spec *s = lg1xx_tex_format_lookup((unsigned)fmt);

   if (s && s->verified) {
      *out_dfmt = s->dfmt;
      *out_nfmt = s->nfmt;
   }
}

uint32_t
lg1xx_texture_srd_format(enum pipe_format fmt)
{
   switch (fmt) {
   case PIPE_FORMAT_R32G32_FLOAT:
      return 0x0005f22c;   /* §15.3 VBO-validated R32G32_FLOAT */
   case PIPE_FORMAT_R8G8B8A8_UNORM:
   case PIPE_FORMAT_B8G8R8A8_UNORM:
   case PIPE_FORMAT_R8G8B8X8_UNORM:
   case PIPE_FORMAT_B8G8R8X8_UNORM:
      /* RGBA8 UNORM buffer-SRD word3，按 GCN V# 布局（SQ_BUF_RSRC_WORD3,
       * refs/mesa-modern/src/amd/registers/gfx7.json）推导：
       *   DST_SEL_X=4(SQ_SEL_X) | Y=5<<3 | Z=6<<6 | W=7<<9 | NUM_FORMAT
       *   UNORM=0<<12 | DATA_FORMAT 8_8_8_8=10<<15 = 0x00050fac。
       * 与字节验证的 R32G32_FLOAT 0x0005f22c 同一布局（同公式还原）；LG110 编码
       * [待真机] 捕获闭环，但此值对 buffer_load_format_xyzw 读 RGBA8 是唯一自洽解。 */
      return 0x00050fac;
   default:
      return 0x0005f22c;   /* fall back to the validated R32G32_FLOAT */
   }
}

uint32_t
lg1xx_texture_wrap(enum pipe_tex_wrap w)
{
   /* GCN 3-bit clamp enum (0=REPEAT .. 4=CLAMP_TO_EDGE ..); [待验证] LG110. */
   switch (w) {
   case PIPE_TEX_WRAP_REPEAT:          return 0;
   case PIPE_TEX_WRAP_CLAMP:           return 1;
   case PIPE_TEX_WRAP_CLAMP_TO_EDGE:   return 2;
   case PIPE_TEX_WRAP_CLAMP_TO_BORDER: return 3;
   case PIPE_TEX_WRAP_MIRROR_REPEAT:   return 4;
   case PIPE_TEX_WRAP_MIRROR_CLAMP:    return 5;
   case PIPE_TEX_WRAP_MIRROR_CLAMP_TO_EDGE: return 6;
   default:                            return 0;
   }
}

uint32_t
lg1xx_texture_filter(const struct pipe_sampler_state *s)
{
   if (!s)
      return 0;
   /* point vs linear, minified filter (GCN: 0=point, 1=linear); [待验证]. */
   return (s->min_img_filter == PIPE_TEX_FILTER_LINEAR) ? 1 : 0;
}

/* G-Mipmap: LAST_LEVEL 派生（image SRD word3[19:16]）。语义与证据见 .h。 */
unsigned
lg1xx_texture_last_level(const struct pipe_sampler_view *view)
{
   unsigned first, last;

   if (!view)
      return 0;

   first = view->u.tex.first_level;
   last  = view->u.tex.last_level;

   /* 视图不得声称超过资源已分配的 mip 层数（否则硬件可能取到未分配层）。 */
   if (view->texture && last > view->texture->last_level)
      last = view->texture->last_level;

   if (last < first)
      return 0;

   last -= first;
   if (last > 15)          /* word3[19:16] 只有 4 bit */
      last = 15;
   return last;
}

/* G-Mipmap: MIP_FILTER 规格编码（word2[27:26]，未接线）。见 .h 的证据边界。 */
uint32_t
lg1xx_texture_mip_filter_word2(enum pipe_tex_mipfilter mf)
{
   uint32_t bits;

   switch (mf) {
   case PIPE_TEX_MIPFILTER_NEAREST: bits = 1; break;  /* SQ_TEX_MIP_FILTER_POINT */
   case PIPE_TEX_MIPFILTER_LINEAR:  bits = 2; break;  /* SQ_TEX_MIP_FILTER_LINEAR */
   case PIPE_TEX_MIPFILTER_NONE:                      /* SQ_TEX_MIP_FILTER_NONE */
   default:                         bits = 0; break;
   }

   return bits << 26;
}

/* G-Mipmap 邻近项（T-MIP 审计）：XY_MAG/XY_MIN filter → sampler word2[23:20]。
 * 证据见 .h：闭源 87 样本（MAG=MIN=GL_LINEAR）0x20500000 vs 626 样本（NEAREST）
 * 0x20000000 ⇒ 0x00500000 = MAG[21:20]|MIN[23:22] = BILINEAR(1)。
 * 仅 LINEAR→1；NEAREST/其它（含 ANISO，无样本）→ 0，不臆造 2/3。 */
uint32_t
lg1xx_texture_xy_filter_word2(enum pipe_tex_filter mag, enum pipe_tex_filter min)
{
   uint32_t m = (mag == PIPE_TEX_FILTER_LINEAR) ? 1u : 0u;
   uint32_t n = (min == PIPE_TEX_FILTER_LINEAR) ? 1u : 0u;

   return (m << 20) | (n << 22);
}

/* G-Mipmap 邻近项（T-MIP 审计）：image SRD word3[25] POW2_PAD = 资源有 mip 链。
 * 证据见 .h（闭源 8 档 last_level=0 → 0；3 档满链 → 1）+ GCN 同款公式。 */
uint32_t
lg1xx_texture_pow2_pad(const struct pipe_resource *tex)
{
   return (tex && tex->last_level > 0) ? 1u : 0u;
}
