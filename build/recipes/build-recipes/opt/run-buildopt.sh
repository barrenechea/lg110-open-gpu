#!/usr/bin/env bash
# orch-buildopt (Mesa build seat, phase-2 optimization piece)
#   reproduces the in-service P1..P8 COMBINED .so byte-for-byte (ABORT otherwise),
#   then produces TWO candidates on top of it:
#     opt12 = P1..P8(-P2) + OPT-1(LG1XX_TILE_PERM_CACHE) + OPT-2(LG1XX_PIPE_FENCE_TIMEOUT_MS)
#     full  = opt12 + P9(VAFIX-6) + P10(FS v0 clobber fix)
#   P2 (proposed-pipe-fence-timeout.patch) paints the capped logic *inside*
#   lg1xx_pipe_fence_finish; OPT-2 supersedes it (same gate/impl, but bounded impl in a
#   NEW function and gate-select install, so gate-off is byte-identical to baseline).
#   P2 is therefore backed out before OPT-2 is applied -- see CONFLICT.cn.md.
#
# Writes ONLY under runs/scratch/orch-buildopt/.  Shared build tree is reverted to BASE
# and RESTORE_*_OK evidence is emitted (same discipline as orch-buildv0/run-buildv0.sh).
set -u
R=<RETIRED-OLD-WORKSPACE>/lg110-work
C=$R/runs/scratch/orch-build-combined
W=$C/work; P=$W/acobuild; MS=$P/mesa-src; LGD=$MS/src/gallium/drivers/lg1xx
WS=$MS/src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c
ISEL=$LGD/lg1xx_aco/instruction_selection/lg1xx_aco_isel.cpp
CTX=$LGD/lg1xx_context.c; CTXH=$LGD/lg1xx_context.h; ARENA=$LGD/lg1xx_arena.c
SCREEN=$LGD/lg1xx_screen.c; SMAP=$LGD/lg1xx_state_map.c; SMAPH=$LGD/lg1xx_state_map.h
ENC=$LGD/lg1xx_encoder.c
ART=$P/build/src/gallium/targets/dri/libgallium-26.3.0-devel.so
B=$R/runs/scratch/orch-buildopt; O=$B/out; E=$B/evidence
OPT1=$B/patches/proposed-opt1-tile-perm-env-cache.patch
OPT2=$B/patches/proposed-opt2-pipe-fence-timeout-cap.patch
NB=$R/runs/scratch/orch-nirreject; OC=$R/runs/scratch/orch-opcover; IB=$R/runs/scratch/orch-ibo
V=$R/runs/scratch/orch-vafix6; V0=$R/runs/scratch/orch-v0clobber
LOG=$E/build-opt.log
export PATH="$P/bin:$R/CHAIN/07-build/x86-build-tools/sysroot/usr/bin:$PATH"
export PYTHONPATH="$R/CHAIN/07-build/x86-build-tools"
export BISON_PKGDATADIR="$R/CHAIN/07-build/x86-build-tools/sysroot/usr/share/bison"
export M4="$R/CHAIN/07-build/x86-build-tools/sysroot/usr/bin/m4"
mkdir -p "$O" "$E" "$E/base-src" "$E/preopt1" "$E/base-obj" "$E/opt12-obj"
log(){ echo "[$(date -u +%Y-%m-%dT%H:%M:%SZ)] $*" | tee -a "$LOG"; }
: > "$LOG"
sha(){ sha256sum "$1" | awk '{print $1}'; }
textsha(){ loongarch64-linux-gnu-objcopy -O binary --only-section=.text "$1" /tmp/_t_opt.bin 2>/dev/null; sha /tmp/_t_opt.bin; }
build_id(){ loongarch64-linux-gnu-readelf -n "$1" | sed -n 's/.*Build ID: //p'; }
size(){ stat -c%s "$1"; }
snap(){ ( cd "$P/build" && find . -name '*.o' -type f | sort | while read -r f; do printf '%s  %s\n' "$(sha256sum "$f" | awk '{print $1}')" "$f"; done ) > "$E/obj-$1.tsv"; }
saveobjs(){ local tag=$1 d="$B/work/objs-$1"; mkdir -p "$d"
  ( cd "$P/build" && find . -name '*.o' -type f -print0 | tar --null -T - -cf - ) | tar -xf - -C "$d" || log "SAVEOBJS_WARN $tag"
  log "SAVEOBJS $tag files=$(find "$d" -name '*.o' | wc -l)"; }
# CU-level objdiff: whole-.o candidates from snap TSVs, then per-section hashes on the
# saved object trees -> CODE vs DEBUG_ONLY (a changed header rewrites .debug_info of every
# TU that includes it even when emitted code is identical).  rc=1 iff an unexpected CODE CU.
run_analyze(){ local la=$1 lb=$2 allowed=$3 label=$4
  python3 "$B/analyze-objdiff.py" --a-snap "$E/obj-$la.tsv" --b-snap "$E/obj-$lb.tsv" \
     --a-objs "$B/work/objs-$la" --b-objs "$B/work/objs-$lb" --allowed "$allowed" \
     --label "$label" --out "$E/obj-DIFF-$label.tsv" > "$E/objdiag-$label.txt" 2>&1
  local rc=$?; cat "$E/objdiag-$label.txt" >>"$LOG"; echo "$rc"; }
ninja_build(){ ninja -C "$P/build" -k 0 >>"$LOG" 2>&1; local rc=$?; if [ $rc != 0 ]; then log "NINJA_FAIL rc=$rc"; fi; return $rc; }
apply(){ local n=$1 dir=$2 p=$3
  local tgt pre post
  tgt=$(awk '/^\+\+\+ /{print $2; exit}' "$p" | sed 's#^[ab]/##')
  [ -n "$tgt" ] && pre=$(sha "$dir/$tgt" 2>/dev/null || echo NA)
  ( cd "$dir" && patch -p1 --no-backup-if-mismatch --fuzz=0 < "$p" ) >>"$LOG" 2>&1 || {
     log "P${n}_FAIL $p target=$tgt pre=$pre"
     log "P${n}_DIAG reverse_dryrun=$( cd "$dir" && patch -R -p1 --dry-run --fuzz=0 < "$p" 2>&1 | tr '\n' '|' )"
     return 1; }
  [ -n "$tgt" ] && post=$(sha "$dir/$tgt" 2>/dev/null || echo NA)
  log "P${n}_OK $(basename "$p") target=$tgt pre=$pre post=$post"
  ninja_build || { log "P${n}_BUILD_FAIL"; return 1; }
  log "STEP${n}_SHA=$(sha "$ART") STEP${n}_SIZE=$(size "$ART") STEP${n}_TEXT=$(textsha "$ART") STEP${n}_BUILD_ID=$(build_id "$ART")"
  snap "STEP${n}"
}
rev(){ local p=$1 dir=$2; ( cd "$dir" && patch -R -p1 --no-backup-if-mismatch --fuzz=0 < "$p" ) >>"$LOG" 2>&1 || log "REVERT_WARN $p"; }

