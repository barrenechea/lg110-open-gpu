/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 */

/*
 * LG1xx ACO skeleton -- instruction selection: NIR -> semantic IR (M2b).
 *
 * Mirrors ACO's instruction_selection/ layer (aco_select_nir*.cpp) and the B3
 * minimal NIR walker in lg1xx_compiler.c, but emits the encoding-agnostic
 * semantic IR (lg1xx_aco_ir::Program) instead of calling lg1xx_enc_* directly.
 * The pipeline (lg1xx_aco_pipeline.cpp) then runs schedule -> RA -> assemble.
 *
 * Register numbering contract: the identity RA (lg1xx_aco_ra.cpp) maps SSA temp
 * N -> physical register N, so this pass assigns temp indices in the exact
 * order the closed-source oracle uses for the minimal shaders:
 *   - distinct constants (materialized into VGPRs) are sorted by
 *     (use-count asc, raw-bits asc) and take v0, v1, ... first;
 *   - interpolated inputs / ALU results take the next free VGPRs.
 * This reproduces fs_constcolor / vs_passthrough / fs_interp / vs_attr
 * byte-for-byte.  It is documented, not derived from hardware constraints
 * (same statement as the B3 walker).
 *
 * FS barycentric exception: v0 = I / v1 = J 是 LG110 隐式重心坐标硬件输入
 * (interp p1/p2 经 slot p10/p20 读取), 所以 emit_interp 在分配插值结果前把
 * next_vgpr 顶到 2 (闭源 fs_text.bin 结果落 v2/v3)。
 *
 * Coverage (M2b): load_const / store_output / load_interpolated_input /
 * load_input / load_vertex_id / ALU (mov/fadd/fmul/fma/fmin/fmax/fabs/fneg/
 * bitops/shifts/cvt/comparisons) / s_endpgm.  Control flow and f16 are
 * unsupported (f16 must be lowered to f32 before this pass, per B5).
 */

#include "lg1xx_aco_isel.h"

#ifdef LG1XX_HAVE_NIR
#include "compiler/nir/nir.h"           /* -> glsl_types.h -> util/format/u_format.h
                                         *    (enum pipe_format: R32G32B32_FLOAT
                                         *    etc.) for src_format_comps() */
#include "compiler/shader_enums.h"
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#endif

namespace lg1xx_aco {

bool select_program(const Program &input, Program &out)
{
   if (!validate(input))
      return false;
   out = input;
   return true;
}

#ifdef LG1XX_HAVE_NIR

namespace {

/* Register-file bounds: lg1xx_encoder.c parse_reg rejects numbers >= 0x67, so
 * 103 VGPR/SGPR per class are encodable before the field collides with inline
 * constants / special registers (m0=0x7C).  Same bound as lg1xx_compiler.c.
 * This is a PHYSICAL bound: it applies to fixed hardware-ABI landing spots
 * (emit_interp) and to the RA's simultaneous-live-set gate (ra.cpp
 * check_spill), NOT to SSA temp ids. */
constexpr unsigned kMaxRegs = 103;

/* R4: SSA temp ids are a VIRTUAL numbering space.  The liveness RA
 * (allocate_registers_liveness, ra.cpp) maps each temp id to the lowest free
 * physical register via live-range reuse, so only the SIMULTANEOUS live set has
 * to fit in kMaxRegs.  Capping the virtual ids at kMaxRegs rejected shaders
 * whose live set fits easily (gm_shading_cel.frag: 100+ short-lived SSA temps,
 * peak well under 103) with a bogus "spill unsupported".  Keep the physical
 * checks (emit_interp, ra.cpp) on kMaxRegs; use this larger cap for the virtual
 * allocator.  Shaders whose physical peak really exceeds 103 now fail in the RA
 * with an actionable "register allocation failed: N VGPRs required". */
constexpr unsigned kMaxVirtualRegs = 4096;

/* R3: even-aligned mask-pair pool.  A v_cmp result / v_cndmask mask is a 64-bit
 * SGPR pair, so its base must be EVEN.  The linear-scan RA
 * (ra.cpp::find_free) only searches for the first free run of `width`
 * consecutive lanes and does NOT align, so an RA-allocated pair can land on an
 * ODD base (observed sdst=s1/s15/s19 in the current corpus; 64-bit pairs on odd
 * bases are illegal).  The isel therefore materializes every mask pair itself,
 * pre-coloured to a fixed EVEN base from this pool -- no RA change is required
 * (see the RA contract in the R3 report).  s0..s17 are the hardware-ABI fixed
 * registers emitted by this isel (sampler/image SRD s0..s15, exec save
 * s4:5/s16, descriptor pointer s6:7, interp param s9, VS uniform s8:9, vertex
 * offset s10), so the pool starts at s18. */
constexpr uint32_t kMaskPairPoolBase = 18;

/* G-MultiTex: 本后端支持的纹理单元数上限（与 lg1xx_state.h 的
 * LG1XX_TEX_UNIT_MAX / lg1xx_screen.c caps.max_texture_samplers(FS)=8 一致）。
 * unit i 的 SRD 落位 = 表基址 + 0x40*i（image）/ +0x40*i+0x30（sampler）。 */
constexpr unsigned kMaxTexUnits = 8;

/* G-MultiTex: 多单元 MIMG 结果寄存器池的起点。unit 秩 k 的结果固定落
 * v[kMtexPoolBase + 4k .. +3]（N 个 unit ⇒ v4..v4+4N-1，N≤8 ⇒ 最高 v35）。
 * 池内寄存器由 emit_fs_mimg_group 的 Fixed src 声明给 RA 预着色（见该函数头），
 * 故 RA 不会把别的 temp 分进去。取 v4 而非 v0：v0/v1 是 FS 隐式重心坐标 I/J
 * 输入与延迟插值(diffuse)的固定落点、v2/v3 是插值结果。 */
constexpr uint32_t kMtexPoolBase = 4;

/* R3-A: mask materialization form -- the real-machine A/B switch.
 *   LG1XX_ACO_MASK unset / "vcc"  (default) mask lives in the hardware VCC
 *                                 (0x6A); bytes identical to the pre-R3 tree.
 *   LG1XX_ACO_MASK="pair"         closed-source form: the mask stays in a
 *                                 generic even-aligned SGPR pair (v_cmp sdst =
 *                                 pair low index, v_cndmask src2 = same index).
 * Both forms now use the fixed even pool for non-deferred compares, so no odd
 * base can be emitted either way. */
static bool mask_pair_policy()
{
   const char *s = getenv("LG1XX_ACO_MASK");
   return s && (strcmp(s, "pair") == 0 || strcmp(s, "gpupair") == 0);
}

/* R3-B: texture bias/lod policy (nir_texop_txb / nir_texop_txl).
 *   unset (default)              explicit reject, unique tag LG1XX_TEXBIAS_REJECT
 *   LG1XX_ACO_TEXBIAS="degrade"  opt-in: sample at the implicit lod and DROP the
 *                                bias/lod operand (semantically degraded; no
 *                                closed-source MIMG bias sample exists yet). */
static bool tex_bias_degrade_policy()
{
   const char *s = getenv("LG1XX_ACO_TEXBIAS");
   return s && strcmp(s, "degrade") == 0;
}

/* G9: VOPC src0 形态策略（真机 A/B 开关）。
 *   unset (default)           既有字节：多消费者比较保留 NIR 操作数顺序
 *                             （src0 可能是内联常量，见 gm_shading_cel.frag /
 *                             sc_shadow.frag）
 *   LG1XX_ACO_CMP0="reg"      寄存器操作数放 src0、内联常量放 src1（必要时
 *                             翻转条件码）。闭源 330 份 asm/字节语料里
 *                             v_cmp 的 src0 全部是寄存器（23 SGPR + 26 VGPR），
 *                             内联常量只出现在 src1（5 inline_float +
 *                             1 inline_int）；phaseR 真机定谳「inline 0x80 落
 *                             src0 被硬件跳过/挂起」（VOP1/VOP3 同族）。
 *                             deferred 路径本来就做这件事，本开关只把同一
 *                             规范化补到多消费者比较上，默认关闭 ⇒ 零回归。 */
static bool cmp0_reg_policy()
{
   const char *s = getenv("LG1XX_ACO_CMP0");
   return s && strcmp(s, "reg") == 0;
}

/* S5/PORT-1: workgroup barrier (18.3.6 ac_build_s_barrier, amd/common/
 * ac_llvm_build.c:353-357 -> "llvm.amdgcn.s.barrier"; vendor name
 * llvm.loonggpu.s.barrier).  Our hardware path already exists
 * (lg1xx_encoder.h LG1XX_SOPP_BARRIER = 0x0A); only the IR opcode + emission
 * were missing.
 *   unset / "0" (default)  no emission — byte-identical to the shipped build
 *                          (nir_intrinsic_barrier was previously dropped as an
 *                          unsupported intrinsic and the shader fell back).
 *   LG1XX_ACO_BARRIER="1"  emit s_barrier at each nir_intrinsic_barrier. */
static bool barrier_policy()
{
   const char *s = getenv("LG1XX_ACO_BARRIER");
   return s && s[0] && strcmp(s, "0") != 0;
}

/* T-VTF (G-VTF): VS 侧纹理采样 (vertex texture fetch) 的 isel 旋钮。
 *   unset / "0" (默认)   VS 的 nir_tex 保持历史行为 —— 走既有 FS 形态路径
 *                        (从 VS s[6:7] 读偏移 0x00/0x30)，编译产物逐字节不变。
 *                        该形态在真机上取到的是 s[6:7] 指向的 VBO SRD 内容，
 *                        不是纹理 SRD → VS 采样取到全 0 (黑)。
 *   "1"                  VS 的 nir_tex 走新闭环：从 VS 描述符表指针 s[6:7]
 *                        (slot82/83) 装载 image SRD 8dw → s[8:15] (表内 +0x200)、
 *                        sampler SRD 4dw → s[0:3] (表内 +0x230)，再发一条
 *                        MIMG image_sample (srsrc=s8 / ssamp=s0)，结果 RGBA
 *                        落 vdata 基址。**不含** FS 的 WQM 序言与 4×quad 展开
 *                        (VS 无 helper lane / 无导数；点采样 = lod0)。
 * 闭源权威布局见 phase9 `closed_vtf_on` (tools/drm/dmesg_evidence/
 * phase9_cappkg_2026-09-09/SUMMARY.md §2-②)：slot82/83 = VS s[6:7] 表指针，
 * 表内 +0x100 VBO SRD、**+0x200 image SRD、+0x230 sampler SRD**、slot88–91 = 0。
 * ⚠ V1/V6 (闭源 VS `.text` 的 MIMG srsrc/ssamp 编号) 未取证 → 本实现沿用
 * 闭源 FS 定谳的编号 srsrc=s8/ssamp=s0，待真机 A/B 判别。 */
static bool vs_tex_fetch_policy()
{
   const char *s = getenv("LG1XX_VTF");
   return s && s[0] != '0';
}

struct ConstEntry {
   uint32_t bits;
   uint32_t vgpr;   /* temp index (VGPR) after materialization */
   unsigned uses;
};

struct ValEntry {
   const nir_def *def;
   uint32_t temp;      /* temp index in the def's register class, or the
                        * physical register number when `fixed` is set */
   RegClass reg_class; /* which register file the temp lives in */
   bool fixed = false; /* true: `temp` is a FIXED physical register (hardware
                        * ABI), not an SSA temp to be allocated by the RA */
};

/* A pending FS interp.  Texture-coord interps emit p1 eagerly during the walk
 * (all p1 before all p2, 闭源 p1u,p1v,p2u,p2v) and defer only p2; non-texture
 * interps (diffuse) in a textured FS are FULLY deferred (p1+p2) so they land
 * after the WQM epilogue + MIMG (3attr FS 插值病灶 B). */
struct PendingInterp {
   const nir_def *def;
   uint32_t attr;
   uint32_t chan;
   uint32_t phys;         /* fixed physical VGPR (interp result dst) */
   bool p1_emitted;       /* false = fully deferred (p1+p2 not yet emitted) */
};

struct Isel {
   Program *prog = nullptr;
   Block *block = nullptr;
   uint32_t next_vgpr = 0;
   uint32_t next_sgpr = 0;
   /* R3: mask materialization form + fixed even pair pool (kMaskPairPoolBase). */
   bool mask_in_pair = false;          /* false = VCC (default), true = pair form */
   /* G9: 多消费者比较是否把寄存器操作数规范化到 src0（LG1XX_ACO_CMP0=reg）。 */
   bool cmp0_reg = false;
   uint32_t next_mask_pair = kMaskPairPoolBase;
   bool m0_ready = false;
   bool is_fs = false;
   /* T-EXP-DONE-LAST-MRT (LG1XX_EXP_DONE_LAST_MRT, 默认关 = 逐字节不变):
    * 闭源把 FS 颜色导出的 done/vm 挂在「目标号 == 最高使能颜色输出」的那一条
    * 导出上（闭源原文见 lg1xx_fs_last_color_output 上方注释）。-1 = 门关/非 FS
    * ⇒ 走旧规则（done 固定挂 MRT0/POS0、vm 固定挂 MRT0）。 */
   int fs_last_mrt = -1;
   bool fs_srd_ready = false;     /* FS SRD 内容装载 prologue emitted once */
   bool fs_mimg_ready = false;    /* FS WQM epilogue + 4x MIMG unroll emitted once */
   bool vs_fetch_ready = false;   /* VS vertex-fetch prologue emitted once */
   bool vs_v0_probe = false;      /* T-V0-PROBE: v0 直证仪器 (env 默认关) */
   bool vs_v0_probe_mask = false; /* T-V0-PROBE: V2 索引化采样 */
   bool has_uniform = false;      /* VS 读 load_uniform → s[4:5] 让给 uniform 表基址 */
   bool fs_has_tex = false;       /* FS 有纹理 (nir_tex) → 非纹理坐标插值延迟到 MIMG 后 */
   std::vector<const nir_def *> tex_coord_defs; /* FS 纹理坐标插值 def (uv.x/uv.y) */
   bool d1_fs_flat_warned = false; /* D1: 每个 shader 只打一次 FS-flat trace 标签 */

   /* ---- T-MV（含 T-VTF）：见 T-M 报告 §9 ---- */
   bool vs_has_tex = false;       /* T-VTF: VS 有 nir_tex (顶点纹理取指) */
   /* T-MV: VS-VTF 闭环本次编译是否生效（!is_fs && vs_has_tex && 门控）。
    * 同时决定 mask 对池基址（见 select_nir 的 next_mask_pair 调整）。 */
   bool vs_vtf_on = false;
   /* G-MultiTex: 多纹理单元（默认关，`LG1XX_MULTITEX_UNITS=1` 开）。
    * fs_tex_units = 本 FS 引用到的去重 texture_index（升序，== GL 纹理单元 ==
    * 描述符表内 unit 槽号）；fs_multi_tex = 是否走「按 unit 装载 SRD + 每 tex
    * 一组 MIMG」的新路径。单纹理（唯一 unit 0）时 fs_multi_tex 恒 false →
    * 既有发射字节逐字节不变。 */
   bool fs_multi_tex = false;
   std::vector<uint32_t> fs_tex_units;

   /* Multi-attribute vertex fetch (3attr/vec3 通用化): distinct load_input
    * base locations (== pipe_vertex_element index) in ascending order, plus the
    * FIXED VGPR result base (comps-advanced: attr0 v0, attr1 v3, attr2 v6, ...),
    * the SRD SGPR-pair base (attr0 s[0:3], attr1 s[4:7], attr2 s[12:15]) and
    * the logical component count (vec3=3, vec2=2).  vs_attr_*[i] all pair with
    * vs_attr_bases[i]. */
   std::vector<uint32_t> vs_attr_bases;
   std::vector<uint32_t> vs_attr_vbase;
   std::vector<uint32_t> vs_attr_srd;    /* 第 k 属性 SRD SGPR 对基址 P_k (0/4/12) */
   std::vector<uint32_t> vs_attr_comps;  /* 逻辑分量数: vec4=4/vec3=3(xyzw), vec2=2(xy), float=1(x) */
   /* 1 = 该属性**没有**已知 src_format（create_vs_state 早于 bind_vertex_elements_state
    * / 合成 NIR / 未知 pipe_format）→ 取指格式/宽度走旧保守映射
    * (ncomp==3 ? xyzw : xy)，与「vec4 支持」之前的字节逐字一致。 */
   std::vector<uint8_t> vs_attr_conservative;
   /* 顶点索引 (VADDR) 落点: 默认 v7 (贴闭源 3attr golden) / 2attr-vec2 复用
    * vbase[1]; 若 v7 落在「非最后一条取指」的 dest 区间内则移到所有 dest 之后
    * (fuzz_diff L3-vaddr-clobber: 4 属性时 dest 覆盖 v7 → 后续取指读坏索引)。 */
   uint32_t vs_attr_vaddr = 7;

   std::vector<ConstEntry> consts;
   std::vector<std::pair<uint32_t, uint32_t>> sgpr_consts; /* {bits, sgpr temp} 非内联常量物化 */
   std::vector<ValEntry> vals;
   std::vector<PendingInterp> pending_interps;  /* FS interp (p1 或 p1+p2) 延迟发射 */

   /* B2 P2: 循环 uniform 链的 def 集合（header phi + latch 计数器 iadd）。
    * 只有这些 def 的 iadd 会发射 s_add_i32；单块 shader 的 iadd 仍走 v_add_u32，
    * 保证既有 66+ 字节 oracle 逐字节不变。 */
   std::vector<const nir_def *> loop_uniform_defs;

   /* G9/G7/R9: 被推迟的比较 def（唯一消费者是 bcsel/b2f32/terminate_if 的条件槽）。
    * 它们不在自身位置发 v_cmp，而是在消费者处由 emit_mask_to_vcc 发一条
    * `v_cmp ... vcc`，使比较与选择相邻且掩码落在 VCC。 */
   std::vector<const nir_def *> deferred_cmp_defs;

   bool def_is_loop_uniform(const nir_def *d) const
   {
      for (const nir_def *x : loop_uniform_defs)
         if (x == d)
            return true;
      return false;
   }

   /* Result VGPR base for a load_input attribute location, or -1 if not
    * pre-scanned (shouldn't happen: every load_input base is pre-scanned). */
   int vs_attr_vbase_of(uint32_t base) const
   {
      for (size_t i = 0; i < vs_attr_bases.size(); i++)
         if (vs_attr_bases[i] == base)
            return static_cast<int>(vs_attr_vbase[i]);
      return -1;
   }

   bool alloc_vgpr(uint32_t *idx)
   {
      if (next_vgpr >= kMaxVirtualRegs) {
         fprintf(stderr, "lg1xx aco: spill unsupported\n");
         return false;
      }
      *idx = next_vgpr++;
      return true;
   }

   bool alloc_sgpr(uint32_t *idx)
   {
      if (next_sgpr >= kMaxVirtualRegs) {
         fprintf(stderr, "lg1xx aco: spill unsupported\n");
         return false;
      }
      *idx = next_sgpr++;
      return true;
   }

   /* R3: hand out the next FIXED even SGPR pair for a lane mask.  The RA
    * pre-colours both lanes (dst_width(v_cmp)==2), so no SSA temp can alias
    * them and the pair base is even by construction -- independent of the RA's
    * unaligned find_free().  Returns false when the pool would exceed the
    * encodable register bound. */
   bool alloc_mask_pair(Operand *out)
   {
      if (next_mask_pair + 1 >= kMaxRegs)
         return false;
      *out = Operand::fixed(next_mask_pair, RegClass::SGPR);
      next_mask_pair += 2;
      return true;
   }

