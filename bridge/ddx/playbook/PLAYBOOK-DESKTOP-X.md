2026-09-12T20:22:47Z

# PLAYBOOK-DESKTOP-X — Route C 的 X / 用户态侧**可照跑清单**

> **席位**：`DDX-ROUTE-A`（L0 派单「收口」）。**本件离线写就**：⛔ 本席**不 ssh 节点**（D2 持 lane）、
> 未改 `refs/**`、未改 `dispatch.md`、未 push。执行者是 **D2**。
> **路线 C 定义**（L0）：**上游/开源 `lsdc`（DC）做显示 + 开源 `gsgpu` 做 3D + 我方 Mesa**，
> 靠 **DRI3/PRIME + tiling/stride/metadata** 接起来。
> **验收闸**：同目录 `acceptance.sh`（`--selftest` 已全绿，`SELFTEST-OUTPUT-*.txt`）。

**本件的证据边界（先说清）**：所有 `file:line` 均指工作区内**已存在**的文件；
`runs/scratch/desktop-route-a/evidence/**.txt` 是**本席上一单已落盘的节点只读实测原文**（离线可读，本轮未再 ssh）。
凡**未判定**的项，本件一律标 `【未判定】` 并给出**就地验证命令**，⛔ 不写成结论。

---

## §0 一页速览（执行者 5 分钟版）

```bash
# 0) 场景前能力探测（只读，20 s）
bash runs/scratch/ddx-route-a/acceptance.sh --preflight

# 1) 有序停桌面
sudo systemctl stop sddm
# 2) 验退净/释放（任一非空 ⇒ 停手）
pgrep -x Xorg; pgrep -x kwin_x11; pgrep -x plasmashell
sudo fuser -v /dev/dri/card0 /dev/dri/card1 2>&1

# 3) 载入 DC/开源模块（模块名由 D2 的 DC 变体决定；本件用 $DC_MODULE 占位）
sudo /usr/sbin/modprobe "$DC_MODULE"
sudo dmesg | tail -n 30; ls /sys/class/drm/; cat /proc/fb

# 4) 有序起 X
sudo systemctl start sddm          # ⛔ 不要 restart；先 stop→验净→start

# 5) 验收
bash runs/scratch/ddx-route-a/acceptance.sh --verify --topology B   # 我们大概率先走 B
```

**五条铁律**：① ⛔ **不 `pkill`/`kill -9` X**（用 `systemctl stop sddm`，否则 CRT C 与 GEM 句柄不释放）；
② ⛔ **不在 X 持卡时 `modprobe -r`**（血证：`STATE-20260912T1818Z.md §1`「Xorg 同时持 card0+card1 ⇒ `modprobe -r loonggpu` 做不了（refcount 1）」）；
③ ⛔ **不读 debugfs 的 `loonggpu_evict_vram`**（血证 `RESULT-P3-B2.md:107-122`：读它触发全 VRAM 驱逐 + 内核 WARN/BUG ⇒ 节点失联）；
④ ⛔ 不动 GRUB/cmdline/`dc=1`（用户令暂停，`dispatch.md §5.3 GOV-0830 ⑤`）；
⑤ 面板可能黑 ⇒ 交付里写"**已目视/无人确认**"，并写"**别断电、等 30 s、按复位**"（`dispatch.md §4 (c)`）。

---

## §1 DDX 选择：**在树 `modesetting` + `glamor`（MIT）**，⛔ 不用闭源 `loongson_drv.so`

### 1.1 现网到底在用什么（基线实测，原文可离线复核）

| 事实 | 原文锚 |
|---|---|
| 生效 DDX = `/usr/lib/xorg/modules/drivers/loongson_drv.so`，`OutputClass "LoongGPU" → loading driver: loongson` | `runs/scratch/desktop-route-a/evidence/10-nodeside-xorg-stack.txt:157-158` |
| `modesetting` **被载入过但被卸载**、只作 autoconfig 候选 1 | 同上 `:160-163,175-176` |
| `loongson(0): glamor disabled` / `loongson(G0): glamor disabled` | 同上 `:170,174` |
| `EXA Acceleration type: fake` / `Alloc Shadow FB` / `Create shadow of front buffer` | FULLCHAIN `evidence/30-rootlibs-ddx.txt:537,573-574` |
| `AIGLX: Screen 0 is not DRI2 capable` → `GLX: Initialized DRISWRAST GL provider for screen 0` | 同上 `:178-180` |
| live `xdpyinfo` **无 DRI3**（两次独立读） | FULLCHAIN `evidence/70-live-recheck.txt:5-36` |
| 我方 `libgallium-26.3.0-devel.so` 被**任何进程**映射 = **0** | FULLCHAIN `evidence/70-live-recheck.txt:47-49` |
| 厂商把 `AccelMethod` **钉死 `exa`** | `evidence/10-nodeside-xorg-stack.txt:120,129` |
| 厂商先**强制** `Driver "loongson"`（card0） | 同上 `:113-131` |

