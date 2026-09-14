/*
 * lg1xxv_device.c — VkDevice creation/destruction + queue + device entry points.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.0: vkCreateDevice succeeds and hands back a device owning ONE general
 * queue and the V1.0 STUB winsys table.  No /dev/dri is opened.
 *
 * V1.2 ("V1.2 接 lg1xx winsys"): vkCreateDevice opens the gsgpu render node and
 * calls lg1xx_winsys_create(fd) (lg1xx_winsys.h:90), storing the result in
 * device->ws / device->ws_handle, and creates the real ctx + submit container
 * (lg1xx_ctx_create + lg1xx_submit_create).
 */
#include "lg1xxv_common.h"
#include "lg1xxv_clear.h"

/* Real gallium winsys contract (lg1xx_winsys_reserve_vmid, best-effort). */
#include "lg1xx_winsys.h"

#include <string.h>
#include <stdlib.h>
#include <stdio.h>
#include <fcntl.h>
#include <unistd.h>

/*
 * V1.2 render-node open — gated behind LG1XXV_HW=1 so the offline build and
 * `make check` NEVER touch /dev/dri (red line).  On a real 7A2000, renderD128
 * is the gsgpu device; the winsys INFO/CTX ioctls further validate it (a wrong
 * device fails lg1xx_ctx_create and we fall back to the offline stub).
 */
static int
lg1xxv_open_render_node(void)
{
   char path[64];
   int i;

   if (getenv("LG1XXV_HW") == NULL)
      return -1;

   for (i = 128; i < 160; i++) {
      snprintf(path, sizeof(path), "/dev/dri/renderD%d", i);
      int fd = open(path, O_RDWR | O_CLOEXEC);
      if (fd >= 0)
         return fd;
   }
   return -1;
}

