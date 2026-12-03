# demos/ — 真机验证工具与演示

三个自包含 C 文件（零依赖源码树，普通 gcc 即可编译）+ 证据图像。全部经过 2026-09-15 真机跑验证。

## 为什么需要绕行（背景）

测试台桌面 X 跑在 llvmpipe 上，**X11-EGL 客户端被强制回退 softpipe**（stderr 实证：

```
MESA-EGL: warning: DRI3 error: Could not get DRI3 device
```

）——这不是环境变量问题，是 X 侧无 DRI3 的硬边界。LG110 硬件只有 **EGL surfaceless/device 平台**可达。三个工具都走 surfaceless 通道。

## GLSHIM.c — 把现成 X11-EGL 应用架上 GPU（通用钥匙）

**目的**：发行版自带的 glmark2-es2 等二进制（不重新编译）原地用 LG110 硬件渲染，并把画面回填到 X 窗口肉眼可见。

**原理**（v4+，实测关键）：glmark2 只链接 libX11，**全部 EGL 入口运行时 `dlsym` 获取**——纯导出符号拦截（LD_PRELOAD 定义同名函数）无效，必须**拦截 `dlsym` 本身**：

```
dlsym("eglGetPlatformDisplay")   → 重定向 EGL_PLATFORM_SURFACELESS_MESA (0x31DD)
dlsym("eglChooseConfig")         → SURFACE_TYPE 追加 PBUFFER 位（surfaceless 只有 pbuffer 配置）
dlsym("eglCreateWindowSurface")  → eglCreatePbufferSurface(W,H)，同时记住 X11 Window
dlsym("eglSwapBuffers")          → glFinish + glReadPixels → XPutImage 回填窗口
dlsym("XGetVisualInfo")          → surfaceless 无原生 visual，空命中时兜底 X 默认 visual
```

**编译**：

```bash
gcc -O2 -shared -fPIC -o glshim.so GLSHIM.c -ldl
# X 符号在宿主进程内解析（glmark2 已链 libX11），无需 -lX11
```

**运行**（lg1xx 前缀 env 就绪后）：

```bash
DISPLAY=:0 LD_PRELOAD=$PWD/glshim.so \
  GLSHIM_W=800 GLSHIM_H=600 GLSHIM_SHOW=1 GLSHIM_EVERY=2 \
  GLSHIM_VERIFY=1 GLSHIM_VEVERY=20 \
  glmark2-es2 --size 800x600
```

**环境变量**：

| 变量 | 默认 | 作用 |
|---|---|---|
| `GLSHIM_W/H` | 800/600 | pbuffer 尺寸 |
| `GLSHIM_SHOW` | 0 | 1=每次 swap 后回填 X 窗口（肉眼可见） |
| `GLSHIM_EVERY` | 2 | 每 N 帧回填一次 |
| `GLSHIM_VERIFY` | 0 | 1=XPutImage 后 XGetImage 逐像素回读比对（X 无责自证） |
| `GLSHIM_DUMP` | – | 把发往 X 的字节落盘为 PPM（`GLSHIM_DUMP_AT` 帧号） |

**预期输出**（真跑实录）：

```
GL_VENDOR:   Mesa
GL_RENDERER: Loongson LG110 (7A2000 gsgpu)     ← 硬件命中
GL_VERSION:  OpenGL ES 2.0 Mesa 26.3.0-devel (git-86158b8c74)
[glshim] XVERIFY frame=6 diffs=0 ok=1 bad=0    ← X 1:1 无损
FPS: 186 / 206 / 127 …（softpipe 同机 36/22/19，约 5–6×）
```

已知的画面缺陷（Y 镜像/黑带/纹理）属驱动层，见根目录 `KNOWN-ISSUES.md`。

## CORNER.c — Y 镜像来源判别器

**目的**：一次运行判定 y 镜像发生在哪一层。双臂设计：

- **臂 A** 默认 FB 800×800：下半红/上半蓝 → 在 GL(0,0)/(0,399)/(0,799) 直接 `glReadPixels` 探针（不经 PPM 翻转）；
- **臂 B** FBO 256×256：同图案对照。

**判读**（真跑实测）：

```
A GL(0,0)=(50,50,200)   ← 期望红，得蓝：默认 FB 该面读回坐标含 y 反转
A GL(0,799)=(200,50,50) ← 期望蓝，得红
B GL(0,0)=(200,50,50)   ← FBO 正确
```

⇒ 镜像在默认 FB surface 的坐标变换层（R3 形态），readPixels 通用层无责（FBO 自身正确）。

## SHOW.c — 最小可见搬运客户端（第一版演示）

不依赖 glmark2：surfaceless 渲「下半红/上半蓝」两标 → 整幅回读 → X11 开窗 `XPutImage`。用于最小复现链路。注意：因 KI-1，早期真跑显示全窗单色/空白属预期缺陷。

## images/

| 图 | 说明 |
|---|---|
| `S4-defaultFB-y-mirror.png` | 800×800 默认 FB：请求红块在下，实际出现在上（Y 镜像判据图） |
| `S4c-FBO-correct.png` | 同 harness 的 FBO 对照：完全正确（GREEN） |
| `sent-to-X-build-scene.png` | glmark2 [build]（马）场景：GPU 实际产出（黑带 + 倒立模型可见） |
| `sent-to-X-texture-scene.png` | [texture]（板条箱）场景：GPU 实际产出 |
| `window-capture-live.png` | X 窗口活动抓帧 |

`sent-to-X-*` 即 GLSHIM `GLSHIM_DUMP` 落盘的「发往 X 前的原字节」——黑带/倒立在 GPU 输出端就已存在，与 X 无关（另有 XVERIFY 147/147 佐证）。

## 文档

- `RESULT-T0.cn.md` — T0 任务三行式结论文档（离屏真提交 + 146 首轮结论）
- `SHOW-GLMARK2.cn.md` — glmark2 硬件真跑全证据（时间线、146 归因、X 判定、sha 清单）

## 环境要求（跑 GLSHIM）

- LG110/7A2000，内核带开源 gsgpu
- lg1xx 前缀库就绪（`LD_LIBRARY_PATH`+`__EGL_VENDOR_LIBRARY_DIRS`+`MESA_LOADER_DRIVER_OVERRIDE=gsgpu` 等，参照 `RESULT-T0.cn.md` 的复算命令）
- 任何 X 桌面（回填窗口用；X 本身用什么驱动无关紧要）
