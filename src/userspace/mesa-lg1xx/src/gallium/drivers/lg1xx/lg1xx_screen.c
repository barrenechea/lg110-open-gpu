/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * pipe_screen skeleton for the LG1xx gallium driver.
 *
 * M0a scope: caps are filled for a GLES2.0 / GL2.1 minimal feature set
 * (mirroring the closed-source loonggl capability). No shader compiler is
 * wired up yet (M0b); create_fs_state/create_vs_state return opaque dummy
 * handles and draw_vbo is a no-op. The goal is to let the loader +
 * DRI frontend + state tracker initialize a screen and advertise caps.
 */

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "pipe/p_defines.h"
#include "pipe/p_screen.h"
#include "pipe/p_state.h"
#include "drm-uapi/drm_fourcc.h"
#include "util/format/u_format.h"
#include "util/u_memory.h"
#include "util/u_resource.h"
#include "util/u_screen.h"
#include "util/u_inlines.h"
#include "util/u_math.h"
#include "util/os_time.h"
#include "util/os_misc.h"
#include "compiler/nir/nir_shader_compiler_options.h"

#include "lg1xx_screen.h"
#include "lg1xx_context.h"
#include "lg1xx_public.h"

/* ------------------------------------------------------------------ */
/* identification                                                     */
/* ------------------------------------------------------------------ */

static const char *
lg1xx_screen_get_name(struct pipe_screen *pscreen)
{
   return "Loongson LG110 (7A2000 gsgpu)";
}

static const char *
lg1xx_screen_get_vendor(struct pipe_screen *pscreen)
{
   return "Mesa";
}

static const char *
lg1xx_screen_get_device_vendor(struct pipe_screen *pscreen)
{
   return "Loongson";
}

static int
lg1xx_screen_get_fd(struct pipe_screen *pscreen)
{
   struct lg1xx_screen *screen = lg1xx_screen(pscreen);
   return lg1xx_winsys_get_fd(screen->ws);
}

static void
lg1xx_screen_destroy(struct pipe_screen *pscreen)
{
   struct lg1xx_screen *screen = lg1xx_screen(pscreen);

   lg1xx_winsys_destroy(screen->ws);
   FREE(screen);
}

/* ------------------------------------------------------------------ */
/* caps                                                               */
/* ------------------------------------------------------------------ */

static void
lg1xx_init_shader_caps(struct lg1xx_screen *screen)
{
   struct pipe_shader_caps *caps;
   mesa_shader_stage stage;

   for (stage = MESA_SHADER_VERTEX; stage <= MESA_SHADER_FRAGMENT; stage++) {
      caps = (struct pipe_shader_caps *)&screen->base.shader_caps[stage];

      caps->max_instructions = 16384;
      caps->max_alu_instructions = 16384;
      caps->max_tex_instructions = 16384;
      caps->max_tex_indirections = 16384;
      caps->max_control_flow_depth = 16;

      caps->max_inputs = (stage == MESA_SHADER_FRAGMENT) ? 8 : 16;
      caps->max_outputs = (stage == MESA_SHADER_FRAGMENT) ? 1 : 8;
      caps->max_temps = 64;
      caps->max_const_buffer0_size = 16384;
      caps->max_const_buffers = 1;
      caps->max_texture_samplers = (stage == MESA_SHADER_FRAGMENT) ? 8 : 4;
      caps->max_sampler_views = caps->max_texture_samplers;
      caps->max_shader_buffers = 0;
      caps->max_shader_images = 0;
      caps->max_hw_atomic_counters = 0;
      caps->max_hw_atomic_counter_buffers = 0;

      caps->supported_irs = (1 << PIPE_SHADER_IR_TGSI) |
                            (1 << PIPE_SHADER_IR_NIR);

      caps->cont_supported = false;
      caps->indirect_temp_addr = false;
      caps->indirect_const_addr = false;
      caps->subroutines = false;
      caps->integers = false;
      caps->fp16 = false;
      caps->tgsi_sqrt_supported = false;
   }
}

static void
lg1xx_init_screen_caps(struct lg1xx_screen *screen)
{
   struct pipe_caps *caps = (struct pipe_caps *)&screen->base.caps;
   const struct lg1xx_device_info *info = screen->info;

   u_init_pipe_screen_caps(&screen->base, 1);

   /* T-SCISSOR-CLEAR (env gate LG1XX_SCISSOR_CLEAR, default off):
    * Advertise PIPE_CAP clear_scissored so the Mesa state tracker keeps a
    * sub-rect glClear on our own pipe->clear (lg1xx_clear -> DRAW#1 + the
    * hardware scissor slots 21/22) instead of routing it to util_blitter's
    * quad draw, which produces 0 on this driver (vertex fetch = 0).
    * Mesa reads it once per context at state_tracker/st_manager.c:1080
    * (`st->can_scissor_clear = !!screen->caps.clear_scissored`), i.e. this
    * assignment must happen here in screen create, before the screen is
    * handed to the frontend -- it cannot be toggled per-context.
    * Gate off => caps byte-identical (clear_scissored stays false). */
   { /* T-SCISSOR-CLEAR */
      const char *sc = os_get_option("LG1XX_SCISSOR_CLEAR"); /* T-SCISSOR-CLEAR */
      if (sc && sc[0] && sc[0] != '0') /* T-SCISSOR-CLEAR */
         caps->clear_scissored = true; /* T-SCISSOR-CLEAR */
   } /* T-SCISSOR-CLEAR */

   /* T-TRANSFER-MAP-DEFAULT: 默认开（= 窗口14 档①/② 的 LG1XX_TRANSFER_MAP=1 语义）。 */
   /* T-TRANSFER-MAP-DEFAULT: 关掉 blit 式读回（u_init_pipe_screen_caps 默认给 */
   /* T-TRANSFER-MAP-DEFAULT: PIPE_TEXTURE_TRANSFER_BLIT，lg1xx 此前从不覆盖 ⇒ st 走 */
   /* T-TRANSFER-MAP-DEFAULT: blit_to_staging，transfer_map 去瓦片对窗口面不生效）⇒ */
   /* T-TRANSFER-MAP-DEFAULT: st_ReadPixels 走 _mesa_readpixels → _mesa_map_renderbuffer */
   /* T-TRANSFER-MAP-DEFAULT: → pipe_texture_map(真资源)，复用 res->tiled 去瓦片 + 窗口 FlipY 抵消。 */
   /* T-TRANSFER-MAP-DEFAULT: `LG1XX_TRANSFER_MAP=0`（仅该字面量）显式回退 BLIT。 */
   { /* T-TRANSFER-MAP-DEFAULT */
      const char *tev = os_get_option("LG1XX_TRANSFER_MAP"); /* T-TRANSFER-MAP-DEFAULT */
      if (!(tev && tev[0] == '0' && !tev[1])) /* T-TRANSFER-MAP-DEFAULT */
         caps->texture_transfer_modes = PIPE_TEXTURE_TRANSFER_DEFAULT; /* T-TRANSFER-MAP-DEFAULT */
   } /* T-TRANSFER-MAP-DEFAULT */

   /* GLES 2.0 / GLSL ES 1.00; GL 2.1 / GLSL 1.20 (defaults). */
   caps->essl_feature_level = 100;
   /* T-ESSL-300: env 开时把 ESSL/GLSL 声明提到 300（GLES3 上下文 / `#version 300 es` /
    * gl_VertexID），供 v0probe 等 ES3 客户端；默认关 ⇒ 逐字节不变。
    * 链路：本 cap → st_extensions.c:1209-1212 的 ESSLVersion/GLSLVersion
    * → dri_util.c:181 `max_gl_es2_version>=30` → api_mask GLES3
    * → egl_dri2.c:679 `EGL_OPENGL_ES3_BIT_KHR`。 */
   { /* T-ESSL-300 */
      const char *e3 = os_get_option("LG1XX_ESSL300"); /* T-ESSL-300 */
      if (e3 && e3[0] && e3[0] != '0') { /* T-ESSL-300 */
         caps->essl_feature_level = 300; /* T-ESSL-300 */
         caps->glsl_feature_level = 300; /* T-ESSL-300 */
      } /* T-ESSL-300 */
   } /* T-ESSL-300 */

   /* Texturing. */
   caps->npot_textures = true;
   caps->texture_shadow_map = true;
   caps->max_texture_2d_size = 4096;
   caps->max_texture_3d_levels = 0;
   caps->max_texture_cube_levels = 12;
   caps->max_texture_array_layers = 0;
   caps->max_texture_anisotropy = 16.0f;
   caps->max_texture_lod_bias = 12.0f;

   /* GOV-0189 (env gate LG1XX_CAP_TEXTURE_SWIZZLE, default off): sample-channel
    * swizzle IS implemented -- view->swizzle_{r,g,b,a} is mapped into the image
    * SRD word3 DST_SEL field (lg1xx_context.c lg1xx_view_dst_sel() ->
    * lg1xx_state_map_dst_sel_closed(), which reproduces radeonsi si_map_swizzle
    * / si_make_texture_descriptor, si_state.c:37-52/3839-3842).
    * The cap and the mapping share ONE gate on purpose: advertising
    * PIPE_CAP_TEXTURE_SWIZZLE while ignoring view->swizzle_* would turn
    * glamor's GL_INVALID_ENUM into silently wrong colours. */
   if (debug_get_bool_option("LG1XX_CAP_TEXTURE_SWIZZLE", false)) /* GOV-0189 */
      caps->texture_swizzle = true; /* GOV-0189 */

   /* Render targets. */
   /* GOV-0487 (env gate LG1XX_MAX_RT_CAP, default off): the cap that decides
    * how many colour attachments the state tracker accepts.  This Mesa has no
    * `PIPE_CAP_MAX_RENDER_TARGETS` case in a get_param switch any more; the cap
    * is the struct field `pipe_caps.max_render_targets`
    * (gallium/include/pipe/p_defines.h:1085, `unsigned`), consumed as
    *     ctx->Const.MaxDrawBuffers = ctx->Const.MaxColorAttachments =
    *         _clamp(screen->caps.max_render_targets, 1, MAX_DRAW_BUFFERS)
    * (mesa/state_tracker/st_extensions.c:154-155).  With the value below = 1
    * that clamp yields 1, which is exactly the measured desktop-smoke S5
    * baseline:
    *   glFramebufferTexture2D(GL_COLOR_ATTACHMENT1) -> GL_INVALID_OPERATION
    *       (mesa/main/fbobject.c:4745, ">= MAX_COLOR_ATTACHMENTS"),
    *   glDrawBuffers(2, ...)                        -> GL_INVALID_VALUE
    *       (mesa/main/buffers.c:450, "n > MAX_DRAW_BUFFERS"),
    * and the same value also caps fragment shader output locations
    * (compiler/glsl/gl_nir_link_varyings.c:1078-1080 uses
    *  MAX2(constants->MaxDrawBuffers, constants->MaxDualSourceDrawBuffers)).
    *
    * Closed-source encodable maximum = 8 — see
    * runs/scratch/mrt-capability/RESULT.md §1.2 (eight per-RT blend words in
    * slots 40..47, eight per-RT SRD pairs in slots 50..65, and
    * slot20[18:16] = (nr_cbufs-1) is a three-bit field, so nr_cbufs <= 8).
    * Use 2 for the first live test; use 8 only once §1.3's dependency set is
    * complete, because the cap alone does NOT make MRT work.
    *
    * Default off: unset / "0" / non-numeric / outside [1, PIPE_MAX_COLOR_BUFS]
    * all fall back to the literal 1u, i.e. the caps struct is byte-identical
    * to today and the emitted IB is unchanged. */
   { /* GOV-0487 */
      const char *mrt = os_get_option("LG1XX_MAX_RT_CAP"); /* GOV-0487 */
      long n = -1; /* GOV-0487 */
      if (mrt && mrt[0] && mrt[0] != '0') /* GOV-0487 */
         n = strtol(mrt, NULL, 0); /* GOV-0487 */
      caps->max_render_targets = (n >= 1 && n <= (long)PIPE_MAX_COLOR_BUFS) /* GOV-0487 */
                                     ? (unsigned)n : 1u; /* GOV-0487 */
   } /* GOV-0487 */
   caps->max_dual_source_render_targets = 0;
   caps->indep_blend_enable = false;
   caps->indep_blend_func = false;
   caps->blend_equation_separate = true;
   caps->mixed_colorbuffer_formats = false;
   caps->mixed_color_depth_bits = false;

   /* Coordinate conventions (match DRI defaults). */
   caps->fs_coord_origin_upper_left = true;
   caps->fs_coord_pixel_center_half_integer = true;

   /* GLES2 shader capability bits. */
   caps->fragment_shader_texture_lod = false;
   caps->fragment_shader_derivatives = false;

   /* Vertex / geometry limits. */
   caps->max_vertex_buffers = 16;
   caps->max_varyings = 8;

   /* Point/line ranges (clamped by the state tracker anyway). */
   caps->min_point_size = caps->min_point_size_aa = 1.0f;
   caps->max_point_size = caps->max_point_size_aa = 8192.0f;
   caps->point_size_granularity = 0.1f;
   caps->min_line_width = caps->min_line_width_aa = 1.0f;
   caps->max_line_width = caps->max_line_width_aa = 8192.0f;
   caps->line_width_granularity = 0.1f;

   caps->rasterizer_subpixel_bits = 4;

   /* Identity. */
   caps->device_type = PIPE_DEVICE_TYPE_INTEGRATED_GPU;
   caps->vendor_id = 0x0014;
   caps->device_id = info->device_id ? info->device_id : 0x7a25;
   caps->video_memory = (unsigned)(info->vram_size >> 20);
   caps->uma = true;

   /* No transform feedback / compute / MSAA in M0a. */
   caps->max_stream_output_buffers = 0;
   caps->draw_indirect = false;
   caps->texture_multisample = false;
}

