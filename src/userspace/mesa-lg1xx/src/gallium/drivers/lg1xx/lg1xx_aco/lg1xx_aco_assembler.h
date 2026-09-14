/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO skeleton -- assembler boundary (the encoding layer).
 *
 * This is the drop-in replacement for ACO's aco_assembler.cpp (GCN bit
 * packing): it maps a semantic Program (opcode + physical-register operands)
 * to LG1xx machine dwords by calling the lg1xx_encoder emit family.  No GCN
 * field layout lives here -- every bit decision is delegated to
 * lg1xx_encoder.c, which is byte-exact with tools/isa/lg1xx_asm.py (B1/R3-b).
 *
 *   semantic op + operands  ---->  lg1xx_enc_sopp/smem/sop1/sop2/vop1/vop3/
 *                                  vopc/exp/mubuf/ds/interp_mov/p1/p2  ---->  dwords
 *   (Special registers m0/vcc/exec/scc resolve to their GCN-verbatim field
 *    values 0x7C/0x6A/0x7E/0xFD; MIMG stays unwired -- the real LG110 texture
 *    path is MUBUF format.)
 */

#ifndef LG1XX_ACO_ASSEMBLER_H
#define LG1XX_ACO_ASSEMBLER_H

#include <cstdint>
#include <vector>

#include "lg1xx_aco_ir.h"
#include "lg1xx_aco_ra.h"

namespace lg1xx_aco {

/* Assemble every instruction of `prog` (in schedule order) into `out`, using
 * `alloc` to resolve Temp operands to physical registers.  Returns false on an
 * unsupported opcode or malformed operand; on success `out` holds the encoded
 * dwords (little-endian words, matching lg1xx_asm.py). */
bool assemble(const Program &prog, const AllocResult &alloc,
              std::vector<uint32_t> &out);

} /* namespace lg1xx_aco */

#endif /* LG1XX_ACO_ASSEMBLER_H */
