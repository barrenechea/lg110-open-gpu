# lg1xxv — LG110 (7A2000) Vulkan ICD（V1.0 + V1.1 + V1.0 结构铺陈增量）

[English](README.md) | 简体中文

这是 Loongson 7A2000 集成 GPU（LG110）开源驱动项目「硬超越」方向的最小 Vulkan
loader 驱动。目标分两步：

1. **V1.0/V1.1（已交付）**：空壳 ICD，`vulkaninfo` 能枚举到 `LG110 (lg1xxv)` 并创建
   `VkInstance` / `VkDevice`。
2. **V1.0 增量（本目录本轮）**：把「graphics clear 到离屏」里程碑的**结构**铺陈出来 ——
   device/queue 族/内存类型/image/command pool 的完整对象图，把「复用 DRAW#1 清屏」
   设计成 `lg1xxv_clear.{h,c}` 接口（winsys 依赖最小 C 接口 + 桩 + V1.2 注释），并写下
   `V1.0-to-V1.2-WIRING-CHECKLIST.cn.md`。**仍然零 GPU、零 `/dev/dri`、零 commit。**

对应设计文档 `驱动/M5-vulkan/Vulkan可行性设计与路线.md` §5.1 的 V1.0 / V1.1 / V1.2 里程碑。

> **红线遵守**：零 GPU、零 `/dev/dri`、零 commit；**不接入 mesa 主 meson.build**；
> 不改 `src/gallium/drivers/lg1xx/**`。本目录是**独立骨架**（自带最小头文件 + 独立
> Makefile / meson.build），`src/vulkan/` 下的 `meson.build` 不会拾取本目录。

---

## 1. 目录结构

```
src/vulkan/lg1xxv/
├── include/vulkan/vulkan.h   # 最小手写 Vulkan 子集（ABI 精确，逐字段抄自 Khronos）
├── include/vulkan/vk_icd.h   # 最小手写 ICD 接口子集（VK_LOADER_DATA / magic）
├── lg1xxv_common.h           # 内部对象结构 + 常量（设备名 / PCI ID / 版本 / 内存模型）
├── lg1xxv_common.c           # 分配辅助（malloc/free，忽略 VkAllocationCallbacks）
├── lg1xxv_winsys.h/.c        # 最小 winsys 依赖接口（V1.0 桩表 + V1.2 逐条注释）
├── lg1xxv_clear.h/.c         # DRAW#1 clear 路径接口（h13/h14 字节 + CB SRD + 桩提交）
├── lg1xxv_entrypoints.c      # vk_icdGetInstanceProcAddr / negotiate / GetPhysicalDeviceProcAddr
├── lg1xxv_instance.c         # vkCreateInstance / vkDestroyInstance / vkEnumeratePhysicalDevices
├── lg1xxv_physical_device.c  # vkGetPhysicalDeviceProperties / Features / QueueFamily / Memory / ...
├── lg1xxv_device.c           # vkCreateDevice / vkDestroyDevice / vkGetDeviceProcAddr / vkGetDeviceQueue
├── lg1xxv_device_memory.c    # vkAllocateMemory / vkFreeMemory / vkMapMemory / vkUnmapMemory
├── lg1xxv_image.c            # vkCreateImage / vkDestroyImage / vkGetImageMemoryRequirements / vkBindImageMemory
├── lg1xxv_queue.c            # vkQueueSubmit / vkQueueWaitIdle / vkDeviceWaitIdle
├── lg1xxv_cmd_buffer.c       # vkCreateCommandPool / vkAllocateCommandBuffers / vkCmdClearColorImage
├── lg1xxv.map                # 版本脚本：只导出 3 个 ICD 符号，其余全部 local
├── lg1xxv_icd.json.in        # ICD manifest 模板（library_path 占位符）
├── lg1xxv_icd.loongarch64.json  # （make 生成，含绝对路径，gitignore）
├── Makefile                  # 独立构建（gcc，无需 meson）
├── meson.build               # 独立 meson 项目（可选，等价构建）
├── V1.0-to-V1.2-WIRING-CHECKLIST.cn.md  # V1.0→V1.2 逐条接线（winsys / DRAW#1 / 内存 / 构建）
├── tests/smoke_test.c        # 离线自测：dlopen + 入口点 + 对象创建 + clear 到离屏读回
├── tests/clear_selftest.c    # 离线字节级自测：CB SRD / h13-h14 / BGRA8 金样
└── README.md
```

