# driver-src/ · lg1xx 驱动源码快照（保护性 vendoring）

[English](README.md) | 简体中文

> **为什么存在这个目录**：`lg1xx` 驱动源码原本只存在于 `refs/mesa-modern/`，而
> `refs/` 被外层仓库 `.gitignore` 忽略；更关键的是 **`refs/mesa-modern` 本身是一个
> 独立的嵌套 git 仓库**（upstream mesa 的 `blob:none` 部分克隆），外层仓库
> `git add` 其内部任何单个文件都是**静默 no-op** —— 实测
> `git add --dry-run refs/mesa-modern/src/gallium/drivers/lg1xx/lg1xx_context.c`
> 无任何输出，且嵌套仓库里这些路径也是 `??` 未跟踪。
> 结论：不动 `.gitignore`（改了也无效，且会让 `git add -A` 有把整个 208 MB
> 嵌套仓库当 gitlink 收进来的风险），改为**把源码快照 vendoring 进外层仓库**。
>
> 同时 `patches/*.patch` **共 0 个补丁含 `new file mode`** ⇒ 补丁集只能在底座存在时
> 打上，**无法从零重建驱动**。因此这份"底座快照 + 补丁集"两者缺一不可。

## 内容

| 路径 | 说明 |
|---|---|
| `base-commit.txt` | 快照对应的 upstream mesa 提交：`86158b8c7467cadcd24f8a8cf02aa3bc748f7e3f`（嵌套仓库 `refs/mesa-modern`，分支 `main`） |
| `src/gallium/drivers/lg1xx/` | Gallium 驱动主体，39 文件（含 `lg1xx_aco/` 子目录） |
| `src/gallium/winsys/lg1xx/drm/` | winsys 后端，6 文件 + `.gitignore` |
| `src/vulkan/lg1xxv/` | 实验性独立的 Vulkan 驱动（**未被任何补丁覆盖**），44 源文件；已剔除 `build/` 与 `*.so`/`*.o` |
| `include/drm-uapi/loonggpu_drm.h` | 内核 uapi 头（33106 B），嵌套仓库内为**新增未跟踪**文件，无其他副本 |
| `plumbing.patch` | 上游跟踪文件中的本地改动：8 文件 / +34 −2（meson 接入、drm_helper、pipe-loader 等） |
| `MANIFEST.sha256` | 本目录全部文件的 sha256 清单 |

## 恢复方法

底座（upstream 部分）需先有 mesa 源码树，然后：

```bash
# 1) 取 upstream 底座（与本快照 base commit 对齐）
BASE=$(cat driver-src/base-commit.txt)
git clone https://gitlab.freedesktop.org/mesa/mesa.git mesa-modern && cd mesa-modern
git checkout "$BASE"

# 2) 覆盖 vendoring 的驱动源码
cp -a /path/to/driver-src/src/gallium/drivers/lg1xx   src/gallium/drivers/
cp -a /path/to/driver-src/src/gallium/winsys/lg1xx   src/gallium/winsys/
cp -a /path/to/driver-src/src/vulkan/lg1xxv          src/vulkan/
cp -a /path/to/driver-src/include/drm-uapi/loonggpu_drm.h include/drm-uapi/

# 3) 打上接入改动（meson / drm_helper / pipe-loader）
git apply /path/to/driver-src/plumbing.patch

# 4) 再按 patches/README.md 的分级顺序叠加 patches/*.patch
```

## 已知偏差 / 注意

- 快照是**某一时刻**的拷贝；`refs/mesa-modern/` 是**活的工作树**（有并发 seat 在改）。
  若两侧不一致，`driver-src/` 是**入库的那一份**，`refs/` 是**在编的那一份**。
- `patches/` 与 `driver-src/` 的关系：`driver-src/` = 底座（含 `plumbing.patch`），
  `patches/*.patch` = 在底座之上的增量。补丁**不含** `new file mode`，缺失底座即无法应用。
- 构建产物（`*.o` / `*.so` / `build/`）**未**入库，可由源码重建。
