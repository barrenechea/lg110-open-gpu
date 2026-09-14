/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * Self-contained winsys for the loonggpu (gsgpu) kernel DRM driver.
 *
 * Unlike the amdgpu/radeon winsys this does NOT depend on an external
 * libdrm_<driver>; all ioctls (GEM_CREATE / GEM_MMAP / GEM_VA / CTX /
 * BO_LIST / CS / WAIT_CS / GEM_WAIT_IDLE / INFO) are wrapped directly
 * against the kernel uapi header in include/drm-uapi/loonggpu_drm.h.
 *
 * The ioctl call sequences mirror tools/drm/abi_submit.c (already
 * verified on real hardware): 16 KiB GPU pages, VA base 0x100000,
 * IB chunk length_dw = sizeof(struct)/4, fence BO == PAGE_SIZE.
 */

#ifndef LG1XX_WINSYS_H
#define LG1XX_WINSYS_H

#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* GEM memory domains (mirror loonggpu_drm.h, so the driver does not need to
 * include the kernel uapi header directly). */
#define LG1XX_GEM_DOMAIN_GTT   0x2
#define LG1XX_GEM_DOMAIN_VRAM  0x4

/* GEM_VA mapping flags (mirror LOONGGPU_VM_PAGE_*). */
#define LG1XX_VM_PAGE_READABLE   0x2   /* (1 << 1) */
#define LG1XX_VM_PAGE_WRITEABLE  0x4   /* (1 << 2) */
#define LG1XX_VM_PAGE_EXECUTABLE 0x8   /* (1 << 3) */

struct lg1xx_winsys;
struct lg1xx_bo;
struct lg1xx_ctx;
struct lg1xx_cs;
struct lg1xx_fence;
struct lg1xx_submit;

/* ------------------------------------------------------------------ */
/* GPU / device info read once at winsys creation                     */
/* ------------------------------------------------------------------ */

struct lg1xx_device_info {
   /* From LOONGGPU_INFO_DEV_INFO */
   uint32_t device_id;
   uint32_t family;
   uint32_t num_shader_engines;
   uint32_t num_shader_arrays_per_engine;
   uint32_t gpu_counter_freq;      /* kHz */
   uint32_t cu_active_number;
   uint32_t enabled_rb_pipes_mask;
   uint32_t num_rb_pipes;
   uint32_t num_hw_gfx_contexts;
   uint64_t virtual_address_offset;
   uint64_t virtual_address_max;
   uint64_t high_va_offset;        /* high-segment VA base (0x1_ region) */
   uint64_t high_va_max;           /* high-segment VA ceiling */
   uint32_t virtual_address_alignment;
   uint32_t gart_page_size;
   uint32_t wave_front_size;
   uint32_t num_shader_visible_vgprs;
   uint32_t num_cu_per_sh;
   uint32_t num_tcc_blocks;

   /* From LOONGGPU_INFO_HW_IP_INFO (gfx ring) */
   uint32_t gfx_ib_start_alignment;
   uint32_t gfx_ib_size_alignment;
   uint32_t gfx_available_rings;

   /* From LOONGGPU_INFO_VRAM_GTT */
   uint64_t vram_size;
   uint64_t vram_cpu_accessible_size;
   uint64_t gtt_size;

   bool accel_working;
   bool dev_info_valid;
};

/* ------------------------------------------------------------------ */
/* winsys                                                             */
/* ------------------------------------------------------------------ */

struct lg1xx_winsys *lg1xx_winsys_create(int fd);
void lg1xx_winsys_destroy(struct lg1xx_winsys *ws);
int lg1xx_winsys_fd(struct lg1xx_winsys *ws);
int lg1xx_winsys_get_fd(struct lg1xx_winsys *ws);
const struct lg1xx_device_info *
lg1xx_winsys_get_device_info(struct lg1xx_winsys *ws);

/* §47: reserve a dedicated VMID for this fd's VM (DRM_LOONGGPU_VM
 * LOONGGPU_VM_OP_RESERVE_VMID). Mirrors what Xorg(card0) does so its context
 * gets a persistent vmid. Idempotent. Returns 0 on success. */
int lg1xx_winsys_reserve_vmid(struct lg1xx_winsys *ws);

