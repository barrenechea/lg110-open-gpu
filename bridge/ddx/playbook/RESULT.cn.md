2026-09-12T20:22:47Z

# RESULT — DDX-ROUTE-A 收口：Route C 的 X / 用户态侧「可直接照跑清单」

- **席位**：`DDX-ROUTE-A`（父 `session-30cf3470-e868-4f27-ad1e-7cdc2d54fe86`）。L0 派单「收口」。
- **性质**：**纯离线**。⛔ **本席本轮未 ssh 节点**（D2 持 lane）、未改 `refs/**`、未改 `dispatch.md`、未 push。
  凡节点事实，全部引用**本席上一单已落盘的只读实测原文**（`runs/scratch/desktop-route-a/evidence/**`，离线可读）。
- **判词**：`DDX_ROUTE_A_PLAYBOOK_READY`（`acceptance.sh --selftest` **全绿**；见 §2）。
- **⚠ 一条诚实的范围声明**：本件把**能离线定的都定了**（判据、假绿识别、有序程序、闭源 DDX 的逐条排除论证），
  但**保留了 5 个 `【未判定】`**（§5），并给每一项配了**就地验证命令**。⛔ 本件不含任何"大概/应该是"式的结论。

---

## §0 交付

| 文件 | 内容 |
|---|---|
| `PLAYBOOK-DESKTOP-X.cn.md` | **可照跑清单**：DDX 选择 + 最小 `xorg.conf.d` + 闭源 DDX 逐条排除论证 + 有序启停（S0–S5，逐步判据/停手点/禁止项）+ DRI3/PRIME 十条验收（含假绿识别）+ 两条拓扑 A/B + 一页纸命令序列 |
| `acceptance.sh` | **验收闸**：`--preflight`（能力探测）/`--verify --topology A\|B` /`--all`/`--selftest`；幂等、只读、零节点写入；ssh **一律 `-F /dev/null`**；产物 `accept/<UTC>/{raw/**,REPORT.md,VERDICT.txt}` |
| `stub-node.sh` | `acceptance.sh --selftest` 用的离线假节点（与 `desktop-route-a/stub-node.sh` 同件，逐字节相同 sha `7c17b201…`） |
| `SELFTEST-OUTPUT-acceptance.txt` | 自证原文（`bash -n` ×2 + 11 项断言） |
| `RESULT.md`（本件） | 交付说明 + 自证 + 结论 + 未判定清单 |

---

## §1 直接回答 L0 的四问

### 1. DDX 选择 + 最小 `xorg.conf.d` + **为什么不需要闭源 DDX**（逐条）

**选 `modesetting` + `AccelMethod "glamor"`**（MIT / 在树 / 随 `xserver-xorg-core` 发布；本轮实测
`xserver-xorg-core 2:21.1.16-1.3.lnd.1+deb13u1`，`runs/scratch/desktop-route-a/evidence/10-nodeside-xorg-stack.txt:46`）。
最小配置 = **一段 `OutputClass`**（`MatchDriver` → 扫描出卡的 DRM 名；`Driver "modesetting"`；
`Option "AccelMethod" "glamor"`；`Option "PageFlip" "true"`），
**⛔ 不写 `ShadowFB`（L0 令）、不写 `GlxVendorLibrary`（会把 X 引向闭源 `libGLX_gsgpu.so.0`）、`TearFree` 默认不开**
（它强制影子后缓冲回拷，主动放弃零拷贝 Present）；`PrimaryGPU` **默认不需要**（拓扑 B 只有一张 X 屏）。

**不需要闭源 DDX 的四条硬理由**（全部工作区源码可核）：

1. **闭源件里 `glamor` 与 `DRI3` 互斥** —— 这是决定性的。
   `refs/xf86-video-loongson/src/driver.c:737-760`：`// first try glamor, then try EXA`（glamor 成功 ⇒ `exa_enabled` 保持 FALSE）；
   而 `driver.c:1586`：`if (pDrmMode->exa_enabled && lsp->is_prime_supported) { … LS_DRI3_Init(pScreen, …) }`。
   ⇒ **开 glamor 就永远不初始化 DRI3；要 DRI3 就只能跑 EXA**。而我们既要"屏出 DRI3"又要"GL 加速"，
   这个组合闭源件给不了；`modesetting` 两者都给。