   Instruction &append(Opcode op) { return prog->append(*block, op); }
};

/* Constant folding through load_const / vecN (mirrors lg1xx_compiler.c). */
static bool def_const_bits(const nir_def *def, unsigned c, uint32_t *bits)
{
   const nir_instr *instr = nir_def_instr(def);

   switch (instr->type) {
   case nir_instr_type_load_const: {
      const nir_load_const_instr *lc = nir_instr_as_load_const(instr);
      *bits = lc->value[c].u32;
      return true;
   }
   case nir_instr_type_alu: {
      const nir_alu_instr *alu = nir_instr_as_alu(instr);
      if (alu->op >= nir_op_vec2 && alu->op <= nir_op_vec4)
         return def_const_bits(alu->src[c].src.ssa, alu->src[c].swizzle[0], bits);
      return false;
   }
   default:
      return false;
   }
}

/* 常量是否可内联编码: 整数 [-16,64] 或 8 个内联浮点。非内联常量必须物化
 * (SOP1 s_mov_b32), 因为 VOP1/VOP2/VOP3/VOPC 无 32 位字面量
 * (LG110必要参数表.md:447, ISA高度提取编码定谳.md:144-155)。 */
static bool is_inline_const(uint32_t bits)
{
   int32_t s = static_cast<int32_t>(bits);
   if (s >= -16 && s <= 64)
      return true;

   float f;
   memcpy(&f, &bits, sizeof(f));
   return (f == 0.5f || f == -0.5f || f == 1.0f || f == -1.0f ||
           f == 2.0f || f == -2.0f || f == 4.0f || f == -4.0f);
}

/* Raw constant bits -> semantic Operand (mirrors lg1xx_const_operand). */
static Operand const_operand(uint32_t bits)
{
   if (is_inline_const(bits)) {
      int32_t s = static_cast<int32_t>(bits);
      if (s >= -16 && s <= 64)
         return Operand::imm_i32(s);
      float f;
      memcpy(&f, &bits, sizeof(f));
      return Operand::imm_f32(f);
   }

   /* 非内联: encoder 仍会发 32 位字面量, 但只对 SOP1/SOP2 合法; VOP* 路径
    * (resolve_src / materialize_constants) 在调用 const_operand 前先物化。 */
   return Operand::imm_i32(static_cast<int32_t>(bits));
}

static int ctx_const_vgpr(Isel &c, uint32_t bits)
{
   for (const ConstEntry &e : c.consts)
      if (e.bits == bits)
         return static_cast<int>(e.vgpr);
   return -1;
}

/* 惰性物化非内联常量到 SGPR: s_mov_b32 s?, <lit> (SOP1 支持 32 位字面量
 * d400ff03, 是 LG110 上唯一合法的 32 位字面量指令族之一)。去重缓存; 返回
 * SGPR temp 序号, 失败 -1。 */
static int materialize_const_sgpr(Isel &c, uint32_t bits)
{
   for (const auto &e : c.sgpr_consts)
      if (e.first == bits)
         return static_cast<int>(e.second);

   uint32_t sidx;
   if (!c.alloc_sgpr(&sidx))
      return -1;

   Instruction &ins = c.append(Opcode::s_mov_b32);
   ins.dst = Operand::temp(sidx, RegClass::SGPR);
   ins.src[0] = const_operand(bits);   /* SOP1: 允许 0xFF 字面量 */

   c.sgpr_consts.push_back({ bits, sidx });
   return static_cast<int>(sidx);
}

/* R1 Form 2 基础原语: 按需把一个常量物化到 VGPR (去重缓存 c.consts)。
 * 与 materialize_constants() 的单条逻辑同源:
 *   bits == 0 -> v_mul_f32 v, v0, 0 (inline 0 落 src0 非法, phaseR 定谳);
 *   内联常量 -> v_mov_b32 v, imm;
 *   非内联   -> s_mov_b32 s, lit (SOP1 字面量) + v_mov_b32 v, s。
 * 只**追加**池条目、绝不重排既有池 → 常量全部已命中的 shader 字节零影响。
 * 返回 VGPR temp 序号, 失败 -1。 */
static int materialize_const_vgpr(Isel &c, uint32_t bits)
{
   int v = ctx_const_vgpr(c, bits);
   if (v >= 0)
      return v;

   uint32_t vidx;
   if (!c.alloc_vgpr(&vidx))
      return -1;

   if (bits == 0) {
      Instruction &mul = c.append(Opcode::v_mul_f32);
      mul.dst = Operand::temp(vidx, RegClass::VGPR);
      mul.src[0] = Operand::fixed(0, RegClass::VGPR);   /* 有限 VGPR (顶点 id/重心 I) */
      mul.src[1] = Operand::imm_i32(0);
   } else {
      Operand src;
      if (is_inline_const(bits)) {
         src = const_operand(bits);
      } else {
         int s = materialize_const_sgpr(c, bits);
         if (s < 0)
            return -1;
         src = Operand::temp(static_cast<uint32_t>(s), RegClass::SGPR);
      }
      Instruction &mov = c.append(Opcode::v_mov_b32);
      mov.dst = Operand::temp(vidx, RegClass::VGPR);
      mov.src[0] = src;
   }

   c.consts.push_back({ bits, vidx, 1 });
   return static_cast<int>(vidx);
}

/* R1 Form 3: 一个 def 能否以标量 (SGPR/常量) 形式解析。
 * `phis`/`scalar` 是当前块内 phi 的判定向量 (greatest-fixpoint 迭代用)。
 * 只有 iadd 有标量路径 (s_add_i32); 其余 float ALU (fmul/fadd/fract...) 只有
 * VGPR 路径, 故一律不可标量化。 */
static bool def_scalar_resolvable(const nir_def *d,
                                  const std::vector<const nir_def *> &phis,
                                  const std::vector<bool> &scalar,
                                  unsigned depth)
{
   uint32_t bits;
   if (def_const_bits(d, 0, &bits))
      return true;

   const nir_instr *instr = nir_def_instr(d);
   switch (instr->type) {
   case nir_instr_type_intrinsic:
      return nir_instr_as_intrinsic(instr)->intrinsic ==
             nir_intrinsic_load_uniform;
   case nir_instr_type_phi:
      for (size_t i = 0; i < phis.size(); i++)
         if (phis[i] == d)
            return scalar[i];
      return false;
   case nir_instr_type_alu: {
      const nir_alu_instr *alu = nir_instr_as_alu(instr);
      if (alu->op != nir_op_iadd || depth >= 4)
         return false;
      return def_scalar_resolvable(alu->src[0].src.ssa, phis, scalar, depth + 1) &&
             def_scalar_resolvable(alu->src[1].src.ssa, phis, scalar, depth + 1);
   }
   default:
      return false;
   }
}

/* R1 Form 3: 计算一组 phi 的 SGPR 判定 (与 phis 同序)。
 * 判据 = 「divergence 判 uniform」∧「所有入边源可标量化」。
 * 单纯用 divergence 会把 `d = 0.5; for(...) d *= 0.5;` 的 float phi 判成
 * SGPR, 但其 latch 边是 fmul (无标量路径) → emit_phi_edge_copy 的
 * resolve_uniform_operand 必失败 → 整循环 REJECT。这类「uniform 但边不可
 * 标量化」的 phi 改用 VGPR: 性能损失, 语义正确。
 * 计数器环 (i = i + 1) 从全 true 出发做 greatest-fixpoint 收敛。 */
static std::vector<bool> phi_scalar_flags(
   const std::vector<nir_phi_instr *> &phis, nir_block *use_block)
{
   std::vector<const nir_def *> defs;
   defs.reserve(phis.size());
   for (nir_phi_instr *phi : phis)
      defs.push_back(&phi->def);

   std::vector<bool> scalar(phis.size());
   for (size_t i = 0; i < phis.size(); i++)
      scalar[i] = !nir_def_is_divergent_at_use_block(&phis[i]->def, use_block);

   bool changed = true;
   while (changed) {
      changed = false;
      for (size_t i = 0; i < phis.size(); i++) {
         if (!scalar[i])
            continue;
         nir_foreach_phi_src(ps, phis[i]) {
            if (!def_scalar_resolvable(ps->src.ssa, defs, scalar, 0)) {
               scalar[i] = false;
               changed = true;
               break;
            }
         }
      }
   }
   return scalar;
}

/* Operand 是否已是寄存器 (VGPR/SGPR Temp 或固定物理寄存器)。 */
static bool is_reg_operand(const Operand &o)
{
   return o.kind == Operand::Kind::Temp || o.kind == Operand::Kind::Fixed;
}

/* 物化 0.0f 到 VGPR 的安全兜底: s_mov_b32 s,0 (SOP1 内联 0 合法) + v_mov_b32 v,s。
 * 用于「没有有限寄存器可作 v_mul 的 src0」的场景 (fmin/fmax 两操作数都是内联
 * 常量, 如 min(0,0)): v_mul_f32 vTmp, 0x80, 0x80 的 src0 = inline 0 是 phaseR
 * 真机定谳的非法形态 (整波跳过/挂起), 必须避开。SGPR 落 VOP src0 合法
 * (materialize_inf_vgpr 的 v_mov_b32 vTmp,sTmp 已真机验证, phaseW med3 PASS)。 */
static bool materialize_zero_via_sgpr(Isel &c, Operand *out)
{
   int s = materialize_const_sgpr(c, 0u);   /* s_mov_b32 s,0 (SOP1 允许内联 0) */
   if (s < 0)
      return false;

   uint32_t vidx;
   if (!c.alloc_vgpr(&vidx))
      return false;
   Instruction &mov = c.append(Opcode::v_mov_b32);
   mov.dst = Operand::temp(vidx, RegClass::VGPR);
   mov.src[0] = Operand::temp(static_cast<uint32_t>(s), RegClass::SGPR);
   *out = Operand::temp(vidx, RegClass::VGPR);
   return true;
}

/* 物化 0.0f 到 VGPR：v_mul_f32 vTmp, finite, 0 (src1 = inline 0, 贴闭源 golden
 * v_mul_f32 v0,v3,0)。绝不能 v_mov_b32 vTmp,0 —— 0x80(inline 0) 落 src0 会被硬件
 * 判非法/跳过 → vTmp 未写 → 保留跨 draw 残留 (phaseR 全黑+hang 定谳)。finite 须是
 * 已知有限的 VGPR (被取反的值/取指结果/顶点索引), 否则 inf*0=NaN。
 * `finite` 不是寄存器 (两操作数都是内联常量的退化情形) 时改走 SGPR 零物化,
 * 保证任何 fmin/fmax 形态都不会把 0x80 写进 VOP src0。 */
static bool materialize_zero_vgpr(Isel &c, Operand finite, Operand *out)
{
   if (!is_reg_operand(finite))
      return materialize_zero_via_sgpr(c, out);

   uint32_t vidx;
   if (!c.alloc_vgpr(&vidx))
      return false;
   Instruction &mul = c.append(Opcode::v_mul_f32);
   mul.dst = Operand::temp(vidx, RegClass::VGPR);
   mul.src[0] = finite;             /* src0 = VGPR (有限) */
   mul.src[1] = Operand::imm_i32(0);   /* src1 = inline 0 (合法) */
   *out = Operand::temp(vidx, RegClass::VGPR);
   return true;
}

/* 物化 ±inf 到 VGPR (med3 三操作数 fmax/fmin 用): s_mov_b32 sTmp,<inf 字面量>
 * (SOP1 允许字面量) → v_mov_b32 vTmp,sTmp。SGPR 经 materialize_const_sgpr 缓存
 * (每 shader 一份), VGPR 每次 fresh (RA 会复用)。 */
static bool materialize_inf_vgpr(Isel &c, bool positive, Operand *out)
{
   uint32_t bits = positive ? 0x7f800000u : 0xff800000u;
   int s = materialize_const_sgpr(c, bits);
   if (s < 0)
      return false;

   uint32_t vidx;
   if (!c.alloc_vgpr(&vidx))
      return false;
   Instruction &mov = c.append(Opcode::v_mov_b32);
   mov.dst = Operand::temp(vidx, RegClass::VGPR);
   mov.src[0] = Operand::temp(static_cast<uint32_t>(s), RegClass::SGPR);
   *out = Operand::temp(vidx, RegClass::VGPR);
   return true;
}

/* 物化 -inf 到 VGPR, 走常量池 (c.consts) 去重 —— 0x10B0/0x10B8 的第三源槽专用。
 *
 * 根因 (2026-09-09 真机回归门 normal FAIL, attr3_cube_nouniform):
 *   0x10B0 的 src2 槽留 None 会被编码成 s0 + flags bit6=0 (`e810b009/08000908`),
 *   真机帧中心 [0,104,0,104]; 同一 shader 只把该指令换成 3 源 VGPR 形态
 *   (flags bit6=1, `e810b049/080a0908`) 即 [0,255,0,255] MATCH。
 *   ⇒ src2 必须是非 None 的 VGPR (bit6=1), 且取值必须是 max 的恒等元 -inf
 *   (max(a,b,-inf) = max(a,b)); 真机三向直塞: src2=+inf VGPR MATCH /
 *   src2=-inf VGPR MATCH / src2=s0(2 源) MISMATCH。
 * -inf 恒等元同时排除 med3 假说 (med3(a,b,-inf)=min(a,b) 会使帧变黑, 实测 MATCH)。
 *
 * 复用 materialize_const_vgpr 的池: 每 shader 至多 1 个 -inf VGPR + 1 个
 * s_mov_b32 字面量, 多条 max/fabs/fsat 共享, 不随发射点数线性增长。 */
static bool materialize_neg_inf_vgpr(Isel &c, Operand *out)
{
   int v = materialize_const_vgpr(c, 0xff800000u);
   if (v < 0)
      return false;
   *out = Operand::temp(static_cast<uint32_t>(v), RegClass::VGPR);
   return true;
}

/* VOP3 float ALU 的 src0 槽在本硬件上不支持 inline 常量。闭源统计 (§1 全捕获 +
 * gpucomp 581 条 float ALU 无一 src0 inline, 常量全物化到 VGPR; 而整数
 * select/shift (v_cndmask_b32 27 处 / v_ashrrev_i32 20 处 / v_mbcnt 3 处) 允许
 * src0 inline)。故对 float ALU 若 src0 是 inline 常量, 先物化再引用。
 * 注意: 0x80(inline 0) 落 src0 对 VOP1 v_mov 同样非法 (phaseR 定谳), 故
 * imm_i32(0) 不在此物化 (由 materialize_zero_vgpr 走 v_mul_f32); 此处只处理
 * 非零 inline 常量 (imm_f32 0.5/1.0 等, v_mov_b32 src0=0xF0+ 合法)。 */
static bool materialize_src0_inline(Isel &c, Opcode op, Operand *src0)
{
   if (src0->kind != Operand::Kind::ImmI32 && src0->kind != Operand::Kind::ImmF32)
      return true;   /* 已是 VGPR/SGPR */
   if (src0->kind == Operand::Kind::ImmI32 && src0->index == 0)
      return true;   /* inline 0 由 materialize_zero_vgpr 处理 */

   switch (op) {
   case Opcode::v_add_f32:
   case Opcode::v_sub_f32:
   case Opcode::v_mul_f32:
   case Opcode::v_min_f32:
   case Opcode::v_max_f32:
   case Opcode::v_mac_f32:
   case Opcode::v_mad_f32:
   case Opcode::v_fma_f32:
   /* 单源 float ALU (G1/G2/G4 新增): 同族, src0 同样禁 inline 常量。 */
   case Opcode::v_sqrt_f32:
   case Opcode::v_rcp_f32:
   case Opcode::v_fract_f32:
   case Opcode::v_trunc_f32:
   case Opcode::v_ceil_f32:
   case Opcode::v_floor_f32:
   case Opcode::v_exp_f32:
   case Opcode::v_log_f32:
   case Opcode::v_rsq_f32:
   case Opcode::v_sin_f32:
   case Opcode::v_cos_f32:
      break;
   default:
      return true;   /* 整数/select/其它 op 允许 src0 inline */
   }

   uint32_t vidx;
   if (!c.alloc_vgpr(&vidx))
      return false;
   Instruction &mov = c.append(Opcode::v_mov_b32);
   mov.dst = Operand::temp(vidx, RegClass::VGPR);
   mov.src[0] = *src0;
   *src0 = Operand::temp(vidx, RegClass::VGPR);
   return true;
}

/* float ALU (VOP3) 的 src0 槽禁 inline 常量 (闭源统计 + phaseR 定谳: 0x80 落
 * src0 整波跳过)。单指令路径由 emit_alu 尾部统一调用 materialize_src0_inline;
 * 多指令序列 (fdiv/flrp/fpow) 在返回前必须显式调用本函数, 语义与尾部一致:
 * inline 0 → v_mul_f32 物化零; 其它 inline → v_mov_b32 物化到 VGPR; 非 inline
 * 常量已由 resolve_src 物化到 SGPR (VOP3 src0 允许 SGPR)。 */
static bool materialize_float_alu_src0(Isel &c, Operand *src0)
{
   if (src0->kind == Operand::Kind::ImmI32 && src0->index == 0u)
      return materialize_zero_vgpr(c, Operand::fixed(0, RegClass::VGPR), src0);
   return materialize_src0_inline(c, Opcode::v_mul_f32, src0);
}

/* Find the cached ValEntry (temp + register file) for `def`, or NULL. */
static const ValEntry *ctx_val(Isel &c, const nir_def *def)
{
   for (const ValEntry &v : c.vals)
      if (v.def == def)
         return &v;
   return nullptr;
}

/* Convert a cached ValEntry (plus a component offset, used for the width-4 tex
 * result) into a semantic Operand: a FIXED physical register when the value
 * lives in a hardware-ABI register (FS interp results v2/v3, MIMG result
 * v0..v3), an SSA Temp otherwise. */
static Operand val_entry_operand(const ValEntry &v, uint32_t comp = 0)
{
   uint32_t p = v.temp + comp;
   if (v.fixed)
      return Operand::fixed(p, v.reg_class);
   return Operand::temp(p, v.reg_class);
}

/* Emit s_mov_b32 m0, s9 (once) -- the interpolation parameter register.
 * 闭源 fs_text.bin dw[2] = 0xd400097c 读 s9 (slot109, 驱动置 0) 而非立即数 0
 * (0xd400807c); 两者语义等价 (s9=0), 但为逐字对齐闭源此处用 s9. */
static bool emit_m0_setup(Isel &c)
{
   if (c.m0_ready)
      return true;
   Instruction &ins = c.append(Opcode::s_mov_b32);
   ins.dst = Operand::special(SpecialReg::m0);
   ins.src[0] = Operand::fixed(9, RegClass::SGPR);   /* s9 = interp param (slot109) */
   c.m0_ready = true;
   return true;
}

/* G-MultiTex: 多纹理单元消费路径的开关（**默认关**）。
 *   unset / "0"  → 关闭：emit_tex 恒用 unit 0（既有单纹理字节零回归）
 *   "1"          → 开启：按 nir_tex 的 texture_index 装载该 unit 的 image/
 *                  sampler SRD，MIMG 的 srsrc/ssamp 指向该 unit 的 SRD 内容。
 * 供给侧（arena 里 unit i 的 SRD 落位）由 lg1xx_context.c 的
 * lg1xx_emit_tex_units_provision() 负责，其默认开（LG1XX_MULTITEX=0 关）。 */
static bool mt_units_policy()
{
   const char *s = getenv("LG1XX_MULTITEX_UNITS");
   return s && s[0] != '0';
}

/* 扫描**全部块**的 nir_tex，收集去重的 texture_index（升序）。
 * 必须在主遍历之前做：emit_tex_srd / MIMG 的发射形态取决于本 FS 是否多单元。 */
static void collect_fs_tex_units(Isel &c, nir_function_impl *impl)
{
   c.fs_tex_units.clear();
   nir_foreach_block(b, impl) {
      nir_foreach_instr(instr, b) {
         if (instr->type != nir_instr_type_tex)
            continue;
         uint32_t u = nir_instr_as_tex(instr)->texture_index;
         if (std::find(c.fs_tex_units.begin(), c.fs_tex_units.end(), u) ==
             c.fs_tex_units.end())
            c.fs_tex_units.push_back(u);
      }
   }
   std::sort(c.fs_tex_units.begin(), c.fs_tex_units.end());
   /* 唯一且为 unit 0 = 既有单纹理形态 → 保持旧路径（字节零回归）。
    * 唯一但非 0（只采样 unit 3 之类）也算多单元形态：旧路径会错采 unit 0。
    * 无纹理（size==0，如 sc_bump-poly）恒走旧路径。 */
   c.fs_multi_tex = mt_units_policy() && !c.fs_tex_units.empty() &&
                    !(c.fs_tex_units.size() == 1 && c.fs_tex_units[0] == 0);
}

/* G-MultiTex + T-VTF 合并后的**唯一** SRD 内容装载函数：同时承担「stage 感知」
 * 与「多 unit」两件事。image SRD 8dw / sampler SRD 4dw，均从描述符表指针
 * s[6:7] 装载到 Fixed 物理寄存器（不经 RA）。
 *
 *   FS (is_fs): 表指针 = slot106/107
 *       image   8dw @ 表 + 0x40*unit        -> s[8:15]
 *       sampler 4dw @ 表 + 0x40*unit + 0x30 -> s[0:3]
 *       unit 0 立即数 = 0x00 / 0x30 —— 闭源 fs_text.bin dw[3..6]，**字节逐字不变**。
 *       unit 1..N-1 复用同一对寄存器：发射序是「装载 unit i → s_waitcnt →
 *       4×MIMG → s_waitcnt」逐 unit 串行；MIMG 的 SGPR 操作数在 **issue 时**读走
 *       （硬件 in-order issue），4 条 MIMG 全部 issue 之后才发下一 unit 的
 *       s_load，故复用不会互相覆盖（落位表见 T-M 报告 §与 T-VTF 的合并）。
 *
 *   VS (T-VTF, 仅 LG1XX_VTF=1 可达): 表指针 = slot82/83 (VS s[6:7])
 *       image   8dw @ 表 + 0x200 -> s[24:31]
 *       sampler 4dw @ 表 + 0x230 -> s[16:19]
 *       闭源 phase9 `closed_vtf_on` 定谳的 VS 侧布局。VS 侧恒 unit 0（V1/V6
 *       MIMG 编号未取证；且 s[16:19]/s[24:31] 没有第二组空位给 unit1）。
 *
 * ⚠ VS 落位**必须**避开顶点取指序言 emit_buffer_load 写的 SGPR：attr0 的 VBO
 * SRD 进 s[0:3]、attr1 的进 s[4:7]、attr2 的进 s[8:11]（逐属性 s_load_dwordx4），
 * 而 MIMG 在取指之后执行 → 早装载的 SRD 会被覆盖成 VBO SRD。故 VS 侧
 * sampler → s[16:19]、image → s[24:31]（都在取指链之外，且 s[24:31] 高于
 * mask 对池基址 s18 的用途范围，RA 会因 Fixed dst 宽度整段保留）。
 * 两者都是 Fixed 物理寄存器 (不经 RA)，s_waitcnt 在 MIMG 前等 SRD 落地。 */
static bool emit_tex_srd(Isel &c, unsigned unit)
{
   const bool vs_vtf = c.vs_vtf_on;
   const uint32_t img_off = vs_vtf ? 0x200u : 0x40u * unit;
   const uint32_t smp_off = vs_vtf ? 0x230u : 0x40u * unit + 0x30u;
   const uint32_t img_base = vs_vtf ? 24u : 8u;
   const uint32_t smp_base = vs_vtf ? 16u : 0u;

   Instruction &ld8 = c.append(Opcode::s_load_dwordx8);
   ld8.dst = Operand::fixed(img_base, RegClass::SGPR); /* image SRD 8dw */
   ld8.src[0] = Operand::fixed(6, RegClass::SGPR);     /* 描述符表指针 s[6:7] */
   ld8.aux[0] = img_off;

   Instruction &ld4 = c.append(Opcode::s_load_dwordx4);
   ld4.dst = Operand::fixed(smp_base, RegClass::SGPR); /* sampler SRD 4dw */
   ld4.src[0] = Operand::fixed(6, RegClass::SGPR);
   ld4.aux[0] = smp_off;
   return true;
}

/* unit 0 的一次性装载（FS 纹理 prologue / VS-VTF prologue）：idempotent，
 * 字节与 T-M / T-VTF 之前逐字相同（FS 立即数 0x00/0x30、VS 0x200/0x230）。 */
static bool emit_fs_srd(Isel &c)
{
   if (c.fs_srd_ready)
      return true;
   if (!emit_tex_srd(c, 0))
      return false;
   c.fs_srd_ready = true;
   return true;
}

/* ==================== D1 (2026-09-10): FS 的 flat load_input ====================
 *
 * 病灶：Mesa 的 nir_opt_varyings（gl_nir_link_glsl 内，gl_nir_linker.c:72/1554）
 * 把「生产者 store 值非 divergent」的 varying 标成 convergent
 * (nir_opt_varyings.c:1737-1744)，并按「convergent 组」打包成 **flat 槽**
 * (nir_opt_varyings.c:425)，FS 侧因此收到 `nir_intrinsic_load_input`
 * （非插值/flat）而不是 `load_interpolated_input`。本驱动的 nir_options 全零
 * (lg1xx_screen.c:707)，既没有 `nir_io_always_interpolate_convergent_fs_inputs`
 * (Asahi 用它把 convergent 输入保持为插值) 也没有
 * `nir_io_mix_convergent_flat_with_interpolated` (radeonsi 用)，于是命中
 * 默认行为 = 提升为 flat。
 *
 * isel 侧的分派**不区分 stage**：`load_input` 一律走 `emit_buffer_load()`
 * （VS 顶点取指 prologue），见 resolve_vgpr_operand() 与 select_block() 两处
 * 调用点 ⇒ FS 里出现 `s_load_dwordx4 s[0:3], s[8:9]` + `v_add_u32 v0, v0, s10`
 * + `buffer_load_format_xy v0, s[0:3], v0`（VADDR=v0 在 FS 里是重心坐标 I，
 * 不是顶点索引；描述符 s[8:9] 在 FS 里未定义）—— 闭源同一 FS **0 条 MUBUF**。
 *
 * 闭源机制（`tools/isa/fuzz_diff/golden/captured_v2/glmark2__bump-normals-tangent.frag.fs.bin`，
 * 178 dw / 0 MUBUF / 0 interp_mov / 14 对 p1+p2）：该 flat 槽用
 * `v_interp_p1_f32/v_interp_p2_f32 attr=4 chan=0,1` 读（与其它插值输入同款）。
 * 这与 AMD 参考实现一致：ACO 的 emit_interp_instr 在 GFX6-10 对**所有** FS 输入
 * 都用 v_interp_p1/p2（插值模式由硬件状态决定，见
 * refs/.../src/amd/compiler/instruction_selection/aco_isel_helpers.cpp:437-479；
 * radeonsi 的 si_shader_info.c:152 亦注「flat 与非 flat 可同时出现」）。
 * 语义上也成立：convergent 的值在整个图元内相同 ⇒ 插值结果 = flat 结果。
 *
 * 旋钮 LG1XX_FS_FLAT_INTERP（默认未设 = 现行为逐字节不变）：
 *   =1      → FS 的 flat load_input 走 emit_interp()（p1/p2，attr=base/chan=component）
 *   =reject → 显式拒绝（唯一 trace 标签 + 编译失败），禁止静默出错码
 *   未设/0  → 旧行为（顶点取指）+ 唯一 trace 标签（禁止静默）
 * VS 路径完全不受影响（load_input 仍走 emit_buffer_load，字节不变）。 */
enum lg1xx_fs_flat_mode {
   LG1XX_FS_FLAT_LEGACY = 0,   /* 未设/0: 旧行为 + trace 标签 */
   LG1XX_FS_FLAT_INTERP,       /* =1: p1/p2 插值 */
   LG1XX_FS_FLAT_REJECT,       /* =reject: 显式拒绝 */
};

static enum lg1xx_fs_flat_mode lg1xx_fs_flat_mode(void)
{
   const char *v = std::getenv("LG1XX_FS_FLAT_INTERP");
   /* RECON-SRC-DEFAULTS (frozen #27 T-FS-FLAT-INTERP-DEFAULT): unset/empty => INTERP. */
   if (!v || !v[0])
      return LG1XX_FS_FLAT_INTERP; /* T-FS-FLAT-INTERP-DEFAULT */
   if (v[0] == '0')
      return LG1XX_FS_FLAT_LEGACY; /* T-FS-FLAT-INTERP-DEFAULT: explicit 0 = escape valve */
   if (!std::strcmp(v, "reject"))
      return LG1XX_FS_FLAT_REJECT;
   return LG1XX_FS_FLAT_INTERP;
}

/* Resolve coordinate channel `comp` of `def` down to the load_interpolated_input
 * def that actually produces it, following the vecN / mov pack ALUs.  This is
 * what the pre-pass below uses to register tex-coord interps: the real GLSL
 * packed-varying FS feeds nir_tex a coord that, after nir_lower_io_to_scalar,
 * is `vec2 (vec3(uv.x, uv.y, diffuse)).xy` — the vec2's sources are the *vec3
 * pack* def, not the load_interpolated_input defs, so a single-level
 * `coord->src[i].ssa` walk stops one level short and never equals an interp def.
 * Mirrors resolve_vgpr_operand's vecN lowering (comp -> src[comp].swizzle[0]).
 * Returns NULL when the channel does not resolve to an interp (constant, an
 * ALU result, or the diffuse interp). */
static const nir_def *resolve_interp_def(const nir_def *def, unsigned comp)
{
   if (!def)
      return NULL;

   const nir_instr *instr = nir_def_instr(def);
   if (!instr)
      return NULL;

   if (instr->type == nir_instr_type_intrinsic) {
      const nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
      /* D1: FS 的 flat load_input (nir_opt_varyings 提升出的 convergent 变元)
       * 在 LG1XX_FS_FLAT_INTERP=1 下也走 p1/p2，故与 interp 一样可当纹理坐标
       * 识别（决定 eager p1 还是延迟到 MIMG 之后）。未开门控时它不会被
       * emit_interp 消费，登记与否都不影响产物字节。 */
      if (intr->intrinsic == nir_intrinsic_load_interpolated_input ||
          (intr->intrinsic == nir_intrinsic_load_input &&
           lg1xx_fs_flat_mode() == LG1XX_FS_FLAT_INTERP))
         return def;
      return NULL;
   }

   if (instr->type != nir_instr_type_alu)
      return NULL;

   const nir_alu_instr *alu = nir_instr_as_alu(instr);
   if (alu->op >= nir_op_vec2 && alu->op <= nir_op_vec4) {
      /* vecN: output channel comp == src[comp] (its swizzle[0] picks the source
       * component). */
      if (comp >= nir_op_infos[alu->op].num_inputs)
         return NULL;
      const nir_alu_src *src = &alu->src[comp];
      return resolve_interp_def(src->src.ssa, src->swizzle[0]);
   }
   if (alu->op == nir_op_mov) {
      /* mov: output channel comp == src[0].swizzle[comp]. */
      if (comp >= 4)
         return NULL;
      const nir_alu_src *src = &alu->src[0];
      return resolve_interp_def(src->src.ssa, src->swizzle[comp]);
   }
   return NULL;
}

/* True if `def` is one of the FS texture-coordinate interps (consumed by nir_tex). */
static bool is_tex_coord(Isel &c, const nir_def *def)
{
   for (const nir_def *d : c.tex_coord_defs)
      if (d == def)
         return true;
   return false;
}

/* Emit p2 for pending interps whose p1 has already been emitted (all p1 before
 * all p2, 闭源 p1u,p1v,p2u,p2v).  Fully-deferred interps (p1 not yet emitted)
 * are left in place for a later consumer. */
static bool flush_interp_p2(Isel &c)
{
   for (auto it = c.pending_interps.begin(); it != c.pending_interps.end();) {
      if (!it->p1_emitted) {
         ++it;
         continue;
      }
      Instruction &p2 = c.append(Opcode::interp_p2);
      p2.dst = Operand::fixed(it->phys, RegClass::VGPR);
      p2.aux[0] = it->attr;
      p2.aux[1] = it->chan;
      p2.aux[2] = 1;   /* slot 1 = p20 = J 重心坐标 */
      it = c.pending_interps.erase(it);
   }
   return true;
}

/* Emit the barycentric interpolation pair for a load_interpolated_input (FS)
 * intrinsic: v_interp_p1 (I 重心坐标, slot=0=p10) + v_interp_p2 (J 重心坐标,
 * slot=1=p20), both writing the SAME dst (p2 accumulates).  闭源 fs_text.bin
 * 定谳 B: p1/p2 (0xDC/0xDD) 才是重心插值, 不是 interp_mov (0xDE raw).
 *
 * Texture-coord interps emit p1 eagerly (all p1 before all p2); non-texture
 * interps in a textured FS (diffuse) are FULLY deferred to after the WQM
 * epilogue + MIMG (3attr FS 插值病灶 B), landing on v0 (闭源 dc020000). */
static bool emit_interp(Isel &c, const nir_intrinsic_instr *intr)
{
   /* D1 同类 stage 混淆审查：interp 是 FS-only 指令（读重心坐标 v0/v1 + m0）。
    * 合法 NIR 里 VS 不会出现 load_interpolated_input；这里显式守卫，避免将来
    * 非法 NIR 静默产生错误码（对既有语料零字节影响）。 */
   if (!c.is_fs)
      return false;

   uint32_t attr = nir_intrinsic_base(intr);
   uint32_t chan = nir_intrinsic_component(intr);
   uint32_t phys;
   /* D1: FS 的 flat load_input（nir_opt_varyings 提升出的 convergent 变元）走
    * eager p1/p2，不进 deferred 路径 —— deferred 的结果共用 v0 且 p1 只在
    * load_interpolated_input 的消费点补发，对 flat load 不成立。闭源同一 FS 的
    * attr4 插值也排在最前（p1 dw7-8 / p2 dw9-10，早于 MIMG）。 */
   const bool is_flat_load = intr->intrinsic == nir_intrinsic_load_input;
   const bool deferred =
      c.fs_has_tex && !is_tex_coord(c, &intr->def) && !is_flat_load;

   if (emit_m0_setup(c) == false)
      return false;

   /* keep attr/chan within the 8-bit (attr<<2|chan) field */
   if (attr > 63 || chan > 3)
      return false;

   if (deferred) {
      /* 延迟插值结果落 v0 (MIMG byte1=2 后 v0/v1 空闲, 闭源 dc020000). */
      phys = 0;
   } else {
      /* v0 = I / v1 = J 是 FS 隐式重心坐标硬件输入 (LG110 interp p10/p20 读取的
       * 源), 插值结果固定从 v2 起 (闭源 fs_text.bin 结果落 v2/v3). 用 Fixed 物理
       * 寄存器 + v0/v1 由 exp 的 Fixed src[0..1] 预着色, 使 liveness RA 不会把
       * interp v 分到非相邻寄存器 (修复 36dw 报告 §4.2.3 的 RA 建模缺口). */
      if (c.next_vgpr < 2)
         c.next_vgpr = 2;
      phys = c.next_vgpr++;
      if (phys >= kMaxRegs) {
         fprintf(stderr, "lg1xx aco: spill unsupported\n");
         return false;
      }
   }

   c.pending_interps.push_back({ &intr->def, attr, chan, phys, !deferred });
   c.vals.push_back({ &intr->def, phys, RegClass::VGPR, true });

   if (!deferred) {
      Instruction &p1 = c.append(Opcode::interp_p1);
      p1.dst = Operand::fixed(phys, RegClass::VGPR);
      p1.aux[0] = attr;
      p1.aux[1] = chan;
      p1.aux[2] = 0;   /* slot 0 = p10 = I 重心坐标 */
   }
   return true;
}

/* D4 判别旋钮 (env-gated, 默认未设 = 现行为逐字节不变):
 * LG1XX_TEST_D4_SINGLE_FETCH=1 时, N>=2 VS 只发 attr0 取指 (1 条 buffer_load),
 * attr1..N-1 输入不消费 (其 vbase 固定寄存器仍被下游 exp 读取, 但无取指写入,
 * 值无定义)。其余管线状态 (num_attrs=2 呈现 / initiator / VBO 绑定 / 元素数 /
 * SRD 落位) 由 lg1xx_state.c / lg1xx_context.c / lg1xx_arena.c 呈现, 本旋钮不
 * 触碰 —— 保证判别 D4 的「IB 仍按 2attr、VS 只 1 条取指」语义。 */
static bool lg1xx_test_d4_single_fetch(void)
{
   const char *v = std::getenv("LG1XX_TEST_D4_SINGLE_FETCH");
   return v && v[0] && v[0] != '0';
}

/* 顶点属性取指 format: 逻辑分量数 → MUBUF format opcode。
 * 闭源实证 (fuzz_diff/golden/closed_ops.json + golden/probe_ir.py 的
 * mem_fload_format_{x,xy,xyz,xyzw} 探针, IR 直采 .text):
 *   1 → buffer_load_format_x(0x00) / 2 → xy(0x01) / 3 → xyzw(0x03) /
 *   4 → xyzw(0x03)
 * 3 分量用 xyzw 是闭源 3attr golden 的 padding 行为 (W→1.0 占位, 被下一属性
 * 覆盖); format_xyz(0x02) 闭源不产, 禁止臆造。旧代码 `comps==3 ? xyzw : xy`
 * 把 vec4 与 float 属性都按 xy 取指 (fuzz_diff L3-fetch-format ×7)。
 * [2026-09-09] 该完整映射只在**已知 src_format**时生效；无 src_format（create 版
 * VS / 合成 NIR / 未知格式）走 conservative 分支（见下），使 create 版与真机基线
 * 逐字节一致（m3q 潜伏项）。 */
static Opcode buffer_load_format_for_comps(uint32_t ncomp, bool conservative)
{
   if (conservative) {
      /* 无 src_format (create 版 VS / 合成 NIR / 未知 pipe_format): 保守映射。
       * maxcomp 只在 ==4 时歧义 —— st/mesa 把 vec2/vec3 输入的 NIR component
       * 填充到 3（maxcomp=4）；1/2/3 都是精确值。故：
       *   1 → x     (闭源 probe_ir mem_fload_format_x)
       *   2 → xy    (vec2)
       *   3 → xyzw  (闭源 3attr golden)
       *   4 → xy    (保守：vec2/vec4 都不得发 xyzw，否则 create 版对 m3q 的 vec2
       *              属性发 xyzw、vgprs 9→12 → 几何退化；
       *              见 lg1xx_context.c:4043-4048 潜伏点)
       * 与「vec4 支持」之前的字节逐字等价 (ncomp==4 时旧代码即 xy)。 */
      switch (ncomp) {
      case 1:  return Opcode::buffer_load_format_x;
      case 3:  return Opcode::buffer_load_format_xyzw;
      case 2:  /* fallthrough */
      default: return Opcode::buffer_load_format_xy;
      }
   }
   switch (ncomp) {
   case 1:  return Opcode::buffer_load_format_x;
   case 2:  return Opcode::buffer_load_format_xy;
   case 3:  /* fallthrough: 闭源 vec3 → xyzw (w=1.0 padding) */
   case 4:  return Opcode::buffer_load_format_xyzw;
   default: return Opcode::buffer_load_format_xy;   /* 未知: 保守 xy (旧行为) */
   }
}

/* 取指实际写入的连续 VGPR 数 (与上面 format 一一对应: x=1 / xy=2 / xyzw=4)。
 * 用于 VADDR 重叠判定 —— 注意 vec3 的「逻辑分量数」是 3 但实际占 4 个寄存器。 */
static uint32_t buffer_load_format_width(uint32_t ncomp, bool conservative)
{
   if (conservative) {
      switch (ncomp) {
      case 1:  return 1u;
      case 3:  return 4u;
      default: return 2u;   /* 2 = xy；4 = 保守 xy */
      }
   }
   switch (ncomp) {
   case 1:  return 1u;
   case 2:  return 2u;
   case 3:  /* fallthrough */
   case 4:  return 4u;
   default: return 2u;
   }
}

/* Emit the VS vertex-fetch (load_input) as the h15 pattern
 * (SGPR映射与DRAW语义.md §1.3):
 *   s_load_dwordx4 s[0:3], s[8:9], 0     ; load the VBO SRD (4 SGPRs) once
 *   s_waitcnt                            ; wait for the SRD
 *   v_add_u32 v0, v0, s10                ; vertex index = id + offset
 *   buffer_load_format_xyzw vN, s[0:3], 0  ; fetch the attribute vec4
 *   s_waitcnt                            ; wait for the vertex data
 *
 * Register ABI (hardware / driver user-SGPR convention, fixed physical
 * registers -- the closed-source layout from SGPR映射与DRAW语义.md §2.1):
 *   v0       = vertex ID (hardware input, FIXED).
 *   s[8:9]   = VBO SRD descriptor pointer (64-bit live-in, FIXED; the SMEM
 *              base is a pair -- src_width reserves both s8 and s9).
 *   s[0:3]   = loaded SRD (s_load_dwordx4 writes 4 SGPRs into the first free
 *              run, which is s[0:3] because s8/s9/s10 are pre-colored).
 *   s10      = vertex offset (live-in, FIXED; added to the vertex ID).
 *
 * The fixed registers are pre-colored in lg1xx_aco_ra.cpp so the linear-scan
 * RA cannot reuse them.  SEMANTIC equivalence to h15: the register layout and
 * instruction sequence match; the only byte-level differences are the
 * encoder's VOP3 flags bit7 and MUBUF format opcode (owned by lg1xx_encoder.c,
 * out of this task's file scope). */
/* T-V0-PROBE: v0 直证仪器（默认关）。
 * T-V0-PROBE: 未设 LG1XX_V0_PROBE / "" / "0" ⇒ 关，产物逐字节不变。
 * T-V0-PROBE: MODE=mask ⇒ V2（索引化 store，读回整块 BO 得 索引→v0 数组）；
 * T-V0-PROBE: 未设/scalar ⇒ V1（idxen=0 单值采样）。 */
static bool lg1xx_v0_probe_on(void) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   const char *v = std::getenv("LG1XX_V0_PROBE"); /* T-V0-PROBE */
   return v && v[0] && std::strcmp(v, "0") != 0; /* T-V0-PROBE */
} /* T-V0-PROBE */

/* T-V0-PROBE: 探针 BO 内偏移（0..255，MUBUF offset 立即数；V1 用）。 */
static uint32_t lg1xx_v0_probe_off(void) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   const char *v = std::getenv("LG1XX_V0_PROBE_OFF"); /* T-V0-PROBE */
   return (v && v[0]) ? (uint32_t)(std::strtoul(v, nullptr, 0) & 0xffu) : 0u; /* T-V0-PROBE */
} /* T-V0-PROBE */

