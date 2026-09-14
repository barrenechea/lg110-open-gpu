/*
 * lg1xxv_clear.h — lg1xxv-side interface for the DRAW#1 (RECTLIST fullscreen
 * clear) path, i.e. the Vulkan mirror of the gallium lg1xx_clear_surface()
 * recipe.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * This is deliverable ②: "把『复用 DRAW#1 清屏』设计成 lg1xxv 侧的 clear 路径
 * 接口".  The clear path is byte-level-verified on the GL side
 * (lg1xx_cb_read px0=0xff336699): closed-source h13/h14 shaders +
 * lg1xx_draw_state_build_draw1() + lg1xx_submit_gfx_pending(), all in
 * src/gallium/drivers/lg1xx/lg1xx_context.c:1557-1678 (lg1xx_clear_surface).
 *
 * V1.0 scope: the interface exists with a STUB submit and byte-exact constants;
 * the h13/h14 shader bytes and the CB-SRD encoder are embedded verbatim so the
 * offline self-test can byte-check them WITHOUT linking gallium.
 *
 * V1.2 scope: lg1xxv_clear_submit() becomes a thin wrapper that links the real
 * lg1xx_draw_state_build_draw1() (lg1xx_state.c:227) + the submit container
 * (lg1xx_submit_gfx_pending, lg1xx_context.c:1164 — static, so V1.2 exports or
 * re-implements its 5-line body) + lg1xx_cb_read() (lg1xx_readback.c:20).
 */

#ifndef LG1XXV_CLEAR_H
#define LG1XXV_CLEAR_H

#include <stdint.h>
#include <stdbool.h>

#include "lg1xxv_winsys.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ */
/* DRAW#1 constants (byte-verified; mirror lg1xx_state.h / context.c) */
/* ------------------------------------------------------------------ */

/* Closed-source h13/h14 shader program VAs (mirror LG1XX_DRAW1_VS_VA /
 * LG1XX_DRAW1_FS_VA, lg1xx_context.c:68-69).  V1.2: these fixed VAs are
 * reserved via lg1xx_winsys_va_reserve() and the 16 KiB GTT BOs are VA-mapped
 * there with LG1XX_VM_PAGE_READABLE|EXECUTABLE. */
#define LG1XXV_DRAW1_VS_VA  0x105050000ull
#define LG1XXV_DRAW1_FS_VA  0x105054000ull

/* DRAW#1 state-block slot constants (mirror lg1xx_state.h).  slot = IB dword - 4.
 *   initiator 0x41010f00 = RECTLIST fullscreen rect + inline varying + bit30
 *   slot 20/39 = unmapped inline clear surface (size=1), degenerate
 *   slot 68    = event1 head 0x810 (I-cache flush), slot 69 = param
 *   slot 93    = event2 (FS) param
 *   slots 83..86 = clear colour R/G/B/A (VS user data s7..s10)
 *   slot 81    = packed 16:16 clear-rect {width:height} (POS_S5)
 *   slot 49    = packed 16:16 CB surface size {width:height} (MISC49)
 *   slot 50/51 = CB render-surface SRD (GCN color-buffer SRD, base_hi=1)
 *   slot 70/71 = VS (h13) program VA, slot 94/95 = FS (h14) program VA
 *   slots 76/77 = descriptor-table base (arena+0), 100/101 = arena+0x80,
 *   106/107 = arena+0x2000 */
#define LG1XXV_DRAW1_INITIATOR        0x41010f00u
#define LG1XXV_DRAW1_CLEAR_SURFACE    0x00c01001u   /* slot 20 */
#define LG1XXV_DRAW1_CLEAR_SIZE       0x00000001u   /* slot 39 */
#define LG1XXV_DRAW1_EVENT1_HEAD      0x00000810u   /* slot 68 */
#define LG1XXV_DRAW1_EVENT1_PARAM     0x008c0401u   /* slot 69 */
#define LG1XXV_DRAW1_EVENT2_PARAM     0x00340202u   /* slot 93 */
#define LG1XXV_DRAW1_POS_S5_VALUE     0x01000100u   /* default 256x256 */
#define LG1XXV_DRAW1_MISC49_VALUE     0x01000100u   /* default 256x256 */
#define LG1XXV_DRAW1_INLINE_S11_VALUE 0x7f800000u   /* +inf */

/* CB render-surface SRD (slot 50/51), mirror of lg1xx_state_map.h:109-114:
 *   dword0 = base[31:0]; dword1 = base[63:32](15:0) | data/num-format(31:16).
 *   BGRA8 x8888 => 0x00c6 (capture slot51 = 0x00c60001). */
#define LG1XXV_SLOT_CB_SRD_LO           50
#define LG1XXV_SLOT_CB_SRD_HI           51
#define LG1XXV_CB_SRD_FORMAT_BGRA8      0x00c60000u
#define LG1XXV_CB_SRD_BASEHI_MASK       0x0000ffffu

/* ------------------------------------------------------------------ */
/* The closed-source h13/h14 shader bytes (verbatim from                */
/* lg1xx_context.c:583-593).  h13 = clear VS (exp pos0 done=1,         */
/* 0xf00008cf), h14 = interpolation FS.  These are the ONLY shaders    */
/* the clear path needs; V1.3's "compile VS/FS via lg1xx_aco" is for   */
/* the general draw path, not the clear path.                          */
/* ------------------------------------------------------------------ */
#define LG1XXV_DRAW1_VS_DWORDS 30
#define LG1XXV_DRAW1_FS_DWORDS  8
extern const uint32_t lg1xxv_draw1_vs[LG1XXV_DRAW1_VS_DWORDS];
extern const uint32_t lg1xxv_draw1_fs[LG1XXV_DRAW1_FS_DWORDS];

