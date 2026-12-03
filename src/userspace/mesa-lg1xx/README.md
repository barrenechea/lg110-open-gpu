# `src/userspace/mesa-lg1xx/` · the lg1xx Mesa overlay

English | [简体中文](README.cn.md)

The lg1xx driver as an overlay on upstream Mesa: the files it adds, plus `plumbing.patch` for the upstream files it changes. It is not a full Mesa tree.

## Contents

| Path | Description |
|---|---|
| `base-commit.txt` | The upstream mesa commit the overlay builds on (Mesa 26.3.1, gate G9 checks the dev env tree is at it). The hardware results in [Known Issues](https://github.com/barrenechea/lg110-open-gpu/wiki/Known-Issues) and [Demos](https://github.com/barrenechea/lg110-open-gpu/wiki/Demos) were measured on the earlier base `86158b8c7467cadcd24f8a8cf02aa3bc748f7e3f` (branch `main`, 26.3.0-devel) |
| `src/gallium/drivers/lg1xx/` | Gallium driver body (including the `lg1xx_aco/` subdirectory) |
| `src/gallium/winsys/lg1xx/drm/` | winsys backend |
| `src/vulkan/lg1xxv/` | Experimental standalone Vulkan driver. Source only: it is not built (`vulkan-drivers` stays empty, gate C3). `build/` and `*.so`/`*.o` removed |
| `include/drm-uapi/loonggpu_drm.h` | Mesa's copy of the gsgpu kernel uAPI under `LOONGGPU` names, with extra ioctls. The kernel header `src/kernel/tree-stride2/kernel-staging/include/uapi/drm/gsgpu_drm.h` is the owner. Only `GEM_CREATE` is cross-checked against it today (the Mesa Rust probe) |
| `plumbing.patch` | Local changes to upstream tracked files (meson wiring, drm_helper, pipe-loader, the dril entry point, etc.) |

## How to restore

`build/recipes/dev-env/setup.sh` assembles the tree in `assemble_mesa`. It checks out `base-commit.txt` from upstream Mesa, copies the files of `src/` and `include/` that git does not ignore over it and applies `plumbing.patch`. Gate G9 in `truth/rules/verify-core.py` checks the result.

## Notes

- Build artifacts (`*.o` / `*.so` / `build/`) are **not** committed. `setup.sh` rebuilds them from source.
