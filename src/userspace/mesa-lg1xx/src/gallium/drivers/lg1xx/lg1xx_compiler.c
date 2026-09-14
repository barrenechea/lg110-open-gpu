/*
 * Copyright 2026 Loongson LG110 (7A2000) open-source driver project
 *
 * SPDX-License-Identifier: MIT
 *
 * LG1xx shader compiler skeleton (M1 Track B, task B2).
 *
 * B2 scope: the compiler module interface + a stub backend that emits the two
 * canonical minimal shaders byte-for-byte through lg1xx_encoder.  This proves
 * the create/destroy/compile skeleton compiles and links standalone and that
 * the encoder produces the same bytes as the reference binaries in
 * tools/isa/shaders/ (== lg1xx_shader.h's static arrays).  B3 will replace
 * lg1xx_compile()'s body with a real NIR walker; B4 will fill SGPR/VGPR/scratch
 * into config[10].
 */

#include "lg1xx_compiler.h"
#include "lg1xx_encoder.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef LG1XX_HAVE_NIR
#include "compiler/nir/nir.h"
#include "compiler/nir/nir_serialize.h"
#include "compiler/shader_enums.h"
#include "util/blob.h"

/* M2b: ACO pipeline bridge (defined in lg1xx_aco_pipeline.cpp).
 *
 * In the meson build the ACO sources are always compiled into liblg1xx.a, so
 * the reference must be STRONG: a weak undefined reference does not pull the
 * archive member that defines it (and with -Wl,--gc-sections the hidden
 * definition is dropped anyway), which left the bridge NULL at runtime and
 * silently fell back to the B3 walker + M0b hardcoded shader (zero fragments).
 * `-DLG1XX_ACO_LINKED` is set only by the meson build (see lg1xx/meson.build).
 *
 * The B3 standalone self-test (tools/isa/b3) links lg1xx_compiler.c WITHOUT the
 * ACO sources, so there it stays weak (NULL) and the switch falls back to the
 * B3 walker. */
#ifdef LG1XX_ACO_LINKED
extern bool lg1xx_aco_compile_nir(struct nir_shader *, uint32_t **,
                                  unsigned *, unsigned *, unsigned *,
                                  unsigned *,
                                  const uint32_t *, uint32_t);
#else
extern bool lg1xx_aco_compile_nir(struct nir_shader *, uint32_t **,
                                  unsigned *, unsigned *, unsigned *,
                                  unsigned *,
                                  const uint32_t *, uint32_t)
                                  __attribute__((weak));
#endif
#endif

/* .LoongGPU.config — M0b fallback, identical to lg1xx_shader.h's
 * lg1xx_shader_config (no kernel args, no scratch).  Kept as the placeholder
 * until B4 derives real SGPR/VGPR counts.  The value is duplicated here (not
 * #included) because this module must stay standalone and lg1xx_shader.h will
 * eventually drop its static byte arrays (architecture convention §1.1). */
static const uint32_t lg1xx_default_config[10] = {
   0x0000b848, 0x00ac0000, 0x0000b84c, 0x00000080, 0x0000b860,
   0x00000000, 0x00000004, 0x00000000, 0x00000008, 0x00000000,
};

static void
lg1xx_nir_options_init_default(struct lg1xx_nir_options *o)
{
   /* Mirrors etnaviv_compiler.c:40-86's default lower_* set.  These knobs are
    * unused by the B2 stub and only matter once B3 lowers NIR; the concrete
    * LG1xx defaults are re-derived in B3. */
   memset(o, 0, sizeof(*o));
   o->has_texture_scaling = 1;
   o->lower_fpow = 1;
   o->lower_fround_even = 1;
   o->lower_ftrunc = 1;
   o->lower_uadd_carry = 1;
   o->lower_usub_borrow = 1;
   o->lower_mul_high = 1;
   o->lower_bitops = 1;
   o->lower_bitfield_insert = 1;
   o->lower_flrp32 = 1;
   o->lower_fmod = 1;
   o->lower_fdph = 1;
   o->lower_insert_byte = 1;
   o->lower_insert_word = 1;
   o->lower_fdiv = 1;
   o->lower_extract_byte = 1;
   o->lower_extract_word = 1;
   o->lower_fsqrt = 1;
   o->lower_sincos = 1;
   o->lower_uniforms_to_ubo = 1;
   o->max_unroll_iterations = 32;
   o->max_samples = 4;
   o->lower_pack_32_2x16_split = 1;
   o->lower_pack_64_2x32_split = 1;
   o->lower_pack_half_2x16 = 1;
   o->lower_pack_snorm_2x16 = 1;
   o->lower_pack_split = 1;
   o->lower_pack_unorm_2x16 = 1;
   o->lower_unpack_32_2x16_split = 1;
   o->lower_unpack_64_2x32_split = 1;
   o->lower_unpack_half_2x16 = 1;
   o->lower_unpack_snorm_2x16 = 1;
   o->lower_unpack_unorm_2x16 = 1;
   o->lower_find_lsb = 1;
   o->lower_ifind_msb = 1;
   o->lower_ufind_msb = 1;
   o->has_uclz = 1;
}

struct lg1xx_compiler *
lg1xx_compiler_create(void)
{
   struct lg1xx_compiler *c = calloc(1, sizeof(*c));
   if (!c)
      return NULL;
   lg1xx_nir_options_init_default(&c->options);
   return c;
}

void
lg1xx_compiler_destroy(struct lg1xx_compiler *compiler)
{
   free((void *)compiler);
}

void
lg1xx_program_destroy(struct lg1xx_program *prog)
{
   if (!prog)
      return;
   free(prog->code);
   prog->code = NULL;
   prog->num_dwords = 0;
   prog->code_size = 0;
}

int
lg1xx_compile(const struct lg1xx_compiler *compiler,
              const struct lg1xx_compile_input *input,
              struct lg1xx_program *out)
{
   uint32_t buf[16];
   int n = 0;

   (void)compiler;   /* options reserved for B3/B4 */
   (void)input;      /* const_color reserved for A5; stage drives the stub */

   switch (input->stage) {
   case LG1XX_STAGE_VS:
      /* vs_passthrough (tools/isa/shaders/vs_passthrough.txt):
       *   v_mov_b32 v0, 1.0
       *   v_mov_b32 v1, 0
       *   exp pos0 v1, v1, v1, v0
       *   s_endpgm
       * == { d801f200, d8018001, f00000cf, 00010101, e0000001 } */
      n += lg1xx_enc_vop1(&buf[n], LG1XX_VOP1_MOV_B32, lg1xx_fimm(1.0f), "v0");
      n += lg1xx_enc_vop1(&buf[n], LG1XX_VOP1_MOV_B32, lg1xx_imm(0), "v1");
      n += lg1xx_enc_exp(&buf[n], LG1XX_EXP_TGT_POS0, LG1XX_EXP_EN_ALL,
                         1, 0, "v1", "v1", "v1", "v0");
      n += lg1xx_enc_sopp(&buf[n], LG1XX_SOPP_ENDPGM, 0);
      break;

   case LG1XX_STAGE_FS:
      /* fs_constcolor (tools/isa/shaders/fs_constcolor.txt):
       *   v_mov_b32 v0, 0
       *   v_mov_b32 v1, 1.0
       *   exp mrt0 v1, v0, v0, v1
       *   s_endpgm
       * == { d8018000, d801f201, f000000f, 01000001, e0000001 } */
      n += lg1xx_enc_vop1(&buf[n], LG1XX_VOP1_MOV_B32, lg1xx_imm(0), "v0");
      n += lg1xx_enc_vop1(&buf[n], LG1XX_VOP1_MOV_B32, lg1xx_fimm(1.0f), "v1");
      n += lg1xx_enc_exp(&buf[n], LG1XX_EXP_TGT_MRT0, LG1XX_EXP_EN_ALL,
                         1, 1, "v1", "v0", "v0", "v1");
      n += lg1xx_enc_sopp(&buf[n], LG1XX_SOPP_ENDPGM, 0);
      break;

   default:
      return -1;
   }

   out->code = malloc((size_t)n * sizeof(uint32_t));
   if (!out->code)
      return -1;
   memcpy(out->code, buf, (size_t)n * sizeof(uint32_t));
   out->num_dwords = (unsigned)n;
   out->code_size = (unsigned)n * 4;
   memcpy(out->config, lg1xx_default_config, sizeof(out->config));
   out->num_sgprs = 0;   /* B4 fills real counts into config[10] */
   out->num_vgprs = 0;
   out->scratch_size = 0;
   return 0;
}

