# 01-kernel — LG110/7A2000 开源内核侧：gsgpu 建件、DC/lsdc 硬化、装载窗判词与寄存器-扫描模型

范围：`` 下 kernel 层 100 件（RESULT/DONE/INCIDENT/PLAN）。本层是**离线建件 + 受控装载窗**的完整链条：
3D-only gsgpu 与 DC 变体 → teardown 硬化 → PRIME → dc-gaps/寄存器模型 → 真机装载与 ladder 判词。

## Xianzhuang（现在能工作什么）

- **建件全绿、可复现**：同一树两次独立构建 `cmp` 逐字节相同。vermagic 统一
  `6.6.52 SMP mod_unload modversions LOONGARCH 64BIT`，firmware `loongson/lg100_cp.bin`。
  undefined 全部解析（merged 441/441、lsdc-DC 440/440、3D-only 339/340、PRIME-DC 441/441）。
- **3D-only gsgpu**：`6a0a0c0d…`/610888 B（7A25-only）→ teardown 硬化 `3768057c…`/611952 B（static 21/21，
  verifier 18/18，selftest 15/15）。**PRIME 3D-only**：`e0d7d2f0…`/616984 B → 硬化 `cfdc5178…`/618040 B
  （proof 28/28，verifier 23/23，依赖恰 4 个：drm_ttm_helper,gpu-sched,drm_buddy,ttm）。
- **DC 变体**：`3989b55f…`/789216 B → lsdc 硬化 `5747644f…`/798240 B → teardown 合并 `78629922…`/805184 B
  （12 patch、merge_conflicts=0、modpost CC[M]=61 warnings=0 errors=0、PROOF_TEARDOWN 22/22、
  gates 6 个全默认 OFF 且落在 BSS）。合并件经红队审计后**件未变**，只修 verifier（`verify-gates.py` 20/20，
  10/10 变异体使目标判据 FAIL）。
- **错误面已定位并可复现**：CS `EINVAL` 根因（write-fence 空集被当错误，`allow_no_write_fence` 默认关，
  fence=18 / BO_VA=14 / delta=4 ⇒ H1 确认）；修好后 `#4b` 转为 **NOT_EXECUTED**：CP 取 IB 时 4 次
  VM protection fault，VA `0x1_0106_0000`（= 客户端 ctx2 ring），已产两个默认关的修候选
  （pt-verify-guard `e9388668…`、fault-print-decode `1c8f51d7…`，3/3 测试 PASS）。
- **硬件读数已建立基线**：IOMMU `Translated`、`loonggpu_using_ram=0`、GART 页 16 KiB、DC BAR0 64 KiB、
  DC 扫描按 GEM `ARRAY_MODE` 两态（0 linear / 2 TILE4x4，stride×4，modifier 被禁用）；DVO1 PIX PLL
  `0x1a30=0x00000000`、`0x1a50=0x00000080`（bit7 PLLLocked=1），判 `GREEN:DC-R3-01`。
- **真机装载窗结论明确**：开源 DC 首窗因 `insmod` 未带依赖 ⇒ 58 个 Unknown symbol（F2，配方问题，
  非件/硬件）；vendor `loonggpu` 在本节点**不可安全 rmmod（卸载即 panic，硬复位 + panic=10 自恢复）**，
  故只能走一次性 `modprobe.blacklist=loonggpu,loongson` 重启再 `insmod`。

## Panju（决定性证据：数字 + 单位 + sha256，逐行标明来源）

- DC 合并件 `7862992273273f1edb44693c2cc19495b1baa0dea1ff998d62eb5c203c44b1ac` / 805184 B；
  基线 teardown `c8a532577947e8d1bcd8b442323a7e041c785917d5af3e62c7e57b393f4fd29e` / 800184 B ——
  `dc-merged/RESULT-MERGED.md` L14-L16。
- 3D-only `6a0a0c0dbb7abd2d15c394815f0be5df8032035ddc1a6b34cb62d96f9e04576e` / 610888 B；
  硬化 `3768057cd11393f8b96edec2adab5ed1a9100cc969b38a57f5c4c22ecb61d18c` / 611952 B ——
  `kernel-port-gsgpu/DONE-KERNEL-PORT.txt` L1、`kernel-port-3donly-harden/DONE-3DONLY-HARDEN.txt` L1。
