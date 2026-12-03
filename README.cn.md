# lg110-open-gpu — 龙芯 7A2000 (LG110) 开源 GPU 驱动栈

## 缘起

> 一切的起源是那天下午 B 站看到的一条评论，他说：「AI 做驱动不简单吗？一秒钟就可以演化几十年。」
> 我信了，然后我碎了。
>
> 只是为了桌宠「汤圆」的窗口合成更流畅，顺便弄弄，结果却搞成了这样。AI就和赌博一样——逆向有毒，量力而行。
>
> 很心疼。希望有能力的人能够继续研究。

### 账单（AI 协作真实成本，截至 2026-09）

| 项 | 值 |
|---|---|
| DeepSeek 累计消费金额 | ¥5,862.56 CNY |
| API 请求次数 | 546,440 |
| Tokens | 59,410,560,000（约 594 亿） |
| 其他 API | 约 1 亿 tokens |

---

> 用「开源内核 `gsgpu` + 开源用户态 Mesa `lg1xx` + 自研 `lg1xx_aco` 指令编译器」驱动龙芯 7A2000 的 LG110 GPU，替代厂商闭源 LoongGPU 驱动。
> 整个栈**唯一保留的闭源件 = CP 固件 `lg100_cp.bin`（41.6KB）**——其许可明文允许未修改再分发（见[固件与许可](#固件与许可)）。

本仓库是一份**研究/工程中间态**导出：GPU 真提交已跑通、glmark2 已在硬件上运行（EGL surfaceless 通道，多数场景 100–206 fps），但画面仍有已知缺陷（Y 镜像、部分区域未绘制、IBO 未实现等，详见 [KNOWN-ISSUES.md](KNOWN-ISSUES.md)）——**这不是开箱即用的驱动，每一处缺陷都已机器定位并留档。**

项目的第一纪律是**可复算**：任何结论都必须给出「命令 + sha256」，说不清的地方明确标 `UNVERIFIED`（见[方法论](#方法论可复算纪律)）。

## 项目状态（2026-09-15 导出时点，诚实版）

| ✅ 能 | ❌ 不能 / 已知缺陷 |
|---|---|
| 开源 `gsgpu` 内核模块加载、CP 固件上传 | 默认 framebuffer 存在 **Y 镜像**（画面上下颠倒） |
| 双 CTX winsys、**真提交**（submit seq 递增、fence 写回） | 默认 FB 每帧仅**部分行被绘制**（视口黑带） |
| **FBO 路径渲染完全正确**（S4c 对照组 GREEN） | **IBO（索引绘制）取指未实现**（回退为顶点序列发射） |
| glmark2 800×600 硬件运行，100–206 fps（同机 softpipe 19–36，约 **5–6×**） | 真实混合负载触发 **GPU fault 146 风暴**（内核指名本进程） |
| X11 桥显示 + **自证无损**（XVERIFY 147 帧 × 47 万像素全零差异） | 纹理采样 / line 场景渲染不正确 |

## 架构

```
 应用 (glmark2 / GLES 客户端)
   │  EGL (surfaceless / device 平台)
   ▼
 Mesa lg1xx (Gallium 驱动, src/userspace/mesa-lg1xx)     ← 开源, MIT
   + lg1xx_aco 指令编译器 (自研后端)                        ← 开源
   ▼
 libdrm-gsgpu (bridge/libdrm-gsgpu)                       ← 开源
   ▼
 内核 gsgpu (src/kernel, GPL-2.0)                          ← 开源
   ▼
 LG110 GPU (7A2000)
   ▲
 CP 固件 lg100_cp.bin (firmware/)                          ← 龙芯二进制, 许可允许原样再分发
```

配套：DDX `xf86-video-loongson`（`bridge/ddx`，公共 MIT）、libdrm-gsgpu glue（`bridge/libdrm-gsgpu`）、以及把任意 X11-EGL 应用架上硬件的 `demos/GLSHIM.c`。

## 仓库结构

| 目录 | 内容 |
|---|---|
| `src/kernel/tree-stride2/` | 开源 gsgpu 内核驱动源（**在役可归属源**）+ `patches-upstream-adapt/` |
| `src/userspace/mesa-lg1xx/` | Mesa lg1xx GL 驱动 + winsys + `lg1xx_aco` 指令编译器源码 |
| `src/userspace/mesa-integration-patch/` | 全量集成补丁（Mesa 树脏态 diff，重建 Mesa 集成所需） |
| `truth/isa/` | **ISA 真值表**（InstBits 3669 条可复算） |
| `truth/oracle/` | golden 靶（闭源栈对拍基准、ISA 日志、r5/p4 记录器源） |
| `truth/rules/` + `truth/knowledge/` | 可复算门脚本 + 知识文档（topics/findings） |
| `bridge/ddx/` | DDX `xf86-video-loongson`（公共 MIT）+ playbook |
| `bridge/libdrm-gsgpu/` | libdrm + gsgpu API（glue 层，含补丁 `0001-add-gsgpu-API-for-libdrm-2.4.99.patch`） |
| `build/recipes/` | 构建配方与命令存档（纯脚本/文档） |
| `firmware/` | `lg100_cp.bin`（在役版）+ 许可文本 |
| `demos/` | 真机验证工具：`GLSHIM.c` · `CORNER.c` · `SHOW.c` + 证据图像与文档 |
| `vendor/kernel-gpl/` | 厂商 GPL 内核源（公开可再分发，署名使用） |
| `docs/` | 内部全树的 README/RULES/BOARD/verify.sh 归档 |
| `KNOWN-ISSUES.md` | 六项已知缺陷的机器定位与证据 |

## 快速入口：demos/

- **`GLSHIM.c`** — 通用钥匙：把**任何**只链 X11 的 EGL 应用（如发行版自带的 glmark2）原地架上 LG110 硬件渲染，并把结果回填到 X 窗口肉眼可见；内置 `XVERIFY` 同帧字节校验。用法见 `demos/README.md`。
- **`CORNER.c`** — Y 镜像来源判别器：默认 FB vs FBO 双臂角点探针。
- **`images/`** — `S4-defaultFB-y-mirror.png` vs `S4c-FBO-correct.png`（同一 harness 两条路径对照）、`sent-to-X-*.png`（硬件实际产出）、`window-capture-live.png`。

## 固件与许可

**`firmware/lg100_cp.bin`**
- sha256 `026f8de8bf47e8d539b0e2b30b01186961c6d4cc24a49e264f240f61a003031a`（发行版 `firmware-loongson-graphics 1.0.2-lnd25.1` 在役版，41,600 字节，**未做任何修改**）
- 安装路径：`/lib/firmware/loongson/lg100_cp.bin`

**再分发依据**（`firmware/LOONGGPU-firmware-EULA.txt` §2.1.2 Linux Exception，逐字）：

> "SOFTWARE designed exclusively for use on the Linux operating systems or other operating systems
> derived from the source code to these operating systems, **may be copied and redistributed**,
> provided that the binary files thereof are **not modified** in any way."

**全仓许可地图**：

| 件 | 许可 |
|---|---|
| Mesa lg1xx / lg1xx_aco（src/userspace） | MIT |
| 内核 gsgpu（src/kernel, vendor/kernel-gpl） | GPL-2.0 |
| DDX xf86-video-loongson（bridge/ddx） | 公共 MIT |
| lg100_cp.bin（firmware/） | Loongson EULA（Linux Exception 允许未修改再分发） |

> 本导出**不含**任何厂商闭源用户态驱动（.so）与其余专有件；导出前自检门（闭源边界 H1/H2）对 src/bridge 下 5114 个大文件扫描，专有 sha 命中 **0**。

## 已知问题（摘要）

| # | 现象 | 归因层 | 状态 |
|---|---|---|---|
| KI-1 | 画面上下颠倒（马/模型倒立） | 默认 FB 渲染写入层 Y 反转 | 已机器定位（三独立判据） |
| KI-2 | 视口仅中间段有内容，其余黑带 | 视口/裁剪/坐标变换层 | `UNVERIFIED`（两候选） |
| KI-3 | 索引绘制不工作 | IBO 取指未实现，回退顶点序列 | 驱动自身日志指认 |
| KI-4 | 重负载下 GPU fault 146 风暴 | GPU 页表缺有效 PTE 的取指 | 内核指名进程，可复现 |
| KI-5 | 板条箱纹理填充不正确 | 纹理采样/行序层 | 肉眼确认，未细分 |
| KI-6 | line 场景不正确 | 光栅化/坐标族 | 未细分 |

**X11/Xorg 无责已被同帧字节校验证明**（147/147 帧 diffs=0）——详见 KNOWN-ISSUES.md §X。

## 方法论：可复算纪律

1. **每个结论 = 命令 + sha256**：无法复算的断言不进结论。
2. **UNVERIFIED 标注制**：说不清就写 UNVERIFIED，不冒充定案。
3. **对照实验优先**：FBO vs 默认 FB（同 harness 双臂）、lg1xx vs softpipe（同机同尺寸）、发出字节 vs 窗口显示（XVERIFY）。
4. 内部全树的纪律原文见 `docs/RULES.md`。

## 构建

`build/recipes/` 含编译配方与命令存档。完整构建需要 LoongArch sysroot 与交叉工具链（内部 16GB `build/env` 未随本导出）；从 `src/` 可完整重建驱动（含 `lg1xx_aco` 编译器单元 16 个）。

## 导出范围声明

本导出只保留**不可自造的核心资产**：我方源码（内核 gsgpu 在役树 / Mesa lg1xx 驱动 / lg1xx_aco / DDX / libdrm-gsgpu glue / Mesa 集成补丁）、**ISA 真值表与 oracle golden 靶**、关键文档（KNOWN-ISSUES / demos 手册 / 知识文档）、CP 固件与验证工具（demos）。

按「别人能自己方便做的、过程数据」原则删减（未随本导出）：`build/` 主体（16G 环境/工具链）、`evidence/`（25G 任务证据库）、`archive/`（7.3G）、`retool/`、`vendor/proprietary/`（闭源 .so 集合）；**过程与迭代类**：215 个实验补丁与多内核分支树、kwin 上游源树与合成分析证据、反编译语料（74M）与解码审计 TSV（93M）、桌宠/桌面运维过程件、上游参考包（libdrm/DDX 原包可自取）；**以及全部 1033 件编译产物**（.o/.ko/.so/ELF 可执行件、.deb、Ghidra 库）——本仓库不含任何可执行二进制。

## 环境

- 硬件：Loongson 3A5000 + 7A2000 桥片（LG110 GPU）
- 内核：6.6.52-loong64
- 用户态：Mesa 26.3.0-devel（git-86158b8c74），glibc 2.36
- 显示：测试台 X 为 llvmpipe（softpipe）桌面 —— **这正是 `GLSHIM` 存在的原因**（软桌面上无法 DRI3 直达硬件，需 surfaceless 通道绕行，见 demos/README.md）

## 致谢

Loongson（硬件与 CP 固件）、Mesa/Gallium 社区、glmark2、llvmpipe（软件对照栈）。
