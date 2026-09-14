/*
 * lg1xxv_queue.c — VkQueue submit / wait (V1.0 structure-laying milestone).
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.0: vkQueueSubmit performs a HOST-side emulation of the recorded clear
 * (vkCmdClearColorImage -> write the clear colour into the bound image's
 * mapped device memory).  This lets the offline self-test prove the full
 * object graph "allocate -> bind image -> clear -> readback" WITHOUT a GPU.
 * It is clearly not real rendering.
 *
 * V1.2 ("V1.2 接 lg1xx winsys"): vkQueueSubmit instead calls
 * lg1xxv_clear_submit() (DRAW#1, see lg1xxv_clear.h) which submits the real
 * h13/h14 clear IB via the lg1xx submit container; vkQueueWaitIdle waits the
 * resulting fence via lg1xx_fence_wait() + lg1xx_cb_read().
 *
 * V1.3 ("semaphore / timeline / fence"): vkQueueSubmit wires binary semaphores
 * onto the submit container's SYNCOBJ_IN/OUT chunks (lg1xx_submit_gfx_sync),
 * arms the optional VkFence with the submit seq, and vkQueueWaitIdle emits the
 * lg1xx_cb_read px0 verdict on real HW.  Timeline semaphores in a submit are
 * the marked V1.3 boundary (VK_ERROR_FEATURE_NOT_PRESENT): the gallium submit
 * core only emits binary SYNCOBJ_IN/OUT chunks.
 */

#include "lg1xxv_common.h"
#include "lg1xxv_clear.h"
#include "lg1xxv_sync.h"

/* Real gallium readback (linked verbatim; lg1xx_cb_read px0 verdict). */
#include "lg1xx_readback.h"

#include <stdlib.h>
#include <string.h>

/* V1.0 host emulation: paint the clear colour over the image's bound memory. */
static void
lg1xxv_queue_host_clear(struct lg1xxv_cmd_buffer *cb)
{
   struct lg1xxv_image *img = cb->clear_image;
   struct lg1xxv_device_memory *mem = img ? img->memory : NULL;
   uint8_t bgra[4];
   uint8_t *dst;
   VkDeviceSize npix, i;

   if (img == NULL || mem == NULL || mem->map == NULL)
      return;
   if (img->memory_offset + img->size > mem->map_size)
      return;

   lg1xxv_clear_float_to_bgra8(cb->clear_color.float32[0],
                               cb->clear_color.float32[1],
                               cb->clear_color.float32[2],
                               cb->clear_color.float32[3], bgra);

   dst = (uint8_t *)mem->map + img->memory_offset;
   npix = img->size / LG1XXV_BGRA8_BYTES_PER_TEXEL;
   for (i = 0; i < npix; i++) {
      dst[i * 4 + 0] = bgra[0];   /* B */
      dst[i * 4 + 1] = bgra[1];   /* G */
      dst[i * 4 + 2] = bgra[2];   /* R */
      dst[i * 4 + 3] = bgra[3];   /* A */
   }
}

/* V1.2/V1.3: submit one recorded clear through the real DRAW#1 path with
 * optional SYNCOBJ_IN/OUT chunks (binary semaphores).  Returns VK_SUCCESS on
 * submit; q->last_seq / q->last_cb_bo are advanced on success. */
static VkResult
lg1xxv_queue_submit_clear(struct lg1xxv_queue *q, struct lg1xxv_cmd_buffer *cb,
                          const struct lg1xxv_submit_sync *sync)
{
   struct lg1xxv_device *dev = q->device;
   struct lg1xxv_image *img = cb->clear_image;
   struct lg1xxv_clear_params p;
   uint64_t seq = 0;

   memset(&p, 0, sizeof(p));
   p.clear_r   = cb->clear_color.float32[0];
   p.clear_g   = cb->clear_color.float32[1];
   p.clear_b   = cb->clear_color.float32[2];
   p.clear_a   = cb->clear_color.float32[3];
   p.cb_va     = img ? img->cb_va : 0;
   p.cb_bo     = (img && img->memory) ? img->memory->bo : NULL;
   p.cb_width  = img ? img->extent.width : 0;
   p.cb_height = img ? img->extent.height : 0;

   if (!lg1xxv_clear_submit(dev->clear_ctx, &p, sync, &seq))
      return VK_ERROR_DEVICE_LOST;
   q->last_seq = seq;
   q->last_cb_bo = p.cb_bo;
   q->last_cb_size = img ? img->size : 0;
   return VK_SUCCESS;
}

/* V1.3: offline host-emulation of the binary-semaphore signal/wait of one
 * submit (real mode routes through SYNCOBJ_IN/OUT instead). */
