/*
 * lg1xxv_sync.h — VkSemaphore / VkFence objects + timeline syncobj helpers.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.3: binary semaphores are backed by drm_syncobj handles and handed to
 * vkQueueSubmit as SYNCOBJ_IN/OUT chunks (via lg1xx_submit_gfx_sync); timeline
 * semaphores are backed by the SAME drm_syncobj object but their host-side
 * signal/wait/query go through the DRM-core SYNCOBJ_TIMELINE_* ioctls (the
 * kernel sets DRIVER_SYNCOBJ, so those ioctls are registered).  VkFence wraps a
 * submit seq and is polled/waited through lg1xx_fence_wait.
 *
 * Offline (no render node / stub winsys) the same objects degrade to a host
 * emulation with identical Vulkan object-graph semantics so `make check` can
 * exercise the full API surface without a GPU.
 */

#ifndef LG1XXV_SYNC_H
#define LG1XXV_SYNC_H

#include "lg1xxv_common.h"

#ifdef __cplusplus
extern "C" {
#endif

/* Opaque sync objects (full definitions live in lg1xxv_sync.c). */
struct lg1xxv_semaphore;
struct lg1xxv_fence_obj;

/* ---- VkSemaphore (binary + timeline) ------------------------------- */
VkResult lg1xxv_semaphore_create(struct lg1xxv_device *dev,
                                 VkSemaphoreType type, uint64_t initial_value,
                                 struct lg1xxv_semaphore **out);
void lg1xxv_semaphore_destroy(struct lg1xxv_device *dev,
                              struct lg1xxv_semaphore *sem);

bool lg1xxv_semaphore_is_timeline(const struct lg1xxv_semaphore *sem);

/* drm_syncobj handle in real mode (>= 0), or -1 in offline host-emulation. */
int lg1xxv_semaphore_syncobj(const struct lg1xxv_semaphore *sem);

VkResult lg1xxv_semaphore_counter_value(struct lg1xxv_device *dev,
                                        const struct lg1xxv_semaphore *sem,
                                        uint64_t *out);
VkResult lg1xxv_semaphore_signal(struct lg1xxv_device *dev,
                                 struct lg1xxv_semaphore *sem, uint64_t value);
VkResult lg1xxv_semaphore_wait(struct lg1xxv_device *dev,
                               struct lg1xxv_semaphore *sem, uint64_t value,
                               uint64_t timeout_ns);

/* Offline host-emulation helpers (queue submit path). */
void lg1xxv_semaphore_host_signal(struct lg1xxv_semaphore *sem);
bool lg1xxv_semaphore_host_signaled(const struct lg1xxv_semaphore *sem);

/* ---- VkFence ------------------------------------------------------- */
VkResult lg1xxv_fence_create(struct lg1xxv_device *dev, VkFenceCreateFlags flags,
                             struct lg1xxv_fence_obj **out);
void lg1xxv_fence_destroy(struct lg1xxv_device *dev, struct lg1xxv_fence_obj *f);
VkResult lg1xxv_fence_reset(struct lg1xxv_device *dev, struct lg1xxv_fence_obj *f);
VkResult lg1xxv_fence_status(struct lg1xxv_device *dev, struct lg1xxv_fence_obj *f);
VkResult lg1xxv_fence_wait(struct lg1xxv_device *dev, struct lg1xxv_fence_obj *f,
                           uint64_t timeout_ns);

/* Bind a fence to a just-issued submit seq (unsignals it, records the seq). */
void lg1xxv_fence_arm_on_submit(struct lg1xxv_device *dev,
                                struct lg1xxv_fence_obj *f, uint64_t seq);

#ifdef __cplusplus
}
#endif

#endif /* LG1XXV_SYNC_H */
