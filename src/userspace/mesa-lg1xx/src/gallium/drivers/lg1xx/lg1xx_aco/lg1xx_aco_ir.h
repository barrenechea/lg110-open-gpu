/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO skeleton -- semantic SSA IR (encoding-agnostic).
 *
 * This is the LG1xx-native mirror of ACO's `aco_ir.h` (see
 * src/amd/compiler/aco_ir.h): the "which instruction + which operands +
 * which register file" layer.  It deliberately carries NO bit-layout
 * information -- LG1xx/GCN field packing lives only in the assembler
 * (lg1xx_aco_assembler.cpp), which delegates every bit decision to the C
 * encoder (lg1xx_encoder.c).  This is exactly the boundary B5 §2.1 calls the
 * "语义/编码" split:
 *
 *   NIR -> [isel]   this IR (SSA blocks/instructions/operands)
 *         [sched]   reorder (lg1xx_aco_scheduler)
 *         [RA]      temp -> physical sgpr/vgpr (lg1xx_aco_ra)
 *         [assemble]  semantic op + regs -> dwords via lg1xx_enc_*()
 *
 * Self-contained: depends only on <cstdint>/<vector>; NO Mesa/NIR/AMD headers.
 */

#ifndef LG1XX_ACO_IR_H
#define LG1XX_ACO_IR_H

#include <cstdint>
#include <vector>

