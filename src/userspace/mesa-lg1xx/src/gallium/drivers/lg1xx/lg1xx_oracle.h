/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * lg1xx "shader oracle" diagnostic mode (LG1XX_SHADER_ORACLE=1).
 *
 * Purpose: decouple *compiler* gaps from *runtime* gaps.  When enabled, the
 * driver asks an out-of-process oracle helper for closed-compiler machine code
 * for the shader currently being compiled, instead of running our own ACO
 * pipeline, and installs those dwords through exactly the same code path as the
 * LG1XX_VS_BIN / LG1XX_FS_BIN golden injection.  The runtime chain (depth /
 * cull / blend / FBO / multitex) can then be validated with known-good shader
 * bytes while ACO still has gaps.
 *
 * Zero behaviour by default: with LG1XX_SHADER_ORACLE unset every entry point
 * returns immediately (no getenv beyond the gate, no fork, no file access, no
 * output) and the driver runs its normal ACO path.
 *
 * See docs/30-专题/调试与工具/混合栈诊断模式-RUNBOOK.md (usage / boundaries) and
 * 混合栈诊断模式-实现报告.md (design, protocol, verification).
 *
 * Standalone-testable: this header depends only on <stdint.h>/<stddef.h>/
 * <stdbool.h>; the .c has no Mesa/NIR dependency (the caller hands it an
 * already-serialized NIR blob), so tools/isa/oracle can unit-test it with a
 * two-symbol shim.
 */

#ifndef LG1XX_ORACLE_H
#define LG1XX_ORACLE_H

#include <stdint.h>
#include <stddef.h>
#include <stdbool.h>

struct lg1xx_shader;

#define LG1XX_ORACLE_SOURCE_MAX 192

/* One oracle product: closed-compiler .text dwords plus provenance. */
struct lg1xx_oracle_code {
   uint32_t *dwords;      /* malloc'd; release with lg1xx_oracle_code_release()
                           * or hand to lg1xx_shader_code_set(..., true) */
   unsigned num_dwords;
   unsigned code_size;    /* bytes = num_dwords * 4 */
   uint64_t key;          /* canonical shader key (see lg1xx_oracle_key) */
   uint32_t sha8;         /* FNV-1a-32 of the dword bytes (evidence line) */
   char source[LG1XX_ORACLE_SOURCE_MAX];  /* helper-reported provenance */
};

/* LG1XX_SHADER_ORACLE gate.  true only when the env var is set to a non-empty
 * value other than "0".  This is the ONLY function the driver calls when the
 * mode is off, so an unset env costs one getenv() and changes nothing. */
bool lg1xx_oracle_enabled(void);

/* LG1XX_SHADER_ORACLE_STRICT=1: turn any oracle failure into abort() instead of
 * an ACO fallback (used by validation runs that must prove "no ACO bytes were
 * used at all").  Returns false when unset. */
bool lg1xx_oracle_strict(void);

/* Canonical cache key: FNV-1a-64 over "LG1XX-ORACLE\0" || stage || nfmts (u32
 * LE) || fmts[nfmts] (u32 LE) || serialized-NIR blob.  Stable across processes
 * and across runs of the same shader; the store/map backends use it as
 * <stage>_<key:016x>. */
uint64_t lg1xx_oracle_key(const char *stage, const uint32_t *fmts,
                          unsigned nfmts, const void *blob, size_t blob_size);

/* FNV-1a-32 over the little-endian bytes of dw[0..ndw) — the same hash the
 * LG1XX_VS_BIN/LG1XX_FS_BIN path prints as `sha8`. */
uint32_t lg1xx_oracle_sha8(const uint32_t *dw, unsigned ndw);

/* Fetch closed-compiler bytes for one shader.  Returns true and fills *out on
 * success; on any failure prints one `[oracle] ERROR ...` line and returns false
 * (or abort()s in strict mode).  Never touches GL_RENDERER / pipe_screen state.
 * `nir_blob`/`nir_size` are optional (NULL/0 = key/evidence without NIR text).
 * Repeated calls with the same key are served from an in-process cache, so a
 * shader that is re-examined every draw costs at most one helper spawn. */
bool lg1xx_oracle_fetch(const char *stage, const uint32_t *fmts, unsigned nfmts,
                        const void *nir_blob, size_t nir_size,
                        struct lg1xx_oracle_code *out);

void lg1xx_oracle_code_release(struct lg1xx_oracle_code *code);

/* Shared install path for oracle products AND the LG1XX_VS_BIN/LG1XX_FS_BIN
 * golden injection: replaces sh->code/num_dwords/code_size, frees the previous
 * buffer only when this CSO owns it, and marks the new buffer owned.  With
 * take_ownership=false a private copy is made (the golden path's static read
 * buffer stays caller-owned). */
void lg1xx_shader_code_set(struct lg1xx_shader *sh, const uint32_t *src,
                           unsigned ndw, bool take_ownership);

/* Test hooks (tools/isa/oracle/test_oracle.c); no effect on the driver path. */
void lg1xx_oracle_cache_reset(void);
unsigned lg1xx_oracle_spawn_count(void);

#endif /* LG1XX_ORACLE_H */
