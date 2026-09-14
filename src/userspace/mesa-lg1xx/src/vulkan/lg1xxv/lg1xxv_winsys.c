/*
 * lg1xxv_winsys.c — V1.0 STUB implementations of the lg1xxv winsys interface.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.0 scope (this file): a NULL-behaving table so the lg1xxv driver can be
 * built and linked self-contained, WITHOUT touching src/gallium/winsys/lg1xx/.
 * No /dev/dri is opened, no ioctl is issued.
 *
 * V1.2 scope: replace `lg1xxv_winsys_stub()` with a table whose entries
 * forward, type-for-type, to the real functions in
 * src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c:
 *
 *   ws_create      -> lg1xx_winsys_create        (lg1xx_winsys.h:90)
 *   ws_destroy     -> lg1xx_winsys_destroy       (lg1xx_winsys.h:91)
 *   bo_create      -> lg1xx_bo_create            (lg1xx_winsys.h:116)
 *   bo_destroy     -> lg1xx_bo_destroy           (lg1xx_winsys.h:121)
 *   bo_map         -> lg1xx_bo_map               (lg1xx_winsys.h:129)
 *   bo_unmap       -> lg1xx_bo_unmap             (lg1xx_winsys.h:130)
 *   bo_va_map      -> lg1xx_bo_va_map            (lg1xx_winsys.h:139)
 *   bo_va          -> lg1xx_bo_va                (lg1xx_winsys.h:150)
 *   ctx_create     -> lg1xx_ctx_create           (lg1xx_winsys.h:200)
 *   ctx_destroy    -> lg1xx_ctx_destroy          (lg1xx_winsys.h:203)
 *   submit_create  -> lg1xx_submit_create        (lg1xx_winsys.h:349)
 *   submit_destroy -> lg1xx_submit_destroy       (lg1xx_winsys.h:350)
 *   submit_gfx     -> lg1xx_submit_gfx_sync(..., NULL)  (lg1xx_winsys.h:376)
 *   fence_create   -> lg1xx_fence_create         (lg1xx_winsys.h:218)
 *   fence_destroy  -> lg1xx_fence_destroy        (lg1xx_winsys.h:219)
 *   fence_wait     -> lg1xx_fence_wait           (lg1xx_winsys.h:240)
 */

#include "lg1xxv_winsys.h"

/* V1.2: the REAL gallium winsys contract (opaque types + lg1xx_* prototypes).
 * Linking/forwarding this header is NOT modifying gallium — the .c below just
 * casts lg1xxv_* opaques to lg1xx_* opaques (both are incomplete struct tags). */
#include "lg1xx_winsys.h"

/* ---- stubs (all no-op / failure, never touch the GPU) ------------------ */

static struct lg1xxv_ws *
stub_ws_create(int fd)
{
   (void)fd;   /* V1.2: lg1xx_winsys_create(fd) */
   return NULL;
}

static void
stub_ws_destroy(struct lg1xxv_ws *ws)
{
   (void)ws;   /* V1.2: lg1xx_winsys_destroy(ws) */
}

static uint64_t
stub_va_alloc(struct lg1xxv_ws *ws, uint64_t size)
{
   (void)ws; (void)size;   /* V1.2: lg1xx_winsys_va_alloc(ws, size) */
   return 0;
}

static uint64_t
stub_va_reserve(struct lg1xxv_ws *ws, uint64_t va, uint64_t size)
{
   (void)ws; (void)va; (void)size;   /* V1.2: lg1xx_winsys_va_reserve(ws, va, size) */
   return 0;
}

static struct lg1xxv_bo *
stub_bo_create(struct lg1xxv_ws *ws, uint64_t size, uint64_t alignment,
               uint64_t domains, uint64_t flags)
{
   (void)ws; (void)size; (void)alignment; (void)domains; (void)flags;
   /* V1.2: lg1xx_bo_create(ws, size, alignment, domains, flags) */
   return NULL;
}

static void
stub_bo_destroy(struct lg1xxv_bo *bo)
{
   (void)bo;   /* V1.2: lg1xx_bo_destroy(bo) */
}

