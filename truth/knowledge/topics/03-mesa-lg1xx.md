# 03-mesa-lg1xx — LG110 (Loongson 7A2000) 现代 Mesa gallium `lg1xx` 用户态驱动骨架 + tiling/RUNPATH 合并候选

## Xianzhuang

- M0a 已交付并离线构建成功：`lg1xx` gallium 骨架接入 Mesa `26.3.0-devel`（base commit `86158b8c7467cadcd24f8a8cf02aa3bc748f7e3f`），`gallium-drivers=lg1xx softpipe`，全量 1069 步、200/200 链接 `exit=0`（`CHAIN/03-mesa-lg1xx/src-skeleton/build.log`）。
- M0a 验证只到 screen + caps：`eglinfo -p surfaceless` 输出 `EGL driver name: gsgpu`、renderer `Loongson LG110 (7A2000 gsgpu)`、GL compat 2.1 / ES 2.0；`draw_vbo`/`clear` 空实现、`flush` 不提交，**不触发任何 GPU 提交**（`CHAIN/03-mesa-lg1xx/src-skeleton/README.md`、`eglinfo.log`）。
- M0b 已解出真实命令流：DRAW `0x89` 状态块 144 dword 槽位表，CB surface 基址固定内联 VA `0x20800000`（256×256×4=256 KB），默认 `LG1XX_NO_SUBMIT=1` 只 dump 不提交（`CHAIN/03-mesa-lg1xx/src-skeleton/m0b_notes.md`）。
- M2a：`lg1xx_aco` 把 ACO 语义层（IR/isel/sched/RA）复刻进驱动，编码层整体委托 `lg1xx_encoder`；isel/sched/RA 仍为桩，仅 `lg1xx_aco_assembler.cpp` 接触位布局（`lg1xx_aco/README.md`）。
- Vulkan 侧 `lg1xxv` 是独立 ICD 骨架：离线 `make check` = `SMOKE TEST PASSED` + `CLEAR SELFTEST PASSED`，`px0=0xff336699` 与真机金样一致；`nm -D` 只导出 3 个 ICD 符号；negotiate 报 loader 接口版本 2、apiVersion 1.0（`CHAIN/03-mesa-lg1xx/src-driver/src/vulkan/lg1xxv/README.md`）。
- Mesa tiling 候选已就绪但**未装机**：`verdict=CAND_READY`；补丁 `+44/−5`，selftest 33 检查 / 0 失败 / 3 变异全抓（`DONE-MESA-TILING-FIX.txt`、`TESTS/selftest.txt`）。
- RUNPATH 缺陷已离线修复并合并：交付件 `da16ce25…`，`DT_RUNPATH=$ORIGIN`，`SO_RUNPATH_VERDICT=SO_RUNPATH_OK`，runpath selftest 6/0（`DONE-RUNPATH-FIX.txt`、`SO_SHA.txt`）。
- 节点在役件仍是 `914e7c68…`（只含 tiling 修、RUNPATH 未修）；热更换 **BLOCKED**，等 L0 装窗令（`DONE-RUNPATH-FIX.txt §4`、`LOAD-PLAN-D2.md`）。
- lg1xxv 真机路径**未验**：真机 init 受 `LG1XXV_HW=1` 门控，runbook 给了完整 grep 判据，但本层无任何真机读数留档。

## Panju（决定性证据；sha256 均本席实测）

