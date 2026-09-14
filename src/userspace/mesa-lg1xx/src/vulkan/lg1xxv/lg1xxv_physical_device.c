/*
 * lg1xxv — physical-device property/feature/caps queries.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * Caps are deliberately conservative and honest for LG110 (see
 * 驱动/M5-vulkan/Vulkan可行性设计与路线.md §4.4/§4.6):
 *   - single general queue family (GRAPHICS|COMPUTE|TRANSFER), 1 queue
 *   - 1 sample only (no MSAA/DCC), no sparse, no geometry/tessellation
 *   - memory: 236 MiB VRAM + 3 GiB GTT (per 现代Mesa对接调研.md:262)
 */
#include "lg1xxv_common.h"

#include <stdio.h>
#include <string.h>

/* Memory heap/type sizes live in lg1xxv_memory_properties() (lg1xxv_device_memory.c)
 * as the single source of truth; this file only forwards to it (design doc §4.4). */

void
lg1xxv_GetPhysicalDeviceProperties(VkPhysicalDevice physicalDevice,
                                   VkPhysicalDeviceProperties *pProperties)
{
   (void)physicalDevice;
   if (pProperties == NULL)
      return;

   memset(pProperties, 0, sizeof(*pProperties));

   pProperties->apiVersion    = LG1XXV_API_VERSION;
   pProperties->driverVersion = LG1XXV_DRIVER_VERSION;
   pProperties->vendorID      = LG1XXV_VENDOR_ID;
   pProperties->deviceID      = LG1XXV_DEVICE_ID;
   pProperties->deviceType    = VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU;
   snprintf(pProperties->deviceName, VK_MAX_PHYSICAL_DEVICE_NAME_SIZE,
            "%s", LG1XXV_DEVICE_NAME);
   /* pipelineCacheUUID left zero (no pipeline cache yet). */

   VkPhysicalDeviceLimits *l = &pProperties->limits;

   /* Image/dimension minimums (Vulkan 1.0 requires >= 4096 for 2D/cube). */
   l->maxImageDimension1D    = 4096;
   l->maxImageDimension2D    = 4096;
   l->maxImageDimension3D    = 256;
   l->maxImageDimensionCube  = 4096;
   l->maxImageArrayLayers    = 256;

   l->maxMemoryAllocationCount = 4096;
   l->maxSamplerAllocationCount = 1024;
   l->bufferImageGranularity   = 1;

   l->maxPushConstantsSize     = 128;
   l->maxBoundDescriptorSets   = 4;
   l->maxVertexInputAttributes = 16;
   l->maxVertexInputBindings   = 16;

   l->maxComputeSharedMemorySize      = 32768;
   l->maxComputeWorkGroupCount[0]     = 65535;
   l->maxComputeWorkGroupCount[1]     = 65535;
   l->maxComputeWorkGroupCount[2]     = 65535;
   l->maxComputeWorkGroupInvocations  = 128;
   l->maxComputeWorkGroupSize[0]      = 128;
   l->maxComputeWorkGroupSize[1]      = 128;
   l->maxComputeWorkGroupSize[2]      = 64;

   l->maxViewports            = 1;
   l->maxViewportDimensions[0] = 4096;
   l->maxViewportDimensions[1] = 4096;
   l->viewportBoundsRange[0]  = -32768.0f;
   l->viewportBoundsRange[1]  = 32768.0f;

   l->minMemoryMapAlignment            = 4096;
   l->minTexelBufferOffsetAlignment    = 1;
   l->minUniformBufferOffsetAlignment  = 16;
   l->minStorageBufferOffsetAlignment  = 16;

   l->maxFramebufferWidth  = 4096;
   l->maxFramebufferHeight = 4096;
   l->maxFramebufferLayers = 256;

   l->framebufferColorSampleCounts           = VK_SAMPLE_COUNT_1_BIT;
   l->framebufferDepthSampleCounts           = VK_SAMPLE_COUNT_1_BIT;
   l->framebufferStencilSampleCounts         = VK_SAMPLE_COUNT_1_BIT;
   l->framebufferNoAttachmentsSampleCounts   = VK_SAMPLE_COUNT_1_BIT;
   l->maxColorAttachments                    = 1;
   l->sampledImageColorSampleCounts          = VK_SAMPLE_COUNT_1_BIT;
   l->sampledImageIntegerSampleCounts        = VK_SAMPLE_COUNT_1_BIT;
   l->sampledImageDepthSampleCounts          = VK_SAMPLE_COUNT_1_BIT;
   l->sampledImageStencilSampleCounts        = VK_SAMPLE_COUNT_1_BIT;
   l->storageImageSampleCounts               = VK_SAMPLE_COUNT_1_BIT;
   l->maxSampleMaskWords                     = 1;

   l->timestampComputeAndGraphics = VK_FALSE;
   l->timestampPeriod             = 1.0f;

   l->discreteQueuePriorities = 1;
   l->pointSizeRange[0]       = 1.0f;
   l->pointSizeRange[1]       = 64.0f;
   l->lineWidthRange[0]       = 1.0f;
   l->lineWidthRange[1]       = 1.0f;
   l->pointSizeGranularity    = 1.0f;
   l->lineWidthGranularity    = 1.0f;
   l->standardSampleLocations = VK_TRUE;

   l->optimalBufferCopyOffsetAlignment   = 1;
   l->optimalBufferCopyRowPitchAlignment = 1;
   l->nonCoherentAtomSize                = 1;
}

