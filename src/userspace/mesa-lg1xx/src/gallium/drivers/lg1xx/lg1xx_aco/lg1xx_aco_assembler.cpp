/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO skeleton -- assembler: semantic op -> LG1xx dwords.
 *
 * This file is the ACO aco_assembler.cpp replacement.  It knows only which
 * lg1xx_enc_*() family a semantic opcode belongs to and how the operand slots
 * map to that family's arguments; all bit packing (opcode numbers, inline
 * constant fields, literal words, SGPR/VGPR flags) is done by lg1xx_encoder.c.
 */

#include "lg1xx_aco_assembler.h"

#include <cstdio>
#include <cstdlib>

#include "lg1xx_encoder.h"

namespace lg1xx_aco {

namespace {

/* Map a special scalar register to its encoder name.  Encodings are GCN
 * verbatim (开源复用清单.md §1.12): m0=0x7C, vcc=0x6A, exec=0x7E, scc=0xFD;
 * lg1xx_encoder.c::parse_reg recognises all four.  vcc/exec are 32-bit on
 * LG1xx (wave32, no hi half) -- B5 §3.1. */
static const char *special_reg_name(const Operand &o, char *buf, size_t size)
{
   switch (static_cast<SpecialReg>(o.index)) {
   case SpecialReg::m0:
      snprintf(buf, size, "m0");
      return buf;
   case SpecialReg::vcc:
      snprintf(buf, size, "vcc");
      return buf;
   case SpecialReg::exec:
      snprintf(buf, size, "exec");
      return buf;
   case SpecialReg::scc:
      snprintf(buf, size, "scc");
      return buf;
   default:
      return NULL; /* unknown special register */
   }
}

/* Resolve a Temp operand to a physical register name ("s<N>" / "v<N>"), or a
 * Special operand to its special name ("m0"/"vcc"/"exec"/"scc").  The name is
 * written into buf and returned; buf must live for the duration of the
 * lg1xx_enc_*() call (which parses it immediately, never retains it).  SGPR and
 * VGPR are separate namespaces: the physical index is read from the matching
 * per-class map. */
const char *reg_name(const Operand &o, const AllocResult &alloc, char *buf,
                     size_t size)
{
   if (o.kind == Operand::Kind::Special)
      return special_reg_name(o, buf, size);
   uint32_t p = 0;
   if (o.kind == Operand::Kind::Fixed) {
      p = o.index;   /* physical register, already allocated (pre-colored) */
   } else if (o.kind == Operand::Kind::Temp) {
      if (o.reg_class == RegClass::SGPR)
         p = (o.index < alloc.sgpr.size()) ? alloc.sgpr[o.index] : 0;
      else
         p = (o.index < alloc.vgpr.size()) ? alloc.vgpr[o.index] : 0;
   }
   snprintf(buf, size, "%c%u",
            (o.reg_class == RegClass::SGPR) ? 's' : 'v', p);
   return buf;
}

/* Convert a semantic Operand into an lg1xx_operand for the emit functions that
 * take one (SOP1/SOP2/SOPC/VOP1/VOP3/VOPC). */
bool to_encoder_operand(const Operand &o, const AllocResult &alloc, char *buf,
                        size_t size, lg1xx_operand &out)
{
   switch (o.kind) {
   case Operand::Kind::None:
      out = lg1xx_none();
      return true;
   case Operand::Kind::Temp:
   case Operand::Kind::Fixed:
      out = lg1xx_reg(reg_name(o, alloc, buf, size));
      return true;
   case Operand::Kind::Special: {
      const char *n = special_reg_name(o, buf, size);
      if (!n)
         return false;
      out = lg1xx_reg(n);
      return true;
   }
   case Operand::Kind::ImmI32:
      out = lg1xx_imm(static_cast<int32_t>(o.index));
      return true;
   case Operand::Kind::ImmF32: {
      float v;
      __builtin_memcpy(&v, &o.index, sizeof(v));
      out = lg1xx_fimm(v);
      return true;
   }
   }
   return false;
}

/* B2 P1: SOPC 条件码映射。IR 用「基础条件 0..5 + unsigned 位」，编码用
 * GCN SOPC 整表（无符号 = 有符号 + 6）：
 *   0 eq / 1 lg(ne) / 2 gt / 3 ge / 4 lt / 5 le
 *   +6 → EQ_U32/LG_U32/GT_U32/GE_U32/LT_U32/LE_U32 (0x06..0x0B)
 * 全部 12 条在 opcode_gate 白名单里均为 T2（编码实证）。 */
bool sopc_of(uint32_t cond, uint32_t is_unsigned, lg1xx_sopc_op &op)
{
   if (cond > 5u || is_unsigned > 1u)
      return false;
   op = static_cast<lg1xx_sopc_op>(cond + (is_unsigned ? 6u : 0u));
   return true;
}

/* Emit one instruction into words[]; returns word count, or -1 on error. */
int emit_instruction(const Instruction &ins, const AllocResult &alloc,
                     uint32_t *words)
{
   char n0[16], n1[16], n2[16], n3[16];
   lg1xx_operand o0, o1, o2;

   switch (ins.opcode) {
   /* ---------------- SOPP ---------------- */
   case Opcode::s_endpgm:
      return lg1xx_enc_sopp(words, LG1XX_SOPP_ENDPGM,
                            static_cast<uint16_t>(ins.aux[0]));
   case Opcode::s_branch:
      return lg1xx_enc_sopp(words, LG1XX_SOPP_BRANCH,
                            static_cast<uint16_t>(ins.aux[0]));
   case Opcode::s_waitcnt:
      return lg1xx_enc_sopp(words, LG1XX_SOPP_WAITCNT,
                            static_cast<uint16_t>(ins.aux[0]));
   case Opcode::s_barrier:
      /* 18.3.6 amd/common/ac_llvm_build.c:353 ac_build_s_barrier ->
       * llvm.amdgcn.s.barrier (vendor llvm.loonggpu.s.barrier); imm16 = 0. */
      return lg1xx_enc_sopp(words, LG1XX_SOPP_BARRIER, 0);

   /* ---------------- SMEM ---------------- */
   case Opcode::s_load_dword:
      return lg1xx_enc_smem(words, LG1XX_SMEM_LOAD_DWORD,
                            reg_name(ins.dst, alloc, n0, sizeof(n0)),
                            reg_name(ins.src[0], alloc, n1, sizeof(n1)),
                            ins.aux[0]);
   case Opcode::s_load_dwordx4:
      return lg1xx_enc_smem(words, LG1XX_SMEM_LOAD_DWORDX4,
                            reg_name(ins.dst, alloc, n0, sizeof(n0)),
                            reg_name(ins.src[0], alloc, n1, sizeof(n1)),
                            ins.aux[0]);
   case Opcode::s_load_dwordx8:
      /* FS image SRD 内容装载 (闭源 fs_text.bin 定谳 A):
       * s_load_dwordx8 s[8:15], s[6:7], 0 -> 0xc9080603 0x00000000. */
      return lg1xx_enc_smem(words, LG1XX_SMEM_LOAD_DWORDX8,
                            reg_name(ins.dst, alloc, n0, sizeof(n0)),
                            reg_name(ins.src[0], alloc, n1, sizeof(n1)),
                            ins.aux[0]);

   /* ---------------- SOP1 ---------------- */
   case Opcode::s_mov_b32:
      if (!to_encoder_operand(ins.src[0], alloc, n0, sizeof(n0), o0))
         return -1;
      return lg1xx_enc_sop1(words, LG1XX_SOP1_MOV_B32, o0,
                            reg_name(ins.dst, alloc, n1, sizeof(n1)));
   case Opcode::s_mov_b64:
      /* WQM prologue: s_mov_b64 s[4:5], exec -> 0xd4017e04 (闭源 fs_text.bin
       * dw[0]).  dst is the low SGPR of the 64-bit pair (s4 => s[4:5]); the
       * pair width is implied by the B64 opcode, not the operand name. */
      if (!to_encoder_operand(ins.src[0], alloc, n0, sizeof(n0), o0))
         return -1;
      return lg1xx_enc_sop1(words, LG1XX_SOP1_MOV_B64, o0,
                            reg_name(ins.dst, alloc, n1, sizeof(n1)));
   case Opcode::s_wqm_b64:
      /* WQM prologue: s_wqm_b64 exec, exec -> 0xd4077e7e (闭源 fs_text.bin
       * dw[1]).  Enters whole-quad mode (all 4 lanes of each quad active). */
      if (!to_encoder_operand(ins.src[0], alloc, n0, sizeof(n0), o0))
         return -1;
      return lg1xx_enc_sop1(words, LG1XX_SOP1_WQM_B64, o0,
                            reg_name(ins.dst, alloc, n1, sizeof(n1)));

   /* ---------------- SOP2 ---------------- */
   case Opcode::s_add_i32:
   case Opcode::s_and_b32:
   case Opcode::s_or_b32:
   case Opcode::s_xor_b32:
   case Opcode::s_and_b64:
   case Opcode::s_andn2_b64:
   case Opcode::s_mul_i32:
   case Opcode::s_lshl_b32: {
      lg1xx_sop2_op op;
      switch (ins.opcode) {
      case Opcode::s_add_i32: op = LG1XX_SOP2_ADD_I32; break;
      case Opcode::s_and_b32: op = LG1XX_SOP2_AND_B32; break;
      case Opcode::s_or_b32:  op = LG1XX_SOP2_OR_B32; break;
      case Opcode::s_xor_b32: op = LG1XX_SOP2_XOR_B32; break;
      case Opcode::s_and_b64: op = LG1XX_SOP2_AND_B64; break;
      /* G7: exec = exec & ~vcc (0x153, T2) —— terminate_if 的 lane kill。 */
      case Opcode::s_andn2_b64: op = LG1XX_SOP2_ANDN2_B64; break;
      case Opcode::s_mul_i32: op = LG1XX_SOP2_MUL_I32; break;
      default:                op = LG1XX_SOP2_LSHL_B32; break;
      }
      if (!to_encoder_operand(ins.src[0], alloc, n0, sizeof(n0), o0) ||
          !to_encoder_operand(ins.src[1], alloc, n1, sizeof(n1), o1))
         return -1;
      return lg1xx_enc_sop2(words, op, o0, o1,
                            reg_name(ins.dst, alloc, n2, sizeof(n2)));
   }

   /* ---------------- SOPC ----------------
    * s_cmp: aux[0]=基础条件 0..5, aux[1]=unsigned, src[0..1]=S/imm。
    * SCC = 比较结果；随后由块级 s_cbranch_scc0/1 消费。 */
   case Opcode::s_cmp: {
      lg1xx_sopc_op op;
      if (!sopc_of(ins.aux[0], ins.aux[1], op))
         return -1;
      if (!to_encoder_operand(ins.src[0], alloc, n0, sizeof(n0), o0) ||
          !to_encoder_operand(ins.src[1], alloc, n1, sizeof(n1), o1))
         return -1;
      return lg1xx_enc_sopc(words, op, o0, o1);
   }

   /* ---------------- VOP1 ---------------- */
   case Opcode::v_mov_b32:
      if (!to_encoder_operand(ins.src[0], alloc, n0, sizeof(n0), o0))
         return -1;
      return lg1xx_enc_vop1(words, LG1XX_VOP1_MOV_B32, o0,
                            reg_name(ins.dst, alloc, n1, sizeof(n1)));

   /* ---------------- VOP3 (e64) ---------------- */
   case Opcode::v_add_f32:
   case Opcode::v_sub_f32:
   case Opcode::v_mul_f32:
   case Opcode::v_sin_f32:
   case Opcode::v_cos_f32:
   case Opcode::v_sqrt_f32:
   case Opcode::v_rcp_f32:
   case Opcode::v_fract_f32:
   case Opcode::v_trunc_f32:
   case Opcode::v_ceil_f32:
   case Opcode::v_floor_f32:
   case Opcode::v_exp_f32:
   case Opcode::v_log_f32:
   case Opcode::v_rsq_f32:
   case Opcode::v_cvt_f32_ubyte0:
   case Opcode::v_mul_i32_i24:
   case Opcode::v_mul_u32_u24:
   case Opcode::v_mul_hi_i32:
   case Opcode::v_fma_f32:
   case Opcode::v_mac_f32:
   case Opcode::v_mad_f32:
   case Opcode::v_min_f32:
   case Opcode::v_max_f32:
   case Opcode::v_med3_f32:
   case Opcode::v_max_f32_clamp:
   case Opcode::v_add_u32:
   case Opcode::v_and_b32:
   case Opcode::v_or_b32:
   case Opcode::v_xor_b32:
   case Opcode::v_lshlrev_b32:
   case Opcode::v_lshrrev_b32:
   case Opcode::v_ashrrev_i32:
   case Opcode::v_cvt_f32_i32:
   case Opcode::v_cvt_f32_u32:
   case Opcode::v_cvt_u32_f32:
   case Opcode::v_cvt_i32_f32:
   case Opcode::v_cndmask_b32: {
      lg1xx_vop3_op op;
      switch (ins.opcode) {
      case Opcode::v_add_f32:         op = LG1XX_VOP3_ADD_F32; break;
      case Opcode::v_sub_f32:         op = LG1XX_VOP3_SUB_F32; break;
      case Opcode::v_mul_f32:         op = LG1XX_VOP3_MUL_F32; break;
      case Opcode::v_sin_f32:         op = LG1XX_VOP3_SIN_F32; break;
      case Opcode::v_cos_f32:         op = LG1XX_VOP3_COS_F32; break;
      case Opcode::v_sqrt_f32:        op = LG1XX_VOP3_SQRT_F32; break;
      case Opcode::v_rcp_f32:         op = LG1XX_VOP3_RCP_F32; break;
      case Opcode::v_fract_f32:       op = LG1XX_VOP3_FRACT_F32; break;
      case Opcode::v_trunc_f32:       op = LG1XX_VOP3_TRUNC_F32; break;
      case Opcode::v_ceil_f32:        op = LG1XX_VOP3_CEIL_F32; break;
      case Opcode::v_floor_f32:       op = LG1XX_VOP3_FLOOR_F32; break;
      case Opcode::v_exp_f32:         op = LG1XX_VOP3_EXP_F32; break;
      case Opcode::v_log_f32:         op = LG1XX_VOP3_LOG_F32; break;
      case Opcode::v_rsq_f32:         op = LG1XX_VOP3_RSQ_F32; break;
      case Opcode::v_cvt_f32_ubyte0:  op = LG1XX_VOP3_CVT_F32_UBYTE0; break;
      case Opcode::v_mul_i32_i24:     op = LG1XX_VOP3_MUL_I32_I24; break;
      case Opcode::v_mul_u32_u24:     op = LG1XX_VOP3_MUL_U32_U24; break;
      case Opcode::v_mul_hi_i32:      op = LG1XX_VOP3_MUL_HI_I32; break;
      case Opcode::v_fma_f32:         op = LG1XX_VOP3_FMA_F32; break;
      case Opcode::v_mac_f32:         op = LG1XX_VOP3_MAC_F32; break;
      case Opcode::v_mad_f32:         op = LG1XX_VOP3_MAD_F32; break;
      case Opcode::v_min_f32:         op = LG1XX_VOP3_MIN_F32; break;
      case Opcode::v_max_f32:         op = LG1XX_VOP3_MAX_F32; break;
      case Opcode::v_med3_f32:        op = LG1XX_VOP3_MED3_F32; break;
      case Opcode::v_max_f32_clamp:   op = LG1XX_VOP3_MAX_F32_CLAMP; break;
      case Opcode::v_add_u32:         op = LG1XX_VOP3_ADD_U32; break;
      case Opcode::v_and_b32:         op = LG1XX_VOP3_AND_B32; break;
      case Opcode::v_or_b32:          op = LG1XX_VOP3_OR_B32; break;
      case Opcode::v_xor_b32:         op = LG1XX_VOP3_XOR_B32; break;
      case Opcode::v_lshlrev_b32:     op = LG1XX_VOP3_LSHLREV_B32; break;
      case Opcode::v_lshrrev_b32:     op = LG1XX_VOP3_LSHRREV_B32; break;
      case Opcode::v_ashrrev_i32:     op = LG1XX_VOP3_ASHRREV_I32; break;
      case Opcode::v_cvt_f32_i32:     op = LG1XX_VOP3_CVT_F32_I32; break;
      case Opcode::v_cvt_f32_u32:     op = LG1XX_VOP3_CVT_F32_U32; break;
      case Opcode::v_cvt_u32_f32:     op = LG1XX_VOP3_CVT_U32_F32; break;
      case Opcode::v_cvt_i32_f32:     op = LG1XX_VOP3_CVT_I32_F32; break;
      case Opcode::v_cndmask_b32:     op = LG1XX_VOP3_CNDMASK_B32; break;
      default:                        op = LG1XX_VOP3_MUL_HI_I32; break;
      }
      if (!to_encoder_operand(ins.src[0], alloc, n0, sizeof(n0), o0) ||
          !to_encoder_operand(ins.src[1], alloc, n1, sizeof(n1), o1) ||
          !to_encoder_operand(ins.src[2], alloc, n2, sizeof(n2), o2))
         return -1;
      return lg1xx_enc_vop3(words, op, o0, o1, o2,
                            reg_name(ins.dst, alloc, n3, sizeof(n3)));
   }

   /* ---------------- VOPC ---------------- */
   case Opcode::v_cmp: {
      /* aux[2] = comparison domain (0=f32 / 1=i32 / 2=u32); the group byte is
       * 0x04 for f32 and 0x0C for i32/u32 (M2i §3.2/§6.1).  is_unsigned (aux[1])
       * still selects +8 CC for u32. */
      lg1xx_vopc_domain dom = (ins.aux[2] == 0) ? LG1XX_VOPC_DOMAIN_F32
                                                : LG1XX_VOPC_DOMAIN_I32;
      if (!to_encoder_operand(ins.src[0], alloc, n0, sizeof(n0), o0) ||
          !to_encoder_operand(ins.src[1], alloc, n1, sizeof(n1), o1))
         return -1;
      return lg1xx_enc_vopc(words, dom, static_cast<lg1xx_vopc_cond>(ins.aux[0]),
                            static_cast<int>(ins.aux[1]), o0, o1,
                            reg_name(ins.dst, alloc, n2, sizeof(n2)));
   }

   /* ---------------- EXP ----------------
    * aux[0]=tgt, aux[1]=en, aux[2]=done, aux[3]=vm.  done/vm are the EXP EOP
    * markers (bit11/bit12); the isel sets them by target so the compiled
    * shader's final export terminates the wave (P0b §5.2 gap, closed here). */
   case Opcode::exp:
      return lg1xx_enc_exp(
         words, static_cast<uint8_t>(ins.aux[0]), static_cast<uint8_t>(ins.aux[1]),
         static_cast<uint8_t>(ins.aux[2]), static_cast<uint8_t>(ins.aux[3]),
         reg_name(ins.src[0], alloc, n0, sizeof(n0)),
         reg_name(ins.src[1], alloc, n1, sizeof(n1)),
         reg_name(ins.src[2], alloc, n2, sizeof(n2)),
         reg_name(ins.src[3], alloc, n3, sizeof(n3)));

   /* ---------------- MUBUF ---------------- */
   case Opcode::buffer_load_dword:
   case Opcode::buffer_load_dwordx4:
   case Opcode::buffer_load_format_x:
   case Opcode::buffer_load_format_xy:
   case Opcode::buffer_load_format_xyzw:
   case Opcode::buffer_store_format_x:
   case Opcode::buffer_store_format_xy:
   case Opcode::buffer_store_format_xyzw:
   case Opcode::buffer_store_dword:
   case Opcode::buffer_store_dwordx2:
   case Opcode::buffer_store_dwordx4: {
      lg1xx_mubuf_op op;
      switch (ins.opcode) {
      case Opcode::buffer_load_dword:       op = LG1XX_MUBUF_LOAD_DWORD; break;
      case Opcode::buffer_load_dwordx4:     op = LG1XX_MUBUF_LOAD_DWORDX4; break;
      case Opcode::buffer_load_format_x:    op = LG1XX_MUBUF_LOAD_FORMAT_X; break;
      case Opcode::buffer_load_format_xy:   op = LG1XX_MUBUF_LOAD_FORMAT_XY; break;
      case Opcode::buffer_load_format_xyzw: op = LG1XX_MUBUF_LOAD_FORMAT_XYZW; break;
      case Opcode::buffer_store_format_x:   op = LG1XX_MUBUF_STORE_FORMAT_X; break;
      case Opcode::buffer_store_format_xy:  op = LG1XX_MUBUF_STORE_FORMAT_XY; break;
      case Opcode::buffer_store_format_xyzw: op = LG1XX_MUBUF_STORE_FORMAT_XYZW; break;
      case Opcode::buffer_store_dword:      op = LG1XX_MUBUF_STORE_DWORD; break;
      case Opcode::buffer_store_dwordx2:    op = LG1XX_MUBUF_STORE_DWORDX2; break;
      default:                              op = LG1XX_MUBUF_STORE_DWORDX4; break;
      }
      if (!to_encoder_operand(ins.src[2], alloc, n2, sizeof(n2), o2))
         return -1;
      return lg1xx_enc_mubuf(
         words, op,
         reg_name(ins.src[0], alloc, n0, sizeof(n0)),
         reg_name(ins.src[1], alloc, n1, sizeof(n1)),
         static_cast<uint8_t>(ins.aux[0]), o2);
   }

   /* ---------------- DS ---------------- */
   case Opcode::ds_read_b32:
   case Opcode::ds_read_b64:
   case Opcode::ds_read_u8:
   case Opcode::ds_read_i16: {
      lg1xx_ds_op op;
      switch (ins.opcode) {
      case Opcode::ds_read_b32: op = LG1XX_DS_READ_B32; break;
      case Opcode::ds_read_b64: op = LG1XX_DS_READ_B64; break;
      case Opcode::ds_read_u8:  op = LG1XX_DS_READ_U8; break;
      default:                  op = LG1XX_DS_READ_I16; break;
      }
      return lg1xx_enc_ds(words, op,
                          reg_name(ins.src[0], alloc, n0, sizeof(n0)),
                          reg_name(ins.dst, alloc, n1, sizeof(n1)), nullptr);
   }
   case Opcode::ds_write_b32:
      return lg1xx_enc_ds(words, LG1XX_DS_WRITE_B32,
                          reg_name(ins.src[0], alloc, n0, sizeof(n0)), nullptr,
                          reg_name(ins.src[1], alloc, n1, sizeof(n1)));
   case Opcode::ds_add_rtn_u32:
   case Opcode::ds_min_rtn_u32:
   case Opcode::ds_max_rtn_i32:
   case Opcode::ds_xor_rtn_b32: {
      lg1xx_ds_op op;
      switch (ins.opcode) {
      case Opcode::ds_add_rtn_u32: op = LG1XX_DS_ADD_RTN_U32; break;
      case Opcode::ds_min_rtn_u32: op = LG1XX_DS_MIN_RTN_U32; break;
      case Opcode::ds_max_rtn_i32: op = LG1XX_DS_MAX_RTN_I32; break;
      default:                     op = LG1XX_DS_XOR_RTN_B32; break;
      }
      return lg1xx_enc_ds(words, op,
                          reg_name(ins.src[0], alloc, n0, sizeof(n0)),
                          reg_name(ins.dst, alloc, n1, sizeof(n1)),
                          reg_name(ins.src[1], alloc, n2, sizeof(n2)));
   }

   /* ---------------- VINTRP ----------------
    * IR: interp_mov/p1/p2 { dst=V, aux[0]=attr, aux[1]=chan, aux[2]=slot }.
    * slot: 0=p10 / 1=p20 / 2=p0 (R3-c).  interp_mov (prefix 0xDE) is gpucomp
    * byte-confirmed; p1 (0xDC) / p2 (0xDD) are 真机定谳 (闭源 fs_text.bin
    * 0xdc000002/0xdd000102 重心插值, 闭源纹理draw捕获对拍子代理报告 §5.1). */
   case Opcode::interp_mov:
      return lg1xx_enc_interp_mov(
         words, static_cast<uint8_t>(ins.aux[0]), static_cast<uint8_t>(ins.aux[1]),
         reg_name(ins.dst, alloc, n0, sizeof(n0)),
         static_cast<uint8_t>(ins.aux[2]));
   case Opcode::interp_p1:
      return lg1xx_enc_interp_p1(
         words, static_cast<uint8_t>(ins.aux[0]), static_cast<uint8_t>(ins.aux[1]),
         reg_name(ins.dst, alloc, n0, sizeof(n0)),
         static_cast<uint8_t>(ins.aux[2]));
   case Opcode::interp_p2:
      return lg1xx_enc_interp_p2(
         words, static_cast<uint8_t>(ins.aux[0]), static_cast<uint8_t>(ins.aux[1]),
         reg_name(ins.dst, alloc, n0, sizeof(n0)),
         static_cast<uint8_t>(ins.aux[2]));

   /* ---------------- MIMG (texture/image sample, P0) ----------------
    * IR: image_sample { dst=V(coord/result base), src[0]=vdata(V),
    *   aux[0]=srsrc SGPR 基址, aux[1]=ssamp SGPR 基址, aux[2]=dmask }.
    * 闭源 fs_text.bin 定谳 A: srsrc/ssamp 指向的是已装入 SGPR 的 SRD *内容*
    * (image 8dw -> s[8:15], sampler 4dw -> s[0:3]), 不是 SRD VA 指针。
    * MIMG word1 = 0x00080002 (vdata=v2, srsrc=s8, ssamp=s0)。 */
   case Opcode::image_sample: {
      char srsrc[16], ssamp[16], vdata[16];
      snprintf(srsrc, sizeof(srsrc), "s%u", (unsigned)ins.aux[0]);
      snprintf(ssamp, sizeof(ssamp), "s%u", (unsigned)ins.aux[1]);
      snprintf(vdata, sizeof(vdata), "v%u", (unsigned)ins.aux[3]);
      return lg1xx_enc_mimg(
         words, LG1XX_MIMG_IMAGE_SAMPLE, static_cast<uint8_t>(ins.aux[2]),
         0 /* unorm */, 0 /* r128 */, 0 /* d16 */,
         reg_name(ins.dst, alloc, n0, sizeof(n0)), vdata, srsrc, ssamp);
   }

   default:
      return -1;
   }
}

/* ============================ B2 CF · CFG 诊断（P1.5） ============================
 * LG1XX_DUMP_CFG=1 时在 stderr 打印机器可读的 CFG dump：
 *   [dbg-cfg] header nblocks=<N> nwords=<W> nsgpr=<S> nvgpr=<V>
 *   [dbg-cfg] block b=<id> off=<字偏移> words=<指令字数> term=<kind> target=<块id> imm16=<signed>
 *   [dbg-cfg] insn b=<id> i=<idx> off=<字偏移> op=<名> dw=<长度> dst=<操作数> src0..3=<操作数>
 * 操作数编码：
 *   T<cls><temp>@<phys>   Temp（cls = s|v；phys = RA 分配后的物理寄存器）
 *   F<cls><idx>@<phys>    Fixed（硬件 ABI 输入，RA 不重分配）
 *   I<hex8>               ImmI32/ImmF32（位模式）
 *   SPEC:<name>           特殊标量寄存器（m0/vcc/exec/scc）
 *   -                     未使用槽
 *
 * 用途（零字节影响，仅打印）：
 *   1) 「语义可证」：给出 CFG + 逐块指令序列（报告判据直接引用本 dump）；
 *   2) R2 离线审计：tools/isa/cf_gate/cf_ra_audit.py 用 temp 空间的 CFG 活性
 *      检查 RA 是否把「同时活跃的两个 temp」分配到同一个物理寄存器。
 *
 * 红线：本函数不修改 prog / alloc / out，不改变任何发射字节。
 * ============================================================================== */

unsigned dump_dst_width(Opcode op)
{
   switch (op) {
   case Opcode::v_cmp:                  return 2;
   case Opcode::s_and_b64:              return 2;
   case Opcode::s_mov_b64:              return 2;
   case Opcode::s_wqm_b64:              return 2;
   case Opcode::s_load_dwordx4:         return 4;
   case Opcode::s_load_dwordx8:         return 8;
   case Opcode::buffer_load_dwordx4:    return 4;
   case Opcode::buffer_load_format_xy:  return 2;
   case Opcode::buffer_load_format_xyzw:return 4;
   default:                             return 1;
   }
}

unsigned dump_src_width(Opcode op, unsigned slot)
{
   if (slot == 0 && (op == Opcode::s_load_dword || op == Opcode::s_load_dwordx4 ||
                     op == Opcode::s_load_dwordx8))
      return 2;
   if (op == Opcode::s_mov_b64 || op == Opcode::s_wqm_b64 ||
       op == Opcode::s_and_b64)
      return 2;
   return 1;
}

const char *dump_op_name(Opcode op)
{
   switch (op) {
   case Opcode::s_endpgm:        return "s_endpgm";
   case Opcode::s_branch:        return "s_branch";
   case Opcode::s_waitcnt:       return "s_waitcnt";
   case Opcode::s_barrier:       return "s_barrier";
   case Opcode::s_load_dword:    return "s_load_dword";
   case Opcode::s_load_dwordx4:  return "s_load_dwordx4";
   case Opcode::s_load_dwordx8:  return "s_load_dwordx8";
   case Opcode::s_mov_b32:       return "s_mov_b32";
   case Opcode::s_mov_b64:       return "s_mov_b64";
   case Opcode::s_wqm_b64:       return "s_wqm_b64";
   case Opcode::s_add_i32:       return "s_add_i32";
   case Opcode::s_and_b32:       return "s_and_b32";
   case Opcode::s_or_b32:        return "s_or_b32";
   case Opcode::s_xor_b32:       return "s_xor_b32";
   case Opcode::s_and_b64:       return "s_and_b64";
   case Opcode::s_mul_i32:       return "s_mul_i32";
   case Opcode::s_lshl_b32:      return "s_lshl_b32";
   case Opcode::s_cmp:           return "s_cmp";
   case Opcode::s_cbranch_scc0:  return "s_cbranch_scc0";
   case Opcode::s_cbranch_scc1:  return "s_cbranch_scc1";
   case Opcode::v_mov_b32:       return "v_mov_b32";
   case Opcode::v_add_f32:       return "v_add_f32";
   case Opcode::v_sub_f32:       return "v_sub_f32";
   case Opcode::v_mul_f32:       return "v_mul_f32";
   case Opcode::v_mad_f32:       return "v_mad_f32";
   case Opcode::v_mac_f32:       return "v_mac_f32";
   case Opcode::v_fma_f32:       return "v_fma_f32";
   case Opcode::v_add_u32:       return "v_add_u32";
   case Opcode::v_cndmask_b32:   return "v_cndmask_b32";
   case Opcode::v_cmp:           return "v_cmp";
   case Opcode::exp:             return "exp";
   case Opcode::buffer_load_format_x:    return "buffer_load_format_x";
   case Opcode::buffer_load_format_xy:   return "buffer_load_format_xy";
   case Opcode::buffer_load_format_xyzw: return "buffer_load_format_xyzw";
   case Opcode::interp_mov:      return "interp_mov";
   case Opcode::interp_p1:       return "interp_p1";
   case Opcode::interp_p2:       return "interp_p2";
   case Opcode::image_sample:    return "image_sample";
   default:                      return "op?";
   }
}

const char *dump_reg(const Operand &o, const AllocResult &alloc, char *buf,
                     size_t size)
{
   char rn[24];
   switch (o.kind) {
   case Operand::Kind::None:
      snprintf(buf, size, "-");
      return buf;
   case Operand::Kind::Temp:
      reg_name(o, alloc, rn, sizeof(rn));
      snprintf(buf, size, "T%c%u@%s", o.reg_class == RegClass::SGPR ? 's' : 'v',
               o.index, rn);
      return buf;
   case Operand::Kind::Fixed:
      reg_name(o, alloc, rn, sizeof(rn));
      snprintf(buf, size, "F%c%u@%s", o.reg_class == RegClass::SGPR ? 's' : 'v',
               o.index, rn);
      return buf;
   case Operand::Kind::ImmI32:
   case Operand::Kind::ImmF32:
      snprintf(buf, size, "I%08x", o.index);
      return buf;
   case Operand::Kind::Special:
      reg_name(o, alloc, rn, sizeof(rn));
      snprintf(buf, size, "SPEC:%s", rn);
      return buf;
   default:
      snprintf(buf, size, "?");
      return buf;
   }
}

void dump_cfg(const Program &prog, const AllocResult &alloc,
              const std::vector<uint32_t> &block_off)
{
   fprintf(stderr, "[dbg-cfg] header nblocks=%u nsgpr=%u nvgpr=%u\n",
           (unsigned)prog.blocks.size(), alloc.num_sgprs, alloc.num_vgprs);
   for (size_t bi = 0; bi < prog.blocks.size(); bi++) {
      const Block &b = prog.blocks[bi];
      const char *kind = "fall";
      const char *top = "-";
      int32_t imm16 = 0;
      int32_t target = -1;
      if (b.term.kind == Block::Term::Branch) {
         kind = "branch";
         top = "s_branch";
      } else if (b.term.kind == Block::Term::CBranch) {
         kind = (b.term.opcode == Opcode::s_cbranch_scc1) ? "cbranch_scc1"
                                                         : "cbranch_scc0";
         top = (b.term.opcode == Opcode::s_cbranch_scc1) ? "s_cbranch_scc1"
                                                         : "s_cbranch_scc0";
      }
      if (b.term.kind != Block::Term::Fallthrough &&
          b.term.target < prog.blocks.size()) {
         target = (int32_t)b.term.target;
         /* 回填后的实际 imm16（与 Pass 2 同一公式） */
         uint32_t pc = block_off[bi];
         for (const Instruction &ins : b.instructions) {
            uint32_t w[16];
            int n = emit_instruction(ins, alloc, w);
            pc += (n > 0) ? (uint32_t)n : 0;
         }
         imm16 = (int32_t)block_off[b.term.target] - (int32_t)(pc + 1);
      }
      fprintf(stderr,
              "[dbg-cfg] block b=%u off=%u words=%u term=%s top=%s target=%d imm16=%d\n",
              (unsigned)bi, block_off[bi], (unsigned)b.instructions.size(),
              kind, top, target, imm16);
      for (size_t ii = 0; ii < b.instructions.size(); ii++) {
         const Instruction &ins = b.instructions[ii];
         char o0[48], o1[48], o2[48], o3[48], od[48];
         dump_reg(ins.src[0], alloc, o0, sizeof(o0));
         dump_reg(ins.src[1], alloc, o1, sizeof(o1));
         dump_reg(ins.src[2], alloc, o2, sizeof(o2));
         dump_reg(ins.src[3], alloc, o3, sizeof(o3));
         dump_reg(ins.dst, alloc, od, sizeof(od));
         fprintf(stderr,
                 "[dbg-cfg] insn b=%u i=%u op=%s dwdst=%u dws0=%u dws1=%u "
                 "dst=%s src0=%s src1=%s src2=%s src3=%s aux=%u,%u,%u,%u\n",
                 (unsigned)bi, (unsigned)ii, dump_op_name(ins.opcode),
                 dump_dst_width(ins.opcode), dump_src_width(ins.opcode, 0),
                 dump_src_width(ins.opcode, 1), od, o0, o1, o2, o3,
                 ins.aux[0], ins.aux[1], ins.aux[2], ins.aux[3]);
      }
   }
}

/* CFG 结构校验（P1.5）：RPO/fall-through 一致性 + 可达性 + 终结符合法性。
 * 只在 assemble() 末尾、dump 打开时调用；返回 false 时打印违规（不影响发射）。 */
bool cfg_verify(const Program &prog)
{
   bool ok = true;
   std::vector<bool> reach(prog.blocks.size(), false);
   if (!prog.blocks.empty())
      reach[0] = true;
   for (size_t bi = 0; bi < prog.blocks.size(); bi++) {
      const Block &b = prog.blocks[bi];
      if (b.term.kind == Block::Term::Fallthrough) {
         if (bi + 1 < prog.blocks.size())
            reach[bi + 1] = true;
         else if (!b.instructions.empty() &&
                  b.instructions.back().opcode != Opcode::s_endpgm) {
            fprintf(stderr, "[dbg-cfg][verify] block %u 是最后一块但既不 fall-through "
                            "也不以 s_endpgm 结束\n", (unsigned)bi);
            ok = false;
         }
      } else {
         if (b.term.target >= prog.blocks.size()) {
            fprintf(stderr, "[dbg-cfg][verify] block %u term 目标越界 %u\n",
                    (unsigned)bi, b.term.target);
            ok = false;
         } else {
            reach[b.term.target] = true;
         }
         if (b.term.kind == Block::Term::CBranch) {
            if (bi + 1 >= prog.blocks.size()) {
               fprintf(stderr, "[dbg-cfg][verify] block %u 是 CBranch 但无 fall-through 后继\n",
                       (unsigned)bi);
               ok = false;
            } else {
               reach[bi + 1] = true;
            }
         }
      }
   }
   for (size_t bi = 0; bi < prog.blocks.size(); bi++) {
      if (!reach[bi]) {
         fprintf(stderr, "[dbg-cfg][verify] block %u 不可达\n", (unsigned)bi);
         ok = false;
      }
   }
   return ok;
}

} /* anonymous namespace */

bool assemble(const Program &prog, const AllocResult &alloc,
              std::vector<uint32_t> &out)
{
   uint32_t words[16];

   /* ---- Pass 1: 测长（B2 P1）。分支恒 1 word；块起始偏移以「程序首字」为 0。
    * 必须走真实编码器测长：SOP2/SOPC/VOP3 可发 32 位字面量（长度可变），
    * 手算长度会在含字面量的块上算错回填偏移。 */
   std::vector<uint32_t> block_off(prog.blocks.size(), 0);
   uint32_t pc = 0;
   for (size_t i = 0; i < prog.blocks.size(); i++) {
      block_off[i] = pc;
      for (const Instruction &ins : prog.blocks[i].instructions) {
         int n = emit_instruction(ins, alloc, words);
         if (n < 0)
            return false;
         pc += static_cast<uint32_t>(n);
      }
      if (prog.blocks[i].term.kind != Block::Term::Fallthrough)
         pc += 1;   /* 块级终结符恒 1 word */
   }

   /* ---- Pass 2: 发射 + 回填。注意**不 clear(out)**：保留既有 append 语义
    * （pipeline.cpp 的调用方传入自己的 vector），单块程序因此与改动前逐字节
    * 相同 —— 无 term 的块不产生任何额外字。 */
   pc = 0;
   for (size_t i = 0; i < prog.blocks.size(); i++) {
      for (const Instruction &ins : prog.blocks[i].instructions) {
         int n = emit_instruction(ins, alloc, words);
         if (n < 0)
            return false;
         for (int k = 0; k < n; k++)
            out.push_back(words[k]);
         pc += static_cast<uint32_t>(n);
      }

      const Block::Terminator &t = prog.blocks[i].term;
      if (t.kind == Block::Term::Fallthrough)
         continue;
      if (t.target >= prog.blocks.size())
         return false;

      /* LG1xx SOPP imm16 = 目标字地址 − (本分支字地址 + 1)，已由 3 个实证样本
       * 自洽（s_branch 自环 0xFFFF / s_cbranch_scc1 回跳 0xFFFD /
       * s_cbranch_scc0 前跳 0x0002）。 */
      int32_t off = static_cast<int32_t>(block_off[t.target]) -
                    static_cast<int32_t>(pc + 1);
      if (off < -32768 || off > 32767)
         return false;   /* imm16 溢出 */

      lg1xx_sopp_op op;
      if (t.kind == Block::Term::Branch)
         op = LG1XX_SOPP_BRANCH;
      else if (t.opcode == Opcode::s_cbranch_scc0)
         op = LG1XX_SOPP_CBRANCH_SCC0;
      else if (t.opcode == Opcode::s_cbranch_scc1)
         op = LG1XX_SOPP_CBRANCH_SCC1;
      else
         return false;

      int n = lg1xx_enc_sopp(words, op, static_cast<uint16_t>(off));
      if (n != 1)
         return false;
      out.push_back(words[0]);
      pc += 1;
   }
   if (getenv("LG1XX_DUMP_CFG")) {
      dump_cfg(prog, alloc, block_off);
      if (!cfg_verify(prog))
         fprintf(stderr, "[dbg-cfg][verify] CFG 结构违规（见上）\n");
   }
   return true;
}

} /* namespace lg1xx_aco */
