/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO -- instruction scheduler (M2c): identity order + legality check.
 *
 * Why identity order is a legal schedule (and no waitcnt/NOP insertion):
 *
 *   1. Dependency order.  The isel (instruction_selection/) emits SSA
 *      instructions in def-before-use order inside each block, so the identity
 *      order is already a topological sort of the data-dependency DAG.  This
 *      pass VERIFIES that property and rejects a program whose order uses a
 *      temp before its first definition (defence in depth against a future isel
 *      reordering).  A temp read and written by the SAME instruction (in-place
 *      register op, e.g. v0 = cvt(v0)) is legal -- the source reads the old
 *      value before the write lands.
 *
 *   2. No pinned latency rules.  ISA参考.md §4.1 documents s_waitcnt (op 12,
 *      imm16 = waitcnt bitfield) but pins no per-instruction latency or
 *      mandatory-wait policy; the closed-source samples emit s_waitcnt only at
 *      function entry and otherwise rely on in-order issue for straight-line
 *      ALU/SMEM/MUBUF/EXP sequences.  With no hardware-confirmed waitcnt/NOP
 *      placement rules, inserting them would be guesswork.  Once the latency
 *      table is pinned on hardware, this pass becomes a GCN-semantics scheduler
 *      + s_waitcnt placement (the M2 roadmap's later step).
 *
 *   3. Single-block, straight-line.  Control flow (multi-block/branch) is
 *      still unsupported by the isel, so there are no block-order or
 *      branch-offset concerns to schedule around.
 *
 * So: identity order is legal (not latency-optimal), which is the conservative
 * choice the task calls for.  Reordering is deliberately deferred.
 */

#include "lg1xx_aco_scheduler.h"

#include <cstdio>
#include <map>
#include <utility>

namespace lg1xx_aco {

namespace {

/* Key a temp by (register file, temp id); both are small ints. */
using TempKey = std::pair<int, int>;

TempKey key_of(const Operand &o)
{
   return { static_cast<int>(o.reg_class), static_cast<int>(o.index) };
}

/* M2i P1-b: fuse `v_add_f32 A, M, c` (M = single-use `v_mul_f32 a, b`) into
 * `v_mad_f32 A, a, b, c` (A = a*b + c) and drop the mul.  SSA-clean: A stays
 * the result, c stays an (input) src2, so no coalescing/rename is needed.
 * gpucomp expresses the same contraction as `v_mac` (accumulate into c), but
 * the 4-operand v_mad is semantically identical and keeps the IR SSA; the
 * residual mac-vs-mad opcode difference is a byte-consistency note, not a
 * correctness issue.  Only the mul result must be single-use. */
static void fuse_mul_add(Block &b)
{
   bool progress = true;
   while (progress) {
      progress = false;
      for (size_t i = 0; i < b.instructions.size() && !progress; i++) {
         Instruction &add = b.instructions[i];
         if (add.opcode != Opcode::v_add_f32)
            continue;

         for (int s = 0; s < 2 && !progress; s++) {
            const Operand &mo = add.src[s];
            if (mo.kind != Operand::Kind::Temp)
               continue;

            /* Locate the defining v_mul_f32 (must precede this add). */
            size_t mul_i = SIZE_MAX;
            for (size_t k = 0; k < i; k++) {
               const Operand &d = b.instructions[k].dst;
               if (d.kind == Operand::Kind::Temp &&
                   d.reg_class == mo.reg_class && d.index == mo.index &&
                   b.instructions[k].opcode == Opcode::v_mul_f32) {
                  mul_i = k;
                  break;
               }
            }
            if (mul_i == SIZE_MAX)
               continue;

            /* The mul result must be single-use (folded away). */
            int mul_uses = 0;
            for (const Instruction &x : b.instructions)
               for (const Operand &so : x.src)
                  if (so.kind == Operand::Kind::Temp &&
                      so.reg_class == mo.reg_class && so.index == mo.index)
                     mul_uses++;
            if (mul_uses != 1)
               continue;

            /* Transform: add -> v_mad A, a, b, c ; drop the mul. */
            Operand a = b.instructions[mul_i].src[0];
            Operand bb = b.instructions[mul_i].src[1];
            Operand c = add.src[1 - s];   /* COPY before overwriting src[] */

            add.opcode = Opcode::v_mad_f32;
            add.src[0] = a;
            add.src[1] = bb;
            add.src[2] = c;
            add.src[3] = Operand::none();
            /* add.dst stays A (the add's result). */

            b.instructions.erase(b.instructions.begin() + mul_i);
            progress = true;
         }
      }
   }
}

} /* anonymous namespace */

bool schedule(Program &prog)
{
   for (Block &b : prog.blocks)
      fuse_mul_add(b);

   /* B2 P2: 跨块多定义 temp = 循环携带值（phi 边拷贝在 preheader 与 latch 各写
    * 一次）。它在块内「先用后写」用的是上一轮的值，合法。单块程序无此类 temp。 */
   std::map<TempKey, int> global_def_count;
   for (const Block &b : prog.blocks)
      for (const Instruction &ins : b.instructions)
         if (ins.dst.kind == Operand::Kind::Temp)
            global_def_count[key_of(ins.dst)]++;

   for (Block &b : prog.blocks) {
      /* First defining instruction index per temp.  Temps never defined in
       * this block are driver inputs (srsrc / vertex id / ...) and may be used
       * anywhere -- they are always legal. */
      std::map<TempKey, int> first_def;
      for (size_t i = 0; i < b.instructions.size(); i++) {
         const Operand &d = b.instructions[i].dst;
         if (d.kind == Operand::Kind::Temp) {
            TempKey k = key_of(d);
            if (first_def.find(k) == first_def.end())
               first_def[k] = static_cast<int>(i);
         }
      }

      for (size_t i = 0; i < b.instructions.size(); i++) {
         for (const Operand &o : b.instructions[i].src) {
            if (o.kind != Operand::Kind::Temp)
               continue;
            TempKey k = key_of(o);
            if (global_def_count[k] > 1)
               continue;   /* loop-carried: use-before-def is a live-in */
            auto it = first_def.find(k);
            if (it != first_def.end() && it->second > static_cast<int>(i)) {
               fprintf(stderr,
                       "lg1xx aco: schedule: temp (%c%u) used before its "
                       "definition\n",
                       (o.reg_class == RegClass::SGPR) ? 's' : 'v', o.index);
               return false;
            }
         }
      }
   }
   return true;
}

} /* namespace lg1xx_aco */
