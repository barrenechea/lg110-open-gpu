# CONFLICT.cn.md — orch-buildopt 合并冲突登记与处置（P2 vs OPT-2、基线 drift、工具链）

本文件记录把 `orch-optpatch` 的两份阶段二优化补丁并进**合并件**（P1..P8）时实际遇到的三处冲突，
以及各自的处置与可复现证据。所有结论均在本构建树（`runs/scratch/orch-build-combined/work/acobuild`）上取得。

---

## C1（真冲突·已解）OPT-2 与 P2 不能共存：`fuzz 1` 命中 ⇒ 重复静态函数定义

### 事实

- **P2** = `runs/scratch/orch-nirreject/proposed-pipe-fence-timeout.patch`（P1..P8 中的第 2 条，**已在在役 `91dcbd64` 件里**）。
  它把 `LG1XX_PIPE_FENCE_TIMEOUT_MS` 的有界逻辑**内联进 `lg1xx_pipe_fence_finish` 本体**，
  并在其前插入 3 个静态辅助函数 `lg1xx_pipe_fence_timeout_ms/trace/trace_all`。
- **OPT-2** = `patches/proposed-opt2-pipe-fence-timeout-cap.patch`（基线 = `src-driver`，该树**没有 P2**）。
  它**也**插入同名的 3 个辅助函数，另加**新函数** `lg1xx_pipe_fence_finish_capped()`，并把安装点改成按门二选一。
- 在 P2 之上直接打 OPT-2：`patch` **不会拒绝**——hunk#1 以 `fuzz 1` 命中，于是同名静态函数被定义两次 ⇒ 编译必挂。

### 复现（命令与输出，原始日志见 `evidence/conflict-probe/`）

```sh
# 基线：本构建树 BASE 的 lg1xx_screen.c（evidence/base-src/lg1xx_screen.c, sha d26bea85…）
cd runs/scratch/orch-buildopt/evidence/conflict-probe
patch -p1 --no-backup-if-mismatch < ../../../orch-nirreject/proposed-pipe-fence-timeout.patch
#   Hunk #1 succeeded at 1555 (offset 42 lines).  Hunk #2 succeeded at 1611 (offset 42 lines).  rc=0
patch -p1 --no-backup-if-mismatch < ../../patches/proposed-opt2-pipe-fence-timeout-cap.patch
#   Hunk #1 succeeded at 1643 with fuzz 1 (offset 110 lines).   <-- 关键：fuzz 1
#   Hunk #2 succeeded at 1782 (offset 110 lines).                rc=0
grep -cE '^lg1xx_pipe_fence_timeout_ms\(void\)' src/.../lg1xx_screen.c   # -> 2
grep -cE '^lg1xx_pipe_fence_trace\(void\)'      src/.../lg1xx_screen.c   # -> 2
grep -cE '^lg1xx_pipe_fence_trace_all\(void\)'  src/.../lg1xx_screen.c   # -> 2
```

产物：`evidence/conflict-probe/CONFLICT-PROBE.txt`、`screen-P2-then-OPT2-naive.c`（含重复定义的原始文本）。

### 处置（已采纳）：**在 P1..P8 之后回退 P2，由 OPT-2 取代之**

`run-buildopt.sh` 的实际步骤串：

```
P1, P3, P4, P5, P6, P7, P8   ->  rev P2  ->  OPT-1  ->  OPT-2        (opt12 件)
P1, P3, P4, P5, P6, P7, P8   ->  rev P2  ->  OPT-1  ->  OPT-2 -> P9 -> P10   (全合件)
```

- 回退 P2 后打 OPT-2：`patch` 报告 **offset 53、无 fuzz**，`lg1xx_pipe_fence_timeout_ms/trace_all/finish_capped`
  定义数各为 **1**（脚本内 `DEFCOUNT` 断言，日志 `DEFCOUNT …=1`）。
- **P2 的功能没有丢**：OPT-2 的 3 个辅助函数与 P2 逐字相同；有界逻辑进 `lg1xx_pipe_fence_finish_capped()`，
  安装点 `pscreen->fence_finish = lg1xx_pipe_fence_timeout_ms() ? …_capped : lg1xx_pipe_fence_finish;`。
  同一门名、同一语义（`0 < n <= 3600000`，只裁 `OS_TIMEOUT_INFINITE`，越界/未设=关）、同一 `[lg1xx-fence]` 格式串。
