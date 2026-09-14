#!/usr/bin/env bash
# repin.sh — 受限自动重锚（只对 MUTABLE-ANCHORS.tsv 登记的 fact_id）
#
# 用法:
#   bash repin.sh [--apply|--dry-run|--selftest]
#     --apply     默认: 对登记行中 sha 失配者, 重算 sha 回写 PROVENANCE.source_sha256, 并 append LEDGER
#     --dry-run   只报告, 不写任何文件
#     --selftest  临时副本自测（含「未登记行失配必须 FAIL」反例）, 不触碰真实文件
#
# 只改一列: source_sha256。locator / STATE 值 / verdict / resolved_path / resolution_kind 一律不动。
# **未登记行失配不会被本脚本修复** —— check.sh 的 A3 仍会 FAIL（禁止全局自动重锚）。
#
# 受保护文件名统一正则（与 gen_mutable_anchors.py / verify_all.py B21 同源）:
#   PROTECTED_RE='^(RESULT|ADJUDICATION|REVERIFY|SUMMARY).*\.md$|^(FINDINGS|REPORT)\.md$'
# 命中该正则的**活**锚必须登记进 MUTABLE-ANCHORS.tsv（外加 MANUAL 活体输出件如 xbench test-output.txt）。
PROTECTED_RE='^(RESULT|ADJUDICATION|REVERIFY|SUMMARY).*\.md$|^(FINDINGS|REPORT)\.md$'
#
# 可覆盖环境变量（自测用）: ORCH_WS ORCH_PROV ORCH_MUTABLE ORCH_LEDGER
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WS="${ORCH_WS:-$(cd "$HERE/../../.." && pwd)}"
PROV="${ORCH_PROV:-$WS/PROVENANCE.tsv}"
MUT="${ORCH_MUTABLE:-$HERE/MUTABLE-ANCHORS.tsv}"
LEDGER="${ORCH_LEDGER:-$WS/LEDGER.tsv}"
MODE="${1:---apply}"