## 2. 为什么是「最小手写 vulkan.h 子集」

本机 `/usr/include/vulkan/vulkan.h` 与 `vk_icd.h` **不存在**（已确认）。mesa 树里虽有完整
Khronos 头（`refs/mesa-modern/include/vulkan/`），但本骨架要**独立构建、不依赖 mesa 构建树**，
故自带一份**逐字段抄自 Khronos registry** 的最小子集：只含本任务用到的类型（
`VkInstance/VkPhysicalDevice/VkDevice`、`VkPhysicalDeviceProperties`（含完整
`VkPhysicalDeviceLimits`）、`VkPhysicalDeviceFeatures`、`VkDeviceCreateInfo` 等）与入口点。
所有 struct 布局与真实 loader ABI 一致（LoongArch64 = LP64，dispatchable handle 为指针，
`VK_USE_64_BIT_PTR_DEFINES=1`）。

若日后要接入完整功能，直接把 `-Iinclude` 换成 mesa 的 `include/vulkan/` 即可，本子集与
Khronos 头**类型兼容**。

## 3. 构建

### 方式 A：make（推荐，零额外依赖）

```sh
cd refs/mesa-modern/src/vulkan/lg1xxv
make            # 产出 libvulkan_lg1xx.so + lg1xxv_icd.loongarch64.json（含绝对路径）
make check      # 离线自测：不碰 loader、不碰 /dev/dri，直接 dlopen 验证入口点与对象创建
```

### 方式 B：meson（本机有 meson 1.7.0）

```sh
cd refs/mesa-modern/src/vulkan/lg1xxv
meson setup builddir . && meson compile -C builddir
# 产出 builddir/libvulkan_lg1xx.so + builddir/lg1xxv_icd.loongarch64.json
```

本机已验证两种方式都能编译出 `ELF 64-bit LSB shared object, LoongArch` 的 `.so`，
且动态符号表**只导出** 3 个 ICD 符号：

```
$ nm -D --defined-only libvulkan_lg1xx.so
0000000000000a68 T vk_icdGetInstanceProcAddr
0000000000000c28 T vk_icdGetPhysicalDeviceProcAddr
0000000000000a40 T vk_icdNegotiateLoaderICDInterfaceVersion
```

## 4. 注册到系统 Vulkan loader（复制即验）

Vulkan loader（本机 `/usr/lib/loongarch64-linux-gnu/libvulkan.so.1.4.309`）按顺序扫描：
`/etc/vulkan/icd.d/`、`/usr/share/vulkan/icd.d/`、`~/.local/share/vulkan/icd.d/`，
以及环境变量 `VK_DRIVER_FILES`（旧名 `VK_ICD_FILENAMES`，Linux 上用 `:` 分隔）。

### 推荐（不安装，环境变量直指，适合验证）

```sh
cd refs/mesa-modern/src/vulkan/lg1xxv
make
VK_DRIVER_FILES="$PWD/lg1xxv_icd.loongarch64.json" vulkaninfo 2>&1 | grep -i lg1xx
```

`make` 生成的 json 里 `library_path` 已是**绝对路径**，所以只要 json 路径正确，cwd 无关。
期望输出（能看到设备名即可）：

```
VK_LAYER_... / ...
	deviceName        = LG110 (lg1xxv)
	vendorID          = 0x0014
	deviceID          = 0x7A25
	deviceType        = INTEGRATED_GPU
	apiVersion        = 1.0.0
```

也可用旧变量名（等价）：

```sh
VK_ICD_FILENAMES="$PWD/lg1xxv_icd.loongarch64.json" vulkaninfo 2>&1 | grep -i lg1xx
```

### 系统级注册（真机长期用）

```sh
# 1) 安装 .so 到 loader 搜索路径之一，或依赖 LD_LIBRARY_PATH
sudo cp libvulkan_lg1xx.so /usr/lib/loongarch64-linux-gnu/

# 2) 安装 ICD manifest
sudo cp lg1xxv_icd.loongarch64.json /etc/vulkan/icd.d/

# 3) 验证
vulkaninfo 2>&1 | grep -i lg1xx
```

