# demos/: real-hardware verification tools and demos
> English translation of [README.cn.md](README.cn.md), the Chinese original. If they differ, the original wins.

Three self-contained C files (zero dependency on the source tree, plain gcc compiles them) + evidence images. All verified by real-hardware runs on 2026-09-15.

## Why a workaround is needed (background)

On the test bench the desktop X runs on llvmpipe, and **X11-EGL clients are forced to fall back to softpipe** (stderr evidence:

```
MESA-EGL: warning: DRI3 error: Could not get DRI3 device
```

). This is not an environment variable problem. It is the hard boundary of X having no DRI3. LG110 hardware is only reachable through the **EGL surfaceless/device platform**. All three tools use the surfaceless path.

## GLSHIM.c: put off-the-shelf X11-EGL applications onto the GPU (the universal key)

**Purpose**: make distribution binaries such as glmark2-es2 (without recompiling) render in place on LG110 hardware, and copy the image back into the X window so it is visible to the eye.

**How it works** (v4+, the key finding from measurement): glmark2 links only libX11 and **obtains every EGL entry point at runtime via `dlsym`**. Plain exported-symbol interception (LD_PRELOAD defining functions of the same name) does not work. You must **intercept `dlsym` itself**:

```
dlsym("eglGetPlatformDisplay")   → redirect to EGL_PLATFORM_SURFACELESS_MESA (0x31DD)
dlsym("eglChooseConfig")         → add the PBUFFER bit to SURFACE_TYPE (surfaceless only has pbuffer configs)
dlsym("eglCreateWindowSurface")  → eglCreatePbufferSurface(W,H), and remember the X11 Window
dlsym("eglSwapBuffers")          → glFinish + glReadPixels → XPutImage copies back into the window
dlsym("XGetVisualInfo")          → surfaceless has no native visual, fall back to the X default visual on an empty match
```

**Build**:

```bash
gcc -O2 -shared -fPIC -o glshim.so GLSHIM.c -ldl
# X symbols resolve inside the host process (glmark2 already links libX11), no -lX11 needed
```

**Run** (after the lg1xx prefix env is ready):

```bash
DISPLAY=:0 LD_PRELOAD=$PWD/glshim.so \
  GLSHIM_W=800 GLSHIM_H=600 GLSHIM_SHOW=1 GLSHIM_EVERY=2 \
  GLSHIM_VERIFY=1 GLSHIM_VEVERY=20 \
  glmark2-es2 --size 800x600
```

**Environment variables**:

| Variable | Default | Effect |
|---|---|---|
| `GLSHIM_W/H` | 800/600 | pbuffer size |
| `GLSHIM_SHOW` | 0 | 1 = copy back into the X window after every swap (visible to the eye) |
| `GLSHIM_EVERY` | 2 | Copy back once every N frames |
| `GLSHIM_VERIFY` | 0 | 1 = after XPutImage, read back with XGetImage and compare pixel by pixel (self-proof that X is not at fault) |
| `GLSHIM_DUMP` | – | Write the bytes sent to X to disk as PPM (frame number `GLSHIM_DUMP_AT`) |

**Expected output** (real run record):

```
GL_VENDOR:   Mesa
GL_RENDERER: Loongson LG110 (7A2000 gsgpu)     ← hardware hit
GL_VERSION:  OpenGL ES 2.0 Mesa 26.3.0-devel (git-86158b8c74)
[glshim] XVERIFY frame=6 diffs=0 ok=1 bad=0    ← X 1:1 lossless
FPS: 186 / 206 / 127 … (softpipe on the same machine 36/22/19, about 5–6×)
```

The known image defects (Y mirror / black bands / textures) belong to the driver layer, see `KNOWN-ISSUES.md` in the repo root.

## CORNER.c: Y-mirror source discriminator

**Purpose**: determine in one run which layer the y mirror happens in. Two-arm design:

- **Arm A** default FB 800×800: bottom half red / top half blue → probe directly with `glReadPixels` at GL(0,0)/(0,399)/(0,799) (no PPM flip involved).
- **Arm B** FBO 256×256: same pattern as a control.

**Reading** (measured in a real run):

```
A GL(0,0)=(50,50,200)   ← expected red, got blue: readback coordinates on the default FB surface include a y flip
A GL(0,799)=(200,50,50) ← expected blue, got red
B GL(0,0)=(200,50,50)   ← FBO correct
```

⇒ The mirror is in the coordinate transform layer of the default FB surface (R3 form). The generic readPixels layer is not at fault (the FBO itself is correct).

## SHOW.c: minimal visible copy client (first-version demo)

Does not depend on glmark2: renders two markers "bottom half red / top half blue" surfaceless → reads back the whole frame → opens an X11 window and does `XPutImage`. Used to reproduce the chain minimally. Note: because of KI-1, early real runs showing the whole window in a single color / blank are an expected defect.

## images/

| Image | Description |
|---|---|
| `S4-defaultFB-y-mirror.png` | 800×800 default FB: the red block requested at the bottom actually appears at the top (Y-mirror criterion image) |
| `S4c-FBO-correct.png` | FBO control from the same harness: fully correct (GREEN) |
| `sent-to-X-build-scene.png` | glmark2 [build] (horse) scene: actual GPU output (black bands + upside-down model visible) |
| `sent-to-X-texture-scene.png` | [texture] (crate) scene: actual GPU output |
| `window-capture-live.png` | Live frame capture of the X window |

`sent-to-X-*` are the "raw bytes before being sent to X" written to disk by GLSHIM `GLSHIM_DUMP`: the black bands / upside-down image already exist at the GPU output and have nothing to do with X (further supported by XVERIFY 147/147).

## Documents

- `RESULT-T0.cn.md`: T0 task three-line conclusion document (real offscreen submission + first-round conclusion on 146)
- `SHOW-GLMARK2.cn.md`: full evidence of glmark2 real hardware runs (timeline, 146 attribution, X verdict, sha list)

## Requirements (to run GLSHIM)

- LG110/7A2000, kernel with the open-source gsgpu
- lg1xx prefix libraries ready (`LD_LIBRARY_PATH`+`__EGL_VENDOR_LIBRARY_DIRS`+`MESA_LOADER_DRIVER_OVERRIDE=gsgpu` etc., see the reproduce commands in `RESULT-T0.cn.md`)
- Any X desktop (for the copy-back window. What driver X itself uses does not matter)