### 1.2 为什么不（再）用闭源 DDX —— **逐条对条款**

> 闭源件在本工作区**有源码**：`refs/xf86-video-loongson/src/`（下面行号全部可核）。

**(1) `prepare_access` 面：闭源的"加速"在活体上根本没生效。**
闭源件确实实现了 EXA 的 `PrepareAccess` 家族（`refs/xf86-video-loongson/src/gsgpu_exa.c:56-93`、
`etnaviv_exa.c:68-111`、`fake_exa.c:50-93` 是同一族注释与入口）。但**活体读数是 `EXA Acceleration type: fake`**
（FULLCHAIN `evidence/30-rootlibs-ddx.txt:537`）⇒ 走的是 `fake_exa_prepare_access`（`fake_exa.c:93`）
= **纯 CPU 访问**，没有任何 GPU 加速。**用 `modesetting`+glamor 是把这条 CPU 路换成 GPU blit 路。**

**(2) ⭐ 决定性：闭源件里 `glamor` 与 `DRI3` 是**互斥**的 —— 你不能同时要"加速 GLX 屏"和"客户端可共享的 DRI3"。**
- `driver.c:737-760`：`// first try glamor, then try EXA` —— **先试 glamor，glamor 成功就不再启用 EXA**
  （`if (try_enable_glamor(pScrn) == FALSE) { … pDrmMode->exa_enabled = try_enable_exa(pScrn); … }`）。
- `driver.c:1586`：`if (pDrmMode->exa_enabled && lsp->is_prime_supported) { … LS_DRI3_Init(pScreen, …) }`
  —— **DRI3 只在 `exa_enabled` 时初始化**。
- ⇒ **开 glamor ⇒ `exa_enabled==FALSE` ⇒ 永不 `LS_DRI3_Init`**；反之开 EXA(fake) 才有 DRI3 但没有 glamor。
  **这正是我们既要"屏出 DRI3"又要"GL 加速"时闭源件给不了的组合。** `modesetting` 两者都给
  （glamor `egl_init` + `dri3_screen_init`）。
  ⚠ 反过来说：若某次日志里既有 `glamor initialized` 又有 `Initializing extension DRI3`，**必须**按
  §3.4 假绿 F1 去核 live `xdpyinfo` —— 那两行可以同时出现而 DRI3 实际不可用（见 (4)）。

**(3) DRI3 的**设备名路由**把客户端引向扫描出卡，而不是我们的 3D 卡。**
- `dri3.c:55-84`：`open_client` → `open(pDrmode->dri3_device_name, O_RDWR|O_CLOEXEC)`。
- `dri3.c:363`：`pDrmMode->dri3_device_name = drmGetDeviceNameFromFd2(pDrmMode->fd);`
  —— 就是**该屏自己的 card fd**。
- `driver.c:1591-1597`：名字按芯片分支 `"lsdc"` / `"loongson-drm"` / `"loongson"` / `"gsgpu"`。
- ⇒ 生效屏是 lsdc（card1）时，交到客户端手里的是 **lsdc 的设备**，与我方 `gsgpu`/`lg1xx` **无关**。
  （拓扑 B 的正解是**客户端卸载**，见 §4.2；把 X 屏硬掰到我们的卡只在拓扑 A 才需要。）

**(4) 选项面窄、且被厂商配置钉死。**
`loongson_options.c:36-47` 的完整选项表 = `SWcursor` · `kmsdev` · `ShadowFB` · `AccelMethod` · `ExaType` ·
`PageFlip` · `ZaphodHeads` · `Atomic` · `Debug`
⇒ **没有 `TearFree`、没有 `DRI` 级别旋钮、没有 `PrimaryGPU`**（对比 `modesetting`：见 §2.2）。
且 `PageFlip` 默认 TRUE（`driver.c:777-781`：`xf86ReturnOptValBool(..., OPTION_PAGEFLIP, TRUE)` + 打印
`PageFlip %s enabled.`），而厂商 conf 把 `AccelMethod` 钉成 `exa`（`evidence/10-…:120,129`）
⇒ **glamor 从来没被允许**。