- PRIME 硬化 `cfdc51787687e6ec2875588f5303961c7e959e8ee3f11cee97b5fe858fc39cc5` / 618040 B，
  依赖 4 个、proof 28/28、verifier 23/23 —— `kernel-prime-3donly-harden/DONE-PRIME-HARDEN.txt` L1、L14。
- lsdc-DC `5747644f2202b01feb9336b812e33a30e30ddb6116cc17529baad57780730295` / 798240 B；
  gap 总 46 = lsdc 可闭 21（REUSE 7 + ADAPT 12 + REWRITE 2）+ lsdc 沉默 25 ——
  `dc-from-lsdc/DONE-DC-FROM-LSDC.txt` L1、L10-L12。
- 装载窗 #1：`insmod_rc=1`、`unknown_symbols=58`、`added_fault=0`、`renderer=none`、`ib=0` ——
  `dc-from-lsdc/DONE-DC-LOAD.txt` L1，`RESULT-DC-LOAD.md` L21-L26。
- 3D-only 装载窗：round1 `VENDOR_7A25_HELD_BY_XORG`（Xorg pid770 持 card0），round2 `rmmod loonggpu`
  后 SSH 断开、boot -1 止于 03:36:03 CST、pstore 空、证据文件 0 字节 ⇒ 硬复位 ——
  `kernel-port-gsgpu/DONE-3DONLY-LOAD.txt` L1、L4-L6。
- CS `-22` 决定性计数：`failed to get write fence` 18 行 / `Couldn't update BO_VA (-22)` 14 行 /
  delta 4 = 4 次 CS 提交（dmesg 22/29/32/33，ts 24.567641–24.597672）；候选件 `f1a4c0a7…`/805824 B，
  控制件 `fccd8361…`/804408 B（.text/.rodata/.data/__ksymtab/__versions 与 78629922 逐字节相同，
  776 B 差仅 .rodata.str 构建路径）—— `cs-einval/DONE-CS-EINVAL.txt` L1、L23-L25，`cs-einval/RESULT.md` §0。
- 黑屏定因：4 次 `GPU fault detected: 146 vmid 1 pasid 32769`，原始
  `VM_CONTEXT1_PROTECTION_FAULT_ADDR 0x7101000101060000`，解码 VA `0x1_0106_0000`，与客户端
  `ctx2 ring: gfx=0x101060000` 完全一致；#4a（gate off）0 fault vs #4b 4 fault ——
  `black-after-cs/DONE-BLACK-AFTER-CS.txt` L1、L12-L16。
- H6：`patched_c` `735324cda9013626c8eeabbf5a456f88338b9afad25d37af0d0c984a6b8662b9`，
  KO `c7b15d10eb7f12a65661b563d032c1caa69c7aa9a970dc131cdd90a6d201ec2f` / 805936 B，+13/-0，
  selftest 27/0，mutation 2 —— `h6-fix/DONE-H6-FIX.txt` L1、L24-L27。
- 节点地址学：IOMMU `Translated`；GPU BAR0 `0x0e004116e400`/256 B、BAR2 `0x0e0030000000`/256 MiB、
  DC BAR0 `0x0e0041110000`/64 KiB；`vram_base_offset=0x1_0000_0000_0000`；GART 页 16 KiB ——
  `dc-scanout-model/RESULT-G15.md` L4、L42-L45、L62、L119，`kernel-dc-reg/RESULT.md` L124-L129。
- 作数寄存器（真机只读，`dc-route-c/r10g10-20260913T013236Z/DC-GAPS-RESULT.tsv`）：
  `0x1280=0x00001e00`(=7680@1920)、`0x1240=0x00100004`、`0x1250=0x00100104`、
  `0x13c0=0x80000301`、`0x1800=0x00000703`、DVO1 `0x1a30=0x0`/`0x1a50=0x80`（bit7=1，GOV-1192 校准）；
  vsync `0x1a00 0x2668→0x275f→0x2856`（+0xF7/4 s ≈62 Hz）。
