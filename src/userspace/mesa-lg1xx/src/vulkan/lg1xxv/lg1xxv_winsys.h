/*
 * lg1xxv_winsys.h — minimal winsys dependency interface for the lg1xxv Vulkan
 * driver (V1.0 structure-laying milestone).
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * This is the lg1xxv-side (Vulkan) MIRROR of the lg1xx gallium winsys contract
 * in src/gallium/winsys/lg1xx/drm/lg1xx_winsys.h.  It exists for two reasons:
 *
 *   1. It is the "minimal C interface" the DRAW#1 clear path needs from the
 *      winsys: bo_create / bo_map / bo_va_map / submit_gfx / fence.  That is the
 *      deliverable "把『复用 DRAW#1 清屏』设计成 lg1xxv 侧的 clear 路径接口".
 *
 *   2. It keeps lg1xxv self-contained (independent build, no gallium include
 *      path) until V1.2 wires the real lg1xx_* functions.  Every pointer below
 *      is annotated with the exact lg1xx_winsys.h function and line it maps to.
 *
 * In V1.0 every entry is a STUB (see lg1xxv_winsys.c).  In V1.2 the stub table
 * is replaced by one whose entries forward to the real winsys functions.  The
 * shapes are copied verbatim from lg1xx_winsys.h so the forwarding is a pure
 * type-compatible cast — no behavioral translation.
 */

#ifndef LG1XXV_WINSYS_H
#define LG1XXV_WINSYS_H

#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ---- opaque objects (V1.2 -> the lg1xx_* opaque structs) -------------- */
struct lg1xxv_ws;       /* -> struct lg1xx_winsys */
struct lg1xxv_bo;       /* -> struct lg1xx_bo */
struct lg1xxv_ctx;      /* -> struct lg1xx_ctx */
struct lg1xxv_submit;   /* -> struct lg1xx_submit */
struct lg1xxv_fence;    /* -> struct lg1xx_fence */

/* GEM memory domains (V1.2 -> LG1XX_GEM_DOMAIN_GTT / LG1XX_GEM_DOMAIN_VRAM in
 * lg1xx_winsys.h:31-32).  Copied here so lg1xxv stays self-contained. */
#define LG1XXV_DOMAIN_GTT   0x2
#define LG1XXV_DOMAIN_VRAM  0x4

/* GEM_VA mapping flags (V1.2 -> LG1XX_VM_PAGE_* in lg1xx_winsys.h:35-37). */
#define LG1XXV_VM_PAGE_READABLE   0x2
#define LG1XXV_VM_PAGE_WRITEABLE  0x4
#define LG1XXV_VM_PAGE_EXECUTABLE 0x8

/*
 * V1.3: per-submit syncobj dependencies (mirror of lg1xx_submit_sync,
 * lg1xx_winsys.h:368).  Each entry in syncobj_in/syncobj_out is a drm_syncobj
 * HANDLE (uint32_t), produced by lg1xx_syncobj_create / import.  The GPU waits
 * on syncobj_in before executing and signals syncobj_out on completion — the
 * binary-semaphore contract vkQueueSubmit maps 1:1 onto.
 */
struct lg1xxv_submit_sync {
   const uint32_t *syncobj_in;    unsigned num_syncobj_in;
   const uint32_t *syncobj_out;   unsigned num_syncobj_out;
};

/* ---- winsys function table (radv-shape; V1.2 -> lg1xx winsys) --------- */
struct lg1xxv_winsys {
   /* V1.2 -> lg1xx_winsys_create(int fd)                     lg1xx_winsys.h:90 */
   struct lg1xxv_ws *(*ws_create)(int fd);
   /* V1.2 -> lg1xx_winsys_destroy(ws)                        lg1xx_winsys.h:91 */
   void (*ws_destroy)(struct lg1xxv_ws *ws);

   /* V1.2 -> lg1xx_winsys_va_alloc(ws,size)                  lg1xx_winsys.h:104
    * (16 KiB aligned, high window preferred — the CP fetches the IB/descriptors
    * only from base_hi=1 VAs, so image/arena BOs must land here for the CB SRD
    * to encode base_hi=1). */
   uint64_t (*va_alloc)(struct lg1xxv_ws *ws, uint64_t size);
   /* V1.2 -> lg1xx_winsys_va_reserve(ws,va,size)             lg1xx_winsys.h:109
    * (reserve the fixed 0x1050xxxx shader-program VA family). */
   uint64_t (*va_reserve)(struct lg1xxv_ws *ws, uint64_t va, uint64_t size);