**(5) 额外闭源 ABI 面。** 闭源栈引入 `loongson_drv.so` + `libdrm_gsgpu.so.1.0.0` + 闭源
`libGLX_gsgpu.so.0`（FULLCHAIN `evidence/30-rootlibs-ddx.txt:10-18`）；历史上 GLX 段错误的 11/12 帧
就落在 `libglx.so` 路径（`RESULT-P3-B2.md §1 P-G2`：`libglx.so 含 LIBGL_DRIVERS_PATH ×1`）。
`modesetting` 是 **MIT、在树、随发行版 `xserver-xorg-core` 发布**（本轮实测：
`xserver-xorg-core 2:21.1.16-1.3.lnd.1+deb13u1`，`evidence/10-…:46`）⇒ 少一个闭源 ABI、少一次打包。

**⇒ 判词**：**DDX 用 `modesetting`；闭源 DDX 只在"对照臂"里保留**（`runs/scratch/desktop-route-a/` 的臂 C），
用来回答"哪条更省"。

### 1.3 最小 `xorg.conf.d`（**本件给出的就是最小集**）

```ini
# /etc/X11/xorg.conf.d/30-route-c.conf      ← 新增；⛔ 不改 /usr/share/X11/xorg.conf.d/20-*.conf
Section "OutputClass"
    Identifier      "ROUTE-C-modesetting-loongson"
    MatchDriver     "loongson"          # 扫描出卡的 DRM 名；【未判定】时按 §1.4 探测，多写几段即可
    Driver          "modesetting"
    Option          "AccelMethod" "glamor"
    Option          "PageFlip"    "true"
EndSection
```

**每一条的取舍（逐项）**：

| 选项 | 取值 | 为什么 | 依据 |
|---|---|---|---|
| `Driver "modesetting"` | 必填 | 停掉厂商的强制 `Driver "loongson"` | `evidence/10-…:113-131` |
| `AccelMethod "glamor"` | **必填** | 闭源 DDX 的 `try_enable_glamor` 只认字面 `"glamor"`，否则打 `glamor disabled` 并返回；`modesetting` 同名字段 | `refs/…/loongson_glamor.c:89-107` |
| `PageFlip "true"` | **保持 true（默认即是）** | `PageFlip=off` 会退回拷贝路径、抬高延迟、破坏 Present/DRI3 零拷贝 | `driver.c:777-781`；`modesetting` 默认 TRUE |
| `TearFree` | **⛔ 不要开** | 它会强制"影子/后缓冲 + vblank 回拷"，**主动放弃零拷贝 Present**、抬延迟 —— 正是我们要验的东西的反面。**且必须先确认该选项在本机 `modesetting` 里存在**（§2.2 的 `【未判定】`） | 见 §2.2 探测 |
| `DRI "3"` | **可选，默认不加** | 只在需要强制 DRI3 级别时加；**先探测选项是否存在** | §2.2 |
| `ShadowFB` | **⛔ 永不加** | 与 glamor 互斥地退回软件影子缓冲（L0 2026-09-13 明令） | L0 令；上游 `10-modeset.conf` 里的 `ShadowFB true` 是给无 glamor 场景的 |
| `PrimaryGPU "true"` | **默认不加** | 只在"X 服务器里出现 >1 个 provider 且主 provider 不是我们要的那张屏"时才用（厂商 `20-lsdc.conf:136-137` 就是这么用的）。拓扑 B 只有一张 X 屏 ⇒ **不需要** | `evidence/10-…:132-138`；§4.3 |
| `kmsdev "/dev/dri/cardN"` | **默认不加** | 只在 autoconfig 选错卡时用于钉死（上游 `10-modeset.conf` 用 `card0`） | `runs/scratch/net-recon/assets/loongarchlinux-extra-9eeb2aa/xorg-server__10-modeset.conf` |
| `GlxVendorLibrary` | **⛔ 不写** | 写了会让 X 去载**闭源** `libGLX_gsgpu.so.0`（厂商 20-*.conf 正是如此） | `evidence/10-…:119,128` |

### 1.4 现网 `modesetting` 的能力与"要不要打 X 补丁"（**决定性**）

- 本席实测（原文 `runs/scratch/desktop-route-a/evidence/20-nodeside-modesetting.txt`）：
  `modesetting_drv.so` sha `da0d1a87aab720d6d9e17deecf65c607a188492f12d7591368753f2262da9d5e` / 135,672 B；
  od 扫描 `000004000000ff00`（= 上游补丁加的 class `0x00040000` 项）**count = 0**；
  `000003000000ff00`（= stock 的 class `0x00030000` 项）**count = 1**；
  `/usr/share/X11/xorg.conf.d/10-modeset.conf` **ABSENT**。
- ⇒ **`9eeb2aa4` 的补丁未落地**（补丁与 PKGBUILD 逐字见
  `runs/scratch/net-recon/assets/loongarchlinux-extra-9eeb2aa/`：它做两件事 ——
  `ms_device_match[]` 增 class `0x00040000`，以及 `-D udev_kms=true`）。