- R1 红点真相：ladder 的 sha 只覆盖前 262144 B（1920×1080 XRGB8888 的 34/1080 行 = 3%），
  而 nonzero 覆盖整帧（frame_bytes=8294400、stride=7680）⇒ 两读数**不可比**，判
  `INVALID:R1:instrument_not_ready`；probe sha `6c7ae2a0…`、normalize sha `b47fdced…` ——
  `dc-route-c/DONE-R1-NODIFF-DIVE.txt` L4-L6、L19-L22。

## Zichan（重建工作区必须保留的权威路径）

- 冻结源树/基线：`CHAIN/01-kernel/dc-from-lsdc/tree`（A/B 基线）、`CHAIN/01-kernel/dc-from-lsdc/tree@5dcb7f8b`、
  `tree`、`tree`（= base + 12 patch）、
  `CHAIN/01-kernel/cs-einval/tree-cand`、`CHAIN/01-kernel/kernel-port-gsgpu/tree`、
  `tree-3donly`、`tree`。
- 件（evidence/*.ko，v1 对照锚）：`dc-merged/evidence/gsgpu-dc-merged-vs-6.6.52.ko`、
  `dc-teardown-fix/evidence/gsgpu-teardown-vs-6.6.52.ko`、
  `dc-from-lsdc/evidence/gsgpu-dc-lsdc-vs-6.6.52.ko`、
  `kernel-port-gsgpu/evidence/gsgpu-3donly-vs-6.6.52.ko`、
  `kernel-port-3donly-harden/evidence/gsgpu-3donly-hardened-vs-6.6.52.ko`、
  `kernel-prime-3donly-harden/evidence/gsgpu-prime-3donly-hardened-vs-6.6.52.ko`、
  `h6-fix/KO/tree-h6/gsgpu.ko`。
- 判据/验证器（**不可丢，判词全靠它**）：`dc-merged-verifier-fix/verify-gates.py`、
  `dc-merged-verifier-fix/proof-teardown.py`、`dc-merged/proof-teardown.py`、
  `dc-merged-verifier-fix/MUTANTS.tsv`、`dc-gaps-window-plan/judge-window-plan.py` +
  `judge-rules.tsv` + `branches-map.tsv`、`dc-gaps-reg/read-dc-regs.sh`、
  `dc-route-c/normalize.sh`、`black-after-cs/instrument-card.sh`、`dc-route-c/run-wa-red-probe.sh`。
- 待落地 patch 集：`dc-merged/patches/00-teardown/0001..0007` + `01-gaps2/0001..0005`、
  `cs-einval/patches/0001-gsgpu-vm-allow-missing-write-fence.patch`、
  `black-after-cs/patches/0002-gsgpu-vm-pt-verify-guard.patch` 与 `0003-gsgpu-fault-print-decode-and-vmid4.patch`、
  `h6-fix/proposed-h6-array-mode.patch`、`kernel-prime-port/prime-port.patch`、
  `dc-route-c/patches/r1-criterion/proposed-r1-hash-extent.patch`（另一席的 run-ladder.sh 候选 diff）。
- 真机只读原件：`dc-route-c/r10g10-…/DC-GAPS-RESULT.tsv`、`dc-route-c/r16KWIN-…/02e-pll-dvo1.txt`、
  `dc-load-4|5/40-post-recovery.txt`、`dc-load-3/90-INCIDENT.txt`、`dc-route-c/INCIDENT-*.md`。
- 构建基座（外部）：`/home/lionude/kbuild-6.6.52/linux-6.6.52`（只读，`make -C … M=<tree>`）。

## Weijue（未决 / 阻塞 / 下一步）

- **R3 未运行**：`rmmod` 运行时安全只有静态证明（22/22 结构 A/B）；A1–A5 窗必须以
  `verify-gates.py` 20 项为判据，且 arm 顺序 A1 `dc_write_verify` → A5 `dc_pix_pll_select` 最后。
- **IB mapping 二选一未决**：P4 trace（`gsgpu_vm_bo_map` + `gsgpu_vm_set_ptes` 于 `0x1_0106_0000`）
  决定 kernel 分支还是 client 分支；未取到前 `NOT_EXECUTED` 不可转绿。
- **`added_fault` 计数器是假绿**：正则缺 `GPU fault detected|VM_CONTEXT1_PROTECTION_FAULT`，
  且主 harness 的 dmesg diff 窗口 t=16.87–23.39 s 不覆盖 24.248–24.276 s 的 fault ⇒ 必须先修仪器。
- DC 行仍 BLOCKED：`DC-R1-08`（用户态 CHIPCFG 不可读 ⇒ 需内核/debugfs）、
  `DC-R3-02`（缺"持 vblank 引用 ≈60 IRQ/s"或 `dc_int.enable.vsync`）、
  `DC-R1-06/07`（有 raw 无期望）、`DC-R2-02`/`DC-LAD-02/03`（需 W-A R2 先绿）、
  `DC-R1-05/R5-01/R5-03`（需 KO-switch 两 boot）；`DC-R3-01` vendor dc=1 腿 PARKED。
- H6 转正门：d0 需 D2 交"普通 reboot → `DESKTOP_PERSIST_OK` + 同 boot fbcon 基线"
  （现 `STANDING_DESKTOP_BASELINE_MISSING`，`PROMOTION_BLOCKED:3/7`）。
- 环境阻塞：`enp0s3f0` 偶发未被 up（NM bring-up 竞态，非 ordering、非内核崩）；
  DHCP 激活 ≈90 s，判"无网"须有界等 ≥120 s。`#16k` R1 flake 5/5（cursor_blink 仪器）与
  ladder `cursor_control_unavailable(EACCES)` 需先修仪器。
- 二缺陷未覆盖：`gsgpu_gem_va_update_vm()` 为 `static void`，GEM_VA ioctl 吞掉 PT 失败
  （`GEMVA_SILENT_PT_FAILURE`，须独立 A/B，不得与 `-22` 修捆绑）。

## Weishenme（设计取舍与失败史，简）

- **为何 DC 变体是主线而 lsdc+PRIME 不是**：K1（开源 gsgpu `gem_prime_get_sg_table` 曾 `-ENOSYS`）已被
  prime-port 修好，但 K2 仍在：lsdc 对 imported/shared BO 恒 pin VRAM（`lsdc_gem.c:204` sharing_count=1，
  `lsdc_ttm.c:288-299` 返回 -EINVAL，`lsdc_plane.c:100-136` 每个 plane 都 pin）⇒ 同设备 DC 路线
  （vendor `dc=1` 式）最小。`DC_IS_FALLBACK_NOT_PLAN_OF_RECORD=YES`。
- **为何死抠仪器**：本层历史三次"假绿/假红"——`mg_fborigin_gate_ref` 测的是 `manual_regs`（0x59）而非
  fborigin（0x5a）且 A/B 骑 BSS 位移（审计 `AUDIT_FAIL`，8/10 变异体绕过旧判据）；`added_fault=0` 漏
  GPU fault；R1 的 hash/nonzero 量程不等长。故新判据一律"结构绑定 + 变异体认证"，默认关 gate 只认
  BSS/门读-分支，不认符号存在。
- **为何默认 OFF 且分级 arm**：所有 gate 走 module param（BSS 零初值 = 默认关），单件同时服务 A/B 两臂；
  中立性诚实分级为 `INSTRUCTION_STREAM_EQUIVALENT`（带运行时 gate 不可能字节等同），只有未打 patch 的
  控制件才验到 section 级 `BYTE_IDENTICAL`。
- **失败史要点**：`rmmod loonggpu` 硬 panic ⇒ 换装只能靠一次性黑名单 boot；首窗 failsafe timer
  `OnBootSec=15min` 在已运行 >15 min 的 boot 上立即到期，8 s 内还原 GRUB 导致"窗从未运行"（已加
  `IN_WINDOW` 守卫 + 去 `--now` + 硬断言）；`insmod` 不带依赖 ⇒ 58 unknown symbol（配方修复：
  先 `modprobe ttm drm_ttm_helper drm_buddy gpu-sched regmap-i2c`）；ladder 首窗多次失败于仪器
  （cursor/unstable/no_diff），最终以 whole-frame hash + same-extent nonzero 校准。

## ⚠ 2026-09-14 fault 家族根因定案：步长拟合唯一命中 VBO 取指 VGPR 被覆盖（`F001604`/`F001605`）

- **PROVEN-B（可复算 `orch-fetchfault/STEP-FIT.tsv`）**：`S = (0xAA44B0000 − 0xA6E8C2000)/8902 = 101,292 B`（`0x18BAC`，闭合区间 `[101280.65, 101292.03]`）；**唯一精确命中的一族** = **VBO/attribute 取指 + 索引/顶点 VGPR 被改写**，`step = stride × dVADDR`：`12×8441`、`4×25323` 精确，`8×12661`（vec2，最常见）=−0.004%。
- **决定性反证**：干净 vertex-id 走飞最大 `stride = 0xFFFF = 65,535 B < 98,304 B` ⇒ 必然 `dVADDR > 1` ⇒ **索引 VGPR 被覆盖**（`T-V0-CLOBBER`/RA 别名类）。其余全部候选 `NO_MATCH`（texel band、CB、ZBUF、XDMA、`vm_pte_walk`、`gart_page_map`、`present_detile`、`VA_context_stride`、`ring_size`、数值巧合 `99×1024`）。
- **INFERRED（待判）**：E001（`GPU fault detected: 146`，569 次）= VBO 取指的索引/VGPR 被改写 ⇒ VADDR 极大 ⇒ 越界取指；与"VA 被 unmap"（VAFIX-6）是**两条互斥路径，都要留**。最便宜判定实验 = env-only 开 **`LG1XX_V0_PROBE=1`**（sddm dropin），判据 = V0_PROBE 输出出现索引寄存器被后来的写覆盖的序列。
- **附**：`orch-kwininit`：只有 K0b（只读时间线对齐）有判定力，K1–K8 全部 `NONE_UNTIL_FAULT_FIXED`（`F001606`/`F001607`）。

## ⚠ 2026-09-14 七次更正：门清单/中毒键/KWin 因果限定（`F001609`–`F001611`）

- **门清单（PROVEN-B，`F001609`）**：`strings -a` 实测**在役合并件 `91dcbd64…` 与 lincb-v2 `474bdc45…` 上 20 个 `LG1XX_*` 门全部存在(=1)**；**仅** `LG1XX_ACO_DERIV_REAL` 与 `LG1XX_DUMP_REJECTED_NIR` 不存在（该二门**不可写，写了是假绿**）。`COVERAGE.tsv` ME-DERIV-REAL 的"不在 combined .so"与该复核一致。⇒ `LESSONS.md` **L14/L28（L35/L55）** 对旧在役件 `914e7c68…` 的"ACO 三门 + `PIPE_FENCE_TIMEOUT_MS` 不在件"已过期，标 **SUPERSEDED**（`F001610`）；此后"门不在件"一律以**在役件实测**为准。
- **KWin 因果限定（`F001596` 补句）**："freeze 必然是 fault 的下游"**只在本轮成立**；真正冻结那次 boot 是 **`fault=0 / reset=0`**（`orch-freeze/CHAIN-VERIFY.md:90-91`）⇒ 新目标下 KWin 侧仍可能残留**独立路径**；反向判据三调用点 = `createOpenGLBackend()` / `backend->init()` / `WorkspaceSceneOpenGL` 之后（`orch-kwininit/ROOTCAUSE.md §7:234-238`）。
- **中毒键（PROVEN-A，`F001611`）**：KWin 6.7.4 **无 `OpenGLIsUnsafe` 键**；最小持久化键 = `LastFailureTimestamp` + `Backend`（仅 OpenGL 走毒化）+ `Enabled`；`openGLIsBroken` 只是只读派生 DBus 属性；`KWIN_OPENGL_INTERFACE=glx` 在 `kwin_x11` 上本是默认 ⇒ "强制 GLX" **no-op**，正交臂应改 **`=egl`**。

## ✅ 2026-09-14 八次更正（T1 定案，关闭一个悬置冲突）：活动管 stride=8192=FB pitch（`F001576`/`F001590`/`F001591`/`F001583`）

- **PROVEN-B（节点实测，T1 已答）**：活动管 = **DVO1/link1**（`CFG1 bit8 ENABLE=1`、`PIPE_STATE active=dvo1 oen1=1`），其 **`+0x1290 STRIDE = 0x2000 = 8192 = FB pitch`**；**7680（`0x1E00`）属于未启用的 DVO0/link0**（`CFG0 bit8=0`）。两次**真 modeset** 下 `dc_arraymode_on_flip` 1/0 都让活动管 `CFG1 bit4=0` ⇒ **扫描侧一直是线性、行距正确，stride 写入已生效**（证据 `orch-node/evidence/stride/stride-verify.txt:19,21,22`；`GOAL-STATUS.md:58`）。
- **冲突 `scanout.stride.authoritative-reg` 已裁定（PROVEN）**：7680 来自**非活动管**，活动管一直是 8192，**二者不矛盾** ⇒ 原 CONFLICT 标 SUPERSEDED、候选保留在 `CONFLICTS.tsv`，裁定落 `ADJUDICATIONS.tsv`（`F001583`）。`F001595`（A1 排除）、`F001581`/`F001600`（写侧字节序）均已与之对齐。
- **更正留痕**：`F001576`/`F001590`/`F001591` 原记 `+0x1290=7680`（沿用前一轮转述）已纠正为 `+0x1290=8192`，锚改到节点 ground-truth `stride-verify.txt`。

## ✅ 2026-09-14 九次更正：渲染路径定案，关闭 `xorg.renderer.path.suspect`（`F001626`/`F001627`）

- **PROVEN-B（节点回捞原文）**：在役 DDX = **`modesetting_drv.so` + glamor，且 glamor 跑在我方 GL 上**（`Xorg.0.log:59-60/72-79`，`:79` `glamor X acceleration enabled on Loongson LG110 (7A2000 gsgpu)`）；**Present/DRI3 扩展已初始化**（`:205/:206`）。
- ⇒ `orch-hotpath/HOTPATH.md` 的"在役 `AccelMethod=exa` ⇒ glamor disabled（`loongson_glamor.c:99`）+ `ExaType=fake` ⇒ Mesa 到达 0 次"**对当前配置 REFUTED**（引的是**厂商 DDX** 树）。裁定落 `ADJUDICATIONS.tsv`（`F001626` → PROVEN/SUPERSEDED，候选保留；`NEXT` 该行 RESOLVED）。
- **连带**：`F001621`（HP 系列）加限定 —— 前提"glamor 在跑"已被证实 ⇒ 候选**依然有效且更强**（去瓦瓶颈是活的）；`F001615`（E034）加限定 —— DRI3 已初始化**削弱 H-A**，更可能偏 **H-B（modifier 不匹配）**或我方 `platform_x11_dri3.c` 导入路径。

## ⚠ 2026-09-14 十次更正：宽度真根因首选 = `present_linear` 失效缺口（`F001628`）

- **源码 PROVEN-A**：`present_linear`（`lg1xx_screen.h:58`）**置真只有一处**（`lg1xx_context.c:4701`，去瓦成功后）；**失效只有两处**（`:4340` 注释 `:4331` 逐字"GPU 写入该 BO 后立即失效（clear/draw 入口调用）"、`:6847` FB 绑定对每个 cbuf 置 false）；读取在 `:4444`（`skip_linear = present_linear && once()`）与 `:6018`（transfer_map）。
- **INFERRED 归因**：**上载/拷贝类写路径**（`texture_subdata`/`transfer_unmap(PIPE_MAP_WRITE)`/`resource_copy_region`/blit）不经过 draw/clear 入口也不绑 FB ⇒ 写脏扫描 BO 后 `present_linear` 仍为真 ⇒ 下次 `lg1xx_flush` 命中 `skip_linear` ⇒ **去瓦被跳过 ⇒ BO 保留瓦片序 ⇒ "4 条"**。与 `orch-invert` crack 反演（`xref=1.478`）、T1（扫描侧线性）、T2（CB 写侧无效）、软模式下 glamor `glTexSubImage2D` 上载自洽。**判据**：`LG1XX_PRESENT_DETILE_ONCE=0`（`once()`=false ⇒ `skip_linear` 恒 false）后看三条黑带是否消失。
- **`F001622` 削正**：bind 门"唯一可能命中"被削弱 —— Mesa DRI3 图像创建（`loader_dri3_helper.c:1504-1556`）**自带 `__DRI_IMAGE_USE_SCANOUT`**，`dri2.c:984` 据此加 `PIPE_BIND_SCANOUT` ⇒ bind 门大概率不命中；**首选候选改为 `scanout.detile.present_linear.invalidation-gap`**。

