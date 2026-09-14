# T0-LG1XX-RENDER — 阶段1桌面下、单独用 lg1xx（硬件）渲已知图案，GPU 提交到底卡在哪一步

- **节点** `<user>@<testbed-node>` （ssh BatchMode）· **boot_id** `b61768a5-2e9f-4e17-a4c6-719d5dd8c0bc`
- **asof** `2026-09-14T20:03Z`（up 27748s+，**全程未 reboot / 未断电 / 未动桌面形态**）
- **桌面形态（全程未变）**：`drop-in`=`de06b108d9f47704552ee594371ef8993e3379811850bf3a7ba30d835e6c99db`
  · `desktop`=`534735e0df1e248406032ee55bbab329722e620559e9c2170d5f26d64014e453`（阶段1 llvmpipe）
  · 前缀 `libgallium-26.3.0-devel.so`=`8ed018f725a9b8dfdd5972672109717634207d108a0754e5c216232dcf30e2d3`（M-RA 在役件）
- **健康全程** `DZ=0`、`bug=oops=jobto=refusing=0`、`drm_debug=0`

---

## 0. 结论（三行制）

### ① renderer 是否真 lg1xx —— **是真 lg1xx**（不是 softpipe/llvmpipe）
- 离屏/设备 EGL 路径上 `GL_RENDERER=Loongson LG110 (7A2000 gsgpu)`，
  `GL_VERSION=OpenGL ES 2.0 Mesa 26.3.0-devel (git-86158b8c74)`，`[lg1xx] VM RESERVE_VMID 成功`。
- **证明**：`LD_DEBUG=libs` 逐字输出 loader 绑定的是 **前缀**
  `…/lg1xx/lib/loongarch64-linux-gnu/libgallium-26.3.0-devel.so`（sha `8ed018f7…`），
  `libEGL.so.1`/`libGLESv2.so.2` 也全部来自前缀（`LDDEBUG.sh` ③ 节）。
- ⚠ **窗口路径被 X server 强制成 softpipe（已查明，非结果）**：阶段1 的 X server 是 llvmpipe，
  它**持有窗口的 GLX 面** → 会话环境内 `glxinfo -B`（用户态前缀覆盖下）renderer=`softpipe`。
  eglinfo 同前缀下：`X11/GBM/Surfaceless`=softpipe，**`Device/DRM platform`=LG110 gsgpu**。
  ⇒ "在阶段1桌面里让 lg1xx 渲到窗口"**结构上不可能**（X server 定了 swrast），
  这正是任务要求先查明的"加载/选择路径"。测试 lg1xx 的正确入口 = **离屏/设备 EGL 路径**。

### ② 渲没渲出、布局对不对、unique_colors —— **GPU 渲出来了（多色），但默认FB路径布局错（y镜像）**
`LAB_PLATFORM=surfaceless LG1XX_NO_SUBMIT=0`（**真提交**）跑 `s4_scissor_min`（源 sha `2b176e2a…`，未改）：
- **臂 S4（默认FB 800×800）**：`unique_colors=2`（`000000` 600000 + `c86432`=(200,100,50) 橙色 40000 px = 6.25%）
  ⇒ **渲出了内容**（橙色 200×200 矩形**在**，非空帧）。但**几何错位**：
  PPM bbox `x[100..299] y[100..299]`，而 PPM 已 y 翻转 ⇒ **GL x=100..299（x 对）、GL y=500..699（y 镜像）**，
  请求 scissor 是 GL(100,100)-(299,299)。单点探针 `covered(200,200)=(0,0,0,255)` ⇒ `VERDICT=RED`。
  ⇒ **默认FB（≈被扫描面）路径 = 渲错（y 镜像）**，正是 B-14/B-17 记录的"互为镜像"。
- **臂 S4c（FBO 256×256）**：`unique_colors=2`（黑左半 + `4080bf`=(64,128,191) 右半 50%）
  bbox `x[128..256] y[0..255]` 正确，`covered(192,128)=(64,128,191,255)` ⇒ `VERDICT=GREEN`（**FBO 路径全对**）。
- **扫描桌面 FB（gsgpu-fbinfo）**：`tiling_info=0x0 array_mode=0(linear) pitch=7680(1920×4)` ⇒
  桌面仍 linear、健康、多色（dump 里 R/G/B 各异 = 桌面内容在），`analyze-layout` 对真实图像走 HEURISTIC（rc=1，设计如此），
  桌面形态**未变**。

### ③ 146/故障出现在哪一步 —— **本次真提交全程零新 146（41→41）**
- `journalctl -b -k`：`gpufault=41`、`fault146=41` **跑前跑后完全相同**，零新增；窗口内 `20:00-20:02Z` 无任何 GPU fault 行。
- DRAW 提交日志：`[lg1xx] DRAW[1/2] WAIT=status=0`、`fence BO seq 写回=N`、`[dbg-clear-submit] submit seq=N` ——
  **GPU 提交成功、fence 写回、无超时**；`glGetError=0x0`。
