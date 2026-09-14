# 04-glvnd - lg1xx GLVND 供应商离线就绪 + "让我方栈真正上屏"的三条路线判死与唯一活路

定位：本层覆盖两个被并单的作战面——(a) `GLVND-VENDOR-LG1XX` 席位的**离线供应商构建**（判词 `GLVND_VENDOR_READY`）；(b) `desktop-ours` 的**桌面/呈现路线**（X11+glamor、modesetting、KMS 直出、最小呈现器）的全部判决。二者共用同一条硬结论：**渲染侧（我方 GL/EGL/GBM/gallium）已多次被证明正确，卡点全在"谁拥有被扫描的前缓冲"与"vblank 事件不投递"**。

> ⚠ **更正（受保护结论锚，RULES #11）**：本页多处"vblank 事件不投递"属**历史结论，已被否证**。现行权威 = **开源 `gsgpu` 上 vblank 确实投递**（`PASS:V1_vblank_delivered`，`STATE F001352`；`vblank.historical_not_delivered.refuted`，`STATE F001354`，PROVEN）；历史 `NOT_DELIVERED` 由**闭源 vendor `loonggpu` + query-semantics 探针**造成（`wait_ms=0.00/tval=0` 正是 `drm_wait_vblank_is_query` 返回形状），**非投递缺陷**。关联更正：`F001388`（旧归因已废）、`F001390`（`dc_handle_vsync_irq` 编号错配修点被推翻）。下文"未投递"表述一律按此收敛，保留为历史记录；**引用本页时以本更正块为准**。

## Xianzhuang

- **离线供应商已产出且符号/依赖逐条核对**：判词 `GLVND_VENDOR_READY`，`blockers=0_offline`；真实 Meson 构建 exit 0，`NINJA_RC=0`，`MESA_SRC_UNCHANGED_BY_SETUP=YES`（`DONE-GLVND.txt:1-9`、`RESULT-GLVND.md §4.1-§4.3`）。**未装、未活体验证**（`DONE-GLVND.txt:14`）。
- **`kwin` 在完整 env 下加载的确实是我方 libEGL**：`LD_DEBUG=libs` 显示 `trying file=$PFX/libEGL.so.1` 并 `calling init`，maps 命中我方 inode `4720914`；上一轮"只映射系统 libEGL"的记录被显式更正（`RESULT-KW2.md §1`）。
- **我方 GL 栈在窗口/KMS 空间能画出正确像素**：KMS 独占探针 P1–P4（纯色×6 / 三角形 / 方块 / 灰度16带）**全 PASS**，`fill=1000000 ppm`、`mismatch=0`，用户目视四相全对；`GL_RENDERER=Loongson LG110 (7A2000 gsgpu)`（`RESULT-KMS.md §1`）。裸 X `:1` + 800×800 窗口 P2/P3/P4 同样 `fill=1000000 ppm`、`mismatch=0`（`RESULT-NX2.md` 判词表）。
- **合成器四原语全部可用**：GBM LINEAR BO（可 CPU 写）→ dma-buf 导出/导入 → EGLImage 绑纹理 → 渲进 FBO，**逐像素 100.00% 匹配（65536/65536）**；`EGL_EXT_image_dma_buf_import(_modifiers)` 与 `EGL_KHR_surfaceless_context` 实测上报（`RESULT-DMABUF.md`）。
- **两条"上屏"路线都判死**：X11+glamor 三次尝试全红（第 1 次 `Xorg` SIGSEGV；第 2 次链路全通但黑屏+红条纹；第 3 次黑+红条纹+右上角新块），`modesetting` 带客户端后**被扫 FB 仍是 `handle 0`**（`RESULT-P3-B.md`、`RESULT-P3-B2.md §0-§3`、`RESULT-ATTEMPT3.md §0`、`RESULT-X1MS2.md §1`）。
- **纹理采样路径实坏**：P5 采样全黑且同时打出内核 `GPU fault detected: 146` + `VM_CONTEXT1_PROTECTION_FAULT_ADDR 0x4101000000000000`；`LG1XX_TEX_VA_SMALL=1` 使 fault 1→0、`tex-no-va-small` 1→0，但 `fill` 仅 0→**12.5%**（`RESULT-P56.md §0-§1`、`RESULT-P5-AB.md §2-§3`）。
- **`glBlitFramebuffer` 在本 ES2 上下文不可用**：FBO→FBO 与 FBO→默认两次均 `GL_INVALID_OPERATION 0x502`，操作未执行（`RESULT-P6C.md §1-§2`）。
- **vblank 未投递（历史，已否证 ⚠ 见顶部更正；现行见 `F001352`/`F001354`）**：活动 CRTC 的 `drmWaitVBlank` 3/3 `rc=0` 但 `wait_ms=0.00–0.01 ms`、`tval=0`；`/proc/interrupts` 的 `loonggpu-dc` 三次采样 3 秒零增量（`RESULT-VBLANK2.md §1-§2`、`RESULT-IRQ.md §1`）。
- **headless 布局自洽门 PASS**：P2（V2）全部硬判据命中，含 `[dbg-metadata] handle=7 tiling=0x601002 set=0`；异手复现逐字相同（`RESULT-P2.md`、`PLAN-V2.md §5.1/§10.2`）。