/* ------------------------------------------------------------------ */
/* format support                                                     */
/* ------------------------------------------------------------------ */

/* T-DEPTH-RB-32BIT: 深度附件 32-bit 提升门（**默认开**：未设/空/其它 ⇒ 开；
 * 显式 `0` ⇒ 关，可回退旧行为）。门名逐字保持 `LG1XX_DEPTH_RB_32BIT`。
 * 默认翻 ON 的依据：
 *   ① `runs/scratch/ah-gate-depth-alloc/RESULT-DEPTH-ALLOC.md` 判词
 *      `DEPTH_32BIT_EFFECT_OBSERVED`：门开 ⇒ Z16/131072 → Z24X8/262144、
 *      pitch 512→1024、cb_pitch 1024、`[dbg-zbuf]` 的 "深度 stride != CB pitch"
 *      WARN 消失、dmesg.added 0/0。
 *   ② `W3b/runs-b/B0_default`：`fmt=PIPE_FORMAT_Z16_UNORM … pitch=512
 *      cb_pitch=1024 [WARN 深度 stride != CB pitch]` + `size=131072`(0x20000) +
 *      `srd_format=0x25000000`(D24 口径) ⇒ **BO 只有 0x20000 却被按 4 B/texel 读**
 *      + `SAFETY.txt: fault_lines=6`。
 *   ③ `W3b/runs-b/B1_depth32`(+本门=1)：转 `PIPE_FORMAT_Z24X8_UNORM`、pitch=1024、
 *      WARN 消失、`size=262144`、`fault_lines=0`、`class=WRONG_COLOUR`(有覆盖)。
 *   ④ `B2_uni0`：`fault_lines=0` 但 `NO_COVERAGE` ⇒ 说明"关翻转导致的 0 故障"是混杂
 *      （`GOV-0714 ①`）⇒ 因果归本门，判词实质 = `FAULT_ATTRIBUTED_TO_Z16_D24_DEPTH_MISMATCH`。 */
static bool /* T-DEPTH-RB-32BIT */
lg1xx_depth_rb_32bit(void) /* T-DEPTH-RB-32BIT */
{ /* T-DEPTH-RB-32BIT */
   const char *v = os_get_option("LG1XX_DEPTH_RB_32BIT"); /* T-DEPTH-RB-32BIT */
   /* 默认开：仅当显式 `"0"` 时返回 false（回退旧行为）；未设/空/其它值 ⇒ true。 */
   return !(v && v[0] && strcmp(v, "0") == 0); /* T-DEPTH-RB-32BIT */
} /* T-DEPTH-RB-32BIT */

/* T-Z16-PROMOTE: "在**创建点**就把 Z16 深度面顶掉"旋钮（**默认关**：未设/空 ⇒ 关，
 * 行为与 #21 逐字节等价；仅显式 `1`/`true`/`yes`/`on` ⇒ 开）。
 * 病灶（`DEPTHTEX` 窗 `GOV-0734`）：`cap_depthtex dt_z16` 下我方 #21 默认给出
 * FBO `0x8cdd` UNSUPPORTED，而闭源 = `0x8cd5` COMPLETE + 回读 PASS。
 * 机理：**纹理创建**带 `PIPE_BIND_SAMPLER_VIEW` ⇒ 被 `!SAMPLER_VIEW` 除外条款放行
 * （资源停在 `Z16/131072`）；而 **FBO 完整性校验**只用 `PIPE_BIND_DEPTH_STENCIL`
 * （**不含** `SAMPLER_VIEW`）⇒ 被 `lg1xx_depth_rb_32bit()` 拒 ⇒ 客户端见 UNSUPPORTED。
 * ⭐ 闭源取证（`RESULT-CLOSED-Z16ATTACH.md`，sha `8502bd12…`）：
 *   ① 同一档（`internal=0x1902/format=0x1902/type=0x1403`）闭源 `capture.log` 的 BO 尺寸
 *      全集里 **`131072` 出现 0 次**、`262144` 出现 5 次 ⇒ 闭源 `dt_z16` 的深度纹理
 *      **是 4 B/texel（升格）**，不保持 Z16。
 *   ② `refs/upstream-pinned/mesa-18.3.6/src/mesa/state_tracker/st_cb_fbo.c:721`：深度附件的
 *      完整性校验对**纹理与 RB 都只传 `PIPE_BIND_DEPTH_STENCIL`** ⇒ 在"附件校验"站点
 *      做"仅纹理放行"**不可实现**。
 *   ⇒ 正确对齐 = **让"排斥 Z16"在创建点也生效**（去掉 `!SAMPLER_VIEW` 除外条款），
 *      Mesa 自然回落到 `Z24X8/262144`。⛔ 这与"全局强推 D24"(`LG1XX_ZBUF_Z16_FORCE_D24`)
 *      不同 —— 后者是粗暴杠杆（回读全 0），本门是让**格式协商自然回落**。
 * ⛔ 不动 `lg1xx_zbuf_srd_format()`/采样声明侧（`F3` 已证我方 `word1=0x81500001`/`dfmt=0x15`
 *    与闭源逐位一致；若 B 臂的 `image_srd_word1` 仍是 `0x00a00001`，那是**下一条**分歧）。 */
static bool /* T-Z16-PROMOTE */
lg1xx_z16_tex_promote(void) /* T-Z16-PROMOTE */
{ /* T-Z16-PROMOTE */
   /* T-Z16-PROMOTE: 候选 #25 起**默认开**（落地件）。逃生阀 = 显式 `0`
    * T-Z16-PROMOTE: （亦接受 Mesa 已识别 token `no`/`n`/`f`/`false`）⇒ 回退 #21 行为；
    * T-Z16-PROMOTE: 未设/空/其它 ⇒ 开。⚠ `off` **不是** Mesa 已识别 token（见
    * T-Z16-PROMOTE: util/u_debug.c debug_parse_bool_option：只认 0/n/no/f/false/
    * T-Z16-PROMOTE: 1/y/yes/t/true）⇒ 要关必须用 `0` 或 `false`，写 `off` 会保持开。
    * T-Z16-PROMOTE: 为何默认开：#22 AB（席位 a473cab2，GOV-0740）三臂 —— A_off =
    * T-Z16-PROMOTE: Z16/131072 + FBO 0x8cdd UNSUPPORTED；B_on = Z24X8/262144 +
    * T-Z16-PROMOTE: FBO 0x8cd5 COMPLETE + 146=0；C_live21 精确复现 A_off。 */
   return debug_get_bool_option("LG1XX_Z16_TEX_PROMOTE", true); /* T-Z16-PROMOTE */
} /* T-Z16-PROMOTE */

static bool
lg1xx_is_format_supported(struct pipe_screen *pscreen,
                          enum pipe_format format,
                          enum pipe_texture_target target,
                          unsigned sample_count,
                          unsigned storage_sample_count,
                          unsigned usage)
{
   unsigned allowed = 0;
   bool is_depth;

   /* No MSAA in M0a. */
   if (sample_count > 1 || storage_sample_count > 1)
      return false;

   /* Short-circuit for ARB_framebuffer_no_attachments. */
   if (format == PIPE_FORMAT_NONE)
      return (usage & PIPE_BIND_RENDER_TARGET) != 0;

   is_depth = util_format_is_depth_or_stencil(format);

   if (usage & PIPE_BIND_RENDER_TARGET) {
      /* T-CB-SRD-FORMAT: 默认关 ⇒ 恒 true（零回归）；旋钮开 ⇒ 无闭源 SRD 码的
       * 颜色格式拒绝 RT 绑定，避免硬件按 BGRA8 写别的格式（fail-closed）。 */
      if (!is_depth && lg1xx_cb_rt_format_supported(format)) /* T-CB-SRD-FORMAT */
         allowed |= PIPE_BIND_RENDER_TARGET;
   }

   if (usage & PIPE_BIND_DEPTH_STENCIL) {
      /* T-FBO（S11，真机 A/B 定谳）：深度附件的 surface-info 码只有 D24 =
       * 0x2500，而深度 SRD 无 pitch/尺寸字段 ⇒ 硬件按 4 B/texel 寻址。若附件
       * 按 Z16（2 B/texel）分配，深度行地址越过 BO 尾部写进后续 VA（实测砸烂
       * 紧邻的 arena ⇒ 垃圾 SRD ⇒ 野 VA fault）。闭源同客户端深度 RB BO =
       * 262144 B（4 B/texel）⇒ 闭源对 GL_DEPTH_COMPONENT16 做了 32-bit 提升。
       * `LG1XX_DEPTH_RB_32BIT=1` 时拒绝 Z16 深度**附件**（带 SAMPLER_VIEW 的
       * 深度纹理不受影响）⇒ Mesa 回落 Z24X8_UNORM（4 B/texel，与 0x2500 自洽）。
       * 默认关 = 现行为。 */
      bool z16_ok = true;

      /* RECON-SRC-DEFAULTS (frozen #27): lg1xx_depth_rb_32bit() is default ON. */
      if (lg1xx_depth_rb_32bit() && /* T-DEPTH-RB-32BIT: 默认开，`=0` 回退 */
          (lg1xx_z16_tex_promote() || /* T-Z16-PROMOTE: 门开 ⇒ 去掉 !SAMPLER_VIEW 除外条款 */
           !(usage & PIPE_BIND_SAMPLER_VIEW)) &&
          format == PIPE_FORMAT_Z16_UNORM)
         z16_ok = false;

      /* T-DEPTH-NO-Z32: 硬件深度 SRD 只有 D24(0x2500)（lg1xx_zbuf_srd_format() */
      /* T-DEPTH-NO-Z32: 对 Z32_UNORM/Z32_FLOAT 走 default 回落），而闭源栈不暴露 */
      /* T-DEPTH-NO-Z32: depth=32（dri_screen.c 的 HAS_ZS(Z32_UNORM) 在闭源为 false）*/
      /* T-DEPTH-NO-Z32: ⇒ 我方多出 depth=32 config，glmark2 选中它并打 ZBUF-UNMAPPED。*/
      /* T-DEPTH-NO-Z32: 默认关（未设/=0 ⇒ 逐字节现行为）；=1 时对 Z32 深度**附件** */
      /* T-DEPTH-NO-Z32: 返回 false ⇒ EGL 不再生成 depth=32 config、客户端回落 24 位 */
      /* T-DEPTH-NO-Z32: （与闭源一致；lg1xx_zbuf_srd_format 随即走显式 0x2500 分支）。*/
      /* T-DEPTH-NO-Z32: 带 PIPE_BIND_SAMPLER_VIEW 的**深度纹理**不受影响。 */
      bool z32_ok = true; /* T-DEPTH-NO-Z32 */

      if (debug_get_bool_option("LG1XX_DEPTH_NO_Z32", false) && /* T-DEPTH-NO-Z32 */
          (format == PIPE_FORMAT_Z32_UNORM || /* T-DEPTH-NO-Z32 */
           format == PIPE_FORMAT_Z32_FLOAT) && /* T-DEPTH-NO-Z32 */
          !(usage & PIPE_BIND_SAMPLER_VIEW)) /* T-DEPTH-NO-Z32 */
         z32_ok = false; /* T-DEPTH-NO-Z32 */

      if (is_depth && z16_ok && z32_ok) /* T-DEPTH-NO-Z32 */
         allowed |= PIPE_BIND_DEPTH_STENCIL;
   }

   if (usage & PIPE_BIND_SAMPLER_VIEW)
      allowed |= PIPE_BIND_SAMPLER_VIEW;

   if (usage & PIPE_BIND_VERTEX_BUFFER) {
      if (!is_depth)
         allowed |= PIPE_BIND_VERTEX_BUFFER;
   }

   if (usage & PIPE_BIND_INDEX_BUFFER) {
      if (format == PIPE_FORMAT_R8_UINT ||
          format == PIPE_FORMAT_R16_UINT ||
          format == PIPE_FORMAT_R32_UINT)
         allowed |= PIPE_BIND_INDEX_BUFFER;
   }

   /* Always allowed (no hardware constraint in a linear-layout M0a).
    *
    * P3: also whitelist the presentation-path bits the DRI3/GBM frontends
    * append when allocating scanout/PRIME surfaces — PIPE_BIND_CURSOR (kwin
    * cursor planes), PIPE_BIND_BLENDABLE (MSAA depth allocation in dri2.c) and
    * PIPE_BIND_PRIME_BLIT_DST (PRIME blit import).  Without them the
    * `usage == allowed` fail-closed pattern mis-reports `false` for an
    * otherwise supported combination. */
   allowed |= usage & (PIPE_BIND_DISPLAY_TARGET |
                       PIPE_BIND_SCANOUT |
                       PIPE_BIND_SHARED |
                       PIPE_BIND_LINEAR |
                       PIPE_BIND_CURSOR |
                       PIPE_BIND_BLENDABLE |
                       PIPE_BIND_PRIME_BLIT_DST);

   return usage == allowed;
}