/* T-V0-PROBE: V2 掩码模式开关（仅字面量 "mask"）。 */
static bool lg1xx_v0_probe_mask(void) /* T-V0-PROBE */
{ /* T-V0-PROBE */
   const char *v = std::getenv("LG1XX_V0_PROBE_MODE"); /* T-V0-PROBE */
   return v && std::strcmp(v, "mask") == 0; /* T-V0-PROBE */
} /* T-V0-PROBE */

static bool emit_buffer_load(Isel &c, const nir_intrinsic_instr *intr)
{
   uint32_t base = nir_intrinsic_base(intr);
   uint32_t comp = nir_intrinsic_component(intr);

   if (!c.vs_fetch_ready) {
      /* T-V0-PROBE (默认关): 在任何可能写 v0 的指令之前把 v0 落到探针 BO。
       * T-V0-PROBE: 探针 SRD 由驱动写在 arena 的 C 基址 +0x30; 这里用 FIXED
       * T-V0-PROBE: s[16:19] 载入 (RA 会登记进 fixed_sgpr, 不与 Temp 冲突)。
       * T-V0-PROBE: V1(scalar): idxen=0 ⇒ 地址 = base + off, 与 v0 无关, 单值采样。
       * T-V0-PROBE: V2(mask): vaddr = v0 & 0x3FF, idxen=1, SRD stride=4 ⇒
       * T-V0-PROBE:   地址 = base + (v0&0x3FF)*4 ∈ base+[0,0xFFC] (有界, 不 fault),
       * T-V0-PROBE:   数据 = v0 ⇒ 读回整块 BO 得「索引→v0」稀疏数组。 */
      if (c.vs_v0_probe) { /* T-V0-PROBE */
         Instruction &pld = c.append(Opcode::s_load_dwordx4); /* T-V0-PROBE */
         pld.dst = Operand::fixed(16, RegClass::SGPR); /* T-V0-PROBE */
         pld.src[0] = Operand::fixed(8, RegClass::SGPR); /* T-V0-PROBE */
         pld.aux[0] = 0x30; /* T-V0-PROBE */
         Instruction &pwc = c.append(Opcode::s_waitcnt); /* T-V0-PROBE */
         pwc.aux[0] = 0; /* T-V0-PROBE */
         if (c.vs_v0_probe_mask) { /* T-V0-PROBE */
            int kc = materialize_const_vgpr(c, 0x3FFu); /* v0 & 0x3FF */ /* T-V0-PROBE */
            uint32_t vi = 0; /* T-V0-PROBE */
            if (kc < 0 || !c.alloc_vgpr(&vi)) /* T-V0-PROBE */
               return false; /* T-V0-PROBE */
            Instruction &pand = c.append(Opcode::v_and_b32); /* T-V0-PROBE */
            pand.dst = Operand::temp(vi, RegClass::VGPR); /* T-V0-PROBE */
            pand.src[0] = Operand::temp((uint32_t)kc, RegClass::VGPR); /* T-V0-PROBE */
            pand.src[1] = Operand::fixed(0, RegClass::VGPR); /* T-V0-PROBE */
            Instruction &pst = c.append(Opcode::buffer_store_format_x); /* T-V0-PROBE */
            pst.dst = Operand::none(); /* T-V0-PROBE */
            pst.src[0] = Operand::fixed(0, RegClass::VGPR);  /* vdata = v0 */ /* T-V0-PROBE */
            pst.src[1] = Operand::fixed(16, RegClass::SGPR); /* srsrc = 探针 SRD */ /* T-V0-PROBE */
            pst.src[2] = Operand::temp(vi, RegClass::VGPR);  /* vaddr = v0&0x3FF */ /* T-V0-PROBE */
            pst.aux[0] = 0; /* T-V0-PROBE */
         } else { /* T-V0-PROBE */
            Instruction &pst = c.append(Opcode::buffer_store_dword); /* T-V0-PROBE */
            pst.dst = Operand::none(); /* T-V0-PROBE */
            pst.src[0] = Operand::fixed(0, RegClass::VGPR);  /* vdata = v0 */ /* T-V0-PROBE */
            pst.src[1] = Operand::fixed(16, RegClass::SGPR); /* srsrc = 探针 SRD */ /* T-V0-PROBE */
            pst.src[2] = Operand::fixed(0, RegClass::VGPR);  /* vaddr (idxen=0 忽略) */ /* T-V0-PROBE */
            pst.aux[0] = lg1xx_v0_probe_off(); /* T-V0-PROBE */
         } /* T-V0-PROBE */
         Instruction &pwc2 = c.append(Opcode::s_waitcnt); /* T-V0-PROBE */
         pwc2.aux[0] = 0; /* T-V0-PROBE */
      } /* T-V0-PROBE */
      if (c.vs_attr_bases.size() <= 1) {
         /* N=1: 单属性取指路径 —— 与多属性改动前逐字一致 (硬回归红线: m3q
          * 默认 computed / DRAW1/DRAW2 复刻 / e7 单测必须字节不变)。
          * 闭源 vs_text.bin 顶点取指 (Fixed 物理寄存器 + 预着色):
          *   s_load_dwordx4 s[0:3], s[8:9], 0   ; SRD -> FIXED s[0:3]
          *   v_add_u32 v0, v0, s10              ; v0 = 顶点 id + offset (FIXED v0/s10)
          *   s_waitcnt                          ; 等 SRD 落地 (闭源 dw[6])
          *   buffer_load_format_{xyzw|xy} v0, s[0:3], 0 ; vec3=xyzw / vec2=xy (FIXED)
          *   s_waitcnt                          ; 等顶点数据落地 */
         Instruction &ld = c.append(Opcode::s_load_dwordx4);
         ld.dst = Operand::fixed(0, RegClass::SGPR);    /* SRD -> s[0:3] */
         ld.src[0] = Operand::fixed(8, RegClass::SGPR); /* sbase = s[8:9] (pair) */
         ld.aux[0] = 0;

         Instruction &add = c.append(Opcode::v_add_u32);
         add.dst = Operand::fixed(0, RegClass::VGPR);     /* v0 = 顶点 id (+offset) */
         add.src[0] = Operand::fixed(0, RegClass::VGPR);
         add.src[1] = Operand::fixed(10, RegClass::SGPR); /* s10 = 顶点偏移 */

         Instruction &wc1 = c.append(Opcode::s_waitcnt);
         wc1.aux[0] = 0;   /* 等 SRD 落地 (0xe000000c) */

         /* 取指 format 镜像 N>=2 路径 (:431-433): 单属性按 vs_attr_comps[0]
          * 选 xyzw(vec3=3)/xy(vec2=2)。旧代码硬编码 format_xy 把单 vec3 属性
          * 当 vec2 取指、pos.z 永不装载 (pos3_tri 预检实锤, 病灶 C)。 */
         Instruction &ins = c.append(buffer_load_format_for_comps(
            c.vs_attr_comps[0], c.vs_attr_conservative[0] != 0));
         ins.dst = Operand::fixed(0, RegClass::VGPR);     /* vdata 基址 = v0 */
         ins.src[0] = Operand::fixed(0, RegClass::VGPR);  /* vdata = v0 (顶点 id, 被数据覆盖) */
         ins.src[1] = Operand::fixed(0, RegClass::SGPR);  /* srsrc = s[0:3] (已装载 SRD) */
         ins.src[2] = Operand::fixed(0, RegClass::VGPR);  /* VADDR = v0 (顶点 id, 单属性无独立索引) */
         ins.aux[0] = 0;                                  /* offset (byte1); format flag 见 encoder */

         Instruction &wc2 = c.append(Opcode::s_waitcnt);
         wc2.aux[0] = 0;   /* 等顶点数据 (闭源 dw[9]) */
      } else {
         /* N>=2: 逐属性取指 prologue (2attr vec2, 方案 C 镜像闭源 desktop 布局)。
          *
          * 每属性一条 buffer_load_format_xy。方案 C (定谳): 单描述符链 —— 所有
          * 属性的 SRD 都经同一条链 s[8:9](slot84/85=DESC_C) 取指, attr0 在链内
          * +0、attr1 在链内 +0x10 (attr2 +0x20, ...), 与闭源「单链 + 2 SRD 基址
          * 区分属性」同构; 0x1800/0x2c00 (DESC_B) 空置全零, 不再被 shader 读。
          * 字节级镜像闭源 desktop 20dw VS 的寄存器布局 (Q1(b)/Q3 定谳):
          *   s_load_dwordx4 s[0:3], s[8:9], 0      ; attr0 SRD -> s[0:3]
          *   s_load_dwordx4 s[4:7], s[8:9], 0x10   ; attr1 SRD -> s[4:7] (不串行复用 s[0:3])
          *   v_add_u32 v2, v0, s10                 ; 顶点索引只算一次 -> v2 (attr1 vdata 复用)
          *   s_waitcnt
          *   buffer_load_format_xy v0, s[0:3], 2   ; attr0 (srsrc=s[0:3], soffset=2)
          *   buffer_load_format_xy v2, s[4:7], 2   ; attr1 (srsrc=s[4:7], soffset=2)
          *   s_waitcnt
          * 两条 s_load 并行、dst 不重叠, 一次 waitcnt 后连续两条 buffer_load;
          * 无串行复用 s[0:3]、无 index-copy (v_add dst=v2 直接复用)。
          * soffset=2 = 闭源 2attr byte0=0x02 (语义存疑待真机二分, 规格 Q5)。 */

         /* D4 判别旋钮: 只发 attr0 取指 (跳过 attr1..N-1 取指)。
          * 默认未设 = false, 现行为逐字节不变。 */
         const bool d4_single = lg1xx_test_d4_single_fetch();

         /* attr0 SRD -> s[0:3] (s[8:9] = slot84/85) */
         Instruction &ld0 = c.append(Opcode::s_load_dwordx4);
         ld0.dst = Operand::fixed(0, RegClass::SGPR);
         ld0.src[0] = Operand::fixed(8, RegClass::SGPR);
         ld0.aux[0] = 0;

         /* attr1..N-1 SRD 分两段: 不覆盖 s10 (srd != 8) 的 s_load 在 v_add 之前
          * (与 attr0 并行, dst 不重叠); 覆盖 s10 的 (attr2 -> s[8:11]) 排到 v_add
          * 之后 —— 否则 attr2 的 SRD 会覆盖顶点偏移 s10, 使 v_add 读到垃圾索引。
          * D4 单取指时跳过整段 (attr1..N-1 不取指)。 */
         if (!d4_single) {
            for (size_t a = 1; a < c.vs_attr_bases.size(); a++) {
               if (c.vs_attr_srd[a] == 8)
                  continue;   /* 复用 sbase 的 SRD 对推迟到 v_add 之后 */
               Instruction &ld = c.append(Opcode::s_load_dwordx4);
               ld.dst = Operand::fixed(c.vs_attr_srd[a], RegClass::SGPR);
               ld.src[0] = Operand::fixed(8, RegClass::SGPR); /* 同 s[8:9] 单链 */
               ld.aux[0] = 0x10 * (uint32_t)a;               /* attr1 +0x10 */
            }
         }

         /* 顶点索引物化一次到独立 VADDR 寄存器 (贴闭源 golden): 2×vec2 绿路径
          * 复用 attr1 vbase (v2, 字节零回归), 首属性 vec3 用显式 v7 (闭源 attr3
          * golden, 且避免 vbase[1]=v3 被 pos.w 覆盖)。必须在任何写 s[8:11] 的
          * s_load 之前 (读 s10), 保证顶点偏移不被 SRD 覆盖。 */
         uint32_t vaddr = c.vs_attr_vaddr;   /* 预扫描定夺 (见 vs_attr_vaddr) */
         Instruction &add = c.append(Opcode::v_add_u32);
         add.dst = Operand::fixed(vaddr, RegClass::VGPR);
         add.src[0] = Operand::fixed(0, RegClass::VGPR);
         add.src[1] = Operand::fixed(10, RegClass::SGPR);

         /* 覆盖 s10 的 SRD 对 (attr2 -> s[8:11]) 现在才发: sbase 已用完、s10 已消费。 */
         if (!d4_single) {
            for (size_t a = 1; a < c.vs_attr_bases.size(); a++) {
               if (c.vs_attr_srd[a] != 8)
                  continue;
               Instruction &ld = c.append(Opcode::s_load_dwordx4);
               ld.dst = Operand::fixed(c.vs_attr_srd[a], RegClass::SGPR);
               ld.src[0] = Operand::fixed(8, RegClass::SGPR);
               ld.aux[0] = 0x10 * (uint32_t)a;
            }
         }

         Instruction &wc0 = c.append(Opcode::s_waitcnt);
         wc0.aux[0] = 0;   /* 等 SRD 落地 */

         /* 取指串行化 (phaseJ 定谳, 贴闭源 nouniform golden): 某属性用 format_xyzw
          * 写 4 VGPR 但 vbase 按逻辑分量步进 3 时, w 占位与下一属性目标重叠 (WAW),
          * 须每条 load 后 s_waitcnt 串行化, 否则 3attr 零写入 / 2attr uv 渐变偏移。
          * 判据泛化为「任一相邻属性 dest 区间重叠」(vec3 后接任意属性 / vec4 后接
          * vec3 等), 无重叠时保持仅末尾一条 waitcnt (2×vec2 绿路径零回归)。 */
         bool serialize = false;
         for (size_t a = 0; a + 1 < c.vs_attr_comps.size(); a++) {
            uint32_t w = buffer_load_format_width(c.vs_attr_comps[a],
                                                 c.vs_attr_conservative[a] != 0);
            if (c.vs_attr_vbase[a] + w > c.vs_attr_vbase[a + 1])
               serialize = true;
         }

         Instruction &bf0 = c.append(buffer_load_format_for_comps(
            c.vs_attr_comps[0], c.vs_attr_conservative[0] != 0));
         bf0.dst = Operand::fixed(0, RegClass::VGPR);
         bf0.src[0] = Operand::fixed(0, RegClass::VGPR);  /* vdata = v0 (原始顶点 id) */
         bf0.src[1] = Operand::fixed(0, RegClass::SGPR);  /* srsrc = s[0:3] */
         bf0.src[2] = Operand::fixed(vaddr, RegClass::VGPR); /* VADDR = 独立索引 (v2/v7) */
         bf0.aux[0] = 0;
         if (serialize) {
            Instruction &wc = c.append(Opcode::s_waitcnt);
            wc.aux[0] = 0;   /* 每条 load 后串行化 (贴闭源) */
         }

         /* attr1..N-1: 取指到各自 vbase (attr1 vdata=vbase[1] = v_add 结果)。
          * D4 单取指时跳过整段。 */
         if (!d4_single) {
            for (size_t a = 1; a < c.vs_attr_bases.size(); a++) {
               uint32_t vb = c.vs_attr_vbase[a];

               Instruction &bf = c.append(buffer_load_format_for_comps(
                  c.vs_attr_comps[a], c.vs_attr_conservative[a] != 0));
               bf.dst = Operand::fixed(vb, RegClass::VGPR);
               bf.src[0] = Operand::fixed(vb, RegClass::VGPR);  /* vdata = vb (目标, 非索引) */
               bf.src[1] = Operand::fixed(c.vs_attr_srd[a], RegClass::SGPR); /* attr1 s[4:7], attr2 s[12:15] */
               bf.src[2] = Operand::fixed(vaddr, RegClass::VGPR); /* VADDR = 独立索引 (v2/v7) */
               bf.aux[0] = 0;
               if (serialize) {
                  Instruction &wc = c.append(Opcode::s_waitcnt);
                  wc.aux[0] = 0;
               }
            }
         }

         if (!serialize) {
            Instruction &wc1 = c.append(Opcode::s_waitcnt);
            wc1.aux[0] = 0;   /* 2×vec2 绿路径: 仅末尾一条 waitcnt (零回归) */
         }
      }

      c.vs_fetch_ready = true;
   }

   /* 取指结果硬件写 FIXED 连续 VGPR; load_input (base,comp) -> attr_vbase+comp
    * (Fixed, 预着色, 不经 RA 分配 Temp, 消除与 ALU temp 的相撞). 单属性时
    * attr_vbase==0, 退化为 v0+comp 与改动前逐字一致。 */
   {
      int vb = c.vs_attr_vbase_of(base);
      if (vb < 0)
         vb = 0;   /* fallback (不应发生: base 已预扫描) */
      c.vals.push_back({ &intr->def, (uint32_t)vb + comp, RegClass::VGPR, true });
   }
   return true;
}

/* uniform 值装载：s_load_dwordx4 s[X:X+3], s[4:5], base*16 (裸 VA 直读)。
 * sbase = FIXED s[4:5] = 用户数据槽 80/81 = const-buffer VA (驱动侧 lg1xx_fill_const
 * 发射)。非 packed 驱动 (未设 PIPE_CAP_PACKED_UNIFORMS) 下 load_uniform base 单位为
 * vec4 (16B) → byte_off = base*16 (st_glsl_to_nir.cpp:160-168)。写 4 SGPR 覆盖
 * 最多 4 分量 (vec3 u_light 的 w 为 padding)。落点用 SGPR Temp，由 liveness RA
 * 避让 FIXED live-in (s[4:5]/s[8:9]/s10/各属性 SRD 对)。 */
/* T-UNIFORM-OFFSET-FIX: load_uniform 的「变量内访问偏移」(intr->src[0]) 采集修复
 * T-UNIFORM-OFFSET-FIX: （默认关）。关 (未设/0) ⇒ byte_off = base*16，与修复前逐字节
 * T-UNIFORM-OFFSET-FIX: 相同；开 ⇒ byte_off = (base + src[0])*16（src[0] 与 base 同为
 * T-UNIFORM-OFFSET-FIX: vec4 单位）。依据：nir_intrinsics.py:1316-1325 (load_uniform 取
 * T-UNIFORM-OFFSET-FIX: base + offset 源)；离线 NIR 实测 u_mvp 四列 base=0 + src=0/1/2/3
 * T-UNIFORM-OFFSET-FIX: ⇒ 字节 0x00/0x10/0x20/0x30（修复前四条 imm 全 0）。 */
static bool /* T-UNIFORM-OFFSET-FIX */
lg1xx_uniform_off_fix(void) /* T-UNIFORM-OFFSET-FIX */
{ /* T-UNIFORM-OFFSET-FIX */
   const char *v = std::getenv("LG1XX_UNIFORM_OFF_FIX"); /* T-UNIFORM-OFFSET-FIX */
   /* RECON-SRC-DEFAULTS (frozen #27): unset/empty => ON; explicit "0" => OFF. */
   return !(v && v[0] && std::strcmp(v, "0") == 0); /* T-UNIFORM-OFFSET-FIX */
} /* T-UNIFORM-OFFSET-FIX */
  /* T-UNIFORM-OFFSET-FIX */
static bool emit_uniform_load(Isel &c, const nir_intrinsic_instr *intr)
{
   uint32_t base = nir_intrinsic_base(intr);
   uint32_t byte_off = base * 16u;
   if (lg1xx_uniform_off_fix()) { /* T-UNIFORM-OFFSET-FIX */
      nir_const_value *cv = nir_src_as_const_value(intr->src[0]); /* T-UNIFORM-OFFSET-FIX */
      if (!cv) { /* T-UNIFORM-OFFSET-FIX */
         /* T-UNIFORM-OFFSET-FIX: 动态偏移（非常量下标）: 本后端只支持立即数 imm。
          * T-UNIFORM-OFFSET-FIX: GOV-0681 + 本单：默认翻 ON **不得引入新的编译失败** ⇒
          * T-UNIFORM-OFFSET-FIX: 本档**回退旧行为**（byte_off = base*16，丢掉列号），
          * T-UNIFORM-OFFSET-FIX: 而不是拒 shader；warn-once，不新增门、不改协议。 */
         static bool warned_uniform_dyn = false; /* T-UNIFORM-OFFSET-FIX */
         if (!warned_uniform_dyn) { /* T-UNIFORM-OFFSET-FIX */
            warned_uniform_dyn = true; /* T-UNIFORM-OFFSET-FIX */
            fprintf(stderr, "lg1xx aco: T-UNIFORM-OFFSET-FIX: dynamic load_uniform " /* T-UNIFORM-OFFSET-FIX */
                    "offset (base=%u) has no immediate; falling back to base*16 " /* T-UNIFORM-OFFSET-FIX */
                    "(column offset dropped)\n", base); /* T-UNIFORM-OFFSET-FIX */
         } /* T-UNIFORM-OFFSET-FIX */
         /* 不 return false：byte_off 保持 base*16（= 门关 / 修复前的旧行为）。 */
      } else { /* T-UNIFORM-OFFSET-FIX */
         byte_off = (base + cv->u32) * 16u; /* T-UNIFORM-OFFSET-FIX */
      } /* T-UNIFORM-OFFSET-FIX */
   } /* T-UNIFORM-OFFSET-FIX */

   uint32_t sidx = c.next_sgpr;   /* SGPR Temp，liveness RA 避让 FIXED 寄存器 */
   c.next_sgpr += 4;              /* s_load_dwordx4 写 4 SGPR */
   Instruction &ld = c.append(Opcode::s_load_dwordx4);
   ld.dst    = Operand::temp(sidx, RegClass::SGPR);
   ld.src[0] = Operand::fixed(4, RegClass::SGPR);   /* sbase = s[4:5] uniform VA */
   ld.aux[0] = byte_off;

   Instruction &wc = c.append(Opcode::s_waitcnt);
   wc.aux[0] = 0;                 /* lgkmcnt 0 = 等 SMEM 落地 (0xe000000c) */

   c.vals.push_back({ &intr->def, sidx, RegClass::SGPR });
   return true;
}

/* D1: `load_input` 的**唯一**分派点（两个调用点共用，见 resolve_vgpr_operand /
 * select_block）。
 *   VS: 顶点属性取指 (emit_buffer_load) —— 字节不变。
 *   FS: 该 intrinsic 只可能是 nir_opt_varyings 提升出来的 **flat** 输入
 *       （FS 的普通插值输入是 load_interpolated_input），必须走插值 p1/p2
 *       （闭源机制，见上方 D1 注释块），不得走顶点取指。
 * 旋钮语义见 lg1xx_fs_flat_mode()。 */
static bool emit_load_input(Isel &c, const nir_intrinsic_instr *intr)
{
   if (!c.is_fs)
      return emit_buffer_load(c, intr);

   const enum lg1xx_fs_flat_mode mode = lg1xx_fs_flat_mode();

   if (mode == LG1XX_FS_FLAT_REJECT) {
      fprintf(stderr, "lg1xx aco: D1-FS-FLAT-REJECT: FS load_input (flat varying) "
                      "loc=%d comp=%u has no verified path (LG1XX_FS_FLAT_INTERP=reject)\n",
              nir_intrinsic_io_semantics(intr).location,
              nir_intrinsic_component(intr));
      return false;
   }

   if (mode == LG1XX_FS_FLAT_INTERP)
      return emit_interp(c, intr);   /* p1/p2, attr=base, chan=component */

   /* 旧行为（顶点取指）+ 唯一 trace 标签：绝不静默出错码。 */
   if (!c.d1_fs_flat_warned) {
      c.d1_fs_flat_warned = true;
      fprintf(stderr, "lg1xx aco: D1-FS-FLAT-VERTEX-FETCH: FS load_input (flat varying) "
                      "loc=%d comp=%u routed to the VS vertex-fetch path "
                      "(set LG1XX_FS_FLAT_INTERP=1 for the interp path)\n",
              nir_intrinsic_io_semantics(intr).location,
              nir_intrinsic_component(intr));
   }
   return emit_buffer_load(c, intr);
}

/* Resolve component `comp` of `def` to a semantic VGPR Operand (Temp for
 * allocatable values, Fixed for hardware-ABI values such as FS interp results
 * v2/v3 and the MIMG result v0..v3), materializing the owning instruction
 * (interp/load_input) as needed.  Constants must already be materialized by
 * pass 1 (lookup only). */
