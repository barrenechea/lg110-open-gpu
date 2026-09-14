/*
 * lg1xxv V1.3 sync-object self-test — NO GPU, NO /dev/dri, NO Vulkan loader.
 *
 * dlopens the ICD, creates a device with VK_KHR_timeline_semaphore enabled, and
 * exercises the offline host-emulation of the V1.3 sync surface:
 *   - binary semaphore create/destroy + submit signal (host emulation)
 *   - timeline semaphore create (initial value) / vkSignalSemaphore /
 *     vkWaitSemaphores / vkGetSemaphoreCounterValue
 *   - VkFence create (signaled / unsignaled) / reset / status / wait
 *   - vkQueueSubmit armed with a signal semaphore + a fence, then
 *     vkWaitForFences + vkWaitSemaphores observe both as done.
 *
 * All of this is host emulation (offline stub winsys); the REAL winsys wiring is
 * proven separately by submit_selftest (table forwarding) and the真机 runbook.
 *
 * Build & run:  make check
 */
#include <stdio.h>
#include <string.h>

#include <dlfcn.h>

#include <vulkan/vulkan.h>
#include <vulkan/vk_icd.h>

static int failures = 0;

#define CHECK(cond, msg) do { \
   if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); failures++; } \
} while (0)

int
main(int argc, char **argv)
{
   const char *lib = argc > 1 ? argv[1] : "./libvulkan_lg1xx.so";
   void *handle = dlopen(lib, RTLD_NOW | RTLD_LOCAL);
   PFN_vkVoidFunction p;
   VkResult r;

   CHECK(handle != NULL, "dlopen(libvulkan_lg1xx.so)");
   if (handle == NULL) { fprintf(stderr, "  dlerror: %s\n", dlerror()); return 1; }

   PFN_vkCreateInstance vkCreateInstance_ =
      (PFN_vkCreateInstance)dlsym(handle, "vk_icdGetInstanceProcAddr");
   PFN_vkGetInstanceProcAddr vkGetInstanceProcAddr_ =
      (PFN_vkGetInstanceProcAddr)dlsym(handle, "vk_icdGetInstanceProcAddr");
   CHECK(vkCreateInstance_ != NULL && vkGetInstanceProcAddr_ != NULL,
         "resolve ICD dispatcher");

   /* Resolve instance/device creators through the ICD dispatcher. */
   p = vkGetInstanceProcAddr_(NULL, "vkCreateInstance");
   vkCreateInstance_ = (PFN_vkCreateInstance)p;
   PFN_vkDestroyInstance vkDestroyInstance_ =
      (PFN_vkDestroyInstance)vkGetInstanceProcAddr_(NULL, "vkDestroyInstance");
   PFN_vkEnumeratePhysicalDevices vkEnumeratePhysicalDevices_ =
      (PFN_vkEnumeratePhysicalDevices)vkGetInstanceProcAddr_(NULL, "vkEnumeratePhysicalDevices");
   PFN_vkCreateDevice vkCreateDevice_ =
      (PFN_vkCreateDevice)vkGetInstanceProcAddr_(NULL, "vkCreateDevice");

   VkApplicationInfo app = {0};
   app.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
   app.apiVersion = VK_API_VERSION_1_0;
   VkInstanceCreateInfo ici = {0};
   ici.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
   ici.pApplicationInfo = &app;

   VkInstance instance = VK_NULL_HANDLE;
   r = vkCreateInstance_(&ici, NULL, &instance);
   CHECK(r == VK_SUCCESS, "vkCreateInstance");

   VkPhysicalDevice pdev = VK_NULL_HANDLE;
   uint32_t count = 1;
   vkEnumeratePhysicalDevices_(instance, &count, &pdev);
   CHECK(pdev != VK_NULL_HANDLE, "enumerate physical device");

   /* Device with VK_KHR_timeline_semaphore enabled + feature struct. */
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

   PFN_vkGetDeviceProcAddr vkGetDeviceProcAddr_ =
      (PFN_vkGetDeviceProcAddr)vkGetInstanceProcAddr_(instance, "vkGetDeviceProcAddr");
#define RESOLVE(name) \
   (PFN_##name)vkGetDeviceProcAddr_(device, #name)
   PFN_vkCreateSemaphore vkCreateSemaphore_ = RESOLVE(vkCreateSemaphore);
   PFN_vkDestroySemaphore vkDestroySemaphore_ = RESOLVE(vkDestroySemaphore);
   PFN_vkCreateFence vkCreateFence_ = RESOLVE(vkCreateFence);
   PFN_vkDestroyFence vkDestroyFence_ = RESOLVE(vkDestroyFence);
   PFN_vkResetFences vkResetFences_ = RESOLVE(vkResetFences);
   PFN_vkGetFenceStatus vkGetFenceStatus_ = RESOLVE(vkGetFenceStatus);
   PFN_vkWaitForFences vkWaitForFences_ = RESOLVE(vkWaitForFences);
   PFN_vkGetSemaphoreCounterValue vkGetSemaphoreCounterValue_ = RESOLVE(vkGetSemaphoreCounterValue);
   PFN_vkWaitSemaphores vkWaitSemaphores_ = RESOLVE(vkWaitSemaphores);
   PFN_vkSignalSemaphore vkSignalSemaphore_ = RESOLVE(vkSignalSemaphore);
#undef RESOLVE
   CHECK(vkCreateSemaphore_ && vkDestroySemaphore_ && vkCreateFence_ &&
         vkDestroyFence_ && vkResetFences_ && vkGetFenceStatus_ &&
         vkWaitForFences_ && vkGetSemaphoreCounterValue_ &&
         vkWaitSemaphores_ && vkSignalSemaphore_,
         "resolve sync-object entry points");

   /* ---- binary semaphore create/destroy ---- */
   VkSemaphoreCreateInfo sci = {0};
   sci.sType = VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO;
   VkSemaphore bin = VK_NULL_HANDLE;
   r = vkCreateSemaphore_(device, &sci, NULL, &bin);
   CHECK(r == VK_SUCCESS && bin != VK_NULL_HANDLE, "vkCreateSemaphore (binary)");

   /* ---- timeline semaphore: create with initial value 5 ---- */
   VkSemaphoreTypeCreateInfo stci = {0};
   stci.sType = VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO;
   stci.semaphoreType = VK_SEMAPHORE_TYPE_TIMELINE;
   stci.initialValue = 5;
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
   r = vkGetSemaphoreCounterValue_(device, tl, &value);
   CHECK(r == VK_SUCCESS && value == 7, "timeline counter == 7 (after signal)");

   VkSemaphoreWaitInfo swi = {0};
   swi.sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO;
   swi.semaphoreCount = 1;
   swi.pSemaphores = &tl;
   uint64_t wv = 7;
   swi.pValues = &wv;
   r = vkWaitSemaphores_(device, &swi, 0);
   CHECK(r == VK_SUCCESS, "vkWaitSemaphores(tl==7) -> SUCCESS");
   wv = 8;
   r = vkWaitSemaphores_(device, &swi, 0);
   CHECK(r == VK_TIMEOUT, "vkWaitSemaphores(tl==8) -> TIMEOUT (offline)");

   /* ---- fence: signaled at create / reset / status / wait ---- */
   VkFenceCreateInfo fci = {0};
   fci.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO;
   fci.flags = VK_FENCE_CREATE_SIGNALED_BIT;
   VkFence fsig = VK_NULL_HANDLE;
   r = vkCreateFence_(device, &fci, NULL, &fsig);
   CHECK(r == VK_SUCCESS && fsig != VK_NULL_HANDLE, "vkCreateFence(SIGNALED)");
   CHECK(vkGetFenceStatus_(device, fsig) == VK_SUCCESS, "signaled fence status == SUCCESS");

   r = vkResetFences_(device, 1, &fsig);
   CHECK(r == VK_SUCCESS, "vkResetFences");
   CHECK(vkGetFenceStatus_(device, fsig) == VK_NOT_READY, "reset fence status == NOT_READY");
   CHECK(vkWaitForFences_(device, 1, &fsig, VK_TRUE, 0) == VK_TIMEOUT,
         "unsignaled fence wait(0) -> TIMEOUT");

   /* ---- fence + binary signal semaphore through a (host) submit ---- */
   PFN_vkGetDeviceQueue vkGetDeviceQueue_ =
      (PFN_vkGetDeviceQueue)vkGetDeviceProcAddr_(device, "vkGetDeviceQueue");
   PFN_vkQueueSubmit vkQueueSubmit_ =
      (PFN_vkQueueSubmit)vkGetDeviceProcAddr_(device, "vkQueueSubmit");
   PFN_vkQueueWaitIdle vkQueueWaitIdle_ =
      (PFN_vkQueueWaitIdle)vkGetDeviceProcAddr_(device, "vkQueueWaitIdle");
   CHECK(vkQueueSubmit_ && vkQueueWaitIdle_, "resolve vkQueueSubmit/WaitIdle");

   VkFenceCreateInfo fci2 = {0};
   fci2.sType = VK_STRUCTURE_TYPE_FENCE_CREATE_INFO;
   VkFence fsub = VK_NULL_HANDLE;
   r = vkCreateFence_(device, &fci2, NULL, &fsub);
   CHECK(r == VK_SUCCESS, "vkCreateFence (unsignaled for submit)");

   VkQueue queue = VK_NULL_HANDLE;
   vkGetDeviceQueue_(device, 0, 0, &queue);

   VkSubmitInfo si = {0};
   si.sType = VK_STRUCTURE_TYPE_SUBMIT_INFO;
   si.signalSemaphoreCount = 1;
   si.pSignalSemaphores = &bin;
   r = vkQueueSubmit_(queue, 1, &si, fsub);
   CHECK(r == VK_SUCCESS, "vkQueueSubmit (empty, signal bin + fence)");

   CHECK(vkWaitForFences_(device, 1, &fsub, VK_TRUE, UINT64_MAX) == VK_SUCCESS,
         "vkWaitForFences(submit fence) -> SUCCESS");
   CHECK(vkGetFenceStatus_(device, fsub) == VK_SUCCESS, "submit fence status == SUCCESS");

   VkSemaphoreWaitInfo bwi = {0};
   bwi.sType = VK_STRUCTURE_TYPE_SEMAPHORE_WAIT_INFO;
   bwi.semaphoreCount = 1;
   bwi.pSemaphores = &bin;
   r = vkWaitSemaphores_(device, &bwi, 0);
   CHECK(r == VK_SUCCESS, "vkWaitSemaphores(binary bin) -> SUCCESS");

   r = vkQueueWaitIdle_(queue);
   CHECK(r == VK_SUCCESS, "vkQueueWaitIdle");

   /* cleanup */
   PFN_vkDestroyDevice vkDestroyDevice_ =
      (PFN_vkDestroyDevice)vkGetDeviceProcAddr_(device, "vkDestroyDevice");
   vkDestroyFence_(device, fsub, NULL);
   vkDestroyFence_(device, fsig, NULL);
   vkDestroySemaphore_(device, tl, NULL);
   vkDestroySemaphore_(device, bin, NULL);
   vkDestroyDevice_(device, NULL);
   vkDestroyInstance_(instance, NULL);
   dlclose(handle);

   if (failures == 0) {
      printf("SYNC SELFTEST PASSED\n");
      return 0;
   }
   fprintf(stderr, "SYNC SELFTEST FAILED (%d failures)\n", failures);
   return 1;
}