- 候选 `.so`：`da16ce25…` / `109763576` B（`NEW`=`DELIVERY`，同一件）；在役 `914e7c68…` / `109763576` B；基线 `5b43d6ee…` / `109762928` B（`SO_SHA.txt:12-13,6-7,3-4`；实测见 `SHA256SUMS-MERGED.txt`）。
- 源基线：`lg1xx_screen.c` 补丁前 `89aef9d5…` → 补丁后 `d26bea85…`；在盘实测 `lg1xx_screen.c = 89aef9d5…`、`lg1xx_screen.h = c3dc0c24…`（`SO_SHA.txt:1-2`、`TREE.txt:6,8`）。
- build-id：CAND `87358f33048f87068de744cb99e3e10c2e32166a`，BASE `eb6c80e8a0e456f1daed0909b332fa341029abc4`（`SO_SHA.txt:5,8`）。
- 段差（BASE→CAND）：`.text +368 B`、`.rodata +192 B`、`.eh_frame +24 B`，`.so` 总大小 +648 B；对象级补丁 TU 内 64 函数 62 逐字节不变，仅两个函数各 +99 B（`DONE-SO-BUILD.txt:8-11`）。
- RUNPATH normalize 不变式：39 节中 38 节逐字节相同，唯一变化节 `.dynstr`，节集合差 `NONE`，size `delta=0`；`readelf -d` 仅 RUNPATH 一行变化，NEEDED 逐字相同（`RUNPATH-SECTIONS.txt:3-4`、`RUNPATH-NORM.txt:6-8,14`）。
- 对象级中立性 `OBJ_NEUTRALITY=CONFINED`：`lg1xx_export_metadata_build 531→630 B`、`lg1xx_resource_set_layout 526→625 B`（`MERGED-NEUTRALITY.txt:12-16`）。
- L3 整库逐符号反汇编**未主张**：`.text +648 B` 触发 LoongArch 链接器松弛 ⇒ 原始字节口径 12382/23027 符号"不同"（布局假象，不是语义变化）（`NEUTRALITY.md:34-40`）。
- tiling 映射真值（从补丁后真实源码抽函数编译 C 夹具）：`LINEAR(1)⇒0`、`TILED4(2)⇒2`、`TILED8(3)⇒-1`、`UNKNOWN(0)⇒-1`（`MERGED-BEHAVIOR.txt:3-6`）。
- 内核语义：`ARRAY_MODE = tiling_info & 0xf`（4 bit）；0=线性、2=tile4x4、**1=无地址公式**；两 switch 完整 case 只有 0/2、无 `default`；厂商件同（`VERIFY.md:44-50`、`:13-16`）。
- 声明 oracle：closed/LINEAR⇒`0x601000`、closed/TILED4⇒`0x601002`、显式 `0x601000` 放行、显式 `0x1`/`0x601001` 具名拒绝、`0⇒PRESET_OFF`，6/6（`MERGED-BEHAVIOR.txt:7-12`）。
- 幂等/还原：`idempotent=yes`、`byte_identical=yes`、`restore_gate=PASS`（`SO_SHA.txt:9-11`）。
- lg1xxv 离线：ICD 符号仅 3 个；`vendorID=0x0014 deviceID=0x7a25 apiVersion=0x00400000`；内存 236 MiB VRAM + 3 GiB GTT；negotiate=2（`lg1xxv/README.md:86-89,149,182`）。
- lg1xxv DRAW#1 clear 字节：CB SRD `0x30800000→{0x30800000,0x00c60000}`；h13 VS 30 dwords（done=1 @`0xf00008cf`）、h14 FS 8 dwords；BGRA8 `{0.2,0.4,0.6,1.0}→px0 0xff336699`（`lg1xxv/README.md:153-156`）。
- lg1xxv 真机读回判据（runbook，未执行）：全帧 `非零=65536/65536` ∧ `px0=0xff336699`；deadline 15000 ms、poll 200 ms（`lg1xxv/RUNBOOK.md:46-56,89-90`）。
- M0a 产物：`libgallium-26.3.0-devel.so` `102829696` B，1069 步 `exit=0`（`CHAIN/03-mesa-lg1xx/src-skeleton/build.log` 尾部）。
- 补丁库快照：`*.patch` 129、`*.SUPERSEDED.md` 12、`*.BLOCKED.md` 2；在用候选 #15b3 `7e277035…`（43 补丁全应用）、备用 #15b4 `d79a6fff…`（`CHAIN/03-mesa-lg1xx/src-patches/README.md:6,85-86`）。
- H6 配对内核件：`c7b15d10eb7f12a65661b563d032c1caa69c7aa9a970dc131cdd90a6d201ec2f` / `805936` B（`CHAIN/01-kernel/h6-fix/KO_SHA.txt:3`）。
- 独立性核对：把 RUNPATH 检查降级为"只看有无 RUNPATH"⇒ 坏件翻绿即被抓，`mutation 1/1`（`DONE-RUNPATH-FIX.txt:31-34`）。
- **反证/冲突**：`CHAIN/03-mesa-lg1xx/src-driver/MANIFEST.sha256` 自检 94 行中 22 行 `FAILED`（含自身）；`lg1xx_screen.c` 清单记 `1c8c54ca…`，在盘为 `89aef9d5…` ⇒ 快照清单与在盘内容不一致，不能作完整性判据。

## Zichan（重建工作区必须保留的权威路径）

