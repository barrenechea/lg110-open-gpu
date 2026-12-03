# NODE-STEPS.cn.md — orch-buildopt 阶段二优化件（节点装件 + A/B 矩阵）

> ⛔⛔ **前置铁律：阶段一（fault 家族 / ZERO-ERROR）未达成前，本件（opt12 / full）不得作为验收件。**
> OPT-1/OPT-2 是**性能 / 可恢复性**项：阶段一未达成时桌面仍可能 fault、黑屏、ring timeout，
> 此时任何 fps 数字都不可当作“栈修好了”的证据，反之也不得把阶段一问题记到本件头上。
> 只有在阶段一 ZERO-ERROR（`orch-zeroerror/NODE-STEPS.md`）为 PASS 的同一 boot 窗内，才允许跑下面的 A/B。

- 执行者：**node-exec**（本席无节点权，`UNVERIFIED: 需真机`）。
- 件（二选一；**一窗一件、一变量**）：
  | 件 | 用途 | sha256 | size | `.text` sha256 | build-id |
  |---|---|---|---|---|---|
  | `opt12` | **纯性能件**：P1..P8(-P2) + OPT-1 + OPT-2 | `598d3426699bb201e886c5dae8e31796cdd8af9b3e4466d34d586772bfa2d483` | `109805712` | `684dfd87201bb2db7bddf1171b72180c1d83a8ea5be3e65d6835212b3892fd83` | `eada50e3e8553e9001ca6f876017665148726370` |
  | `full`  | **全合件**：上面 + P9(VAFIX-6) + P10(FS v0 修复) | `14d1d787ed11d1685e1679a1e7258e313546f733bbbe4425fd46d2bc5b429ffb` | `109818248` | `b8ee51eec06e5fd4d451f93c7d89f90fa0048df283fe97adf4e71a2c60ac4fe0` | `6a7e57698503b0a724de5b1a211aaaeb27023a93` |
- 路径：`runs/scratch/orch-buildopt/out/libgallium-26.3.0-devel.inservice-{opt12-<sha>,vafix6-v0fix-opt12-<sha>}.so`
- **P2 已被 OPT-2 取代**（同一门、逐字实现；门关时安装基线函数本体）——见 `CONFLICT.cn.md §C1`。

---

## 0. 前置（只读，先做）

```sh
SO=/home/lionude/.local/opt/lg1xx/lib/loongarch64-linux-gnu/libgallium-26.3.0-devel.so
sha256sum "$SO"; stat -c '%F %s %a %U:%G %i' "$SO"     # 记录“回退锚”（实测值）
pgrep -x Xorg | wc -l; pgrep -x kwin_x11 | wc -l
ps -eo stat= | grep -c '^D'                             # 必须 0，否则不开窗
dmesg -T | grep -c 'GPU fault detected'                 # 阶段一判据基线
```

**在役件现状**：`91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b` / size `109799432`
（**不是** `W4.sh` 内建默认的 `914e7c68…`）⇒ 装件必须 `--allow-sha-drift` 并显式给
`IN_SERVICE_SHA` / `IN_SERVICE_SIZE`，否则回退锚失效。

---

## 1. 装件（W4.sh；`--allow-sha-drift` + 显式在役锚）

```sh
cd <RETIRED-OLD-WORKSPACE>/lg110-work
CUR=$(sha256sum "$SO" | awk '{print $1}'); CURSZ=$(stat -c%s "$SO")
CAND=runs/scratch/orch-buildopt/out/libgallium-26.3.0-devel.inservice-opt12-598d3426699bb201e886c5dae8e31796cdd8af9b3e4466d34d586772bfa2d483.so

# 1.1 dry-run 预检（零写入）
sudo IN_SERVICE_SHA=$CUR IN_SERVICE_SIZE=$CURSZ \
     bash runs/scratch/orch-w4/W4.sh --dry-run --allow-sha-drift \
     --candidate "$PWD/$CAND" \
     --expect-sha 598d3426699bb201e886c5dae8e31796cdd8af9b3e4466d34d586772bfa2d483 \
     --size 109805712 --family vafix --activate none --out /home/lionude/tmp/w4-out-opt12

# 1.2 正式装（不自动重启）
sudo IN_SERVICE_SHA=$CUR IN_SERVICE_SIZE=$CURSZ \
     bash runs/scratch/orch-w4/W4.sh --go --allow-sha-drift \
     --candidate "$PWD/$CAND" \
     --expect-sha 598d3426699bb201e886c5dae8e31796cdd8af9b3e4466d34d586772bfa2d483 \
     --size 109805712 --family vafix --activate none --out /home/lionude/tmp/w4-out-opt12
```

