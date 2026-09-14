/*
 * lg1xxv_image.c — VkImage (LINEAR BGRA8 offscreen) creation / layout / binding
 * (V1.0 structure-laying milestone).
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.0: image = a LINEAR host-side surface descriptor; layout is computed
 * (rowPitch = width*4, size = rowPitch*height) but no BO/VA is created.
 *
 * V1.2 ("V1.2 接 lg1xx winsys"): vkCreateImage also creates the backing
 * lg1xx_bo_create(GTT) and VA-maps it, so lg1xxv_clear_params.cb_va can point
 * at the real render surface; layout stays LINEAR (design doc §4.2/§5.1).
 */

#include "lg1xxv_common.h"

#include <string.h>

/* Accept only what the V1.0 clear path needs: 4-byte/texel formats. */
static bool
lg1xxv_format_is_supported(VkFormat format)
{
   return format == VK_FORMAT_B8G8R8A8_UNORM ||   /* the LG CB BGRA8 format */
          format == VK_FORMAT_R8G8B8A8_UNORM;
}

static uint32_t
lg1xxv_format_bytes_per_texel(VkFormat format)
{
   (void)format;   /* both accepted formats are 32-bit */
   return LG1XXV_BGRA8_BYTES_PER_TEXEL;
}

VkResult
lg1xxv_CreateImage(VkDevice device, const VkImageCreateInfo *pCreateInfo,
                   const VkAllocationCallbacks *pAllocator, VkImage *pImage)
{
   struct lg1xxv_image *img;
   uint32_t bpt;

   (void)device;
   (void)pAllocator;

   if (pImage == NULL || pCreateInfo == NULL ||
       pCreateInfo->sType != VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;

   /* V1.0 minimal: 2D, LINEAR, 1 sample, 1 mip, 1 layer, color-attachment. */
   if (pCreateInfo->imageType != VK_IMAGE_TYPE_2D ||
       pCreateInfo->tiling != VK_IMAGE_TILING_LINEAR ||
       pCreateInfo->samples != VK_SAMPLE_COUNT_1_BIT ||
       pCreateInfo->mipLevels != 1 ||
       pCreateInfo->arrayLayers != 1 ||
       !(pCreateInfo->usage & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT) ||
       !lg1xxv_format_is_supported(pCreateInfo->format) ||
       pCreateInfo->extent.width == 0 || pCreateInfo->extent.height == 0 ||
       pCreateInfo->extent.depth != 1)
      return VK_ERROR_FORMAT_NOT_SUPPORTED;

   img = lg1xxv_alloc(sizeof(*img));
   if (img == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;

   img->format       = pCreateInfo->format;
   img->type         = pCreateInfo->imageType;
   img->extent       = pCreateInfo->extent;
   img->mip_levels   = pCreateInfo->mipLevels;
   img->array_layers = pCreateInfo->arrayLayers;
   img->tiling       = pCreateInfo->tiling;
   img->usage        = pCreateInfo->usage;
   img->samples      = pCreateInfo->samples;

   bpt            = lg1xxv_format_bytes_per_texel(img->format);
   img->row_pitch = (VkDeviceSize)pCreateInfo->extent.width * bpt;
   img->size      = img->row_pitch * pCreateInfo->extent.height;
   img->alignment = 4096;   /* minMemoryMapAlignment (V1.2: 16 KiB GPU page) */

   img->memory        = NULL;
   img->memory_offset = 0;
   img->cb_va         = 0;   /* V1.2: lg1xx_bo_va() of the backing BO */

   *pImage = (VkImage)img;
   return VK_SUCCESS;
}

void
lg1xxv_DestroyImage(VkDevice device, VkImage image,
                    const VkAllocationCallbacks *pAllocator)
{
   struct lg1xxv_image *img = (struct lg1xxv_image *)image;
   (void)device;
   (void)pAllocator;
   if (img == NULL)
      return;
   /* V1.2: lg1xx_bo_destroy(img->bo) here. */
   lg1xxv_free(img);
}

void
lg1xxv_GetImageMemoryRequirements(VkDevice device, VkImage image,
                                  VkMemoryRequirements *pMemoryRequirements)
{
   struct lg1xxv_image *img = (struct lg1xxv_image *)image;
   (void)device;

   if (pMemoryRequirements == NULL || img == NULL)
      return;

   pMemoryRequirements->size           = img->size;
   pMemoryRequirements->alignment      = img->alignment;
   /* Offscreen clear + readback needs host-visible memory: type 0 (VRAM_VIS)
    * and type 1 (GTT).  Device-local-only type 2 is excluded. */
   pMemoryRequirements->memoryTypeBits =
      (1u << LG1XXV_MEMTYPE_VRAM_VIS) | (1u << LG1XXV_MEMTYPE_GTT);
}

VkResult
lg1xxv_BindImageMemory(VkDevice device, VkImage image, VkDeviceMemory memory,
                       VkDeviceSize memoryOffset)
{
   struct lg1xxv_image *img = (struct lg1xxv_image *)image;
   struct lg1xxv_device_memory *mem = (struct lg1xxv_device_memory *)memory;
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;

   if (img == NULL || mem == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;
   if (memoryOffset + img->size > mem->size)
      return VK_ERROR_OUT_OF_DEVICE_MEMORY;

   img->memory        = mem;
   img->memory_offset = memoryOffset;
   img->cb_va         = 0;

   /* V1.2: cb_va = the backing BO's GPU VA + sub-allocation offset (the BO is
    * VA-mapped into the HIGH window in vkAllocateMemory, so base_hi=1). */
   if (dev != NULL && dev->ws_handle != NULL && mem->bo != NULL)
      img->cb_va = dev->ws->bo_va(mem->bo) + memoryOffset;

   return VK_SUCCESS;
}

void
lg1xxv_GetImageSubresourceLayout(VkDevice device, VkImage image,
                                 const VkImageSubresource *pSubresource,
                                 VkSubresourceLayout *pLayout)
{
   struct lg1xxv_image *img = (struct lg1xxv_image *)image;
   (void)device;

   if (pLayout == NULL || img == NULL)
      return;

   /* V1.0: a single LINEAR 2D subresource (mip 0, layer 0). */
   (void)pSubresource;
   pLayout->offset     = img->memory_offset;
   pLayout->size       = img->size;
   pLayout->rowPitch   = img->row_pitch;
   pLayout->arrayPitch = img->size;
   pLayout->depthPitch = img->size;
}
