# RESULT — Build recipe for the deployed 111,312,120 B `libgallium-26.3.0-devel.so`

Author: build-engineer subagent (dsh). Workspace: `<RETIRED-OLD-WORKSPACE>/lg110-work`.
Target node: `lionude@<testbed-node>` (LoongArch).
All writes this session: only `runs/scratch/build-recipe/**` and exactly one new node file
`~/tmp/7a2000/incoming/b7ff1a88db78e71b7081250b30e588b9216a6b6348a314bc21f855d437885212.so`.
No protected path (`refs/closed/**`, `runs/arms/**`, `runs/baselines/**`, node `~/tmp/7a2000/**`
other than the one incoming file, `~/.local/opt/lg1xx/...`) was modified by me.

> **L0 addendum (answered in §7):** the export-set difference between the live `e7514c41…`
> (141 exports) and any current-tree build (102 exports) is **not** a meson/source difference — it
> is the old tree's **linker-feature auto-probes both failing** (`with_ld_version_script=false`
> *and* `with_ld_dynamic_list=false`). Reproducing that link reproduces the deployed export set
> **exactly** (141 exports, 367 `JUMP_SLOT`). Every undefined reference from every node-prefix DSO
> is nevertheless satisfied by the 102-export candidate ⇒ **the candidate is symbol-safe to install
> alone** with `install-so.sh install`.

---

## 0. TL;DR

* The deployed 111,312,120 B binary (`e7514c41…`) is a **dev-host cross build** of a Mesa tree at
  `lg110-work/scratch/build-cross-fix/src` (build dir `…/scratch/build-cross-fix/build`), compiled
  by **loongarch64-linux-gnu-gcc-16 (Ubuntu 16-20260322-1ubuntu1)** with the toolchain's
  **default hardening ON** (`-D_FORTIFY_SOURCE=3 -fstack-protector-strong`), and linked **without**
  `-Wl,--version-script` and **without** `-Wl,--dynamic-list`.
* The 110,059,352 B cross tree (`runs/cross-accept/hardoff/build-cross`) is 1,252,768 B smaller
  **because it explicitly disables hardening**:
  `-U_FORTIFY_SOURCE -D_FORTIFY_SOURCE=0 -fno-stack-protector`
  (`runs/cross-accept/hardoff/build-cross/meson-private/cmd_line.txt:115-116`), a deliberate
  "attribution experiment" (`runs/cross-accept/hardoff/accept.log:27`).
* I reproduced the **recipe/shape** (111,338,920 B) from the current canonical source and staged it
  on the node. I did **not** reproduce the byte-exact `e7514c41…` sha (the old full source tree and
  its meson cmd-line no longer exist); see §5.

---

## 1. Artifact facts (all VERIFIED by tool output this session)

| file | size | sha256 | `.comment` | debug source prefix | dyn exports (defined) | JUMP_SLOT |
|---|---|---|---|---|---|---|
| deployed (copy `runs/scratch/re3-node/libgallium-n1pp.so`; node `~/.local/opt/lg1xx/lib/loongarch64-linux-gnu/libgallium-26.3.0-devel.so`) | 111,312,120 | `e7514c41c8e8478981e1fdaf7c0b78f703e2e7f3b6a5a844b8ceda0947530c22` | GCC Ubuntu 16-20260322-1ubuntu1 16.0.1 | `../src/src/gallium/...` | **141** | 367 |
| `runs/arms/libgallium-26.3.0-devel.n1pp-008-007-009v2-e7514c41.so` | 111,312,120 | same `e7514c41…` | same | same | 141 | 367 |
| `runs/baselines/ref-3b29883d.so` | 111,305,456 | `3b29883d…` | same | `../src/src/gallium/...` | 141 | — |
| candidate built this session (`runs/scratch/build-recipe/candidate-b7ff1a88.so`) | 111,338,920 | `b7ff1a88db78e71b7081250b30e588b9216a6b6348a314bc21f855d437885212` | same | `../../../cross-accept/hardoff/mesa-src/src/gallium/...` | 102 | 305 |
| `runs/cross-accept/hardoff/build-cross/…/libgallium-26.3.0-devel.so` | 110,059,352 (session start) | `df3c4441d0b74093a8600d1f7a2cd3dca028385f71ab0a8885179a0954649a24` (task-provided; verified at session start) | same | `../mesa-src/src/gallium/...` | 102 | 305 |
| node native `~/tmp/7a2000/refs/mesa-modern/build-lg1xx/…/libgallium-26.3.0-devel.so` | 105,276,152 | `c8ccb65dd858…` | **GCC Loongnix 14.2.0** | `../src/gallium/...` | 102 | — |

