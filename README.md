# lg110-open-gpu: open-source GPU driver stack for the Loongson 7A2000 (LG110)
> English translation of [README.cn.md](README.cn.md), the Chinese original. If they differ, the original wins.

## Origins

> It all started with a comment I saw on Bilibili one afternoon. It said: "Isn't writing drivers easy for AI? It can evolve decades in a single second."
> I believed it, and then I was shattered.
>
> I only wanted smoother window compositing for my desktop pet "Tangyuan", something to tinker with on the side, and it turned into this. AI is just like gambling: reverse engineering is addictive, know your limits.
>
> It hurts a lot. I hope people with the ability will continue this research.

### The bill (real cost of AI collaboration, as of 2026-09)

| Item | Value |
|---|---|
| DeepSeek cumulative spend | ¥5,862.56 CNY |
| API requests | 546,440 |
| Tokens | 59,410,560,000 (about 59.4 billion) |
| Other APIs | about 100 million tokens |

---

> Drive the LG110 GPU of the Loongson 7A2000 with "open-source kernel `gsgpu` + open-source userspace Mesa `lg1xx` + in-house `lg1xx_aco` instruction compiler", replacing the vendor's closed-source LoongGPU driver.
> **The only closed-source part kept in the whole stack = the CP firmware `lg100_cp.bin` (41.6KB)**. Its license explicitly allows unmodified redistribution (see [Firmware and licensing](#firmware-and-licensing)).

This repository is an export of an **intermediate research/engineering state**: real GPU submission works, and glmark2 already runs on the hardware (EGL surfaceless path, 100-206 fps in most scenes), but the image still has known defects (Y mirroring, some regions not drawn, IBO not implemented, etc., see [KNOWN-ISSUES.md](KNOWN-ISSUES.md) for details). **This is not an out-of-the-box driver. Every defect has been machine-located and documented.**

The project's first discipline is **reproducibility**: every conclusion must give "command + sha256", and anything that cannot be explained is explicitly marked `UNVERIFIED` (see [Methodology](#methodology-reproducibility-discipline)).

## Project status (at export time 2026-09-15, honest version)

| ✅ Works | ❌ Does not work / known defects |
|---|---|
| Open-source `gsgpu` kernel module loads, CP firmware upload | Default framebuffer has **Y mirroring** (image upside down) |
| Dual-CTX winsys, **real submission** (submit seq increments, fence written back) | Default FB has **only some rows drawn** each frame (black bands in the viewport) |
| **FBO path renders fully correctly** (S4c control group GREEN) | **IBO (indexed draw) fetch not implemented** (falls back to vertex-sequence emission) |
| glmark2 800×600 runs on hardware, 100-206 fps (softpipe on the same machine 19-36, about **5-6×**) | Real mixed workloads trigger a **GPU fault 146 storm** (kernel names this process) |
| X11 bridge display + **self-proven lossless** (XVERIFY 147 frames × 470,000 pixels, all zero difference) | Texture sampling / line scenes render incorrectly |

## Architecture

```
 Application (glmark2 / GLES client)
   │  EGL (surfaceless / device platform)
   ▼
 Mesa lg1xx (Gallium driver, src/userspace/mesa-lg1xx)    ← open source, MIT
   + lg1xx_aco instruction compiler (in-house backend)    ← open source
   ▼
 libdrm-gsgpu (bridge/libdrm-gsgpu)                       ← open source
   ▼
 Kernel gsgpu (src/kernel, GPL-2.0)                       ← open source
   ▼
 LG110 GPU (7A2000)
   ▲
 CP firmware lg100_cp.bin (firmware/)                     ← Loongson binary, license allows verbatim redistribution
```

Companion parts: DDX `xf86-video-loongson` (`bridge/ddx`, public MIT), libdrm-gsgpu glue (`bridge/libdrm-gsgpu`), and `demos/GLSHIM.c`, which puts any X11-EGL application onto the hardware.

## Repository layout

| Directory | Contents |
|---|---|
| `src/kernel/tree-stride2/` | Open-source gsgpu kernel driver source (**in-service attributable source**) + `patches-upstream-adapt/` |
| `src/userspace/mesa-lg1xx/` | Mesa lg1xx GL driver + winsys + `lg1xx_aco` instruction compiler source |
| `src/userspace/mesa-integration-patch/` | Full integration patch (dirty-state diff of the Mesa tree, needed to rebuild the Mesa integration) |
| `truth/isa/` | **ISA truth tables** (3669 InstBits entries, reproducible) |
| `truth/oracle/` | Golden targets (closed-source stack comparison baseline, ISA logs, r5/p4 recorder source) |
| `truth/rules/` + `truth/knowledge/` | Reproducible gate scripts + knowledge documents (topics/findings) |
| `bridge/ddx/` | DDX `xf86-video-loongson` (public MIT) + playbook |
| `bridge/libdrm-gsgpu/` | libdrm + gsgpu API (glue layer, includes patch `0001-add-gsgpu-API-for-libdrm-2.4.99.patch`) |
| `build/recipes/` | Build recipes and command archive (scripts/docs only) |
| `firmware/` | `lg100_cp.bin` (in-service version) + license text |
| `demos/` | Real-hardware verification tools: `GLSHIM.c` · `CORNER.c` · `SHOW.c` + evidence images and documents |
| `vendor/kernel-gpl/` | Vendor GPL kernel source (publicly redistributable, used with attribution) |
| `docs/` | Archive of the internal full tree's README/RULES/BOARD/verify.sh |
| `KNOWN-ISSUES.md` | Machine localization and evidence for the six known defects |

## Quick start: demos/

- **`GLSHIM.c`**: the universal key. It puts **any** EGL application that links only X11 (such as the distribution's own glmark2) onto LG110 hardware rendering in place, and writes the result back into the X window so it is visible to the eye. Built-in `XVERIFY` same-frame byte check. See `demos/README.md` for usage.
- **`CORNER.c`**: Y-mirror source discriminator: default FB vs FBO two-arm corner probe.
- **`images/`**: `S4-defaultFB-y-mirror.png` vs `S4c-FBO-correct.png` (two paths of the same harness side by side), `sent-to-X-*.png` (actual hardware output), `window-capture-live.png`.

## Firmware and licensing

**`firmware/lg100_cp.bin`**
- sha256 `026f8de8bf47e8d539b0e2b30b01186961c6d4cc24a49e264f240f61a003031a` (in-service version from the distribution package `firmware-loongson-graphics 1.0.2-lnd25.1`, 41,600 bytes, **not modified in any way**)
- Install path: `/lib/firmware/loongson/lg100_cp.bin`

**Basis for redistribution** (`firmware/LOONGGPU-firmware-EULA.txt` §2.1.2 Linux Exception, verbatim):

> "SOFTWARE designed exclusively for use on the Linux operating systems or other operating systems
> derived from the source code to these operating systems, **may be copied and redistributed**,
> provided that the binary files thereof are **not modified** in any way."

**License map for the whole repository**:

| Part | License |
|---|---|
| Mesa lg1xx / lg1xx_aco (src/userspace) | MIT |
| Kernel gsgpu (src/kernel, vendor/kernel-gpl) | GPL-2.0 |
| DDX xf86-video-loongson (bridge/ddx) | Public MIT |
| lg100_cp.bin (firmware/) | Loongson EULA (Linux Exception allows unmodified redistribution) |

> This export **does not contain** any vendor closed-source userspace driver (.so) or other proprietary parts. The pre-export self-check gate (closed-source boundary H1/H2) scanned 5114 large files under src/bridge, with **0** proprietary sha hits.

## Known issues (summary)

| # | Symptom | Attributed layer | Status |
|---|---|---|---|
| KI-1 | Image upside down (horse/model inverted) | Y inversion in the default FB render write layer | Machine-located (three independent criteria) |
| KI-2 | Only the middle part of the viewport has content, the rest are black bands | Viewport/scissor/coordinate transform layer | `UNVERIFIED` (two candidates) |
| KI-3 | Indexed draw does not work | IBO fetch not implemented, falls back to vertex sequence | Identified by the driver's own log |
| KI-4 | GPU fault 146 storm under heavy load | GPU fetch from a page table missing a valid PTE | Kernel names the process, reproducible |
| KI-5 | Crate texture fill incorrect | Texture sampling/row order layer | Confirmed by eye, not narrowed down |
| KI-6 | Line scenes incorrect | Rasterization/coordinate family | Not narrowed down |

**X11/Xorg has been proven not at fault by a same-frame byte check** (147/147 frames diffs=0). See KNOWN-ISSUES.md §X for details.

## Methodology: reproducibility discipline

1. **Every conclusion = command + sha256**: assertions that cannot be reproduced do not go into conclusions.
2. **UNVERIFIED labeling system**: if it cannot be explained, write UNVERIFIED and do not pass it off as settled.
3. **Controlled experiments first**: FBO vs default FB (same harness, two arms), lg1xx vs softpipe (same machine, same size), bytes sent vs window display (XVERIFY).
4. The original text of the internal full tree's discipline is in `docs/RULES.md`.

## Build

`build/recipes/` contains build recipes and a command archive. A full build needs a LoongArch sysroot and a cross toolchain (the internal 16GB `build/env` is not part of this export). The driver can be fully rebuilt from `src/` (including the 16 `lg1xx_aco` compiler units).

## Export scope statement

This export keeps only **core assets that cannot be recreated by others**: our source code (in-service kernel gsgpu tree / Mesa lg1xx driver / lg1xx_aco / DDX / libdrm-gsgpu glue / Mesa integration patch), **ISA truth tables and oracle golden targets**, key documents (KNOWN-ISSUES / demos manual / knowledge documents), the CP firmware, and verification tools (demos).

Removed under the principle of "things others can easily make themselves, and process data" (not part of this export): the bulk of `build/` (16G environment/toolchain), `evidence/` (25G task evidence store), `archive/` (7.3G), `retool/`, `vendor/proprietary/` (closed-source .so collection). **Process and iteration material**: 215 experimental patches and multiple kernel branch trees, the kwin upstream source tree and compositing analysis evidence, decompilation corpus (74M) and decode audit TSVs (93M), desktop pet/desktop operations process material, upstream reference packages (original libdrm/DDX packages can be obtained directly). **And all 1033 build artifacts** (.o/.ko/.so/ELF executables, .deb, Ghidra databases): this repository contains no executable binaries.

## Environment

- Hardware: Loongson 3A5000 + 7A2000 bridge chip (LG110 GPU)
- Kernel: 6.6.52-loong64
- Userspace: Mesa 26.3.0-devel (git-86158b8c74), glibc 2.36
- Display: the test bench X is an llvmpipe (softpipe) desktop. **This is exactly why `GLSHIM` exists** (on a software desktop DRI3 cannot reach the hardware directly, so a surfaceless path is needed as a detour, see demos/README.md)

## Acknowledgements

Loongson (hardware and CP firmware), the Mesa/Gallium community, glmark2, llvmpipe (software comparison stack).
