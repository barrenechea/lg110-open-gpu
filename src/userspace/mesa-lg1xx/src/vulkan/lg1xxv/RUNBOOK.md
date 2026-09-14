# lg1xxv 真机 init 验收 + 读回判定 runbook（V1.3）

> 红线：本 runbook 是**真机验收步骤**，离线（`make check`）不执行其中任何一步。
> 真机 init 仍被 `LG1XXV_HW=1` 门控；没有该环境变量时 `vkCreateDevice` 走离线 stub 回退，
> 不 open `/dev/dri`、不发任何 ioctl。

## 0. 前置

- 7A2000 真机，gsgpu 内核模块已加载（`/dev/dri/renderD128` 存在）。
- 已 `make` 产出 `libvulkan_lg1xx.so` + `lg1xxv_icd.loongarch64.json`。
- 有 loader（`vulkaninfo` / 自建客户端均可）。

## 1. 真机 init 验收

```sh
cd refs/mesa-modern/src/vulkan/lg1xxv
make
export LG1XXV_HW=1
VK_DRIVER_FILES=$(pwd)/lg1xxv_icd.loongarch64.json vulkaninfo 2>&1 | tee /tmp/lg1xxv-init.log
```

判据（grep 目标）：

| 现象 | 含义 |
|---|---|
| `deviceName = LG110 (lg1xxv)` + `vendorID=0x0014 deviceID=0x7a25` | ICD 枚举成功 |
| `[lg1xx] DEV_INFO VA: ... high off=...` | `lg1xx_winsys_create` + DEV_INFO 成功 |
| `[lg1xx] VM RESERVE_VMID 成功` | 持久 VMID 预留（best-effort） |
| `[lg1xx] winsys ctxN ring: gfx=0x... dma=0x... (fixed)` | `ctx_create(skip_fixed_va=false)` 成功（固定 ring VA） |
| 无 `CTX(ALLOC) failed` / `GEM_CREATE failed` / `GEM_VA(MAP) failed` | 全链成功 |
| limits：`maxImageDimension2D >= 4096`、`apiVersion` 仍 1.0、扩展含 `VK_KHR_timeline_semaphore` | 数值正确 |

若任一步失败：驱动自动**回退离线 stub**（`vkCreateDevice` 仍返回成功，但后续 clear 走主机模拟），
`vulkaninfo` 仍能列出设备；此时在 dmesg/debugfs 查 VMID 预留失败（`VM(RESERVE_VMID) failed`）。

## 2. 读回判定（`lg1xx_cb_read` px0）

驱动侧已接线：`vkQueueWaitIdle`（真机模式）在 `lg1xx_fence_wait` 成功后，
对最后一块 256x256 BGRA8 清屏面调用 `lg1xx_cb_read(cb_bo, fence, ...)`，
打印 `[cb-read] 全帧 非零=.../65536` 与 `[cb-read] px0=0x...`。

用 smoke 客户端（离线 `tests/smoke_test.c` 的等价真机路径）清一块 256x256 BGRA8
为 `{0.2,0.4,0.6,1.0}` 后 `vkQueueWaitIdle`，grep：

```
[cb-read] 全帧 非零=65536/65536 (t=...ms)
[cb-read] px0=0xff336699 bytes=[153,102,51,255]
```

判据：`px0 == 0xff336699`（B=0x99 G=0x66 R=0x33 A=0xff）即「首个像素读回判定」通过。
这是 GL 侧已字节定谳的同一金样，`lg1xx_cb_read` 内部路径 = fence_wait → dbar(0) →
msync(MS_SYNC|MS_INVALIDATE) → 轮询 65536 dword 全非零。

- 若 `fence_ok=false`：提交未落地（WAIT_CS 失败/超时），查 dmesg。
- 若 `非零 < 65536` 但 `px0` 已对：渲染落地延迟（§75 可达 ~10s），`lg1xx_cb_read` 已按
  `LG1XX_CB_DEADLINE_MS=15000` / `LG1XX_CB_POLL_MS=200` 轮询，真机可调 `LG1XX_CB_DEADLINE_MS`。

## 3. semaphore / fence 真机验收（V1.3 新增）

离线 `tests/sync_selftest.c` 已覆盖对象图；真机侧要点：

- **binary semaphore**：`vkQueueSubmit` 的 wait/signal → `lg1xx_submit_gfx_sync` 的
  SYNCOBJ_IN/OUT（`drm_loonggpu_cs_chunk_sem`，handle-only）。dmesg 无 `CS failed` 即接线成功。
- **timeline semaphore**：`vkSignalSemaphore`/`vkWaitSemaphores`/`vkGetSemaphoreCounterValue`
  走 DRM-core `SYNCOBJ_TIMELINE_SIGNAL/WAIT/QUERY`（host-side，真机可验）。
  **boundary**：`vkQueueSubmit` 里带 timeline wait/signal value 返回 `VK_ERROR_FEATURE_NOT_PRESENT`
  （gallium submit core 只发 binary chunk，内核 0x08/0x09 timeline chunk 未暴露，红线禁改 gallium）。
