/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * Self-contained ioctl layer for the loonggpu (gsgpu) kernel DRM driver.
 * ioctl call sequences mirror tools/drm/abi_submit.c (verified on hw).
 *
 * This file has NO dependency on the gallium driver; it only exposes the
 * lg1xx_bo / lg1xx_ctx / lg1xx_fence / lg1xx_cs objects. The gallium screen
 * consumes this interface; the thin wrapper (lg1xx_drm_winsys.c) glues the
 * two together by calling lg1xx_screen_create().
 */

#include <errno.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h> /* T-VA-FREE */
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h> /* C1 (LG1XX_VA_MGR_SHARED) */
#include <unistd.h>

#include "drm-uapi/loonggpu_drm.h"
#include "util/u_memory.h"
#include "util/u_math.h"
#include "util/os_time.h"
#include "util/simple_mtx.h" /* C1 (LG1XX_VA_MGR_SHARED) */

#include "lg1xx_winsys.h"
#include "lg1xx_vamgr.h"

/* §40(v2): high-segment VA base FALLBACK (used only if the kernel reports
 * high_va_offset == 0). The real base comes from DEV_INFO high_va_offset; the
 * CP cannot fetch the IB from the low segment, so all va_alloc'd BOs (arena,
 * IB, ...) must land in the 0x1_ (base_hi=1) range. */
#define LG1XX_VA_BASE 0x100000000ull

/* ------------------------------------------------------------------ */
/* small helpers                                                      */
/* ------------------------------------------------------------------ */

static uint64_t
now_ns(void)
{
   return os_time_get_nano();
}

static int
lg1xx_ioctl(int fd, unsigned long request, void *arg)
{
   int r;

   do {
      r = ioctl(fd, request, arg);
   } while (r == -1 && (errno == EINTR || errno == EAGAIN));

   return r;
}

/* ------------------------------------------------------------------ */
/* T-WAIT-TRACE (A) + T-READ-WAIT (B) — default off / default 3000 ms  */
/*                                                                     */
/* A: LG1XX_WAIT_TRACE=1 times and counts the two blocking waits       */
/*    (WAIT_CS in lg1xx_fence_wait, GEM_WAIT_IDLE in lg1xx_bo_wait_idle) */
/*    printing call/took_ms/status per wait, a running SUMMARY every   */
/*    64 waits, and a final SUMMARY from lg1xx_winsys_destroy().       */
/*    Unset / "0" => no timing reads and no output (behaviour identical).*/
/* B: lg1xx_read_wait_deadline_ns() == now_ns()+3000 ms when           */
/*    LG1XX_READ_WAIT_MS is unset, so the three readback call sites in  */
/*    lg1xx_context.c stay byte-identical to their old                */
/*    `os_time_get_nano() + 3000000000ull` literals.                   */
/* The counters are process-wide; both the X server and the clients    */
/* create a single winsys, so that matches the observed lifecycle      */
/* without touching it.                                                */
/* ------------------------------------------------------------------ */
#define LG1XX_WAIT_TRACE_BATCH 64u

struct lg1xx_wait_stat {
   uint64_t calls;
   uint64_t total_ms;
   uint64_t timeouts;
};

static struct lg1xx_wait_stat lg1xx_wait_cs_stat;
static struct lg1xx_wait_stat lg1xx_wait_idle_stat;
static bool lg1xx_wait_trace_seen;

static bool
lg1xx_wait_trace(void)
{
   const char *ev = getenv("LG1XX_WAIT_TRACE");

   if (ev && ev[0] && ev[0] != '0') {
      lg1xx_wait_trace_seen = true;
      return true;
   }
   return false;
}

uint64_t
lg1xx_read_wait_deadline_ns(void)
{
   const char *ev = getenv("LG1XX_READ_WAIT_MS");
   unsigned ms = (ev && ev[0]) ? (unsigned)strtoul(ev, NULL, 0) : 3000u;

   return now_ns() + (uint64_t)ms * 1000000ull;
}

static void
lg1xx_wait_trace_add(struct lg1xx_wait_stat *st, const char *who,
                     uint64_t took_ns, bool signalled)
{
   unsigned long long took_ms = (unsigned long long)(took_ns / 1000000ull);

   st->calls++;
   st->total_ms += took_ms;
   if (!signalled)
      st->timeouts++;

   fprintf(stderr,
           "[wait-trace] %s call=%llu took_ms=%llu status=%s "
           "total_calls=%llu total_ms=%llu timeout_count=%llu\n",
           who, (unsigned long long)st->calls, took_ms,
           signalled ? "signalled" : "timeout",
           (unsigned long long)st->calls,
           (unsigned long long)st->total_ms,
           (unsigned long long)st->timeouts);

   if ((st->calls % LG1XX_WAIT_TRACE_BATCH) == 0u)
      fprintf(stderr,
              "[wait-trace] SUMMARY %s total_calls=%llu total_ms=%llu "
              "timeout_count=%llu\n",
              who, (unsigned long long)st->calls,
              (unsigned long long)st->total_ms,
              (unsigned long long)st->timeouts);
}

static void
lg1xx_wait_trace_dump(const char *who, const struct lg1xx_wait_stat *st)
{
   fprintf(stderr,
           "[wait-trace] SUMMARY %s total_calls=%llu total_ms=%llu "
           "timeout_count=%llu\n",
           who, (unsigned long long)st->calls,
           (unsigned long long)st->total_ms,
           (unsigned long long)st->timeouts);
}

/* ------------------------------------------------------------------ */
/* winsys                                                             */
/* ------------------------------------------------------------------ */

/* C1 (LG1XX_VA_MGR_SHARED) — one interval VA manager per kernel VM, not per
 * screen.
 *
 * The kernel's GEM VA tree is per-fd (`&fpriv->vm`: loonggpu_gem.c:185/219/273,
 * i.e. per open file description), while lg1xx_winsys_create() used to build a
 * fresh lg1xx_vamgr in every call. Two screens created from the SAME fd then
 * both first-fit from high_va_offset (0x100000000) and hand out the SAME VA for
 * two different BOs; the second GEM_VA(MAP) is rejected by the kernel
 * ("bo ... va ... conflict with ...", loonggpu_vm.c:1724, -EINVAL) and our side
 * degrades silently (ring VA => lg1xx_ctx_create failure; resource VA =>
 * `res->va = 0` => preset-BO fallback => silently wrong values). See
 * runs/scratch/vmid-leak/RESULT-va-conflict.md.
 *
 * LG1XX_VA_MGR_SHARED=1 makes the vamgr per-fd with a refcount, so a second
 * winsys created from the same fd reuses the first one's free list. Default off
 * = unchanged (fresh manager per winsys).
 *
 * Key = (caller fd number, st_dev, st_ino, st_rdev). This is deliberately
 * STRICTER than upstream's per-device table (`util_hash_table_create_fd_keys`,
 * util/u_hash_table.c:73-89, compares st_dev/st_ino/st_rdev only): separate
 * opens of the same node keep separate managers here, which is the conservative
 * direction — sharing across distinct opens would only over-reserve VA, never
 * alias two mappings inside one VM. Residual risk, stated rather than hidden: if
 * a caller closes the fd while a screen built from it is still alive and the
 * number is immediately reused for another open of the SAME node, that new
 * winsys would wrongly share. fstat must succeed or the winsys falls back to a
 * private manager. */
struct lg1xx_va_share {
   struct lg1xx_va_share *next;
   struct lg1xx_vamgr *vamgr;
   dev_t dev;
   ino_t ino;
   dev_t rdev;
   int fd;              /* caller-visible fd that created the entry */
   unsigned refcount;
};

/* C1: process-static registry. Winsys creation/destruction can race between
 * threads (glamor + gbm screens), hence the lock. */
static struct lg1xx_va_share *lg1xx_va_shares;
static simple_mtx_t lg1xx_va_shares_lock = SIMPLE_MTX_INITIALIZER;

struct lg1xx_winsys {
   int fd;
   struct lg1xx_device_info info;
   /* M1/C3: interval-based VA manager (replaces the M0b bump cursor). */
   struct lg1xx_vamgr *vamgr;
   /* C1: non-NULL only in LG1XX_VA_MGR_SHARED mode; then `vamgr` aliases
    * va_share->vamgr and the registry owns its lifetime (refcounted). */
   struct lg1xx_va_share *va_share;

   /* M2 §5.2 跨 context 读回：记录最近一次成功提交的 (seq, ctx_id, ip_type)，
    * 在 lg1xx_submit_core 成功返回后更新。跨 context 读回方（gbm_bo_map 经 gbm
    * 按需自建的独立 context，其 ctx->last_seq==0）用它构造带渲染 context ctx_id
    * 的真实 fence，让 WAIT_CS 等渲染 context 的提交（与 lg1xx_cb_read 语义对齐）。
    * 单进程 winsys：普通字段、无锁。seq 是 per-ctx 单调提交号，每次记录的三元组
    * 在写入瞬间自洽；即便并发读到稍旧的一组也只是多等一次已完成提交，语义安全。 */
   uint64_t last_submit_seq;
   uint32_t last_submit_ctx_id;
   uint32_t last_submit_ip_type;
};

/* C1: find-or-create the shared manager for `fd`. Returns NULL (=> the caller
 * builds a private manager, i.e. old behaviour) when fstat fails or on OOM. */
static struct lg1xx_va_share *
lg1xx_va_share_acquire(int fd, uint64_t base, uint64_t size, uint64_t align,
                       uint64_t high_va_offset)
{
   struct lg1xx_va_share *e;
   struct stat st;

   if (fstat(fd, &st) != 0)
      return NULL;

   simple_mtx_lock(&lg1xx_va_shares_lock);
   for (e = lg1xx_va_shares; e; e = e->next) {
      if (e->fd == fd && e->dev == st.st_dev && e->ino == st.st_ino &&
          e->rdev == st.st_rdev) {
         e->refcount++;
         simple_mtx_unlock(&lg1xx_va_shares_lock);
         return e;
      }
   }

   e = calloc(1, sizeof(*e));
   if (e) {
      e->vamgr = lg1xx_vamgr_init(base, size, align, high_va_offset);
      if (!e->vamgr) {
         free(e);
         e = NULL;
      } else {
         e->fd = fd;
         e->dev = st.st_dev;
         e->ino = st.st_ino;
         e->rdev = st.st_rdev;
         e->refcount = 1;
         e->next = lg1xx_va_shares;
         lg1xx_va_shares = e;
      }
   }
   simple_mtx_unlock(&lg1xx_va_shares_lock);

   return e;
}