> 若要把 `.so` 装到系统目录，更稳妥的做法是把 `lg1xxv_icd.json.in` 里的
> `"library_path"` 改成裸名 `"libvulkan_lg1xx.so"`（相对名走 loader 的 dlopen 搜索路径），
> 再 `make` 生成 manifest —— 这样 manifest 不绑死构建目录。

## 5. 验证结果（本机已做，零 GPU）

- `make` / `meson` 均编译出 `.so`（LoongArch ELF），动态符号表只含 3 个 ICD 符号。
- `make check`（离线自测）通过，现在跑 **两个** 自测：
  ```
  $ make check
  build/smoke_test ./libvulkan_lg1xx.so
    negotiated loader ICD interface version: 2
    deviceName = LG110 (lg1xxv)
    vendorID=0x0014 deviceID=0x7a25 deviceType=1 apiVersion=0x00400000 driverVersion=0x00001002
    px0 = 0xff336699 (expect 0xff336699)
  SMOKE TEST PASSED
  build/clear_selftest
    cb_srd(0x30800000) = {0x30800000, 0x00c60000}
    cb_srd(0x1020d0000) = {0x020d0000, 0x00c60001} (base_hi=1)
    h13 VS dwords=30 (done=1 @0xf00008cf), h14 FS dwords=8
    BGRA8 {0.2,0.4,0.6,1.0} = {0x99,0x66,0x33,0xff} (px0=0xff336699)
  CLEAR SELFTEST PASSED
  ```
  - `smoke_test` 验证了 `vkCreateInstance → vkEnumeratePhysicalDevices → vkGetPhysicalDeviceProperties
    → vkCreateDevice → vkGetDeviceQueue → vkAllocateMemory → vkMapMemory → vkCreateImage →
    vkBindImageMemory → vkCreateCommandPool → vkAllocateCommandBuffers → vkBeginCommandBuffer →
    vkCmdClearColorImage → vkEndCommandBuffer → vkQueueSubmit → vkQueueWaitIdle → 读回` 的完整
    对象图，以及 dispatchable handle 的 `VK_LOADER_DATA` magic ABI，**全程不碰 loader / `/dev/dri`**。
    `px0 = 0xff336699` 是**与真机字节级定谳完全一致的金样**（真机 `lg1xx_cb_read px0=0xff336699`，
    clear {0.2,0.4,0.6,1.0} BGRA8）。
  - `clear_selftest` 独立链接 `lg1xxv_clear.c`（不经过 .so 的 3 符号导出面），字节级校验
    DRAW#1 clear 接口：CB SRD 编码器、闭源 h13/h14 shader 字节（h13 `exp pos0` done=1
    `0xf00008cf`）、float→BGRA8 金样。

- 真机 `vulkaninfo` 由主代理/后续子代理在 GPU 机器上跑（本子代理红线禁止碰 GPU / `/dev/dri`）。

## 6. 已实现（stub）vs 待办（V1.2 / V1.3）

### 已实现（V1.0 + V1.1 + V1.0 结构铺陈增量）

