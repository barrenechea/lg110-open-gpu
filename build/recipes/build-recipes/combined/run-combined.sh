#!/usr/bin/env bash
# orch-build-combined: in-service combined .so (allfix2 + opcover + ibo)
# Baseline = private tree that produced in-service 914e7c68 (= orch-acobuild copy
#            with the 4 P1/P2/P3 TUs reset to src-driver + tiling patch).
# Then apply the 8 patches in the briefed order.  Writes only under
# runs/scratch/orch-build-combined/.  Never touches CHAIN/** or other seats' dirs.
set -u
R=<RETIRED-OLD-WORKSPACE>/lg110-work
C=$R/runs/scratch/orch-build-combined
W=$C/work; P=$W/acobuild; MS=$P/mesa-src; LGD=$MS/src/gallium/drivers/lg1xx
ART=$P/build/src/gallium/targets/dri/libgallium-26.3.0-devel.so
O=$C/out; E=$C/evidence
NB=$R/runs/scratch/orch-nirreject
OC=$R/runs/scratch/orch-opcover
IB=$R/runs/scratch/orch-ibo
LOG=$E/build-combined.log
export PATH="$P/bin:$R/CHAIN/07-build/x86-build-tools/sysroot/usr/bin:$PATH"
export PYTHONPATH="$R/CHAIN/07-build/x86-build-tools"
export BISON_PKGDATADIR="$R/CHAIN/07-build/x86-build-tools/sysroot/usr/share/bison"
export M4="$R/CHAIN/07-build/x86-build-tools/sysroot/usr/bin/m4"
log(){ echo "[$(date -u +%Y-%m-%dT%H:%M:%SZ)] $*" | tee -a "$LOG"; }
: > "$LOG"
sha(){ sha256sum "$1" | awk '{print $1}'; }
textsha(){ loongarch64-linux-gnu-objcopy -O binary --only-section=.text "$1" /tmp/_t_cmb.bin 2>/dev/null; sha /tmp/_t_cmb.bin; }
snap(){ ( cd "$P/build" && find . -name '*.o' -type f | sort | while read -r f; do printf '%s  %s\n' "$(sha256sum "$f" | awk '{print $1}')" "$f"; done ) > "$E/obj-$1.tsv"; }
objdiff(){ join -j 2 -o 1.1,2.1,0 "$E/obj-$1.tsv" "$E/obj-$2.tsv" 2>/dev/null | awk '$1!=$2{print $3"\t"$1"\t"$2}' > "$E/obj-DIFF-$1-$2.tsv"; wc -l < "$E/obj-DIFF-$1-$2.tsv"; }
ms_patch(){ ( cd "$MS" && patch "$@" ); }
drv_patch(){ ( cd "$LGD" && patch "$@" ); }
build_id(){ loongarch64-linux-gnu-readelf -n "$1" | sed -n 's/.*Build ID: //p'; }
ISEL=$LGD/lg1xx_aco/instruction_selection/lg1xx_aco_isel.cpp
EXPECTED_BASE_TEXT=f7a4293e4f8991b63a6fc9387620a3ff899c9d5ee6bdc40150dff72f5b995038
ISEL_BASE_SHA=a78edd38aac004bbab77bd36f6cb49754ca1122f5a6eefa7850ebe7e498c1ed0
GATES="LG1XX_ECANCELED_RETIRE LG1XX_SRD_PITCH_FROM_BO LG1XX_SRD_LAYOUT_TRACE LG1XX_SRD_TILED_FORCE LG1XX_PIPE_FENCE_TIMEOUT_MS LG1XX_FENCE_TRACE LG1XX_ACO_FLT_BRANCH LG1XX_ACO_DERIV_DEGRADE LG1XX_ACO_TRACE_REJECT LG1XX_REAL_IBO"

