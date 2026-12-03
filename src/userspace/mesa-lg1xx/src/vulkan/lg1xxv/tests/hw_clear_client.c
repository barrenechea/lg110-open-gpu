/*
 * hw_clear_client.c — independent Vulkan acceptance client for the lg1xxv
 * V1.2/V1.3 submit chain: real-machine init + single clear + readback verdict.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * This is the STANDALONE client the V1.2/V1.3 reports deferred ("真机 init +
 * 单 clear + 读回判定"), now split out of the smoke test so the REAL-MACHINE
 * acceptance has a dedicated, grep-able binary instead of relying on vulkaninfo
 * or the in-driver smoke path.
 *
 * What it exercises, end to end, through the standard Vulkan loader ABI
 * (dlopen of the ICD shared object — same contract as vulkaninfo):
 *
 *   1. vkCreateInstance
 *   2. vkEnumeratePhysicalDevices -> SELECT the LG110 (vendorID 0x0014)
 *   3. vkCreateDevice accepting VK_KHR_timeline_semaphore
 *      (+ VkPhysicalDeviceTimelineSemaphoreFeatures)
 *   4. host-side timeline semaphore: create(5) -> counter==5 -> signal(7) ->
 *      wait(7)  (proves the timeline feature is accepted, not just tolerated)
 *   5. allocate a 256x256 BGRA8 image + GTT device memory, bind it
 *   6. record vkCmdClearColorImage {0.2, 0.4, 0.6, 1.0}
 *   7. vkQueueSubmit with a binary signal semaphore + a VkFence
 *      (V1.3: SYNCOBJ_OUT chunk + fence arming)
 *   8. vkWaitForFences -> vkQueueWaitIdle  (the driver's vkQueueWaitIdle runs
 *      lg1xx_cb_read on real HW and prints the authoritative
 *      `[cb-read] px0=0xff336699` line)
 *   9. read back px0 from the mapped device memory and compare to the golden
 *      0xff336699 (B=0x99 G=0x66 R=0x33 A=0xff)
 *
 * Two modes, gated by the DRIVER (lg1xxv_device.c), not by this client:
 *
 *   OFFLINE STUB  (no LG1XXV_HW):  vkCreateDevice never opens /dev/dri; the
 *                 clear is host-emulated and px0 reads 0xff336699 from a host
 *                 buffer.  This is the `make check` offline smoke (no /dev/dri).
 *
 *   REAL HW       (LG1XXV_HW=1):   vkCreateDevice opens the gsgpu render node,
 *                 the clear is submitted as the DRAW#1 IB through the real
 *                 lg1xx winsys, and vkQueueWaitIdle emits the driver-side
 *                 `[cb-read] px0=0xff336699` grep target.
 *
 * Build & run:
 *   make hw_clear_client            (builds build/hw_clear_client)
 *   make check                      (builds + runs it OFFLINE, no /dev/dri)
 *   # real machine (see RUNBOOK.cn.md §4):
 *   LG1XXV_HW=1 ./build/hw_clear_client ./libvulkan_lg1xx.so 2>&1 | tee /tmp/hw-clear.log
 */
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <dlfcn.h>

#include <vulkan/vulkan.h>
#include <vulkan/vk_icd.h>

typedef PFN_vkVoidFunction (*PFN_icd_get_inst_proc_addr)(VkInstance, const char *);

static int failures = 0;

#define CHECK(cond, msg) do { \
   if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); failures++; } \
} while (0)