EXPECTED_BASE_TEXT=f7a4293e4f8991b63a6fc9387620a3ff899c9d5ee6bdc40150dff72f5b995038
EXPECTED_COMBINED_SHA=91dcbd64ebd3ebd6809ad93d484e053cdfc25ffa1600a4ff2f79bc851d42539b
EXPECTED_COMBINED_TEXT=7f054e09524f192469a00d0f8f8b36f7ffa954d8b206d3400f0b299eb4c27920
BASE_WS_SHA=022071dce867fa7ffc60b3d5162d22bab44ef59ee0cb1d3211be6400a136c3aa
BASE_SCREEN_SHA=d26bea858c3aec22abd007eee8e672991c2f9145d1d8309f52f7344c617fefd1
BASE_ENC_SHA=37ee5cb4d7e73a324a3ec40ff0f105ee5ea750268f8ecebde3e7a7a01a1a7367
BASE_ISEL_SHA=a78edd38aac004bbab77bd36f6cb49754ca1122f5a6eefa7850ebe7e498c1ed0
BASE_CTX_SHA=f26d375d66ebc58b9ee77095e71f59a4e94df69f19866cb93dd62b430a036171
BASE_SMAP_SHA=ca706d12201cfb59571e35890c1ce459a2274ffcce4703284fbba28a29761eff
BASE_SMAPH_SHA=9c81377fd6bdc191a647bdeb85fb8010f91dccff3cdc4294ae74397f4f538d9c
ISEL_OBJ=lg1xx_aco_instruction_selection_lg1xx_aco_isel.cpp.o
OPT12_ALLOWED='lg1xx_context\.c\.o$|lg1xx_state_map\.c\.o$|lg1xx_screen\.c\.o$'
FULL_ALLOWED='lg1xx_context\.c\.o$|lg1xx_state_map\.c\.o$|lg1xx_screen\.c\.o$|lg1xx_winsys\.c\.o$|lg1xx_arena\.c\.o$|'"${ISEL_OBJ//./\\.}"'$'
DIRTY=0
OPT1_APPLIED=0; OPT2_APPLIED=0; P9_APPLIED=0; P10_APPLIED=0

restore_file(){ local t=$1 b=$2 want=$3; local got; got=$(sha "$t")
  if [ "$got" != "$want" ]; then log "RESTORE_FALLBACK_COPY $(basename "$t") got=$got want=$want"; cp -f "$b" "$t"; touch "$t"; fi; }
restore_base(){
  log "=== RESTORE: revert to BASE ==="
  DIRTY=0
  [ "$P10_APPLIED" = 1 ] && { rev "$V0/proposed-v0-clobber-fix.patch" "$MS"; P10_APPLIED=0; }
  [ "$P9_APPLIED" = 1 ] && { rev "$V/proposed-vafix6.patch" "$MS"; P9_APPLIED=0; }
  [ "$OPT2_APPLIED" = 1 ] && { rev "$OPT2" "$MS"; OPT2_APPLIED=0; }
  [ "$OPT1_APPLIED" = 1 ] && { rev "$OPT1" "$MS"; OPT1_APPLIED=0; }
  # P2 was already backed out earlier (before OPT-2), so P8..P1 are reverted directly.
  rev "$IB/proposed-lg1xx-ibo.patch" "$LGD"
  rev "$OC/proposed-lg1xx-opcover.patch" "$MS"
  rev "$NB/proposed-lg1xx-nirreject.patch" "$LGD"
  rev "$NB/proposed-ecanceled-retire.patch" "$MS"
  rev "$NB/proposed-cursor-srd.patch" "$MS"
  rev "$NB/proposed-fence-real-ring.patch" "$MS"
  rev "$NB/proposed-vafix5.patch" "$MS"
  # belt-and-braces: overlapping winsys patches (P9 vs P1/P3) can block a reverse patch;
  # guarantee pristine BASE content from the snapshot saved at guard time (touch => rebuild).
  restore_file "$WS"    "$E/base-src/lg1xx_winsys.c"     "$BASE_WS_SHA"
  restore_file "$ISEL"  "$E/base-src/lg1xx_aco_isel.cpp" "$BASE_ISEL_SHA"
  restore_file "$CTX"   "$E/base-src/lg1xx_context.c"    "$BASE_CTX_SHA"
  restore_file "$CTXH"  "$E/base-src/lg1xx_context.h"    "$BASE_CTXH_SHA"
  restore_file "$ARENA" "$E/base-src/lg1xx_arena.c"      "$BASE_ARENA_SHA"
  restore_file "$SCREEN" "$E/base-src/lg1xx_screen.c"    "$BASE_SCREEN_SHA"
  restore_file "$SMAP"  "$E/base-src/lg1xx_state_map.c"  "$BASE_SMAP_SHA"
  restore_file "$SMAPH" "$E/base-src/lg1xx_state_map.h"  "$BASE_SMAPH_SHA"
  restore_file "$ENC"   "$E/base-src/lg1xx_encoder.c"    "$BASE_ENC_SHA"
  find "$MS" -name '*.rej' | while read -r rj; do log "RESTORE_CLEAN $rj"; rm -f "$rj"; done
  ninja_build || log RESTORE_BUILD_WARN
  local RT; RT=$(textsha "$ART")
  log "RESTORED_TEXT=$RT RESTORED_WS=$(sha "$WS") RESTORED_ISEL=$(sha "$ISEL") RESTORED_CTX=$(sha "$CTX") RESTORED_ARENA=$(sha "$ARENA") RESTORED_SCREEN=$(sha "$SCREEN") RESTORED_SMAP=$(sha "$SMAP") RESTORED_SMAPH=$(sha "$SMAPH") RESTORED_CTXH=$(sha "$CTXH")"
  [ "$(sha "$WS")" = "$BASE_WS_SHA" ] && log RESTORE_WS_OK || log RESTORE_WS_MISMATCH
  [ "$(sha "$ISEL")" = "$BASE_ISEL_SHA" ] && log RESTORE_ISEL_OK || log RESTORE_ISEL_MISMATCH
  [ "$(sha "$CTX")" = "$BASE_CTX_SHA" ] && log RESTORE_CTX_OK || log RESTORE_CTX_MISMATCH
  [ "$(sha "$ARENA")" = "$BASE_ARENA_SHA" ] && log RESTORE_ARENA_OK || log RESTORE_ARENA_MISMATCH
  [ "$(sha "$SCREEN")" = "$BASE_SCREEN_SHA" ] && log RESTORE_SCREEN_OK || log RESTORE_SCREEN_MISMATCH
  [ "$(sha "$SMAP")" = "$BASE_SMAP_SHA" ] && log RESTORE_STATE_MAP_C_OK || log RESTORE_STATE_MAP_C_MISMATCH
  [ "$(sha "$SMAPH")" = "$BASE_SMAPH_SHA" ] && log RESTORE_STATE_MAP_H_OK || log RESTORE_STATE_MAP_H_MISMATCH
  [ "$(sha "$CTXH")" = "$BASE_CTXH_SHA" ] && log RESTORE_CTX_H_OK || log RESTORE_CTX_H_MISMATCH
  [ "$(sha "$ENC")" = "$BASE_ENC_SHA" ] && log RESTORE_ENCODER_OK || log RESTORE_ENCODER_MISMATCH
  [ "$RT" = "$EXPECTED_BASE_TEXT" ] && log RESTORE_TEXT_OK || log RESTORE_TEXT_MISMATCH
}
fail(){ log "ABORT: $*"; [ "$DIRTY" = 1 ] && restore_base; log "=== ABORTED ==="; exit 1; }
trap '[ "$DIRTY" = 1 ] && { log "TRAP_RESTORE (abnormal exit)"; restore_base; }' EXIT