/* §55 VMID 泄漏修复: 显式释放该 fd 的 reserved VMID (DRM_LOONGGPU_VM
 * LOONGGPU_VM_OP_UNRESERVE_VMID)。内核 loonggpu_vmid_free_reserved 幂等
 * (vm->reserved_vmid 为空即 no-op)，故重复调用无害。best-effort: 失败仅打印，
 * 不致命 (teardown 路径)。 */
void lg1xx_winsys_unreserve_vmid(struct lg1xx_winsys *ws);

/* M1/C3: allocate a GPU virtual address from the interval VA manager
 * (16 KiB aligned, high window preferred). Returns 0 on exhaustion. */
uint64_t lg1xx_winsys_va_alloc(struct lg1xx_winsys *ws, uint64_t size);

/* M1/C3: reserve a fixed VA range [va, va + size) (16 KiB aligned). For the
 * ring BO (192 KiB = 0x30000, §75) and the 0x1050xxxx fixed-VA family.
 * Returns va on success, 0 if it conflicts / is unaligned / falls in the hole. */
uint64_t lg1xx_winsys_va_reserve(struct lg1xx_winsys *ws, uint64_t va,
                                 uint64_t size);

/* ------------------------------------------------------------------ */
/* buffer object (GEM_CREATE / GEM_MMAP / mmap / GEM_VA)              */
/* ------------------------------------------------------------------ */

struct lg1xx_bo *lg1xx_bo_create(struct lg1xx_winsys *ws,
                                 uint64_t size,
                                 uint64_t alignment,
                                 uint64_t domains,
                                 uint64_t flags);
void lg1xx_bo_destroy(struct lg1xx_bo *bo);
void lg1xx_bo_reference(struct lg1xx_bo **dst, struct lg1xx_bo *src);

uint32_t lg1xx_bo_handle(struct lg1xx_bo *bo);
uint64_t lg1xx_bo_size(struct lg1xx_bo *bo);
struct lg1xx_winsys *lg1xx_bo_winsys(struct lg1xx_bo *bo);

/* Map the BO for CPU access. Returns MAP_FAILED on error. */
void *lg1xx_bo_map(struct lg1xx_bo *bo);
void lg1xx_bo_unmap(struct lg1xx_bo *bo);

/* §41: fresh mmap at a NEW address (bypasses bo->map cache). Returns a mapping
 * that the caller must munmap() itself, or MAP_FAILED on error. Used to test
 * whether bo->map is serving stale cache. */
void *lg1xx_bo_map_fresh(struct lg1xx_bo *bo);

/* Map a region of the BO into GPU virtual address space (GEM_VA MAP).
 * Returns the resulting GPU VA, or 0 on error. */
uint64_t lg1xx_bo_va_map(struct lg1xx_bo *bo,
                         uint64_t va_address,
                         uint64_t offset_in_bo,
                         uint64_t map_size,
                         uint32_t flags);
void lg1xx_bo_va_unmap(struct lg1xx_bo *bo, uint64_t va_address);

/* C3b: read back the BO's current GPU VA (the value last set by a successful
 * lg1xx_bo_va_map), or 0 if the BO is not VA-mapped. The resource layer caches
 * this at lg1xx_resource_create so lg1xx_fill_vbo/lg1xx_fill_cbuf can resolve
 * resource→bo→VA without touching the private bo->va field. */
uint64_t lg1xx_bo_va(struct lg1xx_bo *bo);

/* GEM_WAIT_IDLE on the BO. timeout is absolute ns. Returns status. */
int lg1xx_bo_wait_idle(struct lg1xx_bo *bo, uint64_t timeout_ns);

/* §62: set GEM_METADATA tiling_info (closed-source sets 0x601002 on the CB). */
int lg1xx_bo_set_metadata(struct lg1xx_bo *bo, uint64_t tiling_info);

/* PORT-META: 逐位等价于 libldrm / libdrm_gsgpu 的 `gsgpu_bo_set_metadata`
 * （refs/libdrm-gsgpu/gsgpu/gsgpu_bo.c:103-124；闭源
 *  refs/closed/re-t3/libldrm.so@0x3ab0 反汇编与之一致），**包含**
 * `size_metadata > 256 ⇒ 在 ioctl 之前返回 -EINVAL` 这道前置校验
 * （libldrm.so@0x3b0c `bltu 256,size` → 0x3b80 `li.w $a0,-22`）。
 * 既有 lg1xx_bo_set_metadata() = (flags=0, size=0, umd=NULL) 的别名，
 * 对外发出的 ioctl 字节流与旧实现逐字节相同。 */