static bool resolve_vgpr_operand(Isel &c, const nir_def *def, unsigned comp,
                                 Operand *out)
{
   const nir_instr *instr = nir_def_instr(def);
   uint32_t bits;

   if (def_const_bits(def, comp, &bits)) {
      int v = ctx_const_vgpr(c, bits);
      if (v < 0) {
         /* R1 Form 2: 常量池只覆盖 store_output 通道 + VGPR phi 入边
          * (count_constants/materialize_phi_edge_constants); 任何漏网常量
          * (典型: uniform float phi 的常量初值 0.5/0.0) 在此按需物化,
          * 而不是 return false 静默拒绝整个 shader。 */
         v = materialize_const_vgpr(c, bits);
         if (v < 0)
            return false;
      }
      *out = Operand::temp(static_cast<uint32_t>(v), RegClass::VGPR);
      return true;
   }

   switch (instr->type) {
   case nir_instr_type_intrinsic: {
      const nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
      if (intr->intrinsic == nir_intrinsic_load_interpolated_input ||
          intr->intrinsic == nir_intrinsic_load_input ||
          intr->intrinsic == nir_intrinsic_load_vertex_id) {
         const ValEntry *v = ctx_val(c, def);
         if (!v) {
            if (intr->intrinsic == nir_intrinsic_load_vertex_id)
               return false; /* must have been reserved by the pre-scan */
            if (intr->intrinsic == nir_intrinsic_load_input) {
               /* D1: VS 顶点取指 / FS flat→插值 由 emit_load_input 分派。 */
               if (!emit_load_input(c, intr))
                  return false;
            } else if (!emit_interp(c, intr))
               return false;
            v = ctx_val(c, def);
         }
         if (!v)
            return false;
         /* FS interp p1/p2: flush the deferred p2 before the value is consumed
          * so the accumulated J term is live (also yields the closed-source
          * p1u,p1v,p2u,p2v order when a tex consumes both coords).
          * D1: FS 的 flat load_input 在门控打开时同样由 emit_interp 产 p1/p2，
          * 消费点前必须补 p2（否则只剩 I 项，见 sc_ideas-text.frag）。 */
         const bool fs_flat_interp =
            intr->intrinsic == nir_intrinsic_load_input && c.is_fs &&
            lg1xx_fs_flat_mode() == LG1XX_FS_FLAT_INTERP;
         if (intr->intrinsic == nir_intrinsic_load_interpolated_input ||
             fs_flat_interp) {
            /* Fully-deferred interp (diffuse): emit its p1 now that it is being
             * consumed (after the WQM epilogue + MIMG for the textured path). */
            for (PendingInterp &pi : c.pending_interps) {
               if (pi.def == def && !pi.p1_emitted) {
                  Instruction &p1 = c.append(Opcode::interp_p1);
                  p1.dst = Operand::fixed(pi.phys, RegClass::VGPR);
                  p1.aux[0] = pi.attr;
                  p1.aux[1] = pi.chan;
                  p1.aux[2] = 0;   /* slot 0 = p10 = I 重心坐标 */
                  pi.p1_emitted = true;
               }
            }
            /* Non-textured FS keeps the historical order: flush p2 here so the
             * accumulated J term is live before the consumer (p1, exp, p2). */
            if (!c.fs_has_tex && !flush_interp_p2(c))
               return false;
         }
         *out = val_entry_operand(*v);
         return true;
      }
      if (intr->intrinsic == nir_intrinsic_load_uniform) {
         const ValEntry *v = ctx_val(c, def);
         if (!v) {
            if (!emit_uniform_load(c, intr))
               return false;
            v = ctx_val(c, def);
         }
         if (!v)
            return false;
         *out = val_entry_operand(*v, comp);   /* comp -> s[X+comp] (SGPR) */
         return true;
      }
      return false;
   }
   case nir_instr_type_alu: {
      const nir_alu_instr *alu = nir_instr_as_alu(instr);
      if (alu->op >= nir_op_vec2 && alu->op <= nir_op_vec4)
         return resolve_vgpr_operand(c, alu->src[comp].src.ssa,
                                     alu->src[comp].swizzle[0], out);
      /* non-vec ALU results should have been materialized in pass 2 */
      const ValEntry *v = ctx_val(c, def);
      if (!v)
         return false;
      *out = val_entry_operand(*v);
      return true;
   }
   case nir_instr_type_phi: {
      /* B2 P2: 循环头 phi 已在 select_loop 登记（temp + 寄存器类），这里只查表。 */
      const ValEntry *v = ctx_val(c, def);
      if (!v)
         return false;
      *out = val_entry_operand(*v, comp);
      return true;
   }
   case nir_instr_type_tex: {
      /* The image_sample result is a width-4 RGBA tuple whose base is a fixed
       * physical register (v0); component comp -> base + comp. */
      const ValEntry *v = ctx_val(c, def);
      if (!v)
         return false;
      *out = val_entry_operand(*v, comp);
      return true;
   }
   default:
      return false;
   }
}

/* R8: materialize a CONSTANT texture coordinate on demand.  Only constants
 * reachable from store_output channels are collected by count_constants() and
 * materialized by materialize_constants(); a constant that is used *only* as a
 * tex coord therefore misses ctx_const_vgpr() and emit_tex() silently failed
 * (light-basic-tex.frag / fs_tex2d_constuv.frag / terrain-*.frag).  MIMG reads
 * the u,v pair from CONSECUTIVE VGPRs starting at the coord base, so land the
 * pair on two FIXED physical registers (same mechanism as emit_interp: the
 * shared next_vgpr counter keeps Fixed numbers unique and >= v2 so the
 * barycentric inputs v0/v1 stay reserved).  Inline constants move directly
 * (v_mov_b32 v, imm); inline 0 (0x80 in src0 is illegal, phaseR) and non-inline
 * constants go through s_mov_b32 (SOP1 literal) + v_mov_b32 v, s. */
static bool materialize_tex_const_coord(Isel &c, uint32_t bu, uint32_t bv,
                                        Operand *uop, Operand *vop)
{
   if (c.next_vgpr < 2)
      c.next_vgpr = 2;              /* reserve v0/v1 (FS barycentric I/J) */
   uint32_t base = c.next_vgpr;
   c.next_vgpr += 2;
   if (base + 1 >= kMaxRegs) {
      fprintf(stderr, "lg1xx aco: spill unsupported\n");
      return false;
   }

   const uint32_t bits[2] = { bu, bv };
   for (unsigned i = 0; i < 2; i++) {
      Instruction &mov = c.append(Opcode::v_mov_b32);
      mov.dst = Operand::fixed(base + i, RegClass::VGPR);
      if (bits[i] != 0u && is_inline_const(bits[i])) {
         mov.src[0] = const_operand(bits[i]);
      } else {
         /* 0.0 (inline 0x80 落 src0 非法) 或非内联: SOP1 字面量物化到 SGPR */
         int s = materialize_const_sgpr(c, bits[i]);
         if (s < 0)
            return false;
         mov.src[0] = Operand::temp(static_cast<uint32_t>(s), RegClass::SGPR);
      }
   }
   *uop = Operand::fixed(base, RegClass::VGPR);
   *vop = Operand::fixed(base + 1, RegClass::VGPR);
   return true;
}

/* Resolve a texture coord pair.  The historical path (interpolated coord, or a
 * constant already materialized for store_output) is byte-identical; a constant
 * that was never materialized falls back to R8 on-demand materialization. */
static bool resolve_tex_coord(Isel &c, const nir_def *coord, Operand *uop,
                              Operand *vop)
{
   if (resolve_vgpr_operand(c, coord, 0, uop) &&
       resolve_vgpr_operand(c, coord, 1, vop))
      return true;

   uint32_t bu, bv;
   if (def_const_bits(coord, 0, &bu) && def_const_bits(coord, 1, &bv))
      return materialize_tex_const_coord(c, bu, bv, uop, vop);
   return false;
}

/* WQM epilogue + 4×MIMG 逐 quad 展开 (闭源 fs_text.bin dw[11..31]):
 *   s_and_b64 exec, exec, s[4:5]      ; 掩码 exec 回保存值 (退出 WQM, 杀 helper lane)
 *   s_waitcnt                         ; 等 SRD 内容落地
 *   s_mov_b32 s16, 0                  ; (编译器 artifact, 冗余)
 *   s_mov_b32 s16, exec               ; 保存 exec
 *   { s_mov_b32 exec, quad_mask ; image_sample } ×4  ; 每次只跑一个 quad 组
 *   s_mov_b32 exec, s16               ; 恢复 exec
 *   s_waitcnt                         ; 等 MIMG 结果落地
 * 4 条 image_sample 字节全同 (word0=0xf4800f00 dmask=F, word1=0x00080002
 * vaddr=coord 基址 / srsrc=s8 / ssamp=s0); 差异只在 exec 掩码 (每个掩码选
 * 16-lane 半波内的一个 quad, 4 掩码并集覆盖整个 wave32).
 *
 * vaddr  = MIMG word1[7:0] = 坐标基址 (nir_tex 的 uv)
 * result_base = MIMG word1[15:8] = 结果基址，结果写 v<base>..v<base+3>
 * srsrc/ssamp 恒为 s8/s0 = **调用前已装入**的该 unit 的 image/sampler SRD 内容
 * (单纹理路径 = unit 0 且只发一次；多纹理路径每个 unit 各发一组)。
 *
 * reserve=true（多纹理路径）：把「本指令写 v[base..base+3]」以及「v0/v1 是延迟
 * 插值(diffuse)固定落点」**声明**给 RA（Fixed src[1..3]）。编码器与调度器都不读
 * image_sample 的 src[1..3]（assembler 只取 dst/aux；scheduler 只认 Temp），
 * 故该声明零编码影响，但使 RA 预着色这 6 个物理寄存器、不会把别的 temp 分进去。
 * reserve=false（单纹理旧路径）→ 一个 src 都不加，字节逐字不变。 */
/* T-FS-UBO-FIX: 把「FS s[4:5] = uniform 基址」变成**默认成立**的一步
 * （**默认开** = GOV-0438 ③(b) 授权；G18/G19 四臂窗 C 臂已真机验证）。
 * 开关 `LG1XX_FS_UBO_FIX`：**未设/`1`/`on`/其它 ⇒ 开**；显式 `0`/`off`/`no`/`false` ⇒ 关。
 * ⚠ 本函数与 `lg1xx_context.c` 的同名函数读**同一 env**，两处必须**同步默认开**，
 *   否则门只开一半（context 侧接线、本侧仍让 WQM prologue 改写 s[4:5]）。
 *   (a) WQM prologue 只在本 FS 真的含 MIMG 时才发（与闭源 no-MIMG conditionals
 *       FS「无 prologue」一致 —— 也因此不会把 helper lane 的 exp 写到未覆盖像素）；
 *   (b) 真要发时，原 exec 存到 s[62:63]（s62/63 全树无其它 FIXED 用途：
 *       s0-3 SRD 暂存 / s4:5 uniform / s6:7 desc 表 / s8:9 VBO SRD / s9 interp /
 *       s10 顶点偏移 / s16 探针），s[4:5] 从此只归 uniform 基址。
 * 与既有旋钮的关系：`LG1XX_FS_WQM_PROLOGUE=0` 只做 (a)，`LG1XX_FS_MIMG_EXEC=1`
 * 只做 (b)；本门 = (a)+(b) 一次到位，且 (b) 对「既有 MIMG 又有 uniform」的 FS
 * 也成立（那两个旋钮同开做不到：=0 的 (a) 只保护 no-MIMG 情形）。 */
/* GOV-0438③(b): 三态解析（默认开族）：仅 0/off/no/false（大小写不敏感）为关。 */
/* T-FS-UBO-FIX */
static bool lg1xx_fs_ubo_env_off(const char *ev) /* T-FS-UBO-FIX */
{ /* T-FS-UBO-FIX */
   if (!ev || !ev[0]) return false; /* T-FS-UBO-FIX */
   if (ev[0] == '0' && !ev[1]) return true; /* T-FS-UBO-FIX */
   if ((ev[0] | 0x20) == 'o' && (ev[1] | 0x20) == 'f' && (ev[2] | 0x20) == 'f' && !ev[3]) return true; /* T-FS-UBO-FIX */
   if ((ev[0] | 0x20) == 'n' && (ev[1] | 0x20) == 'o' && !ev[2]) return true; /* T-FS-UBO-FIX */
   if ((ev[0] | 0x20) == 'f' && (ev[1] | 0x20) == 'a' && (ev[2] | 0x20) == 'l' && (ev[3] | 0x20) == 's' && (ev[4] | 0x20) == 'e' && !ev[5]) return true; /* T-FS-UBO-FIX */
   return false; /* T-FS-UBO-FIX */
} /* T-FS-UBO-FIX */
/* T-FS-UBO-FIX */
static bool lg1xx_fs_ubo_fix(void) /* T-FS-UBO-FIX */
{ /* T-FS-UBO-FIX */
   return !lg1xx_fs_ubo_env_off(std::getenv("LG1XX_FS_UBO_FIX")); /* T-FS-UBO-FIX: 默认开 */
} /* T-FS-UBO-FIX */
 /* T-FS-UBO-FIX */
/* T-FS-MIMG-EXEC + T-FS-UBO-FIX: exec 保存位是否挪到 s[62:63]。两处调用点
 * （prologue 的保存、emit_fs_mimg_group 的 epilogue 还原）必须同源，否则
 * MIMG FS 的 exec 会从错误的 SGPR 还原。 */
static bool lg1xx_fs_mimg_exec_hi(void) /* T-FS-UBO-FIX */
{ /* T-FS-UBO-FIX */
   const char *mimg_ev = std::getenv("LG1XX_FS_MIMG_EXEC"); /* T-FS-MIMG-EXEC */
   return (mimg_ev && mimg_ev[0] && std::strcmp(mimg_ev, "0") != 0) || /* T-FS-MIMG-EXEC */
          lg1xx_fs_ubo_fix(); /* T-FS-UBO-FIX */
} /* T-FS-UBO-FIX */

static bool emit_fs_mimg_group(Isel &c, const Operand &vaddr, uint32_t result_base,
                              bool reserve)
{
   Instruction &epi = c.append(Opcode::s_and_b64);
   epi.dst = Operand::special(SpecialReg::exec);
   epi.src[0] = Operand::special(SpecialReg::exec);
   /* T-FS-MIMG-EXEC: exec 保存位默认 s[4:5]；旋钮开时挪到 s[62:63]，使 s[4:5]
    * 始终 = FS uniform 基址（驱动 slot 104/105），不被 exec 覆盖。
    * T-FS-UBO-FIX 打开时同样走 s[62:63]（与上面的保存点同源）。 */
   const bool mimg_hi = lg1xx_fs_mimg_exec_hi(); /* T-FS-MIMG-EXEC */
   epi.src[1] = Operand::fixed(mimg_hi ? 62 : 4, RegClass::SGPR); /* T-FS-MIMG-EXEC */

   Instruction &wc1 = c.append(Opcode::s_waitcnt);
   wc1.aux[0] = 0;   /* 0xe000000c, 等 SRD 内容 (lgkmcnt) */

   Instruction &z = c.append(Opcode::s_mov_b32);
   z.dst = Operand::fixed(16, RegClass::SGPR);
   z.src[0] = Operand::imm_i32(0);

   Instruction &sv = c.append(Opcode::s_mov_b32);
   sv.dst = Operand::fixed(16, RegClass::SGPR);
   sv.src[0] = Operand::special(SpecialReg::exec);

   const uint32_t masks[4] = { 0xf000f000u, 0x0f000f00u, 0x00f000f0u, 0x000f000fu };
   for (unsigned i = 0; i < 4; i++) {
      Instruction &em = c.append(Opcode::s_mov_b32);
      em.dst = Operand::special(SpecialReg::exec);
      em.src[0] = Operand::imm_i32(static_cast<int32_t>(masks[i]));

      Instruction &img = c.append(Opcode::image_sample);
      img.dst = vaddr;   /* vaddr = coord base (fixed v2 for the interp path) */
      img.src[0] = vaddr;
      img.aux[0] = 8;    /* srsrc = s8 (image SRD 内容) */
      img.aux[1] = 0;    /* ssamp = s0 (sampler SRD 内容) */
      img.aux[2] = 0xF;  /* dmask = RGBA */
      img.aux[3] = result_base; /* vdata 结果基址 (0 / coord 基址 / 每 unit 独立基址) */
      if (reserve) {
         /* RA 预着色声明（零编码影响，见函数头注释）：4 条 MIMG 各认领结果区的
          * 一条 lane；前两条顺带把 v0/v1（延迟插值固定落点）钉住。 */
         img.src[1] = Operand::fixed(result_base + i, RegClass::VGPR);
         if (i < 2)
            img.src[2 + i] = Operand::fixed(i, RegClass::VGPR);
      }
   }

   Instruction &rs = c.append(Opcode::s_mov_b32);
   rs.dst = Operand::special(SpecialReg::exec);
   rs.src[0] = Operand::fixed(16, RegClass::SGPR);

   Instruction &wc2 = c.append(Opcode::s_waitcnt);
   wc2.aux[0] = 0;   /* 等 MIMG 结果落地再 exp */
   return true;
}

/* Emit a texture sample (nir_tex) as MIMG image_sample.  The coord is a vec2
 * (u,v) resolved from interpolated inputs.  闭源 fs_text.bin 定谳 A: 采样前必须
 * 从描述符表指针 s[6:7] (slot106/107) 把 image SRD 8dw 内容装进 s[8:15]、sampler
 * SRD 4dw 内容装进 s[0:3], MIMG 读 srsrc=s8/ssamp=s0 (内容), 而不是把 SRD VA
 * 指针塞进 s[0:1]/s[2:3]。 */
static bool emit_tex(Isel &c, const nir_tex_instr *tex)
{
   /* R3-B: nir_texop_txb (texture(tex,uv,bias)) / nir_texop_txl (explicit lod)
    * have no isel path.  Historically this function returned false SILENTLY, so
    * the 50k-corpus REJECT histogram only showed `silent` and the cause was
    * invisible (D9 §5.3: tex_lod frag 100% silently rejected).  Never silent:
    *   default                      -> explicit reject + unique trace tag
    *   LG1XX_ACO_TEXBIAS=degrade    -> opt-in sample at implicit lod, the
    *                                   bias/lod operand is DROPPED (documented
    *                                   semantic degradation; no closed-source
    *                                   MIMG bias-sample sample exists yet). */
   const bool bias_like =
      (tex->op == nir_texop_txb || tex->op == nir_texop_txl);
   if (bias_like) {
      const char *name = (tex->op == nir_texop_txb) ? "txb" : "txl";
      if (!tex_bias_degrade_policy()) {
         fprintf(stderr,
                 "[lg1xx-aco] unsupported tex op %s (LG1XX_TEXBIAS_REJECT: "
                 "bias/lod sampling not implemented; set LG1XX_ACO_TEXBIAS="
                 "degrade to sample at implicit lod)\n", name);
         return false;
      }
      fprintf(stderr,
              "[lg1xx-aco] tex %s degraded to implicit-lod sample "
              "(LG1XX_TEXBIAS_DEGRADE: bias/lod operand dropped)\n", name);
   } else if (tex->op != nir_texop_tex && tex->op != nir_texop_txf) {
      /* Other texops (txs/txf_lz/txg/lod/...) keep rejecting, but with a tag. */
      fprintf(stderr,
              "[lg1xx-aco] unsupported tex op 0x%x (LG1XX_TEXOP_REJECT)\n",
              (unsigned)tex->op);
      return false;
   }

   const nir_src *coord = &tex->src[0].src;
   Operand uop, vop;
   /* Resolving the interp coords flushes the deferred p2 (all p1 before all p2),
    * so by the time MIMG reads v2/v3 the J term is already accumulated. */
   if (!resolve_tex_coord(c, coord->ssa, &uop, &vop))
      return false;
   if (!flush_interp_p2(c))
      return false;

   /* ---- T-VTF: VS 顶点纹理取指 (env 门控 LG1XX_VTF=1) ----
    * 闭源 `closed_vtf_on` 定谳的 VS 侧布局：SRD 从 VS s[6:7] (slot82/83) 表的
    * +0x200 (image 8dw) / +0x230 (sampler 4dw) 装载 (见 emit_fs_srd)，MIMG 读
    * srsrc=s8 / ssamp=s0 (与 FS 同一组硬件 ABI 寄存器)。
    * 与 FS 的差别：**不**发 WQM 收尾、**不**做 4×quad exec 掩码展开 —— 顶点
    * 阶段没有 helper lane 也没有导数，点采样即 lod0；一次采样覆盖整个 wave。
    * 坐标直接来自 VS 的取指/常量 (v_interp 属 FS)，故这里只需一条 MIMG。
    *
    * 门控关 (默认) 时**不进入**本分支：VS 的 nir_tex 继续走下面既有的 FS 形态
    * 路径 (s_load 偏移 0x00/0x30 读 VS s[6:7])，编译结果与改动前逐字节相同
    * —— 门禁零回归。真机上该形态取到的是 VS s[6:7] 指向的 VBO SRD 内容而非
    * 纹理 SRD，故默认关。 */
   if (c.vs_vtf_on) {
      if (!emit_fs_srd(c))
         return false;

      Instruction &wc = c.append(Opcode::s_waitcnt);
      wc.aux[0] = 0;   /* 0xe000000c, 等 SRD 内容落地 (lgkmcnt) */

      /* 结果落点 = 固定的 v20..v23（**不是** coord 基址）：VS 的 v0/v2 是顶点 ID 与
       * 顶点索引、v0.. 是取指目标、coord 是取指结果，MIMG 结果若落在这些寄存器上
       * 会与「采样之后仍要执行的取指 / 坐标消费」互相踩踏。v20 远高于 2/3/4 属性
       * 取指的 vbase（0/3/6/9，宽度 ≤4 → 至 v12）与常量物化链，故与它们全不重叠；
       * MIMG 的 vaddr 仍是 coord 基址，坐标不被破坏。 */
      const uint32_t result_base = 20;
      Instruction &img = c.append(Opcode::image_sample);
      img.dst = Operand::fixed(result_base, RegClass::VGPR);
      img.src[0] = uop;          /* vaddr = coord 基址 */
      img.aux[0] = 24;           /* srsrc = s24 (image SRD 内容 s[24:31]) */
      img.aux[1] = 16;           /* ssamp = s16 (sampler SRD 内容 s[16:19]) */
      img.aux[2] = 0xF;          /* dmask = RGBA */
      img.aux[3] = result_base;  /* vdata = v20 → 结果落 v20..v23 */

      Instruction &wc2 = c.append(Opcode::s_waitcnt);
      wc2.aux[0] = 0;   /* 等 MIMG 结果落地 */

      c.vals.push_back({ &tex->def, result_base, RegClass::VGPR, true });
      return true;
   }

   /* ---- G-MultiTex: FS 多单元路径（LG1XX_MULTITEX_UNITS=1 且本 FS 不止 unit 0）
    * 每个 nir_tex 独立发一组「装载该 unit 的 SRD + 4×MIMG」，结果落该 tex 独立
    * 的池槽 v[kMtexPoolBase+4·rank .. +3]（固定物理寄存器 → RA 经消费者读到后
    * 预着色）。与旧路径的唯一语义差别：unit 取自 texture_index 而非恒 0；旧路径
    * 的 has_deferred/result_base 约定（0 / coord 基址）在多单元下会让两个 tex 的
    * 结果寄存器别名，故此处必须独立分配。 */
   if (c.fs_multi_tex) {
      const unsigned unit = tex->texture_index;
      if (unit >= kMaxTexUnits) {
         fprintf(stderr, "[lg1xx-aco] tex unit %u out of range (max %u) "
                         "(LG1XX_MULTITEX_UNITS)\n", unit, kMaxTexUnits);
         return false;
      }

      /* unit 秩（== fs_tex_units 的下标，普查已保证存在）→ 结果池槽位。 */
      unsigned rank = 0;
      while (rank < c.fs_tex_units.size() && c.fs_tex_units[rank] != unit)
         rank++;
      if (rank >= c.fs_tex_units.size())
         return false;
      const uint32_t rbase = kMtexPoolBase + 4u * rank;

      if (!emit_tex_srd(c, unit))
         return false;
      if (!emit_fs_mimg_group(c, uop, rbase, /*reserve=*/true))
         return false;

      c.vals.push_back({ &tex->def, rbase, RegClass::VGPR, true });
      return true;
   }

   /* MIMG 结果基址: 若仍有 deferred interp (diffuse) 待 MIMG 后消费, 结果写
    * v2..v5 (byte1=vdata=coord 基址) 保留 v0/v1 I/J; 否则写 v0..v3 (byte1=0)
    * —— m3q (1 纹理 uv) 绿路径零回归 (3attr FS 插值病灶 A)。 */
   bool has_deferred = false;
   for (const PendingInterp &pi : c.pending_interps)
      if (!pi.p1_emitted) { has_deferred = true; break; }
   const uint32_t result_base = has_deferred ? uop.index : 0u;

   /* SRD 内容装载 (idempotent; normally already emitted in the pre-pass so the
    * SRD lands BEFORE the interp, matching 闭源 fs_text.bin dw[3..6] before
    * dw[7..10]). */
   if (!emit_fs_srd(c))
      return false;

   /* WQM epilogue + 4×MIMG 逐 quad 展开 (once per FS, 闭源 fs_text.bin dw[11..31]):
    * 见 emit_fs_mimg_group 段注释。单纹理路径只发一次。 */
   if (!c.fs_mimg_ready) {
      if (!emit_fs_mimg_group(c, uop, result_base, /*reserve=*/false))
         return false;
      c.fs_mimg_ready = true;
   }

   /* tex def -> 结果基址 (Fixed): 0 = v0..v3 (m3q), coord 基址 = v2..v5 (attr3 保留
    * v0/v1 I/J 供 MIMG 后 diffuse 插值, 3attr FS 插值病灶 A/C)。 */
   c.vals.push_back({ &tex->def, result_base, RegClass::VGPR, true });
   return true;
}

/* Resolve one ALU source (alu->src[i]) into a semantic Operand (inline const,
 * VGPR temp, or fixed physical register).  The per-source swizzle lives in
 * nir_alu_src, not nir_src. */
static bool resolve_src(Isel &c, const nir_alu_src *as, Operand *out)
{
   uint32_t bits;

   if (def_const_bits(as->src.ssa, as->swizzle[0], &bits)) {
      if (is_inline_const(bits)) {
         *out = const_operand(bits);
         return true;
      }
      /* 非内联常量: VOP1/VOP2/VOP3/VOPC 无 32 位字面量, 物化到 SGPR
       * (s_mov_b32)。 */
      int s = materialize_const_sgpr(c, bits);
      if (s < 0)
         return false;
      *out = Operand::temp(static_cast<uint32_t>(s), RegClass::SGPR);
      return true;
   }
   return resolve_vgpr_operand(c, as->src.ssa, as->swizzle[0], out);
}

/* ============================================================================
 * G9/G7/R9/R10 共用: lane mask -> VCC + cndmask 选择
 * ==========================================================================*/

/* NIR 比较 op -> VOPC 条件码 + 域。条件码 = GCN verbatim
 * (ISA映射表补全.md §6.4: lt=1/eq=2/le=3/gt=4/ne=5/ge=6, +8 = unsigned)，
 * 域 aux[2]: 0=f32 / 1=i32 / 2=u32。非比较返回 false。
 * 与旧 emit_alu 内联 switch 同源（提取成单一定义，避免两处漂移）。 */
static bool cmp_cond_of(nir_op op, uint8_t *cond, bool *is_unsigned,
                        bool *is_float)
{
   *is_unsigned = false;
   *is_float = false;
   switch (op) {
   case nir_op_flt: case nir_op_flt32: *cond = 1; *is_float = true; return true;
   case nir_op_feq: case nir_op_feq32: *cond = 2; *is_float = true; return true;
   case nir_op_fneu: case nir_op_fneu32: *cond = 5; *is_float = true; return true;
   case nir_op_fge: case nir_op_fge32: *cond = 6; *is_float = true; return true;
   case nir_op_ilt: case nir_op_ilt32: *cond = 1; return true;
   case nir_op_ieq: case nir_op_ieq32: *cond = 2; *is_unsigned = true; return true;
   case nir_op_ine: case nir_op_ine32: *cond = 5; *is_unsigned = true; return true;
   case nir_op_ige: case nir_op_ige32: *cond = 6; return true;
   case nir_op_ult: case nir_op_ult32: *cond = 1; *is_unsigned = true; return true;
   case nir_op_uge: case nir_op_uge32: *cond = 6; *is_unsigned = true; return true;
   default: return false;
   }
}

/* cond 交换操作数后的等价条件码 (VOPC: lt<->gt, le<->ge, eq/ne 不变)。
 * 用于把寄存器操作数放回 src0 (phaseR 定谳: inline 0x80 落 src0 会被硬件跳过)。 */
static uint8_t swap_cond(uint8_t cond)
{
   switch (cond) {
   case 1: return 4;   /* lt -> gt */
   case 3: return 6;   /* le -> ge */
   case 4: return 1;   /* gt -> lt */
   case 6: return 3;   /* ge -> le */
   default: return cond;   /* eq / ne 对称 */
   }
}

/* G9: VOPC 操作数规范化 —— 寄存器操作数放 src0、内联常量放 src1（必要时翻转
 * 条件码）。语义等价（lt<->gt / le<->ge / eq,ne 不变；NaN 行为一致）。
 * 依据：闭源 330 份 asm/字节语料里 v_cmp 的 src0 全部是寄存器（23 SGPR +
 * 26 VGPR），内联常量只出现在 src1；phaseR 真机定谳「inline 0x80 落 src0 被
 * 硬件跳过/挂起」（VOP1/VOP3 同族）。deferred 路径无条件调用本函数（既有
 * 行为），多消费者路径仅在 LG1XX_ACO_CMP0=reg 时调用（默认零回归）。 */
static void normalize_cmp_src0(Operand *a, Operand *b, uint8_t *cond_code)
{
   if (a->kind != Operand::Kind::Temp && a->kind != Operand::Kind::Fixed &&
       (b->kind == Operand::Kind::Temp || b->kind == Operand::Kind::Fixed)) {
      Operand t = *a;
      *a = *b;
      *b = t;
      *cond_code = swap_cond(*cond_code);
   }
}

/* 发射 v_cmp 写显式掩码寄存器 `dst`。两种形态 (R3)：
 *   VCC   (默认)         dst = 硬件掩码寄存器 VCC (0x6A)
 *                        (ISA映射表补全.md §4: s_and_b64 vcc,exec,vcc = a66a7eea;
 *                         §6.4: VOPC e32 写 VCC)。VCC 不在 SSA temp 空间
 *                        (parse_reg 拒绝 >=0x67)，RA 不会分配到这里。
 *   pair  (A/B)          dst = 固定偶数 SGPR 对 (kMaskPairPoolBase 起) —— 闭源
 *                        op_select_* 的形态 (sdst = 对基址)。
 * dst 由调用方决定，函数本身不碰 RA。 */
static void emit_cmp_to(Isel &c, uint8_t cond, uint32_t domain, Operand a,
                        Operand b, const Operand &dst)
{
   Instruction &ins = c.append(Opcode::v_cmp);
   ins.dst = dst;
   ins.src[0] = a;
   ins.src[1] = b;
   ins.aux[0] = cond;
   ins.aux[1] = 0;        /* unsigned 位: 由 cond 表 +8 表达 */
   ins.aux[2] = domain;
}

