# P4 · 真机执行 runbook（主线执行；本会话禁止运行）

> 目标：真机验证 interp.p1/p2 的 0xDC/0xDD 编码。闭源栈自身不发 p1/p2（ISA 补采已证
> fork 缺 ISel Pat），故对拍不可行；改为「我们驱动功能测试」：构造 p1/p2 FS 真机提交，
> 校验插值结果。**错误编码 = 挂死/垃圾值；正确 = 期望值闭环**（白昼推进计划 §3.7 策略）。
>
> 红线：不复位/不重启、单次提交 + 120s 看门狗、IB 引用 VA 先静态校验、跑间 ≥60s、
> 每窗 ≤3 跑、dmesg 前后对照（容忍已知 0x4101 基线）、异常即停。

## 0. 前置产物

| 产物 | 路径 | 说明 |
|---|---|---|
| VS 字节 | `tools/isa/p4/vs_interp_p1p2.bin`（124B/31dw） | 三角形 3 顶点 + R/G/B 颜色 param0 |
| FS 字节 | `tools/isa/p4/fs_interp_p1p2.bin`（44B/11dw） | p1/p2 两段式插值 → MRT0 |
| harness | `tools/isa/p4/p4_harness.c`（gcc 编译产物） | 静态 VA + 双 DRAW + CB 读回 |
| 期望模型 | `tools/isa/p4/expected_model.md` | 重心数学 + 期望 ARGB |
| 编码互证 | `tools/isa/p4/Makefile` → `make test` | C 树内编码器 == Python 逐字 |
| **变体 FS** | `tools/isa/p4/fs_v{0,1,2,3,3b,4}_*.bin/.txt` | 见 §2A；经 `P4_FS_VARIANT=<路径>` 加载 |
| **变体生成/互证** | `tools/isa/p4/p4_variants.py` + `test_p4_variants.c` | `make test-variants` 逐字互证 |

编译（仅编译，不运行）：

```bash
cd tools/isa/p4 && make test        # 编码互证（离线，可跑）
gcc -O2 -Wall -Wextra -I/usr/src/loonggpu-1.0.2/include -o p4_harness p4_harness.c
```

## 1. 复核门（提交前，全绿才可继续）

1. `make test` 输出 `C encoder == Python encoder (byte-for-byte) OK`。
2. `gcc … p4_harness.c` exit 0 零告警。
3. 干跑：`P4_NO_SUBMIT=1 ./p4_harness`，确认：
   - `DRAW#2 initiator: 0x40000400 -> 0x41000400`（1 varying 置位）；
   - `IB#1 SRD va=…` 全部 `OK`（无 `未映射`）；
   - 结尾 `P4_NO_SUBMIT=1：干跑完成…`，**无任何 GPU 提交 ioctl 副作用**。
4. 窗口复核（新纪律）：`ps aux | grep -E 'Xorg|kwin'` + 只读 debugfs
   `loonggpu_ring_gfx`/`loonggpu_fence_info`，确认窗口状态与执行者唯一
   （全局单 GPU 执行者，由主代理调度）。
5. `dmesg | tail` 记录基线（容忍已知 0x4101）。

## 2. P4 主跑（单次提交 + 看门狗）

```bash
cd tools/isa/p4
# 前置：dmesg 基线已在复核门记录
timeout 120 ./p4_harness      # 单次：DMA CS + GFX 双 DRAW CS
```

- 内置 3s fence 轮询 + 200ms 落地等待 + CB 读回 + 首 8 px + 期望色计数。
- **跑后立即** `dmesg | tail -80` 记录，与基线 diff（只关注 loonggpu/gsgpu/drm 行）。

## 2A. FS2 替换机制修复 + 控制组（先跑，验证替换生效）

> **修复背景**：E5 探针（m3e5_crosspriv.c）实证「在已加载的闭源 h16 快照字节上打补丁
> （dword[2]/[4]/[6] 颜色字面量）」生效；而整 BO 替换（make_bo init_data，我方 FS + 0 填充）
> 被真机判为「未生效」（V0 常量灰 = 闭源 h16 常量色仍在跑）。根因 = 闭源 h13~h16 的 .text
> 之后紧跟 5 个 NOP（0xbf9f0000）取指安全垫，整 BO 替换丢掉了该垫（0 填充）。**修复**：
> p4_harness 已改为「.text + 5-NOP 垫」写入（`write_shader_padded`），并新增 E5 同款的
> `P4_PATCH_FS2=0xRRGGBB` 控制组。

先跑控制组确认「FS2 替换机制生效」，再跑变体矩阵：

```bash
cd tools/isa/p4
# 控制组：闭源 h16 快照上打 3 颜色字面量补丁（E5 同款，不依赖 p1/p2）
P4_PATCH_FS2=0x00ff00 timeout 120 ./p4_harness   # 期望三角形 ~32768 px 纯绿 0xFF00FF00
```

- 补丁色出现（`补丁期望色(0xff00ff00)=N>0`）→ **FS2 替换机制已生效**，进入 §2B；
- 补丁色缺失 / 全清屏色 → 替换仍失效，全停上报（修 harness，勿继续跑变体）。

## 2B. 插值变体执行顺序（主线；每变体一跑，跑间 ≥60s，每窗 ≤3 跑）

> 定位「p1/p2 使作业慢 ~6s 且零像素」的根因。全部复用同一 VS（`vs_interp_p1p2.bin`），
> 仅经 `P4_FS_VARIANT=<绝对路径>` 换 FS。每跑前照 §1 复核门；每跑后照 §3 dmesg 门。
> **顺序**：V0 → V1 →（按结果）V2 → V3 → V3b → V4；任一变体闭环即可提前结束。