Notes:
* Deployed `.comment` is the **cross** toolchain (Ubuntu GCC 16), the node-native build is Loongnix
  GCC 14.2.0 ⇒ the deployed artifact is **not** the node native build.
* Deployed `RUNPATH = /home/lionude/lg110-cross/sysroot/usr/lib/loongarch64-linux-gnu`.
* Deployed `DT_NEEDED` (16 entries, incl. `ld-linux-loongarch-lp64d.so.1`) is **identical** to the
  candidate's.
* The hardoff artifact was **modified by a concurrent process during this session** (mtime moved
  02:14 → 02:17 → 02:23, sha `df3c4441…` → `f4a990c0…` → `511591af…`, size 110,059,352 →
  110,068,480 → 110,068,728). All hardoff numbers below are labelled with which snapshot they use.
* My own build dir `runs/scratch/build-recipe/build-hardon` was also concurrently rebuilt (a full
  `ninja` at 02:27 by another process; the `.so` there now is `6da725d9…` / 111,339,368). The
  candidate I staged is preserved locally as `runs/scratch/build-recipe/candidate-b7ff1a88.so`
  (copied back from the node and sha-verified).

---

## 2. The recipe (VERIFIED vs INFERRED)

### 2.1 VERIFIED — where/how it was built

| element | value | evidence |
|---|---|---|
| machine | dev host `ai` (x86_64, <testbed-node>) | cross gcc present here; node native build uses a different gcc |
| mesa source root | `<RETIRED-OLD-WORKSPACE>/lg110-work/scratch/build-cross-fix/src/` | `runs/scratch/b1r-diag/ninja-01-n1pp.log:1` (`ninja: Entering directory '<RETIRED-OLD-WORKSPACE>/lg110-work/scratch/build-cross-fix/build'`) + `:5-7` (source path `../src/src/gallium/drivers/lg1xx/lg1xx_context.c`) |
| build dir | `<RETIRED-OLD-WORKSPACE>/lg110-work/scratch/build-cross-fix/build` | same log `:1`; wrapper `runs/scratch/b1r-diag/build.sh:6` |
| driver source state | **N1″** = as-found live tree `K` + `CR-A-008` + `CR-A-007` + `CR-A-009-v2` | `runs/scratch/b1r-diag/ninja-01-n1pp.log:30` — `NINJA_EXIT=0 => sha256=e7514c41c8e8478981e1fdaf7c0b78f703e2e7f3b6a5a844b8ceda0947530c22 (N1'', live tree + CR-A-008 + CR-A-007 + CR-A-009-v2)`; `runs/arms/MANIFEST.tsv:35`; `runs/scratch/b1r-diag/apply-n1pp.log` |
| toolchain | `loongarch64-linux-gnu-gcc-16` / `g++-16`, Ubuntu `16-20260322-1ubuntu1` 16.0.1 | `readelf -p .comment` on deployed = `GCC: (Ubuntu 16-20260322-1ubuntu1) 16.0.1 20260322 (experimental) [trunk r16-8246-g569ace1fa50]` |
| Mesa commit | `86158b8c74` | `strings` version banner `Mesa 26.3.0-devel (git-86158b8c74)` in all three binaries; node tree HEAD `86158b8c` |
| build entry command | `source /home/lionude/lg110-dev/build/env/x86-tools/env.sh` then `ninja -C <RETIRED-OLD-WORKSPACE>/lg110-work/scratch/build-cross-fix/build` | `runs/scratch/b1r-diag/build.sh:4,6,8` |
| all-target ninja (not just the lib) | builds `libgallium`, `libEGL`, `libGL`, `libGLESv1_CM`, `libGLESv2`, `dri_gbm` | `runs/scratch/b1r-diag/ninja-01-n1pp.log` steps `[6/12]…[12/12]` |
| output | `…/build-cross-fix/build/src/gallium/targets/dri/libgallium-26.3.0-devel.so` = 111,312,120 B / `e7514c41…` | `runs/scratch/b1r-diag/ninja-01-n1pp.log:30`; `runs/arms/MANIFEST.tsv:35`; node `sha256sum` of the live prefix |

### 2.2 VERIFIED — hardening state