#ifdef LG1XX_HAVE_NIR
/* ================================================================== */
/* B3: minimal NIR -> LG1xx instruction selection (linear, no SSA)    */
/* ================================================================== */
/*
 * Scope: cover fs_constcolor / vs_passthrough / fs_interp byte-for-byte
 * against the reference binaries under tools/isa/shaders/ .  The walker is a
 * genuine NIR traversal
 * (shader -> entrypoint impl -> blocks -> instructions) with a per-component
 * operand resolver; register allocation is a deterministic linear scheme that
 * is hand-matched to the closed-source oracle for these three shaders and is
 * replaced by B4's real RA.  No scheduling, no SSA reconstruction, no control
 * flow beyond a single block.
 *
 * Constant -> VGPR assignment: distinct constants are sorted by
 * (use-count ascending, raw-bits ascending) and materialized into v0, v1, ...
 * This reproduces the oracle's numbering for the three minimal shaders; it is
 * documented, not derived from hardware constraints.  Interpolated inputs and
 * ALU results take the next free VGPRs after the constants.
 */

/* B4: register-file bounds.  They are pinned to the encoder's operand-field
 * model, NOT to a full GCN-style 256-VGPR file: lg1xx_encoder.c:parse_reg
 * (== lg1xx_asm.py:75) rejects register numbers >= 0x67, i.e. it can encode
 * v0..v102 / s0..s102 (103 per class) before the field collides with the
 * inline-constant / special-register space (m0=0x7C).  The RA must therefore
 * report "spill unsupported" at v103/s103 rather than hand the encoder a
 * register it silently cannot encode.  M2 can widen this if the real hardware
 * exposes more and the encoder is extended. */
#define LG1XX_MAX_VGPRS 103
#define LG1XX_MAX_SGPRS 103
/* Emission buffer.  Raised from B3's 256 dwords so that VGPR exhaustion — not
 * the fixed output buffer — is what trips first in the spill self-test. */
#define LG1XX_MAX_EMIT  4096

struct lg1xx_const_entry {
   uint32_t bits;
   int vgpr;
   unsigned uses;
};

struct lg1xx_emit_ctx {
   uint32_t buf[LG1XX_MAX_EMIT];
   unsigned n;             /* dwords emitted so far */
   unsigned next_vgpr;     /* next free VGPR index (= peak VGPRs allocated) */
   unsigned next_sgpr;     /* next free general SGPR index (0 for minimal shaders) */
   bool m0_ready;          /* s_mov_b32 m0,0 already emitted */

   /* distinct constants: raw 32-bit value -> VGPR (materialized in pass 1) */
   struct lg1xx_const_entry consts[LG1XX_MAX_VGPRS];
   unsigned num_consts;

   /* non-constant values (interp / ALU results): nir_def* -> VGPR */
   struct { const nir_def *def; int vgpr; } vals[LG1XX_MAX_VGPRS];
   unsigned num_vals;

   /* 非内联常量的 SGPR 物化缓存 (s_mov_b32 s?,<lit>; bits -> SGPR 号)。
    * VOP1/VOP2/VOP3/VOPC 无 32 位字面量槽 (仅 SOP1/SOP2 合法), 故非内联常量
    * 必须先经 s_mov_b32 落到 SGPR 再引用 (与 ACO isel 的 materialize_const_sgpr
    * 同源, 见 lg1xx_aco_isel.cpp)。 */
   struct { uint32_t bits; unsigned sgpr; } sgpr_consts[LG1XX_MAX_SGPRS];
   unsigned num_sgpr_consts;

   bool is_fs;             /* nir->info.stage == MESA_SHADER_FRAGMENT */
   int fs_last_mrt;        /* T-EXP-DONE-LAST-MRT: -1 = 门关 / 非 FS */
};

static int
ctx_append(struct lg1xx_emit_ctx *c, int nwords)
{
   if (nwords <= 0 || c->n + (unsigned)nwords > LG1XX_MAX_EMIT)
      return -1;
   c->n += (unsigned)nwords;
   return 0;
}

/* ------------------------------------------------------------------ */
/* B4: minimal linear register allocation                             */
/* ------------------------------------------------------------------ */
/*
 * Two register classes, allocated linearly with NO liveness reuse (each SSA
 * value/materialised constant keeps its register for the whole shader, like
 * the B3 walker it replaces):
 *   - VGPR: temporaries (interp / ALU results) and materialised constants.
 *     The closed-source oracle materialises constants into VGPRs
 *     (v_mov_b32 vN, imm) because they feed VEXP/VALU, so constants stay in the
 *     VGPR class here too.
 *   - SGPR: scalar addresses / uniform base pointers (the future M2 SMEM
 *     s_load / MUBUF srsrc path).  The minimal shaders touch only the special
 *     m0 (0x7C), which is NOT a general SGPR and is not counted.
 *
 * Exhausting either class means the shader needs a spill, which this
 * conservative RA does not support: print a stable, greppable message and fail
 * (no error code — callers key off the string).
 */

static int
lg1xx_alloc_vgpr(struct lg1xx_emit_ctx *c, unsigned *idx)
{
   if (c->next_vgpr >= LG1XX_MAX_VGPRS) {
      fprintf(stderr, "lg1xx compiler: spill unsupported\n");
      return -1;
   }
   *idx = c->next_vgpr++;
   return 0;
}

/* Reserved for the M2 SMEM/MUBUF address path (s_load srsrc / base pointers).
 * The minimal shaders allocate no general SGPR, so this is currently unused;
 * mark it as such to keep -Wall clean. */
static int __attribute__((unused))
lg1xx_alloc_sgpr(struct lg1xx_emit_ctx *c, unsigned *idx)
{
   if (c->next_sgpr >= LG1XX_MAX_SGPRS) {
      fprintf(stderr, "lg1xx compiler: spill unsupported\n");
      return -1;
   }
   *idx = c->next_sgpr++;
   return 0;
}

/* Materialize a raw 32-bit constant as a vop1 source operand, choosing the
 * inline integer / inline float / 32-bit-literal encoding the encoder wants:
 *   0x00000000 (0.0f)  -> inline imm 0  (field 0x80, NOT a 0.0f literal)
 *   0x3F800000 (1.0f)  -> inline fimm 1.0 (field 0xF2)
 *   other small ints   -> inline imm
 *   other inline float -> inline fimm
 *   anything else      -> 32-bit literal
 */
static lg1xx_operand
lg1xx_const_operand(uint32_t bits)
{
   int32_t s = (int32_t)bits;

   if (s >= -16 && s <= 64)
      return lg1xx_imm(s);

   float f;
   memcpy(&f, &bits, sizeof(f));
   if (f == 0.5f || f == -0.5f || f == 1.0f || f == -1.0f ||
       f == 2.0f || f == -2.0f || f == 4.0f || f == -4.0f)
      return lg1xx_fimm(f);

   return lg1xx_imm(s);   /* 非内联: 只能作 SOP1/SOP2 的 32 位字面量宿主 */
}

/* 常量是否可内联编码 (整数 [-16,64] 或 8 个内联浮点)。非内联常量在 VOP 族
 * (VOP1/VOP2/VOP3/VOPC) 一律非法: 这些族没有 32 位字面量槽, 编码器
 * lg1xx_enc_vop* 已在 resolve 后 return -1 (VOP字面量根因-编码器防御)。 */
static bool
lg1xx_is_inline_const(uint32_t bits)
{
   int32_t s = (int32_t)bits;

   if (s >= -16 && s <= 64)
      return true;

   float f;
   memcpy(&f, &bits, sizeof(f));
   return (f == 0.5f || f == -0.5f || f == 1.0f || f == -1.0f ||
           f == 2.0f || f == -2.0f || f == 4.0f || f == -4.0f);
}

/* 非内联常量物化到 SGPR: s_mov_b32 s?,<lit> (SOP1 是 32 位字面量的合法宿主,
 * d400ff03 + dword)。去重缓存; 返回 SGPR 号, 失败 -1。镜像 ACO isel 的
 * materialize_const_sgpr (lg1xx_aco_isel.cpp:222)。 */
