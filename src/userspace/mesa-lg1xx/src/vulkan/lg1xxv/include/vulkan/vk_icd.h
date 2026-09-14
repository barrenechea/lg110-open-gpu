/*
 * Minimal hand-written subset of <vulkan/vk_icd.h> for the lg1xxv ICD skeleton.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: Apache-2.0 OR MIT
 *
 * Contains only what the loader<->ICD interface needs: the loader-magic
 * dispatch convention (VK_LOADER_DATA) and the ICD entry-point declarations.
 * Transcribed verbatim from refs/mesa-modern/include/vulkan/vk_icd.h.
 */
#ifndef VULKAN_VK_ICD_H
#define VULKAN_VK_ICD_H

#include "vulkan.h"
#include <stdbool.h>

/* Loader-ICD interface version we target.  We implement interface v2:
 *   - vk_icdGetInstanceProcAddr (v1)
 *   - vk_icdNegotiateLoaderICDInterfaceVersion (v2)
 *   - dispatchable handles are pointers to structs whose first member is
 *     VK_LOADER_DATA initialized to ICD_LOADER_MAGIC (v1)
 * No WSI surface creation (v3), no vk_icdGetPhysicalDeviceProcAddr requirement
 * (v4), no Vulkan 1.1 (v5).  vk_icdGetPhysicalDeviceProcAddr is nevertheless
 * exported for forward-compatibility. */
#define CURRENT_LOADER_ICD_INTERFACE_VERSION 7
#define MIN_SUPPORTED_LOADER_ICD_INTERFACE_VERSION 0
#define MIN_PHYS_DEV_EXTENSION_ICD_INTERFACE_VERSION 4

/*
 * The ICD must reserve space for a pointer for the loader's dispatch table,
 * at the start of each dispatchable object.  The ICD initializes this word to
 * ICD_LOADER_MAGIC (the loader overwrites it with its own dispatch pointer).
 */
#define ICD_LOADER_MAGIC 0x01CDC0DE

typedef union {
    uintptr_t loaderMagic;
    void *loaderData;
} VK_LOADER_DATA;

static inline void set_loader_magic_value(void *pNewObject) {
    VK_LOADER_DATA *loader_info = (VK_LOADER_DATA *)pNewObject;
    loader_info->loaderMagic = ICD_LOADER_MAGIC;
}

static inline bool valid_loader_magic_value(void *pNewObject) {
    const VK_LOADER_DATA *loader_info = (const VK_LOADER_DATA *)pNewObject;
    return (loader_info->loaderMagic & 0xffffffff) == ICD_LOADER_MAGIC;
}

typedef VkResult (VKAPI_PTR *PFN_vk_icdNegotiateLoaderICDInterfaceVersion)(uint32_t* pVersion);
typedef PFN_vkVoidFunction (VKAPI_PTR *PFN_vk_icdGetInstanceProcAddr)(VkInstance instance, const char* pName);
typedef PFN_vkVoidFunction (VKAPI_PTR *PFN_vk_icdGetPhysicalDeviceProcAddr)(VkInstance instance, const char* pName);

VKAPI_ATTR VkResult VKAPI_CALL vk_icdNegotiateLoaderICDInterfaceVersion(uint32_t* pVersion);
VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL vk_icdGetInstanceProcAddr(VkInstance instance, const char* pName);
VKAPI_ATTR PFN_vkVoidFunction VKAPI_CALL vk_icdGetPhysicalDeviceProcAddr(VkInstance instance, const char* pName);

#endif /* VULKAN_VK_ICD_H */
