# BOARD.md — 任务板

> **只有这一张板。** 板外的事不做。≤10 条。每条：问题 / 判据 / owner / 证据。
> 历史见 `archive/board-history-2026-09-14.md` 与 `archive/board-history-2026-09-15-2.2.md`。
> **生效基线**：本次重写依据 2026-09-15 真机实测（我方 ssh 直接核对 <testbed-node>）+ 证据件
> `SYNC-BUG-ARM/RUN-E2-20260914T120030Z/{20,21,22,23}-*`、`TILE4X4-ADOPT/RESULT-FB-TILING-ROOTCAUSE.md`、
> `DETILE-HOIST/RESULT.md + RESULT-2-EQUIVALENCE.md`、`LAYOUT-ORACLE/RESULT.md`、`PFLIP-HANDSHAKE/RESULT*.md`。

---

## ★ 承重线（按今天的真机真相重排：最高优先 = 「硬件链路渲染不出内容到扫描缓冲」）

### 当前节点形态（2026-09-15 我方 ssh 直核）
- 系统健康：SSH 通、`sddm/graphical`=`active`、`Xorg`/`kwin_x11`/`plasmashell` 都在、`DZ=0`、load≈0。
- 桌面 = **阶段 1（llvmpipe 全软件）**（drop-in `de06b108…` / desktop `534735e0…`，软渲染）。
- 这是唯一被操作者证过「能稳定、基本能用」且机器已证「多色」的形态（§R9/§R12/§R13）。

### T0 ★★ 硬件链路「空扫描缓冲 + 146」—— 当前最高承重项
- **问题** open 栈硬件链路（我们 lg1xx 渲染）**能提交、能渲**，但合成输出**没有落到被扫描的帧缓冲**（黑屏）；
  伴随 `GPU fault 146`（4 KiB 对齐、集中于 `0x104000000–0x105000000`、该区间历史零命中；`vmid/pasid` 零判别力）。
- **真机证据（2026-09-15）**：路 A（M-RA `8ed018f7…` + `LG1XX_EXPORT_TILING=1`）在役后 Xorg/kwin/plasmashell
  确实用我们前缀 Mesa（`xorg_maps_lg1xx=20`、`lsof` 指前缀），但 **布局判决器对扫描缓冲 = `NO PATTERN`（黑屏）**，
  `gpufault 25→41` 全 146、来自 kwin_x11（首帧后自停）⇒ **路 A 判「不成立」**（`23-ROADA-raw.txt`）。
- **判据（机器，不再靠人眼）**：`LAYOUT-ORACLE` 三件（`gsgpu-fbinfo` R-1 + `xfbc` + `analyze-layout`）在任一形态下判定
  「被扫描缓冲是线性还是瓦片」并联动 `array_mode`。**黑屏时判据会退化为 `NO PATTERN` / 纯色**（这本身就是「没落到扫描」的证据）。
- **owner** 主攻（离线：先理清「合成输出为什么没落到被扫描那块 BO」；节点：只读判决器）｜**依赖** 无
- **证据** `SYNC-BUG-ARM/RUN-E2-…/23-ROADA-raw.txt`·`23-b7-layout.json`·`22-ROADA-DECISION.md`；`LAYOUT-ORACLE/RESULT.md`
- ★ **用户提出的攻法（已采纳为路线）**：桌面保持 llvmpipe（软件、已可用）→ 单独用我们 `lg1xx` 渲一块**已知图案**到窗口/缓冲
  → 交给 llvmpipe 桌面显示 → 对屏取帧/对缓冲 dump 判定 →「GPU 到底渲没渲出、146 是否作梗」变成可观测。
  **这同时回答了「146 是不是复现/能不能解决」**：它依赖「GPU 桌面先不黑屏」这个前置。

### T1 复测「硬件纯渲染」真实数据（用户点名，未执行）
- **问题** 仓内旧数「glmark2 825 fps（纯渲染）」是**旧记录、性质是 GPU 纯算上限、不是合成器帧率**；今晚未复测。
- **判据（必须先满足卫生条件，否则是假数字）**：渲染器**必须 = 我们 lg1xx**（`glxinfo -B`，**不是** llvmpipe/swrast）；
  `which-mesa.sh` 指向在役件（或用实质判据：前缀 sha + `xorg_maps_lg1xx>0` + `lsof` 指前缀）；
  裸 ssh 跑 glxgears 报 llvmpipe 是**已知假阴性**（必须会话环境内跑 + 先 `glxinfo -B` 自证 lg1xx）。
- **owner** 节点（一次会话切换后）｜**依赖** T0 前置（要有一个能跑 lg1xx 且不干扰桌面的形态）｜**证据**（暂无，待采）