/* 唯一的 v_cndmask_b32 发射点：dst = mask ? true_v : false_v。
 * bcsel / b2f32 / fsign / isign 全部经本函数 —— opcode_gate 的 T0 使用点按
 * 「源码出现点」计数，集中一处才不会新增 T0 使用点。mask 是 VCC 或固定偶数
 * SGPR 对 (R3)，两者在编码上都占 src2 字节。 */
static void emit_cndmask(Isel &c, const Operand &mask, Operand false_v,
                         Operand true_v, uint32_t dst_temp)
{
   Instruction &ins = c.append(Opcode::v_cndmask_b32);
   ins.dst = Operand::temp(dst_temp, RegClass::VGPR);
   ins.src[0] = false_v;
   ins.src[1] = true_v;
   ins.src[2] = mask;
}

/* 返回本 shader 的掩码落点：VCC (默认) 或新分配的固定偶数 SGPR 对 (pair 形态)。 */
static bool mask_operand(Isel &c, Operand *out)
{
   if (c.mask_in_pair)
      return c.alloc_mask_pair(out);
   *out = Operand::special(SpecialReg::vcc);
   return true;
}

/* 把条件 def 穿透 vecN / mov 打包链，解析到真正产生该通道的标量 def。
 *
 * 为什么需要：`mix(vec2, vec2, bvec2)` 这类真 GLSL 会让 nir_lower_alu_to_scalar
 * 产出 `%c = vec2(flt(...).x, ...)` + 标量 bcsel，而 bcsel 的 cond 仍指向那个
 * **vec2 打包 def** —— vecN 在 isel 里不发指令、也没有 ValEntry（select_block 跳过
 * vecN），所以必须在解析条件前下钻到标量 def，否则 bcsel/b2f32 会静默拒绝
 * （glmark2/light-basic-texgen.vert 即此形态，诊断打印 `bcsel cond unsupported:
 * vec2 (2 comps)`）。 */
static const nir_def *resolve_bool_def(const nir_def *def, unsigned comp)
{
   if (!def)
      return NULL;
   const nir_instr *instr = nir_def_instr(def);
   if (!instr || instr->type != nir_instr_type_alu)
      return def;   /* 已是标量 def（比较结果 / 常量 / 非 ALU） */
   const nir_alu_instr *alu = nir_instr_as_alu(const_cast<nir_instr *>(instr));
   if (alu->op >= nir_op_vec2 && alu->op <= nir_op_vec4) {
      if (comp >= nir_op_infos[alu->op].num_inputs)
         return NULL;
      return resolve_bool_def(alu->src[comp].src.ssa, alu->src[comp].swizzle[0]);
   }
   if (alu->op == nir_op_mov) {
      if (comp >= 4)
         return NULL;
      return resolve_bool_def(alu->src[0].src.ssa, alu->src[0].swizzle[comp]);
   }
   return def;
}

/* 若 `def` 的**唯一**消费者是「条件槽」——bcsel / b2f32 的 src[0] 或
 * terminate_if 的 src[0]——返回该消费者指令，否则 NULL。
 * 只有这种比较才允许从自身位置推迟发射（emit_mask_to_vcc 就地发 v_cmp 写 VCC），
 * 从而保证 v_cmp 与消费者相邻、掩码不可能被后续指令覆盖。 */
static const nir_instr *sole_cond_consumer(const nir_def *def)
{
   const nir_instr *consumer = NULL;
   nir_foreach_use(src, def) {
      if (consumer)
         return NULL;   /* 多个消费者：不能推迟 */
      if (nir_src_is_if(src))
         return NULL;
      const nir_instr *instr = nir_src_use_instr(src);
      bool is_cond_slot = false;
      if (instr->type == nir_instr_type_alu) {
         const nir_alu_instr *a = nir_instr_as_alu(const_cast<nir_instr *>(instr));
         is_cond_slot = (a->op == nir_op_bcsel || a->op == nir_op_b2f32) &&
                        &a->src[0].src == src;
      } else if (instr->type == nir_instr_type_intrinsic) {
         const nir_intrinsic_instr *i =
            nir_instr_as_intrinsic(const_cast<nir_instr *>(instr));
         is_cond_slot = (i->intrinsic == nir_intrinsic_terminate_if) &&
                        &i->src[0] == src;
      }
      if (!is_cond_slot)
         return NULL;
      consumer = instr;
   }
   return consumer;
}

/* 把布尔 lane mask 物化到一个掩码寄存器并返回它 (R3: VCC 或固定偶数 SGPR 对)。
 *
 * 我方布尔一律是 lane mask（v_cmp 写全 1/0，SOP2 布尔组合保持该表示）。
 * 掩码落点两种形态（LG1XX_ACO_MASK，默认 vcc）：
 *   ① cond 是被推迟的比较（唯一消费者就是本次选择/终止）→ 就地发
 *      `v_cmp ... <mask>`（与消费者相邻）。vcc 形态写 VCC；pair 形态写新分配的
 *      固定偶数 SGPR 对（闭源 op_select_* 的 sdst 形态）。
 *   ② 其它（布尔 iand/ior/ixor 的组合结果、有多个消费者的比较）：
 *      vcc 形态 → `s_mov_b64 vcc, <pair>` 显式拷贝（SOP1 0x01, T1）；
 *      pair 形态 → 直接复用该固定偶数 SGPR 对，不再经 VCC。
 * 注意：绝不使用 `s_and_b32 + s_cselect_b32` 把 mask 转成标量 —— SCC 是
 * 全波 OR，对发散条件会得到全波同值（规格 R9 该路线仅对 uniform 条件成立）。 */
static bool emit_mask_to_vcc(Isel &c, const nir_def *cond, Operand *mask)
{
   bool deferred = false;
   for (const nir_def *d : c.deferred_cmp_defs)
      if (d == cond) {
         deferred = true;
         break;
      }

   if (deferred) {
      const nir_alu_instr *cmp =
         nir_instr_as_alu(const_cast<nir_instr *>(nir_def_instr(cond)));
      uint8_t cond_code = 0;
      bool uns = false, flt = false;
      if (!cmp_cond_of(cmp->op, &cond_code, &uns, &flt))
         return false;
      Operand a, b;
      if (!resolve_src(c, &cmp->src[0], &a) || !resolve_src(c, &cmp->src[1], &b))
         return false;
      /* 寄存器操作数放 src0 (phaseR: inline 0x80 落 src0 非法)。 */
      normalize_cmp_src0(&a, &b, &cond_code);
      if (!mask_operand(c, mask))
         return false;
      emit_cmp_to(c, cond_code, flt ? 0u : (uns ? 2u : 1u), a, b, *mask);
      return true;
   }

   const ValEntry *cv = ctx_val(c, cond);
   if (!cv || cv->reg_class != RegClass::SGPR)
      return false;   /* 非标量条件：拒绝，绝不发射错掩码 */
   /* pair 形态：比较结果本来就在（固定偶数）SGPR 对里，直接用，不再经 VCC。
    * 布尔组合 (s_and_b32 等) 的结果是 RA 分配的普通 SGPR 对，基址可能是奇数，
    * 必须搬到固定偶数对 (s_mov_b64) 再用 —— 保证掩码对基址恒为偶数。
    * vcc 形态：显式拷到 VCC (SOP1 0x01, T1)。 */
   if (c.mask_in_pair) {
      Operand src = val_entry_operand(*cv);
      if (src.kind == Operand::Kind::Fixed) {
         *mask = src;
         return true;
      }
      Operand dst;
      if (!c.alloc_mask_pair(&dst))
         return false;
      Instruction &mv = c.append(Opcode::s_mov_b64);
      mv.dst = dst;
      mv.src[0] = src;
      *mask = dst;
      return true;
   }
   Instruction &mv = c.append(Opcode::s_mov_b64);
   mv.dst = Operand::special(SpecialReg::vcc);
   mv.src[0] = val_entry_operand(*cv);
   *mask = Operand::special(SpecialReg::vcc);
   return true;
}

/* cond 是否可作掩码（被推迟的比较，或已缓存的 SGPR 布尔）。 */
static bool cond_is_mask(Isel &c, const nir_def *cond)
{
   for (const nir_def *d : c.deferred_cmp_defs)
      if (d == cond)
         return true;
   const ValEntry *cv = ctx_val(c, cond);
   return cv && cv->reg_class == RegClass::SGPR;
}

/* mask 选择：dst = cond ? true_v : false_v。 */
static bool emit_select_vcc(Isel &c, const nir_def *cond, Operand false_v,
                            Operand true_v, uint32_t dst_temp)
{
   Operand mask;
   if (!emit_mask_to_vcc(c, cond, &mask))
      return false;
   emit_cndmask(c, mask, false_v, true_v, dst_temp);
   return true;
}

/* R3: 比较 + 选择 一体化 (fsign/isign)。mask 落点按 mask_operand 策略
 * (VCC 或固定偶数 SGPR 对)，两条指令共用同一个 mask 寄存器。 */
static bool emit_cmp_select(Isel &c, uint8_t cond, uint32_t domain, Operand a,
                            Operand b, Operand false_v, Operand true_v,
                            uint32_t dst_temp)
{
   Operand mask;
   if (!mask_operand(c, &mask))
      return false;
   emit_cmp_to(c, cond, domain, a, b, mask);
   emit_cndmask(c, mask, false_v, true_v, dst_temp);
   return true;
}

/* T-VS-PSIZ-DROP: gl_PointSize (VARYING_SLOT_PSIZ) 出口的降级旋钮（默认关）。
 * T-VS-PSIZ-DROP: 关闭 (未设/0)：PSIZ 仍走下面 emit_store_output 的 else ⇒ return false
 * T-VS-PSIZ-DROP: ⇒ 整个 VS 编译失败 ⇒ 驱动退回 vs_passthrough stub（N 档黑屏的成因）。
 * T-VS-PSIZ-DROP: 开启：PSIZ 出口被**丢弃**（不发射 EXP，返回成功）⇒ shader 可编译、
 * T-VS-PSIZ-DROP: 几何/颜色正常渲染，点大小回落硬件默认（不做静默错误映射）。 */
static bool /* T-VS-PSIZ-DROP */
lg1xx_vs_psiz_drop(void) /* T-VS-PSIZ-DROP */
{ /* T-VS-PSIZ-DROP */
   const char *v = std::getenv("LG1XX_VS_PSIZ_DROP"); /* T-VS-PSIZ-DROP */
   return v && v[0] && std::strcmp(v, "0") != 0; /* T-VS-PSIZ-DROP */
} /* T-VS-PSIZ-DROP */
  /* T-VS-PSIZ-DROP */
/* ================================================================== */
/* T-EXP-DONE-LAST-MRT (LG1XX_EXP_DONE_LAST_MRT, 默认关 = 逐字节不变).  */
/*                                                                    */
/* 闭源地面真值（闭源 DRI 自己的导出构造器，gsgpu_dri.so 反编译）：    */
/*   runs/scratch/closed-decomp/dri/FUN_ram_0028a330@ram_0028a330.c  */
/*     :243  *(undefined4 *)((long)puVar5 + 0x24) = 0xf;   // en   = 0xf  */
/*     :247  *(undefined1 *)((long)puVar5 + 0x2a) = 0;     // vm   = 0    */
/*     :248  *(undefined1 *)((long)puVar5 + 0x29) = 0;     // done = 0    */
/*     :255  if ((lVar14 == local_aa0[0]) && (lVar20 == lVar8)) {         */
/*     :256      *(undefined1 *)((long)puVar19 + 0x2a) = 1; // vm   = 1   */
/*     :257      *(undefined1 *)((long)puVar19 + 0x29) = 1; // done = 1   */
/*     :296-302  local_aa0[0] = fls(color-output mask)   // 最高使能颜色输出 */
/*     :306      local_aa0[0] = -1;                       // 无颜色输出      */
/*     :341      if (local_aa0[0] == -1) FUN_ram_002a4d30(...)  // 空导出     */
/*   参数布局（FUN_ram_002a4b80 :23-43）：tgt@+0x20, en@+0x24,            */
/*     src0..3@+0x00..0x18, done@+0x29, vm@+0x2a（compr@+0x28）。         */
/*   空导出（FUN_ram_002a4d30 :18-20）：local_38=9(ET_NULL, @+0x20)、    */
/*     local_30=0x100(compr=0 @+0x28 / done=1 @+0x29)、local_2e=1(vm=1)。 */
/*   ⇒ done 与 vm **只挂在目标号 == 最高使能 MRT 的那一条导出**上且同置；  */
/*     其余导出 done=0/vm=0。我方旧规则 = 固定挂 MRT0 ⇒ 2-RT FS 挂错。    */
/*                                                                    */
/* 与闭源单样本互证: runs/scratch/RU/oracle/ru_fs_mrt1_tt.bin（闭源编译器  */
/*   直出）= word0 `f000181f`（tgt=1, done=1, vm=1, en=0xf）；本函数对       */
/*   MRT1-only FS 也给出 done=vm=1。                                    */
/* ================================================================== */
static bool lg1xx_exp_done_last_mrt_on(void)
{
   const char *v = std::getenv("LG1XX_EXP_DONE_LAST_MRT");
   return v && v[0] && std::strcmp(v, "0") != 0;
}

/* 颜色输出序数: FRAG_RESULT_COLOR / FRAG_RESULT_DATA0 -> 0, DATAi -> i, 其余 -1.
 * （与 emit_store_output 的 tgt 口径一致；此处直接给序数, 不做 &0x3f.） */
static int lg1xx_fs_color_index(const nir_intrinsic_instr *intr)
{
   const unsigned loc = nir_intrinsic_io_semantics(intr).location;
   if (loc == FRAG_RESULT_COLOR || loc == FRAG_RESULT_DATA0)
      return 0;
   if (loc > FRAG_RESULT_DATA0 && loc <= FRAG_RESULT_DATA0 + 7)
      return static_cast<int>(loc - FRAG_RESULT_DATA0);
   return -1;
}

/* 闭源 local_aa0[0] = fls(color-output mask)：最高使能颜色输出序数（无则 -1）。
 * 门关时调用方不会调用它 ⇒ 逐字节不变。 */
static int lg1xx_fs_last_color_output(nir_function_impl *impl)
{
   int last = -1;
   nir_foreach_block(b, impl) {
      nir_foreach_instr(instr, b) {
         if (instr->type != nir_instr_type_intrinsic)
            continue;
         const nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
         if (intr->intrinsic != nir_intrinsic_store_output)
            continue;
         if (!nir_intrinsic_write_mask(intr))
            continue;
         const int tgt = lg1xx_fs_color_index(intr);
         if (tgt > last)
            last = tgt;
      }
   }
   return last;
}

/* Emit the EXP for a store_output intrinsic. */
static bool emit_store_output(Isel &c, const nir_intrinsic_instr *intr)
{
   const nir_src *val = &intr->src[0];
   unsigned wrmask = nir_intrinsic_write_mask(intr);
   unsigned comp = nir_intrinsic_component(intr);
   /* Use the IO SEMANTIC location (gl_varying_slot / gl_frag_result), not
    * nir_intrinsic_base: nir_lower_io_passes -> nir_recompute_io_bases compacts
    * driver_locations to 0,1,2,... by semantic, so `base` is NOT the
    * VARYING_SLOT_POS/VAR0 the EXP target mapping needs. */
   int loc = nir_intrinsic_io_semantics(intr).location;
   uint8_t tgt;

   if (c.is_fs) {
      /* FRAG_RESULT_COLOR(2) = gl_FragColor, FRAG_RESULT_DATA0(4) = gl_FragData[0];
       * 两者都映射到 MRT0 (tgt=0)。原 `loc - FRAG_RESULT_DATA0` 把 gl_FragColor
       * (loc=2) 算成 254 -> 编码器 &0x3f = tgt 62, done/vm=0, 颜色出口被丢弃
       * (livenessRA 报告 §3 的 f00003ef 即此 bug, 被误判为功能等价)。 */
      if (loc == FRAG_RESULT_COLOR || loc == FRAG_RESULT_DATA0)
         tgt = 0;
      else
         tgt = static_cast<uint8_t>(loc - FRAG_RESULT_DATA0); /* DATAi(4+i) -> MRTi(i) */
   } else {
      /* VS: POS(0) -> 12, VARi(32+i) -> 32+i (PARAMi).  PSIZ/clip/... unsupported. */
      if (loc == VARYING_SLOT_POS)
         tgt = 12;                                  /* EXP POS0 */
      else if (loc >= VARYING_SLOT_VAR0)
         tgt = static_cast<uint8_t>(32 + (loc - VARYING_SLOT_VAR0));
      else if (lg1xx_vs_psiz_drop() && loc == VARYING_SLOT_PSIZ) /* T-VS-PSIZ-DROP */
         return true;   /* T-VS-PSIZ-DROP: 丢弃点大小导出（不发射 EXP，不静默错映射） */
      else
         return false;
   }

   Instruction &ins = c.append(Opcode::exp);
   ins.aux[0] = tgt;
   /* VS varying (param) exports always pad to 4 channels (en=0xF), reusing the
    * last valid source for the padded slot — closed-source 40dw VS `f000020f`
    * (en=0xF).  en=wrmask=0x7 (3 channels) drops the 3rd varying channel
    * (diffuse) in FS v_interp -> black (3attr 黑屏 病灶 D).  pos/mrt keep en as
    * the write mask (pos already 0xF). */
   const bool is_param = !c.is_fs && tgt >= 32;
   /* en is the write mask shifted by the IO component offset: a packed varying
    * whose value starts at nir_intrinsic_component `comp` (e.g. v_diffuse at
    * slot component 2) writes EXP src[comp+ch], NOT src[ch].  Without the shift
    * the varying lands in the wrong channel, and `ch - comp` underflows (unsigned)
    * for comp != 0 (3attr 病灶 A). */
   ins.aux[1] = is_param ? 0xFu : ((wrmask << comp) & 0xFu);
   /* EXP EOP done/vm by target (closed-source runtime captures h13/h14):
    * MRT0(tgt=0) done+vm, POS0(tgt=12) done, PARAM0(tgt=32)/other none.
    * done=0 leaves the wave un-terminated -> zero fragments (P0b §5.2). */
   if (c.is_fs && c.fs_last_mrt >= 0) { /* T-EXP-DONE-LAST-MRT */
      /* 闭源 FUN_ram_0028a330:255-257: done/vm 同置, 且只挂在「目标号 ==
       * 最高使能颜色输出」的那一条导出上（:243/:247/:248 是其余导出的
       * en=0xf / vm=0 / done=0 默认值）。 */
      const bool is_last = (static_cast<int>(tgt) == c.fs_last_mrt); /* T-EXP-DONE-LAST-MRT */
      ins.aux[2] = is_last ? 1u : 0u;                    /* done */ /* T-EXP-DONE-LAST-MRT */
      ins.aux[3] = is_last ? 1u : 0u;                    /* vm   */ /* T-EXP-DONE-LAST-MRT */
   } else { /* T-EXP-DONE-LAST-MRT */
   ins.aux[2] = (tgt == 0 || tgt == 12) ? 1u : 0u;   /* done */
   ins.aux[3] = (tgt == 0) ? 1u : 0u;                /* vm */
   } /* T-EXP-DONE-LAST-MRT */

   for (unsigned ch = 0; ch < 4; ch++) {
      if (!(wrmask & (1u << ch)))
         continue;                  /* value component ch not written (src stays None) */
      if (ch + comp >= 4)
         return false;              /* component offset overflows the 4-slot EXP */
      /* Fixed when the value is the MIMG result (v0..v3) or an FS interp result;
       * Temp otherwise (VS attributes / ALU temps).  Value component ch maps to
       * EXP slot ch+comp so varying components stay 1:1 with io_semantics. */
      if (!resolve_vgpr_operand(c, val->ssa, ch, &ins.src[ch + comp]))
         return false;
   }

   /* Pad param exports to 4 channels: reuse the last valid source for every
    * unwritten slot (闭源 exp param0 v6,v7,v0,v0 = uv.x, uv.y, diffuse, diffuse). */
   if (is_param) {
      Operand last = Operand::none();
      for (int i = 3; i >= 0; i--) {
         if (ins.src[i].kind != Operand::Kind::None) {
            last = ins.src[i];
            break;
         }
      }
      if (last.kind != Operand::Kind::None) {
         for (int i = 0; i < 4; i++)
            if (ins.src[i].kind == Operand::Kind::None)
               ins.src[i] = last;
      }
   }

   /* 双 export 间 s_waitcnt expcnt(0) (闭源 vs_text.bin dw[12], 根因 C):
    * exp pos0(done=1) 后必须等 EXP 队列排空再发下一条 exp param0, 否则顶点/变元
    * 可能被 CP 乱序消费 (DRAW#2 定谳根因 C)。只对 VS 的 POS0 出口补一次。 */
   if (!c.is_fs && tgt == 12) {
      Instruction &wc = c.append(Opcode::s_waitcnt);
      wc.aux[0] = 0;   /* 0xe000000c */
   }
   return true;
}

