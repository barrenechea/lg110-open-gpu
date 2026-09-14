/*
 * lg1xxv — VkInstance creation/destruction and physical-device enumeration.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.1 scope: the instance owns a single synthetic physical device with fixed
 * identity (deviceName "LG110 (lg1xxv)", PCI 0x0014:0x7A25).  No /dev/dri is
 * opened here — DRM render-node probing (gsgpu) and the real winsys are V1.2+.
 */
#include "lg1xxv_common.h"

#include <string.h>

static VkResult
lg1xxv_physical_device_create(struct lg1xxv_instance *instance)
{
   struct lg1xxv_physical_device *pdev = lg1xxv_alloc(sizeof(*pdev));
   if (pdev == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;

   set_loader_magic_value(pdev);
   pdev->instance = instance;
   instance->physical_device = pdev;
   return VK_SUCCESS;
}

VkResult
lg1xxv_CreateInstance(const VkInstanceCreateInfo *pCreateInfo,
                      const VkAllocationCallbacks *pAllocator,
                      VkInstance *pInstance)
{
   (void)pAllocator;
   struct lg1xxv_instance *instance;
   VkResult result;

   if (pInstance == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (pCreateInfo == NULL ||
       pCreateInfo->sType != VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;

   instance = lg1xxv_alloc(sizeof(*instance));
   if (instance == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;

   set_loader_magic_value(instance);
   instance->physical_device = NULL;

   result = lg1xxv_physical_device_create(instance);
   if (result != VK_SUCCESS) {
      lg1xxv_free(instance);
      return result;
   }

   *pInstance = (VkInstance)instance;
   return VK_SUCCESS;
}

void
lg1xxv_DestroyInstance(VkInstance _instance, const VkAllocationCallbacks *pAllocator)
{
   (void)pAllocator;
   struct lg1xxv_instance *instance = (struct lg1xxv_instance *)_instance;
   if (instance == NULL)
      return;

   if (instance->physical_device != NULL)
      lg1xxv_free(instance->physical_device);
   lg1xxv_free(instance);
}

VkResult
lg1xxv_EnumeratePhysicalDevices(VkInstance _instance,
                                uint32_t *pPhysicalDeviceCount,
                                VkPhysicalDevice *pPhysicalDevices)
{
   struct lg1xxv_instance *instance = (struct lg1xxv_instance *)_instance;
   if (instance == NULL || instance->physical_device == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (pPhysicalDeviceCount == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (pPhysicalDevices == NULL) {
      *pPhysicalDeviceCount = 1;
      return VK_SUCCESS;
   }

   if (*pPhysicalDeviceCount < 1) {
      *pPhysicalDeviceCount = 1;
      return VK_INCOMPLETE;
   }

   *pPhysicalDeviceCount = 1;
   pPhysicalDevices[0] = (VkPhysicalDevice)instance->physical_device;
   return VK_SUCCESS;
}

VkResult
lg1xxv_EnumerateInstanceExtensionProperties(const char *pLayerName,
                                            uint32_t *pPropertyCount,
                                            VkExtensionProperties *pProperties)
{
   /* No instance extensions in the skeleton. */
   (void)pProperties;
   if (pPropertyCount == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (pLayerName != NULL)
      return VK_ERROR_LAYER_NOT_PRESENT;

   *pPropertyCount = 0;
   return VK_SUCCESS;
}

VkResult
lg1xxv_EnumerateInstanceVersion(uint32_t *pApiVersion)
{
   if (pApiVersion == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;
   *pApiVersion = LG1XXV_API_VERSION;
   return VK_SUCCESS;
}

PFN_vkVoidFunction
lg1xxv_GetInstanceProcAddr(VkInstance instance, const char *pName)
{
   /*
    * The application normally talks to the LOADER's vkGetInstanceProcAddr;
    * this is the ICD-side equivalent, kept for completeness and symmetry with
    * vk_icdGetInstanceProcAddr.
    */
   return vk_icdGetInstanceProcAddr(instance, pName);
}