static VkResult
lg1xxv_queue_host_semaphores(struct lg1xxv_device *dev, const VkSubmitInfo *si)
{
   uint32_t i;

   (void)dev;
   for (i = 0; i < si->waitSemaphoreCount; i++) {
      struct lg1xxv_semaphore *sem =
         (struct lg1xxv_semaphore *)si->pWaitSemaphores[i];
      /* Offline is synchronous single-threaded: a host wait cannot block, so
       * the wait is a no-op (documented offline-fallback semantics). */
      (void)sem;
   }
   for (i = 0; i < si->signalSemaphoreCount; i++) {
      struct lg1xxv_semaphore *sem =
         (struct lg1xxv_semaphore *)si->pSignalSemaphores[i];
      lg1xxv_semaphore_host_signal(sem);
   }
   return VK_SUCCESS;
}

VkResult
lg1xxv_QueueSubmit(VkQueue queue, uint32_t submitCount,
                   const VkSubmitInfo *pSubmits, VkFence fence)
{
   struct lg1xxv_queue *q = (struct lg1xxv_queue *)queue;
   struct lg1xxv_device *dev;
   struct lg1xxv_fence_obj *fobj = (struct lg1xxv_fence_obj *)fence;
   uint64_t fence_seq = 0;
   uint32_t s;

   if (q == NULL || q->device == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;
   dev = q->device;
   if (submitCount > 0 && pSubmits == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   for (s = 0; s < submitCount; s++) {
      const VkSubmitInfo *si = &pSubmits[s];
      const VkTimelineSemaphoreSubmitInfo *tsi = NULL;
      struct lg1xxv_submit_sync sync;
      uint32_t *syncobj_in = NULL, *syncobj_out = NULL;
      uint32_t ni = 0, no = 0, i, c;
      bool real;

      if (si->sType != VK_STRUCTURE_TYPE_SUBMIT_INFO)
         return VK_ERROR_INITIALIZATION_FAILED;

      /* Locate VkTimelineSemaphoreSubmitInfo in the pNext chain. */
      for (const void *p = si->pNext; p != NULL; ) {
         const struct lg1xxv_pnext *b = (const struct lg1xxv_pnext *)p;
         if (b->sType == VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO) {
            tsi = (const VkTimelineSemaphoreSubmitInfo *)p;
            break;
         }
         p = b->pNext;
      }

      /* V1.3 boundary: timeline wait/signal inside a submit.  The gallium
       * submit core (lg1xx_submit_core) only emits binary `drm_loonggpu_cs_
       * chunk_sem` SYNCOBJ_IN/OUT chunks; the kernel's 0x08/0x09 timeline
       * chunks are not exposed there and the red line forbids editing gallium. */
      if (tsi != NULL &&
          (tsi->waitSemaphoreValueCount > 0 ||
           tsi->signalSemaphoreValueCount > 0))
         return VK_ERROR_FEATURE_NOT_PRESENT;

      /* Reject timeline semaphores passed as binary wait/signal too. */
      for (i = 0; i < si->waitSemaphoreCount; i++) {
         struct lg1xxv_semaphore *sem =
            (struct lg1xxv_semaphore *)si->pWaitSemaphores[i];
         if (sem == NULL)
            return VK_ERROR_INITIALIZATION_FAILED;
         if (lg1xxv_semaphore_is_timeline(sem))
            return VK_ERROR_FEATURE_NOT_PRESENT;
      }
      for (i = 0; i < si->signalSemaphoreCount; i++) {
         struct lg1xxv_semaphore *sem =
            (struct lg1xxv_semaphore *)si->pSignalSemaphores[i];
         if (sem == NULL)
            return VK_ERROR_INITIALIZATION_FAILED;
         if (lg1xxv_semaphore_is_timeline(sem))
            return VK_ERROR_FEATURE_NOT_PRESENT;
      }

      memset(&sync, 0, sizeof(sync));
      real = (dev->clear_ctx != NULL && dev->ws_handle != NULL);

      if (real) {
         /* Collect the drm_syncobj handles for SYNCOBJ_IN/OUT chunks. */
         if (si->waitSemaphoreCount > 0) {
            syncobj_in = calloc(si->waitSemaphoreCount, sizeof(*syncobj_in));
            if (syncobj_in == NULL)
               return VK_ERROR_OUT_OF_HOST_MEMORY;
         }
         if (si->signalSemaphoreCount > 0) {
            syncobj_out = calloc(si->signalSemaphoreCount, sizeof(*syncobj_out));
            if (syncobj_out == NULL) {
               free(syncobj_in);
               return VK_ERROR_OUT_OF_HOST_MEMORY;
            }
         }
         for (i = 0; i < si->waitSemaphoreCount; i++)
            syncobj_in[ni++] = (uint32_t)lg1xxv_semaphore_syncobj(
               (struct lg1xxv_semaphore *)si->pWaitSemaphores[i]);
         for (i = 0; i < si->signalSemaphoreCount; i++)
            syncobj_out[no++] = (uint32_t)lg1xxv_semaphore_syncobj(
               (struct lg1xxv_semaphore *)si->pSignalSemaphores[i]);
         sync.syncobj_in = syncobj_in;
         sync.num_syncobj_in = ni;
         sync.syncobj_out = syncobj_out;
         sync.num_syncobj_out = no;
      }

      for (c = 0; c < si->commandBufferCount; c++) {
         struct lg1xxv_cmd_buffer *cb =
            (struct lg1xxv_cmd_buffer *)si->pCommandBuffers[c];

         if (cb == NULL) {
            free(syncobj_in);
            free(syncobj_out);
            return VK_ERROR_INITIALIZATION_FAILED;
         }

         if (!cb->has_clear)
            continue;

         if (real) {
            /* real DRAW#1 through the lg1xx winsys (SYNCOBJ_IN/OUT).  NOTE:
             * one clear per submit is the V1.3 assumption (each clear is its
             * own lg1xx_submit_gfx_sync); multi-clear submits are deferred. */
            VkResult r = lg1xxv_queue_submit_clear(q, cb, &sync);
            if (r != VK_SUCCESS) {
               free(syncobj_in);
               free(syncobj_out);
               return r;
            }
         } else {
            /* offline fallback: host-emulated clear (synchronous). */
            lg1xxv_queue_host_clear(cb);
         }
         fence_seq = q->last_seq;
      }

      free(syncobj_in);
      free(syncobj_out);

      /* Offline host emulation: signal the binary signal semaphores once the
       * (synchronous) submit has completed — a clear submit runs the clear
       * first, an empty submit completes immediately.  Real mode carries them
       * as SYNCOBJ_OUT on the GPU submit instead. */
      if (!real)
         lg1xxv_queue_host_semaphores(dev, si);
   }

   /* Arm the optional fence with the last submit seq (0 == already done). */
   if (fobj != NULL)
      lg1xxv_fence_arm_on_submit(dev, fobj, fence_seq);

   return VK_SUCCESS;
}

VkResult
lg1xxv_QueueWaitIdle(VkQueue queue)
{
   struct lg1xxv_queue *q = (struct lg1xxv_queue *)queue;
   struct lg1xxv_device *dev;

   if (q == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;
   dev = q->device;

   /* V1.0 host emulation is synchronous -> already idle.
    * V1.2/V1.3: wait the last submit's fence (lg1xx_fence_wait, UINT64_MAX=∞),
    * then emit the lg1xx_cb_read px0 verdict on the last cleared surface.
    * V1.4: the fence MUST be created on the submit ctx (clear_ctx->ctx / ctx2,
    * via lg1xxv_device_submit_ctx), not dev->ctx (ctx1) — WAIT_CS resolves the
    * seq per-ctx_id and ctx1 never submitted it (EINVAL otherwise). */
   if (dev->ws_handle && q->last_seq) {
      struct lg1xxv_ctx *submit_ctx = lg1xxv_device_submit_ctx(dev);
      struct lg1xxv_fence *fence = submit_ctx
         ? dev->ws->fence_create(submit_ctx, q->last_seq) : NULL;
      bool ok = fence ? dev->ws->fence_wait(fence, UINT64_MAX) : false;

      if (ok && q->last_cb_bo != NULL && q->last_cb_size == LG1XX_CB_BYTES) {
         struct lg1xx_cb_read_result res;
         lg1xx_cb_read((struct lg1xx_bo *)q->last_cb_bo,
                       (struct lg1xx_fence *)fence,
                       LG1XX_CB_DEADLINE_MS, LG1XX_CB_POLL_MS, &res);
         (void)res;
      }

      if (fence)
         dev->ws->fence_destroy(fence);
      if (!ok)
         return VK_ERROR_DEVICE_LOST;
   }
   return VK_SUCCESS;
}

VkResult
lg1xxv_DeviceWaitIdle(VkDevice device)
{
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;
   uint32_t i;

   if (dev == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   /* V1.2/V1.3: wait every queue's last fence. */
   for (i = 0; i < dev->queue_count; i++) {
      VkResult r = lg1xxv_QueueWaitIdle((VkQueue)&dev->queue[i]);
      if (r != VK_SUCCESS)
         return r;
   }
   return VK_SUCCESS;
}