/* Emit a non-vec ALU (mov/arith/bitop/cvt/comparison) and cache its def. */
static bool emit_alu(Isel &c, const nir_alu_instr *alu)
{
   const nir_op_info *info = &nir_op_infos[alu->op];
   Operand src[3] = { Operand::none(), Operand::none(), Operand::none() };

   /* ---- B2 P2: uniform 循环计数器 i++ -> s_add_i32 (SOP2 0x142, T2) ----
    * 只对 select_loop 标记的 phi/计数器链生效；普通单块 shader 的 iadd 继续走
    * v_add_u32（既有字节不变）。 */
   if (alu->op == nir_op_iadd && c.def_is_loop_uniform(&alu->def)) {
      Operand a, b;
      if (!resolve_src(c, &alu->src[0], &a) || !resolve_src(c, &alu->src[1], &b))
         return false;
      uint32_t sidx;
      if (!c.alloc_sgpr(&sidx))
         return false;
      Instruction &ins = c.append(Opcode::s_add_i32);
      ins.dst = Operand::temp(sidx, RegClass::SGPR);
      ins.src[0] = a;
      ins.src[1] = b;
      c.vals.push_back({ &alu->def, sidx, RegClass::SGPR });
      return true;
   }

   /* ---- comparisons -> v_cmp (VOPC, writes an SGPR pair) ---- */
   uint8_t cond = 0;
   bool is_unsigned = false;
   bool is_float = false;   /* f32 vs int comparison domain (group byte 0x04/0x0C) */
   bool is_cmp = cmp_cond_of(alu->op, &cond, &is_unsigned, &is_float);
   if (is_cmp) {
      /* G9/G7/R9: 若这个比较的唯一消费者是条件槽 (bcsel/b2f32/terminate_if)，
       * 推迟到消费者处发射，直接写 VCC —— 见 emit_mask_to_vcc 注释。 */
      if (sole_cond_consumer(&alu->def)) {
         c.deferred_cmp_defs.push_back(&alu->def);
         return true;
      }
      for (unsigned i = 0; i < info->num_inputs && i < 2; i++)
         if (!resolve_src(c, &alu->src[i], &src[i]))
            return false;
      /* R3: a multi-consumer compare lands in a FIXED even SGPR pair from the
       * mask pool (kMaskPairPoolBase), NOT in an RA-allocated temp pair.  The
       * linear-scan RA's find_free() does not align width-2 runs, so a temp pair
       * could land on an odd base (s1/s15/s19 observed), which is illegal for a
       * 64-bit pair.  The RA pre-colours both fixed lanes, so no temp aliases
       * them and the base is even by construction (no RA change needed). */
      Operand dst;
      if (!c.alloc_mask_pair(&dst))
         return false;
      /* G9 (LG1XX_ACO_CMP0=reg): 与 deferred 路径同一规范化 —— 寄存器放 src0，
       * 内联常量放 src1。默认关闭 ⇒ 字节不变。 */
      if (c.cmp0_reg)
         normalize_cmp_src0(&src[0], &src[1], &cond);
      emit_cmp_to(c, cond, is_float ? 0u : (is_unsigned ? 2u : 1u), src[0],
                  src[1], dst);
      c.vals.push_back({ &alu->def, dst.index, RegClass::SGPR, true });
      return true;
   }

   /* ---- bcsel/select -> v_cndmask_b32 (VOP3; src2 = VCC) ----
    * LG1xx cndmask semantics: dst = vcc ? src1 : src0.  NIR bcsel(cond, a, b) =
    * cond ? a : b，故 false 值 b 落 src0、true 值 a 落 src1。
    * G9: 掩码经 emit_mask_to_vcc 落到 VCC —— phaseV 真机 FAIL 的形态是 cndmask 的
    * src2 指向 RA 分配的普通 SGPR 对 s[4:5]（`v_cndmask_b32 v8, v9, v8, s[4:5]`，
    * tools/isa/m2b/phaseV_logs/vv_dump_normal.log dw[22-23]），这里改为硬件掩码
    * 寄存器 VCC，并让比较与选择相邻。 */
   if (alu->op == nir_op_bcsel) {
      /* cond 可能是 vecN 打包 def（mix(vec,bvec) 的产物），先下钻到标量。 */
      const nir_def *cond_def =
         resolve_bool_def(alu->src[0].src.ssa, alu->src[0].swizzle[0]);
      if (!cond_def || !cond_is_mask(c, cond_def)) {
         /* 静默拒绝会伪装成「渲染坏了」；打印构造便于归因。 */
         const nir_instr *ci = nir_def_instr(cond_def);
         fprintf(stderr, "[lg1xx-aco] bcsel cond unsupported: %s (%u comps)\n",
                 ci && ci->type == nir_instr_type_alu
                    ? nir_op_infos[nir_instr_as_alu(
                         const_cast<nir_instr *>(ci))->op].name
                    : (ci ? "non-alu" : "no-instr"),
                 cond_def->num_components);
         return false;   /* cond 必须是 lane mask (v_cmp 或布尔 SOP2 组合) */
      }

      Operand a = Operand::none(), b = Operand::none();
      if (!resolve_src(c, &alu->src[1], &a) || !resolve_src(c, &alu->src[2], &b))
         return false;

      uint32_t vidx;
      if (!c.alloc_vgpr(&vidx))
         return false;

      if (!emit_select_vcc(c, cond_def, b, a, vidx))
         return false;
      c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
      return true;
   }

   /* ---- R9: b2f32 (bool -> float) ---- */
   if (alu->op == nir_op_b2f32) {
      /* b2f32(cond) = cond ? 1.0f : 0.0f。cond 是 lane mask (SGPR 对)，必须
       * 逐 lane 转换：规格 R9 的 `s_and_b32 + s_cselect_b32 + v_mov_b32` 只对
       * 波内一致条件成立（SCC 是全波 OR，不是 per-lane 位），发散条件下会得到
       * 全波同值 → 画面整片同色。这里走 VCC 掩码选择 (v_cndmask 0.0/1.0)。 */
      const nir_def *cond_def =
         resolve_bool_def(alu->src[0].src.ssa, alu->src[0].swizzle[0]);
      if (!cond_def || !cond_is_mask(c, cond_def))
         return false;
      uint32_t vidx;
      if (!c.alloc_vgpr(&vidx))
         return false;
      if (!emit_select_vcc(c, cond_def, Operand::imm_i32(0),
                           Operand::imm_f32(1.0f), vidx))
         return false;
      c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
      return true;
   }

   /* ---- R3: boolean (bit_size==1) iand/ior/ixor -> SOP2 (scalar) ----
    * NIR keeps `a && b` as iand of two v_cmp results.  Emitting VOP3 v_and/v_or/
    * v_xor put the condition in a VGPR, and the bcsel path above then rejects it
    * (cond must be SGPR) -- ideas-logo.frag / ideas-paper.vert / shadow.frag /
    * gm_ideas_logo.frag.  In the boolean domain the operands come from v_cmp
    * (SGPR pairs) or other boolean results, so the scalar SOP2 forms
    * (s_and_b32 0x14C / s_or_b32 0x14E / s_xor_b32 0x150, all T2) are legal and
    * keep the condition scalar; this also removes the boolean v_and_b32/v_xor_b32
    * T0 usage.  A 32-bit iand/ior/ixor, or a boolean op with a non-scalar
    * operand, keeps the VOP3 path (no illegal scalar operand is ever emitted). */
   if ((alu->op == nir_op_iand || alu->op == nir_op_ior ||
        alu->op == nir_op_ixor) && alu->def.bit_size == 1) {
      Operand a, b;
      if (!resolve_src(c, &alu->src[0], &a) || !resolve_src(c, &alu->src[1], &b))
         return false;
      auto scalar = [](const Operand &o) {
         return o.reg_class == RegClass::SGPR ||
                o.kind == Operand::Kind::ImmI32 || o.kind == Operand::Kind::ImmF32;
      };
      if (scalar(a) && scalar(b)) {
         uint32_t sidx;
         if (!c.alloc_sgpr(&sidx))
            return false;
         Opcode op = alu->op == nir_op_iand ? Opcode::s_and_b32
                   : alu->op == nir_op_ior  ? Opcode::s_or_b32
                                            : Opcode::s_xor_b32;
         Instruction &ins = c.append(op);
         ins.dst = Operand::temp(sidx, RegClass::SGPR);
         ins.src[0] = a;
         ins.src[1] = b;
         c.vals.push_back({ &alu->def, sidx, RegClass::SGPR });
         return true;
      }
   }

   /* ---- regular ALU ---- */
   for (unsigned i = 0; i < info->num_inputs && i < 3; i++)
      if (!resolve_src(c, &alu->src[i], &src[i]))
         return false;
   /* Flush any p2 for interps consumed by this ALU (diffuse, after MIMG/WQM)
    * before the ALU reads their accumulated value (3attr FS 插值病灶 B). */
   if (!flush_interp_p2(c))
      return false;

   uint32_t vidx;
   if (!c.alloc_vgpr(&vidx))
      return false;
   Operand dst = Operand::temp(vidx, RegClass::VGPR);

   Opcode op = Opcode::v_mov_b32;
   switch (alu->op) {
   case nir_op_mov:     op = Opcode::v_mov_b32; break;
   case nir_op_fadd:    op = Opcode::v_add_f32; break;
   case nir_op_fsub:    op = Opcode::v_sub_f32; break;
   case nir_op_fmul:    op = Opcode::v_mul_f32; break;
   case nir_op_ffma:    op = Opcode::v_fma_f32; break;
   case nir_op_fsqrt:   op = Opcode::v_sqrt_f32; break;
   case nir_op_frcp:    op = Opcode::v_rcp_f32; break;
   /* ---- G1/G2/G4 (glmark2 三场景闸门): 单源 VOP1 类浮点, opcode 均闭源
    * gpucomp 直采实证 (tools/isa/fract/probe_gpucomp.py)。 ---- */
   case nir_op_ffract:  op = Opcode::v_fract_f32; break;   /* 0x15B0 e815b001 */
   case nir_op_ftrunc:  op = Opcode::v_trunc_f32; break;   /* 0x15C0 e815c001 */
   case nir_op_fceil:   op = Opcode::v_ceil_f32;  break;   /* 0x15D0 e815d001 */
   case nir_op_ffloor:  op = Opcode::v_floor_f32; break;   /* 0x15F0 e815f001 */
   case nir_op_fexp2:   op = Opcode::v_exp_f32;   break;   /* 0x1600 e8160001 */
   case nir_op_flog2:   op = Opcode::v_log_f32;   break;   /* 0x1610 e8161001 */
   case nir_op_frsq:    op = Opcode::v_rsq_f32;   break;   /* 0x1640 e8164001 */
   /* R6: jellyfish VS 的 sin/cos。闭源 gpucomp 直采样本 alu_sin/alu_cos
    * (tools/isa/fuzz_diff/golden/closed_ops.json VOP3:0x1690/0x16a0,
    * word0 e8169001 / e816a001) —— 与闭源同 opcode 同形态 (src0=sgpr)。 */
   case nir_op_fsin:    op = Opcode::v_sin_f32;   break;   /* 0x1690 T2 */
   case nir_op_fcos:    op = Opcode::v_cos_f32;   break;   /* 0x16A0 T2 */
    /* ---- R2 2026-09-09 真机裁决 (phase8_d4_med3_ccc04783, 帧中心 [255,255,128,64])
     *      + 2026-09-09 回归门裁决 (attr3_cube_nouniform, 见下) ----
     * 0x10B0 = max；0x1D60 = 3 源 med3；0x10B8 = max+clamp 位。故：
     *   fmax(a,b) -> 0x10B0(a, b, -inf)     —— 3 源，src2 必须是 VGPR
     *   fmin(a,b) -> 0x1D60(a, b, -inf)     —— 3 源 med3（0x10B0 做不了 min）
     * v_cmp+cndmask 真机不可靠 (phaseV)，v_min_f32(0x10A0) 真机证伪 (phaseM/U)。
     *
     * ⚠ 2026-09-09 真机回归门 normal FAIL 定谳（attr3_cube_nouniform）：
     *   `max(dot(a_normal,u_light), 0.0)` 的 2 源形态（src2 留 None → 编码 s0,
     *   flags bit6=0, `e810b009/08000908`）帧中心 [0,104,0,104]（应为
     *   [0,255,0,255]）；同一 VS 逐字节只换成 3 源 VGPR 形态（bit6=1,
     *   `e810b049/080a0908`）→ MATCH。⇒ src2 必须物化为 VGPR。
     *   D4 探针"src2 被忽略"的结论不成立（探针把 s0/s1/s2 预先清零，两假说同解）。 */
    case nir_op_fmax: {   /* 0x10B0；src[2] = -inf VGPR（恒等元，flags bit6=1）。 */
        /* src[0]/src[1] 已 resolve; 若为内联常量先物化到 VGPR (src1 允许 inline,
           src0 不允许; 两个都是内联常量的退化情形由 materialize_zero_vgpr 的
          SGPR 兜底避免 0x80 落 src0)。 */
        for (int i = 0; i < 2; i++) {
           if (src[i].kind == Operand::Kind::ImmI32 && src[i].index == 0u) {
              if (!materialize_zero_vgpr(c, src[1 - i], &src[i]))
                 return false;
           } else if (src[i].kind == Operand::Kind::ImmI32 ||
                      src[i].kind == Operand::Kind::ImmF32) {
              if (!materialize_src0_inline(c, Opcode::v_max_f32, &src[i]))
                 return false;
           }
        }
        /* 第三源 = -inf VGPR：max(a,b,-inf) = max(a,b)，且 bit6=1（真机必须）。
         * 必须在 append 之前物化 —— materialize_const_vgpr 是「就地 append」的，
         * 放到 max 之后会把 v_mov 排到使用点之后。 */
        Operand neg_inf;
        if (!materialize_neg_inf_vgpr(c, &neg_inf))
           return false;
        Instruction &ins = c.append(Opcode::v_max_f32);
        ins.dst = dst;
        ins.src[0] = src[0];
        ins.src[1] = src[1];
        ins.src[2] = neg_inf;
        c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
        return true;
    }
    case nir_op_fmin: {   /* min(a,b) = med3(a,b,-inf) -> 0x1D60 三源 med3。
                             * 0x10B0 是 max（不能做 min），0x10A0 已证伪。 */
        for (int i = 0; i < 2; i++) {
           if (src[i].kind == Operand::Kind::ImmI32 && src[i].index == 0u) {
              if (!materialize_zero_vgpr(c, src[1 - i], &src[i]))
                 return false;
           } else if (src[i].kind == Operand::Kind::ImmI32 ||
                      src[i].kind == Operand::Kind::ImmF32) {
              if (!materialize_src0_inline(c, Opcode::v_max_f32, &src[i]))
                 return false;
           }
        }
        /* 第三操作数 = -inf (SOP1 字面量物化到 VGPR)。 */
        Operand inf;
        if (!materialize_inf_vgpr(c, false, &inf))
           return false;
        Instruction &ins = c.append(Opcode::v_med3_f32);
        ins.dst = dst;
        ins.src[0] = src[0];
        ins.src[1] = src[1];
        ins.src[2] = inf;   /* -inf */
        c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
        return true;
    }
    case nir_op_fsat: {   /* clamp(x,0,1) = clamp(max(x,0),0,1) -> 0x10B8 (max + clamp 位)。
                            * 2026-09-09 D4 真机裁决：clamp 位真实生效 (A 通道 64)。
                            * 比历史 0x10B0(x,0,1.0) 少物化 1.0 且补上上界 clamp。
                            *
                            * src[2] 也物化为 -inf VGPR（2026-09-09 与 fmax 同步）：
                            * D4 探针的 A 通道用 2 源形态得 64，但探针把 s0 预先清零，
                            * 「src2 不读」与「src2 读成 s0=0」两假说同解 ⇒ 证据强度弱。
                            * fmax 的 2 源形态已被真机定谳为坏（[0,104,0,104]），
                            * 0x10B8 = 0x10B0|CLAMP 同族同 src2 语义，故一并消除 s0 依赖。
                            * 语义等价：max(x,0,-inf) = max(x,0)，再 clamp[0,1] 与原来逐值相同
                            * （-inf 是 max 的恒等元；且真机 -inf 三源 MATCH 已排除 med3 假说，
                            * med3(x,0,-inf)=min(x,0) 会把 fsat 打成恒 0，实测非如此）。 */
        /* src0 槽禁内联常量（VOP3 float ALU 族规则）；inline 0 也在此物化。 */
        if (!materialize_float_alu_src0(c, &src[0]))
           return false;
        Operand zero;
        if (!materialize_zero_vgpr(c, src[0], &zero))
           return false;
        Operand neg_inf;
        if (!materialize_neg_inf_vgpr(c, &neg_inf))
           return false;
        Instruction &sat = c.append(Opcode::v_max_f32_clamp);
        sat.dst = dst;
        sat.src[0] = src[0];
        sat.src[1] = zero;
        sat.src[2] = neg_inf;
        c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
        return true;
    }
    case nir_op_fdiv: {   /* x/y = x × rcp(y) (0x1620 实证; 无独立 fdiv 指令)。 */
       if (!materialize_float_alu_src0(c, &src[0]) ||
           !materialize_float_alu_src0(c, &src[1]))
          return false;
       uint32_t ridx;
       if (!c.alloc_vgpr(&ridx))
          return false;
       Instruction &rcp = c.append(Opcode::v_rcp_f32);
       rcp.dst = Operand::temp(ridx, RegClass::VGPR);
       rcp.src[0] = src[1];                      /* 1/y */
       Instruction &mul = c.append(Opcode::v_mul_f32);
       mul.dst = dst;
       mul.src[0] = src[0];
       mul.src[1] = Operand::temp(ridx, RegClass::VGPR);
       c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
       return true;
    }
    case nir_op_flrp: {   /* lerp(a,b,t) = fma(t, b-a, a) —— v_sub_f32+v_fma_f32
                            * (0x1020/0x1CB0 均实证)。 */
       if (!materialize_float_alu_src0(c, &src[0]) ||   /* a: fma 的 src2 也是它 */
           !materialize_float_alu_src0(c, &src[1]))    /* b: sub 的 src0 */
          return false;
       uint32_t didx;
       if (!c.alloc_vgpr(&didx))
          return false;
       Instruction &sub = c.append(Opcode::v_sub_f32);
       sub.dst = Operand::temp(didx, RegClass::VGPR);
       sub.src[0] = src[1];                      /* b */
       sub.src[1] = src[0];                      /* -a */
       Instruction &fma = c.append(Opcode::v_fma_f32);
       fma.dst = dst;
       fma.src[0] = src[2];                      /* t */
       fma.src[1] = Operand::temp(didx, RegClass::VGPR);   /* b-a */
       fma.src[2] = src[0];                      /* +a */
       c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
       return true;
    }
    /* ---- G-17 (task C): fdot3(a,b) = a.x*b.x + a.y*b.y + a.z*b.z ----
     * 语义等价降级（不引入新硬件特性），与 flrp/fpow 同风格的三指令序列：
     *    t0 = a.z * b.z            v_mul_f32 (0x1050, T1)
     *    t1 = a.y * b.y + t0       v_fma_f32 (0x1CB0, T2；flrp 已在用)
     *    dst= a.x * b.x + t1       v_fma_f32 (0x1CB0)
     * 累加顺序与 Mesa lower_fdot 的 xyzw 展开一致（((z+y)+x)），fdot3 语义本身
     * 允许融合（nir_opcodes.py: binop_reduce("fdot",...)，无精确舍入约束）。
     * 注：真实 GLSL 链路里 fdot3 到不了这里 —— lg1xx_nir_prepare 的
     * nir_lower_alu_to_scalar → nir_lower_alu_width → lower_fdot 已把它展开成
     * fmul/fadd（见 T-C 报告 §1.3）。本 case 覆盖「NIR 直接喂入 isel」的路径，
     * 使原先整 shader REJECT（emit_alu 的 unsupported ALU op: fdot3）变成可编译。 */
    case nir_op_fdot3: {
       Operand a[3], b[3];
       for (unsigned k = 0; k < 3; k++) {
          /* 逐分量解析（resolve_src 只取 swizzle[0]）。src0 槽禁 inline 常量，
           * resolve_vgpr_operand 一律物化到 VGPR，天然满足。 */
          if (!resolve_vgpr_operand(c, alu->src[0].src.ssa,
                                    alu->src[0].swizzle[k], &a[k]) ||
              !resolve_vgpr_operand(c, alu->src[1].src.ssa,
                                    alu->src[1].swizzle[k], &b[k]))
             return false;
       }
       uint32_t t0, t1;
       if (!c.alloc_vgpr(&t0) || !c.alloc_vgpr(&t1))
          return false;
       Instruction &mul = c.append(Opcode::v_mul_f32);
       mul.dst = Operand::temp(t0, RegClass::VGPR);
       mul.src[0] = a[2];
       mul.src[1] = b[2];
       Instruction &fma_y = c.append(Opcode::v_fma_f32);
       fma_y.dst = Operand::temp(t1, RegClass::VGPR);
       fma_y.src[0] = a[1];
       fma_y.src[1] = b[1];
       fma_y.src[2] = Operand::temp(t0, RegClass::VGPR);
       Instruction &fma_x = c.append(Opcode::v_fma_f32);
       fma_x.dst = dst;
       fma_x.src[0] = a[0];
       fma_x.src[1] = b[0];
       fma_x.src[2] = Operand::temp(t1, RegClass::VGPR);
       c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
       return true;
    }
    case nir_op_fpow: {   /* pow(x,y) = exp2(y × log2(x)) —— v_log+v_mul+v_exp
                            * (0x1610/0x1050/0x1600 均实证)。 */
       if (!materialize_float_alu_src0(c, &src[0]) ||   /* x: log 的 src0 */
           !materialize_float_alu_src0(c, &src[1]))    /* y: mul 的 src0 */
          return false;
       uint32_t lidx, midx;
       if (!c.alloc_vgpr(&lidx) || !c.alloc_vgpr(&midx))
          return false;
       Instruction &lg = c.append(Opcode::v_log_f32);
       lg.dst = Operand::temp(lidx, RegClass::VGPR);
       lg.src[0] = src[0];
       Instruction &mul = c.append(Opcode::v_mul_f32);
       mul.dst = Operand::temp(midx, RegClass::VGPR);
       mul.src[0] = src[1];
       mul.src[1] = Operand::temp(lidx, RegClass::VGPR);
       Instruction &ex = c.append(Opcode::v_exp_f32);
       ex.dst = dst;
       ex.src[0] = Operand::temp(midx, RegClass::VGPR);
       c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
       return true;
    }
    case nir_op_fabs: {   /* abs(x)=max(x,-x) -> 0x10B0，src[2] = -inf VGPR (flags bit6=1)。
                             * 2026-09-09 回归门定谳：0x10B0 的 2 源形态 (src2=s0) 在真机
                             * 产出错帧，src2 必须物化为 VGPR；-inf 是 max 的恒等元。 */
        uint32_t tvidx;
        if (!c.alloc_vgpr(&tvidx))
           return false;
        Instruction &neg = c.append(Opcode::v_mul_f32);
        neg.dst = Operand::temp(tvidx, RegClass::VGPR);
        neg.src[0] = src[0];
        neg.src[1] = Operand::imm_f32(-1.0f);   /* -x */
        Operand neg_inf;
        if (!materialize_neg_inf_vgpr(c, &neg_inf))
           return false;
        Instruction &ins = c.append(Opcode::v_max_f32);
        ins.dst = dst;
        ins.src[0] = src[0];                    /* x */
        ins.src[1] = Operand::temp(tvidx, RegClass::VGPR);  /* -x */
        ins.src[2] = neg_inf;                   /* -inf (bit6=1) */
        c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
        return true;
    }
   case nir_op_fneg:     /* -x = x × -1.0 (v_mul_f32=0x1050 已验证; -1.0=内联 0xF3 落 src1)。
                           * 不用 v_xor_b32(0x1150)+INT32_MIN (未实证/字面量非法);
                           * 也不用 0.0−x: src0=inline0 在本硬件被跳过/挂起
                           * (phaseR 真机定谳)。 */
      op = Opcode::v_mul_f32;
      src[1] = Operand::imm_f32(-1.0f);      /* value × -1.0 */
      break;
   /* ---- R10: fsign(x) = b2f(x>=0) - b2f(x<=0) ----
    * 全程 T1/T2：v_cmp (0x0430/0x0460) + v_cndmask (0x1000) + v_sub_f32 (0x1020)。
    * 用 >= / <= 而不是 > / <：这样 x = ±0.0 时两边都成立 → 1.0 - 1.0 = 0，
    * 与 GLSL sign() 对 ±0 的约定一致 (纯位运算路线会把 -0.0 判成 -1.0)。
    * 常量 0 只落 src1 (phaseR: inline 0x80 落 src0 非法)。 */
   case nir_op_fsign: {
      if (!materialize_float_alu_src0(c, &src[0]))
         return false;
      uint32_t t1, t2;
      if (!c.alloc_vgpr(&t1) || !c.alloc_vgpr(&t2))
         return false;
      if (!emit_cmp_select(c, 6, 0, src[0], Operand::imm_i32(0),
                           Operand::imm_i32(0), Operand::imm_f32(1.0f), t1))
         return false;                                        /* x >= 0 (f32) */
      if (!emit_cmp_select(c, 3, 0, src[0], Operand::imm_i32(0),
                           Operand::imm_i32(0), Operand::imm_f32(1.0f), t2))
         return false;                                        /* x <= 0 (f32) */
      Instruction &sub = c.append(Opcode::v_sub_f32);
      sub.dst = dst;
      sub.src[0] = Operand::temp(t1, RegClass::VGPR);
      sub.src[1] = Operand::temp(t2, RegClass::VGPR);
      c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
      return true;
   }
   /* ---- R5: isign(x) = (x>=0 ? 1 : 0) + (x<=0 ? -1 : 0) ----
    * x>0 → 1+0；x<0 → 0-1；x=0 → 1-1=0。全 T1/T2：
    * v_cmp (0x0C30/0x0C60) + v_cndmask (0x1000) + v_add_u32 (0x1190)。
    * 不用 v_sub_u32 (T3)：用 -1/0 的 cndmask + 加法代替减法。 */
   case nir_op_isign: {
      uint32_t t1, t2;
      if (!c.alloc_vgpr(&t1) || !c.alloc_vgpr(&t2))
         return false;
      if (!emit_cmp_select(c, 6, 1, src[0], Operand::imm_i32(0),
                           Operand::imm_i32(0), Operand::imm_i32(1), t1))
         return false;                                        /* x >= 0 (i32) */
      if (!emit_cmp_select(c, 3, 1, src[0], Operand::imm_i32(0),
                           Operand::imm_i32(0), Operand::imm_i32(-1), t2))
         return false;                                        /* x <= 0 (i32) */
      Instruction &add = c.append(Opcode::v_add_u32);
      add.dst = dst;
      add.src[0] = Operand::temp(t1, RegClass::VGPR);
      add.src[1] = Operand::temp(t2, RegClass::VGPR);
      c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
      return true;
   }
   /* ---- D7: fmod / frem ----
    * 无闭源样本 (gpucomp probe 与 80 份真机闭源捕获里都没有 fmod；语料里只有
    * glmark2/terrain-noise.frag 用 mod())。按 Mesa 自身的降级定义展开：
    *   nir_opt_algebraic.py:2507 fmod(a,b) -> a - b*ffloor(a/b)   (GLSL mod)
    *   nir_opt_algebraic.py:2508 frem(a,b) -> a - b*ftrunc(a/b)   (C fmod)
    * 其中 a/b 走本后端的 fdiv = a*rcp(b)。opcode 全 T1/T2:
    * v_rcp_f32 0x1620 / v_mul_f32 0x1050 / v_floor_f32 0x15F0 /
    * v_trunc_f32 0x15C0 / v_sub_f32 0x1020。 */
   case nir_op_fmod:
   case nir_op_frem: {
      if (!materialize_float_alu_src0(c, &src[0]) ||   /* a: mul/sub 的 src0 */
          !materialize_float_alu_src0(c, &src[1]))    /* b: rcp 的 src0 */
         return false;
      uint32_t ridx, qidx, fidx, midx;
      if (!c.alloc_vgpr(&ridx) || !c.alloc_vgpr(&qidx) ||
          !c.alloc_vgpr(&fidx) || !c.alloc_vgpr(&midx))
         return false;
      Instruction &rcp = c.append(Opcode::v_rcp_f32);
      rcp.dst = Operand::temp(ridx, RegClass::VGPR);
      rcp.src[0] = src[1];                              /* 1/b */
      Instruction &q = c.append(Opcode::v_mul_f32);
      q.dst = Operand::temp(qidx, RegClass::VGPR);
      q.src[0] = src[0];
      q.src[1] = Operand::temp(ridx, RegClass::VGPR);    /* a/b */
      Instruction &fl = c.append(alu->op == nir_op_fmod ? Opcode::v_floor_f32
                                                       : Opcode::v_trunc_f32);
      fl.dst = Operand::temp(fidx, RegClass::VGPR);
      fl.src[0] = Operand::temp(qidx, RegClass::VGPR);
      Instruction &m = c.append(Opcode::v_mul_f32);
      m.dst = Operand::temp(midx, RegClass::VGPR);
      m.src[0] = src[1];
      m.src[1] = Operand::temp(fidx, RegClass::VGPR);    /* b*floor(a/b) */
      Instruction &sub = c.append(Opcode::v_sub_f32);
      sub.dst = dst;
      sub.src[0] = src[0];
      sub.src[1] = Operand::temp(midx, RegClass::VGPR);
      c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
      return true;
   }
   case nir_op_iand:    op = Opcode::v_and_b32; break;
   case nir_op_ior:     op = Opcode::v_or_b32; break;
   case nir_op_ixor:    op = Opcode::v_xor_b32; break;
   case nir_op_ishl:    op = Opcode::v_lshlrev_b32; break;   /* dst = src1 << src0 */
   case nir_op_ushr:    op = Opcode::v_lshrrev_b32; break;
   case nir_op_ishr:    op = Opcode::v_ashrrev_i32; break;
   case nir_op_i2f32:   op = Opcode::v_cvt_f32_i32; break;
   case nir_op_u2f32:   op = Opcode::v_cvt_f32_u32; break;
   case nir_op_f2i32:   op = Opcode::v_cvt_i32_f32; break;
   case nir_op_f2u32:   op = Opcode::v_cvt_u32_f32; break;
   case nir_op_iadd:    op = Opcode::v_add_u32; break;   /* 32-bit add (bit-identical i32/u32) */
   default:
      /* 静默拒绝会伪装成"取指/渲染坏了"(回退 B2 stub → 整帧清屏色)。打印 op 名
       * 便于真机归因 (stderr 仅失败时输出; 无行为变化)。 */
      fprintf(stderr, "[lg1xx-aco] unsupported ALU op: %s\n",
              nir_op_infos[alu->op].name);
      return false;   /* unsupported ALU op */
   }

   /* VOP3 float ALU src0 槽不支持 inline 常量 (闭源统计), 物化到 VGPR。
    * 覆盖常规 ALU (fadd/fsub/fmul 首操作数为常量) 的非零 inline (v_mov_b32)。
    * inline 0 (0x80) 落 src0 连 v_mov_b32 也非法 (phaseR 定谳), 走 v_mul_f32。 */
   if (src[0].kind == Operand::Kind::ImmI32 && src[0].index == 0) {
      if (!materialize_zero_vgpr(c, Operand::fixed(0, RegClass::VGPR), &src[0]))
         return false;
   } else if (!materialize_src0_inline(c, op, &src[0]))
      return false;

   Instruction &ins = c.append(op);
   ins.dst = dst;
   ins.src[0] = src[0];
   ins.src[1] = src[1];
   ins.src[2] = src[2];

   c.vals.push_back({ &alu->def, vidx, RegClass::VGPR });
   return true;
}

/* Pass 1a: count distinct-constant usage across store_output channels.
 * B2 P2: 遍历**全部块**（多块程序的 store_output 可能在 loop 之后的退出块；
 * 单块程序退化为原来的单块扫描，字节不变）。 */
static void count_constants(Isel &c, nir_function_impl *impl)
{
   nir_foreach_block(block, impl) {
   nir_foreach_instr(instr, block) {
      if (instr->type != nir_instr_type_intrinsic)
         continue;

      nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
      if (intr->intrinsic != nir_intrinsic_store_output)
         continue;

      unsigned wrmask = nir_intrinsic_write_mask(intr);
      unsigned comp = nir_intrinsic_component(intr);
      const nir_def *def = intr->src[0].ssa;

      for (unsigned ch = 0; ch < 4; ch++) {
         uint32_t bits;
         if (!(wrmask & (1u << ch)))
            continue;
         if (!def_const_bits(def, ch - comp, &bits))
            continue;

         size_t i;
         for (i = 0; i < c.consts.size(); i++)
            if (c.consts[i].bits == bits)
               break;
         if (i == c.consts.size())
            c.consts.push_back({ bits, 0, 0 });
         c.consts[i].uses++;
      }
   }
   }
}

/* Pass 1b: sort constants by (uses asc, bits asc) and materialize v_movs. */
static bool materialize_constants(Isel &c)
{
   std::sort(c.consts.begin(), c.consts.end(),
             [](const ConstEntry &a, const ConstEntry &b) {
                if (a.uses != b.uses)
                   return a.uses < b.uses;
                return a.bits < b.bits;
             });

   for (ConstEntry &e : c.consts) {
      uint32_t vidx;
      if (!c.alloc_vgpr(&vidx))
         return false;
      e.vgpr = vidx;

      if (e.bits == 0) {
         /* 常量 0.0: v_mov_b32 v?,0 的 0x80(inline 0) 落 src0 会被硬件跳过
          * (phaseR 定谳), 改用 v_mul_f32 v?, v0, 0 (v0 = 顶点id(VS)/重心(FS),
          * 恒有限; inline 0 落 src1 合法, 贴闭源 v_mul_f32 v0,v3,0)。 */
         Instruction &mul = c.append(Opcode::v_mul_f32);
         mul.dst = Operand::temp(vidx, RegClass::VGPR);
         mul.src[0] = Operand::fixed(0, RegClass::VGPR);
         mul.src[1] = Operand::imm_i32(0);
         continue;
      }

      Operand src;
      if (is_inline_const(e.bits)) {
         src = const_operand(e.bits);
      } else {
         /* 非内联常量: v_mov_b32 (VOP1) 无 32 位字面量, 先 s_mov_b32 物化到
          * SGPR (必须在 v_mov_b32 之前 append, 否则 SGPR 在其定义前被引用)。 */
         int s = materialize_const_sgpr(c, e.bits);
         if (s < 0)
            return false;
         src = Operand::temp(static_cast<uint32_t>(s), RegClass::SGPR);
      }

      Instruction &ins = c.append(Opcode::v_mov_b32);
      ins.dst = Operand::temp(vidx, RegClass::VGPR);
      ins.src[0] = src;
   }
   return true;
}

/* R1 Form 1: phi 常量入边物化 (追加式, 不改既有池的排序/编号)。
 * count_constants() 只收集 store_output 通道, 于是「只作为 phi 入边出现」的
 * 常量 (如 `%8 = phi b0: %0 (0x0), b4: %12`) 从未进池 →
 * emit_phi_edge_copy -> resolve_vgpr_operand -> ctx_const_vgpr 查表 miss。
 * 这里在 materialize_constants() 之后扫描所有块: 对**发散 (必落 VGPR) 的 phi**
 * 的常量入边, 把缺的常量按发现顺序追加物化。既有池条目的 v 编号不变 →
 * 无 phi 常量入边的 shader 逐字节零影响; uniform phi 的常量入边继续由
 * resolve_uniform_operand (inline/SGPR 字面量) 处理, 绝不为此多发 VGPR 指令
 * (min_while 等 uniform 计数器零回归)。 */
static bool materialize_phi_edge_constants(Isel &c, nir_function_impl *impl)
{
   nir_foreach_block(block, impl) {
      nir_foreach_phi(phi, block) {
         if (!nir_def_is_divergent_at_use_block(&phi->def, block))
            continue;   /* uniform phi: 常量入边不走 VGPR 池 */
         nir_foreach_phi_src(ps, phi) {
            uint32_t bits;
            if (!def_const_bits(ps->src.ssa, 0, &bits))
               continue;
            if (ctx_const_vgpr(c, bits) >= 0)
               continue;
            if (materialize_const_vgpr(c, bits) < 0)
               return false;
         }
      }
   }
   return true;
}

/* 从 pipe_vertex_element.src_format (raw pipe_format, 透传自 draw 状态) 推断该属性
 * 的逻辑分量数: R32G32B32_FLOAT→3 (取指 xyzw, w 占位)、R32G32_FLOAT→2 (xy)、
 * R32G32B32A32_FLOAT→4 (xyzw)。与 arena 侧 lg1xx_vbo_srd_format(e->src_format)
 * 同源 (同一份 vertex_elements), 不受 nir_lower_io_to_scalar 打穿 NIR 输入变量的
 * 影响 (真实 st/mesa 把顶点输入按 vec4 填充, load_input component 到 3, 若用
 * max(component)+1 会得 4 → vec3 恒走 format_xy、z 分量不装载)。
 * 返回 0 = 未知格式, 由调用方回落 max(component)+1 (合成 NIR 兜底)。 */
static uint32_t src_format_comps(uint32_t fmt)
{
   switch (fmt) {
   case PIPE_FORMAT_R32G32B32_FLOAT:
      return 3u;
   case PIPE_FORMAT_R32G32_FLOAT:
      return 2u;
   case PIPE_FORMAT_R32G32B32A32_FLOAT:
      return 4u;
   case PIPE_FORMAT_R32_FLOAT:
      return 1u;   /* float 属性 → format_x (闭源 probe: 1 分量 → 0x00) */
   default:
      return 0u;   /* 未知: caller 回落 max(component)+1 */
   }
}

/* ============================================================================
 * B2 P2: 控制流降级（canonical 单回边自然循环）
 * ==========================================================================*/

