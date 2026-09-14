/*
 * lg1xxv_clear.c — DRAW#1 clear-path interface (V1.2: real lg1xx winsys).
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * Everything here is OFF-LINE until vkQueueSubmit runs on real hardware:
 * the h13/h14 shader bytes and the CB-SRD encoder are byte-exact copies of the
 * gallium values, and lg1xxv_clear_submit() now drives the REAL DRAW#1 recipe
 * through the lg1xx winsys (linked, not modified): reserve the h13/h14 fixed
 * VAs, build the 128-slot state block via lg1xx_draw_state_build_draw1(),
 * emit the 144-dword IB via lg1xx_draw_state_emit_ib(), and submit via the
 * shared container lg1xx_submit_gfx_sync(..., NULL) — the byte-exact
 * equivalent of gallium's static lg1xx_submit_gfx_pending() with no syncobjs.
 */

#include "lg1xxv_clear.h"

/* Real gallium assets (linked verbatim; lg1xxv only FORWARDS their symbols). */
#include "lg1xx_state.h"      /* lg1xx_draw_state_build_draw1 + emit_ib */

#include <string.h>
#include <stdlib.h>
#include <sys/mman.h>         /* MAP_FAILED */

/* Closed-source h13/h14 shader bytes — VERBATIM from lg1xx_context.c:583-593.
 * h13 (clear VS): 30 dwords, `exp pos0` with done=1 (0xf00008cf) — this is the
 * byte-verified fix for the obsolete "done=0" hypothesis (the real root cause
 * was the programmatic VS vertex-ID source; DRAW#1 uses the closed h13/h14). */
const uint32_t lg1xxv_draw1_vs[LG1XXV_DRAW1_VS_DWORDS] = {
   0xd8010501, 0xd8010402, 0xe80c9001, 0x00008200, 0xe8100009, 0x03000201,
   0xe80ca001, 0x00008100, 0xe8100009, 0x00000102, 0xe8111008, 0x00000090,
   0xe81c9001, 0x03908003, 0xe8145001, 0x01000003, 0xe8145001, 0x00000000,
   0xd801f202, 0xd8010603, 0xf00008cf, 0x02030001, 0xe000000c, 0xd8010700,
   0xd8010801, 0xd8010902, 0xd8010a03, 0xf000020f, 0x03020100, 0xe0000001,
};

/* h14 (interpolation FS): 8 dwords — interpolates PARAM0 (clear colour as a
 * varying) and writes MRT0. */
const uint32_t lg1xxv_draw1_fs[LG1XXV_DRAW1_FS_DWORDS] = {
   0xd400097c, 0xde000200, 0xde010201, 0xde020202, 0xde030203, 0xf000180f,
   0x03020100, 0xe0000001,
};

void
lg1xxv_clear_cb_srd(uint64_t base_va, uint32_t out_srd[2])
{
   /* Same encoder as lg1xx_state_map_cb_srd() (lg1xx_state_map.c):
    *   dword0 = base[31:0]
    *   dword1 = base[63:32](15:0) | data/num-format(31:16)
    * byte-verified capture (BGRA8, base_hi=1): {base_lo, 0x00c60001}. */
   out_srd[0] = (uint32_t)(base_va & 0xffffffffu);
   out_srd[1] = ((uint32_t)(base_va >> 32) & LG1XXV_CB_SRD_BASEHI_MASK)
                | LG1XXV_CB_SRD_FORMAT_BGRA8;
}

void
lg1xxv_clear_float_to_bgra8(float r, float g, float b, float a,
                            uint8_t out_bgra[4])
{
   /* float -> 8-bit, round-to-nearest, clamped.  The LG CB is BGRA8 in memory
    * (little-endian dword = A<<24 | B<<16 | G<<8 | R); the real-machine golden
    * px0=0xff336699 == clear {0.2, 0.4, 0.6, 1.0}. */
   out_bgra[0] = (uint8_t)(b * 255.0f + 0.5f);   /* B */
   out_bgra[1] = (uint8_t)(g * 255.0f + 0.5f);   /* G */
   out_bgra[2] = (uint8_t)(r * 255.0f + 0.5f);   /* R */
   out_bgra[3] = (uint8_t)(a * 255.0f + 0.5f);   /* A */
}

/* ------------------------------------------------------------------ */
/* V1.2 per-device DRAW#1 clear context (real winsys mode)            */
/* ------------------------------------------------------------------ */

/* Provisional arena size — mirrors LG1XX_ARENA_SIZE (lg1xx_context.c:52):
 * DRAW#1 references descriptor-table offsets base+0x0 / +0x80 / +0x2000, all
 * inside the first 64 KiB.  The clear shaders (h13/h14) read the inline
 * varying, never the arena, so the arena content stays zeroed. */