namespace lg1xx_aco {

/* Register file.  LG1xx is wave32 with a strict SGPR/VGPR split, exactly like
 * GCN's scalar/vector register files (B5 §2.2: RA semantics are reused). */
enum class RegClass {
   SGPR,
   VGPR,
};

/* Semantic opcodes: what an instruction DOES.  These are NOT the LG1xx
 * encoded opcode numbers -- those live in lg1xx_encoder.h (the R3-b tables).
 * The assembler maps each semantic opcode to the right lg1xx_enc_*() call. */
enum class Opcode {
   /* SOPP (scalar program/program-control) */
   s_endpgm,        /* aux[0] = imm16 (normally 0) */
   s_branch,        /* aux[0] = imm16 (branch offset in words) */
   s_waitcnt,       /* aux[0] = waitcnt bitfield */
   s_barrier,       /* aux[0] = 0 — workgroup barrier.
                     * 18.3.6 amd/common/ac_llvm_build.c:353-357
                     *   void ac_build_s_barrier(ctx) {
                     *     ac_build_intrinsic(ctx, "llvm.amdgcn.s.barrier",
                     *         ctx->voidt, NULL, 0, AC_FUNC_ATTR_CONVERGENT); }
                     * Vendor name llvm.loonggpu.s.barrier (INTRINSIC-RENAME.tsv,
                     * rule "exact").  Encoder op already exists:
                     * lg1xx_encoder.h LG1XX_SOPP_BARRIER = 0x0A. */
   /* SMEM (scalar memory) */
   s_load_dword,    /* dst=S, src[0]=sbase(S), aux[0]=imm offset */
   s_load_dwordx4,  /* dst=S(x4), src[0]=sbase(S), aux[0]=imm offset */
   s_load_dwordx8,  /* dst=S(x8), src[0]=sbase(S), aux[0]=imm offset
                     * (FS image SRD 内容装载: s[8:15], s[6:7], 0 — 闭源 fs_text.bin
                     * 定谳 A) */
   /* SOP1 */
   s_mov_b32,       /* dst=S, src[0]=S/imm */
   s_mov_b64,       /* dst=S(x2), src[0]=S(x2)/imm(x2) — WQM prologue save exec
                     * (s_mov_b64 s[4:5], exec, 闭源 fs_text.bin dw[0]) */
   s_wqm_b64,       /* dst=S(x2), src[0]=S(x2)/imm(x2) — whole-quad-mode exec
                     * (s_wqm_b64 exec, exec, 闭源 fs_text.bin dw[1]) */
   /* SOP2 */
   s_add_i32,       /* dst=S, src[0]=S/imm, src[1]=S/imm */
   s_and_b32,
   s_or_b32,        /* R3: 布尔 ior 标量化 (0x14E, T2) */
   s_xor_b32,       /* R3: 布尔 ixor 标量化 (0x150, T2) */
   s_and_b64,
   s_andn2_b64,     /* G7: exec = exec & ~vcc —— terminate_if/discard 的 lane kill
                     * (0x153, T2; ISA映射表补全.md §4/§7 SOP2 = GCN verbatim;
                     * 闭源发散惯例 s_and_b64 vcc,exec,vcc = a66a7eea) */
   s_mul_i32,
   s_lshl_b32,
   /* VOP1 */
   v_mov_b32,       /* dst=V, src[0]=S/V/imm */
   /* VOP3 (e64) */
   v_add_f32,       /* dst=V, src[0..2]=V/S/imm */
   v_sub_f32,
   v_mul_f32,
   v_sin_f32,
   v_cos_f32,
   v_sqrt_f32,      /* dst=V, src[0]=V/S (single source) */
   v_rcp_f32,       /* dst=V, src[0]=V/S (single source) */
   /* glmark2 三场景第一道闸门 (G1/G2/G4, B2控制流与整数-离线审计报告):
    * 单源 VOP1 类浮点。opcode 全部经闭源 gpucomp 直采实证 (tools/isa/fract/
    * probe_gpucomp.py: v_fract=e815b001 / trunc=e815c001 / ceil=e815d001 /
    * floor=e815f001 / exp=e8160001 / log=e8161001 / rsq=e8164001)。
    * rndne(0x15E0) 未接入: 闭源 fork 报 "Not supported instr", 无实证。 */
   v_fract_f32,     /* dst=V, src[0]=V/S (0x15B0) */
   v_trunc_f32,     /* 0x15C0 */
   v_ceil_f32,      /* 0x15D0 */
   v_floor_f32,     /* 0x15F0 */
   v_exp_f32,       /* 0x1600 (exp2) */
   v_log_f32,       /* 0x1610 (log2) */
   v_rsq_f32,       /* 0x1640 */
   v_cvt_f32_ubyte0,
   v_mul_i32_i24,
   v_mul_u32_u24,
   v_mul_hi_i32,
   /* M2b: VOP3 ALU/cvt extension (encoder has the LG1XX_VOP3_* opcodes). */
   v_fma_f32,       /* dst=V, src[0..2] */
   v_mac_f32,       /* dst=V(accumulator+result), src[0..1]=a,b: dst += a*b (M2i P1-b) */
   v_mad_f32,       /* dst=V, src[0..2]=a,b,c: dst = a*b + c (non-fused mad) */
   v_min_f32,
   v_max_f32,       /* max (0x10B0)。src[2] 必须是 VGPR（flags bit6=1）：留 None 会编码
                     * 成 s0/bit6=0，真机回归门 normal 实测错帧（[0,104,0,104]）。
                     * isel 一律填 -inf VGPR（max 的恒等元）。 */
   v_med3_f32,      /* 3 源中位数 (0x1D60)。R2：min(a,b)=med3(a,b,-inf) 走此路
                     * (0x10B0 无法做 min；0x10A0 已被真机证伪)。 */
   v_max_f32_clamp, /* max + clamp[0,1] (0x10B8 = 0x10B0|CLAMP 位)。src[2] 同 0x10B0
                     * 必须 VGPR（isel 填 -inf）。R2：fsat(x)=clamp(max(x,0),0,1) 走此路。 */
   /* M2b/P0b: integer add (VOP3 0x1190, LG1XX_VOP3_ADD_U32).  Needed for the
    * VS vertex-fetch index (v0 = vertex_id + offset, h15 pattern) and for
    * integer index arithmetic in real GLSL shaders. */
   v_add_u32,       /* dst=V, src[0..1]=V/S/imm */
   v_and_b32,
   v_or_b32,
   v_xor_b32,
   v_lshlrev_b32,   /* dst = src1 << src0 (NIR ishl a<<b -> src0=b, src1=a) */
   v_lshrrev_b32,
   v_ashrrev_i32,
   v_cvt_f32_i32,
   v_cvt_f32_u32,
   v_cvt_u32_f32,
   v_cvt_i32_f32,
   /* M2i: bcsel -> cndmask.  LG1xx cndmask is GCN-REVERSED: dst = src2 ? src1
    * : src0 (src2 = VCC SGPR pair).  isel places false in src0, true in src1. */
   v_cndmask_b32,   /* dst=V, src[0]=false, src[1]=true, src[2]=VCC(S pair) */
   /* VOPC: cond=aux[0], unsigned=aux[1], domain=aux[2] (0=f32/1=i32/2=u32) */
   v_cmp,           /* dst=S(pair), src[0]=S/V, src[1]=S/V */
   /* EXP (export) */
   exp,             /* src[0..3]=V, aux[0]=tgt, aux[1]=en, aux[2]=done, aux[3]=vm */
   /* MUBUF (buffer memory; IDXEN/VADDR addressing: src[2] is the index VADDR
    * VGPR, src[1] is the srsrc SRD SGPR pair; every in-tree emitter uses
    * IDXEN + inline-0 soffset -- see lg1xx_aco_assembler.cpp:345-378).
    * opcode = GCN VI/GFX8 numbering (not SI), per R3-b §8.5. */
   buffer_load_dword,     /* src[0]=vdata(V), src[1]=srsrc(S), src[2]=VADDR(V), aux[0]=offset */
   buffer_load_dwordx4,
   buffer_load_format_x,
   buffer_load_format_xy,
   buffer_load_format_xyzw,
   buffer_store_format_x,
   buffer_store_format_xy,
   buffer_store_format_xyzw,
   buffer_store_dword,
   buffer_store_dwordx2,
   buffer_store_dwordx4,
   /* DS (LDS) */
   ds_read_b32,     /* src[0]=addr(V), dst=V(read) */
   ds_read_b64,
   ds_read_u8,
   ds_read_i16,
   ds_write_b32,    /* src[0]=addr(V), src[1]=data(V), dst=None */
   ds_add_rtn_u32,  /* src[0]=addr(V), src[1]=data(V), dst=V */
   ds_min_rtn_u32,
   ds_max_rtn_i32,
   ds_xor_rtn_b32,
   /* VINTRP */
   interp_mov,      /* dst=V, aux[0]=attr, aux[1]=chan, aux[2]=param */
   interp_p1,       /* dst=V, aux[0]=attr, aux[1]=chan, aux[2]=slot (M2d §7).
                     * slot: 0=p10(I 重心坐标)/1=p20(J)/2=p0(raw).  p1/p2 是
                     * 真机定谳 (闭源 fs_text.bin 0xdc/0xdd 重心插值). */
   interp_p2,       /* dst=V, aux[0]=attr, aux[1]=chan, aux[2]=slot (M2d §7) */
   /* MIMG (texture/image sample, P0 textured path).  dst=V(coord 基址 = vdata
    * [15:0], 2D 读 v2/v3 作 (u,v) 坐标), src[0]=vdata VGPR (coord 基址).
    * aux[0]=srsrc SGPR 基址 (8 = image SRD 内容 s[8:15], 由前置 s_load_dwordx8
    * 载入), aux[1]=ssamp SGPR 基址 (0 = sampler SRD 内容 s[0:3], 由前置
    * s_load_dwordx4 载入), aux[2]=dmask (0xF).  结果硬件固定写 v0..v3 (RGBA),
    * 覆盖 coord 基址 (闭源 fs_text.bin exp word1=0x03020100 读 v0,v1,v2,v3).
    * 闭源 4×MIMG 逐 quad 展开 (dmask=F 字节全同, exec 掩码逐 quad)。 定谳 A:
    * MIMG 读 SRD *内容* (srsrc=s8/ssamp=s0), 不是 SRD VA 指针。 */
   image_sample,
   /* ---- B2 控制流 (P1)：SOPC 标量比较 + SOPP 条件分支 ----
    * 只用已实证 opcode（opcode_gate 白名单 SOPC 0x00–0x0B / SOPP 0x04/0x05 均 T2）：
    *   s_cmp             SOPC；aux[0]=基础条件 0..5 (eq/lg/gt/ge/lt/le)，
    *                     aux[1]=1 表示无符号（编码 +6），src[0..1]=S/imm。
    *   s_cbranch_scc0/1  SOPP 终结符（块级 term，非 Instruction 流）；aux[0] 由
    *                     assembler 回填为目标相对偏移 target-(pc+1)。
    * 说明：条件分支作为 Block::Terminator 发射（见 Block），本枚举值仅用于
    * Terminator::opcode 与 assembler 映射，不出现在 instructions[] 里。 */
   s_cmp,
   s_cbranch_scc0,
   s_cbranch_scc1,
};

/* Special (non-allocated) scalar registers.  parse_reg recognises all four
 * (m0=0x7C, vcc=0x6A, exec=0x7E, scc=0xFD); exec 已用于 FS WQM prologue/epilogue
 * (s_mov_b64/s_wqm_b64/s_and_b64 掩码), m0 用于 interp 参数。 */
enum class SpecialReg : uint32_t {
   m0 = 0, vcc = 1, exec = 2, scc = 3,
};

/* An SSA operand: a virtual temp (allocated by RA to a physical register in
 * its class), an inline integer/float immediate, or a special scalar register.
 * Encoding detail (inline constant field vs. 32-bit literal word) is resolved
 * by lg1xx_encoder at assembly time, not here. */
struct Operand {
   enum class Kind {
      None,     /* unused source slot */
      Temp,     /* SSA temp; index -> AllocResult::sgpr[] / vgpr[] by class */
      ImmI32,   /* 32-bit integer immediate (index = value) */
      ImmF32,   /* 32-bit float immediate (index = IEEE-754 bits) */
      Special,  /* special scalar register; index = SpecialReg value */
      Fixed,    /* fixed PHYSICAL register; index = physical number, class set.
                 * Models hardware ABI inputs (VS vertex id in v0, driver user
                 * SGPRs) that the RA must NOT reallocate (pre-colored). */
   };

