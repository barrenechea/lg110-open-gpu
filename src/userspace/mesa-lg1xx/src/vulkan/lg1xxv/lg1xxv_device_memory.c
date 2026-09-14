/*
 * lg1xxv_device_memory.c — VkDeviceMemory allocation / mapping + the shared
 * memory-model helpers (V1.0 structure-laying milestone).
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * V1.0: the allocation is a plain host object; no BO is created.  vkMapMemory
 * returns a plain host buffer for host-visible types so the offline self-test
 * can exercise "allocate -> bind image -> clear -> readback" WITHOUT a GPU.
 *
 * V1.2 ("V1.2 接 lg1xx winsys"): swap the host-buffer backing for the real
 * winsys calls — see the annotations on each function.
 */

#include "lg1xxv_common.h"

#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>   /* MAP_FAILED */

/* V1.2: GPU page is 16 KiB (内核ABI参考.md §2.9); VA-mapping map_size must be
 * 16 KiB aligned. */
#define LG1XXV_GPU_PAGE 16384ull
static uint64_t
lg1xxv_align_16k(uint64_t v)
{
   return (v + LG1XXV_GPU_PAGE - 1) & ~(LG1XXV_GPU_PAGE - 1);
}

/* ------------------------------------------------------------------ */
/* memory model (single source of truth; design doc §4.4)             */
/* ------------------------------------------------------------------ */

#define LG1XXV_VRAM_SIZE (236ull * 1024ull * 1024ull)
#define LG1XXV_GTT_SIZE  (3ull * 1024ull * 1024ull * 1024ull)

void
lg1xxv_memory_properties(VkPhysicalDeviceMemoryProperties *out)
{
   memset(out, 0, sizeof(*out));

   /* Heap 0: VRAM (device-local, 236 MiB).  Heap 1: GTT (host-visible, 3 GiB). */
   out->memoryHeapCount = LG1XXV_HEAP_COUNT;
   out->memoryHeaps[LG1XXV_HEAP_VRAM].size  = LG1XXV_VRAM_SIZE;
   out->memoryHeaps[LG1XXV_HEAP_VRAM].flags = VK_MEMORY_HEAP_DEVICE_LOCAL_BIT;
   out->memoryHeaps[LG1XXV_HEAP_GTT].size   = LG1XXV_GTT_SIZE;
   out->memoryHeaps[LG1XXV_HEAP_GTT].flags  = 0;

   /*
    * Three types, mirroring radv's VRAM/GTT/VRAM_VIS split (design doc §4.4):
    *   type 0 = device-local + host-visible (VRAM_VIS) -> heap 0
    *   type 1 = host-visible | host-coherent (GTT)     -> heap 1
    *   type 2 = device-local (VRAM)                    -> heap 0
    */
   out->memoryTypeCount = LG1XXV_MEMTYPE_COUNT;
   out->memoryTypes[LG1XXV_MEMTYPE_VRAM_VIS].propertyFlags =
      VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT |
      VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
      VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
   out->memoryTypes[LG1XXV_MEMTYPE_VRAM_VIS].heapIndex = LG1XXV_HEAP_VRAM;

   out->memoryTypes[LG1XXV_MEMTYPE_GTT].propertyFlags =
      VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
      VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
   out->memoryTypes[LG1XXV_MEMTYPE_GTT].heapIndex = LG1XXV_HEAP_GTT;

   out->memoryTypes[LG1XXV_MEMTYPE_VRAM].propertyFlags =
      VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT;
   out->memoryTypes[LG1XXV_MEMTYPE_VRAM].heapIndex = LG1XXV_HEAP_VRAM;
}

bool
lg1xxv_memory_type_resolve(uint32_t index, uint32_t *heap_index,
                           VkMemoryPropertyFlags *property_flags,
                           uint64_t *domain)
{
   VkPhysicalDeviceMemoryProperties props;
   lg1xxv_memory_properties(&props);

   if (index >= props.memoryTypeCount)
      return false;

   if (heap_index)
      *heap_index = props.memoryTypes[index].heapIndex;
   if (property_flags)
      *property_flags = props.memoryTypes[index].propertyFlags;
   if (domain) {
      /* Winsys GEM domain (V1.2 -> LG1XX_DOMAIN_*): VRAM heap -> VRAM, else GTT.
       * mirrors lg1xx_winsys.h:31-32 LG1XX_GEM_DOMAIN_GTT/VRAM. */
      *domain = (props.memoryTypes[index].heapIndex == LG1XXV_HEAP_VRAM)
         ? LG1XXV_DOMAIN_VRAM : LG1XXV_DOMAIN_GTT;
   }
   return true;
}

/* ------------------------------------------------------------------ */
/* VkDeviceMemory                                                      */
/* ------------------------------------------------------------------ */