## Panju

- 供应商件 `libGLX_lg1xx.so.0.0.0` = **3,375,328 B** / sha256 `2448cafa4d0bcb4c82f0e841440ca6448aa43f10ce46e339fb88128f439e41d2` / SONAME `libGLX_lg1xx.so.0` / 恰 4 导出 / **无 `libGLdispatch`** —— `CHAIN/04-glvnd/glvnd-vendor-lg1xx/evidence/build-verify.txt:4,11-15,18-35`。
- 供应商件 `libEGL_lg1xx.so.0.0.0` = **5,283,776 B** / sha256 `4fa3cb2da2e4874b47f1be74eec010f273041740def48289fbd7bce41c5ef088` / SONAME `libEGL_lg1xx.so.0` / 恰 4 导出 —— 同上 `:5,37-41,44-60`。
- ABI 骨架 `build-stub/libGLX_lg1xx.so.0.0.0` = **69,280 B** / sha256 `d8d9cd5829bec1b408f6a3b66b236d47d4464b152fd63da5cf3b7fc7d20eb03d` / 唯一导出 `__glx_Main` —— `CHAIN/04-glvnd/glvnd-vendor-lg1xx/evidence/compile-harness.txt:10,12,13-14`。
- 本轮 glvnd 构建的 `libgallium-26.3.0-devel.so` = **111,521,208 B** / sha256 `9137727933cfbba5d251ad4275cc6e4b6b2bf25c7b1fdedff6fbe6affc9d525a`，门串 `LG1XX_SLOT96_FROM_ATTRS=0`、`LG1XX_FS_FLAT_INTERP=2` —— `evidence/build-verify.txt:6,9,74-76`。
- **在役件锚 = `636705d0835f0e1662b6181659c28383eb7436ba47db78467d082dccce083ed6` / 110,233,032 B**（旧锚 `21748915…` 已过期；在役件出自冻结 `#27` 树 + `slot96` 补丁，**不出自 `mesa-src`**）—— `evidence/build-verify.txt:83`、`RESULT-GLVND.md §5.5`、`README-BUILD.md §4`。
- KMS 探针门串：`[dbg-present] imported=7680 assumed=7680 cb_pitch=7680 export=7680 pitch_el=1920 linear=0`；`[lg1xx-decl] create handle=7 PIPE_FORMAT_B8G8R8X8_UNORM 1920x1080 stride=7680 pitch_el=1920 layout=1 meta=0x601002 bind=0x18000a`；BO 落盘 **8,294,400 B** —— `CHAIN/06-compositor/plans/p3-run/kms/RESULT-KMS.md §1`。
- 纹理 BO（8×8 RGBA）= `stride=256` / `pitch_el=64` / `meta=0x601002` / `bind=0xa`；SRD pitch == BO 行距 == 声明 pitch_el == **64 el(256 B)**，最大采样偏移 **1824 B** < BO ≥ **2048 B** ⇒ 不越界 —— `RESULT-P56.md §1`、`RESULT-P6-OFFLINE.md §3`。
- P5 失败读数 `fill=0 ppm` / `mismatch=2073600` / `black=1000000 ppm` / `A0=1000000 ppm` / `gl_errors=0`；内核 `VM_CONTEXT1_PROTECTION_FAULT_ADDR 0x4101000000000000`、`STATUS 0x4101` —— `RESULT-P56.md §0-§1`。
- P5 单变量 A/B：臂 off `fill=0 ppm`，臂 on `fill=125000 ppm` / `mismatch=1814400` / `ncomp=10` / `black=750000 ppm` / `R_only=62500 ppm`；`tex-no-va-small` **1→0**、VM fault **1→0**、`glGetError=0` 两臂 —— `RESULT-P5-AB.md §2`。
- P5 屏占比核对：全屏四边形理论占比 **100%**，实测 12.5% ⇒ 非口径问题；4×4 块网格只有最上排命中 50%，下三排 0%；`R_only=129600 px` = 正好一个 480×270 块 —— `RESULT-NX2.md §1`。
- P6 blit `fill=922839 ppm` / `mismatch=160000`（正好 400×400）/ `mm_bbox=(300,380)-(699,779)`；P6b 纯色 blit 同形且**无 fault**；P6c `err=0x502`、`green_px=0` —— `RESULT-P6-OFFLINE.md §2`、`RESULT-P6B.md §1-§2`、`RESULT-P6C.md §1`。
- vblank（pipe1=活动 CRTC 38）`k=0..2 rc=0`，`wait_ms=0.00/0.01/0.00`、`interval_ms=0.00–0.01`、`tval_sec=0/tval_usec=0`；pipe0（crtc36）`EINVAL` —— `RESULT-VBLANK2.md §1`。
- 中断 `54: 73939 0 0 0 PCH PIC 27 loonggpu-dc`，三次采样（间隔 1 s）恒 73939 ⇒ 零增量 —— `RESULT-IRQ.md §1`。
- 帧耗时量化：`draw` **4159.98 ms** ≈ **250 vblank**、`drmModePageFlip` **2496.65 ms** ≈ **150 vblank**、稳态单帧 **6656 ms**；N=1 `draw` **3119.98 ms** ≈ 187 vblank、N=7 **4367.98 ms**、每块 **+208 ms**、固定地板 **≈3.12 s** —— `RESULT-MP4.md §1-§2`、`RESULT-MP5.md §2`、`RESULT-IRQ.md §3`。
- 核心 GL 调用亚毫秒：`eglSwapBuffers` 0.02–0.10 ms、`lock_front_buffer` 0.00 ms、`glFinish` 0.02–0.04 ms；唯一曾被误判的瓶颈 `glReadPixels` **4517–4966 ms/帧** —— `RESULT-MP2.md`、`RESULT-MP4.md §2`、`RESULT-VBLANK2.md §3`。
- 合成器原语 `MATCH_identity=65536/65536 (100.00%)`、`MATCH_flipped=0/65536`；GBM BO `stride=1024`、`format=0x34325258`、`EGL_INIT=ok 1.5` —— `RESULT-DMABUF.md`。
- 被扫 FB 判读：`FB2 id=46 1920x1080 fourcc=0x34325258 modifier=0x0`、`FB2_HANDLE0=0 PITCH0=7680`；fbcon 对照 `handle=1`；我方渲染对象是 `handle=7` —— `RESULT-FBPROBE.md` 读数。
- `modesetting` 带客户端：`decl_create=0 decl_SET=0 reject=0 present=61`，`FB2_HANDLE0=0` ⇒ 两次 DDX 都不拥有前缓冲 —— `RESULT-X1MS2.md §1-§2`。
- headless S4 `mean=127.50/127.50/127.50 distinct=16/16/16`（"只落 R"已修）、`[dbg-metadata] handle=7 tiling=0x601002 set=0` —— `CHAIN/06-compositor/plans/p2-run/RESULT-P2.md §1`。
- VA 冲突 `conflict with` 共 **18 行 = 3 簇 × 6**，三簇来自三个不同线程，VA 段 `0x40000` 被两个 BO 双占 —— `RESULT-P3-B.md §3`。
- 节点之死归因：`grep` 读 `/sys/kernel/debug/dri/0/loonggpu_evict_vram`（PID 2340273）→ `ttm_resource_manager_evict_all` → `ttm_bo_move_sync_cleanup` WARN/BUG ⇒ 09:54:06 重启 —— `RESULT-P3-B2.md §8.3`。
- 基线 `nz_vis = 0.540000`（干净会话 800×600 参考值）；`xwd -root` 在我方 glamor 桌面 **rc=124 / 0 字节**（结构上不可用）—— `PLAN.md §3-P4`、`RESULT-KMS.md §4`、`RESULT-NX2.md`。