- ⇒ **关键推论**：`0x00040000` 是 **Multimedia Video Controller** 类（7A25 GPU，实测
  `PCI_CLASS=40000`，`evidence/10-node-kms.txt` 一系）。**`0x00030000`（Display controller）的 stock 匹配仍然在位**
  ⇒ **只要扫描出卡是"显示类"设备（7A36 / lsdc / upstream loongson-drm），拓扑 B 就【不需要】任何 xserver 补丁**。
  补丁只在"要让 `modesetting` 去认领 class 0x04 的卡"（= 拓扑 A）时才需要。
- `【未判定】`：`modesetting` 本机构建里 `ShadowFB` / `TearFree` / `kmsdev` / `DRI` / `PrimaryGPU` 这几个选项名是否存在
  （上一轮 `strings … | sort -u | head -20` 被**截断**，不足以判定）。**就地验证（必做，在 §2.2/`acceptance.sh --preflight`）**：
  ```bash
  F=/usr/lib/xorg/modules/drivers/modesetting_drv.so
  for o in AccelMethod ShadowFB PageFlip TearFree kmsdev DRI PrimaryGPU ZaphodHeads VariableRefresh; do
    printf 'opt_%s_count=%s\n' "$o" "$(strings -a $F | grep -cx "$o")"
  done
  ```
  判读：`count≥1` = 该选项在本机构建里存在。**只有存在的选项才可写进 `xorg.conf.d`**（未知选项 X 会打
  `(WW) … Option "X" is not used`，静默失效 ⇒ 假绿来源之一）。

---

## §2 有序启停程序（**每一步的判据命令 + 期望输出 + 停手点**）

> 变量：`DC_MODULE` = D2 本次要载的开源 DC 模块名（由 DC 变体决定，本件不预设）；
> `TOPO` = `A|B`（§4）。所有步骤**串行**，任一步判据不满足 ⇒ **停手报 L0**，⛔ 不进下一步。

### S0 · 场景前只读探测（零风险）
```bash
bash runs/scratch/ddx-route-a/acceptance.sh --preflight
```
**期望**：`check=P3_drm_resources status=PASS`（libdrm 直读能拿到每卡 CRTC/connector 数）、
`check=P2_ddx_options status=PASS`、`check=P4_modesetting_scanout_class status=PASS`（stock `0x00030000` 在位）。
原始输出落 `accept/<UTC>/raw/{tools,drmres,ddx-opts}.txt`。
**停手点**：`P4` 不 PASS ⇒ 先搞清楚"扫描出卡是 class 0x03 还是 0x04"，再决定拓扑（§4）。

### S1 · 有序停桌面
```bash
sudo systemctl stop sddm
```
**期望**：命令 rc=0；`systemctl is-active sddm` = `inactive`。
⛔ **不要** `pkill -x Xorg` / `kill -9` / `systemctl restart sddm`（后者不是有序停；CRT C 与 GEM 句柄可能来不及释放）。

### S2 · 验 Xorg 退净 + 卡释放（**本程序的关键闸**）
```bash
pgrep -x Xorg; pgrep -x kwin_x11; pgrep -x plasmashell          # 期望：三行皆空（rc=1）
systemctl is-active sddm                                        # 期望：inactive
ls /tmp/.X11-unix/                                              # 期望：空（X0 已消失）
sudo fuser -v /dev/dri/card0 /dev/dri/card1 /dev/dri/renderD128 2>&1   # 期望：无任何 PID
```
**期望原文**：`fuser` 对每个节点**不列出任何 PID**（只有用户名列时视为无占用）。
**停手点**：任一 PID 仍在 ⇒ 等 **10 s** 复测；**再非空 ⇒ 停手报 L0**（⛔ 不上 `kill -9`、⛔ 不 `fuser -k`）。
> 依据：`lsdc-adopt/STATE-20260912T1818Z.md §1` —— Xorg 同时持 `card0`(loonggpu) 与 `card1`(lsdc)，
> `modprobe -r` 因 refcount=1 做不了 ⇒ **必须先让 X 退净**。

### S3 · 载入开源 DC / 模块
```bash
sudo /usr/sbin/modprobe "$DC_MODULE"
sudo dmesg | tail -n 30
ls /sys/class/drm/
cat /proc/fb
```
**期望**：
- `ls /sys/class/drm/` 出现目标卡的 `cardN` **且带 `cardN-<connector>`**（拓扑 B：扫描出卡的 `HDMI-A-*`；
  拓扑 A：DC 卡的 connector）；
