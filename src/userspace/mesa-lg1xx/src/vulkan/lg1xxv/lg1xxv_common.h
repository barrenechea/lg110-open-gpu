/*
 * lg1xxv — shared internal declarations for the LG110 Vulkan ICD skeleton.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.0/V1.1 scope: a minimal Vulkan loader driver that vulkaninfo can
 * enumerate ("LG110 (lg1xxv)") and that can create an empty-shell
 * VkInstance/VkDevice.  No queues, no memory, no command submission, no
 * /dev/dri access — those are V1.2+ (see README.md).
 */
#ifndef LG1XXV_COMMON_H
#define LG1XXV_COMMON_H

#include <vulkan/vulkan.h>
#include <vulkan/vk_icd.h>

#include "lg1xxv_winsys.h"

/* Forward decl (full definition in lg1xxv_clear.h; owns the per-device DRAW#1
 * clear resources). */
struct lg1xxv_clear_ctx;

/* pNext-chain link (sType at offset 0, pNext at offset 8 — the exact header of
 * every Khronos struct we walk a pNext chain for). */
struct lg1xxv_pnext {
   VkStructureType sType;
   const void     *pNext;
};

/* ---- device identity -------------------------------------------------- */
#define LG1XXV_API_VERSION    VK_API_VERSION_1_0   /* report Vulkan 1.0 */
#define LG1XXV_DRIVER_VERSION VK_MAKE_VERSION(0, 1, 3) /* V1.3 increment (semaphore/timeline/fence) */
#define LG1XXV_VENDOR_ID      0x0014   /* Loongson PCI vendor id (0x0014:0x7A25) */
#define LG1XXV_DEVICE_ID      0x7A25
#define LG1XXV_DEVICE_NAME    "LG110 (lg1xxv)"
#define LG1XXV_ENGINE_NAME    "lg1xxv"

/*
 * Queue family: a single "general" family with GRAPHICS | COMPUTE | TRANSFER,
 * one queue.  Matches 内核ABI参考.md §1.2/§4.5 — LG100 has only gfx(+xdma)
 * rings, no independent compute queue, so one general family is the honest
 * choice.
 */
#define LG1XXV_QUEUE_FAMILY_COUNT 1
#define LG1XXV_QUEUE_FAMILY_INDEX 0
#define LG1XXV_QUEUE_COUNT        1

/* ---- dispatchable object layouts -------------------------------------- */
/*
 * Each dispatchable handle is a pointer to a struct whose FIRST member is
 * VK_LOADER_DATA; we init it with ICD_LOADER_MAGIC (loader dispatch ABI).
 */
struct lg1xxv_instance {
   VK_LOADER_DATA _loader_data;
   struct lg1xxv_physical_device *physical_device;
};

struct lg1xxv_physical_device {
   VK_LOADER_DATA _loader_data;
   struct lg1xxv_instance *instance;
};

/* ---- memory model (single source of truth, design doc §4.4) -----------
 * 236 MiB VRAM (heap 0) + 3 GiB GTT (heap 1); 3 types mirroring radv's
 * VRAM/GTT/VRAM_VIS split.  Resolved by lg1xxv_memory_*() below. */
#define LG1XXV_HEAP_VRAM       0
#define LG1XXV_HEAP_GTT        1
#define LG1XXV_HEAP_COUNT      2
#define LG1XXV_MEMTYPE_VRAM_VIS 0
#define LG1XXV_MEMTYPE_GTT     1
#define LG1XXV_MEMTYPE_VRAM    2
#define LG1XXV_MEMTYPE_COUNT   3
/* Linear BGRA8 offscreen image (design doc §5.1 V1.2): 4 bytes/texel. */
#define LG1XXV_BGRA8_BYTES_PER_TEXEL 4

struct lg1xxv_queue {
   VK_LOADER_DATA _loader_data;
   struct lg1xxv_device *device;
   uint32_t queue_family_index;
   uint32_t queue_index;
   uint64_t last_seq;              /* V1.2: last lg1xx_submit_gfx seq (fence wrap) */
   struct lg1xxv_bo *last_cb_bo;   /* V1.3: last cleared render-surface BO (readback) */
   uint64_t last_cb_size;          /* V1.3: bytes of the last cleared surface        */
};