/* ------------------------------------------------------------------ */
/* resources                                                          */
/* ------------------------------------------------------------------ */

/* ------------------------------------------------------------------ *
 * B: 判别实验 —— 两个 env 开关（默认关闭，可回退，零行为副作用）。      *
 *                                                                     *
 * LG1XX_CB_VA_FIXED（十六进制）：非 0 时把「作为 CB 渲染面的资源」的    *
 * GPU VA 固定到该地址（lg1xx_winsys_va_reserve，绕过 vamgr first-fit），*
 * 供主代理固定到 0x105020000 做 A/B，判别「CB 单元写不进高窗低段        *
 * 0x100060000」假说。headless clear 单 RT 场景安全；多 RT 场景第二个     *
 * RT reserve 冲突 → 回退 first-fit / va==0（回退预设 cb_bo）。          *
 *                                                                     *
 * LG1XX_CB_METADATA：非 0 时给「作为渲染目标的资源」的 BO 补设           *
 * GEM_METADATA tiling_info，与预设 cb_bo（context.c                       *
 * lg1xx_context_prepare_cb 的 0x601002）对齐，判别「res->bo 缺 tiling    *
 * metadata 导致 CB/ROP 不写」假说。取值：                                *
 *   未设 / "0"             -> 关（基线：res->bo 无 metadata）            *
 *   "1" / "on" / "true"    -> 0x601002（TILED4，预设 cb_bo 同款）        *
 *   十六进制（0x601002）    -> 原样使用（0x1 = LINEAR）                   *
 * ------------------------------------------------------------------ */

/* decode LG1XX_CB_METADATA → tiling_info（0 = 关闭）。 */
static uint64_t
lg1xx_cb_metadata_value(void)
{
   const char *ev = os_get_option("LG1XX_CB_METADATA");

   if (!ev || !ev[0] || strcmp(ev, "0") == 0)
      return 0;                                   /* 关闭 */
   if (strcmp(ev, "1") == 0 || strcmp(ev, "on") == 0 ||
       strcmp(ev, "true") == 0 || strcmp(ev, "tiled4") == 0 ||
       strcmp(ev, "TILED4") == 0)
      return 0x601002ull;                         /* 预设同款 TILED4 */
   return strtoull(ev, NULL, 0);                  /* 显式十六进制 */
}

/* B: 给作为渲染目标的资源 BO 补设 tiling metadata（判别实验）。 */
static void
lg1xx_resource_apply_cb_metadata(struct lg1xx_bo *bo, uint64_t tiling)
{
   int r;

   if (!tiling)
      return;

   r = lg1xx_bo_set_metadata(bo, tiling);
   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-metadata] handle=%u tiling=0x%llx set=%d\n",
              lg1xx_bo_handle(bo), (unsigned long long)tiling, r);
}

/* T-DECL-TRACE: 前向声明（定义见下方 lg1xx_pad256_enabled 之后；
 * lg1xx_resource_set_layout 在它之前使用该 trace）。`lg1xx_stride_kernel_align`
 * 已由 lg1xx_screen.h 声明（context.c 也要用它做 R4 fallback），此处不再重复。 */
static bool lg1xx_decl_trace(void);            /* T-DECL-TRACE */

/* SRD-ALIGN: 布局真值的唯一写入口。同时把同一值声明给内核（GEM
 * metadata.tiling_info 低 2 位），使 DDX (gsgpu_bo_helper.c:115 /
 * gsgpu_exa.c:425-431) 与 DC (dc_crtc.c:774-779) 看到的模式与
 * image SRD / export stride 一致。 */
void
lg1xx_resource_set_layout(struct lg1xx_resource *res, unsigned layout)
{
   if (!res)
      return;

   layout &= LG1XX_SURF_MODE_MASK;
   if (res->layout == layout)
      return;   /* 幂等：布局未变则不重复发 GEM_METADATA ioctl */

   res->layout = layout;
   res->declared_tiling = 0; /* EXPMETA: 布局变 ⇒ 旧导出面声明失效 */
   /* 旧护栏同步：tiled 只由布局派生，不再散落赋值。 */
   res->tiled = (res->layout == LG1XX_SURF_MODE_TILED4 ||
                 res->layout == LG1XX_SURF_MODE_TILED8);

   /* ⛔ 边界修正（2026-09-12，L0 复核）：本条 commit（F4, 5fa48202）的交付说明
    * 明写「tile-mode/GEM tiling_info 统一仍留在 LG1XX_PRESENT_LINEAR_CB 之后
    * （默认关）」，但实现曾**无条件**发 GEM_METADATA SET —— 交付说明与实现分叉。
    * ⚠ 证据范围订正（import-tiling 席位）：F7 原先引用的「闭源 0× SET」只在 **qemu
    * 导入夹具**上成立（内核枚举 SET=1 / GET=2，loonggpu_drm.h:365-366）；真机路径上
    * 闭源**会**在它随后 PRIME 导出的 BO 上 SET `0x601002`（5×，handle 10/13），
    * 在内部 BO 上不 SET ⇒ 闭源规则是**按角色分**：导入 GET / 呈现-导出面 SET 0x601002
    * / 内部不 SET。本驱动目前只实现了第三种。
    * ⇒ 本条只保留「默认不 SET」，**不是**对闭源导出面的对齐；导出面 SET 策略属
    *   GL↔DDX↔DC 跨域项，须 DDX PrepareCopy + DC 签署后再动（见 §24）。
    * `res->layout` / `res->tiled` 的 **GL 内部记账不受影响**（`_ex` 与 SRD 仍按其取值）。 */
   if (res->bo) {
      /* ⛔ 顺带修一处已证实现分叉：LG1XX_CB_METADATA 的**文档**语义是「显式给出
       * tiling_info 值」（"1" ⇒ 0x601002），旧实现却写 res->layout（=2），
       * 高位丢失 ⇒ 该判别臂从未按文档生效（import-tiling 实证：净值得 2 而非
       * 0x601002）。此处按文档取值；仅 PRESENT_LINEAR_CB 时才回落 res->layout。 */
      uint64_t mv = lg1xx_cb_metadata_value();

      if (!mv && os_get_option("LG1XX_PRESENT_LINEAR_CB"))
         mv = (uint64_t)res->layout;
      if (mv) {
         /* T-DECL-TRACE: 接住返回码并打出来（旧实现丢弃 rc、且连 TRACE 都不打）。 */
         int rc = lg1xx_bo_set_metadata(res->bo, mv); /* T-DECL-TRACE */
         if (lg1xx_decl_trace()) /* T-DECL-TRACE */
            fprintf(stderr, "[lg1xx-decl] SET handle=%u tiling_info=0x%llx rc=%d " /* T-DECL-TRACE */
                    "layout=%u stride=%u\n", /* T-DECL-TRACE */
                    lg1xx_bo_handle(res->bo), (unsigned long long)mv, rc, /* T-DECL-TRACE */
                    res->layout, res->stride); /* T-DECL-TRACE */
      } else if (lg1xx_decl_trace()) { /* T-DECL-TRACE */
         fprintf(stderr, "[lg1xx-decl] SET skipped handle=%u (mv=0 layout=%u)\n", /* T-DECL-TRACE */
                 res->bo ? lg1xx_bo_handle(res->bo) : 0u, res->layout); /* T-DECL-TRACE */
      }
   }
}

/* T-TEX-VA-SMALL（`LG1XX_TEX_VA_SMALL`，默认关）：给 < 16 KiB 的 **sampler 纹理**
 * 补一个 16 KiB 对齐的 VA。病灶（`RESULT-TEX-FORENSICS.md` §2）：纹理 SRD base =
 * `res->va`，而 `lg1xx_resource_map_va()` 对 `size < 16384` 直接 `return 0` ⇒
 * `lg1xx_build_tex_srds[(_closed)]` 在 `!tex_va` 时 `return false` ⇒ 调用方 `continue`
 * ⇒ **该 image SRD 从不写入**（arena 留 base=0）⇒ sampler 取指 NULL ⇒ VM 保护性 fault
 * （`0x4101_0000_0000_0000` = STATUS 折在高 16 位 + 地址 0）+ 全黑 + `glGetError()=0`。
 * CB 有 `ctx->cb_va` 预设回落、VBO 有 `ctx->vbo_va`，**纹理是三类中唯一无回落者**。
 * 门开 ⇒ 走本函数的正常路径（`va_size = align64(size,16384)`；内核把 BO 分到
 * PAGE_SIZE = 16 KiB，故 `offset + map_size` 仍在 BO 内 —— 见本函数头注释）。
 * 仅 `PIPE_BIND_SAMPLER_VIEW` 生效；门关 ⇒ `size < 16384` 仍逐字节 `return 0`。 */
static bool /* T-TEX-VA-SMALL */
lg1xx_tex_va_small(void) /* T-TEX-VA-SMALL */
{ /* T-TEX-VA-SMALL */
   /* RECON-SRC-DEFAULTS (frozen #27): default ON; explicit "0" => OFF. */
   return debug_get_bool_option("LG1XX_TEX_VA_SMALL", true); /* T-TEX-VA-SMALL */
} /* T-TEX-VA-SMALL */

/* T-VBO-VA-SMALL（`LG1XX_VBO_VA_SMALL`，默认关）：给 < 16 KiB 的 **顶点缓冲**
 * 也补一个 16 KiB 对齐的 VA，使 `lg1xx_fill_vbo` 直接用资源自身 VA 建 SRD、绕过
 * `ctx->vbo_bo` 预设回退。病灶（真机 LDEPTH-VBO-2，`runs/scratch/src-align/
 * vbo-va-fallback/RESULT-VBO2.md`）：预设回退的整块 memcpy 在 `lg1xx_screen.h`
 * 的 `lg1xx_vbo_fallback_copy_at()` 里，**没有** `lg1xx_cpu_upload_barrier()`
 * （对照 `lg1xx_context.c` 的 buffer_subdata/transfer_unmap/texture_subdata 三者
 * 都有 dbar+msync）⇒ 单 interleaved 72 B 形状 SRD base 已是预设 VA(0x105008000)
 * 且无 fault，但取指读到全 0 ⇒ 三角形退化 ⇒ 清屏色。门开 = 走本函数正常路径
 * （`va_size = align64(size,16384)`；内核按 PAGE_SIZE=16 KiB 分配，映射不越界）。
 * 仅 `PIPE_BIND_VERTEX_BUFFER` 生效；门关 ⇒ `size < 16384` 仍逐字节 `return 0`。 */
static bool /* T-VBO-VA-SMALL */
lg1xx_vbo_va_small(void) /* T-VBO-VA-SMALL */
{ /* T-VBO-VA-SMALL */
   /* RECON-SRC-DEFAULTS (frozen #27): default ON; explicit "0" => OFF. */
   return debug_get_bool_option("LG1XX_VBO_VA_SMALL", true); /* T-VBO-VA-SMALL */
} /* T-VBO-VA-SMALL */

/* C3b/P3: map a BO's GPU VA so an IB SRD can reference it
 * (lg1xx_fill_vbo/lg1xx_fill_cbuf resolve it via lg1xx_resource_va()). The
 * loonggpu kernel GEM_VA MAP requires LOONGGPU_GPU_PAGE_SIZE (16 KiB) page
 * granularity, so the mapped size is rounded up to a 16 KiB multiple; the
 * kernel rounds the BO allocation up to PAGE_SIZE (== 16 KiB on loongarch64)
 * in loonggpu_gem_create_ioctl, so `offset + map_size` stays within the BO.
 * Resources smaller than 16 KiB (upload buffers, e.g. a 24B VBO) keep va==0
 * and fall back to the M0b preset BO — **except sampler textures when
 * `LG1XX_TEX_VA_SMALL=1`** (they have no preset fallback; see above) **and
 * vertex buffers when `LG1XX_VBO_VA_SMALL=1`** (the preset fallback's memcpy
 * has no upload barrier; see lg1xx_vbo_va_small above).
 * Returns the GPU VA, or 0 when the BO is too small, the interval VA manager is
 * exhausted, or GEM_VA MAP fails. */