- **VkFence**：`vkWaitForFences`/`vkGetFenceStatus` 走 `lg1xx_fence_wait`（WAIT_CS），
  `vkGetFenceStatus` 用「已过期绝对 deadline」实现非阻塞轮询。

## 4. 独立客户端 `hw_clear_client`（V1.2/V1.3 提交链路真机验收）

§2/§3 的读回判据原先只在 `smoke_test`（离线等价路径）里；本独立客户端把「真机 init +
单 clear + 读回判定」从 smoke 中拆出，作为真机验收 V1.2（真实 winsys 提交）与 V1.3
（binary semaphore + fence + timeline）提交链路的唯一 grep 目标二进制。

### 4.1 前置

```sh
cd refs/mesa-modern/src/vulkan/lg1xxv
make hw_clear_client          # 产出 build/hw_clear_client（dlopen .so，不链驱动内部符号）
```

### 4.2 环境变量

| 变量 | 值 | 作用 |
|---|---|---|
| `LG1XXV_HW` | `1`（**必须设置**） | 门控 `vkCreateDevice` 打开 `/dev/dri/renderD*` + 真实 winsys 全链；未设置则走离线 stub（不碰 `/dev/dri`） |
| `LG1XX_CB_DEADLINE_MS` | 可选，默认 `15000` | `lg1xx_cb_read` 全帧收敛 deadline；渲染落地延迟 §75 可达 ~10s，超时可上调 |
| `LG1XX_CB_POLL_MS` | 可选，默认 `200` | 全帧扫描轮询粒度 |
| （无需 `VK_DRIVER_FILES`） | — | 客户端直接 `dlopen(./libvulkan_lg1xx.so)`，不经过 loader |

### 4.3 运行

```sh
cd refs/mesa-modern/src/vulkan/lg1xxv
export LG1XXV_HW=1
./build/hw_clear_client ./libvulkan_lg1xx.so 2>&1 | tee /tmp/hw-clear.log
```

### 4.4 判据（grep 目标）

| grep 目标 | 含义 |
|---|---|
| `[hw-clear] mode=REAL-HW (LG1XXV_HW set)` | 真机路径已触发（`LG1XXV_HW=1`） |
| `[hw-clear] device=LG110 (lg1xxv) vendorID=0x0014 deviceID=0x7a25` | ICD 枚举 + 选中 LG110 |
| `[hw-clear] timeline semaphore feature accepted` | `vkCreateDevice` 接受 `VK_KHR_timeline_semaphore` |
| `[hw-clear] timeline 5->7 signal/wait OK` | host-side timeline `SYNCOBJ_TIMELINE_*` 接线 |
| `[hw-clear] submit ok (clear + binary signal semaphore + fence)` | `vkQueueSubmit` → `lg1xx_submit_gfx_sync`（SYNCOBJ_OUT + fence 武装） |
| `[cb-read] 全帧 非零=65536/65536` | `lg1xx_cb_read` 全帧收敛（fence 写回可见） |
| `[cb-read] px0=0xff336699 bytes=[153,102,51,255]` | **首个像素读回判定**（B=0x99 G=0x66 R=0x33 A=0xff） |
| `[hw-clear] px0=0xff336699 (expect 0xff336699)` | 客户端自身 `vkMapMemory` 读回一致（与驱动侧互相印证） |
| `[hw-clear] VERDICT: PASS` | 全链（init + clear + 读回 + semaphore + fence）通过 |

### 4.5 dmesg 对照

- 失败 → 查 `dmesg | grep -iE 'loonggpu|gsgpu'`：
  - `CTX(ALLOC) failed` / `GEM_CREATE failed` / `GEM_VA(MAP) failed` → winsys init 失败，
    驱动会**自动回退离线 stub**（此时 `[hw-clear] mode=` 仍显示 REAL-HW，但提交走主机模拟，
    `[cb-read]` 行不会出现）；按 §1 查 VMID 预留失败。
  - 无 `CS failed` / 无 GPU 复位堆栈 → 提交接线成功。
- `[cb-read] 全帧 非零<65536` 但 `px0` 已对 → 渲染落地延迟，调大 `LG1XX_CB_DEADLINE_MS` 重试。

### 4.6 停止条件（满足即停，不要继续提交）

1. `[hw-clear] VERDICT: PASS` 且 `[cb-read] px0=0xff336699` → **验收通过，停止**。
2. 任一 `FAIL:` 行出现 → 记录 `/tmp/hw-clear.log` + 对应 dmesg，**停止**，不再重试提交。
3. dmesg 出现 GPU 复位（`GPU reset`/`hang`/`fault` 堆栈）→ **立即停止**，禁止继续提交；
   按 §1 的「失败回退 stub」路径确认，不要反复 `LG1XXV_HW=1` 触发复位。
4. `[cb-read]` 超时（`非零<65536`）且 deadline 已上调一次仍不收敛 → **停止**，判为
   「提交落地延迟超限」，记录 deadline 值与 px0，移交排查。