struct lg1xxv_device {
   VK_LOADER_DATA _loader_data;
   struct lg1xxv_physical_device *physical_device;
   const struct lg1xxv_winsys *ws;   /* V1.0: stub table; V1.2: real lg1xx winsys */
   struct lg1xxv_ws *ws_handle;      /* V1.0: NULL;  V1.2: lg1xx_winsys_create(fd) */
   /* V1.2 real-mode winsys objects (all NULL in offline stub mode). */
   struct lg1xxv_ctx *ctx;           /* render ctx (skip_fixed_va=false)        */
   struct lg1xxv_submit *submit;     /* shared submit container                 */
   struct lg1xxv_clear_ctx *clear_ctx; /* DRAW#1 h13/h14 + arena (lg1xxv_clear) */
   bool timeline_enabled;            /* V1.3: VK_KHR_timeline_semaphore accepted */
   struct lg1xxv_queue queue[LG1XXV_QUEUE_COUNT];
   uint32_t queue_count;
};

/* ---- non-dispatchable object layouts (V1.0 structure-laying) ----------
 * Non-dispatchable handles are 64-bit pointers (VK_USE_64_BIT_PTR_DEFINES=1),
 * so each is just a malloc'd struct.  No VK_LOADER_DATA member (only
 * dispatchable handles carry loader magic). */

/* VkDeviceMemory -> one allocation.  V1.0: `bo`/`map` are NULL and the mapping
 * is a plain host buffer.  V1.2: `bo` = lg1xx_bo_create(GTT), `map` =
 * lg1xx_bo_map(bo). */
struct lg1xxv_device_memory {
   VkDeviceSize size;
   uint32_t memory_type_index;
   uint32_t heap_index;
   VkMemoryPropertyFlags properties;
   uint64_t domain;              /* V1.2: LG1XXV_DOMAIN_GTT/VRAM */
   struct lg1xxv_bo *bo;         /* V1.2: lg1xx_bo_create(); NULL in V1.0 */
   void *map;                    /* V1.2: lg1xx_bo_map(); V1.0: host buffer */
   VkDeviceSize map_size;
};

/* VkImage -> LINEAR BGRA8 offscreen surface.  V1.2 adds the BO/VA backing and
 * feeds lg1xxv_clear_params.cb_va. */
struct lg1xxv_image {
   VkFormat format;
   VkImageType type;
   VkExtent3D extent;
   uint32_t mip_levels;
   uint32_t array_layers;
   VkImageTiling tiling;
   VkImageUsageFlags usage;
   VkSampleCountFlagBits samples;
   /* LINEAR layout (rowPitch = width*4 for BGRA8; size = rowPitch*height). */
   VkDeviceSize row_pitch;
   VkDeviceSize size;
   VkDeviceSize alignment;
   /* Binding (set by vkBindImageMemory). */
   struct lg1xxv_device_memory *memory;
   VkDeviceSize memory_offset;
   uint64_t cb_va;               /* V1.2: lg1xx_bo_va() of the backing BO */
};

struct lg1xxv_command_pool {
   uint32_t queue_family_index;
};

/* VkCommandBuffer -> records a single pending clear (V1.0); V1.3 generalizes
 * to a GSPKT IB under construction (lg1xxv_cs). */
struct lg1xxv_cmd_buffer {
   VK_LOADER_DATA _loader_data;
   struct lg1xxv_device *device;
   struct lg1xxv_command_pool *pool;
   bool recording;
   bool has_clear;               /* a vkCmdClearColorImage was recorded */
   VkClearColorValue clear_color;
   struct lg1xxv_image *clear_image;
};

/* ---- helpers ---------------------------------------------------------- */
void *lg1xxv_alloc(size_t size);
void  lg1xxv_free(void *ptr);

/* instance */
VkResult lg1xxv_CreateInstance(const VkInstanceCreateInfo *pCreateInfo,
                               const VkAllocationCallbacks *pAllocator,
                               VkInstance *pInstance);
void     lg1xxv_DestroyInstance(VkInstance instance,
                                const VkAllocationCallbacks *pAllocator);
VkResult lg1xxv_EnumeratePhysicalDevices(VkInstance instance,
                                         uint32_t *pPhysicalDeviceCount,
                                         VkPhysicalDevice *pPhysicalDevices);
VkResult lg1xxv_EnumerateInstanceExtensionProperties(const char *pLayerName,
                                                     uint32_t *pPropertyCount,
                                                     VkExtensionProperties *pProperties);