/* C1: drop one reference; the last one destroys the manager and the entry. */
static void
lg1xx_va_share_release(struct lg1xx_va_share *e)
{
   struct lg1xx_va_share **pp;

   if (!e)
      return;

   simple_mtx_lock(&lg1xx_va_shares_lock);
   if (--e->refcount > 0) {
      simple_mtx_unlock(&lg1xx_va_shares_lock);
      return;
   }
   for (pp = &lg1xx_va_shares; *pp; pp = &(*pp)->next) {
      if (*pp == e) {
         *pp = e->next;
         break;
      }
   }
   simple_mtx_unlock(&lg1xx_va_shares_lock);

   lg1xx_vamgr_destroy(e->vamgr);
   free(e);
}

static bool
lg1xx_query_dev_info(struct lg1xx_winsys *ws)
{
   struct lg1xx_device_info *info = &ws->info;
   struct drm_loonggpu_info dev_arg = {0};
   struct drm_loonggpu_info_device dev = {0};
   struct drm_loonggpu_info hw_arg = {0};
   struct drm_loonggpu_info_hw_ip hwip = {0};
   struct drm_loonggpu_info vram_arg = {0};
   struct drm_loonggpu_info_vram_gtt vram = {0};
   uint32_t accel = 0;

   memset(info, 0, sizeof(*info));

   /* ACCEL_WORKING */
   if (lg1xx_ioctl(ws->fd, DRM_IOCTL_LOONGGPU_INFO, &(struct drm_loonggpu_info){
          .return_pointer = (uintptr_t)&accel,
          .return_size = sizeof(accel),
          .query = LOONGGPU_INFO_ACCEL_WORKING,
       }) == 0) {
      info->accel_working = accel != 0;
   }

   /* DEV_INFO */
   dev_arg.return_pointer = (uintptr_t)&dev;
   dev_arg.return_size = sizeof(dev);
   dev_arg.query = LOONGGPU_INFO_DEV_INFO;
   if (lg1xx_ioctl(ws->fd, DRM_IOCTL_LOONGGPU_INFO, &dev_arg) == 0) {
      info->device_id = dev.device_id;
      info->family = dev.family;
      info->num_shader_engines = dev.num_shader_engines;
      info->num_shader_arrays_per_engine = dev.num_shader_arrays_per_engine;
      info->gpu_counter_freq = dev.gpu_counter_freq;
      info->cu_active_number = dev.cu_active_number;
      info->enabled_rb_pipes_mask = dev.enabled_rb_pipes_mask;
      info->num_rb_pipes = dev.num_rb_pipes;
      info->num_hw_gfx_contexts = dev.num_hw_gfx_contexts;
      info->virtual_address_offset = dev.virtual_address_offset;
      info->virtual_address_max = dev.virtual_address_max;
      info->high_va_offset = dev.high_va_offset;
      info->high_va_max = dev.high_va_max;
      info->virtual_address_alignment = dev.virtual_address_alignment;
      info->gart_page_size = dev.gart_page_size;
      info->wave_front_size = dev.wave_front_size;
      info->num_shader_visible_vgprs = dev.num_shader_visible_vgprs;
      info->num_cu_per_sh = dev.num_cu_per_sh;
      info->num_tcc_blocks = dev.num_tcc_blocks;
      info->dev_info_valid = true;
   }

   /* HW_IP_INFO (gfx) */
   hw_arg.return_pointer = (uintptr_t)&hwip;
   hw_arg.return_size = sizeof(hwip);
   hw_arg.query = LOONGGPU_INFO_HW_IP_INFO;
   hw_arg.query_hw_ip.type = LOONGGPU_HW_IP_GFX;
   hw_arg.query_hw_ip.ip_instance = 0;
   if (lg1xx_ioctl(ws->fd, DRM_IOCTL_LOONGGPU_INFO, &hw_arg) == 0) {
      info->gfx_ib_start_alignment = hwip.ib_start_alignment;
      info->gfx_ib_size_alignment = hwip.ib_size_alignment;
      info->gfx_available_rings = hwip.available_rings;
   }

   /* VRAM_GTT */
   vram_arg.return_pointer = (uintptr_t)&vram;
   vram_arg.return_size = sizeof(vram);
   vram_arg.query = LOONGGPU_INFO_VRAM_GTT;
   if (lg1xx_ioctl(ws->fd, DRM_IOCTL_LOONGGPU_INFO, &vram_arg) == 0) {
      info->vram_size = vram.vram_size;
      info->vram_cpu_accessible_size = vram.vram_cpu_accessible_size;
      info->gtt_size = vram.gtt_size;
   }

   /* Sensible fallbacks if DEV_INFO failed (still let the screen load). */
   if (!info->virtual_address_offset)
      info->virtual_address_offset = 0x100000ull;
   if (!info->virtual_address_alignment)
      info->virtual_address_alignment = 16384;
   if (!info->gfx_ib_start_alignment)
      info->gfx_ib_start_alignment = 32;
   if (!info->gfx_ib_size_alignment)
      info->gfx_ib_size_alignment = 8;
   if (!info->gfx_available_rings)
      info->gfx_available_rings = 1;
   if (!info->wave_front_size)
      info->wave_front_size = 32;
   if (!info->num_shader_visible_vgprs)
      info->num_shader_visible_vgprs = 256;

   /* §40(v2): use the HIGH-segment VA manager, like the official libdrm-gsgpu
    * (gsgpu_device.c). The CP cannot fetch the IB from the low segment; the
    * closed-source driver allocates IB/shader/render-surface from the high
    * 0x1_ region whose base is high_va_offset. Fall back to 0x100000000 if the
    * kernel reports 0. */
   if (!info->high_va_offset)
      info->high_va_offset = LG1XX_VA_BASE;
   if (!info->high_va_max)
      info->high_va_max = (info->high_va_offset & ~0xffffffffull) + 0x100000000ull;

   printf("[lg1xx] DEV_INFO VA: low off=0x%llx max=0x%llx | high off=0x%llx "
          "max=0x%llx align=%u\n",
          (unsigned long long)info->virtual_address_offset,
          (unsigned long long)info->virtual_address_max,
          (unsigned long long)info->high_va_offset,
          (unsigned long long)info->high_va_max,
          info->virtual_address_alignment);

   return info->dev_info_valid;
}

struct lg1xx_winsys *
lg1xx_winsys_create(int fd)
{
   struct lg1xx_winsys *ws = CALLOC_STRUCT(lg1xx_winsys);

   if (!ws)
      return NULL;

   /* Own a private fd so the screen lifetime is independent of the loader. */
   ws->fd = fcntl(fd, F_DUPFD_CLOEXEC, 0);
   if (ws->fd < 0) {
      FREE(ws);
      return NULL;
   }

   lg1xx_query_dev_info(ws);

   /* M1/C3: seed the interval-based VA manager from DEV_INFO. LG110 reports
    * (docs/M0b准备报告.md §41): low off=0x100000 max=0xfffff00000,
    * high off=0x100000000 max=0x200000000, align=16384. Fall back to those
    * values when DEV_INFO did not populate them, so the screen still loads. */
   {
      const struct lg1xx_device_info *info = lg1xx_winsys_get_device_info(ws);
      uint64_t low_base = info->virtual_address_offset;
      uint64_t low_max  = info->virtual_address_max;
      uint64_t high_base = info->high_va_offset;
      uint64_t align = info->virtual_address_alignment;

      if (low_max <= low_base)
         low_max = 0xfffff00000ull;
      if (!align)
         align = 16384;

      /* C1 (LG1XX_VA_MGR_SHARED, default off): when enabled, reuse the manager
       * already created for this fd instead of first-fitting a second one into
       * the same kernel VM. Any failure (fstat/OOM) falls back to the private
       * manager, i.e. to the default behaviour. */
      { /* C1 */
         const char *sh = getenv("LG1XX_VA_MGR_SHARED");
         if (sh && sh[0] && strcmp(sh, "0") != 0)
            ws->va_share = lg1xx_va_share_acquire(fd, low_base,
                                                  low_max - low_base, align,
                                                  high_base);
      }

      if (ws->va_share) {
         /* Alias the registry-owned manager; lg1xx_winsys_va_alloc() reads
          * ws->vamgr, the registry owns the lifetime (refcount). */
         ws->vamgr = ws->va_share->vamgr;
      } else {
         ws->vamgr = lg1xx_vamgr_init(low_base, low_max - low_base,
                                      align, high_base);
      }
      if (!ws->vamgr) {
         if (ws->fd >= 0)
            close(ws->fd);
         FREE(ws);
         return NULL;
      }
   }

   return ws;
}

int
lg1xx_winsys_fd(struct lg1xx_winsys *ws)
{
   return ws ? ws->fd : -1;
}

void
lg1xx_winsys_destroy(struct lg1xx_winsys *ws)
{
   if (!ws)
      return;

   /* T-WAIT-TRACE: only ever emits when LG1XX_WAIT_TRACE was actually seen. */
   if (lg1xx_wait_trace_seen) {
      lg1xx_wait_trace_dump("WAIT_CS", &lg1xx_wait_cs_stat);
      lg1xx_wait_trace_dump("GEM_WAIT_IDLE", &lg1xx_wait_idle_stat);
   }

   if (ws->va_share) {
      /* C1: registry-owned manager; the last reference destroys it. */
      lg1xx_va_share_release(ws->va_share);
      ws->va_share = NULL;
      ws->vamgr = NULL;
   } else if (ws->vamgr) {
      lg1xx_vamgr_destroy(ws->vamgr);
   }
   if (ws->fd >= 0)
      close(ws->fd);
   FREE(ws);
}

int
lg1xx_winsys_get_fd(struct lg1xx_winsys *ws)
{
   return ws->fd;
}

const struct lg1xx_device_info *
lg1xx_winsys_get_device_info(struct lg1xx_winsys *ws)
{
   return &ws->info;
}

int
lg1xx_winsys_reserve_vmid(struct lg1xx_winsys *ws)
{
   union drm_loonggpu_vm vm = {0};
   int r;

   vm.in.op = LOONGGPU_VM_OP_RESERVE_VMID;
   vm.in.flags = 0;

   r = lg1xx_ioctl(ws->fd, DRM_IOCTL_LOONGGPU_VM, &vm);
   if (r)
      fprintf(stderr, "lg1xx: VM(RESERVE_VMID) failed: %s\n", strerror(errno));
   else
      printf("[lg1xx] VM RESERVE_VMID 成功（vmid 内部分配，值见 dmesg fault/debugfs）\n");

   return r;
}