log "=== guard BASE ==="
[ "$(sha "$ISEL")" = "$ISEL_BASE_SHA" ] || { log "ISEL_NOT_BASE sha=$(sha "$ISEL")"; exit 1; }
[ "$(sha "$LGD/lg1xx_screen.c")" = "d26bea858c3aec22abd007eee8e672991c2f9145d1d8309f52f7344c617fefd1" ] || { log "SCREEN_NOT_TILING_BASE sha=$(sha "$LGD/lg1xx_screen.c")"; exit 1; }
[ "$(sha "$LGD/lg1xx_encoder.c")" = "37ee5cb4d7e73a324a3ec40ff0f105ee5ea750268f8ecebde3e7a7a01a1a7367" ] || { log "ENCODER_NOT_BASE"; exit 1; }
grep -q "LG1XX_ECANCELED_RETIRE" "$MS/src/gallium/winsys/lg1xx/drm/lg1xx_winsys.c" && { log WS_NOT_BASE; exit 1; }
log "guard ok; encoder_sha=$(sha "$LGD/lg1xx_encoder.c") (expect 37ee5cb4...)"

log "=== ninja BASE ==="
ninja -C "$P/build" -k 0 >>"$LOG" 2>&1 || { log BASE_FAIL; exit 1; }
BT=$(textsha "$ART"); BS=$(sha "$ART"); BID=$(build_id "$ART")
log "BASE_SHA=$BS BASE_SIZE=$(stat -c%s "$ART") BASE_TEXT=$BT BASE_BUILD_ID=$BID"
if [ "$BT" != "$EXPECTED_BASE_TEXT" ]; then log "BASE_TEXT_MISMATCH expected=$EXPECTED_BASE_TEXT"; else log "BASE_TEXT_OK"; fi
cp -a "$ART" "$E/base.so"
loongarch64-linux-gnu-readelf -S -W "$ART" > "$E/base-sections.txt"
loongarch64-linux-gnu-nm -D --defined-only "$ART" > "$E/base-nm-D-defined.txt"
log "BASE_NM_D_DEFINED=$(wc -l < "$E/base-nm-D-defined.txt")"
snap INS-BASE

log "=== apply 8 patches ==="
apply(){ local n=$1 dir=$2 p=$3
  ( cd "$dir" && patch -p1 < "$p" ) >>"$LOG" 2>&1 || { log "P${n}_FAIL $p"; exit 1; }
  log "P${n}_OK $(basename "$p") isel=$(sha "$ISEL" | cut -c1-16)"
  ninja -C "$P/build" -k 0 >>"$LOG" 2>&1 || { log "P${n}_BUILD_FAIL"; exit 1; }
  log "STEP${n}_TEXT=$(textsha "$ART") STEP${n}_SHA=$(sha "$ART" | cut -c1-16) STEP${n}_SIZE=$(stat -c%s "$ART")"
}
apply 1 "$MS" "$NB/proposed-vafix5.patch"
apply 2 "$MS" "$NB/proposed-pipe-fence-timeout.patch"
apply 3 "$MS" "$NB/proposed-fence-real-ring.patch"
apply 4 "$MS" "$NB/proposed-cursor-srd.patch"
apply 5 "$MS" "$NB/proposed-ecanceled-retire.patch"
apply 6 "$LGD" "$NB/proposed-lg1xx-nirreject.patch"
apply 7 "$MS" "$OC/proposed-lg1xx-opcover.patch"
apply 8 "$LGD" "$IB/proposed-lg1xx-ibo.patch"
log "post-patch isel=$(sha "$ISEL") context=$(sha "$LGD/lg1xx_context.c") context_h=$(sha "$LGD/lg1xx_context.h")"

log "=== ninja COMBINED ==="
ninja -C "$P/build" -k 0 >>"$LOG" 2>&1 || { log COMBINED_BUILD_FAIL; exit 1; }
CS=$(sha "$ART"); CT=$(textsha "$ART"); CID=$(build_id "$ART")
OUT=$O/libgallium-26.3.0-devel.inservice-combined-$CS.so
cp -a "$ART" "$OUT"; cp -a "$ART" "$C/libgallium-26.3.0-devel.inservice-combined-$CS.so"
log "COMBINED_SHA=$CS COMBINED_SIZE=$(stat -c%s "$ART") COMBINED_TEXT=$CT COMBINED_BUILD_ID=$CID"
snap INS-COMBINED
ND=$(objdiff INS-BASE INS-COMBINED); log "OBJ_DIFF_COUNT=$ND"; cat "$E/obj-DIFF-INS-BASE-INS-COMBINED.tsv" | tee -a "$LOG"