VkResult
lg1xxv_CreateDevice(VkPhysicalDevice _physicalDevice,
                    const VkDeviceCreateInfo *pCreateInfo,
                    const VkAllocationCallbacks *pAllocator,
                    VkDevice *pDevice)
{
   (void)pAllocator;
   struct lg1xxv_physical_device *pdev =
      (struct lg1xxv_physical_device *)_physicalDevice;
   struct lg1xxv_device *device;
   bool timeline_wanted = false;

   if (pDevice == NULL || pdev == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (pCreateInfo == NULL ||
       pCreateInfo->sType != VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;

   /* V1.3: accept exactly one device extension (VK_KHR_timeline_semaphore). */
   {
      uint32_t e;

      for (e = 0; e < pCreateInfo->enabledExtensionCount; e++) {
         if (pCreateInfo->ppEnabledExtensionNames[e] == NULL)
            return VK_ERROR_INITIALIZATION_FAILED;
         if (strcmp(pCreateInfo->ppEnabledExtensionNames[e],
                    VK_KHR_TIMELINE_SEMAPHORE_EXTENSION_NAME) == 0) {
            timeline_wanted = true;
         } else {
            return VK_ERROR_EXTENSION_NOT_PRESENT;
         }
      }

      /* Honor VkPhysicalDeviceTimelineSemaphoreFeatures::timelineSemaphore. */
      for (const void *p = pCreateInfo->pNext; p != NULL; ) {
         const struct lg1xxv_pnext *b = (const struct lg1xxv_pnext *)p;
         if (b->sType ==
             VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES) {
            VkPhysicalDeviceTimelineSemaphoreFeatures *tf =
               (VkPhysicalDeviceTimelineSemaphoreFeatures *)p;
            tf->timelineSemaphore = timeline_wanted ? VK_TRUE : VK_FALSE;
         }
         p = b->pNext;
      }
   }

   device = lg1xxv_alloc(sizeof(*device));
   if (device == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;

   set_loader_magic_value(device);
   device->physical_device = pdev;

   /* Default: offline stub table (host emulation, zero /dev/dri). */
   device->ws        = lg1xxv_winsys_stub();
   device->ws_handle = NULL;
   device->ctx       = NULL;
   device->submit    = NULL;
   device->clear_ctx = NULL;
   device->timeline_enabled = timeline_wanted;

   /* V1.2 real winsys wiring (opt-in via LG1XXV_HW=1; offline never runs). */
   {
      int fd = lg1xxv_open_render_node();

      if (fd >= 0) {
         device->ws = lg1xxv_winsys_real();
         device->ws_handle = device->ws->ws_create(fd);
         close(fd);   /* lg1xx_winsys_create dups the fd it owns */

         if (device->ws_handle) {
            /* Best-effort persistent VMID (mirrors Xorg card0); idempotent. */
            lg1xx_winsys_reserve_vmid((struct lg1xx_winsys *)device->ws_handle);

            device->ctx    = device->ws->ctx_create(device->ws_handle, false);
            device->submit = device->ctx
               ? device->ws->submit_create(device->ctx) : NULL;
            device->clear_ctx = lg1xxv_clear_ctx_create(device->ws,
                                                        device->ws_handle);

            /* Any partial real-init failure -> fall back to the offline stub. */
            if (!device->ctx || !device->submit || !device->clear_ctx) {
               lg1xxv_clear_ctx_destroy(device->clear_ctx);
               if (device->submit) device->ws->submit_destroy(device->submit);
               if (device->ctx)    device->ws->ctx_destroy(device->ctx);
               device->ws->ws_destroy(device->ws_handle);
               device->ws        = lg1xxv_winsys_stub();
               device->ws_handle = NULL;
               device->ctx       = NULL;
               device->submit    = NULL;
               device->clear_ctx = NULL;
            }
         } else {
            /* winsys_create failed (no gsgpu render node) -> offline stub. */
            device->ws = lg1xxv_winsys_stub();
         }
      }
   }

   /* One general queue (family 0).  VkQueue is a dispatchable handle. */
   set_loader_magic_value(&device->queue[0]);
   device->queue[0].device             = device;
   device->queue[0].queue_family_index = LG1XXV_QUEUE_FAMILY_INDEX;
   device->queue[0].queue_index        = 0;
   device->queue[0].last_seq           = 0;
   device->queue[0].last_cb_bo         = NULL;
   device->queue[0].last_cb_size       = 0;
   device->queue_count                 = LG1XXV_QUEUE_COUNT;

   *pDevice = (VkDevice)device;
   return VK_SUCCESS;
}

struct lg1xxv_ctx *
lg1xxv_device_submit_ctx(struct lg1xxv_device *dev)
{
   if (dev == NULL)
      return NULL;

   /* vkQueueSubmit always submits through clear_ctx->submit -> clear_ctx->ctx
    * (ctx2).  dev->ctx (ctx1) is only the legacy render ctx; it never receives
    * a submit, so a fence created on it would EINVAL in WAIT_CS.  Fall back to
    * dev->ctx only in the (offline/pathological) case clear_ctx is missing. */
   if (dev->clear_ctx != NULL)
      return lg1xxv_clear_ctx_get_ctx(dev->clear_ctx);
   return dev->ctx;
}

void
lg1xxv_DestroyDevice(VkDevice _device, const VkAllocationCallbacks *pAllocator)
{
   (void)pAllocator;
   struct lg1xxv_device *device = (struct lg1xxv_device *)_device;
   if (device == NULL)
      return;

   /* V1.2: release the real winsys objects in reverse creation order (clear
    * ctx owns its own BOs; submit/ctx/winsys are the device's).  NULL-safe in
    * offline stub mode (all pointers NULL). */
   lg1xxv_clear_ctx_destroy(device->clear_ctx);
   if (device->submit) device->ws->submit_destroy(device->submit);
   if (device->ctx)    device->ws->ctx_destroy(device->ctx);
   if (device->ws_handle) device->ws->ws_destroy(device->ws_handle);

   lg1xxv_free(device);
}

void
lg1xxv_GetDeviceQueue(VkDevice device, uint32_t queueFamilyIndex,
                      uint32_t queueIndex, VkQueue *pQueue)
{
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;

   if (pQueue == NULL)
      return;

   if (dev == NULL ||
       queueFamilyIndex >= LG1XXV_QUEUE_FAMILY_COUNT ||
       queueIndex >= LG1XXV_QUEUE_COUNT) {
      *pQueue = VK_NULL_HANDLE;
      return;
   }

   *pQueue = (VkQueue)&dev->queue[queueIndex];
}

PFN_vkVoidFunction
lg1xxv_GetDeviceProcAddr(VkDevice device, const char *pName)
{
   if (pName == NULL)
      return NULL;

   /* Device-level functions available in the V1.0 skeleton. */
   if (strcmp(pName, "vkDestroyDevice") == 0)
      return (PFN_vkVoidFunction)lg1xxv_DestroyDevice;
   if (strcmp(pName, "vkGetDeviceQueue") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetDeviceQueue;
   if (strcmp(pName, "vkGetDeviceProcAddr") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetDeviceProcAddr;

   /* memory */
   if (strcmp(pName, "vkAllocateMemory") == 0)
      return (PFN_vkVoidFunction)lg1xxv_AllocateMemory;
   if (strcmp(pName, "vkFreeMemory") == 0)
      return (PFN_vkVoidFunction)lg1xxv_FreeMemory;
   if (strcmp(pName, "vkMapMemory") == 0)
      return (PFN_vkVoidFunction)lg1xxv_MapMemory;
   if (strcmp(pName, "vkUnmapMemory") == 0)
      return (PFN_vkVoidFunction)lg1xxv_UnmapMemory;

   /* image */
   if (strcmp(pName, "vkCreateImage") == 0)
      return (PFN_vkVoidFunction)lg1xxv_CreateImage;
   if (strcmp(pName, "vkDestroyImage") == 0)
      return (PFN_vkVoidFunction)lg1xxv_DestroyImage;
   if (strcmp(pName, "vkGetImageMemoryRequirements") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetImageMemoryRequirements;
   if (strcmp(pName, "vkBindImageMemory") == 0)
      return (PFN_vkVoidFunction)lg1xxv_BindImageMemory;
   if (strcmp(pName, "vkGetImageSubresourceLayout") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetImageSubresourceLayout;

   /* command pool / buffer */
   if (strcmp(pName, "vkCreateCommandPool") == 0)
      return (PFN_vkVoidFunction)lg1xxv_CreateCommandPool;
   if (strcmp(pName, "vkDestroyCommandPool") == 0)
      return (PFN_vkVoidFunction)lg1xxv_DestroyCommandPool;
   if (strcmp(pName, "vkAllocateCommandBuffers") == 0)
      return (PFN_vkVoidFunction)lg1xxv_AllocateCommandBuffers;
   if (strcmp(pName, "vkFreeCommandBuffers") == 0)
      return (PFN_vkVoidFunction)lg1xxv_FreeCommandBuffers;
   if (strcmp(pName, "vkBeginCommandBuffer") == 0)
      return (PFN_vkVoidFunction)lg1xxv_BeginCommandBuffer;
   if (strcmp(pName, "vkEndCommandBuffer") == 0)
      return (PFN_vkVoidFunction)lg1xxv_EndCommandBuffer;
   if (strcmp(pName, "vkCmdClearColorImage") == 0)
      return (PFN_vkVoidFunction)lg1xxv_CmdClearColorImage;

   /* queue */
   if (strcmp(pName, "vkQueueSubmit") == 0)
      return (PFN_vkVoidFunction)lg1xxv_QueueSubmit;
   if (strcmp(pName, "vkQueueWaitIdle") == 0)
      return (PFN_vkVoidFunction)lg1xxv_QueueWaitIdle;
   if (strcmp(pName, "vkDeviceWaitIdle") == 0)
      return (PFN_vkVoidFunction)lg1xxv_DeviceWaitIdle;

   /* sync objects (V1.3): fence + semaphore + timeline */
   if (strcmp(pName, "vkCreateFence") == 0)
      return (PFN_vkVoidFunction)lg1xxv_CreateFence;
   if (strcmp(pName, "vkDestroyFence") == 0)
      return (PFN_vkVoidFunction)lg1xxv_DestroyFence;
   if (strcmp(pName, "vkResetFences") == 0)
      return (PFN_vkVoidFunction)lg1xxv_ResetFences;
   if (strcmp(pName, "vkGetFenceStatus") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetFenceStatus;
   if (strcmp(pName, "vkWaitForFences") == 0)
      return (PFN_vkVoidFunction)lg1xxv_WaitForFences;
   if (strcmp(pName, "vkCreateSemaphore") == 0)
      return (PFN_vkVoidFunction)lg1xxv_CreateSemaphore;
   if (strcmp(pName, "vkDestroySemaphore") == 0)
      return (PFN_vkVoidFunction)lg1xxv_DestroySemaphore;
   if (strcmp(pName, "vkGetSemaphoreCounterValue") == 0 ||
       strcmp(pName, "vkGetSemaphoreCounterValueKHR") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetSemaphoreCounterValue;
   if (strcmp(pName, "vkWaitSemaphores") == 0 ||
       strcmp(pName, "vkWaitSemaphoresKHR") == 0)
      return (PFN_vkVoidFunction)lg1xxv_WaitSemaphores;
   if (strcmp(pName, "vkSignalSemaphore") == 0 ||
       strcmp(pName, "vkSignalSemaphoreKHR") == 0)
      return (PFN_vkVoidFunction)lg1xxv_SignalSemaphore;

   (void)device;
   return NULL;
}