* Deployed has the Ubuntu GCC default hardening:
  undefined dynamic symbols include `__stack_chk_fail` (2 refs) and 18 distinct `__*_chk`
  (`__memcpy_chk __memset_chk __sprintf_chk __snprintf_chk __printf_chk __fprintf_chk
  __strcpy_chk __strcat_chk __strncpy_chk __read_chk __fread_chk __longjmp_chk __asprintf_chk
  __vasprintf_chk __vfprintf_chk __vsnprintf_chk __syslog_chk`), plus `.plt = 0x1710`.
* A probe compiled with the cross gcc (`loongarch64-linux-gnu-gcc-16 -O2 -g`) shows the default
  producer flags `-D_FORTIFY_SOURCE=3 … -fstack-protector-strong` (`readelf --debug-dump=info`).
* The hardoff tree explicitly removes them (see §3.1).

### 2.3 VERIFIED — the deployed link used NEITHER `--version-script` NOR `--dynamic-list`

This is the answer to L0's export question (full detail in §7). I relinked the candidate's exact
object set four ways, editing only the two linker arguments out of the command obtained with
`ninja -t commands` (`runs/scratch/build-recipe/link_cmd.txt`):

| relink variant | `--version-script dri.sym` | `--dynamic-list dri.dyn` | size | sha256 (first 8) | dyn exports | JUMP_SLOT | artifact |
|---|---|---|---|---|---|---|---|
| candidate (as ninja built it) | yes | yes | 111,338,920 | `b7ff1a88` | 102 | 305 | `candidate-b7ff1a88.so` |
| no version-script | no | yes | 111,339,016 | `207e542e` | 141 | 305 | `relink-noversion-script-207e542e.so` |
| no dynamic-list | yes | no | 111,339,176 | `42f54979` | 102 | 338 | `relink-nodyn-42f54979.so` |
| **neither** | no | no | 111,339,512 | `063495c4` | **141** | **367** | `relink-neither-063495c4.so` |
| **deployed `e7514c41…`** | — | — | 111,312,120 | — | **141** | **367** | — |

The "neither" relink's defined-dynsym set is **identical to the deployed set**
(`comm -23`/`comm -13` both empty; 141/141), and its `JUMP_SLOT` count is exactly 367.
⇒ The old `scratch/build-cross-fix` meson configuration had **both** linker probes false:
`with_ld_version_script = false` and `with_ld_dynamic_list = false`
(`mesa-src/meson.build:1826-1838`).

The probes are `cc.links('int main(){return 0;}', '-Wl,--version-script=…/build-support/conftest.map')`
and `…/conftest.dyn`. Both conftest files exist in the current `mesa-src`
(`runs/cross-accept/hardoff/mesa-src/build-support/conftest.{map,dyn}`), and the same toolchain
passes both probes here (candidate has both flags) ⇒ **why they failed in the old tree is UNKNOWN**
(its `meson-logs/meson-log.txt` is gone).

### 2.4 INFERRED — meson configuration options

The old build dir was deleted (GOV-0012 "删 9.15G 可再生构建"), so there is **no** surviving
`intro-buildoptions.json`/`cmd_line.txt` for `scratch/build-cross-fix`. The option set is inferred
to be the node-native one reproduced by every cross tree in this project:

```
-Dgallium-drivers=lg1xx,softpipe  -Dllvm=disabled  -Dglvnd=false  -Dplatforms=x11
-Dgallium-va=disabled  -Dvulkan-drivers=            # buildtype defaults to debugoptimized
```

Evidence that this is the canonical cross option set:
* node native build `~/tmp/7a2000/refs/mesa-modern/build-lg1xx/meson-private/cmd_line.txt`:
  `gallium-drivers = lg1xx,softpipe`, `llvm = disabled`, `glvnd = false`, `platforms = x11`,
  `gallium-va = disabled`, `vulkan-drivers =` (empty).
* `runs/cross-accept/hardoff/accept.log:26` — `OPT buildtype=debugoptimized optimization=2 debug=True
  gallium-drivers=['lg1xx','softpipe'] platforms=['x11'] llvm=disabled`.
* `runs/cross-accept/hardoff/build-cross/meson-private/cmd_line.txt` shows the same values plus the
  hardening-off `c_args`/`cpp_args` (the only deviation from the deployed recipe, see §3.1).
* `~/tmp/7a2000/常规文档/驱动/远程算力/CROSS-交叉编译原型.md` §0 states the cross build
  "照抄本机 intro-buildoptions.json" (`-Dgallium-drivers=lg1xx,softpipe`, `llvm=disabled`,
  `platforms=['x11']`, `glvnd=disabled`, `buildtype=debugoptimized`, 113 options).

