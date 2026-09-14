# 06-compositor — KWin/Plasma 加速合成跑在我方 gsgpu 驱动上的取证层

## Xianzhuang（现状：已跑通什么）

- **最高判决已达成（2026-09-13 15:19–15:23 CST，node `lionude@<testbed-node>`，运行核 `6.6.52`，常驻 KO `f1a4c0a7…`）**：`COMPOSITOR_ACTIVE_ON_OURS` —— `org.kde.KWin /Compositor active=true`、`compositingType=gl2`、`compositingPossible=true`、`openGLIsBroken=false`、`compositingNotPossibleReason` 空；KWin 日志 `Egl Initialize succeeded`、`EGL version: 1.5`、`OpenGL compositing has been successfully initialized`；KWin maps 到我方 `libEGL_lg1xx.so.0.0.0`/`libGLX_lg1xx.so.0.0.0`；同会话 `glxinfo -B` = `Accelerated: yes`、`renderer=Loongson LG110 (7A2000 gsgpu)`、`OpenGL 2.1 Mesa 26.3.0-devel`（`CHAIN/06-compositor/glvnd-compositing/RESULT-GLVND-COMPOSITING.md` §2）。
- **上屏是真实的**：`plane[33] plane-0 fb=50 allocated by = Xorg`、`framebuffer[50] 1920x1080 XR24 refcount=2`、`/sys/class/tty/tty0/active=tty5`、`/proc/fb=0 gsgpudrmfb`、`gsgpu-dc` IRQ 计数非零；`xwd -root` 抓屏 `1920x1080 bpp24`、`nonzero=1 090 543/2 073 600=52.6%`、`uniq=64+`、中心 `0xbc8249` ⇒ 真实桌面而非黑屏/花屏（同上 §2）。
- **此前的相反状态已定型为历史**（2026-09-12）：`FULLCHAIN_MAPPED`、`our_driver_in_desktop=NO`、`blockers_on_critical_path=5` —— 活体面板由 `loongson`(lsdc)/card1 扫描出，X `:0` GLX=`DRISWRAST`（软渲），活体 `xdpyinfo` 两次均无 DRI3，`kwin_x11`/`plasmashell` 映射系统 `libgallium-25.0.7-2.lnd.1.so`，我方在役 `libgallium-26.3.0-devel.so` **被任何进程映射数=0**（`CHAIN/06-compositor/live-chain-map/RESULT-FULLCHAIN-DESKTOP.md` §0/§6）。
- **桌面栈离线件已全部 READY**：persist（`checks=366/fails=0/mutation=40`）、harden（`85/0/6`）、prep（`104/0/11`）、x-ready（`130/0`）、route-a prep（`ROUTE_A_PREP_READY`，selftest PASS）、kwin-egl-prep（`45/0/7`）、kwin-compositing（`103/0/16`）、fake-proc-fb（`pass=55/fail=0`，mutation `6/6`）。
- **桌面 3D 正确性仍未绿**：`desktop-smoke` 在役件默认配置 `SMOKE_RESULT=RED`（#10/#13 `fails=3` 含 `S3b`；#4 加 `S4b`/`S4c` 后 `fails=3→4`），且 `R2` 逐像素门在 route-a/x-ready 仍 `INVALID:R2:readback_source_mismatch`。

## Panju（决定性证据：数 + 单位 + sha256；每行给来源）