## Zichan

- `CHAIN/04-glvnd/glvnd-vendor-lg1xx/`（整个目录：`RESULT-GLVND.md` / `TESTPLAN-GLVND.md` / `DONE-GLVND.txt` / `src/**` / `evidence/**` / `build-glvnd/**` / `artifacts/**`）。
- `CHAIN/04-glvnd/glvnd-vendor-lg1xx/TESTPLAN-GLVND.md`（装/验/回滚唯一执行单，V1–V10 判据与 `GLVND_LIVE_{PASS,PARTIAL,INVALID}` 三选一）。
- `CHAIN/04-glvnd/glvnd-vendor-lg1xx/src/{glx_lg1xx_vendor.c,Makefile,glvnd-meson-options.txt,50_lg1xx.json,README-BUILD.md}`。
- `CHAIN/04-glvnd/glvnd-vendor-lg1xx/evidence/{build-verify.txt,compile-harness.txt,meson-setup.log,ninja-vendor-build.log,premise-tree-lines.txt,EVIDENCE-INDEX.md}`。
- `CHAIN/06-compositor/plans/p3-run/kms/`（全部 RESULT：KMS/P56/P5-AB/P6-*/VBLANK*/MP*/IRQ/FBPROBE/AB-AB/DMABUF/KW2/X1MS*/NX2/SOLIDX/P9/OFFSET/DDX-DISCOVERY）。
- 工具源码（必须留）：`{kms_probe.c,win_probe.c,minipresent.c,dmabuf_probe.c,vblank_probe.c,fbprobe.c,probe_chain.c}` 与 `xorg-glamor1.conf`、`{xorg-modesetting.conf,run-x1-ms.sh}`。
- `CHAIN/06-compositor/plans/{PLAN.md,PLAN-V2.md,preflight.sh,rollback.sh,c11_gate.sh,C11.md,RESULT-P3-B.md,RESULT-P3-B2.md,RESULT-P3-STEP0.md,p2-run/,p3-run/attempt3/,p3-run/attempt4/}`。
- 驱动源码锚目录：`CHAIN/03-mesa-lg1xx/src-driver/src/gallium/drivers/lg1xx/`（`lg1xx_screen.c` / `lg1xx_context.c` / `lg1xx_state_map.c` / `lg1xx_screen.h`）；只读镜像 ``。
- 内核源码锚：`CHAIN/09-gold/aosc-kernel/loonggpu/`（`loonggpu_dc_crtc.c` / `loonggpu_dc_drv.c` / `loonggpu_dc_plane.c` / `loonggpu_gem.c` / `loonggpu_dc_irq.c`）。
- 构建树：`CHAIN/03-mesa-lg1xx/cross-accept/hardoff/{mesa-src,build-cross,loongarch64-cross.txt}`；**`build-cross/` 只读、⛔ 不重配**（红线）。
- 活体前缀（节点）：`/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu`（+`dri/`、`gbm/`）；闭源锚 `aff7101a…`；`/usr/share/X11/xorg.conf.d/20-gsgpu.conf` = `e3f02ec7…`。