- Mesa 用户态驱动底座：`CHAIN/03-mesa-lg1xx/src-driver/`（唯一快照、不可再生）；`CHAIN/03-mesa-lg1xx/src-driver/base-commit.txt = 86158b8c7467cadcd24f8a8cf02aa3bc748f7e3f`。
- 权威 tiling 写点：`CHAIN/03-mesa-lg1xx/src-driver/src/gallium/drivers/lg1xx/lg1xx_screen.c`（`LG1XX_PRESENT_LINEAR_CB` @526-527）+ `lg1xx_screen.h`（`LG1XX_SURF_MODE_LINEAR=1` @42）。
- 权威 winsys：`CHAIN/03-mesa-lg1xx/src-driver/src/gallium/winsys/lg1xx/drm/`（7 文件）；uapi 头：`CHAIN/03-mesa-lg1xx/src-driver/include/drm-uapi/loonggpu_drm.h`（33106 B）。
- 权威 Vulkan 骨架：`CHAIN/03-mesa-lg1xx/src-driver/src/vulkan/lg1xxv/`（43 文件，含 `README.md`、`RUNBOOK.md`、`V1.0-to-V1.2-接线清单.md`）。
- 补丁唯一持久载体：`CHAIN/03-mesa-lg1xx/src-patches/`（215 文件，`README.md` 给 A–E 五级口径）。
- 早期骨架（可再生）：`CHAIN/03-mesa-lg1xx/src-skeleton/`（`README.md`、`build-lg1xx.sh`、`integration.patch`、`build.log`、`eglinfo.log`、`m0b_*`）。
- 本层候选与证据目录：`CHAIN/03-mesa-lg1xx/tiling-runpath-fix/`（`*.so`、`TESTS/`、`selftest.sh`、`build.sh`、`check-so-runpath.sh`、`proposed-mesa-tiling.patch`）。
- 必须保留的读数/口径文件：`SO_SHA.txt`、`SHA256SUMS-MERGED.txt`、`MERGED-{CANDIDATE.md,NEUTRALITY.txt,BEHAVIOR.txt}`、`NEUTRALITY.md`、`VERIFY.md`、`TREE.txt`、`PAIRING.md`、`RECIPE.md`、`LOAD-PLAN-D2.md`、`RUNBOOK-DEFERRED-INSTALL.md`、`FIELD-UPDATES-AFTER-INSTALL.md`、`MESA-SRC-WIRING.md`。
- 工具：`CHAIN/08-re/tools/drm/install-so.sh`（仓库版 `----knobs`）、`~/gpu-node/install-so.sh`（节点版 `install|rollback`）、`read-dc-regs.sh`、`CHAIN/06-compositor/desktop-persist/verify-desktop.sh`。
- 节点路径：前缀 `/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu`；送件 `~/tmp/7a2000/incoming/`；备份 `~/tmp/7a2000/.prefix-backups/`。
- **缺口（路径失效）**：`CHAIN/03-mesa-lg1xx/src-skeleton/README.md` 还原步骤引用 `../CHAIN/08-re/tools/mesa-lg1xx/`，但 `CHAIN/08-re/tools/mesa-lg1xx` 在树中不存在（现件在 `CHAIN/03-mesa-lg1xx/src-skeleton/`）。

## Weijue（未决 / 阻断 / 下一步）

- **装机未做（BLOCKED）**：`DONE-RUNPATH-FIX.txt` 状态 `BLOCKED`，是否热更换现役件由 L0 定；LOAD-PLAN-D2 要求先查节点 sysroot 是否存在，不存在则判"潜伏、不装"。
- **运行期无可观测差异**：默认 env 下 tiling 修是 no-op（写点被 `LG1XX_PRESENT_LINEAR_CB`/`LG1XX_CB_METADATA` 门控）；装后唯一可观测变化是 `verify-desktop.sh` 的 `runpath_build_tree` 由 `WARN LATENT`→`OK`（交付卫生信号，非功能）。
- **H6 未并进**：只上 Mesa 补丁则内核缺 `default` 的洞仍在；只上 H6 则旧 Mesa/实验臂发 1 ⇒ 面板冻结。顺序铁律 **Mesa 先、H6 后**，配对成功 = dmesg 无 `unsupported ARRAY_MODE` ∧ `ACTIVE_PIPE_SCAN_BASE` == 写入且非 `SUSPECT_…_ZERO`。
- **`linear_value=0` 非实测**：属源码+手册可推结论；ARRAY_MODE=1 的具体地址公式未定，补丁选择 fail-closed 而非发明公式。
- **meta 与在役态不一致**：`meta.active_so=636705d0…`/`110233032` vs 三份 GOV 记在役 `914e7c68…`/`109763576`；装机前须先归一，否则回滚锚指错一代。
- **`CHAIN/03-mesa-lg1xx/src-driver/MANIFEST.sha256` 失真**：22/94 FAILED（含 `lg1xx_screen.c`）⇒ 清单需重签，不能作完整性判据。
- **装机器接口二义**：节点 `install-so.sh install/rollback` vs 仓库 `----knobs`；runbook 给回退式与"未知子命令"处理。
- **lg1xxv 真机未验**：V1.2/V1.3 真机判据（init、px0、timeline、fence）只有 runbook，无实测留档；`vkQueueSubmit` 带 timeline value 返回 `VK_ERROR_FEATURE_NOT_PRESENT`（内核 0x08/0x09 chunk 未暴露，红线禁改 gallium）。
- **署名口径**：`verify-desktop.sh` 的 `COMPOSITOR_DISABLED_BY_VENDOR_PATCH` 是厂商 lnd 补丁按 `/proc/fb` 硬关合成，**非本层缺陷**，不得记成本件回归。
- **下一步**：① 复核并重签 `CHAIN/03-mesa-lg1xx/src-driver/MANIFEST.sha256`；② L0 定 D2 装窗 → 按 RUNBOOK-DEFERRED-INSTALL 装 `da16ce25…` + 复验；③ 装后按 FIELD-UPDATES 成组更新 meta/§2.6；④ lg1xxv 真机走 RUNBOOK §1–§4。