Consequently, the deployed build's `buildtype=debugoptimized`, `optimization=2`, `debug=True`,
`b_ndebug='if-release'`, `default_library=shared` are INFERRED (same as hardoff's, which are
VERIFIED from `runs/cross-accept/hardoff/build-cross/meson-info/intro-buildoptions.json`).
The full hardoff↔candidate option diff is in §7.1 (only 3 of 196 differ, all explained).

---

## 3. Why 110,059,352 ≠ 111,312,120

Three independent differences were isolated. The first two are recipe differences; the third is a
property of the source state / build-dir path.

### 3.1 Dominant cause: hardening flags (≈1.25 MB)

VERIFIED:
* `runs/cross-accept/hardoff/build-cross/meson-private/cmd_line.txt:115-116`:
  `c_args = ['-U_FORTIFY_SOURCE','-D_FORTIFY_SOURCE=0','-fno-stack-protector']`
  `cpp_args = ['-U_FORTIFY_SOURCE','-D_FORTIFY_SOURCE=0','-fno-stack-protector']`
* `runs/cross-accept/hardoff/accept.log:27`: `⚠ --hardening-off：已关闭 _FORTIFY_SOURCE /
  -fstack-protector（归因实验，非默认口径）`.
* The hardoff artifact has **zero** `__stack_chk_fail`/`__*_chk` undefined symbols and
  `.plt = 0x12c0`; the deployed artifact has them and `.plt = 0x1710`.
* Controlled experiment: I configured a fresh cross build
  (`runs/scratch/build-recipe/build-hardon`) from the **same source tree**
  (`runs/cross-accept/hardoff/mesa-src`, verified byte-identical to
  `src/driver/src/gallium/drivers/lg1xx` via `diff -rq`) with the **same options and no hardening
  overrides**, then ran ninja → **111,338,920 B**. That is +1,279,568 B over the given
  110,059,352 B reference and only +26,800 B over the deployed binary.

Measured section deltas, candidate (hardening ON) minus the 02:14 hardening-off hardoff artifact
(110,059,352 B; sizes in bytes):

| section | deployed `e7514c41` | candidate `b7ff1a88` | cand−dep | hardoff (hard-off) | cand−hardoff |
|---|---|---|---|---|---|
| `.plt` | 5,904 | 4,912 | −992 | 4,800 | +112 |
| `.text` | 10,145,100 | 10,145,232 | **+132** | 10,013,000 | **+132,232** |
| `.rodata` | 9,498,280 | 9,522,312 | +24,032 | 9,501,544 | +20,768 |
| `.eh_frame` | 1,118,648 | 1,118,512 | −136 | 1,098,808 | +19,704 |
| `.debug_info` | 45,208,946 | 45,210,352 | +1,406 | 45,002,848 | +207,504 |
| `.debug_line` | 20,136,498 | 20,137,878 | +1,380 | 19,733,029 | +404,849 |
| `.debug_loclists` | 16,122,325 | 16,123,977 | +1,652 | 15,746,420 | +377,557 |
| `.debug_rnglists` | 2,534,139 | 2,534,125 | −14 | 2,468,626 | +65,499 |
| `.debug_abbrev` | 1,257,877 | 1,257,881 | +4 | 1,250,042 | +7,839 |
| `.debug_str` | 2,036,982 | 2,037,126 | +144 | 2,038,530 | −1,404 |
| `.debug_line_str` | 41,099 | 63,921 | +22,822 | 44,749 | +19,172 |
| `.dynsym` | 11,328 | 10,392 | −936 | 10,176 | +216 |
| `.dynstr` | 9,245 | 7,294 | −1,951 | 7,066 | +228 |

The hardening-off build is smaller wherever FORTIFY/stack-protector code and its debug info live
(`.text`, `.debug_*`, `.eh_frame`), i.e. the ~1.25 MB is the hardening footprint, not source.

Note: after `.rodata`/`.debug_line_str` (path-length artifacts, §3.3) are removed, the candidate's
remaining delta vs hardoff is ≈1.23 MB, and candidate `.text` is within 132 B of deployed `.text`.

### 3.2 Secondary cause: the link's exported-symbol mechanism (≈1.2 KB)