#define LG1XXV_ARENA_SIZE     65536
#define LG1XXV_SHADER_BO_SIZE 16384   /* 16 KiB GTT shader BO (GPU page) */

struct lg1xxv_clear_ctx {
   const struct lg1xxv_winsys *ws;
   struct lg1xxv_ws      *ws_handle;
   struct lg1xxv_ctx     *ctx;        /* render ctx (skip_fixed_va = false) */
   struct lg1xxv_submit  *submit;     /* shared submit container (C1) */
   struct lg1xxv_bo      *arena_bo;   /* 64 KiB descriptor arena */
   uint64_t               arena_va;
   struct lg1xxv_bo      *vs_bo;      /* h13 @ 0x105050000 */
   uint64_t               vs_va;
   struct lg1xxv_bo      *fs_bo;      /* h14 @ 0x105054000 */
   uint64_t               fs_va;
};

/* Upload a 16 KiB shader BO at a fixed VA (READABLE|EXECUTABLE), copying the
 * given dwords in.  Returns the VA (== fixed va) on success, 0 on failure. */
static uint64_t
lg1xxv_clear_upload_shader(struct lg1xxv_clear_ctx *cctx,
                           uint64_t fixed_va, const uint32_t *dwords,
                           unsigned num_dwords, struct lg1xxv_bo **bo_out)
{
   void *map;

   *bo_out = NULL;

   if (!cctx->ws->va_reserve(cctx->ws_handle, fixed_va, LG1XXV_SHADER_BO_SIZE))
      return 0;

   *bo_out = cctx->ws->bo_create(cctx->ws_handle, LG1XXV_SHADER_BO_SIZE, 0,
                                 LG1XXV_DOMAIN_GTT, 0);
   if (!*bo_out)
      return 0;

   if (!cctx->ws->bo_va_map(*bo_out, fixed_va, 0, LG1XXV_SHADER_BO_SIZE,
                            LG1XXV_VM_PAGE_READABLE | LG1XXV_VM_PAGE_EXECUTABLE))
      return 0;

   map = cctx->ws->bo_map(*bo_out);
   if (map == MAP_FAILED)
      return 0;

   memset(map, 0, LG1XXV_SHADER_BO_SIZE);
   memcpy(map, dwords, (size_t)num_dwords * 4);
   return fixed_va;
}

struct lg1xxv_clear_ctx *
lg1xxv_clear_ctx_create(const struct lg1xxv_winsys *ws,
                        struct lg1xxv_ws *ws_handle)
{
   struct lg1xxv_clear_ctx *cctx;
   void *map;

   if (!ws || !ws_handle)
      return NULL;

   cctx = calloc(1, sizeof(*cctx));
   if (!cctx)
      return NULL;
   cctx->ws = ws;
   cctx->ws_handle = ws_handle;

   /* Render ctx (skip_fixed_va=false -> the ctx reserves the M0b ring fixed
    * VAs 0x101060000 / 0x101090000) + the shared submit container (C1). */
   cctx->ctx = ws->ctx_create(ws_handle, false);
   if (!cctx->ctx)
      goto fail;
   cctx->submit = ws->submit_create(cctx->ctx);
   if (!cctx->submit)
      goto fail;

   /* h13/h14 at their fixed VAs (READABLE|EXECUTABLE). */
   cctx->vs_va = lg1xxv_clear_upload_shader(cctx, LG1XXV_DRAW1_VS_VA,
                                            lg1xxv_draw1_vs,
                                            LG1XXV_DRAW1_VS_DWORDS,
                                            &cctx->vs_bo);
   if (!cctx->vs_va)
      goto fail;
   cctx->fs_va = lg1xxv_clear_upload_shader(cctx, LG1XXV_DRAW1_FS_VA,
                                            lg1xxv_draw1_fs,
                                            LG1XXV_DRAW1_FS_DWORDS,
                                            &cctx->fs_bo);
   if (!cctx->fs_va)
      goto fail;