- `/proc/fb` 出现对应 `drmfb`（基线为 `0 loongsondrmfb`，`FULLCHAIN evidence/10-node-kms.txt:53`）；
- `dmesg` 尾部**无** `Call Trace`/`Oops`/`GPU fault detected`/`[^a-zA-Z]BUG:`（⛔ 不带 `-i`，`GOV-0453`）。
**停手点**：connector 未出现 / `dmesg` 有 fault ⇒ **停手报 L0**（⛔ 不要为了"试一下"去 `modprobe -r` 或重启）。
**若 DC 未生效**：按 `STATE-20260912T1818Z.md §2` 的恢复配方（**顺序不可反**）：
```
sudo /usr/sbin/modprobe loongson        # ① 先让 lsdc 出屏
sudo systemctl restart sddm             # ② 再起桌面
```

### S4 · 有序起 X
```bash
sudo systemctl start sddm
# 等 ≤120 s：
for i in $(seq 1 60); do pgrep -x Xorg >/dev/null && pgrep -x kwin_x11 >/dev/null && break; sleep 2; done
env DISPLAY=:0 timeout 10 xdpyinfo >/dev/null && echo X_OK || echo X_BAD
```
**期望**：`Xorg` 与 `kwin_x11` 都起、`xdpyinfo` rc=0、`/tmp/.X11-unix/X0` 存在。
**停手点**：≤120 s 未回 ⇒ 按 **§2.1 掉线处置**。⛔ 不反复 `restart sddm`（每次 restart 都是一次非有序风险）。

### S5 · 验收
```bash
bash runs/scratch/ddx-route-a/acceptance.sh --verify --topology "$TOPO"
```
判词 `DDX_ACCEPT=PASS|FAIL:<check>|INVALID:<reason>`（§3）。

### 2.1 掉线处置（**有序**；与 `desktop-route-a` 的两段恢复同款）
```bash
sudo /usr/sbin/modprobe loongson         # ①
sudo systemctl restart sddm              # ②  （顺序不可反）
```
**判据**：`ls /sys/class/drm/` 出现 `cardN-HDMI-A-*`、`/proc/fb` 非空、`Xorg` 在跑、`/tmp/.X11-unix/X0` 存在、
`pgrep -c kwin_x11` = 1。
⚠ **面板可能黑且无人确认** ⇒ 交付里必须写"**已目视/无人确认**"，并写"**别断电、等 30 s、按复位**"。
**失败的最终兜底**：`bash runs/scratch/desktop-route-a/revert-route-a.sh --go`（删配置 + 一次 restart sddm，幂等）。

### 2.2 ⛔ 禁止项（照跑者必须遵守）
1. `pkill` / `kill -9` / `fuser -k` 打 X 或 kwin；2. 非有序 `restart`（应先 `stop`→验净→`start`）；
3. X 持卡时 `modprobe -r`；4. 读 debugfs `loonggpu_evict_vram`（血证：节点失联）；
5. 写 `GRUB`/cmdline/`dc=1`；6. 碰 `/lib/modules/**`、`~/.local/opt/lg1xx/**` 的在役件、`refs/**`、`runs/arms|baselines/**`；
7. 删 `runs/**`；8. push。

---

## §3 DRI3 / PRIME 验收（逐条：命令 → 期望原文 → 假绿识别）

> 全部由 `acceptance.sh --verify` 自动跑并把原始输出落 `accept/<UTC>/raw/**`；下表是人工复核版。

