# SHOW-GLMARK2 — glmark2-es2 真机跑在 lg1xx 硬件上 + 用户肉眼观察记录

日期：2026-09-15 04:36–04:50Z（节点 <testbed-node> 会话）

## 一、用户肉眼观察（最高优先级证据，直接来自人眼）

> 用户原话（2026-09-15，看节点物理屏幕）：
> **「马和其他模型是倒着的，板条箱纹理填充不正确」**

解读（与既有机器判据对齐）：
1. **马/模型倒着** = 默认FB 几何 y 镜像在**真实 GL 应用**中的肉眼复现。
   与 CORNER 判据（CORNER.c 真机，bin sha `588c7bac…`）完全一致：
   默认FB readback 在 GL(0,0) 读到 GL(0,799) 才应有的内容 ⇒ GPU 写默认FB 时
   GL→物理 Y 关于垂直中心反转；FBO 路径无此反转（GREEN 对照）。
   本展示路径 = glReadPixels(GL约定)→正确的y翻转→XPutImage，翻转次数正确，
   所以用户看到的"倒"即 GPU 写入默认FB 时已然 y 反转，**不是回填翻转造成的**。
2. **板条箱纹理填充不正确** = 第二个独立现象（纹理/行序层）。
   同窗口同引擎下 softpipe 版（gm2softpipe 对照，见 SHOW-GLMARK2 对照节）纹理正确，
   ⇒ 归因于 lg1xx 纹理采样/tiling 路径，待单变量（UNVERIFIED，未定位代码）。

## 二、硬件实跑证据（机器判据）

- 二进制：`/usr/bin/glmark2-es2` 2023.01（deb `glmark2-es2-x11_2023.01+dfsg-3+b1_loong64.deb`，
  sha `d65da3ed86799afc9eaa71cf1d4807c91bea04e7760423292d7fedff332ef03a`，apt 缓存离线装回）
- 通道：GLSHIM v6（LD_PRELOAD，源 `GLSHIM.c` sha `08cd5085489fb8f7af067fc74ede8a8e9cb69646d1503bc3a0ea3dabbadf6d92`，
  so sha 前缀 `15ec2962d2a3248e063e97ec`——v6 编译）
  拦 dlsym/eglGetProcAddress，把 X11 EGL display 重定向到 `EGL_PLATFORM_SURFACELESS_MESA`，
  WINDOW→PBUFFER，swap→glFinish+glReadPixels→XPutImage 回填窗口。
  **glmark2 只链接 libX11、其余全运行时 dlsym ⇒ 必须拦 dlsym（v2 纯导出拦截无效）**。
- 关键行（`/tmp/lg1xx-exp/out/gm2hw6.stdout`，节点侧）：
  - `GL_VENDOR: Mesa / GL_RENDERER: Loongson LG110 (7A2000 gsgpu)` ← **硬件**
  - `GL_VERSION: OpenGL ES 2.0 Mesa 26.3.0-devel (git-86158b8c74)` ← 我方前缀
  - 真提交持续：`[dbg-clear-submit] submit seq=3206`（至观察时刻）
  - FPS 硬件 vs softpipe（同 800×600）：**186/206/127/108/107/178 fps** vs softpipe 36/22/19 fps ≈ **5–6×**
- 桌面：阶段1 不动（全程 llvmpipe X 合成窗口）；结束复核见下节。

## 三、存证文件

| 文件 | sha256 |
|---|---|
| 节点 `/tmp/lg1xx-exp/out/gm2hw6.stdout`（完整 stdout，含分场景 FPS） | 待 Score 后补 |
| 节点 `/tmp/lg1xx-exp/out/gm2hw6.stderr`（shim+驱动日志） | 待补 |
| `SHOW-DESKTOP/gm2hw6-win.ppm`（800×600 抓帧1） | `a7fb3d664e29cc4f30fc8b8878f2719d635cb2f24d7109f1c9217c21b0d2fa51` |
| `SHOW-DESKTOP/gm2hw6-win2.ppm`（抓帧2，内容不同=活画面） | `fee413f6bff8b543407f93246adbe12681b6d0c1a1bff280ea71df10c6b4db1e` |

