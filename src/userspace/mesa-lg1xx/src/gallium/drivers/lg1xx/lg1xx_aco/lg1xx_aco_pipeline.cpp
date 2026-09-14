/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO skeleton -- pipeline glue:
 *
 *   select_nir       (instruction_selection/)   NIR -> semantic IR  (M2b)
 *   schedule         (lg1xx_aco_scheduler)      reorder            (stub)
 *   allocate         (lg1xx_aco_ra)             temp -> phys regs  (stub)
 *   assemble         (lg1xx_aco_assembler)      semantic -> dwords (real)
 */

#include "lg1xx_aco_pipeline.h"

#include <cstdlib>
#include <cstring>

#include "lg1xx_aco_assembler.h"
#include "lg1xx_aco_ra.h"
#include "lg1xx_aco_scheduler.h"
#include "instruction_selection/lg1xx_aco_isel.h"

#ifdef LG1XX_HAVE_NIR
#include "compiler/nir/nir.h"
#endif

namespace lg1xx_aco {

bool compile_program(Program &prog, std::vector<uint32_t> &code,
                     AllocResult &alloc)
{
   Program selected;
   if (!select_program(prog, selected))
      return false;
   if (!schedule(selected))
      return false;
   if (!allocate_registers(selected, alloc))
      return false;
   return assemble(selected, alloc, code);
}

#ifdef LG1XX_HAVE_NIR
static const char *opcode_name(Opcode op)
{
   switch (op) {
   case Opcode::s_endpgm: return "s_endpgm";
   case Opcode::s_waitcnt: return "s_waitcnt";
   case Opcode::s_load_dwordx4: return "s_load_dwordx4";
   case Opcode::s_load_dwordx8: return "s_load_dwordx8";
   case Opcode::s_mov_b32: return "s_mov_b32";
   case Opcode::s_mov_b64: return "s_mov_b64";
   case Opcode::s_wqm_b64: return "s_wqm_b64";
   case Opcode::s_and_b64: return "s_and_b64";
   case Opcode::v_mov_b32: return "v_mov_b32";
   case Opcode::v_add_u32: return "v_add_u32";
   case Opcode::v_add_f32: return "v_add_f32";
   case Opcode::v_sub_f32: return "v_sub_f32";
   case Opcode::v_mul_f32: return "v_mul_f32";
   case Opcode::v_mad_f32: return "v_mad_f32";
   case Opcode::v_fma_f32: return "v_fma_f32";
   case Opcode::exp: return "exp";
   case Opcode::buffer_load_format_xy: return "buffer_load_format_xy";
   case Opcode::buffer_load_format_xyzw: return "buffer_load_format_xyzw";
   case Opcode::image_sample: return "image_sample";
   case Opcode::interp_p1: return "interp_p1";
   case Opcode::interp_p2: return "interp_p2";
   default: return "?";
   }
}

/* T-DUMP-ASM: MUBUF/VGPR 目的宽度（供读者判重叠）。返回写入的连续 VGPR 数；
 * 0 = 非 VGPR 目的。 */
static int op_vgpr_write_width(Opcode op)
{
   switch (op) {
   case Opcode::buffer_load_format_xyzw:
   case Opcode::buffer_load_dwordx4: return 4;
   case Opcode::buffer_load_format_xy: return 2;
   case Opcode::buffer_load_format_x:
   case Opcode::buffer_load_dword: return 1;
   default: return 0;
   }
}

static void dump_operand(const Operand &o)
{
   switch (o.kind) {
   case Operand::Kind::None: fprintf(stderr, "-"); break;
   case Operand::Kind::Temp: fprintf(stderr, "%c%d", o.reg_class == RegClass::SGPR ? 's' : 'v', o.index); break;
   case Operand::Kind::Fixed: fprintf(stderr, "F%c%d", o.reg_class == RegClass::SGPR ? 's' : 'v', o.index); break;
   case Operand::Kind::ImmI32: fprintf(stderr, "i%d", (int)o.index); break;
   case Operand::Kind::ImmF32: { float f; __builtin_memcpy(&f, &o.index, 4); fprintf(stderr, "f%g", f); break; }
   case Operand::Kind::Special: fprintf(stderr, "sp%d", (int)o.index); break;
   }
}

static void dump_program(const Program &prog)
{
   unsigned bi = 0;
   for (const Block &b : prog.blocks) {
      unsigned ii = 0;
      for (const Instruction &ins : b.instructions) {
         fprintf(stderr, "  [%u.%u] %s dst=", bi, ii, opcode_name(ins.opcode));
         dump_operand(ins.dst);
         for (unsigned s = 0; s < 4; s++) {
            fprintf(stderr, " src%u=", s);
            dump_operand(ins.src[s]);
         }
         fprintf(stderr, " aux=%u,%u,%u,%u\n", ins.aux[0], ins.aux[1], ins.aux[2], ins.aux[3]);
         ii++;
      }
      bi++;
   }
}

bool compile_nir(struct nir_shader *nir, std::vector<uint32_t> &code,
                 AllocResult &alloc,
                 const uint32_t *attr_src_formats,
                 uint32_t num_attr_formats)
{
   Program selected;
   if (!select_nir(nir, selected, attr_src_formats, num_attr_formats))
      return false;
   if (getenv("LG1XX_DUMP_IR")) {
      fprintf(stderr, "[dbg-ir] stage=%s\n", nir->info.stage == MESA_SHADER_VERTEX ? "VS" : "FS");
      dump_program(selected);
   }
   if (!schedule(selected))
      return false;
   /* T-RA-UNDEF-TEMP: 无 def 的 temp 在 RA 里是 live-from-entry（读残留值）；
    * 旋钮开时在 RA 之前显式置 0（默认关 ⇒ 零行为）。 */
   { /* T-RA-UNDEF-TEMP */
      const char *uv = getenv("LG1XX_RA_UNDEF_TEMP"); /* T-RA-UNDEF-TEMP */
      if (uv && uv[0] && strcmp(uv, "0") != 0) /* T-RA-UNDEF-TEMP */
         init_undef_temps(selected); /* T-RA-UNDEF-TEMP */
   } /* T-RA-UNDEF-TEMP */
   if (!allocate_registers_liveness(selected, alloc))
      return false;
   return assemble(selected, alloc, code);
}
#endif

} /* namespace lg1xx_aco */

#ifdef LG1XX_HAVE_NIR
extern "C" bool lg1xx_aco_compile_nir(struct nir_shader *nir, uint32_t **code,
                                      unsigned *num_dwords, unsigned *num_sgprs,
                                      unsigned *num_vgprs, unsigned *scratch_size,
                                      const uint32_t *attr_src_formats,
                                      uint32_t num_attr_formats)
{
   std::vector<uint32_t> words;
   lg1xx_aco::AllocResult alloc;

   if (!lg1xx_aco::compile_nir(nir, words, alloc,
                               attr_src_formats, num_attr_formats))
      return false;

   *code = static_cast<uint32_t *>(malloc(words.size() * sizeof(uint32_t)));
   if (!*code)
      return false;
   memcpy(*code, words.data(), words.size() * sizeof(uint32_t));

   *num_dwords = static_cast<unsigned>(words.size());
   *num_sgprs = alloc.num_sgprs;
   *num_vgprs = alloc.num_vgprs;
   *scratch_size = 0;   /* spill unsupported => never scratch */
   return true;
}
#endif /* LG1XX_HAVE_NIR */