VERIFIED (§2.3, §7): deployed exports 141 symbols and has 367 `JUMP_SLOT`; the hardoff/current
recipe produces 102 exports / 305 `JUMP_SLOT`. The relink matrix shows the deployed link passed
**neither** `--version-script` nor `--dynamic-list`; the "neither" relink matches deployed exactly
(141/367). Size effect vs the candidate: +592 B. It is not a size explanation, but it is part of
the exact recipe.

### 3.3 Residual candidate − deployed = +26,800 B: embedded build paths

VERIFIED:
* `.rodata` (Mesa embeds `__FILE__` in assert/debug strings) +24,032 B and
  `.debug_line_str` +22,822 B are larger in the candidate.
* `readelf -p .debug_line_str` on both contains **709** directory strings; total string length is
  **29,356 chars** for deployed (prefix `../src`) vs **52,044 chars** for candidate
  (prefix `../../../cross-accept/hardoff/mesa-src`). Difference 22,688 ≈ the `.debug_line_str`
  delta. The same longer prefix appears in every `__FILE__` in `.rodata`.
* Code is essentially identical: candidate `.text` = 10,145,232 B vs deployed 10,145,100 B
  (**+132 B**, 0.0013 %). So the current canonical `lg1xx` source is code-equivalent in size to the
  N1″ source used for `e7514c41`.
* (The file-size delta is smaller than the sum of section-size deltas because inter-section file
  offsets/padding shift when `.rodata` grows; measured `e_shoff` = 111,309,624 deployed vs
  111,336,424 candidate, 39 sections in both.)

### 3.4 Things that are NOT the cause

* Same Mesa commit (`86158b8c74`), same `DT_NEEDED`, same SONAME, same compiler identity
  (`.comment`) ⇒ not a compiler/patch-set difference.
* Not the node native build: that is 105,276,152 B and Loongnix GCC 14.2.0.
* Not `-O`/buildtype: both hardoff and the candidate are `debugoptimized`/`-O2 -g`
  (`intro-buildoptions.json`, `compile_commands.json`).

---

## 4. Candidate built and staged

### 4.1 Candidate

* path (preserved copy): `runs/scratch/build-recipe/candidate-b7ff1a88.so`
* size: **111,338,920 B**
* sha256: **`b7ff1a88db78e71b7081250b30e588b9216a6b6348a314bc21f855d437885212`**
* `file`: `ELF 64-bit LSB shared object, LoongArch, version 1 (SYSV), dynamically linked,
  BuildID[sha1]=0f64517929b0ec952dede949216e67c3d6cf7417, with debug_info, not stripped`
* hardening symbols present (`__stack_chk_fail`, 18 `__*_chk`); 102 defined dynsyms; all symbol
  versions are `libgallium-26.3.0-devel.so`.

### 4.2 Exact commands (env from the task's known-good block)

```bash
cd <RETIRED-OLD-WORKSPACE>/lg110-work
export PATH=$PWD/build/x86-build-tools/sysroot/usr/bin:$PWD/.x86-build-tools/bin:$PATH
export PYTHONPATH=$PWD/build/x86-build-tools:$PWD/vendor/re-toolchain/pylib-tools
export BISON_PKGDATADIR=$PWD/build/x86-build-tools/sysroot/usr/share/bison
export M4=$PWD/build/x86-build-tools/sysroot/usr/bin/m4

# cross file = runs/scratch/build-recipe/loongarch64-cross.txt
# (copy of runs/cross-accept/hardoff/loongarch64-cross.txt with sys_root pointed at
#  <RETIRED-OLD-WORKSPACE>/lg110-work/runs/cross-accept/hardoff/sysroot)

meson setup runs/scratch/build-recipe/build-hardon runs/cross-accept/hardoff/mesa-src \
  --cross-file runs/scratch/build-recipe/loongarch64-cross.txt \
  -Dgallium-drivers=lg1xx,softpipe -Dllvm=disabled -Dglvnd=false -Dplatforms=x11 \
  -Dgallium-va=disabled -Dvulkan-drivers= \
  > runs/scratch/build-recipe/meson_setup.hardon.log 2>&1     # exit 0

ninja -C runs/scratch/build-recipe/build-hardon -j16 \
  src/gallium/targets/dri/libgallium-26.3.0-devel.so \
  > runs/scratch/build-recipe/ninja.hardon.log 2>&1           # NINJA_EXIT=0, 967/967 targets
```