/* 把一个 def 解析成「标量（SGPR）操作数」：内联常量 / SGPR temp / 惰性发射的
 * load_uniform。非 uniform 值一律失败（调用方据此拒绝，绝不发错分支）。 */
static bool resolve_uniform_operand(Isel &c, const nir_def *def, Operand *out)
{
   uint32_t bits;
   if (def_const_bits(def, 0, &bits)) {
      if (is_inline_const(bits)) {
         *out = const_operand(bits);
         return true;
      }
      int s = materialize_const_sgpr(c, bits);
      if (s < 0)
         return false;
      *out = Operand::temp(static_cast<uint32_t>(s), RegClass::SGPR);
      return true;
   }

   const ValEntry *v = ctx_val(c, def);
   if (!v) {
      const nir_instr *instr = nir_def_instr(def);
      if (instr->type == nir_instr_type_intrinsic) {
         const nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
         if (intr->intrinsic == nir_intrinsic_load_uniform) {
            if (!emit_uniform_load(c, intr))
               return false;
            v = ctx_val(c, def);
         }
      }
      if (!v)
         return false;
   }
   if (v->reg_class != RegClass::SGPR)
      return false;   /* 发散值：MVP 拒绝 */
   *out = val_entry_operand(*v);
   return true;
}

/* NIR 整数比较 op -> SOPC 基础条件 0..5 + unsigned 位（见 assembler sopc_of）。
 * 注意与 VOPC 的条件码不同（VOPC ige=6，SOPC ge=3）。 */
static bool sopc_cond_of_nir(nir_op op, uint32_t *cond, uint32_t *is_unsigned)
{
   switch (op) {
   case nir_op_ieq: *cond = 0; *is_unsigned = 0; return true;
   case nir_op_ine: *cond = 1; *is_unsigned = 0; return true;
   case nir_op_ige: *cond = 3; *is_unsigned = 0; return true;
   case nir_op_ilt: *cond = 4; *is_unsigned = 0; return true;
   case nir_op_uge: *cond = 3; *is_unsigned = 1; return true;
   case nir_op_ult: *cond = 4; *is_unsigned = 1; return true;
   default:         return false;
   }
}

/* phi 的边拷贝：把 pred 边源写入 phi 的 IR temp（复用同一 temp = 双定义，
 * RA 取首次 def 作区间起点、last_use 取最大值 → 区间覆盖整轮循环）。 */
static bool emit_phi_edge_copy(Isel &c, nir_phi_instr *phi, nir_block *pred)
{
   const ValEntry *v = ctx_val(c, &phi->def);
   if (!v)
      return false;
   nir_phi_src *ps = nir_phi_get_src_from_block(phi, pred);
   if (!ps)
      return false;

   Operand src;
   if (v->reg_class == RegClass::SGPR) {
      if (!resolve_uniform_operand(c, ps->src.ssa, &src))
         return false;
      Instruction &ins = c.append(Opcode::s_mov_b32);
      ins.dst = Operand::temp(v->temp, RegClass::SGPR);
      ins.src[0] = src;
   } else {
      if (!resolve_vgpr_operand(c, ps->src.ssa, 0, &src))
         return false;
      Instruction &ins = c.append(Opcode::v_mov_b32);
      ins.dst = Operand::temp(v->temp, RegClass::VGPR);
      ins.src[0] = src;
   }
   return true;
}

/* canonical 退出测试识别：loop->body 中恰有一个 if，其 then 分支是「单空块 +
 * nir_jump_break」、else 分支为空。返回该 if，失败返回 NULL。 */
static nir_if *canonical_exit_if(nir_loop *loop)
{
   nir_if *exit_if = NULL;
   foreach_list_typed(nir_cf_node, n, node, &loop->body) {
      if (n->type == nir_cf_node_if) {
         if (exit_if)
            return NULL;   /* 多个 if：MVP 拒绝 */
         nir_if *iff = nir_cf_node_as_if(n);
         if (!iff->condition.ssa)
            return NULL;

         /* then：恰一个块，块内只有一条 break 跳转 */
         nir_block *tb = NULL;
         foreach_list_typed(nir_cf_node, t, node, &iff->then_list) {
            if (t->type != nir_cf_node_block || tb)
               return NULL;
            tb = nir_cf_node_as_block(t);
         }
         if (!tb || !exec_list_is_singular(&tb->instr_list))
            return NULL;
         if (!nir_block_ends_in_jump(tb))
            return NULL;
         if (nir_instr_as_jump(nir_block_last_instr(tb))->type != nir_jump_break)
            return NULL;

         /* else：空（无 cf_node 或单个空块） */
         unsigned ec = 0;
         foreach_list_typed(nir_cf_node, e, node, &iff->else_list) {
            if (e->type != nir_cf_node_block || ++ec > 1)
               return NULL;
         }
         exit_if = iff;
      } else if (n->type != nir_cf_node_block) {
         return NULL;   /* 嵌套 loop 等 */
      }
   }
   return exit_if;
}

/* 沿 vecN / mov 打包链把 (def, comp) 解析到真正产生该通道的**标量 load_input**
 * def（nir_lower_io_to_scalar 会把 vec3 属性拆成 3 个标量 load_input 再用
 * vecN 重新打包，mov 的源因此是 pack 而非 load_input 本身）。 */
static const nir_def *resolve_fetch_scalar(const nir_def *def, unsigned comp)
{
   if (!def)
      return NULL;
   const nir_instr *instr = nir_def_instr(def);
   if (!instr)
      return NULL;
   if (instr->type == nir_instr_type_intrinsic) {
      const nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
      return intr->intrinsic == nir_intrinsic_load_input ? def : NULL;
   }
   if (instr->type != nir_instr_type_alu)
      return NULL;
   const nir_alu_instr *alu = nir_instr_as_alu(instr);
   if (alu->op >= nir_op_vec2 && alu->op <= nir_op_vec4) {
      if (comp >= nir_op_infos[alu->op].num_inputs)
         return NULL;
      return resolve_fetch_scalar(alu->src[comp].src.ssa, alu->src[comp].swizzle[0]);
   }
   if (alu->op == nir_op_mov) {
      if (comp >= 4)
         return NULL;
      return resolve_fetch_scalar(alu->src[0].src.ssa, alu->src[0].swizzle[comp]);
   }
   return NULL;
}

/* ==================== 发现 3 (2026-09-09): exp 源直用取指 dest ====================
 *
 * 定谳「谁插入了 exp 源前的 6 条 v_mov」：
 *   1) NIR 层：lg1xx_nir_prepare 的 nir_lower_io_to_scalar(nir_var_shader_in)
 *      (lg1xx_compiler.c:823) 把 `gl_Position = vec4(a_pos, 1.0)` 的 vec3 输入
 *      打散成 3 个标量 load_input；前端/链接期留下的逐分量打包 mov
 *      (`%4 = mov %3.x`) 是**标量 ALU**，进 isel 时仍在 NIR 里。
 *   2) isel 层：select_block 的 ALU 分支对每个 nir_op_mov 调用 emit_alu，后者
 *      的 `case nir_op_mov: op = Opcode::v_mov_b32` (lg1xx_aco_isel.cpp:1884)
 *      alloc_vgpr() 一个新 Temp 并真的发一条 v_mov_b32，把 mov 的 def 缓存成
 *      **Temp** ValEntry。exp 源经 resolve_vgpr_operand 取到的是这个 Temp，
 *      而不是取指 dest 的 Fixed 物理寄存器 —— 这就是「export 源经过搬移」。
 *   3) ra.cpp **不插入任何指令**（lg1xx_aco_ra.cpp:376 "RA cannot insert memory
 *      ops"，全文无 v_mov 发射），故病灶 100% 在 isel 侧。
 *
 * 修复：当 mov 是「标量 -> 标量」且源是**取指 dest**（load_input 的 Fixed
 * ValEntry）时，不发射 v_mov，而是把 mov 的 def 直接登记为同一物理寄存器的
 * Fixed 别名 ValEntry。后续 resolve_vgpr_operand(mov_def) 于是解析到 Fv<dest>，
 * exp 源与闭源形态一致（V2 真机定谳：删 6 条 v_mov、exp 源直用取指 dest →
 * 帧中心 0xff00ff / uniq=1）。
 *
 * 重叠正确性（2 属性 vec3: vbase=[0,3]，取指宽度 4 ⇒ attr0 的 v3(w 填充槽) 被
 * attr1 的取指 dest v3..v6 覆盖）：别名让**消费点直接读物理寄存器**，因此只有
 * 在「源寄存器不会被任何**后续**取指覆盖」时才允许别名；否则保守拒绝、保留
 * 原来的 v_mov 快照（字节与改动前逐字一致）。这样重叠槽位上的消费行为与改动前
 * 完全相同，不引入新错误。 */
static bool try_alias_fetch_mov(Isel &c, const nir_alu_instr *alu)
{
   if (alu->op != nir_op_mov)
      return false;
   /* 只做 VS 顶点取指路径：FS 的固定 VGPR 文件与 interp/MIMG 结果共用
    * (interp_p1/p2、image_sample 的 vdata 都写 Fv0..)，而本函数的覆盖模型只
    * 覆盖顶点取指 dest；FS 的 load_input (flat varying) 也有同样的 mov 搬运，
    * 但不属于发现 3 的病灶，保持原字节不变。 */
   if (c.is_fs)
      return false;
   /* 只处理标量 mov（nir_lower_io_to_scalar 之后的形态）: 矢量 mov 的每个通道
    * 可能落不同物理寄存器，单个别名 ValEntry 表达不了。 */
   if (alu->def.bit_size != 32 || alu->def.num_components != 1)
      return false;

   const nir_alu_src *as = &alu->src[0];
   if (!as->src.ssa)
      return false;

   /* mov 的通道 0 最终来自哪个标量 load_input（穿过 vecN pack / mov 链）。 */
   const nir_def *ld = resolve_fetch_scalar(as->src.ssa, as->swizzle[0]);
   if (!ld || ld->num_components != 1)
      return false;   /* 未 scalarize 的形态：保持原字节（isel 现状） */

   const ValEntry *v = ctx_val(c, ld);
   if (!v || !v->fixed || v->reg_class != RegClass::VGPR)
      return false;

   /* 属性序号 = base 在 vs_attr_bases 中的位置。 */
   const nir_intrinsic_instr *lintr =
      nir_instr_as_intrinsic(nir_def_instr(ld));
   uint32_t ibase = nir_intrinsic_base(lintr);
   size_t a = 0;
   for (; a < c.vs_attr_bases.size(); a++)
      if (c.vs_attr_bases[a] == ibase)
         break;
   if (a == c.vs_attr_bases.size())
      return false;   /* 不在预扫描表内（不应发生） */

   /* 后续取指覆盖检查（重叠槽位）：dest 落在任何之后属性的取指 dest 区间内则
    * 拒绝别名，保留 v_mov 快照 —— 与改动前逐字节一致。 */
   const uint32_t reg = v->temp;
   for (size_t k = a + 1; k < c.vs_attr_vbase.size(); k++) {
      uint32_t w = buffer_load_format_width(c.vs_attr_comps[k],
                                            c.vs_attr_conservative[k] != 0);
      if (reg >= c.vs_attr_vbase[k] && reg < c.vs_attr_vbase[k] + w)
         return false;
   }

   c.vals.push_back({ &alu->def, reg, RegClass::VGPR, true });
   return true;
}

/* 发射一个 nir_block 的指令（原 select_nir 的单块遍历）。skip_instr != NULL 时
 * 跳过该指令（循环退出条件：改由 s_cmp 发射）。phi 一律跳过（边拷贝处理）。 */
static bool select_block(Isel &c, nir_block *block, const nir_instr *skip_instr)
{
   nir_foreach_instr(instr, block) {
      if (instr->type == nir_instr_type_phi)
         continue;
      if (skip_instr && instr == skip_instr)
         continue;
      switch (instr->type) {
      case nir_instr_type_load_const:
      case nir_instr_type_undef:
      case nir_instr_type_deref:   /* variable/attribute derefs: consumed by the
                                    * load_* intrinsics, emit nothing */
      case nir_instr_type_jump:    /* trailing return of the single block */
         break;
      case nir_instr_type_intrinsic: {
         nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
         switch (intr->intrinsic) {
         case nir_intrinsic_store_output:
            if (!emit_store_output(c, intr))
               return false;
            break;
         case nir_intrinsic_load_interpolated_input:
            if (!emit_interp(c, intr))
               return false;
            break;
         case nir_intrinsic_load_input:
            /* D1: VS 顶点取指 / FS flat→插值 由 emit_load_input 分派。 */
            if (!emit_load_input(c, intr))
               return false;
            break;
         case nir_intrinsic_load_vertex_id:
            break;   /* reserved by the pre-scan */
         case nir_intrinsic_load_uniform:
            if (!emit_uniform_load(c, intr))
               return false;
            break;
         case nir_intrinsic_load_barycentric_pixel:
         case nir_intrinsic_load_barycentric_coord_pixel:
         case nir_intrinsic_load_barycentric_centroid:
         case nir_intrinsic_load_barycentric_coord_centroid:
         case nir_intrinsic_load_barycentric_sample:
         case nir_intrinsic_load_barycentric_coord_sample:
         case nir_intrinsic_load_barycentric_model:
            /* Barycentric coords live in the hardware-ABI v0/v1 (I/J); the
             * v_interp_p1/p2 ops read them implicitly via the p10/p20 slots, so
             * these loads emit nothing. */
            break;
         case nir_intrinsic_barrier: {
            /* 18.3.6 ac_build_s_barrier (ac_llvm_build.c:353-357).  Emitted only
             * under LG1XX_ACO_BARRIER (default off => no byte change). */
            if (barrier_policy()) {
               Instruction &bar = c.append(Opcode::s_barrier);
               bar.aux[0] = 0;
            }
            break;
         }
         case nir_intrinsic_terminate_if: {
            /* G7: discard。NIR 条件 -> lane mask -> VCC -> exec &= ~vcc
             * (s_andn2_b64 exec,exec,vcc = SOP2 0x153, T2)。被 kill 的 lane 在
             * 余下指令里不活跃；FS 的 WQM 收尾是
             * `s_and_b64 exec, exec, s[4:5]`（isel 的 MIMG 收尾，保存的原 exec），
             * 用 AND 而非 MOV，所以被杀 lane 不会被复活。
             * 条件通常是发散比较（min_discard.frag: `%7 = flt 0.5, %3` 的唯一消费者
             * 就是 terminate_if），故走 emit_mask_to_vcc 的推迟 v_cmp->VCC 路线。
             * R3: mask 落点按 mask_operand 策略 (VCC 或固定偶数 SGPR 对)，
             * 两条路线 s_andn2_b64 都读 64 位掩码对。 */
            Operand mask;
            if (!emit_mask_to_vcc(c, intr->src[0].ssa, &mask))
               return false;
            Instruction &an = c.append(Opcode::s_andn2_b64);
            an.dst = Operand::special(SpecialReg::exec);
            an.src[0] = Operand::special(SpecialReg::exec);
            an.src[1] = mask;
            break;
         }
         default:
            return false;   /* unsupported intrinsic */
         }
         break;
      }
      case nir_instr_type_alu: {
         nir_alu_instr *alu = nir_instr_as_alu(instr);
         if (alu->op >= nir_op_vec2 && alu->op <= nir_op_vec4)
            break;   /* vecN: resolved per-component by the operand resolver */
         /* 发现 3: 取指 dest 的分量搬运 (nir_op_mov) 别名到同一物理寄存器，
          * 不再发射 v_mov（见 try_alias_fetch_mov）。 */
         if (try_alias_fetch_mov(c, alu))
            break;
         if (!emit_alu(c, alu))
            return false;
         break;
      }
      case nir_instr_type_tex: {
         nir_tex_instr *tex = nir_instr_as_tex(instr);
         if (!emit_tex(c, tex))
            return false;
         break;
      }
      default:
         return false;   /* unsupported instruction type */
      }
   }
   return true;
}

/* MVP 支持的最小循环：loop->body = [header, exit_if, latch]，单回边
 * latch->header，退出条件 uniform 整数比较，phi 数 <= 4。其余一律拒绝。 */
static bool select_loop(Isel &c, nir_loop *loop)
{
   nir_block *header = nir_loop_first_block(loop);
   nir_block *latch = nir_loop_last_block(loop);
   if (!header || !latch || header == latch)
      return false;
   if (nir_block_num_preds(header) != 2)
      return false;

   nir_if *exit_if = canonical_exit_if(loop);
   if (!exit_if)
      return false;

   /* 只接受 [header, exit_if, latch] 三节点（嵌套/额外块 MVP 拒绝）。 */
   unsigned nc = 0;
   bool seen_header = false, seen_if = false, seen_latch = false;
   foreach_list_typed(nir_cf_node, n, node, &loop->body) {
      nc++;
      if (n == &header->cf_node)
         seen_header = true;
      else if (n == &exit_if->cf_node)
         seen_if = true;
      else if (n == &latch->cf_node)
         seen_latch = true;
      else
         return false;
   }
   if (nc != 3 || !seen_header || !seen_if || !seen_latch)
      return false;

   /* 退出条件：必须是 uniform 整数比较。 */
   nir_def *cond = exit_if->condition.ssa;
   if (nir_def_instr(cond)->type != nir_instr_type_alu)
      return false;
   const nir_alu_instr *cond_alu = nir_instr_as_alu(nir_def_instr(cond));
   uint32_t scond, is_unsigned;
   if (!sopc_cond_of_nir(cond_alu->op, &scond, &is_unsigned))
      return false;
   if (nir_def_is_divergent_at_use_block(cond, header))
      return false;   /* 发散条件：MVP 拒绝（避免整波同进退的静默错） */

   /* phi 预登记：uniform 且**入边可标量化** -> SGPR，其余 -> VGPR (R1 Form 3)。 */
   std::vector<nir_phi_instr *> header_phis;
   nir_foreach_phi(phi, header) {
      if (header_phis.size() >= 4)
         return false;
      header_phis.push_back(phi);
   }
   std::vector<bool> header_scalar = phi_scalar_flags(header_phis, header);
   for (size_t i = 0; i < header_phis.size(); i++) {
      nir_phi_instr *phi = header_phis[i];
      bool scalar = header_scalar[i];
      uint32_t t;
      if (scalar) {
         if (!c.alloc_sgpr(&t))
            return false;
      } else if (!c.alloc_vgpr(&t)) {
         return false;
      }
      c.vals.push_back({ &phi->def, t,
                         scalar ? RegClass::SGPR : RegClass::VGPR });
      if (scalar)
         c.loop_uniform_defs.push_back(&phi->def);
   }

   /* latch 边喂给 uniform phi 的 ALU def（循环计数器 i++）也必须是 uniform：
    * 标记它们，emit_alu 才会发射 s_add_i32（否则回退 v_add_u32 落 VGPR，
    * 与 SGPR phi 类型冲突 → 边拷贝解析失败）。 */
   nir_foreach_phi(phi, header) {
      const ValEntry *pv = ctx_val(c, &phi->def);
      if (!pv || pv->reg_class != RegClass::SGPR)
         continue;
      nir_phi_src *ps = nir_phi_get_src_from_block(phi, latch);
      if (!ps)
         return false;
      const nir_instr *si = nir_def_instr(ps->src.ssa);
      if (si->type == nir_instr_type_alu) {
         const nir_alu_instr *sa = nir_instr_as_alu(si);
         if (sa->op == nir_op_iadd)
            c.loop_uniform_defs.push_back(&sa->def);
      }
   }

   /* preheader 尾：pre 边拷贝。 */
   nir_block *preheader = NULL;
   nir_foreach_pred(pred, header) {
      if (pred != latch) {
         if (preheader)
            return false;   /* 多于一个非 latch 前驱 */
         preheader = pred;
      }
   }
   if (!preheader)
      return false;
   nir_foreach_phi(phi, header)
      if (!emit_phi_edge_copy(c, phi, preheader))
         return false;

   /* header 块：phi 之外的指令 + s_cmp + s_cbranch_scc1 → exit。 */
   uint32_t header_id = static_cast<uint32_t>(c.prog->blocks.size());
   c.block = &c.prog->add_block();
   if (!select_block(c, header, nir_def_instr(cond)))
      return false;

   Operand cs0, cs1;
   if (!resolve_uniform_operand(c, cond_alu->src[0].src.ssa, &cs0) ||
       !resolve_uniform_operand(c, cond_alu->src[1].src.ssa, &cs1))
      return false;
   Instruction &sc = c.append(Opcode::s_cmp);
   sc.src[0] = cs0;
   sc.src[1] = cs1;
   sc.aux[0] = scond;
   sc.aux[1] = is_unsigned;

   /* 注意：不能缓存 Block*（add_block 可能重分配 blocks 向量 → 悬垂指针），
    * 一律用块下标回写。 */
   c.prog->blocks[header_id].term =
      { Block::Term::CBranch, Opcode::s_cbranch_scc1, UINT32_MAX };

   /* latch 块：指令 + latch 边拷贝 + 回跳 header。 */
   uint32_t latch_id = static_cast<uint32_t>(c.prog->blocks.size());
   c.block = &c.prog->add_block();
   if (!select_block(c, latch, NULL))
      return false;
   nir_foreach_phi(phi, header)
      if (!emit_phi_edge_copy(c, phi, latch))
         return false;
   c.prog->blocks[latch_id].term =
      { Block::Term::Branch, Opcode::s_branch, header_id };

   /* exit 块：外层继续（loop 之后的块落到这里）。回填 header 的分支目标。 */
   c.block = &c.prog->add_block();
   c.prog->blocks[header_id].term.target =
      static_cast<uint32_t>(c.prog->blocks.size() - 1);
   return true;
}

/* P4: select_if() 需要递归遍历 then/else 的 CF 节点 → 前向声明。 */
static bool select_cf_node(Isel &c, nir_cf_node *node);


/* ---------- P4: 保留 CF 的 if/else（uniform 条件 + 合流块） ----------
 *
 * NIR：if cond { then… } else { else… }，cond 真 → then。
 * 块序（RPO + fall-through 约定，块按顺序存放）：
 *
 *   cur :  [cond 已在 cur 内算完（被跳过）]  s_cmp <cond>
 *          term = CBranch(s_cbranch_scc0 -> else)      ; SCC=0 ⇔ cond 假 → else
 *   then:  …（可含嵌套 loop/if，递归 select_cf_node）
 *          末块 term = Branch(s_branch -> join)
 *   else:  …（末块不设 term → fall-through 到 join）
 *   join:  …（由外层 select_cf_node 继续发射）
 *
 * join 块头的 phi → then/else 块尾的**边拷贝**（复用同一 temp；与 select_loop
 * 的 header phi 同机制，RA 只看到普通 v_mov/s_mov，不需要并行拷贝语义）。
 *
 * 安全边界（MVP）：
 *   - 条件必须 uniform（R1：发散条件被当 uniform 会整波同进退且静默）→ 否则拒绝；
 *   - 条件必须是比较 op（sopc_cond_of_nir 可映射）；裸 bool 留给 P4.1；
 *   - 条件前驱必须是普通 block（不是 loop/if 的出口），join 后继必须是普通 block；
 *   - then/else 内部递归，故支持「if 内含 loop」「loop 内含 if」；
 *   - 分支体内含 MIMG/导数：本函数不额外限制，但 FS 的 WQM prologue 只发一次，
 *     含纹理的分支需要跨块 EXEC 处理（R6）——由调用方/后续阶段拒绝；
 *   - 空 then/else 也各建一个块（空 else 零开销，空 then 多 1 条 s_branch），
 *     保证块序恒为 [cur][then][else][join]，不引入极性特例。
 *
 * 与 select_loop 的差异：条件指令在**前驱块**里（已被 select_block 跳过），
 * 因此本函数不再发条件计算，只发 s_cmp + 终结符。 */
static bool select_if(Isel &c, nir_if *iff)
{
   nir_def *cond = iff->condition.ssa;
   if (!cond || !nir_def_instr(cond) ||
       nir_def_instr(cond)->type != nir_instr_type_alu)
      return false;
   const nir_alu_instr *cond_alu = nir_instr_as_alu(nir_def_instr(cond));
   uint32_t scond, is_unsigned;
   if (!sopc_cond_of_nir(cond_alu->op, &scond, &is_unsigned))
      return false;

   nir_cf_node *prev = nir_cf_node_prev(&iff->cf_node);
   if (!prev || prev->type != nir_cf_node_block)
      return false;
   nir_block *cur_nir = nir_cf_node_as_block(prev);
   if (nir_def_is_divergent_at_use_block(cond, cur_nir))
      return false;   /* R1 硬约束：发散条件不得走 s_cmp + s_cbranch */

   nir_cf_node *next = nir_cf_node_next(&iff->cf_node);
   if (!next || next->type != nir_cf_node_block)
      return false;
   nir_block *join_nir = nir_cf_node_as_block(next);
   nir_block *then_last = nir_if_last_then_block(iff);
   nir_block *else_last = nir_if_last_else_block(iff);
   if (!then_last || !else_last)
      return false;

   /* join 的 phi 预登记：uniform 且入边可标量化 → SGPR，其余 → VGPR (R1 Form 3)。 */
   std::vector<nir_phi_instr *> join_phis;
   nir_foreach_phi(phi, join_nir)
      join_phis.push_back(phi);
   std::vector<bool> join_scalar = phi_scalar_flags(join_phis, join_nir);
   for (size_t i = 0; i < join_phis.size(); i++) {
      bool scalar = join_scalar[i];
      uint32_t t;
      if (scalar) {
         if (!c.alloc_sgpr(&t))
            return false;
      } else if (!c.alloc_vgpr(&t)) {
         return false;
      }
      c.vals.push_back({ &join_phis[i]->def, t,
                         scalar ? RegClass::SGPR : RegClass::VGPR });
   }

   /* cur：s_cmp <cond> + CBranch(scc0 → else)。 */
   Operand cs0, cs1;
   if (!resolve_uniform_operand(c, cond_alu->src[0].src.ssa, &cs0) ||
       !resolve_uniform_operand(c, cond_alu->src[1].src.ssa, &cs1))
      return false;
   Instruction &sc = c.append(Opcode::s_cmp);
   sc.src[0] = cs0;
   sc.src[1] = cs1;
   sc.aux[0] = scond;
   sc.aux[1] = is_unsigned;
   const uint32_t cur_id = static_cast<uint32_t>(c.prog->blocks.size()) - 1;

   /* then：新块 + 递归 CF + join phi 边拷贝 + Branch → join。 */
   c.block = &c.prog->add_block();
   foreach_list_typed(nir_cf_node, n, node, &iff->then_list)
      if (!select_cf_node(c, n))
         return false;
   nir_foreach_phi(phi, join_nir)
      if (!emit_phi_edge_copy(c, phi, then_last))
         return false;
   const uint32_t then_last_id = static_cast<uint32_t>(c.prog->blocks.size()) - 1;

   /* else：新块 + 递归 CF + join phi 边拷贝（不设 term → fall-through → join）。 */
   const uint32_t else_id = static_cast<uint32_t>(c.prog->blocks.size());
   c.block = &c.prog->add_block();
   foreach_list_typed(nir_cf_node, n, node, &iff->else_list)
      if (!select_cf_node(c, n))
         return false;
   nir_foreach_phi(phi, join_nir)
      if (!emit_phi_edge_copy(c, phi, else_last))
         return false;

   /* join：新块；外层 select_cf_node 会继续把 join 块的指令发进来。 */
   const uint32_t join_id = static_cast<uint32_t>(c.prog->blocks.size());
   c.block = &c.prog->add_block();

   /* 回填（不能缓存 Block*：add_block 可能重分配 blocks 向量）。 */
   c.prog->blocks[cur_id].term =
      { Block::Term::CBranch, Opcode::s_cbranch_scc0, else_id };
   c.prog->blocks[then_last_id].term =
      { Block::Term::Branch, Opcode::s_branch, join_id };
   return true;
}

/* P4: 判断前驱块里的条件 ALU 能否被跳过（改由 select_if 发 s_cmp）。
 * 条件：① 就在该块内；② 是可映射的标量比较；③ 只被 if 用一次（否则别处要用它）。 */
static bool if_cond_skippable(nir_block *b, nir_if *iff)
{
   nir_def *cond = iff->condition.ssa;
   if (!cond)
      return false;
   const nir_instr *ci = nir_def_instr(cond);
   if (!ci || ci->block != b || ci->type != nir_instr_type_alu)
      return false;
   if (!list_is_singular(&cond->uses))
      return false;
   const nir_alu_instr *alu = nir_instr_as_alu(ci);
   uint32_t scond, is_unsigned;
   return sopc_cond_of_nir(alu->op, &scond, &is_unsigned);
}

static bool select_cf_node(Isel &c, nir_cf_node *node)
{
   switch (node->type) {
   case nir_cf_node_block: {
      /* P4：若紧随其后是一个 if，且该 if 的条件是本块内单用的可映射比较，
       * 则跳过这条比较指令 —— 由 select_if() 发 s_cmp（否则多一条死 v_cmp，
       * 还会占一个 VGPR/VCC 对）。 */
      nir_block *b = nir_cf_node_as_block(node);
      const nir_instr *skip = NULL;
      nir_cf_node *nx = nir_cf_node_next(node);
      if (nx && nx->type == nir_cf_node_if) {
         nir_if *iff = nir_cf_node_as_if(nx);
         if (if_cond_skippable(b, iff))
            skip = nir_def_instr(iff->condition.ssa);
      }
      return select_block(c, b, skip);
   }
   case nir_cf_node_loop:
      return select_loop(c, nir_cf_node_as_loop(node));
   case nir_cf_node_if:
      return select_if(c, nir_cf_node_as_if(node));
   default:
      return false;
   }
}

} /* anonymous namespace */

