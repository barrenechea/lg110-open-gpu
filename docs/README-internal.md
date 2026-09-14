# LG110 / 7A2000 —— 全开源驱动（LG110-dev）

> 目标：在 **6.6.52** 上，用「开源内核 `gsgpu` + 开源用户态 Mesa `lg1xx` + 自研 `lg1xx_aco` 编译器」
> 把画面正确画出来，且每一步可复算。**唯一保留的闭源件 = CP 固件 `lg100_cp.bin`。**
> 工作都交给子代理，不轮询字代理，不执行需要等待的bash命令，保持随时能和用户对话。
---

## 三条命令

```bash
bash verify.sh                    # 自检：结构 + 可复算门 + 闭源边界
cat BOARD.md                      # 板外的事不做（唯一任务板，≤10 条）
cat RULES.md                      # 9 条纪律
```

---

## 边界（能用什么 / 不能用什么）

| | 内容 |
|---|---|
| ✅ **交付** | `libGL.so.1.2.0`（GL+GLX 同文件）+ `libgallium-26.3.0-devel.so`（驱动主体，含编译器） |
| ✅ **可用** | `src/`（我们的源码）· `truth/`（判据真值）· `build/`（构建环境）· `bridge/`（桥与呈现） |
| ✅ **可读可移植** | `vendor/kernel-gpl/`（厂商内核源码，**GPL 公开**，署名即可用） |
| ⛔ **只作靶** | `vendor/proprietary/`（8 个 `.so` + 固件）—— **不进交付物、不作源码级证据** |
| ⛔ **只保留源码、不构建** | Vulkan `lg1xxv`（`src/userspace/mesa-lg1xx/src/vulkan/lg1xxv/`，43 件）—— 源码在位（门 `C3` 断言 `vulkan-drivers=[]`），但**不进构建、不进交付面** |
| ❌ **已作废** | GLVND 供应商壳（`archive/recyclable/glvnd-vendor-*`） |

**法务**：自研 Mesa = MIT · `gsgpu` = GPL-2.0 · DDX `vendor-src` = 公共 MIT · 厂商件 = `custom:LOONGGPU`（禁外发）。

---

## 目录

```
truth/      ★判据真值：isa/（InstBits 3669 可复算）· oracle/（golden 靶）· knowledge/ · rules/
src/kernel/           tree-stride2（在役可归属源）· aosc-kernel · kernel-branches · open-gsgpu
src/userspace/        mesa-lg1xx（GL 驱动 39 + winsys 7 + lg1xx_aco 编译器 14）· patches 215
bridge/               libdrm-gsgpu 参考 · ddx（MIT）· compositor · desktop-*
build/                env/（sysroot · upstream-pinned · llvm-tblgen）· recipes/ · trees/ · tools/
vendor/proprietary/   ⛔ 专有条件    vendor/kernel-gpl/   ✅ GPL 内核源
retool/               反编译能力（LoongArch sleigh 修复 + Ghidra 处理器模块）
evidence/             按任务证据 + 节点快照    archive/   归档（判断类 / 旧文档 / 可回收）
manifests/            MANIFEST.sha256（51,495 件冻结参考集）
docs/                 手册（7A2000）· 分析文档（本项目的路线/盘点/讨论）
```

---

## 当前唯一承重问题

> **画面以 16 B/px 写入、却以 4 B/px 扫描。**
> B-02 已归因到 **open 栈回归**：同一 binary/同一命令下，vendor 栈 **32768 个补丁色**，open 栈 **0 像素 + 4 行 `GFX_PAGE_INV_FAULT`**。
> 下一步（BOARD B2）：定位 **DRAW 载荷里哪个 VA 在 GPU 页表缺有效 PTE**（`gsgpu_gem.c` 映射失败对用户态静默）。

**当前节点在役 ≠ 开源**：2026-09-14 实测 3D 侧跑的是厂商闭源 `loonggpu`（srcversion `40305847…`），
因为开机走的是普通 `6.6.52` 条目而非带 `modprobe.blacklist=loonggpu,loongson` 的 `lg110-dc-blacklist` 条目 ——
`lg110-standing.service` 因而具名失败（`STANDING_FAIL:blacklist_not_in_cmdline`）。见 BOARD B5。

---

## 给 LLM 的第一条消息（新窗口直接粘贴）

```
工作区 /home/lionude/lg110-dev。先读 README.md → RULES.md → BOARD.md，再动手。
硬约束：
  1) 只从 truth/ src/ bridge/ build/ vendor/kernel-gpl/ 取信息；
     vendor/proprietary/ 是专有件（EULA），只能当"真值靶/行为解读"，禁止当源码级证据、禁止进交付物。
  2) 任何结论给「命令 + sha256」；说不清就写 UNVERIFIED。
  3) 不做 BOARD.md 之外的事；一次只开一条线（并发度 = 未闭承重项数）。
  4) 冻结参考集（truth/ vendor/ docs/manual/ build/env/ retool/）内禁写、禁跑 git。
  5) 真机操作前先读 RULES 第 6/7 条；节点 <testbed-node> 任一时刻只允许一个席位动作。
目标：把 16 B/px 写 vs 4 B/px 扫 这个唯一承重缺陷收口。
```

---

## 判据速查（这些是能真跑的门）

```bash
bash verify.sh                                   # 全部
python3 truth/rules/verify-core.py               # 可复算门（ISA 重算 3669/3669 等）
python3 truth/rules/check-closed-contain.py      # 闭源边界（专有件不得外溢）
SKIP_MANIFEST=1 bash verify.sh                   # 跳过 51,495 件清单校验（快）
```