static void *
stub_bo_map(struct lg1xxv_bo *bo)
{
   (void)bo;   /* V1.2: lg1xx_bo_map(bo) */
   return NULL;
}

static void
stub_bo_unmap(struct lg1xxv_bo *bo)
{
   (void)bo;   /* V1.2: lg1xx_bo_unmap(bo) */
}

static uint64_t
stub_bo_va_map(struct lg1xxv_bo *bo, uint64_t va_address, uint64_t offset_in_bo,
               uint64_t map_size, uint32_t flags)
{
   (void)bo; (void)va_address; (void)offset_in_bo; (void)map_size; (void)flags;
   /* V1.2: lg1xx_bo_va_map(bo, va_address, offset_in_bo, map_size, flags) */
   return 0;
}

static uint64_t
stub_bo_va(struct lg1xxv_bo *bo)
{
   (void)bo;   /* V1.2: lg1xx_bo_va(bo) */
   return 0;
}

static struct lg1xxv_ctx *
stub_ctx_create(struct lg1xxv_ws *ws, bool skip_fixed_va)
{
   (void)ws; (void)skip_fixed_va;   /* V1.2: lg1xx_ctx_create(ws, skip_fixed_va) */
   return NULL;
}

static void
stub_ctx_destroy(struct lg1xxv_ctx *ctx)
{
   (void)ctx;   /* V1.2: lg1xx_ctx_destroy(ctx) */
}

static struct lg1xxv_submit *
stub_submit_create(struct lg1xxv_ctx *ctx)
{
   (void)ctx;   /* V1.2: lg1xx_submit_create(ctx) */
   return NULL;
}

static void
stub_submit_destroy(struct lg1xxv_submit *submit)
{
   (void)submit;   /* V1.2: lg1xx_submit_destroy(submit) */
}

static uint64_t
stub_submit_gfx(struct lg1xxv_submit *submit, const uint32_t *ib,
                unsigned num_dw, struct lg1xxv_bo *const *bos, unsigned num_bos)
{
   (void)submit; (void)ib; (void)num_dw; (void)bos; (void)num_bos;
   /* V1.2: lg1xx_submit_gfx_sync(submit, ib, num_dw, bos, num_bos, NULL) */
   return 0;
}

static uint64_t
stub_submit_gfx_sync(struct lg1xxv_submit *submit, const uint32_t *ib,
                     unsigned num_dw, struct lg1xxv_bo *const *bos,
                     unsigned num_bos, const struct lg1xxv_submit_sync *sync)
{
   (void)submit; (void)ib; (void)num_dw; (void)bos; (void)num_bos; (void)sync;
   /* V1.3: lg1xx_submit_gfx_sync(submit, ib, num_dw, bos, num_bos, sync) */
   return 0;
}

static int
stub_syncobj_create(struct lg1xxv_ws *ws, uint32_t flags)
{
   (void)ws; (void)flags;   /* V1.3: lg1xx_syncobj_create(ws, flags) */
   return -1;
}

static void
stub_syncobj_destroy(struct lg1xxv_ws *ws, uint32_t handle)
{
   (void)ws; (void)handle;   /* V1.3: lg1xx_syncobj_destroy(ws, handle) */
}

static int
stub_ws_fd(struct lg1xxv_ws *ws)
{
   (void)ws;   /* V1.3: lg1xx_winsys_get_fd(ws) */
   return -1;
}

static struct lg1xxv_fence *
stub_fence_create(struct lg1xxv_ctx *ctx, uint64_t seq)
{
   (void)ctx; (void)seq;   /* V1.2: lg1xx_fence_create(ctx, seq) */
   return NULL;
}

static void
stub_fence_destroy(struct lg1xxv_fence *fence)
{
   (void)fence;   /* V1.2: lg1xx_fence_destroy(fence) */
}

static bool
stub_fence_wait(struct lg1xxv_fence *fence, uint64_t timeout_ns)
{
   (void)fence; (void)timeout_ns;   /* V1.2: lg1xx_fence_wait(fence, timeout_ns) */
   return false;
}

/* ---- the one static stub table ----------------------------------------- */