### T2 146 定位（承重收口，降为「依赖 T0」的下游）
- **问题** `GPU fault 146` 真凶：**(C) 漏 map（0.35）∪ (B) 坏 unmap/UAF（0.25）**；`vmid/pasid` 零判别力；
  需要定位到「DRAW 载荷引用的某个没有 PTE 的 VA」。
- **判据** 开通 `gem_va_pt_error_propagate=1` 让 `gsgpu_gem.c` 把映射失败回传用户态，定位具体 VA；
  但**前提是 GPU 桌面先不黑屏**（黑屏时 146 只靠日志猜、无干净复现窗口）。
- **owner** 主攻 ｜ **依赖** T0（先解决「渲染落到扫描」）｜ **证据** `FAULT-146-FRESH/RESULT.md`·`SESSION-CONSOLIDATION/RESULT.md` §R6

---

## 已定谳 / 已解决（本轮真机收获，供复用）

- **画面对不对 = 从人眼改成机器判**：`LAYOUT-ORACLE` 在阶段 1 阳性对照上命中 `linear_control` 残差 0（rc=0/HIGH），
  与 `tiling_info=0x0 / array_mode=0 / pitch=7680` 自洽 ⇒ **真机上的机器判据成立**（`19-LAYOUT-ORACLE.md`）。
- **去瓦每像素 getenv 风暴已修**：`DETILE-HOIST` 两件（M-IN `ea2652b6…` / M-RA `8ed018f7…`）；
  真机 `xwd -root` **785/783 ms**（修前 rc=124+满核 6 min）⇒ 单次全屏去瓦 ≈5.8 ms。
  等价性**穷举证明**：1,086,432 点不一致 0（`RESULT-2-EQUIVALENCE.md` `f6daaf2b…`）。
- **DC 采纳 tiling 的根因**：`:669` 读的是**被扫描那块 BO 自己的 `bo->tiling_flags`**（`gsgpu_dc_drv.c:660/667-669`），
  唯一写点 = `GSGPU_GEM_METADATA SET`；`fb_tiled` 是 fbdev 局部量、不在提交路径；AddFB2 modifier 是惰性通道。
  零代码修法 = `LG1XX_EXPORT_TILING=1`（导出面声明，`TILE4X4-ADOPT/RESULT-FB-TILING-ROOTCAUSE.md` `d030cc32…`）。
  ⚠ 但即使采纳，路 A 实测仍是**空扫描 + 146** ⇒ 「采纳 tiling」不是当前最高项（已让位于 T0）。
- **回滚链盲跑核验**：三层（内核 E1 / Mesa 前缀 / 阶段 1）全自校验；`stage1-restore.sh` **无 EUID 断言**（务必非 sudo）；
  `dc_arraymode_on_flip=1` 持久化**有明文禁令**（4 条横带事故）→ 不走。
  `ROLLBACK-CHAIN/RESULT.md` `7bc970bd…`。
- **`pflip_status` 刷屏不是死因**：它是「flip 引擎此刻零在飞提交」的**正面判据**（`gsgpu_dc_irq.c:72-80`）；
  30 帧率/空档由 `drm.vblankoffdelay=5000ms` 解释；本桌面走 `XShmPutImage`，**根本无 KMS page flip**。
  「未完成提交 ⇒ `-EBUSY`」机理**已钉掉**（在役 DDX=上游 modesetting，非厂商），降为潜在 `P-PF-1`。
  `PFLIP-HANDSHAKE/RESULT.md` `ee4bb565…` + `RESULT-2-RECONCILE.md` `92081dfb…`。
- **两条工具判据坑（已记纪律）**：`install.sh` 字符串门对「在役血缘件」必然误拒（已用 `(A′)` 精确 sha 白名单补丁）；
  `which-mesa.sh` 硬编码 sha 表不含新件 sha ⇒ M-IN/M-RA 在役时也 rc=1（用实质判据替代）。
  **判据依赖纪律**：要 Xorg/合成器用我们 Mesa，必须同时核 `dropin` 与 `desktop` 两件 sha 是不是在役版。

---

## 板外（明确不做）

- ❌ 重建 ISA 真值 / 重开 Ghidra 工程（已定谳且可复算）
- ⛔ Vulkan `lg1xxv`：源码保留但不开发（`src/userspace/mesa-lg1xx/src/vulkan/lg1xxv/`，43 件；门 `C3` 断言 `vulkan-drivers=[]`）
- ❌ GLVND 供应商壳（已归档，从未部署）
- ❌ 新建事实表 / 台账 / 任务表（只有这一张板）
