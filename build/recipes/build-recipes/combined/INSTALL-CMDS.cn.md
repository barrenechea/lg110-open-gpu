# INSTALL-CMDS.cn.md — node install / rollback for the combined .so

## ⚠ 风险（置顶，必读）

1. **推荐件 = v2 `474bdc45…`**（`inservice-lincb-v2`）。v2 的 **门关路径 .text 与 merged `91dcbd64` 逐字节相同**
   （`7f054e09… == 7f054e09…`，见 `NEUTRALITY.tsv` L5''），⇒ v2 的"门关 = 回退"承诺成立，回退可走
   `LG1XX_CB_DISPLAY_LINEAR=0`，也可换回 `91dcbd64`。
2. **对照件 `inservice-lincb` `14ada12d…` 的门关路径不字节等同**（三变体 `02e7414e`/`63a5f620`/`2ccdc291` vs
   merged `7f054e09`；`NEUTRALITY.tsv` L5 = FAIL）。若装的是 `14ada12d`，则**回退手段只剩"换回 `91dcbd64`"**，
   **不能**依赖 env 门；此时 §8 的现场对照若不逐项相等，即证明"门关=回退"不成立。
3. 本席未装节点、未做真机；§8 是唯一可采信的现场替代证据（无字节等同时）。

Offline seat: these are the **node-side** commands only. Not executed here (no node access).

- CAND (this build): `libgallium-26.3.0-devel.inservice-combined-91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b.so`
  - sha256 `91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b` · 109799432 B
  - path (workspace): `runs/scratch/orch-build-combined/out/`
- ROLLBACK target (currently installed allfix2): `fdcee15dc67bcf14eb19c0cc0d85b1cfa129bddd082e847a25b255887356d7f2`
  - `fdcee15d…` = vafix5 + pipe-fence-timeout + fence-real-ring + cursor-srd + ecanceled-retire + nirreject (built by orch-nirreject).

## 1. Stage the candidate to the node
```sh
# from the workstation (not run by this offline seat):
scp runs/scratch/orch-build-combined/out/libgallium-26.3.0-devel.inservice-combined-91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b.so \
    lionude@<testbed-node>:~/tmp/7a2000/incoming/
```

## 2. Install the combined candidate (node)
```sh
SO=~/tmp/7a2000/incoming/libgallium-26.3.0-devel.inservice-combined-91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b.so
SHA=91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b
~/gpu-node/install-so.sh install "$SO" "$SHA"
```
The script should print its five-stage SAME self-check; require exit 0 and the in-place sha == `$SHA`.

## 3. Rollback to fdcee15d (allfix2)
```sh
# if the previous .so is in the node backup area (install-so.sh keeps backups):
~/gpu-node/install-so.sh install \
  ~/tmp/7a2000/.prefix-backups/libgallium-26.3.0-devel.so.fdcee15d* \
  fdcee15dc67bcf14eb19c0cc0d85b1cfa129bddd082e847a25b255887356d7f2
```
If no backup file exists on the node, re-stage the allfix2 artifact from the workspace:
`runs/scratch/orch-nirreject/out/libgallium-26.3.0-devel.inservice-allfix2-fdcee15dc67bcf14eb19c0cc0d85b1cfa129bddd082e847a25b255887356d7f2.so`
(same sha), then run the same `install` line with that path.

## 4. Repo `install-so.sh` alternative (auditable version)
```sh
tools/drm/install-so.sh --src "$SO" \
  --prefix ~/.local/opt/lg1xx/lib/loongarch64-linux-gnu \
  --expect-sha "$SHA" \
  --knobs "LG1XX_ECANCELED_RETIRE,LG1XX_SRD_PITCH_FROM_BO,LG1XX_SRD_LAYOUT_TRACE,LG1XX_SRD_TILED_FORCE,LG1XX_PIPE_FENCE_TIMEOUT_MS,LG1XX_FENCE_TRACE,LG1XX_ACO_FLT_BRANCH,LG1XX_ACO_DERIV_DEGRADE,LG1XX_ACO_TRACE_REJECT,LG1XX_REAL_IBO"
```