static const struct lg1xxv_winsys lg1xxv_winsys_stub_table = {
   .ws_create      = stub_ws_create,
   .ws_destroy     = stub_ws_destroy,
   .va_alloc       = stub_va_alloc,
   .va_reserve     = stub_va_reserve,
   .bo_create      = stub_bo_create,
   .bo_destroy     = stub_bo_destroy,
   .bo_map         = stub_bo_map,
   .bo_unmap       = stub_bo_unmap,
   .bo_va_map      = stub_bo_va_map,
   .bo_va          = stub_bo_va,
   .ctx_create     = stub_ctx_create,
   .ctx_destroy    = stub_ctx_destroy,
   .submit_create  = stub_submit_create,
   .submit_destroy = stub_submit_destroy,
   .submit_gfx     = stub_submit_gfx,
   .submit_gfx_sync = stub_submit_gfx_sync,
   .syncobj_create  = stub_syncobj_create,
   .syncobj_destroy = stub_syncobj_destroy,
   .ws_fd           = stub_ws_fd,
   .fence_create   = stub_fence_create,
   .fence_destroy  = stub_fence_destroy,
   .fence_wait     = stub_fence_wait,
};

const struct lg1xxv_winsys *
lg1xxv_winsys_stub(void)
{
   return &lg1xxv_winsys_stub_table;
}

/* ------------------------------------------------------------------ */
/* V1.2: REAL forwarding table -> src/gallium/winsys/lg1xx/drm/...    */
/* ------------------------------------------------------------------ */

/* Each entry is a pure type-compatible cast between the lg1xxv opaque tag and
 * the lg1xx opaque tag (both are forward-declared `struct ...;`, so the casts
 * carry zero behaviour — the shapes are copied verbatim from lg1xx_winsys.h). */

static struct lg1xxv_ws *
real_ws_create(int fd)
{
   return (struct lg1xxv_ws *)lg1xx_winsys_create(fd);
}

static void
real_ws_destroy(struct lg1xxv_ws *ws)
{
   lg1xx_winsys_destroy((struct lg1xx_winsys *)ws);
}

static uint64_t
real_va_alloc(struct lg1xxv_ws *ws, uint64_t size)
{
   return lg1xx_winsys_va_alloc((struct lg1xx_winsys *)ws, size);
}

static uint64_t
real_va_reserve(struct lg1xxv_ws *ws, uint64_t va, uint64_t size)
{
   return lg1xx_winsys_va_reserve((struct lg1xx_winsys *)ws, va, size);
}

static struct lg1xxv_bo *
real_bo_create(struct lg1xxv_ws *ws, uint64_t size, uint64_t alignment,
               uint64_t domains, uint64_t flags)
{
   return (struct lg1xxv_bo *)lg1xx_bo_create((struct lg1xx_winsys *)ws,
                                              size, alignment, domains, flags);
}

static void
real_bo_destroy(struct lg1xxv_bo *bo)
{
   lg1xx_bo_destroy((struct lg1xx_bo *)bo);
}

static void *
real_bo_map(struct lg1xxv_bo *bo)
{
   return lg1xx_bo_map((struct lg1xx_bo *)bo);
}

static void
real_bo_unmap(struct lg1xxv_bo *bo)
{
   lg1xx_bo_unmap((struct lg1xx_bo *)bo);
}

static uint64_t
real_bo_va_map(struct lg1xxv_bo *bo, uint64_t va_address, uint64_t offset_in_bo,
               uint64_t map_size, uint32_t flags)
{
   return lg1xx_bo_va_map((struct lg1xx_bo *)bo, va_address, offset_in_bo,
                          map_size, flags);
}

static uint64_t
real_bo_va(struct lg1xxv_bo *bo)
{
   return lg1xx_bo_va((struct lg1xx_bo *)bo);
}

static struct lg1xxv_ctx *
real_ctx_create(struct lg1xxv_ws *ws, bool skip_fixed_va)
{
   return (struct lg1xxv_ctx *)lg1xx_ctx_create((struct lg1xx_winsys *)ws,
                                                 skip_fixed_va);
}

static void
real_ctx_destroy(struct lg1xxv_ctx *ctx)
{
   lg1xx_ctx_destroy((struct lg1xx_ctx *)ctx);
}