## Weijue

1. **GLVND 活体验证为零**：未装、未跑活体、`libGLX_lg1xx.so.0` 的 `LD_LIBRARY_PATH` 搜索路径与 `__EGL_VENDOR_LIBRARY_FILENAMES` 裸文件名解析**均未实测**（`RESULT-GLVND.md §5.1/§5.3/§5.4`）。
2. **供应商不解决"屏不可直渲"**：`isScreenSupported` 恒返回 True；P1（DRI3-capable 屏）当前**不满足**（`xdpyinfo` DRI3 计数 = 0）⇒ 硬前置未过，**不得开窗**（`TESTPLAN-GLVND.md §0`、`RESULT-GLVND.md §5.2`）。
3. **纹理链最后一环未验**：CPU 上传侧行距与写入布局是否匹配 SRD 的 `tiled=1` —— 首要嫌疑（`RESULT-P6-OFFLINE.md §3`）。
4. **B 钉死只差一个读数**：我方 `handle=7` 的 GEM 偏移；需点名校验过的安全内核节点（本项目唯一有记录的安全节点是 `/sys/kernel/debug/dri/0/framebuffer`）—— `RESULT-OFFSET.md §1`。
5. **内核 vblank 修点未闭环**：`drm_crtc_handle_vblank()` 在 `CHAIN/09-gold/aosc-kernel/loonggpu/` 中是否出现**未确认**（上次 grep 被 `head` 截断）；`loonggpu_dc_irq.c` 的 vsync 源是否注册/使能未读（`RESULT-VBLANK.md §2`、`RESULT-IRQ.md §1`、`RESULT-VBLANK2.md §4`）。
6. **`RUNBOOK-ATTEMPT4.md` 未执行**：等 L0 给新件 sha 与门集合确认；四相受控探针判据已预登记（`RUNBOOK-ATTEMPT4.md §0/§8`）。
7. **走 KMS 直出的两个候选都未验**：最小自研呈现器（`kms_probe` 扩成合成器）技术前提已齐但未做；`kwin_wayland --drm` 能否在这套私有 DRM 上跑起来未验（`RESULT-X1MS2.md §5`、`RESULT-KW2.md §4`）。
8. **仪表可观测性**：Xorg 的 `fd 2` 是 sddm 持有的 pipe 且不留存 ⇒ glamor 路线上驱动诊断**结构性不可观测**，必须换自持 stderr 的进程（`RESULT-ATTEMPT3.md §3/§7`）。

