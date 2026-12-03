# driver-src/ · lg1xx driver source snapshot (protective vendoring)

> English translation of [README.cn.md](README.cn.md), the Chinese original. If they differ, the original wins.

> **Why this directory exists**: the `lg1xx` driver source originally lived only in `refs/mesa-modern/`, and
> `refs/` is ignored by the outer repository's `.gitignore`. More importantly, **`refs/mesa-modern` is itself an
> independent nested git repository** (a `blob:none` partial clone of upstream mesa), so running
> `git add` from the outer repository on any single file inside it is a **silent no-op**. Measured:
> `git add --dry-run refs/mesa-modern/src/gallium/drivers/lg1xx/lg1xx_context.c`
> produces no output, and inside the nested repository these paths are also `??` untracked.
> Conclusion: leave `.gitignore` alone (changing it would not help, and it would risk `git add -A` pulling the whole 208 MB
> nested repository in as a gitlink). Instead, **vendor a snapshot of the source into the outer repository**.
>
> Also, **0 of the `patches/*.patch` patches contain `new file mode`** ⇒ the patch set can only be applied when the base
> exists and **cannot rebuild the driver from scratch**. So this "base snapshot + patch set" pair needs both halves.

## Contents

| Path | Description |
|---|---|
| `base-commit.txt` | The upstream mesa commit this snapshot corresponds to: `86158b8c7467cadcd24f8a8cf02aa3bc748f7e3f` (nested repository `refs/mesa-modern`, branch `main`) |
| `src/gallium/drivers/lg1xx/` | Gallium driver body, 39 files (including the `lg1xx_aco/` subdirectory) |
| `src/gallium/winsys/lg1xx/drm/` | winsys backend, 6 files + `.gitignore` |
| `src/vulkan/lg1xxv/` | Experimental standalone Vulkan driver (**not covered by any patch**), 44 source files. `build/` and `*.so`/`*.o` removed |
| `include/drm-uapi/loonggpu_drm.h` | Kernel uapi header (33106 B). In the nested repository it is a **new untracked** file, with no other copy |
| `plumbing.patch` | Local changes to upstream tracked files: 8 files / +34 −2 (meson wiring, drm_helper, pipe-loader, etc.) |
| `MANIFEST.sha256` | sha256 list of every file in this directory |

## How to restore

The base (the upstream part) first needs a mesa source tree, then:

```bash
# 1) Get the upstream base (aligned with this snapshot's base commit)
BASE=$(cat driver-src/base-commit.txt)
git clone https://gitlab.freedesktop.org/mesa/mesa.git mesa-modern && cd mesa-modern
git checkout "$BASE"

# 2) Overlay the vendored driver source
cp -a /path/to/driver-src/src/gallium/drivers/lg1xx   src/gallium/drivers/
cp -a /path/to/driver-src/src/gallium/winsys/lg1xx   src/gallium/winsys/
cp -a /path/to/driver-src/src/vulkan/lg1xxv          src/vulkan/
cp -a /path/to/driver-src/include/drm-uapi/loonggpu_drm.h include/drm-uapi/

# 3) Apply the wiring changes (meson / drm_helper / pipe-loader)
git apply /path/to/driver-src/plumbing.patch

# 4) Then stack patches/*.patch in the tiered order from patches/README.md
```

## Known deviations / notes

- The snapshot is a copy from **one point in time**. `refs/mesa-modern/` is a **live working tree** (concurrent seats are editing it).
  If the two disagree, `driver-src/` is **the committed copy** and `refs/` is **the in-progress copy**.
- Relationship between `patches/` and `driver-src/`: `driver-src/` = the base (including `plumbing.patch`),
  `patches/*.patch` = increments on top of the base. The patches **do not contain** `new file mode`, so without the base they cannot be applied.
- Build artifacts (`*.o` / `*.so` / `build/`) are **not** committed. They can be rebuilt from source.