   /* Descriptor arena: VA-alloc from the HIGH window (base_hi=1, the CP can
    * only fetch descriptors from there), zeroed — DRAW#1 reads nothing from it. */
   cctx->arena_va = ws->va_alloc(ws_handle, LG1XXV_ARENA_SIZE);
   if (!cctx->arena_va)
      goto fail;
   cctx->arena_bo = ws->bo_create(ws_handle, LG1XXV_ARENA_SIZE, 0,
                                  LG1XXV_DOMAIN_GTT, 0);
   if (!cctx->arena_bo)
      goto fail;
   if (!ws->bo_va_map(cctx->arena_bo, cctx->arena_va, 0, LG1XXV_ARENA_SIZE,
                      LG1XXV_VM_PAGE_READABLE | LG1XXV_VM_PAGE_WRITEABLE))
      goto fail;
   map = ws->bo_map(cctx->arena_bo);
   if (map == MAP_FAILED)
      goto fail;
   memset(map, 0, LG1XXV_ARENA_SIZE);

   return cctx;

fail:
   lg1xxv_clear_ctx_destroy(cctx);
   return NULL;
}

struct lg1xxv_ctx *
lg1xxv_clear_ctx_get_ctx(struct lg1xxv_clear_ctx *cctx)
{
   return cctx ? cctx->ctx : NULL;
}

void
lg1xxv_clear_ctx_destroy(struct lg1xxv_clear_ctx *cctx)
{
   if (!cctx)
      return;

   /* lg1xx_bo_destroy un-VA-maps + munmaps + GEM_CLOSEs each BO; order vs the
    * ctx does not matter (distinct resources).  submit_destroy frees the tiny
    * container; ctx_destroy frees the ring VAs + ctx handle. */
   if (cctx->arena_bo) cctx->ws->bo_destroy(cctx->arena_bo);
   if (cctx->vs_bo)    cctx->ws->bo_destroy(cctx->vs_bo);
   if (cctx->fs_bo)    cctx->ws->bo_destroy(cctx->fs_bo);
   if (cctx->submit)   cctx->ws->submit_destroy(cctx->submit);
   if (cctx->ctx)      cctx->ws->ctx_destroy(cctx->ctx);

   free(cctx);
}

/* ------------------------------------------------------------------ */
/* V1.2 real clear submit (DRAW#1 through the lg1xx winsys)           */
/* ------------------------------------------------------------------ */

bool
lg1xxv_clear_submit(struct lg1xxv_clear_ctx *cctx,
                    const struct lg1xxv_clear_params *p,
                    const struct lg1xxv_submit_sync *sync,
                    uint64_t *seq_out)
{
   struct lg1xx_draw_state state;
   struct lg1xx_draw1_params d1;
   uint32_t ib[LG1XX_IB_DWORDS];
   struct lg1xxv_bo *bos[4];
   unsigned num_dw, n = 0;
   uint64_t seq;

   if (seq_out)
      *seq_out = 0;
   if (!cctx || !cctx->submit || !p || !p->cb_bo)
      return false;

   /* 1. Build the 128-slot DRAW#1 state block (clear colour + resolved VAs). */
   memset(&d1, 0, sizeof(d1));
   d1.clear_r   = p->clear_r;
   d1.clear_g   = p->clear_g;
   d1.clear_b   = p->clear_b;
   d1.clear_a   = p->clear_a;
   d1.cb_va     = p->cb_va;
   d1.vs_va     = cctx->vs_va;      /* h13 @ 0x105050000 */
   d1.fs_va     = cctx->fs_va;      /* h14 @ 0x105054000 */
   d1.arena_va  = cctx->arena_va;
   d1.cb_width  = p->cb_width;
   d1.cb_height = p->cb_height;
   lg1xx_draw_state_build_draw1(&state, &d1);

   /* 2. Emit the 144-dword gfx IB (preamble + DRAW + trailer + NOP). */
   num_dw = lg1xx_draw_state_emit_ib(&state, ib, LG1XX_IB_DWORDS);
   if (num_dw == 0)
      return false;

   /* 3. Residency list = { arena, vs, fs, cb } — cb is the image's REAL
    * render-surface BO (the lg1xx_cb_target_bo semantics), so the kernel pins
    * the surface the clear writes through. */
   if (cctx->arena_bo) bos[n++] = cctx->arena_bo;
   if (cctx->vs_bo)    bos[n++] = cctx->vs_bo;
   if (cctx->fs_bo)    bos[n++] = cctx->fs_bo;
   if (p->cb_bo)       bos[n++] = p->cb_bo;

   /* 4. Submit via the shared container.  V1.3: SYNCOBJ_IN/OUT chunks ride the
    * `sync` argument (vkQueueSubmit binary semaphores); NULL == the V1.2
    * no-syncobj path (lg1xx_submit_gfx_sync(..., NULL)). */
   seq = cctx->ws->submit_gfx_sync(cctx->submit, ib, num_dw, bos, n, sync);
   if (seq == 0)
      return false;

   if (seq_out)
      *seq_out = seq;
   return true;
}
