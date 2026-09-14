/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO skeleton -- IR helpers (lg1xx_aco_ir.h).
 * Structural validation only; no encoding here.
 */

#include "lg1xx_aco_ir.h"

namespace lg1xx_aco {

/* Validate that every temp reference is a Temp operand (no stray None in a
 * slot that a family requires is NOT checked here -- that belongs to the
 * assembler's per-opcode switch), and that Imm operands carry plausible
 * indices.  Kept intentionally permissive: it is a skeleton gate, not a full
 * ACO verifier (M2b replaces it with aco_validate.cpp-grade checks). */
bool validate(const Program &prog)
{
   if (prog.blocks.empty())
      return false;
   for (const Block &b : prog.blocks) {
      for (const Instruction &ins : b.instructions) {
         for (const Operand &o : ins.src) {
            if (o.kind == Operand::Kind::Temp && o.index >= (1u << 20))
               return false; /* implausibly large temp id */
            if (o.kind == Operand::Kind::Special &&
                o.index > static_cast<uint32_t>(SpecialReg::scc))
               return false; /* unknown special register */
         }
         if (ins.dst.kind == Operand::Kind::Temp && ins.dst.index >= (1u << 20))
            return false;
         if (ins.dst.kind == Operand::Kind::Special &&
             ins.dst.index > static_cast<uint32_t>(SpecialReg::scc))
            return false;
      }
   }

   /* B2 P1: 块级终结符校验（只对已设 term 的块生效；单块程序 term 默认
    * Fallthrough，完全不进这段，路径与今天一致）。 */
   for (const Block &b : prog.blocks) {
      if (b.term.kind == Block::Term::Fallthrough)
         continue;
      if (b.term.target >= prog.blocks.size())
         return false;   /* 分支目标越界 */
      if (b.term.kind == Block::Term::Branch && b.term.opcode != Opcode::s_branch)
         return false;
      if (b.term.kind == Block::Term::CBranch &&
          b.term.opcode != Opcode::s_cbranch_scc0 &&
          b.term.opcode != Opcode::s_cbranch_scc1)
         return false;
   }
   return true;
}

} /* namespace lg1xx_aco */