static uint64_t
lg1xx_resource_map_va(struct lg1xx_screen *screen, struct lg1xx_bo *bo,
                      uint64_t size, bool cb_surface, bool small_tex,
                      bool small_vbo)
{
   uint64_t va_size;
   uint64_t va;

   if (size < 16384) {
      const bool allow_small = /* T-VBO-VA-SMALL */
         (small_tex && lg1xx_tex_va_small()) || /* T-TEX-VA-SMALL */
         (small_vbo && lg1xx_vbo_va_small());   /* T-VBO-VA-SMALL */
      if (!allow_small) { /* T-TEX-VA-SMALL T-VBO-VA-SMALL */
         if (small_tex) { /* T-TEX-VA-SMALL: 病灶路径可数（warn-once） */
            static bool warned_tex_small; /* T-TEX-VA-SMALL */
            if (!warned_tex_small) { /* T-TEX-VA-SMALL */
               warned_tex_small = true; /* T-TEX-VA-SMALL */
               fprintf(stderr, "[lg1xx-reject] tex-no-va-small: sampler BO %llu B " /* T-TEX-VA-SMALL */
                       "< 16 KiB -> no VA, image SRD unwritten (base=0); " /* T-TEX-VA-SMALL */
                       "set LG1XX_TEX_VA_SMALL=1 to map it\n", /* T-TEX-VA-SMALL */
                       (unsigned long long)size); /* T-TEX-VA-SMALL */
            } /* T-TEX-VA-SMALL */
         } /* T-TEX-VA-SMALL */
         return 0; /* T-TEX-VA-SMALL */
      } /* T-TEX-VA-SMALL */
   } /* T-TEX-VA-SMALL */

   va_size = align64(size, 16384);

   /* B: LG1XX_CB_VA_FIXED（十六进制）非 0 时，把 CB surface 的 VA 固定到该
    * 地址（reserve，绕过 first-fit）。 */
   if (cb_surface) {
      const char *ev = os_get_option("LG1XX_CB_VA_FIXED");

      if (ev && ev[0]) {
         uint64_t fixed = strtoull(ev, NULL, 0);

         va = fixed ? lg1xx_winsys_va_reserve(screen->ws, fixed, va_size) : 0;
      } else {
         va = lg1xx_winsys_va_alloc(screen->ws, va_size);
      }
   } else {
      va = lg1xx_winsys_va_alloc(screen->ws, va_size);
   }
   if (!va)
      return 0;

   return lg1xx_bo_va_map(bo, va, 0, va_size,
                          LG1XX_VM_PAGE_READABLE | LG1XX_VM_PAGE_WRITEABLE);
}

/* T-PAD-256: 成对 pad —— pitch 对齐到 256 元素（闭源口径）。默认关。
 * 开启后分配 size / 导出 stride / CB·深度 pitch / transfer stride / image SRD
 * pitch / 去瓦片 pitch 全部经本函数，避免「只改 SRD ⇒ 越界」的半吊子修法。 */
bool /* T-PAD-256 */
lg1xx_pad256_enabled(void) /* T-PAD-256 */
{ /* T-PAD-256 */
   const char *ev = os_get_option("LG1XX_PAD_256"); /* T-PAD-256 */
   return ev && ev[0] && ev[0] != '0'; /* T-PAD-256 */
} /* T-PAD-256 */

/* T-STRIDE-KERNEL（`LG1XX_STRIDE_KERNEL_ALIGN`，默认关）：把我方行距口径切到
 * **内核/DC 的口径**，以消除「我方 8192 vs DC 7680」这类跨域 pitch 不一致。
 *
 * 内核权威 = `refs/aosc-kernel/loonggpu/loonggpu_fb.c:65-73 loonggpu_align_pitch()`：
 *     int aligned = width;  aligned *= cpp;  aligned += 255;  aligned &= ~255;
 * 即**字节**对齐到 256（1920×4 = 7680 已是 256 的倍数 ⇒ 7680），DC 侧使用
 * `afb->base.pitches[0]`（`dc_drv.c:1739/1505/1814`，`dc_crtc.c:249` `stride*4` 进寄存器），
 * 而 dumb BO 的 pitch 正是 `loonggpu_mode_dumb_create`（`loonggpu_gem.c:818`）用同一个
 * `loonggpu_align_pitch` 算出的。
 *
 * 注意：本文件旧口径（PITCH_UNIFY 默认开）= `next_pow2(width)*cpp`，1920 ⇒ **8192**；
 * 两者在 800/640/1920 上都不同（3328 vs 4096、512 vs 1024 之类）。门开 ⇒
 * BO 分配 size / res->stride / 导出 stride / CB pitch / slot38 / 去瓦片 P / transfer
 * stride 全部经本函数（或经 res->stride）随之改成内核口径。
 * ⚠ R1（审计 pitch-pow2/RESULT.md）：图像 SRD pitch **必须与本门解耦** —— 见
 * `lg1xx_context.c:lg1xx_tex_pitch_el()` 的门控分支（门开时 SRD 仍 `pitch_pow2_el` =
 * 闭源锚点 1920→2048，而 `res->stride`/CB/去瓦/导出 = 7680）。 */
bool /* T-STRIDE-KERNEL */
lg1xx_stride_kernel_align(void) /* T-STRIDE-KERNEL */
{ /* T-STRIDE-KERNEL */
   const char *pu, *pad; /* T-STRIDE-KERNEL */

   if (!debug_get_bool_option("LG1XX_STRIDE_KERNEL_ALIGN", false)) /* T-STRIDE-KERNEL */
      return false; /* T-STRIDE-KERNEL */
   /* R3 fail-closed（审计 R3）：`PITCH_UNIFY=0 + PAD_256=1` 时 slot38 由 PAD_256 块写成
    * align(W,256)，而本门会把 BO/导出改成内核口径 ⇒ HW 带距与 BO 脱钩。该组合下
    * **忽略本门**（回现行为，安全方向），并在 `LG1XX_DECL_TRACE=1` 时打一行 reject。 */
   pu = getenv("LG1XX_PITCH_UNIFY"); /* T-STRIDE-KERNEL */
   pad = getenv("LG1XX_PAD_256"); /* T-STRIDE-KERNEL */
   if ((pu && pu[0] == '0') && (pad && pad[0] && pad[0] != '0')) { /* T-STRIDE-KERNEL */
      static bool warned; /* T-STRIDE-KERNEL */
      if (!warned) { /* T-STRIDE-KERNEL */
         warned = true; /* T-STRIDE-KERNEL */
         if (debug_get_bool_option("LG1XX_DECL_TRACE", false)) /* T-STRIDE-KERNEL */
            fprintf(stderr, "[lg1xx-decl] reject stride-kernel-align: " /* T-STRIDE-KERNEL */
                    "PITCH_UNIFY=0 + PAD_256=1 would desync slot38 vs BO " /* T-STRIDE-KERNEL */
                    "-> gate ignored (fail-closed)\n"); /* T-STRIDE-KERNEL */
      } /* T-STRIDE-KERNEL */
      return false; /* T-STRIDE-KERNEL */
   } /* T-STRIDE-KERNEL */
   return true; /* T-STRIDE-KERNEL */
} /* T-STRIDE-KERNEL */

/* T-STRIDE-KERNEL: 逐位照抄 loonggpu_align_pitch()（⛔ 不简化、不改对齐量）。 */
static unsigned /* T-STRIDE-KERNEL */
lg1xx_kernel_align_stride(enum pipe_format fmt, unsigned width) /* T-STRIDE-KERNEL */
{ /* T-STRIDE-KERNEL */
   unsigned cpp = util_format_get_blocksize(fmt); /* T-STRIDE-KERNEL */
   uint64_t aligned = (uint64_t)width * (uint64_t)(cpp ? cpp : 1u); /* T-STRIDE-KERNEL */
   aligned += 255u; /* T-STRIDE-KERNEL */
   aligned &= ~(uint64_t)255u; /* T-STRIDE-KERNEL */
   return (unsigned)aligned; /* T-STRIDE-KERNEL */
} /* T-STRIDE-KERNEL */

/* T-DECL-TRACE（`LG1XX_DECL_TRACE`，默认关、默认零输出）：把「哪块 BO、以什么值」
 * 的 tiling 声明做成可观测。此前 `lg1xx_resource_set_layout()` 的 SET 丢弃 ioctl
 * 返回码且连 TRACE 都不打 ⇒ 桌面那窗无法判断声明是否真的发出、发给了谁。 */
static bool /* T-DECL-TRACE */
lg1xx_decl_trace(void) /* T-DECL-TRACE */
{ /* T-DECL-TRACE */
   return debug_get_bool_option("LG1XX_DECL_TRACE", false); /* T-DECL-TRACE */
} /* T-DECL-TRACE */

unsigned /* T-PAD-256 */
lg1xx_pad256_stride(enum pipe_format fmt, unsigned width) /* T-PAD-256 */
{ /* T-PAD-256 */
   unsigned stride = util_format_get_stride(fmt, width); /* T-PAD-256 */
   /* T-STRIDE-KERNEL: 门开 ⇒ 行距口径切到内核 loonggpu_align_pitch（字节对齐 256），
    * 优先级高于下面的 PITCH_UNIFY/pow2 口径（默认关 ⇒ 本分支不成立、逐字节不变）。 */
   if (lg1xx_stride_kernel_align()) /* T-STRIDE-KERNEL */
      return lg1xx_kernel_align_stride(fmt, width); /* T-STRIDE-KERNEL */
   /* T-PITCH-POW2: 行距权威 = next_pow2(W)，与 state_map.c 的 lg1xx_pitch_pow2_el 同公式。 */ /* T-PITCH-POW2 */
   /* T-PITCH-POW2: 本文件不 include state_map.h ⇒ 独立副本；离线 harness + 去瓦片 fail-closed 把关。 */ /* T-PITCH-POW2 */
   /* T-PITCH-POW2: 闭源 CB BO 实测 2457600 = 1024×4×600 ⇒ **BO 必须一起 pad**，否则写出界。 */ /* T-PITCH-POW2 */
   /* T-PITCH-POW2: 默认开；`LG1XX_PITCH_UNIFY=0` 回退旧口径。 */ /* T-PITCH-POW2 */
   { /* T-PITCH-POW2 */
      const char *pu = getenv("LG1XX_PITCH_UNIFY"); /* T-PITCH-POW2 */
      if (!(pu && pu[0] == '0')) { /* T-PITCH-POW2 */
         unsigned pe = 1u; /* T-PITCH-POW2 */
         unsigned bs = util_format_get_blocksize(fmt); /* T-PITCH-POW2 */
         /* DIVERGE-3b (env-gated, default unchanged): 与 lg1xx_pitch_pow2_el
          * 同口径；BO 行距必须一起抬到 64 元素，否则 SRD pitch 与 BO
          * stride 脱钩。 */
         unsigned pitch_min = 16u; /* T-PITCH-POW2 */
         const char *min64 = getenv("LG1XX_PITCH_MIN64"); /* T-PITCH-POW2 */
         const char *csrd = getenv("LG1XX_CLOSED_SRD"); /* P-SRD */
         if ((min64 && min64[0] && min64[0] != '0') /* T-PITCH-POW2 */
             || (csrd && csrd[0] && csrd[0] != '0')) /* P-SRD: 闭源 pitch 下限 64 */
            pitch_min = 64u; /* T-PITCH-POW2 */
         while (pe < width && pe < 0x8000u) /* T-PITCH-POW2 */
            pe <<= 1; /* T-PITCH-POW2 */
         if (pe < pitch_min) /* T-PITCH-POW2 */
            pe = pitch_min; /* T-PITCH-POW2 */
         return pe * (bs ? bs : 1u); /* T-PITCH-POW2 */
      } /* T-PITCH-POW2 */
   } /* T-PITCH-POW2 */
   if (lg1xx_pad256_enabled()) { /* T-PAD-256 */
      unsigned pe = (width + 255u) & ~255u; /* T-PAD-256 */
      stride = pe * util_format_get_blocksize(fmt); /* T-PAD-256 */
   } /* T-PAD-256 */
   return stride; /* T-PAD-256 */
} /* T-PAD-256 */

/* T-PAD-256-CPU: level0 = padded（与分配/导出/CB/SRD/去瓦片同源）；level>0 的
 * mip 链仍紧凑（T-PAD-256 只 pad level0）。PAD_256 关 ⇒ 恒等于
 * util_format_get_stride（逐字节零变化）。 */
unsigned /* T-PAD-256-CPU */
lg1xx_pad256_stride_level(enum pipe_format fmt, unsigned width, /* T-PAD-256-CPU */
                          unsigned level) /* T-PAD-256-CPU */
{ /* T-PAD-256-CPU */
   if (level != 0) /* T-PAD-256-CPU */
      return util_format_get_stride(fmt, width); /* T-PAD-256-CPU */
   return lg1xx_pad256_stride(fmt, width); /* T-PAD-256-CPU */
} /* T-PAD-256-CPU */

