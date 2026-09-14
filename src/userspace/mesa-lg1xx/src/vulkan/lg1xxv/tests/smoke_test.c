/*
 * lg1xxv offline smoke test — NO GPU, NO /dev/dri, NO Vulkan loader.
 *
 * dlopens the ICD shared object, resolves the three loader-interface symbols,
 * and exercises vkCreateInstance / vkEnumeratePhysicalDevices /
 * vkGetPhysicalDeviceProperties / vkCreateDevice directly.  This validates the
 * dispatchable-handle ABI (loader magic) and entry-point resolution in-process.
 *
 * Build & run:  make check
 *   (or: gcc -Iinclude tests/smoke_test.c -ldl && ./a.out ./libvulkan_lg1xx.so)
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <dlfcn.h>

/* Pull in the minimal ABI types (same headers the ICD was built with). */
#include <vulkan/vulkan.h>
#include <vulkan/vk_icd.h>

typedef PFN_vkVoidFunction (*PFN_icd_get_inst_proc_addr)(VkInstance, const char *);
typedef VkResult (*PFN_negotiate)(uint32_t *);

static int failures = 0;

#define CHECK(cond, msg) do { \
   if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); failures++; } \
} while (0)

int
main(int argc, char **argv)
{
   const char *lib = argc > 1 ? argv[1] : "./libvulkan_lg1xx.so";
   void *handle = dlopen(lib, RTLD_NOW | RTLD_LOCAL);
   CHECK(handle != NULL, "dlopen(libvulkan_lg1xx.so)");
   if (handle == NULL) {
      fprintf(stderr, "  dlerror: %s\n", dlerror());
      return 1;
   }

   PFN_icd_get_inst_proc_addr icd_gipa =
      (PFN_icd_get_inst_proc_addr)dlsym(handle, "vk_icdGetInstanceProcAddr");
   PFN_negotiate icd_negotiate =
      (PFN_negotiate)dlsym(handle, "vk_icdNegotiateLoaderICDInterfaceVersion");
   void *icd_gpdpa = dlsym(handle, "vk_icdGetPhysicalDeviceProcAddr");
   CHECK(icd_gipa != NULL, "dlsym vk_icdGetInstanceProcAddr");
   CHECK(icd_negotiate != NULL, "dlsym vk_icdNegotiateLoaderICDInterfaceVersion");
   CHECK(icd_gpdpa != NULL, "dlsym vk_icdGetPhysicalDeviceProcAddr");

   /* Negotiate. */
   uint32_t ver = 7;
   VkResult r = icd_negotiate(&ver);
   CHECK(r == VK_SUCCESS, "negotiate returns VK_SUCCESS");
   printf("  negotiated loader ICD interface version: %u\n", ver);

   /* Resolve instance/physdev functions through the ICD dispatcher. */
   PFN_vkVoidFunction p;
   p = icd_gipa(NULL, "vkCreateInstance"); CHECK(p != NULL, "resolve vkCreateInstance");
   PFN_vkCreateInstance vkCreateInstance_ = (PFN_vkCreateInstance)p;
   p = icd_gipa(NULL, "vkDestroyInstance"); CHECK(p != NULL, "resolve vkDestroyInstance");
   PFN_vkDestroyInstance vkDestroyInstance_ = (PFN_vkDestroyInstance)p;
   p = icd_gipa(NULL, "vkEnumeratePhysicalDevices"); CHECK(p != NULL, "resolve vkEnumeratePhysicalDevices");
   PFN_vkEnumeratePhysicalDevices vkEnumeratePhysicalDevices_ = (PFN_vkEnumeratePhysicalDevices)p;
   p = icd_gipa(NULL, "vkGetPhysicalDeviceProperties"); CHECK(p != NULL, "resolve vkGetPhysicalDeviceProperties");
   PFN_vkGetPhysicalDeviceProperties vkGetPhysicalDeviceProperties_ = (PFN_vkGetPhysicalDeviceProperties)p;
   p = icd_gipa(NULL, "vkCreateDevice"); CHECK(p != NULL, "resolve vkCreateDevice");
   PFN_vkCreateDevice vkCreateDevice_ = (PFN_vkCreateDevice)p;
   p = icd_gipa(NULL, "vkGetDeviceProcAddr"); CHECK(p != NULL, "resolve vkGetDeviceProcAddr");
   PFN_vkGetDeviceProcAddr vkGetDeviceProcAddr_ = (PFN_vkGetDeviceProcAddr)p;

   /* Create an instance. */
   VkApplicationInfo app = {0};
   app.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
   app.pApplicationName = "lg1xxv-smoke-test";
   app.applicationVersion = VK_MAKE_VERSION(1, 0, 0);
   app.apiVersion = VK_API_VERSION_1_0;

   VkInstanceCreateInfo ici = {0};
   ici.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
   ici.pApplicationInfo = &app;

   VkInstance instance = VK_NULL_HANDLE;
   r = vkCreateInstance_(&ici, NULL, &instance);
   CHECK(r == VK_SUCCESS, "vkCreateInstance");
   CHECK(instance != VK_NULL_HANDLE, "instance handle non-null");

   /* Enumerate physical devices. */
   uint32_t count = 0;
   r = vkEnumeratePhysicalDevices_(instance, &count, NULL);
   CHECK(r == VK_SUCCESS && count == 1, "enumerate count == 1");

   VkPhysicalDevice pdev = VK_NULL_HANDLE;
   count = 1;
   r = vkEnumeratePhysicalDevices_(instance, &count, &pdev);
   CHECK(r == VK_SUCCESS && pdev != VK_NULL_HANDLE, "enumerate returns a device");

   /* Query + print properties. */
   VkPhysicalDeviceProperties props;
   memset(&props, 0, sizeof(props));
   vkGetPhysicalDeviceProperties_(pdev, &props);
   CHECK(strcmp(props.deviceName, "LG110 (lg1xxv)") == 0, "deviceName == 'LG110 (lg1xxv)'");
   printf("  deviceName = %s\n", props.deviceName);
   printf("  vendorID=0x%04x deviceID=0x%04x deviceType=%u apiVersion=0x%08x driverVersion=0x%08x\n",
          props.vendorID, props.deviceID, (unsigned)props.deviceType,
          props.apiVersion, props.driverVersion);
   CHECK(props.vendorID == 0x0014, "vendorID == 0x0014");
   CHECK(props.deviceID == 0x7A25, "deviceID == 0x7A25");
   CHECK(props.deviceType == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU, "deviceType == INTEGRATED_GPU");

   /* Create an (empty) device. */
   VkDeviceCreateInfo dci = {0};
   dci.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO;

   VkDevice device = VK_NULL_HANDLE;
   r = vkCreateDevice_(pdev, &dci, NULL, &device);
   CHECK(r == VK_SUCCESS, "vkCreateDevice");
   CHECK(device != VK_NULL_HANDLE, "device handle non-null");

   /* Device-level functions resolve via vkGetDeviceProcAddr (loader contract). */
   p = vkGetDeviceProcAddr_(device, "vkDestroyDevice");
   CHECK(p != NULL, "resolve vkDestroyDevice via vkGetDeviceProcAddr");
   PFN_vkDestroyDevice vkDestroyDevice_ = (PFN_vkDestroyDevice)p;

   /* ---- V1.0 increment: clear-to-offscreen structure (HOST emulation) ---- *
    * Zero GPU: vkCmdClearColorImage -> vkQueueSubmit writes the clear colour
    * into the mapped device memory via a host-side stub; the readback golden
    * px0 == 0xff336699 is the SAME byte-level value the real machine confirmed
    * (lg1xx_cb_read px0=0xff336699, clear {0.2,0.4,0.6,1.0} BGRA8).           */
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

#define RESOLVE(name) do { \
      p = vkGetDeviceProcAddr_(device, #name); \
      CHECK(p != NULL, "resolve " #name); \
      name##_ = (PFN_##name)p; \
   } while (0)
   RESOLVE(vkGetDeviceQueue);
   RESOLVE(vkAllocateMemory);
   RESOLVE(vkFreeMemory);
   RESOLVE(vkMapMemory);
   RESOLVE(vkUnmapMemory);
   RESOLVE(vkCreateImage);
   RESOLVE(vkDestroyImage);
   RESOLVE(vkGetImageMemoryRequirements);
   RESOLVE(vkBindImageMemory);
   RESOLVE(vkCreateCommandPool);
   RESOLVE(vkDestroyCommandPool);
   RESOLVE(vkAllocateCommandBuffers);
   RESOLVE(vkFreeCommandBuffers);
   RESOLVE(vkBeginCommandBuffer);
   RESOLVE(vkEndCommandBuffer);
   RESOLVE(vkCmdClearColorImage);
   RESOLVE(vkQueueSubmit);
   RESOLVE(vkQueueWaitIdle);
#undef RESOLVE

   VkQueue queue = VK_NULL_HANDLE;
   vkGetDeviceQueue_(device, 0, 0, &queue);
   CHECK(queue != VK_NULL_HANDLE, "vkGetDeviceQueue returns non-null queue");

   /* Allocate host-visible GTT memory (type 1) and map it. */
   VkMemoryAllocateInfo mai;
   memset(&mai, 0, sizeof(mai));
   mai.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
   mai.allocationSize = 256 * 256 * 4;
   mai.memoryTypeIndex = 1;   /* GTT: HOST_VISIBLE | HOST_COHERENT */
   VkDeviceMemory mem = VK_NULL_HANDLE;
   r = vkAllocateMemory_(device, &mai, NULL, &mem);
   CHECK(r == VK_SUCCESS && mem != VK_NULL_HANDLE, "vkAllocateMemory(GTT)");

   void *map = NULL;
   r = vkMapMemory_(device, mem, 0, VK_WHOLE_SIZE, 0, &map);
   CHECK(r == VK_SUCCESS && map != NULL, "vkMapMemory");

   /* Create a LINEAR BGRA8 2D offscreen image and bind it. */
   VkImageCreateInfo imgci;
   memset(&imgci, 0, sizeof(imgci));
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

   VkMemoryRequirements mr;
   vkGetImageMemoryRequirements_(device, image, &mr);
   CHECK(mr.size == 256u * 256u * 4u, "image memory requirements size");

   r = vkBindImageMemory_(device, image, mem, 0);
   CHECK(r == VK_SUCCESS, "vkBindImageMemory");

   /* Command pool + buffer + clear. */
   VkCommandPoolCreateInfo cpci;
   memset(&cpci, 0, sizeof(cpci));
   cpci.sType = VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO;
   cpci.queueFamilyIndex = 0;
   VkCommandPool pool = VK_NULL_HANDLE;
   r = vkCreateCommandPool_(device, &cpci, NULL, &pool);
   CHECK(r == VK_SUCCESS && pool != VK_NULL_HANDLE, "vkCreateCommandPool");

   VkCommandBufferAllocateInfo cbai;
   memset(&cbai, 0, sizeof(cbai));
   cbai.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO;
   cbai.commandPool = pool;
   cbai.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
   cbai.commandBufferCount = 1;
   VkCommandBuffer cb = VK_NULL_HANDLE;
   r = vkAllocateCommandBuffers_(device, &cbai, &cb);
   CHECK(r == VK_SUCCESS && cb != VK_NULL_HANDLE, "vkAllocateCommandBuffers");

   VkCommandBufferBeginInfo cbbi;
   memset(&cbbi, 0, sizeof(cbbi));
   cbbi.sType = VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO;
   cbbi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
   r = vkBeginCommandBuffer_(cb, &cbbi);
   CHECK(r == VK_SUCCESS, "vkBeginCommandBuffer");

   VkClearColorValue color;
   color.float32[0] = 0.2f;
   color.float32[1] = 0.4f;
   color.float32[2] = 0.6f;
   color.float32[3] = 1.0f;
   VkImageSubresourceRange range;
   memset(&range, 0, sizeof(range));
   range.aspectMask = VK_IMAGE_ASPECT_COLOR_BIT;
   range.levelCount = 1;
   range.layerCount = 1;
   vkCmdClearColorImage_(cb, image, VK_IMAGE_LAYOUT_GENERAL, &color, 1, &range);

   r = vkEndCommandBuffer_(cb);
   CHECK(r == VK_SUCCESS, "vkEndCommandBuffer");

   /* Submit + wait (V1.0 host emulation writes the clear into mapped memory). */
   VkSubmitInfo si;
   memset(&si, 0, sizeof(si));
   si.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO;
   si.commandBufferCount = 1;
   si.pCommandBuffers = &cb;
   r = vkQueueSubmit_(queue, 1, &si, VK_NULL_HANDLE);
   CHECK(r == VK_SUCCESS, "vkQueueSubmit");
   r = vkQueueWaitIdle_(queue);
   CHECK(r == VK_SUCCESS, "vkQueueWaitIdle");

   /* Read back px0 == 0xff336699 (the real-machine byte-level golden). */
   uint32_t px0 = *(uint32_t *)map;
   printf("  px0 = 0x%08x (expect 0xff336699)\n", px0);
   CHECK(px0 == 0xff336699u, "clear px0 == 0xff336699 (BGRA8 {0.2,0.4,0.6,1.0})");

   /* Cleanup. */
   vkFreeCommandBuffers_(device, pool, 1, &cb);
   vkDestroyCommandPool_(device, pool, NULL);
   vkDestroyImage_(device, image, NULL);
   vkUnmapMemory_(device, mem);
   vkFreeMemory_(device, mem, NULL);

   vkDestroyDevice_(device, NULL);
   vkDestroyInstance_(instance, NULL);
   dlclose(handle);

   if (failures == 0) {
      printf("SMOKE TEST PASSED\n");
      return 0;
   }
   fprintf(stderr, "SMOKE TEST FAILED (%d failures)\n", failures);
   return 1;
}