run_core() {  # $1 = apply|dry-run
  python3 - "$PROV" "$MUT" "$LEDGER" "$WS" "$1" <<'PY'
import datetime, hashlib, os, sys

prov, mut, ledger, ws, mode = sys.argv[1:6]
if mode not in ("apply", "dry-run"):
    sys.exit("bad mode: %s" % mode)

def sha256(p):
    h = hashlib.sha256()
    with open(p, "rb") as fh:
        for c in iter(lambda: fh.read(1 << 20), b""):
            h.update(c)
    return h.hexdigest()

# --- MUTABLE-ANCHORS.tsv (fact_id, source_path, note) ---
with open(mut, encoding="utf-8") as fh:
    mraw = [l for l in fh.read().split("\n") if l.strip()]
if mraw[0].split("\t")[:2] != ["fact_id", "source_path"]:
    sys.exit("MUTABLE-ANCHORS.tsv header unexpected: %s" % mraw[0])
reg = {}
for ln in mraw[1:]:
    r = ln.split("\t")
    if len(r) < 2:
        sys.exit("short row in MUTABLE-ANCHORS: %r" % ln)
    if r[0] in reg:
        sys.exit("duplicate fact_id in MUTABLE-ANCHORS: %s" % r[0])
    reg[r[0]] = (r[1], r[2] if len(r) > 2 else "")

# --- PROVENANCE.tsv ---
with open(prov, encoding="utf-8") as fh:
    raw = fh.read().split("\n")
if raw and raw[-1] == "":
    raw.pop()
hdr = raw[0].split("\t")
idx = {n: k for k, n in enumerate(hdr)}
for col in ("fact_id", "source_path", "source_sha256", "resolved_path", "resolution_kind"):
    if col not in idx:
        sys.exit("PROVENANCE missing column: %s" % col)
rows = [r.split("\t") for r in raw[1:]]
byid = {r[idx["fact_id"]]: r for r in rows}

# --- 单次遍历: 每行实算 sha ---
actual, missing = {}, set()
for r in rows:
    fid = r[idx["fact_id"]]
    rp = r[idx["resolved_path"]]
    ap = rp if os.path.isabs(rp) else os.path.join(ws, rp)
    if not os.path.isfile(ap):
        missing.add(fid)
        continue
    actual[fid] = sha256(ap)

# --- 登记行: 失配 => 重锚 ---
errors, repins = [], []
for fid, (sp, _note) in reg.items():
    r = byid.get(fid)
    if r is None:
        errors.append("registered fact_id not in PROVENANCE: %s" % fid)
        continue
    if r[idx["source_path"]] != sp:
        errors.append("registry source_path mismatch for %s: %s != %s"
                      % (fid, sp, r[idx["source_path"]]))
        continue
    if fid in missing:
        errors.append("registered resolved file missing: %s" % fid)
        continue
    if actual[fid] != r[idx["source_sha256"]]:
        repins.append((fid, sp, r[idx["source_sha256"]], actual[fid]))
        if mode == "apply":
            r[idx["source_sha256"]] = actual[fid]

if mode == "apply" and repins:
    with open(prov, "w", encoding="utf-8") as fh:
        fh.write("\t".join(hdr) + "\n")
        for r in rows:
            fh.write("\t".join(r) + "\n")
    ts = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
    with open(ledger, "a", encoding="utf-8") as fh:
        for fid, sp, old, new in repins:
            fh.write("%s\t%s\t%s\t%s\t%s\t%s\n"
                     % (ts, "orch-hygiene", "repin mutable anchor %s" % fid,
                        "REPINNED", sp, "source_sha256 %s -> %s" % (old[:12], new[:12])))

# --- 未登记行失配（必须留给 check.sh A3 FAIL） ---
unreg_mis = sorted(fid for fid in actual
                   if fid not in reg and actual[fid] != byid[fid][idx["source_sha256"]])
print("registered=%d repinnable=%d repinned=%d unregistered_mismatch=%d resolved_missing=%d errors=%d mode=%s"
      % (len(reg), len(repins), len(repins) if mode == "apply" else 0,
         len(unreg_mis), len(missing), len(errors), mode))
for fid, sp, old, new in repins:
    print("  %s  %s  %s -> %s" % ("REPIN" if mode == "apply" else "WOULD-REPIN", fid, sp, new[:12]))
for fid in unreg_mis[:10]:
    print("  UNREGISTERED-MISMATCH %s  %s (repin 拒绝, check.sh A3 必须 FAIL)"
          % (fid, byid[fid][idx["source_path"]]))
for e in errors:
    print("  ERROR %s" % e)
sys.exit(1 if errors else 0)
PY
}

case "$MODE" in
  --apply|apply)      run_core apply ;;
  --dry-run|dry-run)  run_core dry-run ;;
  --selftest)
    set -uo pipefail
    TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
    cp "$PROV" "$TMP/prov.tsv"
    cp "$MUT" "$TMP/mut.tsv"
    printf 'ts_utc\tactor\taction\tverdict\tevidence\tmeasurements\n' > "$TMP/ledger.tsv"
    echo "== repin.sh selftest (tmp=$TMP) =="
    # 取 1 个登记 fid + 1 个未登记 fid, 各把 source_sha256 改成全 0
    read -r REG_FID UNREG_FID < <(python3 - "$PROV" "$MUT" <<'PY'
import sys
prov, mut = sys.argv[1], sys.argv[2]
reg = {l.split("\t")[0] for l in open(mut, encoding="utf-8").read().split("\n")[1:] if l.strip()}
hdr, rows = None, []
for k, l in enumerate(open(prov, encoding="utf-8").read().split("\n")):
    if not l.strip():
        continue
    if hdr is None:
        hdr = l.split("\t"); i = {n: j for j, n in enumerate(hdr)}; continue
    rows.append(l.split("\t"))
reg_fid = next(r[i["fact_id"]] for r in rows if r[i["fact_id"]] in reg)
unreg_fid = next(r[i["fact_id"]] for r in rows
                 if r[i["fact_id"]] not in reg and r[i["resolution_kind"]] == "direct")
print(reg_fid, unreg_fid)
PY
)
    echo "registered_fid=$REG_FID unregistered_fid=$UNREG_FID (both sha corrupted to 0)"
    python3 - "$TMP/prov.tsv" "$REG_FID" "$UNREG_FID" <<'PY'
