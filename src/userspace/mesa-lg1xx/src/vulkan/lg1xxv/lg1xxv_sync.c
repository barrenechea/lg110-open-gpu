/*
 * lg1xxv_sync.c — VkSemaphore / VkFence + timeline syncobj host ioctls.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.3 ("semaphore / timeline / fence"):
 *
 *  - Binary semaphore: backed by a drm_syncobj HANDLE created through
 *    lg1xx_syncobj_create (DRM_IOCTL_SYNCOBJ_CREATE).  vkQueueSubmit hands the
 *    wait handles as SYNCOBJ_IN and the signal handles as SYNCOBJ_OUT to
 *    lg1xx_submit_gfx_sync (the kernel loonggpu CS supports both chunks), which
 *    is the exact binary-semaphore GPU wait/signal contract.
 *
 *  - Timeline semaphore: the SAME drm_syncobj object, but host-side
 *    signal/wait/query go through the DRM-core SYNCOBJ_TIMELINE_SIGNAL /
 *    SYNCOBJ_TIMELINE_WAIT / SYNCOBJ_QUERY ioctls (registered because the
 *    loonggpu driver sets DRIVER_SYNCOBJ).  GPU-side timeline wait/signal in
 *    vkQueueSubmit is the marked V1.3 BOUNDARY: the gallium submit container
 *    (lg1xx_submit_core) only emits binary `drm_loonggpu_cs_chunk_sem`
 *    SYNCOBJ_IN/OUT chunks — the kernel's 0x08/0x09 timeline chunks are not
 *    exposed by that wrapper and the red line forbids editing gallium.
 *
 *  - VkFence: wraps a submit seq and is polled/waited through lg1xx_fence_wait
 *    (WAIT_CS).  seq==0 ("nothing submitted") is already-signalled, which the
 *    winsys reports as true without issuing WAIT_CS.
 *
 * V1.5 ("binary-semaphore wait closed-loop"): vkWaitSemaphores on a BINARY
 *    semaphore now waits through DRM_IOCTL_SYNCOBJ_WAIT (point-less), not
 *    SYNCOBJ_TIMELINE_WAIT(point=1).  A binary syncobj is signalled by the GPU
 *    via SYNCOBJ_OUT -> drm_syncobj_replace_fence (a plain fence, no timeline
 *    point/chain), so a non-zero timeline-point wait on it returns EINVAL.
 *
 * Offline (no render node) every object degrades to a host emulation with the
 * same object-graph semantics, so `make check` exercises the API surface.
 */

#include "lg1xxv_sync.h"

#include "drm-uapi/drm.h"      /* drm_syncobj_* + DRM_IOCTL_SYNCOBJ_TIMELINE_* */
#include "util/os_time.h"      /* os_time_get_nano (CLOCK_MONOTONIC ns) */

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>            /* usleep (WaitForFences WAIT_ANY poll grain) */

/* ------------------------------------------------------------------ */
/* objects                                                             */
/* ------------------------------------------------------------------ */

struct lg1xxv_semaphore {
   struct lg1xxv_device *dev;
   bool timeline;
   int  syncobj;         /* real mode: drm_syncobj handle (>= 0); -1 offline */
   bool signaled;        /* offline binary emulation                       */
   uint64_t value;       /* offline timeline counter / cached real value   */
};

struct lg1xxv_fence_obj {
   struct lg1xxv_device *dev;
   bool   signaled;
   bool   armed;         /* a submit has bound this fence (seq is valid)   */
   uint64_t seq;         /* submit seq, real mode                          */
   struct lg1xxv_fence *winsys_fence;   /* lazy real fence (seq wrapper)    */
};

/* ------------------------------------------------------------------ */
/* DRM-core timeline syncobj ioctls (host-side; the ws fd is dup'd)   */
/* ------------------------------------------------------------------ */