Logs: `runs/scratch/build-recipe/meson_setup.hardon.log`,
`runs/scratch/build-recipe/ninja.hardon.log` (last line `[967/967] Linking target …`).
`intro-buildoptions.json` of the candidate records `c_args=[]`, `cpp_args=[]`,
`buildtype=debugoptimized`, `optimization=2`, `debug=True` — i.e. hardening left at toolchain
default, exactly as the deployed recipe.

### 4.3 Staged on the node

```
scp <candidate> lionude@<testbed-node>:/home/lionude/tmp/7a2000/incoming/b7ff1a88db78e71b7081250b30e588b9216a6b6348a314bc21f855d437885212.so
```
Node verification:
```
-rwxr-xr-x 1 lionude lionude 111338920  … b7ff1a88db78e71b7081250b30e588b9216a6b6348a314bc21f855d437885212.so
b7ff1a88db78e71b7081250b30e588b9216a6b6348a314bc21f855d437885212  …/incoming/b7ff1a88….so
ELF 64-bit LSB shared object, LoongArch, … with debug_info, not stripped
```
**Staged: YES** (exactly one new file in `~/tmp/7a2000/incoming/`; still present and sha-verified at
the end of the session).

### 4.4 Reproduction/experiment outputs kept under `runs/scratch/build-recipe/`

* `candidate-b7ff1a88.so` — the staged candidate (copied back from the node).
* `relink-neither-063495c4.so` — 141 exports, 367 `JUMP_SLOT`, export set == deployed.
* `relink-noversion-script-207e542e.so` — 141 exports, 305 `JUMP_SLOT`.
* `relink-nodyn-42f54979.so` — 102 exports, 338 `JUMP_SLOT`.
* `link_cmd.txt` — the exact link command extracted with `ninja -t commands`.
* logs, cross file, `RESULT.md`.