void
lg1xxv_GetPhysicalDeviceFeatures(VkPhysicalDevice physicalDevice,
                                 VkPhysicalDeviceFeatures *pFeatures)
{
   (void)physicalDevice;
   if (pFeatures != NULL)
      memset(pFeatures, 0, sizeof(*pFeatures));
}

void
lg1xxv_GetPhysicalDeviceQueueFamilyProperties(
   VkPhysicalDevice physicalDevice,
   uint32_t *pQueueFamilyPropertyCount,
   VkQueueFamilyProperties *pQueueFamilyProperties)
{
   (void)physicalDevice;
   if (pQueueFamilyPropertyCount == NULL)
      return;

   if (pQueueFamilyProperties == NULL) {
      *pQueueFamilyPropertyCount = LG1XXV_QUEUE_FAMILY_COUNT;
      return;
   }

   uint32_t count = *pQueueFamilyPropertyCount;
   if (count > LG1XXV_QUEUE_FAMILY_COUNT)
      count = LG1XXV_QUEUE_FAMILY_COUNT;

   if (count >= 1) {
      pQueueFamilyProperties[0].queueFlags =
         VK_QUEUE_GRAPHICS_BIT | VK_QUEUE_COMPUTE_BIT | VK_QUEUE_TRANSFER_BIT;
      pQueueFamilyProperties[0].queueCount         = 1;
      pQueueFamilyProperties[0].timestampValidBits = 64;
      pQueueFamilyProperties[0].minImageTransferGranularity.width  = 1;
      pQueueFamilyProperties[0].minImageTransferGranularity.height = 1;
      pQueueFamilyProperties[0].minImageTransferGranularity.depth  = 1;
   }

   *pQueueFamilyPropertyCount = LG1XXV_QUEUE_FAMILY_COUNT;
}

void
lg1xxv_GetPhysicalDeviceMemoryProperties(
   VkPhysicalDevice physicalDevice,
   VkPhysicalDeviceMemoryProperties *pMemoryProperties)
{
   (void)physicalDevice;
   if (pMemoryProperties == NULL)
      return;

   /* Single source of truth (lg1xxv_device_memory.c). */
   lg1xxv_memory_properties(pMemoryProperties);
}

