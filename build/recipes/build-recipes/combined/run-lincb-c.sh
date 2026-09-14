#!/usr/bin/env bash
# Variant C test: can a short-circuit reordering make the hardcoded-false
# gate-off build byte-identical to the combined .text (7f054e09…)?
set -u
R=<RETIRED-OLD-WORKSPACE>/lg110-work
C=$R/runs/scratch/orch-build-combined
W=$C/work; P=$W/acobuild; MS=$P/mesa-src; LGD=$MS/src/gallium/drivers/lg1xx
ART=$P/build/src/gallium/targets/dri/libgallium-26.3.0-devel.so
E=$C/evidence
NB=$R/runs/scratch/orch-nirreject; OC=$R/runs/scratch/orch-opcover; IB=$R/runs/scratch/orch-ibo
CBP=$R/runs/scratch/orch-cblinear/proposed-cb-display-linear.patch
LOG=$E/build-lincb-c.log
export PATH="$P/bin:$R/CHAIN/07-build/x86-build-tools/sysroot/usr/bin:$PATH"
export PYTHONPATH="$R/CHAIN/07-build/x86-build-tools"
export BISON_PKGDATADIR="$R/CHAIN/07-build/x86-build-tools/sysroot/usr/share/bison"
export M4="$R/CHAIN/07-build/x86-build-tools/sysroot/usr/bin/m4"
log(){ echo "[$(date -u +%Y-%m-%dT%H:%M:%SZ)] $*" | tee -a "$LOG"; }
: > "$LOG"
sha(){ sha256sum "$1" | awk '{print $1}'; }
textsha(){ loongarch64-linux-gnu-objcopy -O binary --only-section=.text "$1" /tmp/_t_lc3.bin 2>/dev/null; sha /tmp/_t_lc3.bin; }
ISEL=$LGD/lg1xx_aco/instruction_selection/lg1xx_aco_isel.cpp
[ "$(sha "$ISEL")" = "a78edd38aac004bbab77bd36f6cb49754ca1122f5a6eefa7850ebe7e498c1ed0" ] || { log ISEL_NOT_BASE; exit 1; }
ap(){ ( cd "$1" && patch -p1 < "$2" ) >>"$LOG" 2>&1 || { log "PATCH_FAIL $2"; exit 1; }; }
ap "$MS" "$NB/proposed-vafix5.patch"; ap "$MS" "$NB/proposed-pipe-fence-timeout.patch"
ap "$MS" "$NB/proposed-fence-real-ring.patch"; ap "$MS" "$NB/proposed-cursor-srd.patch"
ap "$MS" "$NB/proposed-ecanceled-retire.patch"; ap "$LGD" "$NB/proposed-lg1xx-nirreject.patch"
ap "$MS" "$OC/proposed-lg1xx-opcover.patch"; ap "$LGD" "$IB/proposed-lg1xx-ibo.patch"
ninja -C "$P/build" -k 0 >>"$LOG" 2>&1 || { log MERGED_FAIL; exit 1; }
log "MERGED_TEXT=$(textsha "$ART")"
( cd "$MS" && patch -p1 < "$CBP" ) >>"$LOG" 2>&1 || { log P9_FAIL; exit 1; }
# variant C rewrites; keep originals for a clean revert
cp -a "$LGD/lg1xx_state_map.c" "$E/_smC.real"; cp -a "$LGD/lg1xx_context.c" "$E/_ctxC.real"
python3 "$E/mk-variantC.py" "$LGD/lg1xx_state_map.c" "$LGD/lg1xx_context.c" >>"$LOG" 2>&1 || { log C_REWRITE_FAIL; exit 1; }
touch "$LGD/lg1xx_state_map.c" "$LGD/lg1xx_context.c"
ninja -C "$P/build" -k 0 >>"$LOG" 2>&1 || { log C_BUILD_FAIL; exit 1; }
CT=$(textsha "$ART")
log "C_TEXT=$CT C_SHA=$(sha "$ART") C_SIZE=$(stat -c%s "$ART")"
[ "$CT" = "7f054e09524f192469a00d0f8f8b36f7ffa954d8b206d3400f0b299eb4c27920" ] && log "C_NEUTRAL=BYTE_IDENTICAL" || log "C_NEUTRAL=DIFFERS"
cp -a "$ART" "$E/gateoffC.so"
# restore + revert all -> base
cp -f "$E/_smC.real" "$LGD/lg1xx_state_map.c"; cp -f "$E/_ctxC.real" "$LGD/lg1xx_context.c"; touch "$LGD/lg1xx_state_map.c" "$LGD/lg1xx_context.c"
rev(){ ( cd "$1" && patch -R -p1 < "$2" ) >>"$LOG" 2>&1 || log "REVERT_WARN $2"; }
rev "$MS" "$CBP"; rev "$LGD" "$IB/proposed-lg1xx-ibo.patch"; rev "$MS" "$OC/proposed-lg1xx-opcover.patch"
rev "$LGD" "$NB/proposed-lg1xx-nirreject.patch"; rev "$MS" "$NB/proposed-ecanceled-retire.patch"
rev "$MS" "$NB/proposed-cursor-srd.patch"; rev "$MS" "$NB/proposed-fence-real-ring.patch"
rev "$MS" "$NB/proposed-pipe-fence-timeout.patch"; rev "$MS" "$NB/proposed-vafix5.patch"
ninja -C "$P/build" -k 0 >>"$LOG" 2>&1 || log RESTORE_BUILD_WARN
log "RESTORED_TEXT=$(textsha "$ART") RESTORED_ISEL=$(sha "$ISEL")"
log "=== C DONE ==="