log "=== guard BASE ==="
BASE_CTXH_SHA=$(sha "$CTXH"); BASE_ARENA_SHA=$(sha "$ARENA")
log "BASE_CTXH_SHA=$BASE_CTXH_SHA BASE_ARENA_SHA=$BASE_ARENA_SHA"
[ "$(sha "$WS")" = "$BASE_WS_SHA" ] || fail "WS_NOT_BASE sha=$(sha "$WS")"
[ "$(sha "$ISEL")" = "$BASE_ISEL_SHA" ] || fail "ISEL_NOT_BASE sha=$(sha "$ISEL")"
[ "$(sha "$CTX")" = "$BASE_CTX_SHA" ] || fail "CTX_NOT_BASE"
[ "$(sha "$SCREEN")" = "$BASE_SCREEN_SHA" ] || fail "SCREEN_NOT_BASE"
[ "$(sha "$SMAP")" = "$BASE_SMAP_SHA" ] || fail "STATE_MAP_C_NOT_BASE"
[ "$(sha "$SMAPH")" = "$BASE_SMAPH_SHA" ] || fail "STATE_MAP_H_NOT_BASE"
[ "$(sha "$ENC")" = "$BASE_ENC_SHA" ] || fail "ENCODER_NOT_BASE"
grep -q "LG1XX_ECANCELED_RETIRE" "$WS" && fail "WS_NOT_BASE (P1..P8 already applied?)"
grep -q "T-TILE-PERM-CACHE" "$SMAPH" && fail "STATE_MAP_H_NOT_BASE (OPT-1 already applied?)"
grep -q "LG1XX_PIPE_FENCE_TIMEOUT_MS" "$SCREEN" && fail "SCREEN_NOT_BASE (P2/OPT-2 already applied?)"
log "guard ok"

log "=== ninja BASE ==="
ninja_build || fail BASE_FAIL
BS=$(sha "$ART"); BT=$(textsha "$ART"); BZ=$(size "$ART"); BID=$(build_id "$ART")
log "BASE_SHA=$BS BASE_SIZE=$BZ BASE_TEXT=$BT BASE_BUILD_ID=$BID"
[ "$BT" = "$EXPECTED_BASE_TEXT" ] || fail "BASE_TEXT_MISMATCH want=$EXPECTED_BASE_TEXT"
log BASE_TEXT_OK
cp -a "$ART" "$E/base.so"
for f in "$CTX" "$CTXH" "$ARENA" "$SCREEN" "$SMAP" "$SMAPH" "$WS" "$ISEL" "$ENC"; do cp -a "$f" "$E/base-src/"; done
loongarch64-linux-gnu-readelf -S -W "$ART" > "$E/base-sections.txt"
loongarch64-linux-gnu-nm -D --defined-only "$ART" > "$E/base-nm-D-defined.txt"
loongarch64-linux-gnu-nm -D --undefined-only  "$ART" > "$E/base-nm-D-undef.txt"
loongarch64-linux-gnu-readelf -d "$ART" > "$E/base-dynamic.txt"
loongarch64-linux-gnu-readelf -rW "$ART" > "$E/base-relocs.txt"
snap INS-BASE
saveobjs INS-BASE
SMAP_OBJ=$(find "$P/build" -name 'lg1xx_state_map.c.o' | head -1)
SCR_OBJ=$(find "$P/build" -name 'lg1xx_screen.c.o' | head -1)
cp -a "$SMAP_OBJ" "$E/base-obj/lg1xx_state_map.c.o"; cp -a "$SCR_OBJ" "$E/base-obj/lg1xx_screen.c.o"
log "SMAP_OBJ=$SMAP_OBJ SCR_OBJ=$SCR_OBJ"