static int
lg1xx_materialize_const_sgpr(struct lg1xx_emit_ctx *c, uint32_t bits)
{
   char sdst[8];
   unsigned sidx;
   int k;

   for (unsigned i = 0; i < c->num_sgpr_consts; i++)
      if (c->sgpr_consts[i].bits == bits)
         return (int)c->sgpr_consts[i].sgpr;

   if (c->num_sgpr_consts >= LG1XX_MAX_SGPRS)
      return -1;
   if (lg1xx_alloc_sgpr(c, &sidx))
      return -1;

   snprintf(sdst, sizeof(sdst), "s%u", sidx);
   k = lg1xx_enc_sop1(&c->buf[c->n], LG1XX_SOP1_MOV_B32,
                      lg1xx_const_operand(bits), sdst);
   if (ctx_append(c, k))
      return -1;

   c->sgpr_consts[c->num_sgpr_consts].bits = bits;
   c->sgpr_consts[c->num_sgpr_consts].sgpr = sidx;
   c->num_sgpr_consts++;
   return (int)sidx;
}

/* 把常量解析为 *VOP 族可用的* 源操作数:
 *   - 内联常量: 直接 inline (src0 位置上的 0x80 例外, 见下)
 *   - 非内联常量: s_mov_b32 s?,<lit> 后以 SGPR 引用
 * `is_src0` 为真且常量是 inline 0 时, 改走 SGPR 路径 —— 0x80 落 VOP3 src0 被
 * 硬件跳过/挂起 (phaseR 真机定谳: v_sub src0=0x80 ×23 全跳过), 而 SGPR 落
 * src0 合法 (phaseW med3 的 v_mov vTmp,sTmp 已真机验证)。返回 false = 失败。 */
static bool
lg1xx_resolve_const_operand(struct lg1xx_emit_ctx *c, uint32_t bits, bool is_src0,
                            lg1xx_operand *out)
{
   if (lg1xx_is_inline_const(bits) && !(is_src0 && bits == 0u)) {
      *out = lg1xx_const_operand(bits);
      return true;
   }

   int sidx = lg1xx_materialize_const_sgpr(c, bits);
   if (sidx < 0)
      return false;
   char r[16];
   snprintf(r, sizeof(r), "s%d", sidx);
   *out = lg1xx_reg(r);
   return true;
}

/* Does component `c` of `def` fold to a constant?  If so, out its raw bits. */
static bool
def_const_bits(const nir_def *def, unsigned c, uint32_t *bits)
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

static int
ctx_const_vgpr(struct lg1xx_emit_ctx *c, uint32_t bits)
{
   for (unsigned i = 0; i < c->num_consts; i++)
      if (c->consts[i].bits == bits)
         return c->consts[i].vgpr;
   return -1;
}

static int
ctx_val_vgpr(struct lg1xx_emit_ctx *c, const nir_def *def)
{
   for (unsigned i = 0; i < c->num_vals; i++)
      if (c->vals[i].def == def)
         return c->vals[i].vgpr;
   return -1;
}

/* Emit s_mov_b32 m0,0 (once) — the interpolation parameter register. */
static int
emit_m0_setup(struct lg1xx_emit_ctx *c)
{
   int k;

   if (c->m0_ready)
      return 0;
   k = lg1xx_enc_sop1(&c->buf[c->n], LG1XX_SOP1_MOV_B32, lg1xx_imm(0), "m0");
   if (ctx_append(c, k))
      return -1;
   c->m0_ready = true;
   return 0;
}

/* Emit v_interp_mov_f32 vD, p10, attrN.chan for a load_interpolated_input. */
static int
emit_interp(struct lg1xx_emit_ctx *c, const nir_intrinsic_instr *intr)
{
   uint8_t attr = (uint8_t)nir_intrinsic_base(intr);
   uint8_t chan = (uint8_t)nir_intrinsic_component(intr);
   char dst[8];
   unsigned vidx;
   int k;

   if (emit_m0_setup(c))
      return -1;

   /* keep attr/chan within the 8-bit (attr<<2|chan) field */
   if (attr > 63 || chan > 3)
      return -1;

   if (lg1xx_alloc_vgpr(c, &vidx))
      return -1;
   snprintf(dst, sizeof(dst), "v%u", vidx);
   k = lg1xx_enc_interp_mov(&c->buf[c->n], attr, chan, dst, 0 /* param */);
   if (ctx_append(c, k))
      return -1;

   if (c->num_vals >= LG1XX_MAX_VGPRS)
      return -1;
   c->vals[c->num_vals].def = &intr->def;
   c->vals[c->num_vals].vgpr = (int)vidx;
   c->num_vals++;
   return 0;
}

/* Resolve component `c` of `def` to a VGPR index, materializing as needed.
 * Constants must already be materialized by pass 1 (lookup only). */
static int
resolve_vgpr(struct lg1xx_emit_ctx *c, const nir_def *def, unsigned comp)
{
   const nir_instr *instr = nir_def_instr(def);
   uint32_t bits;

   if (def_const_bits(def, comp, &bits)) {
      int v = ctx_const_vgpr(c, bits);
      return v;   /* -1 on lookup miss (shouldn't happen) */
   }

   switch (instr->type) {
   case nir_instr_type_intrinsic: {
      const nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
      if (intr->intrinsic == nir_intrinsic_load_interpolated_input ||
          intr->intrinsic == nir_intrinsic_load_input) {
         int v = ctx_val_vgpr(c, def);
         if (v < 0) {
            if (emit_interp(c, intr))
               return -1;
            v = ctx_val_vgpr(c, def);
         }
         return v;
      }
      return -1;
   }
   case nir_instr_type_alu: {
      const nir_alu_instr *alu = nir_instr_as_alu(instr);
      if (alu->op >= nir_op_vec2 && alu->op <= nir_op_vec4)
         return resolve_vgpr(c, alu->src[comp].src.ssa, alu->src[comp].swizzle[0]);
      /* non-vec ALU results should have been materialized in pass 2 */
      return ctx_val_vgpr(c, def);
   }
   default:
      return -1;
   }
}

/* ================================================================== */
/* T-EXP-DONE-LAST-MRT (LG1XX_EXP_DONE_LAST_MRT, 默认关 = 逐字节不变).  */
/* B3(非 ACO) 后端的同一改动；闭源地面真值与 ACO isel 同名块逐字相同：  */
/*   runs/scratch/closed-decomp/dri/FUN_ram_0028a330@ram_0028a330.c    */
/*     :243/:247/:248 其余导出 en=0xf / vm=0 / done=0；                 */
/*     :255-257 if (target_index == local_aa0[0]) { vm=1; done=1; }     */
/*     :296-302 local_aa0[0] = fls(color-output mask)；:306 = -1。       */
/*   本文件的 tgt 口径 = nir_intrinsic_base - FRAG_RESULT_DATA0          */
/*   （与 emit_store_output :551-554 一致；FRAG_RESULT_COLOR 在本后端本来 */
/*   就映射不到 MRT0，故此处按 base 口径过滤, 不改既有语义）。          */
/* ================================================================== */
static bool
lg1xx_exp_done_last_mrt_on(void)
{
   const char *v = getenv("LG1XX_EXP_DONE_LAST_MRT");
   return v && v[0] && strcmp(v, "0") != 0;
}

static int
lg1xx_fs_last_color_output(nir_function_impl *impl)
{
   int last = -1;
   nir_foreach_block(blk, impl) {
      nir_foreach_instr(instr, blk) {
         const nir_intrinsic_instr *intr;
         int tgt;
         if (instr->type != nir_instr_type_intrinsic)
            continue;
         intr = nir_instr_as_intrinsic(instr);
         if (intr->intrinsic != nir_intrinsic_store_output)
            continue;
         if (!nir_intrinsic_write_mask(intr))
            continue;
         tgt = (int)nir_intrinsic_base(intr) - (int)FRAG_RESULT_DATA0;
         if (tgt < 0 || tgt > 7)
            continue;
         if (tgt > last)
            last = tgt;
      }
   }
   return last;
}