VkResult lg1xxv_EnumerateInstanceVersion(uint32_t *pApiVersion);
PFN_vkVoidFunction lg1xxv_GetInstanceProcAddr(VkInstance instance, const char *pName);

/* physical device */
void     lg1xxv_GetPhysicalDeviceProperties(VkPhysicalDevice physicalDevice,
                                            VkPhysicalDeviceProperties *pProperties);
void     lg1xxv_GetPhysicalDeviceFeatures(VkPhysicalDevice physicalDevice,
                                          VkPhysicalDeviceFeatures *pFeatures);
void     lg1xxv_GetPhysicalDeviceQueueFamilyProperties(
            VkPhysicalDevice physicalDevice,
            uint32_t *pQueueFamilyPropertyCount,
            VkQueueFamilyProperties *pQueueFamilyProperties);
void     lg1xxv_GetPhysicalDeviceMemoryProperties(
            VkPhysicalDevice physicalDevice,
            VkPhysicalDeviceMemoryProperties *pMemoryProperties);
VkResult lg1xxv_EnumerateDeviceExtensionProperties(
            VkPhysicalDevice physicalDevice,
            const char *pLayerName,
            uint32_t *pPropertyCount,
            VkExtensionProperties *pProperties);
void     lg1xxv_GetPhysicalDeviceFormatProperties(
            VkPhysicalDevice physicalDevice, VkFormat format,
            VkFormatProperties *pFormatProperties);
VkResult lg1xxv_GetPhysicalDeviceImageFormatProperties(
            VkPhysicalDevice physicalDevice, VkFormat format, VkImageType type,
            VkImageTiling tiling, VkImageUsageFlags usage, VkImageCreateFlags flags,
            VkImageFormatProperties *pImageFormatProperties);
void     lg1xxv_GetPhysicalDeviceSparseImageFormatProperties(
            VkPhysicalDevice physicalDevice, VkFormat format, VkImageType type,
            VkSampleCountFlags samples, VkImageUsageFlags usage, VkImageTiling tiling,
            uint32_t *pPropertyCount, VkImageFormatProperties *pProperties);

/* device */
VkResult lg1xxv_CreateDevice(VkPhysicalDevice physicalDevice,
                             const VkDeviceCreateInfo *pCreateInfo,
                             const VkAllocationCallbacks *pAllocator,
                             VkDevice *pDevice);
void     lg1xxv_DestroyDevice(VkDevice device, const VkAllocationCallbacks *pAllocator);
void     lg1xxv_GetDeviceQueue(VkDevice device, uint32_t queueFamilyIndex,
                               uint32_t queueIndex, VkQueue *pQueue);
PFN_vkVoidFunction lg1xxv_GetDeviceProcAddr(VkDevice device, const char *pName);

/* ---- memory model helpers (single source of truth, §4.4) --------------
 * lg1xxv_memory_properties() fills the VkPhysicalDeviceMemoryProperties the
 * physical-device query reports; lg1xxv_memory_type_resolve() maps a memory
 * type index -> {heapIndex, propertyFlags, winsys domain} for allocation. */
void lg1xxv_memory_properties(VkPhysicalDeviceMemoryProperties *out);
bool lg1xxv_memory_type_resolve(uint32_t index, uint32_t *heap_index,
                                VkMemoryPropertyFlags *property_flags,
                                uint64_t *domain);

/* device memory */
VkResult lg1xxv_AllocateMemory(VkDevice device,
                               const VkMemoryAllocateInfo *pAllocateInfo,
                               const VkAllocationCallbacks *pAllocator,
                               VkDeviceMemory *pMemory);
void     lg1xxv_FreeMemory(VkDevice device, VkDeviceMemory memory,
                           const VkAllocationCallbacks *pAllocator);
VkResult lg1xxv_MapMemory(VkDevice device, VkDeviceMemory memory,
                          VkDeviceSize offset, VkDeviceSize size,
                          VkMemoryMapFlags flags, void **ppData);
void     lg1xxv_UnmapMemory(VkDevice device, VkDeviceMemory memory);

/* image */
VkResult lg1xxv_CreateImage(VkDevice device, const VkImageCreateInfo *pCreateInfo,
                            const VkAllocationCallbacks *pAllocator, VkImage *pImage);
void     lg1xxv_DestroyImage(VkDevice device, VkImage image,
                             const VkAllocationCallbacks *pAllocator);