VkResult
lg1xxv_AllocateMemory(VkDevice device, const VkMemoryAllocateInfo *pAllocateInfo,
                      const VkAllocationCallbacks *pAllocator, VkDeviceMemory *pMemory)
{
   struct lg1xxv_device_memory *mem;
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;
   uint32_t heap_index = 0;
   VkMemoryPropertyFlags props = 0;
   uint64_t domain = 0;

   (void)pAllocator;

   if (pMemory == NULL || pAllocateInfo == NULL ||
       pAllocateInfo->sType != VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO)
      return VK_ERROR_INITIALIZATION_FAILED;
   if (pAllocateInfo->allocationSize == 0)
      return VK_ERROR_INITIALIZATION_FAILED;
   if (!lg1xxv_memory_type_resolve(pAllocateInfo->memoryTypeIndex,
                                   &heap_index, &props, &domain))
      return VK_ERROR_INITIALIZATION_FAILED;

   mem = lg1xxv_alloc(sizeof(*mem));
   if (mem == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;

   mem->size               = pAllocateInfo->allocationSize;
   mem->memory_type_index  = pAllocateInfo->memoryTypeIndex;
   mem->heap_index         = heap_index;
   mem->properties         = props;
   mem->domain             = domain;
   mem->bo                 = NULL;   /* V1.2: lg1xx_bo_create(ws,size,4096,domain,0) */
   mem->map                = NULL;   /* V1.2: lg1xx_bo_map(bo) */
   mem->map_size           = 0;

   /* V1.2 real mode: create the GEM BO and VA-map it into the HIGH window
    * (base_hi=1) so a bound image's CB SRD encodes base_hi=1.  Offline (no
    * ws_handle) keeps the V1.0 host-buffer backing. */
   if (dev != NULL && dev->ws_handle != NULL) {
      uint64_t va, map_size = lg1xxv_align_16k((uint64_t)mem->size);

      mem->bo = dev->ws->bo_create(dev->ws_handle, mem->size, 4096, domain, 0);
      if (mem->bo == NULL) {
         lg1xxv_free(mem);
         return VK_ERROR_OUT_OF_DEVICE_MEMORY;
      }
      va = dev->ws->va_alloc(dev->ws_handle, map_size);
      if (va == 0 ||
          dev->ws->bo_va_map(mem->bo, va, 0, map_size,
                             LG1XXV_VM_PAGE_READABLE | LG1XXV_VM_PAGE_WRITEABLE) == 0) {
         dev->ws->bo_destroy(mem->bo);
         lg1xxv_free(mem);
         return VK_ERROR_OUT_OF_DEVICE_MEMORY;
      }
   }

   *pMemory = (VkDeviceMemory)mem;
   return VK_SUCCESS;
}

void
lg1xxv_FreeMemory(VkDevice device, VkDeviceMemory memory,
                  const VkAllocationCallbacks *pAllocator)
{
   struct lg1xxv_device_memory *mem = (struct lg1xxv_device_memory *)memory;
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;
   (void)pAllocator;
   if (mem == NULL)
      return;

   if (dev != NULL && dev->ws_handle != NULL && mem->bo != NULL) {
      /* V1.2: bo_destroy un-VA-maps + munmaps + GEM_CLOSEs the BO. */
      dev->ws->bo_destroy(mem->bo);
   } else if (mem->map != NULL) {
      lg1xxv_free(mem->map);   /* V1.0 host buffer */
   }
   lg1xxv_free(mem);
}

VkResult
lg1xxv_MapMemory(VkDevice device, VkDeviceMemory memory, VkDeviceSize offset,
                 VkDeviceSize size, VkMemoryMapFlags flags, void **ppData)
{
   struct lg1xxv_device_memory *mem = (struct lg1xxv_device_memory *)memory;
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;
   VkDeviceSize map_size;

   (void)flags;

   if (ppData == NULL || mem == NULL)
      return VK_ERROR_INITIALIZATION_FAILED;

   if (!(mem->properties & VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT))
      return VK_ERROR_MEMORY_MAP_FAILED;

   if (offset >= mem->size)
      return VK_ERROR_MEMORY_MAP_FAILED;
   map_size = (size == VK_WHOLE_SIZE) ? (mem->size - offset) : size;
   if (offset + map_size > mem->size)
      return VK_ERROR_MEMORY_MAP_FAILED;

   /* V1.2: ppData = lg1xx_bo_map(mem->bo) + offset (real GTT mmap). */
   if (dev != NULL && dev->ws_handle != NULL && mem->bo != NULL) {
      void *base = dev->ws->bo_map(mem->bo);

      if (base == MAP_FAILED || base == NULL)
         return VK_ERROR_MEMORY_MAP_FAILED;
      mem->map = base;
      mem->map_size = mem->size;
      *ppData = (uint8_t *)base + offset;
      return VK_SUCCESS;
   }

   /* V1.0: plain host buffer (offline). */
   mem->map = lg1xxv_alloc(map_size ? map_size : 1);
   if (mem->map == NULL)
      return VK_ERROR_OUT_OF_HOST_MEMORY;
   mem->map_size = map_size;

   *ppData = mem->map;
   return VK_SUCCESS;
}

void
lg1xxv_UnmapMemory(VkDevice device, VkDeviceMemory memory)
{
   struct lg1xxv_device_memory *mem = (struct lg1xxv_device_memory *)memory;
   struct lg1xxv_device *dev = (struct lg1xxv_device *)device;
   if (mem == NULL)
      return;

   /* V1.2: lg1xx_bo_unmap(mem->bo) (the CPU mapping is cached in the BO; the
    * reliable readback path lg1xx_cb_read re-maps + msync + dbar in V1.3). */
   if (dev != NULL && dev->ws_handle != NULL && mem->bo != NULL) {
      dev->ws->bo_unmap(mem->bo);
      mem->map = NULL;
      mem->map_size = 0;
      return;
   }

   /* V1.0: release the host buffer. */
   if (mem->map != NULL) {
      lg1xxv_free(mem->map);
      mem->map = NULL;
      mem->map_size = 0;
   }
}