log "=== P1..P8 (verbatim from run-combined.sh) ==="
DIRTY=1
apply 1 "$MS" "$NB/proposed-vafix5.patch" || fail P1
apply 2 "$MS" "$NB/proposed-pipe-fence-timeout.patch" || fail P2
apply 3 "$MS" "$NB/proposed-fence-real-ring.patch" || fail P3
apply 4 "$MS" "$NB/proposed-cursor-srd.patch" || fail P4
apply 5 "$MS" "$NB/proposed-ecanceled-retire.patch" || fail P5
apply 6 "$LGD" "$NB/proposed-lg1xx-nirreject.patch" || fail P6
apply 7 "$MS" "$OC/proposed-lg1xx-opcover.patch" || fail P7
apply 8 "$LGD" "$IB/proposed-lg1xx-ibo.patch" || fail P8

log "=== ninja COMBINED ==="
ninja_build || fail COMBINED_BUILD_FAIL
CS=$(sha "$ART"); CT=$(textsha "$ART"); CZ=$(size "$ART"); CID=$(build_id "$ART")
log "COMBINED_SHA=$CS COMBINED_SIZE=$CZ COMBINED_TEXT=$CT COMBINED_BUILD_ID=$CID"
[ "$CS" = "$EXPECTED_COMBINED_SHA" ] && log COMBINED_REPRO_OK || fail "COMBINED_REPRO_MISMATCH got=$CS want=$EXPECTED_COMBINED_SHA"
[ "$CT" = "$EXPECTED_COMBINED_TEXT" ] && log COMBINED_TEXT_OK || fail "COMBINED_TEXT_MISMATCH got=$CT"
[ "$CS" = "$(sha "$C/libgallium-26.3.0-devel.inservice-combined-$EXPECTED_COMBINED_SHA.so")" ] && log COMBINED_MATCHES_INSERVICE_FILE_OK || fail "COMBINED_FILE_MISMATCH"
cp -a "$ART" "$E/combined-repro.so"
loongarch64-linux-gnu-readelf -S -W "$ART" > "$E/combined-sections.txt"
loongarch64-linux-gnu-nm -D --defined-only "$ART" > "$E/combined-nm-D-defined.txt"
loongarch64-linux-gnu-nm -D --undefined-only  "$ART" > "$E/combined-nm-D-undef.txt"
loongarch64-linux-gnu-readelf -d "$ART" > "$E/combined-dynamic.txt"
loongarch64-linux-gnu-readelf -rW "$ART" > "$E/combined-relocs.txt"
snap INS-COMBINED
saveobjs INS-COMBINED

log "=== back out P2 (OPT-2 supersedes it; see CONFLICT.cn.md) ==="
cp -a "$SCREEN" "$E/screen-postP8.c"
rev "$NB/proposed-pipe-fence-timeout.patch" "$MS"
cp -a "$SCREEN" "$E/screen-postP8-minusP2.c"
grep -q "LG1XX_PIPE_FENCE_TIMEOUT_MS" "$SCREEN" && fail "P2_BACKOUT_FAILED"
log "P2_BACKOUT_OK screen.c=$(sha "$SCREEN")"
diff -u --label a/src/gallium/drivers/lg1xx/lg1xx_screen.c --label b/src/gallium/drivers/lg1xx/lg1xx_screen.c \
     "$E/screen-postP8.c" "$E/screen-postP8-minusP2.c" > "$B/patches/increment-opt2-backout-P2.patch" 2>/dev/null
log "wrote increment-opt2-backout-P2.patch ($(grep -c '^[+-]' "$B/patches/increment-opt2-backout-P2.patch") diff lines)"

log "=== OPT-1: LG1XX_TILE_PERM_CACHE (default ON) ==="
cp -a "$CTX" "$E/preopt1/lg1xx_context.c"
cp -a "$SMAP" "$E/preopt1/lg1xx_state_map.c"
cp -a "$SMAPH" "$E/preopt1/lg1xx_state_map.h"
apply OPT1 "$MS" "$OPT1" || fail OPT1_PATCH_FAIL
OPT1_APPLIED=1
mkdir -p "$E/postopt1"
cp -a "$CTX" "$E/postopt1/lg1xx_context.c"
cp -a "$SMAP" "$E/postopt1/lg1xx_state_map.c"
cp -a "$SMAPH" "$E/postopt1/lg1xx_state_map.h"
log "OPT1_CTX=$(sha "$CTX") OPT1_SMAP=$(sha "$SMAP") OPT1_SMAPH=$(sha "$SMAPH")"
ninja_build || fail OPT1_BUILD_FAIL
S1=$(sha "$ART"); T1=$(textsha "$ART"); Z1=$(size "$ART"); I1=$(build_id "$ART")
log "STEP-OPT1 SHA=$S1 SIZE=$Z1 TEXT=$T1 BUILD_ID=$I1"
cp -a "$ART" "$E/opt1-only.so"
snap INS-OPT1

log "=== OPT-2: LG1XX_PIPE_FENCE_TIMEOUT_MS (default 0=legacy) ==="
apply OPT2 "$MS" "$OPT2" || fail OPT2_PATCH_FAIL
OPT2_APPLIED=1
for f in lg1xx_pipe_fence_timeout_ms lg1xx_pipe_fence_trace_all lg1xx_pipe_fence_finish_capped; do
  c=$(grep -c "^$f" "$SCREEN"); log "DEFCOUNT $f=$c"; [ "$c" = 1 ] || fail "OPT2_DUPLICATE_OR_MISSING $f=$c"