/* Emit the EXP for a store_output intrinsic. */
static int
emit_store_output(struct lg1xx_emit_ctx *c, const nir_intrinsic_instr *intr)
{
   const nir_src *val = &intr->src[0];
   unsigned wrmask = nir_intrinsic_write_mask(intr);
   unsigned comp = nir_intrinsic_component(intr);
   int loc = nir_intrinsic_base(intr);
   uint8_t tgt;
   char s[4][8];

   if (c->is_fs)
      tgt = (uint8_t)(loc - FRAG_RESULT_DATA0);   /* DATA0(4) -> MRT0(0) */
   else
      tgt = LG1XX_EXP_TGT_POS0;                   /* VARYING_SLOT_POS -> 12 */

   for (unsigned ch = 0; ch < 4; ch++) {
      int v;

      if (!(wrmask & (1u << ch))) {
         snprintf(s[ch], sizeof(s[ch]), "v0");    /* masked channel: unused */
         continue;
      }
      v = resolve_vgpr(c, val->ssa, ch - comp);
      if (v < 0)
         return -1;
      snprintf(s[ch], sizeof(s[ch]), "v%d", v);
   }

   /* EXP EOP done/vm by target (closed-source h13/h14): MRT0 done+vm, POS0
    * done, PARAM0/other none. */
   uint8_t done, vm; /* T-EXP-DONE-LAST-MRT */
   if (c->is_fs && c->fs_last_mrt >= 0) { /* T-EXP-DONE-LAST-MRT */
      /* 闭源 FUN_ram_0028a330:255-257: done/vm 同置, 只挂最高使能颜色输出。 */
      const bool is_last = ((int)tgt == c->fs_last_mrt); /* T-EXP-DONE-LAST-MRT */
      done = is_last ? 1 : 0; /* T-EXP-DONE-LAST-MRT */
      vm   = is_last ? 1 : 0; /* T-EXP-DONE-LAST-MRT */
   } else { /* T-EXP-DONE-LAST-MRT */
   done = (tgt == LG1XX_EXP_TGT_MRT0) || (tgt == LG1XX_EXP_TGT_POS0);
   vm   = (tgt == LG1XX_EXP_TGT_MRT0);
   } /* T-EXP-DONE-LAST-MRT */
   int k = lg1xx_enc_exp(&c->buf[c->n], tgt, (uint8_t)(wrmask & 0xFu), done, vm,
                         s[0], s[1], s[2], s[3]);
   return ctx_append(c, k);
}

/* Emit a non-vec ALU (mov/fadd/fmul) and cache its def -> VGPR. */
static int
emit_alu(struct lg1xx_emit_ctx *c, const nir_alu_instr *alu)
{
   char dst[8];
   lg1xx_operand s0, s1, s2;
   unsigned vidx;
   int k;

   /* resolve source operands: 内联常量 inline 编码; 非内联常量先 s_mov_b32 物化
    * 到 SGPR (VOP1/VOP3 无 32 位字面量槽, 直发会被编码器防御拦成 -1); src0 的
    * inline 0 (0x80) 同样改走 SGPR (phaseR 定谳: 0x80 落 VOP3 src0 被跳过)。 */
   s0 = lg1xx_none(); s1 = lg1xx_none(); s2 = lg1xx_none();

   const nir_op_info *info = &nir_op_infos[alu->op];
   for (unsigned i = 0; i < info->num_inputs; i++) {
      const nir_src *src = &alu->src[i].src;
      uint32_t bits;
      lg1xx_operand op;

      if (def_const_bits(src->ssa, alu->src[i].swizzle[0], &bits)) {
         if (!lg1xx_resolve_const_operand(c, bits, i == 0, &op))
            return -1;
      } else {
         int v = resolve_vgpr(c, src->ssa, alu->src[i].swizzle[0]);
         if (v < 0)
            return -1;
         char r[8];
         snprintf(r, sizeof(r), "v%d", v);
         op = lg1xx_reg(r);
      }
      if (i == 0) s0 = op;
      else if (i == 1) s1 = op;
      else s2 = op;
   }

   if (lg1xx_alloc_vgpr(c, &vidx))
      return -1;
   snprintf(dst, sizeof(dst), "v%u", vidx);

   switch (alu->op) {
   case nir_op_mov:
      k = lg1xx_enc_vop1(&c->buf[c->n], LG1XX_VOP1_MOV_B32, s0, dst);
      break;
   case nir_op_fadd:
      k = lg1xx_enc_vop3(&c->buf[c->n], LG1XX_VOP3_ADD_F32, s0, s1, s2, dst);
      break;
   case nir_op_fmul:
      k = lg1xx_enc_vop3(&c->buf[c->n], LG1XX_VOP3_MUL_F32, s0, s1, s2, dst);
      break;
   default:
      return -1;
   }

   if (ctx_append(c, k))
      return -1;

   if (c->num_vals >= LG1XX_MAX_VGPRS)
      return -1;
   c->vals[c->num_vals].def = &alu->def;
   c->vals[c->num_vals].vgpr = (int)vidx;
   c->num_vals++;
   return 0;
}

/* Pass 1: count distinct-constant usage across store_output channels. */
static void
count_constants(struct lg1xx_emit_ctx *c, nir_block *block)
{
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

         unsigned i;
         for (i = 0; i < c->num_consts; i++)
            if (c->consts[i].bits == bits)
               break;
         if (i == c->num_consts && c->num_consts < LG1XX_MAX_VGPRS) {
            c->consts[c->num_consts].bits = bits;
            c->consts[c->num_consts].uses = 0;
            c->consts[c->num_consts].vgpr = -1;
            c->num_consts++;
         }
         if (i < c->num_consts)
            c->consts[i].uses++;
      }
   }
}

/* Sort distinct constants by (uses asc, bits asc) and materialize v_movs. */
static int
materialize_constants(struct lg1xx_emit_ctx *c)
{
   /* tiny insertion sort (n <= LG1XX_MAX_VGPRS) */
   for (unsigned i = 1; i < c->num_consts; i++) {
      struct lg1xx_const_entry tmp = c->consts[i];
      unsigned j = i;
      while (j > 0 &&
             (c->consts[j - 1].uses > tmp.uses ||
              (c->consts[j - 1].uses == tmp.uses && c->consts[j - 1].bits > tmp.bits))) {
         c->consts[j] = c->consts[j - 1];
         j--;
      }
      c->consts[j] = tmp;
   }

   for (unsigned i = 0; i < c->num_consts; i++) {
      char dst[8];
      lg1xx_operand op;
      unsigned vidx;
      int k;

      /* 内联常量: v_mov_b32 vN,<inline> (与闭源 golden fs_constcolor 的
       * `v_mov_b32_e32 v0,0` 逐字一致, 0x80 落 VOP1 src0 合法)。
       * 非内联常量: VOP1 无 32 位字面量槽 → 先 s_mov_b32 s?,<lit> 再 v_mov
       * 从 SGPR 取值 (镜像 ACO isel 的 materialize_constants)。 */
      if (lg1xx_is_inline_const(c->consts[i].bits)) {
         op = lg1xx_const_operand(c->consts[i].bits);
      } else {
         int sidx = lg1xx_materialize_const_sgpr(c, c->consts[i].bits);
         if (sidx < 0)
            return -1;
         char r[16];
         snprintf(r, sizeof(r), "s%d", sidx);
         op = lg1xx_reg(r);
      }

      if (lg1xx_alloc_vgpr(c, &vidx))
         return -1;
      c->consts[i].vgpr = (int)vidx;
      snprintf(dst, sizeof(dst), "v%u", vidx);
      k = lg1xx_enc_vop1(&c->buf[c->n], LG1XX_VOP1_MOV_B32, op, dst);
      if (ctx_append(c, k))
         return -1;
   }
   return 0;
}