import sys
p, a, b = sys.argv[1], sys.argv[2], sys.argv[3]
lines = open(p, encoding="utf-8").read().split("\n")
hdr = lines[0].split("\t"); i = hdr.index("source_sha256"); f = hdr.index("fact_id")
out = []
for k, l in enumerate(lines):
    if k == 0 or not l.strip():
        out.append(l); continue
    r = l.split("\t")
    if r[f] in (a, b):
        r[i] = "0" * 64
    out.append("\t".join(r))
open(p, "w", encoding="utf-8").write("\n".join(out))
PY
    ORCH_PROV="$TMP/prov.tsv" ORCH_MUTABLE="$TMP/mut.tsv" ORCH_LEDGER="$TMP/ledger.tsv" \
      ORCH_WS="$WS" bash "$0" --apply
    echo "--- assertions ---"
    python3 - "$TMP/prov.tsv" "$TMP/ledger.tsv" "$REG_FID" "$UNREG_FID" "$WS" <<'PY'
import hashlib, os, sys
prov, ledger, reg_fid, unreg_fid, ws = sys.argv[1:6]

def sha(p):
    h = hashlib.sha256()
    with open(p, "rb") as fh:
        for c in iter(lambda: fh.read(1 << 20), b""):
            h.update(c)
    return h.hexdigest()

hdr, rows = None, []
for l in open(prov, encoding="utf-8").read().split("\n"):
    if not l.strip():
        continue
    if hdr is None:
        hdr = l.split("\t"); i = {n: j for j, n in enumerate(hdr)}; continue
    rows.append(l.split("\t"))
by = {r[i["fact_id"]]: r for r in rows}
ok = True

def real_sha(fid):
    rp = by[fid][i["resolved_path"]]
    return sha(rp if os.path.isabs(rp) else os.path.join(ws, rp))

# 1) 登记行应已被 repin 成真 sha
if by[reg_fid][i["source_sha256"]] != real_sha(reg_fid):
    print("FAIL: registered row %s not repinned" % reg_fid); ok = False
else:
    print("PASS: registered row %s repinned to true sha" % reg_fid)
# 2) 未登记行必须保持失配（不许被自动重锚）
if by[unreg_fid][i["source_sha256"]] != "0" * 64:
    print("FAIL: unregistered row %s was modified" % unreg_fid); ok = False
else:
    print("PASS: unregistered row %s left mismatched (repin refused)" % unreg_fid)
# 3) LEDGER 只在有 repin 时追加（且 1 行）
led = [l for l in open(ledger, encoding="utf-8").read().split("\n") if l.strip()]
print("PASS: ledger rows=%d (header+1 repin)" % len(led) if len(led) == 2
      else "FAIL: ledger rows=%d expected 2" % len(led))
if len(led) != 2:
    ok = False
sys.exit(0 if ok else 1)
PY
    rc_assert=$?
    echo "--- reverse example: real gate against temp PROVENANCE (unregistered mismatch) ---"
    set +e
    OUT="$(ORCH_PROV="$TMP/prov.tsv" python3 "$HERE/verify_all.py" 2>&1)"
    rc_gate=$?
    set -e
    echo "$OUT" | grep -E 'FAIL A3|RESULT:' || true
    if [ "$rc_gate" -ne 0 ] && echo "$OUT" | grep -q "FAIL A3"; then
      echo "PASS: unregistered mismatch => check gate FAIL (rc=$rc_gate)"
    else
      echo "FAIL: expected gate FAIL on unregistered mismatch (rc=$rc_gate)"; rc_assert=1
    fi
    [ "$rc_assert" -eq 0 ] && echo "SELFTEST: PASS" || echo "SELFTEST: FAIL"
    exit "$rc_assert"
    ;;
  *) echo "usage: repin.sh [--apply|--dry-run|--selftest]" >&2; exit 2 ;;
esac