void     lg1xxv_GetImageMemoryRequirements(VkDevice device, VkImage image,
                                           VkMemoryRequirements *pMemoryRequirements);
VkResult lg1xxv_BindImageMemory(VkDevice device, VkImage image,
                                VkDeviceMemory memory, VkDeviceSize memoryOffset);
void     lg1xxv_GetImageSubresourceLayout(VkDevice device, VkImage image,
                                          const VkImageSubresource *pSubresource,
                                          VkSubresourceLayout *pLayout);

/* command pool / buffer */
VkResult lg1xxv_CreateCommandPool(VkDevice device,
                                  const VkCommandPoolCreateInfo *pCreateInfo,
                                  const VkAllocationCallbacks *pAllocator,
                                  VkCommandPool *pCommandPool);
void     lg1xxv_DestroyCommandPool(VkDevice device, VkCommandPool commandPool,
                                   const VkAllocationCallbacks *pAllocator);
VkResult lg1xxv_AllocateCommandBuffers(VkDevice device,
                                       const VkCommandBufferAllocateInfo *pAllocateInfo,
                                       VkCommandBuffer *pCommandBuffers);
void     lg1xxv_FreeCommandBuffers(VkDevice device, VkCommandPool commandPool,
                                   uint32_t commandBufferCount,
                                   const VkCommandBuffer *pCommandBuffers);
VkResult lg1xxv_BeginCommandBuffer(VkCommandBuffer commandBuffer,
                                   const VkCommandBufferBeginInfo *pBeginInfo);
VkResult lg1xxv_EndCommandBuffer(VkCommandBuffer commandBuffer);
void     lg1xxv_CmdClearColorImage(VkCommandBuffer commandBuffer, VkImage image,
                                   VkImageLayout imageLayout,
                                   const VkClearColorValue *pColor,
                                   uint32_t rangeCount,
                                   const VkImageSubresourceRange *pRanges);

/* queue */
VkResult lg1xxv_QueueSubmit(VkQueue queue, uint32_t submitCount,
                            const VkSubmitInfo *pSubmits, VkFence fence);
VkResult lg1xxv_QueueWaitIdle(VkQueue queue);
VkResult lg1xxv_DeviceWaitIdle(VkDevice device);

/* V1.4 (ctx-consistency fix): the ctx vkQueueSubmit actually submits on.  In
 * real mode that is clear_ctx->ctx (ctx2); dev->ctx (ctx1) is only the legacy
 * render ctx and never receives a submit.  Fence creation for the wait/status
 * entry points must use THIS ctx, because WAIT_CS resolves the seq per-ctx_id. */
struct lg1xxv_ctx *lg1xxv_device_submit_ctx(struct lg1xxv_device *dev);

/* sync objects (V1.3) — implemented in lg1xxv_sync.c */
VkResult lg1xxv_CreateSemaphore(VkDevice device,
                                const VkSemaphoreCreateInfo *pCreateInfo,
                                const VkAllocationCallbacks *pAllocator,
                                VkSemaphore *pSemaphore);
void     lg1xxv_DestroySemaphore(VkDevice device, VkSemaphore semaphore,
                                 const VkAllocationCallbacks *pAllocator);
VkResult lg1xxv_CreateFence(VkDevice device,
                            const VkFenceCreateInfo *pCreateInfo,
                            const VkAllocationCallbacks *pAllocator,
                            VkFence *pFence);
void     lg1xxv_DestroyFence(VkDevice device, VkFence fence,
                             const VkAllocationCallbacks *pAllocator);
VkResult lg1xxv_ResetFences(VkDevice device, uint32_t fenceCount,
                            const VkFence *pFences);
VkResult lg1xxv_GetFenceStatus(VkDevice device, VkFence fence);
VkResult lg1xxv_WaitForFences(VkDevice device, uint32_t fenceCount,
                              const VkFence *pFences, VkBool32 waitAll,
                              uint64_t timeout);
VkResult lg1xxv_GetSemaphoreCounterValue(VkDevice device, VkSemaphore semaphore,
                                         uint64_t *pValue);
VkResult lg1xxv_WaitSemaphores(VkDevice device,
                               const VkSemaphoreWaitInfo *pWaitInfo,
                               uint64_t timeout);
VkResult lg1xxv_SignalSemaphore(VkDevice device,
                                const VkSemaphoreSignalInfo *pSignalInfo);

#endif /* LG1XXV_COMMON_H */
