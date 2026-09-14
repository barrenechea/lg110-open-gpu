# ANCHOR-POLICY — 锚策略（不可变优先 + 受限自动重锚）

> 依据 `RULES.md` #11。目的：让「叙事文档被子代理持续追加 ⇒ 锚 sha 失配」不再靠人工临时救火，
> 而是**白名单化的受限重锚**，同时**保持未登记失配硬失败**。

---

## 1. 问题

`runs/scratch/*/FINDINGS.md`、`RESULT*.md` 这类**叙事文档会被反复追加**（例：本轮
`runs/scratch/orch-vmfault/FINDINGS.md` 444→603 行）。锚在它们上面的 STATE 行，其
`PROVENANCE.source_sha256` 随文件改动而失配，门禁 `check.sh` 的 A3 变红，此前每次手工重锚。

## 2. 策略

### 2.1 新事实优先锚在**不可变件**
优先级：`evidence/*` 日志 → 交付的 `.ko`/`.so`/`.tsv` → 快照 / sha 钉定件 → 单调追加的
结果表。不可变件 sha 天然稳定，不需要重锚。

### 2.2 必须锚在会变叙事文档时，强制登记
会变叙事文档（basename 命中统一正则
`^(RESULT|ADJUDICATION|REVERIFY|SUMMARY).*\.md$` 或 `^(FINDINGS|REPORT)\.md$`；
该 regex 同时用于 `gen_mutable_anchors.py` 与门禁 `verify_all.py` B21）
上的**每一个活锚**（`resolution_kind ∈ {direct, remap}`）都必须登记进
`runs/scratch/orch-hygiene/MUTABLE-ANCHORS.tsv`：

| 列 | 含义 |
|---|---|
| `fact_id` | 指向 `STATE.tsv` / `PROVENANCE.tsv` |
| `source_path` | 必须与 PROVENANCE 行的 `source_path` 完全一致 |
| `note` | 文档类型 + **期望 locator 在追加后稳定** + 「repin 仅重算 sha」 |

- 另可经 `gen_mutable_anchors.py` 的 `MANUAL` 表登记**非 `.md` 后缀但会被持续重写**的
  活体输出件（当前：`F001379` = xbench `test-output.txt`）。
- **归档副本（`resolution_kind=archive`）不登记**：归档树已冻结，属不可变件。
- 登记口径由 `gen_mutable_anchors.py` 机械生成（可重跑）；门禁 B20/B21 复核。

### 2.3 受限自动重锚（`repin.sh`）
`runs/scratch/orch-hygiene/repin.sh`：

```
bash repin.sh --apply      # 对登记行 sha 失配者: 重算 sha 回写 PROVENANCE.source_sha256 + append LEDGER
bash repin.sh --dry-run    # 只报告
bash repin.sh --selftest   # 临时副本自测（含「未登记失配必须 FAIL」反例），不碰真实文件
```

**硬边界**：
- 只改 `PROVENANCE.source_sha256` **一列**；`locator`、`resolved_path`、`resolution_kind`、
  STATE 的值 / verdict / status 一律不动。
- **只处理 `MUTABLE-ANCHORS.tsv` 里登记的 `fact_id`**；未登记行即使失配也不动。
- 每次实际重锚 append LEDGER（`actor=orch-hygiene`, `action=repin mutable anchor <fact_id>`）。

## 3. 门禁口径

- `check.sh` / `verify_all.py` 的 **A3 保持严格**：任何一行 sha 失配（无论是否登记）都 FAIL。
  即：登记行不是"自动通过"，而是"允许用 `repin.sh` 修复后再过"。
- 新增 **B20**：`MUTABLE-ANCHORS.tsv` 存在、无重复 `fact_id`、每行在 PROVENANCE 中
  `source_path` 一致且 resolved 文件存在。
- 新增 **B21**：所有**活**叙事文档锚（direct/remap）都已在 `MUTABLE-ANCHORS.tsv` 登记；
  漏登记即 FAIL（制度化，防止新叙事锚绕过策略）。
- 原 A0–A4、B0–B19 判据不变。
- **冻结基线随合法登记换代**：`runs/scratch/orch-adjudicate/check2.sh` 的 `2b` 以副本
  `runs/scratch/orch-adjudicate/evidence/conflicts.before.tsv` 与 `CONFLICTS.tsv` 逐字节相同
  来保证"候选不因裁定而减少"。**授权登记新冲突键**时（例：C-PERF-2 使 25→26），
  该冻结基线**同步换代**（重拷副本）并留痕；未经登记的候选删减仍判红。

## 4. 标准操作流程

1. 子代理追加叙事文档（`FINDINGS.md` 等）→ `check.sh` 的 A3 报出失配 fact_id。
2. 若该 fact_id 已在 `MUTABLE-ANCHORS.tsv`（正常情形）：
   `bash runs/scratch/orch-hygiene/repin.sh --apply` → 再跑 `check.sh` 应 PASS。
3. 若是**未登记**的叙事锚（B21 也会 FAIL）：先 `gen_mutable_anchors.py` 重新登记（或手工补一行），
   再 `repin.sh --apply`。
4. 提交时 LEDGER 已有重锚记录；未登记行失配不得用 `repin.sh` 掩盖。

## 5. 当前状态与局限

- 当前登记 **562 行 / 130 个文件**（`runs/scratch/*/RESULT*.md`、`FINDINGS.md`、`REVERIFY.md` 等活文件 +
  手工登记的 xbench `test-output.txt`）。
- **局限**：`repin.sh` 只重算 sha，**不校验**被锚行的文本是否仍存在/语义是否未变；因此
  `note` 要求这些文档按**追加式**使用、locator 指向的行必须稳定。若文档被**重写**而非追加，
  重锚会掩盖语义漂移——此时应改锚到不可变件，而不是重锚。
- 归档侧 260 `archive` + 124 `remap` 的原文复核仍按 `resolved_path` 走（LLM 不读旧文档规则不变）。