## 5. Post-install checks (node)
```sh
P=~/.local/opt/lg1xx/lib/loongarch64-linux-gnu/libgallium-26.3.0-devel.so
sha256sum "$P"          # == 91dcbd64…
strings -a "$P" | grep -c '^LG1XX_REAL_IBO$'   # == 1
# gate OFF (default) run, then gate ON:
LG1XX_REAL_IBO=1 <gl-client>     # real IBO CPU de-index (route B)
# opcover has no gate: slt/sge/seq/sne are accepted unconditionally
```

## 6. Notes
- Combined = in-service allfix2 lineage + `proposed-lg1xx-opcover.patch` (isel: nir_op_slt/sge/seq/sne) + `proposed-lg1xx-ibo.patch` (context.c/h: CPU de-index, gate `LG1XX_REAL_IBO` default OFF).
- Object diff vs the lineage base is exactly 4 TUs (isel/context/screen/winsys); `UNEXPECTED=0`.
- Local offline proof: base harness → REJECT for slt/sge/seq/sne; combined harness (same isel sha `fe1bfbdf`) → ACCEPT 17 dwords. See `evidence/opcover-slt-ab.tsv`.

---

## 7. lincb (CB display linear, default ON) — preset artifact

### 7.1 推荐件 — v2（门关字节等同）

- CAND: `libgallium-26.3.0-devel.inservice-lincb-v2-474bdc45cf3296caf8d7d15c2ab49393eddedcc7df29490cb5ed0308686212cd.so`
  - sha256 `474bdc45cf3296caf8d7d15c2ab49393eddedcc7df29490cb5ed0308686212cd` · 109800016 B · build-id `06f9d958d66f277a903dbc9fde9a91d067c454e7`
  - `.text 9d4de4156d2dd283aa3f6530b744196a9dd352cbe8d076a36dff45f83724af1a`
  - = combined `91dcbd64…` + `evidence/proposed-cb-display-linear-v2.patch`（additive：原路径一字不动 + gated tail blocks）
  - **门关（`lg1xx_cb_display_linear()` 硬编码 false）的 `.text` = `7f054e09…` == merged `91dcbd64` 的 `.text`** ⇒ 门关字节等同（`NEUTRALITY.tsv` L5''）。

Install (node):
```sh
SO=~/tmp/7a2000/incoming/libgallium-26.3.0-devel.inservice-lincb-v2-474bdc45cf3296caf8d7d15c2ab49393eddedcc7df29490cb5ed0308686212cd.so
SHA=474bdc45cf3296caf8d7d15c2ab49393eddedcc7df29490cb5ed0308686212cd
~/gpu-node/install-so.sh install "$SO" "$SHA"
```
门关（回退到历史行为）：`LG1XX_CB_DISPLAY_LINEAR=0`（也认 `off/no/false`）；整件回退：换回 `91dcbd64…`（§3/§7.3）。

### 7.2 对照件 — patch-9 原样（门关不字节等同，**不推荐装**）

- `libgallium-26.3.0-devel.inservice-lincb-14ada12ddf954a8a6031ca82f2975d0204aa68ac3e9178f371b11d93717509d4.so`
  - sha256 `14ada12ddf954a8a6031ca82f2975d0204aa68ac3e9178f371b11d93717509d4` · 109799776 B · build-id `1a97aed93606004bffe62135454fa94171b4eb38` · `.text 8ffe7ff1…`
  - 门关变体 `.text`：A `02e7414e` / B `63a5f620` / C `2ccdc291`，**均 ≠ merged `7f054e09`** ⇒ 见置顶风险 2。

### 7.3 Rollback

```sh
# 回到 combined（无 CB-linear）：
~/gpu-node/install-so.sh install \
  <path>/libgallium-26.3.0-devel.inservice-combined-91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b.so \
  91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b
# 回到节点原在役 allfix2：
#   fdcee15dc67bcf14eb19c0cc0d85b1cfa129bddd082e847a25b255887356d7f2（见 §3）
```