done
ninja_build || fail OPT2_BUILD_FAIL
S2=$(sha "$ART"); T2=$(textsha "$ART"); Z2=$(size "$ART"); I2=$(build_id "$ART")
log "STEP-OPT12 SHA=$S2 SIZE=$Z2 TEXT=$T2 BUILD_ID=$I2"
OUT12=$O/libgallium-26.3.0-devel.inservice-opt12-$S2.so
cp -a "$ART" "$OUT12"; cp -a "$ART" "$B/libgallium-26.3.0-devel.inservice-opt12-$S2.so"
snap INS-OPT12
cp -a "$(find "$P/build" -name 'lg1xx_state_map.c.o' | head -1)" "$E/opt12-obj/lg1xx_state_map.c.o"
cp -a "$(find "$P/build" -name 'lg1xx_screen.c.o' | head -1)" "$E/opt12-obj/lg1xx_screen.c.o"
loongarch64-linux-gnu-readelf -S -W "$ART" > "$E/opt12-sections.txt"
loongarch64-linux-gnu-nm -D --defined-only "$ART" > "$E/opt12-nm-D-defined.txt"
loongarch64-linux-gnu-nm -D --undefined-only  "$ART" > "$E/opt12-nm-D-undef.txt"
loongarch64-linux-gnu-readelf -d "$ART" > "$E/opt12-dynamic.txt"
loongarch64-linux-gnu-readelf -rW "$ART" > "$E/opt12-relocs.txt"
loongarch64-linux-gnu-objdump -d "$ART" > "$E/disasm-opt12.txt" 2>/dev/null
snap INS-OPT12
saveobjs INS-OPT12
log "OPT12_ARTIFACT=$OUT12"
RC_C2O=$(run_analyze INS-COMBINED INS-OPT12 "$OPT12_ALLOWED" combined-vs-opt12); log "ANALYZE_COMBINED_OPT12_RC=$RC_C2O"
D_C2O=$(tail -n +1 "$E/objdiag-combined-vs-opt12.txt" | grep -c '^  ')
UC2O=$(grep -o 'unexpected=[0-9]*' "$E/objdiag-combined-vs-opt12.txt" | tail -1 | cut -d= -f2)
log "OBJ_DIFF_COMBINED_OPT12=$D_C2O UNEXPECTED_COMBINED_OPT12=$UC2O (allowed: context.c.o+state_map.c.o+screen.c.o)"
[ "$RC_C2O" = 0 ] || fail "UNEXPECTED_OBJ_DIFF_OPT12=$UC2O"

log "=== P9: VAFIX-6 (lg1xx_winsys.c) ==="
apply P9 "$MS" "$V/proposed-vafix6.patch" || fail P9_PATCH_FAIL
P9_APPLIED=1
ninja_build || fail P9_BUILD_FAIL
S9=$(sha "$ART"); T9=$(textsha "$ART"); Z9=$(size "$ART"); I9=$(build_id "$ART")
log "STEP-P9 SHA=$S9 SIZE=$Z9 TEXT=$T9 BUILD_ID=$I9"
cp -a "$ART" "$E/p9-only.so"; snap INS-P9

log "=== P10: T-V0-CLOBBER-FIX2 (isel + arena + context) ==="
apply P10 "$MS" "$V0/proposed-v0-clobber-fix.patch" || fail P10_PATCH_FAIL
P10_APPLIED=1
ninja_build || fail P10_BUILD_FAIL
SF=$(sha "$ART"); TF=$(textsha "$ART"); ZF=$(size "$ART"); IF=$(build_id "$ART")
log "STEP-FULL SHA=$SF SIZE=$ZF TEXT=$TF BUILD_ID=$IF"
OUTF=$O/libgallium-26.3.0-devel.inservice-vafix6-v0fix-opt12-$SF.so
cp -a "$ART" "$OUTF"; cp -a "$ART" "$B/libgallium-26.3.0-devel.inservice-vafix6-v0fix-opt12-$SF.so"
snap INS-FULL
saveobjs INS-FULL
loongarch64-linux-gnu-readelf -S -W "$ART" > "$E/full-sections.txt"
loongarch64-linux-gnu-nm -D --defined-only "$ART" > "$E/full-nm-D-defined.txt"
loongarch64-linux-gnu-nm -D --undefined-only  "$ART" > "$E/full-nm-D-undef.txt"
loongarch64-linux-gnu-readelf -d "$ART" > "$E/full-dynamic.txt"
loongarch64-linux-gnu-readelf -rW "$ART" > "$E/full-relocs.txt"
loongarch64-linux-gnu-objdump -d "$ART" > "$E/disasm-full.txt" 2>/dev/null
log "FULL_ARTIFACT=$OUTF"

log "=== objdiff OPT12 -> FULL ==="
RC_O2F=$(run_analyze INS-OPT12 INS-FULL "$FULL_ALLOWED" opt12-vs-full); log "ANALYZE_OPT12_FULL_RC=$RC_O2F"
D_O2F=$(grep -c '^  ' "$E/objdiag-opt12-vs-full.txt")
UO2F=$(grep -o 'unexpected=[0-9]*' "$E/objdiag-opt12-vs-full.txt" | tail -1 | cut -d= -f2)
log "OBJ_DIFF_OPT12_FULL=$D_O2F UNEXPECTED_OPT12_FULL=$UO2F (allowed: winsys+isel+arena+context)"
[ "$RC_O2F" = 0 ] || fail "UNEXPECTED_OBJ_DIFF_FULL=$UO2F"
RC_C2F=$(run_analyze INS-COMBINED INS-FULL "$FULL_ALLOWED" combined-vs-full); log "ANALYZE_COMBINED_FULL_RC=$RC_C2F"
D_C2F=$(grep -c '^  ' "$E/objdiag-combined-vs-full.txt")
UC2F=$(grep -o 'unexpected=[0-9]*' "$E/objdiag-combined-vs-full.txt" | tail -1 | cut -d= -f2)
log "OBJ_DIFF_COMBINED_FULL=$D_C2F UNEXPECTED_COMBINED_FULL=$UC2F"
[ "$RC_C2F" = 0 ] || fail "UNEXPECTED_OBJ_DIFF_COMBINED_FULL=$UC2F"