2. **`prepare_access` 面在活体上是空转**：闭源件有完整的 EXA `PrepareAccess` 族
   （`gsgpu_exa.c:56-93`、`etnaviv_exa.c:68-111`、`fake_exa.c:50-93`），但活体读数是
   `EXA Acceleration type: fake`（FULLCHAIN `evidence/30-rootlibs-ddx.txt:537`）⇒ 走 `fake_exa_prepare_access`
   （`fake_exa.c:93`）= **纯 CPU 访问**，没有任何 GPU 加速。
3. **DRI3 的设备名把客户端引向扫描出卡**：`dri3.c:363` `dri3_device_name = drmGetDeviceNameFromFd2(pDrmMode->fd)`
   + `driver.c:1591-1597` 按芯片分支选 `"lsdc"/"loongson-drm"/"loongson"/"gsgpu"`
   ⇒ 生效屏是 lsdc 时，交到客户端的设备与我方 3D 卡无关。拓扑 B 的正解是**客户端卸载**（`DRI_PRIME`），
   不是把 X 屏硬掰到我们的卡。
4. **选项面窄且被厂商钉死**：`loongson_options.c:36-47` 的完整表 = `SWcursor/kmsdev/ShadowFB/AccelMethod/ExaType/
   PageFlip/ZaphodHeads/Atomic/Debug` ⇒ **无 `TearFree`/`DRI`/`PrimaryGPU`**；`PageFlip` 默认 TRUE
   （`driver.c:777-781`）；厂商 conf 把 `AccelMethod` 钉成 `exa`（`evidence/10-…:120,129`）⇒ glamor 从未被允许。

（另有第 5 条工程理由：闭源栈多引入 `loongson_drv.so` + `libdrm_gsgpu` + 闭源 `libGLX_gsgpu.so.0`
三个 ABI 面，历史上 GLX 段错误就落在 `libglx.so` 路径，`RESULT-P3-B2.md §1 P-G2`。）

### 2. 有序启停程序
`PLAYBOOK §2` 的 **S0→S5**，逐步给了**判据命令 + 期望原文 + 停手点**：
`stop sddm` → **验退净/卡释放**（`pgrep -x Xorg|kwin_x11|plasmashell` 皆空 ∧ `systemctl is-active sddm`=inactive
∧ `/tmp/.X11-unix/` 空 ∧ `sudo fuser -v /dev/dri/card{0,1}` 无 PID；**非空等 10 s 复测，仍非空停手报 L0**）
→ `modprobe $DC_MODULE`（验 connector + `/proc/fb` + dmesg 无 fault）→ `start sddm`（等 ≤120 s）。
**禁止项 8 条**含：⛔ `pkill`/`kill -9`/`fuser -k`；⛔ 非有序 `restart`；⛔ X 持卡时 `modprobe -r`
（血证 `lsdc-adopt/STATE-20260912T1818Z.md §1`：Xorg 同时持 card0+card1，refcount=1）；⛔ 读 debugfs
`loonggpu_evict_vram`（血证 `RESULT-P3-B2.md:107-122`，节点失联）。
掉线处置 = **两段恢复**：`sudo /usr/sbin/modprobe loongson` → `sudo systemctl restart sddm`（**顺序不可反**）。

### 3. DRI3/PRIME 验收
`PLAYBOOK §3` 的 **V1–V10**：`xdpyinfo|grep -i dri3`、`xrandr --listproviders`、`glxinfo -B`（带/不带 env + `DRI_PRIME`）、
libdrm 直读 CRTC/connector、`/proc/<kwin>/maps` 的**在役 sha**、dmesg 锁内差分。
**假绿识别 6 条**已内建进 `acceptance.sh` 并可被 `--selftest` 触发：
**F1** 日志有 `Initializing extension DRI3` 但 **live `xdpyinfo` 没有** ⇒ 只认 live（本机基线就是这个矛盾）；
**F2** `providers: 2` 可能来自**闭源 DDX** ⇒ 先过"`loongson_drv.so` 计数=0"；
**F3** renderer 含 `Mesa` ≠ 我方 ⇒ 必须**恰好**含 `Loongson LG110`；
**F4** 不带前缀的 `glxinfo` 不可归因 ⇒ 必须成对跑；
**F5** `connected` ≠ 已被驱动 ⇒ libdrm 直读 CRTC 数；
**F6** 只 grep 文件名不看 inode ⇒ 以 maps 行 sha 为准。