static struct lg1xxv_submit *
real_submit_create(struct lg1xxv_ctx *ctx)
{
   return (struct lg1xxv_submit *)lg1xx_submit_create((struct lg1xx_ctx *)ctx);
}

static void
real_submit_destroy(struct lg1xxv_submit *submit)
{
   lg1xx_submit_destroy((struct lg1xx_submit *)submit);
}

static uint64_t
real_submit_gfx(struct lg1xxv_submit *submit, const uint32_t *ib,
                unsigned num_dw, struct lg1xxv_bo *const *bos, unsigned num_bos)
{
   /* V1.2 == lg1xx_submit_gfx_pending with no pending syncobjs (the 5-line
    * wrapper body reduces to lg1xx_submit_gfx_sync(..., NULL)); the syncobj
    * IN/OUT args stay NULL until the V1.x semaphore work. */
   return lg1xx_submit_gfx_sync((struct lg1xx_submit *)submit, ib, num_dw,
                                (struct lg1xx_bo *const *)(void *)bos,
                                num_bos, NULL);
}

static uint64_t
real_submit_gfx_sync(struct lg1xxv_submit *submit, const uint32_t *ib,
                     unsigned num_dw, struct lg1xxv_bo *const *bos,
                     unsigned num_bos, const struct lg1xxv_submit_sync *sync)
{
   /* V1.3: the SYNCOBJ_IN/OUT args are forwarded verbatim — the binary
    * semaphore path of vkQueueSubmit maps 1:1 onto lg1xx_submit_gfx_sync. */
   return lg1xx_submit_gfx_sync((struct lg1xx_submit *)submit, ib, num_dw,
                                (struct lg1xx_bo *const *)(void *)bos,
                                num_bos,
                                (const struct lg1xx_submit_sync *)sync);
}

static int
real_syncobj_create(struct lg1xxv_ws *ws, uint32_t flags)
{
   return lg1xx_syncobj_create((struct lg1xx_winsys *)ws, flags);
}

static void
real_syncobj_destroy(struct lg1xxv_ws *ws, uint32_t handle)
{
   lg1xx_syncobj_destroy((struct lg1xx_winsys *)ws, handle);
}

static int
real_ws_fd(struct lg1xxv_ws *ws)
{
   return lg1xx_winsys_get_fd((struct lg1xx_winsys *)ws);
}

static struct lg1xxv_fence *
real_fence_create(struct lg1xxv_ctx *ctx, uint64_t seq)
{
   return (struct lg1xxv_fence *)lg1xx_fence_create((struct lg1xx_ctx *)ctx, seq);
}

static void
real_fence_destroy(struct lg1xxv_fence *fence)
{
   lg1xx_fence_destroy((struct lg1xx_fence *)fence);
}

static bool
real_fence_wait(struct lg1xxv_fence *fence, uint64_t timeout_ns)
{
   return lg1xx_fence_wait((struct lg1xx_fence *)fence, timeout_ns);
}

static const struct lg1xxv_winsys lg1xxv_winsys_real_table = {
   .ws_create      = real_ws_create,
   .ws_destroy     = real_ws_destroy,
   .va_alloc       = real_va_alloc,
   .va_reserve     = real_va_reserve,
   .bo_create      = real_bo_create,
   .bo_destroy     = real_bo_destroy,
   .bo_map         = real_bo_map,
   .bo_unmap       = real_bo_unmap,
   .bo_va_map      = real_bo_va_map,
   .bo_va          = real_bo_va,
   .ctx_create     = real_ctx_create,
   .ctx_destroy    = real_ctx_destroy,
   .submit_create  = real_submit_create,
   .submit_destroy = real_submit_destroy,
   .submit_gfx     = real_submit_gfx,
   .submit_gfx_sync = real_submit_gfx_sync,
   .syncobj_create  = real_syncobj_create,
   .syncobj_destroy = real_syncobj_destroy,
   .ws_fd           = real_ws_fd,
   .fence_create   = real_fence_create,
   .fence_destroy  = real_fence_destroy,
   .fence_wait     = real_fence_wait,
};

const struct lg1xxv_winsys *
lg1xxv_winsys_real(void)
{
   return &lg1xxv_winsys_real_table;
}