## Weishenme

- **为什么走 GLVND 供应商**：GLVND 供应商 ABI 入口是 `__glx_Main`（`glvnd/libglxabi.h:393,428`），**不是** `__glXGetProcAddress`——后者是库内被 `imports->getProcAddress` 转发的既有实现（`glxglvnd.c:17`）。树内已把整件事写好，只被 `-Dglvnd=disabled` 关掉，故"零新源码 + 独立 build 目录 + 两个开关"是唯一正确做法（`RESULT-GLVND.md §3.1`）。
- **为什么绝不重配在役 `build-cross/`**：开 `glvnd=enabled` 会**不再产出** `libGL.so.1.2.0`/`libEGL.so.1.0.0` 并重写 `cmd_line.txt`/`intro-buildoptions.json`，污染在役配方（`README-BUILD.md §2` 红线）。
- **为什么"开 glvnd 不改变 libgallium"必须同树对照**：在役件 ≠ 本轮构建件是**预期的**（不同源树）；拿在役 sha 当控制会得到"一变就停"的假红（`RESULT-GLVND.md §5.5`、`README-BUILD.md §4`）。
- **为什么 X11+glamor 路线判死**：第 1 次崩溃栈 7 帧落在闭源 `gsgpu_dri.so`（GLX provider 被 AIGLX 从默认目录找到）；第 2 次换我方 provider 后链路全通、`GL error:=0`、`fault=0`，只剩"黑屏+红条纹"；第 3 次两个新门（层 A、行距/声明门）没有让画面变好且仪表被 sddm 吞掉。`modesetting` 也无法改变"前缓冲由 DDX 分配为 dumb BO"这一结构性事实（`RESULT-P3-B.md §2`、`RESULT-P3-B2.md §2-§3`、`RESULT-ATTEMPT3.md §0`、`RESULT-X1MS2.md §2`）。
- **为什么"写非所扫"是 B 而不是 A**：A（CB fail-closed）的判据行 `cb-srd-format` 一条都没有（计数 0）；声明确实发出（`[lg1xx-decl] SET rc=0`、`tiling_info=0x601002`）；`pitch` 同为 7680 但对象不同——被扫 FB 的 `handles[0]=0` 且 `imported=no`，我方是 `handle=7`（`RESULT-AB-AB.md §1-§3`、`RESULT-FBPROBE.md`、`RESULT-OFFSET.md §3`）。
- **为什么"vblank 不投递"能解释全部耗时形状**：`150/187/250` 个标称周期（16.67 ms）恰好等于实测的 2.5 s / 3.1 s / 4.17 s；仪表关掉 `draw` 不降（反升）⇒ 打印无罪；逐帧 `SetCrtc` 取代 `PageFlip` 无效 ⇒ 阻塞不在 pageflip 的 vblank 依赖；客户端无 `poll`/无事件等待 ⇒ 2.5 s 花在 `drmModePageFlip` ioctl 内部（`RESULT-MP5.md §1-§3`、`RESULT-IRQ.md §2-§4`）。
- **失败史纪律**：节点之死已与 P3-B 会话**分开记账**（P3-B 窗口 0 fault / 0 conflict / 0 reset，X 有序退出）；危险 debugfs 节点（`loonggpu_evict_vram`）**不得随手 grep/cat**（`RESULT-P3-B2.md §8.3/§9.3`）。回退一律"`rm` + `daemon-reload` + 一次 stop/start sddm"，⛔ 不 `pkill`/不 `restart`（`TESTPLAN-GLVND.md §4`、`RESULT-ATTEMPT3.md §4`）。