/* ------------------------------------------------------------------ */
/* B4: .LoongGPU.config (40 B = 5 little-endian (reg,value) pairs)    */
/* ------------------------------------------------------------------ */
/*
 * Byte-identical to the closed-source .txt samples and parsed by
 * ac_parse_llvm_binary_config (src/amd/common/ac_binary.c):
 *   [0,1] (0xB848 COMPUTE_PGM_RSRC1, rsrc1)
 *   [2,3] (0xB84C COMPUTE_PGM_RSRC2, rsrc2)
 *   [4,5] (0xB860 COMPUTE_TMPRING_SIZE, tmpring)
 *   [6,7] (0x4    SPILLED_SGPRS,      0)
 *   [8,9] (0x8    SPILLED_VGPRS,      0)
 *
 * RSRC1 field layout (gfx7 COMPUTE_PGM_RSRC1, == SPI_SHADER_PGM_RSRC1 for the
 * count/float fields):
 *   VGPRS[5:0]      = granulated VGPR count = (num_vgprs - 1) / 4   (wave64)
 *   SGPRS[9:6]      = granulated SGPR count = (num_sgprs - 1) / 8
 *   FLOAT_MODE[19:12] = 0xC0  (16/64-bit denormals on, 32-bit off)
 *   DX10_CLAMP[21] = 1, IEEE_MODE[23] = 1   (closed-source baseline)
 * RSRC2:
 *   SCRATCH_EN[0] = (scratch_size != 0)   -- always 0 (spill unsupported)
 *   USER_SGPR[5:1] = num_user_sgprs       -- 0 for the minimal shaders
 *   bit[7] = 1   (closed-source baseline; TGID_X_EN/WAVE_CNT_EN depending on
 *                 compute/graphics interpretation of the repurposed offset)
 * TMPRING_SIZE: WAVESIZE[24:12] = scratch_bytes_per_wave / 1024 (0 here).
 */

#define LG1XX_RSRC1_REGOFF   0xb848u
#define LG1XX_RSRC2_REGOFF   0xb84cu
#define LG1XX_TMPRING_REGOFF 0xb860u
#define LG1XX_SPILLED_SGPRS_OFF 0x4u
#define LG1XX_SPILLED_VGPRS_OFF 0x8u

static uint32_t
lg1xx_enc_rsrc1(unsigned num_vgprs, unsigned num_sgprs)
{
   unsigned gran_vgprs = num_vgprs ? (num_vgprs - 1) / 4 : 0;
   unsigned gran_sgprs = num_sgprs ? (num_sgprs - 1) / 8 : 0;

   return (gran_vgprs & 0x3f) |        /* VGPRS [5:0] */
          ((gran_sgprs & 0xf) << 6) |  /* SGPRS [9:6] */
          (0xc0u << 12) |              /* FLOAT_MODE [19:12] */
          (1u << 21) |                 /* DX10_CLAMP [21] */
          (1u << 23);                  /* IEEE_MODE [23] */
}

static uint32_t
lg1xx_enc_rsrc2(unsigned num_user_sgprs, unsigned scratch_size)
{
   return ((scratch_size != 0) ? 1u : 0u) |   /* SCRATCH_EN [0] */
          ((num_user_sgprs & 0x1f) << 1) |    /* USER_SGPR [5:1] */
          (1u << 7);                          /* closed-source baseline bit[7] */
}

/* Fill config[10] from the RA result.  scratch_size is always 0 in B4 (spill
 * is unsupported), but the fields are wired so M2 can light them up. */
static void
lg1xx_config_fill(uint32_t config[10], unsigned num_sgprs, unsigned num_vgprs,
                  unsigned scratch_size)
{
   config[0] = LG1XX_RSRC1_REGOFF;
   config[1] = lg1xx_enc_rsrc1(num_vgprs, num_sgprs);
   config[2] = LG1XX_RSRC2_REGOFF;
   config[3] = lg1xx_enc_rsrc2(0 /* num_user_sgprs */, scratch_size);
   config[4] = LG1XX_TMPRING_REGOFF;
   config[5] = 0;   /* WAVESIZE = 0 (no scratch) */
   config[6] = LG1XX_SPILLED_SGPRS_OFF;
   config[7] = 0;   /* spill unsupported => always 0 */
   config[8] = LG1XX_SPILLED_VGPRS_OFF;
   config[9] = 0;
}

/* G-17 (task C): upper bound on the number of array elements a dynamic index
 * may select from before lg1xx_nir_prepare refuses to build the select chain
 * (the shader then keeps its previous "unsupported intrinsic" REJECT). */
#define LG1XX_DEREF_SELECT_MAX 64u

void
lg1xx_nir_prepare(struct nir_shader *nir)
{
   if (!nir)
      return;

   /* Lower deref-based IO (load_deref / store_deref, the form the gallium state
    * tracker hands a PIPE_SHADER_IR_NIR driver) into the flat intrinsics the
    * ACO isel consumes: load_input / load_interpolated_input / store_output.
    * Without this the isel sees load_deref and bails (unsupported intrinsic).
    * nir_lower_io_passes also folds/DCEs the leftover derefs so the walk below
    * never meets a stray nir_instr_type_deref. */
   nir_lower_io_passes(nir, false);

   /* G-17 (task C): function_temp arrays with a *dynamic* index.
    *
    * nir_lower_io_passes only flattens IO derefs.  A local array indexed by a
    * loop counter (glmark2 `ideas` FS: `LightSourceParameters lightSource[3]`
    * + `lightSource[light]`) keeps its load_deref / store_deref, and the isel
    * has no hardware path for them: select_block's intrinsic switch hits its
    * `default: return false;` arm ("unsupported intrinsic",
    * lg1xx_aco_isel.cpp:2505) and the shader is REJECTed.
    *
    * Semantic-equivalent degradation, no new hardware feature, no scratch/LDS:
    *   1) nir_lower_indirect_derefs_to_if_else_trees() rewrites every indirect
    *      load_deref / store_deref into an if-else tree whose leaves are *direct*
    *      (constant-index) derefs.  Only arrays whose total indirect length is
    *      <= LG1XX_DEREF_SELECT_MAX are lowered, so code size stays bounded and
    *      anything bigger keeps the old REJECT instead of exploding.
    *   2) nir_lower_vars_to_ssa() turns the now fully-direct function_temp
    *      variables into SSA values (the leaves become plain defs).
    *   3) nir_opt_peephole_select() folds the now empty if-else trees into
    *      bcsel chains, i.e. exactly the `v_cmp + v_cndmask` select chain the
    *      isel already emits for bcsel (nir_lower_alu_to_scalar below splits the
    *      vec4 bcsel into per-component ones).
    *
    * The transform is *self-gating*: nir_lower_indirect_derefs_to_if_else_trees
    * returns false (and does nothing) when the shader has no indirect
    * function_temp deref, so NIR and code generation of every already-working
    * shader stay byte-identical.  Rollback = delete this block.
    *
    * Still unsupported on purpose: indirect derefs of shader_in / shader_out /
    * uniform (different modes -> filtered out here) and arrays larger than
    * LG1XX_DEREF_SELECT_MAX; both keep failing at the same isel line. */
   if (nir_lower_indirect_derefs_to_if_else_trees(nir, nir_var_function_temp,
                                                  LG1XX_DEREF_SELECT_MAX)) {
      /* The rewrite removes the indirect load/store_deref intrinsics but leaves
       * their now-dead deref chains behind; drop them (and any unused deref)
       * before SSA, otherwise the surviving indirect deref_array still marks
       * the variable as aliased and nir_lower_vars_to_ssa bails. */
      nir_opt_deref(nir);
      nir_opt_dce(nir);
      nir_lower_vars_to_ssa(nir);
      const nir_opt_peephole_select_options sel_opts = {
         .limit = 128,             /* branches: mov/vec/bcsel/load_const/deref */
         .indirect_load_ok = true,
         .expensive_alu_ok = true,
         .discard_ok = false,
      };
      nir_opt_peephole_select(nir, &sel_opts);
   }

   /* Scalarize shader INPUT + ALU so the ACO isel's per-component resolution
    * sees load_input / load_interpolated_input with num_components == 1 and
    * scalar ALU.  OUTPUT (store_output) is deliberately NOT scalarized: the
    * isel emits a single EXP per store_output with a vec4 write mask
    * (aux[1]=wrmask), and scalarizing it would emit one EXP per channel with
    * en=1 instead of one en=0xF EXP (wrong: closed-source exp word1=0x180f). */
   nir_lower_io_to_scalar(nir, nir_var_shader_in, NULL, NULL);
   nir_lower_alu_to_scalar(nir, NULL, NULL);
}

/* ================================================================== */
/* NIR serialize / replay (真实 NIR 回放 harness)                     */
/* ================================================================== */
/*
 * lg1xx_nir_dump / lg1xx_nir_load close the "合成 NIR 假阳性" gap: the driver
 * can capture the RAW nir_shader that st/mesa handed it (BEFORE
 * lg1xx_nir_prepare lowers IO, so the vec3/vec2 variables + load_deref survive)
 * to a file, and an offline harness can deserialize that exact shader and run
 * it through the SAME lg1xx_nir_prepare (nir_lower_io_passes +
 * nir_lower_io_to_scalar) + lg1xx_compile_nir path, byte-comparing the VS fetch
 * prologue against the closed-source reference.  `strip=false` keeps the
 * variables so the replay re-runs lower_io_to_scalar instead of consuming a
 * pre-lowered flat load_input shader.
 */

