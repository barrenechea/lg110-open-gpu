/*
 * u_math.h — minimal util/math shim for the lg1xxv independent build.
 *
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 * SPDX-License-Identifier: MIT
 *
 * The lg1xx gallium winsys uses exactly two symbols from <util/u_math.h>:
 *   - MAX2(a, b)                      (macro)
 *   - align(value, alignment)         (power-of-two align-up, uint32)
 * Mesa's real u_math.h pulls in c99_compat.h, bitscan.h, u_endian.h,
 * detect_cc.h, detect_arch.h, macros.h — all generated/arch glue the
 * independent lg1xxv build should not need.  This shim reproduces the same
 * semantics with plain stdint/assert.
 */
#ifndef U_MATH_H
#define U_MATH_H

#include <stdint.h>
#include <assert.h>

#define MIN2(A, B) ((A) < (B) ? (A) : (B))
#define MAX2(A, B) ((A) > (B) ? (A) : (B))

/* Align a value up to a power-of-two alignment (identical to mesa's
 * align(): ALIGN_POT(value, alignment) with a power-of-two assert). */
static inline uint32_t
align(uint32_t value, uint32_t alignment)
{
   assert((alignment & (alignment - 1)) == 0);
   return (value + alignment - 1) & ~(alignment - 1);
}

#endif /* U_MATH_H */