log "=== gates in COMBINED ==="
GC=0
for g in $GATES; do c=$(strings -a "$ART" | grep -cx "$g"); log "gate $g count=$c"; [ "$c" -ge 1 ] && GC=$((GC+1)); done
log "GATES_PRESENT=$GC/10"
for g in LG1XX_VA_UNMAP_TRACE LG1XX_ACO_MASK; do log "extra gate $g count=$(strings -a "$ART" | grep -cx "$g")"; done

log "=== NEEDED resolvability ==="
SYS=/home/lionude/lg110-cross/accept/hardoff/sysroot/usr/lib/loongarch64-linux-gnu
NT=0; NF=0
for n in $(loongarch64-linux-gnu-readelf -d "$ART" | sed -n 's/.*NEEDED.*\[\(.*\)\]/\1/p'); do NT=$((NT+1)); [ -e "$SYS/$n" ] || { log "NEEDED_NOT_FOUND $n"; NF=$((NF+1)); }; done
log "NEEDED_TOTAL=$NT NEEDED_NOT_FOUND=$NF"
loongarch64-linux-gnu-readelf -d "$ART" > "$E/combined-dynamic.txt"
loongarch64-linux-gnu-readelf -S -W "$ART" > "$E/combined-sections.txt"
loongarch64-linux-gnu-nm -D --defined-only "$ART" > "$E/combined-nm-D-defined.txt"
log "COMBINED_NM_D_DEFINED=$(wc -l < "$E/combined-nm-D-defined.txt")"

log "=== full revert (reverse order) -> BASE ==="
rev(){ local p=$1 dir=$2; ( cd "$dir" && patch -R -p1 < "$p" ) >>"$LOG" 2>&1 || log "REVERT_WARN $p"; }
rev "$IB/proposed-lg1xx-ibo.patch" "$LGD"
rev "$OC/proposed-lg1xx-opcover.patch" "$MS"
rev "$NB/proposed-lg1xx-nirreject.patch" "$LGD"
rev "$NB/proposed-ecanceled-retire.patch" "$MS"
rev "$NB/proposed-cursor-srd.patch" "$MS"
rev "$NB/proposed-fence-real-ring.patch" "$MS"
rev "$NB/proposed-pipe-fence-timeout.patch" "$MS"
rev "$NB/proposed-vafix5.patch" "$MS"
ninja -C "$P/build" -k 0 >>"$LOG" 2>&1 || log RESTORE_BUILD_WARN
RT=$(textsha "$ART"); RISEL=$(sha "$ISEL")
log "RESTORED_TEXT=$RT RESTORED_ISEL=$RISEL"
[ "$RISEL" = "$ISEL_BASE_SHA" ] && log "RESTORE_ISEL_OK" || log "RESTORE_ISEL_MISMATCH"
[ "$RT" = "$EXPECTED_BASE_TEXT" ] && log "RESTORE_TEXT_OK" || log "RESTORE_TEXT_MISMATCH"
log "=== DONE ==="
# machine-readable summary
{ printf 'field\tbase\tcombined\tnote\n'
  printf 'sha256\t%s\t%s\t\n' "$BS" "$CS"
  printf 'size\t%s\t%s\t\n' "$(stat -c%s "$E/base.so")" "$(stat -c%s "$OUT")"
  printf 'build_id\t%s\t%s\t\n' "$BID" "$CID"
  printf 'text_sha256\t%s\t%s\t\n' "$BT" "$CT"
  printf 'nm_D_defined\t%s\t%s\t\n' "$(wc -l < "$E/base-nm-D-defined.txt")" "$(wc -l < "$E/combined-nm-D-defined.txt")"
  printf 'obj_diff\t-\t%s\tsee obj-DIFF-INS-BASE-INS-COMBINED.tsv\n' "$ND"
  printf 'gates_present\t-\t%s/10\t%s\n' "$GC" "$GATES"
  printf 'needed\t-\t%s total / %s not found\t\n' "$NT" "$NF"
  printf 'restore_text\t%s\t%s\t\n' "$EXPECTED_BASE_TEXT" "$RT"
  printf 'restore_isel\t%s\t%s\t\n' "$ISEL_BASE_SHA" "$RISEL"
} > "$E/BUILD.raw.tsv"