# ---------------- gate-off hard evidence (byte level, function sections) ----------------
log "=== GATE-OFF EVIDENCE: function-section byte identity ==="
: > "$E/GATE-OFF-EVIDENCE.txt"
exec 3>>"$E/GATE-OFF-EVIDENCE.txt"
goe(){ echo "$*" | tee -a "$E/GATE-OFF-EVIDENCE.txt" >&2; }
goe "# GATE-OFF-EVIDENCE.txt — orch-buildopt (generated $(date -u +%Y-%m-%dT%H:%M:%SZ))"
BUILD_CC=$(grep -ohE 'loongarch64-linux-gnu-gcc[-0-9]*' "$P/build/build.ninja" | sort -u | tr '\n' ' ')
goe "# Toolchain (build.ninja): $BUILD_CC$( [ -n "$BUILD_CC" ] && echo -n ' -- ' && $BUILD_CC --version 2>/dev/null | head -1 )"
goe ""
goe "## §1 OPT-1: the 6 original address functions must be byte-identical to BASE"
goe "# method: mesa is built with -ffunction-sections, so each function has its own .text.<name>"
goe "#         section; we dump that section verbatim from the CU object and compare sha256."
goe "# CU: lg1xx_state_map.c.o (BASE = evidence/base-obj/, OPT12 = evidence/opt12-obj/)"
OPT1_FUNCS="lg1xx_tile_addr lg1xx_tile_perm lg1xx_tile_perm_linear lg1xx_tile_unify lg1xx_tile_xy_swap lg1xx_tile_macro_swap"
OK1=0; N1=0
for f in $OPT1_FUNCS; do
  N1=$((N1+1))
  loongarch64-linux-gnu-objcopy -O binary --only-section=".text.$f" "$E/base-obj/lg1xx_state_map.c.o" /tmp/goe_a.bin 2>/dev/null
  loongarch64-linux-gnu-objcopy -O binary --only-section=".text.$f" "$E/opt12-obj/lg1xx_state_map.c.o" /tmp/goe_b.bin 2>/dev/null
  A=$(sha /tmp/goe_a.bin); Bb=$(sha /tmp/goe_b.bin); SZA=$(size /tmp/goe_a.bin)
  if [ "$A" = "$Bb" ]; then VERD=IDENTICAL; OK1=$((OK1+1)); else VERD=DIFFER; fi
  goe "FUNC $f bytes=$SZA base=$A opt12=$Bb $VERD"
done
goe "OPT1_FUNCS_IDENTICAL=$OK1/$N1"
[ "$OK1" = "$N1" ] || fail "OPT1_FUNC_NOT_IDENTICAL ($OK1/$N1)"
# objdump cross-check (normalized, no raw insn)
loongarch64-linux-gnu-objdump -d --no-show-raw-insn "$E/base-obj/lg1xx_state_map.c.o" > "$E/objdump-base-smap.txt" 2>/dev/null
loongarch64-linux-gnu-objdump -d --no-show-raw-insn "$E/opt12-obj/lg1xx_state_map.c.o" > "$E/objdump-opt12-smap.txt" 2>/dev/null
ext(){ awk -v s="<$1>:" '$0~s{f=1} f{print} f&&/^$/{exit}' "$2"; }
OKD=0
for f in $OPT1_FUNCS; do
  ext "$f" "$E/objdump-base-smap.txt" > /tmp/goe_da.txt
  ext "$f" "$E/objdump-opt12-smap.txt" > /tmp/goe_db.txt
  if diff -q /tmp/goe_da.txt /tmp/goe_db.txt >/dev/null; then VERD=IDENTICAL_DISASM; OKD=$((OKD+1)); else VERD=DISASM_DIFFER; fi
  goe "DISASM $f $(wc -l < /tmp/goe_da.txt) insn $VERD"
done
goe "OPT1_DISASM_IDENTICAL=$OKD/$N1"

goe ""
goe "## §2 OPT-1: the 17 gate-off verbatim source lines (gateoff-verbatim.tsv) in THIS tree"
goe "# method: OPT-1 is purely additive; diff(pre-OPT1, post-OPT1) must contain ZERO removed ('<') lines,"
goe "#         and each of the 17 original lines (matched by its TSV code prefix) must be present"
goe "#         byte-identically in BOTH trees."
python3 - "$R/runs/scratch/orch-optpatch/evidence/gateoff-verbatim.tsv" "$E/preopt1" "$E/postopt1" "$E/opt12-verbatim.tsv" >>"$E/GATE-OFF-EVIDENCE.txt" 2>&1 <<'PY'
import sys
tsv, pre, lgd, out = sys.argv[1:5]
rows=[l.rstrip('\n').split('\t') for l in open(tsv,encoding='utf-8') if l.strip()][1:]
ok=0; lines=[]
for r in rows:
    f=r[1]; code=r[5].rstrip()
    pre_l=open(pre+'/'+f,encoding='utf-8').read().split('\n')
    post_l=open(lgd+'/'+f,encoding='utf-8').read().split('\n')
    hits=[ln for ln in pre_l if ln.lstrip().startswith(code.strip())]
    uniq=sorted(set(ln.strip() for ln in hits))
    if len(uniq)!=1:
        lines.append((r[0],f,code,'MATCH_AMBIGUOUS_%d'%len(uniq))); continue
    ln=uniq[0]
    status='YES' if any(l.strip()==ln for l in post_l) else 'NO'
    if status=='YES': ok+=1
    lines.append((r[0],f,code,status,ln))
print("patch\tfile\tcode_prefix\tidentical_in_patched_tree\tmatched_line")
for x in lines:
    print('\t'.join(x))
print("VERBATIM_17=%d/%d"%(ok,len(rows)))
with open(out,'w',encoding='utf-8') as fh:
    fh.write("patch\tfile\tidentical_in_patched_tree\tmatched_line\n")
    for x in lines:
        if x[3]=='YES': fh.write("%s\t%s\t%s\t%s\n"%(x[0],x[1],x[3],x[4]))
if ok!=len(rows): sys.exit(9)
PY
VERC=$?
goe "VERBATIM_CHECK_RC=$VERC (0 = 17/17 reproduced)"
log "VERBATIM_CHECK_RC=$VERC"
[ "$VERC" = 0 ] || fail "VERBATIM_17_NOT_REPRODUCED rc=$VERC"
VERN=$(grep -c '^VERBATIM_17=' "$E/GATE-OFF-EVIDENCE.txt")
grep '^VERBATIM_17=' "$E/GATE-OFF-EVIDENCE.txt" | tail -1 | tee -a "$LOG"
# additions-only proof for OPT-1 files (preopt1 vs postopt1 snapshots, NOT the live tree:
# context.c is further modified by P10 later in the run)
for pair in "lg1xx_context.c" "lg1xx_state_map.c" "lg1xx_state_map.h"; do
  REM=$(diff "$E/preopt1/$pair" "$E/postopt1/$pair" | grep -c '^<')
  goe "ADDITIONS_ONLY $pair removed_lines=$REM"
  [ "$REM" = 0 ] || fail "OPT1_NOT_ADDITIONS_ONLY $pair removed=$REM"