/* Serialize `nir` to `path` (Mesa nir_serialize blob, variables kept).
 * Returns 0 on success, -1 on failure.  Only available under LG1XX_HAVE_NIR. */
int
lg1xx_nir_dump(const struct nir_shader *nir, const char *path)
{
   struct blob blob;
   FILE *fp;
   void *buf = NULL;
   size_t size = 0;

   if (!nir || !path || !path[0])
      return -1;

   blob_init(&blob);
   nir_serialize(&blob, nir, false /* strip: keep variables for replay */);
   blob_finish_get_buffer(&blob, &buf, &size);

   fp = fopen(path, "wb");
   if (!fp) {
      free(buf);
      return -1;
   }
   if (size != 0 && fwrite(buf, 1, size, fp) != size) {
      fclose(fp);
      free(buf);
      return -1;
   }
   if (fclose(fp) != 0) {
      free(buf);
      return -1;
   }
   free(buf);
   return 0;
}

/* In-memory twin of lg1xx_nir_dump (LG1XX_SHADER_ORACLE): serialize `nir` into a
 * malloc'd buffer instead of a file, so the shader-oracle diagnostic mode can
 * (a) derive a stable per-shader cache key and (b) hand the exact runtime NIR to
 * the out-of-process oracle helper for evidence.  Same blob format and same
 * `strip=false` (variables kept) as lg1xx_nir_dump, so a buffer written here is
 * byte-identical to what LG1XX_DUMP_NIR would have produced for the same shader
 * and can be fed to tools/isa/m2b's replay path unchanged.
 * Returns 0 on success and stores malloc'd *out_data / *out_size (caller frees
 * with free()); -1 on failure / no NIR.  Only available under LG1XX_HAVE_NIR. */
int
lg1xx_nir_serialize(const struct nir_shader *nir, void **out_data, size_t *out_size)
{
   struct blob blob;
   void *buf = NULL;
   size_t size = 0;

   if (out_data)
      *out_data = NULL;
   if (out_size)
      *out_size = 0;
   if (!nir || !out_data || !out_size)
      return -1;

   blob_init(&blob);
   nir_serialize(&blob, nir, false /* strip: keep variables for replay */);
   blob_finish_get_buffer(&blob, &buf, &size);

   *out_data = buf;
   *out_size = size;
   return 0;
}

/* Deserialize a nir_shader previously written by lg1xx_nir_dump.  The returned
 * shader is ralloc'd under `mem_ctx` (pass NULL for a fresh context; release
 * with ralloc_free).  Returns NULL on failure.  The caller MUST set
 * nir->options (a valid nir_shader_compiler_options) before running
 * lg1xx_nir_prepare on it, because nir_lower_io_passes dereferences
 * nir->options.  Only available under LG1XX_HAVE_NIR. */
struct nir_shader *
lg1xx_nir_load(void *mem_ctx, const char *path)
{
   struct blob_reader reader;
   FILE *fp;
   long len;
   uint8_t *data;
   struct nir_shader *nir;

   if (!path || !path[0])
      return NULL;

   fp = fopen(path, "rb");
   if (!fp)
      return NULL;
   if (fseek(fp, 0, SEEK_END) != 0) {
      fclose(fp);
      return NULL;
   }
   len = ftell(fp);
   if (len < 0) {
      fclose(fp);
      return NULL;
   }
   if (fseek(fp, 0, SEEK_SET) != 0) {
      fclose(fp);
      return NULL;
   }

   data = (uint8_t *)malloc((size_t)len);
   if (!data) {
      fclose(fp);
      return NULL;
   }
   if (len != 0 && fread(data, 1, (size_t)len, fp) != (size_t)len) {
      fclose(fp);
      free(data);
      return NULL;
   }
   fclose(fp);

   /* nir_deserialize 内部会对反序列化结果跑 nir_validate_shader，而 validate
    * 的 IO 分支会解引用 shader->options->io_options（nir_validate.c:926）。
    * 传 NULL 时，只要样本含带 io_semantics 的 load_input/store_output 就会段错误
    * （真实 GLSL 回放样本必含）→ 传一份全零 options（驱动实际用的也是全零
    * lg1xx_nir_options，见 lg1xx_screen.c）；caller 仍会在 prepare 前覆写
    * nir->options。 */
   static const nir_shader_compiler_options lg1xx_replay_options = { 0 };
   blob_reader_init(&reader, data, (size_t)len);
   nir = nir_deserialize(mem_ctx, &lg1xx_replay_options, &reader);
   free(data);
   return nir;
}

/* G-MultiTex: 普查 NIR 里 nir_tex 的 texture_index，得出本 FS 实际引用到的纹理
 * 单元位掩码（bit i = unit i）。lg1xx_nir_prepare 之后的 NIR 里 sampler 已由
 * gl_nir_lower_samplers 解析成 texture_index，故此处读到的是最终单元号。
 * 只扫 FS：VS 侧纹理（G-VTF）仍按绑定视图数供给。 */
static uint32_t
lg1xx_nir_tex_units_mask(struct nir_shader *nir)
{
   uint32_t mask = 0;
   nir_function_impl *impl;

   if (!nir || nir->info.stage != MESA_SHADER_FRAGMENT)
      return 0;

   impl = nir_shader_get_entrypoint(nir);
   if (!impl)
      return 0;

   nir_foreach_block(block, impl) {
      nir_foreach_instr(instr, block) {
         if (instr->type != nir_instr_type_tex)
            continue;
         const nir_tex_instr *tex = nir_instr_as_tex(instr);
         if (tex->texture_index < 32)
            mask |= 1u << tex->texture_index;
      }
   }
   return mask;
}

/* slot92/93/96 FS-head alignment: synthesize the FS input mask (SPI_PS_INPUT_ENA
 * / _ADDR) from the lowered fragment NIR, the same truth the closed compiler
 * emits into .LoongGPU.config.  Ported from the CR-A-021-v4 scan (red-teamed to
 * v4).  Three segments: (1) real interpolation modes, (2) system inputs,
 * (3) the compiler-forced bit0 when no low-7 mode bit is set.  Bit numbering is
 * R_0286CC/R_0286D0 (refs/mesa-18.3.6/src/amd/common/sid.h:6013-6062).
 * Returns 0 for a non-FS / missing entry point => caller keeps legacy values. */