/* ------------------------------------------------------------------ */
/* Clear-path parameters (mirror lg1xx_draw1_params, lg1xx_state.h)    */
/* ------------------------------------------------------------------ */
/* V1.2 clear-path parameters (per-submit, resolved by vkQueueSubmit).  The
 * per-device DRAW#1 resources (h13/h14 shader BOs, arena BO, render ctx +
 * submit container) are NOT per-submit: they live in `struct lg1xxv_clear_ctx`
 * below and are created once. */
struct lg1xxv_clear_params {
   float    clear_r, clear_g, clear_b, clear_a; /* -> slots 83..86 (s7..s10) */
   uint64_t cb_va;      /* CB render-surface BO VA (slot 50/51 SRD)          */
   struct lg1xxv_bo *cb_bo; /* CB residency BO = the image's device-memory BO */
   uint32_t cb_width;   /* clear-rect width  (slot 81 POS_S5 high 16)        */
   uint32_t cb_height;  /* clear-rect height (slot 81 POS_S5 low  16)        */
};

/* Per-device DRAW#1 clear-path context (V1.2).  Owns the real-winsys objects
 * the clear submit reuses: render ctx + submit container, the h13/h14 shader
 * BOs at their fixed 0x1050xxxx VAs, and the 64 KiB descriptor arena BO. */
struct lg1xxv_clear_ctx;

/* Create the DRAW#1 clear context (real winsys mode only; ws_handle != NULL).
 * Returns NULL (caller falls back to host emulation) if any winsys step fails,
 * e.g. offline / no render node. */
struct lg1xxv_clear_ctx *
lg1xxv_clear_ctx_create(const struct lg1xxv_winsys *ws,
                        struct lg1xxv_ws *ws_handle);

/* Release every winsys object owned by the clear context (submit -> ctx ->
 * arena/vs/fs BOs).  NULL-safe. */
void
lg1xxv_clear_ctx_destroy(struct lg1xxv_clear_ctx *cctx);

/* V1.4 (ctx-consistency fix): return the render ctx this clear context submits
 * on (cctx->ctx, the same ctx vkQueueSubmit uses to issue lg1xx_submit_gfx_sync
 * through cctx->submit).  Fence creation for vkWaitForFences / vkQueueWaitIdle
 * / vkGetFenceStatus MUST use this ctx: WAIT_CS resolves the seq per-ctx_id, so
 * a fence on any other ctx (e.g. device->ctx / ctx1) fails with EINVAL.  NULL-
 * safe. */
struct lg1xxv_ctx *
lg1xxv_clear_ctx_get_ctx(struct lg1xxv_clear_ctx *cctx);

/* Encode the 2-dword CB render-surface SRD (slot 50/51) — the same encoder
 * as lg1xx_state_map_cb_srd() (lg1xx_state_map.c), self-contained here so the
 * offline test can byte-check it:
 *   base_va=0x30800000  (low VA)  => {0x30800000, 0x00c60000}
 *   base_va=0x1020d0000 (high VA) => {0x020d0000, 0x00c60001}  (base_hi=1 capture) */
void lg1xxv_clear_cb_srd(uint64_t base_va, uint32_t out_srd[2]);

/* float clear colour -> 8-bit BGRA byte order (host-emulation + readback check
 * helper; NOT part of the GPU path — the GPU reads the float32 slots 83..86). */
void lg1xxv_clear_float_to_bgra8(float r, float g, float b, float a,
                                 uint8_t out_bgra[4]);

/*
 * Submit a DRAW#1 clear IB through the real winsys and return the submission
 * seq (>=1) via *seq_out.  Returns true on success.
 *
 * V1.0 (stub): returns false, *seq_out = 0 — no GPU, no /dev/dri.
 *
 * V1.2 (real, "V1.2 接 lg1xx winsys"): the body
 *   1. builds the 128-slot DRAW#1 state block from `p` + the prepared
 *      h13/h14 shader VAs and arena VA in `cctx`:
 *        lg1xx_draw_state_build_draw1(&s, &d1)          (lg1xx_state.c:227)
 *   2. emits the 144-dword IB:
 *        lg1xx_draw_state_emit_ib(&s, ib, 144)          (lg1xx_state.c:184)
 *   3. submits via the shared submit container — the byte-exact equivalent of
 *      lg1xx_submit_gfx_pending(ctx, ib, dw, bos, n) with no pending syncobjs
 *      (which reduces to lg1xx_submit_gfx_sync(..., NULL) = the winsys
 *      `submit_gfx` table entry):
 *        bos = { arena_bo, vs_bo, fs_bo, cb_bo }  (cb_bo = p->cb_bo, the real
 *        render-surface BO so the kernel pins it — the lg1xx_cb_target_bo
 *        semantics that made the GL clear write through the real surface).
 *   4. returns the seq; the caller (vkQueueWaitIdle) wraps it in a fence via
 *      lg1xx_fence_create + lg1xx_fence_wait.  Readback/pixel verdict is V1.3
 *      (lg1xx_cb_read, lg1xx_readback.c:20).
 */
bool lg1xxv_clear_submit(struct lg1xxv_clear_ctx *cctx,
                         const struct lg1xxv_clear_params *p,
                         const struct lg1xxv_submit_sync *sync,
                         uint64_t *seq_out);

#ifdef __cplusplus
}
#endif

#endif /* LG1XXV_CLEAR_H */