   Kind kind = Kind::None;
   uint32_t index = 0;                     /* Temp: SSA id; Imm: value bits; Special: SpecialReg */
   RegClass reg_class = RegClass::VGPR;    /* Temp / Fixed only */

   static Operand none() { return Operand{}; }
   static Operand temp(uint32_t id, RegClass rc)
   {
      Operand o;
      o.kind = Kind::Temp;
      o.index = id;
      o.reg_class = rc;
      return o;
   }
   static Operand fixed(uint32_t phys, RegClass rc)
   {
      Operand o;
      o.kind = Kind::Fixed;
      o.index = phys;
      o.reg_class = rc;
      return o;
   }
   static Operand imm_i32(int32_t v)
   {
      Operand o;
      o.kind = Kind::ImmI32;
      o.index = static_cast<uint32_t>(v);
      return o;
   }
   static Operand imm_f32(float v)
   {
      Operand o;
      o.kind = Kind::ImmF32;
      static_assert(sizeof(o.index) == sizeof(v), "index must hold float bits");
      __builtin_memcpy(&o.index, &v, sizeof(v));
      return o;
   }
   static Operand special(SpecialReg r)
   {
      Operand o;
      o.kind = Kind::Special;
      o.index = static_cast<uint32_t>(r);
      return o;
   }
};

/* One semantic instruction.  Operand slots follow a per-family convention
 * (documented next to each Opcode above); aux[] carries family scalar fields
 * (imm16 / imm offset / exp target / mubuf offset / interp attr+chan+param). */
struct Instruction {
   Opcode opcode = Opcode::s_endpgm;
   Operand src[4];            /* src0..src3 (EXP uses all four) */
   Operand dst;               /* destination temp; None for SOPP/endpgm */
   uint32_t aux[4] = {0, 0, 0, 0};
};

/* A basic block: linear instruction list + an optional block-level terminator.
 *
 * B2 P1: 控制流以**块级**终结符表达，而不是塞进 instructions[] —— 终结符需要
 * 目标块 id，而 Instruction 没有空闲语义字段（s_branch 的 aux[0] 已被既有
 * 「裸字偏移」语义占用）。惰性默认（Fallthrough + 空 successors）保证**单块程序
 * 的 IR 形态/RA/assembler 路径与今天逐字节一致**（66+ 字节 oracle 零回归）。
 *
 * 约定：块按 RPO 顺序存放，fall-through 目标 = blocks[i+1]；successors 只显式
 * 记录**分支目标**（RA/scheduler 将来用），Terminator 与 successors 必须一致。 */
struct Block {
   std::vector<Instruction> instructions;