void
lg1xx_winsys_unreserve_vmid(struct lg1xx_winsys *ws)
{
   union drm_loonggpu_vm vm = {0};

   vm.in.op = LOONGGPU_VM_OP_UNRESERVE_VMID;
   vm.in.flags = 0;

   /* §55 VMID 泄漏修复: 显式归还 reserved VMID，避免依赖 fd-close 时序。
    * 内核 loonggpu_vm_ioctl 分派 UNRESERVE_VMID → loonggpu_vmid_free_reserved
    * (幂等: vm->reserved_vmid 为空即 no-op)，无返回值错误路径。 */
   if (lg1xx_ioctl(ws->fd, DRM_IOCTL_LOONGGPU_VM, &vm))
      fprintf(stderr, "lg1xx: VM(UNRESERVE_VMID) failed: %s\n", strerror(errno));
   else
      printf("[lg1xx] VM UNRESERVE_VMID 成功\n");
}

/* ------------------------------------------------------------------ */
/* buffer object                                                      */
/* ------------------------------------------------------------------ */

struct lg1xx_bo {
   struct lg1xx_winsys *ws;
   uint32_t handle;
   uint64_t size;
   void *map;                 /* CPU mapping (mmap), or MAP_FAILED */
   uint64_t va;               /* GPU VA if mapped */
   int refcnt;
};

struct lg1xx_bo *
lg1xx_bo_create(struct lg1xx_winsys *ws, uint64_t size, uint64_t alignment,
                uint64_t domains, uint64_t flags)
{
   struct lg1xx_bo *bo = CALLOC_STRUCT(lg1xx_bo);
   union drm_loonggpu_gem_create create = {0};
   int r;

   if (!bo)
      return NULL;

   bo->ws = ws;
   bo->size = size;
   bo->map = MAP_FAILED;
   bo->refcnt = 1;

   /* §40: default to 16 KiB alignment (matches closed-source / GART page). */
   if (!alignment)
      alignment = 16384;

   create.in.bo_size = size;
   create.in.alignment = alignment;
   create.in.domains = domains;
   create.in.domain_flags = flags;

   r = lg1xx_ioctl(ws->fd, DRM_IOCTL_LOONGGPU_GEM_CREATE, &create);
   if (r) {
      fprintf(stderr, "lg1xx: GEM_CREATE failed: %s\n", strerror(errno));
      FREE(bo);
      return NULL;
   }

   bo->handle = create.out.handle;
   return bo;
}

void
lg1xx_bo_destroy(struct lg1xx_bo *bo)
{
   struct drm_gem_close close = {0};

   if (!bo)
      return;

   assert(bo->refcnt > 0);
   if (__atomic_sub_fetch(&bo->refcnt, 1, __ATOMIC_ACQ_REL) > 0)
      return;

   if (bo->va)
      lg1xx_bo_va_unmap(bo, bo->va);

   if (bo->map != MAP_FAILED)
      munmap(bo->map, bo->size);

   if (bo->handle) {
      close.handle = bo->handle;
      lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_GEM_CLOSE, &close);
   }

   FREE(bo);
}

void
lg1xx_bo_reference(struct lg1xx_bo **dst, struct lg1xx_bo *src)
{
   struct lg1xx_bo *old = *dst;

   if (old == src)
      return;

   if (src)
      __atomic_add_fetch(&src->refcnt, 1, __ATOMIC_RELAXED);

   *dst = src;

   if (old)
      lg1xx_bo_destroy(old);
}

uint32_t
lg1xx_bo_handle(struct lg1xx_bo *bo)
{
   return bo->handle;
}

uint64_t
lg1xx_bo_size(struct lg1xx_bo *bo)
{
   return bo->size;
}

struct lg1xx_winsys *
lg1xx_bo_winsys(struct lg1xx_bo *bo)
{
   return bo->ws;
}

void *
lg1xx_bo_map(struct lg1xx_bo *bo)
{
   union drm_loonggpu_gem_mmap mm = {0};
   void *map = MAP_FAILED;
   const char *env;   /* S4 */
   int attempt;
   int attempts = 3;  /* S4 */
   int r;

   if (bo->map != MAP_FAILED)
      return bo->map;

   /* S4: the shipped DDX (gsgpu_exa_prepare_access @0x1d7c8) ignores the
    * return value of gsgpu_bo_cpu_map(); libdrm does not touch the out
    * pointer on failure, so the DDX hands EXA a NULL devPrivate.ptr and
    * still reports success. Our side does the opposite: check every step,
    * retry a bounded number of times (GTT migration / memory pressure is
    * transient), never cache MAP_FAILED so the next call retries, and log
    * a loud self-check diagnostic. LG1XX_MAP_RETRY overrides the count
    * (default 3; 1 == old single-shot behaviour). */
   env = getenv("LG1XX_MAP_RETRY"); /* S4 */
   if (env && env[0])
      attempts = atoi(env);
   if (attempts < 1)
      attempts = 1;

   for (attempt = 0; attempt < attempts; attempt++) {
      mm.in.handle = bo->handle;
      r = lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_LOONGGPU_GEM_MMAP, &mm);
      if (r == 0) {
         map = mmap(NULL, bo->size, PROT_READ | PROT_WRITE, MAP_SHARED,
                    bo->ws->fd, (off_t)mm.out.addr_ptr);
         if (map != MAP_FAILED) {
            bo->map = map;
            return map;
         }
      }
      if (attempt + 1 < attempts)
         usleep(1000); /* S4: 1 ms backoff */
   }

   fprintf(stderr,
           "lg1xx: S4 bo map FAILED after %d attempt(s): handle=%u size=0x%llx "
           "errno=%d (%s); self-check: caller must not use this BO without a "
           "valid CPU mapping\n",
           attempts, bo->handle, (unsigned long long)bo->size, errno,
           strerror(errno));
   return MAP_FAILED;
}

void *
lg1xx_bo_map_fresh(struct lg1xx_bo *bo)
{
   union drm_loonggpu_gem_mmap mm = {0};
   void *map;
   int r;

   if (!bo)
      return MAP_FAILED;

   mm.in.handle = bo->handle;
   r = lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_LOONGGPU_GEM_MMAP, &mm);
   if (r) {
      fprintf(stderr, "lg1xx: GEM_MMAP(fresh) failed: %s\n", strerror(errno));
      return MAP_FAILED;
   }

   map = mmap(NULL, bo->size, PROT_READ | PROT_WRITE, MAP_SHARED,
              bo->ws->fd, (off_t)mm.out.addr_ptr);
   if (map == MAP_FAILED)
      fprintf(stderr, "lg1xx: mmap(fresh) failed: %s\n", strerror(errno));

   return map;
}

void
lg1xx_bo_unmap(struct lg1xx_bo *bo)
{
   if (bo->map != MAP_FAILED) {
      munmap(bo->map, bo->size);
      bo->map = MAP_FAILED;
   }
}

uint64_t
lg1xx_bo_va_map(struct lg1xx_bo *bo, uint64_t va_address, uint64_t offset_in_bo,
                uint64_t map_size, uint32_t flags)
{
   struct drm_loonggpu_gem_va va = {0};
   int r;

   va.handle = bo->handle;
   va.operation = LOONGGPU_VA_OP_MAP;
   va.flags = flags;
   va.va_address = va_address;
   va.offset_in_bo = offset_in_bo;
   va.map_size = map_size;

   r = lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_LOONGGPU_GEM_VA, &va);
   if (r) {
      fprintf(stderr, "lg1xx: GEM_VA(MAP) failed: %s "
              "(handle=%u va=0x%llx off=0x%llx size=0x%llx flags=0x%x)\n",
              strerror(errno), bo->handle,
              (unsigned long long)va_address,
              (unsigned long long)offset_in_bo,
              (unsigned long long)map_size, flags);
      return 0;
   }

   bo->va = va_address;
   return va_address;
}

void
lg1xx_bo_va_unmap(struct lg1xx_bo *bo, uint64_t va_address)
{
   struct drm_loonggpu_gem_va va = {0};

   if (!va_address)
      return;

   va.handle = bo->handle;
   va.operation = LOONGGPU_VA_OP_UNMAP;
   va.flags = LOONGGPU_VM_PAGE_READABLE | LOONGGPU_VM_PAGE_WRITEABLE;
   va.va_address = va_address;
   va.offset_in_bo = 0;
   va.map_size = bo->size;

   /* C3 (LG1XX_VA_UNMAP_TRACE, default off): the UNMAP return code used to be
    * discarded, so a failed unmap left the kernel VA tree still holding the
    * range while we recycled it (T-VA-FREE) or reused the BO — the silent
    * half of the VA-conflict story (runs/scratch/vmid-leak/RESULT-va-conflict.md
    * §4). TRACE-gated and stderr-only: byte-neutral, no behaviour change. */
   { /* T-VA-UNMAP */
      int rc = lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_LOONGGPU_GEM_VA, &va);
      if (rc) {
         const char *ut = getenv("LG1XX_VA_UNMAP_TRACE");
         if (ut && ut[0] && strcmp(ut, "0") != 0)
            fprintf(stderr, "[lg1xx-reject] va-unmap-failed: %s "
                    "(handle=%u va=0x%llx size=0x%llx)\n", strerror(errno),
                    bo->handle, (unsigned long long)va_address,
                    (unsigned long long)bo->size);
      }
   } /* T-VA-UNMAP */

   /* T-VA-FREE: 旋钮开时把 VA 区间归还 vamgr（默认关 = 现行为）。此前全树只有
    * ring 拆卸 2 处 vamgr_free，其余 BO（arena/event/资源/staging）的 VA 区间
    * 永久占用 ⇒ 长会话 va_alloc 可能返 0 ⇒ 回退预设 BO ⇒ 静默错值。
    * lg1xx_vamgr_free 对未知/已释放 VA 返回 0（幂等），故与 ring 处显式 free 并存安全。 */
   { /* T-VA-FREE */
      const char *vf = getenv("LG1XX_VA_FREE"); /* T-VA-FREE */
      if (vf && vf[0] && strcmp(vf, "0") != 0 && /* T-VA-FREE */
          bo->ws && bo->ws->vamgr) /* T-VA-FREE */
         lg1xx_vamgr_free(bo->ws->vamgr, va_address); /* T-VA-FREE */
   } /* T-VA-FREE */

   if (bo->va == va_address)
      bo->va = 0;
}

uint64_t
lg1xx_bo_va(struct lg1xx_bo *bo)
{
   return bo ? bo->va : 0;
}

int
lg1xx_bo_wait_idle(struct lg1xx_bo *bo, uint64_t timeout_ns)
{
   union drm_loonggpu_gem_wait_idle wait = {0};
   bool trace = lg1xx_wait_trace();
   uint64_t t0 = trace ? now_ns() : 0;
   int r;

   wait.in.handle = bo->handle;
   wait.in.timeout = timeout_ns ? timeout_ns : now_ns() + 3000000000ull;

   r = lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_LOONGGPU_GEM_WAIT_IDLE, &wait);
   if (r) {
      if (trace)
         lg1xx_wait_trace_add(&lg1xx_wait_idle_stat, "GEM_WAIT_IDLE",
                              now_ns() - t0, false);
      return -errno;
   }

   if (trace)
      lg1xx_wait_trace_add(&lg1xx_wait_idle_stat, "GEM_WAIT_IDLE",
                           now_ns() - t0, wait.out.status == 0);

   return wait.out.status;
}