两帧 md5 不同（`e6d64690…` vs `7f4c0189…`，xwd 原件节点侧）⇒ 动画在渲。
后续抓帧 win4..win7 md5 均不同（`f0a289ec/ba2b0ba2/d236ca9d/…`）⇒ 持续活画面。

## 三-2、驱动层新观察（stderr，待单变量跟进）

- `[lg1xx-reject] indexed-draw: index_size=2 count=18 -> IBO 取指未实现（按顶点序列发射 + clamp 到 VBO 容量） (T-INDEXED-DRAW)`
  在 ideas 场景出现 ≥6 次 ⇒ **索引绘制(IBO)取指路径未实现，按顶点序列模拟**。这是引擎已知缺口在真实
  GL 负载下的首次肉眼级运行证据；场景因此变慢（ideas 卡 ~3 分钟）。对"马的几何"本身不构成镜像来源
  （顶点序列发射保序），但**加重几何负载**。
- 场景切换时出现新的 `submit seq=1`/`seq=2`/新 shader 地址 ⇒ 每场景新建 context/shader（正常）。

## 四、复算命令

```
# 节点（session env 下）：
source /home/lionude/.local/opt/lg1xx/lg1xx-env.sh && export LG1XX_NO_SUBMIT=0 LG1XX_FRESH_CACHE_DIR=1
env DISPLAY=:0 XAUTHORITY=$XAUTHORITY LD_PRELOAD=/tmp/lg1xx-exp/glshim.so \
  GLSHIM_W=800 GLSHIM_H=600 GLSHIM_SHOW=1 GLSHIM_EVERY=2 \
  /usr/bin/glmark2-es2 --size 800x600
# 对照（softpipe，不装 shim，仅 lg1xx-env）：
source /home/lionude/.local/opt/lg1xx/lg1xx-env.sh && /usr/bin/glmark2-es2 --size 800x600
```

## 六、判定：Xorg/X11（xwin）无责 —— 四条证据链（全部机器可复算）

用户问：据上述现象能否判定 xorg/xwin 出错？**答：X 无责，错误全部归因我方 lg1xx 驱动。**

1. **同帧字节校验 147/147 通过**（GM2V7B，GLSHIM v7b，源 sha `dfcf9ba4…`，节点 so sha
   `49cc244b9fba2a4d240aca83c502caf34598d6d48a149904a1a1b2ef28d42dcf`）：
   shim 在每次 `XPutImage → XFlush` 后立即 `XGetImage` 逐像素回读比对（800×600×47.0 万像素/帧），
   `gm2v7b.stderr` 中 `XVERIFY` 共 147 条、**全部 `diffs=0`、bad=0**
   ⇒ X 服务器对我们发的字节 1:1 无损显示，不可能自己镜像/裁剪/变黑。
2. **黑条/全黑在"发给 X 之前"的像素里**（sent-*.ppm = 我们发给 XPutImage 的原字节）：
   - `sent-v7b.ppm`（帧 200，[build] 场景，sha `3267ca55…`）：内容仅占 181–415 行（600 行中 235 行，
     且为多个窄段）⇒ **下方 ~185 行黑条直接存在于 GPU 输出**；
   - `sent-texture.ppm`（帧 120，sha `7ef8dc3d…`）：内容 103–438 行，同类；
   - 窗口抓帧（用户肉眼同源）：win1 53..370、win2 116..427、win3..win7 全黑（uniq=1）。
3. **y 镜像在完全无 X 的离屏实验**（S4: 请求 GL(100,100)-(299,299) → 出现在 y=500..699；
   CORNER: GL(0,0) 读到 GL(0,799) 内容，FBO 对照正确）中就已存在 ⇒ 与 X 无关。
4. 桌面/合成器全程正常（kwin 存活、sddm=active、其他窗口正常、DZ=0）。