| # | 命令（节点侧） | 期望原文 | 假绿识别 |
|---|---|---|---|
| **V1** | `xdpyinfo \| grep -i dri3` | 出现 **`DRI3`** 扩展行（live；扩展列表里一条） | ⛔ **Xorg 日志里的 `(II) Initializing extension DRI3` 不算数**（F1：本机基线日志有这行而 live `xdpyinfo` **两次都不列 DRI3**，FULLCHAIN §1 已登记该矛盾） |
| **V2** | `xdpyinfo \| grep -i dri2` | `DRI2` 在位（兼容面） | 有 DRI2 不代表有 DRI3 |
| **V3** | `glxinfo -B`（**不带**我方 env） | 拓扑 B：`OpenGL renderer string:` 为软件（`llvmpipe`/`kms_swrast`/`softpipe`）**是允许的**；拓扑 A：必须含 `Loongson LG110` | ⛔ renderer 里含 `Mesa` 但**不含** `Loongson LG110` ⇒ 是**系统** Mesa（F3） |
| **V4** | `env LD_LIBRARY_PATH=<PFX> GBM_BACKENDS_PATH=<PFX>/gbm LIBGL_DRIVERS_PATH=<PFX>/dri MESA_LOADER_DRIVER_OVERRIDE=gsgpu DRI_PRIME=1 glxinfo -B` | `OpenGL renderer string: Loongson LG110 (7A2000 gsgpu)` | ⛔ 少任何一个 env、或落 `softpipe/llvmpipe` ⇒ FAIL（F4）。**必须与 V3 成对跑**，否则读数不可归因 |
| **V5** | `xrandr --listproviders` | 至少 `Providers: number : N` + 每行 `Provider … cap: …, … crtcs: … outputs: … associated providers: … name:<drv>` | ⛔ `number : 2` **不自动算过**：`Provider … name:gsgpu` 可能是**闭源 DDX** 自建的 provider（F2）⇒ 必须先过 V6 |
| **V6** | `sudo grep -c 'loongson_drv.so' /var/log/Xorg.0.log`；`sudo grep -c 'LoadModule: "modesetting"' …` | `loongson_drv.so` = **0** ∧ `modesetting` ≥1 | ⛔ 只看 `xrandr` 计数会漏掉"闭源 DDX 仍在" |
| **V7** | `xrandr --listproviders` 的 `cap:` 位 | 卸载/合流场景看 `Sink Output` / `Sink Offload` / `Source Output`；**我们的 3D 卡作为 render-only 时通常是 `Sink Output`**（只做 sink，不出图） | ⛔ 把 provider 的 `crtcs: 0 outputs: 0` 当成故障 —— **render-only 卡本来就 0/0**，这不是失败 |
| **V8** | libdrm 直读（`acceptance.sh` 内置 python3+ctypes） | 目标卡 `crtcs≥1` ∧ `connectors≥1`；render-only 卡 `crtcs=0 connectors=0` **正常** | ⛔ `connected`（sysfs）≠ 已被驱动；必须看 CRTC/connector 数与 `mode_set` 行（F5） |
| **V9** | `grep -c 'libgallium-26.3.0-devel' /proc/<kwin>/maps`；`grep -c 'libgallium-25.0.7' …`；`awk '/libgallium-26.3.0-devel/{print $1;exit}' /proc/<kwin>/maps` | 前者 ≥1、后者 = 0、映射行的 **inode/sha 与在役件锚一致** | ⛔ 只 grep 文件名不看 inode ⇒ 可能是别的副本（F6） |
| **V10** | `sudo dmesg \| tail -n 400` 的**锁内差分** | `GPU fault detected`/`GPU reset`/`ring timeout`/`soft lockup`/`cp hang`/`[^a-zA-Z]BUG:` 命中 **0** | ⛔ 整份 dmesg 扫会把开机噪声算进来；⛔ `grep -i "BUG:"` 会命中 `debug:`（`GOV-0453`） |

### 3.1 `DRI_PRIME` 用例（三条必须**成对**跑，否则不可归因）

```bash
E="LD_LIBRARY_PATH=<PFX> GBM_BACKENDS_PATH=<PFX>/gbm LIBGL_DRIVERS_PATH=<PFX>/dri MESA_LOADER_DRIVER_OVERRIDE=gsgpu"
env DISPLAY=:0 $E glxinfo -B                      # (a) 带前缀、不带 DRI_PRIME → 看"屏自身"的 renderer
env DISPLAY=:0 $E DRI_PRIME=1 glxinfo -B          # (b) 带前缀 + DRI_PRIME → 必须 = Loongson LG110
env DISPLAY=:0 DRI_PRIME=1 glxinfo -B             # (c) 不带前缀 + DRI_PRIME → 对照组（应仍系统件/软件）
```
**判读**：(b) 命中 `Loongson LG110` ∧ (a)/(c) 不命中 ⇒ **"桌面自己的 GL 走我方驱动"成立**（这是路线 C 的核心判据）。
**若 (b) 也落 `softpipe`**：说明 X 屏不可 DRI3 或 Mesa loader 没认到第二张卡 ⇒ 按 V1/V3 先修屏，再重跑；
**⛔ 不要**用 `xrandr --setprovideroffloadsink` 当作"必须过"的判据（它要求 DDX 建 RandR provider，
`modesetting` 不建；**DRI_PRIME 客户端路不依赖它**）。

### 3.2 `--selftest` 覆盖的负例与假绿（原文见 `SELFTEST-OUTPUT-acceptance.txt`）
`T1` 拓扑 B 正例 · `T2` **假绿 F1**（日志有 DRI3 / live 无 ⇒ 必 FAIL，且**不许 PASS**）·
`T3` **假绿 F2**（providers=2 但 `loongson_drv.so` 已载 ⇒ FAIL）· `T4` 客户端落 softpipe ⇒ FAIL ·
`T5` 显示掉线 ⇒ INVALID · `T6` 拓扑 A 正例 · `T7` preflight · `T8` ssh 必带 `-F /dev/null` + 无禁项 token。

---

## §4 与 lsdc 的关系：**两条拓扑**（我们大概率先走 B）

