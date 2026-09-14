#!/usr/bin/env bash
# verify.sh — LG110 工作区自检（唯一入口）
#   1) 结构：三份文档 + 六个分类目录在位
#   2) 可复算门：truth/rules/verify-core.py
#   3) 闭源边界：truth/rules/check-closed-contain.py
# 用法：bash verify.sh          （全量，含清单 sha 校验）
#       SKIP_MANIFEST=1 bash verify.sh   （跳过清单校验，快）
set -uo pipefail
WS="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"; cd "$WS"
rc=0

echo "===== 1) 结构 ====="
for f in README.md RULES.md BOARD.md verify.sh; do
  if [ -f "$f" ]; then printf 'PASS  %-14s %s 行\n' "$f" "$(wc -l < "$f")"; else printf 'FAIL  %s 缺失\n' "$f"; rc=1; fi
done
for d in truth src bridge build vendor docs manifests retool evidence archive; do
  [ -d "$d" ] && printf 'PASS  %-14s %s 件\n' "$d/" "$(find "$d" -type f 2>/dev/null | wc -l)" || { printf 'FAIL  %s/ 缺失\n' "$d"; rc=1; }
done

echo
echo "===== 2) 可复算门 ====="
python3 truth/rules/verify-core.py || rc=$?

echo
echo "===== 3) 闭源边界 ====="
python3 truth/rules/check-closed-contain.py || rc=$?

echo
[ $rc -eq 0 ] && echo "==> RESULT: PASS" || echo "==> RESULT: FAIL (rc=$rc)"
exit $rc