/* PORT-META: 逐位移植 libldrm `gsgpu_bo_set_metadata`（闭源
 * refs/closed/re-t3/libldrm.so@0x3ab0..0x3b8c；源码
 * refs/libdrm-gsgpu/gsgpu/gsgpu_bo.c:103-124）。
 * 目标结构 = 内核 UAPI `struct drm_loonggpu_gem_metadata`
 * （src/driver/include/drm-uapi/loonggpu_drm.h:370-384）：
 *   handle@0 / op@4 / data.flags@8 / data.tiling_info@16 /
 *   data.data_size_bytes@24 / data.data[64]@28，sizeof == 288
 * 与 libldrm@0x3ad4 (`li.w $a2,288`) 的 memset 长度一致。 */
int
lg1xx_bo_set_metadata_full(struct lg1xx_bo *bo, uint64_t flags,
                           uint64_t tiling_info, uint32_t size_metadata,
                           const uint32_t *umd_metadata)
{
   struct drm_loonggpu_gem_metadata md = {0};
   int r;

   if (!bo || !bo->ws)
      return -EINVAL;

   /* libldrm@0x3b0c: `li.w $t1,256 ; bltu $t1,$t0,0x3b80` ⇒
    * size_metadata > sizeof(data[64]) 时在 ioctl **之前**返回 -EINVAL
    * （0x3b80 `li.w $a0,-22`），tiling_info 随之完全不下发。
    * 历史调用方一律传 0（见 PORT-META-RESULT.md §3），故该失效模式在我方
    * 从未被触发；此处显式补齐，保证移植后行为与闭源包装库一致。 */
   if (size_metadata > sizeof(md.data.data))
      return -EINVAL;

   md.handle = bo->handle;
   md.op = LOONGGPU_GEM_METADATA_OP_SET_METADATA;   /* libldrm@0x3b04 = 1 */
   md.data.flags = flags;                           /* libldrm@0x3af0..0x3af4 */
   md.data.tiling_info = tiling_info;               /* libldrm@0x3af0..0x3af4 (16B) */
   md.data.data_size_bytes = size_metadata;         /* libldrm@0x3b6c */
   if (size_metadata)                               /* libldrm@0x3b18 bnez */
      memcpy(md.data.data, umd_metadata, size_metadata); /* libldrm@0x3b60..0x3b70 */

   r = lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_LOONGGPU_GEM_METADATA, &md);
   if (r)
      return -errno;

   return 0;
}

int
lg1xx_bo_set_metadata(struct lg1xx_bo *bo, uint64_t tiling_info)
{
   /* 旧实现 = md{0} 只写 data.tiling_info ⇒ flags/data_size_bytes/data 全 0。
    * 走 full 版后发出的字节流与旧实现逐字节相同。 */
   return lg1xx_bo_set_metadata_full(bo, 0, tiling_info, 0, NULL);
}

int
lg1xx_bo_export_fd(struct lg1xx_bo *bo)
{
   struct drm_prime_handle ph = {0};
   int r;

   if (!bo || !bo->ws || !bo->handle)
      return -1;

   /* D3: dmabuf export via the generic DRM prime ioctl (the loonggpu driver
    * registers drm_gem_prime_handle_to_fd). DRM_CLOEXEC == O_CLOEXEC on the
    * returned dmabuf fd. */
   ph.handle = bo->handle;
   ph.flags = DRM_CLOEXEC;

   r = lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_PRIME_HANDLE_TO_FD, &ph);
   if (r) {
      fprintf(stderr, "lg1xx: PRIME_HANDLE_TO_FD failed: %s\n", strerror(errno));
      return -1;
   }

   return ph.fd;
}

struct lg1xx_bo *
lg1xx_bo_import_fd(struct lg1xx_winsys *ws, int fd)
{
   struct drm_prime_handle ph = {0};
   struct lg1xx_bo *bo;

   ph.fd = fd;
   if (lg1xx_ioctl(ws->fd, DRM_IOCTL_PRIME_FD_TO_HANDLE, &ph))
      return NULL;

   bo = CALLOC_STRUCT(lg1xx_bo);
   if (!bo)
      return NULL;
   bo->ws = ws;
   bo->handle = ph.handle;
   bo->size = 0;          /* G5: backfilled below via GEM_OP GET_GEM_CREATE_INFO */
   bo->map = MAP_FAILED;
   bo->va = 0;
   bo->refcnt = 1;

   /* G5: backfill the allocation size from the kernel so an imported dmabuf can
    * be GEM_VA-mapped (map_size) and sized via util_resource_size. Best-effort:
    * if the kernel rejects GET_GEM_CREATE_INFO we keep size==0 and the caller
    * falls back to the template's size. */
   {
      struct lg1xx_bo_info info;

      if (lg1xx_bo_query_info(bo, &info) == 0 && info.size)
         bo->size = info.size;
   }

   /* S4: opt-in self-verification for imported dmabufs. The shipped DDX
    * silently swallows exactly this class of failure (GEM_MMAP/mmap); a
    * probe here surfaces a CPU-inaccessible imported BO at import time
    * instead of at first access. Gated so the default path is unchanged;
    * the probe mapping is dropped again (non-caching). */
   { /* S4 */
      const char *chk = getenv("LG1XX_IMPORT_MAP_CHK"); /* S4 */
      if (chk && chk[0] && strcmp(chk, "0") != 0) { /* S4 */
         void *probe = lg1xx_bo_map_fresh(bo); /* S4 */
         if (probe == MAP_FAILED) /* S4 */
            fprintf(stderr, "lg1xx: S4 imported BO handle=%u has NO CPU "
                    "mapping (GEM_MMAP/mmap failed)\n", bo->handle); /* S4 */
         else { /* S4 */
            fprintf(stderr, "lg1xx: S4 imported BO handle=%u CPU map probe "
                    "OK\n", bo->handle); /* S4 */
            munmap(probe, bo->size); /* S4 */
         } /* S4 */
      } /* S4 */
   } /* S4 */

   return bo;
}

/* Wrap an already-valid GEM handle (DRI2 flink / shared handle) as a BO. */
struct lg1xx_bo *
lg1xx_bo_from_handle(struct lg1xx_winsys *ws, uint32_t handle)
{
   struct lg1xx_bo *bo = CALLOC_STRUCT(lg1xx_bo);

   if (!bo)
      return NULL;
   bo->ws = ws;
   bo->handle = handle;
   bo->size = 0;
   bo->map = MAP_FAILED;
   bo->va = 0;
   bo->refcnt = 1;
   return bo;
}

/* M3/G5: query a BO's creation info (GEM_OP GET_GEM_CREATE_INFO). The kernel
 * writes a struct drm_loonggpu_gem_create_in to the user pointer passed in
 * `op.value` (gem.c:762-774), so `value` is an output user pointer, not an
 * inline value. Returns 0 on success, or -errno on failure. */
int
lg1xx_bo_query_info(struct lg1xx_bo *bo, struct lg1xx_bo_info *info)
{
   struct drm_loonggpu_gem_op op = {0};
   struct drm_loonggpu_gem_create_in create = {0};
   int r;

   if (!bo || !bo->ws || !bo->handle || !info)
      return -EINVAL;

   op.handle = bo->handle;
   op.op = LOONGGPU_GEM_OP_GET_GEM_CREATE_INFO;
   op.value = (uint64_t)(uintptr_t)&create;

   r = lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_LOONGGPU_GEM_OP, &op);
   if (r)
      return -errno;

   info->size = create.bo_size;
   info->alignment = create.alignment;
   info->domains = create.domains;
   info->flags = create.domain_flags;
   return 0;
}

/* M3/R6: read a BO's tiling flags (GEM_METADATA GET_METADATA). */
int
lg1xx_bo_get_tiling(struct lg1xx_bo *bo, uint64_t *tiling_info)
{
   struct drm_loonggpu_gem_metadata md = {0};
   int r;

   if (!bo || !bo->ws || !bo->handle || !tiling_info)
      return -EINVAL;

   md.handle = bo->handle;
   md.op = LOONGGPU_GEM_METADATA_OP_GET_METADATA;

   r = lg1xx_ioctl(bo->ws->fd, DRM_IOCTL_LOONGGPU_GEM_METADATA, &md);
   if (r)
      return -errno;

   *tiling_info = md.data.tiling_info;
   return 0;
}

/* ------------------------------------------------------------------ */
/* context                                                            */
/* ------------------------------------------------------------------ */

/* §71: 上下文级共享提交资源尺寸（与下方 command-stream 区同名常量一致）。 */
/* §75 第一枪命中: ring BO 必须 ≥64KB（实测 16KB 恒零 / 32KB 偶发真丢帧 / 64KB 稳定），
 * 对齐闭源/复刻 192KB (0x30000) 为最终值。 */
#define LG1XX_RING_SIZE    196608  /* ring BO（IB chunk 目标） */
#define LG1XX_FENCE_SZ     16384   /* 共享 fence BO */
#define LG1XX_CTX_MAX_BOS  32

/* C1: 专用 ring BO 的固定 VA（对齐 M0b 复刻配方的 ring1/ring2，闭源逐字：
 * ring1=GFX@0x101060000、ring2=DMA@0x101090000，见 M0b收官报告 §2 VA 布局与
 * lg1xx_context.c 复刻路径的 cib.va_start）。用 vamgr reserve 精确预留，复用
 * 而非每次 va_alloc bump。§70 已证闭源 VA 值本身不敏感，但固定预留对齐复刻
 * 配方结构，且 192KB ≥ §75 的 64KB ring 阈值。两 VA 相邻不重叠：
 * [0x101060000,0x101090000) 与 [0x101090000,0x1010c0000)。 */
#define LG1XX_RING_GFX_VA  0x101060000ull
#define LG1XX_RING_DMA_VA  0x101090000ull

struct lg1xx_ctx {
   struct lg1xx_winsys *ws;
   uint32_t ctx_id;
   /* §71: 共享提交资源（一次创建，复用全部 CS）。 */
   struct lg1xx_bo *fence_bo;      /* 共享 fence BO（CPU-mapped，无 VA） */
   struct lg1xx_bo *ring_gfx_bo;   /* GFX ring BO */
   uint64_t ring_gfx_va;
   struct lg1xx_bo *ring_dma_bo;   /* DMA ring BO */
   uint64_t ring_dma_va;
   uint32_t bo_list_handle;        /* 共享 bo_list（CREATE 一次复用） */
   struct lg1xx_bo *global_bos[LG1XX_CTX_MAX_BOS];
   unsigned global_num_bos;
};