| 项 | 状态 |
|---|---|
| ICD 入口 `vk_icdGetInstanceProcAddr` / `vk_icdNegotiateLoaderICDInterfaceVersion` / `vk_icdGetPhysicalDeviceProcAddr` | ✅ 导出，negotiate 报接口版本 2 |
| dispatchable handle 的 `VK_LOADER_DATA` magic ABI | ✅ |
| `vkCreateInstance` / `vkDestroyInstance` / `vkEnumeratePhysicalDevices` | ✅（分配 1 个合成物理设备） |
| `vkGetPhysicalDeviceProperties`（deviceName=`LG110 (lg1xxv)`、vendorID=0x0014、deviceID=0x7A25、deviceType=INTEGRATED_GPU、apiVersion=1.0、driverVersion=0.1.2） | ✅ |
| `vkGetPhysicalDeviceFeatures` / `QueueFamilyProperties`（1 个 general 族 GRAPHICS\|COMPUTE\|TRANSFER）/ `MemoryProperties`（236MiB VRAM + 3GiB GTT，单源 `lg1xxv_memory_properties`）/ `FormatProperties` / `ImageFormatProperties`（BGRA8/RGBA8 LINEAR 颜色附着）/ `Sparse...` | ✅（保守值，对齐 §4.4/§4.6） |
| `vkCreateDevice` / `vkDestroyDevice` / `vkGetDeviceProcAddr` / `vkGetDeviceQueue` | ✅（**1 个真实 general queue**，`VkQueue` 为 dispatchable handle） |
| `vkAllocateMemory` / `vkFreeMemory` / `vkMapMemory` / `vkUnmapMemory` | ✅（**主机对象 + 主机映射**，V1.2 换 `lg1xx_bo_*`） |
| `vkCreateImage` / `vkDestroyImage` / `vkGetImageMemoryRequirements` / `vkBindImageMemory` / `vkGetImageSubresourceLayout` | ✅（LINEAR BGRA8 离屏，布局计算真实） |
| `vkCreateCommandPool` / `vkDestroyCommandPool` / `vkAllocateCommandBuffers` / `vkFreeCommandBuffers` / `vkBeginCommandBuffer` / `vkEndCommandBuffer` | ✅ |
| `vkCmdClearColorImage` / `vkQueueSubmit` / `vkQueueWaitIdle` / `vkDeviceWaitIdle` | ✅（**V1.0 主机模拟 clear**；V1.2 换 `lg1xxv_clear_submit` DRAW#1） |
| **clear 路径接口** `lg1xxv_clear.{h,c}` + `lg1xxv_winsys.{h,c}` | ✅（h13/h14 字节 + CB SRD 编码 + 桩提交，全部标注「V1.2 接 lg1xx winsys」） |
| **V1.0→V1.2 接线清单** | ✅（`V1.0-to-V1.2-WIRING-CHECKLIST.cn.md`，逐条 file:line） |

### 待办（下一里程碑）

> 逐条接线点（winsys/DRAW#1/内存/构建）已收敛到 `V1.0-to-V1.2-WIRING-CHECKLIST.cn.md`；下表是里程碑级摘要。

| 项 | 里程碑 | 说明 |
|---|---|---|
| 打开 gsgpu render 节点（`/dev/dri/renderD128`，`drmGetVersion` 读 DRM 名 `gsgpu` 并匹配 `0x0014:0x7A25`） | V1.2 | 参考 `src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c` 与 `内核ABI参考.md` §1.1；本骨架故意不碰 DRM |
| `vkCreateDevice` 里 `lg1xx_winsys_create(fd)` 建真 winsys | V1.2 | 对应设计文档 §5.1 V1.1 的完整版 |
| 真实队列 / `vkQueueSubmit` → `lg1xx_submit_gfx_sync` | V1.2/V1.3 | 对应 §8.1 `lg1xxv_queue.c` |
| `vkAllocateMemory` → `lg1xx_bo_create(GTT)`、离屏 image（LINEAR BGRA8） | V1.2 | 对应 §5.1 V1.2 |
| `vkCreateGraphicsPipelines` → `lg1xx_aco` 编译 + DRAW#1 clear + 读回 | V1.3 | 对应 §5.1 V1.3，依赖 GL 侧面写闭环（§6 R7） |
| WSI / swapchain / 上屏（DRI3/GBM） | V1.4 | 依赖 GL 主线 M3 呈现链路（§4.3） |
| API 版本升 1.1（`vkGetPhysicalDeviceProperties2` 等 `*2` 入口、loader 接口升 v4/v5） | V1.x | 当前报 1.0 + 接口 v2 |
| compute 派发 / FLAT（`vkCmdDispatch`） | M5-V4 | 依赖 M5-V0 compute 三态裁决（§6 R1） |

## 7. 命名约定

ICD manifest 后缀按 CPU 族：LoongArch → `loongarch64`（类比 mesa 的
`radeon_icd.x86_64.json` / `radeon_icd.aarch64.json`），故文件名为
`lg1xxv_icd.loongarch64.json`；完整 GNU 三元组是 `loongarch64-linux-gnu`。