- ⇒ **146 不在普通 lg1xx 提交侧**：一条单独 lg1xx 客户机的真提交全程无 146。
  此前路 A 的 146（25→41）全部来自 **kwin_x11 首帧后自停**（pid 324523，已死），不是本实验进程。

### 可复算命令（一条）
```
ssh <user>@<testbed-node> 'env -i HOME=/home/lionude XDG_RUNTIME_DIR=/run/user/1000 PATH=/usr/bin:/bin \
  LD_LIBRARY_PATH=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu \
  GBM_BACKENDS_PATH=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu/gbm \
  LIBGL_DRIVERS_PATH=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu/dri \
  MESA_LOADER_DRIVER_OVERRIDE=gsgpu \
  __EGL_VENDOR_LIBRARY_DIRS=/home/lionude/.local/opt/lg1xx/glvnd/egl_vendor.d \
  __GLX_VENDOR_LIBRARY_NAME=lg1xx \
  LAB_PLATFORM=surfaceless LG1XX_NO_SUBMIT=0 \
  timeout 90 /tmp/lg1xx-exp/s4_scissor_min --out /tmp/lg1xx-exp/out/lg1xx-render'
# 146 增量（跑前跑后各一次，应 41→41）：
#   sudo -n journalctl -b -k | grep -c "GPU fault detected"
```

---

## 1. 只读门（读 README→RULES→BOARD 后）
- 桌面两件 sha 如上（阶段1），`DZ=0`、`bug=oops=jobto=refusing=0`、`drm_debug=0`、`gpufault=41`（全为路 A kwin 旧值）。

## 2. 加载/选择路径查明（不是把 softpipe 当结果）
- 会话环境取 DISPLAY/XAUTHORITY（systemd --user manager），前缀键显式覆盖：
  `glxinfo -B` → `renderer=softpipe`（窗口/GLX 路径，X server 强制 swrast）；
  `eglinfo -B`（同前缀）→ 仅 **Device/DRM platform** 报 `Loongson LG110 (7A2000 gsgpu)`。
- 结论：阶段1 桌面下窗口 GLX 无法给硬件；**测 lg1xx 必须走离屏/设备 EGL 路径**（已执行）。

## 3. 判决实验（surfaceless 真提交）
- 源 = B-17 `s4_scissor_min.b17.c`，sha `2b176e2ae7117aa210661d92ff932f608ddb3270e0454dd6e8a3db0f0f2a97b2`（**未改判据**）。
- 节点原生编译（B-17 配方）：`gcc -O2 -o s4_scissor_min s4_scissor_min.c -I…/sysroot/usr/include -L… -lX11 -ldl -lm -lEGL -lGLESv2`
  ⇒ 产 `s4_scissor_min` sha `632f4c7e199fc7ddc8afd955bc0dbdc2565f9aaabe36fe2b51336bab27c65154`（LoongArch ELF）。
- 运行 env 及结果见 §0；`LG1XX_NO_SUBMIT=0`（真提交）。

## 4. 产物 / sha
| 件 | sha256 |
|---|---|
| `ppms/lg1xx-render.S4.ppm`（800×800，default-FB） | `046faf93589a2ff5bf5c9ba75b0f67d5fc45925e366051e5536232bb01ff7845` |
| `ppms/lg1xx-render.S4c.ppm`（256×256，FBO） | `e860e0ec876d71aa6db6e5dc286716cfeec1544aa2ba5aeb340c27fcdc34b15b` |
| 源 `s4_scissor_min.b17.c` | `2b176e2ae7117aa210661d92ff932f608ddb3270e0454dd6e8a3db0f0f2a97b2` |
| 编译件 `s4_scissor_min` | `632f4c7e199fc7ddc8afd955bc0dbdc2565f9aaabe36fe2b51336bab27c65154` |
| `analyze-layout`（LAYOUT-ORACLE 原样） | `f8d9d918e6ee247762b3c8bb7d50035330464c14304d26aa8f5f258a54f50eec` |
| 扫描FB dump `out/scanned-fb.dump` | `6ac20c8542a666c6bd7b32f721c1b3de46594d8aea9c1a00a377266dc8dc19f0` |

- 扫描桌面 FB：`tiling_info=0x0 / array_mode=0 / pitch=7680 / modifier=0x0`（linear，阶段1 健康，未变）。

## 5. 收尾
- 实验进程（surfaceless 离屏）逐一自终，无残留；桌面两件 sha / 前缀 sha / `DZ=0` / `gpufault=41` / `bug=oops=jobto=refusing=0` / `drm_debug=0` 全部未变。
- 全程未 reboot / 未断电 / 未动桌面形态 / 未碰 gsgpu_test_*、gpu_recover、modinfo、pkill -f、git。