### 4.1 拓扑 A —— **DC 独占 cardN**（我们的卡自己出屏）
**形态**：开源 DC 在**同一张卡**上同时提供 connector/CRTC 与 3D（`dc` 生效 / DC 变体绑成 `card0`）。
**X 配置**：
```ini
Section "OutputClass"
    Identifier  "ROUTE-C-A"
    MatchDriver "gsgpu"          # 或 "loonggpu"；【未判定】时按 §1.4 探测后再定
    Driver      "modesetting"
    Option      "AccelMethod" "glamor"
    Option      "PageFlip"    "true"
EndSection
```
**X 环境**（必须注入，glamor 要在我方驱动上起 EGL）：
`LD_LIBRARY_PATH=<PFX>` · `LIBGL_DRIVERS_PATH=<PFX>/dri` · `GBM_BACKENDS_PATH=<PFX>/gbm` · `MESA_LOADER_DRIVER_OVERRIDE=gsgpu`
**是否需要 xserver 补丁**：若该卡 class = `0x040000` ⇒ 需要 `9eeb2aa4` 的 class 匹配**或**一条显式
`OutputClass Driver "modesetting"`。**【未判定】**：显式 OutputClass 是否足以绕过 `ms_device_match` 的 PCI 检查
（活体日志里 card0 已出现 `Matched modesetting as autoconfigured driver 1`，暗示平台设备走的是另一条匹配路径）
⇒ **这是拓扑 A 开窗后第一个要读的观测**（`accept/<UTC>/raw/xlog.txt` 的 `outputclass=[…]` + `modesetting_loaded=`）。
**验收**：V1 有 DRI3 ∧ V3(不带 env) 的 renderer = `Loongson LG110` ∧ V6 modesetting 载入且闭源 DDX 未载 ∧ V9 kwin 映射我方件 ∧ V10 无红线。
**风险**：`dc=0` 时该卡 `crtcs=0/connectors=0`（本席实测 `evidence/30-nodeside-drmres.txt`）⇒ **拓扑 A 在 `dc=0` 下结构上不成立**；必须先让 DC/变体真的给出 CRTC+connector（= D2 正在验的那一步）。

### 4.2 拓扑 B —— **lsdc 出屏 + gsgpu render-only**（**首选**；dc=0 下唯一可行形态）
**形态**：开源/上游 `lsdc`（显示类设备，class `0x030000`）由 **stock `modesetting`** 接管出屏；
我方 `gsgpu`/`lg1xx` 只在 **render node（renderD128）** 上跑 3D；两者靠 **DRI3 dmabuf** 交接。
**X 配置**：与 §1.3 相同（一段 `MatchDriver "loongson"`/`"lsdc"` → `modesetting` + glamor，⛔ 无 `ShadowFB`）。
**X 环境**：**⛔ 不给 X 注入我方前缀**。理由（**结构性**）：
`glamor` 用**该屏自己的 fd** 建 EGL（`refs/…/loongson_glamor.c:111` `pGlamor->egl_init(pScrn, lsp->fd)`），
而我方 winsys **只用被交给的 fd**（`src/driver/src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c:404`
`ws->fd = fcntl(fd, F_DUPFD_CLOEXEC, 0);`）⇒ 在 lsdc 的 fd 上强上我方驱动只会让 glamor 起不来。
⇒ **让 X 屏用系统 Mesa 的 `kms_swrast`/`llvmpipe` 做 glamor（软件但 DRI3-capable）**，GL 留给客户端卸载。
**合成器环境**（`~/.config/plasma-workspace/env/10-route-c.sh`）：
```sh
export LD_LIBRARY_PATH=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
export GBM_BACKENDS_PATH=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu/gbm
export LIBGL_DRIVERS_PATH=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu/dri
export MESA_LOADER_DRIVER_OVERRIDE=gsgpu
export DRI_PRIME=1
```
**验收**（与 A 的区别只在"谁该是我们的"）：
V1 有 DRI3 · **V3(不带 env) 允许软件** · **V4(b) 必须 = `Loongson LG110`** · V6 · V9 · V10。
**已知必须一起修的接口面**（L0 点名）：**tiling/stride/metadata**
—— glamor/PRIME 导入的 dmabuf 必须带 **`DRM_FORMAT_MOD_LINEAR`**，且 lsdc 侧 **stride % 256 == 0**
（手册 §20.2.8；1920×4 = 7680 = 30×256 ✅）；lg1xx 导出侧已置 LINEAR
（`lsdc-adopt/PLAN-lsdc-v2.md §1.2` 引 `refs/mesa-modern/src/gallium/drivers/lg1xx/lg1xx_screen.c:499-517`）。
⚠ 对**厂商 `loonggpu` 栈**另有一条独立阻塞：DC 侧 `ARRAY_MODE=2` 用 fb pitch 而写侧按 `16*pitch_el`
⇒ 7680 vs 8192 时**每带错位 2048 B**（`runs/scratch/decl-timing/RESULT.md §4.4`）
—— 这是**拓扑 A（厂商 DC 出屏）**的病；拓扑 B 走 **LINEAR**，**不经过**该 TILED4 几何（这点必须在窗内用
`LG1XX_STRIDE_TRUTH=1` + `[dbg-present]` 实测确认，⛔ 不要假设）。