- 在役 `.so`（2026-09-12T18:56 与 19:12 两窗同值）：`636705d0835f0e1662b6181659c28383eb7436ba47db78467d082dccce083ed6` / `110,233,032 B` = `/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu/libgallium-26.3.0-devel.so`（fullchain DONE L6；route-a DONE L9）。
- 候选/在役 sha+size 序列：`b7f285dc…`/110,210,144（红基线）；`183700d8…`/110,211,208（#4）；`cbc5ed29…`/110,219,536（#7，S4K 窗在役）；`b526ae4c…`/110,224,992（#10）；`f8a29a31…`/110,226,848（#13）——⚠ `cbc5ed29…`(19:06) 与 `636705d0…`(19:12) 对"在役件"互相矛盾，两源均未裁。
- 我方 GLVND 供应商（glvnd 窗落盘）：`libEGL_lg1xx.so.0.0.0` 5,283,776 B sha `4fa3cb2d…`；`libGLX_lg1xx.so.0.0.0` 3,375,328 B sha `2448cafa…`；`50_lg1xx.json` sha `c2d240d5…`；前缀 `libgallium-26.3.0-devel.so` 软链 sha `914e7c68…`（RESULT-GLVND L25–L28，前缀在文内被截断 ⇒ status=UNVERIFIED）。
- 厂商补丁定因（GOV-1211）：`Set-no-composite-for-loonggpu-mode.patch` sha `85e51f63c8ad0600eb0793e51696b1a1b327c8c4cd7ecf4626c7cfca941410f1` —— 整体替换 `Options::loadConfig()` 的 Compositing 块，只要 `/proc/fb` 首行整行 ∈ {`0 loongdcdrmfb`,`0 gsgpudrmfb`,`0 loongsondrmfb`,`0 EFI VGA`} 即无条件 `setUseCompositing(false)`+`NoCompositing`，并删去 `KWIN_COMPOSE` 与 `readEntry("Enabled")`；节点 `/proc/fb` 首行=`0 gsgpudrmfb` ⇒ 必然 `(false,0)`（`CHAIN/06-compositor/kwin-analysis/DONE-KWIN-COMPOSITING.txt` SEQUEL-2）。deb 源 sha：lnd.6 `44a97137…`、lnd.7 `0299a0e1…`；节点 `libkwin.so.6.3.6`(lnd.7) sha `f50d9011…`。
- 改名主路 `lg110drmfb`：`gsgpu_fb.c:213` 的 `strcpy(fix.id,"gsgpudrmfb")` 是死代码，被上游 6.6.52 `drm_fb_helper_fill_info()` 末尾 `snprintf(fix.id,"%sdrmfb",dev->driver->name)` 覆盖；一行 `snprintf(...,"lg110drmfb")` 落点应在 `:224` 之后（实测 `/tmp` 副本 `:243`）。两补丁 sha `8c09e8bf878850fdcae55b60669527c4c080d38b76be2fb39b3808740254e51d`、`815c2971cc7baf69eebee24c9851a5cf71cee5b1d25e129083c1c30b19b50d0e`；5 棵候选树 `gsgpu_fb.c` 逐字节同 sha `b7867b730dd4a4b7…`（DONE-KWIN-FBNAME；RENAME-READY DONE）。
- `desktop-smoke`（在役件默认 env；主跑==`NO_SUBMIT=0`；alpha 判别器 255=有写/0=未提交）：`#4` 的 `S4`/`S4b`/`S4c` 全 RED 且 `covered=(0,0,0,255)` vs 期望 `(200,100,50,255)` / `(64,128,191,255)`，`SCISSOR_BOX=(128,0,128,256)` 回读正确 `seterr=0x0`，`glGetError=0x0`（静默失败）；判别臂 `S4d`/`S4e`/`S4f`/`S4g.g1`/`S4g.g2`/`S4i` 全 GREEN，状态二分 `S4h1..h5` 全 RED；`S4j1`(同上下文新对象) RED、`S4j2`(纹理存储重分配) RED ⇒ 变量在**上下文级**，非绑定/对象/纹理存储（S4C/S4D-G/S4H-S4I/S4H3B-J）。
- `S3b`（混合）：#4 RED `(17,34,51,255)`（DIAG：混合未生效）；#10/#13 GREEN `(9,17,26,191)` 命中期望（α=`LG1XX_TEX_VA_SMALL` 生效）—— `fails` 由 `4→3`（REGN-10 §2；POSTINSTALL-13 §1）。
- `S5`：`MAX_DRAW_BUFFERS=1`、`MAX_COLOR_ATTACHMENTS=1`，但扩展串 `GL_EXT_draw_buffers=1`/`GL_NV_draw_buffers=1` ⇒ 能力自相矛盾，`glDrawBuffers(2)` ⇒ `0x502`。根因 = 上游 Mesa `extensions_table.h:247/422` 的 `dummy_true` over-report，与我方 `lg1xx_screen.c`（`caps->max_render_targets=1`）无关。
- route-a 节点只读实测（libdrm `drmModeGetResources`）：`card0 fbs=0 crtcs=0 connectors=0 encoders=0`；`card1 crtcs=2 connectors=2 encoders=2 max=8192x8192`；`modesetting_drv.so` sha `da0d1a87…`/135,672 B 仅含 class `0x00030000`（`0x00040000` count=0，`10-modeset.conf` ABSENT）；`xserver-xorg-core 2:21.1.16-1.3.lnd.1+deb13u1`（RESULT-ROUTE-A-PREP §2/§3）。
- `S4k`（IB 编码级对齐，方向 C）判 `VOID`：三处内容自证证明两份 `.ib` 均非 DRAW#1 清屏 IB（`slot0` 应为 `0x41010f00`，实得 `0x41010600`/`0x40000600`；`slot20` 应为 `0x00c01001`，实得 `0x20801000`）；自我更正后根因改为 `LG1XX_SCISSOR_CLEAR` 未设 ⇒ 子矩形 clear 走 Mesa `clear_with_quad`（`MESA_PRIM_TRIANGLE_FAN`，4 顶点）而非 `pipe->clear`（RESULT-S4K §0/§10；S4K-DONE `result=VOID`）。
- 合成残留实测：`eglCreateImageKHR(EGL_NATIVE_PIXMAP_KHR, X11 pixmap)` 失败 **15 次**（`failed to create egl image`）⇒ 走回退路有 CPU 拷贝；`eglPostSubBufferNV not supported` ⇒ 被迫 buffer preservation、破坏 vsync/性能（RESULT-GLVND §3 R1/R2）。

