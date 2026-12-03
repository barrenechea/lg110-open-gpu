# KNOWN-ISSUES: current known defects of the LG110/7A2000 open-source stack
> English translation of [KNOWN-ISSUES.cn.md](KNOWN-ISSUES.cn.md), the Chinese original. If they differ, the original wins.

> As of: 2026-09-15 export. Every conclusion = command + sha256. Marked `UNVERIFIED` = not yet settled.
> Evidence files are in `demos/` (this repo) or in the internal evidence store (not exported, sha recorded here).
> Test environment: LG110/7A2000, kernel 6.6.52, Mesa 26.3.0-devel git-86158b8c74, X is an llvmpipe desktop.

## Overview

| # | Symptom (by eye) | Attributed layer | Key evidence | Status |
|---|---|---|---|---|
| KI-1 | Model upside down | Y inversion in the default FB render write layer | Three criteria: S4/CORNER/GLSHIM | Localization complete |
| KI-2 | Viewport draws only the middle part, the rest are black bands | Viewport/scissor/coordinate layer | sent-*.ppm row analysis | UNVERIFIED |
| KI-3 | Indexed draw does not work | IBO fetch not implemented → vertex-sequence fallback | Driver reject log ×6 | Localization complete |
| KI-4 | GPU fault 146 storm under heavy load | GPU fetch from a page table missing a valid PTE | Kernel names the pid | Reproducible |
| KI-5 | Crate texture fill incorrect | Texture sampling/row order layer | By eye + softpipe comparison | Not narrowed down |
| KI-6 | Line scenes incorrect | Rasterization/coordinate family | By eye | Not narrowed down |
| — | (Not a defect) X11/Xorg not at fault | Same-frame byte check | XVERIFY 147/147 | Proven |

---

## KI-1 Default framebuffer Y mirroring

**Symptom**: in glmark2 the horse and all models are upside down. In the offscreen harness, a rectangle requested at y=100..299 appears at y=500..699.

**Machine criteria (three independent)**:
1. **S4** (default FB 800×800): request a red rectangle GL(100,100)-(299,299). The PPM gives dy=+400, dx=0 → a pure mirror about the vertical center (y=400). With the same readback convention, **S4c (FBO 256×256) is GREEN with no mirroring** → rules out the readback/flip convention layer.
2. **CORNER** (two-arm corner probe, `demos/CORNER.c`, bin sha `588c7bac…`): default FB `GL(0,0)=blue` (expected red), `GL(0,799)=red` (expected blue), exactly inverted. The FBO arm is correct → the mirroring is in **the coordinate transform layer of the default FB surface**, and is unrelated to the generic readPixels layer.
3. **GLSHIM user observation** (real GL workload): the horse is upside down. The write-back flip chain is self-proven correct (GL→X is flipped once and XVERIFY is fully identical).

**Attribution**: when the GPU writes the default FB, GL→physical Y is inverted about h/2. FBOs have no such inversion. Code-level localization (which slot/bit) was not completed at wrap-up.

---

## KI-2 Default FB has some rows not drawn (viewport black bands)

**Symptom**: in an 800×600 window, content occupies only about the middle 1/3-1/2 of the rows, the rest is black. The height of the black bands changes with the scene (model).

**Machine criteria**:
- `sent-to-X-build-scene.png` (source `sent-v7b.ppm` sha `3267ca55…`): content rows only **181-415**/600. Texture scene **103-438**/600 (`sent-texture.ppm` sha `7ef8dc3d…`).
- Band = "only the rows where the model silhouette lies have pixels, the background/full-screen quad is not drawn". The band height changes with the model geometry, **it is not a fixed scissor**.
- Timeline (important correction): the black bands existed **before the 146 storm started** (before the storm, build/texture at 100-206 fps already had black bands) ⇒ **the explanation of fault-interrupted batches is downgraded to secondary**.

**Candidates (not settled, UNVERIFIED)**:
1. Error in the viewport/scissor/coordinate transform layer (main suspect).
2. A specific draw type (full-screen background quad) produces no valid writes on its submission path.