### 4.3 `Option "PrimaryGPU"` 到底要不要？

| 情形 | 要不要 | 说明 |
|---|---|---|
| 拓扑 B（只有一张 X 屏） | **不要** | 没有第二个 X 屏可争 |
| 拓扑 A（DC 卡独自出屏） | **通常不要** | 单屏单设备 |
| 多 X 屏 / 多 providers 且主屏选错 | **要** | 写法见厂商 `20-lsdc.conf:132-138`（`MatchDriver "lsdc"` + `Option "PrimaryGPU" "true"`） |

判据：先跑 `xrandr --listproviders`；**只有**当它显示 >1 provider 且"我们想要的那张屏"不是主 provider 时才加。

---

## §5 一页纸：从零到判词的完整命令序列（拓扑 B）

```bash
cd <RETIRED-OLD-WORKSPACE>/lg110-work
bash runs/scratch/ddx-route-a/acceptance.sh --preflight                    # S0
# --- 配置面（一次性；幂等；回退见 §2.1）---
install -d /etc/X11/xorg.conf.d
sudo tee /etc/X11/xorg.conf.d/30-route-c.conf >/dev/null <<'EOF'
Section "OutputClass"
    Identifier  "ROUTE-C-modesetting-loongson"
    MatchDriver "loongson"
    Driver      "modesetting"
    Option      "AccelMethod" "glamor"
    Option      "PageFlip"    "true"
EndSection
EOF
install -d ~/.config/plasma-workspace/env
cat > ~/.config/plasma-workspace/env/10-route-c.sh <<'EOF'
export LD_LIBRARY_PATH=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
export GBM_BACKENDS_PATH=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu/gbm
export LIBGL_DRIVERS_PATH=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu/dri
export MESA_LOADER_DRIVER_OVERRIDE=gsgpu
export DRI_PRIME=1
EOF
# --- 有序停→验净→载 DC→起（§2 S1..S4）---
sudo systemctl stop sddm
pgrep -x Xorg; pgrep -x kwin_x11; sudo fuser -v /dev/dri/card0 /dev/dri/card1
sudo /usr/sbin/modprobe "$DC_MODULE" ; ls /sys/class/drm/ ; cat /proc/fb
sudo systemctl start sddm
# --- 验收 ---
bash runs/scratch/ddx-route-a/acceptance.sh --verify --topology B
```
**回退一命令**（只删我们新增的两个件 + 一次有序 restart）：
```bash
sudo rm -f /etc/X11/xorg.conf.d/30-route-c.conf ~/.config/plasma-workspace/env/10-route-c.sh
sudo systemctl stop sddm && sudo systemctl start sddm
```
（若走的是 `desktop-route-a` 的落地器，则用其自带的
`bash runs/scratch/desktop-route-a/revert-route-a.sh --go`，含逐件复核与两段恢复。）

---

## §6 本件的不确定项（**执行前必读**）

1. **扫描出卡在 X 眼里的 DRM 名**（`loongson`? `lsdc`? `loongson-drm`?）【未判定】——
   现网只证明 card0 被判为 `loonggpu`（`20-loonggpu.conf` 被应用）。⇒ §1.3 的 `MatchDriver` 需在窗内用
   `raw/xlog.txt` 的 `Applying OutputClass` 原文确认；必要时把多个 `MatchDriver` 段并列（只有匹配的生效）。
2. **`modesetting` 本机构建的选项集**（`TearFree`/`kmsdev`/`DRI`/`PrimaryGPU`）【未判定】⇒ §1.4 的探测命令必跑，
   **只写存在的选项**。
3. **拓扑 A 的"显式 OutputClass 能否绕过 `ms_device_match` PCI 检查"**【未判定】⇒ §4.1 已列为开窗首个观测。
4. **`DRI_PRIME=1` 在本平台的 Mesa loader 里是否真的选中 renderD128**【未判定】—— 这正是 V4 要测的。
5. **"画面正确"不在本件验收范围**：本件只判"我方 Mesa 是否真被载入/选用 + DRI3/PRIME 是否通"。
   像素正确性（tiling/stride/metadata 的最终代价）属另一席位的判据面。