- **比 P2 更强**：门关（未设/`=0`）时安装的是**基线函数本体**，`lg1xx_pipe_fence_finish` 的函数段与基线**逐字节相同**
  （`GATE-OFF-EVIDENCE.txt §3`）。在役件在门关时仍执行带 getenv 的 P2 版本（行为等价但指令不同）。
- 增量补丁已固化为 `patches/increment-opt2-backout-P2.patch`（只回退 P2 引入的那一处 screen.c 改动，
  不触碰 P1/P3..P8），由 `diff -u screen-postP8.c screen-postP8-minusP2.c` 生成。

---

## C2（规格冲突·已按硬门优先处置）任务书要求 gcc-15，但在役件/构建树是 gcc-16

### 事实

- 任务书纪律行：`CROSS_COMPILE=loongarch64-linux-gnu-`（GCC 15.2.0，**不能用 gcc-16**）。
- 在役合并件的 `.comment`：`GCC: (Ubuntu 16-20260322-1ubuntu1) 16.0.1 20260322 (experimental) [trunk r16-8246-g569ace1fa50]`。
- 本构建树 `work/acobuild/build/build.ninja` 的唯一编译器：`loongarch64-linux-gnu-gcc-16`（全部 8 个既有 Mesa 构建树同此）。
- `/usr/bin/loongarch64-linux-gnu-gcc` 实为 `…-gcc-15` 的软链，但 `build.ninja` 硬编码 `-16`。

### 处置：沿用 gcc-16（父席已批准），并显式登记为偏离

- 任务书第 2 条硬门 = “P1..P8 产物与在役 `91dcbd64…so` **逐字节相同**，不同即 ABORT”。
  用 gcc-15 重编**不可能**满足该门 ⇒ 若改用 gcc-15 只能 ABORT，交付为空。
- 父席确认：**“必须 gcc-15、不能用 gcc-16”只适用于内核 KO**（gcc-16 会给 KO 发 `R_LARCH_CALL36`(110) 重定位，内核拒收）；
  Mesa 用户态 `.so` 无此约束，其硬门是逐字节复现在役件。故 **Mesa 件用 gcc-16 是正确的**。
- 记录：`BUILD.tsv` 的 `meta.toolchain*` 与 `*_comment` 字段同时给出在役件与两个新件的 `.comment` 原文，
  证明“工具链与在役件一致”。

---

## C3（基线 drift·已解）OPT-2 补丁基线 `89aef9d5` ≠ 本构建树 BASE `d26bea85`

### 事实

| 文件 | 补丁基线（`CHAIN/03-mesa-lg1xx/src-driver`） | 本构建树 BASE | 是否一致 |
|---|---|---|---|
| `lg1xx_state_map.h` | `9c81377f…` | `9c81377f…` | ✅ |
| `lg1xx_state_map.c` | `ca706d12…` | `ca706d12…` | ✅ |
| `lg1xx_context.c`   | `f26d375d…` | `f26d375d…` | ✅ |
| `lg1xx_screen.c`    | `89aef9d5…` | `d26bea85…`（= tiling-runpath-fix 变体） | ❌ drift |

- 与 `orch-optpatch/NEUTRALITY.md` 的 drift 声明一致。OPT-1 的 3 个文件不受影响，`patch -p1` 直接 rc=0。
- OPT-2 在**纯 BASE** 上 dry-run：hunk#1 `offset 42`、hunk#2 `offset 42`，rc=0（无 fuzz）。
- OPT-2 在本构建树里是在 **P1..P8(-P2) 之后**打的：hunk#1 `offset 53`、hunk#2 `offset 53`，rc=0（无 fuzz）。
  偏移来自 P4/P5 对 `lg1xx_context.c`/`lg1xx_screen.c` 的行数增量，上下文锚点本身匹配。

### 处置

没有“硬打”：先 dry-run 确认上下文锚点，再在回退 P2 之后应用；`--fuzz=0` 强制不容忍模糊匹配。
若将来换树导致 rc≠0 或 fuzz>0，脚本的 `apply` 会 `POPT*_FAIL` 并回退 BASE，不会静默错打。

---

## C4（非冲突·已核对）OPT-1 三文件基线逐字节一致

`lg1xx_state_map.h 9c81377f / lg1xx_state_map.c ca706d12 / lg1xx_context.c f26d375d` 全部与补丁基线一致，
且 `patch -p1 --dry-run --fuzz=0` rc=0。OPT-1 是**纯插入**（`ADDITIONS_ONLY … removed_lines=0`，
见 `GATE-OFF-EVIDENCE.txt §2`），故无 drift 风险。
