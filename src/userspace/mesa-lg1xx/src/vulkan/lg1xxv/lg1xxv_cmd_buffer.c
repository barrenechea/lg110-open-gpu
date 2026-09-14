/*
 * lg1xxv_cmd_buffer.c — VkCommandPool / VkCommandBuffer and the V1.0
 * vkCmdClearColorImage recorder (structure-laying milestone).
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.0: a command buffer records at most one pending clear (image + colour);
 * the actual execution is the HOST emulation in lg1xxv_queue.c.
 *
 * V1.2/V1.3: vkCmdClearColorImage records a DRAW#1 clear into a GSPKT IB
 * under construction (the lg1xxv_cs layer), consumed by lg1xxv_clear_submit().
 */

#include "lg1xxv_common.h"

#include <string.h>

VkResult
lg1xxv_CreateCommandPool(VkDevice device, const VkCommandPoolCreateInfo *pCreateInfo,
                         const VkAllocationCallbacks *pAllocator, VkCommandPool *pCommandPool)
{
   struct lg1xxv_command_pool *pool;

   (void)device;
   (void)pAllocator;

   if (pCommandPool == NULL || pCreateInfo == NULL ||
       pCreateInfo->sType != VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;
   if (pCreateInfo->queueFamilyIndex >= LG1XXV_QUEUE_FAMILY_COUNT)
      return VK_ERROR_INITIALIZATION_FAILED;

   pool = lg1xxv_alloc(sizeof(*pool));
   if (pool == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;

   pool->queue_family_index = pCreateInfo->queueFamilyIndex;

   *pCommandPool = (VkCommandPool)pool;
   return VK_SUCCESS;
}

void
lg1xxv_DestroyCommandPool(VkDevice device, VkCommandPool commandPool,
                          const VkAllocationCallbacks *pAllocator)
{
   struct lg1xxv_command_pool *pool = (struct lg1xxv_command_pool *)commandPool;
   (void)device;
   (void)pAllocator;
   if (pool == NULL)
      return;
   lg1xxv_free(pool);
}

VkResult
lg1xxv_AllocateCommandBuffers(VkDevice device,
                              const VkCommandBufferAllocateInfo *pAllocateInfo,
                              VkCommandBuffer *pCommandBuffers)
{
   struct lg1xxv_command_pool *pool;
   uint32_t i;

   if (pCommandBuffers == NULL || pAllocateInfo == NULL ||
       pAllocateInfo->sType != VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;

   pool = (struct lg1xxv_command_pool *)pAllocateInfo->commandPool;
   if (pool == NULL || pAllocateInfo->level != VK_COMMAND_BUFFER_LEVEL_PRIMARY)
      return VK_ERROR_INITIALIZATION_FAILED;

   for (i = 0; i < pAllocateInfo->commandBufferCount; i++) {
      struct lg1xxv_cmd_buffer *cb = lg1xxv_alloc(sizeof(*cb));
      if (cb == NULL)
         return VK_ERROR_OUT_OF_HOST_MEMORY;

      set_loader_magic_value(cb);
      cb->device      = (struct lg1xxv_device *)device;
      cb->pool        = pool;
      cb->recording   = false;
      cb->has_clear   = false;
      cb->clear_image = NULL;
      memset(&cb->clear_color, 0, sizeof(cb->clear_color));

      pCommandBuffers[i] = (VkCommandBuffer)cb;
   }

   return VK_SUCCESS;
}

void
lg1xxv_FreeCommandBuffers(VkDevice device, VkCommandPool commandPool,
                          uint32_t commandBufferCount,
                          const VkCommandBuffer *pCommandBuffers)
{
   uint32_t i;
   (void)device;
   (void)commandPool;

   if (pCommandBuffers == NULL)
      return;
   for (i = 0; i < commandBufferCount; i++)
      lg1xxv_free((struct lg1xxv_cmd_buffer *)pCommandBuffers[i]);
}

VkResult
lg1xxv_BeginCommandBuffer(VkCommandBuffer commandBuffer,
                          const VkCommandBufferBeginInfo *pBeginInfo)
{
   struct lg1xxv_cmd_buffer *cb = (struct lg1xxv_cmd_buffer *)commandBuffer;

   if (cb == NULL || pBeginInfo == NULL ||
       pBeginInfo->sType != VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;
   if (cb->recording)
      return VK_ERROR_INITIALIZATION_FAILED;

   cb->recording   = true;
   cb->has_clear   = false;
   cb->clear_image = NULL;
   return VK_SUCCESS;
}

VkResult
lg1xxv_EndCommandBuffer(VkCommandBuffer commandBuffer)
{
   struct lg1xxv_cmd_buffer *cb = (struct lg1xxv_cmd_buffer *)commandBuffer;
   if (cb == NULL || !cb->recording)
      return VK_ERROR_INITIALIZATION_FAILED;
   cb->recording = false;
   return VK_SUCCESS;
}

void
lg1xxv_CmdClearColorImage(VkCommandBuffer commandBuffer, VkImage image,
                          VkImageLayout imageLayout,
                          const VkClearColorValue *pColor,
                          uint32_t rangeCount,
                          const VkImageSubresourceRange *pRanges)
{
   struct lg1xxv_cmd_buffer *cb = (struct lg1xxv_cmd_buffer *)commandBuffer;

   (void)imageLayout;   /* V1.0: layout transitions are no-ops (design doc §3.4) */

   if (cb == NULL || !cb->recording || pColor == NULL || rangeCount == 0 ||
       pRanges == NULL)
      return;

   /* V1.0: record a single pending clear (first range, colour aspect).
    * V1.3: validate aspect == COLOR and record the DRAW#1 clear into the IB. */
   if (!(pRanges[0].aspectMask & VK_IMAGE_ASPECT_COLOR_BIT))
      return;

   cb->has_clear   = true;
   cb->clear_color = *pColor;
   cb->clear_image = (struct lg1xxv_image *)image;
}
