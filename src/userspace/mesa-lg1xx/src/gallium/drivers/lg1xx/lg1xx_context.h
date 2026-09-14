/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * A1 (context state-record layer): the per-context recorded pipe state plus
 * the dirty mask. All set_* / bind_* callbacks only *record* the state and
 * set the corresponding dirty bit here — the translation from these states to
 * the 128-slot DRAW block lives in lg1xx_state.c (A3), and draw_vbo (A2) only
 * reads these fields. This keeps the "state -> slot" mapping single-sourced
 * (architecture agreement #3).
 */

#ifndef LG1XX_CONTEXT_H
#define LG1XX_CONTEXT_H

#include <stdint.h>
#include <stdbool.h>
#include <string.h>
#include <stdlib.h>

#include "pipe/p_context.h"
#include "pipe/p_state.h"
#include "util/u_inlines.h"   /* pipe_resource_reference() for refcounted copies */

/* Opaque driver-internal types. The full definitions live in lg1xx_shader.h,
 * lg1xx_arena.h and lg1xx_winsys.h (the latter keeps lg1xx_bo/lg1xx_ctx opaque
 * anyway); lg1xx_context.c includes those headers after this one. */
struct lg1xx_shader;
struct lg1xx_arena;
struct lg1xx_bo;
struct lg1xx_ctx;
struct lg1xx_sampler_state;

/* ------------------------------------------------------------------ */
/* M2 multi-context fixed-VA layout (single source of truth).         */
/*                                                                     */
/* The 0x1050xxxx fixed-VA family used to be global hardcoded          */
/* constants; glmark2-es2 (X11) creates several render contexts, so the*/
/* second context's GEM_VA MAP overlapped the first and the kernel     */
/* rejected it with Invalid argument. Each pipe_context now owns a     */
/* unique va_base (global monotonic counter x LG1XX_VA_CONTEXT_STRIDE),*/
/* and every fixed VA = va_base + offset. The offset = original        */
/* absolute VA - LG1XX_FIXED_VA_BASE, so context #0 is byte-identical  */
/* to the pre-fix layout. tools/isa/m2ctx reuses these macros to       */
/* simulate multi-context creation and assert the kernel MAP never     */
/* overlaps.                                                           */
/* ------------------------------------------------------------------ */
#define LG1XX_FIXED_VA_BASE      0x105000000ull  /* context #0 base */
#define LG1XX_VA_CONTEXT_STRIDE  0x1000000ull    /* 16 MB per context */

#define LG1XX_VS_PROG_VA_OFF       0x0000000ull  /* VS (IB slot70/71) */
#define LG1XX_FS_PROG_VA_OFF       0x0004000ull  /* FS (IB slot94/95) */
#define LG1XX_VBO_VA_OFF           0x0008000ull  /* §42 VBO vertex data */
#define LG1XX_VBO_SIZE             16384u        /* VBO BO byte size */
#define LG1XX_STAGING_VA_OFF       0x000c000ull  /* §65 XDMA src staging */
#define LG1XX_CB_SURFACE_VA_OFF    0x0010000ull  /* §20 CB render surface, 256KB */
#define LG1XX_DRAW1_VS_VA_OFF      0x0050000ull  /* §66 DRAW#1 VS BO */
#define LG1XX_DRAW1_FS_VA_OFF      0x0054000ull  /* §66 DRAW#1 FS BO */
#define LG1XX_DRAW1_VS_TEX_VA_OFF  0x0058000ull  /* DRAW#1 inline textured VS */
#define LG1XX_DRAW1_FS_TEX_VA_OFF  0x005c000ull  /* DRAW#1 inline textured FS */
#define LG1XX_WARMUP_CB_VA_OFF     0x0060000ull  /* warmup discard CB, 256KB */
#define LG1XX_DRAW2_VS_TEX_VA_OFF  0x00a0000ull  /* DRAW#2 textured VS */
#define LG1XX_DRAW2_FS_TEX_VA_OFF  0x00a4000ull  /* DRAW#2 textured FS */

/* context index n -> fixed-VA window base (0-based; #0 == pre-fix layout). */
static inline uint64_t
lg1xx_context_va_base(uint64_t index)
{
   return LG1XX_FIXED_VA_BASE + index * LG1XX_VA_CONTEXT_STRIDE;
}

/* ------------------------------------------------------------------ */
/* Dirty-state mask (A1). One bit per recorded pipe state; draw_vbo   */
/* (A2) checks ->dirty and (re)emits only what changed.               */
/* ------------------------------------------------------------------ */
enum lg1xx_dirty {
   LG1XX_DIRTY_BLEND            = 1u << 0,
   LG1XX_DIRTY_DSA              = 1u << 1,  /* depth/stencil/alpha */
   LG1XX_DIRTY_RASTERIZER       = 1u << 2,
   LG1XX_DIRTY_VERTEX_ELEMENTS  = 1u << 3,
   LG1XX_DIRTY_BLEND_COLOR      = 1u << 4,
   LG1XX_DIRTY_STENCIL_REF      = 1u << 5,
   LG1XX_DIRTY_SAMPLE_MASK      = 1u << 6,
   LG1XX_DIRTY_VIEWPORT         = 1u << 7,
   LG1XX_DIRTY_FRAMEBUFFER      = 1u << 8,
   LG1XX_DIRTY_SCISSOR          = 1u << 9,
   LG1XX_DIRTY_CONSTBUF         = 1u << 10,
   LG1XX_DIRTY_VERTEX_BUFFERS   = 1u << 11,
   LG1XX_DIRTY_VS               = 1u << 12,
   LG1XX_DIRTY_FS               = 1u << 13,
   LG1XX_DIRTY_CLIP             = 1u << 14,
   LG1XX_DIRTY_POLY_STIPPLE     = 1u << 15,
   LG1XX_DIRTY_MIN_SAMPLES      = 1u << 16,
   LG1XX_DIRTY_PATCH_VERTICES   = 1u << 17,
   LG1XX_DIRTY_WINDOW_RECTS     = 1u << 18,

   LG1XX_DIRTY_SHADER           = LG1XX_DIRTY_VS | LG1XX_DIRTY_FS,
   LG1XX_DIRTY_ALL              = (1u << 19) - 1,
};

/* Vertex-element CSO: create_vertex_elements_state copies the array here and
 * bind_vertex_elements_state records the pointer. The per-attribute stride
 * (pipe_vertex_element.src_stride) lives in elements[].src_stride — this Mesa
 * version no longer keeps a stride in pipe_vertex_buffer. */
struct lg1xx_vertex_elements {
   unsigned count;
   struct pipe_vertex_element elements[PIPE_MAX_ATTRIBS];
};

struct lg1xx_context {
   struct pipe_context base;
   struct lg1xx_ctx *ctx;
   struct lg1xx_ctx *ctx1_dummy;   /* §67: 闭源先建 ctx1(弃用) 再建 ctx2(渲染) */

   struct lg1xx_shader *vs;        /* currently bound VS */
   struct lg1xx_shader *fs;        /* currently bound FS */
   struct lg1xx_arena *arena;      /* descriptor/constant arena (lazy) */

   /* M2 multi-context fixed-VA fix: per-context VA base.  Every fixed
    * 0x1050xxxx shader/CB/VBO/staging/warmup-CB VA is computed as
    * `va_base + <fixed offset>`, so two pipe_contexts in one process no longer
    * collide on the same absolute VA (the kernel GEM_VA MAP rejected the second
    * map with Invalid argument).  Context #0 keeps va_base == 0x105000000
    * (byte-identical to the pre-fix single-context layout); each subsequent
    * context advances by LG1XX_VA_CONTEXT_STRIDE (16MB, see lg1xx_context.c). */
   uint64_t va_base;

   struct lg1xx_bo *event_bo;      /* 16 KB event BO block 1 (cache flush) */
   uint64_t event_va;              /* its GPU VA */
   struct lg1xx_bo *event_bo2;     /* 16 KB event BO block 2 (EOP) */
   uint64_t event_va2;             /* its GPU VA */

   struct lg1xx_bo *vbo_bo;        /* §42: VBO vertex data BO (24B triangle) */
   uint64_t vbo_va;                /* its GPU VA (0x105008000) */
   struct lg1xx_bo *staging_bo;    /* §65: XDMA src staging BO (CPU 写顶点数据) */
   uint64_t staging_va;            /* its GPU VA (0x10500c000) */
   struct lg1xx_bo *draw1_vs_bo;   /* §66: DRAW#1 的 VS BO（闭源 h13 逐字） */
   uint64_t draw1_vs_va;           /* 0x105014000 */
   struct lg1xx_bo *draw1_fs_bo;   /* §66: DRAW#1 的 FS BO（闭源 h14 逐字） */
   uint64_t draw1_fs_va;           /* 0x105018000 */
   struct lg1xx_bo *draw1_vs_tex_bo; /* DRAW#1 inline textured VS BO（lg1xx_draw1_vs_tex） */
   uint64_t draw1_vs_tex_va;         /* 0x105058000 */
   struct lg1xx_bo *draw1_fs_tex_bo; /* DRAW#1 inline textured FS BO（lg1xx_draw1_fs_tex） */
   uint64_t draw1_fs_tex_va;         /* 0x10505c000 */
   struct lg1xx_bo *draw2_vs_tex_bo; /* DRAW#2 textured VS BO（lg1xx_draw2_vs_tex, 顶点取指） */
   uint64_t draw2_vs_tex_va;         /* 0x1050a0000 */
   struct lg1xx_bo *draw2_fs_tex_bo; /* DRAW#2 textured FS BO（lg1xx_draw2_fs_tex） */
   uint64_t draw2_fs_tex_va;         /* 0x1050a4000 */
   void *replica_cb_cpu;           /* §68: replica CB CPU 映射 */
   uint32_t replica_fence_handle;  /* §68: replica fence BO handle */
   bool arena_imported;            /* E-9b(a): LG1XX_ARENA_IMPORT 已整 BO 导入 */

   uint64_t cb_surface_va;         /* CB surface base = 0x20800000 (fixed, §11.3) */
   struct lg1xx_bo *cb_bo;         /* 256KB render-surface GEM BO (slot50/51, §20) */
   uint64_t cb_va;                 /* its GPU VA (base_hi=1 high VA) */
   bool warmup_done;               /* §48: one-time NOP warm-up DRAW sent */
   struct lg1xx_bo *warmup_cb_bo;   /* LG1XX_WARMUP 丢弃 CB（吸收首提 miss 的目标，避免污染真 cb_bo） */
   uint64_t warmup_cb_va;           /* its GPU VA (0x105060000) */
   bool first_layer_warmup_done;    /* LG1XX_WARMUP 首提交 warmup 已发（每进程一次） */
   bool no_submit;                 /* LG1XX_NO_SUBMIT, default false（显式 1 = dump-only 逃逸，GOV-0466） */
   uint64_t last_seq;              /* D1: 最近一次 lg1xx_cs_flush 的提交 seq；0=未提交 */
   struct lg1xx_submit *submit;    /* C1b: per-context 提交容器（共享 bo_list/fence/ring） */

   /* 未实现/被拒绝路径的一次性告警（禁止静默丢弃；每 context 一次，避免
    * 显示列表/多段路径把日志淹没）。唯一标签见 lg1xx_context.c 的
    * `[lg1xx-reject]` 行，真机判据可 grep 该串。 */
   bool warned_vertex_state;       /* pipe_context::draw_vertex_state 未实现 */
   bool warned_indexed_multidraw;  /* 多段 + 索引绘制：IBO 取指未实现，回落单段 */

   /* G8: pending drm_syncobj handles for the next C1b submit.
    * pending_syncobj is filled by fence_server_sync (external fence -> syncobj)
    * and consumed as the submit's SYNCOBJ_IN chunk; pending_signal_syncobj is
    * filled by fence_server_signal and consumed as SYNCOBJ_OUT. 0 = none. */
   uint32_t pending_syncobj;        /* fence_server_sync -> next submit SYNCOBJ_IN */
   bool has_pending_syncobj;
   uint32_t pending_signal_syncobj; /* fence_server_signal -> next submit SYNCOBJ_OUT */
   bool has_pending_signal;

   /* ---- A1: recorded pipe state + dirty mask ------------------------ */
   uint32_t dirty;                 /* LG1XX_DIRTY_* bits pending re-emit */

   /* CSOs recorded by value (minimal copy, see comment above). They are
    * copied from the CSO at bind time so defaults can be initialized and so
    * the unit test can assert concrete default values. */
   struct pipe_blend_state blend;
   struct pipe_depth_stencil_alpha_state dsa;
   struct pipe_rasterizer_state rasterizer;

   /* CSO recorded by pointer (driver-owned allocation from
    * create_vertex_elements_state). */
   struct lg1xx_vertex_elements *vertex_elements;

   /* value-recorded state (small, copied) */
   struct pipe_blend_color blend_color;
   struct pipe_stencil_ref stencil_ref;
   unsigned sample_mask;
   union pipe_color_union clear_color;  /* default clear color (A5 consumes) */

   struct pipe_viewport_state viewport[PIPE_MAX_VIEWPORTS];
   unsigned num_viewports;
   struct pipe_scissor_state scissor[PIPE_MAX_VIEWPORTS];
   unsigned num_scissors;

   /* refcounted copies (owned via pipe_resource_reference) */
   struct pipe_framebuffer_state framebuffer;                       /* cbufs[] + zsbuf */
   void *present_detile;              /* T-PRESENT-DETILE-R2-CHAIN: 去瓦片临时缓冲 */
   uint64_t present_detile_bytes;     /* T-PRESENT-DETILE-R2-CHAIN: 缓冲字节数（0=未分配） */
   struct pipe_vertex_buffer vertex_buffers[PIPE_MAX_ATTRIBS];
   unsigned num_vertex_buffers;
   struct pipe_constant_buffer constant_buffer[MESA_SHADER_STAGES][PIPE_MAX_CONSTANT_BUFFERS];

   /* P0 textured-path: recorded sampler CSOs (driver-owned) + sampler views
    * (refcounted).  FS only for the minimal pipeline; VS/other stages stay
    * NULL/no-op until the multi-stage texturing is wired. */
   struct lg1xx_sampler_state *samplers[MESA_SHADER_STAGES][PIPE_MAX_SAMPLERS];
   struct pipe_sampler_view *sampler_views[MESA_SHADER_STAGES][PIPE_MAX_SHADER_SAMPLER_VIEWS];
   unsigned num_sampler_views[MESA_SHADER_STAGES];

   /* extra value-recorded state (cheap; consumed by A3 / later tasks) */
   struct pipe_clip_state clip;
   struct pipe_poly_stipple poly_stipple;
   unsigned min_samples;
   unsigned num_window_rectangles;
   struct pipe_scissor_state window_rectangles[PIPE_MAX_WINDOW_RECTANGLES];
   uint8_t patch_vertices;
};

static inline struct lg1xx_context *
lg1xx_context(struct pipe_context *pctx)
{
   return (struct lg1xx_context *)pctx;
}

/* 把 LG1XX_CB_RETRY env 的原始值（os_get_option 结果）解析为 §75 真丢帧重提交
 * 循环允许的最大 attempt 次数（= 1 次首提 + N 次重提交）。语义：
 *   未设置(NULL) 或 =1 → 2（重提交一次，默认，现行为不变）；
 *   =0  → 1（单 attempt，禁重提交，E-5 判别载体）；
 *   =N≥2 → N+1（重提交 N 次，M3 E2「连续重绘」载体：同一帧连续提交 N 次后读回）；
 *   负值 → 0 次重提交（=1，视同禁用）。
 * context.c 的 lg1xx_emit_draw 与单测 tools/isa/m3g8 共享此单一来源。 */
static inline int
lg1xx_cb_retry_max_attempts(const char *opt)
{
   long retries;

   if (!opt)
      retries = 1;              /* unset -> retry once (default, unchanged) */
   else {
      retries = strtol(opt, NULL, 0);
      if (retries < 0)
         retries = 0;           /* negative -> disable retry */
   }

   return (int)(retries + 1);   /* total attempts = 1 initial + N retries */
}

/* ------------------------------------------------------------------ */
/* A1 recorders. These are `static inline` so the unit test in        */
/* tools/isa/a1/ can #include this header, build a minimal context,   */
/* and assert "field written + dirty bit set" without linking any of  */
/* the driver's winsys/arena/state object files. They are named       */
/* lg1xx_state_* to avoid clashing with the vtable wrappers of the    */
/* same name in lg1xx_context.c.                                      */
/* ------------------------------------------------------------------ */

static inline void
lg1xx_state_bind_blend_state(struct lg1xx_context *ctx,
                             const struct pipe_blend_state *state)
{
   if (state)
      ctx->blend = *state;
   else
      memset(&ctx->blend, 0, sizeof(ctx->blend));
   ctx->dirty |= LG1XX_DIRTY_BLEND;
}

static inline void
lg1xx_state_bind_dsa_state(struct lg1xx_context *ctx,
                           const struct pipe_depth_stencil_alpha_state *state)
{
   if (state)
      ctx->dsa = *state;
   else
      memset(&ctx->dsa, 0, sizeof(ctx->dsa));
   ctx->dirty |= LG1XX_DIRTY_DSA;
}

static inline void
lg1xx_state_bind_rasterizer_state(struct lg1xx_context *ctx,
                                  const struct pipe_rasterizer_state *state)
{
   if (state)
      ctx->rasterizer = *state;
   else
      memset(&ctx->rasterizer, 0, sizeof(ctx->rasterizer));
   ctx->dirty |= LG1XX_DIRTY_RASTERIZER;
}

static inline void
lg1xx_state_bind_vertex_elements_state(struct lg1xx_context *ctx,
                                       struct lg1xx_vertex_elements *state)
{
   ctx->vertex_elements = state;
   ctx->dirty |= LG1XX_DIRTY_VERTEX_ELEMENTS;
}

static inline void
lg1xx_state_bind_vs_state(struct lg1xx_context *ctx, struct lg1xx_shader *state)
{
   ctx->vs = state;
   ctx->dirty |= LG1XX_DIRTY_VS;
}

static inline void
lg1xx_state_bind_fs_state(struct lg1xx_context *ctx, struct lg1xx_shader *state)
{
   ctx->fs = state;
   ctx->dirty |= LG1XX_DIRTY_FS;
}

static inline void
lg1xx_state_set_blend_color(struct lg1xx_context *ctx,
                            const struct pipe_blend_color *state)
{
   if (state)
      ctx->blend_color = *state;
   else
      memset(&ctx->blend_color, 0, sizeof(ctx->blend_color));
   ctx->dirty |= LG1XX_DIRTY_BLEND_COLOR;
}

static inline void
lg1xx_state_set_clip_state(struct lg1xx_context *ctx,
                           const struct pipe_clip_state *state)
{
   if (state)
      ctx->clip = *state;
   else
      memset(&ctx->clip, 0, sizeof(ctx->clip));
   ctx->dirty |= LG1XX_DIRTY_CLIP;
}

static inline void
lg1xx_state_set_polygon_stipple(struct lg1xx_context *ctx,
                                const struct pipe_poly_stipple *state)
{
   if (state)
      ctx->poly_stipple = *state;
   else
      memset(&ctx->poly_stipple, 0, sizeof(ctx->poly_stipple));
   ctx->dirty |= LG1XX_DIRTY_POLY_STIPPLE;
}

static inline void
lg1xx_state_set_sample_mask(struct lg1xx_context *ctx, unsigned sample_mask)
{
   ctx->sample_mask = sample_mask;
   ctx->dirty |= LG1XX_DIRTY_SAMPLE_MASK;
}

static inline void
lg1xx_state_set_scissor_states(struct lg1xx_context *ctx,
                               unsigned start_slot, unsigned num_scissors,
                               const struct pipe_scissor_state *state)
{
   unsigned i;

   for (i = 0; i < num_scissors && (start_slot + i) < PIPE_MAX_VIEWPORTS; i++)
      ctx->scissor[start_slot + i] = state[i];
   if (num_scissors)
      ctx->num_scissors = start_slot + num_scissors;
   ctx->dirty |= LG1XX_DIRTY_SCISSOR;
}

static inline void
lg1xx_state_set_stencil_ref(struct lg1xx_context *ctx,
                            const struct pipe_stencil_ref state)
{
   ctx->stencil_ref = state;
   ctx->dirty |= LG1XX_DIRTY_STENCIL_REF;
}

static inline void
lg1xx_state_set_viewport_states(struct lg1xx_context *ctx,
                                unsigned start_slot, unsigned num_viewports,
                                const struct pipe_viewport_state *state)
{
   unsigned i;

   for (i = 0; i < num_viewports && (start_slot + i) < PIPE_MAX_VIEWPORTS; i++)
      ctx->viewport[start_slot + i] = state[i];
   if (num_viewports)
      ctx->num_viewports = start_slot + num_viewports;
   ctx->dirty |= LG1XX_DIRTY_VIEWPORT;
}

static inline void
lg1xx_state_set_framebuffer_state(struct lg1xx_context *ctx,
                                  const struct pipe_framebuffer_state *state)
{
   struct pipe_framebuffer_state *dst = &ctx->framebuffer;
   unsigned i;

   if (state) {
      dst->width = state->width;
      dst->height = state->height;
      dst->samples = state->samples;
      dst->layers = state->layers;

      for (i = 0; i < state->nr_cbufs; i++) {
         pipe_resource_reference(&dst->cbufs[i].texture, state->cbufs[i].texture);
         dst->cbufs[i] = state->cbufs[i];
      }
      for (; i < PIPE_MAX_COLOR_BUFS; i++) {
         pipe_resource_reference(&dst->cbufs[i].texture, NULL);
         memset(&dst->cbufs[i], 0, sizeof(dst->cbufs[i]));
      }
      dst->nr_cbufs = state->nr_cbufs;
      dst->pls_enabled = state->pls_enabled;
      dst->downscale_cbufs = state->downscale_cbufs;
      dst->viewmask = state->viewmask;
      pipe_resource_reference(&dst->zsbuf.texture, state->zsbuf.texture);
      dst->zsbuf = state->zsbuf;
      pipe_resource_reference(&dst->resolve, state->resolve);
   } else {
      for (i = 0; i < PIPE_MAX_COLOR_BUFS; i++)
         pipe_resource_reference(&dst->cbufs[i].texture, NULL);
      pipe_resource_reference(&dst->zsbuf.texture, NULL);
      pipe_resource_reference(&dst->resolve, NULL);
      memset(dst, 0, sizeof(*dst));
   }
   ctx->dirty |= LG1XX_DIRTY_FRAMEBUFFER;
}

static inline void
lg1xx_state_set_constant_buffer(struct lg1xx_context *ctx,
                                mesa_shader_stage shader, uint index,
                                const struct pipe_constant_buffer *cb)
{
   if (index >= PIPE_MAX_CONSTANT_BUFFERS)
      return;
   util_copy_constant_buffer(&ctx->constant_buffer[shader][index], cb);
   ctx->dirty |= LG1XX_DIRTY_CONSTBUF;
}

/* NOTE: this Mesa version has no `stride` in pipe_vertex_buffer — the stride
 * lives in pipe_vertex_element.src_stride (see lg1xx_vertex_elements). */
static inline void
lg1xx_state_set_vertex_buffers(struct lg1xx_context *ctx, unsigned count,
                               const struct pipe_vertex_buffer *buffers)
{
   unsigned i;

   for (i = 0; i < PIPE_MAX_ATTRIBS; i++) {
      if (i < count && buffers)
         pipe_vertex_buffer_reference(&ctx->vertex_buffers[i], &buffers[i]);
      else
         pipe_vertex_buffer_unreference(&ctx->vertex_buffers[i]);
   }
   ctx->num_vertex_buffers = count;
   ctx->dirty |= LG1XX_DIRTY_VERTEX_BUFFERS;
}

static inline void
lg1xx_state_set_min_samples(struct lg1xx_context *ctx, unsigned min_samples)
{
   ctx->min_samples = min_samples;
   ctx->dirty |= LG1XX_DIRTY_MIN_SAMPLES;
}

static inline void
lg1xx_state_set_patch_vertices(struct lg1xx_context *ctx, uint8_t patch_vertices)
{
   ctx->patch_vertices = patch_vertices;
   ctx->dirty |= LG1XX_DIRTY_PATCH_VERTICES;
}

static inline void
lg1xx_state_set_window_rectangles(struct lg1xx_context *ctx, bool include,
                                  unsigned num_rectangles,
                                  const struct pipe_scissor_state *rects)
{
   unsigned i;

   (void)include;   /* window-rect inclusion flag; A3 decides how to emit */
   for (i = 0; i < num_rectangles && i < PIPE_MAX_WINDOW_RECTANGLES; i++)
      ctx->window_rectangles[i] = rects[i];
   ctx->num_window_rectangles = num_rectangles;
   ctx->dirty |= LG1XX_DIRTY_WINDOW_RECTS;
}

/* ------------------------------------------------------------------ */
/* Default state + dirty-mask initialization, called from             */
/* lg1xx_context_create (A1) and from the unit test.                  */
/* ------------------------------------------------------------------ */
static inline void
lg1xx_context_state_init(struct lg1xx_context *ctx)
{
   struct pipe_viewport_state *vp;
   struct pipe_scissor_state *sc;

   /* clear color default: opaque black (a rendered frame is opaque). */
   memset(&ctx->clear_color, 0, sizeof(ctx->clear_color));
   ctx->clear_color.f[3] = 1.0f;

   /* 256x256 viewport (GL convention: scale = translate = (w/2, h/2, 1)). */
   vp = &ctx->viewport[0];
   memset(vp, 0, sizeof(*vp));
   vp->scale[0] = 128.0f;
   vp->scale[1] = 128.0f;
   vp->scale[2] = 1.0f;
   vp->translate[0] = 128.0f;
   vp->translate[1] = 128.0f;
   vp->translate[2] = 0.0f;
   vp->swizzle_x = PIPE_VIEWPORT_SWIZZLE_POSITIVE_X;
   vp->swizzle_y = PIPE_VIEWPORT_SWIZZLE_POSITIVE_Y;
   vp->swizzle_z = PIPE_VIEWPORT_SWIZZLE_POSITIVE_Z;
   vp->swizzle_w = PIPE_VIEWPORT_SWIZZLE_POSITIVE_W;
   ctx->num_viewports = 1;

   /* 256x256 scissor. */
   sc = &ctx->scissor[0];
   memset(sc, 0, sizeof(*sc));
   sc->maxx = 256;
   sc->maxy = 256;
   ctx->num_scissors = 1;

   /* default blend: no blending, write all channels. */
   memset(&ctx->blend, 0, sizeof(ctx->blend));
   ctx->blend.rt[0].colormask = PIPE_MASK_RGBA;

   /* default depth/stencil/alpha: all tests disabled. */
   memset(&ctx->dsa, 0, sizeof(ctx->dsa));

   /* default rasterizer: fill, no cull, CCW front, GL pixel-center, size 1. */
   memset(&ctx->rasterizer, 0, sizeof(ctx->rasterizer));
   ctx->rasterizer.fill_front = PIPE_POLYGON_MODE_FILL;
   ctx->rasterizer.fill_back = PIPE_POLYGON_MODE_FILL;
   ctx->rasterizer.front_ccw = 1;
   ctx->rasterizer.half_pixel_center = 1;
   ctx->rasterizer.line_width = 1.0f;
   ctx->rasterizer.point_size = 1.0f;

   /* value defaults. */
   memset(&ctx->blend_color, 0, sizeof(ctx->blend_color));
   ctx->blend_color.color[3] = 1.0f;
   memset(&ctx->stencil_ref, 0, sizeof(ctx->stencil_ref));
   ctx->sample_mask = ~0u;
   ctx->min_samples = 1;
   ctx->patch_vertices = 0;

   /* everything dirty so the first draw emits all state. */
   ctx->dirty = LG1XX_DIRTY_ALL;
}

struct pipe_context *
lg1xx_context_create(struct pipe_screen *pscreen, void *priv, unsigned flags);

/* G8 (M3 收尾): 跨进程 sync_file 导入入口。把外部 sync_file fd 经
 * lg1xx_syncobj_import_sync_file 转成 drm_syncobj 挂到 pending_syncobj（下次提交
 * 作 SYNCOBJ_IN）；import 返回 -1（winsys 失败）时回退为 CPU 阻塞 poll 该 fd 到
 * readable（U1 已裁决 core syncobj 可用，回退代码保留、默认走主路径）。当前
 * pipe_fence_handle 恒为原生 seq fence（本驱动无 fence_from_fd），故本入口由
 * fence_server_sync 之外调用；单测 tools/isa/m3g8 覆盖。 */
void lg1xx_fence_server_sync_import_sync_file(struct lg1xx_context *ctx,
                                              int sync_file_fd);

/* T-CB-SRD-FORMAT: CB 面 SRD 格式码（slot51[31:16]）。0 = 无闭源样本的码。
 * 有样本的只有 8888 系列（0x00c6 上屏 / 0x00e4 离屏，T-FMT §2.3 2746+3008 份）；
 * RGB565/RGBA4444/RGB8/sRGB 等无样本 ⇒ 码 0，由 lg1xx_cb_rt_format_supported()
 * 在 is_format_supported 处拒绝 RT 绑定（fail-closed）。 */
uint32_t lg1xx_cb_srd_format_code(enum pipe_format fmt); /* T-CB-SRD-FORMAT */
/* T-CB-SRD-FORMAT: 该格式能否作颜色 RT（旋钮关 ⇒ 恒 true，零回归）。 */
bool lg1xx_cb_rt_format_supported(enum pipe_format fmt); /* T-CB-SRD-FORMAT */

#endif /* LG1XX_CONTEXT_H */
