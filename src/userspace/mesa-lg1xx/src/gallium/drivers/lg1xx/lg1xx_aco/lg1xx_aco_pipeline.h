/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO skeleton -- top-level compile pipeline.
 *
 * Mirrors ACO's end-to-end flow (aco_interface.cpp): instruction selection ->
 * scheduling -> register allocation -> assembly.  Each stage is a separate
 * module with a stable interface so M2b/M2c/M2d can replace the stubs
 * independently without touching this glue.
 */

#ifndef LG1XX_ACO_PIPELINE_H
#define LG1XX_ACO_PIPELINE_H

#include <cstdint>
#include <vector>

#include "lg1xx_aco_ir.h"
#include "lg1xx_aco_ra.h"

/* Forward declaration: this header stays <cstdint>/<vector>-only when NIR is
 * not available (the m2a standalone test). */
struct nir_shader;

namespace lg1xx_aco {

/* Compile a semantic Program to LG1xx machine dwords.  On success returns true
 * and fills `code` (dwords) and `alloc` (SGPR/VGPR counts for the driver's
 * .LoongGPU.config).  Returns false on malformed IR or unsupported opcode. */
bool compile_program(Program &prog, std::vector<uint32_t> &code,
                     AllocResult &alloc);

#ifdef LG1XX_HAVE_NIR
/* M2b: compile a (lowered) nir_shader through the full pipeline
 * (isel -> sched -> RA -> assemble).  Returns false on unsupported NIR.
 *
 * `attr_src_formats` / `num_attr_formats` (default NULL/0) are the per-vertex-
 * element src_format values (raw pipe_format as uint32_t) that drive the VS
 * vertex-fetch format selection; NULL/0 falls back to the isel's
 * max(nir_intrinsic_component)+1 inference (synthetic NIR / FS). */
bool compile_nir(struct nir_shader *nir, std::vector<uint32_t> &code,
                 AllocResult &alloc,
                 const uint32_t *attr_src_formats = nullptr,
                 uint32_t num_attr_formats = 0);
#endif

} /* namespace lg1xx_aco */

#ifdef LG1XX_HAVE_NIR
#ifdef __cplusplus
extern "C" {
#endif
/* C bridge for lg1xx_compiler.c (the LG1XX_USE_ACO switch).  Allocates `*code`
 * with malloc (caller frees); fills the register counts for config[10].
 * `attr_src_formats` / `num_attr_formats` are passed through to the isel. */
bool lg1xx_aco_compile_nir(struct nir_shader *nir, uint32_t **code,
                           unsigned *num_dwords, unsigned *num_sgprs,
                           unsigned *num_vgprs, unsigned *scratch_size,
                           const uint32_t *attr_src_formats,
                           uint32_t num_attr_formats);
#ifdef __cplusplus
}
#endif
#endif /* LG1XX_HAVE_NIR */

#endif /* LG1XX_ACO_PIPELINE_H */