int lg1xx_bo_set_metadata_full(struct lg1xx_bo *bo, uint64_t flags,
                               uint64_t tiling_info, uint32_t size_metadata,
                               const uint32_t *umd_metadata);

/* Prime fd export/import. lg1xx_bo_export_fd exports a dmabuf fd via
 * DRM_IOCTL_PRIME_HANDLE_TO_FD (returns fd >= 0, or -1 on failure);
 * lg1xx_bo_import_fd imports a dmabuf fd via DRM_IOCTL_PRIME_FD_TO_HANDLE. */
int lg1xx_bo_export_fd(struct lg1xx_bo *bo);
struct lg1xx_bo *lg1xx_bo_import_fd(struct lg1xx_winsys *ws, int fd);

/* Wrap an already-valid GEM handle (DRI2 flink / shared) as a BO. */
struct lg1xx_bo *lg1xx_bo_from_handle(struct lg1xx_winsys *ws, uint32_t handle);

/* ------------------------------------------------------------------ */
/* buffer metadata / enumeration (M3 G5 / R6)                         */
/* ------------------------------------------------------------------ */

/* M3/G5: creation info of a BO, returned by lg1xx_bo_query_info (mirrors the
 * kernel's struct drm_loonggpu_gem_create_in, loonggpu_drm.h). `size` is the
 * authoritative allocation size — the value lg1xx_bo_import_fd backfills into
 * bo->size so an imported dmabuf can be GEM_VA-mapped and util_resource_size'd. */
struct lg1xx_bo_info {
   uint64_t size;
   uint64_t alignment;
   uint64_t domains;
   uint64_t flags;
};

/* M3/G5: query a BO's creation info via DRM_IOCTL_LOONGGPU_GEM_OP
 * (LOONGGPU_GEM_OP_GET_GEM_CREATE_INFO). The kernel copies the create_in struct
 * to a user pointer (gem.c:762-774), so this wraps that indirection. Returns 0
 * on success and fills *info, or a negative errno on failure. */
int lg1xx_bo_query_info(struct lg1xx_bo *bo, struct lg1xx_bo_info *info);

/* M3/R6: read a BO's tiling flags via DRM_IOCTL_LOONGGPU_GEM_METADATA
 * (LOONGGPU_GEM_METADATA_OP_GET_METADATA). The low bits encode the surface mode
 * (LINEAR=1 / TILED4=2 / TILED8=3 per 开源DDX_gsgpu调研.md §5.3); the raw value
 * feeds the DRM_FORMAT_MOD_* negotiation in query_dmabuf_modifiers /
 * resource_get_param(MODIFIER). Returns 0 and fills *tiling_info, or a negative
 * errno on failure. */
int lg1xx_bo_get_tiling(struct lg1xx_bo *bo, uint64_t *tiling_info);

/* ------------------------------------------------------------------ */
/* context (CTX ALLOC / FREE)                                         */
/* ------------------------------------------------------------------ */

struct lg1xx_ctx *lg1xx_ctx_create(struct lg1xx_winsys *ws, bool skip_fixed_va);
/* skip_fixed_va: dummy ctx（不提交，闭源 ctx1 同款）用 first-fit ring VA，
 * 把固定 VA（0x101060000/0x101090000，§75 硬约束）留给真正的渲染 ctx。 */
void lg1xx_ctx_destroy(struct lg1xx_ctx *ctx);
uint32_t lg1xx_ctx_id(struct lg1xx_ctx *ctx);
struct lg1xx_winsys *lg1xx_ctx_winsys(struct lg1xx_ctx *ctx);

/* §71: 上下文级共享 bo_list（对齐闭源 winsys：一次 CREATE，复用全部 CS）。
 * 调用方在创建完全部 BO 后，先逐个 lg1xx_ctx_bo_list_add 注册，再
 * lg1xx_ctx_bo_list_create 一次性 CREATE；之后 CS flush 自动复用该 handle。 */
void lg1xx_ctx_bo_list_add(struct lg1xx_ctx *ctx, struct lg1xx_bo *bo);
uint32_t lg1xx_ctx_bo_list_create(struct lg1xx_ctx *ctx);