- 全合件把 `CAND` / `--expect-sha` / `--size` 换成 full 件的三值即可。
- `--family` 给 `vafix` 或省略（`case *)` 只跑全局判据）；本窗族判据以 §4 的 gate A/B 为准。

**装后一条命令确认“新门真的在件”（在节点上直接对装好的文件做 `strings`）：**

```sh
strings -a "$SO" | grep -cE '^(LG1XX_TILE_PERM_CACHE|LG1XX_PIPE_FENCE_TIMEOUT_MS)$'   # 期望 2
strings -a "$SO" | grep -c '^\[lg1xx-fence\] call=lg1xx_pipe_fence_finish'            # 期望 1
```

`==2` ⇒ OPT-1/OPT-2 两个门字符串都已编入在役 `.so`；若为 `0/1`，说明装的是旧件或装错路径，
**不要继续判读**（先回 §0 核对 `sha256sum "$SO"` 与 §1 的 `--expect-sha`）。

---

## 2. 让门生效（每改一次 env 都要重载消费进程）

门是**被 GL 驱动进程继承的 env**：KWin 合成器与 GL 客户端都读它。按 `orch-perfacc/NODE-STEPS.md §2`
的既有口径，注入会话 env 后重启 kwin：

```sh
ENVF=~/.config/plasma-workspace/env/10-lg1xx-desktop.sh
cp -a "$ENVF" "$ENVF.bak-opt12.$(date -u +%Y%m%dT%H%M%SZ)"
# 追加/替换下面两行（示例：OPT-1 门开、OPT-2 门关）
#   export LG1XX_TILE_PERM_CACHE=1
#   export LG1XX_PIPE_FENCE_TIMEOUT_MS=0
systemctl --user restart plasma-kwin_x11.service; sleep 5
qdbus6 org.kde.KWin /KWin supportInformation 2>/dev/null | grep -i renderer   # 必须 Loongson LG110，不能 llvmpipe
```

断言 KWin 真继承到门（**必做，失败即停**）：

```sh
KP=$(pgrep -x kwin_x11 | head -1)
tr '\0' '\n' < /proc/$KP/environ | grep -E '^LG1XX_(TILE_PERM_CACHE|PIPE_FENCE_TIMEOUT_MS)='
```

---

## 3. A/B 矩阵（2×2；每次只动一个变量）

| 臂 | `LG1XX_TILE_PERM_CACHE` | `LG1XX_PIPE_FENCE_TIMEOUT_MS` | `LG1XX_PRESENT_DETILE` | 目的 |
|---|---|---|---|---|
| **A0** | `0`（旧逐像素 getenv） | `0` | 默认(1) | OPT-1 对照（慢臂） |
| **A1** | `1`（默认，查表） | `0` | 默认(1) | OPT-1 处理臂 |
| **F0** | `1` | `0`（legacy，安装基线函数） | 默认(1) | OPT-2 对照 |
| **F1** | `1` | `1000`（有界 1 s） | 默认(1) | OPT-2 处理臂 |

每臂同一 boot、同一会话、同一负载；用 `orch-perfacc` 套件采：

```sh
SUITE=<RETIRED-OLD-WORKSPACE>/lg110-work/runs/scratch/orch-perfacc; cd "$SUITE"
sha256sum -c SHA256SUMS && echo SUITE_SHA_OK
bash perf_probe.sh --phase before --out ~/perfacc/A0 --go --window-sec 90   # A0 臂
bash perf_probe.sh --phase after  --out ~/perfacc/A1 --go --window-sec 90   # A1 臂（改 env + 重启 kwin 后）
python3 perf_diff.py --a ~/perfacc/A0 --b ~/perfacc/A1 --out ~/perfacc/delta-A
tail -1 ~/perfacc/delta-A/PERF-DELTA.tsv      # PERF=PASS / FAIL
```