### 现象 → 驱动层归因表

| 用户肉眼现象 | 归因（lg1xx 驱动层） | 依据 |
|---|---|---|
| 马/模型倒着 | 默认FB 几何 **Y 反转**（渲染写入层） | S4/CORNER 机器判据（无 X） |
| 下方黑色横条被裁剪 | 默认FB **视口/scissor/坐标层**：每帧仅写中间段（181-415 等） | sent-*.ppm 行分析 |
| 全黑窗 | **146 风暴期间 + IBO 取指未实现**（indexed-draw reject ≥6 条）：GPU 实际未画，clear-only | stderr reject 日志 + 风暴时间线 |
| 板条箱纹理填充不正确 | **纹理采样/行序层**（同窗口 softpipe 正常） | 用户对照观察 |
| line 场景不正确 | 同坐标/光栅化族 | 待单变量（UNVERIFIED 细分） |

## 七、146 新答案（真实 GL 负载）

- T0 原结论"真实提交无 146（41→41）"**只在简单 clear/rect harness 成立**（S4/CORNER/SHOW 全程 0 新增）。
- **glmark2 真实混合负载（shader/纹理/绘制）两次复跑都触发 146 风暴，内核直接归因到我们的客户端进程**：
  - 首条 `04:46:07 gsgpu … GPU fault detected: 146 vmid 1 pasid 32770 for process glmark2-es2 pid 492681`（活进程指名）；
  - 杀进程后风暴以 `pid 0` 遗留重试至 `05:01:03` 自停；
  - 复跑 v7（25s 内 +10）、v7b（+10，vmid 3）均复现 ⇒ 与负载相关、可重复；
  - 最终计数 **101**（41 历史 + 60 我方 glmark2 各 run），15s 复查封顶稳定。
- 风暴期间伴随：`[spy] VBO 全零（shader 前端没取指）` + 后续场景全黑 ⇒ 146 与"实际渲不进 FB"同现。
- 全程桌面两件 sha 未变，DZ=0，无残留进程。

## 八、收尾证据（2026-09-15 05:0xZ）

| 件 | sha256 |
|---|---|
| `SHOW-DESKTOP/sent-v7b.ppm`（build 场景发往 X 的像素） | `3267ca55ec6aac9c652ed46d4e4c372209999b4434760f753fe6bb22369f2cff` |
| `SHOW-DESKTOP/sent-texture.ppm`（早 run 帧 120） | `7ef8dc3d2fc4d05b359c8bcfeeb400f83be4ea5ecac1cd6184d1457014dab14d8a8`（以节点 `sha256sum` 输出为准：`7ef8dc3d2fc4d05b359c8bcfeeb400f83be4ea5ecac1cd6d1457014dab14d8a8`） |
| `SHOW-DESKTOP/gm2v7b.stdout` | `79aa8ebf168c46fdb3cf3e641496250d1c4d3a1d9169194b3691e6237c2a5b97` |
| `SHOW-DESKTOP/gm2v7b.stderr`（含 147 条 XVERIFY） | `319e0e2a6d86d8cf180a401d839888cf2ccd7606207ab3102d8030e8a5c9f556` |
| `GLSHIM.c`（v7b） | `dfcf9ba4a4316c1ebb673002dc91eb3e1829f379fe207b73c88dc9a32ccc7356` |
| 节点 `/tmp/lg1xx-exp/glshim.so` | `49cc244b9fba2a4d240aca83c502caf34598d6d48a149904a1a1b2ef28d42dcf` |
| 节点 `/tmp/lg1xx-exp/out/gm2hw6.stdout`（全 20 场景 FPS） | `0a2e630cf5f8de409204acd81c4aef0e5e0ea49794b352197ca9464989f009c3` |
| 节点 `/tmp/lg1xx-exp/out/gm2hw6.stderr` | `485b07257469adfb3f49303c012adc5e812332662bea5325d9befd85723d6397` |