## Zichan（重建工作区必须保留的权威路径）

- 前缀（我方 Mesa/GLVND 唯一根）：`/home/lionude/.local/opt/lg1xx/`（`lib/loongarch64-linux-gnu/{,dri,gbm}`、`glvnd/egl_vendor.d/50_lg1xx.json`）。
- 会话 env 生效层：`~/.config/plasma-workspace/env/10-lg1xx-desktop.sh`（startplasma-x11 source；`LD_LIBRARY_PATH=$PFX/glvnd`、`__EGL_VENDOR_LIBRARY_DIRS`、`__GLX_VENDOR_LIBRARY_NAME=lg1xx`、`MESA_LOADER_DRIVER_OVERRIDE=gsgpu`、`KWIN_OPENGL_INTERFACE=egl`、`QT_XCB_GL_INTEGRATION=xcb_egl`）。
- 逐字证据目录（勿删）：`CHAIN/06-compositor/glvnd-compositing/{RESULT-GLVND-COMPOSITING.md,evidence/root-gl2-active.xwd}`、`CHAIN/06-compositor/live-chain-map/evidence/10..70`、`{RESULT-*,run*.txt,raw/}`、``、`r16{f,g,i}`、`RESULT.md`、`CHAIN/06-compositor/kwin-vendor-src/src-debian/debian/patches/Set-no-composite-for-loonggpu-mode.patch`。
- 节点侧（**无 repo 副本**）：`/home/lionude/dprep/desktop-persist/`、`/home/lionude/dprep/desktop-harden/`、`/home/lionude/dcg/read-dc-regs.sh`（sha `ccc7aab8…`）、节点留底 `/home/lionude/demo-win/smoke-out/` 与 `…/demo-win/regn-out/`。
- 离线交付件：`desktop-{prep,persist,harden,x-ready,route-a}/`、`kwin-{compositing,egl-prep,fbname}/`、`CHAIN/06-compositor/kwin-analysis/fake-proc-fb/`。
- 关键代码锚：`#7` 树 `lg1xx_screen.c:127-140/526-527`、`lg1xx_state.h:283/303/304`、`lg1xx_context.c:3506/3929-3930/4825`；`CHAIN/09-gold/mesa-modern/src/mesa/main/extensions_table.h:247/422`、`state_tracker/st_extensions.c:154-156`、`st_cb_clear.c:309/344-355/441/529`。

## Weijue（未决 / 阻塞 / 下一步）