VkResult
lg1xxv_EnumerateDeviceExtensionProperties(VkPhysicalDevice physicalDevice,
                                          const char *pLayerName,
                                          uint32_t *pPropertyCount,
                                          VkExtensionProperties *pProperties)
{
   /* V1.3: advertise VK_KHR_timeline_semaphore (host-side timeline via the
    * DRM-core syncobj TIMELINE_* ioctls; GPU-side submit timeline is the
    * documented boundary). */
   (void)physicalDevice;
   if (pPropertyCount == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (pLayerName != NULL)
      return VK_ERROR_LAYER_NOT_PRESENT;

   if (pProperties == NULL) {
      *pPropertyCount = 1;
      return VK_SUCCESS;
   }

   if (*pPropertyCount < 1) {
      *pPropertyCount = 1;
      return VK_INCOMPLETE;
   }

   memset(&pProperties[0], 0, sizeof(pProperties[0]));
   snprintf(pProperties[0].extensionName, VK_MAX_EXTENSION_NAME_SIZE,
            "%s", VK_KHR_TIMELINE_SEMAPHORE_EXTENSION_NAME);
   pProperties[0].specVersion = VK_KHR_TIMELINE_SEMAPHORE_SPEC_VERSION;
   *pPropertyCount = 1;
   return VK_SUCCESS;
}

void
lg1xxv_GetPhysicalDeviceFormatProperties(VkPhysicalDevice physicalDevice,
                                         VkFormat format,
                                         VkFormatProperties *pFormatProperties)
{
   (void)physicalDevice;
   if (pFormatProperties == NULL)
      return;

   memset(pFormatProperties, 0, sizeof(*pFormatProperties));

   /* V1.0: advertise the LG110 CB formats as color-attachable (LINEAR only).
    * The CB is BGRA8 (LG1XX_CB_SRD_FORMAT_BGRA8); R8G8B8A8_UNORM is its
    * byte-swapped sibling, accepted for convenience.  No tiled/blit/sampled
    * features until the texture-descriptor reverse engineering closes (§4.2). */
   if (format == VK_FORMAT_B8G8R8A8_UNORM || format == VK_FORMAT_R8G8B8A8_UNORM) {
      pFormatProperties->linearTilingFeatures =
         VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BIT |
         VK_FORMAT_FEATURE_COLOR_ATTACHMENT_BLEND_BIT |
         VK_FORMAT_FEATURE_TRANSFER_SRC_BIT |
         VK_FORMAT_FEATURE_TRANSFER_DST_BIT;
      /* optimalTilingFeatures / bufferFeatures stay 0 (LINEAR-only, no tiled). */
   }
}

VkResult
lg1xxv_GetPhysicalDeviceImageFormatProperties(
   VkPhysicalDevice physicalDevice, VkFormat format, VkImageType type,
   VkImageTiling tiling, VkImageUsageFlags usage, VkImageCreateFlags flags,
   VkImageFormatProperties *pImageFormatProperties)
{
   (void)physicalDevice;
   (void)flags;

   /* V1.0: only LINEAR 2D color-attachment images with the two CB formats. */
   if (type != VK_IMAGE_TYPE_2D ||
       tiling != VK_IMAGE_TILING_LINEAR ||
       !(usage & VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT) ||
       (format != VK_FORMAT_B8G8R8A8_UNORM && format != VK_FORMAT_R8G8B8A8_UNORM))
      return VK_ERROR_FORMAT_NOT_SUPPORTED;

   if (pImageFormatProperties == NULL)
      return VK_SUCCESS;

   memset(pImageFormatProperties, 0, sizeof(*pImageFormatProperties));
   pImageFormatProperties->maxExtent.width  = 4096;
   pImageFormatProperties->maxExtent.height = 4096;
   pImageFormatProperties->maxExtent.depth  = 1;
   pImageFormatProperties->maxMipLevels     = 1;
   pImageFormatProperties->maxArrayLayers   = 1;
   pImageFormatProperties->sampleCounts     = VK_SAMPLE_COUNT_1_BIT;
   pImageFormatProperties->maxResourceSize  = 0x8000000ull;   /* 128 MiB cap */
   return VK_SUCCESS;
}

void
lg1xxv_GetPhysicalDeviceSparseImageFormatProperties(
   VkPhysicalDevice physicalDevice, VkFormat format, VkImageType type,
   VkSampleCountFlags samples, VkImageUsageFlags usage, VkImageTiling tiling,
   uint32_t *pPropertyCount, VkImageFormatProperties *pProperties)
{
   (void)physicalDevice;
   (void)format;
   (void)type;
   (void)samples;
   (void)usage;
   (void)tiling;
   (void)pProperties;
   if (pPropertyCount != NULL)
      *pPropertyCount = 0;
}