### 4. 与 lsdc 的关系（两条拓扑）
- **拓扑 A（DC 独占一张卡）**：`MatchDriver "loonggpu"|"gsgpu"` → `modesetting` + glamor + **给 X 注入我方前缀**；
  验收要求 **不带 env 的 `glxinfo` renderer = `Loongson LG110`**。
  ⚠ **`dc=0` 下结构上不成立**：本席实测该卡 `crtcs=0/connectors=0`（`runs/scratch/desktop-route-a/evidence/30-nodeside-drmres.txt`）；
  必须先让 DC/变体真的给出 CRTC+connector。
- **拓扑 B（lsdc 出屏 + gsgpu render-only，首选）**：stock `modesetting` 接管 scanout 卡
  （class `0x030000` 匹配**本来就在位**，实测 `class_00030000=1`／`class_00040000=0`
  ⇒ **拓扑 B 不需要任何 xserver 补丁**）；**⛔ 不给 X 注入我方前缀**
  （glamor 用屏自己的 fd 起 EGL：`refs/…/loongson_glamor.c:111`；我方 winsys 只用被交给的 fd：
  `src/driver/src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c:404` ⇒ 在 lsdc 的 fd 上强上我方驱动只会让 glamor 起不来）；
  改为**合成器**带前缀 + **`DRI_PRIME=1`**，验收 = **`DRI_PRIME=1 glxinfo -B` 的 renderer = `Loongson LG110`**。

---

## §2 自证（离线；零 ssh / 零节点）

`SELFTEST-OUTPUT-acceptance.txt` 原文：`bash -n` 两件 rc=0；`acceptance.sh --selftest` **11 项全 OK**：
`T1` 拓扑 B 正例 · **`T2` 假绿 F1（日志有 DRI3 / live 无 ⇒ 判红，且断言"不许 PASS"）** ·
**`T3` 假绿 F2（providers=2 但闭源 `loongson_drv.so` 已载 ⇒ 判红）** · `T4` 客户端落 softpipe ⇒ 判红 ·
`T5` 显示掉线 ⇒ `INVALID` · `T6` 拓扑 A 正例 · `T7` preflight · **`T8` ssh 必带 `-F /dev/null` ∧ 生产半无禁项 token**。
`SELFTEST-ACCEPTANCE OVERALL=PASS`。

**自证期间发现并当场修掉的 2 个真缺陷**（登记）：
1. **验收项引用了 selftest 未铺的 fixture**（`drmres2`）⇒ 正例假红。**修法**：补齐 fixture（并保留另一条
   同类缺陷的对照：`segfault=0` 一度缺失使 `C11_no_crash` 假红）。
2. **python 改写注入了一处多余引号**（`drmres2""`）⇒ `bash -n` 立刻报语法错。**修法**：`sed` 定点修 + 重跑 `bash -n`。
   ⇒ 这两条都属"自测只做 `bash -n` / 只跑正例"会漏网的族（同 `GOV-0842` 仪器缺陷 #4 的教训）。

---

## §3 与 L0 派单的逐条映射

| L0 要求 | 落点 |
|---|---|
| 1. DDX 选择 + 最小 `xorg.conf.d`（`AccelMethod glamor`/`DRI 3`/`PageFlip`/`TearFree`/`PrimaryGPU` 取舍） | `PLAYBOOK §1.3`（逐项取舍表，含"只写存在的选项"纪律） |
| 1'. 为什么不需要闭源 DDX（对照 `prepare_access` 等条款） | `PLAYBOOK §1.2`（4 条硬理由 + `prepare_access` 专条） |
| 2. 有序启停（`stop sddm → 验退净/卡释放 → insmod → 起 X`） | `PLAYBOOK §2` S1–S4（判据/期望/停手点）+ §2.2 禁止项 8 条 |
| 3. DRI3/PRIME 验收（`xdpyinfo`/`glxinfo -B`/`xrandr --listproviders`/`DRI_PRIME`） | `PLAYBOOK §3` V1–V10 + §3.4 假绿 6 条；`acceptance.sh --verify` 自动跑 |
| 4. 与 lsdc 的关系：两条拓扑 A/B + 各自配置与判据 | `PLAYBOOK §4.1/§4.2/§4.3`（含 `PrimaryGPU` 判据表） |
| 交付 `PLAYBOOK-DESKTOP-X.cn.md` / `acceptance.sh`（幂等、`--selftest` 过、ssh 一律 `-F /dev/null`）/ `RESULT.md` | ✅ 三件 + `stub-node.sh` + `SELFTEST-OUTPUT-acceptance.txt` |
| ⛔ 离线：不 ssh 节点 / 不改 `refs/**` / 不改 `dispatch.md` / 不 push | ✅（本轮**零 ssh**；只读文件） |

