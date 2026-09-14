#!/usr/bin/env bash
# orch-build-combined offline self-check: opcover slt/sge/seq/sne ACCEPT assertion.
#   1) base harness (opcover n1_scmp_base)      -> expect REJECT
#   2) opcover harness (opcover n1_scmp_patched) -> expect ACCEPT
#   3) COMBINED harness: driver dir = src-driver + all 8 patches, isel compiled
#      with the n1h flags, linked against opcover's objbase frontend + objp
#      non-isel driver objects.  -> expect ACCEPT
# Writes only under runs/scratch/orch-build-combined/.
set -u
R=<RETIRED-OLD-WORKSPACE>/lg110-work
C=$R/runs/scratch/orch-build-combined
N=$R/runs/scratch/orch-nirreject
OC=$R/runs/scratch/orch-opcover
IB=$R/runs/scratch/orch-ibo
E=$C/evidence; W=$C/work
M=$R/CHAIN/09-gold/mesa-modern; B=$M/build-lg1xx-x86
OBS=$OC/work/objbase; OBP=$OC/work/objp
LOG=$E/harness.log
: > "$LOG"
log(){ echo "[$(date -u +%Y-%m-%dT%H:%M:%SZ)] $*" | tee -a "$LOG"; }

PW=$W/patchwork
rm -rf "$PW"; mkdir -p "$PW/src/gallium/drivers/lg1xx" "$PW/src/gallium/winsys/lg1xx/drm"
cp -a "$R/CHAIN/03-mesa-lg1xx/src-driver/src/gallium/drivers/lg1xx/." "$PW/src/gallium/drivers/lg1xx/"
cp -a "$R/CHAIN/03-mesa-lg1xx/src-driver/src/gallium/winsys/lg1xx/." "$PW/src/gallium/winsys/lg1xx/"
LGD=$PW/src/gallium/drivers/lg1xx
log "=== apply 8 patches to patchwork (src-driver base) ==="
ap(){ ( cd "$1" && patch -p1 < "$2" ) >>"$LOG" 2>&1 || { log "PATCH_FAIL $2"; exit 1; }; log "  ok $(basename "$2")"; }
ap "$PW" "$N/proposed-vafix5.patch"
ap "$PW" "$N/proposed-pipe-fence-timeout.patch"
ap "$PW" "$N/proposed-fence-real-ring.patch"
ap "$PW" "$N/proposed-cursor-srd.patch"
ap "$PW" "$N/proposed-ecanceled-retire.patch"
ap "$LGD" "$N/proposed-lg1xx-nirreject.patch"
ap "$PW" "$OC/proposed-lg1xx-opcover.patch"
ap "$LGD" "$IB/proposed-lg1xx-ibo.patch"
log "patchwork isel=$(sha256sum "$LGD/lg1xx_aco/instruction_selection/lg1xx_aco_isel.cpp" | cut -c1-16)"
log "combined-tree isel (was) = fe1bfbdf1438ef83 (from build log P7)"

# ---- compile combined isel ----
mkdir -p "$W/objcmb"
INC_MESON=$(sed -n 's/^INC_MESON = //p' "$OBS/meson_flags.mk")
DEFS_MESON=$(sed -n 's/^DEFS_MESON = //p' "$OBS/meson_flags.mk")
INC="-I$B/include -I$M/include -I$B/src -I$M/src -I$B/src/mesa -I$M/src/mesa \
 -I$M/src/gallium/include -I$B/src/gallium/auxiliary -I$M/src/gallium/auxiliary \
 -I$B/src/compiler/nir -I$M/src/compiler/nir -I$B/src/compiler -I$M/src/compiler \
 -I$B/src/compiler/glsl -I$M/src/compiler/glsl -I$B/src/util -I$M/src/util \
 -I$M/src/util/format -I$LGD -I$LGD/lg1xx_aco"