done

goe ""
goe "## §3 OPT-2: lg1xx_pipe_fence_finish body byte-identical to BASE (gate-off = baseline install)"
loongarch64-linux-gnu-objcopy -O binary --only-section=.text.lg1xx_pipe_fence_finish "$E/base-obj/lg1xx_screen.c.o" /tmp/goe_fa.bin
loongarch64-linux-gnu-objcopy -O binary --only-section=.text.lg1xx_pipe_fence_finish "$E/opt12-obj/lg1xx_screen.c.o" /tmp/goe_fb.bin
FA=$(sha /tmp/goe_fa.bin); FB=$(sha /tmp/goe_fb.bin); FSZ=$(size /tmp/goe_fa.bin)
[ "$FA" = "$FB" ] && FV=IDENTICAL || FV=DIFFER
goe "FUNC lg1xx_pipe_fence_finish bytes=$FSZ base=$FA opt12=$FB $FV"
goe "OPT2_FENCE_FINISH_IDENTICAL=$FV"
[ "$FV" = IDENTICAL ] || fail "OPT2_FENCE_FINISH_NOT_IDENTICAL"
# .so-level check too
ext2(){ awk -v s="<$1>:" '$0~s{f=1} f{print} f&&/^$/{exit}' "$2"; }
loongarch64-linux-gnu-objdump -d --no-show-raw-insn "$E/base.so" > "$E/objdump-base-so.txt" 2>/dev/null
loongarch64-linux-gnu-objdump -d --no-show-raw-insn "$OUT12" > "$E/objdump-opt12-so.txt" 2>/dev/null
ext2 lg1xx_pipe_fence_finish "$E/objdump-base-so.txt" > /tmp/goe_sa.txt
ext2 lg1xx_pipe_fence_finish "$E/objdump-opt12-so.txt" > /tmp/goe_sb.txt
if diff -q /tmp/goe_sa.txt /tmp/goe_sb.txt >/dev/null; then goe "SO_DISASM lg1xx_pipe_fence_finish IDENTICAL ($(wc -l < /tmp/goe_sa.txt) insn)"; else
  goe "SO_DISASM lg1xx_pipe_fence_finish DIFFER (address/layout shift -- .o-level proof above is authoritative)"; fi
# install point: gate-select present in opt12 source + disasm
goe ""
goe "## §4 OPT-2 install point (gate-select) in the patched source"
grep -n -A2 'pscreen->fence_finish = ' "$SCREEN" | tee -a "$E/GATE-OFF-EVIDENCE.txt"
goe ""
goe "## §5 gate default resolver (source)"
grep -n -A8 '^lg1xx_pipe_fence_timeout_ms(void)' "$SCREEN" | tee -a "$E/GATE-OFF-EVIDENCE.txt"
exec 3>&-

log "=== nm -D / relocs / NEEDED ==="
for tag in combined opt12 full; do
  nmd=$E/${tag}-nm-D-defined.txt
  awk '{print $3}' "$nmd" | sort > "$E/nm-D-names-$tag.txt"
  awk '{print $2}' "$E/${tag}-nm-D-undef.txt" | sed 's/@.*//' | sort -u > "$E/nm-D-undef-names-$tag.txt"
  awk '$3 ~ /^R_LARCH/ {print $3}' "$E/${tag}-relocs.txt" | sort -u > "$E/reloctypes-$tag.txt"
  log "NM_D_DEFINED_$tag=$(wc -l < "$E/nm-D-names-$tag.txt") UNDEF=$(wc -l < "$E/nm-D-undef-names-$tag.txt") CALL36=$(grep -c 'R_LARCH_CALL36' "$E/${tag}-relocs.txt")"
done
log "NM_D_NAMES_DIFF_COMBINED_OPT12=$(diff "$E/nm-D-names-combined.txt" "$E/nm-D-names-opt12.txt" | wc -l)"
log "NM_D_NAMES_DIFF_COMBINED_FULL=$(diff "$E/nm-D-names-combined.txt" "$E/nm-D-names-full.txt" | wc -l)"
log "UNDEF_SET_DIFF_COMBINED_OPT12=$(diff "$E/nm-D-undef-names-combined.txt" "$E/nm-D-undef-names-opt12.txt" | wc -l)"
log "UNDEF_SET_DIFF_COMBINED_FULL=$(diff "$E/nm-D-undef-names-combined.txt" "$E/nm-D-undef-names-full.txt" | wc -l)"
log "RELOCTYPE_DIFF_COMBINED_OPT12=$(diff "$E/reloctypes-combined.txt" "$E/reloctypes-opt12.txt" | wc -l)"
log "RELOCTYPE_DIFF_COMBINED_FULL=$(diff "$E/reloctypes-combined.txt" "$E/reloctypes-full.txt" | wc -l)"
[ "$(diff "$E/nm-D-names-combined.txt" "$E/nm-D-names-opt12.txt" | wc -l)" = 0 ] || fail "NM_DEFINED_NAMES_DIFFER_OPT12"
[ "$(diff "$E/nm-D-names-combined.txt" "$E/nm-D-names-full.txt" | wc -l)" = 0 ] || fail "NM_DEFINED_NAMES_DIFFER_FULL"
[ "$(diff "$E/nm-D-undef-names-combined.txt" "$E/nm-D-undef-names-full.txt" | wc -l)" = 0 ] || fail "UNDEF_SET_DIFFER_FULL"
[ "$(diff "$E/reloctypes-combined.txt" "$E/reloctypes-full.txt" | wc -l)" = 0 ] || fail "RELOCTYPE_DIFFER_FULL"

log "=== NEEDED resolvability ==="
SYS=/home/lionude/lg110-cross/accept/hardoff/sysroot/usr/lib/loongarch64-linux-gnu
NT=0; NF=0
for n in $(loongarch64-linux-gnu-readelf -d "$ART" | sed -n 's/.*NEEDED.*\[\(.*\)\]/\1/p'); do NT=$((NT+1)); [ -e "$SYS/$n" ] || { log "NEEDED_NOT_FOUND $n"; NF=$((NF+1)); }; done
log "NEEDED_TOTAL=$NT NEEDED_NOT_FOUND=$NF"
[ "$NF" = 0 ] || fail "NEEDED_NOT_FOUND=$NF"

