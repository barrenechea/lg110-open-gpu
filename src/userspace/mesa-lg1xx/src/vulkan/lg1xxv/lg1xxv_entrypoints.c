/*
 * lg1xxv — loader/ICD entry points.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * The three symbols below are the ONLY dynamic symbols this shared object
 * exports (see lg1xxv.map).  Everything else is reached through
 * vk_icdGetInstanceProcAddr, exactly as required by the loader interface.
 */
#include "lg1xxv_common.h"

#include <stdint.h>
#include <string.h>

/* Loader interface version we implement (see vk_icd.h). */
#define LG1XXV_ICD_INTERFACE_VERSION 2

VKAPI_ATTR VkResult VKAPI_CALL
vk_icdNegotiateLoaderICDInterfaceVersion(uint32_t *pSupportedVersion)
{
   /* Report min(our version, loader's requested version).  We implement v2:
    * vk_icdGetInstanceProcAddr + negotiation + loader-magic handles. */
   if (pSupportedVersion == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (*pSupportedVersion > LG1XXV_ICD_INTERFACE_VERSION)
      *pSupportedVersion = LG1XXV_ICD_INTERFACE_VERSION;
   return VK_SUCCESS;
}

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
vk_icdGetPhysicalDeviceProcAddr(VkInstance instance, const char *pName)
{
   /*
    * Provided for loader interface v4+ forward-compatibility.  Physical-device
    * and device functions are all reachable through vk_icdGetInstanceProcAddr,
    * so we simply delegate.
    */
   return vk_icdGetInstanceProcAddr(instance, pName);
}

VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL
vk_icdGetInstanceProcAddr(VkInstance instance, const char *pName)
{
   (void)instance; /* name-based dispatch; the loader passes NULL or a valid instance */

   if (pName == NULL)
      return NULL;

   /* --- loader/ICD interface functions (queryable with NULL instance) --- */
   if (strcmp(pName, "vk_icdNegotiateLoaderICDInterfaceVersion") == 0)
      return (PFN_vkVoidFunction)vk_icdNegotiateLoaderICDInterfaceVersion;
   if (strcmp(pName, "vk_icdGetPhysicalDeviceProcAddr") == 0)
      return (PFN_vkVoidFunction)vk_icdGetPhysicalDeviceProcAddr;

   /* --- instance-level functions --- */
   if (strcmp(pName, "vkCreateInstance") == 0)
      return (PFN_vkVoidFunction)lg1xxv_CreateInstance;
   if (strcmp(pName, "vkDestroyInstance") == 0)
      return (PFN_vkVoidFunction)lg1xxv_DestroyInstance;
   if (strcmp(pName, "vkEnumeratePhysicalDevices") == 0)
      return (PFN_vkVoidFunction)lg1xxv_EnumeratePhysicalDevices;
   if (strcmp(pName, "vkEnumerateInstanceExtensionProperties") == 0)
      return (PFN_vkVoidFunction)lg1xxv_EnumerateInstanceExtensionProperties;
   if (strcmp(pName, "vkEnumerateInstanceVersion") == 0)
      return (PFN_vkVoidFunction)lg1xxv_EnumerateInstanceVersion;
   if (strcmp(pName, "vkGetInstanceProcAddr") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetInstanceProcAddr;

   /* --- physical-device-level functions --- */
   if (strcmp(pName, "vkGetPhysicalDeviceProperties") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetPhysicalDeviceProperties;
   if (strcmp(pName, "vkGetPhysicalDeviceFeatures") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetPhysicalDeviceFeatures;
   if (strcmp(pName, "vkGetPhysicalDeviceQueueFamilyProperties") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetPhysicalDeviceQueueFamilyProperties;
   if (strcmp(pName, "vkGetPhysicalDeviceMemoryProperties") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetPhysicalDeviceMemoryProperties;
   if (strcmp(pName, "vkEnumerateDeviceExtensionProperties") == 0)
      return (PFN_vkVoidFunction)lg1xxv_EnumerateDeviceExtensionProperties;
   if (strcmp(pName, "vkGetPhysicalDeviceFormatProperties") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetPhysicalDeviceFormatProperties;
   if (strcmp(pName, "vkGetPhysicalDeviceImageFormatProperties") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetPhysicalDeviceImageFormatProperties;
   if (strcmp(pName, "vkGetPhysicalDeviceSparseImageFormatProperties") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetPhysicalDeviceSparseImageFormatProperties;
   if (strcmp(pName, "vkCreateDevice") == 0)
      return (PFN_vkVoidFunction)lg1xxv_CreateDevice;
   if (strcmp(pName, "vkGetDeviceProcAddr") == 0)
      return (PFN_vkVoidFunction)lg1xxv_GetDeviceProcAddr;

   /* --- device-level functions (V1.0 structure-laying) --- */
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

   return NULL;
}
