/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO -- register allocation boundary.
 *
 * Mirrors ACO's aco_register_allocation.cpp interface: maps SSA temps to
 * physical registers in the SGPR/VGPR files.  Two allocators:
 *
 *   allocate_registers()           -- IDENTITY base (temp N -> phys N).  Kept
 *     for the hand-built IR tests (tools/isa/m2a/m2c) that encode physical
 *     register numbers directly into temp ids; NOT used by the NIR path.
 *
 *   allocate_registers_liveness()  -- LINEAR-SCAN liveness allocator (M2i P1):
 *     computes a live range [def, last-use] per temp and reuses a physical
 *     register once its temp dies.  This is the production allocator used by
 *     compile_nir(); it removes the REGISTER-class diff vs the closed-source
 *     backend (which reuses dead values).  In-place reuse (a temp whose last
 *     use is the SAME instruction as another temp's def) is honoured because
 *     the destination write lands after the source reads.
 *
 * Both share the same invariants:
 *   - SGPR and VGPR are SEPARATE namespaces (an SGPR temp N and a VGPR temp N
 *     map to sN / vN independently; they never collide).
 *   - 64-bit / multi-register destinations (v_cmp -> SGPR pair "VCC",
 *     s_and_b64 -> SGPR pair, s_load_dwordx4 -> 4 SGPRs) widen the peak count
 *     so .LoongGPU.config RSRC1 granulation is exact.
 *   - Special registers (m0 / vcc / exec / scc) are fixed by the ISA and are
 *     NEVER allocated or counted (lg1xx_compiler.h:159-160 convention).
 *   - Spill is UNSUPPORTED: exceeding the ISA register bound (>= 0x67) is a
 *     hard compile error with a clear message (B4 parity), never scratch.
 */

#ifndef LG1XX_ACO_RA_H
#define LG1XX_ACO_RA_H

#include <cstdint>
#include <vector>

#include "lg1xx_aco_ir.h"

namespace lg1xx_aco {

/* Register-allocation result, consumed by the assembler to resolve Temp
 * operands into physical "s<N>"/"v<N>" names. */
struct AllocResult {
   /* Per-class physical maps: sgpr[temp_id] / vgpr[temp_id] hold the physical
    * register number assigned to an SSA temp of that class. */
   std::vector<uint32_t> sgpr;
   std::vector<uint32_t> vgpr;
   uint32_t num_sgprs = 0;     /* peak general-SGPR count (for .LoongGPU.config) */
   uint32_t num_vgprs = 0;     /* peak VGPR count */
};

/* IDENTITY allocator (legacy, hand-built IR tests): temp N -> phys N.  Returns
 * false on register exhaustion (spill unsupported). */
bool allocate_registers(const Program &prog, AllocResult &out);

/* LINEAR-SCAN liveness allocator (production, NIR path): reuses dead temps'
 * registers.  Returns false on register exhaustion (spill unsupported). */
bool allocate_registers_liveness(const Program &prog, AllocResult &out);


/* T-RA-UNDEF-TEMP: 把「只被读、从未被写」的 temp（含宽操作数各 lane）在程序入口
 * 显式置 0，消除对上一个 shader/wave 残留值的依赖。返回插入的指令数。
 * 由 compile_nir 在 schedule 之后、RA 之前按 env 调用（默认不调用 ⇒ 零行为）。 */
unsigned init_undef_temps(Program &prog); /* T-RA-UNDEF-TEMP */

} /* namespace lg1xx_aco */

#endif /* LG1XX_ACO_RA_H */