1. **GL / 像素正确性未收口**：`S4` 线"子矩形清屏被吞"无正向机制；唯一能分开"Mesa 状态追踪器 vs 我方 IB 编码"的是 S4K 方向 (C)（先修仪器再同窗抓 quad/clear 两形状）；`LG1XX_SCISSOR_CLEAR=1` 对照臂未跑（RESULT-S4K §10.5/§10.6）。
2. **MRT 缺 cap**：需抬 `max_render_targets`（`max-rt-cap.patch` 仍默认关门、未进件）；上游 over-report guard 两个落点均在 Mesa 侧（`st_extensions.c` 首选）。
3. **合成性能残留**：R1 `eglCreateImageKHR(NATIVE_PIXMAP)` 声明了 `EGL_KHR_image_pixmap` 但实现失败；R2 缺 `EGL_NV_post_sub_buffer`。
4. **X 面仍未开源**：生效 DDX 仍是厂商 `loongson_drv.so` + `glamor disabled`/`EXA=fake`/ShadowFB；Route A（modesetting+glamor+我方 provider）已预登记未开窗，且 `dc=0` 下 card0 0 CRTC ⇒ 只能改 card1 屏；`dc=1` 路线 B 被用户令**暂停**且 6.6.52 上从未成功。
5. **厂商补丁链**：`lnd.1/3/4/5/7` 按 `/proc/fb` 硬关合成 —— 改 kwinrc/`KWIN_COMPOSE`/`--replace`/`restart sddm` 都不可能打开；出口仅 ①换未打补丁的 KWin ②厂商撤补丁 ③改 `/proc/fb` 首行（内核改名或假 `/proc/fb`）。改名的节点实测（U1 第三方按旧名判、U3 改名后合成能否真跑）**未做**。
6. **R2 逐像素门**：`INVALID:R2:readback_source_mismatch`（SetCrtc 后 CRTC 仍报 fbcon `fb=47` 而非我方 `fb=50`），且 ladder 的 `R<n>-dmesg` 仪器缺件会让任何级伪报 `FAIL:R<n>:new_fault`；开窗前必修（x-ready DONE；DESKTOP-WINDOW-RUNBOOK §1）。
7. **glamor front-BO 行距不等价**：DC 侧 ARRAY_MODE=2 用 fb pitch，`handle->stride`=7680 未 pad vs 写侧 `P=16*2048=32768` ⇒ 每带错位 2048 B（红斜纹）；须先 `LG1XX_STRIDE_TRUTH` 观测 7680 vs 8192（fullchain §4 步骤 4；`decl-timing/RESULT.md` §4.4）。
8. **GOV-1169 节点未回线**：普通 reboot 后 ARP FAILED ≈9min+，与上次成功冷启唯一差异是新增 `desktop-persist-scanbase.service`；两回退候选 A `094ada8a…`/B `cacaebc4…`（功能面回 rev5 `e7e64ea5…`），机制假设 H1–H7（H4 最可能内核级不回线），⛔ 未得 L0 令不得安装（INCIDENT-FALLBACK.md）。
9. **KWin Vulkan 不可行**：6.3.6 无 Vulkan 合成后端、节点无 `libvulkan` loader 证据 ⇒ A 路（一个配置键）优先（kwin-compositing DONE §C）。

## Weishenme（设计取舍与失败史，简）

