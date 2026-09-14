/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO skeleton -- instruction-selection boundary.
 *
 * Mirrors ACO's instruction_selection/ layer (aco_select_nir*.cpp): the NIR ->
 * semantic-IR lowering step.  Two entry points:
 *
 *   - select_program(): the M2a validating pass-through (input is already a
 *     semantic Program).  Kept so the non-NIR standalone test (tools/isa/m2a)
 *     still compiles and links.
 *   - select_nir(): the M2b real NIR -> semantic IR selection (VS/FS only),
 *     available only when compiled with LG1XX_HAVE_NIR (meson sets it; the
 *     m2a Makefile does not).
 */

#ifndef LG1XX_ACO_ISEL_H
#define LG1XX_ACO_ISEL_H

#include "../lg1xx_aco_ir.h"

/* Forward declaration: this header stays <cstdint>/<vector>-only when NIR is
 * not available (the m2a standalone test). */
struct nir_shader;

namespace lg1xx_aco {

/* Select semantic instructions into `out`.  M2a path: validates and copies
 * (identity).  Returns false on malformed input. */
bool select_program(const Program &input, Program &out);

#ifdef LG1XX_HAVE_NIR
/* M2b: NIR -> semantic IR instruction selection.  Walks a (lowered) nir_shader
 * and maps load_const / store_output / load_interpolated_input / load_input /
 * load_vertex_id / ALU onto semantic Opcodes.  f16 must already be lowered to
 * f32 (B5); control flow (more than one block) and unmapped ops return false.
 *
 * `attr_src_formats` / `num_attr_formats` (default NULL/0) are the per-vertex-
 * element src_format values (raw pipe_format as uint32_t) driving the VS
 * vertex-fetch format selection; NULL/0 falls back to
 * max(nir_intrinsic_component)+1 (synthetic NIR / FS). */
bool select_nir(struct nir_shader *nir, Program &out,
                const uint32_t *attr_src_formats = nullptr,
                uint32_t num_attr_formats = 0);
#endif

} /* namespace lg1xx_aco */

#endif /* LG1XX_ACO_ISEL_H */
