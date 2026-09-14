#!/bin/bash
# A/B disassembly diff for the lg1xx "zero regression when the oracle is off"
# evidence: compile a pristine and a modified copy of one driver source with the
# SAME flags (from build-lg1xx/compile_commands.json) and compare the bodies of
# the functions the change must not touch.
#
# usage: ab_disasm_diff.sh <baseline.o> <modified.o> <symbol> [symbol ...]
# The build uses -ffunction-sections, so each body is taken from its own
# .text.<symbol> section: section layout and relocation shifts cannot affect the
# comparison.  Normalisation: drop addresses/instruction bytes and replace every
# hex number with N (call/branch targets shift when code is added; bodies must
# not).
set -u
base="$1"; mod="$2"; shift 2

body() {   # <obj> <symbol>
   local obj="$1" sym="$2" sec
   sec=$(readelf -S -W "$obj" | awk -v s=".text.$sym" '$2==s {print $2; exit}')
   if [ -z "$sec" ]; then
      echo "MISSING-SECTION:$sym" >&2
      return 1
   fi
   objdump -d --no-show-raw-insn --section="$sec" "$obj" \
      | awk '/^Disassembly of section/{p=1; next} p' \
      | sed -E '/^$/d; /^[0-9a-f]+ <.*>:$/d; s/^[[:space:]]*[0-9a-f]+:[[:space:]]*//; s/[0-9a-f]+/N/g; s/[[:space:]]+$//'
}

rc=0
for sym in "$@"; do
   a=$(body "$base" "$sym" | md5sum | cut -d' ' -f1)
   b=$(body "$mod"  "$sym" | md5sum | cut -d' ' -f1)
   n=$(body "$mod" "$sym" | wc -l)
   if [ "$a" = "$b" ] && [ "$n" -gt 0 ]; then
      printf '  %-24s %4d insn  IDENTICAL  (%s)\n' "$sym" "$n" "${b:0:12}"
   else
      printf '  %-24s %4d insn  DIFFERS    (%s vs %s)\n' "$sym" "$n" "${a:0:12}" "${b:0:12}"
      diff <(body "$base" "$sym") <(body "$mod" "$sym") | head -30
      rc=1
   fi
done
exit $rc