/* T-VS-SRD-SGPR: 顶点取指的 SRD 落点避让旋钮（默认关）。
 * T-VS-SRD-SGPR: 关（未设/0）：N==2 的 attr1 SRD → s[4:7]（2attr desktop 字节零回归）；
 * T-VS-SRD-SGPR: 开：attr1 SRD → s[12:15]（闭源口径），避免 SRD 落点写掉 s[4:5]——而 s[4:5]
 * T-VS-SRD-SGPR: 是后续 uniform `s_load_dwordx4 s[X:X+3], s[4:5], off` 的**基址**（窗口17
 * T-VS-SRD-SGPR: 真实 VS .text off 64 起 5 条），被写掉后基址变成 attr1 SRD 的 word0/word1
 * T-VS-SRD-SGPR: ⇒ 野地址取指。 */
static bool /* T-VS-SRD-SGPR */
lg1xx_vs_srd_sgpr(void) /* T-VS-SRD-SGPR */
{ /* T-VS-SRD-SGPR */
   const char *v = std::getenv("LG1XX_VS_SRD_SGPR"); /* T-VS-SRD-SGPR */
   /* RECON-SRC-DEFAULTS (frozen #27): unset/empty => ON; explicit "0" => OFF. */
   return !(v && v[0] && std::strcmp(v, "0") == 0); /* T-VS-SRD-SGPR */
} /* T-VS-SRD-SGPR */

/* T-VS-SRD-SGPR-N4: N>=4 属性时 SRD 落点旋钮（默认关）。
 * T-VS-SRD-SGPR-N4: 关：沿用 {0,12,8,8,…}——attr2/attr3 都落 s[8:11] 互相覆盖（既有缺陷）；
 * T-VS-SRD-SGPR-N4: 开：{0,12,16,20,24,…}（对齐闭源 4attr s0/s12/s16/s20），
 * T-VS-SRD-SGPR-N4: attr2.. 不再写 s[8:9]/s10 ⇒ 无需把它们的 s_load 推迟到 v_add 之后。 */
static bool /* T-VS-SRD-SGPR-N4 */
lg1xx_vs_srd_sgpr_n4(void) /* T-VS-SRD-SGPR-N4 */
{ /* T-VS-SRD-SGPR-N4 */
   const char *v = std::getenv("LG1XX_VS_SRD_SGPR_N4"); /* T-VS-SRD-SGPR-N4 */
   return v && v[0] && std::strcmp(v, "0") != 0; /* T-VS-SRD-SGPR-N4 */
} /* T-VS-SRD-SGPR-N4 */

/* T-VS-SRD-SGPR-ALLATTR（候选 #24 引入；候选 #25 起**默认开**）：4 属性档的 SGPR 落点旋钮。
 * T-VS-SRD-SGPR-ALLATTR: 与 T-VS-SRD-SGPR-N4 **同布局** {0,12,16,20,24,…}（闭源
 * T-VS-SRD-SGPR-ALLATTR: 4attr golden = s0/s12/s16/s20），但**不依赖** N4 门 —— 因为
 * T-VS-SRD-SGPR-ALLATTR: 表侧补第 4 条链槽是另一件事（lg1xx_arena.c），两侧必须一起到位。
 * T-VS-SRD-SGPR-ALLATTR: 三个 env 的语义与优先级（详见 RESULT-CAND25.md §2）：
 * T-VS-SRD-SGPR-ALLATTR:   on_a = LG1XX_VS_SRD_SGPR_ALLATTR       **默认开**；仅显式
 * T-VS-SRD-SGPR-ALLATTR:          "0" ⇒ 假（逃生阀，口径同 #21 的 lg1xx_depth_rb_32bit）
 * T-VS-SRD-SGPR-ALLATTR:   on_c = LG1XX_VS_SRD_ALLATTR_CHAIN_ONLY 只开表侧（抑制本侧）；默认关
 * T-VS-SRD-SGPR-ALLATTR:   on_g = LG1XX_VS_SRD_ALLATTR_SGPR_ONLY  只开本侧（抑制表侧）；默认关
 * T-VS-SRD-SGPR-ALLATTR:   sgpr = (on_a && !on_c) || on_g
 * T-VS-SRD-SGPR-ALLATTR: ⇒ 全未设 ⇒ 开（落地态）；ALLATTR=0 ⇒ 关（回退 #23）；
 * T-VS-SRD-SGPR-ALLATTR:   CHAIN_ONLY 与 SGPR_ONLY 同设且 ALLATTR=0 ⇒ 两侧都开，**不报错**。 */
static bool /* T-VS-SRD-SGPR-ALLATTR */
lg1xx_vs_srd_allattr_sgpr(void) /* T-VS-SRD-SGPR-ALLATTR */
{ /* T-VS-SRD-SGPR-ALLATTR */
   const char *a = std::getenv("LG1XX_VS_SRD_SGPR_ALLATTR"); /* T-VS-SRD-SGPR-ALLATTR */
   const char *c = std::getenv("LG1XX_VS_SRD_ALLATTR_CHAIN_ONLY"); /* T-VS-SRD-SGPR-ALLATTR */
   const char *g = std::getenv("LG1XX_VS_SRD_ALLATTR_SGPR_ONLY"); /* T-VS-SRD-SGPR-ALLATTR */
   /* on_a 默认开（口径同 #21 的 lg1xx_depth_rb_32bit：唯显式 "0" 关）。 */
   const bool on_a = !(a && a[0] && a[0] == '0'); /* T-VS-SRD-SGPR-ALLATTR */
   const bool on_c = c && c[0] && c[0] != '0'; /* T-VS-SRD-SGPR-ALLATTR */
   const bool on_g = g && g[0] && g[0] != '0'; /* T-VS-SRD-SGPR-ALLATTR */
   return (on_a && !on_c) || on_g; /* T-VS-SRD-SGPR-ALLATTR */
} /* T-VS-SRD-SGPR-ALLATTR */

bool select_nir(struct nir_shader *nir, Program &out,
                const uint32_t *attr_src_formats,
                uint32_t num_attr_formats)
{
   nir_function_impl *impl;
   nir_block *block;

   if (!nir)
      return false;

   impl = nir_shader_get_entrypoint(nir);
   if (!impl)
      return false;

   block = nir_start_block(impl);
   if (!block)
      return false;

   /* B2 P2: 发散分析是 uniform 判定的唯一依据（非 uniform 一律拒绝，绝不发
    * s_cmp+s_cbranch 的「整波同进退」错误分支）。只在**有控制流**时调用：
    * 单块 shader 无分支决策，跳过可保持既有行为，并避免对手写 NIR（m2b 单测，
    * 无完整 metadata/options）调用 divergence pass 造成崩溃。 */
   if (!exec_list_is_singular(&impl->body))
      nir_divergence_analysis(nir);

   Isel c;
   c.prog = &out;
   c.block = &out.add_block();
   c.is_fs = (nir->info.stage == MESA_SHADER_FRAGMENT);
   /* T-EXP-DONE-LAST-MRT: 预扫最高使能颜色输出（门关 ⇒ 保持 -1, 走旧规则）。
    * 必须在任何 emit_store_output 之前完成（镜像闭源 FUN_ram_0028a330 的
    * fls(color-output mask) @:296-302）。 */
   if (c.is_fs && lg1xx_exp_done_last_mrt_on()) /* T-EXP-DONE-LAST-MRT */
      c.fs_last_mrt = lg1xx_fs_last_color_output(impl); /* T-EXP-DONE-LAST-MRT */
   c.vs_v0_probe = !c.is_fs && lg1xx_v0_probe_on(); /* T-V0-PROBE */
   c.vs_v0_probe_mask = c.vs_v0_probe && lg1xx_v0_probe_mask(); /* T-V0-PROBE */
   c.mask_in_pair = mask_pair_policy();   /* R3-A: LG1XX_ACO_MASK=pair (A/B) */
   c.cmp0_reg = cmp0_reg_policy();        /* G9: LG1XX_ACO_CMP0=reg (A/B) */

   /* G-MultiTex: FS 纹理单元普查（全块）。必须在任何发射之前完成，因为它决定
    * SRD 装载、MIMG 的发射形态、以及结果寄存器池的预留。默认关
    * （LG1XX_MULTITEX_UNITS 未设）→ fs_multi_tex=false → 下面一切走旧路径，
    * 字节零回归。 */
   if (c.is_fs) {
      collect_fs_tex_units(c, impl);
      if (c.fs_multi_tex) {
         /* 结果寄存器池：unit 秩 k（0..N-1）的 MIMG 结果固定落
          * v[kMtexPoolBase + 4k .. +3]；池尾之上才是 interp/temp 的 bump 起点。
          * 必须在任何 emit_interp 之前抬 next_vgpr —— 大 shader
          * （sc_light-refract 的虚拟 temp 已到 192）里把「物理号」取自 bump
          * 计数器会直接越过 kMaxRegs；池化后物理号只由 N 决定（N≤8 ⇒ ≤v35）。 */
         c.next_vgpr = kMtexPoolBase + 4u * (uint32_t)c.fs_tex_units.size();
         if (c.next_vgpr & 1u)
            c.next_vgpr++;

         fprintf(stderr, "[lg1xx-aco] G-MultiTex: %zu distinct FS tex unit(s) [",
                 c.fs_tex_units.size());
         for (size_t i = 0; i < c.fs_tex_units.size(); i++)
            fprintf(stderr, "%s%u", i ? "," : "", c.fs_tex_units[i]);
         fprintf(stderr, "] -> per-unit SRD load (image +0x40u, sampler +0x40u+0x30)"
                         " + one MIMG group per nir_tex; result pool v[%u..v%u]\n",
                 kMtexPoolBase,
                 kMtexPoolBase + 4u * (uint32_t)c.fs_tex_units.size() - 1u);
      }
   }

   /* FS WQM prologue (闭源 fs_text.bin dw[0..1]): 进入 whole-quad mode, 保证 MIMG
    * 的导数/helper lane 语义正确 (AJ 定谳为「次级 codegen 差」, 实为 0 片元可能根因):
    *   s_mov_b64 s[4:5], exec    ; 保存原 exec 到 s[4:5]
    *   s_wqm_b64 exec, exec      ; exec = 全 quad (WQM)
    * s[4:5]/exec 是固定硬件寄存器, 用 Fixed/Special 直接物理编码, 不经 RA.
    * T-FS-WQM-SKIP: 该 prologue 把 s[4:5] 写成 exec，而 emit_uniform_load 恒用
    * sbase=s[4:5]（isel:1317）⇒ FS 有 uniform 时基址=EXEC ⇒ 野地址。闭源
    * conditionals FS（无 MIMG）**无 prologue**。`LG1XX_FS_WQM_PROLOGUE=0` 时
    * 仅当本 FS 有 MIMG 才发（默认未设/1 = 现行为逐字节不变）。 */
   if (c.is_fs) { /* T-FS-WQM-SKIP */
      bool fs_has_tex_pre = false; /* T-FS-WQM-SKIP */
      const char *wqm_ev = std::getenv("LG1XX_FS_WQM_PROLOGUE"); /* T-FS-WQM-SKIP */
      /* T-FS-UBO-FIX: 本门打开 = 无条件「只在本 FS 含 MIMG 时才发 prologue」，
       * 与 LG1XX_FS_WQM_PROLOGUE=0 同判据（闭源 no-MIMG conditionals FS 无
       * prologue；也因此不会让 helper lane 的 exp 写到未覆盖像素）。 */
      const bool wqm_cond = (wqm_ev && wqm_ev[0] == '0') || /* T-FS-WQM-SKIP */
                            lg1xx_fs_ubo_fix(); /* T-FS-UBO-FIX */
      if (wqm_cond) { /* T-FS-WQM-SKIP */
         nir_foreach_block(b, impl) /* T-FS-WQM-SKIP */
         nir_foreach_instr(instr, b) /* T-FS-WQM-SKIP */
            if (instr->type == nir_instr_type_tex) /* T-FS-WQM-SKIP */
               fs_has_tex_pre = true; /* T-FS-WQM-SKIP */
      } /* T-FS-WQM-SKIP */
      if (!wqm_cond || fs_has_tex_pre) { /* T-FS-WQM-SKIP */
      Instruction &sv = c.append(Opcode::s_mov_b64);
      /* T-FS-MIMG-EXEC: 与 emit_fs_mimg_group 的 epilogue 同源；旋钮开时保存位
       * 由 s[4:5] 改为 s[62:63]，s[4:5] 留给 FS uniform 基址。
       * T-FS-UBO-FIX 打开时同样走 s[62:63]。 */
      const bool mimg_hi = lg1xx_fs_mimg_exec_hi(); /* T-FS-UBO-FIX */
      sv.dst = Operand::fixed(mimg_hi ? 62 : 4, RegClass::SGPR); /* T-FS-MIMG-EXEC */
      sv.src[0] = Operand::special(SpecialReg::exec);

      Instruction &wqm = c.append(Opcode::s_wqm_b64);
      wqm.dst = Operand::special(SpecialReg::exec);
      wqm.src[0] = Operand::special(SpecialReg::exec);
      } /* T-FS-WQM-SKIP */
   } /* T-FS-WQM-SKIP */

   /* FS textured/interp prologue (闭源 fs_text.bin dw[2..6]): 在主指令遍历前发
    *   s_mov_b32 m0, s9        ; interp 参数 (有插值时)
    *   s_load_dwordx8/x4       ; image/sampler SRD 内容装载 (有纹理时)
    * 使 m0 与 SRD 落在 interp 之前 (闭源顺序: m0 dw2, SRD dw3..6, interp dw7..10),
    * 修复 36dw 报告 §4.2.2 的 SRD 装载位置调度差。两者都是 Fixed 物理寄存器、
    * 无数据依赖, 与 interp/MIMG 顺序无关 (s_waitcnt 在 MIMG 前等 SRD 落地)。 */
   if (c.is_fs) {
      bool need_m0 = false, need_srd = false;
      const bool fs_flat_interp =
         lg1xx_fs_flat_mode() == LG1XX_FS_FLAT_INTERP;
      nir_foreach_instr(instr, block) {
         if (instr->type == nir_instr_type_intrinsic) {
            nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
            if (intr->intrinsic == nir_intrinsic_load_interpolated_input)
               need_m0 = true;
            /* D1: flat load_input 在门控打开时也走 interp p1/p2 → 需要 m0
             * （emit_interp 会惰性补 m0；这里让它落在 prologue，与闭源
             * m0 先于 interp 的顺序一致）。 */
            if (fs_flat_interp && intr->intrinsic == nir_intrinsic_load_input)
               need_m0 = true;
         } else if (instr->type == nir_instr_type_tex) {
            need_srd = true;
            /* Identify the texture-coordinate interp defs (the coord vec2's
             * sources), so emit_interp can distinguish tex coords (eager p1)
             * from diffuse (deferred p1+p2 after MIMG, 病灶 B). */
            c.fs_has_tex = true;
            nir_tex_instr *tex = nir_instr_as_tex(instr);
            const nir_def *coord = tex->src[0].src.ssa;
            /* Register the load_interpolated_input def(s) that feed the 2D coord
             * (u, v).  resolve_interp_def follows the vecN/mov pack chain so both
             * forms are recognized:
             *   - m3q computed: coord = vec2(load_interp.x, load_interp.y) 直接命中;
             *   - real packed varying: coord = vec2(vec3(uv.x,uv.y,diffuse).xy) →
             *     uv.x/uv.y 两个 interp def 被登记, diffuse (vec3.z) 不登记。
             * (病灶: 旧代码只把 coord 的 vec2 直接 src 推进 tex_coord_defs, 对真实
             * packed 形态那是 vec3 pack def, 永不等于任何 interp def → uv 误判 deferred)。 */
            if (coord) {
               for (unsigned ch = 0; ch < 2 && ch < coord->num_components; ch++) {
                  const nir_def *d = resolve_interp_def(coord, ch);
                  if (d)
                     c.tex_coord_defs.push_back(d);
               }
            }
         }
      }
      if (need_m0 && !emit_m0_setup(c))
         return false;
      /* G-MultiTex: 多单元路径下 SRD 装载随每个 nir_tex 就地发射（unit 相关偏移
       * 只有到 emit_tex 才知道），prologue 不发 unit 0 的装载。 */
      if (need_srd && !c.fs_multi_tex && !emit_fs_srd(c))
         return false;
   }

   /* Pre-scan: load_vertex_id is the vertex-ID input, which the closed-source
    * ABI places in VGPR0 (see SGPR映射与DRAW语义.md §1.3 h15: "v0=顶点ID").
    * (The VS vertex-fetch path uses Operand::fixed(0, VGPR) directly instead,
    * so it needs no pre-scan reservation here.)
    *
    * R1: 必须遍历**全部块** —— 有控制流时 load_vertex_id / load_input / load_uniform
    * 可能落在循环头或退出块 (vs_for_loop.vert 的 position 在 loop header b1,
    * cf_phi_const.vert 在 exit b5)。只扫 start block 会让 vs_attr_* 为空 →
    * emit_buffer_load 越界 (std::vector<unsigned char>::operator[] 断言)。
    * bases 最终按 base 升序排序, 故对「全部 load_input 都在 start block」的既有
    * shader 顺序不变 → 字节零回归。 */
   nir_foreach_block(b, impl) {
   nir_foreach_instr(instr, b) {
      if (instr->type == nir_instr_type_intrinsic) {
         nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
         /* D1 同类 stage 混淆审查: load_vertex_id 是 VS 系统值, v0 是 VS 的顶点
          * ID ABI 槽; FS 的 v0 是重心坐标 I。FS 里若出现 load_vertex_id（非法
          * GLSL，但 nir_lower_system_values 可能产生），登记到 v0 会与重心坐标
          * 相撞 ⇒ 按 stage 守卫。既有语料无 FS load_vertex_id，字节零变化。 */
         if (!c.is_fs && intr->intrinsic == nir_intrinsic_load_vertex_id) {
            c.vals.push_back({ &intr->def, 0, RegClass::VGPR });
            c.next_vgpr = 1;   /* reserve v0 for the vertex ID */
         }
      }
   }
   }

   /* Pre-scan: detect any load_uniform so the multi-attribute SRD SGPR-pair
    * assignment below can reserve s[4:5] for the uniform table base (闭源
    * attr3_cube {0,12,8} 布局) BEFORE the per-attribute pairs are chosen. */
   nir_foreach_block(b, impl) {
   nir_foreach_instr(instr, b) {
      if (instr->type == nir_instr_type_intrinsic) {
         nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
         if (intr->intrinsic == nir_intrinsic_load_uniform)
            c.has_uniform = true;
      }
   }
   }

   /* T-VTF: VS 顶点纹理取指 —— 预扫描 nir_tex 并在**任何取指之前**发 SRD 装载
    * 序言 (仅 LG1XX_VTF=1；默认关 = 零字节变化)。
    *
    * 位置是正确性要求, 不是风格选择: 取指序言 emit_buffer_load 把 attr0 的 SRD
    * 装进 s[0:3]、attr1 的装进 s[4:7] (逐属性 s_load_dwordx4)，而 VS 的 sampler
    * SRD 也落在 s[0:3]、image SRD 落在 s[8:15] (MIMG srsrc=s8/ssamp=s0)。
    * 若 SRD 装载晚于取指序言, sampler 内容会被 attr0 的 VBO SRD 覆盖 → 采样读
    * 到错误采样器状态。预扫描覆盖**全部块** (与既有 load_input/load_uniform
    * 预扫描同口径)。 */
   if (!c.is_fs && vs_tex_fetch_policy()) {
      nir_foreach_block(b, impl) {
      nir_foreach_instr(instr, b) {
         if (instr->type == nir_instr_type_tex)
            c.vs_has_tex = true;
      }
      }
      c.vs_vtf_on = c.vs_has_tex;
      /* T-MV：**R3 mask 对池与 VTF 的区间冲突修复**。
       * VTF 的 SRD 落 s[16:19]（sampler）与 s[24:31]（image），而 R3 的固定
       * 掩码对池从 s18 起按 2 递增（s[18:19]、s[20:21]、s[24:25]…）→ 第 1 对
       * 就与 sampler SRD 重叠、第 4..7 对与 image SRD 重叠。实测（见 T-M 报告
       * §9.7）「比较先于采样」的 VS 会把 s[18:19] 写成掩码，随后 MIMG 的
       * ssamp=s16 读到被污染的采样器 SRD。故 VTF 生效时把池基址抬到 s32
       * （两者之上）；默认路径（VTF 关）**不进入本分支**，池基址仍为
       * kMaskPairPoolBase=18 → R3 golden 字节零变化。 */
      /* ⚠ 无条件（不限于 LG1XX_ACO_MASK=pair）：R3 的**多消费者比较**无论
       * 掩码形态都会从该池取一对固定偶数 SGPR（lg1xx_aco_isel.cpp 的
       * alloc_mask_pair 调用点），故默认配置下池同样是活的。 */
      if (c.vs_vtf_on)
         c.next_mask_pair = 32u;
      if (c.vs_has_tex && !emit_fs_srd(c))
         return false;
   }

   /* Pre-scan: collect the distinct load_input attribute locations (base) so the
    * multi-attribute fetch prologue can emit one buffer_load per attribute and
    * map each load_input to its own attribute result base.  base is the gallium
    * vertex-element index (pipe_vertex_element slot == nir_load_input driver
    * location); ascending base order == element order, so attr0 -> v0,
    * attr1 -> v2, ... (all via the single s[8:9] chain, 方案 C).  The fetch
    * format is R32G32_FLOAT (xy, 2 VGPRs) for every attribute in this phase
    * (all vec2); vec3/xyz arrives with the per-attribute format feed (phase 2). */
   {
      std::vector<uint32_t> bases;
      std::vector<uint32_t> maxcomp;   /* max(component)+1, 仅合成 NIR (无变量) 兜底 */
      nir_foreach_block(b, impl) {
      nir_foreach_instr(instr, b) {
         if (instr->type == nir_instr_type_intrinsic) {
            nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
            if (intr->intrinsic == nir_intrinsic_load_input) {
               uint32_t ibase = nir_intrinsic_base(intr);
               uint32_t icomp = nir_intrinsic_component(intr);
               auto it = std::find(bases.begin(), bases.end(), ibase);
               if (it == bases.end()) {
                  bases.push_back(ibase);
                  maxcomp.push_back(icomp + 1);
               } else {
                  size_t idx = (size_t)(it - bases.begin());
                  if (icomp + 1 > maxcomp[idx])
                     maxcomp[idx] = icomp + 1;
               }
            }
         }
      }
      }
      /* ascending base order == element order; keep maxcomp in lockstep. */
      for (size_t i = 0; i < bases.size(); i++) {
         for (size_t j = i + 1; j < bases.size(); j++) {
            if (bases[j] < bases[i]) {
               std::swap(bases[i], bases[j]);
               std::swap(maxcomp[i], maxcomp[j]);
            }
         }
      }
      uint32_t vbase = 0;
      for (size_t k = 0; k < bases.size(); k++) {
         /* 逻辑分量数 = draw 状态 vertex_elements 的 src_format (与 arena SRD 同源,
          * 不读 NIR 输入变量 glsl_type —— 后者被 nir_lower_io_to_scalar 打穿)。
          *
          * 无 src_format 输入 (create_vs_state 早于 bind_vertex_elements_state /
          * 合成 NIR / FS / 未知 pipe_format) 时回落 maxcomp 并把该属性标记为
          * **conservative**：取指格式/宽度改走保守映射
          * (buffer_load_format_for_comps/_width 的 conservative 分支) ——
          * 1→x / 2→xy / 3→xyzw / 4→xy（4 是歧义值：st/mesa 把 vec2/vec3 输入填充到
          * component 3，故 4 不能当作 vec4）。
          * vbase 步进/VADDR 落点因此与「vec4 支持」之前的字节逐字一致（真机基线
          * p1_dump_m3q.log create 版：dw07/dw09=f8200001、dest v0/v4、VADDR v7、
          * vgprs=9）。
          * 不能直接按 maxcomp 发 4 分量：vec2 属性的 NIR component 也被填到 3 →
          * maxcomp==4 → create 版会对 vec2 属性发 buffer_load_format_xyzw
          * （vgprs 9→12，新构建 dump_m3q.log 实测）→ 几何退化。潜伏点：
          * lg1xx_vs_ensure_format 重编译失败时保留 create 版
          * (lg1xx_context.c:4043-4048)，届时 draw 期取指格式就由这里决定。
          * 只有拿到**已知** src_format 才用 1/2/3/4 完整映射（draw 期 vec4 不变）。 */
         uint32_t ncomp = 0;
         bool conservative = true;
         if (attr_src_formats && bases[k] < num_attr_formats) {
            ncomp = src_format_comps(attr_src_formats[bases[k]]);
            if (ncomp != 0)
               conservative = false;
         }
         if (ncomp == 0)
            ncomp = maxcomp[k];
         c.vs_attr_bases.push_back(bases[k]);
         c.vs_attr_vbase.push_back(vbase);
         c.vs_attr_comps.push_back(ncomp);
         c.vs_attr_conservative.push_back(conservative ? 1u : 0u);
         /* SRD SGPR 对分配 (闭源逐字节定谳): N==2 → {0,4} (2attr desktop 零回归);
          * N==3 → 统一 {0,12,8} (attr1→s[12:15], attr2→s[8:11] 复用 sbase 链尾,
          * 与闭源 40dw VS prologue 一致)。attr2→s[8:11] 覆盖 FIXED live-in s[8:9]/
          * s10, 故 emit_buffer_load 把 v_add(读 s10) 排在其 s_load 之前, 否则 s10
          * 被 attr2 SRD 覆盖 → 顶点索引错乱 → 黑屏 (uniform 客户端致命病灶)。 */
         uint32_t pk;
         if (bases.size() == 2)
            pk = (k == 0) ? 0u : (lg1xx_vs_srd_sgpr() ? 12u : 4u); /* T-VS-SRD-SGPR */
         else if (bases.size() >= 4 &&
                  (lg1xx_vs_srd_sgpr_n4() || /* T-VS-SRD-SGPR-N4 */
                   lg1xx_vs_srd_allattr_sgpr())) /* T-VS-SRD-SGPR-ALLATTR */
            pk = (k == 0) ? 0u : (k == 1) ? 12u : 16u + 4u * (uint32_t)(k - 2); /* T-VS-SRD-SGPR-N4 */
         else
            pk = (k == 0) ? 0u : (k == 1) ? 12u : 8u;
         c.vs_attr_srd.push_back(pk);
         vbase += ncomp;   /* 属性目标按逻辑分量数步进 (vec3=3/vec2=2 → v0/v3/v6);
                            * 顶点索引不落 vbase, 由 emit_buffer_load 物化一次到
                            * 独立 VADDR 寄存器 (v7, 贴闭源 golden) */
      }

      /* VADDR 落点 (fuzz_diff L3-vaddr-clobber): 顶点索引寄存器必须避开所有
       * 「非最后一条取指」的 dest 区间, 否则后续取指读到被写坏的索引 → 静默错
       * 顶点。默认 v7 (闭源 3attr golden) / 2attr-vec2 复用 vbase[1] (m3q 字节
       * 零回归); 仅当它落在非末条 dest 内 (如 4 属性 v0/v3/v6/v9 且 attr2 为
       * xyzw) 才移到所有 dest 区间之后 —— 2/3 属性路径不触发, 产物逐字节不变。 */
      {
         uint32_t dest_end = 0;
         for (size_t k = 0; k < c.vs_attr_vbase.size(); k++) {
            uint32_t e = c.vs_attr_vbase[k] +
                         buffer_load_format_width(c.vs_attr_comps[k],
                                                  c.vs_attr_conservative[k] != 0);
            if (e > dest_end)
               dest_end = e;
         }
         uint32_t vaddr = (c.vs_attr_bases.size() == 2 && c.vs_attr_comps[0] == 2)
                             ? c.vs_attr_vbase[1] : 7u;
         for (size_t k = 0; k + 1 < c.vs_attr_vbase.size(); k++) {
            uint32_t w = buffer_load_format_width(c.vs_attr_comps[k],
                                                 c.vs_attr_conservative[k] != 0);
            if (vaddr >= c.vs_attr_vbase[k] && vaddr < c.vs_attr_vbase[k] + w) {
               vaddr = dest_end;   /* 独立非重叠 VGPR (dest 之后) */
               break;
            }
         }
         c.vs_attr_vaddr = vaddr;
      }
   }

   /* Pass 1: collect + materialize constants. */
   count_constants(c, impl);
   if (!materialize_constants(c))
      return false;
   /* R1 Form 1: 追加 phi 常量入边 (在既有池编号之后, 不改排序)。 */
   if (!materialize_phi_edge_constants(c, impl))
      return false;

   /* Pass 2: 递归遍历 CF 树（B2 P2）。单块 impl->body 退化为「遍历一个 block」，
    * 指令序 / s_endpgm 与改动前逐字节一致。 */
   foreach_list_typed(nir_cf_node, n, node, &impl->body)
      if (!select_cf_node(c, n))
         return false;

   /* 收尾：最后一块若无终结符，补 s_endpgm（单块路径与今天一致）。 */
   if (out.blocks.back().term.kind == Block::Term::Fallthrough)
      c.append(Opcode::s_endpgm);
   return true;
}

#endif /* LG1XX_HAVE_NIR */

} /* namespace lg1xx_aco */