static int
syncobj_timeline_signal(int fd, uint32_t handle, uint64_t point)
{
   struct drm_syncobj_timeline_array arg;

   memset(&arg, 0, sizeof(arg));
   arg.handles = (uint64_t)(uintptr_t)&handle;
   arg.points  = (uint64_t)(uintptr_t)&point;
   arg.count_handles = 1;
   arg.flags = 0;
   return ioctl(fd, DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, &arg);
}

static int
syncobj_query(int fd, uint32_t handle, uint64_t *point_out)
{
   struct drm_syncobj_timeline_array arg;

   memset(&arg, 0, sizeof(arg));
   arg.handles = (uint64_t)(uintptr_t)&handle;
   arg.points  = (uint64_t)(uintptr_t)point_out;
   arg.count_handles = 1;
   arg.flags = 0;   /* last SIGNALED point (vkGetSemaphoreCounterValue) */
   return ioctl(fd, DRM_IOCTL_SYNCOBJ_QUERY, &arg);
}

/* Wait one (handle, point) with an absolute CLOCK_MONOTONIC deadline.
 * Returns 0 = signalled, -ETIME = timeout, <0 = other error. */
static int
syncobj_timeline_wait1(int fd, uint32_t handle, uint64_t point,
                       int64_t deadline_ns, uint32_t flags)
{
   struct drm_syncobj_timeline_wait arg;

   memset(&arg, 0, sizeof(arg));
   arg.handles = (uint64_t)(uintptr_t)&handle;
   arg.points  = (uint64_t)(uintptr_t)&point;
   arg.timeout_nsec = deadline_ns;
   arg.count_handles = 1;
   arg.flags = flags;
   return ioctl(fd, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &arg) == 0
             ? 0 : -errno;
}

/* Wait an array of (handle, point) with WAIT_ALL or WAIT_ANY in one ioctl.
 * TIMELINE wait: points[] carries the target timeline point of each handle. */
static int
syncobj_timeline_wait_n(int fd, const uint32_t *handles,
                        const uint64_t *points, uint32_t count,
                        int64_t deadline_ns, bool wait_all)
{
   struct drm_syncobj_timeline_wait arg;

   memset(&arg, 0, sizeof(arg));
   arg.handles = (uint64_t)(uintptr_t)handles;
   arg.points  = (uint64_t)(uintptr_t)points;
   arg.timeout_nsec = deadline_ns;
   arg.count_handles = count;
   arg.flags = wait_all ? DRM_SYNCOBJ_WAIT_FLAGS_WAIT_ALL : 0;
   return ioctl(fd, DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, &arg) == 0
             ? 0 : -errno;
}

/* Wait an array of BINARY syncobj handles (point-less) with WAIT_ALL/WAIT_ANY.
 * DRM_IOCTL_SYNCOBJ_WAIT is the binary contract: the core resolves each handle
 * at timeline point 0 ("set to zero for binary syncobjs", drm_syncobj_eventfd).
 * Using SYNCOBJ_TIMELINE_WAIT with point=1 on a binary syncobj — one that the
 * GPU signals via SYNCOBJ_OUT -> drm_syncobj_replace_fence (a plain fence, no
 * timeline point) — returns EINVAL, which is the binary-semaphore wait bug. */
static int
syncobj_wait_n(int fd, const uint32_t *handles, uint32_t count,
               int64_t deadline_ns, bool wait_all)
{
   struct drm_syncobj_wait arg;

   memset(&arg, 0, sizeof(arg));
   arg.handles = (uint64_t)(uintptr_t)handles;
   arg.timeout_nsec = deadline_ns;
   arg.count_handles = count;
   arg.flags = wait_all ? DRM_SYNCOBJ_WAIT_FLAGS_WAIT_ALL : 0;
   return ioctl(fd, DRM_IOCTL_SYNCOBJ_WAIT, &arg) == 0
             ? 0 : -errno;
}

