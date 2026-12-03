#!/usr/bin/env bash
# verify.sh: LG110 workspace self-check (the single entry point)
#   1) Structure: six files and eight directories present
#   2) Reproducible gates: truth/rules/verify-core.py
#   3) Closed-source boundary: truth/rules/check-closed-contain.py
# Usage: bash docs/verify.sh                   (full, including the manifest sha check)
#        SKIP_MANIFEST=1 bash docs/verify.sh   (skips the manifest check, faster)
set -uo pipefail
WS="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"; cd "$WS"
rc=0

echo "===== 1) Structure ====="
for f in README.md KNOWN-ISSUES.md docs/RULES.md docs/RULES.cn.md docs/verify.sh firmware/LOONGGPU-firmware-EULA.txt; do
  if [ -f "$f" ]; then printf 'PASS  %-20s %s lines\n' "$f" "$(wc -l < "$f")"; else printf 'FAIL  %s missing\n' "$f"; rc=1; fi
done
for d in truth src bridge build vendor docs firmware demos; do
  [ -d "$d" ] && printf 'PASS  %-14s %s files\n' "$d/" "$(find "$d" -type f 2>/dev/null | wc -l)" || { printf 'FAIL  %s/ missing\n' "$d"; rc=1; }
done

echo
echo "===== 2) Reproducible gates ====="
python3 truth/rules/verify-core.py || rc=$?

echo
echo "===== 3) Closed-source boundary ====="
python3 truth/rules/check-closed-contain.py || rc=$?

echo
[ $rc -eq 0 ] && echo "==> RESULT: PASS" || echo "==> RESULT: FAIL (rc=$rc)"
exit $rc