**Settling experiment (not done, wrap-up stopped)**: within the same run, capture a frame from a "fault-free window". If the background is complete ⇒ candidate 2 is ruled out.

---

## KI-3 IBO (indexed draw) fetch not implemented

**Driver's own log** (gm2hw6.stderr sha `485b0725…`, ≥6 times):

```
[lg1xx-reject] indexed-draw: index_size=2 count=18 -> IBO 取指未实现
（按顶点序列发射 + clamp 到 VBO 容量） (T-INDEXED-DRAW)
```

(Log text translation: "IBO fetch not implemented (emitting as vertex sequence + clamp to VBO capacity)".)

**Consequence**: heavily indexed scenes such as ideas are emulated as vertex sequences, and the frame rate drops sharply (the run stayed on that scene for about 3 minutes). Geometry order is preserved (no mirroring), but the load is amplified.

---

## KI-4 GPU fault 146 storm under real workloads

**Timeline (same boot, journalctl -k)**:

| Time | Event |
|---|---|
| 04:36 | glmark2 hardware run starts (GLSHIM v6), most scenes 100-206 fps |
| **04:46:07** | **First 146, kernel names `for process glmark2-es2 pid 492681`** (vmid 1 pasid 32770) |
| 04:47+ | Window capture all black (ideas scene, compounded by KI-3) |
| 05:00 | Client killed. The storm continues with leftover retries as `pid 0` |
| 05:01:03 | Storm stops by itself. Count **61** (41 historical + 20 this time) |
| 05:03 / 05:06 | Two reruns (v7/v7b, build+texture), +10 each → **101**, the image has content but the black bands remain |

**Conclusions**:
- 146 is **strongly correlated with workload type**: simple clear/rectangle harnesses (S4/CORNER/SHOW) add zero new ones throughout. Real mixed workloads (shaders/textures/multiple draws) **always trigger it**.
- The 41 historical ones come from an earlier kwin first-frame self-stop (case closed). This stack produced +60 new ones.
- Semantics: the GPU fetches from an address with no valid PTE in the page table (co-occurs with [spy] `VBO all zeros: the shader front end did not fetch`).
- The storm does not crash the machine: it stops by itself ~15 minutes after the process dies, and the desktop/compositor stays alive throughout (sddm active, kwin present, DZ=0).

---

## KI-5 Incorrect texture fill

The crate (`[texture]` scene) shows incorrect texture fill by eye. The same-window softpipe comparison is correct ⇒ attributed to the lg1xx texture sampling/row order layer. No single-variable narrowing was done.

## KI-6 Incorrect line scenes

By eye, the `[grid]`-line family renders line segments incorrectly. Suspected to be in the same coordinate/rasterization family as KI-1/KI-2. Not narrowed down.

---

## X (X11/Xorg) not-at-fault determination

**Method**: after every `XPutImage → XFlush`, GLSHIM immediately does `XGetImage` and compares pixel by pixel (800×600 = 470,000 pixels/frame).

**Result**: in `gm2v7b.stderr` (cited, after redaction, by `demos/SHOW-GLMARK2.cn.md`) **all 147 XVERIFY lines show `diffs=0`, bad=0**: the X server displays the bytes it was sent 1:1 without loss.

**Inference**: the mirroring/black bands/all-black frames/texture errors all exist in "the GPU output pixels before they are sent to X". The black bands and all-black frames are also confirmed in the raw bytes of sent-*.ppm. The desktop compositor worked normally throughout.

---

## Reproduction entry point

```bash
# node (after the lg1xx prefix env is ready):
DISPLAY=:0 LD_PRELOAD=/path/glshim.so GLSHIM_W=800 GLSHIM_H=600 \
  GLSHIM_SHOW=1 GLSHIM_VERIFY=1 glmark2-es2 --size 800x600
# control (software rendering baseline on the same machine):
glmark2-es2 --size 800x600   # no shim → softpipe
# 146 count:
sudo journalctl -k | grep -c "GPU fault detected"
```

Detailed operations manual: `demos/README.md`.