static struct pipe_resource *
lg1xx_resource_create(struct pipe_screen *pscreen,
                      const struct pipe_resource *templ)
{
   struct lg1xx_screen *screen = lg1xx_screen(pscreen);
   struct lg1xx_resource *res = CALLOC_STRUCT(lg1xx_resource);
   struct pipe_resource templ_p4a; /* P4a: templ 是 const, 这里要写副本 */
   uint64_t size;

   if (!res)
      return NULL;

   /* P4a (env.gate LG1XX_ZBUF_Z16_FORCE_D24, default OFF; OFF => byte-identical):
    * 闭源把 Z16 深度附件按 **4 B/texel** 分配, 使它声明的 D24 码 (0x2500) 与内存
    * 足迹自洽。我方的 Z16 深度附件是 2 B/texel, 却同样声明 0x2500 (D24) =>
    * 硬件按 4 B/texel 寻址, 足迹 2x 分配 => 越界。
    *
    * 闭源证据 (reproducible, 只读语料):
    *  (1) 深度 SRD 只有 2 dword, **无 pitch 字段** =>
    *      runs/drm-capture/depth_AB/depth/ib_000001.bin 的 DRAW 包 (dword off 132,
    *      header 00810089 0000000f, 128 slots):
    *        slot24=0x01000000 slot25=0x01000000 slot38=0x01000000 slot49=0x01000100  (CB 几何)
    *        slot50=0x020d0000 slot51=0x00c60001                                      (CB)
    *        slot66=0x02110000 slot67=0x25000001                                      (深度 base+D24)
    *      -> 深度槽与 nodepth 臂逐字相同 (两臂唯一差异 = slot34 0x0 -> 0x0f);
    *        行距只能来自 CB 几何 (slot38 元素行距 x D24 的 4 B/texel)。
    *  (2) 闭源深度 BO = 4 B/texel (256x256 => 262144 B):
    *      runs/drm-dmesg-evidence/phase9_cappkg_2026-09-09/closed_depthtex_dt_z16/capture.log
    *        [GEM_CREATE] handle=10 bo_size=262144 ... handle=11 bo_size=262144
    *        深度 base 0x02110000 = CB base 0x020d0000 + 0x40000 (= 262144) => 两 BO 相邻且同尺寸;
    *        全语料 **无 bo_size=131072** (= 2 B/texel 的 256^2 面)。
    *  (3) 我方现状 (W2a-R2, 在役 cbc5ed29): [dbg-res-create] PIPE_FORMAT_Z16_UNORM 256x256
    *      size=131072, 而 [dbg-packwh] slot38=0x01000000 slot49=0x01000100 与闭源逐位相同
    *      => 分歧**只在深度 BO 的 texel 尺寸**, 不在 SRD/几何。
    *
    * 放在函数最顶 (size/stride/VA/format 之前) => 下游全部同源, 不会出现
    * "改了声明但内存仍按旧 pitch 布局" 的二次越界。
    * 注: 已有的 LG1XX_DEPTH_RB_32BIT 只在 config 层拒绝 **非 SAMPLER_VIEW** 的 Z16
    * 深度附件; 本门覆盖同一处 + **可采样的深度纹理附件**(闭源 depth=tex1 那一档)。 */
   if (debug_get_bool_option("LG1XX_ZBUF_Z16_FORCE_D24", false) && /* P4a */
       templ->target != PIPE_BUFFER &&                              /* P4a */
       templ->format == PIPE_FORMAT_Z16_UNORM &&                    /* P4a */
       (templ->bind & PIPE_BIND_DEPTH_STENCIL)) {                   /* P4a */
      templ_p4a = *templ;                                           /* P4a */
      templ_p4a.format = PIPE_FORMAT_Z24X8_UNORM; /* P4a: 4 B/texel, 与 0x2500 自洽 */
      templ = &templ_p4a;                                           /* P4a */
   }                                                                /* P4a */

   size = util_resource_size(templ);
   if (!size)
      size = 64;
   /* T-CB-HEIGHT4-R4: **无条件**保证 level0 覆盖 TILED4 需求。
    * T-CB-HEIGHT4-R4: TILED4 需 P×ceil(H/4)，P=4×stride ⇒ stride×align(H,4)（与 pad 无关）；
    * T-CB-HEIGHT4-R4: block 高>1 的格式（压缩/子采样，含 is_compressed 漏掉的 A8Y8U8V8_444/
    * T-CB-HEIGHT4-R4: R8G8B8_420/R10G10B10_420）按 util_format_get_nblocksy 计块行（= util_resource_size 口径）。
    * T-CB-HEIGHT4-R4: stride 经 lg1xx_pad256_stride（PAD_256 关时 = util_format_get_stride）。
    * T-CB-HEIGHT4-R4: 无旋钮：任何 env 组合下都不会短于 TILED4 需求；block 高=1 且 H%4==0
    * T-CB-HEIGHT4-R4: 或 block 高>1 时 l0 ≤ util_resource_size ⇒ size 逐字节不变。 */
   if (templ->target != PIPE_BUFFER) { /* T-CB-HEIGHT4-R4 */
      uint64_t stride = (uint64_t)lg1xx_pad256_stride(templ->format, templ->width0); /* T-CB-HEIGHT4-R4 */
      uint64_t rows = util_format_get_blockheight(templ->format) > 1u /* T-CB-HEIGHT4-R4 */
                    ? (uint64_t)util_format_get_nblocksy(templ->format, templ->height0) /* T-CB-HEIGHT4-R4 */
                    : (uint64_t)((templ->height0 + 3u) & ~3u); /* T-CB-HEIGHT4-R4 */
      uint64_t l0 = stride * rows * /* T-CB-HEIGHT4-R4 */
                    (uint64_t)(templ->array_size ? templ->array_size : 1) * /* T-CB-HEIGHT4-R4 */
                    (uint64_t)(templ->depth0 ? templ->depth0 : 1); /* T-CB-HEIGHT4-R4 */
      if (l0 > size) /* T-CB-HEIGHT4-R4 */
         size = l0; /* T-CB-HEIGHT4-R4 */
   } /* T-CB-HEIGHT4-R4 */

   res->bo = lg1xx_bo_create(screen->ws, size, 0,
                             LG1XX_GEM_DOMAIN_GTT, 0);
   if (!res->bo) {
      FREE(res);
      return NULL;
   }

   /* B: 判别实验 —— LG1XX_CB_METADATA 开启时给渲染目标 BO 补设 tiling metadata，
    * 与预设 cb_bo（0x601002 TILED4）对齐，判别「res->bo 缺 metadata」假说。
    * T-FBO（S14，真机 D8/D9）：闭源只给窗口/显示面 BO 打 tiling，离屏 RT 与
    * 深度 RB 不打；`LG1XX_RT_METADATA_DISPLAY=1` 与 LG1XX_CB_METADATA 联用时
    * 只给带 SCANOUT/DISPLAY_TARGET/SHARED 的渲染面打（精确复刻闭源分工）。 */
   if (templ->bind & PIPE_BIND_RENDER_TARGET) {
      uint64_t meta = lg1xx_cb_metadata_value();

      /* T-PRESENT-LINEAR-CB-R3: 上屏面改线性写 ⇒ 不打 tiling metadata（否则 DDX/DC 按
       * T-PRESENT-LINEAR-CB-R3: TILED4 扫描线性内容 ⇒ 花屏）。 */
      if (os_get_option("LG1XX_PRESENT_LINEAR_CB")) /* T-PRESENT-LINEAR-CB-R3 */
         meta = 0; /* T-PRESENT-LINEAR-CB-R3 */

      if (meta && os_get_option("LG1XX_RT_METADATA_DISPLAY") &&
          !(templ->bind & (PIPE_BIND_SCANOUT | PIPE_BIND_DISPLAY_TARGET |
                           PIPE_BIND_SHARED)))
         meta = 0;
      lg1xx_resource_apply_cb_metadata(res->bo, meta);
   }

   /* C3b: wire the resource to its GPU VA (resource→VA cache) so the BO can be
    * referenced from an IB SRD; lg1xx_fill_vbo/lg1xx_fill_cbuf resolve it via
    * lg1xx_resource_va(). A failed alloc/map leaves va==0 — the BO is still
    * CPU-accessible and callers fall back to the M0b preset BO (A2-compatible),
    * so resource creation is not failed on a VA-map error. The VA is unmapped by
    * lg1xx_bo_destroy() when the resource is freed.
    *
    * P3 实测修正（2026-09-07）：内核 GEM_VA MAP 要求 16KB 页粒度。此前只在
    * `size & 16383 == 0` 时映射，导致非 16KB 对齐的渲染面（如 1920×1080×4 =
    * 8294400）拿不到 VA 而回退到预设 BO。现在只要 size >= 16KB 就向上取整到
    * 16KB 倍数并映射；小于 16KB 的上传类小资源（如 24B VBO）仍不映射
    * （va==0），保持既有回退语义。 */
   res->va = lg1xx_resource_map_va(screen, res->bo, size,
                                   (templ->bind & PIPE_BIND_RENDER_TARGET) != 0,
                                   (templ->bind & PIPE_BIND_SAMPLER_VIEW) != 0,
                                   (templ->bind & PIPE_BIND_VERTEX_BUFFER) != 0); /* T-VBO-VA-SMALL */
   /* T-STRIDE-TRUTH: 记录真实行距（非 PIPE_BUFFER 用 pad256；buffer 用宽度）。 */
   res->stride = (templ->target == PIPE_BUFFER) ? templ->width0 : /* T-STRIDE-TRUTH */
                 lg1xx_pad256_stride(templ->format, templ->width0); /* T-STRIDE-TRUTH */
   /* SRD-ALIGN: 自有分配恒为线性（GTT 分配器只有线性布局）；显式声明
    * LINEAR 而非 unknown，否则 DDX PrepareCopy 拒绝（gsgpu_exa.c:425-431）。 */
   lg1xx_resource_set_layout(res, LG1XX_SURF_MODE_LINEAR);
   /* T-DECL-TRACE: BO 创建期一条带 handle 的观测行 —— 哪块 BO、什么几何、什么行距、
    * 什么声明值。默认关 ⇒ 零输出。 */
   if (lg1xx_decl_trace() && res->bo) { /* T-DECL-TRACE */
      fprintf(stderr, "[lg1xx-decl] create handle=%u %s %ux%u stride=%u " /* T-DECL-TRACE */
              "pitch_el=%u layout=%u meta=0x%llx bind=0x%x\n", /* T-DECL-TRACE */
              lg1xx_bo_handle(res->bo), util_format_name(templ->format), /* T-DECL-TRACE */
              templ->width0, templ->height0, res->stride, /* T-DECL-TRACE */
              (res->stride / 4u) & 0x3fffu, res->layout, /* T-DECL-TRACE */
              (unsigned long long)lg1xx_cb_metadata_value(), templ->bind); /* T-DECL-TRACE */
   } /* T-DECL-TRACE */

   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-res-create] %s %ux%u bind=0x%x size=%llu\n",
              util_format_name(templ->format), templ->width0, templ->height0,
              templ->bind, (unsigned long long)size);
   res->base = *templ;
   res->base.screen = pscreen;
   pipe_reference_init(&res->base.reference, 1);

   return &res->base;
}

static void
lg1xx_resource_destroy(struct pipe_screen *pscreen,
                       struct pipe_resource *resource)
{
   struct lg1xx_resource *res = lg1xx_resource(resource);

   FREE(res->detile); /* T-TILED-read */
   res->detile = NULL; /* T-TILED-read */
   lg1xx_bo_destroy(res->bo);
   FREE(res);
}

/* T-IMPORT-LAYOUT（`LG1XX_IMPORT_LAYOUT`，默认关；`LG1XX_IMPORT_TILING` 为**别名**，
 * 保留既有 A/B 臂）：是否在 PRIME/dma_buf 导入路径上判定 `res->layout`。修 WL-CAPS B1
 * （`lg1xx_resource_from_handle()` never sets `res->layout`）。⚠ 与 `LG1XX_STRIDE_TRUTH`
 * 那批 `os_get_option` 不同，本判定**把 "0" 当关**（三个门名任一非空非 "0" 才开）。
 * ⚠ live 窗必须同时关 `LG1XX_EXPORT_METADATA`：layout 变 LINEAR 会让
 * `lg1xx_resource_apply_export_metadata()` 的 `layout==LINEAR` 前置可满足，从而把
 * **导入面**也重新声明，混入本门的单变量对照。 */
static bool /* T-IMPORT-LAYOUT */
lg1xx_import_layout_enabled(void) /* T-IMPORT-LAYOUT */
{ /* T-IMPORT-LAYOUT */
   const char *a = os_get_option("LG1XX_IMPORT_LAYOUT"); /* T-IMPORT-LAYOUT */
   const char *b = os_get_option("LG1XX_IMPORT_TILING");  /* T-IMPORT-LAYOUT: legacy alias */
   return (a && a[0] && a[0] != '0') || (b && b[0] && b[0] != '0'); /* T-IMPORT-LAYOUT */
} /* T-IMPORT-LAYOUT */