COMMON_DEFS='-D_GNU_SOURCE -DHAVE_PTHREAD -DHAVE_ENDIAN_H -DHAVE_STRUCT_TIMESPEC -DHAVE_FUNC_ATTRIBUTE_PACKED -DPACKAGE_VERSION="26.3.0-devel"'
DEFS_CXX="$COMMON_DEFS -DLG1XX_HAVE_NIR -D__STDC_CONSTANT_MACROS -D__STDC_FORMAT_MACROS -D__STDC_LIMIT_MACROS"
log "=== compile combined isel ==="
c++ -std=c++17 -Wall -O2 -pthread $DEFS_CXX $INC -c "$LGD/lg1xx_aco/instruction_selection/lg1xx_aco_isel.cpp" -o "$W/objcmb/lg1xx_aco_isel.o" >>"$LOG" 2>&1
log "ISEL_BUILD_RC=$?"
[ -f "$W/objcmb/lg1xx_aco_isel.o" ] || { log "ISEL_OBJ_MISSING"; }

DRV_NONISEL="$OBP/lg1xx_encoder.o $OBP/lg1xx_compiler.o $OBP/lg1xx_aco_ir.o $OBP/lg1xx_aco_assembler.o $OBP/lg1xx_aco_pipeline.o $OBP/lg1xx_aco_ra.o $OBP/lg1xx_aco_scheduler.o"
FRONTEND="$OBS/standalone.o $OBS/standalone_scaffolding.o $OBS/pp_standalone_scaffolding.o $OBS/extensions_table.o $OBS/prog_parameter.o $OBS/symbol_table.o $OBS/dummy_errors.o"
LIBS="$B/src/compiler/glsl/libglsl.a $B/src/compiler/glsl/glcpp/libglcpp.a $B/src/compiler/nir/libnir.a $B/src/compiler/libcompiler.a $B/src/util/libmesa_util.a $B/src/c11/impl/libmesa_util_c11.a $B/src/util/blake3/libblake3.a $B/src/util/libxmlconfig.a"
LDLIBS="-lpthread -ldl -lm -L/home/lionude/miniconda3/lib -lz -lzstd"
log "=== link combined harness ==="
c++ -std=c++17 -O2 -pthread $DEFS_MESON $INC_MESON $INC -o "$W/n1_scmp_combined" "$OC/work/n1_scmp.cpp" \
  $DRV_NONISEL "$W/objcmb/lg1xx_aco_isel.o" $FRONTEND $LIBS $LDLIBS >>"$LOG" 2>&1
log "LINK_RC=$?"
[ -x "$W/n1_scmp_combined" ] || { log "LINK_MISSING"; }

# ---- run A/B ----
SH=$OC/work/sh
printf '# opcover slt/sge/seq/sne minimal NIR repro (N1_PROMOTE_SCMP=1 rewrites b2f32(flt|fge|feq|fneu) -> slt|sge|seq|sne)\n' > "$E/opcover-slt-ab.tsv"
printf 'op\tbase_verdict\topcover_verdict\tcombined_verdict\tcombined_dwords\n' >> "$E/opcover-slt-ab.tsv"
vd(){ grep -m1 -- "--- ACO verdict" "$1" 2>/dev/null | sed 's/.*ACO verdict: \([A-Z]*\).*/\1/'; }
dw(){ grep -m1 -- "--- ACO verdict" "$1" 2>/dev/null | sed 's/.*ACCEPT (\([0-9]*\) dwords.*/\1/'; }
for c in c_lt:slt c_ge:sge c_eq:seq c_ne:sne; do
  f=${c%%:*}; op=${c##*:}
  N1_PROMOTE_SCMP=1 "$OC/work/n1_scmp_base"    --stage frag --glsl 140 --json "$SH/$f.frag" > "$E/raw-base-$f.txt" 2>&1
  N1_PROMOTE_SCMP=1 "$OC/work/n1_scmp_patched" --stage frag --glsl 140 --json "$SH/$f.frag" > "$E/raw-opcover-$f.txt" 2>&1
  N1_PROMOTE_SCMP=1 "$W/n1_scmp_combined"      --stage frag --glsl 140 --json "$SH/$f.frag" > "$E/raw-combined-$f.txt" 2>&1
  printf '%s\t%s\t%s\t%s\t%s\n' "$op" "$(vd $E/raw-base-$f.txt)" "$(vd $E/raw-opcover-$f.txt)" "$(vd $E/raw-combined-$f.txt)" "$(dw $E/raw-combined-$f.txt)" >> "$E/opcover-slt-ab.tsv"
done
cat "$E/opcover-slt-ab.tsv" | tee -a "$LOG"
log "=== HARNESS DONE ==="