> If L0 wants maximum structural fidelity to `e7514c41…` (141 exports / 367 `JUMP_SLOT`), the
> faithful artifact is `relink-neither-063495c4.so`. It is a manual relink of the ninja object set,
> not a ninja product. I did **not** stage it because the node write budget was one file; staging it
> would require a second `incoming/*.so` (L0's call).

---

## 5. What failed / what is NOT reproduced

1. **Byte-exact `e7514c41…` was NOT reproduced.** The recipe/shape was reproduced, but the exact
   sha needs (a) the full old source tree `scratch/build-cross-fix/src`, which was deleted
   (GOV-0012 freed 9.15G of build trees; `find` finds no `build-cross-fix`), and (b) the exact old
   `meson-private/cmd_line.txt`. `runs/scratch/f6/N1pp/` only preserves
   `src/gallium/drivers/lg1xx/` (39 files), not winsys/compiler or the meson setup
   (matches archived finding A-420④: "N1″ 完整构建源仍 UNKNOWN"). Therefore the byte-exact rebuild
   was not attempted; the staged candidate is the recipe applied to the current canonical source.
2. **Why the old tree's two linker probes failed = UNKNOWN** (see §2.3). The resulting link shape is
   verified and reproduced by a manual relink.
3. **Concurrent mutation of reference artifacts.** The hardoff artifact was rewritten during this
   session (see §1). In addition, my own `runs/scratch/build-recipe/build-hardon` was rebuilt by
   another process at 02:27 (full `ninja`, product `6da725d9…` / 111,339,368 B); the staged
   candidate is therefore identified by sha and preserved as `candidate-b7ff1a88.so`.
4. **Pre-existing (not mine) failure observed** in `runs/scratch/closed-decomp/build-cross.log`:
   ```
   ninja: Entering directory `runs/cross-accept/hardoff/mesa-src/../build-cross'
   [0/1] Regenerating build files
   /bin/sh: 1: /home/lionude/lg110-dev/build/env/x86-tools/bin/meson: not found
   FAILED: [code=127] build.ninja
   /home/lionude/lg110-dev/build/env/x86-tools/bin/meson --internal regenerate /home/lionude/lg110-cross/accept/hardoff/mesa-src .
   ninja: error: rebuilding 'build.ninja': subcommand failed
   ```
   (stale absolute path from before the hardoff tree was moved under `runs/`; not encountered in my
   build because I configured a fresh build dir.)
5. **Path discoveries that initially failed:** `~/.local/opt/lg1xx/.prefix-backups/` does not exist
   (`ls: 无法访问 …`); the actual durable backup dir is the node `~/tmp/7a2000/.prefix-backups/`.
   No node write was made there (read-only inspection).

---

## 6. One-line reproduction of the recipe (for a future full tree)

```bash
cd <RETIRED-OLD-WORKSPACE>/lg110-work
export PATH=$PWD/build/x86-build-tools/sysroot/usr/bin:$PWD/.x86-build-tools/bin:$PATH
export PYTHONPATH=$PWD/build/x86-build-tools:$PWD/vendor/re-toolchain/pylib-tools
export BISON_PKGDATADIR=$PWD/build/x86-build-tools/sysroot/usr/share/bison M4=$PWD/build/x86-build-tools/sysroot/usr/bin/m4
# source root at <tree>/src, build dir at <tree>/build, cross-file with
#   sys_root=<sysroot>, c=cpp=loongarch64-linux-gnu-gcc/g++-16, needs_exe_wrapper=true
meson setup <tree>/build <tree>/src --cross-file <cross.ini> \
  -Dgallium-drivers=lg1xx,softpipe -Dllvm=disabled -Dglvnd=false -Dplatforms=x11 \
  -Dgallium-va=disabled -Dvulkan-drivers=
# NO -U_FORTIFY_SOURCE / -D_FORTIFY_SOURCE=0 / -fno-stack-protector
ninja -C <tree>/build
```
Expected product: a `libgallium-26.3.0-devel.so` of the **111.30–111.34 MB** shape with
`__stack_chk_fail`/`__*_chk` imports. Its export surface is 141 if the version-script/dynamic-list
probes are false and 102 if they succeed.

---

## 7. L0 addendum — where the 39 extra exports come from, and install safety

### 7.1 Origin of the extra exports (answer to L0 Q1)

**VERIFIED: it is a linker-command difference, not a source or meson-option difference.**

Composition of the difference (`nm -D --defined-only`, versions stripped, `comm`):
`deployed 141` − `candidate 102` = **39 extra**, of which:
* 2 are shared-glapi: `_mesa_glapi_get_context`, `_mesa_glapi_get_dispatch`;
* 37 are weak libstdc++ template instantiations (`_ZNSt6vector…`, `_ZNSt7__cxx1112basic_string…`,
  `_ZNSt12_Vector_base…`, `_ZNSt8_Rb_tree…`, `_ZSt…`).

Neither group is produced by `-Dglapi`, `GLAPI_EXPORT_PROTO_ENTRY_POINTS`, `USE_LIBGLVND`,
`b_ndebug`, `default_library`, `b_lundef`, nor by a different Mesa source tree/resolver versions:
* Both the hardoff and the candidate compile commands contain
  `-DUSE_LIBGLVND=0 -DGLAPI_EXPORT_PROTO_ENTRY_POINTS=0`
  (candidate: `runs/scratch/build-recipe/build-hardon/compile_commands.json`).
* The symbols are **not** differences in code: with the version script active they are localized by
  `local: *` (and the unused ones dropped by `--gc-sections`), so candidate's full `.symtab` does
  not even contain `_mesa_glapi_get_context`; without the version script (`relink-neither`) the
  export set equals deployed's exactly (§2.3).
* Full `meson-info/intro-buildoptions.json` diff, hardoff vs candidate: **only 3 of 196 entries
  differ**, and all three are explained:
  ```
  c_args       : hardoff=['-U_FORTIFY_SOURCE','-D_FORTIFY_SOURCE=0','-fno-stack-protector']  candidate=[]
  cpp_args     : hardoff=['-U_FORTIFY_SOURCE','-D_FORTIFY_SOURCE=0','-fno-stack-protector']  candidate=[]
  pkg_config_path: hardoff=<old /home/lionude/lg110-cross/... sysroot>                        candidate=[]
  ```
  Identical and relevant-to-exports: `glvnd=disabled`, `b_lundef=True`, `default_library=shared`,
  `b_ndebug='if-release'`, `b_lto=False`, `buildtype=debugoptimized`, `optimization=2`,
  `debug=True`, `gallium-drivers=['lg1xx','softpipe']`, `llvm=disabled`, `platforms=['x11']`,
  `vulkan-drivers=[]`, `gallium-va=disabled`.
  (REF's own `intro-buildoptions.json` no longer exists — the old tree is deleted — so hardoff's,
  which is the same family and same probe environment, is the closest available authority.)
* The *mechanism*: Mesa auto-detects two linker features at `meson setup`
  (`mesa-src/meson.build:1826-1838`, `with_ld_version_script` via `cc.links(..., --version-script)`
  and `with_ld_dynamic_list` via `cc.links(..., --dynamic-list)`), then adds them in
  `mesa-src/src/gallium/targets/dri/meson.build:27-33`. The deployed link had both absent
  (verified by the 4-way relink matrix, §2.3). Why both probes failed in the old tree is UNKNOWN.

### 7.2 Node-prefix reference check (answer to L0 Q2)

Read-only `nm -D` on the node prefix `~/.local/opt/lg1xx/lib/loongarch64-linux-gnu/`
(all commands were `ssh … 'nm -D …'`; no node writes):

| prefix DSO | undefined refs to `@libgallium-26.3.0-devel.so` | missing in candidate's 102 exports |
|---|---|---|
| `libEGL.so.1.0.0` (Sep 8) | 65 | **0** |
| `libGL.so.1.2.0` (Sep 8) | 48 | **0** |
| `gbm/dri_gbm.so` | 17 | **0** |
| `libGLESv1_CM.so.1.1.0` | 1 | **0** |
| `libGLESv2.so.2.0.0` | 1 | **0** |
| `dri/libdril_dri.so` | 0 | 0 |
| `libgbm.so.1.0.0` | 0 | 0 |
| `libvulkan_lg1xx.so` | 0 | 0 |

Explicitly checked: **no** DSO in the prefix references `_mesa_glapi_get_context` or
`_mesa_glapi_get_dispatch` (grep over `nm -D --undefined-only` of all 8 DSOs → empty). The two
extra glapi symbols in the live `e7514c41…` are therefore **not consumed** by the installed stack.

The prefix's own undefined references that *are* used (`dri*`, `loader_dri3_*`,
`_mesa_glapi_get_dispatch_table_size`, `_mesa_glapi_get_proc_address`, `_mesa_glapi_set_context`,
`_mesa_glapi_set_dispatch`, `_mesa_glapi_tls_Dispatch`, `kopper*`, …) are all in the candidate's
102-export version-script list; `missing = 0` for every consumer.

### 7.3 Install verdict (answer to L0 Q3)

**Criterion (one line):** `install-so.sh install` of the candidate **is symbol-safe for the current
prefix** — the candidate's 102 defined exports are a superset of every `libgallium` symbol referenced
by all 8 prefix DSOs (0 missing), and no prefix DSO consumes the 39 symbols that are absent.

Recommended procedure (unchanged from the project's own runbook, `install-so.sh` already backs up
the live `.so` and verifies sha + 5 segments):

```bash
scp runs/scratch/build-recipe/candidate-b7ff1a88.so lionude@<testbed-node>:/tmp/cand-b7ff1a88.so
ssh lionude@<testbed-node> \
  '~/gpu-node/install-so.sh install /tmp/cand-b7ff1a88.so b7ff1a88db78e71b7081250b30e588b9216a6b6348a314bc21f855d437885212'
ssh lionude@<testbed-node> '~/gpu-node/install-so.sh list'
```
No whole-set (libGL/libEGL/libgbm/GLES) replacement is required for symbol-resolution reasons.

Caveats (report, do not hide):
* The prefix is **date-mixed** (libEGL/libGL/GLES/gbm from Sep 8 native GCC 14.2; `libgallium` is a
  Sep 11 cross GCC 16 build). That mixture is already live and working; the candidate preserves the
  same interface, so it is no worse.
* The candidate is a **cross** build with hardening ON, so runtime behaviour of the driver changes
  relative to the hardening-off hardoff experiment; the project's usual dump-only / regression gates
  still apply before declaring success.
* If a consumer *outside* the current prefix (e.g. a future closed-stack shim or a separately built
  libGL) ever needs one of the 39 symbols, the 102-export candidate would fail to load. The
  structurally faithful alternative is `relink-neither-063495c4.so` (141 exports / 367 `JUMP_SLOT`,
  export set identical to the live `e7514c41…`). If L0 prefers it, stage that file instead
  (one `incoming/*.so`), or build the whole set with the same recipe.

### 7.4 Note on L0's `.text` numbers

L0 reported REF `.text` 7,619,904 vs NEW 7,485,120. My measured values from `readelf -SW` are
10,145,100 (deployed `e7514c41…`) vs 10,014,824 (hardoff hardening-off at 02:23) — a +130,276 B
delta, same ~1.3 % magnitude as L0's ~+135 KB. I could not reproduce L0's absolute `.text` values;
they likely come from a different column/section parse. The delta and the conclusion are unaffected.