static struct pipe_resource *
lg1xx_resource_from_handle(struct pipe_screen *pscreen,
                           const struct pipe_resource *templ,
                           struct winsys_handle *handle,
                           unsigned usage)
{
   struct lg1xx_screen *screen = lg1xx_screen(pscreen);
   struct lg1xx_resource *res = CALLOC_STRUCT(lg1xx_resource);
   struct lg1xx_bo *bo = NULL;

   if (!res)
      return NULL;

   switch (handle->type) {
   case WINSYS_HANDLE_TYPE_FD:
      bo = lg1xx_bo_import_fd(screen->ws, handle->handle);
      break;
   case WINSYS_HANDLE_TYPE_SHARED:
      bo = lg1xx_bo_from_handle(screen->ws, handle->handle);
      break;
   default:
      FREE(res);
      return NULL;
   }

   if (!bo) {
      FREE(res);
      return NULL;
   }

   res->bo = bo;

   /* C3b/P3: imported render surfaces (DRI3/PRIME FD import) must also carry a
    * GPU VA, or lg1xx_fill_cbuf/lg1xx_cb_target_bo fall back to the M0b preset
    * BO and the swap buffer is never really written. lg1xx_bo_import_fd
    * backfills bo->size from the kernel (GEM_OP GET_GEM_CREATE_INFO), so
    * lg1xx_bo_size() yields the authoritative allocation size. A size==0 (SHARED
    * flink wrap, or a failed query) or a map failure leaves va==0 (fallback). */
   res->va = lg1xx_resource_map_va(screen, bo, lg1xx_bo_size(bo),
                                   (templ->bind & PIPE_BIND_RENDER_TARGET) != 0,
                                   (templ->bind & PIPE_BIND_SAMPLER_VIEW) != 0,
                                   (templ->bind & PIPE_BIND_VERTEX_BUFFER) != 0); /* T-VBO-VA-SMALL */
   /* T-STRIDE-TRUTH: from_handle 的 handle->stride 是**输入**，不得丢弃；导入面的
    * T-STRIDE-TRUTH: 真实行距来自 X/GBM/importer，与 pad256 假设不同则 WARN 一次。 */
   res->stride = (handle->stride && handle->type == WINSYS_HANDLE_TYPE_FD) /* T-STRIDE-TRUTH */
                    ? handle->stride /* T-STRIDE-TRUTH */
                    : lg1xx_pad256_stride(templ->format, templ->width0); /* T-STRIDE-TRUTH */
   { /* T-STRIDE-TRUTH */
      uint32_t assumed = lg1xx_pad256_stride(templ->format, templ->width0); /* T-STRIDE-TRUTH */
      if (os_get_option("LG1XX_STRIDE_TRUTH") && /* T-STRIDE-TRUTH */
          handle->type == WINSYS_HANDLE_TYPE_FD && !handle->stride) { /* T-STRIDE-TRUTH */
         static bool warned_zero; /* T-STRIDE-TRUTH */
         if (!warned_zero) { /* T-STRIDE-TRUTH */
            warned_zero = true; /* T-STRIDE-TRUTH */
            fprintf(stderr, "[lg1xx-warn] imported FD stride=0 (未提供) -> " /* T-STRIDE-TRUTH */
                    "fallback align(W,256)=%u\n", assumed); /* T-STRIDE-TRUTH */
         } /* T-STRIDE-TRUTH */
      } /* T-STRIDE-TRUTH */
      if (os_get_option("LG1XX_STRIDE_TRUTH") && /* T-STRIDE-TRUTH */
          handle->stride && handle->stride != assumed) { /* T-STRIDE-TRUTH */
         static bool warned_stride; /* T-STRIDE-TRUTH */
         if (!warned_stride) { /* T-STRIDE-TRUTH */
            warned_stride = true; /* T-STRIDE-TRUTH */
            fprintf(stderr, "[lg1xx-warn] imported stride=%u != assumed pad256=%u " /* T-STRIDE-TRUTH */
                    "(真实行距已采纳)\n", handle->stride, assumed); /* T-STRIDE-TRUTH */
         } /* T-STRIDE-TRUTH */
      } /* T-STRIDE-TRUTH */
   } /* T-STRIDE-TRUTH */

   /* SRD-ALIGN / T-IMPORT-TILING: imported-BO layout truth comes from the
    * kernel GEM metadata.tiling_info low 2 bits.  The closed GL always issues
    * `GEM_METADATA op=2 (GET)` on the **import** path (qemu importer harness:
    * 36 GET / 0 SET over 9 samples; surface-readback/RESULT.md §1; kernel enum
    * LOONGGPU_GEM_METADATA_OP_{SET=1,GET=2}, loonggpu_drm.h:365-366).
    * Our driver has 0 call sites of lg1xx_bo_get_tiling() (winsys.c:678) and
    * lg1xx_resource_from_handle() (screen.c:591-663) never sets res->layout,
    * so an imported TILED4 BO is sampled with image-SRD tiled=0
    * (lg1xx_tex_srd_tiled, context.c:2163-2170).
    * DEFAULT OFF (bit-exact no-op unless LG1XX_IMPORT_TILING is set): the
    * import path is untouched by the captured failing 800x600 desktop run
    * (no PRIME_FD_TO_HANDLE in C_desktop_r1 / W_desktop_r1 / fa_C0), and the
    * end-to-end behaviour of tiled sampling/readback of a foreign BO is not
    * yet validated on hardware.  This arm updates ONLY the GL-internal
    * accounting (res->layout / res->tiled); it never writes metadata back to
    * the kernel (no cross-domain SET from an import). */
   if (lg1xx_import_layout_enabled()) { /* T-IMPORT-LAYOUT */
      uint64_t tiling = 0; /* T-IMPORT-LAYOUT */
      int got = lg1xx_bo_get_tiling(bo, &tiling); /* T-IMPORT-LAYOUT */
      /* 布局唯一来源 = 内核 GEM metadata 低 2 位（= DC 扫描读的同一字段）；GET 失败或
       * UNKNOWN ⇒ **LINEAR**（内核 dumb BO 物理线性 + tiling_flags=0；且我方现状
       * UNKNOWN 在采样侧已等价 tiled=0 ⇒ 零回归）。⛔ 绝不回写 metadata。 */
      uint32_t layout = (got == 0) /* T-IMPORT-LAYOUT */
                           ? ((uint32_t)tiling & LG1XX_SURF_MODE_MASK) /* T-IMPORT-LAYOUT */
                           : LG1XX_SURF_MODE_UNKNOWN; /* T-IMPORT-LAYOUT */

      if (layout == LG1XX_SURF_MODE_UNKNOWN) /* T-IMPORT-LAYOUT */
         layout = LG1XX_SURF_MODE_LINEAR;    /* T-IMPORT-LAYOUT */
      res->layout = layout;                  /* T-IMPORT-LAYOUT */
      res->tiled  = (layout == LG1XX_SURF_MODE_TILED4 || /* T-IMPORT-LAYOUT */
                     layout == LG1XX_SURF_MODE_TILED8);  /* T-IMPORT-LAYOUT */
      if (lg1xx_decl_trace()) /* T-IMPORT-LAYOUT */
         fprintf(stderr, "[lg1xx-decl] import handle=%u get=%d tiling_info=0x%llx " /* T-IMPORT-LAYOUT */
                 "-> layout=%u tiled=%u stride=%u\n", /* T-IMPORT-LAYOUT */
                 lg1xx_bo_handle(bo), got, (unsigned long long)tiling, /* T-IMPORT-LAYOUT */
                 res->layout, res->tiled ? 1u : 0u, res->stride); /* T-IMPORT-LAYOUT */
   } /* T-IMPORT-LAYOUT */

   res->base = *templ;
   res->base.screen = pscreen;
   pipe_reference_init(&res->base.reference, 1);

   return &res->base;
}

/* ==================================================================== */
/* PORT-META: 闭源 `gsgpu_buffer_set_metadata` 的逐位移植（P-META）      */
/*   闭源函数: FUN_ram_0029aa50 @ ELF 0x19aa50（Ghidra ram:0029aa50，  */
/*             size 504，0x19aa50..0x19ac48）；唯一调用者 =            */
/*             si_texture_get_handle @ ELF 0x185710（导出路径），经     */
/*             winsys+0xe0 派发（地址由 0x19c340 `pcaddi $t6,-1596`    */
/*             物化、0x19c36c 存入 +0xe0；全 binary 唯一派发点 0x1857bc）。*/
/*   权威: refs/closed/re-t3/gsgpu.dis 行 0x19aa50..0x19ac48            */
/*   离线复算: runs/scratch/re-tiling-writer/encode_md.py               */
/*   门: LG1XX_EXPORT_TILING（默认关；LG1XX_EXPORT_METADATA 为别名）    */
/* ==================================================================== */

/* 闭源源结构：struct radeon_bo_metadata（mesa-18.3.6
 * src/gallium/drivers/radeon/radeon_winsys.h:232-262，sizeof == 300）。
 * 实证：闭源 si_texture_get_handle 以 `li.w $a2,300` + memset 清零
 * （ELF 0x185788/0x185790），导出面只写 +0x00 = 1（0x1857a4/0x1857a8），
 * 其余字段（含 +0x24 scanout、+0x28 size_metadata、+0x2c metadata[64]）全 0。 */
struct lg1xx_closed_bo_metadata {
   int32_t  microtile;      /* +0x00  param_2[0]  RADEON_LAYOUT_* */
   int32_t  macrotile;      /* +0x04  param_2[1] */
   uint32_t pipe_config;    /* +0x08  param_2[2] */
   uint32_t bankw;          /* +0x0c  param_2[3] */
   uint32_t bankh;          /* +0x10  param_2[4] */
   uint32_t tile_split;     /* +0x14  param_2[5] */
   uint32_t mtilea;         /* +0x18  param_2[6] */
   uint32_t num_banks;      /* +0x1c  param_2[7] */
   uint32_t stride;         /* +0x20  param_2[8]（闭源编码器不读） */
   uint8_t  scanout;        /* +0x24  param_2[9] 低字节（`ld.bu`） */
   uint8_t  _pad[3];
   uint32_t size_metadata;  /* +0x28  param_2[10] */
   uint32_t metadata[64];   /* +0x2c  param_2[11..0x4a] */
};

/* 闭源目标结构：libdrm `struct gsgpu_bo_metadata`
 * （refs/libdrm-gsgpu/gsgpu/gsgpu.h:182-197，sizeof == 280）。
 * 实证：闭源以 `li.w $a2,280` memset（0x19aa74/0x19aa88）；tiling_info 写
 * +0x08（0x19aba4 `st.d`）、size_metadata 写 +0x10（0x19aba0 `st.w`）、
 * umd_metadata 256 B 写 +0x14（0x19aba8..0x19abd0 向量拷贝）；flags(+0x00)
 * 由 memset 恒 0（闭源从不写）。 */
struct lg1xx_closed_bo_metadata_out {
   uint64_t flags;              /* +0x00 */
   uint64_t tiling_info;        /* +0x08 */
   uint32_t size_metadata;      /* +0x10 */
   uint32_t umd_metadata[64];   /* +0x14 */
};

/* 0x19aab0..0x19aae4：`(0x1f - clz(v|1)) & 3`（bankw/bankh/mtilea 共用）。
 * 掩码由移位给出：bankw<<15 & 0x18000、bankh<<17 & 0x60000、
 * mtilea<<19 & 0x180000。 */
static inline uint32_t
lg1xx_closed_log2_bits(uint32_t v)
{
   return (0x1fu - (uint32_t)__builtin_clz(v | 1u)) & 3u;
}

/* 0x19ab34..0x19ab6c：`(0x1e - clz(v|1)) & 3`（NUM_BANKS，掩码 0x600000）。
 * v == 0 ⇒ (0x1e-31) 无符号回绕 & 3 == 3 —— 闭源下溢行为，非硬件值；
 * 真机 0x601002 的高位 0x600000 即由此而来。 */
static inline uint32_t
lg1xx_closed_num_banks_bits(uint32_t v)
{
   return (0x1eu - (uint32_t)__builtin_clz(v | 1u)) & 3u;
}

/* PORT-META: 逐位移植 0x19aa50..0x19ac00 的编码器 + 目标结构构造。
 * 与 mesa-18.3.6 `amdgpu_buffer_set_metadata`（amdgpu_bo.c:1136-1167）同构；
 * 唯一已证差异：闭源省掉了 else 分支的 ARRAY_MODE=1 (LINEAR_ALIGNED)
 * （0x19aa9c-0x19aaac：macrotile!=1 且 microtile!=1 ⇒ 0）。 */
static void
lg1xx_closed_encode_metadata(const struct lg1xx_closed_bo_metadata *md,
                             struct lg1xx_closed_bo_metadata_out *out)
{
   uint32_t tiling;

   /* 0x19aa74/0x19aa88: memset(&out, 0, 0x118) —— flags 恒 0。 */
   memset(out, 0, sizeof(*out));
   out->size_metadata = md->size_metadata;          /* 0x19ab80 / 0x19aba0 */
   memcpy(out->umd_metadata, md->metadata,
          sizeof(out->umd_metadata));               /* 0x19ab94..0x19abd0 */

   /* 0x19aa98 `li.w $t4,4`；0x19aa9c `beq md[1],1` ⇒ 保 4；
    * 0x19aaa0-0x19aaac ⇒ `((md[0]-1) <u 1) << 1` ⇒ 2 或 0。 */
   if (md->macrotile == 1)
      tiling = 4;                                   /* ARRAY_MODE 2D_TILED_THIN1 */
   else if (md->microtile == 1)
      tiling = 2;                                   /* ARRAY_MODE 1D_TILED_THIN1 */
   else
      tiling = 0;                                   /* 闭源省略 LINEAR_ALIGNED=1 */