static uint32_t
lg1xx_nir_ps_input_mask(struct nir_shader *nir)
{
   uint32_t u = 0;
   nir_function_impl *impl;

   if (!nir || nir->info.stage != MESA_SHADER_FRAGMENT)
      return 0;
   impl = nir_shader_get_entrypoint(nir);
   if (!impl)
      return 0;

   nir_foreach_block(block, impl) {
      nir_foreach_instr(instr, block) {
         const nir_intrinsic_instr *intr;
         const nir_instr *bi;
         const nir_intrinsic_instr *bc;
         enum glsl_interp_mode mode;
         unsigned bit;

         if (instr->type != nir_instr_type_intrinsic)
            continue;
         intr = nir_instr_as_intrinsic(instr);
         if (intr->intrinsic != nir_intrinsic_load_interpolated_input)
            continue;
         if (nir_intrinsic_infos[intr->intrinsic].num_srcs < 1 ||
             intr->src[0].ssa == NULL)
            continue;
         bi = nir_def_instr(intr->src[0].ssa);
         if (bi == NULL || bi->type != nir_instr_type_intrinsic)
            continue;
         bc = nir_instr_as_intrinsic(bi);
         switch (bc->intrinsic) {
         case nir_intrinsic_load_barycentric_sample:
         case nir_intrinsic_load_barycentric_centroid:
         case nir_intrinsic_load_barycentric_pixel:
            break;
         default:
            continue;
         }
         mode = nir_intrinsic_interp_mode(bc);
         if (mode == INTERP_MODE_FLAT || mode == INTERP_MODE_NONE)
            continue;                     /* flat/const use v_interp_mov */
         if (mode == INTERP_MODE_NOPERSPECTIVE)
            bit = bc->intrinsic == nir_intrinsic_load_barycentric_sample   ? 4 :
                  bc->intrinsic == nir_intrinsic_load_barycentric_centroid ? 6 : 5;
         else                              /* INTERP_MODE_SMOOTH */
            bit = bc->intrinsic == nir_intrinsic_load_barycentric_sample   ? 0 :
                  bc->intrinsic == nir_intrinsic_load_barycentric_centroid ? 2 : 1;
         u |= 1u << bit;
      }
   }

   /* Segment 2: system inputs.  x/y from FRAG_COORD or split FRAG_COORD_XY;
    * z/w only from the split Z / W(_RCP) values (a combined FRAG_COORD does not
    * set z/w).  bit15 (POS_FIXED_PT) needs polygon stipple, not gl_PointCoord;
    * bit13 (ANCILLARY) is a driver-internal samplemask setting, not NIR. */
   if (BITSET_TEST(nir->info.system_values_read, SYSTEM_VALUE_FRAG_COORD) ||
       BITSET_TEST(nir->info.system_values_read, SYSTEM_VALUE_FRAG_COORD_XY))
      u |= (1u << 8) | (1u << 9);
   if (BITSET_TEST(nir->info.system_values_read, SYSTEM_VALUE_FRAG_COORD_Z))
      u |= 1u << 10;
   if (BITSET_TEST(nir->info.system_values_read, SYSTEM_VALUE_FRAG_COORD_W) ||
       BITSET_TEST(nir->info.system_values_read, SYSTEM_VALUE_FRAG_COORD_W_RCP))
      u |= 1u << 11;
   if (BITSET_TEST(nir->info.system_values_read, SYSTEM_VALUE_FRONT_FACE))
      u |= 1u << 12;
   if (BITSET_TEST(nir->info.system_values_read, SYSTEM_VALUE_SAMPLE_MASK_IN))
      u |= 1u << 14;

   /* Segment 3: compiler fallback == force bit0 when (attr|U)&0x7f == 0. */
   if ((u & 0x7Fu) == 0)
      u |= 1u;

   return u;
}

/* GOV-0166/B: collect the per-FS-input SPI map from the FS NIR.
 *
 * Closed chain (PROVEN, CBDBSPI-STATIC-PUSH.md item 1): FUN_ram_0026f5a8 (the
 * si_get_ps_input_cntl analogue) packs a per-input word from
 * (semantic, index, interpolate); FUN_ram_00271a60 walks the FS input list and
 * writes one byte per input into ctx+0x1759; gsgpu_drawcall_set_draw_info
 * (0x17ed58) copies bytes 0..7 -> slots 10/11 and 8..31 -> slots 14..19.
 *
 * This tree can prove the OFFSET field: emit_interp() already feeds
 * nir_intrinsic_base() to v_interp as attrN, so the same value is the FS
 * input's VS-output parameter offset.  We emit one entry per DISTINCT
 * load_interpolated_input base, in first-seen order, and carry the
 * interpolation mode.  semantic_name is left 0 (the monolithic NIR here does
 * not carry a TGSI semantic name) and semantic_index is the NIR location.
 * Returns the entry count; 0 = no information. */
static unsigned
lg1xx_nir_fs_inputs(struct nir_shader *nir,
                    struct lg1xx_fs_input *out, unsigned max)
{
   unsigned n = 0;
   nir_function_impl *impl;

   if (!nir || nir->info.stage != MESA_SHADER_FRAGMENT || !out || !max)
      return 0;
   impl = nir_shader_get_entrypoint(nir);
   if (!impl)
      return 0;

   nir_foreach_block(block, impl) {
      nir_foreach_instr(instr, block) {
         const nir_intrinsic_instr *intr;
         const nir_instr *bi;
         const nir_intrinsic_instr *bc;
         enum glsl_interp_mode mode = INTERP_MODE_SMOOTH;
         unsigned base, k, dup = 0;

         if (instr->type != nir_instr_type_intrinsic)
            continue;
         intr = nir_instr_as_intrinsic(instr);
         if (intr->intrinsic != nir_intrinsic_load_interpolated_input)
            continue;

         base = (unsigned)nir_intrinsic_base(intr);
         for (k = 0; k < n; k++) {
            if (out[k].param_offset == base) { dup = 1; break; }
         }
         if (dup)
            continue;
         if (n >= max)
            break;

         if (nir_intrinsic_infos[intr->intrinsic].num_srcs >= 1 &&
             intr->src[0].ssa != NULL) {
            bi = nir_def_instr(intr->src[0].ssa);
            if (bi != NULL && bi->type == nir_instr_type_intrinsic)
               mode = nir_intrinsic_interp_mode(nir_instr_as_intrinsic(bi));
         }
         out[n].semantic_name  = 0;   /* not carried by this NIR */
         out[n].semantic_index = (uint8_t)nir_intrinsic_io_semantics(intr).location;
         out[n].interpolate    = (uint8_t)mode;
         out[n].flags          = (mode == INTERP_MODE_FLAT ||
                                  mode == INTERP_MODE_NONE) ? 0x1u : 0u;
         out[n].param_offset   = (uint16_t)base;
         out[n].default_val    = 0;
         n++;
      }
   }
   return n;
}

/* slot93 byte1 = si_shader_info.num_input_vgprs, which the closed compiler
 * computes from SPI_PS_INPUT_ADDR with the baseline weight table
 * (refs/mesa-18.3.6/.../si_shader.c:7024-7066): persp/linear each mode 2,
 * PERSP_PULL_MODEL 3, LINE_STIPPLE_TEX / POS_{X,Y,Z,W}_FLOAT / FRONT_FACE /
 * ANCILLARY / SAMPLE_COVERAGE / POS_FIXED_PT 1.  Verified on 188 closed DRAW
 * packets: slot96-low -> slot93 byte1 = {0x1->2, 0x2->2, 0x20->2, 0x301->4},
 * 0 mismatches. */
static unsigned
lg1xx_ps_input_vgprs(uint32_t addr)
{
   static const unsigned char weight[16] = { 2, 2, 2, 3, 2, 2, 2, 1,
                                             1, 1, 1, 1, 1, 1, 1, 1 };
   unsigned n = 0, b;

   for (b = 0; b < 16; b++)
      if (addr & (1u << b))
         n += weight[b];
   return n;
}

/* P4a: upstream si_shader.c:104-112 is_merged_shader().  This driver has only
 * VS / FS / compute stages: there is no key.as_ls/as_es and no TESS/GEOMETRY,
 * so the predicate is constant false.  The condition is kept verbatim at its
 * call site below rather than folded away (P4a checklist §2.1). */
static bool
lg1xx_is_merged_shader(void)
{
   return false;
}

/* P4a: upstream si_shader.c:7052-7059 -- face_vgpr_index / ancillary_vgpr_index
 * are the num_input_vgprs value *before* that bit's own increment, or
 * (signed char)-1 when the bit is clear (init at si_shader.c:7025-7026).
 * Reuses the already validated lg1xx_ps_input_vgprs() weight table unchanged. */
static signed char
lg1xx_ps_input_index(uint32_t addr, unsigned bit)
{
   if (!(addr & (1u << bit)))
      return (signed char)-1;
   return (signed char)lg1xx_ps_input_vgprs(addr & ((1u << bit) - 1u));
}

/* GOV-0100 hard condition 1: P4a is an env-gated arm, DEFAULT OFF.  Only a
 * non-empty, non-"0" value enables the new effective path.  Unset => nothing
 * below is written and the emitted packets are byte-identical to the pre-P4a
 * build (the carrier fields simply stay at their caller-memset value 0). */
static bool
lg1xx_ps_addr_from_compiler(void)
{
   const char *v = getenv("LG1XX_PS_ADDR_FROM_COMPILER");
   return v && v[0] && v[0] != '0';
}

/* P4a: fields that need the backend's scratch_size.  Closed counterpart =
 * si_shader_binary_read_config tail (ELF 0x18f1dc) + the FS block of
 * FUN_ram_0028ff98 (ELF 0x190974-0x190d80).  Called on both backends. */