/* C1: 固定 VA 预留（优先），失败回退 first-fit alloc。固定 VA 让 ring BO 落在
 * M0b 复刻配方的 ring1/ring2 位置；回退保证多上下文/测试场景仍能 load。 */
static uint64_t
lg1xx_ctx_ring_va(struct lg1xx_winsys *ws, uint64_t fixed_va)
{
   uint64_t va = lg1xx_winsys_va_reserve(ws, fixed_va, LG1XX_RING_SIZE);

   if (!va)
      va = lg1xx_winsys_va_alloc(ws, LG1XX_RING_SIZE);
   return va;
}

struct lg1xx_ctx *
lg1xx_ctx_create(struct lg1xx_winsys *ws, bool skip_fixed_va)
{
   struct lg1xx_ctx *ctx = CALLOC_STRUCT(lg1xx_ctx);
   union drm_loonggpu_ctx arg = {0};
   int r;

   if (!ctx)
      return NULL;

   ctx->ws = ws;

   arg.in.op = LOONGGPU_CTX_OP_ALLOC_CTX;
   arg.in.priority = LOONGGPU_CTX_PRIORITY_NORMAL;

   r = lg1xx_ioctl(ws->fd, DRM_IOCTL_LOONGGPU_CTX, &arg);
   if (r) {
      fprintf(stderr, "lg1xx: CTX(ALLOC) failed: %s\n", strerror(errno));
      FREE(ctx);
      return NULL;
   }

   ctx->ctx_id = arg.out.alloc.ctx_id;

   /* §71: 共享 fence BO（CPU-mapped，无 VA）。 */
   ctx->fence_bo = lg1xx_bo_create(ws, LG1XX_FENCE_SZ, 0,
                                   LOONGGPU_GEM_DOMAIN_GTT, 0);
   if (!ctx->fence_bo)
      goto fail;
   if (lg1xx_bo_map(ctx->fence_bo) == MAP_FAILED)
      goto fail;
   memset(lg1xx_bo_map(ctx->fence_bo), 0, LG1XX_FENCE_SZ);

   /* §71/C1: 两个专用 ring BO（GFX/DMA），IB chunk 目标，per-context 固定 VA
    * 复用（非每次 va_alloc bump）。
    * §75 硬约束: ring BO 的 VA 映射尺寸必须 >= 64KB（16KB 恒零 / 32KB 偶发
    * 真丢帧 / 64KB 稳定，闭源用 192KB=0x30000），故 LG1XX_RING_SIZE=196608 且
    * 此处的 GEM_VA map_size 必须等于 LG1XX_RING_SIZE。C1 用 vamgr 固定 VA
    * 预留（LG1XX_RING_GFX_VA / LG1XX_RING_DMA_VA，对齐 M0b 配方），192KB 恒
    * 满足 >=64KB 且落在 high 段（CP 取指窗口）。 */
   ctx->ring_gfx_bo = lg1xx_bo_create(ws, LG1XX_RING_SIZE, 0,
                                      LOONGGPU_GEM_DOMAIN_GTT, 0);
   if (!ctx->ring_gfx_bo)
      goto fail;
   ctx->ring_gfx_va = lg1xx_bo_va_map(ctx->ring_gfx_bo,
                                      skip_fixed_va
                                         ? lg1xx_winsys_va_alloc(ws, LG1XX_RING_SIZE)
                                         : lg1xx_ctx_ring_va(ws, LG1XX_RING_GFX_VA),
                                      0, LG1XX_RING_SIZE,
                                      LOONGGPU_VM_PAGE_READABLE |
                                      LOONGGPU_VM_PAGE_EXECUTABLE);
   if (!ctx->ring_gfx_va)
      goto fail;

   ctx->ring_dma_bo = lg1xx_bo_create(ws, LG1XX_RING_SIZE, 0,
                                      LOONGGPU_GEM_DOMAIN_GTT, 0);
   if (!ctx->ring_dma_bo)
      goto fail;
   ctx->ring_dma_va = lg1xx_bo_va_map(ctx->ring_dma_bo,
                                      skip_fixed_va
                                         ? lg1xx_winsys_va_alloc(ws, LG1XX_RING_SIZE)
                                         : lg1xx_ctx_ring_va(ws, LG1XX_RING_DMA_VA),
                                      0, LG1XX_RING_SIZE,
                                      LOONGGPU_VM_PAGE_READABLE |
                                      LOONGGPU_VM_PAGE_EXECUTABLE);
   if (!ctx->ring_dma_va)
      goto fail;

   fprintf(stderr, "[lg1xx] winsys ctx%d ring: gfx=0x%llx dma=0x%llx%s\n",
           ctx->ctx_id, (unsigned long long)ctx->ring_gfx_va,
           (unsigned long long)ctx->ring_dma_va, skip_fixed_va ? " (dummy/first-fit)" : " (fixed)");
   return ctx;

fail:
   lg1xx_ctx_destroy(ctx);
   return NULL;
}

void
lg1xx_ctx_destroy(struct lg1xx_ctx *ctx)
{
   union drm_loonggpu_ctx arg = {0};
   union drm_loonggpu_bo_list bl = {0};
   unsigned i;

   if (!ctx)
      return;

   arg.in.op = LOONGGPU_CTX_OP_FREE_CTX;
   arg.in.ctx_id = ctx->ctx_id;
   lg1xx_ioctl(ctx->ws->fd, DRM_IOCTL_LOONGGPU_CTX, &arg);

   /* §71: 释放共享 bo_list + fence + ring BO。 */
   if (ctx->bo_list_handle) {
      bl.in.operation = LOONGGPU_BO_LIST_OP_DESTROY;
      bl.in.list_handle = ctx->bo_list_handle;
      bl.in.bo_info_size = sizeof(struct drm_loonggpu_bo_list_entry);
      lg1xx_ioctl(ctx->ws->fd, DRM_IOCTL_LOONGGPU_BO_LIST, &bl);
   }
   for (i = 0; i < ctx->global_num_bos; i++)
      lg1xx_bo_destroy(ctx->global_bos[i]);

   if (ctx->fence_bo)
      lg1xx_bo_destroy(ctx->fence_bo);
   if (ctx->ring_gfx_bo) {
      if (ctx->ring_gfx_va) {
         lg1xx_bo_va_unmap(ctx->ring_gfx_bo, ctx->ring_gfx_va);
         /* C1: 归还固定 VA 预留，使下一 context 能再次 reserve 同一 ring VA。 */
         if (ctx->ws && ctx->ws->vamgr)
            lg1xx_vamgr_free(ctx->ws->vamgr, ctx->ring_gfx_va);
      }
      lg1xx_bo_destroy(ctx->ring_gfx_bo);
   }
   if (ctx->ring_dma_bo) {
      if (ctx->ring_dma_va) {
         lg1xx_bo_va_unmap(ctx->ring_dma_bo, ctx->ring_dma_va);
         if (ctx->ws && ctx->ws->vamgr)
            lg1xx_vamgr_free(ctx->ws->vamgr, ctx->ring_dma_va);
      }
      lg1xx_bo_destroy(ctx->ring_dma_bo);
   }

   FREE(ctx);
}

uint32_t
lg1xx_ctx_id(struct lg1xx_ctx *ctx)
{
   return ctx->ctx_id;
}

struct lg1xx_winsys *
lg1xx_ctx_winsys(struct lg1xx_ctx *ctx)
{
   return ctx->ws;
}

/* §71: 把 BO 注册进上下文的共享 bo_list 集合（去重）。 */
void
lg1xx_ctx_bo_list_add(struct lg1xx_ctx *ctx, struct lg1xx_bo *bo)
{
   unsigned i;

   if (!ctx || !bo)
      return;
   for (i = 0; i < ctx->global_num_bos; i++)
      if (ctx->global_bos[i] == bo)
         return;
   if (ctx->global_num_bos >= LG1XX_CTX_MAX_BOS)
      return;
   ctx->global_bos[ctx->global_num_bos++] = bo;
   bo->refcnt++;
}

/* Append a GEM handle to a bo_list entry array (dedup by handle). */
static bool
lg1xx_bo_list_add_handle(struct drm_loonggpu_bo_list_entry *entries,
                         unsigned *n, unsigned max, uint32_t handle)
{
   unsigned i;

   if (!handle || *n >= max)
      return false;
   for (i = 0; i < *n; i++) {
      if (entries[i].bo_handle == handle)
         return true;      /* already present */
   }
   entries[*n].bo_handle = handle;
   entries[*n].bo_priority = 0;
   (*n)++;
   return true;
}

/* C1: 构建完整 residency 条目数组 = [ring_gfx, ring_dma, fence] +
 * [ctx global_bos] + [per-submit bos]，按 handle 去重。 */
static unsigned
lg1xx_ctx_build_bo_list(struct lg1xx_ctx *ctx,
                        struct lg1xx_bo *const *bos, unsigned num_bos,
                        struct drm_loonggpu_bo_list_entry *entries,
                        unsigned max)
{
   unsigned n = 0, i;

   if (ctx->ring_gfx_bo)
      lg1xx_bo_list_add_handle(entries, &n, max,
                               lg1xx_bo_handle(ctx->ring_gfx_bo));
   if (ctx->ring_dma_bo)
      lg1xx_bo_list_add_handle(entries, &n, max,
                               lg1xx_bo_handle(ctx->ring_dma_bo));
   if (ctx->fence_bo)
      lg1xx_bo_list_add_handle(entries, &n, max,
                               lg1xx_bo_handle(ctx->fence_bo));
   for (i = 0; i < ctx->global_num_bos; i++)
      lg1xx_bo_list_add_handle(entries, &n, max,
                               lg1xx_bo_handle(ctx->global_bos[i]));
   for (i = 0; i < num_bos; i++) {
      if (bos[i])
         lg1xx_bo_list_add_handle(entries, &n, max,
                                  lg1xx_bo_handle(bos[i]));
   }
   return n;
}

/* C1: CREATE（一次）或 UPDATE（每次提交）ctx 的共享 bo_list。
 * 内核 UPDATE = idr_replace 原位换列表（handle 不变），故只需 CREATE 一次。 */