- **为什么改走 GLVND 供应商**：原路（会话 env 用 `LD_LIBRARY_PATH` 把**经典** `libEGL.so.1` 顶到 GLVND 派发器之前）会让 Qt6 `QEGLPlatformContext::hasExtension()` 对空/坏指针做字符串操作 ⇒ SIGSEGV；KWin 崩后写 `LastFailureTimestamp`，60 s 内重试被 `openGLCompositingIsBroken()` 抑制 ⇒ 表面症状被误读成 `unsafe to use`。修法 = 出我方 GLVND 供应商（`__egl_Main`/`__glx_Main`）并保留系统派发器（RESULT-GLVND §1）。
- **为什么首选 X11**：`kwin_x11` 对 KMS/atomic 零引用，扫描出仍走已验证 legacy，把 KWin 自选 atomic 的未定项隔离在外；Wayland 直取 DRM master 且设备有 `DRIVER_ATOMIC` 会自动选 atomic（未定）⇒ X11 第一、Wayland 第二且默认 `KWIN_DRM_NO_AMS=1`（kwin-egl-prep DONE）。
- **为什么"装上了"≠"跑在我方"**：假绿史 = 只看进程在/is-active；承重断言必须是 `MAPS_OURS_SHA`（inode+dev+内容 sha），rc28 `MAPS_FOREIGN_LIBGALLIUM` 专治"我方 inode 在场但系统 libgallium 同时被映射"（harden GOV-1163）；`decoy-proc-only.sh`/`decoy-isactive-only.sh` 是为证明该判据承重而留的反面教材。
- **为什么候选件纪律重**：`install-so.sh` 是 `cp -f` 原地覆盖（inode 不变）⇒ 换装后必须重启合成器，否则 `MAPS_STALE_AFTER_INSTALL`；审计版 sha `867b24ad…`，另一份未审计 `358c507b…` 禁用。
- 失败史：`P3-B2`（Xorg+glamor+我方 provider+kwin+plasmashell）曾判红=画面错位（用户"黑屏+红色条纹"），其后节点失联归因于 debugfs VRAM 驱逐读而非 glamor 会话本身（fullchain §4 步骤 6）；`S4k` 窗自证 VOID 后撤销 `DIVERGENCE` 输出，其"全屏快路径/带 scissor 慢路径"仍是假说，⛔ 不得写进修复单。

## ⚠ 2026-09-14 性能判据与热路径候选（`F001619`/`F001621`）

- **`F001619`**：`orch-perfacc` 交付 **23 条判据**（自测 9/9）；关键阈值 = `ring * timeout` 增量 **0**（实测间隔恰 10.240 s）、`refusing GPU reset` 每分 **0**（坏态 6.07/min）、至少一路 **≥20 fps**（50 ms 地板；机内 glmark2 Score 6/2/3、FPS 3–7 为坏态锚，**GOOD 档从未测到 ⇒ UNVERIFIED**）；**合成器帧时序 = UNAVAILABLE**（KWin 6.7.4 无该字段）。
- **`F001621`**：**HP-07** = present 去瓦片逐像素循环（≈2,073,600 次）内每像素一次 `getenv("LG1XX_TILE_PERM_UNIFY")` ⇒ **一帧 ≥200 万次 getenv**（可解释 plasma 系 40–50% CPU）；**HP-01** = 门关分支仍阻塞 `lg1xx_fence_wait`（deadline 15 s）= 每 draw 同步等完成；**HP-05** = `pipe_fence_finish` 可无限等。

## ⚠ 2026-09-14（续）soak 判据与 OPT-1 量化（`F001623`–`F001625`）

- **`F001623`（PROVEN-B，`orch-optpatch/OPT.tsv`）**：OPT-1 去瓦逐像素 env 查询改查表 ⇒ 单帧 present 194.99/648.53/1935.22 → 8.36/26.45/68.99 ms，fps 上限 5.13/1.54/0.52 → 119.6/37.8/14.5；门 `LG1XX_TILE_PERM_CACHE` **默认 ON**（关=源码逐字符/objdump 逐字节同、穷举 3,145,728 组等价）；OPT-3 = `REJECTED_BY_CORRECTNESS`。
- **`F001625`（`orch-soak/CRITERIA-SOAK.tsv`）**：14 条 GATE（S1–S14），含 S6 连续 liveness、S8 泄漏（净增 >16.8 MiB）、**S9 fence 前进性**（signals 单调且末样本 `signaled==emitted`，专抓谎报完成活锁）。
- **`F001624`（asset）**：`vafix6-v0fix` 候选 `.so`（`ddd28d08…`/109,811,952 B/`.text b9b375de…`），P1..P8 与在役 `91dcbd64` 逐字节一致；**门关非字节等价** ⇒ 严格回退 = 反向打补丁 + ninja；残余风险：纹理 FS `image_sample` 结果寄存器硬件固定 v0..v3 ⇒ P10 单开可能只减不归零，保留 `=guard`。