static void
lg1xx_finish_shader_info(struct lg1xx_program *out)
{
   if (!lg1xx_ps_addr_from_compiler())
      return;   /* GOV-0100: default off => no field is written */
   /* Upstream si_shader.c:5219-5220.  This compiler emits no R_0286D0 case
    * (monolithic NIR, no InitialPSInputAddr) => addr starts 0 and the fallback
    * is what selects the ENA value (closed 0x18f1dc: ld ptr +32; bnez;
    * ld ptr +28; st.w +32). */
   uint32_t addr = 0;

   if (!addr)
      addr = out->ps_input_ena;
   out->spi_ps_input_addr = addr;

   /* Upstream si_shader.c:7018-7020 (closed 0x190974: beqz +0x100 -> skip;
    * ld.bu +0x134; +1; st.b).  Kept as the upstream two-condition form. */
   out->num_input_sgprs = 0;
   if (out->scratch_size && !lg1xx_is_merged_shader())
      out->num_input_sgprs += 1;

   /* Upstream si_shader.c:7025-7026 + 7052-7059 (closed 0x190c48 st.h -1 to
    * +0x136/+0x137; 0x190d2c-0x190d58 st.b of the pre-increment count). */
   out->face_vgpr_index = lg1xx_ps_input_index(out->spi_ps_input_addr, 12);
   out->ancillary_vgpr_index = lg1xx_ps_input_index(out->spi_ps_input_addr, 13);

   /* CONSUMER DRAFT (env-gated, default off): slot93 byte1 must be
    * weight(ADDR) -- the upstream source (si_shader.c:7028-7063 reads
    * config.spi_ps_input_addr), not weight(ENA).  Reuses the FROZEN
    * lg1xx_ps_input_vgprs() table unchanged; inert while ADDR == ENA. */
   {
      const char *ca = getenv("LG1XX_FS_HEAD_FROM_CARRIERS");
      if (ca && ca[0] && ca[0] != '0')
         out->ps_input_vgprs = lg1xx_ps_input_vgprs(out->spi_ps_input_addr);
   }
}

int
lg1xx_compile_nir(const struct lg1xx_compiler *compiler,
                  struct nir_shader *nir,
                  struct lg1xx_program *out,
                  const uint32_t *attr_src_formats,
                  uint32_t num_attr_formats)
{
   struct lg1xx_emit_ctx ctx;
   nir_function_impl *impl;
   nir_block *block;

   (void)compiler;          /* options reserved for M2 lowering/RA */
   /* attr_src_formats / num_attr_formats are consumed by the ACO isel below;
    * the B3 walker (no ACO linked) has no vertex-fetch format selection. */

   memset(&ctx, 0, sizeof(ctx));

   if (!nir)
      return -1;

   /* G-MultiTex: 纹理单元普查对 ACO / B3 两条后端都成立（结果由调用方转交
    * draw 路径的 SRD 供给）。放在后端分支之前，保证 ACO 早返回路径也有值。 */
   out->tex_units_mask = lg1xx_nir_tex_units_mask(nir);

   /* slot92/93/96 FS-head truth (ACO and B3 both; before the ACO early
    * return so the ACO product carries it too). */
   out->ps_input_ena = lg1xx_nir_ps_input_mask(nir);
   out->ps_input_vgprs = lg1xx_ps_input_vgprs(out->ps_input_ena);

   /* GOV-0166/B: per-FS-input SPI map (consumer input for slots 10/11 + 14..19).
    * Zeroed first so a non-FS / no-interp shader reports 0 even though this
    * function does not memset *out. */
   memset(out->fs_inputs, 0, sizeof(out->fs_inputs));
   out->num_fs_inputs = lg1xx_nir_fs_inputs(nir, out->fs_inputs,
                                            LG1XX_MAX_FS_INPUTS);

   /* M2b/P0b: the ACO pipeline is the DEFAULT backend whenever the lg1xx_aco
    * sources are linked (the driver build always links them).  The bridge is a
    * weak symbol when the ACO sources are NOT linked (B3 standalone test): it is
    * NULL there and we fall back to the B3 walker unchanged.  LG1XX_NO_ACO=1
    * forces the B3 walker even when ACO is linked (debug / A-B comparison); B3
    * semantics are left untouched. */
#ifdef LG1XX_ACO_LINKED
   if (!getenv("LG1XX_NO_ACO")) {
#else
   if (lg1xx_aco_compile_nir && !getenv("LG1XX_NO_ACO")) {
#endif
      uint32_t *code = NULL;
      unsigned nd = 0, nsgpr = 0, nvgpr = 0, nscratch = 0;

      if (!lg1xx_aco_compile_nir(nir, &code, &nd, &nsgpr, &nvgpr, &nscratch,
                                 attr_src_formats, num_attr_formats)) {
         free(code);
         return -1;
      }
      out->code = code;
      out->num_dwords = nd;
      out->code_size = nd * 4;
      out->num_sgprs = nsgpr;
      out->num_vgprs = nvgpr;
      out->scratch_size = nscratch;
      lg1xx_finish_shader_info(out);   /* P4a */
      lg1xx_config_fill(out->config, nsgpr, nvgpr, nscratch);
      return 0;
   }

   impl = nir_shader_get_entrypoint(nir);
   if (!impl)
      return -1;

   /* B3 handles a single start block only (no control flow yet). */
   block = nir_start_block(impl);
   if (!block || !exec_list_is_singular(&impl->body))
      return -1;

   ctx.is_fs = (nir->info.stage == MESA_SHADER_FRAGMENT);
   /* T-EXP-DONE-LAST-MRT: 门关 ⇒ -1 ⇒ 走旧规则（逐字节不变）。 */
   ctx.fs_last_mrt = -1; /* T-EXP-DONE-LAST-MRT */
   if (ctx.is_fs && lg1xx_exp_done_last_mrt_on()) /* T-EXP-DONE-LAST-MRT */
      ctx.fs_last_mrt = lg1xx_fs_last_color_output(impl); /* T-EXP-DONE-LAST-MRT */

   /* Pass 1: assign + materialize constants. */
   count_constants(&ctx, block);
   if (materialize_constants(&ctx))
      return -1;

   /* Pass 2: walk instructions; skip load_const/undef/vecN (handled above or
    * by the operand resolver). */
   nir_foreach_instr(instr, block) {
      switch (instr->type) {
      case nir_instr_type_load_const:
      case nir_instr_type_undef:
         break;
      case nir_instr_type_intrinsic: {
         nir_intrinsic_instr *intr = nir_instr_as_intrinsic(instr);
         switch (intr->intrinsic) {
         case nir_intrinsic_store_output:
            if (emit_store_output(&ctx, intr))
               return -1;
            break;
         case nir_intrinsic_load_interpolated_input:
         case nir_intrinsic_load_input:
            if (emit_interp(&ctx, intr))
               return -1;
            break;
         default:
            return -1;   /* unsupported intrinsic */
         }
         break;
      }
      case nir_instr_type_alu: {
         nir_alu_instr *alu = nir_instr_as_alu(instr);
         if (alu->op >= nir_op_vec2 && alu->op <= nir_op_vec4)
            break;   /* vecN: resolved per-component by the operand resolver */
         if (emit_alu(&ctx, alu))
            return -1;
         break;
      }
      default:
         return -1;   /* unsupported instruction type */
      }
   }

   /* endpgm */
   {
      int k = lg1xx_enc_sopp(&ctx.buf[ctx.n], LG1XX_SOPP_ENDPGM, 0);
      if (ctx_append(&ctx, k))
         return -1;
   }

   out->code = malloc((size_t)ctx.n * sizeof(uint32_t));
   if (!out->code)
      return -1;
   memcpy(out->code, ctx.buf, (size_t)ctx.n * sizeof(uint32_t));
   out->num_dwords = ctx.n;
   out->code_size = ctx.n * 4;

   /* B4: fill real SGPR/VGPR/scratch counts and encode them into config[10].
    * next_vgpr / next_sgpr are the peaks of the two linear RA classes; m0 (the
    * special interpolation register) is not a general SGPR and is not counted. */
   out->num_vgprs = ctx.next_vgpr;
   out->num_sgprs = ctx.next_sgpr;
   out->scratch_size = 0;   /* spill unsupported => never scratch */
   lg1xx_finish_shader_info(out);   /* P4a */
   lg1xx_config_fill(out->config, out->num_sgprs, out->num_vgprs,
                     out->scratch_size);
   return 0;
}
#endif /* LG1XX_HAVE_NIR */