/* Vulkan relative timeout -> absolute CLOCK_MONOTONIC ns (INT64_MAX = ∞). */
static int64_t
abs_deadline(uint64_t rel_ns)
{
   int64_t now;

   if (rel_ns == UINT64_MAX)
      return INT64_MAX;

   now = os_time_get_nano();
   if (rel_ns > (uint64_t)(INT64_MAX - now))
      return INT64_MAX;
   return now + (int64_t)rel_ns;
}

static bool
is_real(const struct lg1xxv_device *dev)
{
   return dev != NULL && dev->ws_handle != NULL;
}

/* ------------------------------------------------------------------ */
/* VkSemaphore                                                         */
/* ------------------------------------------------------------------ */

VkResult
lg1xxv_semaphore_create(struct lg1xxv_device *dev, VkSemaphoreType type,
                        uint64_t initial_value, struct lg1xxv_semaphore **out)
{
   struct lg1xxv_semaphore *sem;

   if (out == NULL || dev == NULL ||
       (type != VK_SEMAPHORE_TYPE_BINARY && type != VK_SEMAPHORE_TYPE_TIMELINE))
      return VK_ERROR_INITIALIZATION_FAILED;

   /* Binary semaphores must start unsignaled (initial value N/A). */
   if (type == VK_SEMAPHORE_TYPE_BINARY && initial_value != 0)
      return VK_ERROR_INITIALIZATION_FAILED;

   sem = calloc(1, sizeof(*sem));
   if (sem == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;

   sem->dev = dev;
   sem->timeline = (type == VK_SEMAPHORE_TYPE_TIMELINE);
   sem->syncobj = -1;
   sem->signaled = false;
   sem->value = initial_value;

   if (is_real(dev)) {
      int handle = dev->ws->syncobj_create(dev->ws_handle, 0);
      int fd;

      if (handle < 0) {
         free(sem);
         return VK_ERROR_OUT_OF_DEVICE_MEMORY;
      }
      sem->syncobj = handle;

      /* Timeline with a non-zero initial value: host-signal to that point. */
      if (sem->timeline && initial_value != 0) {
         fd = dev->ws->ws_fd(dev->ws_handle);
         if (fd < 0 || syncobj_timeline_signal(fd, (uint32_t)handle,
                                               initial_value) != 0) {
            dev->ws->syncobj_destroy(dev->ws_handle, (uint32_t)handle);
            free(sem);
            return VK_ERROR_DEVICE_LOST;
         }
      }
   }

   *out = sem;
   return VK_SUCCESS;
}

void
lg1xxv_semaphore_destroy(struct lg1xxv_device *dev,
                         struct lg1xxv_semaphore *sem)
{
   if (sem == NULL)
      return;
   if (sem->syncobj >= 0 && dev != NULL && dev->ws_handle != NULL)
      dev->ws->syncobj_destroy(dev->ws_handle, (uint32_t)sem->syncobj);
   free(sem);
}

bool
lg1xxv_semaphore_is_timeline(const struct lg1xxv_semaphore *sem)
{
   return sem != NULL && sem->timeline;
}

int
lg1xxv_semaphore_syncobj(const struct lg1xxv_semaphore *sem)
{
   return sem ? sem->syncobj : -1;
}

void
lg1xxv_semaphore_host_signal(struct lg1xxv_semaphore *sem)
{
   if (sem == NULL)
      return;
   if (sem->timeline)
      sem->value++;   /* offline: each submit signal advances the counter */
   else
      sem->signaled = true;
}

bool
lg1xxv_semaphore_host_signaled(const struct lg1xxv_semaphore *sem)
{
   return sem != NULL && (sem->timeline ? (sem->value > 0) : sem->signaled);
}

VkResult
lg1xxv_semaphore_counter_value(struct lg1xxv_device *dev,
                               const struct lg1xxv_semaphore *sem,
                               uint64_t *out)
{
   uint64_t value = 0;
   int r;

   if (out == NULL || sem == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (sem->syncobj >= 0 && dev != NULL && dev->ws_handle != NULL) {
      int fd = dev->ws->ws_fd(dev->ws_handle);
      if (fd < 0)
         return VK_ERROR_DEVICE_LOST;
      r = syncobj_query(fd, (uint32_t)sem->syncobj, &value);
      if (r != 0) {
         fprintf(stderr, "lg1xxv: SYNCOBJ_QUERY failed: %s\n", strerror(-r));
         return VK_ERROR_DEVICE_LOST;
      }
   } else {
      /* offline: binary -> 0/1, timeline -> cached counter. */
      value = sem->timeline ? sem->value : (sem->signaled ? 1 : 0);
   }

   *out = value;
   return VK_SUCCESS;
}

VkResult
lg1xxv_semaphore_signal(struct lg1xxv_device *dev,
                        struct lg1xxv_semaphore *sem, uint64_t value)
{
   int r;

   if (sem == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   /* vkSignalSemaphore is timeline-only. */
   if (!sem->timeline)
      return VK_ERROR_FEATURE_NOT_PRESENT;

   if (sem->syncobj >= 0 && dev != NULL && dev->ws_handle != NULL) {
      int fd = dev->ws->ws_fd(dev->ws_handle);
      if (fd < 0)
         return VK_ERROR_DEVICE_LOST;
      r = syncobj_timeline_signal(fd, (uint32_t)sem->syncobj, value);
      if (r != 0) {
         fprintf(stderr, "lg1xxv: SYNCOBJ_TIMELINE_SIGNAL failed: %s\n",
                 strerror(errno));
         return VK_ERROR_DEVICE_LOST;
      }
   }

   /* Monotonic counter: offline we track it locally. */
   if (value > sem->value)
      sem->value = value;
   return VK_SUCCESS;
}

VkResult
lg1xxv_semaphore_wait(struct lg1xxv_device *dev,
                      struct lg1xxv_semaphore *sem, uint64_t value,
                      uint64_t timeout_ns)
{
   int r;

   if (sem == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (sem->syncobj >= 0 && dev != NULL && dev->ws_handle != NULL) {
      int fd = dev->ws->ws_fd(dev->ws_handle);
      if (fd < 0)
         return VK_ERROR_DEVICE_LOST;
      r = syncobj_timeline_wait1(fd, (uint32_t)sem->syncobj, value,
                                 abs_deadline(timeout_ns), 0);
      if (r == 0)
         return VK_SUCCESS;
      if (r == -ETIME)
         return VK_TIMEOUT;
      fprintf(stderr, "lg1xxv: SYNCOBJ_TIMELINE_WAIT failed: %s\n",
              strerror(-r));
      return VK_ERROR_DEVICE_LOST;
   }

   /* offline host emulation (non-blocking): binary signalled? counter >= value? */
   if (sem->timeline)
      return (sem->value >= value) ? VK_SUCCESS : VK_TIMEOUT;
   return sem->signaled ? VK_SUCCESS : VK_TIMEOUT;
}

/* ------------------------------------------------------------------ */
/* VkFence                                                             */
/* ------------------------------------------------------------------ */

VkResult
lg1xxv_fence_create(struct lg1xxv_device *dev, VkFenceCreateFlags flags,
                    struct lg1xxv_fence_obj **out)
{
   struct lg1xxv_fence_obj *f;

   if (out == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   f = calloc(1, sizeof(*f));
   if (f == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;

   f->dev = dev;
   f->signaled = (flags & VK_FENCE_CREATE_SIGNALED_BIT) != 0;
   f->armed = false;
   f->seq = 0;
   f->winsys_fence = NULL;

   *out = f;
   return VK_SUCCESS;
}

void
lg1xxv_fence_destroy(struct lg1xxv_device *dev, struct lg1xxv_fence_obj *f)
{
   if (f == NULL)
      return;
   if (f->winsys_fence != NULL && dev != NULL)
      dev->ws->fence_destroy(f->winsys_fence);
   free(f);
}

VkResult
lg1xxv_fence_reset(struct lg1xxv_device *dev, struct lg1xxv_fence_obj *f)
{
   if (f == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;
   if (f->winsys_fence != NULL && dev != NULL) {
      dev->ws->fence_destroy(f->winsys_fence);
      f->winsys_fence = NULL;
   }
   f->signaled = false;
   f->armed = false;
   f->seq = 0;
   return VK_SUCCESS;
}

void
lg1xxv_fence_arm_on_submit(struct lg1xxv_device *dev,
                           struct lg1xxv_fence_obj *f, uint64_t seq)
{
   if (f == NULL)
      return;
   /* Offline host emulation is synchronous -> already done.  A seq==0 real
    * fence ("nothing submitted") is also already-signalled per the winsys. */
   if (!is_real(dev) || seq == 0) {
      f->signaled = true;
      f->armed = false;
      f->seq = 0;
      return;
   }
   f->signaled = false;
   f->armed = true;
   f->seq = seq;
}

/* Internal tri-state poll: VK_SUCCESS (signalled), VK_NOT_READY (unsignalled
 * and never submitted), VK_TIMEOUT (deadline passed while unsignalled), or a
 * device-lost error.  `deadline_ns` is an absolute CLOCK_MONOTONIC deadline. */
static VkResult
lg1xxv_fence_poll(struct lg1xxv_device *dev, struct lg1xxv_fence_obj *f,
                  uint64_t deadline_ns)
{
   if (f == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;
   if (f->signaled)
      return VK_SUCCESS;
   /* Never armed == never submitted == stays unsignalled. */
   if (!f->armed)
      return VK_NOT_READY;

   /* Real mode: WAIT_CS on the wrapped seq (lazy fence object).  The fence
    * MUST be created on the same ctx vkQueueSubmit used (clear_ctx->ctx /
    * ctx2, via lg1xxv_device_submit_ctx): WAIT_CS(handle=seq, ctx_id=...)
    * resolves the seq per-ctx_id, so a fence on dev->ctx (ctx1) — which never
    * submitted this seq — would return EINVAL (V1.4 ctx-consistency fix). */
   if (dev != NULL && dev->ws_handle != NULL) {
      struct lg1xxv_ctx *submit_ctx = lg1xxv_device_submit_ctx(dev);
      bool ok;

      if (f->winsys_fence == NULL)
         f->winsys_fence = dev->ws->fence_create(submit_ctx, f->seq);
      if (f->winsys_fence == NULL)
         return VK_ERROR_DEVICE_LOST;

      ok = dev->ws->fence_wait(f->winsys_fence, deadline_ns);
      if (ok) {
         f->signaled = true;
         return VK_SUCCESS;
      }
      return VK_TIMEOUT;
   }

   /* Offline: synchronous host emulation already signalled the fence on arm. */
   f->signaled = true;
   return VK_SUCCESS;
}

VkResult
lg1xxv_fence_status(struct lg1xxv_device *dev, struct lg1xxv_fence_obj *f)
{
   /* Non-blocking poll: pass an already-elapsed absolute deadline so
    * lg1xx_fence_wait returns immediately (WAIT_CS with a past deadline). */
   VkResult r = lg1xxv_fence_poll(dev, f, (uint64_t)os_time_get_nano());
   return (r == VK_SUCCESS) ? VK_SUCCESS : VK_NOT_READY;
}

VkResult
lg1xxv_fence_wait(struct lg1xxv_device *dev, struct lg1xxv_fence_obj *f,
                  uint64_t timeout_ns)
{
   VkResult r = lg1xxv_fence_poll(dev, f, (uint64_t)abs_deadline(timeout_ns));
   /* A never-submitted fence stays unsignalled: wait reports a timeout. */
   return (r == VK_NOT_READY) ? VK_TIMEOUT : r;
}

/* ------------------------------------------------------------------ */
/* Vulkan entry points                                                 */
/* ------------------------------------------------------------------ */

VkResult
lg1xxv_CreateSemaphore(VkDevice _device, const VkSemaphoreCreateInfo *pCreateInfo,
                       const VkAllocationCallbacks *pAllocator, VkSemaphore *pSemaphore)
{
   struct lg1xxv_device *dev = (struct lg1xxv_device *)_device;
   const VkSemaphoreTypeCreateInfo *stci = NULL;
   VkSemaphoreType type = VK_SEMAPHORE_TYPE_BINARY;
   uint64_t initial_value = 0;
   struct lg1xxv_semaphore *sem = NULL;
   VkResult r;

   (void)pAllocator;

   if (pSemaphore == NULL || pCreateInfo == NULL ||
       pCreateInfo->sType != VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;

   /* VkSemaphoreTypeCreateInfo rides the pNext chain (timeline only). */
   for (const void *p = pCreateInfo->pNext; p != NULL; ) {
      const struct lg1xxv_pnext *base = (const struct lg1xxv_pnext *)p;
      if (base->sType == VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO) {
         stci = (const VkSemaphoreTypeCreateInfo *)p;
         break;
      }
      p = base->pNext;
   }

   if (stci != NULL) {
      /* Timeline semaphore requires the extension to be enabled. */
      if (!dev->timeline_enabled)
         return VK_ERROR_FEATURE_NOT_PRESENT;
      type = stci->semaphoreType;
      initial_value = stci->initialValue;
   }

   r = lg1xxv_semaphore_create(dev, type, initial_value, &sem);
   if (r != VK_SUCCESS)
      return r;

   *pSemaphore = (VkSemaphore)sem;
   return VK_SUCCESS;
}

void
lg1xxv_DestroySemaphore(VkDevice device, VkSemaphore semaphore,
                        const VkAllocationCallbacks *pAllocator)
{
   (void)pAllocator;
   lg1xxv_semaphore_destroy((struct lg1xxv_device *)device,
                            (struct lg1xxv_semaphore *)semaphore);
}

VkResult
lg1xxv_CreateFence(VkDevice device, const VkFenceCreateInfo *pCreateInfo,
                   const VkAllocationCallbacks *pAllocator, VkFence *pFence)
{
   struct lg1xxv_fence_obj *f = NULL;
   VkResult r;

   (void)pAllocator;

   if (pFence == NULL || pCreateInfo == NULL ||
       pCreateInfo->sType != VK_STRUCTURE_TYPE_FENCE_CREATE_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;

   r = lg1xxv_fence_create((struct lg1xxv_device *)device,
                           pCreateInfo->flags, &f);
   if (r != VK_SUCCESS)
      return r;

   *pFence = (VkFence)f;
   return VK_SUCCESS;
}

void
lg1xxv_DestroyFence(VkDevice device, VkFence fence,
                    const VkAllocationCallbacks *pAllocator)
{
   (void)pAllocator;
   lg1xxv_fence_destroy((struct lg1xxv_device *)device,
                        (struct lg1xxv_fence_obj *)fence);
}

VkResult
lg1xxv_ResetFences(VkDevice device, uint32_t fenceCount, const VkFence *pFences)
{
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;
   uint32_t i;

   if (fenceCount > 0 && pFences == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;
   for (i = 0; i < fenceCount; i++) {
      VkResult r = lg1xxv_fence_reset(dev, (struct lg1xxv_fence_obj *)pFences[i]);
      if (r != VK_SUCCESS)
         return r;
   }
   return VK_SUCCESS;
}

VkResult
lg1xxv_GetFenceStatus(VkDevice device, VkFence fence)
{
   return lg1xxv_fence_status((struct lg1xxv_device *)device,
                              (struct lg1xxv_fence_obj *)fence);
}

VkResult
lg1xxv_WaitForFences(VkDevice device, uint32_t fenceCount, const VkFence *pFences,
                     VkBool32 waitAll, uint64_t timeout)
{
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;
   int64_t deadline;
   uint32_t i;

   if (fenceCount > 0 && pFences == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;
   if (fenceCount == 0)
      return VK_SUCCESS;

   deadline = abs_deadline(timeout);

   if (waitAll) {
      for (i = 0; i < fenceCount; i++) {
         struct lg1xxv_fence_obj *f = (struct lg1xxv_fence_obj *)pFences[i];
         VkResult r = lg1xxv_fence_poll(dev, f, (uint64_t)deadline);
         if (r == VK_NOT_READY)
            return VK_TIMEOUT;      /* never-submitted fence stays unsignalled */
         if (r != VK_SUCCESS)
            return r;
      }
      return VK_SUCCESS;
   }

   /* waitAll == VK_FALSE: succeed as soon as any fence is done. */
   for (;;) {
      for (i = 0; i < fenceCount; i++) {
         struct lg1xxv_fence_obj *f = (struct lg1xxv_fence_obj *)pFences[i];
         if (lg1xxv_fence_poll(dev, f, (uint64_t)os_time_get_nano()) == VK_SUCCESS)
            return VK_SUCCESS;
      }
      if (os_time_get_nano() >= deadline)
         return VK_TIMEOUT;
      usleep(1000);   /* 1 ms poll grain; bounded by the absolute deadline */
   }
}

VkResult
lg1xxv_GetSemaphoreCounterValue(VkDevice device, VkSemaphore semaphore,
                                uint64_t *pValue)
{
   return lg1xxv_semaphore_counter_value((struct lg1xxv_device *)device,
                                         (struct lg1xxv_semaphore *)semaphore,
                                         pValue);
}

VkResult
lg1xxv_WaitSemaphores(VkDevice device, const VkSemaphoreWaitInfo *pWaitInfo,
                      uint64_t timeout)
{
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;
   struct lg1xxv_semaphore **sems;
   uint32_t *bin_handles = NULL;
   uint32_t *tl_handles = NULL;
   uint64_t *tl_points = NULL;
   uint32_t count, i, nbin, ntl;
   bool wait_all, any_timeline = false;
   VkResult r = VK_SUCCESS;

   if (pWaitInfo == NULL ||
       pWaitInfo->sType != VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO ||
       pWaitInfo->semaphoreCount == 0 || pWaitInfo->pSemaphores == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   count = pWaitInfo->semaphoreCount;
   wait_all = (pWaitInfo->flags & VK_SEMAPHORE_WAIT_ANY_BIT) == 0;

   sems = calloc(count, sizeof(*sems));
   if (sems == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;
   for (i = 0; i < count; i++) {
      sems[i] = (struct lg1xxv_semaphore *)pWaitInfo->pSemaphores[i];
      if (sems[i] == NULL) {
         r = VK_ERROR_INITIALIZATION_FAILED;
         goto out;
      }
      if (lg1xxv_semaphore_is_timeline(sems[i]))
         any_timeline = true;
   }

   /* pValues is required iff any semaphore is a timeline semaphore. */
   if (any_timeline && pWaitInfo->pValues == NULL) {
      r = VK_ERROR_INITIALIZATION_FAILED;
      goto out;
   }

   if (is_real(dev)) {
      int fd = dev->ws->ws_fd(dev->ws_handle);
      int64_t deadline = abs_deadline(timeout);
      int rc = 0;

      if (fd < 0) {
         r = VK_ERROR_DEVICE_LOST;
         goto out;
      }

      /* Split binary vs timeline.  Binary syncobjs are point-less and MUST
       * wait through DRM_IOCTL_SYNCOBJ_WAIT (core resolves point 0); only
       * timeline syncobjs take a non-zero point through SYNCOBJ_TIMELINE_WAIT.
       * V1.5 fix: SYNCOBJ_TIMELINE_WAIT(point=1) on a binary syncobj — which
       * the GPU signals via SYNCOBJ_OUT -> drm_syncobj_replace_fence, i.e. a
       * plain fence with no timeline point — returns EINVAL. */
      nbin = ntl = 0;
      for (i = 0; i < count; i++) {
         if (lg1xxv_semaphore_is_timeline(sems[i]))
            ntl++;
         else
            nbin++;
      }

      if (nbin) {
         bin_handles = calloc(nbin, sizeof(*bin_handles));
         if (bin_handles == NULL) {
            r = VK_ERROR_OUT_OF_HOST_MEMORY;
            goto out;
         }
      }
      if (ntl) {
         tl_handles = calloc(ntl, sizeof(*tl_handles));
         tl_points  = calloc(ntl, sizeof(*tl_points));
         if (tl_handles == NULL || tl_points == NULL) {
            r = VK_ERROR_OUT_OF_HOST_MEMORY;
            goto out;
         }
      }

      nbin = ntl = 0;
      for (i = 0; i < count; i++) {
         if (lg1xxv_semaphore_is_timeline(sems[i])) {
            tl_handles[ntl] = (uint32_t)lg1xxv_semaphore_syncobj(sems[i]);
            tl_points[ntl]  = pWaitInfo->pValues[i];
            ntl++;
         } else {
            bin_handles[nbin++] =
               (uint32_t)lg1xxv_semaphore_syncobj(sems[i]);
         }
      }

      if (nbin == 0) {
         /* timeline-only */
         rc = syncobj_timeline_wait_n(fd, tl_handles, tl_points, ntl,
                                      deadline, wait_all);
      } else if (ntl == 0) {
         /* binary-only (the binary-semaphore wait path) */
         rc = syncobj_wait_n(fd, bin_handles, nbin, deadline, wait_all);
      } else {
         /* mixed binary + timeline: wait each group, sharing one deadline. */
         rc = syncobj_wait_n(fd, bin_handles, nbin, deadline, wait_all);
         if (wait_all) {
            if (rc == 0)
               rc = syncobj_timeline_wait_n(fd, tl_handles, tl_points, ntl,
                                            deadline, true);
         } else if (rc != 0) {
            rc = syncobj_timeline_wait_n(fd, tl_handles, tl_points, ntl,
                                         deadline, false);
         }
      }

      if (rc == 0)
         r = VK_SUCCESS;
      else if (rc == -ETIME)
         r = VK_TIMEOUT;
      else {
         fprintf(stderr, "lg1xxv: SYNCOBJ_WAIT/TIMELINE_WAIT failed: %s\n",
                 strerror(-rc));
         r = VK_ERROR_DEVICE_LOST;
      }
   } else {
      /* offline host emulation. */
      for (i = 0; i < count; i++) {
         uint64_t v = lg1xxv_semaphore_is_timeline(sems[i])
                         ? pWaitInfo->pValues[i] : 1;
         VkResult one = lg1xxv_semaphore_wait(dev, sems[i], v, timeout);
         if (wait_all && one != VK_SUCCESS) {
            r = one;
            break;
         }
         if (!wait_all && one == VK_SUCCESS) {
            r = VK_SUCCESS;
            break;
         }
      }
      if (!wait_all && r != VK_SUCCESS)
         r = VK_TIMEOUT;
   }

out:
   free(bin_handles);
   free(tl_handles);
   free(tl_points);
   free(sems);
   return r;
}

VkResult
lg1xxv_SignalSemaphore(VkDevice device, const VkSemaphoreSignalInfo *pSignalInfo)
{
   if (pSignalInfo == NULL ||
       pSignalInfo->sType != VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;

   return lg1xxv_semaphore_signal((struct lg1xxv_device *)device,
                                  (struct lg1xxv_semaphore *)pSignalInfo->semaphore,
                                  pSignalInfo->value);
}