static uint32_t
lg1xx_ctx_bo_list_apply(struct lg1xx_ctx *ctx,
                        struct drm_loonggpu_bo_list_entry *entries,
                        unsigned n)
{
   union drm_loonggpu_bo_list bl = {0};
   uint32_t handle = ctx->bo_list_handle;
   int r;

   bl.in.operation = handle ? LOONGGPU_BO_LIST_OP_UPDATE
                            : LOONGGPU_BO_LIST_OP_CREATE;
   bl.in.list_handle = handle;
   bl.in.bo_number = n;
   bl.in.bo_info_size = sizeof(entries[0]);
   bl.in.bo_info_ptr = (uintptr_t)entries;

   r = lg1xx_ioctl(ctx->ws->fd, DRM_IOCTL_LOONGGPU_BO_LIST, &bl);
   if (r) {
      fprintf(stderr, "lg1xx: ctx BO_LIST(%s) failed: %s\n",
              handle ? "UPDATE" : "CREATE", strerror(errno));
      return 0;
   }
   if (!handle)
      ctx->bo_list_handle = bl.out.list_handle;
   return ctx->bo_list_handle;
}

/* §71: 用已注册 BO + 共享 ring/fence 一次性 CREATE 共享 bo_list（后续提交走
 * UPDATE，见 lg1xx_submit 容器）。 */
uint32_t
lg1xx_ctx_bo_list_create(struct lg1xx_ctx *ctx)
{
   struct drm_loonggpu_bo_list_entry entries[LG1XX_CTX_MAX_BOS + 3];
   unsigned n;

   if (!ctx)
      return 0;
   if (ctx->bo_list_handle)
      return ctx->bo_list_handle;

   n = lg1xx_ctx_build_bo_list(ctx, NULL, 0, entries,
                               sizeof(entries) / sizeof(entries[0]));
   if (n == 0)
      return 0;
   return lg1xx_ctx_bo_list_apply(ctx, entries, n);
}

/* ------------------------------------------------------------------ */
/* fence                                                              */
/* ------------------------------------------------------------------ */

struct lg1xx_fence {
   struct lg1xx_winsys *ws;
   uint32_t ctx_id;
   uint32_t ip_type;
   uint64_t seq;
   int refcnt;
};

struct lg1xx_fence *
lg1xx_fence_create(struct lg1xx_ctx *ctx, uint64_t seq)
{
   struct lg1xx_fence *f = CALLOC_STRUCT(lg1xx_fence);

   if (!f)
      return NULL;

   f->ws = ctx ? lg1xx_ctx_winsys(ctx) : NULL;
   f->ctx_id = ctx ? lg1xx_ctx_id(ctx) : 0;
   f->ip_type = LOONGGPU_HW_IP_GFX;
   f->seq = seq;
   f->refcnt = 1;

   return f;
}

/* M2 §5.2 跨 context 读回：把 winsys 记录的最近一次成功提交 (ctx_id, ip_type,
 * seq) 包成一个 fence，使从未提交过的 context（gbm 读回 context，last_seq==0）
 * 也能 WAIT_CS 到渲染 context 的真实 fence。无提交记录时返回 NULL。调用方须用
 * lg1xx_fence_destroy() 释放。 */
struct lg1xx_fence *
lg1xx_winsys_last_submit_fence(struct lg1xx_winsys *ws)
{
   struct lg1xx_fence *f;
   uint64_t seq;
   uint32_t ctx_id, ip_type;

   if (!ws)
      return NULL;

   /* 无锁读：seq 只增，即便与提交线程竞争读到稍旧的一组，也是 (ctx_id, seq)
    * 自洽且已完成的提交，等它只是多等一次、不产生错误。 */
   seq = ws->last_submit_seq;
   ctx_id = ws->last_submit_ctx_id;
   ip_type = ws->last_submit_ip_type;

   if (seq == 0)
      return NULL;

   f = CALLOC_STRUCT(lg1xx_fence);
   if (!f)
      return NULL;

   f->ws = ws;
   f->ctx_id = ctx_id;
   f->ip_type = ip_type;
   f->seq = seq;
   f->refcnt = 1;

   return f;
}

void
lg1xx_fence_set_ip_type(struct lg1xx_fence *fence, uint32_t ip_type)
{
   if (fence)
      fence->ip_type = ip_type;
}

void
lg1xx_fence_destroy(struct lg1xx_fence *fence)
{
   if (!fence)
      return;

   assert(fence->refcnt > 0);
   if (--fence->refcnt > 0)
      return;

   FREE(fence);
}

void
lg1xx_fence_reference(struct lg1xx_fence **dst, struct lg1xx_fence *src)
{
   struct lg1xx_fence *old = *dst;

   if (old == src)
      return;

   if (src)
      src->refcnt++;

   *dst = src;

   if (old)
      lg1xx_fence_destroy(old);
}

bool
lg1xx_fence_wait(struct lg1xx_fence *fence, uint64_t timeout_ns)
{
   union drm_loonggpu_wait_cs wait = {0};
   bool trace = lg1xx_wait_trace();
   uint64_t t0 = trace ? now_ns() : 0;
   int r;

   if (!fence || fence->seq == 0) {
      if (trace)
         lg1xx_wait_trace_add(&lg1xx_wait_cs_stat, "WAIT_CS", 0, true);
      return true;
   }

   wait.in.handle = fence->seq;
   wait.in.timeout = timeout_ns ? timeout_ns : (now_ns() + 3000000000ull);
   wait.in.ip_type = fence->ip_type;
   wait.in.ip_instance = 0;
   wait.in.ring = 0;
   wait.in.ctx_id = fence->ctx_id;

   r = lg1xx_ioctl(fence->ws->fd, DRM_IOCTL_LOONGGPU_WAIT_CS, &wait);
   if (r) {
      if (trace)
         lg1xx_wait_trace_add(&lg1xx_wait_cs_stat, "WAIT_CS",
                              now_ns() - t0, false);
      fprintf(stderr, "lg1xx: WAIT_CS failed: %s\n", strerror(errno));
      return false;
   }

   if (trace)
      lg1xx_wait_trace_add(&lg1xx_wait_cs_stat, "WAIT_CS",
                           now_ns() - t0, wait.out.status == 0);

   return wait.out.status == 0;
}

/* §D1: expose the wrapped submission seq so the screen and tests can correlate
 * a fence with the seq lg1xx_cs_flush() returned. A NULL fence (or a fence
 * wrapping seq 0) reports 0 == "already signalled". */
uint64_t
lg1xx_fence_get_seq(const struct lg1xx_fence *fence)
{
   return fence ? fence->seq : 0;
}

/* §D3: an already-signalled sync_file. The loonggpu kernel sets
 * DRIVER_SYNCOBJ (dkms .../loonggpu/loonggpu_drv.c:789), so the DRM core
 * registers SYNCOBJ_CREATE / SYNCOBJ_DESTROY / SYNCOBJ_HANDLE_TO_FD. Mint a
 * SIGNALED drm_syncobj and export it as a real sync_file fd — exactly the
 * closed gsgpu_export_signalled_sync_file recipe (winsys vtable slot +0x198,
 * decomp FUN_ram_0029c4e8):
 *    loonggpu_cs_create_syncobj2(dev, 1, &handle);      // 1 == SIGNALED
 *    loonggpu_cs_syncobj_export_sync_file(dev, handle, &fd);
 *    loonggpu_cs_destroy_syncobj(dev, handle);
 * The same recipe is already used by lg1xx_fence_export_syncobj_fd below.
 * Unlike the previous eventfd stand-in, the returned fd is a true sync_file
 * and can be re-imported as a kernel fence (CREATE_FENCE_FD / SYNCOBJ_IN). */
int
lg1xx_winsys_export_signalled_sync_file(struct lg1xx_winsys *ws)
{
   int handle, fd;

   if (!ws)
      return -1;

   handle = lg1xx_syncobj_create(ws, DRM_SYNCOBJ_CREATE_SIGNALED);
   if (handle < 0)
      return -1;

   fd = lg1xx_syncobj_export_sync_file(ws, (uint32_t)handle);
   lg1xx_syncobj_destroy(ws, (uint32_t)handle);

   return fd;
}

/* §D3: export the fence as a sync_file fd. seq==0 (never submitted) is already
 * signalled and is exported via lg1xx_winsys_export_signalled_sync_file above
 * (a real signalled sync_file; FENCE_TO_HANDLE with seq_no==0 on a fresh ctx
 * would return -EINVAL). seq>=1
 * goes through DRM_IOCTL_LOONGGPU_FENCE_TO_HANDLE with
 * LOONGGPU_FENCE_TO_HANDLE_GET_SYNC_FILE_FD; the kernel returns the sync_file fd
 * directly in out.handle. */
int
lg1xx_fence_export_sync_file(struct lg1xx_fence *fence)
{
   union drm_loonggpu_fence_to_handle fh = {0};
   int r;

   if (!fence || !fence->ws)
      return -1;

   if (fence->seq == 0)
      return lg1xx_winsys_export_signalled_sync_file(fence->ws);

   /* The fence is identified by the full (ctx_id, ip_type, ip_instance, ring,
    * seq_no) tuple, NOT just seq: loonggpu_cs_get_fence() resolves it through
    * loonggpu_ctx_get_fence(ctx, ring, seq_no). */
   fh.in.fence.ctx_id = fence->ctx_id;
   fh.in.fence.ip_type = fence->ip_type;
   fh.in.fence.ip_instance = 0;
   fh.in.fence.ring = 0;
   fh.in.fence.seq_no = fence->seq;
   fh.in.what = LOONGGPU_FENCE_TO_HANDLE_GET_SYNC_FILE_FD;

   r = lg1xx_ioctl(fence->ws->fd, DRM_IOCTL_LOONGGPU_FENCE_TO_HANDLE, &fh);
   if (r) {
      fprintf(stderr, "lg1xx: FENCE_TO_HANDLE(GET_SYNC_FILE_FD) failed: %s\n",
              strerror(errno));
      return -1;
   }

   return (int)fh.out.handle;
}

/* ------------------------------------------------------------------ */
/* syncobj / sync_file bridge (M3 G8)                                  */
/* ------------------------------------------------------------------ */

/* Create a drm_syncobj through the DRM core. DRIVER_SYNCOBJ is set in the
 * loonggpu driver_features (loonggpu_drv.c), so the core registers
 * DRM_IOCTL_SYNCOBJ_*; this is the bridge the M3 SYNCOBJ_IN/OUT GPU-wait path
 * needs for cross-process sync. `flags` may carry DRM_SYNCOBJ_CREATE_SIGNALED. */
int
lg1xx_syncobj_create(struct lg1xx_winsys *ws, uint32_t flags)
{
   struct drm_syncobj_create arg = {0};
   int r;

   if (!ws)
      return -1;

   arg.flags = flags;
   r = lg1xx_ioctl(ws->fd, DRM_IOCTL_SYNCOBJ_CREATE, &arg);
   if (r) {
      fprintf(stderr, "lg1xx: SYNCOBJ_CREATE failed: %s\n", strerror(errno));
      return -1;
   }

   return (int)arg.handle;
}