log "=== gates / strings in artifacts ==="
for so in "$E/base.so" "$OUT12" "$OUTF"; do
  log "--- $so"
  for g in LG1XX_TILE_PERM_CACHE LG1XX_PIPE_FENCE_TIMEOUT_MS LG1XX_FENCE_TRACE LG1XX_BO_UNMAP_IDLE LG1XX_V0_CLOBBER_FIX LG1XX_ECANCELED_RETIRE LG1XX_REAL_IBO; do
    log "  gate '$g' exact=$(strings -a "$so" | grep -cx "$g") substr=$(strings -a "$so" | grep -c "$g")"
  done
done

log "=== restore patched sources then revert to BASE ==="
restore_base

# ---------------- BUILD.tsv ----------------
{ printf 'section\tfield\tvalue\n'
  printf 'meta\ttoolchain\t%s\n' "$BUILD_CC -- $($BUILD_CC --version 2>/dev/null | head -1)"
  printf 'meta\topt1_patch\t%s\n' "$(sha "$OPT1")"
  printf 'meta\topt2_patch\t%s\n' "$(sha "$OPT2")"
  printf 'meta\tp2_patch_superseded\t%s\n' "$(sha "$NB/proposed-pipe-fence-timeout.patch")"
  printf 'meta\tp9_patch\t%s\n' "$(sha "$V/proposed-vafix6.patch")"
  printf 'meta\tp10_patch\t%s\n' "$(sha "$V0/proposed-v0-clobber-fix.patch")"
  printf 'meta\tnote\tP2 backed out before OPT-2 (OPT-2 supersedes it); see CONFLICT.cn.md\n'
  printf 'meta\tstep_string_opt12\tP1,P3,P4,P5,P6,P7,P8 (P2 backed out) -> OPT-1 -> OPT-2\n'
  printf 'meta\tstep_string_full\tP1,P3,P4,P5,P6,P7,P8 -> OPT-1 -> OPT-2 -> P9 -> P10 (build order; hunks are disjoint/commutative)\n'
  printf 'meta\ttoolchain_note\tloongarch64-linux-gnu-gcc-16 (tree build.ninja default); in-service combined .comment is GCC 16.0.1 too\n'
  printf 'meta\tcombined_comment\t%s\n' "$(loongarch64-linux-gnu-readelf -p .comment "$C/libgallium-26.3.0-devel.inservice-combined-$EXPECTED_COMBINED_SHA.so" | sed -n 's/.*GCC: *//p' | head -1)"
  printf 'meta\topt12_comment\t%s\n' "$(loongarch64-linux-gnu-readelf -p .comment "$OUT12" | sed -n 's/.*GCC: *//p' | head -1)"
  printf 'meta\tfull_comment\t%s\n' "$(loongarch64-linux-gnu-readelf -p .comment "$OUTF" | sed -n 's/.*GCC: *//p' | head -1)"
  printf 'repro\tbase_sha\t%s\n' "$BS"
  printf 'repro\tbase_size\t%s\n' "$BZ"
  printf 'repro\tbase_text\t%s\n' "$BT"
  printf 'repro\tbase_build_id\t%s\n' "$BID"
  printf 'repro\tcombined_sha\t%s\n' "$CS"
  printf 'repro\tcombined_size\t%s\n' "$CZ"
  printf 'repro\tcombined_text\t%s\n' "$CT"
  printf 'repro\tcombined_build_id\t%s\n' "$CID"
  printf 'repro\tcombined_repro_byte_identical\t%s\n' "$([ "$CS" = "$EXPECTED_COMBINED_SHA" ] && echo YES || echo NO)"
  printf 'opt12_piece\tstep_opt1_sha\t%s\n' "$S1"
  printf 'opt12_piece\tstep_opt1_size\t%s\n' "$Z1"
  printf 'opt12_piece\tstep_opt1_text\t%s\n' "$T1"
  printf 'opt12_piece\tstep_opt1_build_id\t%s\n' "$I1"
  printf 'opt12_piece\tfinal_sha\t%s\n' "$S2"
  printf 'opt12_piece\tfinal_size\t%s\n' "$Z2"
  printf 'opt12_piece\tfinal_text\t%s\n' "$T2"
  printf 'opt12_piece\tfinal_build_id\t%s\n' "$I2"
  printf 'opt12_piece\tartifact\t%s\n' "$OUT12"
  printf 'opt12_piece\tobj_diff_vs_combined\t%s\n' "$D_C2O"
  printf 'opt12_piece\tunexpected\t%s\n' "$UC2O"
  printf 'full_piece\tstep_p9_sha\t%s\n' "$S9"
  printf 'full_piece\tstep_p9_size\t%s\n' "$Z9"
  printf 'full_piece\tstep_p9_text\t%s\n' "$T9"
  printf 'full_piece\tstep_p9_build_id\t%s\n' "$I9"
  printf 'full_piece\tfinal_sha\t%s\n' "$SF"
  printf 'full_piece\tfinal_size\t%s\n' "$ZF"
  printf 'full_piece\tfinal_text\t%s\n' "$TF"
  printf 'full_piece\tfinal_build_id\t%s\n' "$IF"
  printf 'full_piece\tartifact\t%s\n' "$OUTF"
  printf 'full_piece\tobj_diff_vs_opt12\t%s\n' "$D_O2F"
  printf 'full_piece\tobj_diff_vs_combined\t%s\n' "$D_C2F"
  printf 'full_piece\tunexpected_vs_opt12\t%s\n' "$UO2F"
  printf 'full_piece\tunexpected_vs_combined\t%s\n' "$UC2F"
  printf 'gates\tLG1XX_TILE_PERM_CACHE_default\tON (unset/empty=on; 0/off/no/false=off)\n'
  printf 'gates\tLG1XX_PIPE_FENCE_TIMEOUT_MS_default\t0=legacy (recommended run value 1000)\n'
  printf 'evidence\tgate_off\tGATE-OFF-EVIDENCE.txt\n'
  printf 'evidence\tobj_diff\tOBJ-DIFF.tsv\n'
} > "$B/BUILD.tsv"
log "wrote $B/BUILD.tsv"
log "=== DONE ==="