   /* 0x19aab8/0x19aad0/0x19aadc/0x19aaf0: (md[2] & 0x1f) << 4（& 0x1f0）。 */
   tiling |= (md->pipe_config & 0x1fu) << 4;

   tiling |= lg1xx_closed_log2_bits(md->bankw) << 15;    /* 0x19aab0..0x19aaf8 */
   tiling |= lg1xx_closed_log2_bits(md->bankh) << 17;    /* 0x19aab4..0x19aafc */

   /* 0x19aae8 `ldptr.w md[5]`；0x19ab08 `beqz $t6,$t0,40` ⇒ md[5] == 0 时
    * **整个 switch 被跳过**（不 OR，注意 `default` 只覆盖非 0 且未列出的取值）；
    * 0x19ab0c..0x19ac84 为其余取值，OR 值 = 各 `ori`。 */
   switch (md->tile_split) {
   case 0:      break;                   /* 0x19ab08 `beqz` -> 0x19ab30 */
   case 0x40:   break;                   /* 0x19ab28/0x19ab2c 不 OR */
   case 0x80:   tiling |= 0x200;  break; /* 0x19ac40 `ori $t1,$t1,0x200` */
   case 0x100:  tiling |= 0x400;  break; /* 0x19aca0 `ori $t1,$t1,0x400` */
   case 0x200:  tiling |= 0x600;  break; /* 0x19ac20 `ori $t1,$t1,0x600` */
   case 0x800:  tiling |= 0xa00;  break; /* 0x19acc0 `ori $t1,$t1,0xa00` */
   case 0x1000: tiling |= 0xc00;  break; /* 0x19ac90 `ori $t1,$t1,0xc00` */
   default:     tiling |= 0x800;  break; /* 0x19ac60 `ori $t1,$t1,0x800`
                                          * （含 0x400/1024 与一切未列值） */
   }

   tiling |= lg1xx_closed_log2_bits(md->mtilea) << 19;   /* 0x19ab30..0x19ab68 */
   tiling |= lg1xx_closed_num_banks_bits(md->num_banks) << 21; /* 0x19ab34..0x19ab6c */

   /* 0x19ab70 `ld.bu $t8,$s0,36`；0x19ab7c `lu12i.w $a0,1`；
    * 0x19ab88/0x19ab8c maskeqz/masknez 选择；0x19ab90 `or`；
    * 0x19aba4 `st.d $t0,$sp,8` ⇒ out->tiling_info。
    * 语义与 mesa-18.3.6 amdgpu_bo.c:1157-1160 一致，且与真机捕获一致：
    * scanout != 0 ⇒ MICRO_TILE_MODE = 0；scanout == 0 ⇒ MICRO_TILE_MODE = 1
    * (| 0x1000)。真机 0x601002 即 scanout == 0 档（闭源导出面 md 全 0）。 */
   out->tiling_info = tiling;
   if (!md->scanout)
      out->tiling_info |= 0x1000u;

   /* 0x19abd4/0x19abdc: loonggpu_bo_set_metadata(*(param_1+0x78), &out)。
    * 我方由 lg1xx_resource_apply_export_metadata() 用
    * lg1xx_bo_set_metadata_full() 送达（ioctl 字节流等价，见 winsys）。 */
}

/* ------------------------------------------------------------------ */
/* EXPMETA: 导出面 tiling 声明（对齐闭源角色分工；默认关）            */
/* ------------------------------------------------------------------ */
/* 闭源 `gsgpu_buffer_set_metadata`（ELF 0x19aa50；全 binary 唯一 SET 发出点
 * 0x19abdc）只在 `si_texture_get_handle`（ELF 0x185710，经 winsys+0xe0
 * 派发）即 **PRIME/KMS 导出面**被调用；内部 BO 从不 SET
 * （dispatch.md GOV-0024；导入面是 GET，另一条函数 0x19a888）。
 * 该路径构造的 md（struct radeon_bo_metadata，300 B）除
 * `u.legacy.microtile = 1`（条件 `si_texture+0xa8 & 0x20 == 0`）外全 0，
 * 编码器（0x19aa50..0x19ac00）对它给出：
 *   ARRAY_MODE  = macrotile==1 ? 4 : (microtile==1 ? 2 : 0)      -> 2 / 0
 *   PIPE_CONFIG = BANK_WIDTH = BANK_HEIGHT = TILE_SPLIT = 0
 *   MACRO_TILE_ASPECT = 0
 *   NUM_BANKS   = ((30 - clz(num_banks|1)) & 3) = (30-31)&3 = 3  -> 0x600000
 *   MICRO_TILE_MODE = scanout ? 0 : 1                            -> 0x1000
 * => TILED4 面 = 0x601002（与真机捕获逐字一致）；线性面 = 0x601000。
 * ⚠ 本臂**不是** D-B 的修复：D-B 的洞是我方 BO 内部被写成的 0
 * （WRITTEN-ZERO，dispatch.md GOV-0025），读侧/声明侧改不动 BO 内容。
 * 它只对齐"闭源在导出面声明、我方不声明"这一分叉，且**默认关**。 */
#define LG1XX_EXPORT_TILING_TILED4 0x601002ull
#define LG1XX_EXPORT_TILING_LINEAR 0x601000ull

/* P-META 门名解析：LG1XX_EXPORT_TILING（P-META）优先；已落地的 F18 门名
 * LG1XX_EXPORT_METADATA 保留为别名（实验脚本兼容）。取值语义两者相同：
 *   未设 / "0"                -> 关
 *   "1"/"on"/"true"/"closed"  -> 闭源编码器结果
 *   十六进制                  -> 直接作为 tiling_info（例如 0x1 = LINEAR） */
static const char *
lg1xx_export_tiling_option(void)
{
   const char *ev = os_get_option("LG1XX_EXPORT_TILING");

   if (ev && ev[0])
      return ev;
   ev = os_get_option("LG1XX_EXPORT_METADATA");
   if (ev && ev[0])
      return ev;
   /* T-EXPORT-MODIFIER: 新门要求"modifier 与写侧 tiling_info 一致"（值 1/3）而旧
    * EXPMETA 未开时，回落闭源编码器口径（= TILED4 面 0x601002）。这样
    * `lg1xx_export_metadata_enabled()` 与 `lg1xx_export_metadata_build()` 仍共用
    * **同一个**取值函数（后者会对返回值做 strcmp ⇒ 绝不能返回 NULL 而 enabled 为真）。 */
   ev = os_get_option("LG1XX_EXPORT_MODIFIER"); /* T-EXPORT-MODIFIER */
   if (ev && (strcmp(ev, "1") == 0 || strcmp(ev, "3") == 0)) /* T-EXPORT-MODIFIER */
      return "1"; /* T-EXPORT-MODIFIER */
   return NULL;
}

/* T-EXPORT-MODIFIER（`LG1XX_EXPORT_MODIFIER`，默认未设 = 与现役件 `21748915…`
 * 逐字节相同）：导出/协商面 modifier 的**诚实声明**。
 *
 * 只读结论（依据见 CHANGE-FORM-export-modifier.md §2）：
 *   · 内核**没有** 表达本平台 TILED4 的 DRM modifier —— UAPI 只有 GEM `tiling_info`
 *     （`refs/aosc-kernel/include/loonggpu_drm.h:338-351` + `:378`），DC 读的是 BO 的
 *     `LOONGGPU_TILING_GET(tiling_flags, ARRAY_MODE)`（`loonggpu_dc_crtc.c:777`、
 *     `loonggpu_dc_drv.c:1481/1728`），且 KMS 明确 `fb_modifiers_not_supported = true`
 *     （`loonggpu_dc_plane.c:143`）；`drm_fourcc.h` 无 Loongson vendor id。
 *   · 因此门开时唯一诚实值是 `DRM_FORMAT_MOD_INVALID`（"未知/无法表达"），并**同时**
 *     用 GEM `tiling_info` 声明写侧真实布局（复用既有 EXPMETA，见上）。
 * 取值：
 *   未设 / "0"   -> 关（LINEAR，逐字节同现役件）
 *   "1"          -> INVALID + 强制 tiling_info 声明（方案 B：两处一致）
 *   "2"          -> 只改 modifier（不动 tiling_info；隔离 modifier 本身的影响）
 *   "3"          -> 只声明 tiling_info（modifier 保持 LINEAR；隔离 DC/metadata 侧）
 *   "vendor"     -> 私有**毒值** `fourcc_mod_code(0xff, 0)`（A/B 负控：合规消费者应
 *                   **拒绝**该缓冲 ⇒ 若画面照旧 4×，说明消费者压根不读 modifier） */
static uint64_t /* T-EXPORT-MODIFIER */
lg1xx_export_modifier(void) /* T-EXPORT-MODIFIER */
{ /* T-EXPORT-MODIFIER */
   const char *ev = os_get_option("LG1XX_EXPORT_MODIFIER"); /* T-EXPORT-MODIFIER */

   if (!ev || !ev[0] || ev[0] == '0') /* T-EXPORT-MODIFIER */
      return DRM_FORMAT_MOD_LINEAR; /* T-EXPORT-MODIFIER */
   if (strcmp(ev, "vendor") == 0) /* T-EXPORT-MODIFIER */
      return 0xff00000000000000ull; /* T-EXPORT-MODIFIER: fourcc_mod_code(0xff,0) */
   if (strcmp(ev, "3") == 0) /* T-EXPORT-MODIFIER */
      return DRM_FORMAT_MOD_LINEAR; /* T-EXPORT-MODIFIER */
   return DRM_FORMAT_MOD_INVALID; /* T-EXPORT-MODIFIER: "1"/"2" = 未知 modifier */
} /* T-EXPORT-MODIFIER */

/* 导出面声明臂是否开（两个门名任一非空且非 "0"）。 */
bool
lg1xx_export_metadata_enabled(void)
{
   const char *ev = lg1xx_export_tiling_option();

   return ev && ev[0] && ev[0] != '0';
}

/* P-META: 构造闭源等价目标结构。源 md 固定为「全 0 + microtile」（闭源导出面
 * 的唯一构造）：闭源条件 `si_texture+0xa8 & 0x20 == 0 ⇒ microtile = 1`
 * （0x185794..0x1857a8）；我方以唯一物理布局真值 res->layout 对齐
 * （lg1xx_screen.h:57-60；LINEAR ⇒ 0，其余 ⇒ 1 —— 与 F18 逐字节相同）。 */
static void
lg1xx_export_metadata_build(const struct lg1xx_resource *res,
                            struct lg1xx_closed_bo_metadata_out *out)
{
   struct lg1xx_closed_bo_metadata md;
   const char *ev = lg1xx_export_tiling_option();

   memset(&md, 0, sizeof(md));
   if ((res->layout & LG1XX_SURF_MODE_MASK) != LG1XX_SURF_MODE_LINEAR)
      md.microtile = 1;

   lg1xx_closed_encode_metadata(&md, out);
   if (!(strcmp(ev, "1") == 0 || strcmp(ev, "on") == 0 ||
         strcmp(ev, "true") == 0 || strcmp(ev, "closed") == 0))
      out->tiling_info = strtoull(ev, NULL, 0);   /* 显式十六进制覆盖 */
}

/* 导出面资源 → 闭源等价 tiling_info（0 = 不声明）。
 * P-META：改为调用逐位移植的 lg1xx_closed_encode_metadata()；对导出面
 * 的固定 md（全 0 + microtile）其返回值与 F18 的
 * LG1XX_EXPORT_TILING_TILED4/LINEAR 常量逐位相同（0x601002 / 0x601000）。 */
uint64_t
lg1xx_export_metadata_for(const struct lg1xx_resource *res)
{
   struct lg1xx_closed_bo_metadata_out out;

   if (!lg1xx_export_metadata_enabled())
      return 0;
   lg1xx_export_metadata_build(res, &out);
   return out.tiling_info;
}

/* 导出路径声明。闭源门 = resource->target != PIPE_BUFFER；同 (bo, 值)
 * 幂等；互斥：旧声明臂 LG1XX_CB_METADATA / LG1XX_PRESENT_LINEAR_CB 已拥有
 * 声明权时不双写。 */