void
lg1xx_syncobj_destroy(struct lg1xx_winsys *ws, uint32_t handle)
{
   struct drm_syncobj_destroy arg = {0};

   if (!ws || !handle)
      return;

   arg.handle = handle;
   lg1xx_ioctl(ws->fd, DRM_IOCTL_SYNCOBJ_DESTROY, &arg);
}

int
lg1xx_syncobj_import_sync_file(struct lg1xx_winsys *ws, int sync_file_fd)
{
   struct drm_syncobj_handle arg = {0};
   int r;

   if (!ws || sync_file_fd < 0)
      return -1;

   arg.flags = DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE;
   arg.fd = sync_file_fd;
   r = lg1xx_ioctl(ws->fd, DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, &arg);
   if (r) {
      fprintf(stderr, "lg1xx: SYNCOBJ_FD_TO_HANDLE failed: %s\n",
              strerror(errno));
      return -1;
   }

   return (int)arg.handle;
}

int
lg1xx_syncobj_export_sync_file(struct lg1xx_winsys *ws, uint32_t handle)
{
   struct drm_syncobj_handle arg = {0};
   int r;

   if (!ws || !handle)
      return -1;

   arg.handle = handle;
   arg.flags = DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE;
   r = lg1xx_ioctl(ws->fd, DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, &arg);
   if (r) {
      fprintf(stderr, "lg1xx: SYNCOBJ_HANDLE_TO_FD failed: %s\n",
              strerror(errno));
      return -1;
   }

   return arg.fd;
}

/* Export a fence as a drm_syncobj HANDLE (FENCE_TO_HANDLE GET_SYNCOBJ). */
int
lg1xx_fence_export_syncobj(struct lg1xx_fence *fence)
{
   union drm_loonggpu_fence_to_handle fh = {0};
   int r;

   if (!fence || !fence->ws)
      return -1;

   /* seq==0 == "already signalled"; mint a SIGNALED syncobj so a SYNCOBJ_IN
    * wait on it is a no-op. */
   if (fence->seq == 0)
      return lg1xx_syncobj_create(fence->ws, DRM_SYNCOBJ_CREATE_SIGNALED);

   fh.in.fence.ctx_id = fence->ctx_id;
   fh.in.fence.ip_type = fence->ip_type;
   fh.in.fence.ip_instance = 0;
   fh.in.fence.ring = 0;
   fh.in.fence.seq_no = fence->seq;
   fh.in.what = LOONGGPU_FENCE_TO_HANDLE_GET_SYNCOBJ;

   r = lg1xx_ioctl(fence->ws->fd, DRM_IOCTL_LOONGGPU_FENCE_TO_HANDLE, &fh);
   if (r) {
      fprintf(stderr, "lg1xx: FENCE_TO_HANDLE(GET_SYNCOBJ) failed: %s\n",
              strerror(errno));
      return -1;
   }

   return (int)fh.out.handle;
}

/* Export a fence as a syncobj FD (FENCE_TO_HANDLE GET_SYNCOBJ_FD). */
int
lg1xx_fence_export_syncobj_fd(struct lg1xx_fence *fence)
{
   union drm_loonggpu_fence_to_handle fh = {0};
   int r;

   if (!fence || !fence->ws)
      return -1;

   if (fence->seq == 0) {
      int handle = lg1xx_syncobj_create(fence->ws, DRM_SYNCOBJ_CREATE_SIGNALED);
      int fd;

      if (handle < 0)
         return -1;
      fd = lg1xx_syncobj_export_sync_file(fence->ws, (uint32_t)handle);
      lg1xx_syncobj_destroy(fence->ws, (uint32_t)handle);
      return fd;
   }

   fh.in.fence.ctx_id = fence->ctx_id;
   fh.in.fence.ip_type = fence->ip_type;
   fh.in.fence.ip_instance = 0;
   fh.in.fence.ring = 0;
   fh.in.fence.seq_no = fence->seq;
   fh.in.what = LOONGGPU_FENCE_TO_HANDLE_GET_SYNCOBJ_FD;

   r = lg1xx_ioctl(fence->ws->fd, DRM_IOCTL_LOONGGPU_FENCE_TO_HANDLE, &fh);
   if (r) {
      fprintf(stderr, "lg1xx: FENCE_TO_HANDLE(GET_SYNCOBJ_FD) failed: %s\n",
              strerror(errno));
      return -1;
   }

   return (int)fh.out.handle;
}

/* ------------------------------------------------------------------ */
/* command stream                                                     */
/* ------------------------------------------------------------------ */

#define LG1XX_IB_SIZE      16384     /* one GPU page */
#define LG1XX_IB_NOP       0x00000080u  /* GSPKT(GSPKT_NOP, 0) */
#define LG1XX_FENCE_SIZE   16384     /* must == PAGE_SIZE (kernel check) */
#define LG1XX_MAX_BOS      64

struct lg1xx_cs {
   struct lg1xx_winsys *ws;
   struct lg1xx_ctx *ctx;

   uint32_t ip_type;              /* LOONGGPU_HW_IP_GFX(0) / DMA(2) */
   uint32_t ip_instance;          /* always 0 */
   uint32_t ring;                 /* ring index, 0 */
   uint32_t ib_flags;             /* LOONGGPU_IB_FLAG_* for the IB chunk */

   struct lg1xx_bo *ib_bo;        /* §71: ctx 的 ring BO（非本 CS 所有） */
   uint32_t *ib_map;              /* CPU view of the ring BO */
   unsigned ib_dw;                /* dwords used so far */
   uint64_t ib_va;

   uint32_t fence_offset;         /* §58: FENCE chunk offset (闭源 XDMA=16, DRAW=0) */

   struct lg1xx_bo *bos[LG1XX_MAX_BOS];
   unsigned num_bos;
};

uint64_t
lg1xx_winsys_va_alloc(struct lg1xx_winsys *ws, uint64_t size)
{
   /* M1/C3: interval-based VA manager (replaces the M0b bump allocator).
    * Allocations prefer the high window (high_va_offset .. high_va_max)
    * because the CP cannot fetch the IB from the low segment. */
   if (!ws || !ws->vamgr)
      return 0;
   return lg1xx_vamgr_alloc(ws->vamgr, size);
}

/* M1/C3: reserve a fixed VA range (ring BO and the 0x1050xxxx family). */
uint64_t
lg1xx_winsys_va_reserve(struct lg1xx_winsys *ws, uint64_t va, uint64_t size)
{
   if (!ws || !ws->vamgr)
      return 0;
   return lg1xx_vamgr_reserve(ws->vamgr, va, size);
}

struct lg1xx_cs *
lg1xx_cs_create(struct lg1xx_winsys *ws, struct lg1xx_ctx *ctx)
{
   struct lg1xx_cs *cs = CALLOC_STRUCT(lg1xx_cs);

   if (!cs)
      return NULL;

   cs->ws = ws;
   cs->ctx = ctx;
   cs->ip_type = LOONGGPU_HW_IP_GFX;
   cs->ip_instance = 0;
   cs->ring = 0;
   cs->ib_flags = 0;
   cs->fence_offset = 0;

   /* §71: 复用 ctx 的 ring BO（默认 GFX）+ 共享 fence BO，不新建。 */
   cs->ib_bo = ctx->ring_gfx_bo;
   cs->ib_va = ctx->ring_gfx_va;
   cs->ib_map = lg1xx_bo_map(ctx->ring_gfx_bo);
   if (cs->ib_map == MAP_FAILED)
      goto fail;
   memset(cs->ib_map, 0, LG1XX_RING_SIZE);

   return cs;

fail:
   lg1xx_cs_destroy(cs);
   return NULL;
}

void
lg1xx_cs_destroy(struct lg1xx_cs *cs)
{
   unsigned i;

   if (!cs)
      return;

   for (i = 0; i < cs->num_bos; i++)
      lg1xx_bo_destroy(cs->bos[i]);

   /* §71: ib_bo/fence_bo 归 ctx 所有，此处不销毁。 */

   FREE(cs);
}

bool
lg1xx_cs_add_dword(struct lg1xx_cs *cs, uint32_t dword)
{
   if (!cs || cs->ib_dw >= LG1XX_IB_SIZE / 4)
      return false;

   cs->ib_map[cs->ib_dw++] = dword;
   return true;
}

void
lg1xx_cs_add_bo(struct lg1xx_cs *cs, struct lg1xx_bo *bo)
{
   if (cs->num_bos >= LG1XX_MAX_BOS)
      return;

   cs->bos[cs->num_bos++] = bo;
   bo->refcnt++;
}

void
lg1xx_cs_set_ip_type(struct lg1xx_cs *cs, uint32_t ip_type)
{
   if (!cs)
      return;

   cs->ip_type = ip_type;
   /* §71: 按 ip_type 选择 ctx 的专用 ring BO，并重置 IB 缓冲。 */
   cs->ib_dw = 0;
   if (ip_type == LOONGGPU_HW_IP_DMA) {
      cs->ib_bo = cs->ctx->ring_dma_bo;
      cs->ib_va = cs->ctx->ring_dma_va;
   } else {
      cs->ib_bo = cs->ctx->ring_gfx_bo;
      cs->ib_va = cs->ctx->ring_gfx_va;
   }
   cs->ib_map = lg1xx_bo_map(cs->ib_bo);
   if (cs->ib_map != MAP_FAILED)
      memset(cs->ib_map, 0, LG1XX_RING_SIZE);
}

void
lg1xx_cs_set_fence_offset(struct lg1xx_cs *cs, uint32_t offset)
{
   if (cs)
      cs->fence_offset = offset;
}

void
lg1xx_cs_set_ib_flags(struct lg1xx_cs *cs, uint32_t flags)
{
   if (cs)
      cs->ib_flags = flags;
}

unsigned
lg1xx_cs_used_dw(struct lg1xx_cs *cs)
{
   return cs ? cs->ib_dw : 0;
}

uint64_t
lg1xx_cs_read_fence(struct lg1xx_cs *cs)
{
   uint64_t *p;

   if (!cs || !cs->ctx || !cs->ctx->fence_bo)
      return 0;

   p = lg1xx_bo_map(cs->ctx->fence_bo);
   if (p == MAP_FAILED)
      return 0;

   __sync_synchronize();
   return *p;
}

/* C1: 共享提交核心（GFX/DMA 共用）。把 `ib` 写入按 ip_type 选中的专用 ring BO
 * （per-context 固定 VA，复用而非每次建 BO/va_alloc），刷新共享 bo_list
 * （CREATE 一次 / UPDATE 每次提交），然后发一个 CS = IB chunk（ring VA）+
 * FENCE chunk（共享 fence BO @ fence_offset）。返回提交 seq（>=1）或 0。 */