## Weishenme（设计理由与失败史，简述）

- **为什么 vendoring 而非改 `.gitignore`**：`CHAIN/09-gold/mesa-modern` 是嵌套 git 仓库（`blob:none` 部分克隆），外层 `git add` 其内部文件静默 no-op；且补丁集 0 个含 `new file mode` ⇒ 无法从零重建，必须"底座快照 + 补丁集"齐备。
- **为什么必须修 tiling**：内部枚举 `LINEAR=1` 被直写 `tiling_info` ⇒ 内核 `ARRAY_MODE=1`，DC 两个 switch 只有 0/2 且无 `default` ⇒ 读未初始化 `crtc_address` 直写 FBADDR（花屏，最坏形态是静默损坏）。
- **为什么 fail-closed**：ARRAY_MODE=1 无手册 / 内核 / 厂商地址公式 ⇒ 宁可具名下发拒绝，也不发引擎解释不了的值；H6 把"静默损坏"换成"具名拒编"，Mesa 侧消灭已知的 1 产生源，两侧合起来把缺陷收敛为可归因的拒编。
- **为什么 RUNPATH 要 `$ORIGIN`**：meson 交叉构建把构建 sysroot 写进 `DT_RUNPATH`，而 RUNPATH 优先于 `LD_LIBRARY_PATH` ⇒ 目标机若存在该路径，依赖从构建树解析、交付不可复现；就地覆写 `.dynstr`（新串更短，不改段/节偏移、size 不变）比 patchelf 更小侵入。
- **为什么分两层判可复现性**：实测重建后 `.text/.rodata/...` 逐字节相同而 build-id/DWARF 不同 ⇒ 功能等价看 section，artifact 身份看 sha256+build-id+补丁清单；禁止用"重建 sha 不等"判回归，也禁止把 build-id 单独当充分身份证据。
- **为什么单变量 + 默认关**：一档只改一个变量，新增行为默认关（env 打开）；默认开必须有真机 A/B 与隔离证据并登记台账；作废不删，保留 `.SUPERSEDED.md` 维持证据链。
- **失败史**：`install-so.sh` 自动备份曾救回一度找不到的干净基线 `3b29883d…` ⇒ "未备份的 install 视为违规"；构建脚本引用会变的补丁路径曾漏编 R91 ⇒ 候选构建必须固定 sha 快照 + pre/postflight；整库反汇编做中立性证明会因链接器松弛产生布局假象 ⇒ 只用源码级+对象级两层。

## ⚠ 2026-09-14 E031/E034 二值归因（`F001614`–`F001616`）

- **E031（PROVEN-A，`F001614`）**：`GL_INVALID_ENUM in glTexParameter(GL_TEXTURE_SWIZZLE_A)` = **能力缺失但实现存在** —— `caps->texture_swizzle` 默认 0（门 `LG1XX_CAP_TEXTURE_SWIZZLE` 默认 off），实现与 3 个活调用点 + `dst_sel` 均在树内；**在役件已含该门** ⇒ Xorg 进程加 `LG1XX_CAP_TEXTURE_SWIZZLE=1` 即**零重编清零**；永久候选 `orch-glcap/proposed-e031-texture-swizzle-default-on.patch`。
- **E034（PROVEN-A，`F001615`）**：KWin `failed to create egl image`(87 次) 是**真失败**；打印点 KWin `x11_standalone_egl_backend.cpp:519`，失败点在我方 EGL DRI3 pixmap 导入；根因首选 **H-A = X/DDX 不导出 fd-backed 窗口 pixmap**，次选 H-B = modifier 不匹配。触发：Route A（X 侧 modesetting+glamor+`LIBGL_DRIVERS_PATH`，须同时解 E041/E042 的 6 条 Xorg env 缺失）或 Route B（KWin 走 GLX，**GLX 会话 E034=0 实测**）。⛔ 绝不删 `EGL_KHR_image_pixmap`。
- **残留（`F001616`）**：清零这两条后**仍剩 Mesa 层 17 条**（E018–E030、E032、E033、E060、E069）+ 相邻 E038/E035/E040/E041/E042。