### 二值判据

**C1 — OPT-1 主判据（gate A/B）**：
```
FPS(A1) / FPS(A0) >= 5            且    两臂 stderr 的 `[dbg-present] DETILE w=` 行数 > 0
```
- 用 `perf_probe.sh` 的 `glxgears_fps_p50`（或 `glcount_fps_p50`）；两臂都要有 `DETILE` 行
  （`LG1XX_TRACE=1`；`DETILE==0` ⇒ 该负载不走去瓦片，换真实桌面 present / 移动窗口重测，**不得据未命中判 FAIL**）。
- 期望量级：A0→A1 应见 ~1 个数量级提升（`orch-optpatch/MEASURE.md`：0.52–5.13 → 14.5–119.6 fps 上限）。
- `FPS(A1)/FPS(A0) < 5` ⇒ 要么 OPT-1 门没生效（回 §2 核 `/proc/$KP/environ`），要么该负载不命中 detile。

**C2 — hp C-A 交叉判据（证明 present 去瓦片确实是单一最大头）**：
```
FPS(LG1XX_PRESENT_DETILE=0) / FPS(LG1XX_PRESENT_DETILE=1) >= 5   且   `[dbg-present] DETILE w=` 行数 > 0
```
- 在 **A0**（`TILE_PERM_CACHE=0`）上跑，得 hp C-A 原口径（慢态），确认瓶颈；
- 在 **A1**（`TILE_PERM_CACHE=1`）上复跑：比值应**塌缩到 ≈1**（去瓦片已被查表消掉），这是 OPT-1 生效的**旁证**。
- 判据要求的是它在 **A0** 臂成立；A1 臂的塌缩作为 corroborating。

**C3 — OPT-2 门关等价（功能没丢 + 基线路径）**：
```
F0 臂：`LG1XX_FENCE_TRACE=1` 时 `[lg1xx-fence]` 行数 == 0   （门关 ⇒ 安装基线函数，不打任何行）
F1 臂：`[lg1xx-fence] ... timeout=INFINITE cap_ms=1000` 行数 >= 1   （门开 ⇒ 有界实现生效）
```
配套：`grep -c 'ring gfx timeout'`、`P12-ring-timeout-count`、`P18-gpu-fault-per-min` 在 F1 不得高于 F0。

**C4 — OPT-2 不回归吞吐（它本来就不赚 fps）**：
```
| FPS(F1) - FPS(F0) | / FPS(F0) <= 0.10
```
- 超过 10% 的变慢 ⇒ 停 F1 臂回报（cap 太紧或上层把 false 当错误重试）。

**C5 — 全局 ZERO-ERROR（每臂都跑；不达则不判 A/B）**：
```
dFault == 0（同 boot 窗内）、`ps -eo stat= | grep -c '^D'` == 0、
`kwin_stack_gpu_wait_hits` == 0、`gl_renderer` 不含 llvmpipe
```

---

## 4. 判读与回退

- `PERF-DELTA.tsv` 末行 `PERF=PASS` + 上面的 C1..C5 分别为 YES ⇒ 该臂成立。
- 任一臂出现 `PERF=FAIL` 的 `GATE_FAIL:` ⇒ 按 `SUMMARY.txt` 的 `reasons=` 定位；`INSUFFICIENT_EVIDENCE:` 同判 FAIL（防“缺件即绿”）。
- 失败即停 → 回退：
  ```sh
  cp -a "$ENVF.bak-opt12.<UTC>" "$ENVF"      # 撤门
  sudo IN_SERVICE_SHA=$CUR IN_SERVICE_SIZE=$CURSZ bash runs/scratch/orch-w4/W4.sh --rollback --allow-sha-drift
  systemctl --user restart plasma-kwin_x11.service
  sha256sum "$SO"                             # == §0 记录的锚
  ```
- 回捞：`journalctl -b --no-pager > /tmp/opt12-fail.log`、`dmesg -T > /tmp/opt12-fail-dmesg.txt`、
  截屏 `/tmp/opt12-fail.png`；`journalctl -b --no-pager | grep -a '\[lg1xx-fence\]' | tail -20`。