/* ------------------------------------------------------------------ */
/* fence (WAIT_CS)                                                    */
/* ------------------------------------------------------------------ */

/* A fence wraps a (ctx, ring, seq) triple. seq 0 means "already done". */
struct lg1xx_fence *lg1xx_fence_create(struct lg1xx_ctx *ctx, uint64_t seq);
void lg1xx_fence_destroy(struct lg1xx_fence *fence);
void lg1xx_fence_reference(struct lg1xx_fence **dst, struct lg1xx_fence *src);

/* M2 §5.2: wrap the most recent successful submit's (ctx_id, ip_type, seq) in a
 * fence. This lets a context that never submitted (e.g. the gbm readback
 * context, whose per-context last_seq==0) WAIT_CS on the renderer's real fence
 * — the same (ctx_id, seq) the submit returned. Returns NULL when no submit has
 * been recorded yet (or ws is NULL). The returned fence must be released with
 * lg1xx_fence_destroy(). */
struct lg1xx_fence *lg1xx_winsys_last_submit_fence(struct lg1xx_winsys *ws);

/* Set the target ring (LOONGGPU_HW_IP_GFX/DMA) for this fence's WAIT_CS.
 * Defaults to GFX. */
void lg1xx_fence_set_ip_type(struct lg1xx_fence *fence, uint32_t ip_type);

/* Wait for the fence. timeout_ns is an absolute CLOCK_MONOTONIC deadline, or
 * UINT64_MAX for infinite (convert a relative timeout first with
 * os_time_get_absolute_timeout()). A seq==0 fence ("never submitted") is
 * already signalled and returns true without issuing WAIT_CS. Returns true if
 * signalled. (0 is treated as a 3s-from-now default deadline, an internal
 * convenience; callers should pass an explicit absolute deadline.) */
bool lg1xx_fence_wait(struct lg1xx_fence *fence, uint64_t timeout_ns);

/* T-READ-WAIT: absolute CLOCK_MONOTONIC deadline for the readback waits in
 * lg1xx_context.c (lg1xx_bo_map_for_read / lg1xx_transfer_map PIPE_MAP_READ).
 * LG1XX_READ_WAIT_MS overrides the timeout in ms; unset == 3000 ms, i.e. the
 * same value the call sites used to compute inline. LG1XX_WAIT_TRACE=1 makes
 * lg1xx_fence_wait / lg1xx_bo_wait_idle time and count themselves (see
 * lg1xx_winsys.c); unset => no output and no timing reads. */
uint64_t lg1xx_read_wait_deadline_ns(void);

/* §D1: return the submission seq this fence wraps (0 == "already signalled" /
 * never submitted). The screen's fence_finish and the unit test correlate a
 * fence against the seq returned by lg1xx_cs_flush(); WAIT_CS uses it as the
 * submit handle. */
uint64_t lg1xx_fence_get_seq(const struct lg1xx_fence *fence);

/* §D3: export this fence as a sync_file fd via DRM_IOCTL_LOONGGPU_FENCE_TO_HANDLE
 * (LOONGGPU_FENCE_TO_HANDLE_GET_SYNC_FILE_FD). The fence is identified by the
 * full (ctx_id, ip_type, ip_instance=0, ring=0, seq_no) tuple. A seq==0 fence
 * ("never submitted" == already signalled) is exported as an immediately
 * signalled eventfd stand-in (see lg1xx_winsys_export_signalled_sync_file).
 * Returns a valid fd on success, or -1 on failure. */
int lg1xx_fence_export_sync_file(struct lg1xx_fence *fence);

/* §D3: return an already-signalled sync_file fd. The loonggpu kernel sets
 * DRIVER_SYNCOBJ, so the DRM core registers the SYNCOBJ_* ioctls; this mints a
 * SIGNALED drm_syncobj and exports it as a real sync_file fd (mirrors the closed
 * gsgpu_export_signalled_sync_file, winsys slot +0x198 / decomp
 * FUN_ram_0029c4e8). The fd is importable as a kernel fence. */
int lg1xx_winsys_export_signalled_sync_file(struct lg1xx_winsys *ws);

/* ------------------------------------------------------------------ */
/* syncobj / sync_file bridge (M3 G8: cross-process GPU wait/signal)  */
/* ------------------------------------------------------------------ */