Knobs for the repo installer: the 11 gates plus `LG1XX_CB_DISPLAY_LINEAR`.
```sh
tools/drm/install-so.sh --src "$SO" \
  --prefix ~/.local/opt/lg1xx/lib/loongarch64-linux-gnu \
  --expect-sha "$SHA" \
  --knobs "LG1XX_ECANCELED_RETIRE,LG1XX_SRD_PITCH_FROM_BO,LG1XX_SRD_LAYOUT_TRACE,LG1XX_SRD_TILED_FORCE,LG1XX_PIPE_FENCE_TIMEOUT_MS,LG1XX_FENCE_TRACE,LG1XX_ACO_FLT_BRANCH,LG1XX_ACO_DERIV_DEGRADE,LG1XX_ACO_TRACE_REJECT,LG1XX_REAL_IBO,LG1XX_CB_DISPLAY_LINEAR"
```

---

## 8. 现场替代证据（无字节等同时的判据；节点执行，只读 + 换件）

目的：在同一臂、同口径下，逐项对照 **`LG1XX_CB_DISPLAY_LINEAR=0` 的 lincb/v2** 与 **merged `91dcbd64`**
的抓帧数值；**逐项完全相等**才判 `behavior neutral PASS`，否则 `FAIL` 并列出差异项。
（v2 已字节等同，本节是冗余保险；patch-9 `14ada12d` 若被装，本节是唯一可采信证据。）

**臂定义**（除换件与 env 外，其余完全一致：同 probe、同分辨率、同画面、同窗口）：
```sh
# 臂 M（merged，91dcbd64）           : 不设 LG1XX_CB_DISPLAY_LINEAR
# 臂 L0（lincb/v2 + gate OFF）       : LG1XX_CB_DISPLAY_LINEAR=0
```

**步骤（节点）**：
```sh
P=~/.local/opt/lg1xx/lib/loongarch64-linux-gnu/libgallium-26.3.0-devel.so
OUT=~/tmp/7a2000/lincb-ab; mkdir -p $OUT
# --- 臂 M ---
~/gpu-node/install-so.sh install <path>/libgallium-…combined-91dcbd64….so 91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b
env -u LG1XX_CB_DISPLAY_LINEAR ~/gpu-node/plane_fb_probe --dump-fb $OUT/M.ppm --dump-raw
bash runs/scratch/orch-accept-v2/accept.sh --run --only P6-no-4x15-pattern --ppm $OUT/M.ppm   # 或 ppm-structure.py
# --- 臂 L0 ---
~/gpu-node/install-so.sh install <path>/libgallium-…lincb-v2-474bdc45….so 474bdc45cf3296caf8d7d15c2ab49393eddedcc7df29490cb5ed0308686212cd
LG1XX_CB_DISPLAY_LINEAR=0 ~/gpu-node/plane_fb_probe --dump-fb $OUT/L0.ppm --dump-raw
bash runs/scratch/orch-accept-v2/accept.sh --run --only P6-no-4x15-pattern --ppm $OUT/L0.ppm
```

**逐项对照（要求每项完全相等，容差 0）**：

| # | 指标 | 来源 |
|---|---|---|
| 1 | `distinct`（不同色计数） | `ppm-structure.py` / accept-v2 P3 |
| 2 | `colmean_mean` / `col-avg`（列均值） | `ppm-structure.py` |
| 3 | `seam@479`、`seam@959`、`seam@1439` | accept-v2 P6 |
| 4 | 黑带 x 范围（`black x-range`：起/止列） | `ppm-structure.py`（非黑列区间） |
| 5 | `col_ac_lag32`、`col_ac_lag128` | accept-v2 P6 / `orch-live/STRUCTURE.md` |
| 6 | `STRIPS_H` 及 `major_bands_count` | `orch-live/ppm-to-png-structure.py`；accept-v2 P8 |

判定：六项全等 ⇒ `PASS`；任一不等 ⇒ `FAIL`，记录 `(指标, M 值, L0 值, Δ)`。
**若 FAIL，则（对 `14ada12d`）"门关=回退"承诺不成立 ⇒ 只能换回 `91dcbd64`；对 v2 则应复查是否装错件/env 未生效。**