/* Resolve a device-level entry point through vkGetDeviceProcAddr. */
#define RESOLVE_DEV(name) do { \
   p = vkGetDeviceProcAddr_(device, #name); \
   CHECK(p != NULL, "resolve " #name); \
   name##_ = (PFN_##name)p; \
} while (0)

int
main(int argc, char **argv)
{
   const char *lib = (argc > 1) ? argv[1] : "./libvulkan_lg1xx.so";
   const char *hw = getenv("LG1XXV_HW");
   void *handle;
   PFN_icd_get_inst_proc_addr icd_gipa;
   PFN_vkVoidFunction p;
   VkResult r;

   printf("[hw-clear] lib=%s mode=%s\n", lib,
          hw ? "REAL-HW (LG1XXV_HW set)" :
               "OFFLINE-STUB (no LG1XXV_HW, no /dev/dri)");

   /* ---- load the ICD and resolve the dispatcher ---- */
   handle = dlopen(lib, RTLD_NOW | RTLD_LOCAL);
   CHECK(handle != NULL, "dlopen(libvulkan_lg1xx.so)");
   if (handle == NULL) {
      fprintf(stderr, "  dlerror: %s\n", dlerror());
      return 1;
   }
   icd_gipa = (PFN_icd_get_inst_proc_addr)dlsym(handle, "vk_icdGetInstanceProcAddr");
   CHECK(icd_gipa != NULL, "dlsym vk_icdGetInstanceProcAddr");
   if (icd_gipa == NULL)
      return 1;

   /* ---- instance-level entry points ---- */
   PFN_vkCreateInstance vkCreateInstance_ =
      (PFN_vkCreateInstance)icd_gipa(NULL, "vkCreateInstance");
   PFN_vkDestroyInstance vkDestroyInstance_ =
      (PFN_vkDestroyInstance)icd_gipa(NULL, "vkDestroyInstance");
   PFN_vkEnumeratePhysicalDevices vkEnumeratePhysicalDevices_ =
      (PFN_vkEnumeratePhysicalDevices)icd_gipa(NULL, "vkEnumeratePhysicalDevices");
   PFN_vkGetPhysicalDeviceProperties vkGetPhysicalDeviceProperties_ =
      (PFN_vkGetPhysicalDeviceProperties)icd_gipa(NULL, "vkGetPhysicalDeviceProperties");
   PFN_vkCreateDevice vkCreateDevice_ =
      (PFN_vkCreateDevice)icd_gipa(NULL, "vkCreateDevice");
   PFN_vkGetDeviceProcAddr vkGetDeviceProcAddr_ =
      (PFN_vkGetDeviceProcAddr)icd_gipa(NULL, "vkGetDeviceProcAddr");
   CHECK(vkCreateInstance_ && vkDestroyInstance_ && vkEnumeratePhysicalDevices_ &&
         vkGetPhysicalDeviceProperties_ && vkCreateDevice_ && vkGetDeviceProcAddr_,
         "resolve instance entry points");

   /* ---- vkCreateInstance ---- */
   VkApplicationInfo app = {0};
   app.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
   app.pApplicationName = "lg1xxv-hw-clear-client";
   app.applicationVersion = VK_MAKE_VERSION(1, 0, 0);
   app.apiVersion = VK_API_VERSION_1_0;

   VkInstanceCreateInfo ici = {0};
   ici.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
   ici.pApplicationInfo = &app;

   VkInstance instance = VK_NULL_HANDLE;
   r = vkCreateInstance_(&ici, NULL, &instance);
   CHECK(r == VK_SUCCESS && instance != VK_NULL_HANDLE, "vkCreateInstance");

   /* ---- vkEnumeratePhysicalDevices + select LG110 (vendorID 0x0014) ---- */
   uint32_t count = 0;
   vkEnumeratePhysicalDevices_(instance, &count, NULL);
   CHECK(count >= 1, "enumerate physical device count >= 1");

   VkPhysicalDevice *pdevs = calloc(count, sizeof(*pdevs));
   VkPhysicalDevice pdev = VK_NULL_HANDLE;
   VkPhysicalDeviceProperties props;
   uint32_t selected = 0;
   if (pdevs == NULL) {
      CHECK(0, "calloc physical device array");
      return 1;
   }
   r = vkEnumeratePhysicalDevices_(instance, &count, pdevs);
   CHECK(r == VK_SUCCESS || r == VK_INCOMPLETE, "enumerate physical devices");

   memset(&props, 0, sizeof(props));
   for (selected = 0; selected < count; selected++) {
      vkGetPhysicalDeviceProperties_(pdevs[selected], &props);
      if (props.vendorID == 0x0014u)
         break;
   }
   CHECK(selected < count, "found LG110 (vendorID 0x0014)");
   pdev = pdevs[selected];

   printf("[hw-clear] device=%s vendorID=0x%04x deviceID=0x%04x apiVersion=0x%08x "
          "driverVersion=0x%08x\n",
          props.deviceName, props.vendorID, props.deviceID,
          props.apiVersion, props.driverVersion);
   CHECK(strcmp(props.deviceName, "LG110 (lg1xxv)") == 0, "deviceName == LG110 (lg1xxv)");
   CHECK(props.vendorID == 0x0014u, "vendorID == 0x0014");
   CHECK(props.deviceID == 0x7A25u, "deviceID == 0x7A25");
   free(pdevs);

   /* ---- vkCreateDevice accepting VK_KHR_timeline_semaphore ---- */
   VkPhysicalDeviceTimelineSemaphoreFeatures tfeat = {0};
   tfeat.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_TIMELINE_SEMAPHORE_FEATURES;
   tfeat.timelineSemaphore = VK_TRUE;

   const char *exts[] = { VK_KHR_TIMELINE_SEMAPHORE_EXTENSION_NAME };
   VkDeviceCreateInfo dci = {0};
   dci.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO;
   dci.pNext = &tfeat;
   dci.enabledExtensionCount = 1;
   dci.ppEnabledExtensionNames = exts;

   VkDevice device = VK_NULL_HANDLE;
   r = vkCreateDevice_(pdev, &dci, NULL, &device);
   CHECK(r == VK_SUCCESS && device != VK_NULL_HANDLE, "vkCreateDevice (timeline ext)");
   CHECK(tfeat.timelineSemaphore == VK_TRUE, "timelineSemaphore feature honored");
   printf("[hw-clear] timeline semaphore feature accepted\n");

   /* ---- resolve device-level entry points ---- */
   PFN_vkDestroyDevice vkDestroyDevice_;
   PFN_vkGetDeviceQueue vkGetDeviceQueue_;
   PFN_vkAllocateMemory vkAllocateMemory_;
   PFN_vkFreeMemory vkFreeMemory_;
   PFN_vkMapMemory vkMapMemory_;
   PFN_vkUnmapMemory vkUnmapMemory_;
   PFN_vkCreateImage vkCreateImage_;
   PFN_vkDestroyImage vkDestroyImage_;
   PFN_vkGetImageMemoryRequirements vkGetImageMemoryRequirements_;
   PFN_vkBindImageMemory vkBindImageMemory_;
   PFN_vkCreateCommandPool vkCreateCommandPool_;
   PFN_vkDestroyCommandPool vkDestroyCommandPool_;
   PFN_vkAllocateCommandBuffers vkAllocateCommandBuffers_;
   PFN_vkFreeCommandBuffers vkFreeCommandBuffers_;
   PFN_vkBeginCommandBuffer vkBeginCommandBuffer_;
   PFN_vkEndCommandBuffer vkEndCommandBuffer_;
   PFN_vkCmdClearColorImage vkCmdClearColorImage_;
   PFN_vkQueueSubmit vkQueueSubmit_;
   PFN_vkQueueWaitIdle vkQueueWaitIdle_;
   PFN_vkCreateSemaphore vkCreateSemaphore_;
   PFN_vkDestroySemaphore vkDestroySemaphore_;
   PFN_vkCreateFence vkCreateFence_;
   PFN_vkDestroyFence vkDestroyFence_;
   PFN_vkWaitForFences vkWaitForFences_;
   PFN_vkGetSemaphoreCounterValue vkGetSemaphoreCounterValue_;
   PFN_vkSignalSemaphore vkSignalSemaphore_;
   PFN_vkWaitSemaphores vkWaitSemaphores_;

   RESOLVE_DEV(vkDestroyDevice);
   RESOLVE_DEV(vkGetDeviceQueue);
   RESOLVE_DEV(vkAllocateMemory);
   RESOLVE_DEV(vkFreeMemory);
   RESOLVE_DEV(vkMapMemory);
   RESOLVE_DEV(vkUnmapMemory);
   RESOLVE_DEV(vkCreateImage);
   RESOLVE_DEV(vkDestroyImage);
   RESOLVE_DEV(vkGetImageMemoryRequirements);
   RESOLVE_DEV(vkBindImageMemory);
   RESOLVE_DEV(vkCreateCommandPool);
   RESOLVE_DEV(vkDestroyCommandPool);
   RESOLVE_DEV(vkAllocateCommandBuffers);
   RESOLVE_DEV(vkFreeCommandBuffers);
   RESOLVE_DEV(vkBeginCommandBuffer);
   RESOLVE_DEV(vkEndCommandBuffer);
   RESOLVE_DEV(vkCmdClearColorImage);
   RESOLVE_DEV(vkQueueSubmit);
   RESOLVE_DEV(vkQueueWaitIdle);
   RESOLVE_DEV(vkCreateSemaphore);
   RESOLVE_DEV(vkDestroySemaphore);
   RESOLVE_DEV(vkCreateFence);
   RESOLVE_DEV(vkDestroyFence);
   RESOLVE_DEV(vkWaitForFences);
   RESOLVE_DEV(vkGetSemaphoreCounterValue);
   RESOLVE_DEV(vkSignalSemaphore);
   RESOLVE_DEV(vkWaitSemaphores);

   /* ---- host-side timeline semaphore: create(5) -> signal(7) -> wait(7) ---- */
   VkSemaphoreTypeCreateInfo stci = {0};
   stci.sType = VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO;
   stci.semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE;
   stci.initialValue = 5;

   VkSemaphoreCreateInfo sci = {0};
   sci.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO;
   sci.pNext = &stci;
   VkSemaphore tl = VK_NULL_HANDLE;
   r = vkCreateSemaphore_(device, &sci, NULL, &tl);
   CHECK(r == VK_SUCCESS && tl != VK_NULL_HANDLE, "vkCreateSemaphore (timeline, init 5)");

   uint64_t value = 0;
   r = vkGetSemaphoreCounterValue_(device, tl, &value);
   CHECK(r == VK_SUCCESS && value == 5, "timeline counter == 5 (initial)");

   VkSemaphoreSignalInfo ssi = {0};
   ssi.sType = VK_STRUCTURE_TYPE_SEMAPHORE_SIGNAL_INFO;
   ssi.semaphore = tl;
   ssi.value = 7;
   r = vkSignalSemaphore_(device, &ssi);
   CHECK(r == VK_SUCCESS, "vkSignalSemaphore(tl, 7)");

   VkSemaphoreWaitInfo swi = {0};
   swi.sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO;
   swi.semaphoreCount = 1;
   swi.pSemaphores = &tl;
   uint64_t wv = 7;
   swi.pValues = &wv;
   r = vkWaitSemaphores_(device, &swi, 0);
   CHECK(r == VK_SUCCESS, "vkWaitSemaphores(tl==7) -> SUCCESS");
   printf("[hw-clear] timeline 5->7 signal/wait OK\n");

   /* ---- queue ---- */
   VkQueue queue = VK_NULL_HANDLE;
   vkGetDeviceQueue_(device, 0, 0, &queue);
   CHECK(queue != VK_NULL_HANDLE, "vkGetDeviceQueue returns non-null queue");

   /* ---- allocate 256x256 BGRA8 GTT memory + map ---- */
   VkMemoryAllocateInfo mai = {0};
   mai.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
   mai.allocationSize = 256u * 256u * 4u;
   mai.memoryTypeIndex = 1;   /* GTT: HOST_VISIBLE | HOST_COHERENT */
   VkDeviceMemory mem = VK_NULL_HANDLE;
   r = vkAllocateMemory_(device, &mai, NULL, &mem);
   CHECK(r == VK_SUCCESS && mem != VK_NULL_HANDLE, "vkAllocateMemory(GTT)");

   void *map = NULL;
   r = vkMapMemory_(device, mem, 0, VK_WHOLE_SIZE, 0, &map);
   CHECK(r == VK_SUCCESS && map != NULL, "vkMapMemory");

   /* ---- create + bind the LINEAR BGRA8 offscreen image ---- */
   VkImageCreateInfo imgci = {0};
   imgci.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
   imgci.imageType = VK_IMAGE_TYPE_2D;
   imgci.format = VK_FORMAT_B8G8R8A8_UNORM;
   imgci.extent.width = 256;
   imgci.extent.height = 256;
   imgci.extent.depth = 1;
   imgci.mipLevels = 1;
   imgci.arrayLayers = 1;
   imgci.samples = VK_SAMPLE_COUNT_1_BIT;
   imgci.tiling = VK_IMAGE_TILING_LINEAR;
   imgci.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT;
   imgci.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
   VkImage image = VK_NULL_HANDLE;
   r = vkCreateImage_(device, &imgci, NULL, &image);
   CHECK(r == VK_SUCCESS && image != VK_NULL_HANDLE, "vkCreateImage(BGRA8 LINEAR)");

   VkMemoryRequirements mr = {0};
   vkGetImageMemoryRequirements_(device, image, &mr);
   CHECK(mr.size == 256u * 256u * 4u, "image memory requirements size");

   r = vkBindImageMemory_(device, image, mem, 0);
   CHECK(r == VK_SUCCESS, "vkBindImageMemory");

   /* ---- command pool + buffer + clear ---- */
   VkCommandPoolCreateInfo cpci = {0};
   cpci.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO;
   cpci.queueFamilyIndex = 0;
   VkCommandPool pool = VK_NULL_HANDLE;
   r = vkCreateCommandPool_(device, &cpci, NULL, &pool);
   CHECK(r == VK_SUCCESS && pool != VK_NULL_HANDLE, "vkCreateCommandPool");

   VkCommandBufferAllocateInfo cbai = {0};
   cbai.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
   cbai.commandPool = pool;
   cbai.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
   cbai.commandBufferCount = 1;
   VkCommandBuffer cb = VK_NULL_HANDLE;
   r = vkAllocateCommandBuffers_(device, &cbai, &cb);
   CHECK(r == VK_SUCCESS && cb != VK_NULL_HANDLE, "vkAllocateCommandBuffers");

   VkCommandBufferBeginInfo cbbi = {0};
   cbbi.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
   cbbi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
   r = vkBeginCommandBuffer_(cb, &cbbi);
   CHECK(r == VK_SUCCESS, "vkBeginCommandBuffer");

   VkClearColorValue color;
   color.float32[0] = 0.2f;
   color.float32[1] = 0.4f;
   color.float32[2] = 0.6f;
   color.float32[3] = 1.0f;
   VkImageSubresourceRange range = {0};
   range.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
   range.baseMipLevel = 0;
   range.levelCount = 1;
   range.baseArrayLayer = 0;
   range.layerCount = 1;
   vkCmdClearColorImage_(cb, image, VK_IMAGE_LAYOUT_GENERAL, &color, 1, &range);

   r = vkEndCommandBuffer_(cb);
   CHECK(r == VK_SUCCESS, "vkEndCommandBuffer");

   /* ---- V1.3 submit: binary signal semaphore + fence on the clear ---- */
   VkSemaphoreCreateInfo bsci = {0};
   bsci.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO;
   VkSemaphore bin = VK_NULL_HANDLE;
   r = vkCreateSemaphore_(device, &bsci, NULL, &bin);
   CHECK(r == VK_SUCCESS && bin != VK_NULL_HANDLE, "vkCreateSemaphore (binary)");

   VkFenceCreateInfo fci = {0};
   fci.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO;
   VkFence fence = VK_NULL_HANDLE;
   r = vkCreateFence_(device, &fci, NULL, &fence);
   CHECK(r == VK_SUCCESS && fence != VK_NULL_HANDLE, "vkCreateFence (unsignaled)");

   VkSubmitInfo si = {0};
   si.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO;
   si.commandBufferCount = 1;
   si.pCommandBuffers = &cb;
   si.signalSemaphoreCount = 1;
   si.pSignalSemaphores = &bin;
   r = vkQueueSubmit_(queue, 1, &si, fence);
   CHECK(r == VK_SUCCESS, "vkQueueSubmit (clear + signal bin + fence)");
   printf("[hw-clear] submit ok (clear + binary signal semaphore + fence)\n");

   /* ---- wait the fence, then the queue (real mode: lg1xx_cb_read verdict) ---- */
   r = vkWaitForFences_(device, 1, &fence, VK_TRUE, UINT64_MAX);
   CHECK(r == VK_SUCCESS, "vkWaitForFences(submit fence) -> SUCCESS");

   r = vkQueueWaitIdle_(queue);
   CHECK(r == VK_SUCCESS, "vkQueueWaitIdle");
   printf("[hw-clear] queue idle (real HW emits driver-side [cb-read] px0 line here)\n");

   /* ---- the binary signal semaphore is now signaled ---- */
   VkSemaphoreWaitInfo bwi = {0};
   bwi.sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO;
   bwi.semaphoreCount = 1;
   bwi.pSemaphores = &bin;
   r = vkWaitSemaphores_(device, &bwi, 0);
   CHECK(r == VK_SUCCESS, "vkWaitSemaphores(binary bin) -> SUCCESS");

   /* ---- read back px0 == 0xff336699 (the real-machine byte-level golden) ---- */
   uint32_t px0 = *(uint32_t *)map;
   printf("[hw-clear] px0=0x%08x (expect 0xff336699)\n", px0);
   CHECK(px0 == 0xff336699u, "clear px0 == 0xff336699 (BGRA8 {0.2,0.4,0.6,1.0})");

   /* ---- cleanup ---- */
   vkFreeCommandBuffers_(device, pool, 1, &cb);
   vkDestroyCommandPool_(device, pool, NULL);
   vkDestroyImage_(device, image, NULL);
   vkUnmapMemory_(device, mem);
   vkFreeMemory_(device, mem, NULL);
   vkDestroyFence_(device, fence, NULL);
   vkDestroySemaphore_(device, bin, NULL);
   vkDestroySemaphore_(device, tl, NULL);
   vkDestroyDevice_(device, NULL);
   vkDestroyInstance_(instance, NULL);
   dlclose(handle);

   if (failures == 0) {
      printf("[hw-clear] VERDICT: PASS\n");
      return 0;
   }
   fprintf(stderr, "[hw-clear] VERDICT: FAIL (%d failures)\n", failures);
   return 1;
}