/* Export a fence as a drm_syncobj HANDLE (FENCE_TO_HANDLE GET_SYNCOBJ). The
 * returned handle is file-private to this ws's drm file and can be fed to the
 * SYNCOBJ_IN/OUT CS chunks; release it with lg1xx_syncobj_destroy. A seq==0
 * fence ("already signalled") returns a freshly-minted SIGNALED syncobj via the
 * DRM core (lg1xx_syncobj_create). Returns handle >= 0, or -1 on failure. */
int lg1xx_fence_export_syncobj(struct lg1xx_fence *fence);

/* Export a fence as a syncobj FD (FENCE_TO_HANDLE GET_SYNCOBJ_FD). The fd can
 * be passed across processes and re-imported with lg1xx_syncobj_import_sync_file
 * (for syncobj) or by any DRM driver (for sync_file). A seq==0 fence returns a
 * SIGNALED syncobj fd. Returns fd >= 0, or -1 on failure. */
int lg1xx_fence_export_syncobj_fd(struct lg1xx_fence *fence);

/* Create a drm_syncobj via the DRM core (DRM_IOCTL_SYNCOBJ_CREATE). `flags`
 * may include DRM_SYNCOBJ_CREATE_SIGNALED. Returns handle >= 0, or -1 if the
 * core ioctl is unavailable (the E-experiment that decides whether the GPU
 * SYNCOBJ_IN wait path is usable, see report §已知未知 U2). */
int lg1xx_syncobj_create(struct lg1xx_winsys *ws, uint32_t flags);

/* Destroy a drm_syncobj handle (DRM_IOCTL_SYNCOBJ_DESTROY). */
void lg1xx_syncobj_destroy(struct lg1xx_winsys *ws, uint32_t handle);

/* Import an external sync_file fd into a drm_syncobj handle
 * (DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE + IMPORT_SYNC_FILE). The handle can then be
 * passed to lg1xx_submit_gfx_sync's syncobj_in to make THIS GPU wait on an
 * external (cross-process / cross-driver) fence. Returns handle >= 0, or -1. */
int lg1xx_syncobj_import_sync_file(struct lg1xx_winsys *ws, int sync_file_fd);

/* Export a drm_syncobj handle as a sync_file fd
 * (DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD + EXPORT_SYNC_FILE). Returns fd >= 0, or -1. */
int lg1xx_syncobj_export_sync_file(struct lg1xx_winsys *ws, uint32_t handle);

/* ------------------------------------------------------------------ */
/* command stream (BO_LIST + CS submit)                               */
/* ------------------------------------------------------------------ */

struct lg1xx_cs *lg1xx_cs_create(struct lg1xx_winsys *ws,
                                 struct lg1xx_ctx *ctx);
void lg1xx_cs_destroy(struct lg1xx_cs *cs);

/* Append a dword to the IB under construction. Returns false on overflow. */
bool lg1xx_cs_add_dword(struct lg1xx_cs *cs, uint32_t dword);

/* Add a BO to the residency list for this submission. */
void lg1xx_cs_add_bo(struct lg1xx_cs *cs, struct lg1xx_bo *bo);

/* Select the target ring for the next flush: LOONGGPU_HW_IP_GFX(0) or
 * LOONGGPU_HW_IP_DMA(2) (xdma ring). Defaults to GFX. */
void lg1xx_cs_set_ip_type(struct lg1xx_cs *cs, uint32_t ip_type);

/* Set the IB chunk flags (LOONGGPU_IB_FLAG_*) for the next flush. Defaults to 0.
 * E.g. LOONGGPU_IB_FLAG_TC_WB_NOT_INVALIDATE (1<<3) requests the fence to do an
 * L2 writeback without invalidating shader caches. */
void lg1xx_cs_set_ib_flags(struct lg1xx_cs *cs, uint32_t flags);

/* §58: set the FENCE chunk offset (闭源 XDMA CS 用 16, DRAW CS 用 0). */
void lg1xx_cs_set_fence_offset(struct lg1xx_cs *cs, uint32_t offset);

/* Submit the IB + a FENCE chunk (user fence BO). Returns the submission
 * sequence (>=1), or 0 on failure. Never blocks. */
uint64_t lg1xx_cs_flush(struct lg1xx_cs *cs);