   /* V1.2 -> lg1xx_bo_create(ws,size,align,domains,flags)    lg1xx_winsys.h:116 */
   struct lg1xxv_bo *(*bo_create)(struct lg1xxv_ws *ws,
                                  uint64_t size, uint64_t alignment,
                                  uint64_t domains, uint64_t flags);
   /* V1.2 -> lg1xx_bo_destroy(bo)                            lg1xx_winsys.h:121 */
   void (*bo_destroy)(struct lg1xxv_bo *bo);
   /* V1.2 -> lg1xx_bo_map(bo)                                lg1xx_winsys.h:129 */
   void *(*bo_map)(struct lg1xxv_bo *bo);
   /* V1.2 -> lg1xx_bo_unmap(bo)                              lg1xx_winsys.h:130 */
   void (*bo_unmap)(struct lg1xxv_bo *bo);
   /* V1.2 -> lg1xx_bo_va_map(bo,va,off,size,flags)           lg1xx_winsys.h:139 */
   uint64_t (*bo_va_map)(struct lg1xxv_bo *bo, uint64_t va_address,
                         uint64_t offset_in_bo, uint64_t map_size,
                         uint32_t flags);
   /* V1.2 -> lg1xx_bo_va(bo)                                 lg1xx_winsys.h:150 */
   uint64_t (*bo_va)(struct lg1xxv_bo *bo);

   /* V1.2 -> lg1xx_ctx_create(ws, skip_fixed_va)             lg1xx_winsys.h:200 */
   struct lg1xxv_ctx *(*ctx_create)(struct lg1xxv_ws *ws, bool skip_fixed_va);
   /* V1.2 -> lg1xx_ctx_destroy(ctx)                          lg1xx_winsys.h:203 */
   void (*ctx_destroy)(struct lg1xxv_ctx *ctx);

   /* V1.2 -> lg1xx_submit_create(ctx)                        lg1xx_winsys.h:349 */
   struct lg1xxv_submit *(*submit_create)(struct lg1xxv_ctx *ctx);
   /* V1.2 -> lg1xx_submit_destroy(submit)                    lg1xx_winsys.h:350 */
   void (*submit_destroy)(struct lg1xxv_submit *submit);
   /* V1.2 -> lg1xx_submit_gfx_sync(submit,ib,dw,bos,nbos,NULL)
    * (the SYNCOBJ_IN/OUT args are NULL until V1.x semaphore work)
    *                                                         lg1xx_winsys.h:376 */
   uint64_t (*submit_gfx)(struct lg1xxv_submit *submit,
                          const uint32_t *ib, unsigned num_dw,
                          struct lg1xxv_bo *const *bos, unsigned num_bos);
   /* V1.3 -> lg1xx_submit_gfx_sync(submit,ib,dw,bos,nbos,sync)
    * (real SYNCOBJ_IN/OUT chunks for vkQueueSubmit binary semaphores)
    *                                                         lg1xx_winsys.h:376 */
   uint64_t (*submit_gfx_sync)(struct lg1xxv_submit *submit,
                               const uint32_t *ib, unsigned num_dw,
                               struct lg1xxv_bo *const *bos, unsigned num_bos,
                               const struct lg1xxv_submit_sync *sync);

   /* V1.3 -> lg1xx_syncobj_create(ws,flags)                 lg1xx_winsys.h:285
    * (drm_syncobj handle via DRM_IOCTL_SYNCOBJ_CREATE; returns -1 on error) */
   int (*syncobj_create)(struct lg1xxv_ws *ws, uint32_t flags);
   /* V1.3 -> lg1xx_syncobj_destroy(ws,handle)               lg1xx_winsys.h:288 */
   void (*syncobj_destroy)(struct lg1xxv_ws *ws, uint32_t handle);
   /* V1.3 -> lg1xx_winsys_get_fd(ws)                         lg1xx_winsys.h:93
    * (exposes the dup'd drm fd so lg1xxv can issue the DRM-core timeline
    *  SYNCOBJ_TIMELINE_WAIT/SIGNAL/QUERY ioctls host-side) */
   int (*ws_fd)(struct lg1xxv_ws *ws);

   /* V1.2 -> lg1xx_fence_create(ctx, seq)                    lg1xx_winsys.h:218 */
   struct lg1xxv_fence *(*fence_create)(struct lg1xxv_ctx *ctx, uint64_t seq);
   /* V1.2 -> lg1xx_fence_destroy(fence)                      lg1xx_winsys.h:219 */
   void (*fence_destroy)(struct lg1xxv_fence *fence);
   /* V1.2 -> lg1xx_fence_wait(fence, timeout_ns)             lg1xx_winsys.h:240 */
   bool (*fence_wait)(struct lg1xxv_fence *fence, uint64_t timeout_ns);
};

/*
 * V1.0: return the static STUB table (every entry is a no-op / error stub).
 * Kept in V1.2 as the OFFLINE fallback so `make check` (no GPU, no /dev/dri)
 * still exercises the object graph with host emulation.
 */
const struct lg1xxv_winsys *lg1xxv_winsys_stub(void);

/*
 * V1.2: return the REAL table whose entries forward, type-for-type, to the
 * src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c functions (see lg1xxv_winsys.c).
 * Used only when vkCreateDevice successfully opens the gsgpu render node
 * (gated behind LG1XXV_HW=1 so the offline build never touches /dev/dri).
 */
const struct lg1xxv_winsys *lg1xxv_winsys_real(void);

#ifdef __cplusplus
}
#endif

#endif /* LG1XXV_WINSYS_H */