---

## §4 给 D2 的最短路径（我们的建议）

1. **先走拓扑 B**：`--preflight` → 有序 `stop/验净/modprobe/start` → `--verify --topology B`。
   它**不需要 xserver 补丁**（stock class `0x030000` 在位），也不需要闭源 DDX，也不需要 `dc=1`。
2. 若 `V4(b)`（`DRI_PRIME=1` 的 renderer）不命中 `Loongson LG110`，按 **V1 → V3 → V8** 的顺序定位：
   先确认 live DRI3（V1），再确认屏自身 renderer 与 CRTC（V3/V8），最后才怀疑 Mesa loader 没认到第二张卡。
3. 若走到"扫描出卡是 class `0x04`"的形态（拓扑 A），**先读** `raw/xlog.txt` 的 `outputclass=[…]` 与
   `modesetting_loaded=`：这直接回答"显式 `OutputClass` 能不能绕过 `ms_device_match` 的 PCI 检查"（§5 未判定 3）。

---

## §5 `【未判定】`清单（**执行前必读；每项都有就地验证命令**）

| # | 未判定项 | 就地验证 | 影响 |
|---|---|---|---|
| 1 | 扫描出卡在 X 眼里的 **DRM 名**（`loongson`? `lsdc`? `loongson-drm`?） | `sudo grep -aE 'Applying OutputClass\|loading driver' /var/log/Xorg.0.log` | `PLAYBOOK §1.3` 的 `MatchDriver` 写法；必要时并列多段 |
| 2 | 本机 `modesetting` 构建的**选项集**（`TearFree`/`kmsdev`/`DRI`/`PrimaryGPU`/`ShadowFB`） | `for o in …; do strings -a $F \| grep -cx "$o"; done`（`PLAYBOOK §1.4`） | 只写存在的选项；未知选项静默失效 = 假绿源 |
| 3 | **显式 `OutputClass Driver "modesetting"` 能否绕过 `ms_device_match` 的 PCI 检查**（拓扑 A 关键） | 看 `raw/xlog.txt` 的 `outputclass=[…]` + `modesetting_loaded=` | 决定拓扑 A 要不要打 `9eeb2aa4` 补丁 |
| 4 | `DRI_PRIME=1` 在本平台 Mesa loader 里**是否真选中 renderD128** | `PLAYBOOK §3.1` 的 (a)(b)(c) 三连跑 | 拓扑 B 的核心判据 |
| 5 | 拓扑 B 下 **glamor 用的 EGL 驱动**（系统 `kms_swrast` 还是别的） | `sudo grep -aE 'glamor X acceleration enabled\|glamor initialized' /var/log/Xorg.0.log` | 决定屏自身是否可 DRI3（V1） |

**另：范围外**（明确不判）——"画面正确"（tiling/stride/metadata 的最终代价）：本件只判
"我方 Mesa 是否真被载入/选用 + DRI3/PRIME 是否通"。厂商 TILED4 的 7680-vs-8192 每带错位 2048 B
（`runs/scratch/decl-timing/RESULT.md §4.4`）属**拓扑 A/厂商 DC** 的病；拓扑 B 走 `DRM_FORMAT_MOD_LINEAR`
（lg1xx 导出侧已置 LINEAR，`lsdc-adopt/PLAN-lsdc-v2.md §1.2`）**理论不经过**该几何，
但**必须在窗内用 `LG1XX_STRIDE_TRUTH=1` 实测确认**，⛔ 不许假设。