/* Number of dwords currently in the IB. */
unsigned lg1xx_cs_used_dw(struct lg1xx_cs *cs);

/* Read the 64-bit submission seq the GPU wrote into the fence BO (0 if the
 * submission has not executed yet). */
uint64_t lg1xx_cs_read_fence(struct lg1xx_cs *cs);

/* ------------------------------------------------------------------ */
/* submit container (C1)                                              */
/* ------------------------------------------------------------------ */

/* Per-context submit container. It owns nothing: it borrows the ctx's shared
 * submission resources (the shared bo_list handle, the shared fence BO and the
 * dedicated GFX/DMA ring BOs, all created once in lg1xx_ctx_create) so that the
 * builder submit path and the LG1XX_REPLICA path submit through the SAME
 * container. Submitting refreshes the shared bo_list with CREATE-once +
 * UPDATE-each-submit (not CREATE/DESTROY per submission), and the FENCE chunk
 * targets the shared fence BO at offset 0 (GFX) / 16 (DMA), matching the M0b
 * replica recipe (CS#1=DMA off16, CS#2=GFX off0). */
struct lg1xx_submit *lg1xx_submit_create(struct lg1xx_ctx *ctx);
void lg1xx_submit_destroy(struct lg1xx_submit *submit);

/* Submit a pre-built IB (num_dw dwords) on the GFX ring (dedicated ring BO at
 * its fixed VA). bos/num_bos is the per-submit residency list — the render BOs
 * referenced by the IB; the shared ring/fence BOs are added automatically.
 * The fence chunk uses the shared fence BO at offset 0 (GFX). Returns the
 * submission seq (>=1) or 0 on failure. */
uint64_t lg1xx_submit_gfx(struct lg1xx_submit *submit,
                          const uint32_t *ib, unsigned num_dw,
                          struct lg1xx_bo *const *bos, unsigned num_bos);

/* M3/G9: optional per-submit syncobj dependencies, appended to the CS chunk
 * list as SYNCOBJ_IN (GPU waits on these syncobjs before executing) and
 * SYNCOBJ_OUT (GPU signals these syncobjs on completion). Each entry is a
 * drm_syncobj handle obtained from lg1xx_fence_export_syncobj /
 * lg1xx_syncobj_create / lg1xx_syncobj_import_sync_file. Both arrays are read
 * synchronously by the ioctl, so the caller only needs to keep them alive for
 * the duration of the call. */
struct lg1xx_submit_sync {
   const uint32_t *syncobj_in;    unsigned num_syncobj_in;
   const uint32_t *syncobj_out;   unsigned num_syncobj_out;
};

/* Submit a pre-built IB on the GFX ring with optional SYNCOBJ_IN/OUT chunks
 * (`sync` may be NULL). Identical to lg1xx_submit_gfx otherwise. Returns the
 * submission seq (>=1) or 0 on failure. */
uint64_t lg1xx_submit_gfx_sync(struct lg1xx_submit *submit,
                               const uint32_t *ib, unsigned num_dw,
                               struct lg1xx_bo *const *bos, unsigned num_bos,
                               const struct lg1xx_submit_sync *sync);

/* Submit a pre-built IB on the XDMA (DMA) ring. Identical to lg1xx_submit_gfx
 * except it targets the DMA ring BO and the fence chunk offset 16 (DMA),
 * matching the M0b XDMA CS#1 recipe. */
uint64_t lg1xx_submit_xdma(struct lg1xx_submit *submit,
                           const uint32_t *ib, unsigned num_dw,
                           struct lg1xx_bo *const *bos, unsigned num_bos);

/* Read the 64-bit submission seq the GPU wrote into the shared fence BO for the
 * given ring (LOONGGPU_HW_IP_GFX -> offset 0, LOONGGPU_HW_IP_DMA -> offset 16).
 * Returns 0 if the submission has not executed yet. */
uint64_t lg1xx_submit_read_fence(struct lg1xx_submit *submit, uint32_t ip_type);

/* The submission seq of the most recent lg1xx_submit_gfx/xdma call (0 = nothing
 * submitted yet). D1 uses this to wrap a fence on flush. */
uint64_t lg1xx_submit_last_seq(struct lg1xx_submit *submit);

#ifdef __cplusplus
}
#endif

#endif /* LG1XX_WINSYS_H */