| 序 | 变体 | 命令 | 期望 CB | 判读 | 通过后 |
|---|---|---|---|---|---|
| 1 | **V0** 常量灰 | `P4_FS_VARIANT=$P/fs_v0_const.bin timeout 120 ./p4_harness` | 三角形 ~32768 px 灰 `0xFF808080`，其余清屏色 | 出现灰三角形 → DRAW#2 管线（我们 VS 位置 + initiator bit24 + 顶点取指）本身能出像素 | → V1 |
| | | | 全零 / 仍全清屏色 | V0 失败 → 根因在**上游**（VS 位置/initiator/顶点取指），非 interp；全停上报 | 停 |
| 2 | **V1** mov | `P4_FS_VARIANT=$P/fs_v1_mov.bin …` | flat 红 `0xFFFF0000`（slot2=p0=顶点0）；绿/蓝=槽位语义不同，仍判通 | 出现 flat 非黑非清屏色 → param0/varying + interp.mov 已知编码在真机可用 | → V2 |
| | | | 全零/垃圾/清屏色 | V1 失败 → 根因在 **VS exp param0 或 varying 交付**（mov 也吃不到 attribute） | 停 |
| 3 | **V2** 字段对调 | `P4_FS_VARIANT=$P/fs_v2_swap.bin …` | 中心 `0xFF404080` + 顶点 R/G/B | 闭环 → p1/p2 源 VGPR 在 **[7:0]**（方案 B 定谳） | 定谳 |
| | | | 垃圾/挂死 | V2 失败 → 字段位置不是唯一问题 | → V3 |
| 4 | **V3** VGPR 对调 | `P4_FS_VARIANT=$P/fs_v3_vgpr.bin …` | 中心 `0xFF404080` + 顶点 R/G/B | 闭环 → I/J 实为 v1/v0 对调 | 定谳 |
| | | | 垃圾/挂死 | V3 失败 | → V3b |
| 5 | **V3b** VGPR 偏移 | `P4_FS_VARIANT=$P/fs_v3b_vgpr_shift.bin …` | 红色梯度，中心 `0xFF404040` | 闭环 → I/J 实为 v2/v3（后移 2） | 定谳 |
| | | | 垃圾/挂死 | V3b 失败 | → V4 |
| 6 | **V4** priming | `P4_FS_VARIANT=$P/fs_v4_priming.bin …` | 红色梯度，中心 `0xFF400000` | 闭环 → p1/p2 需 interp.mov 预热（pull-model） | 定谳 |
| | | | 垃圾/挂死 | V4 失败 → 全空；回退报告（可能 p1/p2 子操作码本身 ≠0/1，需补采） | 停 |

> `$P = tools/isa/p4`。每变体期望值/判读/字节依据详见
> `驱动/M2/子代理报告/P4-插值变体设计子代理报告.md` 与各 `fs_v*.txt`。

## 3. dmesg 门

- 若出现新增 `loonggpu.*fault/hang/recover/ring.*stall` 或 kernel oops → **全停上报**，
  不回退不重试（挂死纪律，§79 §0.11）。
- 仅已知 0x4101 基线差异 → 继续判读。

## 4. 判读（核心）

对照 `expected_model.md` §4 的期望 ARGB（三角形 `(-1,-1)R /(1,-1)G /(0,1)B`）：

| CB 读回现象 | 判读 | 动作 |
|---|---|---|
| 出现 `0xFF404080`（中心）+ ≥1 个顶点纯色（`0xFFFF0000/0xFF00FF00/0xFF0000FF`） | **0xDC/0xDD 编码定谳** | 记录空间排布（到 y-flip 为止）→ 回写报告 §定谳 |
| CB 非零但期望色缺失（垃圾值） | **编码错**（p1/p2 读到错误源/字段） | 回退报告方案 B（§5.1/5.2），改编码重跑 |
| CB 全零 / fence 超时 / dmesg 异常 | **挂死或未落地**（编码错触发） | 全停上报；回退方案 B 或慢路径兜底 |
| 只有顶点色、无中心混合（或混合值偏差 >2 LSB） | 插值单元未正确喂重心（i/j 源 VGPR 错） | 回退方案 B（§5.2：barycentric 输入 VGPR 布局） |

**关键锚点**：中心像素 `0xFF404080`（R=64,G=64,B=128）是三权重均不退化的内插值，只有
p1/p2 编码 + i/j 源都正确才可能得到；顶点纯色只验证了「三角形被光栅化」，中心色才是
「p1/p2 插值正确」的判据。

**y-flip 提示**：viewport `{256,256,128,128}`，NDC→像素 `x*128+128, y*128+128`；y 方向
flip 未离线定谳。判读以**期望色集合 + 相邻关系**为准，不依赖具体行号（见 expected_model.md §4.1）。

## 5. 跑间纪律

- 每窗 ≤3 跑；跑间 ≥60s（`sleep 60`）；
- 每跑前复核门 §1.4/§1.5（窗口 + 执行者唯一 + dmesg 基线）；
- 若第 1 跑即定谳（期望值闭环）→ 可提前结束，不必凑满 3 跑；
- 任一跑出现 §3 的异常 → 全停，不复位不重试。

## 6. 定谳后的回写

1. 判读结论回写 `驱动/M2/子代理报告/P4-interp功能验证子代理报告.md` 的「真机判读」节；
2. 若 0xDC/0xDD 定谳：更新 `逆向/参考/ISA参考.md` §4.11 VINTRP 行（去「推断」标注），
   `lg1xx_encoder.c/.h` 注释去「HIGH-CONFIDENCE INFERENCE」；
3. 若编码错：报告 A/B 方案差异（expected_model.md §5），交主代理定重编码方案。