static uint64_t
lg1xx_submit_core(struct lg1xx_ctx *ctx, uint32_t ip_type, uint32_t fence_offset,
                  const uint32_t *ib, unsigned num_dw,
                  struct lg1xx_bo *const *bos, unsigned num_bos,
                  uint32_t ib_flags,
                  const struct lg1xx_submit_sync *sync)
{
   const struct lg1xx_device_info *info = lg1xx_winsys_get_device_info(ctx->ws);
   struct drm_loonggpu_cs_chunk_ib chunk_ib = {0};
   struct drm_loonggpu_cs_chunk_fence chunk_fence = {0};
   struct drm_loonggpu_cs_chunk ib_chunk = {0}, fence_chunk = {0};
   /* M3/G9: optional SYNCOBJ_IN / SYNCOBJ_OUT chunks (chunk_data points at the
    * caller-owned drm_loonggpu_cs_chunk_sem arrays; the ioctl copies them in
    * synchronously). */
   struct drm_loonggpu_cs_chunk sin_chunk = {0}, sout_chunk = {0};
   struct drm_loonggpu_bo_list_entry entries[LG1XX_CTX_MAX_BOS + LG1XX_MAX_BOS + 3];
   uint64_t chunk_ptrs[4];
   unsigned nchunks = 0;
   union drm_loonggpu_cs cs_arg = {0};
   struct lg1xx_bo *ring_bo;
   uint64_t ring_va;
   uint32_t *ring_map;
   unsigned ib_bytes, n;
   int r;

   if (ip_type == LOONGGPU_HW_IP_DMA) {
      ring_bo = ctx->ring_dma_bo;
      ring_va = ctx->ring_dma_va;
   } else {
      ring_bo = ctx->ring_gfx_bo;
      ring_va = ctx->ring_gfx_va;
   }
   if (!ring_bo || !ring_va)
      return 0;

   ring_map = lg1xx_bo_map(ring_bo);
   if (ring_map == MAP_FAILED)
      return 0;

   /* IB 写进专用 ring BO；空 IB 补一个 NOP。lg1xx_cs 路径的 ib 就是 ring_map
    * 本身（已在 cs_create/set_ip_type 时累积），memmove 自拷贝等价于 no-op。 */
   if (num_dw == 0) {
      ring_map[0] = LG1XX_IB_NOP;
      num_dw = 1;
   } else if (ib != ring_map) {
      memmove(ring_map, ib, (size_t)num_dw * 4);
   }
   ib_bytes = num_dw * 4;
   ib_bytes = align(ib_bytes, MAX2(info->gfx_ib_size_alignment, 8));

   /* C1: 共享 bo_list —— CREATE 一次 + 每次提交 UPDATE（非每次 CREATE/DESTROY）。 */
   n = lg1xx_ctx_build_bo_list(ctx, bos, num_bos, entries,
                               sizeof(entries) / sizeof(entries[0]));
   if (!lg1xx_ctx_bo_list_apply(ctx, entries, n))
      return 0;

   chunk_ib.flags = ib_flags;
   chunk_ib.va_start = ring_va;
   chunk_ib.ib_bytes = ib_bytes;
   chunk_ib.ip_type = ip_type;
   chunk_ib.ip_instance = 0;
   chunk_ib.ring = 0;

   ib_chunk.chunk_id = LOONGGPU_CHUNK_ID_IB;
   ib_chunk.length_dw = sizeof(chunk_ib) / 4;
   ib_chunk.chunk_data = (uintptr_t)&chunk_ib;

   chunk_fence.handle = lg1xx_bo_handle(ctx->fence_bo);
   chunk_fence.offset = fence_offset;

   fence_chunk.chunk_id = LOONGGPU_CHUNK_ID_FENCE;
   fence_chunk.length_dw = sizeof(chunk_fence) / 4;
   fence_chunk.chunk_data = (uintptr_t)&chunk_fence;

   chunk_ptrs[nchunks++] = (uintptr_t)&ib_chunk;
   chunk_ptrs[nchunks++] = (uintptr_t)&fence_chunk;

   /* M3/G9: GPU waits on external syncobjs before executing, and signals a set
    * of syncobjs on completion. length_dw is in dwords (num * sizeof(sem) / 4). */
   if (sync && sync->num_syncobj_in) {
      sin_chunk.chunk_id = LOONGGPU_CHUNK_ID_SYNCOBJ_IN;
      sin_chunk.length_dw = sync->num_syncobj_in *
                            sizeof(struct drm_loonggpu_cs_chunk_sem) / 4;
      sin_chunk.chunk_data = (uintptr_t)sync->syncobj_in;
      chunk_ptrs[nchunks++] = (uintptr_t)&sin_chunk;
   }
   if (sync && sync->num_syncobj_out) {
      sout_chunk.chunk_id = LOONGGPU_CHUNK_ID_SYNCOBJ_OUT;
      sout_chunk.length_dw = sync->num_syncobj_out *
                             sizeof(struct drm_loonggpu_cs_chunk_sem) / 4;
      sout_chunk.chunk_data = (uintptr_t)sync->syncobj_out;
      chunk_ptrs[nchunks++] = (uintptr_t)&sout_chunk;
   }

   cs_arg.in.ctx_id = lg1xx_ctx_id(ctx);
   cs_arg.in.bo_list_handle = ctx->bo_list_handle;
   cs_arg.in.num_chunks = nchunks;
   cs_arg.in.chunks = (uintptr_t)chunk_ptrs;

   r = lg1xx_ioctl(ctx->ws->fd, DRM_IOCTL_LOONGGPU_CS, &cs_arg);
   if (r) {
      fprintf(stderr, "lg1xx: CS failed: %s\n", strerror(errno));
      cs_arg.out.handle = 0;
   }

   /* M2 §5.2: 全局记录最近一次成功提交，供跨 context 读回构造真实 fence
    * （见 lg1xx_winsys_last_submit_fence）。seq 取 cs_arg.out.handle（== 提交
    * seq，与 lg1xx_fence_create 的 seq 同一口径），ctx_id 取本提交 context。 */
   if (!r && cs_arg.out.handle) {
      ctx->ws->last_submit_seq = cs_arg.out.handle;
      ctx->ws->last_submit_ctx_id = lg1xx_ctx_id(ctx);
      ctx->ws->last_submit_ip_type = ip_type;
   }

   /* DO NOT clear the ring BO here: CS is an async enqueue — the kernel
    * scheduler worker emits INDIRECT(va=ring_va) *after* this ioctl returns,
    * and the CP then fetches the IB from this very mapping. Clearing it now
    * zeroes the IB before CP fetch → fence=1 but CB=0 (the "首提恒 miss"
    * root cause). The next submit's memmove() overwrites the ring anyway.
    * (memset removed 2026-09-07, see 逆向/课题/首提恒miss提交路径差异定位.md) */

   return cs_arg.out.handle;
}

uint64_t
lg1xx_cs_flush(struct lg1xx_cs *cs)
{
   uint64_t seq;

   if (!cs)
      return 0;

   seq = lg1xx_submit_core(cs->ctx, cs->ip_type, cs->fence_offset,
                           cs->ib_map, cs->ib_dw,
                           cs->bos, cs->num_bos, cs->ib_flags,
                           NULL /* no syncobj chunks on the legacy cs path */);

   cs->ib_dw = 0;
   return seq;
}

/* ------------------------------------------------------------------ */
/* submit container (C1)                                              */
/* ------------------------------------------------------------------ */

/* Per-context submit container. 不持有资源：借用 ctx 的共享提交资源（共享
 * bo_list handle / 共享 fence BO / 专用 GFX+DMA ring BO），使 builder submit
 * 路径与 LG1XX_REPLICA 路径共用同一容器。last_seq 供 D1 flush 包 fence 用。 */
struct lg1xx_submit {
   struct lg1xx_ctx *ctx;
   uint64_t last_seq;
};

struct lg1xx_submit *
lg1xx_submit_create(struct lg1xx_ctx *ctx)
{
   struct lg1xx_submit *submit = CALLOC_STRUCT(lg1xx_submit);

   if (!submit)
      return NULL;
   submit->ctx = ctx;
   return submit;
}

void
lg1xx_submit_destroy(struct lg1xx_submit *submit)
{
   FREE(submit);
}

static uint64_t
lg1xx_submit_ring(struct lg1xx_submit *submit, uint32_t ip_type,
                  uint32_t fence_offset, const uint32_t *ib, unsigned num_dw,
                  struct lg1xx_bo *const *bos, unsigned num_bos,
                  const struct lg1xx_submit_sync *sync)
{
   uint64_t seq;

   if (!submit || !submit->ctx)
      return 0;

   seq = lg1xx_submit_core(submit->ctx, ip_type, fence_offset,
                           ib, num_dw, bos, num_bos, 0, sync);
   submit->last_seq = seq;
   return seq;
}

uint64_t
lg1xx_submit_gfx(struct lg1xx_submit *submit,
                 const uint32_t *ib, unsigned num_dw,
                 struct lg1xx_bo *const *bos, unsigned num_bos)
{
   return lg1xx_submit_ring(submit, LOONGGPU_HW_IP_GFX, 0 /* fence off0 */,
                            ib, num_dw, bos, num_bos, NULL);
}

uint64_t
lg1xx_submit_gfx_sync(struct lg1xx_submit *submit,
                      const uint32_t *ib, unsigned num_dw,
                      struct lg1xx_bo *const *bos, unsigned num_bos,
                      const struct lg1xx_submit_sync *sync)
{
   return lg1xx_submit_ring(submit, LOONGGPU_HW_IP_GFX, 0 /* fence off0 */,
                            ib, num_dw, bos, num_bos, sync);
}

uint64_t
lg1xx_submit_xdma(struct lg1xx_submit *submit,
                  const uint32_t *ib, unsigned num_dw,
                  struct lg1xx_bo *const *bos, unsigned num_bos)
{
   return lg1xx_submit_ring(submit, LOONGGPU_HW_IP_DMA, 16 /* fence off16 */,
                            ib, num_dw, bos, num_bos, NULL);
}

uint64_t
lg1xx_submit_read_fence(struct lg1xx_submit *submit, uint32_t ip_type)
{
   uint32_t *p;

   if (!submit || !submit->ctx || !submit->ctx->fence_bo)
      return 0;

   p = lg1xx_bo_map(submit->ctx->fence_bo);
   if (p == MAP_FAILED)
      return 0;

   __sync_synchronize();
   return p[ip_type == LOONGGPU_HW_IP_DMA ? 16 : 0];
}

uint64_t
lg1xx_submit_last_seq(struct lg1xx_submit *submit)
{
   return submit ? submit->last_seq : 0;
}
