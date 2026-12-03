# `src/userspace/mesa-lg1xx/` · lg1xx Mesa overlay

[English](README.md) | 简体中文

lg1xx 驱动以 overlay 形式叠加在上游 Mesa 上：包含它新增的文件，以及修改上游文件的 `plumbing.patch`。这里不是完整的 Mesa 源码树。

## 内容

| 路径 | 说明 |
|---|---|
| `base-commit.txt` | overlay 所基于的 upstream mesa 提交（Mesa 26.3.1，门 G9 检查开发环境树位于该提交）。[已知问题](https://github.com/barrenechea/lg110-open-gpu/wiki/Known-Issues-zh-CN) 与 [演示](https://github.com/barrenechea/lg110-open-gpu/wiki/Demos-zh-CN) 中的实机结果是在更早的基线 `86158b8c7467cadcd24f8a8cf02aa3bc748f7e3f`（分支 `main`，26.3.0-devel）上测得的 |
| `src/gallium/drivers/lg1xx/` | Gallium 驱动主体（含 `lg1xx_aco/` 子目录） |
| `src/gallium/winsys/lg1xx/drm/` | winsys 后端 |
| `src/vulkan/lg1xxv/` | 实验性独立的 Vulkan 驱动。仅有源码，不参与构建（`vulkan-drivers` 保持为空，由门 C3 检查）。已剔除 `build/` 与 `*.so`/`*.o` |
| `include/drm-uapi/loonggpu_drm.h` | Mesa 侧的 gsgpu 内核 uAPI 副本，使用 `LOONGGPU` 命名并带有额外的 ioctl。内核头 `src/kernel/tree-stride2/kernel-staging/include/uapi/drm/gsgpu_drm.h` 是权威来源。目前只有 `GEM_CREATE` 与之交叉核对（Mesa Rust 探针） |
| `plumbing.patch` | 上游跟踪文件中的本地改动（meson 接入、drm_helper、pipe-loader、dril 入口等） |

## 恢复方法

`build/recipes/dev-env/setup.sh` 在 `assemble_mesa` 中组装源码树：从上游 Mesa 检出 `base-commit.txt`，把 `src/` 与 `include/` 中未被 git 忽略的文件覆盖上去，再打上 `plumbing.patch`。`truth/rules/verify-core.py` 的 G9 门检查结果。

## 注意

- 构建产物（`*.o` / `*.so` / `build/`）**未**入库。`setup.sh` 可由源码重建。