   /* 终结符种类：Fallthrough = 与单块 IR 完全一致（不发任何分支）。 */
   enum class Term {
      Fallthrough,   /* 落到 blocks[i+1]（默认） */
      Branch,        /* 无条件 s_branch → target */
      CBranch,       /* 条件 s_cbranch_scc0/1 → target；假则 fall-through */
   };
   struct Terminator {
      Term kind = Term::Fallthrough;
      Opcode opcode = Opcode::s_branch;   /* Branch/CBranch 时有效 */
      uint32_t target = UINT32_MAX;       /* 目标块 id（UINT32_MAX = 无） */
   } term;

   /* 显式分支目标（供 RA 的 CFG 活性数据流使用；Fallthrough 时为空）。 */
   std::vector<uint32_t> successors;
};

/* The whole shader: SSA basic blocks + register-allocation metadata (filled
 * later by lg1xx_aco_ra / the driver's .LoongGPU.config). */
struct Program {
   std::vector<Block> blocks;

   Block &add_block()
   {
      blocks.emplace_back();
      return blocks.back();
   }

   Instruction &append(Block &b, Opcode op)
   {
      b.instructions.emplace_back();
      b.instructions.back().opcode = op;
      return b.instructions.back();
   }
};

/* Light structural validation (opcode/operand sanity).  Defined in
 * lg1xx_aco_ir.cpp; returns false on malformed IR. */
bool validate(const Program &prog);

} /* namespace lg1xx_aco */

#endif /* LG1XX_ACO_IR_H */