static void
lg1xx_resource_apply_export_metadata(struct lg1xx_resource *res)
{
   struct lg1xx_closed_bo_metadata_out out;

   if (!lg1xx_export_metadata_enabled() || !res || !res->bo)
      return;
   if (res->base.target == PIPE_BUFFER)
      return;
   if (lg1xx_cb_metadata_value() != 0 ||
       os_get_option("LG1XX_PRESENT_LINEAR_CB")) {
      static bool warned;
      if (!warned) {
         warned = true;
         fprintf(stderr, "[lg1xx-warn] EXPORT_TILING/EXPORT_METADATA skipped: "
                 "legacy CB_METADATA/PRESENT_LINEAR_CB arm owns the declaration\n");
      }
      return;
   }

   lg1xx_export_metadata_build(res, &out);
   if (!out.tiling_info || res->declared_tiling == out.tiling_info)
      return;
   res->declared_tiling = out.tiling_info;
   /* P-META: 走完整 setter —— 携带 flags/size_metadata/umd_metadata。
    * 导出面三者恒 0（闭源同款），故 ioctl 字节流与 F18 的
    * lg1xx_bo_set_metadata() 逐字节相同（见 winsys 注释）。 */
   int rc = lg1xx_bo_set_metadata_full(res->bo, out.flags, out.tiling_info, /* T-DECL-TRACE */
                                       out.size_metadata, out.umd_metadata); /* T-DECL-TRACE */
   if (debug_get_bool_option("LG1XX_TRACE", false))
      fprintf(stderr, "[dbg-metadata] export handle=%u tiling=0x%llx layout=%u\n",
              lg1xx_bo_handle(res->bo), (unsigned long long)out.tiling_info,
              res->layout);
   if (lg1xx_decl_trace()) /* T-DECL-TRACE */
      fprintf(stderr, "[lg1xx-decl] EXPORT handle=%u tiling_info=0x%llx rc=%d " /* T-DECL-TRACE */
              "flags=0x%llx size_meta=%u layout=%u stride=%u\n", /* T-DECL-TRACE */
              lg1xx_bo_handle(res->bo), (unsigned long long)out.tiling_info, rc, /* T-DECL-TRACE */
              (unsigned long long)out.flags, out.size_metadata, res->layout, /* T-DECL-TRACE */
              res->stride); /* T-DECL-TRACE */
}

static bool
lg1xx_resource_get_handle(struct pipe_screen *pscreen,
                          struct pipe_context *ctx,
                          struct pipe_resource *resource,
                          struct winsys_handle *handle,
                          unsigned usage)
{
   struct lg1xx_resource *res = lg1xx_resource(resource);
   int fd;

   (void)ctx;
   (void)usage;

   /* EXPMETA (default OFF): 闭源在 PRIME/KMS 导出面声明 tiling（GOV-0024）。 */
   lg1xx_resource_apply_export_metadata(res);

   switch (handle->type) {
   case WINSYS_HANDLE_TYPE_FD:
      /* D3: prime export — return a dmabuf fd wrapping res->bo. */
      fd = lg1xx_bo_export_fd(res->bo);
      if (debug_get_bool_option("LG1XX_TRACE", false))
         fprintf(stderr, "[dbg-get-handle] FD type, fd=%d fmt=%s %ux%u\n",
                 fd, util_format_name(resource->format),
                 resource->width0, resource->height0);
      if (fd < 0)
         return false;
      handle->handle = (unsigned)fd;
      handle->stride = (os_get_option("LG1XX_STRIDE_TRUTH") || /* T-PITCH-POW2 */
                        !(getenv("LG1XX_PITCH_UNIFY") && /* T-PITCH-POW2 */
                          getenv("LG1XX_PITCH_UNIFY")[0] == '0')) /* T-PITCH-POW2 */
                         ? res->stride /* T-STRIDE-TRUTH */
                         : lg1xx_pad256_stride(resource->format, resource->width0); /* T-STRIDE-TRUTH */
      handle->modifier = lg1xx_export_modifier(); /* T-EXPORT-MODIFIER（默认关 = LINEAR） */
      /* G1 (M3 收尾): export the authoritative allocation size so the
       * importer (e.g. glamor / kwin via resource_from_handle) can size the
       * buffer without re-querying; matches amdgpu si_texture_get_handle
       * (whandle->size = tex->buffer.bo_size). */
      handle->size = lg1xx_bo_size(res->bo);
      return true;

   case WINSYS_HANDLE_TYPE_SHARED:
      /* DRI2 flink name: requires DRM_IOCTL_GEM_FLINK, which the loonggpu
       * ioctl table does not register. Unsupported (documented, see D3). */
      return false;

   case WINSYS_HANDLE_TYPE_KMS:
      /* G1 (M3): scanout-direct export. KMS handle == the BO's GEM handle
       * (same renderD128 fpriv, no PRIME round-trip); layout is LINEAR (GTT). */
      return lg1xx_resource_get_handle_kms(handle, res->bo, /* T-STRIDE-TRUTH */
                                           (os_get_option("LG1XX_STRIDE_TRUTH") ? res->stride /* T-STRIDE-TRUTH */
                                            : lg1xx_pad256_stride(resource->format, resource->width0)), /* T-STRIDE-TRUTH */
                                           lg1xx_export_modifier()); /* T-EXPORT-MODIFIER */

   default:
      return false;
   }
}

static bool
lg1xx_resource_get_param(struct pipe_screen *pscreen,
                         struct pipe_context *ctx,
                         struct pipe_resource *resource,
                         unsigned plane, unsigned layer, unsigned level,
                         enum pipe_resource_param param,
                         unsigned handle_usage, uint64_t *value)
{
   switch (param) {
   case PIPE_RESOURCE_PARAM_STRIDE:
      *value = os_get_option("LG1XX_STRIDE_TRUTH") /* T-STRIDE-TRUTH */
                  ? lg1xx_resource(resource)->stride /* T-STRIDE-TRUTH */
                  : lg1xx_pad256_stride(resource->format, resource->width0); /* T-STRIDE-TRUTH */
      return true;
   case PIPE_RESOURCE_PARAM_OFFSET:
      *value = 0;
      return true;
   case PIPE_RESOURCE_PARAM_NPLANES:
      *value = 1;
      return true;
   case PIPE_RESOURCE_PARAM_MODIFIER:
      /* GTT memory is strictly linear; no tiled layout is implemented yet.
       * Reporting LINEAR (rather than failing) lets the DRI3/GBM frontends
       * negotiate a real modifier instead of DRM_FORMAT_MOD_INVALID. */
      *value = DRM_FORMAT_MOD_LINEAR;
      return true;
   default:
      return false;
   }
}

/* ------------------------------------------------------------------ */
/* dmabuf modifier negotiation (P3 / M3 presentation prerequisite)     */
/* ------------------------------------------------------------------ */

/* The GTT allocator has a single linear layout.  Report exactly one modifier
 * so DRI3/GBM modifier negotiation has something to select; the closed
 * driver's TILED4 (0x601002) is left to M3 experiments. */
static void
lg1xx_query_dmabuf_modifiers(struct pipe_screen *pscreen,
                             enum pipe_format format, int max,
                             uint64_t *modifiers,
                             unsigned int *external_only, int *count)
{
   if (max == 0) {
      *count = 1;
      return;
   }

   if (!lg1xx_is_format_supported(pscreen, format, PIPE_TEXTURE_2D, 0, 0,
                                  PIPE_BIND_RENDER_TARGET | PIPE_BIND_SCANOUT)) {
      *count = 0;
      return;
   }

   if (max >= 1) {
      modifiers[0] = lg1xx_export_modifier(); /* T-EXPORT-MODIFIER */
      if (external_only)
         external_only[0] = false;
   }
   *count = 1;
}

static bool
lg1xx_is_dmabuf_modifier_supported(struct pipe_screen *pscreen,
                                   uint64_t modifier, enum pipe_format format,
                                   bool *external_only)
{
   if (modifier == DRM_FORMAT_MOD_LINEAR ||
       modifier == DRM_FORMAT_MOD_INVALID ||
       modifier == lg1xx_export_modifier()) { /* T-EXPORT-MODIFIER */
      if (external_only)
         *external_only = false;
      return true;
   }
   return false;
}

/* Thin forward: only LINEAR (and the INVALID "no modifier" sentinel) are
 * understood by the linear GTT allocator.  Reject any tiled modifier so the
 * caller falls back rather than silently assuming a tiled layout. */
static struct pipe_resource *
lg1xx_resource_create_with_modifiers(struct pipe_screen *pscreen,
                                     const struct pipe_resource *templ,
                                     const uint64_t *modifiers, int count)
{
   if (count > 0) {
      bool linear = false;
      int i;

      for (i = 0; i < count; i++) {
         if (modifiers[i] == DRM_FORMAT_MOD_LINEAR ||
             modifiers[i] == DRM_FORMAT_MOD_INVALID)
            linear = true;
      }
      if (!linear)
         return NULL;
   }

   return lg1xx_resource_create(pscreen, templ);
}

/* ------------------------------------------------------------------ */
/* fences                                                             */
/* ------------------------------------------------------------------ */

static void
lg1xx_pipe_fence_reference(struct pipe_screen *pscreen,
                           struct pipe_fence_handle **ptr,
                           struct pipe_fence_handle *fence)
{
   lg1xx_fence_reference((struct lg1xx_fence **)ptr, (struct lg1xx_fence *)fence);
}

static bool
lg1xx_pipe_fence_finish(struct pipe_screen *pscreen,
                        struct pipe_context *ctx,
                        struct pipe_fence_handle *fence,
                        uint64_t timeout)
{
   if (!fence)
      return true;

   /* pipe_screen::fence_finish takes a RELATIVE timeout in ns (or
    * OS_TIMEOUT_INFINITE); lg1xx_fence_wait wants an ABSOLUTE CLOCK_MONOTONIC
    * deadline (UINT64_MAX = infinite). Convert once here so a finite timeout
    * is not misread as a tiny absolute timestamp (which would make WAIT_CS
    * return "still busy" immediately) and OS_TIMEOUT_INFINITE is not collapsed
    * into fence_wait's 0 = "default 3s" branch. A seq==0 fence (never
    * submitted) is already signalled inside lg1xx_fence_wait. */
   return lg1xx_fence_wait((struct lg1xx_fence *)fence,
                           (uint64_t)os_time_get_absolute_timeout(timeout));
}

/* D3: pipe_screen::fence_get_fd — export a fence as a native sync_file fd.
 * Called by the st/dri frontends after flush(PIPE_FLUSH_FENCE_FD) to hand the
 * fd to a compositor (EGL_KHR_native_fence_fd / shared-buffer presentation).
 * A NULL fence (or a seq==0 "never submitted" fence) is already signalled and
 * exported as a real signalled sync_file (lg1xx_winsys_export_signalled_sync_file,
 * mirroring the closed pipe_screen::fence_get_fd / FUN_ram_00282998). */
static int
lg1xx_pipe_fence_get_fd(struct pipe_screen *pscreen,
                        struct pipe_fence_handle *fence)
{
   struct lg1xx_screen *screen = lg1xx_screen(pscreen);

   if (!fence)
      return lg1xx_winsys_export_signalled_sync_file(screen->ws);

   return lg1xx_fence_export_sync_file((struct lg1xx_fence *)fence);
}

/* ------------------------------------------------------------------ */
/* screen creation                                                    */
/* ------------------------------------------------------------------ */

struct pipe_screen *
lg1xx_screen_create(struct lg1xx_winsys *ws)
{
   struct lg1xx_screen *screen = CALLOC_STRUCT(lg1xx_screen);
   struct pipe_screen *pscreen;

   if (!screen)
      return NULL;

   pscreen = &screen->base;
   screen->ws = ws;
   screen->info = lg1xx_winsys_get_device_info(ws);

   pscreen->destroy = lg1xx_screen_destroy;
   pscreen->get_screen_fd = lg1xx_screen_get_fd;
   pscreen->get_name = lg1xx_screen_get_name;
   pscreen->get_vendor = lg1xx_screen_get_vendor;
   pscreen->get_device_vendor = lg1xx_screen_get_device_vendor;

   pscreen->context_create = lg1xx_context_create;
   pscreen->is_format_supported = lg1xx_is_format_supported;

   pscreen->resource_create = lg1xx_resource_create;
   pscreen->resource_create_with_modifiers = lg1xx_resource_create_with_modifiers;
   pscreen->resource_destroy = lg1xx_resource_destroy;
   pscreen->resource_from_handle = lg1xx_resource_from_handle;
   pscreen->resource_get_handle = lg1xx_resource_get_handle;
   pscreen->resource_get_param = lg1xx_resource_get_param;
   pscreen->query_dmabuf_modifiers = lg1xx_query_dmabuf_modifiers;
   pscreen->is_dmabuf_modifier_supported = lg1xx_is_dmabuf_modifier_supported;

   pscreen->fence_reference = lg1xx_pipe_fence_reference;
   pscreen->fence_finish = lg1xx_pipe_fence_finish;
   pscreen->fence_get_fd = lg1xx_pipe_fence_get_fd;

   pscreen->get_timestamp = u_default_get_timestamp;

   lg1xx_init_shader_caps(screen);
   lg1xx_init_screen_caps(screen);

   /* Minimal zeroed NIR compiler options per stage: keeps st/mesa's
    * gl_nir_link_glsl / nir_inline_functions from dereferencing NULL options
    * (the M0b shader path ignores NIR and uses fixed embedded shaders). */
   {
      static const struct nir_shader_compiler_options lg1xx_nir_options = {0};
      unsigned i;
      for (i = 0; i < MESA_SHADER_MESH_STAGES; i++)
         pscreen->nir_options[i] = &lg1xx_nir_options;
   }

   return pscreen;
}
